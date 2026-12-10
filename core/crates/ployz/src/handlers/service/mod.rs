use crate::cluster::ClientExt as _;
use std::collections::{BTreeSet, HashMap, HashSet};

use clap::{Arg, ArgAction, ArgMatches, Command};
use futures_util::future::join_all;

use crate::cli::{base, positional, value};
use ployz_core::{
    ContainerAction, ContainerId, ContainerKind, ContainerObservation, ContainerRef,
    ContainerRuntimeObservation, CopyRotation, HealthFailure, HealthObservation, LiveServices,
    MachineFailure, MachineId, MachineName, MachineObservation, MembershipObservation,
    QualifiedService, RpcError, ServiceContainer, ServiceObservation, ServiceSelector,
    select_service,
};
use serde::Serialize;
use tokio_util::sync::CancellationToken;

use crate::{
    cluster::{ChangedCopy, HandedBack, HealthWaitError},
    ui::{Cell, Gaps, Table, Tone},
};
use ployz_core::EnvironmentValues;

use super::{Error, cancellation_on_ctrl_c, leaf_matches, with_client, with_lister};

/// List observed Service and hook Containers.
pub fn processes(root: &ArgMatches, out: crate::ui::Answer) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let sort = *matches
        .get_one::<ProcessOrder>("sort")
        .ok_or_else(|| Error::usage("sort order is required"))?;
    let scoped = super::operator::scope(root)?;
    let namespace = scoped.as_ref().map(|scoped| scoped.namespace.clone());
    let labels = scoped.clone();
    let then_root = root.clone();
    let asked = with_lister(root, out, no_processes, |client, out| {
        Box::pin(async move {
            let machines = client.machines().await?;
            let (live, down_with_full_disk) = tokio::join!(
                client.observe_services(&machines),
                client.down_with_full_disk(&machines)
            );
            let live = live?;
            let answer = labels.as_ref().map(|scoped| {
                crate::sdk::agent::containers_answer(&machines, &live, &scoped.namespace, None)
            });
            let names: HashMap<MachineId, &MachineName> = machines
                .iter()
                .map(|observed| (observed.machine.id, &observed.machine.name))
                .collect();
            let services = live.services();
            let services = services
                .iter()
                .filter(|service| {
                    namespace
                        .as_ref()
                        .is_none_or(|namespace| service.identity.namespace == *namespace)
                })
                .collect::<Vec<_>>();
            let retiring = retiring(&services);
            let mut containers = services
                .iter()
                .flat_map(|service| service.members())
                .collect::<Vec<_>>();
            sort_processes(&mut containers, sort);
            let gaps = Gaps::of(&live.containers)
                .observed(&machines)
                .down_with_full_disk(&down_with_full_disk)
                .explained(crate::deploy::dead_links(&machines, client.entry_machine()));
            let stored = match gaps.is_complete() {
                true => None,
                false => tokio::time::timeout(
                    crate::connect::observe_read_timeout(),
                    client.runtime_rows(),
                )
                .await
                .ok()
                .and_then(Result::ok),
            };
            let unheard = stored
                .map(|view| silent_services(view.containers(), &gaps, &machines))
                .unwrap_or_default()
                .into_iter()
                .filter(|unheard| {
                    namespace
                        .as_ref()
                        .is_none_or(|namespace| unheard.service.namespace == *namespace)
                })
                .collect::<Vec<_>>();
            let mut observations = process_rows(&containers, &retiring)
                .into_iter()
                .map(Listed::Container)
                .collect::<Vec<_>>();
            observations.extend(unheard.iter().map(Listed::Unheard));
            let table = process_table(
                &containers,
                &unheard,
                labels.as_ref(),
                &names,
                &retiring,
                chrono::Utc::now(),
            );
            out.fanout("containers", &observations, &gaps, || {
                crate::ui::rows(&table);
                if let (Some(scoped), Some(answer)) = (labels.as_ref(), answer.as_ref()) {
                    super::cloud_read::say_not_running(&then_root, scoped, answer, true);
                }
            })
            .map_err(Into::into)
        })
    })?;
    match asked {
        Ok(done) => Ok(done),
        Err((credential, out)) => {
            super::cloud_read::processes(root, &credential, scoped, sort, out)
        }
    }
}

/// How `ps --sort` orders its rows.
#[derive(Clone, Copy)]
pub(in crate::handlers) enum ProcessOrder {
    Service,
    Machine,
    Health,
}

impl ProcessOrder {
    pub(in crate::handlers) const WORDS: &[(&str, Self)] = &[
        ("service", Self::Service),
        ("machine", Self::Machine),
        ("health", Self::Health),
    ];
}

/// What `ps` lists for an Organization with no Servers yet.
fn no_processes(out: crate::ui::Answer) -> Result<crate::ui::Done, Error> {
    let table = process_table(
        &[],
        &[],
        None,
        &HashMap::new(),
        &HashSet::new(),
        chrono::Utc::now(),
    );
    out.fanout(
        "containers",
        &Vec::<Process>::new(),
        &Gaps::default(),
        || {
            crate::ui::rows(&table);
        },
    )
    .map_err(Into::into)
}

fn retiring(services: &[&ServiceObservation]) -> HashSet<ContainerId> {
    services
        .iter()
        .flat_map(|service| &service.containers)
        .map(ServiceContainer::as_observation)
        .filter(|copy| *copy.rotation() == CopyRotation::Out)
        .map(|copy| copy.container_id)
        .collect()
}

fn is_draining(container: ContainerRef<'_>, retiring: &HashSet<ContainerId>) -> bool {
    let observation = container.as_observation();
    matches!(container, ContainerRef::Service(_))
        && observation.runtime.is_running()
        && retiring.contains(&observation.container_id)
}

#[derive(Serialize)]
#[serde(untagged)]
enum Listed<'a> {
    Container(Process<'a>),
    Unheard(&'a Unheard),
}

#[derive(Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
struct Unheard {
    service: QualifiedService,
    machine_id: MachineId,
    server: Silence,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
enum Silence {
    Down,
    NotAnswering,
    DockerStopped,
}

fn silent_services<'a>(
    stored: impl IntoIterator<Item = &'a ContainerObservation>,
    gaps: &Gaps,
    machines: &[MachineObservation],
) -> BTreeSet<Unheard> {
    let docker_stopped = (gaps.failures.iter())
        .filter(|failure| failure.error.is_docker_down())
        .map(|failure| failure.machine_id)
        .collect::<HashSet<_>>();
    let silent = (gaps.failures.iter())
        .filter(|failure| failure.error.target_unanswered() || failure.error.is_docker_down())
        .map(|failure| failure.machine_id)
        .chain(gaps.omitted.iter().copied())
        .collect::<HashSet<_>>();
    let down = machines
        .iter()
        .filter(|observed| observed.membership == MembershipObservation::Down)
        .map(|observed| observed.machine.id)
        .collect::<HashSet<_>>();
    stored
        .into_iter()
        .filter(|container| {
            container.kind == ContainerKind::ServiceContainer
                && silent.contains(&container.machine_id)
        })
        .map(|container| Unheard {
            service: container.identity(),
            machine_id: container.machine_id,
            server: if docker_stopped.contains(&container.machine_id) {
                Silence::DockerStopped
            } else if down.contains(&container.machine_id) {
                Silence::Down
            } else {
                Silence::NotAnswering
            },
        })
        .collect()
}

#[derive(Serialize)]
struct Process<'a> {
    #[serde(flatten)]
    container: &'a ContainerObservation,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    draining: bool,
}

fn process_rows<'a>(
    containers: &[ContainerRef<'a>],
    retiring: &HashSet<ContainerId>,
) -> Vec<Process<'a>> {
    containers
        .iter()
        .map(|container| Process {
            container: container.as_observation(),
            draining: is_draining(*container, retiring),
        })
        .collect()
}

#[derive(Clone, Copy)]
enum Row<'a> {
    Container(ContainerRef<'a>),
    Draining {
        first: ContainerRef<'a>,
        count: usize,
    },
}

impl<'a> Row<'a> {
    fn container(self) -> ContainerRef<'a> {
        match self {
            Row::Container(container)
            | Row::Draining {
                first: container, ..
            } => container,
        }
    }
}

fn collapse_draining<'a>(
    containers: &[ContainerRef<'a>],
    retiring: &HashSet<ContainerId>,
) -> Vec<Row<'a>> {
    let mut entries = Vec::new();
    let mut groups: HashMap<(QualifiedService, MachineId), usize> = HashMap::new();
    for container in containers {
        if !is_draining(*container, retiring) {
            entries.push(Row::Container(*container));
            continue;
        }
        let observation = container.as_observation();
        let key = (observation.identity(), observation.machine_id);
        match groups.get(&key).and_then(|index| entries.get_mut(*index)) {
            Some(Row::Draining { count, .. }) => *count += 1,
            _ => {
                groups.insert(key, entries.len());
                entries.push(Row::Draining {
                    first: *container,
                    count: 1,
                });
            }
        }
    }
    entries
}

fn process_table(
    containers: &[ContainerRef<'_>],
    unheard: &[Unheard],
    scoped: Option<&super::operator::Scoped>,
    names: &HashMap<MachineId, &MachineName>,
    retiring: &HashSet<ContainerId>,
    now: chrono::DateTime<chrono::Utc>,
) -> Table {
    let rows = collapse_draining(containers, retiring)
        .into_iter()
        .map(|entry| {
            let container = entry.container();
            let observation = container.as_observation();
            // Scoped to one Environment, its Namespace on every row says nothing.
            let mut service = scoped.map_or_else(
                || observation.identity().to_string(),
                |scoped| scoped.service_name(observation.service_name()).to_string(),
            );
            if matches!(container, ContainerRef::Hook(_)) {
                service.push_str(", pre-deploy hook");
            }
            let server = server(names, &observation.machine_id);
            match entry {
                Row::Draining { count, .. } => ProcessRow {
                    service,
                    server,
                    state: Cell::status(format!("draining {count}"), Tone::Change),
                    restarts: None,
                    up_since: None,
                    container: None,
                },
                Row::Container(container) => ProcessRow {
                    service,
                    server,
                    state: Cell::status(process_state(observation), state_tone(container)),
                    restarts: observation.run.as_ref().map(|run| run.restart_count),
                    up_since: observation
                        .runtime
                        .is_running()
                        .then_some(observation.run.as_ref())
                        .flatten()
                        .map(|run| {
                            chrono::DateTime::from_timestamp_nanos(run.started_at_unix_nanos)
                        }),
                    container: Some(
                        crate::ui::short_id(observation.container_id.as_str()).to_owned(),
                    ),
                },
            }
        })
        .chain(unheard.iter().map(|unheard| {
            let server = server(names, &unheard.machine_id);
            let state = match unheard.server {
                Silence::Down => format!("unknown ({server} down)"),
                Silence::NotAnswering => format!("unknown ({server} not answering)"),
                Silence::DockerStopped => format!("unknown (Docker stopped on {server})"),
            };
            ProcessRow {
                service: scoped.map_or_else(
                    || unheard.service.to_string(),
                    |scoped| scoped.service_name(&unheard.service.name).to_string(),
                ),
                state: Cell::status(state, Tone::Bad),
                server,
                restarts: None,
                up_since: None,
                container: None,
            }
        }))
        .collect();
    process_rows_table(rows, "No Containers running yet.", now)
}

/// One row of `ps`, from the Servers or through Cloud.
pub(in crate::handlers) struct ProcessRow {
    pub(in crate::handlers) service: String,
    pub(in crate::handlers) server: String,
    pub(in crate::handlers) state: Cell,
    /// Restarts Docker's restart policy made since Ployz last started it. `None` when the
    /// Server does not say.
    pub(in crate::handlers) restarts: Option<i64>,
    /// When a running Container started, on its own Server's clock.
    pub(in crate::handlers) up_since: Option<chrono::DateTime<chrono::Utc>>,
    /// Its short id, shown only once two rows would read the same.
    pub(in crate::handlers) container: Option<String>,
}

/// The one `ps` table: SERVICE SERVER STATE RESTARTS UP, and CONTAINER once two rows read the same.
pub(in crate::handlers) fn process_rows_table(
    rows: Vec<ProcessRow>,
    empty: &str,
    now: chrono::DateTime<chrono::Utc>,
) -> Table {
    let mut seen: HashMap<(&str, &str), usize> = HashMap::new();
    for row in rows.iter().filter(|row| row.container.is_some()) {
        *seen.entry((&row.service, &row.server)).or_default() += 1;
    }
    let clash = seen.values().any(|count| *count > 1);
    let mut header = vec!["SERVICE", "SERVER", "STATE", "RESTARTS", "UP"];
    if clash {
        header.push("CONTAINER");
    }
    let mut table = Table::new(header, empty);
    for row in rows {
        let up = row.up_since.map(|since| {
            let ago = crate::ui::ago(since, now);
            ago.strip_suffix(" ago").unwrap_or(&ago).to_owned()
        });
        let mut cells = vec![
            Cell::from(row.service),
            Cell::from(row.server),
            row.state,
            Cell::from(
                row.restarts
                    .map_or_else(|| "-".to_owned(), |count| count.to_string()),
            ),
            Cell::from(up.unwrap_or_else(|| "-".to_owned())),
        ];
        if clash {
            cells.push(Cell::from(row.container.unwrap_or_default()));
        }
        table.row(cells);
    }
    table
}

/// Green when the Container does its job, red when it needs a look.
fn state_tone(container: ContainerRef<'_>) -> Tone {
    match health_rank(container) {
        0 => Tone::Bad,
        1 => Tone::Change,
        _ => Tone::Good,
    }
}

fn sort_processes(containers: &mut [ContainerRef<'_>], sort: ProcessOrder) {
    containers.sort_by(|left, right| {
        let left_observation = left.as_observation();
        let right_observation = right.as_observation();
        let primary = match sort {
            ProcessOrder::Health => health_rank(*left).cmp(&health_rank(*right)).then_with(|| {
                left_observation
                    .identity()
                    .cmp(&right_observation.identity())
            }),
            ProcessOrder::Machine => left_observation
                .machine_id
                .as_str()
                .cmp(right_observation.machine_id.as_str())
                .then_with(|| {
                    left_observation
                        .identity()
                        .cmp(&right_observation.identity())
                }),
            ProcessOrder::Service => left_observation
                .identity()
                .cmp(&right_observation.identity()),
        };
        primary.then_with(|| {
            left_observation
                .container_id
                .as_str()
                .cmp(right_observation.container_id.as_str())
        })
    });
}

/// A runtime state in words: `running`, `running, unhealthy`, `exited with code 1`,
/// or `stopped` for a run its Machine stopped on request.
pub(crate) fn process_state(observation: &ContainerObservation) -> String {
    match &observation.runtime {
        ContainerRuntimeObservation::Running {
            health: HealthObservation::NotConfigured,
        } => "running".into(),
        ContainerRuntimeObservation::Running { health } => format!("running, {}", health.as_str()),
        ContainerRuntimeObservation::Exited { .. } if observation.stopped => "stopped".into(),
        other @ (ContainerRuntimeObservation::Created
        | ContainerRuntimeObservation::Paused
        | ContainerRuntimeObservation::Restarting
        | ContainerRuntimeObservation::Exited { .. }
        | ContainerRuntimeObservation::Removing
        | ContainerRuntimeObservation::Dead
        | ContainerRuntimeObservation::Unknown { .. }) => other.to_string(),
    }
}

fn health_rank(container: ContainerRef<'_>) -> u8 {
    if let ContainerRef::Hook(container) = container
        && matches!(
            container.as_observation().runtime,
            ContainerRuntimeObservation::Exited { code: 0 }
        )
    {
        return 3;
    }
    runtime_health_rank(&container.as_observation().runtime)
}

fn runtime_health_rank(runtime: &ContainerRuntimeObservation) -> u8 {
    match runtime {
        ContainerRuntimeObservation::Running {
            health: HealthObservation::Unhealthy | HealthObservation::Failing,
        }
        | ContainerRuntimeObservation::Dead => 0,
        ContainerRuntimeObservation::Running {
            health: HealthObservation::Healthy,
        } => 2,
        ContainerRuntimeObservation::Running { .. } => 3,
        ContainerRuntimeObservation::Created
        | ContainerRuntimeObservation::Paused
        | ContainerRuntimeObservation::Restarting
        | ContainerRuntimeObservation::Exited { .. }
        | ContainerRuntimeObservation::Removing
        | ContainerRuntimeObservation::Unknown { .. } => 1,
    }
}

/// Restart the addressed Environment's Services one Container at a time. A Container is
/// started again even when stopping it failed, and the first one that does not come back
/// ends the restart, so the Containers not yet restarted keep serving.
pub(super) fn restart(root: &ArgMatches, out: crate::ui::Answer) -> Result<crate::ui::Done, Error> {
    lifecycle(root, Lifecycle::Restart, out)
}

pub(super) fn start(root: &ArgMatches, out: crate::ui::Answer) -> Result<crate::ui::Done, Error> {
    lifecycle(root, Lifecycle::Start, out)
}

pub(super) fn stop(root: &ArgMatches, out: crate::ui::Answer) -> Result<crate::ui::Done, Error> {
    lifecycle(root, Lifecycle::Stop, out)
}

/// What start, stop and restart do to a Container.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Lifecycle {
    Start,
    Stop,
    Restart,
}

impl From<Lifecycle> for ContainerAction {
    fn from(lifecycle: Lifecycle) -> Self {
        match lifecycle {
            Lifecycle::Start => Self::Start,
            Lifecycle::Stop => Self::Stop,
            Lifecycle::Restart => Self::Restart,
        }
    }
}

/// Start or stop the addressed Environment's Services.
fn lifecycle(
    root: &ArgMatches,
    action: Lifecycle,
    out: crate::ui::Answer,
) -> Result<crate::ui::Done, Error> {
    let leaf = leaf_matches(root);
    let namespace = super::operator::scope(root)?;
    let selectors = change_selectors(leaf, namespace.as_ref())?;
    let (signal, timeout) = stop_options(leaf, action)?;
    let hint = super::store::next(leaf, &["ps"]);
    with_client(root, |client| {
        Box::pin(async move {
            let machines = client.machines().await?;
            let live = client
                .live_services_from(&machines, EnvironmentValues::Redacted)
                .await?;
            let names: HashMap<MachineId, &MachineName> = machines
                .iter()
                .map(|observed| (observed.machine.id, &observed.machine.name))
                .collect();
            Gaps::of(&live.containers).observed(&machines).warn();
            let observed = live.services();
            let services = select_services(&observed, &selectors)?;
            // A restart rolls: each Container is stopped, then started and serving, before the next one stops,
            // and it stops at the first that does not come back, so a Service with more than one replica keeps
            // serving throughout.
            let rolling: Vec<ServiceObservation> = if action == Lifecycle::Restart {
                services
                    .iter()
                    .flat_map(|service| {
                        service
                            .containers
                            .iter()
                            .map(|container| ServiceObservation {
                                containers: vec![container.clone()],
                                hook_containers: Vec::new(),
                                ..(*service).clone()
                            })
                    })
                    .collect()
            } else {
                Vec::new()
            };
            let batches: Vec<Vec<&ServiceObservation>> = if rolling.is_empty() {
                vec![services]
            } else {
                rolling.iter().map(|one| vec![one]).collect()
            };
            let cancellation = cancellation_on_ctrl_c();
            let _cancel_listener = cancellation.clone().drop_guard();
            let client = &*client;
            let outcome = run_batches(&batches, &cancellation, |services| {
                let (signal, timeout) = match action {
                    Lifecycle::Stop | Lifecycle::Restart => (signal.clone(), timeout),
                    Lifecycle::Start => (None, None),
                };
                let (live, names, cancellation) = (&live, &names, &cancellation);
                async move {
                    apply_service_action(
                        client,
                        live,
                        names,
                        services,
                        (action.into(), signal, timeout),
                        cancellation,
                    )
                    .await
                }
            })
            .await?;
            let untouched: Vec<UntouchedContainer> = rolling
                .iter()
                .skip(rolling.len().saturating_sub(outcome.untouched))
                .flat_map(|one| {
                    one.containers.iter().map(|container| UntouchedContainer {
                        service: one.identity.clone(),
                        machine_id: container.as_observation().machine_id,
                        container_id: container.as_observation().container_id,
                    })
                })
                .collect();
            if !untouched.is_empty() {
                let rest = untouched
                    .iter()
                    .map(|left| format!("{} on {}", left.service, server(&names, &left.machine_id)))
                    .collect::<Vec<_>>()
                    .join(", ");
                crate::ui::warn(format!(
                    "Stopped the restart. The rest are untouched: {rest}."
                ));
            }
            let done = out.json_only(&ServiceActionResult {
                next: outcome.finish().is_err().then_some(hint.as_str()),
                untouched: &untouched,
                ..outcome.result(&live)
            })?;
            outcome.finish().map(|()| done)
        })
    })
}

/// Run the action on each batch in turn. The first batch with a Container the action
/// failed on ends the run, and the batches after it count as untouched. A run
/// `cancellation` cut short ends as cancelled.
async fn run_batches<'a, B, F, Fut>(
    batches: &'a [B],
    cancellation: &CancellationToken,
    mut step: F,
) -> Result<ServiceActionOutcome, Error>
where
    F: FnMut(&'a B) -> Fut,
    Fut: Future<Output = Result<ServiceActionOutcome, Error>>,
{
    let mut outcome = ServiceActionOutcome {
        containers: Vec::new(),
        container_failures: Vec::new(),
        partial: false,
        interrupted: false,
        untouched: 0,
    };
    for (ran, services) in batches.iter().enumerate() {
        if cancellation.is_cancelled() {
            outcome.partial = true;
            break;
        }
        outcome = outcome.then(step(services).await?);
        if !outcome.container_failures.is_empty() {
            outcome.untouched = batches.len() - ran - 1;
            break;
        }
    }
    outcome.interrupted = cancellation.is_cancelled();
    Ok(outcome)
}

struct ServiceActionOutcome {
    /// One entry per Container the action reached.
    containers: Vec<ChangedContainer>,
    /// One entry per Container the action failed on.
    container_failures: Vec<ContainerFailure>,
    partial: bool,
    /// Ctrl-C ended the command.
    interrupted: bool,
    /// Batches left unrun because an earlier one failed a Container.
    untouched: usize,
}

#[derive(Serialize)]
struct UntouchedContainer {
    service: QualifiedService,
    machine_id: MachineId,
    container_id: ContainerId,
}

#[derive(Serialize)]
struct ChangedContainer {
    action: String,
    service: QualifiedService,
    machine_id: MachineId,
    container_id: ContainerId,
    #[serde(skip_serializing_if = "Option::is_none")]
    handed_back: Option<HandedBack>,
}

#[derive(Serialize)]
struct ContainerFailure {
    machine_id: MachineId,
    container_id: ContainerId,
    error: RpcError,
}

/// The `--json` result of start and stop.
#[derive(Serialize)]
struct ServiceActionResult<'a> {
    containers: &'a [ChangedContainer],
    /// Containers the action failed on.
    container_failures: &'a [ContainerFailure],
    /// Containers a restart left as they were after an earlier one did not come back.
    untouched: &'a [UntouchedContainer],
    /// Machines whose Live Observation failed before the action.
    failures: &'a [MachineFailure<RpcError>],
    omitted: &'a [MachineId],
    #[serde(skip_serializing_if = "Option::is_none")]
    next: Option<&'a str>,
}

impl ServiceActionOutcome {
    fn result<'a>(&'a self, live: &'a LiveServices<RpcError>) -> ServiceActionResult<'a> {
        ServiceActionResult {
            containers: &self.containers,
            container_failures: &self.container_failures,
            untouched: &[],
            failures: &live.containers.failures,
            omitted: &live.containers.omissions,
            next: None,
        }
    }

    fn finish(&self) -> Result<(), Error> {
        if self.interrupted {
            Err(Error::partial().interrupted())
        } else if self.partial {
            Err(Error::partial())
        } else {
            Ok(())
        }
    }

    /// This step's outcome followed by `later`'s.
    fn then(mut self, later: Self) -> Self {
        self.containers.extend(later.containers);
        self.container_failures.extend(later.container_failures);
        self.partial |= later.partial;
        self
    }
}

async fn apply_service_action(
    client: &crate::connect::Client,
    live: &LiveServices<RpcError>,
    names: &HashMap<MachineId, &MachineName>,
    services: &[&ServiceObservation],
    (action, signal, timeout): (ContainerAction, Option<String>, Option<u16>),
    cancellation: &CancellationToken,
) -> Result<ServiceActionOutcome, Error> {
    let service_container_ids = services
        .iter()
        .copied()
        .flat_map(|service| service.containers_for(action))
        .map(|container| container.as_observation().container_id)
        .collect::<HashSet<_>>();
    let mut changed = Vec::new();
    let mut rows = Vec::new();
    let mut container_failures = Vec::new();
    let mut partial = false;
    for service in services {
        let outcomes = client
            .clone()
            .change_observed_service(service, action, signal.clone(), timeout, cancellation)
            .await;
        for success in outcomes.successes {
            let on = server(names, &success.machine_id);
            let ChangedCopy {
                container_id,
                handed_back,
            } = success.value;
            match handed_back {
                Some(HandedBack::Restored) => crate::ui::stream(format_args!(
                    "Brought back the old version of {} on {on}.",
                    service.identity
                )),
                Some(HandedBack::KeptReplacement) => crate::ui::stream(format_args!(
                    "Kept the new version of {} on {on}: the deploy already switched to it.",
                    service.identity
                )),
                None => crate::ui::stream(format_args!(
                    "{} {} on {on}.",
                    past(action),
                    service.identity
                )),
            }
            rows.push(ChangedContainer {
                action: action.to_string(),
                service: service.identity.clone(),
                machine_id: success.machine_id,
                container_id,
                handed_back,
            });
            if handed_back.is_none() && service_container_ids.contains(&container_id) {
                changed.push((success.machine_id, container_id));
            }
        }
        for failure in outcomes.failures {
            let what = format!(
                "Could not {action} {} on {}",
                service.identity,
                server(names, &failure.machine_id)
            );
            if ployz_core::StorageCapacityError::pool_missing(&failure.error.error) {
                crate::ui::warn(format!("{what}: {}", failure.error.error.message));
            } else {
                crate::ui::warn_cause(what, &failure.error.error);
            }
            container_failures.push(ContainerFailure {
                machine_id: failure.machine_id,
                container_id: failure.error.container_id,
                error: failure.error.error,
            });
            partial = true;
        }
    }
    if matches!(action, ContainerAction::Start | ContainerAction::Restart) {
        // A start waits for each healthcheck the way a Deploy does.
        let waits = join_all(changed.iter().map(|(machine_id, container_id)| async {
            client
                .wait_until_ready(machine_id, container_id, cancellation)
                .await
        }))
        .await;
        for ((machine_id, container_id), wait) in changed.into_iter().zip(waits) {
            let error = match wait {
                Ok(()) => continue,
                Err(HealthWaitError::Inspect(error)) => error,
                Err(HealthWaitError::Health(failure)) => unhealthy(&failure),
            };
            crate::ui::warn_cause(
                format_args!(
                    "{container_id} on {} did not become healthy",
                    server(names, &machine_id)
                ),
                &error,
            );
            container_failures.push(ContainerFailure {
                machine_id,
                container_id,
                error,
            });
            partial = true;
        }
    }
    if !live.containers.all_targets_succeeded() {
        partial = true;
    }
    Ok(ServiceActionOutcome {
        containers: rows,
        container_failures,
        partial,
        interrupted: false,
        untouched: 0,
    })
}

fn unhealthy(failure: &HealthFailure) -> RpcError {
    RpcError::unavailable(format!(
        "The Container's healthcheck did not pass: {failure}."
    ))
    .with_details(serde_json::to_value(failure).unwrap_or_default())
}

fn change_selectors(
    matches: &ArgMatches,
    namespace: Option<&super::operator::Scoped>,
) -> Result<Vec<ServiceSelector>, Error> {
    matches
        .get_many::<String>("service")
        .ok_or_else(|| Error::usage("at least one Service selector is required"))?
        .map(|selector| {
            super::operator::current(ServiceSelector::parse(selector.as_str())?, namespace)
        })
        .collect()
}

fn select_services<'a>(
    services: &'a [ployz_core::ServiceObservation],
    selectors: &[ServiceSelector],
) -> Result<Vec<&'a ployz_core::ServiceObservation>, Error> {
    let mut seen = HashSet::new();
    let mut selected = Vec::new();
    for selector in selectors {
        let service = select_service(services, selector)?;
        if seen.insert(&service.identity) {
            selected.push(service);
        }
    }
    Ok(selected)
}

fn stop_options(
    matches: &ArgMatches,
    action: Lifecycle,
) -> Result<(Option<String>, Option<u16>), Error> {
    if action == Lifecycle::Start {
        return Ok((None, None));
    }
    let signal = matches.get_one::<String>("signal").cloned();
    let timeout = matches
        .get_one::<String>("timeout")
        .map(|value| value.parse::<u16>())
        .transpose()?;
    Ok((signal, timeout))
}

/// A Server by name, else by its short ID.
fn server(names: &HashMap<MachineId, &MachineName>, machine_id: &MachineId) -> String {
    names.get(machine_id).map_or_else(
        || crate::ui::short_id(machine_id.as_str()).to_owned(),
        ToString::to_string,
    )
}

const fn past(action: ContainerAction) -> &'static str {
    match action {
        ContainerAction::Start => "Started",
        ContainerAction::Stop => "Stopped",
        ContainerAction::Restart => "Restarted",
        ContainerAction::Remove => "Removed",
    }
}

pub(super) mod authored;
pub(super) mod move_copy;
#[cfg(test)]
mod tests;

pub(super) fn group(command: Command) -> Command {
    base(command, "Manage services")
}

pub(super) fn port_forward_command(command: Command) -> Command {
    super::store::scoped(base(
        command,
        "Forward a local port to a Service's container until interrupted",
    ))
    .arg(positional("service", true).help("Service name"))
    .arg(positional("port", true).help("REMOTE, or LOCAL:REMOTE; LOCAL 0 picks a free port"))
}

fn services() -> Arg {
    Arg::new("service")
        .required(true)
        .num_args(1..)
        .action(ArgAction::Append)
        .help("Service names")
}

pub(super) fn restart_command(command: Command) -> Command {
    stop_flags(base(
        command,
        "Stop, then start, a Service's containers; its configuration is unchanged",
    ))
}

pub(super) fn start_command(command: Command) -> Command {
    super::store::scoped(base(command, "Start a Service's stopped containers"))
        .long_about("Start a Service's stopped containers. A copy a deploy stopped to replace comes back as the old version, and that stops the deploy holding it on its Server, even if the deploy is still running.")
        .arg(services())
}

pub(super) fn stop_command(command: Command) -> Command {
    stop_flags(base(
        command,
        "Stop a Service's containers; they stay until started or deployed",
    ))
}

/// Linux signal names Docker's stop takes, without `SIG`, beside `RTMIN+1..=15` and `RTMAX-1..=14`.
const SIGNALS: [&str; 36] = [
    "ABRT", "ALRM", "BUS", "CHLD", "CLD", "CONT", "FPE", "HUP", "ILL", "INT", "IO", "IOT", "KILL",
    "PIPE", "POLL", "PROF", "PWR", "QUIT", "SEGV", "STKFLT", "STOP", "SYS", "TERM", "TRAP", "TSTP",
    "TTIN", "TTOU", "URG", "USR1", "USR2", "VTALRM", "WINCH", "XCPU", "XFSZ", "RTMIN", "RTMAX",
];

/// A `--signal` Docker can send, checked here so a typo fails before any Server is asked (#2856).
/// The value passes through as typed: Docker reads a name with or without `SIG`, in any case, and
/// an empty one as the image's own stop signal.
fn stop_signal(value: &str) -> Result<String, &'static str> {
    let upper = value.to_ascii_uppercase();
    let name = upper.strip_prefix("SIG").unwrap_or(&upper);
    let offset = |prefix: &str, last: u8| {
        name.strip_prefix(prefix).is_some_and(|offset| {
            !offset.starts_with('0')
                && offset.bytes().all(|byte| byte.is_ascii_digit())
                && offset
                    .parse::<u8>()
                    .is_ok_and(|offset| (1..=last).contains(&offset))
        })
    };
    let known = value.is_empty()
        || SIGNALS.contains(&name)
        || offset("RTMIN+", 15)
        || offset("RTMAX-", 14)
        || value
            .parse::<u8>()
            .is_ok_and(|number| (1..=64).contains(&number));
    if known {
        Ok(value.to_owned())
    } else {
        Err("expected a signal name like SIGTERM or SIGINT, or a number from 1 to 64")
    }
}

fn stop_flags(command: Command) -> Command {
    super::store::scoped(command)
        .arg(services())
        .arg(
            value("signal", None)
                .value_parser(stop_signal)
                .help("Signal sent to stop each container [default: the Service's stopSignal]"),
        )
        .arg(
            value("timeout", Some('t')).help(
                "Seconds to wait after the signal before killing it [default: the Service's stopGracePeriod]",
            ),
        )
}
