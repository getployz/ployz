use std::{
    borrow::Cow,
    cmp::Ordering,
    collections::{BinaryHeap, HashMap, HashSet},
    future::Future,
    pin::Pin,
    time::Duration,
};

use futures_util::{Stream, StreamExt, stream};
use ployz_core::{
    ContainerId, ContainerRef, ContainerSelector, ExecConfig, ExecOptions, ExecRequestFrame,
    FanoutSelector, Hint, LiveLogTarget, LogBody, LogEntry, LogsOptions, MachineId,
    MachineLogService, MachineName, MachineObservation, MachineTarget, Namespace, OpaquePayload,
    PartialResult, QualifiedService, RpcError, RpcErrorCode, ServiceContainer, ServiceObservation,
    ServiceSelector, StreamProtocolError, TailLogsRequest, op, resolve_container_selector,
    resolve_machine_selectors, select_service,
};
use serde_json::Value;
use thiserror::Error;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tonic::Streaming;

use crate::coded::Coded;
use crate::connect::{Client, ConnectError, TransportError};
use input::{ExecMode, InputError, ServiceArg};
use ployz_core::EnvironmentValues;

pub const DEFAULT_EXEC_COMMAND: &[&str] = &[
    "sh",
    "-c",
    "command -v bash >/dev/null 2>&1 && exec bash || exec sh",
];

const LOG_STALL_TIMEOUT: Duration = Duration::from_secs(10);
const LOG_STALL_CHECK: Duration = Duration::from_secs(1);
/// How many Container log streams open at once. 200 at 210 ms open in 3.4 s at 16, 1.3 s at
/// this and 0.9 s at 256, and each open under way holds a file on its Server's daemon, which
/// may have 1024.
const LOGS_OPENED_AT_ONCE: usize = 64;

#[derive(Debug, Error)]
pub enum LogError {
    #[error(transparent)]
    Transport(#[from] TransportError),
    #[error(transparent)]
    Protocol(#[from] StreamProtocolError),
    #[error("{0}")]
    Message(Cow<'static, str>),
}

impl From<tonic::Status> for LogError {
    fn from(status: tonic::Status) -> Self {
        Self::from(TransportError::from(status))
    }
}

pub type LogSource = Pin<Box<dyn Stream<Item = Result<LogEntry, LogError>> + Send>>;

#[derive(Debug, Error)]
pub enum OperatorError {
    #[error(transparent)]
    Connect(#[from] ConnectError),
    #[error(transparent)]
    Selector(#[from] ployz_core::ServiceSelectorError),
    #[error("No running Service {name:?}")]
    NotRunning {
        name: String,
        running_in_scope: Vec<String>,
    },
    /// No container of the Service runs on the Servers that answered, and some did
    /// not answer, so it may run there.
    #[error(
        "No running container of {service:?} on the Servers that answered; {} did not answer.",
        unanswered_names(gaps, names)
    )]
    NotRunningOnAnswered {
        service: String,
        /// The Servers that did not answer, and why. It holds no successes.
        gaps: PartialResult<(), RpcError>,
        names: MachineNames,
    },
    #[error(transparent)]
    MachineSelector(#[from] ployz_core::MachineSelectorError),
    #[error(transparent)]
    Value(#[from] ployz_core::ValueError),
    #[error(transparent)]
    Container(#[from] ployz_core::ContainerSelectorError),
    #[error("Service has no regular containers")]
    NoRegularContainer,
    #[error("Ployz's call to your Server's daemon failed.")]
    Rpc(#[source] TransportError),
    #[error("Stream protocol failed.")]
    Protocol(#[from] StreamProtocolError),
    #[error(transparent)]
    Codec(#[from] ployz_core::CodecError),
    #[error("exec request stream closed")]
    StreamClosed,
    #[error(transparent)]
    Input(#[from] InputError),
    #[error("no regular container of the Service may serve")]
    NoServableContainer,
    #[error("no containers for Service \"{service}\" found on the selected Machines")]
    NoContainersOnMachines { service: ServiceSelector },
    #[error("no Machines found")]
    NoMachines,
    #[error("no Service is running")]
    NoServices,
    #[error("no running container came from this Deployment")]
    NoDeploymentContainers,
    #[error("selected Machine disappeared from the snapshot")]
    SnapshotStale,
    #[error("unsupported Machine log service {service:?}; {expected}")]
    UnsupportedLogService {
        service: String,
        expected: &'static str,
    },
    #[error("Could not open logs for {container} on {server}.")]
    OpenContainerLogs {
        container: String,
        server: String,
        #[source]
        source: Box<OperatorError>,
    },
    #[error("The container for {service} stopped; exec ended.")]
    ExecContainerStopped { service: String },
    #[error("Could not start the command in {container}.")]
    StartExec {
        container: String,
        #[source]
        source: TransportError,
    },
    #[error(
        "Lost the connection to {server}; exec ended, but the command may still be running there."
    )]
    ExecConnectionLost {
        server: String,
        #[source]
        source: TransportError,
    },
    #[error("Could not open {service} logs on Machine {machine_name}.")]
    OpenMachineLogs {
        service: MachineLogService,
        machine_name: MachineName,
        #[source]
        source: Box<OperatorError>,
    },
}

impl Coded for OperatorError {
    fn code(&self) -> RpcErrorCode {
        match self {
            OperatorError::Connect(error) => error.code(),
            OperatorError::Rpc(error)
            | OperatorError::StartExec { source: error, .. }
            | OperatorError::ExecConnectionLost { source: error, .. } => error.to_rpc_error().code,
            OperatorError::Selector(error) => error.code(),
            OperatorError::NotRunning { .. } => RpcErrorCode::NotFound,
            OperatorError::MachineSelector(error) => error.code(),
            OperatorError::Container(error) => error.code(),
            OperatorError::Codec(error) => error.code(),
            OperatorError::OpenContainerLogs { source, .. }
            | OperatorError::OpenMachineLogs { source, .. } => source.code(),
            OperatorError::Input(error) => error.code(),
            OperatorError::Value(_) | OperatorError::UnsupportedLogService { .. } => {
                RpcErrorCode::InvalidArgument
            }
            OperatorError::NoRegularContainer
            | OperatorError::NoContainersOnMachines { .. }
            | OperatorError::NoMachines
            | OperatorError::NoServices
            | OperatorError::NoDeploymentContainers => RpcErrorCode::NotFound,
            OperatorError::StreamClosed
            | OperatorError::NotRunningOnAnswered { .. }
            | OperatorError::ExecContainerStopped { .. }
            | OperatorError::NoServableContainer
            | OperatorError::SnapshotStale => RpcErrorCode::Unavailable,
            OperatorError::Protocol(_) => RpcErrorCode::Internal,
        }
    }

    fn evidence(&self) -> Option<Value> {
        if let Self::StartExec { source, .. } = self {
            return Some(source.to_rpc_error().details);
        }
        if let Self::NotRunningOnAnswered { gaps, .. } = self {
            return Some(
                serde_json::json!({ "failures": gaps.failures, "omitted": gaps.omissions }),
            );
        }
        if let Self::Container(container) = self {
            return container.evidence();
        }
        None
    }

    fn hints(&self) -> Vec<Hint> {
        if let Self::Container(container) = self {
            return container.hints();
        }
        if let Self::NotRunning {
            running_in_scope, ..
        } = self
        {
            return vec![Hint::valid(running_in_scope)];
        }
        Vec::new()
    }
}

impl OperatorError {
    /// Whether this says the Service or its container was not observed, which an
    /// unanswered Server could change.
    fn is_not_found(&self) -> bool {
        matches!(
            self,
            Self::Selector(ployz_core::ServiceSelectorError::NotFound { .. })
                | Self::Container(ployz_core::ContainerSelectorError::NotFound { .. })
                | Self::NoRegularContainer
        )
    }
}

fn unanswered_names(gaps: &PartialResult<(), RpcError>, names: &MachineNames) -> String {
    gaps.failures
        .iter()
        .map(|failure| &failure.machine_id)
        .chain(&gaps.omissions)
        .map(|id| names.name_of(*id))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Every Server's name by id, for the sentences that name a Server the way its
/// person does. It keeps the Server listing's order.
#[derive(Clone, Debug, Default)]
pub struct MachineNames(Vec<(MachineId, MachineName)>);

impl MachineNames {
    #[must_use]
    pub fn of(machines: &[MachineObservation]) -> Self {
        Self(
            machines
                .iter()
                .map(|machine| (machine.machine.id, machine.machine.name.clone()))
                .collect(),
        )
    }

    /// The name of `id`, or the id's own text when no Server of that id was listed.
    #[must_use]
    pub fn name_of(&self, id: MachineId) -> String {
        self.0
            .iter()
            .find(|(listed, _)| *listed == id)
            .map_or_else(|| id.to_string(), |(_, name)| name.to_string())
    }

    pub fn iter(&self) -> impl Iterator<Item = (MachineId, &MachineName)> {
        self.0.iter().map(|(id, name)| (*id, name))
    }
}

impl From<tonic::Status> for OperatorError {
    fn from(status: tonic::Status) -> Self {
        Self::Rpc(TransportError::from(status))
    }
}

impl From<TransportError> for OperatorError {
    fn from(error: TransportError) -> Self {
        Self::Rpc(error)
    }
}

/// Translate [`ExecMode`] into wire [`ExecOptions`].
///
/// Detached does not attach stdin/stdout/stderr and never sets `tty`.
#[must_use]
pub fn exec_options(command: Vec<String>, mode: ExecMode) -> ExecOptions {
    let command = if command.is_empty() {
        DEFAULT_EXEC_COMMAND
            .iter()
            .map(ToString::to_string)
            .collect()
    } else {
        command
    };
    let (attach, tty, detach) = match mode {
        ExecMode::Detached => (false, false, true),
        ExecMode::Attached { tty } => (true, tty, false),
    };
    ExecOptions {
        command,
        attach_stdin: attach,
        attach_stdout: attach,
        attach_stderr: attach,
        tty,
        detach,
    }
}

pub fn select_exec_container<'a>(
    service: &'a ServiceObservation,
    selector: Option<&ContainerSelector>,
) -> Result<&'a ServiceContainer, OperatorError> {
    match selector {
        None => running_container(service)
            .or_else(|| service.containers.first())
            .ok_or(OperatorError::NoRegularContainer),
        Some(selector) => Ok(resolve_container_selector(
            service.containers.iter(),
            selector,
        )?),
    }
}

/// The Service's first running container. A failed Deploy can leave an exited one
/// first in line.
fn running_container(service: &ServiceObservation) -> Option<&ServiceContainer> {
    service
        .containers
        .iter()
        .find(|container| container.as_observation().runtime.is_running())
}

/// The Service Name as the person typed it, not the Namespace the CLI scoped it to.
fn typed_name(selector: &ServiceSelector) -> &str {
    selector.as_str().rsplit('/').next().unwrap_or_default()
}

pub fn select_proxy_container(
    service: &ServiceObservation,
) -> Result<&ServiceContainer, OperatorError> {
    service
        .containers
        .iter()
        .find(|container| container.as_observation().runtime.may_serve())
        .ok_or(OperatorError::NoServableContainer)
}

pub struct ExecSession {
    pub input: mpsc::Sender<OpaquePayload>,
    pub output: ExecOutput,
    pub target: ExecTarget,
}

/// The frames an exec's Server sends back.
pub struct ExecOutput {
    frames: Streaming<OpaquePayload>,
    /// The Server's name, or its ID when the Cluster lists no name for it.
    server: String,
    /// Ends the output with the client that opened it.
    refused: crate::cluster::Refusal,
}

impl ExecOutput {
    /// The next frame. A stream that breaks without the Server's own answer lost
    /// its connection to the Server. Once the client that opened it has ended, the
    /// refusal instead of any frame.
    pub async fn next(&mut self) -> Option<Result<OpaquePayload, OperatorError>> {
        if let Err(refused) = self.refused.check() {
            return Some(Err(refused.into()));
        }
        let frame = self.frames.next().await?;
        if let Err(refused) = self.refused.check() {
            return Some(Err(refused.into()));
        }
        Some(frame.map_err(|status| {
            let source = TransportError::from_stream_status(status);
            if source.answered() {
                OperatorError::Rpc(source)
            } else {
                OperatorError::ExecConnectionLost {
                    server: self.server.clone(),
                    source,
                }
            }
        }))
    }
}

/// The container an exec session runs in.
#[derive(Clone, Debug)]
pub struct ExecTarget {
    pub service: ployz_core::ServiceKey,
    pub machine_id: MachineId,
    pub container_id: ContainerId,
}

/// An exec's container stopped running while the exec ran.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ContainerStopped {
    /// Another container of the Service runs now, so exec can attach again.
    pub another_runs: bool,
}

pub struct LogInput {
    pub identity: String,
    /// The Server the stream comes from.
    pub machine: ployz_core::MachineId,
    pub stream: LogSource,
}

/// Why the follow merger could not deliver a line.
#[derive(Debug, PartialEq, Eq)]
pub enum LogFault {
    /// A stream failed, or its Server sent an error.
    Error(String),
    /// A Server stopped answering: its stream sent nothing for the stall timeout, or the
    /// connection it came over was lost.
    Stalled(ployz_core::MachineId),
}

pub async fn open_exec(
    client: &mut Client,
    service_selector: &ServiceSelector,
    container_selector: Option<&ContainerSelector>,
    options: ExecOptions,
) -> Result<ExecSession, OperatorError> {
    let machines = client.machines().await?;
    // On a Server yet to answer, a bare name may match another Namespace's Service,
    // and a container selector may match a container.
    let settles_early =
        container_selector.is_none() && QualifiedService::parse(service_selector.as_str()).is_ok();
    let live = client
        .live_services_until(
            &machines,
            EnvironmentValues::Redacted,
            crate::connect::target_read_timeout(),
            |live| {
                settles_early
                    && select_service(&live.services(), service_selector)
                        .is_ok_and(|service| running_container(service).is_some())
            },
        )
        .await?;
    let services = live.services();
    let selected = select_service(&services, service_selector)
        .map_err(OperatorError::from)
        .and_then(|service| Ok((service, select_exec_container(service, container_selector)?)));
    let names = MachineNames::of(&machines);
    let gaps = &live.containers;
    // A named container gets its own error: "no running container of the Service"
    // would contradict a Server that answered with one.
    let unanswered =
        container_selector.is_none() && (!gaps.failures.is_empty() || !gaps.omissions.is_empty());
    let (service, container) = match selected {
        Ok((service, container))
            if !unanswered || container.as_observation().runtime.is_running() =>
        {
            (service, container.as_observation())
        }
        Err(error) if !unanswered || !error.is_not_found() => return Err(error),
        Ok(_) | Err(_) => {
            return Err(OperatorError::NotRunningOnAnswered {
                service: typed_name(service_selector).to_owned(),
                gaps: PartialResult {
                    successes: Vec::new(),
                    failures: live.containers.failures,
                    omissions: live.containers.omissions,
                },
                names,
            });
        }
    };
    let machine_id = container.machine_id;
    let config = ExecRequestFrame::Config(ExecConfig {
        container_id: container.container_id,
        options,
    })
    .encode()?;
    let (sender, receiver) = mpsc::channel(32);
    sender
        .send(config)
        .await
        .map_err(|_| OperatorError::StreamClosed)?;
    let server = names.name_of(machine_id);
    let frames = client
        .open_stream::<op::Exec>(
            Some(&MachineTarget::from(&machine_id)),
            tokio_stream::wrappers::ReceiverStream::new(receiver),
        )
        .await
        .map_err(|source| OperatorError::StartExec {
            container: container.display_name.clone(),
            source: source.addressed_as(&server),
        })?;
    Ok(ExecSession {
        input: sender,
        output: ExecOutput {
            frames,
            server,
            refused: client.refusal(),
        },
        target: ExecTarget {
            service: service.key(),
            machine_id,
            container_id: container.container_id,
        },
    })
}

/// Observe whether `target`'s container stopped running, and whether another
/// container of its Service runs. Only its own Machine's answer counts as proof:
/// the container listed there as exited, dead or being removed, or absent from it.
/// `None` for any other state, and when that Machine did not answer, since absence
/// from a partial view proves nothing.
///
/// # Errors
/// Returns the connect error when the Machines cannot be listed.
pub async fn exec_container_stopped(
    client: &mut Client,
    target: &ExecTarget,
) -> Result<Option<ContainerStopped>, OperatorError> {
    use ployz_core::ContainerRuntimeObservation::{Dead, Exited, Removing};
    let machines = client.machines().await?;
    let live = client
        .live_services_from(&machines, EnvironmentValues::Redacted)
        .await?;
    let Some(answer) = live
        .containers
        .successes
        .iter()
        .find(|answer| answer.machine_id == target.machine_id)
    else {
        return Ok(None);
    };
    match answer
        .value
        .iter()
        .find(|container| container.container_id == target.container_id)
        .map(|container| &container.runtime)
    {
        None | Some(Exited { .. } | Dead | Removing) => {}
        Some(_) => return Ok(None),
    }
    let another_runs = live
        .services()
        .iter()
        .filter(|service| service.key() == target.service)
        .flat_map(|service| &service.containers)
        .map(ServiceContainer::as_observation)
        .any(|container| {
            container.container_id != target.container_id && container.runtime.is_running()
        });
    Ok(Some(ContainerStopped { another_runs }))
}

/// Ask the Servers `machine_selectors` names, every Server without one, which
/// Service containers they run. A down Server is asked too, so it is a gap
/// rather than an unknown name.
pub async fn observe_service_logs(
    client: &mut Client,
    machine_selectors: &[FanoutSelector],
) -> Result<LogScope, OperatorError> {
    let machines = client.machines().await?;
    let asked = asked_machines(&machines, machine_selectors)?;
    let live = client.observe_services(&machines).await?;
    let unanswered = Unanswered {
        failures: live
            .containers
            .failures
            .iter()
            .filter(|failure| asked.contains(&failure.machine_id))
            .cloned()
            .collect(),
        omissions: live
            .containers
            .omissions
            .iter()
            .filter(|machine_id| asked.contains(machine_id))
            .copied()
            .collect(),
        names: MachineNames::of(&machines),
        machines,
    };
    Ok(LogScope {
        asked,
        live,
        unanswered,
        resume: HashMap::new(),
    })
}

/// The Servers a logs command asks: those `selectors` name, whatever their
/// membership, or every Server without one.
pub fn asked_machines(
    machines: &[MachineObservation],
    selectors: &[FanoutSelector],
) -> Result<HashSet<ployz_core::MachineId>, OperatorError> {
    if selectors.is_empty() {
        return Ok(machines.iter().map(|machine| machine.machine.id).collect());
    }
    let visible = machines
        .iter()
        .map(|observation| observation.machine.clone())
        .collect::<Vec<_>>();
    Ok(resolve_machine_selectors(&visible, selectors)?
        .into_iter()
        .map(|machine| machine.id)
        .collect())
}

/// What the asked Servers run, and which of them did not answer.
pub struct LogScope {
    asked: HashSet<ployz_core::MachineId>,
    live: ployz_core::LiveServices<ployz_core::RpcError>,
    pub unanswered: Unanswered,
    /// Where a Container that an earlier read printed from is read from now, instead of
    /// from the request's options: it isn't read again from the start.
    resume: HashMap<ContainerId, i64>,
}

/// Open log streams for `args`; none means every Service in `namespace`, or in the
/// whole Cluster without one. `deployment` keeps only the containers that
/// Deployment created.
pub async fn open_service_logs(
    client: &mut Client,
    scope: &LogScope,
    args: &[ServiceArg],
    namespace: Option<&Namespace>,
    options: LogsOptions,
    cancellation: CancellationToken,
    deployment: Option<&str>,
) -> Result<Vec<LogInput>, OperatorError> {
    let services = scope.live.services();
    let client = &*client;
    let mut asks = Vec::new();
    let mut refused = None;
    for target in log_targets(&services, &scope.asked, args, namespace, deployment) {
        let (service, containers) = match target {
            Ok(target) => target,
            // Told only if every stream named before it opens.
            Err(error) => {
                refused = Some(error);
                break;
            }
        };
        for container in containers {
            let observation = container.as_observation();
            let options = scope.resume.get(&observation.container_id).map_or_else(
                || options.clone(),
                |last| LogsOptions {
                    tail: -1,
                    since_nanos: Some(*last),
                    ..options.clone()
                },
            );
            let request = op::TailLogs::into_request(TailLogsRequest {
                target: LiveLogTarget::Container(observation.container_id),
                options,
            })
            .encode()?;
            let identity = format!("{service}/{}", observation.display_name);
            asks.push((observation, identity, request));
        }
    }
    // `buffered` yields in the order asked, whichever answers first, and that orders the
    // printed names and picks the failure told.
    let mut opening = stream::iter(asks)
        .map(|(observation, identity, request)| async move {
            let target = MachineTarget::from(&observation.machine_id);
            let opened = client
                .open_stream::<op::TailLogs>(Some(&target), tokio_stream::once(request))
                .await
                .map(|stream| stream_input(identity, observation.machine_id, stream));
            (observation, opened)
        })
        .buffered(LOGS_OPENED_AT_ONCE);
    let mut inputs = Vec::new();
    while let Some((observation, opened)) = opening.next().await {
        // TODO: earlier Container log streams intentionally survive until the
        // parent cancellation token is cancelled.
        if let Err(error) =
            open_log_input(&mut inputs, &cancellation, std::future::ready(opened)).await
        {
            let server = scope.unanswered.names.name_of(observation.machine_id);
            return Err(OperatorError::OpenContainerLogs {
                container: observation.display_name.clone(),
                source: Box::new(error.addressed_as(&server).into()),
                server,
            });
        }
    }
    refused.map_or(Ok(inputs), Err)
}

/// The containers on the asked Servers each of `args` streams from, in argument
/// order; none means every Service in `namespace`, and any of them with nothing
/// there is skipped.
fn log_targets<'a>(
    services: &'a [ServiceObservation],
    asked: &HashSet<ployz_core::MachineId>,
    args: &[ServiceArg],
    namespace: Option<&Namespace>,
    deployment: Option<&str>,
) -> Vec<Result<(ServiceSelector, Vec<ContainerRef<'a>>), OperatorError>> {
    let every = args.is_empty();
    let every_arg;
    let args = if every {
        every_arg = services
            .iter()
            .filter(|service| {
                namespace.is_none_or(|namespace| service.identity.namespace == *namespace)
            })
            // By ID: two Services may share a name, and each is its own.
            .map(|service| ServiceArg {
                service: ServiceSelector::from(&service.service_id),
                containers: Vec::new(),
            })
            .collect::<Vec<_>>();
        if every_arg.is_empty() {
            return vec![Err(OperatorError::NoServices)];
        }
        every_arg.as_slice()
    } else {
        args
    };
    let mut targets = Vec::new();
    for arg in args {
        let selected = select_service(services, &arg.service)
            .map_err(|error| not_running(services, namespace, error))
            .and_then(|service| {
                select_log_containers(service, &arg.containers)
                    .map(|containers| (service.identity.clone(), containers))
            });
        let (identity, containers) = match selected {
            Ok(selected) => selected,
            Err(error) => {
                targets.push(Err(error));
                continue;
            }
        };
        let containers = containers
            .into_iter()
            .filter(|container| {
                let observation = container.as_observation();
                asked.contains(&observation.machine_id)
                    && deployment.is_none_or(|id| observation.deployment_label() == Some(id))
            })
            .collect::<Vec<_>>();
        if containers.is_empty() {
            if every {
                continue;
            }
            targets.push(Err(OperatorError::NoContainersOnMachines {
                service: arg.service.clone(),
            }));
            continue;
        }
        // Every Service is asked by its ID, and shown by its name.
        let shown = if every {
            ServiceSelector::from(&identity)
        } else {
            arg.service.clone()
        };
        targets.push(Ok((shown, containers)));
    }
    if targets.is_empty() {
        targets.push(Err(if deployment.is_some() {
            OperatorError::NoDeploymentContainers
        } else {
            OperatorError::NoServices
        }));
    }
    targets
}

fn not_running(
    services: &[ServiceObservation],
    namespace: Option<&Namespace>,
    error: ployz_core::ServiceSelectorError,
) -> OperatorError {
    let running_in_scope: Vec<String> = services
        .iter()
        .filter(|service| {
            namespace.is_none_or(|namespace| service.identity.namespace == *namespace)
        })
        .map(|service| service.identity.name.to_string())
        .collect();
    match error {
        ployz_core::ServiceSelectorError::NotFound { selector } if !running_in_scope.is_empty() => {
            OperatorError::NotRunning {
                name: typed_name(&selector).to_owned(),
                running_in_scope,
            }
        }
        error @ (ployz_core::ServiceSelectorError::NotFound { .. }
        | ployz_core::ServiceSelectorError::NameAmbiguity { .. }) => error.into(),
    }
}

impl LogScope {
    /// Read each Container in `last` from the nanosecond it last printed.
    pub fn resume_from(&mut self, last: HashMap<ContainerId, i64>) {
        self.resume = last;
    }

    #[must_use]
    pub fn running(&self) -> std::collections::BTreeSet<ContainerId> {
        self.live
            .services()
            .iter()
            .flat_map(ServiceObservation::members)
            .map(|container| container.as_observation())
            .filter(|container| self.asked.contains(&container.machine_id))
            .map(|container| container.container_id)
            .collect()
    }

    /// The Deployment that created each running container, for `--json`.
    #[must_use]
    pub fn deployments(&self) -> HashMap<ContainerId, String> {
        self.live
            .services()
            .iter()
            .flat_map(ServiceObservation::members)
            .filter_map(|container| {
                let observation = container.as_observation();
                observation
                    .deployment_label()
                    .map(|deployment| (observation.container_id, deployment.to_owned()))
            })
            .collect()
    }
}

/// Asked Servers whose Live Observation failed or was skipped, with every
/// Server's name.
pub struct Unanswered {
    pub failures: Vec<ployz_core::MachineFailure<ployz_core::RpcError>>,
    pub omissions: Vec<ployz_core::MachineId>,
    pub names: MachineNames,
    /// The entry's listing, which tells a down Server from a silent one.
    pub machines: Vec<MachineObservation>,
}

pub async fn open_machine_logs(
    client: &mut Client,
    services: &[String],
    machine_selectors: &[FanoutSelector],
    options: LogsOptions,
    cancellation: CancellationToken,
) -> Result<Vec<LogInput>, OperatorError> {
    let services = if services.is_empty() {
        vec![MachineLogService::Ployz]
    } else {
        services
            .iter()
            .map(|service| {
                service.parse::<MachineLogService>().map_err(|expected| {
                    OperatorError::UnsupportedLogService {
                        service: service.clone(),
                        expected,
                    }
                })
            })
            .collect::<Result<Vec<_>, _>>()?
    };
    let machines = client.machines().await?;
    let machines = select_machines(&machines, machine_selectors)?;
    let mut inputs = Vec::new();
    for service in services {
        for machine in &machines {
            let request = op::TailLogs::into_request(TailLogsRequest {
                target: LiveLogTarget::Machine(service),
                options: options.clone(),
            })
            .encode()?;
            let identity = format!("{service}@{}", machine.machine.name);
            let target = MachineTarget::from(&machine.machine.id);
            // TODO: earlier Machine log streams intentionally survive until the
            // parent cancellation token is cancelled.
            if let Err(error) = open_log_input(&mut inputs, &cancellation, async {
                client
                    .open_stream::<op::TailLogs>(Some(&target), tokio_stream::once(request))
                    .await
                    .map(|stream| stream_input(identity, machine.machine.id, stream))
            })
            .await
            {
                return Err(OperatorError::OpenMachineLogs {
                    service,
                    machine_name: machine.machine.name.clone(),
                    source: Box::new(error.addressed_as(machine.machine.name.as_str()).into()),
                });
            }
        }
    }
    Ok(inputs)
}

pub fn stream_input(
    identity: String,
    machine: ployz_core::MachineId,
    stream: Streaming<OpaquePayload>,
) -> LogInput {
    LogInput {
        identity,
        machine,
        stream: Box::pin(stream.map(|result| {
            result
                .map_err(LogError::from)
                .and_then(|payload| LogEntry::decode(&payload).map_err(LogError::from))
        })),
    }
}

fn preserve_open_inputs(inputs: Vec<LogInput>, cancellation: CancellationToken) {
    for mut input in inputs {
        let cancellation = cancellation.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    () = cancellation.cancelled() => return,
                    entry = input.stream.next() => if entry.is_none() { return },
                }
            }
        });
    }
}

pub async fn open_log_input(
    inputs: &mut Vec<LogInput>,
    cancellation: &CancellationToken,
    open: impl Future<Output = Result<LogInput, TransportError>>,
) -> Result<(), TransportError> {
    match open.await {
        Ok(input) => {
            inputs.push(input);
            Ok(())
        }
        Err(error) => {
            preserve_open_inputs(std::mem::take(inputs), cancellation.clone());
            Err(error)
        }
    }
}

pub fn select_log_containers<'a>(
    service: &'a ServiceObservation,
    selectors: &[ContainerSelector],
) -> Result<Vec<ContainerRef<'a>>, OperatorError> {
    let all = service.members().collect::<Vec<_>>();
    if selectors.is_empty() {
        return Ok(all);
    }
    let mut selected = Vec::new();
    for selector in selectors {
        let container = *resolve_container_selector(all.iter(), selector)?;
        if !selected.iter().any(|selected: &ContainerRef<'a>| {
            selected.as_observation().container_id == container.as_observation().container_id
        }) {
            selected.push(container);
        }
    }
    Ok(selected)
}

pub fn select_machines<'a>(
    machines: &'a [MachineObservation],
    selectors: &[FanoutSelector],
) -> Result<Vec<&'a MachineObservation>, OperatorError> {
    let eligible = machines
        .iter()
        .filter(|machine| machine.invites_rpc())
        .collect::<Vec<_>>();
    if selectors.is_empty() {
        if eligible.is_empty() {
            return Err(OperatorError::NoMachines);
        }
        return Ok(eligible);
    }
    let visible = eligible
        .iter()
        .map(|observation| observation.machine.clone())
        .collect::<Vec<_>>();
    resolve_machine_selectors(&visible, selectors)?
        .into_iter()
        .map(|machine| {
            eligible
                .iter()
                .copied()
                .find(|observation| observation.machine.id == machine.id)
                .ok_or(OperatorError::SnapshotStale)
        })
        .collect()
}

struct LogEvent {
    index: usize,
    entry: Option<Result<LogEntry, LogError>>,
}

enum LogState {
    Live,
    Stalled,
    Closed,
}

struct LogInputState {
    identity: String,
    machine: ployz_core::MachineId,
    watermark: i64,
    last_activity: tokio::time::Instant,
    state: LogState,
}

struct QueuedLog {
    timestamp: i64,
    sequence: u64,
    entry: LogEntry,
}

impl Eq for QueuedLog {}

impl PartialEq for QueuedLog {
    fn eq(&self, other: &Self) -> bool {
        self.timestamp == other.timestamp && self.sequence == other.sequence
    }
}

impl Ord for QueuedLog {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .timestamp
            .cmp(&self.timestamp)
            .then_with(|| other.sequence.cmp(&self.sequence))
    }
}

impl PartialOrd for QueuedLog {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[must_use]
pub fn merge_logs(
    inputs: Vec<LogInput>,
    cancellation: CancellationToken,
) -> mpsc::Receiver<Result<LogEntry, LogFault>> {
    merge_logs_with_options(inputs, cancellation, LOG_STALL_TIMEOUT, LOG_STALL_CHECK)
}

fn merge_logs_with_options(
    inputs: Vec<LogInput>,
    cancellation: CancellationToken,
    stall_timeout: Duration,
    stall_check: Duration,
) -> mpsc::Receiver<Result<LogEntry, LogFault>> {
    let (output_sender, output) = mpsc::channel(100);
    if inputs.is_empty() {
        return output;
    }
    let now = tokio::time::Instant::now();
    let mut sources = Vec::with_capacity(inputs.len());
    let mut events: stream::SelectAll<Pin<Box<dyn Stream<Item = LogEvent> + Send>>> =
        stream::select_all(Vec::new());
    for (index, input) in inputs.into_iter().enumerate() {
        sources.push(LogInputState {
            identity: input.identity,
            machine: input.machine,
            watermark: 0,
            last_activity: now,
            state: LogState::Live,
        });
        events.push(Box::pin(
            input
                .stream
                .map(move |entry| LogEvent {
                    index,
                    entry: Some(entry),
                })
                .chain(stream::once(async move { LogEvent { index, entry: None } })),
        ));
    }
    tokio::spawn(async move {
        let mut queue = BinaryHeap::new();
        let mut sequence = 0_u64;
        let mut ticker = tokio::time::interval(stall_check);
        ticker.tick().await;
        loop {
            tokio::select! {
                () = cancellation.cancelled() => return,
                event = events.next() => match event {
                    Some(LogEvent { index, entry: Some(entry) }) => {
                        let Some(source) = sources.get_mut(index) else { continue };
                        source.last_activity = tokio::time::Instant::now();
                        match source.state {
                            LogState::Closed => {}
                            LogState::Live | LogState::Stalled => source.state = LogState::Live,
                        }
                        match entry {
                            // No status came back, as when a daemon restarts under the stream.
                            Err(LogError::Transport(error)) if error.connection_lost() => {
                                source.state = LogState::Closed;
                                if output_sender.send(Err(LogFault::Stalled(source.machine))).await.is_err() { return }
                            }
                            Err(error) => if output_sender.send(Err(LogFault::Error(format!("{}: {error}", source.identity)))).await.is_err() { return },
                            Ok(entry) => match &entry.body {
                                LogBody::Error(error) => if output_sender.send(Err(LogFault::Error(format!("{}: {error}", source.identity)))).await.is_err() { return },
                                LogBody::Heartbeat => {
                                    source.watermark = source.watermark.max(entry.timestamp_unix_nanos);
                                }
                                LogBody::Stdout(_) | LogBody::Stderr(_) => {
                                    source.watermark = source.watermark.max(entry.timestamp_unix_nanos);
                                    if entry.timestamp_unix_nanos == 0 {
                                        if output_sender.send(Ok(entry)).await.is_err() { return }
                                    } else {
                                        queue.push(QueuedLog { timestamp: entry.timestamp_unix_nanos, sequence, entry });
                                        sequence = sequence.wrapping_add(1);
                                    }
                                }
                            }
                        }
                        if flush_ready(&sources, &mut queue, &output_sender).await.is_err() { return }
                    }
                    Some(LogEvent { index, entry: None }) => {
                        if let Some(source) = sources.get_mut(index) { source.state = LogState::Closed; }
                        if flush_ready(&sources, &mut queue, &output_sender).await.is_err() || !any_live(&sources) { return }
                    }
                    None => return,
                },
                now = ticker.tick() => {
                    for source in &mut sources {
                        if let LogState::Live = source.state
                            && now.duration_since(source.last_activity) > stall_timeout
                        {
                            source.state = LogState::Stalled;
                            if output_sender.send(Err(LogFault::Stalled(source.machine))).await.is_err() { return }
                        }
                    }
                    // Resuming a stalled stream is not supported, so with none live the follow is over.
                    if flush_ready(&sources, &mut queue, &output_sender).await.is_err() || !any_live(&sources) { return }
                }
            }
        }
    });
    output
}

fn any_live(sources: &[LogInputState]) -> bool {
    sources.iter().any(|source| match source.state {
        LogState::Live => true,
        LogState::Stalled | LogState::Closed => false,
    })
}

async fn flush_ready(
    sources: &[LogInputState],
    queue: &mut BinaryHeap<QueuedLog>,
    output: &mpsc::Sender<Result<LogEntry, LogFault>>,
) -> Result<(), ()> {
    let watermark = sources
        .iter()
        .filter(|source| match source.state {
            LogState::Live => true,
            LogState::Stalled | LogState::Closed => false,
        })
        .map(|source| source.watermark)
        .min();
    let Some(watermark) = watermark else {
        while let Some(queued) = queue.pop() {
            output.send(Ok(queued.entry)).await.map_err(|_| ())?;
        }
        return Ok(());
    };
    if watermark == 0 {
        return Ok(());
    }
    while queue
        .peek()
        .is_some_and(|entry| entry.timestamp <= watermark)
    {
        let entry = queue.pop().expect("queue was checked above").entry;
        output.send(Ok(entry)).await.map_err(|_| ())?;
    }
    Ok(())
}

pub mod history;
pub mod input;

#[cfg(test)]
#[path = "operator_tests.rs"]
mod tests;
