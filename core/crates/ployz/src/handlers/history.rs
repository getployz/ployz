//! `ployz history` and `ployz deployment`: what each Server keeps of an Environment's
//! Services, read from every Server that answers. A Server keeps the last signed versions
//! and pushes it created a copy under, and how its last creations ended. `history restore` stages the
//! change from what runs back to a kept version, which `ployz deploy` signs like any other.

use std::collections::{BTreeMap, BTreeSet};

use clap::ArgMatches;
use ployz_core::authority::{CommitSha, PayloadDigest, Timestamp};
use ployz_core::patch::{ServiceChange, edits_to};
use ployz_core::{
    CreationOutcome, DeploymentLogId, Hint, ListDeployHistoryRequest, ListServiceVersionsRequest,
    MachineFailure, MachineId, MachineName, MachineTarget, ResolvedServiceSpec, RpcError,
    ServiceId, ServiceName, op,
};
use serde::Serialize;
use serde_json::json;

use super::authoring::{Authoring, Named};
use super::{Error, leaf_matches, runtime};
use crate::cluster::Call;
use crate::ui::{self, Answer, Done, Gaps, Table};

/// One Service's history, joined across the Servers that answered.
#[derive(Serialize)]
struct ServiceHistory {
    service: ServiceName,
    service_id: ServiceId,
    /// Newest first, one row per spec.
    versions: Vec<Version>,
    /// Every creation a Server recorded, newest first.
    #[serde(skip)]
    records: Vec<Record>,
}

/// A spec the Servers created copies of under signed versions or for a push.
#[derive(Serialize)]
struct Version {
    digest: PayloadDigest,
    image: String,
    /// The signer's clock when it signed the newest version kept for it.
    signed_at: Option<Timestamp>,
    /// The commit a push built it from.
    #[serde(skip_serializing_if = "Option::is_none")]
    commit: Option<CommitSha>,
    /// When a Server last created a copy under it, on that Server's clock.
    kept_at: Timestamp,
    /// The Servers that keep it.
    servers: BTreeSet<MachineName>,
    /// Whether every copy that runs now runs exactly this spec.
    running: bool,
    #[serde(skip)]
    spec: ResolvedServiceSpec,
}

/// One creation of a copy, and how it ended.
#[derive(Clone, Serialize)]
struct Record {
    at: Timestamp,
    deployment_id: Option<DeploymentLogId>,
    service: ServiceName,
    server: MachineName,
    digest: Option<PayloadDigest>,
    outcome: CreationOutcome,
}

/// The creations one deploy run made, across Services and Servers.
#[derive(Serialize)]
struct Deployment {
    /// `None` for creations a Server recorded without a run, each shown alone.
    id: Option<DeploymentLogId>,
    /// The newest creation's time.
    at: Timestamp,
    services: BTreeSet<ServiceName>,
    servers: BTreeSet<MachineName>,
    /// How many copies ended each way: `{"started": 2, "failed": 1}`.
    outcome: BTreeMap<&'static str, usize>,
    records: Vec<Record>,
}

impl Deployment {
    /// [`Self::outcome`] as a person reads it: `started`, or `2 started, 1 failed`.
    fn said(&self) -> String {
        match self.outcome.len() {
            1 => self
                .outcome
                .keys()
                .next()
                .copied()
                .unwrap_or_default()
                .to_owned(),
            _ => (self.outcome.iter())
                .map(|(word, count)| format!("{count} {word}"))
                .collect::<Vec<_>>()
                .join(", "),
        }
    }
}

/// What every answering Server keeps of the Environment's Services, `only` one when named.
async fn read(
    authoring: &Authoring,
    only: Option<&str>,
) -> Result<(Vec<ServiceHistory>, Gaps), Error> {
    let base = authoring.base();
    let services: Vec<(ServiceId, ServiceName, Vec<ResolvedServiceSpec>)> = match only {
        Some(typed) => {
            let staged = authoring.staged().await?;
            match authoring.named(&base, &staged, typed)? {
                Named::Running { id, name, .. } => (base.services())
                    .filter(|(found, ..)| *found == id)
                    .map(|(_, _, specs)| (id, name.clone(), specs.to_vec()))
                    .collect(),
                Named::Draft(spec) => {
                    return Err(Error::not_found(format!(
                        "{} is staged in {} but hasn't deployed, so no Server keeps its history.",
                        spec.name, authoring.namespace
                    )));
                }
            }
        }
        None => (base.services())
            .map(|(id, name, specs)| (id, name.clone(), specs.to_vec()))
            .collect(),
    };
    let servers: Vec<(MachineId, MachineName)> = (authoring.live.machines.iter())
        .map(|observed| (observed.machine.id, observed.machine.name.clone()))
        .collect();
    let mut failed: BTreeMap<MachineId, RpcError> = BTreeMap::new();
    let mut histories = Vec::new();
    for (service_id, service, running) in services {
        let answering = (servers.iter()).filter(|(machine, _)| !failed.contains_key(machine));
        let reads = answering.map(|(machine, name)| {
            let (mut asking, mut also_asking) =
                (authoring.client.clone(), authoring.client.clone());
            async move {
                let target = MachineTarget::from(machine);
                let (versions, history) = tokio::join!(
                    asking.call::<op::ListServiceVersions>(
                        ListServiceVersionsRequest { service_id },
                        Call::target_read(&target),
                    ),
                    also_asking.call::<op::ListDeployHistory>(
                        ListDeployHistoryRequest { service_id },
                        Call::target_read(&target),
                    ),
                );
                (*machine, name.clone(), versions, history)
            }
        });
        let mut kept: BTreeMap<PayloadDigest, Version> = BTreeMap::new();
        let mut records = Vec::new();
        for (machine, server, versions, history) in futures_util::future::join_all(reads).await {
            let (versions, history) = match (versions, history) {
                (Ok(versions), Ok(history)) => (versions, history),
                (Err(error), _) | (_, Err(error)) => {
                    failed
                        .entry(machine)
                        .or_insert_with(|| crate::connect::rpc_error(error));
                    continue;
                }
            };
            for row in versions.versions {
                if row.namespace != authoring.namespace {
                    continue;
                }
                let signed_at = (row.signed.first())
                    .and_then(|signed| signed.open().ok())
                    .map(|version| version.signed_at);
                let version = kept.entry(row.digest).or_insert_with(|| Version {
                    digest: row.digest,
                    image: row.spec.container.image.clone(),
                    signed_at,
                    commit: row.commit,
                    kept_at: row.kept_at,
                    servers: BTreeSet::new(),
                    running: runs_only(&running, &row.spec),
                    spec: row.spec.clone(),
                });
                version.servers.insert(server.clone());
                version.commit = version.commit.or(row.commit);
                if row.kept_at > version.kept_at {
                    version.kept_at = row.kept_at;
                    version.signed_at = signed_at.or(version.signed_at);
                }
            }
            records.extend(history.deploys.into_iter().map(|record| Record {
                at: record.at,
                deployment_id: record.deployment_id,
                service: service.clone(),
                server: server.clone(),
                digest: record.digest,
                outcome: record.outcome,
            }));
        }
        let mut versions: Vec<Version> = kept.into_values().collect();
        versions.sort_by_key(|version| std::cmp::Reverse(version.kept_at));
        records.sort_by_key(|record| std::cmp::Reverse(record.at));
        histories.push(ServiceHistory {
            service,
            service_id,
            versions,
            records,
        });
    }
    let failures = (failed.into_iter())
        .map(|(machine_id, error)| MachineFailure { machine_id, error })
        .collect();
    let gaps = Gaps::from_parts(failures, authoring.live.omitted.clone())
        .observed(&authoring.live.machines);
    Ok((histories, gaps))
}

/// Whether every copy of a Service runs `kept`: no edit would take any of them to it.
fn runs_only(running: &[ResolvedServiceSpec], kept: &ResolvedServiceSpec) -> bool {
    let kept = kept.to_requested();
    !running.is_empty()
        && (running.iter()).all(|spec| edits_to(spec, &kept).is_ok_and(|edits| edits.is_empty()))
}

fn short(digest: &PayloadDigest) -> String {
    ui::short_id(&digest.to_string()).to_owned()
}

fn when(at: Timestamp) -> String {
    at.day_and_time(Timestamp::now())
}

pub(super) fn history(root: &ArgMatches, out: Answer) -> Result<Done, Error> {
    let leaf = leaf_matches(root);
    let only = leaf.get_one::<String>("service").cloned();
    let limit = leaf
        .get_one::<u32>("limit")
        .copied()
        .map(|limit| limit as usize);
    runtime()?.block_on(async {
        let authoring = Authoring::open(root).await?;
        let (mut histories, gaps) = read(&authoring, only.as_deref()).await?;
        if let Some(limit) = limit {
            for history in &mut histories {
                history.versions.truncate(limit);
            }
        }
        let mut table = Table::new(
            [
                "SERVICE", "VERSION", "COMMIT", "IMAGE", "SIGNED", "SERVERS", "STATE",
            ],
            "No Service runs here yet, so no Server keeps a version.",
        );
        for history in &histories {
            for version in &history.versions {
                table.row([
                    history.service.to_string(),
                    short(&version.digest),
                    (version.commit).map_or_else(|| "-".into(), |commit| commit.short()),
                    version.image.clone(),
                    version.signed_at.map_or_else(|| "-".into(), when),
                    super::joined(&version.servers.iter().collect::<Vec<_>>()),
                    if version.running { "running" } else { "" }.into(),
                ]);
            }
        }
        Ok(out.fanout("services", &histories, &gaps, || {
            ui::rows(&table);
            if histories.iter().any(|history| !history.versions.is_empty()) {
                ui::note("Roll a Service back with ployz history restore SERVICE VERSION.");
            }
        })?)
    })
}

/// Stage the change from what a Service runs to one of its kept versions.
pub(super) fn restore(root: &ArgMatches, out: Answer) -> Result<Done, Error> {
    let leaf = leaf_matches(root);
    let typed = leaf
        .get_one::<String>("service")
        .cloned()
        .unwrap_or_default();
    let wanted = leaf
        .get_one::<String>("version")
        .cloned()
        .unwrap_or_default();
    runtime()?.block_on(async {
        let authoring = Authoring::open(root).await?;
        let (histories, gaps) = read(&authoring, Some(&typed)).await?;
        let partial = !gaps.failures.is_empty() || !gaps.omitted.is_empty();
        let [history] = &histories[..] else {
            return Err(Error::not_found(format!(
                "No Service {typed} runs in {}.",
                authoring.namespace
            )));
        };
        let digests: Vec<PayloadDigest> =
            history.versions.iter().map(|version| version.digest).collect();
        let picked = chosen(&history.service, &digests, &wanted, partial)?;
        let Some(version) = (history.versions.iter()).find(|version| version.digest == picked)
        else {
            return Err(Error::not_found(format!("No Server keeps that version of {typed}.")));
        };
        let base = authoring.base();
        let Some((_, _, specs)) = base.services().find(|(id, ..)| *id == history.service_id)
        else {
            return Err(Error::not_found(format!(
                "No Service {typed} runs in {}.",
                authoring.namespace
            )));
        };
        let [running] = specs else {
            return Err(Error::conflict(format!(
                "{}'s copies run different versions; finish the deploy that left them so first.",
                history.service
            )));
        };
        let edits = edits_to(running, &version.spec.to_requested()).map_err(|_| {
            Error::conflict(format!(
                "Version {} of {} differs from what runs in a way a staged change can't carry, such as a Volume or a label.",
                short(&version.digest),
                history.service
            ))
        })?;
        if edits.is_empty() {
            return Err(Error::conflict(format!(
                "{} already runs version {}.",
                history.service,
                short(&version.digest)
            )));
        }
        let (id, name) = (history.service_id, history.service.clone());
        authoring
            .staging
            .update(&authoring.namespace, |patch| {
                if let Some(ServiceChange::Remove { .. }) = patch.services().get(&id) {
                    return Err(Error::conflict(format!(
                        "{name} is staged for removal, so it takes no edits."
                    ))
                    .hint(Hint::Undo(format!("ployz discard {name}"))));
                }
                for edit in &edits {
                    patch.stage(id, name.clone(), edit.clone());
                }
                Ok(())
            })
            .await?;
        let settings: Vec<String> = edits.iter().map(|edit| edit.field().to_string()).collect();
        Ok(out.done(
            &json!({
                "namespace": authoring.namespace,
                "service": name,
                "service_id": id,
                "version": version.digest,
                "settings": settings,
            }),
            authoring.said_staged(&format!(
                "a rollback of {name} to version {}",
                short(&version.digest)
            )),
        )?)
    })
}

/// The digest in `kept`, a Service's kept versions, that `wanted` names: a digest or
/// the start of one, in either case. `partial` says some Server didn't answer, so a version
/// only it keeps can't be found.
fn chosen(
    service: &ServiceName,
    kept: &[PayloadDigest],
    wanted: &str,
    partial: bool,
) -> Result<PayloadDigest, Error> {
    let wanted = wanted.trim().to_ascii_lowercase();
    let matching: Vec<PayloadDigest> = (kept.iter())
        .filter(|digest| !wanted.is_empty() && digest.to_string().starts_with(&wanted))
        .copied()
        .collect();
    match matching[..] {
        [one] => Ok(one),
        [] => {
            let unreachable = match partial {
                true => " Some Servers didn't answer, so a version only they keep can't be found.",
                false => "",
            };
            Err(Error::not_found(format!(
                "No Server keeps a version {wanted} of {service}.{unreachable}"
            ))
            .hint(Hint::Valid(kept.iter().map(short).collect())))
        }
        _ => Err(Error::ambiguous(format!(
            "More than one kept version of {service} starts with {wanted}; give more of it."
        ))
        .hint(Hint::Valid(
            matching.iter().map(ToString::to_string).collect(),
        ))),
    }
}

/// Every Server's creations, grouped by the deploy run that made them, newest first.
fn deployments(histories: &[ServiceHistory]) -> Vec<Deployment> {
    let mut runs: BTreeMap<DeploymentLogId, Vec<Record>> = BTreeMap::new();
    let mut alone = Vec::new();
    for record in histories.iter().flat_map(|history| &history.records) {
        match &record.deployment_id {
            Some(run) => runs.entry(run.clone()).or_default().push(record.clone()),
            None => alone.push(vec![record.clone()]),
        }
    }
    let mut every: Vec<Deployment> = (runs.into_iter())
        .map(|(id, records)| deployment(Some(id), records))
        .chain(alone.into_iter().map(|records| deployment(None, records)))
        .collect();
    every.sort_by_key(|deployment| std::cmp::Reverse(deployment.at));
    every
}

fn deployment(id: Option<DeploymentLogId>, mut records: Vec<Record>) -> Deployment {
    records.sort_by_key(|record| std::cmp::Reverse(record.at));
    let mut outcome: BTreeMap<&'static str, usize> = BTreeMap::new();
    for record in &records {
        *outcome.entry(word(&record.outcome)).or_default() += 1;
    }
    Deployment {
        id,
        at: records.first().map_or(Timestamp::now(), |record| record.at),
        services: records
            .iter()
            .map(|record| record.service.clone())
            .collect(),
        servers: records.iter().map(|record| record.server.clone()).collect(),
        outcome,
        records,
    }
}

fn word(outcome: &CreationOutcome) -> &'static str {
    match outcome {
        CreationOutcome::Started { .. } => "started",
        CreationOutcome::Unhealthy { .. } => "unhealthy",
        CreationOutcome::Refused { .. } => "refused",
        CreationOutcome::Failed { .. } => "failed",
    }
}

fn why(outcome: &CreationOutcome) -> String {
    match outcome {
        CreationOutcome::Started { .. } | CreationOutcome::Unhealthy { .. } => String::new(),
        CreationOutcome::Refused { reason } => serde_json::to_value(reason)
            .ok()
            .and_then(|value| value.as_str().map(|reason| reason.replace('_', " ")))
            .unwrap_or_default(),
        CreationOutcome::Failed { message } => message.clone(),
    }
}

fn run_id(id: Option<&DeploymentLogId>) -> String {
    id.map_or_else(|| "-".into(), |id| ui::short_id(id.as_str()).to_owned())
}

pub(super) fn ls(root: &ArgMatches, out: Answer) -> Result<Done, Error> {
    let leaf = leaf_matches(root);
    let only = leaf.get_one::<String>("service").cloned();
    let limit = leaf.get_one::<usize>("limit").copied().unwrap_or(20);
    if !(1..=100).contains(&limit) {
        return Err(Error::usage("--limit takes 1 to 100."));
    }
    runtime()?.block_on(async {
        let authoring = Authoring::open(root).await?;
        let (histories, gaps) = read(&authoring, only.as_deref()).await?;
        let mut every = deployments(&histories);
        every.truncate(limit);
        let mut table = Table::new(
            ["DEPLOYMENT", "WHEN", "SERVICES", "SERVERS", "OUTCOME"],
            "No Server recorded a deploy here yet.",
        );
        for deployment in &every {
            table.row([
                run_id(deployment.id.as_ref()),
                when(deployment.at),
                super::joined(&deployment.services.iter().collect::<Vec<_>>()),
                super::joined(&deployment.servers.iter().collect::<Vec<_>>()),
                deployment.said(),
            ]);
        }
        Ok(out.fanout("deployments", &every, &gaps, || ui::rows(&table))?)
    })
}

pub(super) fn show(root: &ArgMatches, out: Answer) -> Result<Done, Error> {
    let wanted = leaf_matches(root)
        .get_one::<String>("id")
        .cloned()
        .unwrap_or_default();
    runtime()?.block_on(async {
        let authoring = Authoring::open(root).await?;
        let (histories, gaps) = read(&authoring, None).await?;
        let every = deployments(&histories);
        let matching: Vec<&Deployment> = (every.iter())
            .filter(|deployment| {
                (deployment.id.as_ref()).is_some_and(|id| id.as_str().starts_with(wanted.trim()))
            })
            .collect();
        let deployment = match matching[..] {
            [one] => one,
            [] => {
                return Err(Error::not_found(format!(
                    "No Server in {} recorded a Deployment {wanted}.",
                    authoring.namespace
                ))
                .hint(Hint::Next("ployz deployment ls".into())));
            }
            _ => {
                return Err(Error::ambiguous(format!(
                    "More than one Deployment starts with {wanted}; give more of its ID."
                ))
                .hint(Hint::Valid(
                    (matching.iter())
                        .filter_map(|deployment| deployment.id.as_ref().map(ToString::to_string))
                        .collect(),
                )));
            }
        };
        let mut table = Table::new(
            ["SERVICE", "SERVER", "WHEN", "VERSION", "OUTCOME", "WHY"],
            "This Deployment created no copy.",
        );
        for record in &deployment.records {
            table.row([
                record.service.to_string(),
                record.server.to_string(),
                when(record.at),
                record.digest.as_ref().map_or_else(|| "-".into(), short),
                word(&record.outcome).into(),
                why(&record.outcome),
            ]);
        }
        Ok(out.fanout("deployment", deployment, &gaps, || {
            ui::stream(format!(
                "Deployment {} in {}: {}",
                run_id(deployment.id.as_ref()),
                authoring.namespace,
                deployment.said()
            ));
            ui::rows(&table);
        })?)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_version_is_chosen_by_a_unique_start_of_its_digest_in_either_case() {
        let web = ServiceName::parse("web").unwrap();
        let digest = |start: &str| PayloadDigest::parse(&format!("{start:0<64}")).unwrap();
        let (a, b, c) = (digest("424c7e84"), digest("4241aaaa"), digest("7fd5e75e"));
        let kept = [a, b, c];
        for (wanted, partial, chose) in [
            ("7fd5", false, Ok(c)),
            ("424C", false, Ok(a)),
            (" 4241 ", false, Ok(b)),
            ("", false, Err("not_found")),
            ("beef", false, Err("not_found")),
            ("424", false, Err("ambiguous")),
        ] {
            let got = chosen(&web, &kept, wanted, partial)
                .map_err(|refused| refused.report().code.as_str().to_owned());
            assert_eq!(got, chose.map_err(str::to_owned), "{wanted:?}");
        }
        let refused = chosen(&web, &kept, "beef", true).unwrap_err();
        assert!(refused.report().message.contains("didn't answer"));
    }
}
