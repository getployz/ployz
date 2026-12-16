use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    net::SocketAddr,
    num::NonZeroU64,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

use ployz::{
    connect::{BoxProxyStream, ConnectError, Connector, SystemConnector},
    context::{Connection, ConnectionSource, SelectedConnections},
};
use ployz_core::{
    AdvertisedEndpoint, ContainerId, ContainerList, ContractDescription, CreateVolumeRequest,
    DataLoss, DataLossConfirmation, DockerVolume, DockerVolumeId, DockerVolumeName,
    DockerVolumeStorageObservation, ForgetRequest, Forgotten, Left, LeftPhase, LocalMachinePhase,
    MACHINE_RPC_MESSAGE_SIZE_LIMIT, Machine, MachineDetails, MachineId, MachineList, MachineName,
    MachineObservation, MachinePath, MachineRpcServer, MachineStorageObservation,
    MembershipObservation, ObservedDataLoss, OpaquePayload, PROTOCOL_MAJOR, QualifiedService,
    Registered, RowOp, RpcError, RpcRequestBody, RpcResponse, RuntimeChange, RuntimeChangesRequest,
    VolumeInventory, VolumeObservationFailure, VolumeRemoved, WireGuardPublicKey, labels, op,
};
use ployz_testkit::fake_machine::{Fake, FakeMachine, FakeStream, Proxies, reply};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_stream::wrappers::{ReceiverStream, TcpListenerStream};
use tonic::{
    Request, Response, Status, Streaming,
    codec::CompressionEncoding,
    transport::{Channel, Server},
};

use crate::support::{inspect_telemetry as inspect_telemetry_fixture, memory};
pub(super) use memory::connected_in_memory as connected_client;

pub(crate) async fn serve_discovery(
    service: DiscoveryService,
) -> (
    SocketAddr,
    tokio::task::JoinHandle<Result<(), tonic::transport::Error>>,
) {
    let tcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = tcp.local_addr().unwrap();
    let held = service.held.clone();
    let server = tokio::spawn(
        Server::builder()
            .add_service(
                MachineRpcServer::new(Fake(service))
                    .send_compressed(CompressionEncoding::Gzip)
                    .max_encoding_message_size(MACHINE_RPC_MESSAGE_SIZE_LIMIT),
            )
            .serve_with_incoming(held.holding(TcpListenerStream::new(tcp))),
    );
    (address, server)
}

/// The connections one fake Machine accepted, which it can cut as a crashed or
/// unplugged Server would, after taking a request it never answers.
#[derive(Clone, Default)]
pub(crate) struct Held(Arc<Mutex<Vec<socket2::Socket>>>);

impl Held {
    /// `incoming`, keeping a handle on each connection it yields.
    pub(crate) fn holding<S, T>(
        &self,
        incoming: S,
    ) -> impl tokio_stream::Stream<Item = std::io::Result<T>> + use<S, T>
    where
        S: tokio_stream::Stream<Item = std::io::Result<T>>,
        T: std::os::fd::AsFd,
    {
        let held = self.clone();
        tokio_stream::StreamExt::map(incoming, move |accepted| {
            let stream = accepted?;
            held.hold(&stream);
            Ok(stream)
        })
    }

    pub(crate) fn hold(&self, stream: &impl std::os::fd::AsFd) {
        let socket = socket2::SockRef::from(stream).try_clone().unwrap();
        self.0.lock().unwrap().push(socket);
    }

    /// Drop every connection this Machine holds.
    fn cut(&self) {
        for socket in self.0.lock().unwrap().drain(..) {
            let _ = socket.shutdown(std::net::Shutdown::Both);
        }
    }
}

/// The entry and every Machine it lists, each a fake daemon on its own TCP socket that
/// answers only as itself, so a call to a Server goes over that Server's connection.
pub(crate) struct Fleet {
    pub(crate) entry: SocketAddr,
    /// Each listed Machine's own socket, in listed order, the entry's left out.
    pub(crate) servers: Vec<(MachineId, SocketAddr)>,
    entry_id: MachineId,
    _served: Vec<tokio::task::JoinHandle<Result<(), tonic::transport::Error>>>,
    directory: tempfile::TempDir,
}

impl Fleet {
    /// A Ployz config whose current context, `lab`, holds the entry's connection, then each
    /// Server's own, every one naming the Machine that answers there.
    pub(crate) fn config(&self) -> std::path::PathBuf {
        let path = self.directory.path().join("config.yaml");
        self.write_config(&path);
        path
    }

    /// Write [`Self::config`]'s `lab` context to the config at `path`.
    pub(crate) fn write_config(&self, path: &std::path::Path) {
        self.write_context(path, format!("tcp: {}", self.entry));
    }

    /// [`Self::write_config`] reaching the entry on its local socket, as a command run on
    /// that Server does, so the entry answers for itself.
    pub(crate) fn write_local_config(&self, path: &std::path::Path) {
        self.write_context(path, format!("unix: {}", self.local().display()));
    }

    /// The CLI arguments that reach this fleet through [`Self::write_local_config`].
    pub(crate) fn local_args(&self) -> [String; 2] {
        let path = self.directory.path().join("local.yaml");
        self.write_local_config(&path);
        ["--ployz-config".into(), path.display().to_string()]
    }

    fn local(&self) -> std::path::PathBuf {
        self.directory.path().join("entry.sock")
    }

    fn write_context(&self, path: &std::path::Path, entry: String) {
        let mut text = format!(
            "current_context: lab\ncontexts:\n  lab:\n    connections:\n      - {entry}\n        machine_id: {}\n",
            self.entry_id
        );
        for (machine, address) in &self.servers {
            text.push_str(&format!(
                "      - tcp: {address}\n        machine_id: {machine}\n"
            ));
        }
        std::fs::write(path, text).unwrap();
    }

    /// A client entering at the fleet's entry and holding each Server's own connection.
    pub(crate) async fn client(&self) -> ployz::connect::Client {
        let routes = self
            .servers
            .iter()
            .map(|(machine, address)| Connection::tcp(*address).with_machine_id(*machine))
            .collect();
        ployz::connect::connect_selected_with(
            SelectedConnections {
                source: ConnectionSource::Direct,
                connections: vec![Connection::tcp(self.entry)],
            },
            Arc::new(SystemConnector::default()),
        )
        .await
        .unwrap()
        .with_routes(ployz::cluster::Routes::chosen(routes, false))
    }

    /// The CLI arguments that reach this fleet through [`Self::config`], whose current
    /// context is `lab`.
    pub(crate) fn args(&self) -> [String; 2] {
        ["--ployz-config".into(), self.config().display().to_string()]
    }
}

/// Serve `service` as its entry and, on a socket of its own, as each Machine it lists.
pub(crate) async fn serve_fleet(service: DiscoveryService) -> Fleet {
    let entry_id = service.here();
    let held = service.held.clone();
    let (entry, entry_served) = serve_discovery(service.clone()).await;
    let directory = tempfile::tempdir().unwrap();
    let local = tokio::spawn(
        Server::builder()
            .add_service(
                MachineRpcServer::new(Fake(service.clone()))
                    .send_compressed(CompressionEncoding::Gzip)
                    .max_encoding_message_size(MACHINE_RPC_MESSAGE_SIZE_LIMIT),
            )
            .serve_with_incoming(
                held.holding(tokio_stream::wrappers::UnixListenerStream::new(
                    tokio::net::UnixListener::bind(directory.path().join("entry.sock")).unwrap(),
                )),
            ),
    );
    let mut served = vec![entry_served, local];
    let mut servers = Vec::new();
    for observed in &service.machines {
        let id = observed.machine.id;
        if id == entry_id {
            continue;
        }
        let (address, server) = serve_discovery(service.answering_as(id)).await;
        served.push(server);
        servers.push((id, address));
    }
    Fleet {
        entry,
        servers,
        entry_id,
        _served: served,
        directory,
    }
}

impl Drop for Fleet {
    fn drop(&mut self) {
        for served in &self._served {
            served.abort();
        }
    }
}

type MemoryIncoming = mpsc::UnboundedSender<Result<tokio::io::DuplexStream, std::io::Error>>;

/// Dials each in-memory daemon by the Machine its connection names; a connection naming
/// none is the entry's.
struct MemoryFleet {
    entry: MemoryIncoming,
    servers: BTreeMap<MachineId, MemoryIncoming>,
}

#[tonic::async_trait]
impl Connector for MemoryFleet {
    async fn connect(&self, connection: &Connection) -> Result<Channel, ConnectError> {
        let incoming = match connection.machine_id() {
            Some(machine) => self.servers.get(machine).cloned().ok_or_else(|| {
                ConnectError::Io(std::io::Error::new(
                    std::io::ErrorKind::ConnectionRefused,
                    format!("{machine} refused the connection"),
                ))
            })?,
            None => self.entry.clone(),
        };
        Channel::from_static("http://memory.invalid")
            .connect_with_connector(tower::service_fn(move |_| {
                let (client, server) = tokio::io::duplex(64 * 1024);
                incoming.send(Ok(server)).unwrap();
                async move { Ok::<_, std::io::Error>(hyper_util::rt::TokioIo::new(client)) }
            }))
            .await
            .map_err(Into::into)
    }

    async fn dial_proxy(
        &self,
        _: &Connection,
        _: &str,
        _: &str,
    ) -> Result<BoxProxyStream, ConnectError> {
        Err(ConnectError::Attempt("unused".into()))
    }
}

/// An in-memory client of `service` entering at its entry and holding a route to each
/// Machine it lists, each an in-memory daemon answering as itself, and the servers.
pub(super) async fn connected_fleet(
    service: DiscoveryService,
) -> (
    ployz::connect::Client,
    Vec<tokio::task::JoinHandle<Result<(), tonic::transport::Error>>>,
) {
    let serve = |service: DiscoveryService| {
        let (incoming, receiver) = mpsc::unbounded_channel();
        let server = tokio::spawn(
            Server::builder()
                .add_service(MachineRpcServer::new(Fake(service)))
                .serve_with_incoming(tokio_stream::wrappers::UnboundedReceiverStream::new(
                    receiver,
                )),
        );
        (incoming, server)
    };
    let entry_id = service.here();
    let (entry, served) = serve(service.clone());
    let mut servers = BTreeMap::new();
    let mut handles = vec![served];
    let mut routes = Vec::new();
    for observed in &service.machines {
        let id = observed.machine.id;
        if id == entry_id {
            continue;
        }
        let (incoming, served) = serve(service.answering_as(id));
        servers.insert(id, incoming);
        handles.push(served);
        routes.push(Connection::tcp("127.0.0.1:1".parse().unwrap()).with_machine_id(id));
    }
    let client = ployz::connect::connect_selected_with(
        SelectedConnections {
            source: ConnectionSource::Direct,
            connections: vec![Connection::tcp("127.0.0.1:1".parse().unwrap())],
        },
        Arc::new(MemoryFleet { entry, servers }),
    )
    .await
    .unwrap()
    .with_routes(ployz::cluster::Routes::chosen(routes, false));
    (client, handles)
}

pub(super) enum DescribeOutcome {
    Status(Status),
    Remote(RpcError),
}

#[derive(Clone)]
enum ChangesEvent {
    Change(RuntimeChange),
    Fail(Status),
}

/// The entry's runtime changes: each open sends the snapshot of `every_open`, then what
/// was pushed before it opened, then what is pushed while it is open.
struct ChangesHub {
    every_open: Mutex<Option<Vec<RowOp>>>,
    pending: Mutex<VecDeque<ChangesEvent>>,
    live: Mutex<Vec<mpsc::Sender<Result<OpaquePayload, Status>>>>,
}

type ContainerListOutcomes = BTreeMap<MachineId, VecDeque<Result<ContainerList, Status>>>;
type MetricReplies = BTreeMap<MachineId, Result<ployz_core::metrics::MetricsLiveReply, Status>>;

impl ChangesHub {
    fn new() -> Self {
        Self {
            every_open: Mutex::new(None),
            pending: Mutex::new(VecDeque::new()),
            live: Mutex::new(Vec::new()),
        }
    }

    fn push(&self, event: ChangesEvent) {
        let mut live = self.live.lock().unwrap();
        live.retain(|sender| !sender.is_closed());
        if live.is_empty() {
            drop(live);
            self.pending.lock().unwrap().push_back(event);
            return;
        }
        for sender in live.iter() {
            send_changes_event(sender, &event);
        }
    }

    /// A new stream from `entry`, or `None` when no snapshot was set.
    fn subscribe(&self, entry: MachineId) -> Option<mpsc::Receiver<Result<OpaquePayload, Status>>> {
        let ops = self.every_open.lock().unwrap().clone()?;
        let (sender, receiver) = mpsc::channel(16);
        for change in [
            RuntimeChange::Snapshot { entry },
            RuntimeChange::Rows {
                ops,
                at: "2026-01-01T00:00:00Z".into(),
            },
            RuntimeChange::Ready,
        ] {
            send_changes_event(&sender, &ChangesEvent::Change(change));
        }
        let mut pending = self.pending.lock().unwrap();
        while let Some(event) = pending.pop_front() {
            send_changes_event(&sender, &event);
        }
        drop(pending);
        self.live.lock().unwrap().push(sender);
        Some(receiver)
    }

    async fn all_closed(&self) {
        let live = self.live.lock().unwrap().clone();
        for sender in live {
            sender.closed().await;
        }
    }
}

fn send_changes_event(sender: &mpsc::Sender<Result<OpaquePayload, Status>>, event: &ChangesEvent) {
    let item = match event {
        ChangesEvent::Change(change) => {
            OpaquePayload::from_json(change).map_err(|error| Status::internal(error.to_string()))
        }
        ChangesEvent::Fail(status) => Err(status.clone()),
    };
    let _ = sender.try_send(item);
}

#[derive(Clone)]
pub(crate) struct DiscoveryService {
    pub(super) advertises_enrollment: bool,
    pub(super) builds: Option<Arc<BuildRecorder>>,
    description: ContractDescription,
    /// The listed Machine this copy answers as on its own socket; `None` for the entry.
    this: Option<MachineId>,
    /// Contracts answered per Machine. Absent Machines answer `description` under their id.
    pub(super) descriptions: BTreeMap<MachineId, ContractDescription>,
    pub(super) describe_outcomes: Arc<Mutex<VecDeque<DescribeOutcome>>>,
    pub(super) stream_opens: Arc<AtomicUsize>,
    pub(super) changes_opens: Arc<AtomicUsize>,
    pub(super) list_rpc_calls: Arc<AtomicUsize>,
    pub(super) volume_list_calls: Arc<AtomicUsize>,
    pub(super) inspect_calls: Arc<AtomicUsize>,
    pub(super) storage: MachineStorageObservation,
    pub(super) storage_capacity: Option<ployz_core::StorageCapacity>,
    /// Storage one Machine answers in place of `storage_capacity`, by its id.
    pub(super) storage_by_machine: BTreeMap<MachineId, ployz_core::StorageCapacity>,
    pub(super) storage_hangs_after: Option<usize>,
    pub(super) storage_reads: Arc<AtomicUsize>,
    /// The first reads answer Unavailable, as a daemon that is not participating does.
    pub(super) storage_unavailable_for: usize,
    /// Storage reads answer that the Server is not listed, as an entry does for a forgotten one.
    pub(super) storage_unlisted: Option<MachineId>,
    pub(super) recover_volume_on_storage_inspect: Option<DockerVolume>,
    pub(super) container_list_calls: Arc<Mutex<BTreeMap<MachineId, usize>>>,
    pub(super) container_list_outcomes: Arc<Mutex<ContainerListOutcomes>>,
    pub(super) tail_failure: Option<Status>,
    pub(super) metric_replies: Arc<Mutex<MetricReplies>>,
    pub(super) changes_requests: Arc<Mutex<Vec<RuntimeChangesRequest>>>,
    pub(super) changes_accept_gzip: Arc<AtomicBool>,
    changes: Arc<ChangesHub>,
    pub(crate) machines: Vec<MachineObservation>,
    pub(super) listed_volumes: Arc<Mutex<BTreeMap<MachineId, Vec<DockerVolume>>>>,
    pub(super) volume_observation_failures:
        Arc<Mutex<BTreeMap<MachineId, Vec<VolumeObservationFailure>>>>,
    pub(crate) listed_containers: Arc<Mutex<Vec<ployz_core::ContainerObservation>>>,
    pub(super) exec_frames: Option<Vec<ployz_core::ExecResponseFrame>>,
    /// The containers this Machine lists once an exec starts, as when a Deploy
    /// replaces the exec's container while it runs.
    pub(super) listed_after_exec: Option<Vec<ployz_core::ContainerObservation>>,
    pub(super) inspect_container_result: Option<ployz_core::ContainerDetails>,
    pub(super) create_container_error: Option<RpcError>,
    pub(super) create_container_blocked: Option<Arc<tokio::sync::Notify>>,
    pub(super) list_machines_blocked: Option<Arc<tokio::sync::Notify>>,
    pub(super) created_containers: Arc<Mutex<Vec<ployz_core::NewContainer>>>,
    pub(super) removed_volumes: Arc<Mutex<Vec<DockerVolumeId>>>,
    pub(super) reset_warning: Arc<Mutex<Option<String>>>,
    pub(super) reset_machines: Arc<Mutex<Vec<MachineId>>>,
    pub(super) removed_machines: Arc<Mutex<Vec<MachineId>>>,
    /// Copies a want touched, with their rotation; removed copies leave. A listed
    /// Container no want touched keeps the rotation it was listed with.
    copies: Arc<Mutex<BTreeMap<ContainerId, ployz_core::ContainerObservation>>>,
    proxies: Arc<Proxies>,
    pub(super) management_clients: Arc<Mutex<Vec<ployz_core::ManagementClientLabel>>>,
    pub(super) management_client_outcome:
        Arc<Mutex<Option<Result<ployz_core::SetManagementClientResponse, Status>>>>,
    pub(super) management_client_requests: Arc<Mutex<Vec<ployz_core::SetManagementClientRequest>>>,
    /// Inspect fails, so who manages the Machine can't be read.
    pub(super) inspect_fails: bool,
    /// How many Forgets fail as unavailable, before any of them deletes a row.
    pub(super) forget_failures: Arc<AtomicUsize>,
    register_error: Arc<Mutex<Option<RpcError>>>,
    pub(super) register_calls: Arc<AtomicUsize>,
    pub(super) lose_register_reply: bool,
    /// SetManagementClient and MintBuildGrant announce themselves here, then never answer.
    pub(super) mutation_blocked: Option<Arc<tokio::sync::Notify>>,
    pub(super) register_blocked: Option<Arc<tokio::sync::Notify>>,
    /// The one Upgrade attempt this daemon holds.
    upgrade_attempt: Arc<Mutex<Option<ployz_core::MachineUpgradeAttempt>>>,
    pub(super) upgrade_outcome: Option<ployz_core::MachineUpgradeOutcome>,
    /// The Machine Target of every Upgrade call, in order.
    pub(super) upgrade_targets: Arc<Mutex<Vec<String>>>,
    /// Lose the next Upgrade request's reply after accepting it.
    pub(super) lose_upgrade_reply: Arc<AtomicBool>,
    /// Every operator endpoint this entry took for a peer.
    pub(super) selected_endpoints: Arc<Mutex<Vec<ployz_core::SelectEndpointRequest>>>,
    /// UpdateMachine's target takes it and drops its connections without answering.
    pub(super) update_unavailable: bool,
    /// The target refuses UpdateMachine before changing anything, as one without its Cluster store.
    pub(super) update_refusal: Option<RpcError>,
    /// SelectEndpoint is unimplemented, as on a daemon older than it.
    pub(super) select_unimplemented: bool,
    /// How SetVolumeCopy fails on these targets; every other target leaves it unimplemented.
    pub(super) set_volume_copy_failures: BTreeMap<MachineId, SwitchFailure>,
    /// How long each routes read takes to answer, as a slow target does.
    pub(crate) routes_delay: std::time::Duration,
    /// The connections this Machine accepted, its own and no other Machine's.
    pub(crate) held: Held,
}

#[derive(Clone)]
pub(super) enum SwitchFailure {
    /// The target refuses with this status itself.
    Refused(Status),
    /// The target takes the request and drops its connections without answering.
    Unanswered,
    /// No reply ever comes, so the caller's own deadline ends the call.
    Hangs,
    /// The target takes the request, signals it, and never replies.
    Taken(Arc<tokio::sync::Notify>),
}

impl DiscoveryService {
    pub(crate) fn new(description: ContractDescription) -> Self {
        Self {
            advertises_enrollment: false,
            builds: None,
            description,
            this: None,
            descriptions: BTreeMap::new(),
            describe_outcomes: Arc::new(Mutex::new(VecDeque::new())),
            stream_opens: Arc::new(AtomicUsize::new(0)),
            changes_opens: Arc::new(AtomicUsize::new(0)),
            list_rpc_calls: Arc::new(AtomicUsize::new(0)),
            volume_list_calls: Arc::new(AtomicUsize::new(0)),
            inspect_calls: Arc::new(AtomicUsize::new(0)),
            storage: MachineStorageObservation::Ready,
            // Every Server answers a read: a removal checks it does before it names one dead.
            storage_capacity: Some(empty_storage()),
            storage_by_machine: BTreeMap::new(),
            storage_hangs_after: None,
            storage_reads: Arc::new(AtomicUsize::new(0)),
            storage_unavailable_for: 0,
            storage_unlisted: None,
            recover_volume_on_storage_inspect: None,
            container_list_calls: Arc::new(Mutex::new(BTreeMap::new())),
            container_list_outcomes: Arc::new(Mutex::new(BTreeMap::new())),
            tail_failure: None,
            metric_replies: Arc::default(),
            changes_requests: Arc::new(Mutex::new(Vec::new())),
            changes_accept_gzip: Arc::new(AtomicBool::new(false)),
            changes: Arc::new(ChangesHub::new()),
            machines: vec![machine('a', "one")],
            listed_volumes: Arc::new(Mutex::new(BTreeMap::new())),
            volume_observation_failures: Arc::new(Mutex::new(BTreeMap::new())),
            listed_containers: Arc::new(Mutex::new(Vec::new())),
            exec_frames: None,
            listed_after_exec: None,
            inspect_container_result: None,
            create_container_error: None,
            create_container_blocked: None,
            list_machines_blocked: None,
            created_containers: Arc::default(),
            removed_volumes: Arc::new(Mutex::new(Vec::new())),
            reset_warning: Arc::new(Mutex::new(None)),
            reset_machines: Arc::new(Mutex::new(Vec::new())),
            removed_machines: Arc::new(Mutex::new(Vec::new())),
            copies: Arc::default(),
            proxies: Arc::default(),
            management_clients: Arc::default(),
            management_client_outcome: Arc::default(),
            management_client_requests: Arc::default(),
            inspect_fails: false,
            forget_failures: Arc::new(AtomicUsize::new(0)),
            register_error: Arc::new(Mutex::new(None)),
            register_calls: Arc::new(AtomicUsize::new(0)),
            lose_register_reply: false,
            mutation_blocked: None,
            register_blocked: None,
            upgrade_attempt: Arc::default(),
            upgrade_outcome: None,
            upgrade_targets: Arc::default(),
            lose_upgrade_reply: Arc::default(),
            selected_endpoints: Arc::default(),
            update_unavailable: false,
            update_refusal: None,
            select_unimplemented: false,
            set_volume_copy_failures: BTreeMap::new(),
            routes_delay: std::time::Duration::ZERO,
            held: Held::default(),
        }
    }

    /// This fake answering as `machine` on that Machine's own socket. Every copy shares
    /// what the fake records, as one Cluster's Servers share their store.
    pub(crate) fn answering_as(&self, machine: MachineId) -> Self {
        Self {
            this: Some(machine),
            held: Held::default(),
            ..self.clone()
        }
    }

    /// The Machine whose socket a request arrived on.
    pub(crate) fn here(&self) -> MachineId {
        self.this.unwrap_or(self.description.machine_id)
    }

    /// The Machine that answers, as a recorder names where a call landed.
    fn route(&self) -> ployz_core::RoutingRequest {
        ployz_core::RoutingRequest::One(ployz_core::MachineTarget::from(&self.here()))
    }

    pub(super) fn set_register_error(&self, error: RpcError) {
        *self.register_error.lock().unwrap() = Some(error);
    }

    /// Record an Upgrade call's Machine Target and decode it.
    fn upgrade_call(&self, request: Request<OpaquePayload>) -> ployz_core::RpcRequest {
        self.upgrade_targets
            .lock()
            .unwrap()
            .push(self.here().to_string());
        request.into_inner().decode_request().unwrap()
    }

    /// Serve runtime changes: each stream opens with a snapshot of `ops`.
    pub(super) fn open_with_rows(&self, ops: Vec<RowOp>) {
        *self.changes.every_open.lock().unwrap() = Some(ops);
    }

    pub(super) fn push_change(&self, change: RuntimeChange) {
        self.changes.push(ChangesEvent::Change(change));
    }

    pub(super) fn fail_changes(&self, status: Status) {
        self.changes.push(ChangesEvent::Fail(status));
    }

    pub(super) async fn changes_rpcs_dropped(&self) {
        self.changes.all_closed().await;
    }

    pub(super) fn end_changes(&self) {
        self.changes.live.lock().unwrap().clear();
    }

    #[expect(
        clippy::result_large_err,
        reason = "tonic::Status is the RPC error type"
    )]
    fn copy(
        &self,
        locator: &ployz_core::ContainerLocator,
    ) -> Result<ployz_core::ContainerObservation, Status> {
        let ployz_core::ContainerLocator::Id(container_id) = locator else {
            return Err(Status::unimplemented("unused"));
        };
        if let Some(copy) = self.copies.lock().unwrap().get(container_id) {
            return Ok(copy.clone());
        }
        self.listed_containers
            .lock()
            .unwrap()
            .iter()
            .find(|listed| listed.container_id == *container_id)
            .cloned()
            .ok_or_else(|| Status::not_found("no such Container"))
    }

    /// Apply `want` to the copy by the edge table; a copy goes In as soon as asked,
    /// since every copy here is healthy.
    #[expect(
        clippy::result_large_err,
        reason = "the refusal is the wire's EnsuredContainer, returned as is"
    )]
    fn turn(
        &self,
        mut copy: ployz_core::ContainerObservation,
        want: &ployz_core::ContainerWant,
    ) -> Result<
        (ployz_core::ContainerNow, Option<ployz_core::HealthVerdict>),
        ployz_core::EnsuredContainer,
    > {
        let health =
            match ployz_testkit::rotation::decide(&copy.container_id, copy.rotation(), want) {
                Err(refusal) => {
                    return Err(ployz_core::EnsuredContainer::Refused {
                        now: ployz_core::ContainerNow::Present(copy),
                        refusal,
                    });
                }
                Ok(ployz_core::RotationEdge::Write(rotation)) => {
                    let health = (rotation == ployz_core::CopyRotation::In)
                        .then_some(ployz_core::HealthVerdict::Healthy);
                    copy.try_update(|parts| parts.rotation = Some(rotation))
                        .unwrap();
                    self.copies
                        .lock()
                        .unwrap()
                        .insert(copy.container_id, copy.clone());
                    health
                }
                Ok(
                    ployz_core::RotationEdge::Keep
                    | ployz_core::RotationEdge::Remove
                    | ployz_core::RotationEdge::Refused(_),
                ) => None,
            };
        Ok((ployz_core::ContainerNow::Present(copy), health))
    }

    /// Each Machine's proxy routes by the real proxy rule, seeing every copy.
    fn routes(
        &self,
        service: &QualifiedService,
    ) -> BTreeMap<MachineId, Option<BTreeSet<ContainerId>>> {
        let mut copies: BTreeMap<ContainerId, ployz_core::ContainerObservation> = self
            .listed_containers
            .lock()
            .unwrap()
            .iter()
            .map(|listed| (listed.container_id, listed.clone()))
            .collect();
        copies.extend(self.copies.lock().unwrap().clone());
        self.proxies.read(
            service,
            self.machines.iter().map(|observed| observed.machine.id),
            copies.into_values(),
        )
    }
}

pub(super) struct CountingConnector {
    inner: SystemConnector,
    connects: Arc<AtomicUsize>,
    redirects: Mutex<VecDeque<SocketAddr>>,
}

impl CountingConnector {
    pub(super) fn new(connects: Arc<AtomicUsize>) -> Self {
        Self::redirecting(connects, std::iter::empty())
    }

    pub(super) fn redirecting(
        connects: Arc<AtomicUsize>,
        redirects: impl IntoIterator<Item = SocketAddr>,
    ) -> Self {
        Self {
            inner: SystemConnector::default(),
            connects,
            redirects: Mutex::new(redirects.into_iter().collect()),
        }
    }
}

#[tonic::async_trait]
impl Connector for CountingConnector {
    async fn connect(&self, connection: &Connection) -> Result<Channel, ConnectError> {
        self.connects.fetch_add(1, Ordering::SeqCst);
        let redirected = self.redirects.lock().unwrap().pop_front();
        match redirected {
            Some(address) => self.inner.connect(&Connection::tcp(address)).await,
            None => self.inner.connect(connection).await,
        }
    }

    async fn dial_proxy(
        &self,
        _connection: &Connection,
        _network: &str,
        _address: &str,
    ) -> Result<BoxProxyStream, ConnectError> {
        Err(ConnectError::Attempt("unused".into()))
    }
}

#[tonic::async_trait]
impl FakeMachine for DiscoveryService {
    async fn build(
        &self,
        request: Request<tonic::Streaming<OpaquePayload>>,
    ) -> Result<Response<FakeStream>, Status> {
        let recorder = self
            .builds
            .clone()
            .ok_or_else(|| Status::unimplemented("Build is not used by this fixture"))?;
        let route = self.route();
        let machine_id = self.here();
        let (sender, receiver) = mpsc::channel(2);
        tokio::spawn(async move {
            use ployz_build::{
                Output,
                remote::{self, Event, Input, Outcome},
            };
            let mut request = request.into_inner();
            let first = request.message().await.unwrap().unwrap();
            let frame = remote::decode(&first).unwrap();
            let targets = match &frame {
                Input::Start(definition) => &definition.targets,
                Input::Check(targets) => targets,
                Input::Entry { .. }
                | Input::Data(_)
                | Input::Finish
                | Input::Cancel
                | Input::Source(_) => {
                    panic!("expected Build start or capability check")
                }
            };
            if matches!(frame, Input::Start(_)) {
                recorder.routes.lock().unwrap().push(route);
                recorder
                    .targets
                    .lock()
                    .unwrap()
                    .push(targets.iter().map(|target| target.name.clone()).collect());
            }
            if recorder.queued {
                sender
                    .send(Ok(remote::encode(&Event::Progress(
                        ployz_build::Progress::Stage(ployz_build::Stage::Queued),
                    ))
                    .unwrap()))
                    .await
                    .unwrap();
                assert!(
                    tokio::time::timeout(std::time::Duration::from_millis(50), request.message())
                        .await
                        .is_err(),
                    "client uploaded before admission"
                );
            }
            if matches!(frame, Input::Start(_))
                && let Some(outcome) = &recorder.admission_outcome
            {
                let _ = sender
                    .send(Ok(
                        remote::encode(&Event::Finished(outcome.clone())).unwrap()
                    ))
                    .await;
                return;
            }
            sender
                .send(Ok(remote::encode(&Event::Admitted {
                    machine_id,
                    active_timeout: ployz_build::EXECUTION_TIMEOUT,
                })
                .unwrap()))
                .await
                .unwrap();
            let Input::Start(definition) = frame else {
                sender
                    .send(Ok(remote::encode(&Event::Finished(
                        Outcome::CapabilitiesChecked { machine_id },
                    ))
                    .unwrap()))
                    .await
                    .unwrap();
                return;
            };
            let mut upload = remote::Upload::new().unwrap();
            loop {
                let payload = request.message().await.unwrap().unwrap();
                let frame: Input = remote::decode(&payload).unwrap();
                let finish = matches!(frame, Input::Finish);
                upload.accept(frame).unwrap();
                if finish {
                    break;
                }
            }
            recorder.uploads.fetch_add(1, Ordering::SeqCst);
            if recorder.quiet_until_cancel {
                sender
                    .send(Ok(remote::encode(&Event::Progress(
                        ployz_build::Progress::Stage(ployz_build::Stage::Building),
                    ))
                    .unwrap()))
                    .await
                    .unwrap();
                let cancellation = request.message().await.unwrap().unwrap();
                assert!(matches!(
                    remote::decode(&cancellation).unwrap(),
                    Input::Cancel
                ));
                recorder.cancelled.store(true, Ordering::SeqCst);
                sender
                    .send(Ok(remote::encode(&Event::Finished(Outcome::Failed {
                        stage: ployz_build::Stage::Building,
                        message: "cancelled with cleanup complete".into(),
                        work: ployz_build::WorkEvidence::new(&definition.targets),
                        blocker: None,
                    }))
                    .unwrap()))
                    .await
                    .unwrap();
                return;
            }
            let outcome = match definition.output {
                Output::Validate => Outcome::Validated { machine_id },
                Output::Registry => Outcome::Published { machine_id },
                Output::Load => Outcome::Images {
                    machine_id,
                    images: definition
                        .targets
                        .iter()
                        .map(|_| ployz_build::BuiltImage {
                            reference: format!("sha256:{}", "1".repeat(64)),
                            tags: vec!["example.test/api:built".into()],
                            platforms: vec!["linux/amd64".into()],
                            location: "unix:///var/run/docker.sock".into(),
                        })
                        .collect(),
                },
            };
            recorder
                .retained
                .store(recorder.retain_images, Ordering::SeqCst);
            let _ = sender
                .send(Ok(remote::encode(&Event::Finished(outcome)).unwrap()))
                .await;
            if recorder.retain_images {
                sender.closed().await;
                recorder.retained.store(false, Ordering::SeqCst);
            }
        });
        Ok(Response::new(Box::pin(ReceiverStream::new(receiver))))
    }

    async fn describe_contract(
        &self,
        request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        let outcome = self.describe_outcomes.lock().unwrap().pop_front();
        match outcome {
            Some(DescribeOutcome::Status(status)) => return Err(status),
            Some(DescribeOutcome::Remote(error)) => {
                return reply(error);
            }
            None => {}
        }
        let request = request
            .into_inner()
            .decode_request()
            .map_err(|error| Status::invalid_argument(error.to_string()))?;
        if !matches!(request.body, RpcRequestBody::DescribeContract(_)) {
            return Err(Status::invalid_argument("expected discovery request"));
        }
        let here = self.here();
        reply(ContractDescription {
            machine_id: here,
            ..self
                .descriptions
                .get(&here)
                .unwrap_or(&self.description)
                .clone()
        })
    }

    async fn inspect(
        &self,
        request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        self.inspect_calls.fetch_add(1, Ordering::SeqCst);
        if self.inspect_fails {
            return Err(Status::unavailable("inspect is down"));
        }
        let request = request
            .into_inner()
            .decode_request()
            .map_err(|error| Status::invalid_argument(error.to_string()))?;
        let RpcRequestBody::Inspect(inspect) = request.body else {
            return Err(Status::invalid_argument("expected Inspect"));
        };
        let telemetry = inspect_telemetry_fixture::observation(inspect.telemetry);
        reply(MachineDetails {
            devices: Vec::new(),
            removed_keys: Vec::new(),
            removed_grants: Vec::new(),
            id: self.description.machine_id,
            phase: LocalMachinePhase::Participating,
            machine: None,
            public_key: WireGuardPublicKey([0; 32]),
            advertised_endpoints: Vec::new(),
            store_version: Default::default(),
            rtts: Vec::new(),
            passkeys: Vec::new(),
            management_clients: self.management_clients.lock().unwrap().clone(),
            telemetry,
            storage: inspect.include_storage.then_some(self.storage),
            upgrade: None,
            token: None,
            sealing: None,
            founding: Default::default(),
            grants: Vec::new(),
        })
    }

    async fn register(
        &self,
        request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        self.register_calls.fetch_add(1, Ordering::SeqCst);
        if let Some(received) = &self.register_blocked {
            received.notify_one();
            std::future::pending::<()>().await;
        }
        if self.lose_register_reply {
            return Err(Status::unavailable("reply lost after dispatch"));
        }
        let request = request
            .into_inner()
            .decode_request()
            .map_err(|error| Status::invalid_argument(error.to_string()))?;
        if let Some(error) = self.register_error.lock().unwrap().clone() {
            return reply(error);
        }
        let RpcRequestBody::Register(body) = request.body else {
            return Err(Status::invalid_argument("expected Register"));
        };
        let assigned_machine = Machine {
            labels: Default::default(),
            accepts_builds: true,
            accepts_services: true,
            accepts_ingress: true,
            id: body.machine_id,
            name: body.name,
            subnet: body.assigned_subnet.expect("client supplies subnet"),
            public_key: body.public_key,
            waypost_key: body.waypost_key,
            public_ip: body.public_ip,
            advertised_endpoints: body.advertised_endpoints,
            runtime: body.runtime,
            join_approval: None,
            build_concurrency: None,
        };
        let registered = Registered {
            assigned_machine,
            sealing_key: None,
            devices: Vec::new(),
            grants: Vec::new(),
            restrictions: None,
        };
        reply(registered)
    }

    async fn set_management_client(
        &self,
        request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        if let Some(received) = &self.mutation_blocked {
            received.notify_one();
            std::future::pending::<()>().await;
        }
        let outcome = self.management_client_outcome.lock().unwrap().clone();
        let Some(outcome) = outcome else {
            let _ = request;
            return Err(Status::unimplemented(
                "set_management_client is not used by this fixture",
            ));
        };
        let request = request
            .into_inner()
            .decode_request()
            .map_err(|error| Status::invalid_argument(error.to_string()))?;
        let RpcRequestBody::SetManagementClient(body) = request.body else {
            return Err(Status::invalid_argument("expected SetManagementClient"));
        };
        self.management_client_requests.lock().unwrap().push(body);
        match outcome {
            Ok(response) => reply(response),
            Err(status) => Err(status),
        }
    }

    async fn mint_build_grant(
        &self,
        request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        if let Some(received) = &self.mutation_blocked {
            received.notify_one();
            std::future::pending::<()>().await;
        }
        let _ = request;
        Err(Status::unimplemented(
            "mint_build_grant is not used by this fixture",
        ))
    }

    async fn list_machines(
        &self,
        _request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        self.list_rpc_calls.fetch_add(1, Ordering::SeqCst);
        if let Some(received) = &self.list_machines_blocked {
            received.notify_one();
            std::future::pending::<()>().await;
        }
        let removed = self.removed_machines.lock().unwrap().clone();
        let machines: Vec<_> = self
            .machines
            .iter()
            .filter(|observation| !removed.contains(&observation.machine.id))
            .cloned()
            .collect();
        reply(MachineList {
            enrollment: self
                .advertises_enrollment
                .then(|| ployz_core::EnrollmentSnapshot {
                    network: "10.210.0.0/16".parse().unwrap(),
                    machines: machines
                        .iter()
                        .map(|observation| observation.machine.clone())
                        .collect(),
                    doors: None,
                }),
            machines,
        })
    }

    async fn metrics_live(
        &self,
        request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        let machine_id = self.here();
        let RpcRequestBody::MetricsLive(_) = request.into_inner().decode_request().unwrap().body
        else {
            return Err(Status::invalid_argument("expected metrics_live"));
        };
        let answer = match self.metric_replies.lock().unwrap().get(&machine_id) {
            Some(answer) => answer.clone()?,
            None => return Err(Status::unimplemented("no metrics for this Machine")),
        };
        reply(answer)
    }

    async fn list_containers(
        &self,
        _request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        self.list_rpc_calls.fetch_add(1, Ordering::SeqCst);
        {
            let machine_id = self.here();
            *self
                .container_list_calls
                .lock()
                .unwrap()
                .entry(machine_id)
                .or_default() += 1;
            if let Some(outcome) = self
                .container_list_outcomes
                .lock()
                .unwrap()
                .get_mut(&machine_id)
                .and_then(VecDeque::pop_front)
            {
                return outcome.and_then(reply);
            }
        }
        reply(ContainerList {
            containers: self.listed_containers.lock().unwrap().clone(),
        })
    }

    async fn request_machine_upgrade(
        &self,
        request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        let RpcRequestBody::RequestMachineUpgrade(body) = self.upgrade_call(request).body else {
            return Err(Status::invalid_argument("expected request_machine_upgrade"));
        };
        let mut stored = self.upgrade_attempt.lock().unwrap();
        let attempt = stored.get_or_insert_with(|| ployz_core::MachineUpgradeAttempt {
            attempt_id: body.attempt_id,
            target: match body.release {
                ployz_core::MachineRelease::Exact(version) => version,
                ployz_core::MachineRelease::Stable | ployz_core::MachineRelease::Beta => {
                    ployz_core::MachineVersion::parse("1.2.3").unwrap()
                }
            },
            outcome: self
                .upgrade_outcome
                .clone()
                .unwrap_or(ployz_core::MachineUpgradeOutcome::Accepted),
        });
        let answer = if attempt.attempt_id == body.attempt_id {
            RpcResponse::from(attempt.clone())
        } else {
            RpcResponse::from(RpcError::conflict(
                "a Machine upgrade or mutation is active",
            ))
        };
        if self.lose_upgrade_reply.swap(false, Ordering::SeqCst) {
            return Err(Status::unavailable("reply lost after dispatch"));
        }
        reply(answer)
    }

    async fn inspect_container(
        &self,
        _request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        let details = self
            .inspect_container_result
            .clone()
            .ok_or_else(|| Status::unimplemented("unused"))?;
        reply(details)
    }

    async fn inspect_storage(
        &self,
        _request: tonic::Request<ployz_core::OpaquePayload>,
    ) -> Result<tonic::Response<ployz_core::OpaquePayload>, tonic::Status> {
        let read = self.storage_reads.fetch_add(1, Ordering::SeqCst);
        if read < self.storage_unavailable_for {
            return Err(Status::unavailable("Machine is not participating"));
        }
        if let Some(id) = self.storage_unlisted {
            return Err(ployz_core::hinted_status(
                tonic::Code::NotFound,
                &std::io::Error::other(format!("No Server named {:?}", id.to_string())),
                serde_json::json!({
                    "inspect": ["ployz server ls"],
                    "reason": ployz_core::NO_SUCH_SERVER_REASON,
                    "targets": [id.to_string()],
                }),
            ));
        }
        if self
            .storage_hangs_after
            .is_some_and(|replies| read >= replies)
        {
            return std::future::pending().await;
        }
        if let Some(capacity) = self.storage_by_machine.get(&self.here()) {
            return reply(capacity.clone());
        }
        let capacity = self.storage_capacity.as_ref().ok_or_else(|| {
            Status::unimplemented("storage capacity not supplied by this fixture")
        })?;
        if let Some(volume) = &self.recover_volume_on_storage_inspect {
            self.listed_volumes
                .lock()
                .unwrap()
                .insert(volume.id.machine_id, vec![volume.clone()]);
            self.volume_observation_failures
                .lock()
                .unwrap()
                .remove(&volume.id.machine_id);
        }
        reply(capacity.clone())
    }

    async fn list_volumes(
        &self,
        request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        self.list_rpc_calls.fetch_add(1, Ordering::SeqCst);
        self.volume_list_calls.fetch_add(1, Ordering::SeqCst);
        let machine_id = self.here();
        let request = request.into_inner().decode_request().unwrap();
        assert!(matches!(request.body, RpcRequestBody::ListVolumes(_)));
        if let Some(volumes) = self.listed_volumes.lock().unwrap().get(&machine_id) {
            return reply(VolumeInventory {
                volumes: volumes.clone(),
                failures: self
                    .volume_observation_failures
                    .lock()
                    .unwrap()
                    .get(&machine_id)
                    .cloned()
                    .unwrap_or_default(),
                incarnations: Vec::new(),
            });
        }
        let response = if machine_id.as_str().starts_with('b') {
            RpcResponse::from(RpcError::unavailable("target unavailable"))
        } else {
            RpcResponse::from(VolumeInventory {
                volumes: vec![DockerVolume {
                    id: DockerVolumeId {
                        machine_id,
                        name: DockerVolumeName::parse("data").unwrap(),
                    },
                    options: Default::default(),
                    labels: Default::default(),
                    storage: ployz_core::DockerVolumeStorageObservation::Plain {
                        driver: "local".into(),
                    },
                }],
                failures: Vec::new(),
                incarnations: Vec::new(),
            })
        };
        reply(response)
    }

    async fn remove_volume(
        &self,
        request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        let machine_id = self.here();
        let request = request.into_inner().decode_request().unwrap();
        let RpcRequestBody::RemoveVolume(remove) = request.body else {
            return Err(Status::invalid_argument("expected remove_volume"));
        };
        if remove.name.as_str() == "slow" {
            std::future::pending::<()>().await;
        }
        let response = if machine_id.as_str().starts_with('b') {
            RpcResponse::from(RpcError::unavailable("target unavailable"))
        } else if remove.name.as_str() == "missing" {
            RpcResponse::from(RpcError::not_found("volume not found"))
        } else if remove.name.as_str() == "busy" && !remove.force {
            RpcResponse::from(RpcError::conflict("volume is in use"))
        } else {
            self.removed_volumes.lock().unwrap().push(DockerVolumeId {
                machine_id,
                name: remove.name.clone(),
            });
            RpcResponse::from(VolumeRemoved {})
        };
        reply(response)
    }

    async fn check_container(
        &self,
        _request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        reply(ployz_core::ContainerAdmitted {})
    }

    async fn ensure_container(
        &self,
        request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        let machine_id = self.here();
        let request = request.into_inner().decode_request().unwrap();
        let RpcRequestBody::EnsureContainer(ensure) = request.body else {
            return Err(Status::invalid_argument("expected ensure_container"));
        };
        let want = ensure.want.clone();
        let (now, health) = match ensure.want {
            ployz_core::ContainerWant::Running {
                container: ployz_core::RunTarget::New(new),
                ..
            } => {
                let resolved_spec = new.resolved_spec.clone();
                let created = {
                    let mut created = self.created_containers.lock().unwrap();
                    created.push(new);
                    created.len()
                };
                let container_id = ContainerId::parse(format!("{created:064x}")).unwrap();
                if let Some(builds) = &self.builds
                    && builds.retain_images
                {
                    assert!(
                        builds.retained.load(Ordering::SeqCst),
                        "image owner lost before execution"
                    );
                    assert!(
                        builds.delivered.load(Ordering::SeqCst),
                        "execution preceded image delivery"
                    );
                    builds.created.store(true, Ordering::SeqCst);
                }
                if let Some(received) = &self.create_container_blocked {
                    received.notify_one();
                    std::future::pending::<()>().await;
                }
                if let Some(error) = &self.create_container_error {
                    return reply(error.clone());
                }
                let copy = created_container(machine_id, container_id, resolved_spec);
                self.copies
                    .lock()
                    .unwrap()
                    .insert(container_id, copy.clone());
                (ployz_core::ContainerNow::Present(copy), None)
            }
            ployz_core::ContainerWant::Running {
                container: ployz_core::RunTarget::Existing(container),
                ..
            }
            | ployz_core::ContainerWant::Stopped { container, .. }
            | ployz_core::ContainerWant::Out { container, .. }
            | ployz_core::ContainerWant::Held { container, .. } => {
                let copy = self.copy(&container)?;
                match self.turn(copy, &want) {
                    Ok(turned) => turned,
                    Err(refused) => {
                        return reply(refused);
                    }
                }
            }
            ployz_core::ContainerWant::Gone { container, .. } => {
                if let Ok(copy) = self.copy(&container) {
                    let container_id = copy.container_id;
                    if let Err(refused) = self.turn(copy, &want) {
                        return reply(refused);
                    }
                    self.copies.lock().unwrap().remove(&container_id);
                }
                (ployz_core::ContainerNow::Absent { of: container }, None)
            }
        };
        reply(ployz_core::EnsuredContainer::Ensured {
            now,
            health,
            verified: None,
            rotation_written: false,
        })
    }

    #[expect(
        clippy::result_large_err,
        reason = "tonic::Status is the RPC error type"
    )]
    async fn exec(
        &self,
        request: Request<Streaming<OpaquePayload>>,
    ) -> Result<Response<FakeStream>, Status> {
        let frames = self
            .exec_frames
            .as_ref()
            .ok_or_else(|| Status::unimplemented("unused"))?;
        request
            .into_inner()
            .message()
            .await?
            .ok_or_else(|| Status::invalid_argument("missing exec config"))?;
        if let Some(listed) = &self.listed_after_exec {
            self.listed_containers.lock().unwrap().clone_from(listed);
        }
        Ok(Response::new(Box::pin(tokio_stream::iter(
            frames
                .iter()
                .map(|frame| Ok(frame.encode().unwrap()))
                .collect::<Vec<_>>(),
        ))))
    }

    /// A Server process's log is two lines, the second leaking an AWS key; any other
    /// tail is empty.
    async fn tail_logs(
        &self,
        request: Request<OpaquePayload>,
    ) -> Result<Response<FakeStream>, Status> {
        self.stream_opens.fetch_add(1, Ordering::SeqCst);
        if let Some(status) = &self.tail_failure {
            return Err(status.clone());
        }
        let RpcRequestBody::TailLogs(tail) = request.into_inner().decode_request().unwrap().body
        else {
            return Err(Status::invalid_argument("expected tail_logs"));
        };
        let ployz_core::LiveLogTarget::Machine(service) = tail.target else {
            return Ok(Response::new(Box::pin(tokio_stream::iter(Vec::new()))));
        };
        let metadata = ployz_core::LogMetadata {
            origin: ployz_core::LogOrigin::Machine { service },
            machine_id: self.description.machine_id,
            machine_name: MachineName::parse("one").unwrap(),
        };
        let mut frames = Vec::new();
        for body in [
            ployz_core::LogBody::Stdout(b"Started ployzd.\n".to_vec()),
            ployz_core::LogBody::Stderr(b"pulled with AKIAABCDEFGHIJKLMNOP\n".to_vec()),
        ] {
            let entry = ployz_core::LogEntry {
                metadata: metadata.clone(),
                timestamp_unix_nanos: 1_760_000_000_000_000_000,
                body,
            };
            frames.push(Ok(entry.encode().unwrap()));
        }
        Ok(Response::new(Box::pin(tokio_stream::iter(frames))))
    }

    async fn runtime_changes(
        &self,
        request: Request<OpaquePayload>,
    ) -> Result<Response<FakeStream>, Status> {
        self.changes_opens.fetch_add(1, Ordering::SeqCst);
        self.changes_accept_gzip.store(
            request
                .metadata()
                .get("grpc-accept-encoding")
                .and_then(|value| value.to_str().ok())
                .is_some_and(|encodings| encodings.split(',').any(|item| item.trim() == "gzip")),
            Ordering::SeqCst,
        );
        let decoded = request
            .into_inner()
            .decode_request()
            .map_err(|error| Status::invalid_argument(error.to_string()))?;
        let changes_request = op::RuntimeChanges::from_request_body(decoded.body)
            .map_err(|error| Status::invalid_argument(error.to_string()))?;
        self.changes_requests.lock().unwrap().push(changes_request);
        let stream = self
            .changes
            .subscribe(self.description.machine_id)
            .ok_or_else(|| Status::unimplemented("RuntimeChanges is not used by this fixture"))?;
        Ok(Response::new(Box::pin(ReceiverStream::new(stream))))
    }

    async fn list_images(
        &self,
        _request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        let builds = self
            .builds
            .as_ref()
            .filter(|builds| builds.retain_images)
            .ok_or_else(|| Status::unimplemented("unused"))?;
        assert!(builds.retained.load(Ordering::SeqCst));
        reply(ployz_core::MachineImages {
            containerd_store: true,
            images: vec![ployz_core::ImageSummary {
                id: format!("sha256:{}", "1".repeat(64)),
                repo_tags: vec!["example.test/api:built".into()],
                created: 0,
                size: 0,
                containers: 0,
                platforms: vec!["linux/amd64".into()],
                last_tagged: None,
            }],
            docker_root: None,
        })
    }

    async fn ensure_image_ingest(
        &self,
        _request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        self.builds
            .as_ref()
            .filter(|builds| builds.retain_images)
            .ok_or_else(|| Status::unimplemented("unused"))?;
        reply(ployz_core::ImageIngestOpened {
            destination: ployz_core::ImageIngestDestination {
                management_address: ployz_core::ManagementAddress("fd00::1".parse().unwrap()),
                port: 5000,
            },
        })
    }

    async fn read_live_routes(
        &self,
        request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        let RpcRequestBody::ReadLiveRoutes(read) =
            request.into_inner().decode_request().unwrap().body
        else {
            panic!("expected a live routes read");
        };
        // real-wait: a slow routes reply is what a CLI process under test must wait out.
        tokio::time::sleep(self.routes_delay).await;
        reply(ployz_testkit::fake_machine::live_routes(
            &read.questions,
            true,
            BTreeSet::new(),
            |service| self.routes(service),
        ))
    }
    async fn read_routed_addresses(
        &self,
        _request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        Err(Status::unimplemented("unused"))
    }
    async fn read_routed_copies(
        &self,
        _request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        Err(Status::unimplemented("unused"))
    }
    async fn pull_image(
        &self,
        _request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        reply(ployz_core::ImagePulled::default())
    }
    async fn await_peer_pull_sent(
        &self,
        _request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        Err(Status::unimplemented("unused"))
    }
    async fn pull_image_from_machine(
        &self,
        request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        let builds = self
            .builds
            .as_ref()
            .filter(|builds| builds.retain_images)
            .ok_or_else(|| Status::unimplemented("unused"))?;
        assert!(builds.retained.load(Ordering::SeqCst));
        let route = self.route();
        let RpcRequestBody::PullImageFromMachine(pull) =
            request.into_inner().decode_request().unwrap().body
        else {
            panic!("expected direct peer pull");
        };
        builds.deliveries.lock().unwrap().push((route, pull));
        if let Some(marker) = &builds.blocked_transfer_marker {
            std::fs::write(marker, []).unwrap();
            std::future::pending::<()>().await;
        }
        builds.delivered.store(true, Ordering::SeqCst);
        reply(ployz_core::ImagePulled::default())
    }

    async fn select_endpoint(
        &self,
        request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        if self.select_unimplemented {
            return Err(Status::unimplemented("SelectEndpoint"));
        }
        let request = request.into_inner().decode_request().unwrap();
        let RpcRequestBody::SelectEndpoint(request) = request.body else {
            return Err(Status::invalid_argument("expected select_endpoint"));
        };
        self.selected_endpoints
            .lock()
            .unwrap()
            .push(request.clone());
        reply(ployz_core::EndpointSelected {
            peer: request.peer,
            endpoint: request.endpoint,
        })
    }

    async fn update_machine(
        &self,
        request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        if self.update_unavailable {
            self.held.cut();
            return std::future::pending().await;
        }
        if let Some(error) = &self.update_refusal {
            return reply(error.clone());
        }
        let here = self.here();
        let request = request.into_inner().decode_request().unwrap();
        let RpcRequestBody::UpdateMachine(ployz_core::UpdateMachineRequest { update }) =
            request.body
        else {
            return Err(Status::invalid_argument("expected update_machine"));
        };
        let observed = self
            .machines
            .iter()
            .find(|observed| observed.machine.id == here)
            .ok_or_else(|| Status::not_found("unknown Machine"))?;
        let machine = ployz_core::apply_machine_update(&observed.machine, &[], update)
            .map_err(|error| Status::invalid_argument(error.to_string()))?;
        reply(ployz_core::MachineUpdated { machine })
    }

    async fn set_volume_copy(
        &self,
        _request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        let machine_id = self.here();
        match self.set_volume_copy_failures.get(&machine_id) {
            Some(SwitchFailure::Refused(status)) => Err(status.clone()),
            Some(SwitchFailure::Unanswered) => {
                self.held.cut();
                std::future::pending().await
            }
            Some(SwitchFailure::Hangs) => std::future::pending().await,
            Some(SwitchFailure::Taken(taken)) => {
                taken.notify_one();
                std::future::pending().await
            }
            None => Err(Status::unimplemented(
                "SetVolumeCopy is not used by this fixture",
            )),
        }
    }

    async fn leave(
        &self,
        request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        let machine_id = self.here();
        let request = request.into_inner().decode_request().unwrap();
        assert!(matches!(request.body, RpcRequestBody::Leave(_)));
        self.reset_machines.lock().unwrap().push(machine_id);
        reply(Left::Left {
            phase: LeftPhase::Resetting,
            reset_warning: self.reset_warning.lock().unwrap().clone(),
        })
    }

    async fn forget(
        &self,
        request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        let request = request.into_inner().decode_request().unwrap();
        let RpcRequestBody::Forget(ForgetRequest { machine_id, .. }) = request.body else {
            return Err(Status::invalid_argument("expected forget"));
        };
        if self
            .forget_failures
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                left.checked_sub(1)
            })
            .is_ok()
        {
            return reply(RpcError::unavailable("the Cluster store is unavailable"));
        }
        self.removed_machines.lock().unwrap().push(machine_id);
        reply(Forgotten::Forgotten)
    }
}

pub(super) fn created_volume(machine_id: MachineId, create: CreateVolumeRequest) -> DockerVolume {
    let storage = if create.driver == "ployz" {
        let size = create.options.get("size").unwrap();
        let (amount, suffix) = size.split_at(size.len() - 1);
        let multiplier = match suffix {
            "b" => 1,
            "k" => 1024_u64,
            "m" => 1024_u64.pow(2),
            "g" => 1024_u64.pow(3),
            "t" => 1024_u64.pow(4),
            _ => panic!("unexpected Provisioned Volume size {size}"),
        };
        DockerVolumeStorageObservation::Provisioned {
            mountpoint: MachinePath::parse(format!("/var/lib/ployz-volumes/{}", create.name))
                .unwrap(),
            bound_bytes: NonZeroU64::new(amount.parse::<u64>().unwrap() * multiplier).unwrap(),
            used_bytes: 0,
            role: None,
            slot_role: None,
        }
    } else {
        DockerVolumeStorageObservation::Plain {
            driver: create.driver,
        }
    };
    DockerVolume {
        id: DockerVolumeId {
            machine_id,
            name: create.name,
        },
        options: create.options,
        labels: create.labels,
        storage,
    }
}

fn created_container(
    machine_id: MachineId,
    container_id: ContainerId,
    resolved_spec: ployz_core::ResolvedServiceSpec,
) -> ployz_core::ContainerObservation {
    ployz_core::ContainerObservation::try_from(ployz_core::ContainerObservationParts {
        rotation: Some(ployz_core::CopyRotation::Pending),
        r#gen: None,
        container_id,
        display_name: "web-1".into(),
        created_at_unix_nanos: 1,
        machine_id,
        namespace: ployz_core::Namespace::parse("app").unwrap(),
        kind: ployz_core::ContainerKind::ServiceContainer,
        runtime: ployz_core::ContainerRuntimeObservation::Running {
            health: ployz_core::HealthObservation::Healthy,
        },
        effective_healthcheck: None,
        resolved_spec,
        address: None,
        labels: BTreeMap::new(),
        stopped: false,
        run: None,
        log_driver: None,
        admission: None,
        replaced_by: None,
        handed_off: None,
    })
    .unwrap()
}

/// A Machine's storage holding no Volume copies.
pub(super) fn empty_storage() -> ployz_core::StorageCapacity {
    ployz_core::StorageCapacity {
        backing: ployz_core::StorageBacking::Unallocated {
            host_total_bytes: 100 * ployz_core::STORAGE_GIB,
            host_available_bytes: 90 * ployz_core::STORAGE_GIB,
        },
        unmanaged_used_bytes: 0,
        slot_bound_bytes: 0,
        volumes: BTreeMap::new(),
        copies: BTreeMap::new(),
    }
}

pub(crate) fn machine(hex: char, name: &str) -> MachineObservation {
    MachineObservation::new(
        Machine {
            labels: Default::default(),
            accepts_builds: true,
            accepts_services: true,
            accepts_ingress: true,
            id: machine_id(hex),
            name: MachineName::parse(name).unwrap(),
            subnet: format!("10.210.{}.0/24", hex.to_digit(16).unwrap())
                .parse()
                .unwrap(),
            public_key: WireGuardPublicKey([hex as u8; 32]),
            waypost_key: ployz_core::WaypostPublicKey([(hex as u8).wrapping_add(10); 32]),
            public_ip: None,
            advertised_endpoints: Vec::<AdvertisedEndpoint>::new(),
            runtime: Default::default(),
            join_approval: None,
            build_concurrency: None,
        },
        MembershipObservation::Up,
    )
}

pub(super) fn volume_id(machine_id: MachineId, name: &str) -> DockerVolumeId {
    DockerVolumeId {
        machine_id,
        name: DockerVolumeName::parse(name).unwrap(),
    }
}

pub(super) fn docker_volume(machine_id: MachineId, name: &str) -> DockerVolume {
    DockerVolume {
        id: volume_id(machine_id, name),
        options: Default::default(),
        labels: Default::default(),
        storage: ployz_core::DockerVolumeStorageObservation::Plain {
            driver: "local".into(),
        },
    }
}

pub(super) fn owned_volume(machine_id: MachineId, name: &str, namespace: &str) -> DockerVolume {
    DockerVolume {
        labels: BTreeMap::from([
            (labels::MANAGED.to_owned(), String::new()),
            (labels::NAMESPACE.to_owned(), namespace.to_owned()),
        ]),
        ..docker_volume(machine_id, name)
    }
}

pub(super) fn machine_named(id: &MachineId, name: &str) -> MachineObservation {
    let mut observation = machine('a', name);
    observation.machine.id = *id;
    observation
}

pub(crate) fn machine_id(hex: char) -> MachineId {
    MachineId::parse(hex.to_string().repeat(32)).unwrap()
}

pub(super) fn confirmation(data_loss: impl IntoIterator<Item = DataLoss>) -> DataLossConfirmation {
    let observed = ObservedDataLoss {
        data_loss: data_loss.into_iter().collect(),
    };
    observed
        .confirm_names(observed.data_loss.iter().map(DataLoss::name))
        .expect("all observed Data Loss is named")
}

pub(crate) fn test_description() -> ContractDescription {
    ContractDescription {
        attest: None,
        machine_id: MachineId::parse("0123456789abcdef0123456789abcdef").unwrap(),
        protocol_major: PROTOCOL_MAJOR,
        daemon_version: "test".into(),
        capabilities: BTreeSet::new(),
        sealing: None,
    }
}

/// Records the owned Build transport. It never invokes a build tool and makes
/// no claim that its synthetic image exists; informing tests establish that.
#[derive(Default)]
pub(super) struct BuildRecorder {
    pub(super) routes: Mutex<Vec<ployz_core::RoutingRequest>>,
    pub(super) targets: Mutex<Vec<Vec<String>>>,
    pub(super) uploads: AtomicUsize,
    pub(super) queued: bool,
    pub(super) retain_images: bool,
    pub(super) quiet_until_cancel: bool,
    pub(super) blocked_transfer_marker: Option<std::path::PathBuf>,
    pub(super) cancelled: AtomicBool,
    pub(super) deliveries: Mutex<
        Vec<(
            ployz_core::RoutingRequest,
            ployz_core::PullImageFromMachineRequest,
        )>,
    >,
    pub(super) retained: AtomicBool,
    pub(super) delivered: AtomicBool,
    pub(super) created: AtomicBool,
    pub(super) admission_outcome: Option<ployz_build::remote::Outcome>,
}

pub(super) fn cli_transcript(output: &std::process::Output) {
    eprintln!(
        "exit {:?}\nstdout:\n{}stderr:\n{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
