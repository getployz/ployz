use std::collections::{BTreeMap, BTreeSet};

use ployz_core::authority::{
    AutoDeployRule, BuildStage, CommitAuthority, RuleBodyDigest, SelectedCommit, Signed,
    rule::Builder,
};
use ployz_core::config::{SavedEnvironmentIntent, SavedServiceIntent, ServiceSource};
use ployz_core::{Namespace, RequestedServiceSpec, RpcError, ServiceName};
use serde::{Deserialize, Serialize};
use serde_json::json;
use ts_rs::TS;

use super::TargetNode;
use crate::build::VerifiedClaim;
use crate::error;
use crate::id::{CommitSha, DeploymentId, EnvironmentId};
use crate::storage::{Tx, json_text, name_of};

/// Why a pick that reused a verified image failed: no Server held it any more. The next
/// pick of the commit builds it again, with a new approval.
pub const IMAGE_GONE: &str =
    "Its image of this commit is gone from your servers. Deploy the version again to build it.";

/// A commit a person picked for a Git Service, and what deploying it takes.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct Pick {
    /// The Service that builds it, by the name it runs under.
    pub builder_service: ServiceName,
    pub commit: CommitSha,
    /// The commit the builder runs now, when a Deployment applied one.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub running: Option<CommitSha>,
    /// Each Service that runs its build, by the name it runs under: the builder, and each
    /// Service that runs its image.
    pub run_services: Vec<ServiceName>,
    /// Whether the Deploy's tap signs a pick of it. Not for Services that run unsigned,
    /// nor when an image a Server verified for this commit, under the rule as it stands,
    /// covers every Service that runs it.
    pub signs: bool,
    /// Whether the automatic deploy rule needs a new generation in the same tap: it is
    /// ended, pins an older builder than this release, or doesn't build each of
    /// `run_services` from the builder.
    pub refresh: bool,
    /// Whether the builder's Auto-deploy is on: its branch's next push replaces the pick.
    pub auto_deploy: bool,
}

pub(crate) struct Picked {
    pub(crate) pick: Pick,
    reuse: Option<DeploymentId>,
}

pub(crate) fn picks(
    tx: &mut dyn Tx,
    (environment, organization, namespace): (&EnvironmentId, &str, &Namespace),
    saved: &SavedEnvironmentIntent,
    (nodes, target): (&[TargetNode], &[RequestedServiceSpec]),
    at: &BTreeMap<ServiceName, CommitSha>,
) -> Result<Vec<Picked>, RpcError> {
    if at.is_empty() {
        return Ok(Vec::new());
    }
    let stored = crate::auto_rule::stored(tx, environment)?;
    let free = super::versions::free_builds(
        tx,
        (environment, organization, namespace),
        saved,
        (nodes, target),
    )?;
    let shipped: BTreeSet<&ServiceName> = target.iter().map(|spec| &spec.name).collect();
    let mut picked: Vec<Picked> = Vec::new();
    for (named, commit) in at {
        let producer = producer(saved, named)?;
        let builder = producer.config.private_dns.clone();
        if picked
            .iter()
            .any(|earlier| earlier.pick.builder_service == builder)
        {
            return Err(error::invalid(
                format!("Pick one version of {builder}'s build"),
                json!({ "service": named }),
            ));
        }
        let run_services: Vec<ServiceName> = std::iter::once(builder.clone())
            .chain(
                (saved.services.iter())
                    .filter(|other| {
                        other.config.source.image_from() == Some(producer.lineage_id.as_str())
                    })
                    .map(|other| other.config.private_dns.clone()),
            )
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        if let Some(missing) = run_services.iter().find(|name| !shipped.contains(name)) {
            return Err(error::invalid(
                format!("This deploy doesn't ship {missing}. Deploy it with {named}."),
                json!({ "service": missing }),
            ));
        }
        let (rule, body) = building(&stored, &builder).unzip();
        let approved = rule
            .as_ref()
            .filter(|rule| !rule.ended)
            .map_or_else(Vec::new, |rule| {
                crate::auto_rule::approved(rule, namespace, saved, target)
            });
        let unsigned = run_services.iter().all(|name| free.contains(name));
        let refresh = !unsigned
            && (rule
                .as_ref()
                .is_none_or(|rule| stale(rule) || !rule.builds_for(&builder, &run_services))
                || !run_services.iter().all(|name| approved.contains(name)));
        let reuse = match (&rule, body, unsigned || refresh) {
            (Some(rule), Some(body), false) => verified(
                tx,
                environment,
                (rule, body),
                (&builder, commit),
                &run_services,
            )?,
            _ => None,
        };
        picked.push(Picked {
            pick: Pick {
                running: running(tx, environment, producer)?,
                auto_deploy: crate::policy::load(tx, environment, &producer.id)?.auto_deploy,
                signs: !unsigned && reuse.is_none(),
                builder_service: builder,
                commit: commit.clone(),
                run_services,
                refresh,
            },
            reuse,
        });
    }
    Ok(picked)
}

/// The kept rule that builds `builder`, preferring one that hasn't ended, with its body's
/// digest.
fn building(
    stored: &[Signed<AutoDeployRule>],
    builder: &ServiceName,
) -> Option<(AutoDeployRule, RuleBodyDigest)> {
    let opened: Vec<(AutoDeployRule, RuleBodyDigest)> = (stored.iter())
        .filter_map(|signed| {
            Some((
                crate::auto_rule::opened(signed)?,
                RuleBodyDigest::of(signed),
            ))
        })
        .filter(|(rule, _)| rule.service(builder).is_some())
        .collect();
    let live = opened.iter().position(|(rule, _)| !rule.ended);
    let at = live.or_else(|| opened.len().checked_sub(1))?;
    opened.into_iter().nth(at)
}

fn stale(rule: &AutoDeployRule) -> bool {
    rule.ended
        || rule.preview.is_some()
        || rule
            .source
            .github()
            .is_none_or(|github| github.builder != Builder::pinned())
}

fn producer<'a>(
    saved: &'a SavedEnvironmentIntent,
    named: &ServiceName,
) -> Result<&'a SavedServiceIntent, RpcError> {
    let find = |matches: &dyn Fn(&SavedServiceIntent) -> bool| {
        saved.services.iter().find(|service| matches(service))
    };
    let unbuilt = || {
        error::invalid(
            format!("{named} doesn't build from a repository, so it has no commit to pick"),
            json!({ "service": named }),
        )
    };
    let service =
        find(&|service| service.slug == named.as_str() || service.config.private_dns == *named)
            .ok_or_else(|| {
                error::invalid(
                    format!("No Service {named} in this Environment"),
                    json!({ "service": named }),
                )
            })?;
    let producer = match service.config.source.image_from() {
        Some(lineage) => find(&|other| other.lineage_id == lineage).ok_or_else(unbuilt)?,
        None => service,
    };
    match producer.config.source {
        ServiceSource::Git { .. } => Ok(producer),
        ServiceSource::Empty { .. }
        | ServiceSource::Image { .. }
        | ServiceSource::ImageFrom { .. } => Err(unbuilt()),
    }
}

fn running(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
    service: &SavedServiceIntent,
) -> Result<Option<CommitSha>, RpcError> {
    let rows = tx.query(
        "SELECT b.commit_sha FROM config_build b \
         JOIN config_applied a ON a.deployment_id = b.deployment_id \
         WHERE a.environment_id = ?1 AND a.node_id = ?2 AND b.service = ?3 \
         AND b.commit_sha IS NOT NULL",
        &[
            environment.as_str().into(),
            service.id.as_str().into(),
            service.config.private_dns.as_str().into(),
        ],
    )?;
    rows.first()
        .map(|row| row.parse(0, "build commit"))
        .transpose()
}

fn verified(
    tx: &mut dyn Tx,
    environment: &EnvironmentId,
    (rule, body): (&AutoDeployRule, RuleBodyDigest),
    (builder, commit): (&ServiceName, &CommitSha),
    run_services: &[ServiceName],
) -> Result<Option<DeploymentId>, RpcError> {
    let rows = tx.query(
        "SELECT b.deployment_id, b.verified, b.status, d.status, b.receipt, b.reuses_only \
         FROM config_build b JOIN config_deployment d ON d.id = b.deployment_id \
         WHERE d.environment_id = ?1 AND b.service = ?2 AND b.commit_sha = ?3 \
         ORDER BY d.admitted DESC, d.id",
        &[
            environment.as_str().into(),
            builder.as_str().into(),
            commit.as_str().into(),
        ],
    )?;
    let build_failed = name_of(crate::build::BuildStatus::Failed);
    let deployment_failed = name_of(super::DeploymentStatus::Failed);
    let mut refused_reuse = BTreeSet::new();
    for row in &rows {
        if row.int(5)? != 0
            && (row.text(2)? == build_failed || row.text(3)? == deployment_failed)
            && let Some(receipt) = row.optional_json::<serde_json::Value>(4, "build receipt")?
            && let Some(image) = receipt.pointer("/image/reference").and_then(|i| i.as_str())
        {
            refused_reuse.insert(image.to_owned());
            continue;
        }
        let Some(kept) = row.optional_json::<VerifiedClaim>(1, "verified build")? else {
            continue;
        };
        let claim = &kept.claim;
        let BuildStage::Built { image, .. } = claim.stage else {
            continue;
        };
        let covers = match &claim.authority {
            CommitAuthority::Head => true,
            CommitAuthority::Selected(selected) => selected.open().is_ok_and(|selected| {
                selected.rule_body_sha256 == body
                    && run_services
                        .iter()
                        .all(|name| selected.run_services.contains(name))
            }),
            CommitAuthority::Approved(_) => false,
        };
        if covers
            && (claim.rule, claim.generation) == (rule.rule, rule.generation)
            && claim.service == *builder
            && claim.commit.to_string() == commit.as_str()
            && !refused_reuse
                .iter()
                .any(|reference| reference.ends_with(&image.to_string()))
        {
            return Ok(Some(row.parse(0, "Deployment")?));
        }
    }
    Ok(None)
}

pub(crate) fn pin(
    tx: &mut dyn Tx,
    (environment, id): (&EnvironmentId, &DeploymentId),
    picked: &[Picked],
    selected: &[Signed<SelectedCommit>],
) -> Result<(), RpcError> {
    let kept = crate::auto_rule::stored(tx, environment)?;
    let mut used = BTreeSet::new();
    for Picked { pick, reuse } in picked {
        let builder = &pick.builder_service;
        let statement = selected.iter().enumerate().find(|(_, statement)| {
            statement.open().is_ok_and(|opened| {
                opened.builder_service == *builder
                    && opened.commit.to_string() == pick.commit.as_str()
            })
        });
        if let Some((index, _)) = statement {
            used.insert(index);
        }
        match (pick.signs, statement, reuse) {
            (true, Some((_, statement)), _) => {
                let opened = statement.open().map_err(|_| unsigned(pick))?;
                let under = building(&kept, builder).filter(|(rule, body)| {
                    (rule.rule, rule.generation) == (opened.rule, opened.generation)
                        && *body == opened.rule_body_sha256
                });
                if under.is_none() || opened.run_services != pick.run_services {
                    return Err(unsigned(pick));
                }
                crate::build::pending(tx, id, builder, Some(&pick.commit))?;
                tx.execute(
                    "UPDATE config_build SET selected_commit = ?3 \
                     WHERE deployment_id = ?1 AND service = ?2",
                    &[
                        id.as_str().into(),
                        builder.as_str().into(),
                        json_text(statement).as_str().into(),
                    ],
                )?;
            }
            (true, None, _) => return Err(unsigned(pick)),
            (false, _, Some(source)) => {
                tx.execute(
                    "INSERT INTO config_build \
                     (deployment_id, service, organization_id, commit_sha, status, message, log, \
                      receipt, image_token, verified, selected_commit, reuses_only, reservable) \
                     SELECT ?1, service, organization_id, commit_sha, 'pending', NULL, '', \
                      receipt, image_token, verified, selected_commit, 1, 1 \
                     FROM config_build WHERE deployment_id = ?2 AND service = ?3",
                    &[
                        id.as_str().into(),
                        source.as_str().into(),
                        builder.as_str().into(),
                    ],
                )?;
            }
            (false, _, None) => crate::build::pending(tx, id, builder, Some(&pick.commit))?,
        }
    }
    if let Some((_, stray)) = (selected.iter().enumerate()).find(|(index, _)| !used.contains(index))
    {
        let named = stray.open().map(|opened| opened.builder_service).ok();
        return Err(error::invalid(
            "This deploy carries a picked version it doesn't deploy. Pick it again.",
            json!({ "service": named }),
        ));
    }
    Ok(())
}

fn unsigned(pick: &Pick) -> RpcError {
    error::invalid(
        format!(
            "{} at {} needs your approval under the automatic deploy rule as it stands. Pick it again.",
            pick.builder_service,
            pick.commit.short()
        ),
        json!({ "service": pick.builder_service, "commit": pick.commit }),
    )
}
