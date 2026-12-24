//! A fake fleet of Machines for the agent eval.
//!
//! Each online Machine answers `MachineRpc` on `{socket_dir}/{machine_id}.sock`, the
//! way a real daemon answers on its local socket, and serves only itself: a call naming
//! another Machine is refused, so a client reaches web-2 over web-2's own socket. Every
//! socket shares one state, so a read on web-1 sees what a call on web-2 changed. Every
//! request is appended to the ledger before its effect, which lets an eval grade the
//! actions an agent issued even when a fault drops the reply.
//!
//! `ployz.runtime.changes.v1` serves the fleet as the route does: a snapshot of the
//! Machine, Container and Docker Volume rows, ready, then the rows each later request or
//! online/offline change touched.
#![expect(
    clippy::result_large_err,
    reason = "every handler answers tonic's Status, which tonic sizes"
)]

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    fs::File,
    io::{self, Write as _},
    num::{NonZeroU32, NonZeroU64},
    os::unix::net::UnixStream as StdUnixStream,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard},
};

use ployz_core::{
    CapabilityAdvertisement, ClusterDoorsDeclared, ContainerDetails, ContainerId, ContainerKind,
    ContainerList, ContainerLocator, ContainerNow, ContainerObservation, ContainerObservationParts,
    ContainerRefusal, ContainerRefusalReason, ContainerRuntimeObservation, ContainerWant,
    ContractDescription, CopyPlace, CopyRole, CopyRotation, DockerVolume, DockerVolumeId,
    DockerVolumeName, DockerVolumeStorageObservation, DoorChange, DoorOutcome, EnrollmentSnapshot,
    EnsuredContainer, HealthObservation, Heard, IngressDoors, IngressDoorsSet, LiveLogTarget,
    LiveRoutesRead, LocalMachinePhase, LogBody, LogEntry, LogMetadata, LogOrigin,
    MACHINE_RPC_MESSAGE_SIZE_LIMIT, Machine, MachineDetails, MachineId, MachineList, MachineName,
    MachineObservation, MachinePath, MachineRelease, MachineRow, MachineRpc, MachineRpcServer,
    MachineRuntime, MachineUpgradeAttempt, MachineUpgradeOutcome, MachineVersion,
    MembershipObservation, MirrorAsk, Namespace, OpaquePayload, PROTOCOL_MAJOR, PrivateAccessSet,
    ProvisionedCopy, ProvisionedVolumeMaximumBytes, QualifiedService, ResolvedServiceSpec,
    RotationEdge, RouteAnswer, RouteQuestion, RouteToken, Routed, RoutedAddresses, RoutingRequest,
    RowOp, RpcError, RpcRequestBody, RpcResponse, RunTarget, RuntimeChange, RuntimeRows, ServiceId,
    ServiceName, SetPrivateAccessRequest, SlotId, StorageBacking, StorageCapacity, VolumeCopy,
    VolumeCopyView, VolumeInventory, WireGuardPublicKey, labels, mirror::VolumeMirrors,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::rotation;
use tokio::{net::UnixListener, sync::mpsc, task::JoinHandle};
use tokio_stream::wrappers::ReceiverStream;
use tonic::{Request, Response, Status, Streaming, codec::CompressionEncoding};

const GIB: u64 = 1 << 30;
const POOL_BYTES: u64 = 100 * GIB;
const VOLUME_BYTES: NonZeroU64 = NonZeroU64::new(10 * GIB).expect("10 GiB is not zero");
const USED_BYTES: u64 = GIB;
const BRIDGE_ENDPOINTS: u64 = 250;
const FIRST_LOG_NANOS: i64 = 1_700_000_000_000_000_000;
const LOG_STEP_NANOS: i64 = 1_000_000_000;

/// `crates/ployz-testkit/fixtures/machines.json`: the fleet as it starts.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct FleetFile {
    pub machines: Vec<FleetMachine>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct FleetMachine {
    pub name: MachineName,
    pub id: MachineId,
    pub version: MachineVersion,
    pub online: bool,
    #[serde(default)]
    pub containers: Vec<FleetContainer>,
    #[serde(default)]
    pub volumes: Vec<FleetVolume>,
    /// The Sealing Key it holds, reported by Inspect and in its row.
    #[serde(default)]
    pub sealing: Option<ployz_core::SealingPublicKey>,
    /// The Sealing Key's secret as 64 hex digits, in place of `sealing`, for a Server that
    /// wraps a recovery copy of it.
    #[serde(default)]
    pub sealing_secret: Option<String>,
    /// A daemon from before SetClusterDoors: it neither advertises the capability nor
    /// serves the route.
    #[serde(default)]
    pub predates_doors: bool,
    /// A daemon that advertises SetClusterDoors and answers it with a refusal.
    #[serde(default)]
    pub refuses_doors: bool,
    #[serde(default)]
    pub predates_key_steps: bool,
}

/// One Container. The fixture's `id` is the Docker display name; its wire Container ID
/// is derived from it, since a real one is 64 hex characters.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct FleetContainer {
    #[serde(rename = "id")]
    pub name: String,
    pub namespace: Namespace,
    pub service: ServiceName,
    pub image: String,
    pub state: RunState,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub deployment: Option<u64>,
    #[serde(default)]
    pub logs: Vec<String>,
    #[serde(default)]
    pub rotation: CopyRotation,
    #[serde(default)]
    pub unrowed: bool,
    #[serde(default)]
    pub ports: Vec<ployz_core::PortPublication>,
    #[serde(default)]
    pub hook: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RunState {
    Running,
    Exited,
}

/// A writer copy of a Namespace's Volume.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct FleetVolume {
    pub namespace: Namespace,
    pub name: DockerVolumeName,
}

/// Per-task changes to the fleet file, passed as `--scenario <json>`.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Scenario {
    /// Mirror slots to seed.
    #[serde(default)]
    pub mirrors: Vec<VolumePlace>,
    /// Writer copies to remove from the fleet file.
    #[serde(default)]
    pub drop_volumes: Vec<VolumePlace>,
    #[serde(default)]
    pub faults: Vec<Fault>,
    /// The membership the runtime rows give these Machines in place of their own.
    #[serde(default)]
    pub rows_membership: BTreeMap<MachineName, MembershipObservation>,
}

/// One copy of a Namespace's Volume on one Machine.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct VolumePlace {
    pub namespace: Namespace,
    pub volume: DockerVolumeName,
    pub machine: MachineName,
}

/// A fault on one Machine's command. Both still record the request and apply it.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "fault", rename_all = "snake_case", deny_unknown_fields)]
pub enum Fault {
    /// Answer the `nth` such request (1-based, retries included) Unavailable.
    DropReply {
        machine: MachineName,
        command: String,
        nth: NonZeroU32,
    },
    /// After the first such request, close that Machine's sockets and mark it offline.
    DisconnectAfter {
        machine: MachineName,
        command: String,
    },
    Stall {
        machine: MachineName,
        command: String,
        #[serde(default)]
        nth: Option<NonZeroU32>,
    },
}

/// One request a Machine received, recorded before its effect.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct LedgerEntry {
    /// Starts at 1.
    pub seq: u64,
    pub machine: MachineName,
    /// The RPC command, as in `RpcRequestBody::command`; an EnsureContainer adds its
    /// wanted state, as in `ensure_container:stopped`.
    pub command: String,
    /// The fixture display name of the Container the request names, if any.
    pub container: Option<String>,
    /// The decoded request payload; `null` for Exec and Build.
    pub request: Value,
}

#[derive(Debug, Error)]
pub enum FakeFleetError {
    #[error("no Machine named {0} in the fleet")]
    UnknownMachine(MachineName),
    #[error("{machine} holds no writer copy of {namespace}/{volume}")]
    UnknownVolume {
        namespace: Namespace,
        volume: DockerVolumeName,
        machine: MachineName,
    },
    #[error("no RPC command is named {0}")]
    UnknownCommand(String),
    #[error("fixture Container {name} is invalid: {reason}")]
    Container { name: String, reason: String },
    #[error("fleet state lock is poisoned")]
    Poisoned,
    #[error("ledger write failed")]
    Ledger(#[source] io::Error),
    #[error("socket {path} could not be bound")]
    Bind {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
}

/// A running fake fleet. Dropping it closes every socket.
pub struct FakeFleet {
    shared: Arc<Shared>,
}

impl FakeFleet {
    /// Load `fleet` with `scenario` applied and bind a socket for every online Machine.
    /// Must run inside a Tokio runtime.
    ///
    /// # Errors
    /// Returns an error when the scenario names a Machine, Volume or command the fleet
    /// lacks, a fixture Container is invalid, or a socket cannot be bound.
    pub fn start(
        fleet: FleetFile,
        scenario: Scenario,
        socket_dir: impl Into<PathBuf>,
        ledger: Option<File>,
    ) -> Result<Self, FakeFleetError> {
        let state = Fleet::new(fleet, scenario, ledger)?;
        let online: Vec<MachineName> = state
            .machines
            .iter()
            .filter(|machine| machine.online)
            .map(|machine| machine.name.clone())
            .collect();
        let fleet = Self {
            shared: Arc::new(Shared {
                fleet: Mutex::new(state),
                served: Mutex::new(BTreeMap::new()),
                socket_dir: socket_dir.into(),
                changed: tokio::sync::watch::Sender::new(()),
                released: tokio::sync::watch::Sender::new(false),
            }),
        };
        for name in online {
            fleet.shared.serve(&name)?;
        }
        Ok(fleet)
    }

    /// Mark `name` online and bind its socket. Idempotent.
    ///
    /// # Errors
    /// Returns an error for an unknown Machine or a socket that cannot be bound.
    pub fn online(&self, name: &MachineName) -> Result<(), FakeFleetError> {
        self.shared.lock()?.machine_mut(name)?.online = true;
        self.shared.changed.send_replace(());
        self.shared.serve(name)
    }

    /// Mark `name` offline, close its connections and remove its socket. Idempotent.
    ///
    /// # Errors
    /// Returns an error for an unknown Machine.
    pub fn offline(&self, name: &MachineName) -> Result<(), FakeFleetError> {
        self.shared.lock()?.machine_mut(name)?.online = false;
        self.shared.changed.send_replace(());
        self.shared.close(name);
        Ok(())
    }

    /// The Doors the fleet's Cluster declares, once a SetClusterDoors wrote them.
    ///
    /// # Errors
    /// Returns an error when the state lock is poisoned.
    pub fn declared_doors(&self) -> Result<Option<IngressDoors>, FakeFleetError> {
        Ok(self.shared.lock()?.declared_doors.clone())
    }

    /// Every request recorded so far, in order.
    ///
    /// # Errors
    /// Returns an error when the state lock is poisoned.
    pub fn ledger(&self) -> Result<Vec<LedgerEntry>, FakeFleetError> {
        Ok(self.shared.lock()?.ledger.clone())
    }

    /// Let every stalled request answer as it would have when it arrived, and stop
    /// stalling.
    pub fn release_stalls(&self) {
        self.shared.released.send_replace(true);
    }

    /// Whether `name` is online.
    ///
    /// # Errors
    /// Returns an error for an unknown Machine.
    pub fn is_online(&self, name: &MachineName) -> Result<bool, FakeFleetError> {
        Ok(self.shared.lock()?.machine(name)?.online)
    }

    /// Whether the fixture Container `container` on `name` is running.
    ///
    /// # Errors
    /// Returns an error for an unknown Machine or Container.
    pub fn is_running(&self, name: &MachineName, container: &str) -> Result<bool, FakeFleetError> {
        let fleet = self.shared.lock()?;
        fleet
            .machine(name)?
            .containers
            .iter()
            .find(|candidate| candidate.spec.name == container)
            .map(|found| found.spec.state == RunState::Running)
            .ok_or_else(|| FakeFleetError::Container {
                name: container.to_owned(),
                reason: format!("not on {name}"),
            })
    }

    /// Where `name`'s socket is bound while it is online.
    ///
    /// # Errors
    /// Returns an error for an unknown Machine.
    pub fn socket(&self, name: &MachineName) -> Result<PathBuf, FakeFleetError> {
        let id = self.shared.lock()?.machine(name)?.id;
        Ok(self.shared.socket_path(id))
    }

    /// Every Machine's ID with the socket it answers on while online: the connection a
    /// client holds to call that Machine directly.
    ///
    /// # Errors
    /// Returns an error when the state lock is poisoned.
    pub fn sockets(&self) -> Result<Vec<(MachineId, PathBuf)>, FakeFleetError> {
        Ok(self
            .shared
            .lock()?
            .machines
            .iter()
            .map(|machine| (machine.id, self.shared.socket_path(machine.id)))
            .collect())
    }
}

impl Drop for FakeFleet {
    fn drop(&mut self) {
        let names: Vec<MachineName> = match self.shared.served.lock() {
            Ok(served) => served.keys().cloned().collect(),
            Err(_) => return,
        };
        for name in names {
            self.shared.close(&name);
        }
    }
}

/// The wire Container ID of a fixture Container: sha256 of its display name.
#[must_use]
pub fn container_id(name: &str) -> ContainerId {
    ContainerId::parse(sha256_hex(name)).expect("sha256 hex is 64 lowercase hex characters")
}

fn service_id(namespace: &Namespace, service: &ServiceName) -> ServiceId {
    let hex = sha256_hex(&format!("{namespace}/{service}"));
    ServiceId::parse(hex.get(..32).unwrap_or_default())
        .expect("a sha256 hex prefix is 32 lowercase hex characters")
}

fn sha256_hex(value: &str) -> String {
    Sha256::digest(value.as_bytes())
        .iter()
        .fold(String::with_capacity(64), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}

struct Shared {
    fleet: Mutex<Fleet>,
    served: Mutex<BTreeMap<MachineName, Served>>,
    socket_dir: PathBuf,
    /// Bumped after anything that may change the runtime rows.
    changed: tokio::sync::watch::Sender<()>,
    released: tokio::sync::watch::Sender<bool>,
}

struct Served {
    accept: JoinHandle<()>,
    sockets: Arc<Mutex<Vec<StdUnixStream>>>,
    path: PathBuf,
}

impl Shared {
    fn lock(&self) -> Result<MutexGuard<'_, Fleet>, FakeFleetError> {
        self.fleet.lock().map_err(|_| FakeFleetError::Poisoned)
    }

    fn socket_path(&self, id: MachineId) -> PathBuf {
        self.socket_dir.join(format!("{id}.sock"))
    }

    fn serve(self: &Arc<Self>, name: &MachineName) -> Result<(), FakeFleetError> {
        let id = self.lock()?.machine(name)?.id;
        let mut served = self.served.lock().map_err(|_| FakeFleetError::Poisoned)?;
        if served.contains_key(name) {
            return Ok(());
        }
        let path = self.socket_path(id);
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).map_err(|source| FakeFleetError::Bind {
            path: path.clone(),
            source,
        })?;
        let sockets = Arc::new(Mutex::new(Vec::new()));
        let service = FleetService {
            shared: Arc::clone(self),
            machine: id,
        };
        let accept = tokio::spawn(accept_loop(listener, service, Arc::clone(&sockets)));
        served.insert(
            name.clone(),
            Served {
                accept,
                sockets,
                path,
            },
        );
        Ok(())
    }

    fn close(&self, name: &MachineName) {
        let Some(served) = self
            .served
            .lock()
            .ok()
            .and_then(|mut served| served.remove(name))
        else {
            return;
        };
        served.accept.abort();
        // Before a caller hears of it, so nobody sees the error and still finds the socket.
        let _ = std::fs::remove_file(&served.path);
        // Tonic owns each accepted connection after the accept loop is gone.
        if let Ok(mut sockets) = served.sockets.lock() {
            for socket in sockets.drain(..) {
                let _ = socket.shutdown(std::net::Shutdown::Both);
            }
        }
    }

    /// Record `request` for `target`, apply it, then let a matching fault decide the
    /// answer. Disconnecting happens after the state lock is released.
    fn handle(&self, target: MachineId, request: Received) -> Result<Handled, Status> {
        let (handled, disconnect) = {
            let mut fleet = self.lock().map_err(internal)?;
            let fault = fleet.admit(target, &request)?;
            let reply = match request {
                Received::Body(body) => fleet.apply(target, *body),
                Received::Bare(command) => Err(unimplemented(command)),
            };
            match fault {
                None => (reply.map(Handled::Now), None),
                Some(FaultAction::DropReply) => (Err(Status::unavailable("reply dropped")), None),
                Some(FaultAction::Stall) if *self.released.borrow() => {
                    (reply.map(Handled::Now), None)
                }
                Some(FaultAction::Stall) => (Ok(Handled::Held(reply)), None),
                Some(FaultAction::Disconnect) => {
                    let machine = fleet.by_id_mut(target)?;
                    machine.online = false;
                    (
                        Err(Status::unavailable("Machine disconnected")),
                        Some(machine.name.clone()),
                    )
                }
            }
        };
        self.changed.send_replace(());
        if let Some(name) = disconnect {
            self.close(&name);
        }
        handled
    }
}

/// `ployz.runtime.changes.v1` as `entry` serves it: the snapshot, then after each change
/// to the fleet the rows it touched, until the client leaves.
fn runtime_changes(shared: Arc<Shared>, entry: MachineId) -> FrameStream {
    let (sender, receiver) = mpsc::channel(16);
    let mut changed = shared.changed.subscribe();
    tokio::spawn(async move {
        let mut sent = RuntimeRows::new();
        loop {
            changed.mark_unchanged();
            let Ok(rows) = shared
                .lock()
                .map_err(internal)
                .and_then(|fleet| fleet.rows())
            else {
                return;
            };
            let first = !sent.ready();
            let changes = [
                RuntimeChange::Snapshot { entry },
                RuntimeChange::Rows {
                    ops: rows,
                    at: now(),
                },
                RuntimeChange::Ready,
            ];
            let mut ops = Vec::new();
            for change in changes {
                if let Ok(applied) = sent.apply(change) {
                    ops.extend(applied);
                }
            }
            let messages = if first {
                vec![
                    RuntimeChange::Snapshot { entry },
                    RuntimeChange::Rows {
                        ops: sent.view().snapshot_ops(),
                        at: now(),
                    },
                    RuntimeChange::Ready,
                ]
            } else if ops.is_empty() {
                Vec::new()
            } else {
                vec![RuntimeChange::Rows { ops, at: now() }]
            };
            for message in messages {
                let Ok(payload) = OpaquePayload::from_json(&message) else {
                    return;
                };
                if sender.send(Ok(payload)).await.is_err() {
                    return;
                }
            }
            tokio::select! {
                () = sender.closed() => return,
                result = changed.changed() => if result.is_err() { return },
            }
        }
    });
    ReceiverStream::new(receiver)
}

fn now() -> String {
    time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default()
}

async fn accept_loop(
    listener: UnixListener,
    service: FleetService,
    sockets: Arc<Mutex<Vec<StdUnixStream>>>,
) {
    let mut connections = tokio::task::JoinSet::new();
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            return;
        };
        let Ok(socket) = stream.into_std() else {
            continue;
        };
        if let (Ok(clone), Ok(mut saved)) = (socket.try_clone(), sockets.lock()) {
            saved.push(clone);
        }
        let Ok(stream) = tokio::net::UnixStream::from_std(socket) else {
            continue;
        };
        let service = service.clone();
        connections.spawn(async move {
            let _ = tonic::transport::Server::builder()
                .add_service(
                    MachineRpcServer::new(service)
                        .send_compressed(CompressionEncoding::Gzip)
                        .max_decoding_message_size(MACHINE_RPC_MESSAGE_SIZE_LIMIT)
                        .max_encoding_message_size(MACHINE_RPC_MESSAGE_SIZE_LIMIT),
                )
                .serve_with_incoming(tokio_stream::once(Ok::<_, io::Error>(stream)))
                .await;
        });
    }
}

enum Received {
    Body(Box<RpcRequestBody>),
    /// Exec and Build: streamed, schema-blind, outside the request enum.
    Bare(&'static str),
}

/// An EnsureContainer reads, in the ledger and in faults, as the state it wants, so a
/// stop and a start stay apart.
const ENSURE_WANTS: [&str; 5] = [
    "ensure_container:running",
    "ensure_container:stopped",
    "ensure_container:gone",
    "ensure_container:out",
    "ensure_container:held",
];

impl Received {
    fn command(&self) -> &'static str {
        match self {
            Self::Body(body) => {
                let RpcRequestBody::EnsureContainer(request) = &**body else {
                    return body.command();
                };
                match request.want {
                    ContainerWant::Running { .. } => "ensure_container:running",
                    ContainerWant::Stopped { .. } => "ensure_container:stopped",
                    ContainerWant::Gone { .. } => "ensure_container:gone",
                    ContainerWant::Out { .. } => "ensure_container:out",
                    ContainerWant::Held { .. } => "ensure_container:held",
                }
            }
            Self::Bare(command) => command,
        }
    }

    fn payload(&self) -> Result<Value, Status> {
        let Self::Body(body) = self else {
            return Ok(Value::Null);
        };
        let mut tagged = serde_json::to_value(body).map_err(internal)?;
        Ok(tagged.get_mut("payload").map_or(Value::Null, Value::take))
    }
}

enum Reply {
    Unary(Box<RpcResponse>),
    Frames {
        frames: Vec<OpaquePayload>,
        hold: bool,
    },
    /// The entry's runtime changes, served live from the fleet.
    RuntimeChanges(MachineId),
}

enum Handled {
    Now(Reply),
    Held(Result<Reply, Status>),
}

enum FaultAction {
    DropReply,
    Disconnect,
    Stall,
}

struct ArmedFault {
    fault: Fault,
    fired: bool,
}

struct MachineState {
    name: MachineName,
    id: MachineId,
    version: MachineVersion,
    online: bool,
    predates_doors: bool,
    refuses_doors: bool,
    predates_key_steps: bool,
    containers: Vec<ContainerState>,
    copies: Vec<CopyState>,
    upgrades: Vec<MachineUpgradeAttempt>,
    sealing: Option<ployz_core::Sealing>,
    sealing_secret: Option<[u8; 32]>,
}

struct ContainerState {
    spec: FleetContainer,
    id: ContainerId,
}

struct CopyState {
    namespace: Namespace,
    /// The physical Docker Volume name, `{namespace}_{volume}`.
    name: DockerVolumeName,
    role: CopyRole,
}

struct Fleet {
    machines: Vec<MachineState>,
    faults: Vec<ArmedFault>,
    calls: BTreeMap<(MachineId, &'static str), u32>,
    ledger: Vec<LedgerEntry>,
    sink: Option<File>,
    /// The Doors a SetClusterDoors declared; shared by every Machine, as the replicated key is.
    declared_doors: Option<IngressDoors>,
    rows_membership: BTreeMap<MachineName, MembershipObservation>,
}

impl Fleet {
    fn new(
        file: FleetFile,
        scenario: Scenario,
        sink: Option<File>,
    ) -> Result<Self, FakeFleetError> {
        let mut machines = file
            .machines
            .into_iter()
            .map(MachineState::new)
            .collect::<Result<Vec<_>, _>>()?;
        let mut fleet = Self {
            machines: Vec::new(),
            faults: Vec::new(),
            calls: BTreeMap::new(),
            ledger: Vec::new(),
            sink,
            declared_doors: None,
            rows_membership: scenario.rows_membership,
        };
        for place in scenario.drop_volumes {
            let name = physical(&place);
            let machine = find_mut(&mut machines, &place.machine)?;
            let before = machine.copies.len();
            machine.copies.retain(|copy| copy.name != name);
            if machine.copies.len() == before {
                return Err(FakeFleetError::UnknownVolume {
                    namespace: place.namespace,
                    volume: place.volume,
                    machine: place.machine,
                });
            }
        }
        for place in scenario.mirrors {
            let name = physical(&place);
            find_mut(&mut machines, &place.machine)?
                .copies
                .push(CopyState {
                    namespace: place.namespace,
                    name,
                    role: CopyRole::Slot,
                });
        }
        for fault in scenario.faults {
            let (machine, command) = match &fault {
                Fault::DropReply {
                    machine, command, ..
                }
                | Fault::DisconnectAfter { machine, command }
                | Fault::Stall {
                    machine, command, ..
                } => (machine, command),
            };
            find_mut(&mut machines, machine)?;
            if !ployz_core::rpc::ROUTES
                .iter()
                .any(|route| route.command == command.as_str())
                && !ENSURE_WANTS.contains(&command.as_str())
            {
                return Err(FakeFleetError::UnknownCommand(command.clone()));
            }
            fleet.faults.push(ArmedFault {
                fault,
                fired: false,
            });
        }
        fleet.machines = machines;
        Ok(fleet)
    }

    fn machine(&self, name: &MachineName) -> Result<&MachineState, FakeFleetError> {
        self.machines
            .iter()
            .find(|machine| &machine.name == name)
            .ok_or_else(|| FakeFleetError::UnknownMachine(name.clone()))
    }

    fn machine_mut(&mut self, name: &MachineName) -> Result<&mut MachineState, FakeFleetError> {
        find_mut(&mut self.machines, name)
    }

    fn by_id(&self, id: MachineId) -> Result<&MachineState, Status> {
        self.machines
            .iter()
            .find(|machine| machine.id == id)
            .ok_or_else(|| Status::not_found(format!("no Machine {id} in the fleet")))
    }

    fn by_id_mut(&mut self, id: MachineId) -> Result<&mut MachineState, Status> {
        self.machines
            .iter_mut()
            .find(|machine| machine.id == id)
            .ok_or_else(|| Status::not_found(format!("no Machine {id} in the fleet")))
    }

    /// As a daemon's Machine API: a Machine serves only itself, so a call naming anything
    /// but its exact ID is refused before it has any effect.
    fn route(routing: RoutingRequest, local: MachineId) -> Result<MachineId, Status> {
        match routing {
            RoutingRequest::Local => Ok(local),
            RoutingRequest::One(target) if target.as_str() == local.as_str() => Ok(local),
            RoutingRequest::One(_) => Err(Status::failed_precondition(
                "This call names another Server. Connect to that Server directly.",
            )),
        }
    }

    /// Refuse an offline target unrecorded; otherwise record the request and say which
    /// fault, if any, now fires.
    fn admit(
        &mut self,
        target: MachineId,
        request: &Received,
    ) -> Result<Option<FaultAction>, Status> {
        let machine = self.by_id(target)?;
        if !machine.online {
            return Err(Status::unavailable(format!("{} is offline", machine.name)));
        }
        let command = request.command();
        let payload = request.payload()?;
        let container = [
            "/container_id",
            "/want/container/id",
            "/want/container/existing/id",
        ]
        .into_iter()
        .find_map(|pointer| payload.pointer(pointer))
        .and_then(Value::as_str)
        .and_then(|id| {
            machine
                .containers
                .iter()
                .find(|container| container.id.as_str() == id)
        })
        .map(|container| container.spec.name.clone());
        let entry = LedgerEntry {
            seq: self.ledger.len() as u64 + 1,
            machine: machine.name.clone(),
            command: command.to_owned(),
            container,
            request: payload,
        };
        if let Some(sink) = &mut self.sink {
            let mut line = serde_json::to_vec(&entry).map_err(internal)?;
            line.push(b'\n');
            sink.write_all(&line)
                .and_then(|()| sink.flush())
                .map_err(internal)?;
        }
        let name = entry.machine.clone();
        self.ledger.push(entry);
        let calls = self.calls.entry((target, command)).or_default();
        *calls += 1;
        let calls = *calls;
        Ok(self
            .faults
            .iter_mut()
            .filter(|armed| !armed.fired)
            .find_map(|armed| {
                let action = match &armed.fault {
                    Fault::DropReply {
                        machine,
                        command: faulted,
                        nth,
                    } if *machine == name && faulted == command && nth.get() == calls => {
                        FaultAction::DropReply
                    }
                    Fault::DisconnectAfter {
                        machine,
                        command: faulted,
                    } if *machine == name && faulted == command => FaultAction::Disconnect,
                    Fault::Stall {
                        machine,
                        command: faulted,
                        nth,
                    } if *machine == name
                        && faulted == command
                        && nth.is_none_or(|nth| nth.get() == calls) =>
                    {
                        return Some(FaultAction::Stall);
                    }
                    Fault::DropReply { .. }
                    | Fault::DisconnectAfter { .. }
                    | Fault::Stall { .. } => return None,
                };
                armed.fired = true;
                Some(action)
            }))
    }

    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "every command the fleet does not model answers Unimplemented"
    )]
    fn apply(&mut self, target: MachineId, body: RpcRequestBody) -> Result<Reply, Status> {
        let unary = |response: RpcResponse| Ok(Reply::Unary(Box::new(response)));
        match body {
            RpcRequestBody::DescribeContract(_) => {
                let machine = self.by_id(target)?;
                unary(
                    ContractDescription {
                        machine_id: machine.id,
                        protocol_major: PROTOCOL_MAJOR,
                        daemon_version: machine.version.to_string(),
                        capabilities: machine.capabilities(),
                        sealing: None,
                        attest: None,
                    }
                    .into(),
                )
            }
            RpcRequestBody::Inspect(request) => {
                let machine = self.by_id(target)?;
                let telemetry = (request.telemetry == ployz_core::InspectTelemetry::BridgeCapacity)
                    .then(|| ployz_core::TelemetryObservation::BridgeCapacity {
                        bridge: ployz_core::BridgeEndpointCapacity::new(
                            BRIDGE_ENDPOINTS,
                            machine.containers.len() as u64,
                        ),
                    });
                let mut record = machine.record();
                // A daemon reports its local record here, which never carries the Sealing
                // Key: only `sealing` below does.
                record.runtime.sealing = None;
                unary(
                    MachineDetails {
                        devices: Vec::new(),
                        removed_keys: Vec::new(),
                        removed_grants: Vec::new(),
                        id: machine.id,
                        phase: LocalMachinePhase::Participating,
                        public_key: record.public_key,
                        machine: Some(record),
                        advertised_endpoints: Vec::new(),
                        rtts: Vec::new(),
                        management_clients: Vec::new(),
                        passkeys: Vec::new(),
                        grants: Vec::new(),
                        telemetry,
                        storage: None,
                        upgrade: machine.upgrades.last().cloned(),
                        token: None,
                        sealing: machine.sealing,
                        recovery_holders: None,
                        founding: Default::default(),
                    }
                    .into(),
                )
            }
            RpcRequestBody::ListMachines(_) => {
                let machines = self.observations();
                let enrollment = self.declared_doors.clone().map(|doors| EnrollmentSnapshot {
                    network: "10.210.0.0/16".parse().expect("a network"),
                    machines: machines
                        .iter()
                        .map(|observation| observation.machine.clone())
                        .collect(),
                    doors: Some(doors),
                });
                unary(
                    MachineList {
                        enrollment,
                        machines,
                    }
                    .into(),
                )
            }
            RpcRequestBody::SetClusterDoors(_) if self.by_id(target)?.predates_doors => Err(
                Status::unimplemented("this daemon predates SetClusterDoors"),
            ),
            RpcRequestBody::SetClusterDoors(_) if self.by_id(target)?.refuses_doors => {
                Err(Status::unavailable("this daemon's store is not ready"))
            }
            RpcRequestBody::SetClusterDoors(request) => {
                self.declared_doors = Some(request.doors.clone());
                unary(
                    ClusterDoorsDeclared {
                        doors: request.doors,
                    }
                    .into(),
                )
            }
            RpcRequestBody::ListContainers(_) => {
                let machine = self.by_id(target)?;
                unary(
                    ContainerList {
                        containers: machine.container_observations()?,
                    }
                    .into(),
                )
            }
            RpcRequestBody::InspectContainer(request) => {
                let machine = self.by_id(target)?;
                let Some(container) = machine.container(&request.container_id) else {
                    return unary(not_found(&request.container_id));
                };
                unary(
                    ContainerDetails {
                        container: machine.observe(container)?,
                        environment: Some(container.spec.env.clone()),
                        image_id: None,
                        last_check: None,
                        run: None,
                        last_exit_code: None,
                        leaving: false,
                    }
                    .into(),
                )
            }
            RpcRequestBody::EnsureContainer(request) => {
                let (ContainerWant::Running {
                    container: RunTarget::Existing(ContainerLocator::Id(container_id)),
                    ..
                }
                | ContainerWant::Stopped {
                    container: ContainerLocator::Id(container_id),
                    ..
                }
                | ContainerWant::Out {
                    container: ContainerLocator::Id(container_id),
                    ..
                }
                | ContainerWant::Held {
                    container: ContainerLocator::Id(container_id),
                    ..
                }) = request.want
                else {
                    return Err(unimplemented("ensure_container for this want"));
                };
                unary(self.ensure(target, container_id, &request.want)?)
            }
            RpcRequestBody::SetIngressDoors(_) => unary(self.set_doors(target)?.into()),
            RpcRequestBody::SetPrivateAccess(request) => {
                unary(self.set_private_access(target, &request)?.into())
            }
            RpcRequestBody::ReadLiveRoutes(request) => {
                unary(self.live_routes(request.questions).into())
            }
            RpcRequestBody::ReadRoutedAddresses(_) => unary(
                RoutedAddresses {
                    routes: Some(BTreeMap::new()),
                }
                .into(),
            ),
            RpcRequestBody::InspectStorage(_) => unary(self.by_id(target)?.storage().into()),
            RpcRequestBody::ListVolumes(_) => unary(
                VolumeInventory {
                    volumes: self
                        .by_id(target)?
                        .docker_volumes()
                        .into_iter()
                        .filter(|volume| {
                            !matches!(
                                volume.storage,
                                DockerVolumeStorageObservation::Provisioned {
                                    role: Some(CopyRole::Slot),
                                    ..
                                }
                            )
                        })
                        .collect(),
                    failures: Vec::new(),
                    incarnations: Vec::new(),
                }
                .into(),
            ),
            RpcRequestBody::InspectVolumeCopy(request) => {
                let copy = self
                    .by_id(target)?
                    .copies
                    .iter()
                    .find(|copy| copy.name == request.name)
                    .map(|copy| match copy.role {
                        CopyRole::Slot => VolumeCopy::Slot {
                            slot: SlotId::new(1),
                            readonly: true,
                            newest: None,
                            resume_token: None,
                            pull: None,
                            pull_state: None,
                            origin: None,
                        },
                        CopyRole::Writer | CopyRole::Switching => VolumeCopy::Root {
                            readonly: false,
                            newest: None,
                            origin: None,
                        },
                    });
                unary(VolumeCopyView::of(copy).into())
            }
            RpcRequestBody::RequestMachineUpgrade(request) => {
                let machine = self.by_id_mut(target)?;
                if let Some(attempt) = machine
                    .upgrades
                    .iter()
                    .find(|attempt| attempt.attempt_id == request.attempt_id)
                {
                    return unary(attempt.clone().into());
                }
                let target_version = match request.release {
                    MachineRelease::Exact(version) => version,
                    MachineRelease::Stable | MachineRelease::Beta => machine.version.clone(),
                };
                let attempt = MachineUpgradeAttempt {
                    attempt_id: request.attempt_id,
                    target: target_version.clone(),
                    outcome: MachineUpgradeOutcome::Succeeded {
                        version: target_version.clone(),
                    },
                };
                machine.version = target_version;
                machine.upgrades.push(attempt.clone());
                unary(attempt.into())
            }
            RpcRequestBody::TailLogs(request) => {
                let machine = self.by_id(target)?;
                let LiveLogTarget::Container(container_id) = request.target else {
                    return Err(unimplemented("tail_logs of a Machine service"));
                };
                let Some(container) = machine.container(&container_id) else {
                    return Err(Status::not_found(format!("no Container {container_id}")));
                };
                let options = request.options;
                let until = options
                    .until_unix_seconds
                    .map(|seconds| seconds * 1_000_000_000);
                let mut lines: Vec<(i64, &String)> = timed(&container.spec.logs)
                    .filter(|(nanos, _)| options.since_nanos.is_none_or(|since| *nanos >= since))
                    .filter(|(nanos, _)| until.is_none_or(|until| *nanos <= until))
                    .collect();
                if let Ok(tail) = usize::try_from(options.tail) {
                    lines = lines.split_off(lines.len().saturating_sub(tail));
                }
                Ok(Reply::Frames {
                    frames: machine.log_frames(container, lines)?,
                    hold: options.follow,
                })
            }
            RpcRequestBody::RuntimeChanges(_) => Ok(Reply::RuntimeChanges(target)),
            RpcRequestBody::MirrorVolume(request) => match request.ask {
                MirrorAsk::Stop { .. } => {
                    self.by_id_mut(target)?
                        .copies
                        .retain(|copy| copy.name != request.name);
                    unary(VolumeMirrors::Stopped.into())
                }
                MirrorAsk::Forget { .. } => unary(
                    VolumeMirrors::Mirrors {
                        mirrors: Vec::new(),
                        usage: None,
                        left: Vec::new(),
                    }
                    .into(),
                ),
                MirrorAsk::Start { .. } => {
                    let namespace = self
                        .machines
                        .iter()
                        .flat_map(|machine| &machine.copies)
                        .find(|copy| copy.name == request.name)
                        .map(|copy| copy.namespace.clone())
                        .ok_or_else(|| unimplemented("mirror_volume"))?;
                    let copies = &mut self.by_id_mut(target)?.copies;
                    if !copies.iter().any(|copy| copy.name == request.name) {
                        copies.push(CopyState {
                            namespace,
                            name: request.name,
                            role: CopyRole::Slot,
                        });
                    }
                    unary(
                        VolumeMirrors::Started {
                            slot: SlotId::new(1),
                        }
                        .into(),
                    )
                }
                MirrorAsk::Pull { to, slot } => unary(
                    VolumeMirrors::Mirrors {
                        mirrors: vec![ployz_core::mirror::VolumeMirror {
                            to,
                            slot,
                            newest: None,
                            copying: None,
                            pulling: None,
                            failure: None,
                            silent: None,
                            size_bytes: None,
                        }],
                        usage: None,
                        left: Vec::new(),
                    }
                    .into(),
                ),
                MirrorAsk::Fence { .. } => unary(VolumeMirrors::Fenced.into()),
                MirrorAsk::Land { .. } => unary(VolumeMirrors::Landed.into()),
                MirrorAsk::List => Err(unimplemented("mirror_volume")),
            },
            RpcRequestBody::WrapRecoveryCopy(request) => {
                let machine = self.by_id(target)?;
                let (Some(secret), Some(ployz_core::Sealing::Held { public_key })) =
                    (machine.sealing_secret, machine.sealing)
                else {
                    return Err(unimplemented("wrap_recovery_copy"));
                };
                let declaration = request
                    .declaration
                    .open()
                    .map_err(|error| tonic::Status::invalid_argument(error.to_string()))?;
                let copy =
                    ployz_core::recovery_copy::copy(&secret, &public_key, &declaration.recipient)
                        .map_err(|_| tonic::Status::invalid_argument("low-order recipient"))?;
                unary(ployz_core::WrapRecoveryCopyResponse { copy }.into())
            }
            other => Err(unimplemented(other.command())),
        }
    }

    fn ensure(
        &mut self,
        target: MachineId,
        container_id: ContainerId,
        want: &ContainerWant,
    ) -> Result<RpcResponse, Status> {
        let machine = self.by_id_mut(target)?;
        let Some(container) = machine
            .containers
            .iter_mut()
            .find(|container| container.id == container_id)
        else {
            return Ok(EnsuredContainer::Refused {
                now: ContainerNow::Absent {
                    of: ContainerLocator::Id(container_id),
                },
                refusal: ContainerRefusal {
                    reason: ContainerRefusalReason::NotFound,
                    message: format!("no Container {container_id}"),
                    capability: None,
                    last_in: None,
                },
            }
            .into());
        };
        let decided = rotation::decide(&container_id, &container.spec.rotation, want);
        if let Ok(edge) = &decided {
            if let RotationEdge::Write(to) = edge {
                container.spec.rotation = to.clone();
            }
            match want {
                ContainerWant::Running { .. } => container.spec.state = RunState::Running,
                ContainerWant::Stopped { .. } => container.spec.state = RunState::Exited,
                ContainerWant::Gone { .. }
                | ContainerWant::Out { .. }
                | ContainerWant::Held { .. } => {}
            }
        }
        let machine = self.by_id(target)?;
        let observed = machine
            .container(&container_id)
            .ok_or_else(|| Status::internal("the changed Container vanished"))?;
        let now = ContainerNow::Present(machine.observe(observed)?);
        Ok(match decided {
            Ok(edge) => EnsuredContainer::Ensured {
                now,
                health: None,
                verified: None,
                rotation_written: matches!(edge, RotationEdge::Write(_)),
            },
            Err(refusal) => EnsuredContainer::Refused { now, refusal },
        }
        .into())
    }

    /// The Ingress Proxy on `target` as a daemon sets it: the holder, then Caddy, each
    /// created or started unless it already runs.
    fn set_doors(&mut self, target: MachineId) -> Result<IngressDoorsSet, Status> {
        let mut set = IngressDoorsSet::default();
        for (identity, image) in [
            (QualifiedService::system_ingress_holder(), "pause"),
            (QualifiedService::system_ingress(), "caddy"),
        ] {
            let outcome = Some(self.place_system(target, &identity, image)?);
            if identity == QualifiedService::system_ingress_holder() {
                set.holder = outcome;
            } else {
                set.proxy = outcome;
            }
        }
        Ok(set)
    }

    /// Private Access on `target` as a daemon sets it: the router created or started
    /// unless it already runs, or every router removed.
    fn set_private_access(
        &mut self,
        target: MachineId,
        request: &SetPrivateAccessRequest,
    ) -> Result<PrivateAccessSet, Status> {
        let identity = QualifiedService::system_tailscale();
        if request.enabled {
            return Ok(PrivateAccessSet {
                router: Some(self.place_system(target, &identity, "tailscale")?),
                ..PrivateAccessSet::default()
            });
        }
        let machine = self.by_id_mut(target)?;
        let mut retired = Vec::new();
        machine.containers.retain(|container| {
            let router = container.spec.namespace == identity.namespace
                && container.spec.service == identity.name;
            if router {
                retired.push(container.id);
            }
            !router
        });
        Ok(PrivateAccessSet {
            retired,
            ..PrivateAccessSet::default()
        })
    }

    /// The reserved Container `identity` on `target`, created or started unless it
    /// already runs.
    fn place_system(
        &mut self,
        target: MachineId,
        identity: &QualifiedService,
        image: &str,
    ) -> Result<DoorOutcome, Status> {
        let machine = self.by_id_mut(target)?;
        let name = format!("{}-{}", machine.name, identity.name);
        let found = machine.containers.iter_mut().find(|container| {
            container.spec.namespace == identity.namespace
                && container.spec.service == identity.name
        });
        let (id, change) = match found {
            Some(container) if container.spec.state == RunState::Running => {
                (container.id, DoorChange::Unchanged)
            }
            Some(container) => {
                container.spec.state = RunState::Running;
                (container.id, DoorChange::Started)
            }
            None => {
                let id = container_id(&name);
                machine.containers.push(ContainerState {
                    spec: FleetContainer {
                        name,
                        namespace: identity.namespace.clone(),
                        service: identity.name.clone(),
                        image: image.into(),
                        state: RunState::Running,
                        env: BTreeMap::new(),
                        deployment: None,
                        logs: Vec::new(),
                        rotation: CopyRotation::default(),
                        unrowed: false,
                        ports: Vec::new(),
                        hook: false,
                    },
                    id,
                });
                (id, DoorChange::Created)
            }
        };
        let machine = self.by_id(target)?;
        let container = machine
            .container(&id)
            .ok_or_else(|| Status::internal("the placed Container vanished"))?;
        Ok(DoorOutcome {
            now: machine.observe(container)?,
            change,
        })
    }

    fn live_routes(&self, questions: Vec<RouteQuestion>) -> LiveRoutesRead {
        let answers = questions
            .into_iter()
            .zip(0..)
            .map(|(question, reader)| {
                let routed: BTreeMap<ContainerId, Routed> = self
                    .machines
                    .iter()
                    .flat_map(|machine| &machine.containers)
                    .filter(|container| {
                        container.spec.rotation == CopyRotation::In
                            && container.spec.namespace == question.service.namespace
                            && container.spec.service == question.service.name
                            && question.asked.names(&container.id)
                    })
                    .map(|container| (container.id, Routed::In))
                    .collect();
                RouteAnswer {
                    token: RouteToken {
                        observer: 0,
                        reader,
                    },
                    routes: self
                        .machines
                        .iter()
                        .map(|machine| (machine.id, machine.online.then(|| routed.clone())))
                        .collect(),
                }
            })
            .collect();
        LiveRoutesRead {
            answers,
            complete: true,
            ..LiveRoutesRead::default()
        }
    }

    fn observations(&self) -> Vec<MachineObservation> {
        self.machines
            .iter()
            .map(|machine| {
                MachineObservation::new(
                    machine.record(),
                    if machine.online {
                        MembershipObservation::Up
                    } else {
                        MembershipObservation::Down
                    },
                )
            })
            .collect()
    }

    /// Every runtime row: each Machine, heard while online, and the Containers and
    /// Docker Volumes of the online ones.
    fn rows(&self) -> Result<Vec<RowOp>, Status> {
        let mut rows = Vec::new();
        for machine in &self.machines {
            let (membership, heard) = if machine.online {
                (MembershipObservation::Up, Heard::Answered)
            } else {
                (MembershipObservation::Down, Heard::Unanswered)
            };
            let membership = self
                .rows_membership
                .get(&machine.name)
                .cloned()
                .unwrap_or(membership);
            rows.push(RowOp::Put(ployz_core::Row::Machine(MachineRow {
                machine: machine.record(),
                membership,
                membership_evidence: None,
                heard: Some(heard),
                joined_at: None,
            })));
            if machine.online {
                for container in machine.containers.iter().filter(|held| !held.spec.unrowed) {
                    rows.push(RowOp::Put(ployz_core::Row::Container(
                        machine.observe(container)?,
                    )));
                }
                rows.extend(
                    machine
                        .docker_volumes()
                        .into_iter()
                        .map(|volume| RowOp::Put(ployz_core::Row::Volume(volume))),
                );
            }
        }
        Ok(rows)
    }
}

impl MachineState {
    fn new(machine: FleetMachine) -> Result<Self, FakeFleetError> {
        let copies = machine
            .volumes
            .into_iter()
            .map(|volume| CopyState {
                name: volume.namespace.volume_name(&volume.name),
                namespace: volume.namespace,
                role: CopyRole::Writer,
            })
            .collect();
        let sealing_secret = machine
            .sealing_secret
            .as_deref()
            .map(|hex| {
                ployz_core::hex::decode::<32>(hex).ok_or_else(|| FakeFleetError::Container {
                    name: machine.name.to_string(),
                    reason: "sealing_secret is not 64 hex digits".into(),
                })
            })
            .transpose()?;
        Ok(Self {
            name: machine.name,
            id: machine.id,
            version: machine.version,
            online: machine.online,
            predates_doors: machine.predates_doors,
            refuses_doors: machine.refuses_doors,
            predates_key_steps: machine.predates_key_steps,
            containers: machine
                .containers
                .into_iter()
                .map(|spec| ContainerState {
                    id: container_id(&spec.name),
                    spec,
                })
                .collect(),
            copies,
            upgrades: Vec::new(),
            sealing: sealing_secret
                .map(|secret| {
                    ployz_core::SealingPublicKey::from_bytes(ployz_core::hpke_suite::public_key(
                        &secret,
                    ))
                })
                .or(machine.sealing)
                .map(|public_key| ployz_core::Sealing::Held { public_key }),
            sealing_secret,
        })
    }

    /// What the daemon advertises: every catalogued capability, less SetClusterDoors for
    /// one that predates it.
    fn capabilities(&self) -> BTreeSet<ployz_core::CapabilityName> {
        [
            CapabilityAdvertisement::Always,
            CapabilityAdvertisement::Container,
            CapabilityAdvertisement::Cluster,
        ]
        .into_iter()
        .flat_map(CapabilityAdvertisement::capabilities)
        .filter(|capability| {
            !(self.predates_doors
                && capability.as_str() == ployz_core::SET_CLUSTER_DOORS_CAPABILITY)
                && !(self.predates_key_steps
                    && capability.as_str() == ployz_core::KEY_STEP_CAPABILITY)
        })
        .collect()
    }

    fn record(&self) -> Machine {
        let byte = self.id.as_str().bytes().last().unwrap_or(b'0');
        Machine {
            labels: Default::default(),
            accepts_builds: true,
            accepts_services: true,
            accepts_ingress: true,
            id: self.id,
            name: self.name.clone(),
            subnet: format!("10.210.{byte}.0/24")
                .parse()
                .expect("an octet below 256 forms a valid /24"),
            public_key: WireGuardPublicKey([byte; 32]),
            waypost_key: ployz_core::WaypostPublicKey([byte.wrapping_add(1); 32]),
            public_ip: None,
            advertised_endpoints: Vec::new(),
            runtime: MachineRuntime {
                daemon_version: self.version.to_string(),
                sealing: self.sealing,
                capabilities: self
                    .capabilities()
                    .iter()
                    .map(|capability| capability.as_str().to_owned())
                    .collect(),
                ..MachineRuntime::default()
            },
            join_approval: None,
            build_concurrency: None,
        }
    }

    fn container(&self, id: &ContainerId) -> Option<&ContainerState> {
        self.containers.iter().find(|container| &container.id == id)
    }

    fn container_observations(&self) -> Result<Vec<ContainerObservation>, Status> {
        self.containers
            .iter()
            .map(|container| self.observe(container))
            .collect()
    }

    fn observe(&self, container: &ContainerState) -> Result<ContainerObservation, Status> {
        let spec = &container.spec;
        let service_id = service_id(&spec.namespace, &spec.service);
        let resolved_spec: ResolvedServiceSpec = serde_json::from_value(serde_json::json!({
            "service_id": service_id,
            "name": spec.service,
            "mode": {"mode": "replicated", "replicas": 1},
            "container": {"image": spec.image, "pull_policy": "missing"},
            "ports": spec.ports,
        }))
        .map_err(internal)?;
        let mut labels = BTreeMap::from([
            (labels::SERVICE_ID.to_owned(), service_id.to_string()),
            (labels::SERVICE_NAME.to_owned(), spec.service.to_string()),
            (labels::NAMESPACE.to_owned(), spec.namespace.to_string()),
        ]);
        if let Some(deployment) = spec.deployment {
            labels.insert(labels::DEPLOYMENT_ID.to_owned(), deployment.to_string());
        }
        ContainerObservation::try_from(ContainerObservationParts {
            rotation: Some(spec.rotation.clone()),
            r#gen: None,
            container_id: container.id,
            display_name: spec.name.clone(),
            created_at_unix_nanos: FIRST_LOG_NANOS,
            machine_id: self.id,
            namespace: spec.namespace.clone(),
            kind: if spec.hook {
                ContainerKind::PreDeployHook
            } else {
                ContainerKind::ServiceContainer
            },
            runtime: match spec.state {
                RunState::Running => ContainerRuntimeObservation::Running {
                    health: HealthObservation::Healthy,
                },
                RunState::Exited => ContainerRuntimeObservation::Exited { code: 0 },
            },
            effective_healthcheck: None,
            resolved_spec,
            address: None,
            labels,
            stopped: false,
            run: None,
            log_driver: None,
            admission: None,
            replaced_by: None,
            handed_off: None,
        })
        .map_err(internal)
    }

    fn docker_volumes(&self) -> Vec<DockerVolume> {
        self.copies
            .iter()
            .map(|copy| {
                let (root, labels) = match copy.role {
                    CopyRole::Slot => (
                        format!("/var/lib/ployz-mirror/{}/fs", copy.name),
                        BTreeMap::new(),
                    ),
                    CopyRole::Writer | CopyRole::Switching => (
                        format!("/var/lib/ployz/{}", copy.name),
                        BTreeMap::from([
                            (labels::MANAGED.to_owned(), String::new()),
                            (labels::NAMESPACE.to_owned(), copy.namespace.to_string()),
                        ]),
                    ),
                };
                DockerVolume {
                    id: DockerVolumeId {
                        machine_id: self.id,
                        name: copy.name.clone(),
                    },
                    options: BTreeMap::new(),
                    labels,
                    storage: DockerVolumeStorageObservation::Provisioned {
                        mountpoint: MachinePath::parse(root)
                            .expect("a fixture mountpoint is an absolute path"),
                        bound_bytes: VOLUME_BYTES,
                        used_bytes: USED_BYTES,
                        role: Some(copy.role),
                        slot_role: None,
                    },
                }
            })
            .collect()
    }

    fn storage(&self) -> StorageCapacity {
        let maximum = ProvisionedVolumeMaximumBytes::new(VOLUME_BYTES);
        StorageCapacity {
            backing: StorageBacking::Fixed {
                pool_size_bytes: POOL_BYTES,
            },
            unmanaged_used_bytes: 0,
            slot_bound_bytes: 0,
            volumes: self
                .copies
                .iter()
                .filter(|copy| copy.role != CopyRole::Slot)
                .map(|copy| (copy.name.clone(), maximum))
                .collect(),
            copies: self
                .copies
                .iter()
                .map(|copy| {
                    (
                        copy.name.clone(),
                        ProvisionedCopy::new(CopyPlace::of(copy.role, None), maximum, USED_BYTES),
                    )
                })
                .collect(),
        }
    }

    fn log_frames(
        &self,
        container: &ContainerState,
        lines: Vec<(i64, &String)>,
    ) -> Result<Vec<OpaquePayload>, Status> {
        let metadata = LogMetadata {
            origin: LogOrigin::Service {
                service_id: service_id(&container.spec.namespace, &container.spec.service),
                service_name: container.spec.service.clone(),
                container_id: container.id,
                hook: None,
            },
            machine_id: self.id,
            machine_name: self.name.clone(),
        };
        lines
            .into_iter()
            .map(|(nanos, line)| {
                LogEntry {
                    metadata: metadata.clone(),
                    timestamp_unix_nanos: nanos,
                    body: LogBody::Stdout(line.clone().into_bytes()),
                }
                .encode()
                .map_err(internal)
            })
            .collect()
    }
}

/// Each fixture line with its timestamp, one second apart.
fn timed(lines: &[String]) -> impl Iterator<Item = (i64, &String)> {
    (0_i64..)
        .zip(lines)
        .map(|(index, line)| (FIRST_LOG_NANOS + index * LOG_STEP_NANOS, line))
}

fn find_mut<'a>(
    machines: &'a mut [MachineState],
    name: &MachineName,
) -> Result<&'a mut MachineState, FakeFleetError> {
    machines
        .iter_mut()
        .find(|machine| &machine.name == name)
        .ok_or_else(|| FakeFleetError::UnknownMachine(name.clone()))
}

fn physical(place: &VolumePlace) -> DockerVolumeName {
    place.namespace.volume_name(&place.volume)
}

fn not_found(container_id: &ContainerId) -> RpcResponse {
    RpcError::not_found(format!("no Container {container_id}")).into()
}

fn unimplemented(command: &str) -> Status {
    Status::unimplemented(format!("the fake fleet does not implement {command}"))
}

fn internal(error: impl std::fmt::Display) -> Status {
    Status::internal(error.to_string())
}

#[derive(Clone)]
struct FleetService {
    shared: Arc<Shared>,
    /// The Machine whose socket this connection arrived on.
    machine: MachineId,
}

impl FleetService {
    fn target(&self, metadata: &tonic::metadata::MetadataMap) -> Result<MachineId, Status> {
        let routing = ployz_core::routing_from_metadata(metadata)
            .map_err(|error| Status::invalid_argument(error.to_string()))?;
        Fleet::route(routing, self.machine)
    }

    async fn answer(&self, target: MachineId, body: RpcRequestBody) -> Result<Reply, Status> {
        match self.shared.handle(target, Received::Body(Box::new(body)))? {
            Handled::Now(reply) => Ok(reply),
            Handled::Held(reply) => {
                let mut released = self.shared.released.subscribe();
                let _ = released.wait_for(|released| *released).await;
                reply
            }
        }
    }

    fn decode(
        &self,
        request: Request<OpaquePayload>,
    ) -> Result<(MachineId, RpcRequestBody), Status> {
        let target = self.target(request.metadata())?;
        let body = request
            .into_inner()
            .decode_request()
            .map_err(|error| Status::invalid_argument(error.to_string()))?
            .body;
        Ok((target, body))
    }

    async fn unary(
        &self,
        request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        let (target, body) = self.decode(request)?;
        match self.answer(target, body).await? {
            Reply::Unary(response) => Ok(Response::new(response.encode().map_err(internal)?)),
            Reply::Frames { .. } | Reply::RuntimeChanges(_) => {
                Err(Status::internal("a unary command produced a stream"))
            }
        }
    }

    async fn stream(
        &self,
        request: Request<OpaquePayload>,
    ) -> Result<Response<FrameStream>, Status> {
        let (target, body) = self.decode(request)?;
        match self.answer(target, body).await? {
            Reply::Frames { frames, hold } => Ok(Response::new(frame_stream(frames, hold))),
            Reply::RuntimeChanges(entry) => Ok(Response::new(runtime_changes(
                Arc::clone(&self.shared),
                entry,
            ))),
            Reply::Unary(_) => Err(Status::internal("a streaming command produced one reply")),
        }
    }

    fn bare<T>(
        &self,
        metadata: &tonic::metadata::MetadataMap,
        command: &'static str,
    ) -> Result<T, Status> {
        let target = self.target(metadata)?;
        self.shared.handle(target, Received::Bare(command))?;
        Err(unimplemented(command))
    }
}

type FrameStream = ReceiverStream<Result<OpaquePayload, Status>>;

/// The frames, then end of stream unless `hold` keeps it open until the client leaves.
fn frame_stream(frames: Vec<OpaquePayload>, hold: bool) -> FrameStream {
    let (sender, receiver) = mpsc::channel(frames.len().max(1));
    for frame in frames {
        let _ = sender.try_send(Ok(frame));
    }
    if hold {
        tokio::spawn(async move { sender.closed().await });
    }
    ReceiverStream::new(receiver)
}

macro_rules! fleet_service {
    (
        package $package:literal
        unary { $($unary_variant:ident: ($unary_method:ident, $unary_request:ty, $unary_response:ty, $unary_capability:ident, $unary_capability_name:literal, $unary_advertisement:ident, $unary_scope:ident $(, $($unary_more:tt)*)?),)+ }
        progress_streaming { $($progress_variant:ident: ($progress_method:ident, $progress_request:ty, $progress_response:ty, $progress_capability:ident, $progress_capability_name:literal, $progress_advertisement:ident, $progress_scope:ident $(, $($progress_more:tt)*)?),)+ }
        server_streaming { $($stream_variant:ident: ($stream_method:ident, $stream_request:ty, $stream_capability:ident, $stream_capability_name:literal, $stream_advertisement:ident, $stream_scope:ident $(, $($stream_more:tt)*)?),)+ }
        bidi_streaming { $($bidi_variant:ident: ($bidi_method:ident, $bidi_capability:ident, $bidi_capability_name:literal, $bidi_advertisement:ident, $bidi_scope:ident $(, $($bidi_more:tt)*)?),)+ }
        capabilities { $($(#[$extra_meta:meta])* $extra_capability:ident: ($extra_capability_name:literal, $extra_advertisement:ident),)+ }
    ) => {
        #[tonic::async_trait]
        impl MachineRpc for FleetService {
            type ExecStream = FrameStream;
            type BuildStream = FrameStream;
            type BuildSourceStream = FrameStream;
            type TailLogsStream = FrameStream;
            type RuntimeChangesStream = FrameStream;
            type EnsureContainerStream = FrameStream;
            type EnsurePinnedContainerStream = FrameStream;
            type PrepareVolumesStream = FrameStream;
            type RemoveVolumeStream = FrameStream;
            type RemoveVolumeExactStream = FrameStream;
            type PullImageStream = FrameStream;
            type PullImageFromMachineStream = FrameStream;
            type RestoreHandoffStream = FrameStream;

            $(
                async fn $unary_method(
                    &self,
                    request: Request<OpaquePayload>,
                ) -> Result<Response<OpaquePayload>, Status> {
                    self.unary(request).await
                }
            )+

            $(
                async fn $progress_method(
                    &self,
                    request: Request<OpaquePayload>,
                ) -> Result<Response<FrameStream>, Status> {
                    let answer = self.unary(request).await?;
                    Ok(Response::new(frame_stream(vec![answer.into_inner()], false)))
                }
            )+

            $(
                async fn $stream_method(
                    &self,
                    request: Request<OpaquePayload>,
                ) -> Result<Response<FrameStream>, Status> {
                    self.stream(request).await
                }
            )+

            $(
                async fn $bidi_method(
                    &self,
                    request: Request<Streaming<OpaquePayload>>,
                ) -> Result<Response<FrameStream>, Status> {
                    self.bare(request.metadata(), stringify!($bidi_method))
                }
            )+
        }
    };
}

ployz_core::rpc_catalog!(fleet_service);
