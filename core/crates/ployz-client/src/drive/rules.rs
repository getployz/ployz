//! What the Servers' rules deploy: a push to a GitHub rule's branch, built by a rule Server,
//! and the tags of a registry rule's Services.

use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};

use ployz_build::remote::{SourceAuthority, SourceBuild};
use ployz_core::{
    BUILD_REPOSITORY_PREFIX, BUILD_SOURCE_HELD_RULE_CAPABILITY, EnvironmentValues, GithubToken,
    ListRulesRequest, MachineId, MachineTarget, Namespace, RequestedServiceSpec, RpcError, RuleId,
    ServiceName,
    authority::{
        AutoDeployRule, BuildStage, CommitSha, KeptRule, RuleEvidence, RuleProof, Signed,
        rule::RuleEvent,
    },
    error_chain, op,
};
use tokio_util::sync::CancellationToken;

use super::{DriveDeploy, Ended};
use crate::cluster::Call;
use crate::connect::Client;
use crate::deploy::{Approvals, RuleProofs};

pub(super) struct Push {
    pub(super) repository_id: u64,
    pub(super) branch: String,
    pub(super) commit: CommitSha,
    pub(super) reader: Option<GithubToken>,
}

/// One rule's newest generation the Servers hold, with its Services' specs, and the
/// Servers that answered with exactly it.
struct Listed {
    signed: Signed<AutoDeployRule>,
    body: AutoDeployRule,
    templates: BTreeMap<ServiceName, RequestedServiceSpec>,
    holders: BTreeSet<MachineId>,
}

/// The live rules any answering Server holds, newest generation of each, with the Servers
/// that answered with exactly it.
async fn listed(client: &mut Client) -> Result<Vec<Listed>, RpcError> {
    let machines = client.machines().await.map_err(crate::connect::rpc_error)?;
    let mut rules: BTreeMap<RuleId, Listed> = BTreeMap::new();
    let mut answered = false;
    for machine in machines {
        let target = MachineTarget::from(&machine.machine.id);
        let held = match (client.clone())
            .call::<op::ListRules>(ListRulesRequest {}, Call::read().to(&target))
            .await
        {
            Ok(held) => held,
            Err(error) => {
                tracing::warn!(%error, machine = %machine.machine.id, "could not list a Server's rules");
                continue;
            }
        };
        answered = true;
        for install in held.rules {
            let Ok(body) = install.rule.open() else {
                continue;
            };
            let listed = Listed {
                signed: install.rule,
                templates: install.templates,
                holders: BTreeSet::from([machine.machine.id]),
                body,
            };
            match rules.entry(listed.body.rule) {
                Entry::Vacant(entry) => {
                    entry.insert(listed);
                }
                Entry::Occupied(mut entry) => {
                    let known = entry.get_mut();
                    if listed.body.generation > known.body.generation {
                        *known = listed;
                    } else if listed.signed == known.signed {
                        known.holders.insert(machine.machine.id);
                    }
                }
            }
        }
    }
    if !answered {
        return Err(RpcError::unavailable(
            "No Server answered when asked for its automatic deploy rules.",
        ));
    }
    Ok(rules
        .into_values()
        .filter(|listed| !listed.body.ended && listed.body.preview.is_none())
        .collect())
}

/// Whether `rule` deploys each push to `branch` of `repository_id`.
fn covers(rule: &Listed, repository_id: u64, branch: &str) -> bool {
    rule.body.source.github().is_some_and(|source| {
        source.repository_id == repository_id
            && source.branch == branch
            && source.events.contains(&RuleEvent::Push)
    })
}

/// The rules the Servers hold that deploy a push to `branch` of `repository_id`, so a caller
/// hands a token for the repository only to Servers whose rule a key they trust signed.
pub(super) async fn pushed_by(
    client: &mut Client,
    repository_id: u64,
    branch: &str,
) -> Result<Vec<RuleId>, RpcError> {
    Ok((listed(client).await?.into_iter())
        .filter(|rule| covers(rule, repository_id, branch))
        .map(|rule| rule.body.rule)
        .collect())
}

/// Build and deploy `push` under each rule the Servers hold for its branch.
pub(super) async fn push(
    client: &mut Client,
    push: &Push,
    cancellation: &CancellationToken,
) -> Result<Vec<DriveDeploy>, RpcError> {
    let mut runs = Vec::new();
    for rule in listed(client).await? {
        if !covers(&rule, push.repository_id, &push.branch) {
            continue;
        }
        let ended = built(client, &rule, push, cancellation).await;
        runs.push(DriveDeploy {
            namespace: rule.body.namespace.clone(),
            rule: Some(rule.body.rule),
            ended,
        });
    }
    Ok(runs)
}

/// Have one rule Server build each Service of `rule` that builds, then deploy every Service
/// of the rule at that build, each carrying the proof the build Server issued.
async fn built(
    client: &mut Client,
    rule: &Listed,
    push: &Push,
    cancellation: &CancellationToken,
) -> Ended {
    let Some(builder) = builder(client, rule).await else {
        return Ended::refused(
            "None of this rule's Servers can build a push: none holds its newest version with a \
             daemon that builds from it. Upgrade them, or sign the rule to them again.",
        );
    };
    let mut proofs = RuleProofs::default();
    let mut images = BTreeMap::new();
    // Each build's stream keeps its image on the build Server until the Deploy pulls it.
    let mut retained = Vec::new();
    for service in (rule.body.services.iter())
        .filter(|service| service.policy.is_some() && service.image_from.is_none())
    {
        let request = SourceBuild {
            namespace: rule.body.namespace.clone(),
            service: service.name.clone(),
            authority: SourceAuthority::Rule {
                rule: Box::new(rule.signed.clone()),
                pinned: push.commit,
            },
            deployment: serde_json::Value::Null,
            platforms: Vec::new(),
            reader: push.reader.clone(),
        };
        let built = match ployz_connect::build::build_held_rule(
            request,
            client,
            builder,
            cancellation.clone(),
            |_| {},
        )
        .await
        {
            Ok(built) => built,
            Err(error) => {
                return Ended::refused(format!(
                    "{} didn't build: {}",
                    service.name,
                    error_chain::row(&error)
                ));
            }
        };
        let BuildStage::Built { image, .. } = built.built.claim.stage else {
            return Ended::refused(format!("{}'s build named no image.", service.name));
        };
        images.insert(
            service.name.clone(),
            format!("{BUILD_REPOSITORY_PREFIX}{}@{image}", service.name),
        );
        proofs.insert(
            service.name.clone(),
            KeptRule::built(RuleProof {
                rule: rule.signed.clone(),
                evidence: RuleEvidence::Verified(built.built.verified),
                claim: Some(built.built.claim),
                reader: None,
            }),
        );
        retained.push(built.retention);
    }
    proofs.share(&rule.body);
    let specs = (rule.body.services.iter())
        .filter_map(|service| {
            let image = images.get(service.image_from.as_ref().unwrap_or(&service.name))?;
            let mut spec = rule.templates.get(&service.name)?.clone();
            spec.container.image.clone_from(image);
            Some(spec)
        })
        .collect();
    let approvals = Approvals::signed(Vec::new(), proofs);
    let ended = super::deploy(
        client,
        &rule.body.namespace,
        (specs, Vec::new(), std::collections::BTreeMap::new()),
        approvals,
        cancellation,
    )
    .await;
    drop(retained);
    ended
}

/// The first of the rule's Servers, in `MachineId` order, that holds this generation and
/// builds a push from it.
async fn builder(client: &Client, rule: &Listed) -> Option<MachineId> {
    for machine in rule
        .body
        .machines
        .iter()
        .filter(|machine| rule.holders.contains(machine))
    {
        let target = MachineTarget::from(machine);
        if let Ok(true) = client
            .supports(Some(&target), BUILD_SOURCE_HELD_RULE_CAPABILITY)
            .await
        {
            return Some(*machine);
        }
    }
    None
}

/// Deploy, for each registry rule, the digest each of its running Services' tags names now.
/// A Service no Server runs stays as it is: following a tag never starts one.
pub(super) async fn follow(
    client: &mut Client,
    cancellation: &CancellationToken,
) -> Result<Vec<DriveDeploy>, RpcError> {
    let rules: Vec<Listed> = (listed(client).await?.into_iter())
        .filter(|rule| rule.body.source.registry().is_some())
        .collect();
    if rules.is_empty() {
        return Ok(Vec::new());
    }
    let running = running(client).await?;
    let mut runs = Vec::new();
    for rule in rules {
        let mut specs = Vec::new();
        let mut proofs = RuleProofs::default();
        let mut unpinned = Vec::new();
        for service in &rule.body.services {
            if !running.contains(&(rule.body.namespace.clone(), service.name.clone())) {
                continue;
            }
            let Some(mut spec) = rule.templates.get(&service.name).cloned() else {
                continue;
            };
            let Some(tag) = tag_of(&spec.container.image) else {
                continue;
            };
            match crate::image::pin_public(tag).await {
                Ok(pinned) => spec.container.image = pinned.as_str().to_owned(),
                Err(error) => {
                    unpinned.push(format!("{}: {error}", service.name));
                    continue;
                }
            }
            proofs.insert(
                service.name.clone(),
                KeptRule {
                    proof: Box::new(RuleProof {
                        rule: rule.signed.clone(),
                        evidence: RuleEvidence::Registry,
                        claim: None,
                        reader: None,
                    }),
                    login: None,
                },
            );
            specs.push(spec);
        }
        let ended = match (specs.is_empty(), unpinned.is_empty()) {
            (true, true) => continue,
            (true, false) => {
                Ended::refused(format!("No tag could be read: {}", unpinned.join("; ")))
            }
            (false, _) => {
                let approvals = Approvals::signed(Vec::new(), proofs);
                super::deploy(
                    client,
                    &rule.body.namespace,
                    (specs, Vec::new(), std::collections::BTreeMap::new()),
                    approvals,
                    cancellation,
                )
                .await
            }
        };
        runs.push(DriveDeploy {
            namespace: rule.body.namespace.clone(),
            rule: Some(rule.body.rule),
            ended,
        });
    }
    Ok(runs)
}

/// The tag `image` names, without the digest it was pinned to; `None` for an image named
/// by digest alone.
fn tag_of(image: &str) -> Option<&str> {
    let named = image.split_once('@').map_or(image, |(named, _)| named);
    let last = named.rsplit('/').next()?;
    last.contains(':').then_some(named)
}

/// Each Service some Server runs, by its Namespace and name.
async fn running(client: &mut Client) -> Result<BTreeSet<(Namespace, ServiceName)>, RpcError> {
    let machines = client.machines().await.map_err(crate::connect::rpc_error)?;
    let live = client
        .live_services_from(&machines, EnvironmentValues::Redacted)
        .await
        .map_err(crate::connect::rpc_error)?;
    Ok(live
        .services()
        .into_iter()
        .filter(|service| {
            (service.containers.iter())
                .any(|copy| crate::deploy::is_active_runtime(&copy.as_observation().runtime))
        })
        .map(|service| (service.identity.namespace, service.identity.name))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::tag_of;

    #[test]
    fn a_tag_is_what_a_pinned_image_was_pinned_from() {
        assert_eq!(
            tag_of("ghcr.io/acme/web:1.2@sha256:abc"),
            Some("ghcr.io/acme/web:1.2")
        );
        assert_eq!(
            tag_of("localhost:5000/web:main"),
            Some("localhost:5000/web:main")
        );
        assert_eq!(tag_of("localhost:5000/web@sha256:abc"), None);
        assert_eq!(tag_of("nginx@sha256:abc"), None);
    }
}
