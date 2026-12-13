//! Tests for the runtime changes producer against the Corrosion stand-in.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
    time::Duration,
};

use futures_util::StreamExt;
use ployz_core::authority::{Signed, Signer, Timestamp, join::JoinApproval};
use ployz_core::{
    AdvertisedEndpoint, ContainerId, ContainerKind, ContainerObservation,
    ContainerRuntimeObservation, HealthObservation, Heard, Machine, MachineId, MachineName,
    MachineRuntime, ManagementAddress, MembershipEvidence, MembershipObservation, Namespace,
    OpaquePayload, ResolvedServiceSpec, Row, RowKind, RowOp, RuntimeChange, RuntimeChangesRequest,
    RuntimeRows, SealingPublicKey, ServiceId, ServiceName, WireGuardPublicKey,
};
use serde_json::json;
use tokio::sync::{mpsc, watch};
use tokio_stream::wrappers::UnboundedReceiverStream;
use tokio_util::sync::CancellationToken;
use tonic::Status;

use super::{Producer, RuntimeChangesStream, Sources, serve};
use crate::corrosion::{
    MachinesSnapshot, MembershipStates, ReplicatedObservations, ViewedMachines,
    fake_cluster::FakeCluster,
};

const ENTRY_ID: &str = "0123456789abcdef0123456789abcdef";
const PEER_ID: &str = "fedcba9876543210fedcba9876543210";
const SERVICE_ID: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const FIRST: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const SECOND: &str = "2222222222222222222222222222222222222222222222222222222222222222";
const WAIT: Duration = Duration::from_secs(10);

fn machine(name: &str, id: &str, seed: u8) -> Machine {
    Machine {
        labels: Default::default(),
        accepts_builds: true,
        accepts_services: true,
        accepts_ingress: true,
        id: MachineId::parse(id).unwrap(),
        name: MachineName::parse(name).unwrap(),
        subnet: format!("10.210.{seed}.0/24").parse().unwrap(),
        public_key: WireGuardPublicKey([seed; 32]),
        public_ip: None,
        advertised_endpoints: vec![AdvertisedEndpoint(
            format!("203.0.113.{seed}:51820").parse().unwrap(),
        )],
        runtime: MachineRuntime::default(),
        join_approval: None,
        build_concurrency: None,
    }
}

fn approved(mut machine: Machine, issued_at: u64) -> Machine {
    let signer = Signer::from_seed(&[5; 32]);
    let issued_at = Timestamp::from_millis(issued_at).unwrap();
    let body = JoinApproval {
        cluster: SealingPublicKey::from_bytes([1; 32]),
        machine: (&machine).into(),
        network: "10.210.0.0/16".parse().unwrap(),
        sealing_recipient: machine.public_key,
        devices: vec![signer.public().into()],
        passkeys: Vec::new(),
        grants: Vec::new(),
        admitting_machines: Vec::new(),
        bootstrap: Vec::new(),
        issued_at,
        expires_at: issued_at.plus(600_000),
        signer: signer.public().into(),
        proposal: None,
    };
    machine.join_approval = Some(Signed::sign(&body, &signer).unwrap());
    machine
}

fn container(id: &str, display_name: &str) -> ContainerObservation {
    let resolved_spec: ResolvedServiceSpec = serde_json::from_value(json!({
        "service_id": ServiceId::parse(SERVICE_ID).unwrap(),
        "name": ServiceName::parse("api").unwrap(),
        "mode": { "mode": "replicated", "replicas": 1 },
        "container": { "image": "api:1", "pull_policy": "missing" }
    }))
    .unwrap();
    ContainerObservation::try_from(ployz_core::ContainerObservationParts {
        rotation: None,
        r#gen: None,
        container_id: ContainerId::parse(id).unwrap(),
        display_name: display_name.into(),
        created_at_unix_nanos: 1_700_000_000_000_000_000,
        machine_id: MachineId::parse(ENTRY_ID).unwrap(),
        namespace: Namespace::parse("app").unwrap(),
        kind: ContainerKind::ServiceContainer,
        runtime: ContainerRuntimeObservation::Running {
            health: HealthObservation::Healthy,
        },
        effective_healthcheck: None,
        resolved_spec,
        address: None,
        labels: Default::default(),
        stopped: false,
        run: None,
        log_driver: None,
        admission: None,
        replaced_by: None,
        handed_off: None,
    })
    .unwrap()
}

/// Write `observation`'s row as another Machine's replicated write would land.
fn write_container(cluster: &FakeCluster, observation: &ContainerObservation) {
    cluster.write(
        "INSERT INTO containers (id, container, machine_id) VALUES (?1, ?2, ?3) \
         ON CONFLICT (id) DO UPDATE SET container = excluded.container",
        [
            observation.container_id.to_string(),
            serde_json::to_string(observation).unwrap(),
            observation.machine_id.to_string(),
        ],
    );
}

fn write_incomplete_container(cluster: &FakeCluster, id: &str) {
    cluster.write("UPDATE containers SET container = '{}' WHERE id = ?", [id]);
}

fn delete_container(cluster: &FakeCluster, id: &str) {
    cluster.write("DELETE FROM containers WHERE id = ?", [id]);
}

struct Lab {
    machines: watch::Sender<MachinesSnapshot>,
    sample: Arc<Mutex<Option<MembershipStates>>>,
    ticks: mpsc::UnboundedSender<()>,
    /// How many samples the producer has taken.
    taken: watch::Receiver<usize>,
    /// Peers whose daemon misses every probe.
    silent: Arc<Mutex<BTreeSet<ManagementAddress>>>,
    /// Every address probed, in order.
    probed: Arc<Mutex<Vec<ManagementAddress>>>,
    producer: Arc<Producer>,
}

impl Lab {
    async fn start(cluster: &FakeCluster, machines: Vec<Machine>) -> Self {
        Self::probing_every(cluster, machines, Duration::from_secs(3600)).await
    }

    async fn probing_every(
        cluster: &FakeCluster,
        machines: Vec<Machine>,
        probe_interval: Duration,
    ) -> Self {
        Self::tuned(cluster, machines, probe_interval, super::REOPEN_PATIENCE).await
    }

    async fn tuned(
        cluster: &FakeCluster,
        machines: Vec<Machine>,
        probe_interval: Duration,
        reopen_patience: Duration,
    ) -> Self {
        let (machines_tx, machines_rx) = watch::channel(Some(Arc::new(ViewedMachines::new(
            ReplicatedObservations {
                observations: machines,
                incomplete_ids: Vec::new(),
            },
        ))));
        let sample = Arc::new(Mutex::new(Some(MembershipStates::new())));
        let (ticks, ticks_rx) = mpsc::unbounded_channel();
        let sampled = sample.clone();
        let (took, taken) = watch::channel(0);
        let silent: Arc<Mutex<BTreeSet<ManagementAddress>>> = Arc::default();
        let probed: Arc<Mutex<Vec<ManagementAddress>>> = Arc::default();
        let (silenced, probes) = (silent.clone(), probed.clone());
        let producer = Producer::start(
            Sources {
                entry: MachineId::parse(ENTRY_ID).unwrap(),
                store: cluster.store(),
                machines: machines_rx,
                sample: move || {
                    let sampled = sampled.lock().unwrap().clone();
                    took.send_modify(|taken| *taken += 1);
                    async move {
                        match sampled {
                            Some(states) => states,
                            None => std::future::pending().await,
                        }
                    }
                },
                ticks: UnboundedReceiverStream::new(ticks_rx),
                probe_interval,
                reopen_patience,
                answers: move |address| {
                    probes.lock().unwrap().push(address);
                    let answers = !silenced.lock().unwrap().contains(&address);
                    async move { answers }
                },
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();
        Self {
            machines: machines_tx,
            sample,
            ticks,
            taken,
            silent,
            probed,
            producer,
        }
    }

    fn silence(&self, machine: &Machine, silent: bool) {
        let mut set = self.silent.lock().unwrap();
        if silent {
            set.insert(machine.management_address());
        } else {
            set.remove(&machine.management_address());
        }
    }

    fn open(&self) -> Reader {
        self.open_with(RuntimeChangesRequest::default())
    }

    fn open_with(&self, request: RuntimeChangesRequest) -> Reader {
        Reader {
            stream: serve(self.producer.clone(), request),
            rows: RuntimeRows::new(),
            live: Vec::new(),
        }
    }

    async fn set_sample(&self, telemetry: impl Into<Option<MembershipStates>>) {
        let mut taken = self.taken.clone();
        let before = *taken.borrow_and_update();
        *self.sample.lock().unwrap() = telemetry.into();
        self.ticks.send(()).unwrap();
        tokio::time::timeout(WAIT, taken.wait_for(|taken| *taken > before))
            .await
            .expect("the producer takes the sample")
            .unwrap();
    }
}

/// One client of the route, folding what it receives.
struct Reader {
    stream: RuntimeChangesStream,
    rows: RuntimeRows,
    /// Every op of every `Rows` message after `Ready`, as sent.
    live: Vec<RowOp>,
}

impl Reader {
    async fn message(&mut self) -> RuntimeChange {
        let payload: Result<OpaquePayload, Status> = tokio::time::timeout(WAIT, self.stream.next())
            .await
            .expect("a runtime change in time")
            .expect("the stream stays open");
        let change: RuntimeChange = payload.unwrap().decode_json().unwrap();
        if self.rows.ready()
            && let RuntimeChange::Rows { ops, .. } = &change
        {
            self.live.extend(ops.iter().cloned());
        }
        self.rows.apply(change.clone()).unwrap();
        change
    }

    /// Read the snapshot: `Snapshot`, its rows, `Ready`.
    async fn snapshot(&mut self) {
        assert!(matches!(
            self.message().await,
            RuntimeChange::Snapshot { entry } if entry.as_str() == ENTRY_ID
        ));
        while !matches!(self.message().await, RuntimeChange::Ready) {}
    }

    async fn until(&mut self, done: impl Fn(&RuntimeRows) -> bool) {
        while !done(&self.rows) {
            self.message().await;
        }
    }
}

fn machine_row<'a>(rows: &'a RuntimeRows, id: &MachineId) -> &'a ployz_core::MachineRow {
    rows.view().machine(id).unwrap()
}

fn holds(rows: &RuntimeRows, id: &str, display_name: &str) -> bool {
    rows.view().containers().any(|container| {
        container.container_id.as_str() == id && container.display_name == display_name
    })
}

fn lacks(rows: &RuntimeRows, id: &str) -> bool {
    !rows.view().keys(RowKind::Container).any(|key| key == id)
}

#[tokio::test]
async fn a_stream_takes_the_snapshot_then_each_live_put_and_delete() {
    let cluster = FakeCluster::start();
    write_container(&cluster, &container(FIRST, "api-1"));
    let lab = Lab::start(&cluster, vec![machine("edge", ENTRY_ID, 1)]).await;
    let mut reader = lab.open();
    reader.snapshot().await;
    assert!(holds(&reader.rows, FIRST, "api-1"));
    let entry = reader.rows.view().machines().next().unwrap();
    assert_eq!(entry.membership, MembershipObservation::Up);
    assert_eq!(entry.heard, Some(Heard::Answered));

    write_container(&cluster, &container(SECOND, "api-2"));
    reader.until(|rows| holds(rows, SECOND, "api-2")).await;
    delete_container(&cluster, FIRST);
    reader.until(|rows| lacks(rows, FIRST)).await;
    assert_eq!(
        reader.live.last(),
        Some(&RowOp::Del {
            kind: RowKind::Container,
            key: FIRST.into()
        })
    );

    // A stream that opens now gets the same rows from memory.
    let mut late = lab.open();
    late.snapshot().await;
    assert_eq!(late.rows.view(), reader.rows.view());
}

#[tokio::test]
async fn a_reopened_subscription_sweeps_the_rows_its_snapshot_no_longer_lists() {
    let mut cluster = FakeCluster::start();
    write_container(&cluster, &container(FIRST, "api-1"));
    write_container(&cluster, &container(SECOND, "api-2"));
    let lab = Lab::start(&cluster, vec![machine("edge", ENTRY_ID, 1)]).await;
    let mut reader = lab.open();
    reader.snapshot().await;
    assert!(holds(&reader.rows, SECOND, "api-2"));

    cluster.stop();
    delete_container(&cluster, SECOND);
    write_container(&cluster, &container(FIRST, "api-1b"));
    cluster.restart();

    reader
        .until(|rows| lacks(rows, SECOND) && holds(rows, FIRST, "api-1b"))
        .await;
    assert!(
        !reader.live.iter().any(|op| matches!(
            op,
            RowOp::Del {
                kind: RowKind::Machine,
                ..
            }
        )),
        "a table's re-snapshot touches only its own rows: {:?}",
        reader.live
    );
}

#[tokio::test]
async fn a_lagging_stream_gets_each_keys_newest_row_and_skips_none() {
    let cluster = FakeCluster::start();
    write_container(&cluster, &container(FIRST, "v0"));
    let lab = Lab::start(&cluster, vec![machine("edge", ENTRY_ID, 1)]).await;
    let mut lagging = lab.open();
    lagging.snapshot().await;
    let mut eager = lab.open();
    eager.snapshot().await;

    const UPDATES: usize = 40;
    for version in 1..=UPDATES {
        write_container(&cluster, &container(FIRST, &format!("v{version}")));
    }
    write_container(&cluster, &container(SECOND, "last"));
    let newest = format!("v{UPDATES}");
    eager
        .until(|rows| holds(rows, FIRST, &newest) && holds(rows, SECOND, "last"))
        .await;

    lagging
        .until(|rows| holds(rows, FIRST, &newest) && holds(rows, SECOND, "last"))
        .await;
    assert_eq!(lagging.rows.view(), eager.rows.view());
    let puts = lagging
        .live
        .iter()
        .filter(|op| matches!(op, RowOp::Put(row) if row.key() == FIRST))
        .count();
    assert!(
        puts < UPDATES,
        "a lagging stream's outbox keeps only the newest put per key, got {puts}"
    );
}

#[tokio::test]
async fn container_changes_continue_while_the_admin_socket_is_silent() {
    let cluster = FakeCluster::start();
    let lab = Lab::start(&cluster, vec![machine("edge", ENTRY_ID, 1)]).await;
    let mut reader = lab.open();
    reader.snapshot().await;
    lab.set_sample(None).await;
    write_container(&cluster, &container(FIRST, "api-1"));
    reader.until(|rows| holds(rows, FIRST, "api-1")).await;
}

#[tokio::test]
async fn a_telemetry_sample_sends_only_the_machine_rows_it_changed() {
    let cluster = FakeCluster::start();
    let entry = machine("edge", ENTRY_ID, 1);
    let peer = machine("peer", PEER_ID, 2);
    let other = machine("other", "abcdefabcdefabcdefabcdefabcdefab", 3);
    let lab = Lab::start(&cluster, vec![entry, peer.clone(), other.clone()]).await;
    let states = |peer_state, other_state| {
        BTreeMap::from([
            (peer.management_address(), peer_state),
            (other.management_address(), other_state),
        ])
    };
    lab.set_sample(states(MembershipEvidence::Up, MembershipEvidence::Up))
        .await;
    let mut reader = lab.open();
    reader.snapshot().await;
    reader
        .until(|rows| {
            rows.view()
                .machines()
                .all(|row| row.membership == MembershipObservation::Up)
        })
        .await;
    reader.live.clear();

    lab.set_sample(states(MembershipEvidence::Up, MembershipEvidence::Up))
        .await;
    lab.set_sample(states(MembershipEvidence::Down, MembershipEvidence::Up))
        .await;
    reader
        .until(|rows| {
            rows.view().machines().any(|row| {
                row.machine.id == peer.id && row.membership == MembershipObservation::Down
            })
        })
        .await;
    assert_eq!(
        reader
            .live
            .iter()
            .map(|op| match op {
                RowOp::Put(row) => row.key(),
                op @ (RowOp::Del { .. } | RowOp::Incomplete { .. } | RowOp::Unrecognized) => {
                    panic!("only puts: {op:?}")
                }
            })
            .collect::<Vec<_>>(),
        [peer.id.to_string()],
        "an unchanged sample sends nothing and a changed one sends only its Machine"
    );

    lab.machines.send_replace(Some(Arc::new(ViewedMachines::new(
        ReplicatedObservations {
            observations: vec![machine("edge", ENTRY_ID, 1), peer.clone()],
            incomplete_ids: vec![other.id],
        },
    ))));
    reader
        .until(|rows| rows.view().incomplete(RowKind::Machine).count() == 1)
        .await;
    assert!(
        reader
            .rows
            .view()
            .machines()
            .any(|row| row.machine.id == other.id),
        "a Machine whose row won't decode keeps its last good row"
    );
}

#[tokio::test]
async fn a_compact_stream_sends_each_join_date_in_place_of_its_approval() {
    let cluster = FakeCluster::start();
    let entry = machine("edge", ENTRY_ID, 1);
    let peer = approved(machine("peer", PEER_ID, 2), 1_700_000_000_000);
    let lab = Lab::start(&cluster, vec![entry.clone(), peer.clone()]).await;
    let mut full = lab.open();
    let mut compact = lab.open_with(RuntimeChangesRequest {
        compact_machines: true,
    });
    full.snapshot().await;
    compact.snapshot().await;
    let peer_row = |reader: &Reader| machine_row(&reader.rows, &peer.id).clone();
    assert_eq!(peer_row(&full).machine, peer);
    assert_eq!(peer_row(&full).joined_at, peer.joined_at());
    assert_eq!(peer_row(&compact).machine.join_approval, None);
    assert_eq!(peer_row(&compact).joined_at(), peer.joined_at());

    let rejoined = approved(machine("peer", PEER_ID, 2), 1_700_000_600_000);
    lab.machines.send_replace(Some(Arc::new(ViewedMachines::new(
        ReplicatedObservations {
            observations: vec![entry, rejoined.clone()],
            incomplete_ids: Vec::new(),
        },
    ))));
    full.until(|rows| machine_row(rows, &peer.id).machine == rejoined)
        .await;
    compact
        .until(|rows| machine_row(rows, &peer.id).joined_at() == rejoined.joined_at())
        .await;
    assert!(compact.live.iter().all(|op| matches!(
        op,
        RowOp::Put(Row::Machine(row)) if row.machine.join_approval.is_none()
    )));
}

#[tokio::test]
async fn an_incomplete_row_is_never_a_delete() {
    let mut cluster = FakeCluster::start();
    write_container(&cluster, &container(FIRST, "api-1"));
    let lab = Lab::start(&cluster, vec![machine("edge", ENTRY_ID, 1)]).await;
    let mut reader = lab.open();
    reader.snapshot().await;

    write_incomplete_container(&cluster, FIRST);
    reader
        .until(|rows| rows.view().incomplete(RowKind::Container).count() == 1)
        .await;
    assert!(holds(&reader.rows, FIRST, "api-1"));

    // A re-snapshot that lists the row only as incomplete keeps it too.
    cluster.restart();
    write_container(&cluster, &container(SECOND, "api-2"));
    reader.until(|rows| holds(rows, SECOND, "api-2")).await;
    assert!(holds(&reader.rows, FIRST, "api-1"));
    assert!(
        !reader
            .live
            .iter()
            .any(|op| matches!(op, RowOp::Del { key, .. } if key == FIRST)),
        "{:?}",
        reader.live
    );

    let mut late = lab.open();
    late.snapshot().await;
    assert_eq!(late.rows.view(), reader.rows.view());
}

fn heard(rows: &RuntimeRows, id: MachineId) -> Option<Heard> {
    rows.view().machine(&id).and_then(|row| row.heard)
}

fn membership_of(peers: &[(&Machine, MembershipEvidence)]) -> MembershipStates {
    peers
        .iter()
        .map(|(machine, evidence)| (machine.management_address(), evidence.clone()))
        .collect()
}

#[tokio::test]
async fn without_an_admin_sample_the_entry_is_up_and_every_peer_unknown() {
    let cluster = FakeCluster::start();
    let entry = machine("edge", ENTRY_ID, 1);
    let peer = machine("peer", PEER_ID, 2);
    let lab = Lab::start(&cluster, vec![entry.clone(), peer.clone()]).await;
    let mut reader = lab.open();
    reader.snapshot().await;
    let membership = |id| {
        reader
            .rows
            .view()
            .machine(&id)
            .map(|row| row.membership.clone())
    };
    assert_eq!(membership(entry.id), Some(MembershipObservation::Up));
    assert_eq!(membership(peer.id), Some(MembershipObservation::Unknown));
    assert_eq!(heard(&reader.rows, entry.id), Some(Heard::Answered));
    assert_eq!(heard(&reader.rows, peer.id), None, "never probed");
}

#[tokio::test]
async fn a_peer_whose_daemon_stops_answering_is_heard_unanswered_until_it_answers() {
    let cluster = FakeCluster::start();
    let entry = machine("edge", ENTRY_ID, 1);
    let peer = machine("peer", PEER_ID, 2);
    let lab = Lab::probing_every(
        &cluster,
        vec![entry.clone(), peer.clone()],
        Duration::from_millis(20),
    )
    .await;
    lab.set_sample(membership_of(&[(&peer, MembershipEvidence::Up)]))
        .await;
    let mut reader = lab.open();
    reader.snapshot().await;
    reader
        .until(|rows| heard(rows, peer.id) == Some(Heard::Answered))
        .await;

    lab.silence(&peer, true);
    reader
        .until(|rows| heard(rows, peer.id) == Some(Heard::Unanswered))
        .await;
    assert!(
        reader.rows.view().machines().any(|row| {
            row.machine.id == peer.id && row.membership == MembershipObservation::Up
        }),
        "membership stays as gossip reports it"
    );
    assert_eq!(heard(&reader.rows, entry.id), Some(Heard::Answered));

    lab.silence(&peer, false);
    reader
        .until(|rows| heard(rows, peer.id) == Some(Heard::Answered))
        .await;
}

#[tokio::test]
async fn a_peer_whose_membership_reads_down_is_never_probed() {
    let cluster = FakeCluster::start();
    let entry = machine("edge", ENTRY_ID, 1);
    let up = machine("peer", PEER_ID, 2);
    let down = machine("other", "abcdefabcdefabcdefabcdefabcdefab", 3);
    let lab = Lab::probing_every(
        &cluster,
        vec![entry, up.clone(), down.clone()],
        Duration::from_millis(20),
    )
    .await;
    lab.silence(&up, true);
    lab.silence(&down, true);
    lab.set_sample(membership_of(&[
        (&up, MembershipEvidence::Up),
        (&down, MembershipEvidence::Down),
    ]))
    .await;
    let mut reader = lab.open();
    reader.snapshot().await;
    // Two missed probes in a row name the peer that invites RPC.
    reader
        .until(|rows| heard(rows, up.id) == Some(Heard::Unanswered))
        .await;
    assert_eq!(heard(&reader.rows, down.id), None);
    assert!(
        !lab.probed
            .lock()
            .unwrap()
            .contains(&down.management_address()),
        "a Machine that doesn't invite RPC is never probed"
    );
}

#[tokio::test]
async fn a_store_that_stays_away_ends_each_stream_with_one_unavailable_status() {
    let mut cluster = FakeCluster::start();
    let lab = Lab::tuned(
        &cluster,
        vec![machine("edge", ENTRY_ID, 1)],
        Duration::from_secs(3600),
        Duration::ZERO,
    )
    .await;
    let mut reader = lab.open();
    reader.snapshot().await;

    cluster.stop();
    let status = tokio::time::timeout(WAIT, reader.stream.next())
        .await
        .expect("the stream ends once the store stays away")
        .expect("a final status")
        .expect_err("the stream ends with a status, not a change");
    assert_eq!(status.code(), tonic::Code::Unavailable, "{status:?}");
    assert!(reader.stream.next().await.is_none());
}

#[tokio::test]
async fn a_store_that_cannot_open_its_subscriptions_refuses_the_stream() {
    let (store, server) = crate::corrosion::fake_cluster::store().await;
    let (_machines, machines) = watch::channel(None);
    let error = Producer::start(
        Sources {
            entry: MachineId::parse(ENTRY_ID).unwrap(),
            store,
            machines,
            sample: || async { MembershipStates::new() },
            ticks: futures_util::stream::pending(),
            probe_interval: Duration::from_secs(3600),
            reopen_patience: Duration::ZERO,
            answers: |_| async { true },
        },
        CancellationToken::new(),
    )
    .await
    .err()
    .expect("no subscription, no producer");
    assert!(error.to_string().contains("Corrosion"), "{error}");
    server.abort();
}

#[tokio::test]
async fn subscriptions_that_open_but_never_send_a_snapshot_end_the_stream() {
    use crate::corrosion::{ApiClient, ReplicatedStore};
    use axum::{Router, body::Body, routing::post};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let app = Router::new().route(
            "/v1/subscriptions",
            post(|| async {
                Body::from_stream(futures_util::stream::pending::<
                    Result<bytes::Bytes, std::io::Error>,
                >())
            }),
        );
        axum::serve(listener, app).await.unwrap();
    });

    let store = ReplicatedStore::new(ApiClient::http1(address, &"a".repeat(64)).unwrap());
    let entry = machine("edge", ENTRY_ID, 1);
    let (mut stream, _machines) = super::open_fixed(store, entry.id, vec![entry])
        .await
        .unwrap();
    tokio::time::pause();
    let status = tokio::time::timeout(Duration::from_secs(90), stream.next())
        .await
        .expect("a store that sends only headers must not keep the first snapshot pending")
        .expect("the stream reports its failure")
        .expect_err("no snapshot can be served without the table rows");
    assert_eq!(status.code(), tonic::Code::Unavailable, "{status:?}");
    assert!(stream.next().await.is_none());
    server.abort();
}
