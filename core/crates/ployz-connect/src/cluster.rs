use ployz_core::error_chain;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};

use futures_util::future::join_all;
pub use ployz_core::global_creation_key;
use ployz_core::{
    ContainerWant, DataLoss, DataLossConfirmation, Departed, DescribeContractRequest,
    EnsureContainerRequest, EnvironmentValues, ForgetRequest, Forgotten, IngressDoorsSet,
    InspectRequest, InspectStorageRequest, LeaveRequest, Left, ListContainersRequest,
    ListImagesRequest, ListMachinesRequest, ListVolumesRequest, ListedProjection, LiveServices,
    LocalMachineRemoved, MACHINE_STORAGE_OBSERVATION_CAPABILITY, Machine, MachineFailure,
    MachineId, MachineImages, MachineLabelKey, MachineName, MachineObservation,
    MachineStorageObservation, MachineSuccess, MachineTarget, MachineUpdate, NameMatches,
    ObservedDataLoss, ObservedVolume, OpaquePayload, PartialResult, PrivateAccessSet,
    REMOVE_VOLUME_EXACT_CAPABILITY, RUNTIME_CHANGES_CAPABILITY, RemoveVolumeRequest,
    RemoveVolumesRequest, Rpc, RpcError, RpcErrorCode, RuntimeChangesRequest,
    SetIngressDoorsRequest, SetPrivateAccessRequest, StorageCapacity, UnconfirmedDataLoss,
    VolumeInventory, VolumeMatch, VolumeRemoval, VolumeRemovalOutcome,
    authority::{RemovalApproval, Signed},
    derive_live_services, op,
};
use serde::Serialize;
use serde_json::json;
use tokio::task::JoinSet;
use tonic::{Streaming, transport::Channel};

use crate::{
    coded::Coded,
    context::{Connection, ConnectionSource, Transport},
    shown::Shown,
    transport::{
        BoxProxyStream, CONNECT_CONFIRM_TIMEOUT, ClusterCheck, ClusterDemand, ClusterExpectation,
        ConnectError, Connector, ExpectedCluster, TARGET_RPC_TIMEOUT, TransportError, Unproven,
        apply_timeout, diagnostics, naming_local_refusal, observe_read_timeout, predates_sealing,
        rpc_error, target_read_timeout,
    },
};

pub const DIAGNOSIS_WAIT: Duration = Duration::from_secs(3);

pub mod call;
pub mod capacity;
pub mod container_health;
pub mod fan_out;
pub mod progress;
#[cfg(test)]
mod retry;
pub mod routes;
pub mod session;
pub use call::setup_outcome;
pub use call::{
    Budgeted, Call, Deadline, NoLimit, Once, Pacing, Repeat, Replays, SentUnder, Wait, Waiting,
    WaitsFor, WhileAnswering, patience, replay,
};
pub use container_health::HealthWaitError;
pub use fan_out::{fan_out, fan_out_entry_last};
pub use routes::{Peer, Routes};
pub use session::Refusal;
use session::Session;

/// What an `EnsureContainer` carries to the Machine beside its want: the signed versions
/// and the rule's proof that approve it, for a Server's build of a signed source its
/// answer for that build, and the run's Deploy lease there.
#[derive(Default)]
pub struct Carried {
    /// A rule's proof, with the login of what's applied for a registry rule: one value, so
    /// no creation takes the rule without its login.
    pub rule: Option<ployz_core::authority::KeptRule>,
    pub versions: Vec<ployz_core::authority::Signed<ployz_core::authority::ServiceVersion>>,
    pub source_built: Option<ployz_core::authority::SourceBuilt>,
    pub deploy_lease: Option<ployz_core::DeployLease>,
}

/// Reply timeout for mutations on a live Machine, which may be mid-Deploy and
/// answer only once that work lets it through.
pub const LIVE_MUTATION_REPLY_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Clone)]
pub struct Client {
    /// The connection to the entry and what was confirmed behind it.
    session: Session,
    /// The connection to each Server a targeted call goes to directly.
    routes: Routes,
    ssh_named: Arc<BTreeMap<MachineId, Shown>>,
    entry_sealing: Option<ployz_core::Sealing>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct MachineImagesObservation {
    pub machine_name: MachineName,
    pub images: MachineImages,
}

#[must_use]
pub fn ssh_named(connections: &[Connection]) -> BTreeMap<MachineId, Shown> {
    connections
        .iter()
        .filter(|connection| matches!(connection.transport(), Transport::Ssh { .. }))
        .filter_map(|connection| Some((*connection.machine_id()?, connection.shown())))
        .collect()
}

impl Client {
    pub fn new(
        channel: Channel,
        connection: Connection,
        source: ConnectionSource,
        connector: Arc<dyn Connector>,
    ) -> Self {
        Self {
            session: Session::new(channel, connection, source, connector),
            routes: Routes::default(),
            ssh_named: Arc::default(),
            entry_sealing: None,
        }
    }

    #[must_use]
    pub fn naming_ssh(mut self, connections: &[Connection]) -> Self {
        self.ssh_named = Arc::new(ssh_named(connections));
        self
    }

    #[must_use]
    pub fn ssh_named(&self) -> BTreeMap<MachineId, Shown> {
        let mut named = (*self.ssh_named).clone();
        if let Some(entry) = self.entry_machine()
            && matches!(self.connection().transport(), Transport::Ssh { .. })
        {
            named.insert(entry, self.connection().shown());
        }
        named
    }

    #[must_use]
    pub fn with_routes(mut self, routes: Routes) -> Self {
        self.routes = routes;
        self
    }

    /// The connection to each Server a targeted call goes to directly.
    #[must_use]
    pub fn routes(&self) -> &Routes {
        &self.routes
    }

    #[must_use]
    pub fn full_machines(&self) -> BTreeSet<MachineId> {
        self.routes.machines(self.session.entry())
    }

    /// Whether this client reaches `machine` with Full scope: over SSH or the local
    /// socket, or over a Management connection dialled as a Device when `device` says one
    /// is held. Only a client [`Self::with_routes`] built can.
    #[must_use]
    pub fn reaches_full(&self, machine: &MachineId, device: bool) -> bool {
        self.routes.reach(
            machine,
            self.session.entry().as_ref(),
            self.session.connection(),
            |transport| {
                transport.says_who_answers()
                    || device && matches!(transport, crate::context::Transport::Management(_))
            },
        )
    }

    /// Whether `machine` answers for itself through this client: over SSH or the local
    /// socket, on a route the person chose and a session Cloud didn't pick. Cloud's Server
    /// Access can hand over an SSH endpoint of its own, so its routes never do.
    #[must_use]
    pub fn answers_for_itself(&self, machine: &MachineId) -> bool {
        let source = self.connection_source();
        self.routes.answers_for_itself(
            machine,
            self.session.entry().as_ref(),
            self.session.connection(),
            |transport| source.own_full_access(transport),
        )
    }

    /// This client as one whose entry is `entry`, as a connection confirms it.
    #[cfg(any(test, feature = "test-support"))]
    pub fn enter_at(&mut self, entry: MachineId) {
        self.session.confirm_at(entry);
    }

    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn test_channel(&self) -> Channel {
        self.session.channel()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn use_connector(&mut self, connector: Arc<dyn Connector>) {
        self.session.use_connector(connector);
    }

    /// The client a call to `target` goes out on: this one for no target or the entry,
    /// else the held client of the route to that exact Machine ID, dialled on first use and
    /// confirmed to describe itself as that ID. A target no route names, a name among them,
    /// is refused before anything is sent: no Server carries a call for another.
    async fn routed(&self, target: Option<&MachineTarget>) -> Result<Option<Self>, ConnectError> {
        self.session.ended()?;
        let Some(target) = target else {
            return Ok(None);
        };
        if self.session.last_entry_is(target) {
            return self
                .session
                .entry()
                .map(|_| None)
                .ok_or(ConnectError::EntryNotReady);
        }
        let Some(route) = self.routes.to(target.as_str()) else {
            return Err(ConnectError::NoRoute {
                target: MachineId::parse(target.as_str()).ok(),
            });
        };
        let mut held = route.held.lock().await;
        if let Some(client) = held.as_ref() {
            client.session.ended()?;
            return Ok(Some(client.clone()));
        }
        let dial = Box::pin(connect_one(
            route.connection,
            self.session.source(),
            self.session.connector(),
            false,
            self.session.cluster.as_ref().map(|cluster| &cluster.demand),
        ));
        let mut client = match route.missed_cap {
            None => dial.await?,
            Some(missed) => {
                let now = tokio::time::Instant::now();
                if lock(missed).is_some_and(|until| now < until) {
                    return Err(ConnectError::ListedUnanswered);
                }
                match tokio::time::timeout(routes::LISTED_DIAL_CAP, dial).await {
                    Ok(dialed) => {
                        let client = dialed?;
                        *lock(missed) = None;
                        client
                    }
                    Err(_) => {
                        *lock(missed) =
                            Some(tokio::time::Instant::now() + routes::LISTED_MISS_WINDOW);
                        return Err(ConnectError::ListedUnanswered);
                    }
                }
            }
        };
        client.session.ending_with(&self.session);
        self.session.ended()?;
        *held = Some(client.clone());
        Ok(Some(client))
    }

    async fn release_failed_route(&self, route: &Self, error: &mut TransportError) {
        if error.failed_route()
            && let Some(machine) = route.session.entry()
            && let Some(held) = self.routes.to(machine.as_str()).map(|held| held.held)
        {
            held.lock()
                .await
                .take_if(|client| client.session.shares_channel(&route.session));
        }
    }

    /// What the first dial confirmed about the entry's Cluster; None when it expected none.
    /// A redial checks the Cluster again but leaves this as the first dial found it.
    #[must_use]
    pub fn cluster(&self) -> Option<&ClusterCheck> {
        self.session.cluster.as_ref().map(|cluster| &cluster.check)
    }

    /// What every Server this client dials must show about its Cluster.
    #[must_use]
    pub fn cluster_demand(&self) -> Option<ClusterDemand> {
        self.session.cluster.as_ref().map(|cluster| cluster.demand)
    }

    #[must_use]
    pub fn entry_sealing(&self) -> Option<ployz_core::Sealing> {
        self.entry_sealing
    }

    pub fn confirmed_sealing(&mut self, sealing: Option<ployz_core::Sealing>) {
        self.entry_sealing = sealing;
    }

    /// Record the Cluster the dial expected and what it confirmed about it.
    pub fn expect_cluster(&mut self, cluster: ExpectedCluster) {
        self.session.cluster = Some(Box::new(cluster));
    }

    /// What the dial confirmed about the Cluster, for the connection walk to complete.
    pub fn cluster_check_mut(&mut self) -> Option<&mut ClusterCheck> {
        self.session
            .cluster
            .as_deref_mut()
            .map(|cluster| &mut cluster.check)
    }

    /// Whether the confirmed entry holds `expect`'s Sealing Key. Inspect is a read every
    /// supported daemon answers; one that predates the field reports no key. Like the
    /// confirmation, one try within [`CONNECT_CONFIRM_TIMEOUT`], else
    /// [`ConnectError::EntryNotReady`].
    pub async fn check_cluster(
        &mut self,
        expect: &ClusterExpectation,
        confirmed: Option<ployz_core::Sealing>,
    ) -> Result<ClusterCheck, ConnectError> {
        // A confirmation that carried the held key answers without Inspect.
        let (sealing, machine_id, predates) =
            if let (Some(held @ ployz_core::Sealing::Held { .. }), Some(id)) =
                (confirmed, self.session.entry())
            {
                (Some(held), id, None)
            } else {
                let inspect = async {
                    let payload = op::Inspect::into_request(ployz_core::InspectRequest::default())
                        .encode()?;
                    self.session.call_once::<op::Inspect>(payload).await
                };
                let details = tokio::time::timeout(CONNECT_CONFIRM_TIMEOUT, inspect)
                    .await
                    .map_err(|_| ConnectError::EntryNotReady)??;
                let predates = predates_sealing(&details);
                (
                    details.sealing,
                    self.session.entry().unwrap_or(details.id),
                    predates,
                )
            };
        expect.check(machine_id, sealing, predates)
    }

    /// The Sealing Key the entry reports in `confirmed`, once it opened a nonce sealed to that
    /// key for this connection: see [`ClusterDemand::Proves`]. One try, like the confirmation.
    ///
    /// # Errors
    /// [`ConnectError::ClusterUnproven`] for any answer but the nonce, and the transport's
    /// error when none came back.
    async fn prove_cluster(
        &self,
        pinned: Option<ployz_core::SealingPublicKey>,
        confirmed: Option<ployz_core::Sealing>,
    ) -> Result<ployz_core::SealingPublicKey, ConnectError> {
        let machine_id = self.session.entry().ok_or(ConnectError::EntryNotReady)?;
        let unproven = |why| ConnectError::ClusterUnproven { machine_id, why };
        let Transport::Management(capability) = self.connection().transport() else {
            return Err(unproven(Unproven::Transport));
        };
        let key = confirmed
            .and_then(ployz_core::Sealing::held_key)
            .ok_or(unproven(Unproven::NoKey))?;
        if pinned.is_some_and(|pinned| pinned != key) {
            return Err(unproven(Unproven::OtherKey));
        }
        let client = iroh::SecretKey::from_bytes(capability.client_secret()).public();
        let nonce = ployz_core::ProofNonce::random();
        let proof = ployz_core::ClusterProof::seal(
            &key,
            &ployz_core::ClientKey::from_bytes(*client.as_bytes()),
            &nonce,
        )
        .map_err(|_| unproven(Unproven::Unopened))?;
        let payload =
            op::ProveCluster::into_request(ployz_core::ProveClusterRequest { proof }).encode()?;
        let answer = apply_timeout(
            Some(CONNECT_CONFIRM_TIMEOUT),
            self.session.call_once::<op::ProveCluster>(payload),
        )
        .await;
        match answer {
            Ok(proven) if proven.nonce == nonce => Ok(key),
            Ok(_) => Err(unproven(Unproven::Unopened)),
            Err(error) if error.unreached() || error.unreplied() || error.timed_out() => Err(error),
            Err(error) if error.code() == RpcErrorCode::Unsupported => {
                Err(unproven(Unproven::TooOld))
            }
            Err(_) => Err(unproven(Unproven::Unopened)),
        }
    }

    #[must_use]
    pub fn connection(&self) -> &Connection {
        self.session.connection()
    }

    #[must_use]
    pub fn connection_source(&self) -> &ConnectionSource {
        self.session.source()
    }

    /// The entry Machine this client reaches, as the daemon on its current channel
    /// described itself when confirmed. None when it didn't.
    #[must_use]
    pub fn entry_machine(&self) -> Option<MachineId> {
        self.session.entry()
    }

    /// The Server this client enters, as people read it: its connection's name, else its
    /// Machine ID.
    #[must_use]
    pub fn server(&self) -> Option<String> {
        self.session
            .connection()
            .server()
            .or_else(|| self.session.entry().map(|machine| machine.to_string()))
    }

    /// Every call from now on joins a Deploy run's trace: see [`Session::trace`].
    pub fn trace(&mut self, root: String) {
        self.session.trace(root);
    }

    /// The transition a Deploy's shared client makes: see [`Session::redial_shared`].
    ///
    /// # Errors
    ///
    /// Returns a transport or codec error, or [`ConnectError::EntryNotReady`], when the
    /// entry doesn't answer on the new channel.
    pub async fn redial_shared(&self) -> Result<(), ConnectError> {
        self.session.redial_shared().await
    }

    /// What ends this client, for a stream it opened to check as it reads.
    #[must_use]
    pub fn refusal(&self) -> Refusal {
        self.session.refusal()
    }

    /// One-shot check that this channel reaches a daemon, as [`Session::confirm_entry`].
    ///
    /// # Errors
    ///
    /// Returns a transport or codec error, or [`ConnectError::EntryNotReady`]
    /// when the daemon does not answer within [`CONNECT_CONFIRM_TIMEOUT`], and as
    /// [`Self::to_sign_for`] for the key it names.
    pub async fn confirm_entry(&mut self) -> Result<Option<ployz_core::Sealing>, ConnectError> {
        let sealing = self.session.confirm_entry().await?;
        if let Some(key) = sealing.and_then(ployz_core::Sealing::held_key) {
            self.to_sign_for(key)?;
        }
        Ok(sealing)
    }

    /// `claimed`, the Cluster key an answer named, for a statement to name. A Server proves
    /// one key at the dial and could name another after it, so once it proved one, only that
    /// one is signed for.
    ///
    /// # Errors
    /// [`ConnectError::ClusterUnproven`] when the dial proved another key.
    pub fn to_sign_for(
        &self,
        claimed: ployz_core::SealingPublicKey,
    ) -> Result<ployz_core::SealingPublicKey, ConnectError> {
        match (self.cluster_demand(), self.session.entry()) {
            (Some(ClusterDemand::Proves(Some(proven))), Some(machine_id)) if proven != claimed => {
                Err(ConnectError::ClusterUnproven {
                    machine_id,
                    why: Unproven::NamedAnother,
                })
            }
            _ => Ok(claimed),
        }
    }

    /// Whether the Machine at `target`, the entry when there is none, promises `capability` in
    /// the contract it describes. A caller words what a Machine that doesn't means to it.
    ///
    /// # Errors
    ///
    /// Returns the transport or remote error the describe met.
    pub async fn supports(
        &self,
        target: Option<&MachineTarget>,
        capability: &str,
    ) -> Result<bool, ConnectError> {
        Ok(self
            .call_shared::<op::DescribeContract>(
                DescribeContractRequest {},
                Call::once()
                    .toward(target)
                    .within(Deadline::Target(target_read_timeout())),
            )
            .await?
            .supports(capability))
    }

    /// The id of the Machine this client enters by.
    ///
    /// # Errors
    ///
    /// Returns a transport or remote error when the entry does not describe itself.
    pub async fn entry_id(&self) -> Result<MachineId, ConnectError> {
        self.session.entry_id().await
    }

    /// Open the stream `Op` names on `target`'s own connection, as [`Self::send`] does for
    /// a unary call. `input` is the one request of a server stream, or the whole feed of a
    /// client stream. A client stream stops reading its feed once this client ends.
    ///
    /// # Errors
    ///
    /// Returns the transport error the open met, naming `target` when the Server refused it.
    pub async fn open_stream<Op: StreamRpc>(
        &self,
        target: Option<&MachineTarget>,
        input: impl tokio_stream::Stream<Item = OpaquePayload> + Send + 'static,
    ) -> Result<Streaming<OpaquePayload>, TransportError> {
        let routed = self
            .routed(target)
            .await
            .map_err(TransportError::client_ended)?;
        let input: std::pin::Pin<Box<dyn tokio_stream::Stream<Item = OpaquePayload> + Send>> =
            if Op::CLIENT_STREAM {
                Box::pin(self.session.until_ended(input))
            } else {
                Box::pin(input)
            };
        let mut opened = routed
            .as_ref()
            .unwrap_or(self)
            .session
            .open(Op::PATH, Op::GZIP, tonic::Request::new(input))
            .await;
        if let (Some(route), Err(error)) = (&routed, &mut opened) {
            self.release_failed_route(route, error).await;
        }
        match target {
            Some(target) => opened.map_err(|error| error.name_refusal(Op::PATH, target)),
            None => opened,
        }
    }

    pub async fn runtime_changes(
        &self,
        request: RuntimeChangesRequest,
        target: Option<&MachineTarget>,
    ) -> Result<Streaming<OpaquePayload>, RpcError> {
        let payload = op::RuntimeChanges::into_request(request)
            .encode()
            .map_err(|error| RpcError::from(ConnectError::from(error)))?;
        self.open_stream::<op::RuntimeChanges>(target, tokio_stream::once(payload))
            .await
            .map_err(|error| error.to_rpc_error())
    }

    /// The Cluster as the entry's runtime rows show it once their snapshot is ready.
    ///
    /// # Errors
    ///
    /// Returns when the stream cannot be opened, ends before its snapshot is ready, or
    /// breaks its own order. An entry without `ployz.runtime.changes.v1` is `unsupported`,
    /// naming the capability and that the Server needs an upgrade.
    pub async fn runtime_rows(&self) -> Result<ployz_core::RuntimeView, RpcError> {
        self.runtime_view(
            RuntimeChangesRequest {
                compact_machines: true,
            },
            None,
        )
        .await
    }

    pub async fn runtime_view(
        &self,
        request: RuntimeChangesRequest,
        target: Option<&MachineTarget>,
    ) -> Result<ployz_core::RuntimeView, RpcError> {
        let mut stream = self
            .runtime_changes(request, target)
            .await
            .map_err(|error| {
                if error.code != RpcErrorCode::Unsupported {
                    return error;
                }
                let server = self.server().map_or_else(
                    || "Your Server".to_owned(),
                    |server| format!("Server {server}"),
                );
                RpcError::new(
                    RpcErrorCode::Unsupported,
                    format!(
                        "{server} needs an upgrade: it doesn't serve {RUNTIME_CHANGES_CAPABILITY}."
                    ),
                )
                .with_details(serde_json::json!({
                    "capability": RUNTIME_CHANGES_CAPABILITY,
                    "target": self.entry_machine(),
                }))
                .with_causes(std::iter::once(error.message).chain(error.cause).collect())
            })?;
        let mut rows = ployz_core::RuntimeRows::new();
        while !rows.ready() {
            let Some(payload) = stream
                .message()
                .await
                .map_err(|status| TransportError::from_stream_status(status).to_rpc_error())?
            else {
                return Err(RpcError::unavailable(
                    "Runtime changes ended before their snapshot was ready",
                ));
            };
            let change = payload
                .decode_json::<ployz_core::RuntimeChange>()
                .map_err(|error| error_chain::rpc_error(RpcErrorCode::Internal, &error))?;
            rows.apply(change)
                .map_err(|error| error_chain::rpc_error(RpcErrorCode::Internal, &error))?;
        }
        Ok(rows.view().clone())
    }

    /// [`Self::send_path`] for an RPC of the catalog.
    async fn send<T: Rpc>(
        &self,
        payload: OpaquePayload,
        target: Option<&MachineTarget>,
    ) -> Result<T::Response, ConnectError> {
        self.send_path(T::PATH, payload, target)
            .await?
            .decode::<T>()
            .map_err(ConnectError::Codec)
    }

    /// The one attempt every unary call makes, on `target`'s own connection, answered by
    /// the daemon's own error when it sent one.
    async fn send_path(
        &self,
        path: &'static str,
        payload: OpaquePayload,
        target: Option<&MachineTarget>,
    ) -> Result<ployz_core::RpcResponse, ConnectError> {
        let routed = self.routed(target).await?;
        let answered = routed
            .as_ref()
            .unwrap_or(self)
            .session
            .answered_once(path, payload, target);
        let Some(route) = &routed else {
            return answered.await;
        };
        // Only the error crosses the release, never the far larger response.
        let mut error = match answered.await {
            Err(ConnectError::Rpc(error)) => error,
            response => return response,
        };
        self.release_failed_route(route, &mut error).await;
        Err(ConnectError::Rpc(error))
    }

    /// List Docker Volumes on each Machine that invites an RPC.
    ///
    /// Down, Unknown, and Unrecognized are omitted. Up and Suspect are read
    /// independently with bounded transient retries.
    /// Keep each probed target's success or typed failure.
    pub async fn list_volumes(
        &self,
        machines: &[MachineObservation],
    ) -> PartialResult<VolumeInventory, RpcError> {
        fan_out(machines, |machine| {
            let client = self.clone();
            async move {
                list_volumes_on_machine(client, machine.machine.id)
                    .await
                    .map(Some)
            }
        })
        .await
    }

    /// Inspect storage on each Machine that invites an RPC.
    pub async fn inspect_storage(
        &self,
        machines: &[MachineObservation],
    ) -> PartialResult<StorageCapacity, RpcError> {
        fan_out(machines, |machine| {
            let mut client = self.clone();
            async move {
                client
                    .call::<op::InspectStorage>(
                        InspectStorageRequest {},
                        Call::target_read(&MachineTarget::from(&machine.machine.id)),
                    )
                    .await
                    .map(Some)
                    .map_err(rpc_error)
            }
        })
        .await
    }

    /// Destroy named Docker Volumes. The list is the confirmation.
    ///
    /// Each volume is identified by Machine plus name. Fan-out is a Partial
    /// Result: each requested identity carries removal, failure, or omission
    /// evidence. Machines that do not invite RPC are omitted. Forced removal is off
    /// unless `force` is set.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] when listing Machines fails.
    pub async fn remove_volumes(
        &mut self,
        request: RemoveVolumesRequest,
    ) -> Result<Vec<VolumeRemoval>, RpcError> {
        let machines = self.machines_uncapped().await.map_err(RpcError::from)?;
        Ok(remove_volumes_on(self, &machines, request).await)
    }

    /// Live Observation of Data Loss that removing `machine` would cause: each Docker
    /// Volume on it that no other Machine holds a copy of. A Machine that doesn't answer
    /// may hold one, so its silence never takes a Volume off the list.
    ///
    /// This is not a complete Cluster view. Mutates nothing: it is safe to
    /// call when the operator then cancels.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] when the Machine is not visible or is
    /// ambiguous, or when the Machine did not respond so Data Loss cannot be
    /// listed.
    pub async fn data_loss_if_machine_removed(
        &mut self,
        machine: &MachineTarget,
    ) -> Result<ObservedDataLoss, RpcError> {
        let machines = self.machines().await.map_err(RpcError::from)?;
        let observation = visible_machine(machine, &machines)?;
        let on_machine = data_loss_on_machine(self, observation).await?;
        let others: Vec<MachineObservation> = machines
            .iter()
            .filter(|other| other.machine.id != observation.machine.id)
            .cloned()
            .collect();
        let elsewhere: BTreeSet<String> = self
            .inspect_storage(&others)
            .await
            .successes
            .iter()
            .flat_map(|success| success.value.roles().map(|(name, _)| name.to_string()))
            .collect();
        Ok(ObservedDataLoss {
            data_loss: on_machine
                .data_loss
                .into_iter()
                .filter(|loss| !elsewhere.contains(loss.name()))
                .collect(),
        })
    }

    /// Remove Cluster membership for `machine`: its row goes, and every Member refuses its
    /// key from then on. Nothing reaches the Machine itself. Over an Operator connection
    /// the entry forgets only with `approval`, a person's approval of removing `machine`.
    ///
    /// Refused before membership mutation when this is the last Machine and any
    /// Management Client holds a key: Cloud lets go of its last Machine by forgetting the
    /// Cluster. Also refused while the Machine replies with an error; a Machine that sends
    /// no reply goes.
    ///
    /// Sending it again is the retry: every guard runs again while the Machine is listed,
    /// and a Machine ID the list no longer holds was already forgotten.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] when the Machine is not visible, when
    /// it is the last Machine and a Management Client holds a key or its holders
    /// can't be read, when it replies with an error, or when shared-row removal fails.
    pub async fn remove_machine_membership(
        &mut self,
        machine: &MachineTarget,
        approval: Option<Signed<RemovalApproval>>,
    ) -> Result<(), RpcError> {
        self.remove_membership(machine, DeadConfirmed::Yes, approval)
            .await
    }

    /// As [`Self::remove_machine_membership`], but a Server confirmed while it answered
    /// that stops answering before it goes is refused: dead was never typed for it.
    pub async fn remove_membership(
        &mut self,
        machine: &MachineTarget,
        dead: DeadConfirmed,
        approval: Option<Signed<RemovalApproval>>,
    ) -> Result<(), RpcError> {
        let machines = self.machines().await.map_err(RpcError::from)?;
        let Some(observation) = listed_unless_forgotten(machine, &machines)? else {
            return Ok(());
        };
        let selected = observation.machine.id;
        if refuse_last_managed(self, &machines, selected).await? == CloudHold::Last {
            return Err(cloud_holds_last(selected));
        }
        match (self.reply(observation).await?, dead) {
            (Reply::Dead, DeadConfirmed::No) => Err(stopped_answering(&observation.machine)),
            (Reply::Gone(_), _) => Ok(()),
            (Reply::Dead, DeadConfirmed::Yes) | (Reply::Answered, _) => {
                forget(self, selected, approval).await
            }
        }
    }

    /// Whether `machine` answers a read: a forget of one that doesn't needs dead typed.
    pub async fn reply(&self, machine: &MachineObservation) -> Result<Reply, RpcError> {
        if !machine.invites_rpc() {
            return Ok(Reply::Dead);
        }
        let mut client = self.clone();
        match client
            .call::<op::InspectStorage>(
                InspectStorageRequest {},
                Call::target_read(&MachineTarget::from(&machine.machine.id)),
            )
            .await
        {
            Ok(_) => Ok(Reply::Answered),
            Err(error) if error.target_unanswered() => Ok(Reply::Dead),
            Err(error) => {
                let error = rpc_error(error);
                let unlisted = error.server_unlisted(&machine.machine.id);
                // Often only the entry was busy, as when several forgets share it.
                let unchecked = RpcError::unavailable(format!(
                    "Couldn't check whether Server {} answers. No changes made. Run the \
                     command again, one Server at a time if you're removing several.",
                    machine.machine.name
                ))
                .with_causes(std::iter::once(error.message).chain(error.cause).collect());
                if unlisted {
                    Ok(Reply::Gone(unchecked))
                } else {
                    Err(unchecked)
                }
            }
        }
    }

    /// List images on each target Machine with independent bounded retries.
    pub async fn list_images(
        &self,
        reference: Option<String>,
        targets: &[Machine],
    ) -> PartialResult<MachineImagesObservation, RpcError> {
        fan_out(targets, |machine| {
            let mut client = self.clone();
            let reference = reference.clone();
            async move {
                let images = client
                    .call::<op::ListImages>(
                        ListImagesRequest {
                            reference,
                            last_tagged: false,
                        },
                        Call::read()
                            .to(&MachineTarget::from(&machine.id))
                            .while_answering(),
                    )
                    .await
                    .map_err(rpc_error)?;
                Ok(Some(MachineImagesObservation {
                    machine_name: machine.name.clone(),
                    images,
                }))
            }
        })
        .await
    }

    /// Open a tunnel to `address` on `machine`'s own connection, as a targeted call goes:
    /// the entry's only when `machine` is the entry, else the held route to that exact ID.
    /// No other Server's connection or scope stands in for it.
    pub async fn dial_proxy(
        &self,
        machine: &MachineId,
        network: &str,
        address: &str,
    ) -> Result<BoxProxyStream, ConnectError> {
        let routed = self.routed(Some(&MachineTarget::from(machine))).await?;
        let client = routed.as_ref().unwrap_or(self);
        let stream = client
            .session
            .connector()
            .dial_proxy(client.session.connection(), network, address)
            .await;
        client.session.ended()?;
        self.session.ended()?;
        stream
    }

    /// Membership Observation of Machines visible from this entry Machine.
    ///
    /// # Errors
    ///
    /// Returns a connection or remote RPC error from `ListMachines`. The whole
    /// call, including unary retries, is capped at 10 seconds and surfaces as
    /// deadline exceeded when that cap elapses.
    pub async fn machines(&mut self) -> Result<Vec<MachineObservation>, ConnectError> {
        self.capped_list(ListMachinesRequest::OMITTED)
            .await
            .map(|list| list.machines)
    }

    /// The entry Machine's listing of the Cluster narrowed to `projection`.
    pub async fn machine_list(
        &mut self,
        projection: ListedProjection,
    ) -> Result<ployz_core::MachineList, ConnectError> {
        self.capped_list(ListMachinesRequest::projected(projection))
            .await
    }

    async fn capped_list(
        &mut self,
        request: ListMachinesRequest,
    ) -> Result<ployz_core::MachineList, ConnectError> {
        let listed = self.call::<op::ListMachines>(request, Call::read());
        match tokio::time::timeout(TARGET_RPC_TIMEOUT, listed).await {
            Ok(result) => result,
            Err(_) => Err(tonic::Status::deadline_exceeded("target Machine RPC timed out").into()),
        }
    }

    pub async fn machines_uncapped(&mut self) -> Result<Vec<MachineObservation>, ConnectError> {
        self.machine_list_uncapped(ListMachinesRequest::OMITTED)
            .await
            .map(|list| list.machines)
    }

    pub async fn machine_list_uncapped(
        &mut self,
        request: ListMachinesRequest,
    ) -> Result<ployz_core::MachineList, ConnectError> {
        self.call::<op::ListMachines>(request, Call::read()).await
    }

    pub async fn down_with_full_disk(
        &self,
        machines: &[MachineObservation],
    ) -> std::collections::BTreeSet<MachineId> {
        let probes = machines
            .iter()
            .filter(|observed| observed.membership == ployz_core::MembershipObservation::Down)
            .map(|observed| async move {
                let target = MachineTarget::from(&observed.machine.id);
                let asked = self.call_shared::<op::Inspect>(
                    InspectRequest::default(),
                    Call::once()
                        .to(&target)
                        .within(Deadline::Target(DIAGNOSIS_WAIT)),
                );
                let Err(error) = asked.await else {
                    return None;
                };
                (rpc_error(error).disk_full()).map(|_| observed.machine.id)
            });
        join_all(probes).await.into_iter().flatten().collect()
    }

    pub async fn observe_machine_storage(
        &self,
        machines: impl IntoIterator<Item = &mut MachineObservation>,
    ) {
        let reads = machines
            .into_iter()
            .filter(|machine| machine.invites_rpc())
            .map(|machine| async move {
                if let Some(storage) =
                    observe_machine_storage(self.clone(), machine.machine.id).await
                {
                    machine.storage = Some(storage);
                }
            });
        join_all(reads).await;
    }

    /// List Containers on every visible Machine and derive the observed Services.
    ///
    /// `environment` chooses whether observations carry real environment values
    /// or redacted ones.
    ///
    /// # Errors
    /// Returns an error when Machines cannot be listed or a listing task fails.
    pub async fn live_services(
        &mut self,
        environment: EnvironmentValues,
    ) -> Result<LiveServices<RpcError>, ConnectError> {
        let machines = self.machines().await?;
        self.live_services_from(&machines, environment).await
    }

    pub async fn live_services_from(
        &self,
        machines: &[MachineObservation],
        environment: EnvironmentValues,
    ) -> Result<LiveServices<RpcError>, ConnectError> {
        self.live_services_until(machines, environment, target_read_timeout(), |_| false)
            .await
    }

    /// [`Self::live_services_from`] for a command that only shows what runs, waiting
    /// [`observe_read_timeout`] on each Machine.
    pub async fn observe_services(
        &self,
        machines: &[MachineObservation],
    ) -> Result<LiveServices<RpcError>, ConnectError> {
        self.live_services_until(
            machines,
            EnvironmentValues::Redacted,
            observe_read_timeout(),
            |_| false,
        )
        .await
    }

    /// [`Self::live_services_from`], waiting `budget` on each Machine and returning early
    /// once `found` holds for the answers so far. An early result leaves out the Machines
    /// yet to answer, as neither a failure nor an omission, so only what `found` checked
    /// is complete.
    pub async fn live_services_until(
        &self,
        machines: &[MachineObservation],
        environment: EnvironmentValues,
        budget: Duration,
        found: impl Fn(&LiveServices<RpcError>) -> bool,
    ) -> Result<LiveServices<RpcError>, ConnectError> {
        let mut live = derive_live_services(PartialResult {
            successes: Vec::new(),
            failures: Vec::new(),
            omissions: Vec::new(),
        });
        let mut tasks = JoinSet::new();
        for machine in machines {
            if machine.invites_rpc() {
                tasks.spawn(list_on_machine(
                    self.clone(),
                    machine.machine.id,
                    environment,
                    budget,
                ));
            } else {
                live.containers.omissions.push(machine.machine.id);
            }
        }
        // TODO: retain target failures and omissions beside successful container
        // observations; an entry-relative answer remains partial evidence.
        while let Some(joined) = tasks.join_next().await {
            match joined {
                Ok(Ok(success)) => live.containers.successes.push(success),
                Ok(Err(failure)) => live.containers.failures.push(failure),
                Err(error) => return Err(error.into()),
            }
            if found(&live) {
                return Ok(live);
            }
        }
        Ok(live)
    }

    /// Bring `machine`'s Ingress Proxy, its holder and Caddy, to its daemon's pinned
    /// wiring for `request`'s Doors. The daemon may pull both images first, so no client
    /// deadline applies, as for a Deploy's create. A daemon from before the route
    /// answers Unsupported, naming `machine`.
    ///
    /// # Errors
    ///
    /// Returns the daemon's refusal, or the transport failure naming `machine`. A Docker
    /// stage that failed after an earlier one completed answers in the result's `failure`.
    pub async fn set_ingress_doors(
        &self,
        machine: &MachineId,
        request: SetIngressDoorsRequest,
    ) -> Result<IngressDoorsSet, RpcError> {
        self.call_shared::<op::SetIngressDoors>(
            request,
            Call::once().to(&MachineTarget::from(machine)),
        )
        .await
        .map_err(|error| answered_by(machine, error))
    }

    /// Turn Private Access on or off on `machine`: place the Tailscale router with the
    /// sealed auth key, or remove it. The router's start is awaited, with no deadline
    /// beyond the daemon's own settle window. A daemon from before the route answers
    /// Unsupported, naming `machine`.
    ///
    /// # Errors
    ///
    /// Returns the daemon's refusal, or the transport failure naming `machine`. A router
    /// that was placed and did not serve answers in the result's `failure`.
    pub async fn set_private_access(
        &self,
        machine: &MachineId,
        request: SetPrivateAccessRequest,
    ) -> Result<PrivateAccessSet, RpcError> {
        self.call_shared::<op::SetPrivateAccess>(
            request,
            Call::once().to(&MachineTarget::from(machine)),
        )
        .await
        .map_err(|error| answered_by(machine, error))
    }

    /// Converge one Container on `machine_id` to `want` on route `R`: ensure.v1, or the
    /// pinned route, which runs exactly the image ID its Container names and which a daemon
    /// from before it refuses by name. `carry` says what the request carries beside `want`.
    pub async fn ensure<R>(
        &self,
        machine_id: &MachineId,
        want: ContainerWant,
        carry: impl AsyncFnOnce(&ContainerWant) -> Carried,
    ) -> Result<ployz_core::EnsuredContainer, RpcError>
    where
        R: ployz_core::Rpc<
                Request = EnsureContainerRequest,
                Response = ployz_core::EnsuredContainer,
            >,
    {
        // Boxed so a Deploy's nested ensure futures fit a test thread's stack.
        let request = Box::pin(self.ensure_request(want, carry)).await?;
        let payload = R::into_request(request)
            .encode()
            .map_err(|error| rpc_error(ConnectError::Codec(error)))?;
        self.send::<R>(payload, Some(&MachineTarget::from(machine_id)))
            .await
            .map_err(|error| answered_by(machine_id, error))
    }

    pub async fn check_container(
        &self,
        machine_id: &MachineId,
        want: ContainerWant,
        carry: impl AsyncFnOnce(&ContainerWant) -> Carried,
    ) -> Result<(), RpcError> {
        let request = Box::pin(self.ensure_request(want, carry)).await?;
        self.call_shared::<op::CheckContainer>(
            request,
            Call::once()
                .to(&MachineTarget::from(machine_id))
                .without_limit(NoLimit::ServerAsksItsPeers),
        )
        .await
        .map(drop)
        .map_err(|error| answered_by(machine_id, error))
    }

    pub async fn ensure_request(
        &self,
        mut want: ContainerWant,
        carry: impl AsyncFnOnce(&ContainerWant) -> Carried,
    ) -> Result<EnsureContainerRequest, RpcError> {
        let carried = carry(&want).await;
        let rule = carried.rule.map(|kept| {
            // A registry rule's Server pulls the image itself, with the login of what's
            // applied.
            if let (
                Some(login),
                ContainerWant::Running {
                    container: ployz_core::RunTarget::New(new),
                    ..
                },
            ) = (kept.login, &mut want)
            {
                new.registry_login = Some(login);
            }
            kept.proof
        });
        if let ContainerWant::Running {
            container: ployz_core::RunTarget::New(new),
            ..
        } = &mut want
        {
            new.source_built = carried.source_built;
        }
        Ok(EnsureContainerRequest {
            deploy_lease: carried.deploy_lease,
            want,
            rule,
            versions: carried.versions,
        })
    }
}

/// A call this client's own deadline shows went unanswered names the
/// Machine in the deepest line, which is the one progress shows. Every other error
/// keeps its own words.
#[must_use]
pub fn answered_by(machine_id: &MachineId, error: ConnectError) -> RpcError {
    if !error.target_unanswered() {
        // Only a failure a retry may fix is marked unreached here: a refused key or another
        // lasting failure is what the user acts on, so it keeps its own words. A refused
        // entry comes marked by `rpc_error`, and keeps its words too.
        let (lost, unreached) = (
            error.unreplied(),
            error.unreached() && error.retry() != ployz_core::Retry::Never,
        );
        let error = rpc_error(error);
        return if lost {
            error.reply_lost_from(machine_id)
        } else if unreached {
            error.unreached()
        } else {
            error
        };
    }
    // Named in the details too, as a lost reply is, so a refusal after it can still say
    // which Machine may have done the call.
    let stalled = error.stalled();
    let mut silent = match stalled {
        Some(stalled) => {
            let error = rpc_error(error);
            RpcError::unanswered_target(
                error.code,
                format!("Machine {machine_id} {}", stalled.words()),
            )
            .with_causes(error.cause)
            .stalled_call(stalled.0)
        }
        None => unanswered_by(machine_id, rpc_error(error)).timed_out_call(),
    };
    if let serde_json::Value::Object(details) = &mut silent.details {
        details.insert("machine_id".into(), machine_id.to_string().into());
    }
    silent
}

/// `error`, from a call `machine` left unanswered, naming it in the deepest line.
pub fn unanswered_by(machine: impl std::fmt::Display, error: RpcError) -> RpcError {
    let transport = std::iter::once(error.message)
        .chain(error.cause)
        .collect::<Vec<_>>()
        .join(": ");
    RpcError::unanswered_target(
        error.code,
        format!("Machine {machine} did not answer: {transport}"),
    )
}

fn status_error(status: tonic::Status, path: &str, target: Option<&MachineTarget>) -> ConnectError {
    if path == op::DescribeContract::PATH
        && status.code() == tonic::Code::Unimplemented
        && status.message().is_empty()
        && status.details().is_empty()
    {
        return tonic::Status::unimplemented(
            "This Server does not serve this Ployz release line's Machine RPC. Use a CLI from the Server's release line.",
        )
        .into();
    }
    let error = TransportError::from(status);
    ConnectError::Rpc(match target {
        Some(target) => error.name_refusal(path, target),
        None => error,
    })
}

impl Client {
    pub async fn remove_volume_on(
        &self,
        volume: &ObservedVolume,
        force: bool,
        deploy_lease: Option<ployz_core::DeployLease>,
    ) -> Result<ployz_core::VolumeRemoved, RpcError> {
        let ObservedVolume { id, incarnation } = volume;
        let target = MachineTarget::from(&id.machine_id);
        let VolumeMatch::Exact(incarnation) = incarnation else {
            if self
                .supports(Some(&target), REMOVE_VOLUME_EXACT_CAPABILITY)
                .await
                .map_err(rpc_error)?
            {
                return Err(RpcError::conflict(format!(
                    "{}: kept its data: Ployz couldn't tell which Volume has this name on its \
                     Server, so it can't check this is the one you confirmed.",
                    id.name
                )));
            }
            return self
                .call_shared::<op::RemoveVolume>(
                    RemoveVolumeRequest {
                        name: id.name.clone(),
                        force,
                        deploy_lease,
                        approval: None,
                    },
                    Call::once().to(&target),
                )
                .await
                .map_err(rpc_error);
        };
        self.call_shared::<op::RemoveVolumeExact>(
            ployz_core::RemoveVolumeExactRequest {
                name: id.name.clone(),
                incarnation: incarnation.clone(),
                force,
                deploy_lease,
                approval: None,
            },
            Call::once().to(&target),
        )
        .await
        .map_err(rpc_error)
        .map_err(|error| {
            let reason = error
                .details
                .get("reason")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned);
            let kept = match (&error.code, reason.as_deref()) {
                (RpcErrorCode::Conflict, Some("volume_changed")) => {
                    "it was made again after this was checked."
                }
                (RpcErrorCode::Conflict, Some("volume_unreadable")) => {
                    "its Server couldn't tell which Volume has this name now."
                }
                (RpcErrorCode::Unsupported, _) => {
                    "its Server runs an older Ployz that can't check which Volume it deletes. \
                     Upgrade the Server, then run this again."
                }
                _ => return error,
            };
            let message = format!("{}: kept its data: {kept}", id.name);
            error.with_message(message)
        })
    }
}

async fn remove_volumes_on(
    client: &Client,
    machines: &[MachineObservation],
    request: RemoveVolumesRequest,
) -> Vec<VolumeRemoval> {
    let RemoveVolumesRequest { volumes, force } = request;
    join_all(volumes.into_iter().map(|id| async move {
        let outcome = if machines
            .iter()
            .any(|machine| machine.machine.id == id.machine_id && machine.invites_rpc())
        {
            match client
                .call_shared::<op::RemoveVolume>(
                    RemoveVolumeRequest {
                        name: id.name.clone(),
                        force,
                        deploy_lease: None,
                        approval: None,
                    },
                    Call::once().to(&MachineTarget::from(&id.machine_id)),
                )
                .await
                .map_err(rpc_error)
            {
                Ok(_)
                | Err(RpcError {
                    code: RpcErrorCode::NotFound,
                    ..
                }) => VolumeRemovalOutcome::Removed,
                Err(error) => VolumeRemovalOutcome::Failed { error },
            }
        } else {
            VolumeRemovalOutcome::Omitted
        };
        VolumeRemoval { id, outcome }
    }))
    .await
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeadConfirmed {
    Yes,
    No,
}

fn lock(missed: &routes::Missed) -> std::sync::MutexGuard<'_, Option<tokio::time::Instant>> {
    missed
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn stopped_answering(machine: &Machine) -> RpcError {
    RpcError::confirmation_required(format!(
            "Server {} stopped answering after its name was typed, so it needs dead typed. No changes made.",
            machine.name
        )).with_details(json!({
            "server": { "id": machine.id, "name": machine.name },
            "answered": false,
        }))
}

#[derive(Debug)]
pub enum Reply {
    Dead,
    Answered,
    /// The entry refused the read because it no longer lists the Server, as when Cloud's
    /// removal finished first. Only the entry that listed it proves it gone; from another
    /// entry, which may not have learned of a fresh join yet, it stays this refusal.
    Gone(RpcError),
}

/// Whether Cloud holds the last Machine. Cloud lets go of it by removing it itself:
/// Cloud forgets the Cluster and drops its keys.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CloudHold {
    None,
    Last,
}

/// The last Machine is Cloud's: anyone else removing it would leave Cloud paired
/// with a Cluster that no longer exists.
fn cloud_holds_last(machine: MachineId) -> RpcError {
    RpcError::conflict(format!(
        "Machine {machine} is the last Machine and Cloud manages it; only Cloud's removal \
             lets go of it too. No changes made."
    ))
}

/// Refuse removing the last Machine while a Management Client other than Cloud still
/// holds a key: that holder would be left managing a Cluster that no longer exists.
/// Cloud's own hold (`cloud`, the `cli-*` keys it provisions, and the `device-` keys its
/// founding arms) goes with the Machine when Cloud removes it, so it only shows in the
/// returned [`CloudHold`].
/// Holders that can't be read refuse too: they may be anyone's.
///
/// # Errors
/// Returns `conflict` naming the other holders, or `unavailable` when the last
/// Machine's holders can't be read.
pub async fn refuse_last_managed(
    client: &Client,
    machines: &[MachineObservation],
    selected: MachineId,
) -> Result<CloudHold, RpcError> {
    if machines.len() != 1 {
        return Ok(CloudHold::None);
    }
    let holders = client
        .call_shared::<op::Inspect>(
            InspectRequest::default(),
            Call::once()
                .to(&MachineTarget::from(&selected))
                .within(Deadline::Target(TARGET_RPC_TIMEOUT)),
        )
        .await
        .map_err(rpc_error)
        .map_err(|error| {
            RpcError::unavailable(error_chain::then_sentence(
                &format!(
                    "cannot read who manages Machine {selected}, the last Machine: {}",
                    error_chain::row(&error)
                ),
                "No changes made.",
            ))
        })?
        .management_clients;
    let cloud = holders
        .iter()
        .any(ployz_core::ManagementClientLabel::is_cloud);
    let names: Vec<String> = holders
        .iter()
        .filter(|label| {
            !cloud
                || !matches!(
                    label.kind(),
                    ployz_core::ManagementClientKind::Cloud
                        | ployz_core::ManagementClientKind::Cli
                        | ployz_core::ManagementClientKind::Device
                )
        })
        .map(|label| format!("`{label}`"))
        .collect();
    let who = match names.split_last() {
        None if cloud => return Ok(CloudHold::Last),
        None => return Ok(CloudHold::None),
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
    };
    Err(RpcError::conflict(format!(
        "this is the last Machine in the Cluster and it is still managed by {who}; \
             removing it would leave {who} managing a Cluster that no longer exists. \
             No changes made. Disconnect {who} from this Machine first."
    )))
}

/// Resolve a Machine Target without hiding Name Ambiguity in the visible observations.
///
/// # Errors
/// Returns NotFound or Ambiguous when the target does not resolve to one Machine.
pub fn visible_machine<'list>(
    machine: &MachineTarget,
    machines: &'list [MachineObservation],
) -> Result<&'list MachineObservation, RpcError> {
    let selected = match machine.resolve(machines.iter().map(|entry| &entry.machine)) {
        NameMatches::None => {
            return Err(RpcError::not_found(format!(
                "Server {} was not found",
                machine.as_str().escape_debug()
            )));
        }
        matches @ NameMatches::Ambiguous { .. } => {
            return Err(RpcError::ambiguous(format!(
                "Server name {} is ambiguous: {}",
                machine.as_str().escape_debug(),
                matches
                    .iter()
                    .map(|row| row.id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )));
        }
        NameMatches::One(row) => row.id,
    };
    Ok(machines
        .iter()
        .find(|entry| entry.machine.id == selected)
        .expect("resolved Machine came from this list"))
}

/// `machine`'s listed observation, or `None` when it is a Machine ID the list no longer
/// holds: an earlier removal already forgot it. A name that doesn't resolve stays NotFound.
///
/// # Errors
/// Returns NotFound or Ambiguous when the target does not resolve to one Machine.
fn listed_unless_forgotten<'list>(
    machine: &MachineTarget,
    machines: &'list [MachineObservation],
) -> Result<Option<&'list MachineObservation>, RpcError> {
    match visible_machine(machine, machines) {
        Ok(observation) => Ok(Some(observation)),
        Err(error)
            if error.code == RpcErrorCode::NotFound
                && MachineId::parse(machine.as_str()).is_ok() =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

/// A role setting a caller waits for this entry to observe.
#[derive(Clone, Copy, Debug)]
pub enum RoleSetting {
    ServicesOff,
    IngressOn,
    IngressOff,
}

impl RoleSetting {
    fn role(self) -> &'static str {
        match self {
            Self::ServicesOff => "services",
            Self::IngressOn | Self::IngressOff => "ingress",
        }
    }

    fn holds(self, machine: &Machine) -> bool {
        match self {
            Self::ServicesOff => !machine.accepts_services,
            Self::IngressOn => machine.accepts_ingress,
            Self::IngressOff => !machine.accepts_ingress,
        }
    }
}

/// Why [`wait_for_role`] gave up.
#[derive(Debug, thiserror::Error)]
pub enum RoleWaitError {
    #[error("this entry Server has not yet observed the new {} role", .0.role())]
    NotObserved(RoleSetting),
    #[error("this entry Server has not yet listed the change")]
    ChangeNotObserved,
    #[error("cancelled while waiting for the new role")]
    Cancelled,
    #[error(transparent)]
    Connect(#[from] ConnectError),
}

impl From<RoleWaitError> for RpcError {
    fn from(error: RoleWaitError) -> Self {
        match error {
            RoleWaitError::Connect(error) => Self::from(error),
            error @ (RoleWaitError::NotObserved(_)
            | RoleWaitError::ChangeNotObserved
            | RoleWaitError::Cancelled) => RpcError::unavailable(error.to_string()),
        }
    }
}

impl Coded for RoleWaitError {
    fn code(&self) -> RpcErrorCode {
        match self {
            Self::Connect(error) => error.code(),
            Self::NotObserved(_) | Self::ChangeNotObserved | Self::Cancelled => {
                RpcErrorCode::Unavailable
            }
        }
    }
}

/// Wait until this entry sees Machine `id` with `setting`, so what plans next plans from it.
///
/// # Errors
/// Fails when the entry hasn't observed it within 30 s plus one list call,
/// `cancellation` fires first, or listing Machines fails.
pub async fn wait_for_role(
    client: &mut Client,
    id: &MachineId,
    setting: RoleSetting,
    cancellation: &tokio_util::sync::CancellationToken,
) -> Result<(), RoleWaitError> {
    wait_until(
        client,
        id,
        |machine| setting.holds(machine),
        RoleWaitError::NotObserved(setting),
        cancellation,
    )
    .await
}

/// Whether this entry lists Machine `id` with `setting` now, in one list call.
///
/// # Errors
/// Fails when listing Machines fails.
pub async fn lists_role(
    client: &mut Client,
    id: &MachineId,
    setting: RoleSetting,
) -> Result<bool, RoleWaitError> {
    Ok(client
        .machines()
        .await?
        .iter()
        .any(|entry| entry.machine.id == *id && setting.holds(&entry.machine)))
}

/// The fields of a Machine update that a later plan reads: placement Labels and the roles.
#[derive(Clone, Debug, Default)]
pub struct PlannedChange {
    labels: Vec<MachineLabelKey>,
    accepts_builds: bool,
    accepts_services: bool,
    accepts_ingress: bool,
}

impl PlannedChange {
    #[must_use]
    pub fn of(update: &MachineUpdate) -> Self {
        Self {
            labels: update.label_changes.keys().cloned().collect(),
            accepts_builds: update.accepts_builds.is_some(),
            accepts_services: update.accepts_services.is_some(),
            accepts_ingress: update.accepts_ingress.is_some(),
        }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.labels.is_empty()
            && !self.accepts_builds
            && !self.accepts_services
            && !self.accepts_ingress
    }

    /// Whether `listed` carries every changed field as the target saved it.
    fn listed(&self, saved: &Machine, listed: &Machine) -> bool {
        self.labels
            .iter()
            .all(|key| saved.labels.get(key) == listed.labels.get(key))
            && (!self.accepts_builds || saved.accepts_builds == listed.accepts_builds)
            && (!self.accepts_services || saved.accepts_services == listed.accepts_services)
            && (!self.accepts_ingress || saved.accepts_ingress == listed.accepts_ingress)
    }
}

/// Wait until this entry lists `saved` with every field in `change`, in one poll.
///
/// # Errors
/// As [`wait_for_role`].
pub async fn wait_for_change(
    client: &mut Client,
    saved: &Machine,
    change: &PlannedChange,
    cancellation: &tokio_util::sync::CancellationToken,
) -> Result<(), RoleWaitError> {
    wait_until(
        client,
        &saved.id,
        |listed| change.listed(saved, listed),
        RoleWaitError::ChangeNotObserved,
        cancellation,
    )
    .await
}

async fn wait_until(
    client: &mut Client,
    id: &MachineId,
    holds: impl Fn(&Machine) -> bool,
    not_observed: RoleWaitError,
    cancellation: &tokio_util::sync::CancellationToken,
) -> Result<(), RoleWaitError> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let machines = tokio::select! {
            biased;
            () = cancellation.cancelled() => return Err(RoleWaitError::Cancelled),
            machines = client.machines() => machines?,
        };
        if machines
            .iter()
            .any(|entry| entry.machine.id == *id && holds(&entry.machine))
        {
            return Ok(());
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(not_observed);
        }
        tokio::select! {
            biased;
            () = cancellation.cancelled() => return Err(RoleWaitError::Cancelled),
            () = tokio::time::sleep(Duration::from_millis(250)) => {}
        }
    }
}

pub async fn evict_machine(
    client: &mut Client,
    observation: &MachineObservation,
    confirm_data_loss: &DataLossConfirmation,
    current: MachineId,
) -> Result<LocalMachineRemoved, RpcError> {
    let selected = observation.machine.id;
    data_loss_on_machine(client, observation)
        .await?
        .require(confirm_data_loss)
        .map_err(UnconfirmedDataLoss::into_rpc_error)?;
    depart(client, selected, current).await
}

/// A streaming RPC of the catalog, as [`Client::open_stream`] opens it.
pub trait StreamRpc {
    const PATH: &'static str;
    /// Whether the caller feeds many requests, not one.
    const CLIENT_STREAM: bool;
    /// Whether the frames come gzip-compressed.
    const GZIP: bool = false;
}

impl StreamRpc for op::Build {
    const PATH: &'static str = op::Build::PATH;
    const CLIENT_STREAM: bool = true;
}

impl StreamRpc for op::BuildSource {
    const PATH: &'static str = op::BuildSource::PATH;
    const CLIENT_STREAM: bool = true;
}

impl StreamRpc for op::Exec {
    const PATH: &'static str = op::Exec::PATH;
    const CLIENT_STREAM: bool = true;
}

impl StreamRpc for op::TailLogs {
    const PATH: &'static str = op::TailLogs::PATH;
    const CLIENT_STREAM: bool = false;
}

impl StreamRpc for op::RuntimeChanges {
    const PATH: &'static str = op::RuntimeChanges::PATH;
    const CLIENT_STREAM: bool = false;
    const GZIP: bool = true;
}

/// Leave on `machine`, then Forget its row through the entry unless it is the entry. Both
/// are idempotent. A Leave the entry can't route finds no row: Forget already ran, and
/// whether the reset did is unknown, so it departed [`Departed::AlreadyForgotten`]. A reset's
/// warning that its old Cluster may still list it is settled once that Forget succeeds.
async fn depart(
    client: &mut Client,
    machine: MachineId,
    current: MachineId,
) -> Result<LocalMachineRemoved, RpcError> {
    let mut departed = match client
        .call::<op::Leave>(
            LeaveRequest {},
            Call::converging().to(&MachineTarget::from(&machine)),
        )
        .await
    {
        Ok(Left::Left { reset_warning, .. }) => Departed::Reset {
            row_warning: reset_warning,
        },
        Ok(Left::Refused { error, .. }) => return Err(error),
        Err(error) if error.is_unreachable() => Departed::Unreachable {
            cause: error_chain::row(&error),
        },
        Err(error) => match RpcError::from(error) {
            gone if gone.code == RpcErrorCode::NotFound => Departed::AlreadyForgotten,
            error => return Err(error),
        },
    };
    if machine != current {
        forget(client, machine, None).await?;
        if let Departed::Reset { row_warning } = &mut departed {
            *row_warning = None;
        }
    }
    Ok(departed.into())
}

/// Delete `machine_id`'s shared row through the entry Machine.
pub async fn forget(
    client: &mut Client,
    machine_id: MachineId,
    approval: Option<Signed<RemovalApproval>>,
) -> Result<(), RpcError> {
    match client
        .call::<op::Forget>(
            ForgetRequest {
                machine_id,
                approval,
            },
            Call::converging(),
        )
        .await
        .map_err(RpcError::from)?
    {
        Forgotten::Forgotten => Ok(()),
        Forgotten::Refused { error, .. } => Err(error),
    }
}

async fn data_loss_on_machine(
    client: &Client,
    observation: &MachineObservation,
) -> Result<ObservedDataLoss, RpcError> {
    let selected = observation.machine.id;
    let name = &observation.machine.name;
    if !observation.invites_rpc() {
        return Err(server_did_not_respond(name));
    }
    let volumes = list_volumes_on_machine(client.clone(), selected)
        .await
        .map_err(|error| {
            let message = format!("Server {name}: {}", error_chain::row(&error));
            error.with_message(message)
        })?;
    Ok(ObservedDataLoss {
        data_loss: volumes_lost(volumes),
    })
}

/// The Docker Volumes a reset loses: every one listed or failing to list, but the
/// builder's cache, which is no one's data.
fn volumes_lost(inventory: VolumeInventory) -> Vec<DataLoss> {
    inventory
        .volumes
        .into_iter()
        .map(|volume| volume.id)
        .chain(inventory.failures.into_iter().map(|failure| failure.id))
        .filter(|id| !ployz_build::is_builder_cache(id.name.as_str()))
        .map(|id| DataLoss::DockerVolume { id: id.into() })
        .collect()
}

fn server_did_not_respond(name: &MachineName) -> RpcError {
    RpcError::unavailable(format!("Server {name} did not respond"))
}

async fn observe_machine_storage(
    client: Client,
    machine_id: MachineId,
) -> Option<MachineStorageObservation> {
    let target = MachineTarget::from(&machine_id);
    let call = Call::once()
        .to(&target)
        .within(Deadline::Target(observe_read_timeout()));
    let observation = async {
        let description = client
            .call_shared::<op::DescribeContract>(DescribeContractRequest {}, call)
            .await
            .ok()?;
        if !description.supports(MACHINE_STORAGE_OBSERVATION_CAPABILITY) {
            return None;
        }
        client
            .call_shared::<op::Inspect>(
                InspectRequest {
                    include_storage: true,
                    ..Default::default()
                },
                call,
            )
            .await
            .ok()?
            .storage
    };
    tokio::time::timeout(observe_read_timeout(), observation)
        .await
        .ok()
        .flatten()
}

async fn list_volumes_on_machine(
    mut client: Client,
    machine_id: MachineId,
) -> Result<VolumeInventory, RpcError> {
    client
        .call::<op::ListVolumes>(
            ListVolumesRequest::default(),
            Call::target_read(&MachineTarget::from(&machine_id)),
        )
        .await
        .map_err(rpc_error)
        .and_then(|inventory| validate_volume_inventory(machine_id, inventory))
}

pub fn validate_volume_inventory(
    machine_id: MachineId,
    inventory: VolumeInventory,
) -> Result<VolumeInventory, RpcError> {
    let mut names = BTreeSet::new();
    for id in inventory
        .volumes
        .iter()
        .map(|volume| &volume.id)
        .chain(inventory.failures.iter().map(|failure| &failure.id))
    {
        if id.machine_id != machine_id {
            return Err(RpcError::internal(format!(
                "targeted ListVolumes response from Machine {machine_id} contained Docker Volume '{}' for Machine {}",
                id.name, id.machine_id
            )));
        }
        if !names.insert(&id.name) {
            return Err(RpcError::internal(format!(
                "targeted ListVolumes response from Machine {machine_id} repeated Docker Volume '{}'",
                id.name
            )));
        }
    }
    Ok(inventory)
}

pub async fn list_on_machine(
    mut client: Client,
    machine_id: MachineId,
    environment: EnvironmentValues,
    budget: Duration,
) -> Result<MachineSuccess<Vec<ployz_core::ContainerObservation>>, MachineFailure<RpcError>> {
    client
        .call::<op::ListContainers>(
            ListContainersRequest {
                observed: None,
                environment,
                namespace: None,
            },
            Call::read()
                .to(&MachineTarget::from(&machine_id))
                .budget(budget),
        )
        .await
        .map(|list| MachineSuccess {
            machine_id,
            value: list.containers,
        })
        .map_err(|error| MachineFailure {
            machine_id,
            error: unanswered_kept(error),
        })
}

pub async fn list_namespace_on(
    mut client: Client,
    machine_id: MachineId,
    namespace: ployz_core::Namespace,
) -> Result<Vec<ployz_core::ContainerObservation>, RpcError> {
    let listed = client
        .call::<op::ListContainers>(
            ListContainersRequest {
                observed: None,
                environment: EnvironmentValues::Redacted,
                namespace: Some(namespace.clone()),
            },
            Call::target_read(&MachineTarget::from(&machine_id)),
        )
        .await
        .map_err(unanswered_kept)?;
    only_this_namespace_from(machine_id, &namespace, listed.containers)
}

fn only_this_namespace_from(
    machine_id: MachineId,
    namespace: &ployz_core::Namespace,
    listed: Vec<ployz_core::ContainerObservation>,
) -> Result<Vec<ployz_core::ContainerObservation>, RpcError> {
    if let Some(stray) = listed
        .iter()
        .find(|container| container.machine_id != machine_id)
    {
        return Err(RpcError::internal(format!(
            "Container listing from Machine {machine_id} named Container {} of Machine {}",
            stray.container_id, stray.machine_id
        )));
    }
    Ok(listed
        .into_iter()
        .filter(|container| container.namespace == *namespace)
        .collect())
}

/// [`rpc_error`] in its own words, marked unanswered when this client's deadline shows
/// the target never answered.
#[must_use]
pub fn unanswered_kept(error: ConnectError) -> RpcError {
    if !error.target_unanswered() {
        return rpc_error(error);
    }
    let stalled = error.stalled();
    let error = rpc_error(error);
    let kept = RpcError::unanswered_target(error.code, error.message).with_causes(error.cause);
    match stalled {
        Some(ployz_core::Stalled(step)) => kept.stalled_call(step),
        None => kept.timed_out_call(),
    }
}

pub fn published_machine_storage(machines: &mut [MachineObservation]) {
    for machine in machines {
        machine.storage = machine
            .machine
            .runtime
            .storage
            .and_then(|reading| reading.storage);
    }
}

/// Dial and confirm one entry, `beside` another dial still in flight or alone.
pub async fn connect_one(
    connection: &Connection,
    source: &ConnectionSource,
    connector: &Arc<dyn Connector>,
    beside: bool,
    demand: Option<&ClusterDemand>,
) -> Result<Client, ConnectError> {
    let channel = if beside {
        connector.connect_beside(connection)
    } else {
        connector.connect(connection)
    }
    .await?;
    let mut client = Client::new(
        channel,
        connection.clone(),
        source.clone(),
        connector.clone(),
    );
    let mut stage = diagnostics::StageGuard::begin(diagnostics::Stage::EntryDescribeContract);
    let confirmed = client.confirm_entry().await;
    stage.finish(&confirmed);
    let sealing = confirmed.map_err(|error| naming_local_refusal(connection, error))?;
    client.confirmed_sealing(sealing);
    match demand {
        None => {}
        Some(demand @ ClusterDemand::Reports(expect)) => {
            let check = client.check_cluster(expect, sealing).await?;
            client.expect_cluster(ExpectedCluster {
                demand: *demand,
                check,
            });
        }
        Some(ClusterDemand::Proves(pinned)) => {
            let key = client.prove_cluster(*pinned, sealing).await?;
            client.expect_cluster(ExpectedCluster {
                demand: ClusterDemand::Proves(Some(key)),
                check: ClusterCheck {
                    verified: true,
                    foreign: Vec::new(),
                },
            });
        }
    }
    Ok(client)
}

impl Client {
    /// Describe the entry Machine contract.
    ///
    /// # Errors
    /// Returns a generated [`RpcError`] when `DescribeContract` fails.
    pub async fn about(&self) -> Result<ployz_core::ContractDescription, RpcError> {
        let mut client = self.clone();
        client
            .call::<op::DescribeContract>(DescribeContractRequest {}, Call::read())
            .await
            .map_err(rpc_error)
    }

    /// Inspect the entry Machine.
    ///
    /// # Errors
    /// Returns a generated [`RpcError`] when `Inspect` fails.
    pub async fn inspect(&self) -> Result<ployz_core::MachineDetails, RpcError> {
        let mut client = self.clone();
        client
            .call::<op::Inspect>(InspectRequest::default(), Call::read())
            .await
            .map_err(rpc_error)
    }

    /// Provision or rotate the Management Client slot for `label` on the entry Machine.
    ///
    /// # Errors
    /// Returns [`ConnectError`] when the call fails or the Machine refuses it.
    pub async fn set_management_client(
        &self,
        label: ployz_core::ManagementClientLabel,
    ) -> Result<ployz_core::ManagementCapability, ConnectError> {
        let mut client = self.clone();
        let response = client
            .call::<op::SetManagementClient>(
                ployz_core::SetManagementClientRequest::Set { label },
                Call::converging(),
            )
            .await?;
        response.capability.ok_or_else(|| {
            ConnectError::Remote(RpcError::internal(
                "Machine set a Management Client without a Management Capability",
            ))
        })
    }

    /// Clear the Management Client slot for `label` on the entry Machine.
    ///
    /// # Errors
    /// Returns [`ConnectError`] when the call fails or the Machine refuses it.
    pub async fn clear_management_client(
        &self,
        label: ployz_core::ManagementClientLabel,
    ) -> Result<(), ConnectError> {
        self.call_shared::<op::SetManagementClient>(
            ployz_core::SetManagementClientRequest::Clear { label },
            Call::once().within(Deadline::MutationReply(LIVE_MUTATION_REPLY_TIMEOUT)),
        )
        .await
        .map(|_| ())
    }
}

#[cfg(test)]
#[path = "cluster/direct_tests.rs"]
mod direct_tests;
#[cfg(test)]
#[path = "cluster_tests.rs"]
mod tests;
