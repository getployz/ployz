use ployzd_core::progress::Answered as _;
use std::{
    collections::{BTreeMap, BTreeSet},
    num::NonZeroU16,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use ployz_core::{
    AdvertisedEndpoint, AnswerWhen, Asked, ConfiguredHealthcheck, ContainerId, ContainerLocator,
    ContainerNow, ContainerObservation, ContainerRefusalReason, ContainerRuntimeObservation,
    ContainerWant, CopyRotation, Departure, DeploymentLogId, EnsureContainerRequest,
    EnsuredContainer, HealthVerdict, HealthcheckCommand, HealthcheckSpec, HttpHealthcheck, Machine,
    MachineId, MachineName, MachineRpc, MachineRuntime, NewContainer, ProxyRoutes,
    QualifiedService, ReadLiveRoutesRequest, ResolvedServiceSpec, RouteQuestion, Routed,
    RoutesRead, RpcError, RpcErrorCode, RpcResponse, RpcResponseBody, RunRotation, RunTarget,
    WireGuardPublicKey, op, proxy_routes, service_containers,
};
use ployz_decide::caddy_load::RouteEvidence;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::{Notify, watch},
};
use tonic::Request;

use super::MachineService;
use ployzd_core::docker::{
    ContainerRuntime,
    test_support::{FakeDocker, fake_runtime_with, spec_with_sources},
};
use ployzd_core::ingress::PublishedRoutes;
use ployzd_core::live_routes::{LiveRoutes, Published, Waits};
use ployzd_core::machine::{
    EnsurePause, EnsurePausePoint, LocalMachineError, LocalMachineStore, RecordOwner,
};
use ployzd_core::owners::{MachineView, ViewedMachines};

const SETTLE: Duration = Duration::from_secs(10);

#[derive(Clone, Default)]
struct InventoryGate(Arc<Mutex<Option<HeldRead>>>);

/// Reads left before the held one, and the barrier that holds it.
type HeldRead = (usize, Arc<tokio::sync::Barrier>);

impl InventoryGate {
    fn hold(&self, read: usize) -> Arc<tokio::sync::Barrier> {
        let gate = Arc::new(tokio::sync::Barrier::new(2));
        *self.0.lock().unwrap() = Some((read, gate.clone()));
        gate
    }

    async fn answered(&self) {
        let gate = {
            let mut held = self.0.lock().unwrap();
            let Some((remaining, _)) = held.as_mut() else {
                return;
            };
            *remaining -= 1;
            if *remaining != 0 {
                return;
            }
            held.take().unwrap().1
        };
        gate.wait().await;
        gate.wait().await;
    }
}

struct Node {
    service: MachineService,
    runtime: ContainerRuntime,
    fake: FakeDocker,
    row: Machine,
    routes: watch::Sender<PublishedRoutes>,
}

/// The Machine whose copies the next peer inspect holds, and the gate it waits on.
type HeldInspect = Arc<Mutex<Option<(MachineId, Arc<tokio::sync::Barrier>)>>>;

struct Fleet {
    nodes: Vec<Node>,
    inventory: InventoryGate,
    dir: PathBuf,
    /// Machines whose daemons do not answer a peer inspect.
    silent: Arc<Mutex<BTreeSet<MachineId>>>,
    /// Servers that answer nothing.
    off: Arc<Mutex<BTreeSet<MachineId>>>,
    /// The next peer inspect of a copy on this Machine waits on the gate.
    held: HeldInspect,
}

impl Fleet {
    async fn start() -> Self {
        Self::with_servers(3).await
    }

    async fn with_servers(count: u8) -> Self {
        let dir = std::env::temp_dir().join(format!("ployzd-rotation-{}", MachineId::random()));
        std::fs::create_dir_all(&dir).unwrap();
        let inventory = InventoryGate::default();
        let runtimes = Arc::new(Mutex::new(BTreeMap::<MachineId, ContainerRuntime>::new()));
        let silent = Arc::new(Mutex::new(BTreeSet::new()));
        let off = Arc::new(Mutex::new(BTreeSet::new()));
        let held = HeldInspect::default();
        let peers: ployzd_core::machine::PeerInspect = {
            let (runtimes, silent, held) = (
                Arc::clone(&runtimes),
                Arc::clone(&silent),
                Arc::clone(&held),
            );
            Arc::new(move |machine, container| {
                let runtime = (!silent.lock().unwrap().contains(&machine))
                    .then(|| runtimes.lock().unwrap().get(&machine).cloned())
                    .flatten();
                let gate = {
                    let mut held = held.lock().unwrap();
                    held.as_ref()
                        .is_some_and(|(on, _)| *on == machine)
                        .then(|| held.take().map(|(_, gate)| gate))
                        .flatten()
                };
                Box::pin(async move {
                    if let Some(gate) = gate {
                        gate.wait().await;
                        gate.wait().await;
                    }
                    runtime?
                        .observation()
                        .inspect_managed_details(&container, &machine)
                        .await
                        .ok()
                })
            })
        };
        let stores: Vec<(LocalMachineStore, Machine)> = (1..=count)
            .map(|octet| {
                let store = enrolled(&dir.join(format!("machine-{octet}")), octet);
                let row = store.record().machine().unwrap().clone();
                (store, row)
            })
            .collect();
        let members: Vec<_> = stores.iter().map(|(_, row)| row.clone()).collect();
        let names: BTreeMap<_, _> = members
            .iter()
            .map(|row| (row.id, row.name.clone()))
            .collect();
        let machines = MachineView::fixed(
            ViewedMachines::new(members.clone(), Vec::new()).heard_for_test(&[]),
        );
        let mut nodes = Vec::new();
        let device = ployz_core::DeviceKey::from(
            ployz_core::authority::Signer::from_seed(&[7; 32]).public(),
        );
        for (mut local, row) in stores {
            local.approve_device(device).unwrap();
            local.set_assignments_for_test(members.clone());
            let owner = RecordOwner::spawn(local).unwrap();
            let (runtime, fake) = fake_runtime_with(FakeDocker {
                named_containers: Some(Arc::new(Mutex::new(BTreeMap::new()))),
                list_named: true,
                stamp_starts: true,
                ..Default::default()
            })
            .await;
            let runtime = runtime.observing(owner.clone(), ployzd_core::storage::Plugin::default());
            let mut service = MachineService::new(owner)
                .with_management_client(device.into())
                .with_machines(machines.clone())
                .with_optional_containers(Some(runtime.clone()));
            let readers = Arc::clone(&runtimes);
            let here = row.id;
            let gate = inventory.clone();
            let (off, names) = (Arc::clone(&off), names.clone());
            service.local = service
                .local
                .with_zpool("true")
                .with_peers(Arc::clone(&peers))
                .with_peer_containers_for_test(Arc::new(move || {
                    let runtimes = readers.lock().unwrap().clone();
                    let gate = gate.clone();
                    let off = off.lock().unwrap().clone();
                    let silent = off.iter().map(|id| names[id].clone()).collect();
                    Box::pin(async move {
                        let mut rows = Vec::new();
                        for (id, runtime) in runtimes {
                            if id != here && !off.contains(&id) {
                                let mut observed = runtime.lifecycle().list_managed(&id).await?;
                                observed
                                    .iter_mut()
                                    .for_each(ContainerObservation::redact_values);
                                rows.extend(observed);
                            }
                        }
                        gate.answered().await;
                        Ok((rows, silent))
                    })
                }));
            runtimes.lock().unwrap().insert(row.id, runtime.clone());
            nodes.push(Node {
                service,
                runtime,
                fake,
                row,
                routes: watch::Sender::new(PublishedRoutes::default()),
            });
        }
        let answering: BTreeMap<_, _> = nodes
            .iter()
            .map(|node| {
                let address = std::net::SocketAddr::new(
                    std::net::IpAddr::V6(node.row.management_address().0),
                    ployzd_core::network::MACHINE_API_PORT,
                );
                (address, (node.row.id, node.routes.subscribe()))
            })
            .collect();
        for node in &mut nodes {
            node.service.published_routes = node.routes.subscribe().into();
            let live = LiveRoutes::new(
                node.row.id,
                node.routes.subscribe(),
                Arc::new(Published(answering.clone())),
            );
            node.service.local = node
                .service
                .local
                .clone()
                .with_route_waits(Waits::new(live));
        }
        Self {
            nodes,
            inventory,
            dir,
            silent,
            off,
            held,
        }
    }

    /// Hold the next inspect a peer makes of a copy on `index`, before it reads the
    /// copy, until the returned gate is waited on twice: once to see it held, once to
    /// release it.
    fn hold_inspect(&self, index: usize) -> Arc<tokio::sync::Barrier> {
        let gate = Arc::new(tokio::sync::Barrier::new(2));
        *self.held.lock().unwrap() = Some((self.id(index), Arc::clone(&gate)));
        gate
    }

    /// `index`'s daemon stops answering its peers' inspects.
    fn silence(&self, index: usize) {
        self.silent.lock().unwrap().insert(self.id(index));
    }

    fn power_off(&self, index: usize) {
        self.silence(index);
        self.off.lock().unwrap().insert(self.id(index));
    }

    /// `index` no longer hears `silent`'s Ployz, whose Server still answers pings or doesn't.
    fn unheard(&mut self, index: usize, silent: usize, answers_pings: bool) {
        let members = self.nodes.iter().map(|node| node.row.clone()).collect();
        let view = ViewedMachines::new(members, Vec::new())
            .heard_for_test(&[(self.id(silent), answers_pings)]);
        let reader = &mut self.nodes[index].service;
        *reader = reader.clone().with_machines(MachineView::fixed(view));
    }

    fn node(&self, index: usize) -> &Node {
        self.nodes.get(index).unwrap()
    }

    fn id(&self, index: usize) -> MachineId {
        self.node(index).row.id
    }

    async fn addressed(&self, index: usize, container: ContainerId, address: &str) {
        self.node(index).set_address(container, address);
        assert!(self.observed(container).await.unwrap().address.is_some());
    }

    async fn observed(&self, id: ContainerId) -> Option<ContainerObservation> {
        let node = self
            .nodes
            .iter()
            .find(|node| node.container(id).is_some())?;
        Some(
            node.runtime
                .observation()
                .inspect_managed(&id, &node.row.id)
                .await
                .unwrap(),
        )
    }

    fn ack(&self, index: usize, service: &QualifiedService, containers: &[ContainerId]) {
        self.node(index).routes.send_modify(|published| {
            let mut routes = match &published.evidence {
                RouteEvidence::Bounded(routes) => routes.clone(),
                RouteEvidence::Unknown => BTreeMap::new(),
            };
            let routed = containers.iter().map(|copy| (*copy, Routed::In)).collect();
            routes.insert(service.clone(), routed);
            published.evidence = RouteEvidence::Bounded(routes);
        });
    }

    fn ack_all(&self, service: &QualifiedService, containers: &[ContainerId]) {
        for index in 0..self.nodes.len() {
            self.ack(index, service, containers);
        }
    }

    async fn check_rotation(&self, container: ContainerId, rotation: Option<CopyRotation>) {
        let observed = self.observed(container).await;
        assert_eq!(
            observed.as_ref().map(|row| row.rotation()),
            rotation.as_ref()
        );
    }

    async fn proxy_routes(&self, current: &ProxyRoutes) -> ProxyRoutes {
        let mut observations = Vec::new();
        for node in &self.nodes {
            let ids = node
                .fake
                .named_containers
                .as_ref()
                .unwrap()
                .lock()
                .unwrap()
                .values()
                .map(|row| ContainerId::parse(row["Id"].as_str().unwrap()).unwrap())
                .collect::<Vec<_>>();
            for id in ids {
                observations.push(
                    node.runtime
                        .observation()
                        .inspect_managed(&id, &node.row.id)
                        .await
                        .unwrap(),
                );
            }
        }
        proxy_routes(&service_containers(observations), |_| false, current)
    }

    /// A new Pending copy of `name` on `index`.
    async fn pending(&self, index: usize, key: &str, name: &str, r#gen: u64) -> ContainerId {
        let reply = ensure(
            self.node(index),
            ContainerWant::Running {
                container: RunTarget::New(new_copy(key, spec(name), r#gen)),
                rotation: RunRotation::Pending,
                run: None,
            },
        )
        .await;
        let id = present(&reply);
        self.check_rotation(id, Some(CopyRotation::Pending)).await;
        id
    }

    /// A new copy of `name` on `index` brought In.
    async fn routed(&self, index: usize, key: &str, name: &str, r#gen: u64) -> ContainerId {
        self.routed_as(index, key, spec(name), r#gen).await
    }

    async fn routed_as(
        &self,
        index: usize,
        key: &str,
        spec: ResolvedServiceSpec,
        r#gen: u64,
    ) -> ContainerId {
        let id = self.brought_in_as(index, key, spec, r#gen).await;
        self.check_rotation(id, Some(CopyRotation::In)).await;
        id
    }

    /// A new copy of `name` on `index` brought In, whether or not the cluster has it yet.
    async fn brought_in(&self, index: usize, key: &str, name: &str, r#gen: u64) -> ContainerId {
        self.brought_in_as(index, key, spec(name), r#gen).await
    }

    async fn brought_in_as(
        &self,
        index: usize,
        key: &str,
        spec: ResolvedServiceSpec,
        r#gen: u64,
    ) -> ContainerId {
        let node = self.node(index);
        let created = ensure(
            node,
            ContainerWant::Running {
                container: RunTarget::New(new_copy(key, spec, r#gen)),
                rotation: RunRotation::Pending,
                run: None,
            },
        )
        .await;
        let id = present(&created);
        let reply = ensure(node, into(id, None, Some(CopyRotation::Pending))).await;
        assert_eq!(rotation_of(&reply), CopyRotation::In, "{reply:?}");
        id
    }

    async fn read_routes(&self, index: usize, service: &QualifiedService) -> RoutesRead {
        let mut reader = self.node(index).service.clone();
        let live = LiveRoutes::new(
            self.id(index),
            watch::channel(PublishedRoutes::default()).1,
            Arc::new(Published(BTreeMap::new())),
        );
        reader.local = reader.local.clone().with_route_waits(Waits::new(live));
        read_live_routes(&reader, service).await
    }

    /// `index`'s live routes read for `service`, through the proxies this fleet publishes.
    async fn hear_routes(&self, index: usize, service: &QualifiedService) -> RoutesRead {
        read_live_routes(&self.node(index).service, service).await
    }

    /// Add `late` to `index`'s roster, and to the profiles it reads too when `viewed`.
    async fn enlist(&mut self, index: usize, late: Machine, viewed: bool) {
        let node = self.nodes.get_mut(index).unwrap();
        let mut members = node.service.local().record().assignments().to_vec();
        members.push(late);
        if viewed {
            node.service =
                node.service
                    .clone()
                    .with_machines(MachineView::fixed(ViewedMachines::new(
                        members.clone(),
                        Vec::new(),
                    )));
        }
        node.service
            .local()
            .owner()
            .mutate(move |store| store.set_assignments_for_test(members))
            .await
            .unwrap();
    }

    /// Give `index`'s reader a view whose profile of `profiled` no longer takes ingress.
    fn without_ingress(&mut self, index: usize, profiled: usize) {
        let mut machines: Vec<_> = self.nodes.iter().map(|node| node.row.clone()).collect();
        machines[profiled].accepts_ingress = false;
        let reader = &mut self.nodes[index].service;
        *reader = reader
            .clone()
            .with_machines(MachineView::fixed(ViewedMachines::new(machines, vec![])));
    }
}

async fn read_live_routes(reader: &MachineService, service: &QualifiedService) -> RoutesRead {
    let request = op::ReadLiveRoutes::into_request(ReadLiveRoutesRequest {
        questions: vec![RouteQuestion {
            token: None,
            service: service.clone(),
            asked: Asked::Every,
            satisfied: BTreeSet::new(),
            budget_ms: 5_000,
            proxies: BTreeSet::new(),
        }],
        within_ms: 5_000,
    });
    reader
        .read_live_routes(Request::new(request.encode().unwrap()))
        .await
        .unwrap()
        .into_inner()
        .decode_response()
        .unwrap()
        .decode::<op::ReadLiveRoutes>()
        .unwrap()
        .read(0)
        .unwrap()
}

impl Drop for Fleet {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Node {
    /// This Machine serving a call from the fleet's approved Device as the Machine API
    /// serves one that arrives with no Operator mark.
    fn full(&self) -> ployzd_core::machine::LocalMachine {
        self.service.at(&Request::new(()))
    }

    async fn rotation(&self, container: ContainerId) -> CopyRotation {
        self.runtime
            .observation()
            .rotations(vec![container])
            .await
            .unwrap()
            .remove(&container)
            .unwrap_or_default()
    }

    /// Write `rotation` straight to this Machine's record, as a want that won the
    /// turn would.
    async fn record(&self, container: ContainerId, rotation: CopyRotation) {
        self.runtime
            .lifecycle()
            .rotation_turn(&container)
            .await
            .unwrap()
            .write(&rotation, None)
            .await
            .unwrap();
    }

    async fn hold_turn(&self, release: Arc<Notify>) {
        let started = Arc::new(Notify::new());
        tokio::spawn({
            let (local, started) = (self.service.local.clone(), Arc::clone(&started));
            async move { local.hold_mutation_for_test(started, release).await }
        });
        started.notified().await;
    }

    /// Hold this Machine's next Container inspect until the gate is waited on twice:
    /// once to see it held, once to release it.
    fn hold_inspect(&self) -> Arc<tokio::sync::Barrier> {
        let gate = Arc::new(tokio::sync::Barrier::new(2));
        *self.fake.inspect_hold.lock().unwrap() = Some(Arc::clone(&gate));
        gate
    }

    /// Answer this Machine's next Container inspect as Docker then sees it, but hold
    /// the answer until the gate is waited on twice.
    fn hold_answered(&self) -> Arc<tokio::sync::Barrier> {
        let gate = Arc::new(tokio::sync::Barrier::new(2));
        *self.fake.answered_hold.lock().unwrap() = Some(Arc::clone(&gate));
        gate
    }

    /// Hold every later inspect of `container` until the guard drops.
    async fn hold_inspects_of(
        &self,
        container: ContainerId,
    ) -> tokio::sync::OwnedRwLockWriteGuard<()> {
        let gate = Arc::clone(&self.fake.inspect_gate).write_owned().await;
        *self.fake.gated_inspects.lock().unwrap() = Some(container.to_string());
        gate
    }

    /// Withdrawn means the stop was planned and is draining or waiting for the turn.
    async fn withdrawn(&self, container: ContainerId) {
        tokio::time::timeout(
            SETTLE,
            self.runtime
                .subscribe_stopping_for_test()
                .wait_for(|stopping| stopping.contains_key(&container)),
        )
        .await
        .unwrap_or_else(|_| panic!("{container} was never withdrawn"))
        .unwrap();
    }

    fn container(&self, container: ContainerId) -> Option<Value> {
        let id = container.to_string();
        self.fake
            .named_containers
            .as_ref()
            .unwrap()
            .lock()
            .unwrap()
            .values()
            .find(|named| named["Id"] == id.as_str())
            .cloned()
    }

    /// The one copy this Machine's Docker holds.
    fn only_copy(&self) -> ContainerId {
        let named = self.fake.named_containers.as_ref().unwrap().lock().unwrap();
        let mut ids = named
            .values()
            .map(|named| ContainerId::parse(named["Id"].as_str().unwrap()).unwrap());
        let (Some(only), None) = (ids.next(), ids.next()) else {
            panic!("expected one copy, got {}", named.len());
        };
        only
    }

    fn running(&self, container: ContainerId) -> bool {
        self.container(container)
            .is_some_and(|named| named["State"]["Status"] == "running")
    }

    fn set_state(&self, container: ContainerId, state: Value) {
        let id = container.to_string();
        for named in self
            .fake
            .named_containers
            .as_ref()
            .unwrap()
            .lock()
            .unwrap()
            .values_mut()
        {
            if named["Id"] == id.as_str() {
                named["State"] = state.clone();
            }
        }
    }

    /// Give `container` an address on the Ployz network, where its HTTP check probes.
    fn set_address(&self, container: ContainerId, address: &str) {
        let id = container.to_string();
        for named in self
            .fake
            .named_containers
            .as_ref()
            .unwrap()
            .lock()
            .unwrap()
            .values_mut()
        {
            if named["Id"] == id.as_str() {
                named["NetworkSettings"] = json!({"Networks": {"ployz": {"IPAddress": address}}});
            }
        }
    }

    fn requests(&self) -> Vec<(axum::http::Method, String)> {
        self.fake.requests.lock().unwrap().clone()
    }
}

fn enrolled(data_dir: &Path, octet: u8) -> LocalMachineStore {
    let mut store = LocalMachineStore::open(data_dir).unwrap();
    store
        .enroll(ployz_core::EnrollRequest {
            role: ployz_core::EnrollAs::Founder {
                initial_policy: Default::default(),
                name: MachineName::parse(format!("machine-{octet}")).unwrap(),
                cluster_network: format!("10.210.{octet}.0/24").parse().unwrap(),
                public_ip: None,
                advertised_endpoints: vec![AdvertisedEndpoint(
                    format!("192.0.2.{octet}:51820").parse().unwrap(),
                )],
                grant: None,
            },
            wireguard_mtu: None,
            pinned: Default::default(),
        })
        .unwrap();
    store
}

fn machine_row(octet: u8) -> Machine {
    Machine {
        labels: Default::default(),
        accepts_builds: true,
        accepts_services: true,
        accepts_ingress: true,
        id: MachineId::random(),
        name: MachineName::parse(format!("machine-{octet}")).unwrap(),
        subnet: format!("10.210.{octet}.0/24").parse().unwrap(),
        public_key: WireGuardPublicKey([octet; 32]),
        waypost_key: ployz_core::WaypostPublicKey([octet; 32]),
        public_ip: None,
        advertised_endpoints: vec![AdvertisedEndpoint(
            format!("192.0.2.{octet}:51820").parse().unwrap(),
        )],
        runtime: MachineRuntime::default(),
        join_approval: None,
        build_concurrency: None,
    }
}

fn run(name: &str) -> DeploymentLogId {
    DeploymentLogId::parse(name).unwrap()
}

fn service(name: &str) -> QualifiedService {
    QualifiedService::parse(format!("app/{name}")).unwrap()
}

/// A Service whose health settles the moment its Container runs.
fn spec(name: &str) -> ResolvedServiceSpec {
    let mut spec = spec_with_sources(Vec::new());
    spec.name = ployz_core::ServiceName::parse(name).unwrap();
    // One Service ID per name, so two names are two Services unless a test renames one.
    let hex = name
        .bytes()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    spec.service_id = ployz_core::ServiceId::parse(format!("{hex:0<32.32}")).unwrap();
    spec.update.monitor_millis = Some(0);
    spec.ports = vec![ployz_core::PortPublication::Ingress {
        hostname: ployz_core::IngressHost::parse(format!("{name}.example.com")).unwrap(),
        load_balancer_port: std::num::NonZeroU16::new(443).unwrap(),
        container_port: std::num::NonZeroU16::new(80).unwrap(),
        http_protocol: ployz_core::HttpProtocol::Http,
        login: None,
    }];
    spec
}

/// `name` after a Deploy that changed its image, so its copies replace older ones.
fn redeployed(name: &str) -> ResolvedServiceSpec {
    let mut spec = spec(name);
    spec.container.image = "example.test/api:2".to_owned();
    spec
}

/// A Service whose health follows the Docker healthcheck status.
fn checked_spec(name: &str) -> ResolvedServiceSpec {
    let mut spec = spec(name);
    spec.container.healthcheck = Some(HealthcheckSpec::Configured(ConfiguredHealthcheck {
        test: HealthcheckCommand::parse(["CMD", "true"]).unwrap(),
        interval_millis: Some(1_000),
        timeout_millis: Some(1_000),
        start_period_millis: None,
        start_interval_millis: None,
        retries: Some(1),
        deadline_millis: Some(60_000),
    }));
    spec
}

/// The endpoint a copy's HTTP check probes. It answers healthy until `silent` is
/// set, then accepts and never answers.
struct Endpoint {
    silent: Arc<AtomicBool>,
    /// Probes left unanswered.
    hung: Arc<AtomicUsize>,
    /// Whether a prober gave up on an unanswered probe.
    abandoned: Arc<AtomicBool>,
}

/// A Service checked over HTTP at an [`Endpoint`] on 127.0.0.1.
async fn checked_at_endpoint(name: &str, silent: bool) -> (ResolvedServiceSpec, Endpoint) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let endpoint = Endpoint {
        silent: Arc::new(AtomicBool::new(silent)),
        hung: Arc::new(AtomicUsize::new(0)),
        abandoned: Arc::new(AtomicBool::new(false)),
    };
    tokio::spawn({
        let (silent, hung, abandoned) = (
            Arc::clone(&endpoint.silent),
            Arc::clone(&endpoint.hung),
            Arc::clone(&endpoint.abandoned),
        );
        async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let silent = silent.load(Ordering::SeqCst);
                if silent {
                    hung.fetch_add(1, Ordering::SeqCst);
                }
                let abandoned = Arc::clone(&abandoned);
                tokio::spawn(async move {
                    let mut request = [0; 1024];
                    if !silent {
                        let _ = stream.read(&mut request).await;
                        let _ = stream
                            .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
                            .await;
                        return;
                    }
                    while let Ok(1..) = stream.read(&mut request).await {}
                    abandoned.store(true, Ordering::SeqCst);
                });
            }
        }
    });
    let mut spec = spec(name);
    spec.container.healthcheck = Some(HealthcheckSpec::Http(HttpHealthcheck {
        path: "/health".into(),
        port: NonZeroU16::new(port).unwrap(),
        timeout_seconds: 1,
    }));
    (spec, endpoint)
}

fn new_copy(key: &str, spec: ResolvedServiceSpec, r#gen: u64) -> NewContainer {
    serde_json::from_value(json!({
        "slot": {"namespace": "app", "service": spec.name, "kind": "service_container", "creation_key": key},
        "resolved_spec": spec,
        "gen": r#gen,
    }))
    .unwrap()
}

fn id(container: ContainerId) -> ContainerLocator {
    ContainerLocator::Id(container)
}

fn into(
    container: ContainerId,
    run: Option<DeploymentLogId>,
    expect: Option<CopyRotation>,
) -> ContainerWant {
    ContainerWant::Running {
        container: RunTarget::Existing(id(container)),
        rotation: RunRotation::In { run, expect },
        run: None,
    }
}

fn out(container: ContainerId, allow_empty: bool, expect: Option<CopyRotation>) -> ContainerWant {
    ContainerWant::Out {
        container: id(container),
        allow_empty,
        expect,
    }
}

fn held(container: ContainerId, run: &str, expect: Option<CopyRotation>) -> ContainerWant {
    ContainerWant::Held {
        container: id(container),
        run: self::run(run),
        expect,
        handoff: None,
    }
}

fn stopped(container: ContainerId) -> ContainerWant {
    serde_json::from_value(json!({"state": "stopped", "container": {"id": container}, "drain": 0}))
        .unwrap()
}

fn gone(container: ContainerId) -> ContainerWant {
    serde_json::from_value(json!({"state": "gone", "container": {"id": container}, "drain": 0}))
        .unwrap()
}

fn ensure_request(want: ContainerWant) -> ployz_core::RpcRequest {
    op::EnsureContainer::into_request(EnsureContainerRequest {
        deploy_lease: None,
        want,
        rule: None,
        versions: Vec::new(),
    })
}

async fn deploy_history(node: &Node, spec: &ResolvedServiceSpec) -> ployz_core::DeployHistory {
    let request = op::ListDeployHistory::into_request(ployz_core::ListDeployHistoryRequest {
        service_id: spec.service_id,
    });
    node.service
        .list_deploy_history(Request::new(request.encode().unwrap()))
        .await
        .unwrap()
        .into_inner()
        .decode_response()
        .unwrap()
        .decode::<op::ListDeployHistory>()
        .unwrap()
}

/// `want` sent to `node` over the wire, answered or refused.
async fn ensure_answer(node: &Node, want: ContainerWant) -> RpcResponse {
    node.service
        .ensure_container(Request::new(ensure_request(want).encode().unwrap()))
        .answered()
        .await
        .unwrap()
        .into_inner()
        .decode_response()
        .unwrap()
}

async fn ensure(node: &Node, want: ContainerWant) -> EnsuredContainer {
    let reply = ensure_answer(node, want).await;
    if let RpcResponseBody::Error(error) = &reply.body {
        panic!("expected an EnsureContainer answer, got {error:?}");
    }
    reply.decode::<op::EnsureContainer>().unwrap()
}

fn present(reply: &EnsuredContainer) -> ContainerId {
    let EnsuredContainer::Ensured {
        now: ContainerNow::Present(observed),
        ..
    } = reply
    else {
        panic!("expected an ensured present Container, got {reply:?}");
    };
    observed.container_id
}

fn rotation_of(reply: &EnsuredContainer) -> CopyRotation {
    let (EnsuredContainer::Ensured {
        now: ContainerNow::Present(observed),
        ..
    }
    | EnsuredContainer::Refused {
        now: ContainerNow::Present(observed),
        ..
    }) = reply
    else {
        panic!("expected a present Container, got {reply:?}");
    };
    observed.rotation().clone()
}

fn wrote_rotation(reply: &EnsuredContainer) -> bool {
    matches!(
        reply,
        EnsuredContainer::Ensured {
            rotation_written: true,
            ..
        }
    )
}

fn ensured(reply: &EnsuredContainer) {
    assert!(
        matches!(reply, EnsuredContainer::Ensured { .. }),
        "expected Ensured, got {reply:?}"
    );
}

fn refused(reply: &EnsuredContainer, reason: ContainerRefusalReason) -> &str {
    let EnsuredContainer::Refused { refusal, .. } = reply else {
        panic!("expected {reason:?}, got {reply:?}");
    };
    assert_eq!(refusal.reason, reason, "{refusal:?}");
    &refusal.message
}

fn last_in_refused(reply: &EnsuredContainer) -> Option<&ployz_core::LastInRefused> {
    let EnsuredContainer::Refused { refusal, .. } = reply else {
        panic!("expected a refusal, got {reply:?}");
    };
    refusal.last_in.as_ref()
}

// Lane 2.
#[tokio::test]
async fn out_with_an_acked_sibling() {
    let fleet = Fleet::start().await;
    let api = service("api");
    let a = fleet.routed(0, "a", "api", 1).await;
    let b = fleet.routed(1, "b", "api", 1).await;
    fleet.ack_all(&api, &[a, b]);

    let reply = ensure(fleet.node(0), out(a, false, Some(CopyRotation::In))).await;

    ensured(&reply);
    assert!(wrote_rotation(&reply), "{reply:?}");
    assert_eq!(fleet.node(0).rotation(a).await, CopyRotation::Out);
    assert!(fleet.node(0).running(a), "Out keeps the Container running");
}

// Lane 3.
#[tokio::test]
async fn out_of_the_last_in_copy() {
    let fleet = Fleet::start().await;
    let a = fleet.routed(0, "a", "api", 1).await;
    fleet.ack_all(&service("api"), &[a]);

    let reply = ensure(fleet.node(0), out(a, false, Some(CopyRotation::In))).await;

    refused(&reply, ContainerRefusalReason::LastIn);
    assert_eq!(
        last_in_refused(&reply),
        Some(&ployz_core::LastInRefused::SiblingOwners)
    );
    assert_eq!(rotation_of(&reply), CopyRotation::In);
    assert_eq!(fleet.node(0).rotation(a).await, CopyRotation::In);
}

#[tokio::test]
async fn out_while_a_proxy_has_not_acked() {
    let fleet = Fleet::start().await;
    let api = service("api");
    let a = fleet.routed(0, "a", "api", 1).await;
    let b = fleet.routed(1, "b", "api", 1).await;
    fleet.ack(0, &api, &[a, b]);
    fleet.ack(1, &api, &[a, b]);
    fleet.ack(2, &api, &[a]);

    let reply = ensure(fleet.node(0), out(a, false, Some(CopyRotation::In))).await;

    let message = refused(&reply, ContainerRefusalReason::LastIn);
    assert!(message.contains("machine-3"), "{message}");
    assert!(!message.contains("machine-1"), "{message}");
    assert_eq!(
        last_in_refused(&reply),
        Some(&ployz_core::LastInRefused::Routes {
            siblings: BTreeSet::from([b]),
            service: Some(Box::new(service("api"))),
        })
    );
    assert_eq!(fleet.node(0).rotation(a).await, CopyRotation::In);
}

#[tokio::test]
async fn a_silent_proxy_does_not_waive_the_last_in_guard() {
    let fleet = Fleet::start().await;
    let api = service("api");
    let a = fleet.routed(0, "a", "api", 1).await;
    let b = fleet.routed(1, "b", "api", 1).await;
    fleet.ack(0, &api, &[a, b]);
    fleet.ack(1, &api, &[a, b]);

    // machine-3's proxy has no confirmed load, so it answers nothing.
    let read = fleet.hear_routes(0, &api).await;
    let both = Some(BTreeMap::from([(a, Routed::In), (b, Routed::In)]));
    assert_eq!(
        read.routes,
        BTreeMap::from([
            (fleet.id(0), both.clone()),
            (fleet.id(1), both),
            (fleet.id(2), None)
        ])
    );

    let reply = ensure(fleet.node(0), out(a, false, Some(CopyRotation::In))).await;
    let message = refused(&reply, ContainerRefusalReason::LastIn);
    assert!(message.contains("machine-3"), "{message}");
    assert_eq!(fleet.node(0).rotation(a).await, CopyRotation::In);
}

/// A listed Machine whose proxy never answers must still confirm before a copy leaves.
#[tokio::test]
async fn a_listed_proxy_that_never_answers_does_not_waive_the_last_in_guard() {
    let mut fleet = Fleet::start().await;
    let api = service("api");
    let a = fleet.routed(0, "a", "api", 1).await;
    let b = fleet.routed(1, "b", "api", 1).await;
    fleet.ack_all(&api, &[a, b]);
    let late = machine_row(4);
    fleet.enlist(0, late.clone(), true).await;

    let read = fleet.hear_routes(0, &api).await;
    assert_eq!(read.routes.get(&late.id), Some(&None), "{read:?}");
    assert_eq!(
        read.routes.values().filter(|heard| heard.is_some()).count(),
        3,
        "{read:?}"
    );
    assert!(read.complete, "{read:?}");

    let reply = ensure(fleet.node(0), out(a, false, Some(CopyRotation::In))).await;
    let message = refused(&reply, ContainerRefusalReason::LastIn);
    assert!(message.contains("machine-4"), "{message}");
    assert_eq!(
        last_in_refused(&reply),
        Some(&ployz_core::LastInRefused::Routes {
            siblings: BTreeSet::from([b]),
            service: Some(Box::new(service("api"))),
        })
    );
    assert_eq!(fleet.node(0).rotation(a).await, CopyRotation::In);
}

/// A Server that answers nothing holds back no Out beside a new copy on this Machine, since
/// its proxy hears of both together. It still does when it answers, or when the new copy is
/// on another Machine.
#[tokio::test]
async fn a_server_that_is_off_holds_back_no_out_beside_a_new_copy() {
    for (on, off, leaves) in [(0, true, true), (0, false, false), (1, true, false)] {
        let fleet = Fleet::start().await;
        let api = service("api");
        let old = fleet.routed(0, "old", "api", 1).await;
        let new = fleet.routed(on, "new", "api", 2).await;
        fleet.ack(0, &api, &[old, new]);
        fleet.ack(1, &api, &[old, new]);
        fleet.ack(2, &api, &[old]);
        if off {
            fleet.power_off(2);
        }

        let node = fleet.node(0);
        let reply = ensure(node, out(old, false, Some(CopyRotation::In))).await;
        if leaves {
            ensured(&reply);
            assert_eq!(node.rotation(old).await, CopyRotation::Out);
            assert!(node.running(old), "machine-3's proxy may still dial it");
        } else {
            refused(&reply, ContainerRefusalReason::LastIn);
            assert_eq!(node.rotation(old).await, CopyRotation::In);
        }
    }
}

/// Every proxy this Machine can name acked, but its roster lists a Machine it has no
/// profile for, so it can't know every proxy that must confirm.
#[tokio::test]
async fn an_incomplete_roster_does_not_waive_the_last_in_guard() {
    let mut fleet = Fleet::start().await;
    let api = service("api");
    let a = fleet.routed(0, "a", "api", 1).await;
    let b = fleet.routed(1, "b", "api", 1).await;
    fleet.ack_all(&api, &[a, b]);
    let late = machine_row(4);
    fleet.enlist(0, late.clone(), false).await;

    let read = fleet.hear_routes(0, &api).await;
    assert_eq!(read.routes.get(&late.id), Some(&None), "{read:?}");

    let reply = ensure(fleet.node(0), out(a, false, Some(CopyRotation::In))).await;
    refused(&reply, ContainerRefusalReason::LastIn);
    assert_eq!(fleet.node(0).rotation(a).await, CopyRotation::In);
}

// Lane 7.
#[tokio::test]
async fn held_then_stopped_then_back_in() {
    let fleet = Fleet::start().await;
    let node = fleet.node(0);
    let a = fleet.routed(0, "a", "api", 1).await;

    ensured(&ensure(node, held(a, "run-a", Some(CopyRotation::In))).await);
    assert!(node.running(a), "Held leaves the Container running");

    ensured(&ensure(node, stopped(a)).await);
    assert!(node.container(a).is_some() && !node.running(a));
    assert_eq!(node.rotation(a).await, CopyRotation::Held(run("run-a")));

    let other = ensure(node, into(a, Some(run("run-b")), None)).await;
    refused(&other, ContainerRefusalReason::HeldByOtherRun);
    assert!(!node.running(a));

    let back = ensure(node, into(a, Some(run("run-a")), None)).await;
    assert!(
        matches!(
            back,
            EnsuredContainer::Ensured {
                health: Some(HealthVerdict::Healthy),
                ..
            }
        ),
        "{back:?}"
    );
    assert_eq!(rotation_of(&back), CopyRotation::In);
    assert_eq!(node.rotation(a).await, CopyRotation::In);
    assert!(node.running(a));
}

// Lane 8.
#[tokio::test]
async fn gone_drains_an_out_copy_and_refuses_an_in_copy() {
    let fleet = Fleet::start().await;
    let node = fleet.node(0);
    let a = fleet.routed(0, "a", "api", 1).await;
    let b = fleet.routed(0, "b", "api", 1).await;
    ensured(&ensure(node, out(a, true, Some(CopyRotation::In))).await);
    let withdrawn = Arc::new(Mutex::new(Vec::new()));
    *node.fake.on_stop.lock().unwrap() = Some(Box::new({
        let (withdrawn, runtime) = (Arc::clone(&withdrawn), node.runtime.clone());
        move |stopping: &str| {
            let stopping = ContainerId::parse(stopping).unwrap();
            withdrawn
                .lock()
                .unwrap()
                .push(runtime.stopping_ids_for_test().contains(&stopping));
        }
    }));
    let seen = node.requests().len();

    ensured(&ensure(node, gone(a)).await);

    assert_eq!(
        *withdrawn.lock().unwrap(),
        [true],
        "drained before the stop"
    );
    let paths = node
        .requests()
        .split_off(seen)
        .into_iter()
        .map(|(method, path)| format!("{method} {path}"))
        .collect::<Vec<_>>();
    let stop = paths
        .iter()
        .position(|path| *path == format!("POST /containers/{a}/stop"));
    let remove = paths
        .iter()
        .position(|path| path.starts_with(&format!("DELETE /containers/{a}")));
    assert!(
        stop.is_some() && stop < remove,
        "stop before removal: {paths:?}"
    );
    assert!(node.container(a).is_none());

    let reply = ensure(node, gone(b)).await;
    refused(&reply, ContainerRefusalReason::InRotation);
    assert!(node.running(b));
    assert_eq!(node.rotation(b).await, CopyRotation::In);
}

// Lane 9.
#[tokio::test]
async fn older_copy_and_stale_expect() {
    let fleet = Fleet::start().await;
    let newer = fleet.routed_as(1, "new", redeployed("api"), 2).await;
    let older = fleet.pending(0, "old", "api", 1).await;

    let reply = ensure(
        fleet.node(0),
        into(older, None, Some(CopyRotation::Pending)),
    )
    .await;
    let message = refused(&reply, ContainerRefusalReason::OlderThanIn);
    assert!(message.contains(&newer.to_string()), "{message}");
    assert_eq!(fleet.node(0).rotation(older).await, CopyRotation::Pending);

    let stale = ensure(fleet.node(1), out(newer, true, Some(CopyRotation::Pending))).await;
    refused(&stale, ContainerRefusalReason::RotationMismatch);
    assert_eq!(fleet.node(1).rotation(newer).await, CopyRotation::In);
}

/// A Server that is off runs nothing, so what it last ran neither holds back a copy here
/// nor lets the last answering one go.
#[tokio::test]
async fn a_server_that_is_off_holds_back_no_copy_and_vouches_for_none() {
    let fleet = Fleet::start().await;
    fleet.routed_as(2, "off", redeployed("api"), 3).await;
    fleet.power_off(2);
    let node = fleet.node(0);
    let copy = fleet.pending(0, "new", "api", 2).await;

    let reply = ensure(node, into(copy, None, Some(CopyRotation::Pending))).await;
    assert_eq!(rotation_of(&reply), CopyRotation::In, "{reply:?}");

    let last = ensure(node, out(copy, false, Some(CopyRotation::In))).await;
    let message = refused(&last, ContainerRefusalReason::LastIn);
    let off = &fleet.node(2).row.name;
    assert!(
        message.contains(&format!("{off} didn't answer")),
        "{message}"
    );
}

/// Ployz stopped or frozen on a Server that still answers pings keeps every proxy from
/// confirming a new route, so a copy started for one would only be left serving. The refusal
/// and its retries leave the Service's deploy history as it was, and a caller admission
/// refuses anyway isn't told which Server is silent.
#[tokio::test]
async fn a_silent_ployz_on_a_server_that_answers_pings_refuses_a_routed_copy_before_it_starts() {
    let mut fleet = Fleet::with_servers(3).await;
    let new = |key, spec| ContainerWant::Running {
        container: RunTarget::New(new_copy(key, spec, 1)),
        rotation: RunRotation::Pending,
        run: None,
    };
    let unrouted = ResolvedServiceSpec {
        ports: Vec::new(),
        ..spec("worker")
    };
    let silent = fleet.node(2).row.name.clone();
    for key in ["first", "second"] {
        present(&ensure(fleet.node(0), new(key, spec("api"))).await);
    }
    let shipped = deploy_history(fleet.node(0), &spec("api")).await;
    assert_eq!(shipped.deploys.len(), 2);
    let creates = |node: &Node| {
        (node.requests().iter())
            .filter(|(_, path)| path.contains("/containers/create"))
            .count()
    };
    let created = creates(fleet.node(0));
    fleet.unheard(0, 2, true);

    let node = fleet.node(0);
    let wanted = new("routed", spec("api"));
    let check = op::CheckContainer::into_request(EnsureContainerRequest {
        deploy_lease: None,
        want: wanted.clone(),
        rule: None,
        versions: Vec::new(),
    });
    let checked = node
        .service
        .check_container(Request::new(check.encode().unwrap()))
        .await
        .unwrap()
        .into_inner()
        .decode_response()
        .unwrap();
    let mut replies = vec![checked];
    for _ in 0..3 {
        replies.push(ensure_answer(node, wanted.clone()).await);
    }
    for reply in replies {
        let RpcResponseBody::Error(error) = &reply.body else {
            panic!("expected a refusal, got {reply:?}");
        };
        assert_eq!(error.code, RpcErrorCode::Unavailable);
        assert!(
            (error.message).contains(&format!("Ployz isn't answering on {silent}")),
            "{error:?}"
        );
    }
    assert_eq!(creates(node), created);
    assert_eq!(deploy_history(node, &spec("api")).await, shipped);

    let mut stranger = Request::new(ensure_request(wanted.clone()).encode().unwrap());
    (stranger.metadata_mut()).insert(ployz_core::OPERATOR_SCOPE_HEADER, "1".parse().unwrap());
    let Err(refusal) = node.service.ensure_container(stranger).answered().await else {
        panic!("expected admission to refuse a caller nothing signed for");
    };
    assert_eq!(refusal.code(), tonic::Code::PermissionDenied);
    assert!(!refusal.message().contains(silent.as_str()), "{refusal:?}");
    present(&ensure(node, new("unrouted", unrouted)).await);

    fleet.unheard(0, 2, false);
    present(&ensure(fleet.node(0), wanted).await);
}

// Lane 10.
#[tokio::test]
async fn in_for_an_out_copy_then_repeated_out() {
    let fleet = Fleet::start().await;
    let node = fleet.node(0);
    let a = fleet.routed(0, "a", "api", 1).await;
    ensured(&ensure(node, out(a, true, Some(CopyRotation::In))).await);

    let back = ensure(node, into(a, None, Some(CopyRotation::Out))).await;
    let message = refused(&back, ContainerRefusalReason::RotationMismatch);
    assert!(message.contains("Out is final"), "{message}");
    assert_eq!(node.rotation(a).await, CopyRotation::Out);

    let repeat = ensure(node, out(a, false, Some(CopyRotation::In))).await;
    ensured(&repeat);
    assert!(!wrote_rotation(&repeat), "{repeat:?}");
    assert_eq!(rotation_of(&repeat), CopyRotation::Out);
}

/// Deploy 1 read B acked and decided A may leave. Deploy 2 then took B out and
/// removed it. Deploy 1's Out for A still expects A In, which it is, so only the
/// owner's guard keeps the Service from emptying.
#[tokio::test]
async fn stale_out_race() {
    let fleet = Fleet::start().await;
    let api = service("api");
    let a = fleet.routed(0, "a", "api", 1).await;
    let b = fleet.routed(1, "b", "api", 1).await;
    fleet.ack_all(&api, &[a, b]);

    ensured(&ensure(fleet.node(1), out(b, true, Some(CopyRotation::In))).await);
    ensured(&ensure(fleet.node(1), gone(b)).await);
    fleet.check_rotation(b, None).await;

    let reply = ensure(fleet.node(0), out(a, false, Some(CopyRotation::In))).await;

    refused(&reply, ContainerRefusalReason::LastIn);
    assert_eq!(fleet.node(0).rotation(a).await, CopyRotation::In);
}

/// A late Out for A read B's row In, and before it reached its turn another run took
/// B out. B's row still read In when A's guard read it, so only B's owner knows B left.
#[tokio::test]
async fn an_out_that_read_its_sibling_in_before_the_sibling_left_is_refused() {
    let fleet = Fleet::start().await;
    let api = service("api");
    let a = fleet.routed(0, "a", "api", 1).await;
    let b = fleet.routed(1, "b", "api", 1).await;
    fleet.ack_all(&api, &[a, b]);
    let reading = fleet.inventory.hold(1);

    let (late, ()) = tokio::join!(
        ensure(fleet.node(0), out(a, false, Some(CopyRotation::In))),
        async {
            reading.wait().await;
            ensured(&ensure(fleet.node(1), out(b, false, Some(CopyRotation::In))).await);
            reading.wait().await;
        }
    );

    refused(&late, ContainerRefusalReason::LastIn);
    assert_eq!(fleet.node(0).rotation(a).await, CopyRotation::In);
    assert_eq!(fleet.node(1).rotation(b).await, CopyRotation::Out);
}

/// Two Outs race on the last two copies. A's owner has marked A leaving and is asking
/// B's owner when B's Out asks A's: B's sees A leaving and refuses, then A's sees B
/// still In and lets A go.
#[tokio::test]
async fn of_two_outs_racing_on_the_last_two_copies_one_is_refused() {
    let fleet = Fleet::start().await;
    let api = service("api");
    let a = fleet.routed(0, "a", "api", 1).await;
    let b = fleet.routed(1, "b", "api", 1).await;
    fleet.ack_all(&api, &[a, b]);
    let asking = fleet.hold_inspect(1);

    let (first, second) = tokio::time::timeout(SETTLE * 4, async {
        tokio::join!(
            ensure(fleet.node(0), out(a, false, Some(CopyRotation::In))),
            async {
                asking.wait().await;
                let second = ensure(fleet.node(1), out(b, false, Some(CopyRotation::In))).await;
                asking.wait().await;
                second
            }
        )
    })
    .await
    .expect("A's Out asks B's owner, so the held inspect is reached");

    refused(&second, ContainerRefusalReason::LastIn);
    ensured(&first);
    assert_eq!(fleet.node(0).rotation(a).await, CopyRotation::Out);
    assert_eq!(fleet.node(1).rotation(b).await, CopyRotation::In);
}

/// `api` renamed to `web`: the same Service ID routed under the new name.
fn renamed() -> ResolvedServiceSpec {
    let mut renamed = spec("web");
    renamed.service_id = spec("api").service_id;
    renamed
}

#[tokio::test]
async fn a_renamed_copy_stands_in_for_the_last_copy_under_the_old_name() {
    let fleet = Fleet::start().await;
    let old = fleet.routed(0, "a", "api", 1).await;
    let new = fleet.routed_as(1, "b", renamed(), 2).await;
    fleet.ack_all(&service("api"), &[old]);
    fleet.ack_all(&service("web"), &[new]);

    let reply = ensure(fleet.node(0), out(old, false, Some(CopyRotation::In))).await;

    ensured(&reply);
    assert_eq!(fleet.node(0).rotation(old).await, CopyRotation::Out);
}

#[tokio::test]
async fn another_service_under_another_name_stands_in_for_nothing() {
    let fleet = Fleet::start().await;
    let api = fleet.routed(0, "a", "api", 1).await;
    let web = fleet.routed(1, "b", "web", 1).await;
    fleet.ack_all(&service("api"), &[api]);
    fleet.ack_all(&service("web"), &[web]);

    let reply = ensure(fleet.node(0), out(api, false, Some(CopyRotation::In))).await;

    refused(&reply, ContainerRefusalReason::LastIn);
    assert_eq!(fleet.node(0).rotation(api).await, CopyRotation::In);
}

#[tokio::test]
async fn of_two_outs_racing_across_a_rename_one_is_refused() {
    let fleet = Fleet::start().await;
    let old = fleet.routed(0, "a", "api", 1).await;
    let new = fleet.routed_as(1, "b", renamed(), 2).await;
    fleet.ack_all(&service("api"), &[old]);
    fleet.ack_all(&service("web"), &[new]);
    let asking = fleet.hold_inspect(1);

    let (first, second) = tokio::time::timeout(SETTLE * 4, async {
        tokio::join!(
            ensure(fleet.node(0), out(old, false, Some(CopyRotation::In))),
            async {
                asking.wait().await;
                let second = ensure(fleet.node(1), out(new, false, Some(CopyRotation::In))).await;
                asking.wait().await;
                second
            }
        )
    })
    .await
    .expect("the old copy's Out asks the new copy's owner, so the held inspect is reached");

    refused(&second, ContainerRefusalReason::LastIn);
    ensured(&first);
    assert_eq!(fleet.node(1).rotation(new).await, CopyRotation::In);
}

#[tokio::test]
async fn of_two_outs_racing_across_a_rename_on_one_machine_one_is_refused() {
    let fleet = Fleet::start().await;
    let old = fleet.routed(0, "a", "api", 1).await;
    let new = fleet.routed_as(0, "b", renamed(), 2).await;
    fleet.ack_all(&service("api"), &[old]);
    fleet.ack_all(&service("web"), &[new]);
    // Both Outs queue on the one claim of their Service before either runs: a claim keyed
    // by name would let each pass under its own name.
    let node = fleet.node(0);
    let api = ployz_core::ServiceKey::new(service("api").namespace, spec("api").service_id);
    let claims = node.service.local.owner().claims();
    let claim = claims.service_for_test(&api).await;
    let alone = claims.service_holders_for_test(&api);
    let mut first = Box::pin(ensure(node, out(old, false, Some(CopyRotation::In))));
    let mut second = Box::pin(ensure(node, out(new, false, Some(CopyRotation::In))));
    let queued = Box::pin(async {
        while claims.service_holders_for_test(&api) < alone + 2 {
            tokio::task::yield_now().await;
        }
    });
    tokio::select! {
        biased;
        reply = &mut first => panic!("an Out ended under its Service's claim: {reply:?}"),
        reply = &mut second => panic!("an Out ended under its Service's claim: {reply:?}"),
        () = queued => {}
    }
    drop(claim);

    let (first, second) = tokio::join!(first, second);

    let refused = [&first, &second]
        .into_iter()
        .filter(|reply| matches!(reply, EnsuredContainer::Refused { .. }))
        .count();
    assert_eq!(refused, 1, "{first:?} {second:?}");
    let still_in = [old, new].into_iter().map(|id| fleet.node(0).rotation(id));
    let mut in_count = 0;
    for rotation in still_in {
        in_count += usize::from(rotation.await == CopyRotation::In);
    }
    assert_eq!(in_count, 1, "one copy stays In");
}

/// An inspect that began while the copy was marked leaving reports the mark, however the
/// Out that set it ends while Docker answers. Reading the mark after the rotation could
/// pair an In read before the Out's write with a mark already cleared.
#[tokio::test]
async fn an_inspect_reports_the_leaving_mark_it_began_under() {
    let fleet = Fleet::start().await;
    let node = fleet.node(0);
    let a = fleet.routed(0, "a", "api", 1).await;
    let machine = fleet.id(0);
    let leaving = node.runtime.lifecycle().leave(a);
    let docker = node.hold_inspect();

    let (answer, ()) = tokio::join!(
        node.runtime
            .observation()
            .inspect_managed_details(&a, &machine),
        async {
            docker.wait().await;
            drop(leaving);
            docker.wait().await;
        }
    );

    let answer = answer.unwrap();
    assert!(answer.leaving);
    assert_eq!(*answer.container.rotation(), CopyRotation::In);
    assert!(
        !node
            .runtime
            .observation()
            .inspect_managed_details(&a, &fleet.id(0))
            .await
            .unwrap()
            .leaving
    );
}

/// A sibling whose owner doesn't answer can't be confirmed In, so the copy stays In.
#[tokio::test]
async fn last_in_does_not_count_a_sibling_whose_owner_does_not_answer() {
    let fleet = Fleet::start().await;
    let api = service("api");
    let a = fleet.routed(0, "a", "api", 1).await;
    let b = fleet.routed(1, "b", "api", 1).await;
    fleet.ack_all(&api, &[a, b]);
    fleet.silence(1);

    let reply = ensure(fleet.node(0), out(a, false, Some(CopyRotation::In))).await;

    let message = refused(&reply, ContainerRefusalReason::LastIn);
    assert!(message.contains("couldn't confirm"), "{message}");
    assert_eq!(fleet.node(0).rotation(a).await, CopyRotation::In);
}

/// An In whose health fails answers with the verdict and leaves the copy, and its
/// record, as they were.
#[tokio::test]
async fn unhealthy_in_keeps_rotation() {
    let fleet = Fleet::start().await;
    let node = fleet.node(0);
    let unhealthy = json!({"Status": "running", "Health": {"Status": "unhealthy"}});
    let mut copies = Vec::new();
    for (key, rotation) in [
        ("pending", CopyRotation::Pending),
        ("held", CopyRotation::Held(run("run-a"))),
    ] {
        let reply = ensure(
            node,
            ContainerWant::Running {
                container: RunTarget::New(new_copy(key, checked_spec("api"), 1)),
                rotation: RunRotation::Pending,
                run: None,
            },
        )
        .await;
        let copy = present(&reply);
        if let CopyRotation::Held(_) = rotation {
            ensured(&ensure(node, held(copy, "run-a", Some(CopyRotation::Pending))).await);
        }
        node.set_state(copy, unhealthy.clone());
        copies.push((copy, rotation));
    }

    for (copy, rotation) in copies {
        let reply = ensure(node, into(copy, Some(run("run-a")), None)).await;

        let EnsuredContainer::Ensured {
            health: Some(health),
            ..
        } = &reply
        else {
            panic!("expected Ensured with a health verdict, got {reply:?}");
        };
        assert!(matches!(health, HealthVerdict::Failed { .. }), "{health:?}");
        assert_eq!(rotation_of(&reply), rotation);
        assert_eq!(node.rotation(copy).await, rotation);
    }
}

/// A Service without a healthcheck whose copies must stay up `MONITOR` to count
/// as started.
fn monitored_spec(name: &str) -> ResolvedServiceSpec {
    let mut spec = spec(name);
    spec.update.monitor_millis = Some(u64::try_from(MONITOR.as_millis()).unwrap());
    spec
}

const MONITOR: Duration = Duration::from_secs(3);

/// A Pending copy of `spec` on `node` that `deploy` created and waited healthy.
async fn settled_by(
    node: &Node,
    key: &str,
    spec: ResolvedServiceSpec,
    deploy: &str,
) -> ContainerId {
    let mut new = new_copy(key, spec, 1);
    new.answer = AnswerWhen::Settled;
    new.deployment_id = Some(run(deploy));
    let reply = ensure(
        node,
        ContainerWant::Running {
            container: RunTarget::New(new),
            rotation: RunRotation::Pending,
            run: None,
        },
    )
    .await;
    assert!(
        matches!(
            reply,
            EnsuredContainer::Ensured {
                health: Some(HealthVerdict::Healthy),
                ..
            }
        ),
        "{reply:?}"
    );
    present(&reply)
}

/// An In from the run that created a copy and waited it healthy reuses that
/// verdict instead of waiting the monitor window again.
#[tokio::test]
async fn in_reuses_the_health_its_run_settled() {
    let fleet = Fleet::start().await;
    let node = fleet.node(0);
    let copy = settled_by(node, "a", monitored_spec("api"), "run-a").await;

    let reply = ensure(
        node,
        into(copy, Some(run("run-a")), Some(CopyRotation::Pending)),
    )
    .await;

    assert_eq!(rotation_of(&reply), CopyRotation::In, "{reply:?}");
    assert_eq!(node.service.local.settles_for_test(&copy), 1);
}

/// A copy another run settled waits out its monitor window again.
#[tokio::test]
async fn in_from_another_run_settles_again() {
    let fleet = Fleet::start().await;
    let node = fleet.node(0);
    let copy = settled_by(node, "a", monitored_spec("api"), "run-a").await;

    let started = std::time::Instant::now();
    let reply = ensure(
        node,
        into(copy, Some(run("run-b")), Some(CopyRotation::Pending)),
    )
    .await;

    assert_eq!(rotation_of(&reply), CopyRotation::In, "{reply:?}");
    assert_eq!(node.service.local.settles_for_test(&copy), 2);
    assert!(
        started.elapsed() >= MONITOR * 3 / 4,
        "{:?}",
        started.elapsed()
    );
}

/// A copy restarted since its run settled it is a new Docker run, and settles again.
#[tokio::test]
async fn in_after_a_restart_settles_again() {
    let fleet = Fleet::start().await;
    let node = fleet.node(0);
    let copy = settled_by(node, "a", monitored_spec("api"), "run-a").await;
    node.set_state(
        copy,
        json!({"Status": "running", "StartedAt": chrono::Utc::now().to_rfc3339()}),
    );

    let reply = ensure(
        node,
        into(copy, Some(run("run-a")), Some(CopyRotation::Pending)),
    )
    .await;

    assert_eq!(rotation_of(&reply), CopyRotation::In, "{reply:?}");
    assert_eq!(node.service.local.settles_for_test(&copy), 2);
}

/// A copy its run settled healthy but whose check fails now is refused In.
#[tokio::test]
async fn in_for_a_settled_copy_now_unhealthy_is_refused() {
    let fleet = Fleet::start().await;
    let node = fleet.node(0);
    let copy = settled_by(node, "a", monitored_spec("api"), "run-a").await;
    let started_at = node.container(copy).unwrap()["State"]["StartedAt"].clone();
    node.set_state(
        copy,
        json!({"Status": "running", "StartedAt": started_at, "Health": {"Status": "unhealthy"}}),
    );

    let reply = ensure(
        node,
        into(copy, Some(run("run-a")), Some(CopyRotation::Pending)),
    )
    .await;

    let EnsuredContainer::Ensured {
        health: Some(health),
        ..
    } = &reply
    else {
        panic!("expected Ensured with a health verdict, got {reply:?}");
    };
    assert!(matches!(health, HealthVerdict::Failed { .. }), "{health:?}");
    assert_eq!(node.rotation(copy).await, CopyRotation::Pending);
}

/// A copy its run settled that has since stopped starts again for the In, and
/// that new Docker run settles again.
#[tokio::test]
async fn in_for_a_settled_copy_since_stopped_settles_again() {
    let fleet = Fleet::start().await;
    let node = fleet.node(0);
    let copy = settled_by(node, "a", monitored_spec("api"), "run-a").await;
    node.set_state(copy, json!({"Status": "exited", "ExitCode": 1}));

    let reply = ensure(
        node,
        into(copy, Some(run("run-a")), Some(CopyRotation::Pending)),
    )
    .await;

    assert_eq!(rotation_of(&reply), CopyRotation::In, "{reply:?}");
    assert_eq!(node.service.local.settles_for_test(&copy), 2);
}

/// An In write that lands after a Stopped want planned its stop, but before it took
/// the turn, keeps the copy running.
#[tokio::test]
async fn stopped_rechecks_rotation_under_the_turn() {
    let fleet = Fleet::start().await;
    let node = fleet.node(0);
    let a = fleet.pending(0, "a", "api", 1).await;
    let release = Arc::new(Notify::new());
    node.hold_turn(Arc::clone(&release)).await;

    let (reply, ()) = tokio::join!(ensure(node, stopped(a)), async {
        node.withdrawn(a).await;
        node.record(a, CopyRotation::In).await;
        release.notify_one();
    });

    refused(&reply, ContainerRefusalReason::InRotation);
    assert!(node.running(a));
    assert_eq!(node.rotation(a).await, CopyRotation::In);
}

/// A Held write that lands after a Gone want planned its removal keeps the copy.
#[tokio::test]
async fn gone_rechecks_rotation_under_the_turn() {
    let fleet = Fleet::start().await;
    let node = fleet.node(0);
    let a = fleet.pending(0, "a", "api", 1).await;
    let release = Arc::new(Notify::new());
    node.hold_turn(Arc::clone(&release)).await;

    let (reply, ()) = tokio::join!(ensure(node, gone(a)), async {
        node.withdrawn(a).await;
        node.record(a, CopyRotation::Held(run("run-a"))).await;
        release.notify_one();
    });

    refused(&reply, ContainerRefusalReason::InRotation);
    assert!(node.running(a));
    assert_eq!(node.rotation(a).await, CopyRotation::Held(run("run-a")));
}

/// A copy that stops after its health settled is not written In.
#[tokio::test]
async fn in_write_rechecks_that_the_copy_runs() {
    let fleet = Fleet::start().await;
    let node = fleet.node(0);
    let a = fleet.pending(0, "a", "api", 1).await;
    let before_turn = fleet.inventory.hold(2);

    let (reply, ()) = tokio::join!(
        ensure(node, into(a, None, Some(CopyRotation::Pending))),
        async {
            before_turn.wait().await;
            node.set_state(a, json!({"Status": "exited", "ExitCode": 1}));
            before_turn.wait().await;
        }
    );

    let EnsuredContainer::Ensured { health, .. } = &reply else {
        panic!("expected Ensured, got {reply:?}");
    };
    assert!(
        matches!(health, Some(HealthVerdict::Failed { .. })),
        "{health:?}"
    );
    assert_eq!(rotation_of(&reply), CopyRotation::Pending);
    assert_eq!(node.rotation(a).await, CopyRotation::Pending);
}

#[tokio::test]
async fn a_move_after_the_pre_read_is_caught_under_the_turn() {
    let fleet = Fleet::start().await;
    let node = fleet.node(0);
    let api = service("api");
    let a = fleet.routed(0, "a", "api", 1).await;
    let b = fleet.routed(1, "b", "api", 1).await;
    fleet.ack_all(&api, &[a, b]);
    let reading = fleet.inventory.hold(1);

    let (reply, ()) = tokio::join!(ensure(node, out(a, false, Some(CopyRotation::In))), async {
        reading.wait().await;
        let moved = tokio::time::timeout(
            SETTLE,
            ensure(node, held(a, "run-x", Some(CopyRotation::In))),
        )
        .await
        .expect("the turn is free while the guard reads peer inventories");
        ensured(&moved);
        reading.wait().await;
    });

    refused(&reply, ContainerRefusalReason::RotationMismatch);
    assert_eq!(node.rotation(a).await, CopyRotation::Held(run("run-x")));
}

#[tokio::test]
async fn a_running_copy_set_out_as_its_acked_sibling_exits_stays_routed() {
    let fleet = Fleet::start().await;
    let api = service("api");
    let a = fleet.routed(0, "a", "api", 1).await;
    fleet.addressed(0, a, "10.210.1.2").await;
    let b = fleet.routed(1, "b", "api", 2).await;
    fleet.addressed(1, b, "10.210.2.2").await;
    fleet.ack_all(&api, &[a, b]);
    let current = fleet.proxy_routes(&ProxyRoutes::new()).await;
    let reading = fleet.inventory.hold(1);

    let (reply, ()) = tokio::join!(
        ensure(fleet.node(0), out(a, false, Some(CopyRotation::In))),
        async {
            reading.wait().await;
            fleet
                .node(1)
                .set_state(b, json!({"Status": "exited", "ExitCode": 1}));
            assert!(matches!(
                fleet.observed(b).await.unwrap().runtime,
                ContainerRuntimeObservation::Exited { .. }
            ));
            reading.wait().await;
        }
    );

    ensured(&reply);
    assert!(fleet.node(0).running(a));
    fleet.check_rotation(a, Some(CopyRotation::Out)).await;
    let routes = fleet.proxy_routes(&current).await;
    let routed: BTreeSet<_> = routes[&api]
        .iter()
        .map(|serving| serving.as_observation().container_id)
        .collect();
    assert_eq!(routed, BTreeSet::from([a, b]));
}

/// A copy set Out exits, as around a Docker restart, and runs again. A proxy
/// kept it as the fallback beside its exited In sibling, and still routes it.
#[tokio::test]
async fn an_out_copy_that_exits_and_recovers_stays_routed() {
    let fleet = Fleet::start().await;
    let api = service("api");
    let a = fleet.routed(0, "a", "api", 1).await;
    fleet.addressed(0, a, "10.210.1.2").await;
    let b = fleet.routed(1, "b", "api", 2).await;
    fleet.addressed(1, b, "10.210.2.2").await;
    fleet.ack_all(&api, &[a, b]);
    let current = fleet.proxy_routes(&ProxyRoutes::new()).await;
    ensured(&ensure(fleet.node(0), out(a, false, Some(CopyRotation::In))).await);
    fleet.check_rotation(a, Some(CopyRotation::Out)).await;
    fleet
        .node(1)
        .set_state(b, json!({"Status": "exited", "ExitCode": 1}));
    fleet
        .node(0)
        .set_state(a, json!({"Status": "exited", "ExitCode": 137}));
    for id in [a, b] {
        assert!(matches!(
            fleet.observed(id).await.unwrap().runtime,
            ContainerRuntimeObservation::Exited { .. }
        ));
    }
    let while_exited = fleet.proxy_routes(&current).await;
    fleet.node(0).set_state(
        a,
        json!({"Status": "running", "StartedAt": chrono::Utc::now().to_rfc3339()}),
    );
    assert!(fleet.observed(a).await.unwrap().runtime.may_serve());
    let recovered = fleet.proxy_routes(&while_exited).await;

    let routed: BTreeSet<_> = recovered[&api]
        .iter()
        .map(|serving| serving.as_observation().container_id)
        .collect();
    assert_eq!(routed, BTreeSet::from([a, b]));
}

/// A newer local copy brought In while an In want read its guard rows is found under
/// the turn, though the rows read before it never named that copy.
#[tokio::test]
async fn older_than_in_relists_local_copies_under_the_turn() {
    let fleet = Fleet::start().await;
    let node = fleet.node(0);
    let a = fleet.pending(0, "a", "api", 1).await;
    let before_turn = fleet.inventory.hold(2);

    let (reply, b) = tokio::join!(
        ensure(node, into(a, None, Some(CopyRotation::Pending))),
        async {
            before_turn.wait().await;
            let b = fleet.routed_as(0, "b", redeployed("api"), 2).await;
            before_turn.wait().await;
            b
        }
    );

    let message = refused(&reply, ContainerRefusalReason::OlderThanIn);
    assert!(message.contains(&b.to_string()), "{message}");
    assert_eq!(node.rotation(a).await, CopyRotation::Pending);
    assert_eq!(node.rotation(b).await, CopyRotation::In);
}

/// OlderThanIn reads this Machine's copies from their labels and record, so a local
/// sibling whose health check hangs is never probed while the In want decides.
#[tokio::test]
async fn older_than_in_probes_no_local_copy() {
    let fleet = Fleet::start().await;
    let node = fleet.node(0);
    let (hanging, endpoint) = checked_at_endpoint("api", true).await;
    let pending = |key, spec, r#gen| ContainerWant::Running {
        container: RunTarget::New(new_copy(key, spec, r#gen)),
        rotation: RunRotation::Pending,
        run: None,
    };
    let b = present(&ensure(node, pending("b", hanging, 2)).await);
    let a = present(&ensure(node, pending("a", spec("api"), 1)).await);
    node.record(b, CopyRotation::In).await;
    fleet.check_rotation(b, Some(CopyRotation::In)).await;
    node.set_address(b, "127.0.0.1");

    let reply = ensure(node, into(a, None, Some(CopyRotation::Pending))).await;

    let message = refused(&reply, ContainerRefusalReason::OlderThanIn);
    assert!(message.contains(&b.to_string()), "{message}");
    assert_eq!(
        endpoint.hung.load(Ordering::SeqCst),
        0,
        "no health probe ran"
    );
}

/// The In write checks under the turn only that the copy runs, so a health check
/// that hangs once the copy settled holds up no other mutation on the Machine.
#[tokio::test]
async fn in_write_probes_nothing_under_the_turn() {
    let fleet = Fleet::start().await;
    let node = fleet.node(0);
    let (checked, endpoint) = checked_at_endpoint("api", false).await;
    let pending = |key, spec| ContainerWant::Running {
        container: RunTarget::New(new_copy(key, spec, 1)),
        rotation: RunRotation::Pending,
        run: None,
    };
    let a = present(&ensure(node, pending("a", checked)).await);
    let b = present(&ensure(node, pending("b", spec("worker"))).await);
    node.set_address(a, "127.0.0.1");
    let before_turn = fleet.inventory.hold(2);

    let (reply, ()) = tokio::join!(
        ensure(node, into(a, None, Some(CopyRotation::Pending))),
        async {
            before_turn.wait().await;
            endpoint.silent.store(true, Ordering::SeqCst);
            let taking = node.hold_inspect();
            before_turn.wait().await;
            // The In takes the turn, which inspects `a` first.
            taking.wait().await;
            let checking = node.hold_inspect();
            taking.wait().await;
            // The In holds the turn and reads whether `a` runs.
            checking.wait().await;
            // Probes after the turn inspect `a` first.
            let after_turn = node.hold_inspects_of(a).await;
            checking.wait().await;
            ensured(&ensure(node, held(b, "run-b", Some(CopyRotation::Pending))).await);
            // No probe hung under the turn, and none timed out before the Held finished.
            assert_eq!(
                (
                    endpoint.hung.load(Ordering::SeqCst),
                    endpoint.abandoned.load(Ordering::SeqCst)
                ),
                (0, false)
            );
            endpoint.silent.store(false, Ordering::SeqCst);
            drop(after_turn);
        }
    );

    assert_eq!(rotation_of(&reply), CopyRotation::In);
    assert_eq!(node.rotation(b).await, CopyRotation::Held(run("run-b")));
}

/// A Held and a Stopped that land while an In want reads its guard rows leave the
/// copy stopped: the In is refused before it starts anything.
#[tokio::test]
async fn refused_in_starts_nothing() {
    let fleet = Fleet::start().await;
    let node = fleet.node(0);
    let a = fleet.pending(0, "a", "api", 1).await;
    let reading = fleet.inventory.hold(1);

    let (reply, ()) = tokio::join!(
        ensure(node, into(a, None, Some(CopyRotation::Pending))),
        async {
            reading.wait().await;
            ensured(&ensure(node, held(a, "run-b", Some(CopyRotation::Pending))).await);
            ensured(&ensure(node, stopped(a)).await);
            reading.wait().await;
        }
    );

    refused(&reply, ContainerRefusalReason::RotationMismatch);
    assert!(!node.running(a), "the refused In started nothing");
    assert_eq!(node.rotation(a).await, CopyRotation::Held(run("run-b")));
}

/// Another run creates the slot, holds and stops the copy while an In want's create
/// still reads the slot as empty. The create adopts that copy and starts nothing.
#[tokio::test]
async fn an_in_that_adopts_a_held_copy_starts_nothing() {
    let fleet = Fleet::start().await;
    let node = fleet.node(0);
    let api = spec("api");
    let pending = ContainerWant::Running {
        container: RunTarget::New(new_copy("a", api.clone(), 1)),
        rotation: RunRotation::Pending,
        run: None,
    };
    let routed = ContainerWant::Running {
        container: RunTarget::New(new_copy("a", api, 1)),
        rotation: RunRotation::In {
            run: None,
            expect: Some(CopyRotation::Pending),
        },
        run: None,
    };
    let checking = node.hold_inspect();

    let (reply, a) = tokio::join!(ensure(node, routed), async {
        checking.wait().await;
        let creating = node.hold_answered();
        checking.wait().await;
        creating.wait().await;
        let a = present(&ensure(node, pending).await);
        ensured(&ensure(node, held(a, "run-b", Some(CopyRotation::Pending))).await);
        ensured(&ensure(node, stopped(a)).await);
        creating.wait().await;
        a
    });

    refused(&reply, ContainerRefusalReason::RotationMismatch);
    assert!(!node.running(a), "the refused In started nothing");
    assert_eq!(node.rotation(a).await, CopyRotation::Held(run("run-b")));
}

/// An In that lands after a Stopped want planned its stop, but before it withdrew the
/// copy, keeps the copy routed: the refused stop never withdraws it.
#[tokio::test]
async fn refused_stopped_never_withdraws_the_copy() {
    let fleet = Fleet::start().await;
    let node = fleet.node(0);
    let a = present(
        &ensure(
            node,
            ContainerWant::Running {
                container: RunTarget::New(new_copy("a", spec("api"), 1)),
                rotation: RunRotation::Pending,
                run: None,
            },
        )
        .await,
    );
    let stopping = node.runtime.subscribe_stopping_for_test();
    let planning = node.hold_inspect();

    let (reply, ()) = tokio::join!(ensure(node, stopped(a)), async {
        planning.wait().await;
        let stopping_read = node.hold_inspect();
        planning.wait().await;
        stopping_read.wait().await;
        let routed = ensure(node, into(a, None, Some(CopyRotation::Pending))).await;
        assert_eq!(rotation_of(&routed), CopyRotation::In, "{routed:?}");
        stopping_read.wait().await;
    });

    refused(&reply, ContainerRefusalReason::InRotation);
    assert!(node.running(a));
    assert_eq!(node.rotation(a).await, CopyRotation::In);
    assert!(
        !stopping.has_changed().unwrap(),
        "the refused stop never withdrew the copy"
    );
}

#[tokio::test]
async fn in_on_an_in_copy_starts_it() {
    let fleet = Fleet::start().await;
    let node = fleet.node(0);
    let a = fleet.routed(0, "a", "api", 1).await;
    node.set_state(a, json!({"Status": "exited", "ExitCode": 1}));

    let reply = ensure(node, into(a, None, None)).await;

    ensured(&reply);
    assert!(node.running(a));
    assert_eq!(rotation_of(&reply), CopyRotation::In);
}

#[tokio::test]
async fn settled_in_settles_health_once() {
    let fleet = Fleet::start().await;
    let node = fleet.node(0);
    let mut spec = spec("api");
    spec.update.monitor_millis = Some(1_000);
    let mut new = new_copy("a", spec, 1);
    new.answer = AnswerWhen::Settled;

    let reply = ensure(
        node,
        ContainerWant::Running {
            container: RunTarget::New(new),
            rotation: RunRotation::In {
                run: None,
                expect: None,
            },
            run: None,
        },
    )
    .await;

    assert!(
        matches!(
            reply,
            EnsuredContainer::Ensured {
                health: Some(HealthVerdict::Healthy),
                ..
            }
        ),
        "{reply:?}"
    );
    assert_eq!(rotation_of(&reply), CopyRotation::In);
    assert_eq!(node.service.local.settles_for_test(&present(&reply)), 1);
}

mod rotation_commands {
    use super::*;

    #[tokio::test]
    async fn allow_empty_takes_the_last_copy_out() {
        let fleet = Fleet::start().await;
        let a = fleet.routed(0, "a", "api", 1).await;

        refused(
            &ensure(fleet.node(0), out(a, false, None)).await,
            ContainerRefusalReason::LastIn,
        );
        ensured(&ensure(fleet.node(0), out(a, true, None)).await);
        assert_eq!(fleet.node(0).rotation(a).await, CopyRotation::Out);
    }

    #[tokio::test]
    async fn stopped_refuses_an_in_copy() {
        let fleet = Fleet::start().await;
        let a = fleet.routed(0, "a", "api", 1).await;

        refused(
            &ensure(fleet.node(0), stopped(a)).await,
            ContainerRefusalReason::InRotation,
        );
        assert!(fleet.node(0).running(a));
    }

    #[tokio::test]
    async fn gone_removes_a_pending_copy() {
        let fleet = Fleet::start().await;
        let a = fleet.pending(0, "a", "api", 1).await;

        ensured(&ensure(fleet.node(0), gone(a)).await);
        assert!(fleet.node(0).container(a).is_none());
    }

    #[tokio::test]
    async fn held_to_out_needs_no_allow_empty() {
        let fleet = Fleet::start().await;
        let a = fleet.routed(0, "a", "api", 1).await;
        ensured(&ensure(fleet.node(0), held(a, "run-a", Some(CopyRotation::In))).await);

        let reply = ensure(
            fleet.node(0),
            out(a, false, Some(CopyRotation::Held(run("run-a")))),
        )
        .await;

        ensured(&reply);
        assert_eq!(fleet.node(0).rotation(a).await, CopyRotation::Out);
    }

    #[tokio::test]
    async fn repeated_held_with_the_same_run_writes_nothing() {
        let fleet = Fleet::start().await;
        let node = fleet.node(0);
        let a = fleet.routed(0, "a", "api", 1).await;
        ensured(&ensure(node, held(a, "run-a", Some(CopyRotation::In))).await);
        let seen = node.requests().len();

        let repeat = ensure(node, held(a, "run-a", Some(CopyRotation::In))).await;

        ensured(&repeat);
        assert_eq!(rotation_of(&repeat), CopyRotation::Held(run("run-a")));
        assert!(
            node.requests()
                .split_off(seen)
                .iter()
                .all(|(method, _)| *method == axum::http::Method::GET),
            "a met Held touches no Docker state"
        );
        assert!(node.running(a));
    }

    #[tokio::test]
    async fn backward_move_is_refused() {
        let fleet = Fleet::start().await;
        let node = fleet.node(0);
        let a = fleet.routed(0, "a", "api", 1).await;
        ensured(&ensure(node, out(a, true, None)).await);

        let reply = ensure(node, held(a, "run-a", None)).await;

        refused(&reply, ContainerRefusalReason::RotationMismatch);
        assert_eq!(node.rotation(a).await, CopyRotation::Out);
        let pending = fleet.pending(0, "b", "api", 1).await;
        let message = refused(
            &ensure(node, out(pending, true, None)).await,
            ContainerRefusalReason::RotationMismatch,
        )
        .to_owned();
        assert!(message.contains("pending"), "{message}");
        assert_eq!(node.rotation(pending).await, CopyRotation::Pending);
    }

    #[tokio::test]
    async fn held_by_another_run_is_refused() {
        let fleet = Fleet::start().await;
        let node = fleet.node(0);
        let a = fleet.routed(0, "a", "api", 1).await;
        ensured(&ensure(node, held(a, "run-a", None)).await);

        refused(
            &ensure(node, held(a, "run-b", None)).await,
            ContainerRefusalReason::HeldByOtherRun,
        );
        refused(
            &ensure(node, into(a, None, None)).await,
            ContainerRefusalReason::HeldByOtherRun,
        );
        assert_eq!(node.rotation(a).await, CopyRotation::Held(run("run-a")));
    }

    #[tokio::test]
    async fn older_than_in_is_refused() {
        let fleet = Fleet::start().await;
        fleet.routed_as(2, "new", redeployed("api"), 3).await;
        let older = fleet.pending(0, "old", "api", 2).await;
        fleet.routed(1, "other", "web", 9).await;

        refused(
            &ensure(fleet.node(0), into(older, None, None)).await,
            ContainerRefusalReason::OlderThanIn,
        );
        assert!(fleet.node(0).running(older), "the refusal stops nothing");
        let same_gen = fleet.pending(0, "same", "api", 3).await;
        let reply = ensure(fleet.node(0), into(same_gen, None, None)).await;
        assert_eq!(rotation_of(&reply), CopyRotation::In, "{reply:?}");
    }

    /// A scale-up keeps the older copy and adds a newer one with the same spec, so
    /// the newer copy does not supersede it and a restart routes it again. The spec
    /// carries environment and Config content, which peer inventories redact.
    #[tokio::test]
    async fn a_held_copy_kept_beside_a_newer_one_comes_back_in() {
        let mut scaled = spec("api");
        scaled
            .container
            .environment
            .insert("SECRET".to_owned(), "value".into());
        for newer_on in [0, 1] {
            let fleet = Fleet::start().await;
            let older = fleet.routed_as(0, "old", scaled.clone(), 1).await;
            fleet.routed_as(newer_on, "new", scaled.clone(), 2).await;
            let restart = || Some(CopyRotation::Held(run("restart")));
            ensured(
                &ensure(
                    fleet.node(0),
                    held(older, "restart", Some(CopyRotation::In)),
                )
                .await,
            );

            let reply = ensure(fleet.node(0), into(older, Some(run("restart")), restart())).await;

            assert_eq!(
                rotation_of(&reply),
                CopyRotation::In,
                "newer on {newer_on}: {reply:?}"
            );
        }
    }

    /// A Deploy changed only the environment and replaced the copy on another Machine,
    /// but couldn't reach this one. The redacted inventories match, so only the newer
    /// copy's owner shows it replaced this one, and a restart keeps it out.
    #[tokio::test]
    async fn a_copy_an_environment_only_deploy_replaced_elsewhere_stays_out() {
        let with = |level: &str| {
            let mut spec = spec("api");
            spec.container
                .environment
                .insert("LOG_LEVEL".to_owned(), level.into());
            spec
        };
        let fleet = Fleet::start().await;
        let older = fleet.routed_as(0, "old", with("info"), 1).await;
        let newer = fleet.routed_as(1, "new", with("debug"), 2).await;
        let restart = || Some(CopyRotation::Held(run("restart")));
        ensured(
            &ensure(
                fleet.node(0),
                held(older, "restart", Some(CopyRotation::In)),
            )
            .await,
        );

        let reply = ensure(fleet.node(0), into(older, Some(run("restart")), restart())).await;
        let message = refused(&reply, ContainerRefusalReason::OlderThanIn);
        assert!(message.contains(&newer.to_string()), "{message}");

        // An owner that doesn't answer proves nothing either way, so the copy stays Held.
        fleet.silence(1);
        let reply =
            ensure_answer(fleet.node(0), into(older, Some(run("restart")), restart())).await;
        let RpcResponseBody::Error(error) = &reply.body else {
            panic!("expected the silent owner to leave the In unanswered, got {reply:?}");
        };
        assert_eq!(error.code, RpcErrorCode::Unavailable, "{error:?}");
        assert_eq!(
            fleet.node(0).rotation(older).await,
            CopyRotation::Held(run("restart"))
        );
    }

    /// A Deploy held the old copy and brought its replacement In: forced, after a limits
    /// change, or for an environment change another Machine's row cannot show. Its spec
    /// matches as far as this Machine sees, so only the run tells the old copy it was
    /// replaced when the Deploy restores it.
    #[tokio::test]
    async fn a_copy_its_restoring_run_replaced_stays_out() {
        for newer_on in [0, 1] {
            let fleet = Fleet::start().await;
            let older = fleet.routed(0, "old", "api", 1).await;
            let deploy = || Some(CopyRotation::Held(run("deploy-2")));
            ensured(
                &ensure(
                    fleet.node(0),
                    held(older, "deploy-2", Some(CopyRotation::In)),
                )
                .await,
            );
            let mut replacement = new_copy("new", spec("api"), 2);
            replacement.deployment_id = Some(run("deploy-2"));
            let created = ensure(
                fleet.node(newer_on),
                ContainerWant::Running {
                    container: RunTarget::New(replacement),
                    rotation: RunRotation::Pending,
                    run: None,
                },
            )
            .await;
            let newer = present(&created);
            let reply = ensure(
                fleet.node(newer_on),
                into(newer, None, Some(CopyRotation::Pending)),
            )
            .await;
            assert_eq!(rotation_of(&reply), CopyRotation::In, "{reply:?}");
            fleet.check_rotation(newer, Some(CopyRotation::In)).await;

            let reply = ensure(fleet.node(0), into(older, Some(run("deploy-2")), deploy())).await;

            let message = refused(&reply, ContainerRefusalReason::OlderThanIn);
            assert!(
                message.contains(&newer.to_string()),
                "newer on {newer_on}: {message}"
            );
            assert_eq!(fleet.node(0).rotation(older).await, deploy().unwrap());
        }
    }

    #[tokio::test]
    async fn wrong_expect_is_refused() {
        let fleet = Fleet::start().await;
        let node = fleet.node(0);
        let a = fleet.routed(0, "a", "api", 1).await;

        let reply = ensure(node, held(a, "run-a", Some(CopyRotation::Pending))).await;

        let message = refused(&reply, ContainerRefusalReason::RotationMismatch);
        assert!(
            message.contains("in") && message.contains("pending"),
            "{message}"
        );
        assert_eq!(node.rotation(a).await, CopyRotation::In);
    }

    #[tokio::test]
    async fn repeated_want_is_ensured() {
        let fleet = Fleet::start().await;
        let node = fleet.node(0);
        let a = fleet.routed(0, "a", "api", 1).await;

        let again = ensure(node, into(a, None, Some(CopyRotation::Pending))).await;

        ensured(&again);
        assert_eq!(rotation_of(&again), CopyRotation::In);
        ensured(&ensure(node, out(a, true, Some(CopyRotation::In))).await);
        let repeat = ensure(node, out(a, true, Some(CopyRotation::In))).await;
        ensured(&repeat);
        assert_eq!(rotation_of(&repeat), CopyRotation::Out);
    }

    #[tokio::test]
    async fn held_leaves_the_container_running() {
        let fleet = Fleet::start().await;
        let node = fleet.node(0);
        let a = fleet.routed(0, "a", "api", 1).await;
        let seen = node.requests().len();

        let reply = ensure(node, held(a, "run-a", Some(CopyRotation::In))).await;

        ensured(&reply);
        assert_eq!(rotation_of(&reply), CopyRotation::Held(run("run-a")));
        assert!(node.running(a));
        assert!(
            !node
                .requests()
                .split_off(seen)
                .iter()
                .any(|(_, path)| path.ends_with("/stop")),
            "Held sends no stop"
        );
        fleet
            .check_rotation(a, Some(CopyRotation::Held(run("run-a"))))
            .await;
    }

    #[tokio::test]
    async fn stopped_on_a_held_copy_stops_it_and_keeps_held() {
        let fleet = Fleet::start().await;
        let node = fleet.node(0);
        let a = fleet.routed(0, "a", "api", 1).await;
        ensured(&ensure(node, held(a, "run-a", Some(CopyRotation::In))).await);

        let reply = ensure(node, stopped(a)).await;

        ensured(&reply);
        assert!(node.container(a).is_some() && !node.running(a));
        assert_eq!(rotation_of(&reply), CopyRotation::Held(run("run-a")));
        assert_eq!(node.rotation(a).await, CopyRotation::Held(run("run-a")));
    }

    #[tokio::test]
    async fn unanswered_proxies_are_unknown_not_down() {
        let fleet = Fleet::start().await;
        let api = service("api");
        let a = fleet.routed(0, "a", "api", 1).await;
        fleet.ack(0, &api, &[a]);
        fleet.ack(1, &api, &[a]);
        fleet.ack(2, &api, &[a]);

        let heard = fleet.hear_routes(1, &api).await;
        let routed = Some(BTreeMap::from([(a, Routed::In)]));
        assert_eq!(
            heard.routes,
            BTreeMap::from([
                (fleet.id(0), routed.clone()),
                (fleet.id(1), routed.clone()),
                (fleet.id(2), routed)
            ]),
            "every proxy that answers is heard"
        );

        let routes = fleet.read_routes(1, &api).await;

        assert_eq!(
            routes.routes,
            BTreeMap::from([
                (fleet.id(0), None),
                (fleet.id(1), None),
                (fleet.id(2), None)
            ]),
            "a Machine whose proxy didn't answer is listed unanswered, Down or not"
        );
        assert!(routes.complete);
        let other = fleet.read_routes(0, &service("web")).await;
        assert_eq!(
            other.routes,
            BTreeMap::from([
                (fleet.id(0), None),
                (fleet.id(1), None),
                (fleet.id(2), None)
            ]),
            "every Machine is listed, with no row read"
        );
    }

    #[tokio::test]
    async fn read_routes_lists_a_machine_the_view_has_not_read_in_full() {
        let fleet = Fleet::start().await;
        let api = service("api");
        let late = machine_row(4);
        let mut members = fleet
            .node(0)
            .service
            .local()
            .record()
            .assignments()
            .to_vec();
        members.push(late.clone());
        fleet
            .node(0)
            .service
            .local()
            .owner()
            .mutate(move |store| store.set_assignments_for_test(members))
            .await
            .unwrap();
        let routes = fleet.read_routes(0, &api).await;

        assert_eq!(routes.routes.get(&late.id), Some(&None), "{routes:?}");
    }
}

/// Times 200 Out wants spread over 50 Services, each with an acked In sibling on
/// another Machine, so every want runs the full LastIn guard and the turn re-check.
#[tokio::test]
#[ignore = "perf probe: prints the p95 of 200 Out wants"]
async fn out_want_p95() {
    let fleet = Fleet::start().await;
    let mut kept = Vec::new();
    let mut wants = Vec::new();
    for index in 0..50 {
        let name = format!("svc-{index}");
        let keep = fleet.brought_in(1, &format!("{name}-keep"), &name, 1).await;
        let mut siblings = vec![keep];
        for copy in 0..4 {
            siblings.push(
                fleet
                    .brought_in(0, &format!("{name}-{copy}"), &name, 1)
                    .await,
            );
        }
        fleet.ack_all(&service(&name), &siblings);
        kept.push(keep);
        wants.extend(siblings.into_iter().skip(1));
    }
    for keep in kept {
        fleet.check_rotation(keep, Some(CopyRotation::In)).await;
    }
    let mut took = Vec::with_capacity(wants.len());
    for copy in wants {
        let started = std::time::Instant::now();
        let reply = ensure(fleet.node(0), out(copy, false, Some(CopyRotation::In))).await;
        took.push(started.elapsed());
        ensured(&reply);
    }

    took.sort_unstable();
    let p95 = *took.get(took.len() * 95 / 100 - 1).unwrap();
    println!("out_want_p95 p95 {:.3} ms", p95.as_secs_f64() * 1e3);
}

#[path = "preview_close_tests.rs"]
mod preview_close;

/// A Settled creation of `spec` on `node`, held at `point` until the test releases it.
fn held_creation(
    node: &Node,
    key: &str,
    spec: ResolvedServiceSpec,
    point: EnsurePausePoint,
) -> (
    tokio::task::JoinHandle<Result<EnsuredContainer, LocalMachineError>>,
    Arc<Notify>,
    Arc<Notify>,
) {
    let mut new = new_copy(key, spec, 1);
    new.answer = AnswerWhen::Settled;
    new.deployment_id = Some(run("run-a"));
    let reached = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let local = node.full().pausing_ensure_for_test(EnsurePause {
        point,
        reached: Arc::clone(&reached),
        release: Arc::clone(&release),
    });
    let creating = tokio::spawn(async move {
        local
            .ensure_full_access(ContainerWant::Running {
                container: RunTarget::New(new),
                rotation: RunRotation::Pending,
                run: None,
            })
            .await
    });
    (creating, reached, release)
}

/// A Settled creation of `spec` on `node` over the wire, held at `point` until the test
/// releases it.
fn held_creation_on_wire(
    node: &Node,
    key: &str,
    spec: ResolvedServiceSpec,
    point: EnsurePausePoint,
) -> (
    tokio::task::JoinHandle<RpcResponse>,
    Arc<Notify>,
    Arc<Notify>,
) {
    let reached = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let mut service = node.service.clone();
    service.local = service.local.pausing_ensure_for_test(EnsurePause {
        point,
        reached: Arc::clone(&reached),
        release: Arc::clone(&release),
    });
    (creation_on_wire(service, key, spec), reached, release)
}

/// A Settled creation of `spec` under `key` sent to `service` over the wire.
fn creation_on_wire(
    service: MachineService,
    key: &str,
    spec: ResolvedServiceSpec,
) -> tokio::task::JoinHandle<RpcResponse> {
    let mut new = new_copy(key, spec, 1);
    new.answer = AnswerWhen::Settled;
    new.deployment_id = Some(run("run-a"));
    tokio::spawn(async move {
        let want = ContainerWant::Running {
            container: RunTarget::New(new),
            rotation: RunRotation::Pending,
            run: None,
        };
        let request = op::EnsureContainer::into_request(EnsureContainerRequest {
            deploy_lease: None,
            want,
            rule: None,
            versions: Vec::new(),
        });
        service
            .ensure_container(Request::new(request.encode().unwrap()))
            .answered()
            .await
            .unwrap()
            .into_inner()
            .decode_response()
            .unwrap()
    })
}

/// A Leave on `node` held at its listing of the copies it will take. The returned
/// barrier releases it; the Leave holds the admission turn throughout.
async fn leave_held_at_listing(
    node: &Node,
) -> (
    tokio::task::JoinHandle<Result<ployz_core::Left, LocalMachineError>>,
    Arc<tokio::sync::Barrier>,
) {
    let listing = Arc::new(tokio::sync::Barrier::new(2));
    *node.fake.listed_hold.lock().unwrap() = Some(Arc::clone(&listing));
    let local = node.full();
    let leaving = tokio::spawn(async move { local.leave(ployz_core::LeaveRequest {}).await });
    listing.wait().await;
    (leaving, listing)
}

/// A Leave on `node`. This fleet has no volume plugin, so a Leave that stopped and
/// removed every copy fails at storage departure, and the Machine stays.
async fn failed_leave(node: &Node) {
    let left = node.full().leave(ployz_core::LeaveRequest {}).await;
    assert!(left.is_err(), "{left:?}");
}

/// The Server took a Settled creation after `what`.
async fn takes_creations_again(node: &Node, what: &str) {
    let mut again = new_copy("again", spec("api"), 1);
    again.answer = AnswerWhen::Settled;
    let reply = node
        .full()
        .ensure_full_access(ContainerWant::Running {
            container: RunTarget::New(again),
            rotation: RunRotation::Pending,
            run: None,
        })
        .await;
    assert!(
        matches!(
            reply,
            Ok(EnsuredContainer::Ensured {
                health: Some(HealthVerdict::Healthy),
                ..
            })
        ),
        "a Server takes Container work again after {what}: {reply:?}"
    );
}

/// The mark a call that overlapped `node`'s Leave carries.
fn departure(node: &Node) -> Departure {
    Departure {
        server: node.row.name.clone(),
    }
}

/// Wait for `creating` to reach its pause, or fail with what it answered instead.
async fn paused<T: std::fmt::Debug>(creating: &mut tokio::task::JoinHandle<T>, reached: &Notify) {
    tokio::select! {
        () = reached.notified() => {}
        answered = creating => panic!("the creation answered before its pause: {answered:?}"),
    }
}

/// `reply` as the error it carries.
fn wire_error(reply: RpcResponse) -> RpcError {
    let RpcResponseBody::Error(error) = reply.body else {
        panic!("expected an error, got {reply:?}");
    };
    error
}

/// A creation that passed the entry check and waited while a Leave ran and failed
/// still creates its copy on a Participating Server, so it keeps what it made and
/// answers Healthy. Replacing that with the removal would strand a running copy the
/// deploy never learns of (#2924).
#[tokio::test]
async fn a_creation_queued_behind_a_failed_leave_keeps_its_copy() {
    let fleet = Fleet::start().await;
    let node = fleet.node(0);
    let (mut creating, reached, release) =
        held_creation(node, "a", spec("api"), EnsurePausePoint::BeforeWork);
    paused(&mut creating, &reached).await;

    failed_leave(node).await;
    release.notify_one();
    let reply = creating.await.unwrap();

    let reply = reply.unwrap_or_else(|error| {
        panic!("a creation after a failed Leave answers what it made: {error}")
    });
    assert!(
        matches!(
            reply,
            EnsuredContainer::Ensured {
                health: Some(HealthVerdict::Healthy),
                ..
            }
        ),
        "{reply:?}"
    );
    let a = present(&reply);
    assert!(
        node.running(a),
        "the copy the creation answered keeps running"
    );
}

/// Container work runs while a Leave is under way, as on main. A stop or remove of
/// a copy the Leave already took runs as it would for any missing copy, so a deploy
/// tearing down old copies on a removed Server never reports them left running, and
/// a creation makes its copy and answers it.
#[tokio::test]
async fn stops_removes_and_creations_run_while_a_leave_is_under_way() {
    let fleet = Fleet::start().await;
    let node = fleet.node(0);
    let a = fleet.pending(0, "a", "api", 1).await;

    // The Leave's first step: every copy goes, and the mark says it is under way.
    node.runtime.lifecycle().remove_all_managed().await.unwrap();
    assert!(node.container(a).is_none());

    let reply = node.full().ensure_full_access(stopped(a)).await;
    let reply = reply.unwrap_or_else(|error| panic!("a stop during a Leave runs: {error}"));
    refused(&reply, ContainerRefusalReason::NotFound);

    let reply = node.full().ensure_full_access(gone(a)).await;
    let reply = reply.unwrap_or_else(|error| panic!("a remove during a Leave runs: {error}"));
    ensured(&reply);

    let mut new = new_copy("b", spec("api"), 1);
    new.answer = AnswerWhen::Settled;
    let reply = node
        .full()
        .ensure_full_access(ContainerWant::Running {
            container: RunTarget::New(new),
            rotation: RunRotation::Pending,
            run: None,
        })
        .await;
    let reply = reply.unwrap_or_else(|error| panic!("a creation during a Leave runs: {error}"));
    assert!(
        matches!(
            reply,
            EnsuredContainer::Ensured {
                health: Some(HealthVerdict::Healthy),
                ..
            }
        ),
        "{reply:?}"
    );
    assert!(node.running(present(&reply)));
}

/// A Leave that takes the copy while a deploy waits for it to settle: the creation
/// answers what it saw, the copy gone, marked with the Leave that took it, so the
/// deploy names the removal and not the app (#2924). Once a Leave fails, the Server
/// takes Container work again.
#[tokio::test]
async fn a_leave_that_took_a_settling_copy_marks_the_answer() {
    let fleet = Fleet::start().await;
    let node = fleet.node(0);
    let (mut settling, reached, release) = held_creation_on_wire(
        node,
        "a",
        monitored_spec("api"),
        EnsurePausePoint::BeforeSettle,
    );
    paused(&mut settling, &reached).await;

    // The Leave's first step: every copy goes, and the mark says it is under way.
    node.runtime.lifecycle().remove_all_managed().await.unwrap();
    release.notify_one();
    let error = wire_error(settling.await.unwrap());

    assert_eq!(error.code, RpcErrorCode::NotFound, "{error:?}");
    assert_eq!(error.departure(), Some(departure(node)), "{error:?}");
    failed_leave(node).await;
    takes_creations_again(node, "a failed Leave").await;
}

/// A Leave that began after a creation passed the entry check and before it made
/// its copy listed nothing to take, so the copy is the creation's to answer for. A
/// copy that then fails health answers its own verdict, naming it, marked with the
/// Leave, so the deploy removes the copy as it does any unhealthy one and names the
/// removal (#2924).
#[tokio::test]
async fn a_leave_under_way_marks_the_unhealthy_copy_a_creation_it_let_through_made() {
    let fleet = Fleet::start().await;
    let node = fleet.node(0);
    let (mut creating, reached, release) =
        held_creation_on_wire(node, "a", checked_spec("api"), EnsurePausePoint::BeforeWork);
    paused(&mut creating, &reached).await;

    node.runtime.lifecycle().remove_all_managed().await.unwrap();
    node.fake.exit_on_start.store(true, Ordering::SeqCst);
    release.notify_one();
    let reply = creating.await.unwrap();

    let ensured = reply.decode::<op::EnsureContainer>().unwrap();
    let EnsuredContainer::Ensured {
        now: ContainerNow::Present(observed),
        health:
            Some(HealthVerdict::Failed {
                observation: ContainerRuntimeObservation::Exited { code: 1 },
                departing,
                ..
            }),
        ..
    } = &ensured
    else {
        panic!("the copy's own verdict names it: {ensured:?}");
    };
    assert_eq!(*departing, Some(departure(node)), "{ensured:?}");
    assert_eq!(observed.container_id, node.only_copy());
    assert!(
        node.container(observed.container_id).is_some(),
        "the copy the Leave never listed stays until something removes it"
    );
    node.fake.exit_on_start.store(false, Ordering::SeqCst);
    failed_leave(node).await;
    takes_creations_again(node, "a failed Leave").await;
}

/// A Docker error on a copy's health inspect while a Leave is under way answers that
/// error as ever, marked with the Leave, and leaves the copy alone. When the Leave
/// then fails at that copy's stop, the copy still runs on a Server that stays, and
/// the deploy's usual cleanup of a failed start removes it (#2924).
#[tokio::test]
async fn a_docker_error_during_a_leave_keeps_its_answer_and_its_copy() {
    let fleet = Fleet::start().await;
    let node = fleet.node(0);
    let (mut settling, reached, release) = held_creation_on_wire(
        node,
        "b",
        monitored_spec("api"),
        EnsurePausePoint::BeforeSettle,
    );
    paused(&mut settling, &reached).await;
    let b = node.only_copy();
    assert!(node.running(b));

    // The Leave lists its copies and is held there; its stop of B then fails.
    node.fake.refuse_stop.store(true, Ordering::SeqCst);
    let (leaving, listing) = leave_held_at_listing(node).await;

    node.fake
        .fail_inspect_once
        .lock()
        .unwrap()
        .insert(b.to_string());
    release.notify_one();
    let error = wire_error(settling.await.unwrap());
    assert_eq!(error.code, RpcErrorCode::Internal, "{error:?}");
    assert_eq!(error.message, "Docker operation failed");
    assert!(
        error
            .cause
            .iter()
            .any(|cause| cause.contains("detail temporarily unavailable")),
        "the answer is Docker's own: {error:?}"
    );
    assert_eq!(error.departure(), Some(departure(node)), "{error:?}");

    listing.wait().await;
    let left = leaving.await.unwrap();
    assert!(left.is_err(), "{left:?}");
    assert!(
        node.running(b),
        "the copy the Leave failed to stop keeps running until the deploy removes it"
    );
    node.fake.refuse_stop.store(false, Ordering::SeqCst);
    takes_creations_again(node, "a failed Leave").await;
}

/// A creation that passed the entry check and waited while a Leave ran and failed
/// still runs on a Server that stays. When its copy then fails health, the answer
/// is that copy's own verdict, naming it and marked with no Leave, so the deploy
/// removes it as it would any unhealthy copy (#2924).
#[tokio::test]
async fn a_creation_queued_behind_a_failed_leave_answers_its_unhealthy_copy() {
    let fleet = Fleet::start().await;
    let node = fleet.node(0);
    let (mut creating, reached, release) =
        held_creation(node, "a", checked_spec("api"), EnsurePausePoint::BeforeWork);
    paused(&mut creating, &reached).await;

    failed_leave(node).await;
    node.fake.exit_on_start.store(true, Ordering::SeqCst);
    release.notify_one();
    let reply = creating.await.unwrap();

    let reply = reply.unwrap_or_else(|error| {
        panic!("a creation after a failed Leave answers the copy it made: {error}")
    });
    let EnsuredContainer::Ensured {
        now: ContainerNow::Present(observed),
        health: Some(HealthVerdict::Failed {
            departing: None, ..
        }),
        ..
    } = &reply
    else {
        panic!("the copy's own verdict names it, unmarked: {reply:?}");
    };
    assert!(
        node.container(observed.container_id).is_some(),
        "the unhealthy copy stays until the deploy removes it"
    );
}

/// A creation that arrives while a Leave holds the admission turn waits for it and
/// runs, as on main. When that Leave fails, the Server stays, so the creation makes
/// its copy there and answers it. A refusal would answer a Conflict for a Server the
/// deploy can still use (#2924).
#[tokio::test]
async fn a_creation_during_a_leave_that_fails_waits_and_completes() {
    let fleet = Fleet::start().await;
    let node = fleet.node(0);
    let (leaving, listing) = leave_held_at_listing(node).await;

    let creating = creation_on_wire(node.service.clone(), "a", spec("api"));
    tokio::task::yield_now().await;
    assert!(
        !creating.is_finished(),
        "a creation sent during a Leave waits for the Leave's turn"
    );

    listing.wait().await;
    let left = leaving.await.unwrap();
    assert!(left.is_err(), "{left:?}");
    let reply = creating.await.unwrap();
    if let RpcResponseBody::Error(error) = &reply.body {
        panic!("a creation during a Leave that failed answers what it made: {error:?}");
    }
    let ensured = reply.decode::<op::EnsureContainer>().unwrap();
    assert!(
        matches!(
            ensured,
            EnsuredContainer::Ensured {
                health: Some(HealthVerdict::Healthy),
                ..
            }
        ),
        "{ensured:?}"
    );
    assert!(node.running(present(&ensured)));
}

/// A resend of a creation whose reply was lost, arriving while a Leave is under way,
/// gets main's answer: the copy its first attempt made, re-observed. A Conflict here
/// would strand that copy when the Leave fails, since a deploy discards no slot after
/// a Conflict (#2924).
#[tokio::test]
async fn a_resend_during_a_leave_re_observes_its_copy() {
    let fleet = Fleet::start().await;
    let node = fleet.node(0);
    let api = spec("api");
    let mut first = new_copy("b", api.clone(), 1);
    first.answer = AnswerWhen::Settled;
    first.deployment_id = Some(run("run-a"));
    let reply = ensure(
        node,
        ContainerWant::Running {
            container: RunTarget::New(first),
            rotation: RunRotation::Pending,
            run: None,
        },
    )
    .await;
    let b = present(&reply);

    // The Leave lists B and is held there; its stop of B then fails, so the Leave fails.
    node.fake.refuse_stop.store(true, Ordering::SeqCst);
    let (leaving, listing) = leave_held_at_listing(node).await;

    let resending = creation_on_wire(node.service.clone(), "b", api);
    listing.wait().await;
    let left = leaving.await.unwrap();
    assert!(left.is_err(), "{left:?}");
    let reply = resending.await.unwrap();
    if let RpcResponseBody::Error(error) = &reply.body {
        panic!("a resend during a Leave re-observes its copy: {error:?}");
    }
    let ensured = reply.decode::<op::EnsureContainer>().unwrap();
    assert_eq!(present(&ensured), b, "{ensured:?}");
    assert!(
        matches!(
            ensured,
            EnsuredContainer::Ensured {
                health: Some(HealthVerdict::Healthy),
                ..
            }
        ),
        "{ensured:?}"
    );
    assert!(
        node.running(b),
        "the copy the Leave failed to stop keeps running"
    );
    assert_eq!(node.only_copy(), b, "the resend made no second copy");
    node.fake.refuse_stop.store(false, Ordering::SeqCst);
    takes_creations_again(node, "a failed Leave").await;
}

#[tokio::test]
async fn a_profile_alone_cannot_retire_a_proxy() {
    let mut fleet = Fleet::start().await;
    let api = service("api");
    let a = fleet.routed(0, "a", "api", 1).await;
    let b = fleet.routed(1, "b", "api", 1).await;
    fleet.ack(0, &api, &[a, b]);
    fleet.ack(1, &api, &[a, b]);
    fleet.without_ingress(0, 2);

    let read = fleet.hear_routes(0, &api).await;
    assert_eq!(read.routes.get(&fleet.id(2)), Some(&None), "{read:?}");
    assert!(read.complete, "{read:?}");

    let reply = ensure(fleet.node(0), out(a, false, Some(CopyRotation::In))).await;
    let message = refused(&reply, ContainerRefusalReason::LastIn);
    assert!(message.contains("machine-3"), "{message}");
    assert_eq!(fleet.node(0).rotation(a).await, CopyRotation::In);
}

#[path = "restore_fleet_tests.rs"]
mod restore;
