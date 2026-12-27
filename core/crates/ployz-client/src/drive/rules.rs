//! Handing the Servers a rule, and what the rules they hold deploy: a push to a GitHub
//! rule's branch, built by a rule Server, and the tags of a registry rule's Services.

use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};

use futures_util::{StreamExt, stream};
use ployz_build::remote::{SourceAuthority, SourceBuild};
use ployz_core::{
    BUILD_REPOSITORY_PREFIX, BUILD_SOURCE_HELD_RULE_CAPABILITY, EnvironmentValues, GithubToken,
    HoldRuleRequest, ListRulesRequest, MachineFailure, MachineId, MachineName, MachineObservation,
    MachineTarget, Namespace, RequestedServiceSpec, RpcError, RpcErrorCode, RuleId, RuleInstall,
    ServiceName,
    authority::{
        AutoDeployRule, BuildStage, CommitSha, KeptRule, RuleEvidence, RuleProof, Signed,
        rule::RuleEvent,
    },
    error_chain, op,
};
use serde::Serialize;
use tokio_util::sync::CancellationToken;
use ts_rs::TS;

use super::{DriveDeploy, Ended};
use crate::cluster::Call;
use crate::connect::Client;
use crate::deploy::{Approvals, RuleProofs};
use crate::patch::{Observed, Sighting};

pub(super) struct Push {
    pub(super) repository_id: u64,
    pub(super) branch: String,
    pub(super) commit: CommitSha,
    pub(super) reader: Option<GithubToken>,
    pub(super) staged: Option<BTreeMap<Namespace, BTreeSet<ServiceName>>>,
    pub(super) only: Option<BTreeMap<Namespace, BTreeSet<ServiceName>>>,
}

impl Push {
    fn ships(&self, namespace: &Namespace, service: &ServiceName) -> bool {
        (self.only.as_ref()).is_none_or(|only| {
            (only.get(namespace)).is_some_and(|services| services.contains(service))
        })
    }
}

/// Why a push left a Service of its rule as it was.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum LeftOut {
    /// A person stopped it, and only a person starts it again.
    Stopped,
    /// It was discarded before a build ever shipped it.
    Discarded,
    /// A person picked the image it runs, as a rollback does, after the push began.
    RolledBack,
}

/// The images a push may replace in one Environment: what each Service ran when the push
/// began, and what the push itself has built since. One that runs any other was given it by a
/// person meanwhile, and only a later push takes it off.
pub(super) struct Ran {
    replaceable: BTreeMap<ServiceName, BTreeSet<String>>,
    picked: BTreeSet<ServiceName>,
}

impl Ran {
    fn at(began: Option<&Observed>, rule: &AutoDeployRule) -> Self {
        let ran = |service: &ServiceName| {
            let image = began?.newest_image(&rule.namespace, service)?;
            Some((service.clone(), BTreeSet::from([image.to_owned()])))
        };
        Self {
            replaceable: (rule.services.iter())
                .filter_map(|service| ran(&service.name))
                .collect(),
            picked: BTreeSet::new(),
        }
    }

    fn rolled_back(&self) -> impl Iterator<Item = (ServiceName, LeftOut)> {
        (self.picked.iter()).map(|service| (service.clone(), LeftOut::RolledBack))
    }

    /// Take each Service a person picked the image of out of `ships`. What can't be told ships.
    pub(super) async fn leave_picked(
        &mut self,
        client: &mut Client,
        namespace: &Namespace,
        ships: &mut BTreeSet<ServiceName>,
    ) {
        let Ok(live) = crate::patch::read_live(client).await else {
            return;
        };
        for (service, images) in &self.replaceable {
            if (live.newest_image(namespace, service)).is_some_and(|now| !images.contains(now))
                && ships.remove(service)
            {
                self.picked.insert(service.clone());
            }
        }
    }
}

/// Every rule a client drafts the next generation from.
#[derive(Clone, Debug, Default)]
pub struct HeldRules {
    /// The newest generation of each, ended ones too.
    pub rules: Vec<RuleInstall>,
    /// The Servers that didn't say which they hold.
    pub silent: BTreeSet<MachineId>,
}

/// Where one signed rule is held once a drive handed it to every Server it names.
#[derive(Debug, Serialize, TS)]
pub struct RuleHandedOut {
    pub rule: RuleId,
    pub generation: u64,
    /// The branch whose pushes it deploys; `None` for a registry rule.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub branch: Option<RuleBranch>,
    pub held: BTreeSet<MachineId>,
    /// Every Server the rule names that doesn't hold it, those the Cluster lists first. One
    /// that comes back takes it from the others.
    pub missed: Vec<RuleMissed>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, TS)]
pub struct RuleBranch {
    pub repository_id: u64,
    pub branch: String,
}

/// A rule the Servers hold that deploys each push to `source`, and what it deploys: names
/// only, never a spec.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, TS)]
pub struct PushRule {
    pub rule: RuleId,
    pub namespace: Namespace,
    pub source: RuleBranch,
    /// `owner/name`, as the person who signed the rule read it.
    pub repository: String,
    pub services: Vec<ServiceName>,
}

/// A Server that didn't take a rule that names it.
#[derive(Debug, Serialize, TS)]
pub struct RuleMissed {
    pub machine: MachineId,
    /// `None` for one the Cluster no longer lists.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub name: Option<MachineName>,
    pub message: String,
}

/// The most rules one hand-off brings, and the most Servers one rule may name.
pub(crate) const MOST_RULES: usize = 16;
const MOST_SERVERS: usize = 1024;
/// How many Servers are handed a rule at once. Only a request in flight holds its own copy
/// of the rule.
const HANDED_AT_ONCE: usize = 8;
/// How many times a push builds when people keep signing its rule again meanwhile.
const PUSH_ATTEMPTS: usize = 3;
/// How many Servers are asked for their rules at once.
const READ_AT_ONCE: usize = 8;

/// Each of `installs` with its parsed body, refusing them all when one can't be handed out.
/// No refusal quotes a body, which can hold a person's values.
fn parsed(installs: Vec<RuleInstall>) -> Result<Vec<(RuleInstall, AutoDeployRule)>, RpcError> {
    if installs.len() > MOST_RULES {
        return Err(RpcError::invalid_argument(format!(
            "This hand-off brings {} automatic deploy rules, and one may bring at most {MOST_RULES}.",
            installs.len()
        )));
    }
    (installs.into_iter().enumerate())
        .map(|(index, install)| {
            let body = install.rule.open().map_err(|_| {
                RpcError::invalid_argument(format!(
                    "rules[{index}]: its signed body isn't an automatic deploy rule this version reads"
                ))
            })?;
            if body.machines.len() > MOST_SERVERS {
                return Err(RpcError::invalid_argument(format!(
                    "rules[{index}] names {} Servers, and one rule may name at most {MOST_SERVERS}.",
                    body.machines.len()
                )));
            }
            Ok((install, body))
        })
        .collect()
}

/// Hand each of `installs` to every Server it names that the Cluster lists.
pub(crate) async fn hand_out(
    client: &mut Client,
    installs: Vec<RuleInstall>,
) -> Result<Vec<RuleHandedOut>, RpcError> {
    let installs = parsed(installs)?;
    let names: BTreeMap<MachineId, MachineName> = (client.machines().await)
        .map_err(crate::connect::rpc_error)?
        .into_iter()
        .map(|observed| (observed.machine.id, observed.machine.name))
        .collect();
    let mut handed_out = Vec::new();
    for (install, body) in &installs {
        let (listed, unlisted): (Vec<MachineId>, Vec<MachineId>) =
            (body.machines.iter()).partition(|machine| names.contains_key(machine));
        let mut answers = stream::iter(listed)
            .map(|machine| {
                let mut client = client.clone();
                async move {
                    let target = MachineTarget::from(&machine);
                    let request = HoldRuleRequest {
                        install: install.clone(),
                    };
                    let call = Call::converging()
                        .to(&target)
                        .budget(crate::connect::target_read_timeout());
                    (machine, client.call::<op::HoldRule>(request, call).await)
                }
            })
            .buffer_unordered(HANDED_AT_ONCE);
        let mut held = BTreeSet::new();
        let mut missed = Vec::new();
        while let Some((machine, answer)) = answers.next().await {
            match answer {
                Ok(_) => {
                    held.insert(machine);
                }
                Err(error) => missed.push(RuleMissed {
                    machine,
                    name: names.get(&machine).cloned(),
                    message: error_chain::row(&error),
                }),
            }
        }
        missed.sort_by_key(|missed| missed.machine);
        missed.extend(unlisted.into_iter().map(|machine| RuleMissed {
            machine,
            name: None,
            message: "The Cluster doesn't list this Server.".to_owned(),
        }));
        handed_out.push(RuleHandedOut {
            rule: body.rule,
            generation: body.generation,
            branch: body.source.github().map(|source| RuleBranch {
                repository_id: source.repository_id,
                branch: source.branch.clone(),
            }),
            held,
            missed,
        });
    }
    Ok(handed_out)
}

/// One rule's newest generation the Servers hold, with its Services' specs, and the
/// Servers that answered with exactly it.
struct Listed {
    signed: Signed<AutoDeployRule>,
    body: AutoDeployRule,
    templates: BTreeMap<ServiceName, RequestedServiceSpec>,
    holders: BTreeSet<MachineId>,
}

/// What each Server answered when asked for its rules, in Cluster order.
pub(super) struct Answers {
    pub(super) machines: Vec<MachineObservation>,
    pub(super) held: Vec<(MachineId, Vec<RuleInstall>)>,
    pub(super) failures: Vec<MachineFailure<RpcError>>,
}

/// Ask every Server for the rules it holds, refusing when none answers. One too old to hold
/// rules has none, which is an answer.
pub(super) async fn ask_all(client: &mut Client) -> Result<Answers, RpcError> {
    ask_all_but(client, &BTreeSet::new()).await
}

/// [`ask_all`], without waiting on the Servers in `silent` again.
async fn ask_all_but(
    client: &mut Client,
    silent: &BTreeSet<MachineId>,
) -> Result<Answers, RpcError> {
    let machines = client.machines().await.map_err(crate::connect::rpc_error)?;
    let ids: Vec<MachineId> = (machines.iter().map(|machine| machine.machine.id))
        .filter(|machine| !silent.contains(machine))
        .collect();
    let mut answers_in_cluster_order = stream::iter(ids)
        .map(|machine| {
            let mut client = client.clone();
            async move {
                let target = MachineTarget::from(&machine);
                let call = Call::read()
                    .to(&target)
                    .budget(crate::connect::target_read_timeout());
                let answer = client
                    .call::<op::ListRules>(ListRulesRequest {}, call)
                    .await;
                (machine, answer)
            }
        })
        .buffered(READ_AT_ONCE);
    let (mut held, mut failures) = (Vec::new(), Vec::new());
    while let Some((machine_id, answer)) = answers_in_cluster_order.next().await {
        match answer {
            Ok(answer) => held.push((machine_id, answer.rules)),
            Err(error) => {
                tracing::warn!(%error, machine = %machine_id, "could not list a Server's rules");
                let error = crate::connect::rpc_error(error);
                failures.push(MachineFailure { machine_id, error });
            }
        }
    }
    drop(answers_in_cluster_order);
    let old = |failure: &MachineFailure<RpcError>| failure.error.code == RpcErrorCode::Unsupported;
    if held.is_empty() && !failures.iter().all(old) {
        return Err(RpcError::unavailable(
            "No Server answered when asked for its automatic deploy rules.",
        ));
    }
    Ok(Answers {
        machines,
        held,
        failures,
    })
}

/// The live rules any answering Server holds, but preview rules.
async fn listed(client: &mut Client) -> Result<Vec<Listed>, RpcError> {
    Ok((newest(ask_all(client).await?.held).into_iter())
        .filter(|listed| !listed.body.ended && listed.body.preview.is_none())
        .collect())
}

/// Every rule a Server holds. The Servers in `silent` just failed to answer another read, so
/// they aren't waited on again.
pub(crate) async fn held(
    client: &mut Client,
    silent: BTreeSet<MachineId>,
) -> Result<HeldRules, RpcError> {
    let answers = ask_all_but(client, &silent).await?;
    let unanswered = (answers.failures.iter())
        .filter(|failure| failure.error.code != RpcErrorCode::Unsupported)
        .map(|failure| failure.machine_id);
    Ok(HeldRules {
        silent: silent.into_iter().chain(unanswered).collect(),
        rules: (newest(answers.held).into_iter())
            .map(|listed| RuleInstall {
                rule: listed.signed,
                templates: listed.templates,
            })
            .collect(),
    })
}

/// The newest generation of each rule in `held`, with the Servers that answered with exactly
/// it.
fn newest(held: Vec<(MachineId, Vec<RuleInstall>)>) -> Vec<Listed> {
    let mut rules: BTreeMap<RuleId, Listed> = BTreeMap::new();
    for (machine, installs) in held {
        for install in installs {
            let Ok(body) = install.rule.open() else {
                continue;
            };
            let listed = Listed {
                signed: install.rule,
                templates: install.templates,
                holders: BTreeSet::from([machine]),
                body,
            };
            match rules.entry(listed.body.rule) {
                Entry::Vacant(entry) => {
                    entry.insert(listed);
                }
                Entry::Occupied(mut entry) => {
                    let known = entry.get_mut();
                    let order =
                        |body: &AutoDeployRule| (body.generation, body.ended, body.issued_at);
                    if order(&listed.body) > order(&known.body) {
                        *known = listed;
                    } else if listed.signed == known.signed {
                        known.holders.insert(machine);
                    }
                }
            }
        }
    }
    rules.into_values().collect()
}

/// The branch whose pushes `rule` deploys, if it deploys any.
pub(super) fn pushed_from(rule: &AutoDeployRule) -> Option<RuleBranch> {
    let source = rule.source.github()?;
    (source.events.contains(&RuleEvent::Push)).then(|| RuleBranch {
        repository_id: source.repository_id,
        branch: source.branch.clone(),
    })
}

/// The rules the Servers hold that deploy pushes, so a caller hands a token for a repository
/// only to Servers whose rule a key they trust signed.
pub(super) async fn push_rules(client: &mut Client) -> Result<Vec<PushRule>, RpcError> {
    Ok((listed(client).await?.into_iter())
        .filter_map(|Listed { body, .. }| {
            Some(PushRule {
                rule: body.rule,
                source: pushed_from(&body)?,
                repository: body.source.github()?.repository.clone(),
                services: (body.services.iter())
                    .map(|service| service.name.clone())
                    .collect(),
                namespace: body.namespace,
            })
        })
        .collect())
}

/// The Services of `namespace` a rule deploys by itself.
pub(crate) async fn ruled(
    client: &mut Client,
    namespace: &Namespace,
) -> Result<BTreeSet<ServiceName>, RpcError> {
    Ok((listed(client).await?.into_iter())
        .filter(|rule| rule.body.namespace == *namespace)
        .flat_map(|rule| rule.body.services)
        .map(|service| service.name)
        .collect())
}

/// Build and deploy `push` under each rule the Servers hold for its branch.
pub(super) async fn push(
    client: &mut Client,
    push: &Push,
    cancellation: &CancellationToken,
) -> Result<Vec<DriveDeploy>, RpcError> {
    let mut runs = Vec::new();
    let mut asking = client.clone();
    let (rules, began) = tokio::join!(listed(client), crate::patch::read_live(&mut asking));
    let began = began.ok();
    for mut rule in rules? {
        let namespace = rule.body.namespace.clone();
        if !pushed_from(&rule.body).is_some_and(|source| {
            source.repository_id == push.repository_id && source.branch == push.branch
        }) || !(rule.body.services.iter()).any(|service| push.ships(&namespace, &service.name))
        {
            continue;
        }
        let mut ran = Ran::at(began.as_ref(), &rule.body);
        let mut attempt = 1;
        let run = loop {
            let mut left_out = left_out(client, &rule.body, push.staged.as_ref()).await;
            left_out.retain(|service, _| push.ships(&namespace, service));
            left_out.extend(ran.rolled_back());
            let ended = Box::pin(built(
                client,
                (&rule, &left_out),
                push,
                &mut ran,
                cancellation,
            ))
            .await;
            left_out.extend(ran.rolled_back());
            let run = DriveDeploy {
                namespace: rule.body.namespace.clone(),
                rule: Some(rule.body.rule),
                ended,
                left_out,
            };
            if run.ended.landed() || attempt == PUSH_ATTEMPTS || cancellation.is_cancelled() {
                break run;
            }
            match signed_since(client, &rule.body).await {
                Some(newer) => rule = newer,
                None => break run,
            }
            attempt += 1;
        };
        runs.push(run);
    }
    Ok(runs)
}

/// The generation of `rule` a person signed since it was read. The Servers refuse what was
/// built under the one before, and nobody pushes the commit again.
async fn signed_since(client: &mut Client, rule: &AutoDeployRule) -> Option<Listed> {
    let held = listed(client).await.ok()?;
    (held.into_iter())
        .find(|now| now.body.rule == rule.rule && now.body.generation > rule.generation)
}

/// The Services of `rule` a push leaves as they are. `staged` names what is staged in each
/// Environment, `None` when nobody can say. Whatever can't be told ships, as the rule says, and
/// so does one that ran only on a Server that left.
async fn left_out(
    client: &mut Client,
    rule: &AutoDeployRule,
    staged: Option<&BTreeMap<Namespace, BTreeSet<ServiceName>>>,
) -> BTreeMap<ServiceName, LeftOut> {
    let Ok(live) = crate::patch::read_live(client).await else {
        return BTreeMap::new();
    };
    let mut left_out = BTreeMap::new();
    let mut nowhere = Vec::new();
    for service in &rule.services {
        match live.sighting(&rule.namespace, &service.name) {
            Sighting::Stopped => {
                left_out.insert(service.name.clone(), LeftOut::Stopped);
            }
            Sighting::Nowhere => nowhere.push(&service.name),
            Sighting::Present | Sighting::Unknown => {}
        }
    }
    let Some(staged) = staged.filter(|_| !nowhere.is_empty()) else {
        return left_out;
    };
    let staged = staged.get(&rule.namespace);
    let kept = crate::lost::Copies::read(client, &live).await;
    for name in nowhere {
        if !staged.is_some_and(|staged| staged.contains(name)) && !kept.ran(&rule.namespace, name) {
            left_out.insert(name.clone(), LeftOut::Discarded);
        }
    }
    left_out
}

/// Have one rule Server build each Service of `rule` that builds, then deploy every Service
/// of the rule at that build, each carrying the proof the build Server issued. Those `push`
/// doesn't ship, in `left_out`, or picked since `ran` was read stay as they are.
async fn built(
    client: &mut Client,
    (rule, left_out): (&Listed, &BTreeMap<ServiceName, LeftOut>),
    push: &Push,
    ran: &mut Ran,
    cancellation: &CancellationToken,
) -> Ended {
    let ships: Vec<_> = (rule.body.services.iter())
        .filter(|service| push.ships(&rule.body.namespace, &service.name))
        .filter(|service| !left_out.contains_key(&service.name))
        .collect();
    if ships.is_empty() {
        return Ended::Unchanged {
            left_behind: BTreeSet::new(),
        };
    }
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
        .filter(|service| {
            (ships.iter())
                .any(|ship| *ship.image_from.as_ref().unwrap_or(&ship.name) == service.name)
        })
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
    let specs = (ships.into_iter())
        .filter_map(|service| {
            let image = images.get(service.image_from.as_ref().unwrap_or(&service.name))?;
            if let Some(replaceable) = ran.replaceable.get_mut(&service.name) {
                replaceable.insert(image.clone());
            }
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
        Some(ran),
        None,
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
        let followed: Vec<_> = (rule.body.services.iter())
            .filter(|service| {
                running.contains(&(rule.body.namespace.clone(), service.name.clone()))
            })
            .filter_map(|service| {
                let spec = rule.templates.get(&service.name)?;
                Some((service, spec.clone(), tag_of(&spec.container.image)?))
            })
            .collect();
        let pinned = futures_util::future::join_all(
            (followed.iter()).map(|(.., tag)| crate::image::pin_image(client, tag)),
        )
        .await;
        for ((service, mut spec, _), pinned) in followed.into_iter().zip(pinned) {
            match pinned {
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
                    None,
                    None,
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
            left_out: BTreeMap::new(),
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
#[path = "push_tests.rs"]
mod push_tests;

#[cfg(test)]
mod tests {
    use std::{
        collections::{BTreeMap, BTreeSet},
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
    };

    use ployz_core::{
        HeldRules, Machine, MachineId, MachineList, MachineObservation, MembershipObservation,
        Namespace, RpcError, RpcErrorCode, RpcRequestBody, RpcResponse, RuleHeld, RuleId,
        RuleInstall, SealingPublicKey,
        authority::{
            AutoDeployRule, Signed, Signer, SignerKey, Timestamp,
            rule::{RegistrySource, RuleSource},
        },
    };
    use tokio_util::sync::CancellationToken;

    use super::super::{Drive, drive};
    use super::tag_of;
    use crate::{connect::Client, global_fixtures::machine};

    fn install(machines: Vec<MachineId>) -> RuleInstall {
        let signer = Signer::from_seed(&[7; 32]);
        let rule = AutoDeployRule {
            cluster: SealingPublicKey::from_bytes([9; 32]),
            rule: RuleId::from_bytes([5; 16]),
            generation: 3,
            namespace: Namespace::parse("app").unwrap(),
            machines,
            source: RuleSource::Registry(RegistrySource {
                host: "docker.io".into(),
                repository: "library/nginx".into(),
            }),
            services: Vec::new(),
            issued_at: Timestamp::now(),
            ended: false,
            signer: SignerKey::Device(signer.public().into()),
            proposal: None,
            preview: None,
        };
        RuleInstall {
            rule: Signed::sign(&rule, &signer).unwrap(),
            templates: BTreeMap::new(),
        }
    }

    /// A client of a Cluster of `servers`, each answering with `answer` when it is handed a rule
    /// or asked for its own.
    async fn cluster<F, Fut>(servers: &[Machine], answer: F) -> Client
    where
        F: Fn(MachineId) -> Fut + Clone + Send + Sync + 'static,
        Fut: Future<Output = RpcResponse> + Send + 'static,
    {
        let machines: Vec<_> = (servers.iter().cloned())
            .map(|server| MachineObservation::new(server, MembershipObservation::Up))
            .collect();
        crate::connect::test_support::fleet_client(
            crate::context::Connection::tcp("127.0.0.1:1".parse().unwrap()),
            &servers.iter().map(|server| server.id).collect::<Vec<_>>(),
            move |target, rpc: tonic::Request<ployz_core::OpaquePayload>| {
                let (machines, answer) = (machines.clone(), answer.clone());
                async move {
                    #[expect(
                        clippy::wildcard_enum_match_arm,
                        reason = "a rule alone deploys nothing"
                    )]
                    let response = match rpc.into_inner().decode_request().unwrap().body {
                        RpcRequestBody::ListMachines(_) => RpcResponse::from(MachineList {
                            enrollment: None,
                            machines,
                        }),
                        RpcRequestBody::HoldRule(_) | RpcRequestBody::ListRules(_) => {
                            answer(target).await
                        }
                        other => panic!("unexpected on {target}: {other:?}"),
                    };
                    Ok(tonic::Response::new(response.encode().unwrap()))
                }
            },
        )
        .await
    }

    #[tokio::test(start_paused = true)]
    async fn a_rule_goes_to_every_server_it_names_and_each_one_it_missed_is_named_with_why() {
        let [takes, refuses, silent, other] = [('a', "s1"), ('b', "s2"), ('c', "s3"), ('d', "s4")]
            .map(|(hex, name)| machine(hex, name));
        let gone = MachineId::parse("0".repeat(32)).unwrap();
        let (refusing, hanging, unnamed) = (refuses.id, silent.id, other.id);
        let mut client = cluster(
            &[takes.clone(), refuses.clone(), silent.clone(), other],
            move |target| async move {
                assert_ne!(target, unnamed);
                if target == hanging {
                    std::future::pending::<()>().await;
                }
                match target == refusing {
                    true => {
                        RpcResponse::from(RpcError::invalid_argument("no trusted key signed it"))
                    }
                    false => RpcResponse::from(RuleHeld { generation: 3 }),
                }
            },
        )
        .await;

        let rules = vec![install(vec![gone, takes.id, refuses.id, silent.id])];
        let report = drive(
            &mut client,
            Drive::Rules { rules },
            &CancellationToken::new(),
        )
        .await
        .unwrap();
        assert!(report.deploys.is_empty());
        let [handed_out] = &report.rules[..] else {
            panic!("one rule was brought: {:?}", report.rules);
        };
        assert_eq!(handed_out.held, BTreeSet::from([takes.id]));
        assert_eq!(
            (handed_out.missed.iter())
                .map(|missed| (
                    missed.machine,
                    missed.name.as_ref().map(ToString::to_string)
                ))
                .collect::<Vec<_>>(),
            [
                (refuses.id, Some("s2".to_owned())),
                (silent.id, Some("s3".to_owned())),
                (gone, None),
            ]
        );
        let [refused, unanswered, unlisted] = &handed_out.missed[..] else {
            unreachable!("three were just named");
        };
        assert!(refused.message.contains("no trusted key signed it"));
        assert!(!unanswered.message.is_empty());
        assert_eq!(unlisted.message, "The Cluster doesn't list this Server.");
    }

    /// Two people each signed a change while the Servers that took the other's were off. Every
    /// reader picks the one the Servers pick, whichever of them answers first.
    #[test]
    fn of_two_rules_of_one_generation_the_end_holds_else_the_one_signed_last() {
        let [one, other] = [('a', "s1"), ('b', "s2")].map(|(hex, name)| machine(hex, name).id);
        let signed = |at: u64, ended| {
            let signer = Signer::from_seed(&[7; 32]);
            let mut install = install(vec![one, other]);
            let mut rule = install.rule.open().unwrap();
            rule.issued_at = Timestamp::from_millis(at).unwrap();
            rule.ended = ended;
            install.rule = Signed::sign(&rule, &signer).unwrap();
            install
        };
        let (at, later) = (1_800_000_000_000, 1_800_000_000_001);
        for (loses, holds) in [
            (signed(at, false), signed(later, false)),
            (signed(later, false), signed(at, true)),
        ] {
            for answers in [[&loses, &holds], [&holds, &loses]] {
                let [first, second] = answers.map(|install| vec![install.clone()]);
                let [picked] = &super::newest(vec![(one, first), (other, second)])[..] else {
                    panic!("they are one rule");
                };
                assert_eq!(picked.signed, holds.rule);
            }
        }
    }

    /// An agent's `service_ship` reads the rules while its caller waits, which gives up in a minute.
    #[tokio::test(start_paused = true)]
    async fn reading_the_rules_soon_gives_up_on_a_silent_server() {
        let [silent, answers, mute] =
            [('a', "s1"), ('b', "s2"), ('c', "s3")].map(|(hex, name)| machine(hex, name));
        let answering = answers.id;
        let mut client = cluster(&[silent, answers, mute], move |target| async move {
            if target != answering {
                std::future::pending::<()>().await;
            }
            RpcResponse::from(HeldRules {
                rules: vec![install(vec![target])],
            })
        })
        .await;

        let soon = std::time::Duration::from_secs(15);
        let rules = tokio::time::timeout(soon, super::listed(&mut client)).await;
        assert_eq!(rules.expect("it gave up").unwrap().len(), 1);
    }

    /// A person is told of each Server that may hold a rule nobody read. One too old to hold
    /// any isn't one, and a Cluster of old Servers holds none.
    #[tokio::test(start_paused = true)]
    async fn a_silent_server_is_named_and_waited_on_once_and_an_old_one_holds_no_rule() {
        let [known, mute, old, holds] = [('a', "s1"), ('b', "s2"), ('c', "s3"), ('d', "s4")]
            .map(|(hex, name)| machine(hex, name));
        let (off, hanging, holding) = (known.id, mute.id, holds.id);
        let answer = move |target| async move {
            assert_ne!(target, off, "another read just waited for it");
            if target == hanging {
                std::future::pending::<()>().await;
            }
            match target == holding {
                true => RpcResponse::from(HeldRules {
                    rules: vec![install(vec![target])],
                }),
                false => RpcResponse::from(RpcError::unsupported("it predates rules")),
            }
        };
        let mut client = cluster(&[known, mute, old.clone(), holds], answer).await;
        let held = super::held(&mut client, BTreeSet::from([off])).await;
        let held = held.unwrap();
        assert_eq!(held.rules.len(), 1);
        assert_eq!(held.silent, BTreeSet::from([off, hanging]));

        let mut client = cluster(&[old], answer).await;
        let held = super::held(&mut client, BTreeSet::new()).await.unwrap();
        assert!(held.rules.is_empty() && held.silent.is_empty(), "{held:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_rule_naming_many_servers_goes_only_to_those_the_cluster_lists_a_few_at_a_time() {
        let servers: Vec<_> = ('0'..='9')
            .chain('a'..='f')
            .map(|hex| machine(hex, &format!("s{hex}")))
            .collect();
        let calls = Arc::new((
            AtomicUsize::new(0),
            AtomicUsize::new(0),
            AtomicUsize::new(0),
        ));
        let seen = Arc::clone(&calls);
        let mut client = cluster(&servers, move |_| {
            let seen = Arc::clone(&seen);
            async move {
                let (total, now, most) = &*seen;
                total.fetch_add(1, Ordering::SeqCst);
                most.fetch_max(now.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                now.fetch_sub(1, Ordering::SeqCst);
                RpcResponse::from(RuleHeld { generation: 3 })
            }
        })
        .await;

        let unlisted = (1..=900_u32).map(|n| MachineId::parse(format!("{n:032x}")).unwrap());
        let named: BTreeSet<_> = (servers.iter().map(|server| server.id))
            .chain(unlisted)
            .collect();
        let report = drive(
            &mut client,
            Drive::Rules {
                rules: vec![install(named.into_iter().collect())],
            },
            &CancellationToken::new(),
        )
        .await
        .unwrap();
        let [handed_out] = &report.rules[..] else {
            panic!("one rule was brought: {:?}", report.rules);
        };
        assert_eq!((handed_out.held.len(), handed_out.missed.len()), (16, 900));
        let (total, _, most) = &*calls;
        assert_eq!(total.load(Ordering::SeqCst), 16);
        assert!(most.load(Ordering::SeqCst) <= super::HANDED_AT_ONCE);
    }

    #[tokio::test(start_paused = true)]
    async fn a_drive_that_asks_nothing_or_too_much_or_brings_a_broken_rule_is_refused_whole() {
        let server = machine('a', "s1");
        let mut client = cluster(std::slice::from_ref(&server), |target| async move {
            panic!("{target} was handed a rule of a refused drive")
        })
        .await;
        let mut broken = install(vec![server.id]);
        broken.rule.body = r#"{"namespace":"PRIVATE"}"#.into();
        let many = (1..=2_600_u32).map(|n| MachineId::parse(format!("{n:032x}")).unwrap());
        let nothing = Drive::Signed {
            namespace: Namespace::parse("app").unwrap(),
            specs: Vec::new(),
            versions: Vec::new(),
            removals: Vec::new(),
            first_copies: BTreeMap::new(),
            patch: None,
            after: Vec::new(),
        };
        let rules = |rules| Drive::Rules { rules };
        for (ask, why) in [
            (nothing, "nothing to deploy or remove"),
            (rules(vec![install(vec![server.id]); 17]), "at most 16"),
            (rules(vec![install(many.collect())]), "names 2600 Servers"),
            (rules(vec![install(vec![server.id]), broken]), "rules[1]"),
        ] {
            let refused = drive(&mut client, ask, &CancellationToken::new())
                .await
                .unwrap_err();
            assert_eq!(refused.code, RpcErrorCode::InvalidArgument);
            assert!(refused.message.contains(why), "{}", refused.message);
            assert!(!refused.message.contains("PRIVATE"), "{}", refused.message);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_deploy_names_a_silent_server_that_may_still_run_an_old_copy() {
        use crate::global_fixtures::{replicated_copy, running_on};
        let [answers, silent] = [('a', "s1"), ('b', "s2")].map(|(hex, name)| machine(hex, name));
        let (spec, resolved) = replicated_copy(1);
        let mut copy = running_on(&answers, 'c');
        copy.try_update(|parts| parts.resolved_spec = resolved)
            .unwrap();
        let machines = [&answers, &silent]
            .map(|server| MachineObservation::new(server.clone(), MembershipObservation::Up));
        let away = silent.id;
        let mut client = crate::connect::test_support::fleet_client(
            crate::context::Connection::tcp("127.0.0.1:1".parse().unwrap()),
            &[answers.id, silent.id],
            move |target, rpc: tonic::Request<ployz_core::OpaquePayload>| {
                let (machines, copy) = (machines.clone(), copy.clone());
                async move {
                    if target == away {
                        std::future::pending::<()>().await;
                    }
                    #[expect(
                        clippy::wildcard_enum_match_arm,
                        reason = "a plan that changes nothing needs only the copies"
                    )]
                    let response = match rpc.into_inner().decode_request().unwrap().body {
                        RpcRequestBody::ListMachines(_) => RpcResponse::from(MachineList {
                            enrollment: None,
                            machines: machines.into(),
                        }),
                        RpcRequestBody::ListContainers(_) => {
                            RpcResponse::from(ployz_core::ContainerList {
                                containers: vec![copy],
                            })
                        }
                        _ => return Err(tonic::Status::unimplemented("an older daemon")),
                    };
                    Ok(tonic::Response::new(response.encode().unwrap()))
                }
            },
        )
        .await;
        let scaled_down = Drive::Signed {
            namespace: Namespace::parse("app").unwrap(),
            specs: vec![spec],
            versions: Vec::new(),
            removals: Vec::new(),
            first_copies: BTreeMap::new(),
            patch: None,
            after: Vec::new(),
        };
        let report = drive(&mut client, scaled_down, &CancellationToken::new())
            .await
            .unwrap();
        let [deploy] = &report.deploys[..] else {
            panic!("one deploy: {report:?}");
        };
        let super::Ended::Unchanged { left_behind } = &deploy.ended else {
            panic!("s1 already runs it: {deploy:?}");
        };
        assert_eq!(*left_behind, BTreeSet::from([silent.id]));
    }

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
