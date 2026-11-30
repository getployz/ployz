//! Tests for the runtime changes producer against the Corrosion stand-in.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use futures_util::StreamExt;
use ployz_core::{
    AdvertisedEndpoint, ContainerId, ContainerKind, ContainerObservation,
    ContainerRuntimeObservation, HealthObservation, Heard, Machine, MachineId, MachineName,
    MachineRuntime, MembershipEvidence, MembershipObservation, Namespace, OpaquePayload,
    ResolvedServiceSpec, RowKind, RowOp, RuntimeChange, RuntimeRows, ServiceId, ServiceName,
    WireGuardPublicKey,
};
use serde_json::json;
use tokio::sync::{mpsc, watch};
use tokio_stream::wrappers::UnboundedReceiverStream;
use tokio_util::sync::CancellationToken;
use tonic::Status;

use super::{Producer, RuntimeChangesStream, Sources, serve};
use crate::{
    corrosion::{MachinesSnapshot, ReplicatedObservations, fake_cluster::FakeCluster},
    machine::RuntimeWatchTelemetry,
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

/// The sources a test drives: the Machine view, the telemetry sample and its ticks.
struct Lab {
    machines: watch::Sender<MachinesSnapshot>,
    sample: Arc<Mutex<Option<RuntimeWatchTelemetry>>>,
    ticks: mpsc::UnboundedSender<()>,
    producer: Arc<Producer>,
}

impl Lab {
    async fn start(cluster: &FakeCluster, machines: Vec<Machine>) -> Self {
        let (machines_tx, machines_rx) = watch::channel(Some(Arc::new(ReplicatedObservations {
            observations: machines,
            incomplete_ids: Vec::new(),
        })));
        let sample = Arc::new(Mutex::new(None));
        let (ticks, ticks_rx) = mpsc::unbounded_channel();
        let sampled = sample.clone();
        let producer = Producer::start(
            Sources {
                entry: MachineId::parse(ENTRY_ID).unwrap(),
                store: cluster.store(),
                machines: machines_rx,
                sample: move || {
                    let sampled = sampled.lock().unwrap().clone();
                    async move { sampled }
                },
                ticks: UnboundedReceiverStream::new(ticks_rx),
                probe_interval: Duration::from_secs(3600),
                answers: |_| async { true },
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();
        Self {
            machines: machines_tx,
            sample,
            ticks,
            producer,
        }
    }

    fn open(&self) -> Reader {
        Reader {
            stream: serve(self.producer.clone()),
            rows: RuntimeRows::new(),
            live: Vec::new(),
        }
    }

    fn set_sample(&self, telemetry: RuntimeWatchTelemetry) {
        *self.sample.lock().unwrap() = Some(telemetry);
        self.ticks.send(()).unwrap();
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
async fn a_telemetry_sample_sends_only_the_machine_rows_it_changed() {
    let cluster = FakeCluster::start();
    let entry = machine("edge", ENTRY_ID, 1);
    let peer = machine("peer", PEER_ID, 2);
    let other = machine("other", "abcdefabcdefabcdefabcdefabcdefab", 3);
    let lab = Lab::start(&cluster, vec![entry, peer.clone(), other.clone()]).await;
    let states = |peer_state, other_state| RuntimeWatchTelemetry {
        states: BTreeMap::from([
            (peer.management_address(), peer_state),
            (other.management_address(), other_state),
        ]),
        ..RuntimeWatchTelemetry::default()
    };
    lab.set_sample(states(MembershipEvidence::Up, MembershipEvidence::Up));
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

    lab.set_sample(states(MembershipEvidence::Up, MembershipEvidence::Up));
    lab.set_sample(states(MembershipEvidence::Down, MembershipEvidence::Up));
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
                op @ (RowOp::Del { .. } | RowOp::Incomplete { .. }) => {
                    panic!("only puts: {op:?}")
                }
            })
            .collect::<Vec<_>>(),
        [peer.id.to_string()],
        "an unchanged sample sends nothing and a changed one sends only its Machine"
    );

    lab.machines
        .send_replace(Some(Arc::new(ReplicatedObservations {
            observations: vec![machine("edge", ENTRY_ID, 1), peer.clone()],
            incomplete_ids: vec![other.id],
        })));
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

#[tokio::test]
async fn a_store_that_cannot_open_its_subscriptions_refuses_the_stream() {
    let (store, server) = crate::corrosion::fake_cluster::store().await;
    let (_machines, machines) = watch::channel(None);
    let error = Producer::start(
        Sources {
            entry: MachineId::parse(ENTRY_ID).unwrap(),
            store,
            machines,
            sample: || async { None },
            ticks: futures_util::stream::pending(),
            probe_interval: Duration::from_secs(3600),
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
