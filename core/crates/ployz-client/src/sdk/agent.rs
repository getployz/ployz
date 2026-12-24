use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::future::join_all;
use ployz_agent_tools::cloud::{
    ContainerReport, ContainerState, ContainersAnswer, Health, LogsAnswer, ServerLog, ServerReport,
    ServerSettings, ServerState, ServersAnswer,
};
use ployz_agent_tools::{
    CloudQuery, Freshness, LogsQuery, ServerLogsQuery, ServerName, ServerRef, Source, Timestamp,
};
use ployz_core::authority::HeldContainer;
use ployz_core::patch::Patch;
use ployz_core::{
    ContainerId, ContainerKind, ContainerObservation, ContainerRuntimeObservation, CopyRotation,
    EnvironmentValues, HealthObservation, HealthVerdict, LiveServices, MachineId,
    MachineObservation, Namespace, Region, RpcError, ServiceName, StopOptions,
};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

pub use crate::cloud::account::CloudCall;

use super::Session;
use crate::cluster::HealthWaitError;
use crate::deploy::cleanup::{self, UserStarted};

/// The Namespaces whose Services an answer may describe. A Server answer keeps its host
/// totals either way; `Only` drops every Service event outside the set before counting.
#[derive(Clone, Debug, Default)]
pub enum Readable {
    #[default]
    All,
    Only(BTreeSet<Namespace>),
}

impl Readable {
    fn admits(&self, namespace: &Namespace) -> bool {
        match self {
            Self::All => true,
            Self::Only(namespaces) => namespaces.contains(namespace),
        }
    }

    /// Refuses a Namespace outside the set as one no Server runs, which does not
    /// confirm that it exists.
    fn require(&self, namespace: &Namespace) -> Result<(), RpcError> {
        if self.admits(namespace) {
            Ok(())
        } else {
            Err(RpcError::not_found(format!(
                "No Server runs Namespace {namespace}"
            )))
        }
    }
}

/// Answer `query` from the Servers behind `session`, describing only the Services
/// `readable` admits. A Server that did not answer is named in `seen.unanswered`,
/// never guessed. A logs answer is scrubbed of each Container's values under the
/// `sealed` names, which the caller takes from the Store, never from the asker; None
/// says the caller could not, and scrubs every env value.
///
/// # Errors
/// Returns `unsupported` for a query only Cloud answers, and
/// the session's error when it is closed or the Servers cannot be listed.
pub async fn ask(
    session: &Session,
    query: CloudQuery,
    readable: &Readable,
    sealed: Option<&BTreeSet<String>>,
) -> Result<Value, RpcError> {
    match query {
        CloudQuery::Servers { only } => encode(&servers(session, only.as_ref(), readable).await?),
        CloudQuery::Containers { namespace, service } => {
            readable.require(&namespace)?;
            encode(&containers(session, &namespace, service.as_ref()).await?)
        }
        CloudQuery::Logs(query) => {
            readable.require(&query.namespace)?;
            encode(&logs(session, query, sealed).await?)
        }
        CloudQuery::StoredLogs(_) => Err(RpcError::unsupported(
            "Stored logs live in Ployz Cloud; the Servers keep only their newest lines",
        )),
        CloudQuery::ServerLogs(query) => encode(&server_logs(session, query).await?),
        CloudQuery::Metrics(_) => Err(RpcError::unsupported(
            "Metric history lives in Ployz Cloud; the Servers do not keep it",
        )),
        CloudQuery::Events(_) => Err(RpcError::unsupported(
            "Activity lives in Ployz Cloud; the Servers do not keep it",
        )),
        CloudQuery::GithubConnection { .. }
        | CloudQuery::GithubBranches { .. }
        | CloudQuery::GithubCommits { .. } => Err(RpcError::unsupported(
            "GitHub is Ployz Cloud's record; the Servers do not hold it",
        )),
    }
}

async fn servers(
    session: &Session,
    only: Option<&ServerName>,
    readable: &Readable,
) -> Result<ServersAnswer, RpcError> {
    let mut client = session.client()?;
    session
        .until_closed(async {
            let mut machines = client.machines().await.map_err(RpcError::from)?;
            if let Some(only) = only {
                machines.retain(|machine| &machine.machine.name == only);
            }
            let live = client
                .observe_services(&machines)
                .await
                .map_err(RpcError::from)?;
            let unanswered = unanswered_live(&machines, &live);
            let mut namespaces = BTreeMap::<MachineId, BTreeSet<Namespace>>::new();
            for container in live
                .containers
                .successes
                .iter()
                .flat_map(|s| &s.value)
                .filter(|container| readable.admits(&container.namespace))
            {
                namespaces
                    .entry(container.machine_id)
                    .or_default()
                    .insert(container.namespace.clone());
            }
            let servers = machines
                .iter()
                .map(|machine| server(machine, &unanswered, &mut namespaces))
                .collect();
            let regions = only.is_none().then(|| {
                machines
                    .iter()
                    .map(|machine| Region::of(&machine.machine))
                    .collect()
            });
            let new_environment_region = match only {
                Some(_) => None,
                None => new_environment_region(&client).await,
            };
            Ok(ServersAnswer {
                servers,
                seen: seen(&machines, &unanswered),
                regions,
                new_environment_region,
                adding: None,
            })
        })
        .await
}

async fn new_environment_region(client: &crate::connect::Client) -> Option<Region> {
    let view = tokio::time::timeout(crate::connect::TARGET_RPC_TIMEOUT, client.runtime_rows())
        .await
        .ok()?
        .ok()?;
    Some(Region::of_first_server(view.joined_servers()))
}

fn server(
    observed: &MachineObservation,
    unanswered: &BTreeSet<MachineId>,
    namespaces: &mut BTreeMap<MachineId, BTreeSet<Namespace>>,
) -> ServerReport {
    let machine = &observed.machine;
    let release = &machine.runtime.daemon_version;
    ServerReport {
        machine: machine.id,
        name: machine.name.clone(),
        state: if unanswered.contains(&machine.id) {
            ServerState::Offline
        } else {
            ServerState::Online
        },
        release: (!release.is_empty()).then(|| release.clone()),
        // The newest release on a channel is Cloud's to know, not the Server's.
        upgrade: None,
        draining: !machine.accepts_services,
        region: machine
            .labels
            .iter()
            .find(|(key, _)| key.as_str() == ployz_core::Region::LABEL)
            .map(|(_, value)| value.as_str().to_owned()),
        namespaces: namespaces
            .remove(&machine.id)
            .unwrap_or_default()
            .into_iter()
            .collect(),
        capabilities: (!machine.runtime.capabilities.is_empty())
            .then(|| machine.runtime.capabilities.clone()),
        health: machine.runtime.health.clone(),
        memory_total_bytes: machine.runtime.memory_total_bytes,
        host_posture: machine.runtime.host_posture.as_deref().cloned(),
        settings: ServerSettings {
            accepts_builds: machine.accepts_builds,
            accepts_services: machine.accepts_services,
            accepts_ingress: machine.accepts_ingress,
            build_concurrency: machine.effective_build_concurrency(),
            build_concurrency_automatic: machine.build_concurrency.is_none(),
            pool: machine
                .labels
                .iter()
                .find(|(key, _)| key.as_str() == ployz_core::Pool::LABEL)
                .map(|(_, value)| value.as_str().to_owned()),
            public_ip: machine.public_ip,
            storage: machine
                .runtime
                .storage
                .as_ref()
                .and_then(|reading| reading.storage),
        },
    }
}

async fn containers(
    session: &Session,
    namespace: &Namespace,
    service: Option<&ServiceName>,
) -> Result<ContainersAnswer, RpcError> {
    let mut client = session.client()?;
    session
        .until_closed(async {
            let machines = client.machines().await.map_err(RpcError::from)?;
            let live = client
                .observe_services(&machines)
                .await
                .map_err(RpcError::from)?;
            Ok(containers_answer(&machines, &live, namespace, service))
        })
        .await
}

#[must_use]
pub fn containers_answer<E>(
    machines: &[MachineObservation],
    live: &LiveServices<E>,
    namespace: &Namespace,
    service: Option<&ServiceName>,
) -> ContainersAnswer {
    let unanswered = unanswered_live(machines, live);
    let names: BTreeMap<MachineId, &ServerName> = machines
        .iter()
        .map(|machine| (machine.machine.id, &machine.machine.name))
        .collect();
    let containers = live
        .containers
        .successes
        .iter()
        .flat_map(|success| &success.value)
        .filter(|container| {
            container.kind == ContainerKind::ServiceContainer
                && &container.namespace == namespace
                && service.is_none_or(|service| container.service_name() == service)
        })
        .filter_map(|container| {
            let server = names.get(&container.machine_id)?;
            Some(report(container, server))
        })
        .collect();
    ContainersAnswer {
        containers,
        servers: machines
            .iter()
            .map(|machine| machine.machine.name.clone())
            .collect(),
        seen: seen(machines, &unanswered),
    }
}

async fn logs(
    session: &Session,
    query: LogsQuery,
    sealed: Option<&BTreeSet<String>>,
) -> Result<LogsAnswer, RpcError> {
    let mut client = session.client()?;
    session
        .until_closed(async {
            let machines = client.machines().await.map_err(RpcError::from)?;
            let live = client
                .observe_services(&machines)
                .await
                .map_err(RpcError::from)?;
            let held: BTreeMap<MachineId, Vec<ContainerId>> = live
                .containers
                .successes
                .iter()
                .map(|success| {
                    let containers = success
                        .value
                        .iter()
                        .filter(|container| {
                            container.kind == ContainerKind::ServiceContainer
                                && container.namespace == query.namespace
                                && container.service_name() == &query.service
                                && query.deployment.as_ref().is_none_or(|id| {
                                    container.deployment_label() == Some(id.as_str())
                                })
                        })
                        .map(|container| container.container_id)
                        .collect();
                    (success.machine_id, containers)
                })
                .collect();
            let since = since_nanos(query.since);
            Ok(tail_each(machines, query.server.as_ref(), |machine| {
                let containers = held.get(&machine).map_or(&[][..], Vec::as_slice);
                super::service_tail(&client, machine, &query, containers, since, sealed)
            })
            .await)
        })
        .await
}

/// The newest lines one Server process wrote on each Server, or on the one `query` names.
async fn server_logs(session: &Session, query: ServerLogsQuery) -> Result<LogsAnswer, RpcError> {
    let mut client = session.client()?;
    session
        .until_closed(async {
            let machines = client.machines().await.map_err(RpcError::from)?;
            let since_nanos = since_nanos(query.since);
            Ok(tail_each(machines, query.server.as_ref(), |machine| {
                super::process_tail(&client, machine, query.process, since_nanos, query.lines)
            })
            .await)
        })
        .await
}

fn since_nanos(since: Option<Duration>) -> Option<i64> {
    since.map(|since| {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        i64::try_from(now.saturating_sub(since).as_nanos()).unwrap_or(i64::MAX)
    })
}

/// Read every invited Server, or only `only`, at once. A Server whose read fails is
/// named unanswered with a note. One that withheld some Containers' lines still answers,
/// with a note naming them. One with nothing to show has no entry.
async fn tail_each<F, Fut, T>(
    mut machines: Vec<MachineObservation>,
    only: Option<&ServerRef>,
    read: F,
) -> LogsAnswer
where
    F: Fn(MachineId) -> Fut,
    Fut: Future<Output = Result<Option<T>, RpcError>>,
    T: Into<super::AgentTail>,
{
    if let Some(only) = only {
        machines.retain(|machine| machine.machine.id == only.machine);
    }
    let mut unanswered = uninvited(&machines);
    let invited: Vec<&MachineObservation> = machines
        .iter()
        .filter(|machine| !unanswered.contains(&machine.machine.id))
        .collect();
    let reads = join_all(invited.iter().map(|machine| read(machine.machine.id))).await;
    let mut servers = Vec::new();
    let mut notes = Vec::new();
    for (machine, read) in invited.iter().zip(reads) {
        match read {
            Ok(Some(tail)) => {
                let super::AgentTail { text, withheld } = tail.into();
                // Always sent, even beside fully withheld text: it names the Containers, and
                // CLIs before the withheld reason's words print only this note's.
                if !withheld.is_empty() {
                    notes.push(format!(
                        "Lines from {} on {} withheld: Ployz couldn't check their variables for secret values, so it can't hide them.",
                        withheld.join(", "),
                        machine.machine.name,
                    ));
                }
                servers.push(ServerLog {
                    server: machine.machine.name.clone(),
                    text,
                });
            }
            Ok(None) => {}
            Err(error) => {
                unanswered.insert(machine.machine.id);
                notes.push(format!(
                    "{} did not answer: {}",
                    machine.machine.name, error.message
                ));
            }
        }
    }
    LogsAnswer {
        servers,
        seen: seen(&machines, &unanswered),
        notes,
    }
}

/// One Container of a Service as its Server reports it: what an act stops and starts.
/// A hook Container is stopped with its Service but never started.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct ServiceCopy {
    pub server: ServerName,
    pub machine: MachineId,
    pub container: ContainerId,
    pub state: ContainerState,
    pub hook: bool,
    /// Whether proxies may route to it; its state alone doesn't say.
    pub routed: bool,
}

/// Every Container of one Service, and the Servers that did not say, by ID so a rename can't hide one.
#[derive(Clone, Debug, serde::Serialize)]
pub struct ServiceCopies {
    pub copies: Vec<ServiceCopy>,
    pub unanswered: Vec<ServerRef>,
}

/// The Containers of `service` in `namespace` on every Server that answers.
///
/// # Errors
/// Returns the session's error when it is closed or the Servers cannot be listed.
pub async fn observe_service(
    session: &Session,
    namespace: &Namespace,
    service: &ServiceName,
) -> Result<ServiceCopies, RpcError> {
    let mut client = session.client()?;
    session
        .until_closed(async {
            let machines = client.machines().await.map_err(RpcError::from)?;
            let live = client
                .live_services_from(&machines, EnvironmentValues::Redacted)
                .await
                .map_err(RpcError::from)?;
            let unanswered = unanswered_live(&machines, &live);
            let names: BTreeMap<MachineId, &ServerName> = machines
                .iter()
                .map(|machine| (machine.machine.id, &machine.machine.name))
                .collect();
            let copies = copies_of(
                live.containers
                    .successes
                    .iter()
                    .flat_map(|success| &success.value),
                &names,
                namespace,
                service,
            );
            Ok(ServiceCopies {
                copies,
                unanswered: machines
                    .iter()
                    .filter(|machine| unanswered.contains(&machine.machine.id))
                    .map(|machine| ServerRef {
                        machine: machine.machine.id,
                        name: machine.machine.name.clone(),
                    })
                    .collect(),
            })
        })
        .await
}

/// What `namespace`'s copies run, Sealed values as their ciphertext, for landing a Patch.
///
/// # Errors
/// Returns the session's error when it is closed or the Servers cannot be listed.
pub async fn installed(
    session: &Session,
    namespace: &Namespace,
) -> Result<crate::patch::Installed, RpcError> {
    let mut client = session.client()?;
    session
        .until_closed(async { crate::patch::installed(&mut client, namespace).await })
        .await
}

/// The part of `staged` the Servers already run: [`crate::patch::already_runs`].
///
/// # Errors
/// Returns the session's error when it is closed or the Servers cannot be listed.
pub async fn already_runs(session: &Session, staged: &Patch) -> Result<Patch, RpcError> {
    let mut client = session.client()?;
    session
        .until_closed(async { crate::patch::already_runs(&mut client, staged).await })
        .await
}

/// The mounts of one Namespace's Service Containers as each Server lists them now, and
/// nothing else of them.
#[derive(Clone, Debug, serde::Serialize)]
pub struct NamespaceContainers {
    pub containers: Vec<HeldContainer>,
    /// The Servers whose listing came back. Only their Containers are here.
    pub answered: Vec<MachineId>,
    pub unanswered: Vec<ServerRef>,
}

/// The mounts of the Containers of `namespace` that each Server lists itself, never rows
/// the entry only remembers.
///
/// # Errors
/// Returns the session's error when it is closed or the Servers cannot be listed.
pub async fn observe_namespace(
    session: &Session,
    namespace: &Namespace,
) -> Result<NamespaceContainers, RpcError> {
    let mut client = session.client()?;
    session
        .until_closed(async {
            let machines = client.machines().await.map_err(RpcError::from)?;
            let live = client
                .live_services_from(&machines, EnvironmentValues::Redacted)
                .await
                .map_err(RpcError::from)?;
            let unanswered = unanswered_live(&machines, &live);
            let successes = live.containers.successes;
            Ok(NamespaceContainers {
                answered: successes.iter().map(|success| success.machine_id).collect(),
                containers: HeldContainer::listed(
                    namespace,
                    successes.iter().flat_map(|success| &success.value),
                ),
                unanswered: machines
                    .iter()
                    .filter(|machine| unanswered.contains(&machine.machine.id))
                    .map(|machine| ServerRef {
                        machine: machine.machine.id,
                        name: machine.machine.name.clone(),
                    })
                    .collect(),
            })
        })
        .await
}

fn copies_of<'a>(
    containers: impl Iterator<Item = &'a ContainerObservation>,
    names: &BTreeMap<MachineId, &ServerName>,
    namespace: &Namespace,
    service: &ServiceName,
) -> Vec<ServiceCopy> {
    containers
        .filter(|container| {
            &container.namespace == namespace && container.service_name() == service
        })
        .filter_map(|container| {
            let server = names.get(&container.machine_id)?;
            Some(ServiceCopy {
                server: (*server).clone(),
                machine: container.machine_id,
                container: container.container_id,
                state: report(container, server).state,
                hook: container.kind == ContainerKind::PreDeployHook,
                routed: *container.rotation() == CopyRotation::In,
            })
        })
        .collect()
}

/// Stop Container `container` on `machine` once no proxy routes to it, or once the
/// wait for a proxy that never confirms ends. A copy that serves leaves rotation first
/// and stays startable. An answer is the Machine's; a lost one is the transport's error,
/// and the stop may have happened.
///
/// # Errors
/// Returns the Machine's refusal, a cancelled wait (left running), or the transport's
/// error when it did not answer.
pub async fn stop_one(
    session: &Session,
    machine: MachineId,
    container: ContainerId,
) -> Result<(), RpcError> {
    let client = session.client()?;
    session
        .until_closed(cleanup::user_stop(
            &client,
            &machine,
            &container,
            StopOptions {
                signal: None,
                grace_period_seconds: None,
            },
            &CancellationToken::new(),
        ))
        .await
}

/// Remove Container `container` from `machine`, keeping its anonymous and named Volumes.
/// A copy that serves leaves rotation and is removed once no proxy routes to it. A Container the Machine no longer has answers Ok, so a resend after a crash
/// converges.
///
/// # Errors
/// Returns the Machine's refusal, a copy proxies kept routing (left running), or the
/// transport's error when it did not answer. A Container Docker has while the Machine
/// holds no Resolved Service Spec under its ID stays, and answers `conflict` with
/// `details.reason` `no_resolved_spec`.
pub async fn remove_one(
    session: &Session,
    machine: MachineId,
    container: ContainerId,
) -> Result<(), RpcError> {
    let client = session.client()?;
    session
        .until_closed(cleanup::user_remove(
            &client,
            &machine,
            &container,
            &CancellationToken::new(),
        ))
        .await
}

/// What a committed start reached, waiting for it the way a Deploy does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Started {
    /// The Container started and passed its healthcheck, or has none.
    Serving,
    /// The Container started, but its health could not be read or not every proxy confirmed
    /// that it routes to it.
    Unconfirmed,
    /// The Container started but failed its healthcheck, or did not pass it in time.
    Unhealthy,
}

impl Started {
    /// The wire name the dashboard reads.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Serving => "serving",
            Self::Unconfirmed => "unconfirmed",
            Self::Unhealthy => "unhealthy",
        }
    }
}

/// Start Container `container` on `machine`, then wait until it is healthy or past its
/// healthcheck deadline. A copy that serves is brought back into rotation once healthy.
///
/// # Errors
/// Returns the Machine's refusal, a Conflict for a copy out of rotation (deploy again),
/// or the transport's error when it did not answer.
pub async fn start_one(
    session: &Session,
    machine: MachineId,
    container: ContainerId,
) -> Result<Started, RpcError> {
    let client = session.client()?;
    session
        .until_closed(async {
            let started = cleanup::user_start(&client, &machine, &container).await?;
            Ok(ended(&client, &machine, &container, started).await)
        })
        .await
}

/// Restart Container `container` on `machine` as `ployz service restart` does: once no proxy
/// routes to it, stop it, start it, and wait until every proxy routes to it again. A Deploy
/// that takes the Environment meanwhile is waited out before the copy comes back.
///
/// # Errors
/// Returns the Machine's refusal, a copy proxies kept routing (left running), a Conflict for
/// a copy a Deploy replaced or put out of rotation, or the transport's error when it did not
/// answer.
pub async fn restart_one(
    session: &Session,
    machine: MachineId,
    container: ContainerId,
) -> Result<Started, RpcError> {
    let client = session.client()?;
    session
        .until_closed(async {
            let stop = StopOptions {
                signal: None,
                grace_period_seconds: None,
            };
            let cancellation = CancellationToken::new();
            let started =
                cleanup::user_restart(&client, &machine, &container, stop, &cancellation).await?;
            Ok(ended(&client, &machine, &container, started).await)
        })
        .await
}

async fn ended(
    client: &crate::connect::Client,
    machine: &MachineId,
    container: &ContainerId,
    started: UserStarted,
) -> Started {
    match started {
        UserStarted::In => Started::Serving,
        UserStarted::NotIn(Some(verdict)) if verdict != HealthVerdict::Healthy => {
            Started::Unhealthy
        }
        UserStarted::NotIn(_) | UserStarted::Unlisted(_) => Started::Unconfirmed,
        UserStarted::Running => {
            let cancellation = CancellationToken::new();
            match client
                .wait_until_ready(machine, container, &cancellation)
                .await
            {
                Ok(()) => Started::Serving,
                Err(HealthWaitError::Health(_)) => Started::Unhealthy,
                Err(HealthWaitError::Inspect(_)) => Started::Unconfirmed,
            }
        }
    }
}

fn report(container: &ContainerObservation, server: &ServerName) -> ContainerReport {
    let (state, exit_code, health) = match &container.runtime {
        ContainerRuntimeObservation::Created => (ContainerState::Created, None, None),
        ContainerRuntimeObservation::Running { health } => {
            (ContainerState::Running, None, self::health(health))
        }
        ContainerRuntimeObservation::Paused => (ContainerState::Paused, None, None),
        ContainerRuntimeObservation::Restarting => (ContainerState::Restarting, None, None),
        ContainerRuntimeObservation::Exited { code } => (ContainerState::Exited, Some(*code), None),
        ContainerRuntimeObservation::Removing => (ContainerState::Exited, None, None),
        ContainerRuntimeObservation::Dead | ContainerRuntimeObservation::Unknown { .. } => {
            (ContainerState::Dead, None, None)
        }
    };
    ContainerReport {
        server: server.clone(),
        service: container.service_name().clone(),
        state,
        exit_code,
        stopped: container.stopped,
        unrouted: container.runtime.is_running()
            && container.kind == ContainerKind::ServiceContainer
            && !container.identity().is_ingress_door()
            && container
                .rotation
                .as_ref()
                .is_some_and(|at| *at != CopyRotation::In),
        health,
        restarts: container
            .run
            .as_ref()
            .and_then(|run| u32::try_from(run.restart_count).ok()),
        started_at: container
            .runtime
            .is_running()
            .then_some(container.run.as_ref())
            .flatten()
            .map(|run| Timestamp(run.started_at_unix_nanos.div_euclid(1_000_000_000))),
        image: container.resolved_spec.container.image.clone(),
        deployment: container
            .deployment_label()
            .and_then(|id| ployz_core::DeploymentLogId::parse(id.to_owned()).ok()),
    }
}

fn health(observed: &HealthObservation) -> Option<Health> {
    match observed {
        HealthObservation::Starting => Some(Health::Starting),
        HealthObservation::Healthy => Some(Health::Healthy),
        HealthObservation::Unhealthy | HealthObservation::Failing => Some(Health::Unhealthy),
        HealthObservation::NotConfigured
        | HealthObservation::Stopping
        | HealthObservation::Unrecognized(_) => None,
    }
}

/// The Servers a live Container read did not hear from: those that never invited it, and
/// those that failed or were left out of it.
fn unanswered_live<E>(
    machines: &[MachineObservation],
    live: &LiveServices<E>,
) -> BTreeSet<MachineId> {
    let mut unanswered = uninvited(machines);
    unanswered.extend(
        live.containers
            .failures
            .iter()
            .map(|failure| failure.machine_id),
    );
    unanswered.extend(live.containers.omissions.iter().copied());
    unanswered
}

fn uninvited(machines: &[MachineObservation]) -> BTreeSet<MachineId> {
    machines
        .iter()
        .filter(|machine| !machine.invites_rpc())
        .map(|machine| machine.machine.id)
        .collect()
}

fn seen(machines: &[MachineObservation], unanswered: &BTreeSet<MachineId>) -> Freshness {
    Freshness {
        seen_by: None,
        observed_at: None,
        read_at: now(),
        age_seconds: None,
        from: Source::Server,
        unanswered: machines
            .iter()
            .filter(|machine| unanswered.contains(&machine.machine.id))
            .map(|machine| machine.machine.name.clone())
            .collect(),
    }
}

fn now() -> Timestamp {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    Timestamp(i64::try_from(seconds).unwrap_or(i64::MAX))
}

fn encode(answer: &impl serde::Serialize) -> Result<Value, RpcError> {
    serde_json::to_value(answer)
        .map_err(|error| RpcError::internal(format!("encoding a Cloud answer: {error}")))
}

#[cfg(test)]
#[path = "agent_tests.rs"]
mod tests;
