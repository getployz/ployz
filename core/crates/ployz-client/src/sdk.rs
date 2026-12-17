use crate::cluster::{Call, Deadline, Repeat};
use crate::cluster::{ClientExt as _, ClientInternalExt as _};
use crate::cluster_teardown::TeardownClientExt as _;
use crate::deploy::{DeployClientExt as _, DeployClientInternalExt as _};
use crate::drain::DrainClientExt as _;
use crate::service_move::ServiceMoveClientExt as _;
use ployz_core::error_chain;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::Serialize;
use serde_json::Value;
use tokio::sync::{Mutex, mpsc};
use tokio_util::sync::CancellationToken;
use ts_rs::TS;

use crate::connect::{
    Client, ConnectError, Connector, TransportError, connect_selected_with, name_refusal,
};
use crate::context::{Connection, ConnectionSource, SelectedConnections};
use crate::deploy::{DeployIntent, DeployPlan, VolumeFate};
use crate::sealing_backfill::{BackfillSealingKeyReport, BackfillSealingKeyRequest};
use ployz_core::{
    CertificateMaterialPublished, ClusterTeardown, ContractDescription, DataLossConfirmation,
    DeployEvent, DeployOutcome, DescribeContractRequest, EnrollmentAssignment, EnrollmentSnapshot,
    ExecutionError, MachineTarget, Namespace, ObservedDataLoss, OpaquePayload,
    PublishCertificateMaterialRequest, RUNTIME_CHANGES_CAPABILITY, Registered,
    RemoveVolumesRequest, Rpc, RpcError, RpcErrorCode, RpcRequestBody, RpcResponseBody,
    RuntimeChangesRequest, VolumeRemoval, op,
};

pub use payloads::{generated_files, template_spec_declarations};

pub mod agent;
mod build;
mod deploy;
mod failover;
mod github_build;
mod keys;
mod logs;
mod metrics;
mod observe;
mod payloads;
pub mod preparation;
pub mod preparation_failure;
pub mod prepare;
mod preview;
mod run_support;
mod running;
mod sealed;
mod session_end;
pub mod stderr_log;
mod store_call;
mod store_runner;
mod trash;
mod volume_start;
pub use build::{BuildOutcome, OutsideBuild};
pub use deploy::ImageCleanup;
pub use github_build::{
    GithubCheckIn, GithubFinish, GithubKey, GithubLook, GithubReported, GithubStart, RuleAsk,
    RuleCheckIn, RuleGranted, github_check_in, github_finish, github_report, github_rule_check_ins,
    github_rule_grant, github_start,
};
pub use keys::KeyTrustAnswer;
pub use observe::{observe_copies, observe_running, observe_volumes};
pub use preview::{
    PreviewFailed, PreviewHomes, PreviewOn, PreviewsSwept, close_unheld_previews,
    observe_preview_homes, observe_signers,
};
pub use running::Running;
pub use session_end::SessionEndAnswer;
pub use store_call::store_call;
pub use store_runner::RunLease;
pub use store_runner::{Sources, run_deployment, run_deployment_expecting};
pub use trash::{RestoreFailure, TrashRestores};
pub use volume_start::{VolumeStartFields, VolumeStartProof, VolumeStartQuery, volume_start_proof};

/// Cancellable preparation whose progress is retained until read, within a byte budget.
pub type RunningPreparation = Running<PreparedDeploy>;

/// Cancellable Image Build whose progress is retained until read, within a byte budget.
pub type RunningBuild = Running<BuildOutcome>;

/// Why a Deploy was not prepared, and whether deploying the same thing again fails the
/// same way. Decided from the typed refusal before it became an `RpcError`, never read
/// back from one's details: a remote error passes its details through unchanged.
pub struct Unprepared {
    pub error: RpcError,
    pub same_again: bool,
    /// The Server whose storage could not hold the Deploy's Volumes.
    pub short_of_storage: Option<ployz_core::MachineId>,
}

impl From<RpcError> for Unprepared {
    fn from(error: RpcError) -> Self {
        Self {
            error,
            same_again: false,
            short_of_storage: None,
        }
    }
}

impl From<Unprepared> for RpcError {
    fn from(unprepared: Unprepared) -> Self {
        unprepared.error
    }
}

impl From<crate::deploy::DeployError> for Unprepared {
    fn from(error: crate::deploy::DeployError) -> Self {
        Self {
            same_again: error.same_again(),
            short_of_storage: error.short_of_storage(),
            error: error.into(),
        }
    }
}

fn unprepared(
    error: crate::sdk::prepare::PreparationError,
    cancellation_requested: bool,
) -> Unprepared {
    Unprepared {
        same_again: error.same_again(),
        short_of_storage: error.short_of_storage(),
        error: preparation_error(error, cancellation_requested),
    }
}
pub use logs::{AgentTail, inspect_container, process_tail, service_tail, tail_frames};
pub use logs::{ContainerLogInput, ContainerLogStream};
pub use metrics::{LiveMetrics, MetricSubject, metrics_live};
pub use ployz_build::preparation::{
    BuildReceipt, BuildVariables, PreparationInput, VERSION, expected_fingerprints,
};
pub use ployz_core::UploadDigest;
pub use preparation::OutsideBuildInput;
pub use sealed::{LiveLogRecord, PendingNames, ScrubbedLogStream, SealedNames};

/// A Store call's outcome, and the Machines its dial left because they hold another
/// Cluster's key ([`ClusterCheck::foreign`](crate::connect::ClusterCheck::foreign)),
/// for Cloud to log as it logs an Organization's connection's.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Dialed<T> {
    #[serde(flatten)]
    pub outcome: T,
    pub foreign: Vec<ployz_core::MachineId>,
}

impl<T> Dialed<T> {
    /// `outcome`, of a call that dialed no Machine.
    pub fn undialed(outcome: T) -> Self {
        Self {
            outcome,
            foreign: Vec::new(),
        }
    }
}

pub use crate::volume::mirror::{HandedTo, Kept, Placed, Places};

/// A Volume as `volume_places` and the Mirror calls take it: the name the Config Store
/// gives it and its Docker Volume.
#[derive(Clone, Debug, Eq, PartialEq, serde::Deserialize, Serialize, TS)]
pub struct PlacesQuery {
    pub name: ployz_store::VolumeName,
    pub docker_volume: ployz_core::DockerVolumeName,
    /// For a moved Volume, the Docker Volume of the one it moved from, whose Server's
    /// Baton record names where it was handed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub moved_from: Option<ployz_core::DockerVolumeName>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, TS)]
pub struct MirrorAdded {
    pub slot: ployz_core::SlotId,
}

/// Whether the Volume's Server let go at once of the points it kept for a stopped Mirror;
/// otherwise it does within 15 minutes.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, TS)]
pub struct MirrorRemoved {
    pub released: bool,
}

/// Every copy of every Volume a Cluster's Machines hold, by role. Machines that did
/// not answer are named in `unanswered`, never assumed to hold nothing.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, TS)]
pub struct CopyObservation {
    pub copies: Vec<ObservedCopy>,
    pub unanswered: Vec<ployz_core::MachineId>,
}

/// One copy of a Volume on one Machine.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, TS)]
pub struct ObservedCopy {
    pub machine_id: ployz_core::MachineId,
    pub name: ployz_core::DockerVolumeName,
    pub role: ployz_core::CopyRole,
}

/// The gRPC path of `body` when it is one of the Volume switch verbs a Volume run sends.
///
/// # Errors
/// Returns `invalid_argument` for every other command.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "an allowlist: every command not named is refused"
)]
fn volume_switch_path(body: &RpcRequestBody) -> Result<&'static str, RpcError> {
    use RpcRequestBody as Body;
    match body {
        Body::InspectVolumeCopy(_)
        | Body::SeedVolume(_)
        | Body::SeedCopy(_)
        | Body::SetVolumeCopy(_)
        | Body::SetVolumeSize(_) => body.answered_once_path().ok_or_else(|| {
            RpcError::invalid_argument(format!("{} is not a unary RPC", body.command()))
        }),
        _ => Err(RpcError::invalid_argument(format!(
            "{} is not a Volume switch command",
            body.command()
        ))),
    }
}

/// The JSON a Volume switch verb's answer carries, or the Machine's error as it sent it.
#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "the Volume switch verbs answer with three reply kinds; any other kind is a Machine fault"
)]
fn volume_switch_payload(command: &str, body: RpcResponseBody) -> Result<Value, RpcError> {
    let payload = match body {
        RpcResponseBody::VolumeCopyView(view) => serde_json::to_value(view),
        RpcResponseBody::SetVolumeCopyReply(reply) => serde_json::to_value(reply),
        RpcResponseBody::SetVolumeSizeReply(reply) => serde_json::to_value(reply),
        RpcResponseBody::Error(error) => return Err(error),
        other => {
            return Err(RpcError::internal(format!(
                "Machine answered {command} with {}",
                other.kind().as_str()
            )));
        }
    };
    payload.map_err(|error| {
        RpcError::internal("Volume switch reply could not be encoded")
            .with_causes(vec![error.to_string()])
    })
}

struct SessionInner {
    client: std::sync::Mutex<Option<Client>>,
    cancel: CancellationToken,
}

/// Connected Cloud session over one confirmed management connection.
#[derive(Clone)]
pub struct Session {
    inner: Arc<SessionInner>,
}

/// `ployz.runtime.changes.v1` from the entry Machine: its snapshot, then row changes.
/// Fold them with [`ployz_core::RuntimeRows`].
///
/// Drop or [`cancel`](Self::cancel) ends this stream only. The Client stays usable.
pub struct RuntimeChanges {
    cancel: CancellationToken,
    stream: Mutex<Option<tonic::Streaming<OpaquePayload>>>,
    /// Ends the stream with the client that opened it.
    refused: crate::cluster::Refusal,
}

/// A planned Deploy that has not executed. [`Self::confirm`] runs these operations.
pub struct PreparedDeploy {
    preview: DeployPlan,
    build_receipts: std::collections::BTreeMap<ployz_core::ServiceName, BuildReceipt>,
    session: std::sync::Weak<SessionInner>,
    prep: std::sync::Mutex<Prep>,
    prune_targets: Vec<ployz_core::PruneTarget>,
}

/// Where a [`PreparedDeploy`] is in its life. Only an open one confirms.
enum Prep {
    /// Not yet confirmed or closed, holding the images it built on their Build Machines
    /// and its plan's census calls.
    Open(
        Vec<crate::build::BuiltService>,
        crate::deploy::pipeline::CensusTail,
    ),
    /// Confirmed: its images went to the Deploy that runs it.
    Confirmed,
    /// Closed unconfirmed, its images released.
    Closed,
}

impl PreparedDeploy {
    /// A Deploy planned without preparing: nothing built, nothing retained.
    fn new(
        preview: DeployPlan,
        census: crate::deploy::pipeline::CensusTail,
        session: std::sync::Weak<SessionInner>,
    ) -> Self {
        Self {
            preview,
            build_receipts: Default::default(),
            session,
            prep: std::sync::Mutex::new(Prep::Open(Vec::new(), census)),
            prune_targets: Vec::new(),
        }
    }

    /// A Deploy prepared from a Build: its receipts and the images it retains until
    /// confirmed or closed.
    fn prepared(
        preview: DeployPlan,
        census: crate::deploy::pipeline::CensusTail,
        session: std::sync::Weak<SessionInner>,
        build_receipts: std::collections::BTreeMap<ployz_core::ServiceName, BuildReceipt>,
        retained: Vec<crate::build::BuiltService>,
        prune_targets: Vec<ployz_core::PruneTarget>,
    ) -> Self {
        Self {
            preview,
            build_receipts,
            session,
            prep: std::sync::Mutex::new(Prep::Open(retained, census)),
            prune_targets,
        }
    }
}

type DeployTask = tokio::task::JoinHandle<Result<DeployOutcome<ExecutionError>, RpcError>>;

/// In-flight execution of one Deploy Preview.
pub struct RunningDeploy {
    cancel: CancellationToken,
    events: Mutex<Option<mpsc::UnboundedReceiver<DeployEvent>>>,
    join: Mutex<Option<DeployTask>>,
    started: crate::deploy::StartedReplicas,
}

pub use ployz_connect::connect::CallError;

/// Select the first confirmed connection before any operation is dispatched.
///
/// # Errors
/// Returns connection/identity failures; an empty connection list is invalid.
pub async fn connect_connections(
    connections: Vec<Connection>,
    connector: Arc<dyn Connector>,
) -> Result<Session, RpcError> {
    Ok(connect_expecting(connections, connector, None).await?)
}

/// [`connect_connections`], keeping whether a Machine refused or none answered, and only
/// an entry in `expect`'s Cluster when it names one.
///
/// # Errors
/// As [`connect_connections`]; when every entry belongs to another Cluster, the last one's
/// [`ConnectError::ClusterMismatch`](crate::connect::ConnectError::ClusterMismatch).
pub async fn connect_expecting(
    connections: Vec<Connection>,
    connector: Arc<dyn Connector>,
    expect: Option<crate::connect::ClusterExpectation>,
) -> Result<Session, CallError> {
    if connections.is_empty() {
        return Err(RpcError::invalid_argument("connections must not be empty").into());
    }
    Ok(dial(connections, connector, expect).await?)
}

/// Drain `machine` within `scope` on one of `connections`, as
/// [`Session::drain_machine`], handing each Server, with each copy it moves there, the
/// signed versions `store` keeps in `organization` for that copy's own spec. With
/// `expect`, only a Server whose Cluster holds that Sealing public key answers.
///
/// # Errors
/// Returns `invalid_argument` for no `connections`, the connection's error when no
/// Server can be reached, or what [`Session::drain_machine`] returns.
pub async fn drain_machine_kept(
    connections: Vec<Connection>,
    expect: Option<crate::connect::ClusterExpectation>,
    (store, organization): (Arc<ployz_store::ConfigStore>, ployz_store::OrganizationId),
    (machine, scope): (&str, &crate::drain::DrainScope),
) -> Result<crate::drain::DrainReport, RpcError> {
    let session = connect_expecting(
        connections,
        Arc::new(crate::connect::SystemConnector::default()),
        expect,
    )
    .await?;
    let approvals =
        crate::deploy::Approvals::kept(crate::deploy::KeptVersions::new(store, organization));
    let report = match session.client() {
        Ok(client) => session.drain_with(machine, scope, client, approvals).await,
        Err(error) => Err(error),
    };
    session.close().await;
    report
}

/// Move the copy of `service` (`namespace/name`) on `from` to `to` over `connections`,
/// start-first, with the signed versions `store` keeps for `organization`, so the
/// destination admits the copy's spec even when it never ran it. Past `deadline` the move
/// is cancelled: it ends at its next safe point and still answers.
///
/// # Errors
/// Returns `invalid_argument` for no `connections` or a malformed `service`, `to` or
/// `from`, the connection's error when no Server can be reached, or the move's refusal.
pub async fn move_copy_kept(
    connections: Vec<Connection>,
    expect: Option<crate::connect::ClusterExpectation>,
    (store, organization): (Arc<ployz_store::ConfigStore>, ployz_store::OrganizationId),
    (service, to, from): (&str, &str, &str),
    deadline: std::time::Duration,
) -> Result<crate::service_move::ServiceMoveReport, RpcError> {
    let session = connect_expecting(
        connections,
        Arc::new(crate::connect::SystemConnector::default()),
        expect,
    )
    .await?;
    let approvals =
        crate::deploy::Approvals::kept(crate::deploy::KeptVersions::new(store, organization));
    let cancel = session.inner.cancel.clone();
    let timer = tokio::spawn(async move {
        tokio::time::sleep(deadline).await;
        cancel.cancel();
    });
    let report = match session.client() {
        Ok(client) => {
            session
                .move_with((service, to, from), client, approvals)
                .await
        }
        Err(error) => Err(error),
    };
    timer.abort();
    session.close().await;
    report
}

/// Every Server holding a copy of `service` (`namespace/name`) the Engine would move, and
/// where each copy could go now, read over `connections`. Nothing moves.
///
/// # Errors
/// Returns `invalid_argument` for no `connections` or a malformed `service`, the
/// connection's error when no Server can be reached, or the refusal that holds for every
/// Server: the Service isn't found or stays where it is.
pub async fn move_choices(
    connections: Vec<Connection>,
    expect: Option<crate::connect::ClusterExpectation>,
    service: &str,
) -> Result<Vec<crate::service_move::MoveSource>, RpcError> {
    let service = ployz_core::QualifiedService::parse(service)
        .map_err(|error| RpcError::invalid_argument(error.to_string()))?;
    let session = connect_expecting(
        connections,
        Arc::new(crate::connect::SystemConnector::default()),
        expect,
    )
    .await?;
    let choices = match session.client() {
        Ok(mut client) => {
            session
                .until_closed(async {
                    client
                        .move_choices(&(&service).into())
                        .await
                        .map_err(RpcError::from)
                })
                .await
        }
        Err(error) => Err(error),
    };
    session.close().await;
    choices
}

/// [`connect_connections`] to nonempty `connections`, keeping the connection error. Each
/// connection is the route a call to its Server goes over. Its caller handed them over, so
/// none answers for itself, as with Cloud's Server Access.
async fn dial(
    connections: Vec<Connection>,
    connector: Arc<dyn Connector>,
    expect: Option<crate::connect::ClusterExpectation>,
) -> Result<Session, ConnectError> {
    let named = connections.clone();
    let routes = crate::cluster::Routes::from_cloud(connections.clone(), false);
    let selected = SelectedConnections {
        source: ConnectionSource::Direct,
        connections,
    };
    let client = match expect {
        Some(expect) => {
            crate::connect::connect_selected_expecting(selected, connector, expect).await?
        }
        None => connect_selected_with(selected, connector).await?,
    }
    .naming_ssh(&named)
    .with_routes(routes);
    Ok(Session::connected(client))
}

impl Session {
    pub(crate) fn connected(client: Client) -> Self {
        Self {
            inner: Arc::new(SessionInner {
                client: std::sync::Mutex::new(Some(client)),
                cancel: CancellationToken::new(),
            }),
        }
    }

    /// Every call of this Session from now on joins the Deploy run whose root's
    /// `traceparent` is `root`.
    #[must_use]
    pub fn traced(self, root: &str) -> Self {
        if let Ok(mut client) = self.inner.client.lock()
            && let Some(client) = client.as_mut()
        {
            client.trace(root.to_owned());
        }
        self
    }

    /// The Machine confirmed on the current channel, if any.
    #[must_use]
    pub fn entry_machine(&self) -> Option<ployz_core::MachineId> {
        self.inner.client.lock().ok()?.as_ref()?.entry_machine()
    }

    /// What the first dial confirmed about the entry's Cluster; None when it expected none.
    /// A redial checks the Cluster again but leaves this as the first dial found it.
    #[must_use]
    pub fn cluster(&self) -> Option<crate::connect::ClusterCheck> {
        self.inner.client.lock().ok()?.as_ref()?.cluster().cloned()
    }

    /// The Machines the dial left because they hold another Cluster's key; none once closed.
    #[must_use]
    pub fn foreign(&self) -> Vec<ployz_core::MachineId> {
        self.cluster()
            .map(|check| check.foreign)
            .unwrap_or_default()
    }

    fn client(&self) -> Result<Client, RpcError> {
        self.inner
            .client
            .lock()
            .expect("session client lock")
            .as_ref()
            .ok_or_else(closed)
            .cloned()
    }

    async fn until_closed<T, E: From<RpcError>>(
        &self,
        work: impl std::future::Future<Output = Result<T, E>>,
    ) -> Result<T, E> {
        tokio::select! {
            biased;
            () = self.inner.cancel.cancelled() => Err(closed().into()),
            result = work => result,
        }
    }

    /// [`Self::until_closed`] for a call the Machine may take: a close once the call has
    /// started ends the wait, not the call, so it is `unanswered`. A close seen before the
    /// call starts sends nothing.
    async fn until_closed_answered<T>(
        &self,
        work: impl std::future::Future<Output = Result<T, CallError>>,
    ) -> Result<T, CallError> {
        let started = AtomicBool::new(false);
        tokio::select! {
            biased;
            () = self.inner.cancel.cancelled() => Err(CallError {
                error: closed(),
                unanswered: started.load(Ordering::Relaxed),
                target_unreached: false,
            }),
            result = async {
                started.store(true, Ordering::Relaxed);
                work.await
            } => result,
        }
    }

    async fn unary<T: Rpc>(
        &self,
        request: T::Request,
        replay: Repeat<'static>,
    ) -> Result<T::Response, RpcError> {
        Ok(self.unary_answered::<T>(request, replay).await?)
    }

    async fn unary_answered<T: Rpc>(
        &self,
        request: T::Request,
        replay: Repeat<'static>,
    ) -> Result<T::Response, CallError> {
        let mut client = self.client()?;
        self.until_closed_answered(async {
            client
                .call::<T>(request, replay)
                .await
                .map_err(CallError::from)
        })
        .await
    }

    /// Observe enrollment facts on this confirmed Entry Machine.
    ///
    /// # Errors
    /// Returns cancellation, transport errors, or missing enrollment facts.
    pub async fn observe_enrollment(&self) -> Result<EnrollmentSnapshot, RpcError> {
        let mut client = self.client()?;
        self.until_closed(crate::enrollment::observe_enrollment(&mut client))
            .await
    }

    /// Publish a durably saved assignment on this Entry Machine without mutation replay.
    ///
    /// # Errors
    /// Returns cancellation, allocation conflicts, or publication errors.
    pub async fn register(
        &self,
        assignment: &EnrollmentAssignment,
    ) -> Result<Registered, RpcError> {
        let mut client = self.client()?;
        tokio::select! {
            biased;
            () = self.inner.cancel.cancelled() => Err(RpcError::unavailable("session closed; in-flight Register outcome may be uncertain")),
            result = crate::enrollment::publish_enrollment(&mut client, assignment) => result,
        }
    }

    /// Clear `label`'s Management Client slot. A reply confirms the Clear, but revoking
    /// the caller's own connection may drop it. A later dial confirms removal only with explicit
    /// `management_client: "cleared"` details; a replaced key refusal does not.
    ///
    /// # Errors
    /// Returns cancellation or transport errors, including uncertain outcomes.
    pub async fn clear_management_client(
        &self,
        label: ployz_core::ManagementClientLabel,
    ) -> Result<(), RpcError> {
        let client = self.client()?;
        self.until_closed(async {
            client
                .call_shared::<op::SetManagementClient>(
                    ployz_core::SetManagementClientRequest::Clear { label },
                    Call::once().within(Deadline::MutationReply(
                        crate::cluster::LIVE_MUTATION_REPLY_TIMEOUT,
                    )),
                )
                .await
                .map(|_| ())
                .map_err(|error| crate::enrollment::lost_reply(client.entry_machine(), error))
        })
        .await
    }

    /// Point this Machine's log shipping, crash events and request pushes at `url`, or stop them with `None`.
    ///
    /// # Errors
    /// Returns `unsupported` when the Machine does not advertise the operation,
    /// `invalid_argument` for a URL it will not push to, and cancellation or
    /// transport errors.
    pub async fn set_push_target(&self, url: Option<url::Url>) -> Result<(), RpcError> {
        self.require(
            ployz_core::SET_PUSH_TARGET_CAPABILITY,
            op::SetPushTarget::PATH,
        )
        .await?;
        self.unary::<op::SetPushTarget>(ployz_core::SetPushTargetRequest { url }, Call::keyed())
            .await
            .map(drop)
    }

    /// Name the Cluster through the entry Machine. The last name written wins across the
    /// Cluster, and each Machine's Internal DNS answers the alias once the name reaches it.
    ///
    /// # Errors
    /// Returns `unsupported` when the Machine predates Cluster Names, `unavailable` off a
    /// participating Machine, and transport errors.
    pub async fn set_cluster_name(
        &self,
        name: ployz_core::ClusterName,
    ) -> Result<ployz_core::ClusterNamed, RpcError> {
        self.require(
            ployz_core::SET_CLUSTER_NAME_CAPABILITY,
            op::SetClusterName::PATH,
        )
        .await?;
        self.unary::<op::SetClusterName>(ployz_core::SetClusterNameRequest { name }, Call::keyed())
            .await
    }

    /// Set `label`'s Management Client slot to a fresh client key and return its Management
    /// Capability. A repeated Set rotates the key; the previous one works until the new one is used.
    ///
    /// # Errors
    /// Returns cancellation, transport errors, or `failed_precondition` off a participating Machine.
    pub async fn set_management_client(
        &self,
        label: ployz_core::ManagementClientLabel,
    ) -> Result<ployz_core::ManagementCapability, CallError> {
        let mut client = self.client()?;
        let entry = client.entry_machine();
        let response = self
            .until_closed_answered(async {
                client
                    .call::<op::SetManagementClient>(
                        ployz_core::SetManagementClientRequest::Set { label },
                        Call::keyed(),
                    )
                    .await
                    .map_err(|error| {
                        let lost = error.unreplied();
                        let mut failure = CallError::from(error);
                        if lost {
                            failure.error = failure
                                .error
                                .mark(&ployz_core::ReplyLost { machine_id: entry });
                        }
                        failure
                    })
            })
            .await?;
        response.capability.ok_or_else(|| {
            RpcError::internal("Machine set a Management Client without a Management Capability")
                .into()
        })
    }

    /// The joins waiting on the entry Machine for a person to approve them.
    ///
    /// # Errors
    /// Returns cancellation or transport errors.
    pub async fn pending_joins(&self) -> Result<ployz_core::PendingJoins, RpcError> {
        self.unary::<op::PendingJoins>(ployz_core::PendingJoinsRequest::default(), Call::read())
            .await
    }

    /// A Server's receipt for each of `versions` it admitted while its session was live, in
    /// order: none for one no session signed or none admitted. A receipt stands only where
    /// a Server verifies it, so the caller attaches it to that version's `admission`.
    ///
    /// # Errors
    /// Returns cancellation or transport errors.
    pub async fn admitted(
        &self,
        versions: &[ployz_core::authority::Signed<ployz_core::authority::ServiceVersion>],
    ) -> Result<ployz_core::VersionsAdmitted, RpcError> {
        let asked: Vec<_> = (versions.iter())
            .map(ployz_core::authority::SessionAdmission::of)
            .collect();
        let sent: Vec<_> = asked.iter().flatten().copied().collect();
        let mut answer = self.admissions(sent).await?;
        let mut proofs = answer.admitted.into_iter();
        answer.admitted = asked
            .into_iter()
            .map(|admission| admission.and_then(|_| proofs.next().flatten()))
            .collect();
        Ok(answer)
    }

    async fn admissions(
        &self,
        sent: Vec<ployz_core::authority::SessionAdmission>,
    ) -> Result<ployz_core::VersionsAdmitted, RpcError> {
        if sent.is_empty() {
            return Ok(ployz_core::VersionsAdmitted::default());
        }
        let mut client = self.client()?;
        self.until_closed(async {
            client
                .admitted(sent)
                .await
                .map_err(crate::connect::rpc_error)
        })
        .await
    }

    /// Hand the entry Machine a statement a browser's session signed, so it stands after
    /// the session. The entry checks the session is live by its own clock.
    ///
    /// # Errors
    /// Returns the Machine's refusal, cancellation or transport errors.
    pub async fn witness_session(
        &self,
        signed: ployz_core::SessionSigned,
    ) -> Result<ployz_core::SessionWitnessed, RpcError> {
        self.unary::<op::WitnessSession>(
            ployz_core::WitnessSessionRequest { signed },
            Call::keyed(),
        )
        .await
    }

    /// Hand the entry Machine a signed approval of a join waiting there.
    ///
    /// # Errors
    /// Returns the Machine's refusal of the approval, cancellation or transport errors.
    pub async fn approve_join(
        &self,
        approval: ployz_core::authority::Signed<ployz_core::authority::JoinApproval>,
    ) -> Result<(), RpcError> {
        self.unary::<op::ApproveJoin>(ployz_core::ApproveJoinRequest { approval }, Call::keyed())
            .await
            .map(drop)
    }

    /// Inspect the selected Machine, including its Management Client labels.
    ///
    /// # Errors
    /// Returns cancellation or Inspect errors.
    pub async fn inspect(&self) -> Result<ployz_core::MachineDetails, RpcError> {
        self.unary::<op::Inspect>(ployz_core::InspectRequest::default(), Call::read())
            .await
    }

    /// Resolve `machine` to one ID and inspect it over its own connection.
    ///
    /// # Errors
    /// Returns `invalid_argument` for a malformed Machine Target, cancellation, or the
    /// Machine's Inspect error, or the transport's when it did not answer.
    pub async fn inspect_machine(
        &self,
        machine: &str,
    ) -> Result<ployz_core::MachineDetails, RpcError> {
        let client = self.client()?;
        let target = exact_target(&client, machine).await?;
        self.until_closed(async {
            client
                .call_shared::<op::Inspect>(
                    ployz_core::InspectRequest::default(),
                    Call::once()
                        .to(&target)
                        .within(Deadline::Target(crate::connect::TARGET_RPC_TIMEOUT)),
                )
                .await
                .map_err(crate::connect::rpc_error)
        })
        .await
    }

    /// Whether `machine` promises `capability` in the contract its own daemon describes now,
    /// rather than in the Machine row the entry last replicated.
    ///
    /// # Errors
    /// Returns `invalid_argument` for a malformed Machine Target, cancellation, or the
    /// describe's error, or the transport's when it did not answer.
    pub async fn machine_supports(
        &self,
        machine: &str,
        capability: &str,
    ) -> Result<bool, RpcError> {
        let client = self.client()?;
        let target = exact_target(&client, machine).await?;
        self.until_closed(async {
            client
                .call_shared::<op::DescribeContract>(
                    DescribeContractRequest {},
                    Call::once()
                        .to(&target)
                        .within(Deadline::Target(crate::connect::TARGET_RPC_TIMEOUT)),
                )
                .await
                .map(|description| description.supports(capability))
                .map_err(crate::connect::rpc_error)
        })
        .await
    }

    /// Publish or clear Certificate Material for one hostname or single-level wildcard, on
    /// the entry when it serves web traffic, else on a Server that does and that this
    /// Session already reaches directly. Only such a Server keeps the pair. Set and Clear
    /// are idempotent, so transport drops are retried, to that Server only.
    ///
    /// # Errors
    /// Returns cancellation, transport errors, a `conflict` before anything is sent when
    /// no Server this Session reaches serves web traffic, or an `invalid_argument`
    /// refusal when the chain, key match, or hostname coverage does not hold.
    pub async fn publish_certificate_material(
        &self,
        request: PublishCertificateMaterialRequest,
    ) -> Result<CertificateMaterialPublished, RpcError> {
        let mut client = self.client()?;
        Ok(self
            .until_closed_answered(async {
                let listed = client
                    .machine_list(ployz_core::ListedProjection::Doors)
                    .await?;
                let entry = client.entry_machine();
                let holder = certificate_holder(&listed.machines, entry, &client.full_machines())
                    .ok_or_else(|| {
                    RpcError::conflict(
                        "No Server this connection reaches serves web traffic, so none can \
                             keep the certificate. Turn web traffic on for a Server, or connect \
                             to one that serves it.",
                    )
                })?;
                let holder = MachineTarget::from(&holder);
                Ok(client
                    .call::<op::PublishCertificateMaterial>(request, Call::keyed().to(&holder))
                    .await?)
            })
            .await?)
    }

    /// Mint a Build Grant on the entry Machine: one image push into `repository`.
    /// Not retried: a lost reply leaves an unused grant that expires by itself.
    ///
    /// # Errors
    /// Returns cancellation, transport errors, an `invalid_argument` repository, or
    /// the Machine's image ingest failure.
    pub async fn mint_build_grant(
        &self,
        request: ployz_core::MintBuildGrantRequest,
    ) -> Result<ployz_core::BuildGrantMinted, RpcError> {
        let client = self.client()?;
        self.until_closed(async {
            client
                .call_shared::<op::MintBuildGrant>(
                    request,
                    Call::once().within(Deadline::MutationReply(
                        crate::cluster::LIVE_MUTATION_REPLY_TIMEOUT,
                    )),
                )
                .await
                .map_err(|error| crate::enrollment::lost_reply(client.entry_machine(), error))
        })
        .await
    }

    /// Read what a Build Grant on the entry Machine received. Reading does not end it.
    ///
    /// # Errors
    /// Returns cancellation, transport errors, or `not_found` once the grant expired
    /// or the Machine restarted.
    pub async fn inspect_build_grant(
        &self,
        request: ployz_core::InspectBuildGrantRequest,
    ) -> Result<ployz_core::BuildGrantInspected, RpcError> {
        self.unary::<op::InspectBuildGrant>(request, Call::read())
            .await
    }

    /// Describe the entry Machine contract.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] when the session is closed or
    /// `DescribeContract` fails.
    pub async fn about(&self) -> Result<ContractDescription, RpcError> {
        self.unary::<op::DescribeContract>(DescribeContractRequest {}, Call::read())
            .await
    }

    /// The entry's description, refusing as `path` would when it does not advertise
    /// `capability`.
    async fn require(&self, capability: &str, path: &str) -> Result<ContractDescription, RpcError> {
        let description = self.about().await?;
        if description.supports(capability) {
            return Ok(description);
        }
        Err(name_refusal(
            RpcError::unsupported(format!("{capability} is not advertised")),
            path,
            &MachineTarget::from(&description.machine_id),
        ))
    }

    /// Every Machine the entry lists. Every 0.3 and later daemon serves it, so Cloud
    /// reads Server versions here even from an entry without runtime changes.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] when the session is closed or `ListMachines` fails.
    pub async fn list_machines(&self) -> Result<Vec<ployz_core::MachineObservation>, RpcError> {
        self.unary::<op::ListMachines>(ployz_core::ListMachinesRequest::OMITTED, Call::read())
            .await
            .map(|list| list.machines)
    }

    /// Open the entry's runtime changes: one snapshot, then keyed row changes. Machine rows
    /// carry their join date in place of their join approval.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] when the session is closed, the entry does not
    /// advertise `ployz.runtime.changes.v1`, or the stream cannot be opened.
    pub async fn runtime_changes(&self) -> Result<RuntimeChanges, RpcError> {
        let description = self
            .require(RUNTIME_CHANGES_CAPABILITY, op::RuntimeChanges::PATH)
            .await?;
        let client = self.client()?;
        let entry = MachineTarget::from(&description.machine_id);
        let request = RuntimeChangesRequest {
            compact_machines: true,
        };
        let stream = tokio::select! {
            biased;
            () = self.inner.cancel.cancelled() => return Err(closed()),
            stream = client.runtime_changes(request, None) => stream
                .map_err(|error| name_refusal(error, op::RuntimeChanges::PATH, &entry))?,
        };
        Ok(RuntimeChanges {
            cancel: self.inner.cancel.child_token(),
            stream: Mutex::new(Some(stream)),
            refused: client.refusal(),
        })
    }

    /// Start shared capture, build, fresh planning and image delivery.
    ///
    /// # Errors
    /// Rejects a closed session. Preparation failures arrive through `finished`.
    pub fn prepare(&self, input: PreparationInput) -> Result<RunningPreparation, RpcError> {
        self.prepare_with(input, std::collections::BTreeMap::new(), None)
    }

    /// [`Self::prepare`], pulling private images with `registry_logins`, which a
    /// lowering input never carries. A `runner` plans as that operator and blocks a
    /// Service whose Volume nothing can mount instead of refusing the Deploy; it
    /// removes first the Pending copies its claim's ended runs left. A
    /// failure reaches `finished` as `E`: the `RpcError` the SDK returns, or
    /// [`Unprepared`] for the store runner.
    pub fn prepare_with<E>(
        &self,
        input: PreparationInput,
        registry_logins: std::collections::BTreeMap<
            ployz_core::ServiceName,
            ployz_core::SealedLogin,
        >,
        runner: Option<ployz_core::RunnerOptions>,
    ) -> Result<Running<PreparedDeploy, E>, RpcError>
    where
        E: From<RpcError> + From<Unprepared> + Send + 'static,
    {
        let mut client = self.client()?;
        let token = self.inner.cancel.child_token();
        let session = Arc::downgrade(&self.inner);
        Ok(Running::spawn(token.clone(), move |reporter| async move {
            let mut captured = capture(input).await?;
            captured.intent.registry_logins = registry_logins;
            if let Some(runner) = runner {
                captured.intent.options = captured.intent.options.as_runner(runner);
            }
            if token.is_cancelled() {
                return Err(E::from(preparation_error(
                    crate::sdk::prepare::PreparationError::Cancelled,
                    true,
                )));
            }
            let prepared = crate::sdk::prepare::prepare(
                &mut client,
                captured.intent,
                captured.build,
                &captured.reusable,
                captured.preference,
                &token,
                |progress| reporter.report(progress),
            )
            .await
            .map_err(|error| E::from(unprepared(error, token.is_cancelled())))?;
            let (preview, census, retained) = prepared.into_parts();
            let build_receipts =
                preparation::receipts(&captured.fingerprints, &captured.reused, &retained);
            let prune_targets = crate::image::prune_targets(&preview, &retained);
            Ok(PreparedDeploy::prepared(
                preview,
                census,
                session,
                build_receipts,
                retained,
                prune_targets,
            ))
        }))
    }

    /// Start one Image Build. `input` holds exactly one Git Service with its
    /// checkout and commit, or one uploaded Service with or without its source;
    /// its receipt, if any, is a reuse hint, and the only way to serve an upload
    /// that came without source. When
    /// `start_within` passes before a Build Machine admits the build, the build
    /// is withdrawn and `finished` reports [`BuildOutcome::Queued`]. An admitted
    /// build always runs to its end. The Machine's temporary image retention
    /// ends with the call; a later `prepare` reuses the image by digest.
    ///
    /// # Errors
    /// Rejects a closed session. Build failures arrive through `finished`.
    pub fn build(
        &self,
        input: PreparationInput,
        start_within: Option<std::time::Duration>,
    ) -> Result<RunningBuild, RpcError> {
        let client = self.client()?;
        let token = self.inner.cancel.child_token();
        Ok(Running::spawn(token.clone(), move |reporter| {
            build::run(client, input, start_within, token, reporter)
        }))
    }

    /// What a Builder outside the Cluster does for the one Git Service in
    /// `input.deployment` at `input.commit`: reuse `input.receipt` while a Machine
    /// still holds its image for every Machine the Service may run on, or build the
    /// Build Platform Requirement. Needs no checkout and never builds.
    ///
    /// # Errors
    /// Rejects a closed session or invalid deployment; returns transport errors,
    /// or `invalid_argument` naming a Machine no build platform runs.
    pub async fn outside_build(&self, input: OutsideBuildInput) -> Result<OutsideBuild, RpcError> {
        let client = self.client()?;
        let token = self.inner.cancel.child_token();
        build::outside(client, input, token).await
    }

    /// Calculate a Deploy Preview for a Deploy Intent without executing it.
    ///
    /// Same planner, ingress expansion, and DNS warnings as the CLI. Confirming
    /// executes these operations; it does not re-plan.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] when the session is closed, snapshot
    /// gathering fails, or planning fails.
    pub async fn preview(&self, intent: DeployIntent) -> Result<PreparedDeploy, RpcError> {
        self.plan(intent).await.map_err(RpcError::from)
    }

    /// [`Self::preview`], keeping whether a refusal would meet the same Deploy again.
    pub async fn plan(&self, intent: DeployIntent) -> Result<PreparedDeploy, Unprepared> {
        let mut client = self.client()?;
        let (preview, census) = tokio::select! {
            biased;
            () = self.inner.cancel.cancelled() => return Err(closed().into()),
            planned = client.plan(intent) => planned?,
        };
        Ok(PreparedDeploy::new(
            preview,
            census,
            Arc::downgrade(&self.inner),
        ))
    }

    /// Calculate a Namespace-removal preview. Confirming executes these operations.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] when the session is closed, the Namespace
    /// is reserved, snapshot gathering fails, or planning fails.
    pub async fn preview_namespace_removal(
        &self,
        namespace: Namespace,
        volumes: VolumeFate,
    ) -> Result<PreparedDeploy, RpcError> {
        let mut client = self.client()?;
        let preview = tokio::select! {
            biased;
            () = self.inner.cancel.cancelled() => return Err(closed()),
            preview = client.preview_namespace_removal(&namespace, volumes) => preview?,
        };
        Ok(PreparedDeploy::new(
            preview,
            crate::deploy::pipeline::CensusTail::default(),
            Arc::downgrade(&self.inner),
        ))
    }

    /// Preview, auto-confirm, and return the Deploy Outcome.
    ///
    /// Execution failure is a Deploy Outcome. Progress still streams on a
    /// [`RunningDeploy`] from [`PreparedDeploy::confirm`]; this method drains it.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] when planning fails before any progress
    /// events, or when the session is closed.
    pub async fn run(
        &self,
        intent: DeployIntent,
        cancel: Option<&CancellationToken>,
    ) -> Result<DeployOutcome<ExecutionError>, RpcError> {
        let prepared = self.preview(intent).await?;
        let running = prepared.confirm()?;
        if let Some(cancel) = cancel {
            let abort = running.cancel.clone();
            let watcher = cancel.clone();
            tokio::spawn(async move {
                watcher.cancelled().await;
                abort.cancel();
            });
        }
        running.finished().await
    }

    /// Destroy named Docker Volumes. The list is the confirmation.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] when the session is closed or listing
    /// Machines fails. Already-absent Volumes count as successful removals;
    /// every failure or omission retains its Docker Volume identity.
    pub async fn remove_volumes(
        &self,
        request: RemoveVolumesRequest,
    ) -> Result<Vec<VolumeRemoval>, RpcError> {
        let mut client = self.client()?;
        self.until_closed(client.remove_volumes(request)).await
    }

    /// Which Machines hold each of the Docker Volumes `sought`, naming every Machine
    /// that did not answer.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] when the session is closed or listing
    /// Machines fails.
    pub async fn observe_volumes(
        &self,
        sought: Vec<ployz_core::DockerVolumeName>,
    ) -> Result<ployz_store::VolumeObservation, RpcError> {
        let mut client = self.client()?;
        self.until_closed(client.observe_volumes(sought)).await
    }

    /// Every Service running on a Machine that answered, by Namespace, naming every
    /// Machine that did not answer.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] when the session is closed or listing
    /// Machines fails.
    pub async fn observe_running(&self) -> Result<ployz_store::RunningObservation, RpcError> {
        let mut client = self.client()?;
        self.until_closed(client.observe_running()).await
    }

    /// Every copy of every Volume on every Machine, by role, naming every Machine that
    /// did not answer.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] when the session is closed or listing
    /// Machines fails.
    pub async fn observe_copies(&self) -> Result<CopyObservation, RpcError> {
        let mut client = self.client()?;
        self.until_closed(client.observe_copies()).await
    }

    /// Where each of `volumes` lives, exactly as `ployz volume ls --json` says it: the
    /// Server that writes it, what runs on it, its space, its Mirrors and the copies no
    /// Server writes, naming the Servers that didn't answer.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] when the session is closed or the Cluster's rows
    /// can't be read.
    pub async fn volume_places(&self, volumes: Vec<PlacesQuery>) -> Result<Vec<Places>, RpcError> {
        let client = self.client()?;
        self.until_closed(async {
            let rows = client.runtime_rows().await?;
            let mut places = Vec::with_capacity(volumes.len());
            for volume in &volumes {
                places.push(
                    crate::volume::mirror::places(
                        &client,
                        &rows,
                        &volume.name,
                        (&volume.docker_volume, volume.moved_from.as_ref()),
                    )
                    .await,
                );
            }
            Ok(places)
        })
        .await
    }

    /// Start a Mirror of `volume` on the Server `to` (a Machine ID, else a name), as
    /// `ployz volume mirror` does, and answer its slot. The first copy goes on in the
    /// background.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] when the session is closed, `to` names no Server
    /// or the one that writes the Volume, or either Server refuses.
    pub async fn add_mirror(&self, volume: PlacesQuery, to: &str) -> Result<MirrorAdded, RpcError> {
        let to = resolve_target(to)?;
        let client = self.client()?;
        self.until_closed(async {
            crate::volume::mirror::add_on(client, &volume.name, &volume.docker_volume, &to)
                .await
                .map(|started| MirrorAdded { slot: started.slot })
                .map_err(|failure| failure.report())
        })
        .await
    }

    /// Stop the Mirror of `volume` on the Server `server` (a Machine ID, else a name), as
    /// `ployz volume mirror rm` does; its copy goes to that Server's Trash.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] when the session is closed, `server` holds no
    /// Mirror of the Volume, or it refuses.
    pub async fn remove_mirror(
        &self,
        volume: PlacesQuery,
        server: &str,
        approval: Option<ployz_core::authority::Signed<ployz_core::authority::MirrorStopStep>>,
    ) -> Result<MirrorRemoved, RpcError> {
        let server = resolve_target(server)?;
        let client = self.client()?;
        self.until_closed(async {
            crate::volume::mirror::remove_on(
                client,
                &volume.name,
                &volume.docker_volume,
                &server,
                approval.as_ref(),
            )
            .await
            .map(|released| MirrorRemoved { released })
            .map_err(|failure| failure.report())
        })
        .await
    }

    /// Take a person's snapshot of a Volume on `machine`, the Server that writes it.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] when the session is closed, `machine` is not a
    /// Machine Target, or the Server refuses.
    pub async fn snapshot_volume(
        &self,
        machine: &str,
        request: ployz_core::baton::SnapshotVolumeRequest,
    ) -> Result<ployz_core::baton::VolumeSnapshotTaken, RpcError> {
        let client = self.client()?;
        let target = exact_target(&client, machine).await?;
        self.until_closed(async {
            client
                .call_shared::<op::SnapshotVolume>(
                    request,
                    Call::once()
                        .to(&target)
                        .within(Deadline::Target(crate::connect::TARGET_RPC_TIMEOUT)),
                )
                .await
                .map_err(crate::connect::rpc_error)
        })
        .await
    }

    /// The Cluster's bucket and every backup in it, as `machine` reads them.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] when the session is closed, `machine` is not a
    /// Machine Target, or the Server refuses.
    pub async fn list_bucket_backups(
        &self,
        machine: &str,
    ) -> Result<ployz_core::BucketBackups, RpcError> {
        let client = self.client()?;
        let target = exact_target(&client, machine).await?;
        self.until_closed(async {
            client
                .call_shared::<op::ListBucketBackups>(
                    ployz_core::ListBucketBackupsRequest::default(),
                    Call::once()
                        .to(&target)
                        .within(Deadline::Target(crate::connect::TARGET_RPC_TIMEOUT)),
                )
                .await
                .map_err(crate::connect::rpc_error)
        })
        .await
    }

    /// Back up a Volume now on `machine`, the Server that writes it.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] when the session is closed, `machine` is not a
    /// Machine Target, or the Server refuses.
    pub async fn backup_now(
        &self,
        machine: &str,
        request: ployz_core::BackupNowRequest,
    ) -> Result<ployz_core::BackupNowDone, RpcError> {
        let client = self.client()?;
        let target = exact_target(&client, machine).await?;
        self.until_closed(async {
            client
                .call_shared::<op::BackupNow>(
                    request,
                    Call::once()
                        .to(&target)
                        .within(Deadline::Target(crate::connect::TARGET_RPC_TIMEOUT)),
                )
                .await
                .map_err(crate::connect::rpc_error)
        })
        .await
    }

    /// Hand `machine` a signed bucket record and the Recovery copy of the Sealing Key it writes to the bucket.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] when the session is closed, `machine` is not a
    /// Machine Target, or the Server refuses.
    pub async fn set_backup_bucket(
        &self,
        machine: &str,
        request: ployz_core::SetBackupBucketRequest,
    ) -> Result<ployz_core::BackupBucketSet, RpcError> {
        let client = self.client()?;
        let target = exact_target(&client, machine).await?;
        self.until_closed(async {
            client
                .call_shared::<op::SetBackupBucket>(
                    request,
                    Call::once()
                        .to(&target)
                        .within(Deadline::Target(crate::connect::TARGET_RPC_TIMEOUT)),
                )
                .await
                .map_err(crate::connect::rpc_error)
        })
        .await
    }

    /// A Volume's snapshots on `machine`, the Server that writes it, newest first.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] when the session is closed, `machine` is not a
    /// Machine Target, or the Server refuses.
    pub async fn list_snapshots(
        &self,
        machine: &str,
        name: ployz_core::DockerVolumeName,
    ) -> Result<ployz_core::baton::VolumeSnapshots, RpcError> {
        let client = self.client()?;
        let target = exact_target(&client, machine).await?;
        self.until_closed(async {
            client
                .call_shared::<op::ListSnapshots>(
                    ployz_core::baton::ListSnapshotsRequest { name },
                    Call::once()
                        .to(&target)
                        .within(Deadline::Target(crate::connect::TARGET_RPC_TIMEOUT)),
                )
                .await
                .map_err(crate::connect::rpc_error)
        })
        .await
    }

    /// Send one Volume switch request (`{command, payload}`) to `machine` and answer the
    /// reply payload. One-shot: the Machine's fence makes a resend safe, so the caller
    /// decides whether to retry.
    ///
    /// # Errors
    ///
    /// Returns `invalid_argument` when `request` is not one of the Volume switch
    /// commands or `machine` is not a Machine Target, and the Machine's [`RpcError`]
    /// otherwise, its `details` a `SwitchError` when the fence refused or a
    /// `SetVolumeCopyRefused` when SetVolumeCopy refused. A failure no Machine sent is
    /// `unanswered`: the Machine may have taken the request. One whose entry Machine
    /// could not dial `machine` is not, since `machine` never got it.
    pub async fn volume_switch(&self, machine: &str, request: Value) -> Result<Value, CallError> {
        let body: RpcRequestBody = serde_json::from_value(request)
            .map_err(|error| RpcError::invalid_argument(error.to_string()))?;
        let path = volume_switch_path(&body)?;
        let request = ployz_core::RpcRequest::from(body);
        let client = self.client()?;
        let target = exact_target(&client, machine).await?;
        let response = self
            .until_closed_answered(async {
                client
                    .call_raw(
                        &request,
                        path,
                        Call::once()
                            .to(&target)
                            .within(Deadline::Target(crate::connect::TARGET_RPC_TIMEOUT)),
                    )
                    .await
                    .map_err(CallError::from)
            })
            .await?;
        Ok(volume_switch_payload(
            request.body.command(),
            response.body,
        )?)
    }

    /// Live Observation of Data Loss that removing `machine` would cause.
    ///
    /// `machine` is a Machine Target. This is not a complete Cluster view.
    /// Mutates nothing: it is safe to call when the operator then cancels.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] when the session is closed, `machine`
    /// is not a Machine Target, the Machine is not visible or is ambiguous, or
    /// the Machine did not respond so Data Loss cannot be listed.
    pub async fn data_loss_if_machine_removed(
        &self,
        machine: &str,
    ) -> Result<ObservedDataLoss, RpcError> {
        let target = resolve_target(machine)?;
        let mut client = self.client()?;
        self.until_closed(client.data_loss_if_machine_removed(&target))
            .await
    }

    /// Drain `machine` within `scope`: turn its services role off, retire its chosen
    /// Globals there, and move each chosen replicated Service off it, one at a time and
    /// start-first.
    ///
    /// Closing the session ends the Drain at its next safe point and still resolves: a
    /// move in flight finishes or removes its new Container again, and the Services not
    /// reached read `not_attempted`. That is why this is not wrapped in `until_closed`,
    /// which would drop the work mid-move and lose the report.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] before anything moved: the session is closed,
    /// `machine` is not a Machine Target or not visible (`not_found`, `ambiguous`), the
    /// services role can't be turned off or observed off within 30 s, or the Server's
    /// Services can't be observed.
    pub async fn drain_machine(
        &self,
        machine: &str,
        scope: &crate::drain::DrainScope,
    ) -> Result<crate::drain::DrainReport, RpcError> {
        self.drain_with(
            machine,
            scope,
            self.client()?,
            crate::deploy::Approvals::default(),
        )
        .await
    }

    async fn move_with(
        &self,
        (service, to, from): (&str, &str, &str),
        mut client: Client,
        approvals: crate::deploy::Approvals,
    ) -> Result<crate::service_move::ServiceMoveReport, RpcError> {
        let service = ployz_core::QualifiedService::parse(service)
            .map_err(|error| RpcError::invalid_argument(error.to_string()))?;
        let to = resolve_target(to)?;
        let from = resolve_target(from)?;
        client
            .move_copy(
                &(&service).into(),
                &to,
                Some(&from),
                approvals,
                &self.inner.cancel,
            )
            .await
            .map_err(RpcError::from)
    }

    async fn drain_with(
        &self,
        machine: &str,
        scope: &crate::drain::DrainScope,
        mut client: Client,
        approvals: crate::deploy::Approvals,
    ) -> Result<crate::drain::DrainReport, RpcError> {
        let target = resolve_target(machine)?;
        client
            .drain(&target, scope, approvals, &self.inner.cancel, &mut |_| {})
            .await
            .map_err(RpcError::from)
    }

    /// Carry the Cluster's Sealing Key to each Participating Machine that lacks it: observe
    /// each listed Machine, settle the key from its holders, then carry it, sealed to each
    /// recipient's WireGuard key, from a holder to each Machine that needs access. With no
    /// holder seen it stops and makes no key. Each Machine RPC is bounded and safe to
    /// repeat; rerun the whole verb after a failed Machine.
    /// The report carries no ciphertext.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] when the session is closed, or this entry's error
    /// when the Cluster's Machines cannot be listed. A Machine's refusal is in the report.
    pub async fn backfill_sealing_key(
        &self,
        request: BackfillSealingKeyRequest,
    ) -> Result<BackfillSealingKeyReport, RpcError> {
        let mut client = self.client()?;
        self.until_closed(crate::sealing_backfill::execute(&mut client, &request))
            .await
    }

    /// Start the Ingress Proxy on `machine` once its ingress role is on: wait until this
    /// entry observes the role, then create or start the proxy on every Server that holds
    /// it, never replacing one that runs. The repair for `machine` says why it didn't
    /// start; `unchecked` names Servers whose containers went unobserved.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] when the session is closed, `machine` is not a
    /// Machine Target or not visible, this entry hasn't observed the role within 30 s, or
    /// observation, image discovery or planning fails.
    pub async fn start_ingress(
        &self,
        machine: &str,
    ) -> Result<crate::ingress::IngressCheck, RpcError> {
        let target = resolve_target(machine)?;
        let mut client = self.client()?;
        let cancel = &self.inner.cancel;
        self.until_closed(async {
            let id = crate::cluster::exact_machine(&client, &target).await?;
            crate::cluster::wait_for_role(
                &mut client,
                &id,
                crate::cluster::RoleSetting::IngressOn,
                cancel,
            )
            .await
            .map_err(RpcError::from)?;
            crate::ingress::fill_slots(&mut client, &[id], cancel)
                .await
                .map_err(|failure| failure.report())
        })
        .await
    }

    /// Open `doors` on every Server with the ingress role: `public`, `tunnel`, or both.
    /// A tunnel takes `token`, the Cloudflare tunnel token, sealed to the Cluster here;
    /// without one it keeps the token the Cluster already runs.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] when the session is closed, a door name is
    /// unknown, the tunnel needs a token, no Server holds the Sealing Key, or
    /// observation fails. A Server's own refusal is one of the result's failures.
    pub async fn set_ingress_doors(
        &self,
        doors: &[String],
        token: Option<&str>,
    ) -> Result<crate::ingress::DoorsChanged, RpcError> {
        let doors = doors
            .iter()
            .map(|door| {
                serde_json::from_value::<ployz_core::IngressDoor>(Value::String(door.clone()))
                    .map_err(|_| {
                        RpcError::invalid_argument(format!(
                            "{door} is not a Door: public or tunnel"
                        ))
                    })
            })
            .collect::<Result<std::collections::BTreeSet<_>, _>>()?;
        if doors.is_empty() {
            return Err(RpcError::invalid_argument(
                "name at least one Door: public or tunnel",
            ));
        }
        let doors = ployz_core::IngressDoors(doors);
        let mut client = self.client()?;
        let cancel = &self.inner.cancel;
        self.until_closed(async {
            let observed = crate::ingress::observe_doors(&mut client)
                .await
                .map_err(|failure| failure.report())?;
            // Cloud is this SDK's caller and minted `token` itself, so the key its rows
            // claim exposes nothing it doesn't hold. A person's token goes through the CLI,
            // which checks the key with `SealTo`.
            let token = match token {
                Some(token) if doors.has(ployz_core::IngressDoor::Tunnel) => {
                    let cluster = observed.sealing.ok_or_else(|| {
                        RpcError::unavailable(
                            "No online Server holds the Cluster's Sealing Key, so the tunnel \
                             token can't be sealed.",
                        )
                    })?;
                    Some(crate::ingress::NewToken {
                        seal_for: cluster,
                        token,
                    })
                }
                _ => None,
            };
            let doors = crate::ingress::cluster_doors_for(&observed, doors, token)
                .map_err(|failure| failure.report())?;
            crate::ingress::use_doors(&mut client, observed, doors, cancel)
                .await
                .map_err(|failure| failure.report())
        })
        .await
    }

    /// Turn Private Access on or off on every Server: run the Tailscale router with the
    /// auth key `on` carries, sealed to the Cluster in the person's browser and approved
    /// by their passkey or Device, or remove it when `on` is `None`. Cloud never holds
    /// the key in the clear.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] when the session is closed or observation fails.
    /// A Server's own refusal or a router that did not serve is one of the result's
    /// failures.
    pub async fn set_private_access(
        &self,
        on: Option<crate::private_access::PrivateAccessOn>,
    ) -> Result<crate::private_access::AccessChanged, RpcError> {
        let mut client = self.client()?;
        let cancel = &self.inner.cancel;
        self.until_closed(async {
            let observed = crate::private_access::observe_access(&mut client)
                .await
                .map_err(|failure| failure.report())?;
            Ok(match on {
                Some(on) => {
                    crate::private_access::turn_on(
                        &client,
                        observed.machines,
                        on.sealed_auth_key,
                        on.approval,
                        cancel,
                    )
                    .await
                }
                None => crate::private_access::turn_off(&client, observed.machines, cancel).await,
            })
        })
        .await
    }

    /// Stop serving web traffic on `machine` once its ingress role is off: wait until this
    /// entry observes the role, so nothing it plans next recreates the proxy, then stop and
    /// remove its Ingress Proxy. Nothing else stops it; the daemon never stops serving
    /// infrastructure on its own.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] when the session is closed, `machine` is not a
    /// Machine Target or not visible, this entry hasn't observed the role within 30 s, or
    /// the Machine does not acknowledge a listing, stop or removal.
    pub async fn stop_ingress(&self, machine: &str) -> Result<(), RpcError> {
        let target = resolve_target(machine)?;
        let mut client = self.client()?;
        let cancel = &self.inner.cancel;
        self.until_closed(async {
            let id = crate::cluster::exact_machine(&client, &target).await?;
            crate::global_slot::retire_once_listed_off(&mut client, &id, cancel).await
        })
        .await
    }

    /// Take `machine` out of the Cluster without resetting it: it keeps its state and
    /// its keys, Cloud's included. The last Machine isn't taken out this way. `approval` is
    /// the person's approval of removing it, which the Servers ask of Cloud.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] when the session is closed, `machine` is not a
    /// Machine Target or not visible, it is the last Machine and a Management Client
    /// holds a key or its holders can't be read, or shared-row removal fails.
    pub async fn remove_machine_membership(
        &self,
        machine: &str,
        approval: Option<ployz_core::authority::Signed<ployz_core::authority::RemovalApproval>>,
    ) -> Result<(), RpcError> {
        let target = resolve_target(machine)?;
        let mut client = self.client()?;
        self.until_closed(client.remove_machine_membership(&target, approval))
            .await
    }

    /// Container `container` on `machine` as its daemon holds it: the resolved spec with its
    /// real environment values, which replicated observations redact.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] when the session is closed, the Machine Target or
    /// Container ID is invalid, or the Machine does not know `container`.
    pub async fn inspect_container(
        &self,
        machine: &str,
        container: &str,
    ) -> Result<Value, RpcError> {
        let container_id = ployz_core::ContainerId::parse(container)
            .map_err(|error| RpcError::invalid_argument(error.to_string()))?;
        let client = self.client()?;
        let target = exact_target(&client, machine).await?;
        let details = self
            .until_closed(async {
                client
                    .call_shared::<ployz_core::op::InspectContainer>(
                        ployz_core::InspectContainerRequest { container_id },
                        Call::once()
                            .to(&target)
                            .within(Deadline::Target(crate::connect::TARGET_RPC_TIMEOUT)),
                    )
                    .await
                    .map_err(crate::connect::rpc_error)
            })
            .await?;
        serde_json::to_value(details)
            .map_err(|error| RpcError::internal(format!("encoding Container {container}: {error}")))
    }

    /// Copy the image Container `container` runs on `source` to `dest`, by its local image
    /// ID. A spec that names a digest keeps it; a tag spec's image is kept under its
    /// retention name, and at Full access also under the spec's tag when `dest` holds none
    /// and `source`'s own tag names that image. Never asks a registry, and does nothing
    /// when `dest` already holds that image under those names.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] when the session is closed, a Machine Target is
    /// invalid or not visible, `container` is not a Container ID or not on `source`, the
    /// source daemon reports no image ID, or the copy fails.
    pub async fn copy_container_image(
        &self,
        source: &str,
        container: &str,
        dest: &str,
    ) -> Result<(), RpcError> {
        let (source, dest) = (resolve_target(source)?, resolve_target(dest)?);
        let container_id = ployz_core::ContainerId::parse(container)
            .map_err(|error| RpcError::invalid_argument(error.to_string()))?;
        let mut client = self.client()?;
        self.until_closed(async {
            let machines = client.machines().await.map_err(RpcError::from)?;
            let source = crate::cluster::visible_machine(&source, &machines)?
                .machine
                .clone();
            let dest = crate::cluster::visible_machine(&dest, &machines)?
                .machine
                .clone();
            let details = client
                .call_shared::<ployz_core::op::InspectContainer>(
                    ployz_core::InspectContainerRequest { container_id },
                    Call::once()
                        .to(&MachineTarget::from(&source.id))
                        .within(Deadline::Target(crate::connect::TARGET_RPC_TIMEOUT)),
                )
                .await
                .map_err(crate::connect::rpc_error)?;
            let image_id = details.image_id.ok_or_else(|| {
                RpcError::unsupported(format!(
                    "{} does not report the image ID its Containers run",
                    source.name
                ))
            })?;
            let image = &details.container.resolved_spec.container.image;
            let naming = client.image_naming(&dest.id);
            crate::image::copy_running_image(
                &client,
                &source,
                &dest,
                image,
                &image_id,
                naming,
                &self.inner.cancel,
            )
            .await
            .map_err(RpcError::from)
        })
        .await
    }

    /// Apply one Machine policy edit (Machine Roles and build concurrency) to `machine` and return its updated record.
    ///
    /// One-shot: a lost response is read back from observation, never replayed.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] when the session is closed, `machine`
    /// is not a Machine Target, the update is empty or illegal, or the Machine
    /// does not respond.
    pub async fn update_machine(
        &self,
        machine: &str,
        update: ployz_core::MachineUpdate,
    ) -> Result<ployz_core::MachineUpdated, RpcError> {
        let client = self.client()?;
        let target = exact_target(&client, machine).await?;
        self.until_closed(async {
            client
                .call_shared::<op::UpdateMachine>(
                    ployz_core::UpdateMachineRequest { update },
                    Call::once()
                        .to(&target)
                        .within(Deadline::Target(crate::connect::TARGET_RPC_TIMEOUT)),
                )
                .await
                .map_err(crate::connect::rpc_error)
        })
        .await
    }

    pub async fn wrap_recovery_copy(
        &self,
        machine: &str,
        request: ployz_core::WrapRecoveryCopyRequest,
    ) -> Result<ployz_core::WrapRecoveryCopyResponse, RpcError> {
        let client = self.client()?;
        let target = exact_target(&client, machine).await?;
        self.until_closed(async {
            client
                .call_shared::<op::WrapRecoveryCopy>(
                    request,
                    Call::once()
                        .to(&target)
                        .within(Deadline::Target(crate::connect::TARGET_RPC_TIMEOUT)),
                )
                .await
                .map_err(crate::connect::rpc_error)
        })
        .await
    }

    pub async fn recover_with_copy(
        &self,
        machine: &str,
        request: ployz_core::RecoverWithCopyRequest,
    ) -> Result<ployz_core::SealingKeyRecovered, RpcError> {
        let client = self.client()?;
        let target = exact_target(&client, machine).await?;
        self.until_closed(async {
            client
                .call_shared::<op::RecoverWithCopy>(
                    request,
                    Call::once()
                        .to(&target)
                        .within(Deadline::Target(crate::connect::TARGET_RPC_TIMEOUT)),
                )
                .await
                .map_err(crate::connect::rpc_error)
        })
        .await
    }

    /// Ask `machine` to Upgrade to `request.release`. Repeating the request with the same attempt ID
    /// returns that attempt, so resending it is the poll; a different one while an Upgrade or
    /// mutation runs is refused as `conflict`. The daemon restarts during the Upgrade, so a caller
    /// polling for the outcome keeps polling through `unavailable`.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] when the session is closed, `machine`
    /// is not a Machine Target, the Machine refuses the request, or it does not
    /// answer.
    pub async fn request_machine_upgrade(
        &self,
        machine: &str,
        request: ployz_core::RequestMachineUpgradeRequest,
    ) -> Result<ployz_core::MachineUpgradeAttempt, RpcError> {
        let mut client = self.client()?;
        let target = exact_target(&client, machine).await?;
        self.until_closed(async {
            client
                .call::<op::RequestMachineUpgrade>(
                    request,
                    Call::keyed()
                        .to(&target)
                        .budget(crate::connect::target_read_timeout()),
                )
                .await
                .map_err(crate::connect::rpc_error)
        })
        .await
    }

    /// Live Observation of Data Loss that destroying `namespace` would cause.
    ///
    /// [`VolumeFate::Preserve`] yields an empty list. Mutates nothing.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] when the session is closed, `namespace`
    /// is not a Namespace or is reserved, snapshot gathering fails, or
    /// destroying volumes is requested against a known incomplete snapshot.
    pub async fn data_loss_if_namespace_destroyed(
        &self,
        namespace: &str,
        volumes: VolumeFate,
    ) -> Result<ObservedDataLoss, RpcError> {
        let namespace = Namespace::parse(namespace)
            .map_err(|error| RpcError::invalid_argument(error.to_string()))?;
        let mut client = self.client()?;
        self.until_closed(client.data_loss_if_namespace_destroyed(&namespace, volumes))
            .await
    }

    /// Destroy `namespace` after an exact Data Loss confirmation.
    ///
    /// `confirm_data_loss` is derived from the Live Observation the caller
    /// showed a human. Confirmed identities that disappeared are ignored, so
    /// one confirmation can cover several Namespaces. Re-reads Data Loss at
    /// execute time. [`VolumeFate::Preserve`] is the non-destructive default.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] when the session is closed, `namespace`
    /// is not a Namespace or is reserved, the Namespace is not visible, the
    /// snapshot is incomplete, or the confirmation does not cover the fresh
    /// Data Loss. Unconfirmed names are in `UnconfirmedDataLoss` details.
    /// Execution failure is a [`DeployOutcome::Failed`].
    pub async fn destroy_namespace(
        &self,
        namespace: &str,
        confirm_data_loss: &DataLossConfirmation,
        volumes: VolumeFate,
    ) -> Result<DeployOutcome<ExecutionError>, RpcError> {
        let namespace = Namespace::parse(namespace)
            .map_err(|error| RpcError::invalid_argument(error.to_string()))?;
        let mut client = self.client()?;
        self.until_closed(client.destroy_namespace(
            &namespace,
            confirm_data_loss,
            volumes,
            &self.inner.cancel,
            None,
        ))
        .await
    }

    /// Live Observation of Data Loss that destroying this Cluster would cause.
    ///
    /// Unions Docker Volumes across every visible Namespace and Machine. Mutates
    /// nothing: it is safe to call when the operator then cancels.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] when the session is closed or listing
    /// Machines fails.
    pub async fn data_loss_if_cluster_destroyed(&self) -> Result<ObservedDataLoss, RpcError> {
        let mut client = self.client()?;
        self.until_closed(client.data_loss_if_cluster_destroyed())
            .await
    }

    /// Destroy this Cluster after an exact Data Loss confirmation.
    ///
    /// `confirm_data_loss` is derived from the Live Observation the caller
    /// showed a human. Re-reads Data Loss at execute time. Confirmed identities
    /// that disappeared are ignored.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] when the session is closed or the
    /// confirmation does not cover the fresh Data Loss. Unconfirmed names are
    /// in `UnconfirmedDataLoss` details. Unreachable Machines stay on the
    /// returned [`ClusterTeardown`].
    pub async fn destroy_cluster(
        &self,
        confirm_data_loss: &DataLossConfirmation,
    ) -> Result<ClusterTeardown, RpcError> {
        let mut client = self.client()?;
        self.until_closed(client.destroy_cluster(confirm_data_loss, &self.inner.cancel))
            .await
    }

    /// Drop the Client and transport session. Aborts in-flight runtime changes and Deploys.
    ///
    /// Repeated calls are a no-op.
    pub async fn close(&self) {
        self.inner.cancel.cancel();
        self.inner
            .client
            .lock()
            .expect("session client lock")
            .take();
    }
}

impl std::fmt::Debug for PreparedDeploy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreparedDeploy")
            .field("noop", &self.preview.noop())
            .field("operations", &self.preview.operations.len())
            .finish_non_exhaustive()
    }
}

impl Drop for SessionInner {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl RuntimeChanges {
    /// The next message, or `None` once this stream was cancelled.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] when the stream fails or ends without
    /// cancellation, or the client that opened it has ended.
    pub async fn next(&self) -> Result<Option<ployz_core::RuntimeChange>, RpcError> {
        let mut guard = self.stream.lock().await;
        self.refused.check().map_err(|refused| {
            *guard = None;
            RpcError::from(refused)
        })?;
        let Some(stream) = guard.as_mut() else {
            return Ok(None);
        };
        let message = tokio::select! {
            () = self.cancel.cancelled() => None,
            message = stream.message() => Some(message),
        };
        if let Err(refused) = self.refused.check() {
            *guard = None;
            return Err(RpcError::from(refused));
        }
        let outcome = match message {
            None => Ok(None),
            Some(Ok(Some(payload))) => {
                return payload
                    .decode_json()
                    .map(Some)
                    .map_err(|error| error_chain::rpc_error(RpcErrorCode::Internal, &error));
            }
            Some(Ok(None)) => Err(RpcError::unavailable(
                "Runtime changes ended; reconnect to resume",
            )),
            Some(Err(_)) if self.cancel.is_cancelled() => Ok(None),
            Some(Err(status)) => Err(RpcError::from(ConnectError::Rpc(
                TransportError::from_stream_status(status),
            ))),
        };
        *guard = None;
        outcome
    }

    /// End this stream. The Client stays usable.
    pub fn cancel(&self) {
        self.cancel.cancel();
        if let Ok(mut guard) = self.stream.try_lock() {
            *guard = None;
        }
    }
}

fn closed() -> RpcError {
    RpcError::unavailable("client is closed")
}

/// `machine` as the Machine Target it names, or the `invalid_argument` that says why not.
fn resolve_target(machine: &str) -> Result<MachineTarget, RpcError> {
    MachineTarget::parse(machine).map_err(|error| RpcError::invalid_argument(error.to_string()))
}

/// The exact Machine `machine` names, as the target a call to it routes by: see
/// [`crate::cluster::exact_machine`].
async fn exact_target(client: &Client, machine: &str) -> Result<MachineTarget, RpcError> {
    let id = crate::cluster::exact_machine(client, &resolve_target(machine)?).await?;
    Ok(MachineTarget::from(&id))
}

/// The Server an upload of Certificate Material goes to: the entry when its row holds
/// the ingress role, else the first listed holder that invites RPC and that `routed`
/// reaches directly. None when no such Server exists. The Server checks its role again.
fn certificate_holder(
    listed: &[ployz_core::MachineObservation],
    entry: Option<ployz_core::MachineId>,
    routed: &std::collections::BTreeSet<ployz_core::MachineId>,
) -> Option<ployz_core::MachineId> {
    let holders = listed
        .iter()
        .filter(|observed| observed.machine.accepts_ingress);
    if let Some(entry) = entry
        && holders.clone().any(|observed| observed.machine.id == entry)
    {
        return Some(entry);
    }
    holders
        .filter(|observed| observed.invites_rpc() && routed.contains(&observed.machine.id))
        .map(|observed| observed.machine.id)
        .next()
}

/// Capture checkouts off the async runtime.
async fn capture(input: PreparationInput) -> Result<preparation::CapturedPreparation, RpcError> {
    tokio::task::spawn_blocking(move || preparation::capture(input))
        .await
        .map_err(|_| RpcError::invalid_argument("source capture task failed"))?
}

pub fn preparation_error(
    error: crate::sdk::prepare::PreparationError,
    cancellation_requested: bool,
) -> RpcError {
    use crate::sdk::prepare::PreparationError;
    use preparation_failure::{Preparation, PreparationFailure, Stage};
    let message = error_chain::rpc_error(RpcErrorCode::Internal, &error).message;
    let same_again = error.same_again();
    match error {
        PreparationError::Selection(error) => {
            let details = if let ConnectError::Remote(error) = &error {
                &error.details
            } else {
                &Value::Null
            };
            let rejections = details.get("rejections").cloned().unwrap_or(Value::Null);
            let reasons = details
                .get("reasons")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>();
            let message =
                "No eligible Build Machine was selected; no build was started.".to_owned();
            RpcError::unavailable(message.clone())
                .with_evidence(&PreparationFailure::of(Preparation::Failed {
                    stage: Some(Stage::Selection),
                    message,
                    rejections: Some(rejections),
                    work: None,
                }))
                .with_causes(if reasons.is_empty() {
                    Vec::new()
                } else {
                    vec![reasons.join("; ")]
                })
        }
        PreparationError::Connect(_) => {
            let message = "Could not read Machine observations during preparation.";
            RpcError::unavailable(message).with_evidence(&PreparationFailure::of(
                Preparation::Failed {
                    stage: Some(Stage::Observation),
                    message: message.to_owned(),
                    rejections: None,
                    work: None,
                },
            ))
        }
        PreparationError::Build(crate::build::Error::RemoteBuild { outcome }) => {
            RpcError::internal(message).with_evidence(&PreparationFailure::of(
                Preparation::remote_build(*outcome, cancellation_requested),
            ))
        }
        PreparationError::UploadNeeded(services) => preparation::upload_needed(&services),
        PreparationError::Cancelled => RpcError::unavailable(message).with_evidence(
            &PreparationFailure::of(Preparation::Cancelled {
                stage: None,
                message: None,
                work: None,
            }),
        ),
        PreparationError::Plan(error) => {
            let code = match &error {
                crate::deploy::DeployError::Connect(_) => RpcErrorCode::Internal,
                crate::deploy::DeployError::Plan(plan) => plan.refusal().preparation,
                crate::deploy::DeployError::Namespace(_) => RpcErrorCode::InvalidArgument,
            };
            RpcError::new(code, message.clone()).with_evidence(
                &PreparationFailure::of(Preparation::failed(message)).again(same_again),
            )
        }
        PreparationError::Build(_) | PreparationError::Delivery(_) => RpcError::internal(
            message.clone(),
        )
        .with_evidence(&PreparationFailure::of(Preparation::failed(message)).again(same_again)),
    }
}

/// The mock Machine RPC the SDK's flow tests share with `tests/deploy_client`.
#[cfg(test)]
#[path = "../../ployz/tests/support/inspect_telemetry.rs"]
mod inspect_telemetry_fixture;

#[cfg(test)]
#[path = "../../ployz/tests/support/memory.rs"]
mod memory;

#[cfg(test)]
#[path = "../../ployz/tests/deploy_client/support.rs"]
#[expect(
    dead_code,
    unused_imports,
    reason = "these unit tests use part of the shared integration support"
)]
mod test_support;

#[cfg(test)]
#[path = "sdk_tests.rs"]
mod preparation_tests;

#[cfg(test)]
#[path = "sdk/volume_switch_tests.rs"]
mod volume_switch_tests;

#[cfg(test)]
#[path = "sdk/certificate_tests.rs"]
mod certificate_tests;
