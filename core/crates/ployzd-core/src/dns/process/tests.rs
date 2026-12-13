use std::{
    collections::BTreeSet,
    fs,
    net::{Ipv4Addr, SocketAddr, SocketAddrV4},
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use futures_util::{SinkExt, StreamExt};

use hickory_proto::{
    op::{Message, Metadata, Query as WireQuery, ResponseCode},
    rr::{Name, RData, Record, RecordType, rdata::A},
};
use ployz_core::{ContainerObservation, CopyRotation, Machine, MachineId};
use serde_json::json;
use tempfile::TempDir;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpStream, UdpSocket, UnixListener},
    sync::Notify,
    task::JoinHandle,
};
use tokio_util::{codec::LengthDelimitedCodec, sync::CancellationToken};

use super::{BATCH_LIMIT, BATCH_QUIET, DnsExit, Fixture, InstalledExe, serve_with};
use crate::{
    backoff::Doubling,
    corrosion::fake_cluster::{ContainerFeed, FakeCluster},
    dns::{
        listeners::{Keeper, Listeners, MemoryKeeper},
        spec::{CorrosionEndpoint, DnsSpec, SpecFile},
        tests::{machine, replica_observations, write_script},
    },
};

const TICK: Duration = Duration::from_millis(50);
const REFRESH: Duration = Duration::from_millis(200);
const SETTLE: Duration = Duration::from_secs(5);
const SILENCE: Duration = Duration::from_millis(300);
const INTERNAL: &str = "api.app.internal.";
const FORWARDED: &str = "example.com.";
const CONTAINERS: &str = "SELECT id, machine_id, container FROM containers ORDER BY id";
const BURST: u16 = 20;
const NO_REFRESH: Duration = Duration::from_secs(3600);
const MACHINES: &str = "SELECT id, info FROM machines ORDER BY name";

struct Harness {
    dir: TempDir,
    cluster: FakeCluster,
    keeper: MemoryKeeper,
    spec_file: SpecFile,
    spec: DnsSpec,
    exe: PathBuf,
    refresh: Duration,
}

impl Harness {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let cluster = FakeCluster::start();
        let spec_file = SpecFile::in_run_dir(dir.path());
        let keeper = MemoryKeeper::default();
        let sockets = Listeners::bind_ephemeral();
        keeper.keep(&sockets).unwrap();
        let token_file = dir.path().join("token");
        fs::write(&token_file, cluster.token()).unwrap();
        let spec = DnsSpec {
            machine: MachineId::random(),
            listen: sockets.listen(),
            local_subnet: "127.0.0.0/8".parse().unwrap(),
            upstreams: Vec::new(),
            corrosion: CorrosionEndpoint {
                api: cluster.address(),
                admin_socket: dir.path().join("admin.sock"),
                token_file,
            },
        };
        spec_file.publish(Some(&spec)).unwrap();
        let exe = dir.path().join("ployzd");
        install(&exe, "exit 0");
        Self {
            dir,
            cluster,
            keeper,
            spec_file,
            spec,
            exe,
            refresh: REFRESH,
        }
    }

    fn spawn(&self, shutdown: &CancellationToken) -> JoinHandle<std::io::Result<DnsExit>> {
        let keeper = self.keeper.clone();
        let spec = self.spec_file.clone();
        let resolv_conf = self.dir.path().join("resolv.conf");
        let exe = InstalledExe::at(self.exe.clone()).unwrap();
        let refresh = self.refresh;
        let shutdown = shutdown.clone();
        tokio::spawn(async move {
            serve_with(
                Fixture {
                    spec,
                    keeper: &keeper,
                    resolv_conf,
                    exe,
                    membership: TICK,
                    files: TICK,
                    refresh,
                    backoff: Doubling::between(
                        Duration::from_millis(20),
                        Duration::from_millis(100),
                    ),
                },
                shutdown,
            )
            .await
        })
    }

    async fn publish_replicas(&self, count: u16) {
        let store = self.cluster.store();
        for observation in replica_observations(count) {
            store.publish_container(&observation).await.unwrap();
        }
    }

    fn listen(&self) -> SocketAddr {
        self.spec.listen.into()
    }

    async fn answers(&self) -> Option<Vec<Ipv4Addr>> {
        ask_udp(self.listen(), INTERNAL, SILENCE)
            .await
            .map(|message| a_records(&message))
    }

    async fn wait_for_replicas(&self, count: usize) {
        eventually(move || async move {
            let answers = self.answers().await;
            if answers
                .as_ref()
                .is_some_and(|answers| answers.len() == count)
            {
                return Ok(());
            }
            Err(format!(
                "expected {count} replicas, last answer {answers:?}, statuses {:?}",
                self.keeper.statuses()
            ))
        })
        .await;
    }

    async fn publish(&self, observations: &[ContainerObservation]) {
        let store = self.cluster.store();
        for observation in observations {
            store.publish_container(observation).await.unwrap();
        }
    }

    async fn answer_set(&self) -> Option<BTreeSet<Ipv4Addr>> {
        self.answers()
            .await
            .map(|answers| answers.into_iter().collect())
    }

    async fn wait_for_answers(&self, expected: &[Ipv4Addr]) {
        let expected: BTreeSet<_> = expected.iter().copied().collect();
        let expected = &expected;
        eventually(move || async move {
            let answers = self.answer_set().await;
            if answers.as_ref() == Some(expected) {
                return Ok(());
            }
            Err(format!("expected {expected:?}, last answer {answers:?}"))
        })
        .await;
    }

    fn serve_admin_membership(&self) -> Arc<Mutex<Vec<serde_json::Value>>> {
        let states = Arc::new(Mutex::new(Vec::new()));
        let listener = UnixListener::bind(&self.spec.corrosion.admin_socket).unwrap();
        let answering = Arc::clone(&states);
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let mut framed = LengthDelimitedCodec::builder()
                    .big_endian()
                    .length_field_length(4)
                    .new_framed(stream);
                framed.next().await;
                let states = answering.lock().unwrap().clone();
                for state in states {
                    let frame = serde_json::to_vec(&json!({ "Json": state })).unwrap();
                    framed.send(frame.into()).await.unwrap();
                }
                framed
                    .send(serde_json::to_vec(&json!("Success")).unwrap().into())
                    .await
                    .unwrap();
            }
        });
        states
    }

    async fn ticks(&self, count: u64) {
        let mut ticks = self.keeper.subscribe_ticks();
        let from = *ticks.borrow_and_update();
        tokio::time::timeout(SETTLE, ticks.wait_for(|ticks| *ticks >= from + count))
            .await
            .expect("the process kept ticking")
            .unwrap();
    }
}

#[tokio::test]
async fn stays_silent_until_the_first_projection_load() {
    let mut harness = Harness::new();
    harness.publish_replicas(2).await;
    harness.cluster.stop();
    let shutdown = CancellationToken::new();
    let process = harness.spawn(&shutdown);

    let early = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    wait_for_status(&harness.keeper, "loading").await;
    early
        .send_to(&query(INTERNAL), harness.listen())
        .await
        .unwrap();
    assert!(
        recv(&early, SILENCE).await.is_none(),
        "answered before any projection was loaded"
    );

    let stale = harness.cluster.hold_query(CONTAINERS, 1);
    harness.cluster.restart();
    stale.wait().await;
    harness
        .publish(&[sent_out(replica_observations(2).pop().unwrap())])
        .await;
    let current = harness.cluster.hold_query(CONTAINERS, 1);
    stale.wait().await;
    tokio::time::timeout(SETTLE, current.wait()).await.unwrap();
    assert!(
        recv(&early, SILENCE).await.is_none(),
        "served a withdrawn address at startup"
    );
    current.wait().await;
    let queued = recv(&early, SETTLE)
        .await
        .expect("the queued query is answered after load");
    assert_eq!(a_records(&queued).len(), 1);
    assert!(
        harness
            .keeper
            .statuses()
            .contains(&"loading: Corrosion unavailable".to_owned()),
        "{:?}",
        harness.keeper.statuses()
    );

    shutdown.cancel();
    assert_eq!(process.await.unwrap().unwrap(), DnsExit::Stopped);
}

#[tokio::test]
async fn a_copy_sent_out_leaves_the_answers() {
    let harness = Harness::new();
    harness.publish_replicas(3).await;
    let shutdown = CancellationToken::new();
    let process = harness.spawn(&shutdown);
    harness.wait_for_replicas(3).await;

    let store = harness.cluster.store();
    for mut replica in replica_observations(3).into_iter().skip(1) {
        replica
            .try_update(|parts| parts.rotation = Some(CopyRotation::Out))
            .unwrap();
        store.publish_container(&replica).await.unwrap();
    }
    harness.wait_for_replicas(1).await;
    assert_eq!(
        harness.answers().await,
        Some(vec![Ipv4Addr::new(10, 210, 1, 1)])
    );

    shutdown.cancel();
    assert_eq!(process.await.unwrap().unwrap(), DnsExit::Stopped);
}

#[tokio::test]
async fn keeps_the_last_projection_while_corrosion_is_down() {
    let mut harness = Harness::new();
    harness.publish_replicas(2).await;
    let shutdown = CancellationToken::new();
    let process = harness.spawn(&shutdown);
    harness.wait_for_replicas(2).await;

    harness.cluster.stop();
    wait_for_status(&harness.keeper, "reconnecting to Corrosion").await;
    for _ in 0..5 {
        assert_eq!(harness.answers().await.map(|a| a.len()), Some(2));
        harness.ticks(1).await;
    }

    shutdown.cancel();
    assert_eq!(process.await.unwrap().unwrap(), DnsExit::Stopped);
}

#[tokio::test]
async fn reloads_after_corrosion_returns() {
    let mut harness = Harness::new();
    harness.publish_replicas(2).await;
    let shutdown = CancellationToken::new();
    let process = harness.spawn(&shutdown);
    harness.wait_for_replicas(2).await;

    harness.cluster.stop();
    wait_for_status(&harness.keeper, "reconnecting to Corrosion").await;
    harness.cluster.restart();
    harness.publish_replicas(3).await;
    harness.wait_for_replicas(3).await;
    assert!(
        harness
            .keeper
            .statuses()
            .contains(&"serving after reconnecting to Corrosion".to_owned())
    );

    shutdown.cancel();
    assert_eq!(process.await.unwrap().unwrap(), DnsExit::Stopped);
}

#[tokio::test]
async fn a_rotated_token_reconnects_on_the_tick() {
    let harness = Harness::new();
    harness.publish_replicas(2).await;
    let shutdown = CancellationToken::new();
    let process = harness.spawn(&shutdown);
    harness.wait_for_replicas(2).await;
    let rotated = "b".repeat(64);
    fs::write(&harness.spec.corrosion.token_file, &rotated).unwrap();

    let (cluster, rotated) = (&harness.cluster, &rotated);
    eventually(move || async move {
        let tokens = cluster.subscription_tokens();
        if tokens.contains(rotated) {
            Ok(())
        } else {
            Err(format!("subscribed with {tokens:?}"))
        }
    })
    .await;
    harness.publish_replicas(3).await;
    harness.wait_for_replicas(3).await;

    shutdown.cancel();
    assert_eq!(process.await.unwrap().unwrap(), DnsExit::Stopped);
}

#[tokio::test]
async fn a_quiet_subscription_is_caught_by_the_refresh() {
    let harness = Harness::new();
    harness.publish_replicas(2).await;
    let shutdown = CancellationToken::new();
    let process = harness.spawn(&shutdown);
    harness.wait_for_replicas(2).await;

    harness
        .cluster
        .feed_container_changes(ContainerFeed::Silent);
    harness.publish_replicas(3).await;
    harness.wait_for_replicas(3).await;
    assert!(
        !harness
            .keeper
            .statuses()
            .contains(&"reconnecting to Corrosion".to_owned()),
        "a quiet table is re-read, not reconnected"
    );

    shutdown.cancel();
    assert_eq!(process.await.unwrap().unwrap(), DnsExit::Stopped);
}

#[tokio::test]
async fn a_renamed_cluster_moves_its_alias_on_the_refresh() {
    let harness = Harness::new();
    harness.publish_replicas(2).await;
    let shutdown = CancellationToken::new();
    let process = harness.spawn(&shutdown);
    harness.wait_for_replicas(2).await;
    let acme = "api.app.acme.ployz.internal.";
    let beta = "api.app.beta.ployz.internal.";
    assert_eq!(code_of(&harness, acme).await, ResponseCode::NXDomain);

    let store = harness.cluster.store();
    for (name, answers, refused) in [("acme", acme, beta), ("beta", beta, acme)] {
        store
            .publish_cluster_name(&ployz_core::ClusterName::parse(name).unwrap())
            .await
            .unwrap();
        let listen = harness.listen();
        eventually(move || async move {
            let answered = ask_udp(listen, answers, SILENCE)
                .await
                .map(|message| a_records(&message).len());
            if answered == Some(2) {
                Ok(())
            } else {
                Err(format!("{answers} answered {answered:?}"))
            }
        })
        .await;
        assert_eq!(code_of(&harness, refused).await, ResponseCode::NXDomain);
    }

    shutdown.cancel();
    assert_eq!(process.await.unwrap().unwrap(), DnsExit::Stopped);
}

async fn code_of(harness: &Harness, name: &str) -> ResponseCode {
    ask_udp(harness.listen(), name, SILENCE)
        .await
        .expect("an answer")
        .metadata
        .response_code
}

#[tokio::test]
async fn a_stalled_resnapshot_reconnects_on_the_refresh() {
    let harness = Harness::new();
    harness.publish_replicas(2).await;
    let shutdown = CancellationToken::new();
    let process = harness.spawn(&shutdown);
    harness.wait_for_replicas(2).await;

    harness
        .cluster
        .feed_container_changes(ContainerFeed::StalledSnapshot);
    // One change, so the stream stalls inside the re-snapshot rather than breaking it.
    let third = replica_observations(3).pop().unwrap();
    harness
        .cluster
        .store()
        .publish_container(&third)
        .await
        .unwrap();
    wait_for_status(&harness.keeper, "serving after reconnecting to Corrosion").await;
    harness.wait_for_replicas(3).await;

    shutdown.cancel();
    assert_eq!(process.await.unwrap().unwrap(), DnsExit::Stopped);
}

#[tokio::test]
async fn a_failed_rebuild_is_retried_on_the_tick() {
    let mut harness = Harness::new();
    // Only the membership tick may retry here, not the slow re-read.
    harness.refresh = NO_REFRESH;
    harness.publish_replicas(2).await;
    let shutdown = CancellationToken::new();
    let process = harness.spawn(&shutdown);
    harness.wait_for_replicas(2).await;

    harness.cluster.fail_snapshots(true);
    harness.publish_replicas(3).await;
    harness.ticks(4).await;
    assert_eq!(harness.answers().await.map(|a| a.len()), Some(2));

    harness.cluster.fail_snapshots(false);
    harness.wait_for_replicas(3).await;

    shutdown.cancel();
    assert_eq!(process.await.unwrap().unwrap(), DnsExit::Stopped);
}

#[tokio::test]
async fn a_burst_of_container_changes_is_read_once() {
    let mut harness = Harness::new();
    harness.refresh = NO_REFRESH;
    harness.publish_replicas(BURST).await;
    let shutdown = CancellationToken::new();
    let process = harness.spawn(&shutdown);
    harness.wait_for_replicas(BURST.into()).await;

    let reading = harness.cluster.hold_query(CONTAINERS, 1);
    let store = harness.cluster.store();
    let mut sent_out = replica_observations(BURST)
        .into_iter()
        .skip(1)
        .map(sent_out);
    store
        .publish_container(&sent_out.next().unwrap())
        .await
        .unwrap();
    reading.wait().await;
    for replica in sent_out {
        store.publish_container(&replica).await.unwrap();
    }
    let held = harness.cluster.snapshot_reads();
    reading.wait().await;

    harness.wait_for_replicas(1).await;
    harness.ticks(4).await;
    let reads = harness.cluster.snapshot_reads() - held;
    assert!(
        reads <= 2,
        "{} changes landed during one read and cost {reads} more",
        BURST - 2
    );

    shutdown.cancel();
    assert_eq!(process.await.unwrap().unwrap(), DnsExit::Stopped);
}

#[tokio::test]
async fn a_change_is_read_after_the_quiet_window_and_steady_changes_by_the_limit() {
    let mut harness = Harness::new();
    harness.refresh = NO_REFRESH;
    harness.publish_replicas(3).await;
    let shutdown = CancellationToken::new();
    let process = harness.spawn(&shutdown);
    harness.wait_for_replicas(3).await;
    let store = harness.cluster.store();

    let reading = harness.cluster.hold_query(CONTAINERS, 1);
    let started = Instant::now();
    store
        .publish_container(&sent_out(replica_observations(3).pop().unwrap()))
        .await
        .unwrap();
    tokio::time::timeout(SETTLE, reading.wait())
        .await
        .expect("a lone change is read");
    let quiet = started.elapsed();
    reading.wait().await;
    assert!(
        (BATCH_QUIET..BATCH_LIMIT).contains(&quiet),
        "a lone change was read after {quiet:?}"
    );
    harness.wait_for_replicas(2).await;

    let reading = harness.cluster.hold_query(CONTAINERS, 1);
    let mut withdrawn = sent_out(replica_observations(2).pop().unwrap());
    let started = Instant::now();
    let churn = tokio::spawn(async move {
        for change in 0_u64.. {
            withdrawn
                .try_update(|parts| parts.display_name = format!("api-{change}"))
                .unwrap();
            store.publish_container(&withdrawn).await.unwrap();
        }
    });
    tokio::time::timeout(SETTLE, reading.wait())
        .await
        .expect("steady changes cannot put off the read");
    let steady = started.elapsed();
    assert!(!churn.is_finished());
    reading.wait().await;
    assert!(
        steady < BATCH_LIMIT + BATCH_LIMIT / 2,
        "steady changes put off the read for {steady:?}"
    );
    harness.wait_for_replicas(1).await;
    churn.abort();

    shutdown.cancel();
    assert_eq!(process.await.unwrap().unwrap(), DnsExit::Stopped);
}

#[tokio::test]
async fn a_re_read_from_before_a_withdrawal_cannot_restore_it() {
    let harness = Harness::new();
    harness.publish_replicas(2).await;
    let shutdown = CancellationToken::new();
    let process = harness.spawn(&shutdown);
    harness.wait_for_replicas(2).await;

    let stale = harness.cluster.hold_query(CONTAINERS, 1);
    stale.wait().await;
    let withdrawn = sent_out(replica_observations(2).pop().unwrap());
    harness
        .cluster
        .store()
        .publish_container(&withdrawn)
        .await
        .unwrap();
    harness.wait_for_replicas(1).await;
    let next = harness.cluster.hold_query(CONTAINERS, 1);
    stale.wait().await;

    next.wait().await;
    assert_eq!(harness.answers().await.map(|a| a.len()), Some(1));
    next.wait().await;

    shutdown.cancel();
    assert_eq!(process.await.unwrap().unwrap(), DnsExit::Stopped);
}

fn member(machine: &Machine, state: &str) -> serde_json::Value {
    let address = SocketAddr::new(
        machine.management_address().0.into(),
        ployz_core::CORROSION_GOSSIP_PORT,
    );
    json!({ "id": { "addr": address }, "state": state })
}

fn copies_on<const N: usize>(
    machines: [&Machine; N],
) -> ([ContainerObservation; N], [Ipv4Addr; N]) {
    let mut copies = replica_observations(u16::try_from(N).unwrap()).into_iter();
    let copies = machines.map(|machine| {
        let mut copy = copies.next().unwrap();
        copy.try_update(|parts| parts.machine_id = machine.id)
            .unwrap();
        copy
    });
    let answers =
        std::array::from_fn(|host| Ipv4Addr::new(10, 210, 1, u8::try_from(host + 1).unwrap()));
    (copies, answers)
}

#[tokio::test]
async fn answers_follow_a_peers_new_key_without_reading_the_machines_table() {
    let mut harness = Harness::new();
    harness.refresh = NO_REFRESH;
    let peer = machine(1);
    let local = Machine {
        id: harness.spec.machine,
        public_key: peer.public_key,
        ..machine(2)
    };
    let same_address = Machine {
        public_key: peer.public_key,
        ..machine(3)
    };
    let store = harness.cluster.store();
    for row in [&peer, &local, &same_address] {
        store.publish_local_machine(row).await.unwrap();
    }
    let (copies, [on_peer, on_local, _]) = copies_on([&peer, &local, &same_address]);
    harness.publish(&copies).await;
    let states = harness.serve_admin_membership();
    *states.lock().unwrap() = vec![member(&peer, "Down")];
    let shutdown = CancellationToken::new();
    let process = harness.spawn(&shutdown);
    harness.wait_for_answers(&[on_local]).await;

    let _blocked = harness.cluster.hold_query(MACHINES, 1);
    let rekeyed = Machine {
        public_key: ployz_core::WireGuardPublicKey([9; 32]),
        ..peer.clone()
    };
    states.lock().unwrap().push(member(&rekeyed, "Alive"));
    store.publish_local_machine(&rekeyed).await.unwrap();
    harness.wait_for_answers(&[on_peer, on_local]).await;

    shutdown.cancel();
    assert_eq!(process.await.unwrap().unwrap(), DnsExit::Stopped);
}

#[tokio::test]
async fn a_machine_row_naming_another_machine_keeps_a_down_copy_out_while_withdrawals_land() {
    let harness = Harness::new();
    let (peer, other) = (machine(1), machine(2));
    let store = harness.cluster.store();
    store.publish_local_machine(&peer).await.unwrap();
    store.publish_local_machine(&other).await.unwrap();
    let (copies, [_, on_other, withdrawn]) = copies_on([&peer, &other, &other]);
    let [_, _, sent] = copies.clone();
    harness.publish(&copies).await;
    let states = harness.serve_admin_membership();
    *states.lock().unwrap() = vec![member(&peer, "Down"), member(&other, "Alive")];
    let shutdown = CancellationToken::new();
    let process = harness.spawn(&shutdown);
    harness.wait_for_answers(&[on_other, withdrawn]).await;

    harness.cluster.write(
        "UPDATE machines SET info = ? WHERE id = ?",
        [serde_json::to_string(&other).unwrap(), peer.id.to_string()],
    );
    harness.publish(&[sent_out(sent)]).await;
    harness.wait_for_answers(&[on_other]).await;
    harness.ticks(4).await;
    assert_eq!(harness.answer_set().await, Some(BTreeSet::from([on_other])));

    shutdown.cancel();
    assert_eq!(process.await.unwrap().unwrap(), DnsExit::Stopped);
}

fn sent_out(mut replica: ContainerObservation) -> ContainerObservation {
    replica
        .try_update(|parts| parts.rotation = Some(CopyRotation::Out))
        .unwrap();
    replica
}

// The daemon runs multi-threaded; there a stop can race the queued UDP send.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn drains_an_in_flight_forwarded_query_on_sigterm() {
    let mut harness = Harness::new();
    let (upstream, asked, answer) = held_upstream().await;
    harness.spec.upstreams = vec![upstream];
    harness.spec_file.publish(Some(&harness.spec)).unwrap();
    harness.publish_replicas(1).await;
    let shutdown = CancellationToken::new();
    let process = harness.spawn(&shutdown);
    harness.wait_for_replicas(1).await;

    let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    client
        .send_to(&query(FORWARDED), harness.listen())
        .await
        .unwrap();
    tokio::time::timeout(SETTLE, asked.notified())
        .await
        .expect("the forwarded query never reached the upstream");
    shutdown.cancel();
    answer.notify_one();
    let answered = recv(&client, SETTLE)
        .await
        .expect("the in-flight query is answered");
    assert_eq!(a_records(&answered), [Ipv4Addr::new(192, 0, 2, 1)]);
    assert_eq!(process.await.unwrap().unwrap(), DnsExit::Stopped);
}

#[tokio::test]
async fn a_changed_spec_ends_the_process_and_the_next_one_rebinds() {
    let mut harness = Harness::new();
    harness.publish_replicas(2).await;
    let first = harness.spawn(&CancellationToken::new());
    harness.wait_for_replicas(2).await;
    let old_names = harness.keeper.stored_names();

    let new = Listeners::bind_ephemeral();
    harness.spec.listen = new.listen();
    harness.spec_file.publish(Some(&harness.spec)).unwrap();
    assert_eq!(first.await.unwrap().unwrap(), DnsExit::SpecChanged);
    assert_eq!(harness.keeper.stored_names(), old_names);
    drop(new);

    let shutdown = CancellationToken::new();
    let second = harness.spawn(&shutdown);
    harness.wait_for_replicas(2).await;
    let listeners = Listeners::bind(harness.spec.listen);
    assert_eq!(listeners.unwrap_err().kind(), std::io::ErrorKind::AddrInUse);
    assert_ne!(harness.keeper.stored_names(), old_names);
    assert_eq!(harness.keeper.stored_names().len(), 2);

    shutdown.cancel();
    assert_eq!(second.await.unwrap().unwrap(), DnsExit::Stopped);
}

#[tokio::test]
async fn a_removed_spec_ends_the_process_and_an_idle_process_holds_no_sockets() {
    let harness = Harness::new();
    harness.publish_replicas(1).await;
    let first = harness.spawn(&CancellationToken::new());
    harness.wait_for_replicas(1).await;

    harness.spec_file.publish(None).unwrap();
    assert_eq!(first.await.unwrap().unwrap(), DnsExit::SpecChanged);
    assert_eq!(harness.keeper.stored_names().len(), 2);

    let second = harness.spawn(&CancellationToken::new());
    wait_for_status(&harness.keeper, "idle").await;
    assert!(harness.keeper.stored_names().is_empty());
    wait_for_free_port(harness.spec.listen).await;

    harness.spec_file.publish(Some(&harness.spec)).unwrap();
    assert_eq!(
        tokio::time::timeout(SETTLE, second)
            .await
            .unwrap()
            .unwrap()
            .unwrap(),
        DnsExit::SpecChanged
    );
}

#[tokio::test]
async fn an_unreadable_spec_idles_until_a_readable_one_arrives() {
    let harness = Harness::new();
    fs::write(harness.spec_file.path(), "not json").unwrap();
    let process = harness.spawn(&CancellationToken::new());
    wait_for_status(&harness.keeper, "idle").await;
    harness.ticks(5).await;
    assert!(
        !process.is_finished(),
        "an unreadable spec ended the process"
    );

    harness.spec_file.publish(Some(&harness.spec)).unwrap();
    assert_eq!(
        tokio::time::timeout(SETTLE, process)
            .await
            .unwrap()
            .unwrap()
            .unwrap(),
        DnsExit::SpecChanged
    );
}

#[tokio::test]
async fn inherited_sockets_carry_queries_queued_across_a_restart() {
    let harness = Harness::new();
    harness.publish_replicas(2).await;
    let shutdown = CancellationToken::new();
    let first = harness.spawn(&shutdown);
    harness.wait_for_replicas(2).await;
    shutdown.cancel();
    assert_eq!(first.await.unwrap().unwrap(), DnsExit::Stopped);
    assert_eq!(harness.keeper.stored_names().len(), 2);

    let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    udp.send_to(&query(INTERNAL), harness.listen())
        .await
        .unwrap();
    let mut tcp = TcpStream::connect(harness.listen()).await.unwrap();
    send_tcp(&mut tcp, &query(INTERNAL)).await;
    assert!(
        recv(&udp, SILENCE).await.is_none(),
        "answered with no process running"
    );

    let shutdown = CancellationToken::new();
    let second = harness.spawn(&shutdown);
    let over_udp = recv(&udp, SETTLE).await.expect("queued UDP query answered");
    assert_eq!(a_records(&over_udp).len(), 2);
    let over_tcp = recv_tcp(&mut tcp, SETTLE)
        .await
        .expect("queued TCP query answered");
    assert_eq!(a_records(&over_tcp).len(), 2);
    send_tcp(&mut tcp, &query(INTERNAL)).await;
    let next = recv_tcp(&mut tcp, SETTLE)
        .await
        .expect("TCP connection reused");
    assert_eq!(a_records(&next).len(), 2);

    shutdown.cancel();
    assert_eq!(second.await.unwrap().unwrap(), DnsExit::Stopped);
}

#[tokio::test]
async fn a_half_stored_pair_is_released_and_rebound() {
    let harness = Harness::new();
    harness.publish_replicas(2).await;
    let shutdown = CancellationToken::new();
    let first = harness.spawn(&shutdown);
    harness.wait_for_replicas(2).await;
    shutdown.cancel();
    assert_eq!(first.await.unwrap().unwrap(), DnsExit::Stopped);
    let tcp: Vec<String> = harness
        .keeper
        .stored_names()
        .into_iter()
        .filter(|name| name.starts_with("tcp-"))
        .collect();
    harness.keeper.forget(&tcp).unwrap();

    let shutdown = CancellationToken::new();
    let second = harness.spawn(&shutdown);
    harness.wait_for_replicas(2).await;
    let mut stream = TcpStream::connect(harness.listen()).await.unwrap();
    send_tcp(&mut stream, &query(INTERNAL)).await;
    let over_tcp = recv_tcp(&mut stream, SETTLE)
        .await
        .expect("the rebound TCP listener answers");
    assert_eq!(a_records(&over_tcp).len(), 2);
    assert_eq!(harness.keeper.stored_names().len(), 2);

    shutdown.cancel();
    assert_eq!(second.await.unwrap().unwrap(), DnsExit::Stopped);
}

#[tokio::test]
async fn abdicates_only_when_the_installed_binary_cannot_serve_dns() {
    let harness = Harness::new();
    harness.publish_replicas(1).await;
    let shutdown = CancellationToken::new();
    let process = harness.spawn(&shutdown);
    harness.wait_for_replicas(1).await;

    install(
        &harness.exe,
        "[ \"$1\" = dns ] && [ \"$2\" = --probe ] && exit 0; exit 1",
    );
    harness.ticks(4).await;
    assert!(
        !process.is_finished(),
        "a serving successor must not end the process"
    );
    assert_eq!(harness.keeper.stored_names().len(), 2);

    install(&harness.exe, "exit 2");
    assert_eq!(
        tokio::time::timeout(SETTLE, process)
            .await
            .unwrap()
            .unwrap()
            .unwrap(),
        DnsExit::Abdicated
    );
    assert!(harness.keeper.stored_names().is_empty());
    wait_for_free_port(harness.spec.listen).await;
}

#[tokio::test]
async fn an_inconclusive_probe_is_retried_on_the_next_tick() {
    let harness = Harness::new();
    harness.publish_replicas(1).await;
    let shutdown = CancellationToken::new();
    let process = harness.spawn(&shutdown);
    harness.wait_for_replicas(1).await;

    install(&harness.exe, "exit 2");
    fs::set_permissions(&harness.exe, fs::Permissions::from_mode(0o644)).unwrap();
    harness.ticks(4).await;
    assert!(
        !process.is_finished(),
        "a probe that could not run must not end the process"
    );

    fs::set_permissions(&harness.exe, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(
        tokio::time::timeout(SETTLE, process)
            .await
            .unwrap()
            .unwrap()
            .unwrap(),
        DnsExit::Abdicated
    );
}

async fn wait_for_status(keeper: &MemoryKeeper, status: &str) {
    let mut statuses = keeper.subscribe_statuses();
    let seen = tokio::time::timeout(
        SETTLE,
        statuses.wait_for(|statuses| statuses.iter().any(|seen| seen == status)),
    )
    .await;
    assert!(seen.is_ok(), "{:?}", keeper.statuses());
}

/// A child another test forks keeps a copy of every socket this process had
/// open until it execs or exits, so a released port frees a moment later.
async fn wait_for_free_port(listen: SocketAddrV4) {
    eventually(move || async move {
        Listeners::bind(listen)
            .map(drop)
            .map_err(|error| format!("{listen} stayed busy: {error}"))
    })
    .await;
}

async fn eventually<F, Fut>(mut check: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<(), String>>,
{
    let deadline = Instant::now() + SETTLE;
    loop {
        let Err(last) = check().await else {
            return;
        };
        assert!(Instant::now() < deadline, "{last}");
        // real-wait: polls sockets and the fake Corrosion, which emit no event here
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn install(path: &std::path::Path, body: &str) {
    let staged = path.with_extension("new");
    write_script(&staged, body);
    fs::rename(staged, path).unwrap();
}

fn query(name: &str) -> Vec<u8> {
    let mut message = Message::query();
    message.add_query(WireQuery::query(
        Name::from_ascii(name).unwrap(),
        RecordType::A,
    ));
    message.to_vec().unwrap()
}

fn a_records(message: &Message) -> Vec<Ipv4Addr> {
    message
        .answers
        .iter()
        .filter_map(|record| {
            if let RData::A(A(address)) = &record.data {
                Some(*address)
            } else {
                None
            }
        })
        .collect()
}

async fn ask_udp(server: SocketAddr, name: &str, within: Duration) -> Option<Message> {
    let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    client.send_to(&query(name), server).await.unwrap();
    recv(&client, within).await
}

async fn recv(socket: &UdpSocket, within: Duration) -> Option<Message> {
    let mut buf = [0u8; 4096];
    let (len, _) = tokio::time::timeout(within, socket.recv_from(&mut buf))
        .await
        .ok()?
        .unwrap();
    Some(Message::from_vec(buf.get(..len).unwrap()).unwrap())
}

async fn send_tcp(stream: &mut TcpStream, message: &[u8]) {
    stream
        .write_u16(u16::try_from(message.len()).unwrap())
        .await
        .unwrap();
    stream.write_all(message).await.unwrap();
}

async fn recv_tcp(stream: &mut TcpStream, within: Duration) -> Option<Message> {
    let length = tokio::time::timeout(within, stream.read_u16())
        .await
        .ok()?
        .unwrap();
    let mut response = vec![0; usize::from(length)];
    stream.read_exact(&mut response).await.unwrap();
    Some(Message::from_vec(&response).unwrap())
}

/// An upstream that signals `asked` on each query and answers it only once
/// `answer` is notified.
async fn held_upstream() -> (SocketAddr, Arc<Notify>, Arc<Notify>) {
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let address = socket.local_addr().unwrap();
    let asked = Arc::new(Notify::new());
    let answer = Arc::new(Notify::new());
    let (signal, release) = (asked.clone(), answer.clone());
    tokio::spawn(async move {
        let mut buf = [0u8; 4096];
        loop {
            let (len, peer) = socket.recv_from(&mut buf).await.unwrap();
            let mut message = Message::from_vec(buf.get(..len).unwrap()).unwrap();
            signal.notify_one();
            release.notified().await;
            message.metadata = Metadata::response_from_request(&message.metadata);
            let name = message.queries.first().unwrap().name().clone();
            message.add_answer(Record::from_rdata(
                name,
                60,
                RData::A(A(Ipv4Addr::new(192, 0, 2, 1))),
            ));
            socket
                .send_to(&message.to_vec().unwrap(), peer)
                .await
                .unwrap();
        }
    });
    (address, asked, answer)
}
#[tokio::test]
async fn a_query_arriving_at_shutdown_is_answered_by_either_listener() {
    let mut harness = Harness::new();
    let (upstream, asked, answer) = held_upstream().await;
    harness.spec.upstreams = vec![upstream];
    harness.spec_file.publish(Some(&harness.spec)).unwrap();
    harness.publish_replicas(1).await;
    let first = CancellationToken::new();
    let exiting = harness.spawn(&first);
    harness.wait_for_replicas(1).await;
    let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    client.writable().await.unwrap();

    tokio::spawn(async move {
        asked.notified().await;
        tokio::task::yield_now().await;
        answer.notify_one();
    });
    first.cancel();
    client
        .try_send_to(&query(FORWARDED), harness.listen())
        .unwrap();
    assert_eq!(exiting.await.unwrap().unwrap(), DnsExit::Stopped);

    let second = CancellationToken::new();
    let serving = harness.spawn(&second);
    let reply = recv(&client, SETTLE)
        .await
        .expect("UDP query lost on restart");
    assert_eq!(a_records(&reply), [Ipv4Addr::new(192, 0, 2, 1)]);
    second.cancel();
    assert_eq!(serving.await.unwrap().unwrap(), DnsExit::Stopped);
}
