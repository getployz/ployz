use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    net::{IpAddr, Ipv4Addr, SocketAddr},
    process::Command,
    time::{Duration, SystemTime},
};

use bollard::models::{
    ContainerSummary, EndpointSettings, Ipam, IpamConfig, NetworkCreateRequest, NetworkInspect,
};
use defguard_wireguard_rs::{
    host::{Host, Peer},
    key::Key,
    net::IpAddrMask,
};
use ipnet::IpNet;
use ployz_core::{
    AddressPart, Machine, MachineId, MachineSubnet, SelectedEndpoint, WireGuardPublicKey,
};
use ployz_decide::bridge::Settle;

use super::{bridge::address::NoAddress, bridge::*, wireguard::*, *};
use crate::corrosion::ReplicatedObservations;
use crate::network::{
    DOCKER_NETWORK_NAME, MeshPeer, NetworkError, WIREGUARD_INTERFACE_NAME,
    WIREGUARD_KEEPALIVE_SECONDS, WIREGUARD_PORT, WireGuardPrivateKey, attach_peer_selections,
    docker_firewall::Ipv6Off, peers_for,
};

const GATEWAY: Ipv4Addr = Ipv4Addr::new(10, 210, 7, 1);

fn installed_peer(seed: u8) -> Peer {
    let mut peer = Peer::new(Key::new([seed; 32]));
    peer.allowed_ips = vec![IpAddrMask::new(IpAddr::from([10, 210, seed, 0]), 24)];
    peer.endpoint = Some(SocketAddr::from(([192, 0, 2, seed], WIREGUARD_PORT)));
    peer.persistent_keepalive_interval = Some(WIREGUARD_KEEPALIVE_SECONDS);
    peer
}

fn reconcile(
    installed: &mut HashMap<Key, Peer>,
    planned: &[Peer],
    set: PeerSet,
) -> BTreeSet<IpNet> {
    let keeps = !set.replaces();
    reconcile_keeping(installed, planned, &set, |_| keeps).0
}

/// A snapshot whose store answered for no Machine.
fn snapshot() -> PeerSet {
    PeerSet::Snapshot {
        answered: BTreeSet::new(),
    }
}

fn reconcile_keeping(
    installed: &mut HashMap<Key, Peer>,
    planned: &[Peer],
    set: &PeerSet,
    keeps_unlisted: impl Fn(&Key) -> bool,
) -> (BTreeSet<IpNet>, bool) {
    let PeerChanges {
        updates,
        removals,
        settled,
    } = peer_changes(installed, planned, set, keeps_unlisted);
    let updates = updates.into_iter().cloned().collect::<Vec<_>>();
    let removals = removals.into_iter().cloned().collect::<Vec<_>>();
    for peer in updates {
        installed.insert(peer.public_key.clone(), peer);
    }
    let routes = desired_routes(
        installed.values(),
        &removals.iter().collect::<Vec<_>>(),
        &mut BTreeMap::new(),
        GATEWAY,
    )
    .into_keys()
    .collect();
    for key in removals {
        installed.remove(&key);
    }
    (routes, settled)
}

#[test]
fn bootstrap_keeps_installed_peers_and_roamed_endpoints() {
    let mut roamed = installed_peer(1);
    roamed.endpoint = Some(SocketAddr::from(([203, 0, 113, 7], WIREGUARD_PORT)));
    roamed.last_handshake = Some(SystemTime::UNIX_EPOCH + Duration::from_secs(1000));
    roamed.rx_bytes = 1234;
    let unrelated = installed_peer(2);
    let mut installed = HashMap::from([
        (roamed.public_key.clone(), roamed.clone()),
        (unrelated.public_key.clone(), unrelated.clone()),
    ]);
    let original = installed.clone();
    let routes = reconcile(&mut installed, &[], PeerSet::Bootstrap);
    assert_eq!(
        installed, original,
        "founder bootstrap is not membership deletion"
    );
    assert_eq!(routes, peer_routes(original.values()).unwrap());

    let missing = installed_peer(3);
    let routes = reconcile(
        &mut installed,
        &[installed_peer(1), missing.clone()],
        PeerSet::Bootstrap,
    );
    assert_eq!(installed.get(&roamed.public_key), Some(&roamed));
    assert_eq!(installed.get(&unrelated.public_key), Some(&unrelated));
    assert_eq!(installed.get(&missing.public_key), Some(&missing));
    assert_eq!(routes, peer_routes(installed.values()).unwrap());
}

#[test]
fn snapshot_updates_adds_and_prunes_peers_and_routes() {
    let first = installed_peer(1);
    let departed = installed_peer(2);
    let mut installed = HashMap::from([
        (first.public_key.clone(), first.clone()),
        (departed.public_key.clone(), departed),
    ]);
    let mut changed = first;
    changed.allowed_ips = vec![IpAddrMask::new(IpAddr::from([10, 211, 1, 0]), 24)];
    changed.endpoint = Some(SocketAddr::from(([203, 0, 113, 8], WIREGUARD_PORT)));
    let added = installed_peer(3);
    let routes = reconcile(
        &mut installed,
        &[changed.clone(), added.clone()],
        snapshot(),
    );
    assert_eq!(
        installed,
        HashMap::from([
            (changed.public_key.clone(), changed.clone()),
            (added.public_key.clone(), added.clone()),
        ])
    );
    assert_eq!(routes, peer_routes([&changed, &added].into_iter()).unwrap());
    assert!(!routes.contains(&"10.210.2.0/24".parse().unwrap()));

    let mut live = changed.clone();
    live.last_handshake = Some(SystemTime::now());
    live.rx_bytes = 99;
    installed.insert(live.public_key.clone(), live.clone());
    reconcile(&mut installed, &[changed, added], snapshot());
    assert_eq!(
        installed.get(&live.public_key),
        Some(&live),
        "runtime telemetry does not replace a matching peer"
    );
    assert!(reconcile(&mut installed, &[], snapshot()).is_empty());
    assert!(
        installed.is_empty(),
        "a complete empty observation permits removal"
    );
}

fn machine(seed: u8, public_key: WireGuardPublicKey) -> Machine {
    Machine {
        labels: Default::default(),
        accepts_builds: true,
        accepts_services: true,
        accepts_ingress: true,
        id: MachineId::parse(format!("{seed:032x}")).unwrap(),
        name: ployz_core::MachineName::parse(format!("machine-{seed}")).unwrap(),
        subnet: format!("10.210.{seed}.0/24").parse().unwrap(),
        public_key,
        public_ip: None,
        advertised_endpoints: vec![ployz_core::AdvertisedEndpoint(SocketAddr::from((
            [192, 0, 2, seed],
            WIREGUARD_PORT,
        )))],
        runtime: Default::default(),
        join_approval: None,
        build_concurrency: None,
    }
}

#[test]
fn retained_device_refuses_wrong_identity_and_wrong_keyed_port() {
    let private_key = WireGuardPrivateKey::from_bytes([7; 32]);
    let mut machine = machine(7, private_key.public_key());
    let host = Host::new(WIREGUARD_PORT, Key::new([7; 32]));
    validate_retained_device(&host, &private_key, &machine, &[]).unwrap();
    for invalid in [
        Host::new(WIREGUARD_PORT, Key::new([8; 32])),
        Host::new(WIREGUARD_PORT + 1, Key::new([7; 32])),
    ] {
        let error = validate_retained_device(&invalid, &private_key, &machine, &[]).unwrap_err();
        assert!(matches!(error, NetworkError::WireGuardConflict { .. }));
        assert!(!error.to_string().contains(&private_key.encoded()));
    }
    machine.public_key = WireGuardPublicKey([9; 32]);
    assert!(validate_machine_identity(&private_key, machine.public_key).is_err());
    for host in [host, Host::default()] {
        assert!(validate_retained_device(&host, &private_key, &machine, &[]).is_err());
    }
}

#[test]
fn interrupted_cold_device_recovers_only_without_peers_or_unrelated_addresses() {
    let private_key = WireGuardPrivateKey::from_bytes([7; 32]);
    let machine = machine(7, private_key.public_key());
    let management = IpAddrMask::host(IpAddr::V6(machine.management_address().0));
    for port in [0, WIREGUARD_PORT, 51855] {
        let mut host = Host::default();
        host.listen_port = port;
        validate_retained_device(&host, &private_key, &machine, &[]).unwrap();
        validate_retained_device(
            &host,
            &private_key,
            &machine,
            std::slice::from_ref(&management),
        )
        .unwrap();
        for address in [
            IpAddrMask::new(management.address, 64),
            IpAddrMask::host("fdcc::1234".parse().unwrap()),
            IpAddrMask::host("192.0.2.1".parse().unwrap()),
        ] {
            assert!(
                validate_retained_device(
                    &host,
                    &private_key,
                    &machine,
                    &[management.clone(), address]
                )
                .is_err()
            );
        }
        let peer = installed_peer(1);
        host.peers.insert(peer.public_key.clone(), peer);
        assert!(validate_retained_device(&host, &private_key, &machine, &[]).is_err());
    }
}

#[test]
fn first_snapshot_preserves_kernel_endpoint_and_updates_allowed_ips() {
    use super::super::{PEER_DOWN_INTERVAL, PeerStatus};
    use std::collections::BTreeMap;

    let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1000);
    let remote = machine(1, WireGuardPublicKey([1; 32]));
    let observer = machine(2, WireGuardPublicKey([2; 32]));
    let snapshot = ReplicatedObservations {
        observations: vec![remote.clone()],
        incomplete_ids: Vec::new(),
    };
    let mut live = installed_peer(1);
    live.endpoint = Some(SocketAddr::from(([203, 0, 113, 7], WIREGUARD_PORT)));
    live.last_handshake = Some(now);
    let selected = SelectedEndpoint(live.endpoint.unwrap());
    for joining in [false, true] {
        for saved in [
            BTreeMap::new(),
            BTreeMap::from([(
                remote.id,
                SelectedEndpoint(remote.advertised_endpoints.first().unwrap().0),
            )]),
        ] {
            let mut installed = HashMap::from([(live.public_key.clone(), live.clone())]);
            let bootstrap = if joining {
                peers_for(&observer.id, &snapshot.observations)
            } else {
                Vec::new()
            };
            reconcile(
                &mut installed,
                &bootstrap
                    .iter()
                    .map(|peer| wireguard_peer(peer, peer.selected()))
                    .collect::<Vec<_>>(),
                PeerSet::Bootstrap,
            );
            let planned =
                snapshot_peers(&observer.id, &snapshot, |_| true, &bootstrap, joining, true)
                    .unwrap();
            let mut previous = Vec::new();
            seed_retained_selections(&planned, &mut previous, &installed, now);
            let mut planned = attach_peer_selections(planned, previous, &saved, now);
            let peer = planned.first_mut().unwrap();
            assert_eq!(peer.selected(), Some(selected));
            assert_eq!(peer.selection.status(now, Some(now)), PeerStatus::Up);
            let wg = wireguard_peer(peer, peer.selected());
            reconcile(&mut installed, std::slice::from_ref(&wg), self::snapshot());
            let retained = installed.get(&live.public_key).unwrap();
            assert_eq!(retained.endpoint, live.endpoint);
            assert_eq!(retained.allowed_ips, wg.allowed_ips);
            assert!(
                retained
                    .allowed_ips
                    .contains(&IpAddrMask::host(IpAddr::V6(remote.management_address().0)))
            );
            assert_eq!(
                peer.poll(
                    &crate::network::PathBook::default(),
                    now + PEER_DOWN_INTERVAL + Duration::from_secs(1),
                    Some(now),
                    live.endpoint
                ),
                Some(SelectedEndpoint(
                    remote.advertised_endpoints.first().unwrap().0
                ))
            );
        }
    }
}

struct RecordWrites(std::os::fd::OwnedFd);

impl RecordWrites {
    fn watch(data_dir: &std::path::Path) -> Self {
        use rustix::fs::inotify;
        let fd =
            inotify::init(inotify::CreateFlags::NONBLOCK | inotify::CreateFlags::CLOEXEC).unwrap();
        inotify::add_watch(&fd, data_dir, inotify::WatchFlags::MOVED_TO).unwrap();
        Self(fd)
    }

    fn take(&self) -> usize {
        let mut buf = [std::mem::MaybeUninit::uninit(); 4096];
        let mut events = rustix::fs::inotify::Reader::new(&self.0, &mut buf);
        let mut writes = 0;
        loop {
            match events.next() {
                Ok(event) => {
                    writes += usize::from(
                        event
                            .file_name()
                            .is_some_and(|name| name.to_bytes() == b"machine.json"),
                    );
                }
                Err(rustix::io::Errno::AGAIN) => return writes,
                Err(error) => panic!("reading record writes: {error}"),
            }
        }
    }
}

struct Memory {
    _dir: tempfile::TempDir,
    data_dir: std::path::PathBuf,
    local: crate::machine::RecordOwner,
    memory: crate::network::endpoint_memory::EndpointMemory,
    writes: RecordWrites,
}

impl Memory {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().to_owned();
        let local = crate::machine::RecordOwner::spawn(
            crate::machine::LocalMachineStore::open(&data_dir).unwrap(),
        )
        .unwrap();
        Self {
            memory: crate::network::endpoint_memory::EndpointMemory::new(local.clone()),
            writes: RecordWrites::watch(&data_dir),
            _dir: dir,
            data_dir,
            local,
        }
    }

    async fn settled_writes(&self) -> usize {
        self.local.mutate(|_| ()).await.unwrap();
        self.writes.take()
    }

    fn on_disk(&self, peer: MachineId) -> Option<SelectedEndpoint> {
        let stored: crate::machine::LocalMachineRecord =
            serde_json::from_slice(&std::fs::read(self.data_dir.join("machine.json")).unwrap())
                .unwrap();
        stored.selected_endpoints.get(&peer).copied()
    }

    fn stall(&self) -> std::sync::mpsc::Sender<()> {
        let (release, released) = std::sync::mpsc::channel::<()>();
        let (wrote, written) = std::sync::mpsc::channel::<()>();
        let elsewhere = (MachineId::random(), endpoint_at(1));
        drop(
            self.local
                .enqueue(move |store| {
                    store.persist_selected_endpoints([elsewhere]).unwrap();
                    wrote.send(()).unwrap();
                    let _ = released.recv();
                })
                .unwrap(),
        );
        written.recv().unwrap();
        release
    }
}

fn endpoint_at(seed: u8) -> SelectedEndpoint {
    SelectedEndpoint(SocketAddr::from(([198, 51, 100, seed], WIREGUARD_PORT)))
}

fn device_holding(peers: &[MeshPeer]) -> HashMap<Key, Peer> {
    peers
        .iter()
        .map(|peer| {
            let installed = wireguard_peer(peer, peer.selected());
            (installed.public_key.clone(), installed)
        })
        .collect()
}

#[test]
fn join_snapshots_and_a_restart_before_any_handshake_keep_no_endpoint() {
    let observer = machine(100, WireGuardPublicKey([100; 32]));
    let joined = (1..=20)
        .map(|seed| machine(seed, WireGuardPublicKey([seed; 32])))
        .collect::<Vec<_>>();
    let persisted = std::collections::BTreeMap::new();
    let now = SystemTime::UNIX_EPOCH;

    let (first, roamed) = rebuild_selections(
        peers_for(&observer.id, joined.get(..10).unwrap()),
        Vec::new(),
        &HashMap::new(),
        &persisted,
        now,
    );
    assert!(roamed.is_empty());
    let (second, roamed) = rebuild_selections(
        peers_for(&observer.id, &joined),
        first.clone(),
        &device_holding(&first),
        &persisted,
        now,
    );
    assert!(roamed.is_empty());
    assert!(second.iter().all(|peer| peer.selected().is_some()));

    let (restarted, roamed) = rebuild_selections(
        peers_for(&observer.id, &joined),
        Vec::new(),
        &device_holding(&second),
        &persisted,
        now,
    );
    assert!(roamed.is_empty());
    assert_eq!(
        restarted.iter().map(MeshPeer::selected).collect::<Vec<_>>(),
        second.iter().map(MeshPeer::selected).collect::<Vec<_>>()
    );
}

#[test]
fn a_restart_keeps_an_endpoint_the_device_roamed_to_and_handshook_on() {
    let observer = machine(100, WireGuardPublicKey([100; 32]));
    let peer = machine(1, WireGuardPublicKey([1; 32]));
    let mut roamed = installed_peer(1);
    roamed.endpoint = Some(endpoint_at(9).0);
    roamed.last_handshake = Some(SystemTime::UNIX_EPOCH + Duration::from_secs(1000));

    let (_, kept) = rebuild_selections(
        peers_for(&observer.id, std::slice::from_ref(&peer)),
        Vec::new(),
        &HashMap::from([(roamed.public_key.clone(), roamed)]),
        &std::collections::BTreeMap::new(),
        SystemTime::UNIX_EPOCH,
    );

    assert_eq!(kept, vec![(peer.id, endpoint_at(9))]);
}

#[tokio::test]
async fn a_rotation_writes_once() {
    let memory = Memory::new();
    let peer = MachineId::random();

    memory.memory.remember(peer, endpoint_at(2));

    assert_eq!(memory.settled_writes().await, 1);
    assert_eq!(memory.on_disk(peer), Some(endpoint_at(2)));
}

#[tokio::test]
async fn picks_during_a_stalled_write_wait_and_end_in_one_write_carrying_the_last() {
    let memory = Memory::new();
    let peer = MachineId::random();
    let release = memory.stall();
    assert_eq!(memory.writes.take(), 1);

    for seed in 2..12 {
        memory.memory.remember(peer, endpoint_at(seed));
    }
    assert_eq!(memory.on_disk(peer), None);
    drop(release);

    assert_eq!(memory.settled_writes().await, 1);
    assert_eq!(memory.on_disk(peer), Some(endpoint_at(11)));
}

#[tokio::test]
async fn an_unchanged_pick_writes_nothing() {
    let memory = Memory::new();
    let peer = MachineId::random();
    memory.memory.commit(peer, endpoint_at(2)).await.unwrap();
    memory.writes.take();

    memory.memory.remember(peer, endpoint_at(2));

    assert_eq!(memory.settled_writes().await, 0);
}

#[tokio::test]
async fn an_operator_choice_is_on_disk_once_commit_returns_and_beats_an_older_pick() {
    let memory = Memory::new();
    let peer = MachineId::random();
    let release = memory.stall();
    memory.memory.remember(peer, endpoint_at(3));

    let (committed, ()) = tokio::join!(memory.memory.commit(peer, endpoint_at(2)), async {
        drop(release)
    });
    committed.unwrap();

    assert_eq!(memory.on_disk(peer), Some(endpoint_at(2)));
    memory.settled_writes().await;
    assert_eq!(memory.on_disk(peer), Some(endpoint_at(2)));
}

#[tokio::test]
async fn an_operator_choice_the_record_cannot_take_is_an_error() {
    let memory = Memory::new();
    memory.local.close().await.unwrap();

    assert!(
        memory
            .memory
            .commit(MachineId::random(), endpoint_at(2))
            .await
            .is_err()
    );
}

#[test]
fn retained_selection_seeding_matches_keys_and_preserves_previous_choices() {
    let now = SystemTime::UNIX_EPOCH;
    let peer = machine(1, WireGuardPublicKey([1; 32]));
    let observer = machine(2, WireGuardPublicKey([2; 32]));
    let planned = peers_for(&observer.id, std::slice::from_ref(&peer));
    let live = installed_peer(1);
    let other = installed_peer(3);
    let mut previous = Vec::new();
    seed_retained_selections(
        &planned,
        &mut previous,
        &HashMap::from([(other.public_key.clone(), other)]),
        now,
    );
    assert!(previous.is_empty());
    let endpoint = SelectedEndpoint(SocketAddr::from(([203, 0, 113, 9], WIREGUARD_PORT)));
    let chosen = attach_peer_selections(
        planned.clone(),
        Vec::new(),
        &std::collections::BTreeMap::from([(peer.id, endpoint)]),
        now,
    );
    previous = chosen;
    seed_retained_selections(
        &planned,
        &mut previous,
        &HashMap::from([(live.public_key.clone(), live)]),
        now,
    );
    let planned = attach_peer_selections(planned, previous, &Default::default(), now);
    assert_eq!(planned.first().unwrap().selected(), Some(endpoint));
}

#[test]
fn incomplete_snapshot_holds_peers_and_joining_keeps_bootstrap() {
    let machine_id = MachineId::random();
    let bootstrap_id = MachineId::random();
    let bootstrap = MeshPeer {
        machine_id: bootstrap_id,
        name: ployz_core::MachineName::parse("bootstrap").unwrap(),
        public_key: WireGuardPublicKey([1; 32]),
        allowed_ips: [
            "fdcc::1/128".parse().unwrap(),
            "10.210.1.0/24".parse().unwrap(),
        ],
        selection: super::super::EndpointSelection::new(&[], None, SystemTime::now()),
    };
    let mut snapshot = ReplicatedObservations {
        observations: Vec::new(),
        incomplete_ids: vec![bootstrap_id],
    };
    for joining in [false, true] {
        assert!(
            snapshot_peers(
                &machine_id,
                &snapshot,
                |_| true,
                std::slice::from_ref(&bootstrap),
                joining,
                true
            )
            .is_none()
        );
    }
    snapshot.incomplete_ids.clear();
    assert_eq!(
        snapshot_peers(
            &machine_id,
            &snapshot,
            |_| true,
            std::slice::from_ref(&bootstrap),
            true,
            true
        ),
        Some(vec![bootstrap.clone()])
    );
    assert_eq!(
        snapshot_peers(&machine_id, &snapshot, |_| true, &[bootstrap], false, true),
        Some(Vec::new())
    );
}

/// #2930: a Server whose `store.db` was recreated reads only its own row. Removing every
/// peer that row doesn't name cut its gossip, so the store could never refill.
#[test]
fn a_store_that_never_held_another_machine_keeps_the_installed_peers() {
    let remote = machine(1, WireGuardPublicKey([1; 32]));
    let observer = machine(2, WireGuardPublicKey([2; 32]));
    let bootstrap = peers_for(&observer.id, std::slice::from_ref(&remote));
    let own_row_only = ReplicatedObservations {
        observations: vec![observer.clone()],
        incomplete_ids: Vec::new(),
    };
    let live = installed_peer(3);
    for joining in [false, true] {
        let planned = snapshot_peers(
            &observer.id,
            &own_row_only,
            |_| true,
            &bootstrap,
            joining,
            false,
        )
        .unwrap();
        assert_eq!(planned, bootstrap);
        let mut installed = HashMap::from([(live.public_key.clone(), live.clone())]);
        reconcile(
            &mut installed,
            &planned
                .iter()
                .map(|peer| wireguard_peer(peer, peer.selected()))
                .collect::<Vec<_>>(),
            PeerSet::Bootstrap,
        );
        assert!(installed.contains_key(&live.public_key));
        assert!(installed.contains_key(&Key::new(remote.public_key.0)));
    }
    // Once the store has held another Machine, its snapshot is the whole Cluster again.
    let planned = snapshot_peers(
        &observer.id,
        &own_row_only,
        |_| true,
        &bootstrap,
        false,
        true,
    )
    .unwrap();
    let mut installed = HashMap::from([(live.public_key.clone(), live)]);
    reconcile(&mut installed, &[], snapshot());
    assert!(planned.is_empty());
    assert!(installed.is_empty());
}

/// A joined Machine whose saved bootstrap names `founder` and `unsigned`, with
/// enforcement on and a starting set of itself and `founder` when `enforced`.
fn joined_record(
    founder: &Machine,
    unsigned: &Machine,
    enforced: bool,
) -> crate::machine::LocalMachineRecord {
    use crate::machine::{LocalMachineBody, LocalMachineRecord, ParticipationOrigin};

    let private_key = WireGuardPrivateKey::from_bytes([7; 32]);
    let own = machine(7, private_key.public_key());
    let record = LocalMachineRecord::parse(
        LocalMachineBody::Participating {
            machine: own.clone(),
            origin: ParticipationOrigin::Join {
                bootstrap: vec![founder.clone(), unsigned.clone()],
            },
        },
        private_key,
    )
    .unwrap();
    let serde_json::Value::Object(mut wire) = serde_json::to_value(&record).unwrap() else {
        panic!("a record serializes as an object");
    };
    wire.insert("device_enforcement".into(), enforced.into());
    wire.insert(
        "trusted_machines".into(),
        serde_json::to_value([founder, &own].map(ployz_core::authority::Member::from)).unwrap(),
    );
    serde_json::from_value(wire.into()).unwrap()
}

fn installed_for(machines: &[Machine]) -> HashMap<Key, Peer> {
    peers_for(&MachineId::random(), machines)
        .iter()
        .map(|peer| {
            let peer = wireguard_peer(peer, None);
            (peer.public_key.clone(), peer)
        })
        .collect()
}

fn apply_record(
    installed: &mut HashMap<Key, Peer>,
    planned: &[MeshPeer],
    set: &PeerSet,
    record: &crate::machine::LocalMachineRecord,
) -> (BTreeSet<IpNet>, bool) {
    reconcile_keeping(
        installed,
        &planned
            .iter()
            .map(|peer| wireguard_peer(peer, peer.selected()))
            .collect::<Vec<_>>(),
        set,
        |key| record.keeps_unlisted_peer(&WireGuardPublicKey(key.as_array()), set.answered()),
    )
}

/// An unsigned join installed `unsigned` before enforcement. A restart keeps the device,
/// and its first apply must still drop the peer the starting set left out.
#[test]
fn startup_removes_an_installed_peer_enforcement_refuses() {
    let founder = machine(1, WireGuardPublicKey([1; 32]));
    let unsigned = machine(9, WireGuardPublicKey([9; 32]));
    let record = joined_record(&founder, &unsigned, true);
    let own = record.machine().unwrap();
    let mut installed = installed_for(&[founder.clone(), unsigned]);
    let (routes, _) = apply_record(
        &mut installed,
        &peers_for(&own.id, &record.bootstrap()),
        &PeerSet::Bootstrap,
        &record,
    );
    assert_eq!(installed, installed_for(&[founder]));
    assert_eq!(routes, peer_routes(installed.values()).unwrap());
}

/// A store recreated without another Machine's row still drops a peer enforcement refuses.
/// With enforcement off, nothing is removed.
#[test]
fn a_rebuild_from_a_fresh_store_removes_only_peers_enforcement_refuses() {
    let founder = machine(1, WireGuardPublicKey([1; 32]));
    let unsigned = machine(9, WireGuardPublicKey([9; 32]));
    for enforced in [true, false] {
        let record = joined_record(&founder, &unsigned, enforced);
        let own = record.machine().unwrap();
        let own_row_only = ReplicatedObservations {
            observations: vec![own.clone()],
            incomplete_ids: Vec::new(),
        };
        let bootstrap = peers_for(&own.id, &record.bootstrap());
        let planned =
            snapshot_peers(&own.id, &own_row_only, |_| true, &bootstrap, false, false).unwrap();
        let before = installed_for(&[founder.clone(), unsigned.clone()]);
        let mut installed = before.clone();
        let (routes, _) = apply_record(&mut installed, &planned, &PeerSet::Bootstrap, &record);
        let kept = if enforced {
            installed_for(std::slice::from_ref(&founder))
        } else {
            before
        };
        assert_eq!(installed, kept, "enforced: {enforced}");
        assert_eq!(routes, peer_routes(installed.values()).unwrap());
    }
}

/// A Machine with enforcement on and a store recreated after `store.db` was lost. Rows
/// reach it one at a time, and the store filters out each one enforcement refuses.
struct RecreatedStore {
    record: crate::machine::LocalMachineRecord,
    rows: Vec<Machine>,
    removed: BTreeSet<MachineId>,
    /// What the Machine view last read, through the record as it stood then.
    view: Option<ReplicatedObservations<Machine, MachineId>>,
    pending: bool,
}

impl RecreatedStore {
    fn new(founder: &Machine, unsigned: &Machine) -> Self {
        let record = joined_record(founder, unsigned, true);
        let own = record.machine().unwrap().clone();
        Self {
            record,
            rows: vec![own],
            removed: BTreeSet::new(),
            view: None,
            pending: true,
        }
    }

    /// The view reads the store, then the mesh applies what it read.
    fn rebuild(&mut self, installed: &mut HashMap<Key, Peer>) {
        let snapshot = ReplicatedObservations {
            observations: self
                .rows
                .iter()
                .filter(|machine| self.record.accepts_machine(machine))
                .cloned()
                .collect(),
            incomplete_ids: Vec::new(),
        };
        if self.view.as_ref() != Some(&snapshot) {
            self.pending = true;
        }
        self.view = Some(snapshot);
        self.apply(installed);
    }

    /// A record change wakes the mesh only when it changes what the record accepts.
    fn set_record(&mut self, record: crate::machine::LocalMachineRecord) {
        if !record.peers_as(&self.record) {
            self.pending = true;
        }
        self.record = record;
    }

    /// Applies the view's snapshot while a rebuild is pending, as `rebuild_when_pending`
    /// does on each wake and tick, judging each row by the record as it is now.
    fn apply(&mut self, installed: &mut HashMap<Key, Peer>) {
        let Some(snapshot) = self.view.as_ref().filter(|_| self.pending) else {
            return;
        };
        let own = self.record.machine().unwrap();
        let listed = snapshot
            .observations
            .iter()
            .filter(|machine| self.record.accepts_machine(machine))
            .map(|machine| machine.id)
            .collect::<BTreeSet<_>>();
        let planned = snapshot_peers(
            &own.id,
            snapshot,
            |machine| listed.contains(&machine.id),
            &[],
            false,
            true,
        )
        .unwrap();
        let mut answered = listed;
        let unlisted = self
            .record
            .unlisted_trusted_machines(|key| installed.contains_key(&Key::new(key.0)), &answered);
        answered.extend(unlisted.into_iter().filter(|id| self.removed.contains(id)));
        let (_, settled) = apply_record(
            installed,
            &planned,
            &PeerSet::Snapshot { answered },
            &self.record,
        );
        self.pending = !settled;
    }
}

/// `record` after a Forget of `forgotten` ran here: its row is still in the store.
fn forgetting(
    record: &crate::machine::LocalMachineRecord,
    forgotten: &Machine,
) -> crate::machine::LocalMachineRecord {
    let serde_json::Value::Object(mut wire) = serde_json::to_value(record).unwrap() else {
        panic!("a record serializes as an object");
    };
    wire.insert(
        "removed_members".into(),
        serde_json::to_value([crate::machine::RemovedMember {
            id: forgotten.id,
            public_key: Some(forgotten.public_key),
        }])
        .unwrap(),
    );
    if let Some(serde_json::Value::Array(trusted)) = wire.get_mut("trusted_machines") {
        trusted.retain(|member| member["id"] != serde_json::json!(forgotten.id));
    }
    serde_json::from_value(wire.into()).unwrap()
}

/// A Forget denies the Machine here before its replicated delete lands. The record change
/// rebuilds from the view's last snapshot, which still lists the row; the peer must go
/// anyway, not wait for the delete.
#[test]
fn a_forgotten_machine_loses_its_peer_before_its_row_is_deleted() {
    let founder = machine(1, WireGuardPublicKey([1; 32]));
    let unsigned = machine(9, WireGuardPublicKey([9; 32]));
    let mut store = RecreatedStore::new(&founder, &unsigned);
    let mut installed = installed_for(std::slice::from_ref(&founder));
    store.rows.push(founder.clone());
    store.rebuild(&mut installed);
    assert_eq!(installed, installed_for(std::slice::from_ref(&founder)));
    store.set_record(forgetting(&store.record, &founder));
    store.apply(&mut installed);
    assert!(installed.is_empty());
}

/// An unsigned row reaching a recreated store before the approved rows must not cut the
/// installed trusted peers, which carry the gossip that brings those rows back.
#[test]
fn an_unsigned_row_arriving_first_keeps_the_installed_trusted_peers() {
    let founder = machine(1, WireGuardPublicKey([1; 32]));
    let unsigned = machine(9, WireGuardPublicKey([9; 32]));
    let mut store = RecreatedStore::new(&founder, &unsigned);
    let mut installed = installed_for(std::slice::from_ref(&founder));
    store.rows.push(unsigned);
    store.rebuild(&mut installed);
    assert_eq!(installed, installed_for(std::slice::from_ref(&founder)));
    store.rows.push(founder.clone());
    store.rebuild(&mut installed);
    assert_eq!(installed, installed_for(&[founder]));
}

/// A refused row that swaps a trusted Member's key keeps the legitimate key installed.
#[test]
fn a_refused_key_swap_keeps_the_trusted_key() {
    let founder = machine(1, WireGuardPublicKey([1; 32]));
    let unsigned = machine(9, WireGuardPublicKey([9; 32]));
    let mut store = RecreatedStore::new(&founder, &unsigned);
    let mut installed = installed_for(std::slice::from_ref(&founder));
    let mut swapped = founder.clone();
    swapped.public_key = WireGuardPublicKey([8; 32]);
    store.rows.push(swapped);
    store.rebuild(&mut installed);
    assert_eq!(installed, installed_for(&[founder]));
}

/// `server rm` deleting a trusted Machine's row removes its peer, even after a refused row
/// for it left the filtered snapshot unchanged and the device kept the trusted key.
#[test]
fn removing_a_machine_after_a_refused_key_swap_removes_its_peer() {
    let founder = machine(1, WireGuardPublicKey([1; 32]));
    let unsigned = machine(9, WireGuardPublicKey([9; 32]));
    let mut store = RecreatedStore::new(&founder, &unsigned);
    let mut installed = installed_for(std::slice::from_ref(&founder));
    let mut swapped = founder.clone();
    swapped.public_key = WireGuardPublicKey([8; 32]);
    store.rows.push(swapped);
    store.rebuild(&mut installed);
    assert_eq!(installed, installed_for(std::slice::from_ref(&founder)));
    store.rows.retain(|machine| machine.id != founder.id);
    store.removed.insert(founder.id);
    store.rebuild(&mut installed);
    assert!(installed.is_empty());
}

/// `server rm` deletes an approved Machine's row, which still removes its peer.
#[test]
fn removing_an_approved_machine_removes_its_peer() {
    let founder = machine(1, WireGuardPublicKey([1; 32]));
    let unsigned = machine(9, WireGuardPublicKey([9; 32]));
    let mut store = RecreatedStore::new(&founder, &unsigned);
    let mut installed = installed_for(std::slice::from_ref(&founder));
    store.rows.push(founder.clone());
    store.rebuild(&mut installed);
    assert_eq!(installed, installed_for(std::slice::from_ref(&founder)));
    store.rows.retain(|machine| machine.id != founder.id);
    store.removed.insert(founder.id);
    store.rebuild(&mut installed);
    assert!(installed.is_empty());
}

#[test]
fn network_conflict_names_observed_values_without_debug_wrappers() {
    let mut network = stale_network("ployz", Some(""), true);
    network.options = Some(required_docker_network_options(1400));
    network
        .labels
        .as_mut()
        .unwrap()
        .insert("key\n".into(), "value\u{1b}[2J".into());
    network
        .options
        .as_mut()
        .unwrap()
        .insert("option\n".into(), "setting\u{1b}[2J".into());
    network.driver = Some("bridge\u{1b}[2J".into());

    let message = docker_network_conflict(
        &network,
        "10.0.0.0/24",
        "10.0.0.1",
        &required_docker_network_options(1420),
        "containers are attached",
    )
    .to_string();
    assert!(!message.chars().any(char::is_control), "{message}");
    for detail in [
        "name=ployz",
        "id=unknown",
        "7074faa8a368",
        r#"mtu"="1400""#,
        r#"mtu"="1420""#,
        r#""key\n"="value\u{1b}[2J""#,
        r#""option\n"="setting\u{1b}[2J""#,
        r#"driver="bridge\u{1b}[2J""#,
    ] {
        assert!(message.contains(detail), "{message}");
    }
    assert!(
        !message.contains("Some(") && !message.contains("NetworkInspect"),
        "{message}"
    );
}

fn stale_network(name: &str, managed_label: Option<&str>, attached: bool) -> NetworkInspect {
    NetworkInspect {
        name: Some(name.into()),
        labels: managed_label.map(|value| {
            HashMap::from([(ployz_core::labels::SYSTEM_MANAGED.into(), value.into())])
        }),
        containers: attached.then(|| HashMap::from([("7074faa8a368".into(), Default::default())])),
        ..Default::default()
    }
}

#[test]
fn network_diagnostics_preserve_field_and_collection_boundaries() {
    let describe = |network: &NetworkInspect| {
        docker_network_conflict(
            network,
            "10.0.0.0/24",
            "10.0.0.1",
            &HashMap::new(),
            "conflict",
        )
        .to_string()
    };
    let mut one = stale_network("ployz", None, false);
    let mut two = one.clone();
    one.labels = Some(HashMap::from([("a".into(), "b, c=d".into())]));
    two.labels = Some(HashMap::from([
        ("a".into(), "b".into()),
        ("c".into(), "d".into()),
    ]));
    assert_ne!(describe(&one), describe(&two));
    one.options = one.labels.take();
    two.options = two.labels.take();
    assert_ne!(describe(&one), describe(&two));
    one.options = None;
    two.options = None;
    one.containers = Some(HashMap::from([("a, b".into(), Default::default())]));
    two.containers = Some(HashMap::from([
        ("a".into(), Default::default()),
        ("b".into(), Default::default()),
    ]));
    assert_ne!(describe(&one), describe(&two));
    one.name = Some("ployz, driver=bridge".into());
    assert!(describe(&one).contains(r#"name="ployz, driver=bridge""#));
    one.ipam = Some(Ipam {
        config: Some(vec![IpamConfig {
            subnet: Some("net, gateway=elsewhere".into()),
            ..Default::default()
        }]),
        ..Default::default()
    });
    assert!(describe(&one).contains(r#"subnet="net, gateway=elsewhere""#));
}

#[test]
fn stale_network_deletion_requires_exact_name_label_and_no_attachments() {
    let found = |network: &NetworkInspect| {
        found_network(
            network,
            "10.210.1.0/24",
            "10.210.1.1",
            &required_docker_network_options(1420),
        )
    };
    assert_eq!(
        found(&stale_network("ployz", Some(""), false)),
        FoundNetwork::Stale
    );
    assert_eq!(
        found(&stale_network("ployz", Some(""), true)),
        FoundNetwork::Attached
    );
    for network in [
        stale_network("ployz-old", Some(""), false),
        stale_network("ployz", None, false),
        stale_network("ployz", Some("other-owner"), false),
        stale_network("ployz", None, true),
    ] {
        assert_eq!(found(&network), FoundNetwork::Unowned);
    }
}

/// The `ployz` network a start of `machine` keeps, with `attached` containers by name.
fn fitting_network(machine: &Machine, attached: &[&str]) -> NetworkInspect {
    NetworkInspect {
        id: Some("owned-network".into()),
        name: Some(DOCKER_NETWORK_NAME.into()),
        driver: Some("bridge".into()),
        scope: Some("local".into()),
        labels: Some(HashMap::from([(
            ployz_core::labels::SYSTEM_MANAGED.into(),
            String::new(),
        )])),
        ipam: Some(Ipam {
            config: Some(vec![IpamConfig {
                subnet: Some(machine.subnet.to_string()),
                gateway: Some(machine.subnet.gateway().0.to_string()),
                ..Default::default()
            }]),
            ..Default::default()
        }),
        options: Some(required_docker_network_options(NETWORK_MTU)),
        containers: Some(
            attached
                .iter()
                .enumerate()
                .map(|(index, name)| {
                    (
                        format!("{index:064x}"),
                        bollard::models::EndpointResource {
                            name: Some((*name).into()),
                            ..Default::default()
                        },
                    )
                })
                .collect(),
        ),
        ..Default::default()
    }
}

#[test]
fn a_device_and_network_that_fit_the_new_identity_are_no_leftovers() {
    let private_key = WireGuardPrivateKey::from_bytes([7; 32]);
    let machine = machine(7, private_key.public_key());
    let device = Host::new(WIREGUARD_PORT, Key::new([7; 32]));
    let network = fitting_network(&machine, &["ployz-ingress"]);
    assert_eq!(
        leftovers(
            Some((&device, &[])),
            Some(&network),
            &private_key,
            &machine,
            NETWORK_MTU
        ),
        []
    );
    assert_eq!(
        leftovers(None, None, &private_key, &machine, NETWORK_MTU),
        []
    );
}

#[test]
fn an_empty_owned_network_of_another_machine_is_no_leftover() {
    let private_key = WireGuardPrivateKey::from_bytes([7; 32]);
    let new = machine(7, private_key.public_key());
    let earlier = fitting_network(&machine(8, WireGuardPublicKey([8; 32])), &[]);
    assert_eq!(
        leftovers(None, Some(&earlier), &private_key, &new, NETWORK_MTU),
        []
    );
}

#[test]
fn leftovers_name_the_device_and_every_attached_container() {
    let private_key = WireGuardPrivateKey::from_bytes([7; 32]);
    let new = machine(7, private_key.public_key());
    let device = Host::new(WIREGUARD_PORT, Key::new([8; 32]));
    let earlier = fitting_network(
        &machine(8, WireGuardPublicKey([8; 32])),
        &["ployz-workspace", "ployz-ingress"],
    );
    let wireguard =
        Leftover::WireGuardDevice("the existing device identity differs from the Machine record");
    let attached =
        Leftover::AttachedNetwork(vec!["ployz-ingress".into(), "ployz-workspace".into()]);

    assert_eq!(
        leftovers(Some((&device, &[])), None, &private_key, &new, NETWORK_MTU),
        std::slice::from_ref(&wireguard)
    );
    assert_eq!(
        leftovers(None, Some(&earlier), &private_key, &new, NETWORK_MTU),
        std::slice::from_ref(&attached)
    );
    assert_eq!(
        leftovers(
            Some((&device, &[])),
            Some(&earlier),
            &private_key,
            &new,
            NETWORK_MTU
        ),
        [wireguard, attached]
    );
    let foreign = stale_network(DOCKER_NETWORK_NAME, None, true);
    assert_eq!(
        leftovers(None, Some(&foreign), &private_key, &new, NETWORK_MTU),
        [Leftover::UnownedNetwork]
    );
}

#[test]
fn matching_network_is_reused_with_attached_containers() {
    let mut network = stale_network("ployz", Some(""), true);
    network.driver = Some("bridge".into());
    network.scope = Some("local".into());
    network.ipam = Some(Ipam {
        config: Some(vec![IpamConfig {
            subnet: Some("10.210.1.0/24".into()),
            gateway: Some("10.210.1.1".into()),
            ..Default::default()
        }]),
        ..Default::default()
    });
    let expected_options = required_docker_network_options(1420);
    network.options = Some(expected_options.clone());
    network.id = Some("owned-network".into());
    assert_eq!(
        reset_network_id(&network, "10.210.1.0/24", "10.210.1.1", &expected_options).unwrap(),
        "owned-network"
    );
    for invalid in [
        NetworkInspect {
            labels: None,
            ..network.clone()
        },
        NetworkInspect {
            id: None,
            ..network.clone()
        },
        NetworkInspect {
            name: Some("other-network".into()),
            ..network.clone()
        },
    ] {
        assert!(
            reset_network_id(&invalid, "10.210.1.0/24", "10.210.1.1", &expected_options).is_err()
        );
    }
    assert!(reset_network_id(&network, "10.210.2.0/24", "10.210.2.1", &expected_options).is_err());

    assert!(docker_network_matches(
        &network,
        "10.210.1.0/24",
        "10.210.1.1",
        &expected_options,
    ));
}

#[test]
fn stale_network_refusal_is_actionable() {
    let network = stale_network("ployz", Some(""), true);
    let expected_options = required_docker_network_options(1420);
    let error = docker_network_conflict(
        &network,
        "10.210.1.0/24",
        "10.210.1.1",
        &expected_options,
        "containers are attached",
    )
    .to_string();

    assert!(error.contains("expected: name=ployz"));
    assert!(error.contains("subnet=10.210.1.0/24"));
    assert!(error.contains(r#"observed: id=unknown, name="ployz""#));
    assert!(error.contains("7074faa8a368"));
    assert!(error.contains("systemctl stop ployz"));
    assert!(error.contains("docker network inspect ployz"));
    assert!(error.contains("docker network rm ployz"));
    assert!(error.contains("systemctl start ployz"));
}

const RESET_CHILD: &str = "PLOYZ_RESET_MISMATCHED_DEVICE_CHILD";

#[test]
#[ignore = "needs passwordless sudo to create a network namespace and a WireGuard device"]
fn reset_deletes_a_mismatched_retained_device() {
    if std::env::var_os(RESET_CHILD).is_some() {
        reset_mismatched_device_in_namespace();
        return;
    }
    let namespace = format!("p35-reset-{}", std::process::id());
    let sudo = |args: &[&str]| {
        let status = Command::new("sudo").arg("-n").args(args).status().unwrap();
        assert!(status.success(), "sudo {args:?} failed");
    };
    sudo(&["ip", "netns", "add", &namespace]);
    let _namespace = NamespaceGuard(namespace.clone());
    sudo(&[
        "ip",
        "-n",
        &namespace,
        "link",
        "add",
        WIREGUARD_INTERFACE_NAME,
        "type",
        "wireguard",
    ]);
    sudo(&[
        "ip",
        "-n",
        &namespace,
        "address",
        "add",
        "192.0.2.9/32",
        "dev",
        WIREGUARD_INTERFACE_NAME,
    ]);
    let output = Command::new("sudo")
        .args(["-n", "ip", "netns", "exec", &namespace, "env"])
        .arg(format!("{RESET_CHILD}=1"))
        .args(["unshare", "--mount", "sh", "-c"])
        .arg(r#"mount -t tmpfs tmpfs /run && exec "$0" "$@""#)
        .arg(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            "network::linux::tests::reset_deletes_a_mismatched_retained_device",
            "--nocapture",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "reset child failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    let links = Command::new("sudo")
        .args(["-n", "ip", "-n", &namespace, "-o", "link", "show"])
        .output()
        .unwrap();
    assert!(links.status.success());
    assert!(
        !String::from_utf8_lossy(&links.stdout).contains(WIREGUARD_INTERFACE_NAME),
        "reset left the mismatched device behind"
    );
}

struct NamespaceGuard(String);

impl Drop for NamespaceGuard {
    fn drop(&mut self) {
        let _ = Command::new("sudo")
            .args(["-n", "ip", "netns", "delete", &self.0])
            .status();
    }
}

/// Runs inside the namespace with a private `/run`, so Docker calls reach a
/// fake socket that has no `ployz` network instead of the host's daemon.
fn reset_mismatched_device_in_namespace() {
    use std::{
        io::{BufRead, BufReader, Write},
        os::unix::net::UnixListener,
        sync::{Arc, Mutex},
    };

    use crate::machine::{LocalMachineBody, LocalMachineRecord, ParticipationOrigin};

    let listener = UnixListener::bind("/run/docker.sock").unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&requests);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request_line = String::new();
            reader.read_line(&mut request_line).unwrap();
            let mut header = String::new();
            while reader.read_line(&mut header).unwrap() > 2 {
                header.clear();
            }
            seen.lock()
                .unwrap()
                .push(request_line.trim_end().to_owned());
            let body = r#"{"message":"network ployz not found"}"#;
            write!(
                stream,
                "HTTP/1.1 404 Not Found\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
    });

    let private_key = WireGuardPrivateKey::from_bytes([7; 32]);
    let machine = machine(7, private_key.public_key());
    let record = LocalMachineRecord::parse(
        LocalMachineBody::Participating {
            machine: machine.clone(),
            origin: ParticipationOrigin::Join {
                bootstrap: vec![machine],
            },
        },
        private_key,
    )
    .unwrap();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(NetworkPlane::cleanup_retained(&record))
        .unwrap();
    assert!(!wireguard_device_exists().unwrap());
    let requests = requests.lock().unwrap();
    let [request] = requests.as_slice() else {
        panic!("unexpected Docker calls: {requests:?}");
    };
    assert!(
        request.starts_with("GET ") && request.contains("/networks/ployz "),
        "unexpected Docker call: {request}"
    );
}

fn subnet(value: &str) -> ployz_core::MachineSubnet {
    ployz_core::MachineSubnet::parse(value).unwrap()
}

fn inspected(request: &NetworkCreateRequest) -> NetworkInspect {
    NetworkInspect {
        name: Some(request.name.clone()),
        id: Some("owned-network".into()),
        driver: request.driver.clone(),
        scope: request.scope.clone(),
        enable_ipv6: Some(request.enable_ipv6.unwrap_or(false)),
        ipam: request.ipam.clone(),
        options: request.options.clone(),
        labels: request.labels.clone(),
        ..Default::default()
    }
}

#[test]
fn each_machine_bridge_takes_an_ipv6_prefix_from_its_ipv4_subnet() {
    let ipv6 = docker_network_ipv6(subnet("10.210.3.0/24"));
    assert_eq!(ipv6.subnet.as_deref(), Some("fdcd:0:ad2:300::/64"));
    assert_eq!(ipv6.gateway.as_deref(), Some("fdcd:0:ad2:300::1"));
    assert_ne!(
        docker_network_ipv6(subnet("10.210.4.0/24")).subnet,
        ipv6.subnet
    );
}

#[test]
fn the_bridge_is_made_with_and_owned_by_the_system_marker_label() {
    let machine = subnet("10.210.1.0/24");
    let options = required_docker_network_options(1420);
    let request = docker_network_request(machine, &options, None);
    assert_eq!(
        request.labels,
        Some(HashMap::from([(
            "ployzd.managed".to_owned(),
            String::new()
        )]))
    );
    assert!(docker_network_owned(&inspected(&request)));
    for (labels, owned) in [
        (None, false),
        (Some(HashMap::new()), false),
        (
            Some(HashMap::from([("ployz.managed".to_owned(), String::new())])),
            false,
        ),
        (
            Some(HashMap::from([(
                "ployzd.managed".to_owned(),
                "x".to_owned(),
            )])),
            false,
        ),
        (
            Some(HashMap::from([(
                "ployzd.managed".to_owned(),
                String::new(),
            )])),
            true,
        ),
    ] {
        let mut request = docker_network_request(machine, &options, None);
        request.labels = labels.clone();
        assert_eq!(
            docker_network_owned(&inspected(&request)),
            owned,
            "{labels:?}"
        );
    }
}

#[test]
fn a_dual_stack_bridge_matches_itself_and_an_ipv4_only_one_needs_readdressing() {
    let machine = subnet("10.210.1.0/24");
    let options = required_docker_network_options(1420);
    let ipv6 = docker_network_ipv6(machine);
    let dual = docker_network_request(machine, &options, Some(&ipv6));
    assert_eq!(dual.enable_ipv6, Some(true));
    let dual = inspected(&dual);
    assert!(docker_network_matches(
        &dual,
        "10.210.1.0/24",
        "10.210.1.1",
        &options
    ));
    assert!(docker_network_ipv6_matches(&dual, Some(&ipv6)));

    let ipv4_only = inspected(&docker_network_request(machine, &options, None));
    assert!(docker_network_matches(
        &ipv4_only,
        "10.210.1.0/24",
        "10.210.1.1",
        &options
    ));
    assert!(!docker_network_ipv6_matches(&ipv4_only, Some(&ipv6)));
    assert!(docker_network_ipv6_matches(&ipv4_only, None));
    assert!(!docker_network_ipv6_matches(&dual, None));
}

#[test]
fn readdressing_takes_stopped_and_detached_bridge_containers() {
    use bollard::models::{ContainerSummaryHostConfig, ContainerSummaryNetworkSettings};
    let container = |id: &str, mode: &str, endpoint: Option<&str>| ContainerSummary {
        id: Some(id.into()),
        host_config: Some(ContainerSummaryHostConfig {
            network_mode: Some(mode.into()),
            ..Default::default()
        }),
        network_settings: Some(ContainerSummaryNetworkSettings {
            networks: Some(
                endpoint
                    .map(|address| {
                        HashMap::from([(
                            DOCKER_NETWORK_NAME.to_owned(),
                            EndpointSettings {
                                ip_address: Some(address.into()),
                                ..Default::default()
                            },
                        )])
                    })
                    .unwrap_or_default(),
            ),
        }),
        ..Default::default()
    };
    let member = |id: &str, ipv4: Option<&str>, attached| BridgeMember {
        id: id.into(),
        ipv4: ipv4.map(|address| address.parse().unwrap()),
        attached,
        pinned: false,
        ipv6: false,
        namespace: None,
    };
    assert_eq!(
        bridge_members(&[
            container("running", "ployz", Some("10.210.1.5")),
            container("stopped", "ployz", Some("")),
            container("detached", "ployz", None),
            container("elsewhere", "bridge", None),
            container("host", "host", None),
        ]),
        [
            member("detached", None, false),
            member("running", Some("10.210.1.5"), true),
            member("stopped", None, true),
        ]
    );
}

#[test]
fn a_member_keeps_its_address_and_one_without_takes_a_new_one_in_its_part_or_stays_off() {
    let member = |id: &str, ipv4: Option<[u8; 4]>, attached, pinned| BridgeMember {
        id: id.into(),
        ipv4: ipv4.map(Ipv4Addr::from),
        attached,
        pinned,
        ipv6: false,
        namespace: None,
    };
    let members = [
        member("pinned", Some([10, 210, 1, 2]), true, true),
        member("running", Some([10, 210, 1, 5]), true, false),
        member("stopped", None, true, false),
        member("detached", None, false, false),
        member("unmanaged", Some([10, 210, 1, 9]), true, false),
        member("unrecorded", None, false, false),
    ];
    let part = |member: &BridgeMember| match member.id.as_str() {
        "detached" => Ok(AddressPart::SignedData),
        "unrecorded" => Err(NoAddress::NoRecords),
        _ => Ok(AddressPart::Free),
    };
    let subnet = MachineSubnet::parse("10.210.1.0/24").unwrap();
    let taken = BTreeSet::from([
        Ipv4Addr::new(10, 210, 1, 2),
        Ipv4Addr::new(10, 210, 1, 5),
        Ipv4Addr::new(10, 210, 1, 9),
    ]);
    let last = |taken: BTreeSet<Ipv4Addr>| {
        addresses(
            members.iter().filter(|member| member.needs_pin()),
            taken,
            subnet,
            part,
        )
        .into_iter()
        .map(|(member, ipv4)| (member.id.as_str(), ipv4.map(|address| address.octets()[3])))
        .collect::<Vec<_>>()
    };
    // Running members keep their addresses whatever their part, so no dynamic address is
    // left to take a pinned one at boot; the others take free ones in their part, and one
    // whose part is unknown takes none.
    assert_eq!(
        last(taken.clone()),
        [
            ("running", Ok(5)),
            ("stopped", Ok(192)),
            ("detached", Ok(160)),
            ("unmanaged", Ok(9)),
            ("unrecorded", Err(NoAddress::NoRecords)),
        ]
    );
    let mut full_free = taken;
    full_free.extend(
        AddressPart::Free
            .hosts()
            .map(|last| Ipv4Addr::new(10, 210, 1, last)),
    );
    assert_eq!(
        last(full_free).get(1),
        Some(&("stopped", Err(NoAddress::Full(AddressPart::Free))))
    );
}

/// After an upgrade, a Container made before the parts holds an address anywhere, and the
/// fence reads its part from that address. One whose admission record puts it in another
/// part moves into its own; one with no record keeps the address it holds.
#[test]
fn a_member_whose_record_puts_it_in_another_part_moves_into_its_own() {
    let member = |id: &str, last: u8| BridgeMember {
        id: id.into(),
        ipv4: Some(Ipv4Addr::new(10, 210, 1, last)),
        attached: true,
        pinned: true,
        ipv6: false,
        namespace: None,
    };
    let mut members = [
        member("web", 200),
        member("db", 3),
        member("placed", 161),
        member("legacy", 201),
    ];
    let mut taken = members.iter().filter_map(|member| member.ipv4).collect();
    let admitted = BTreeMap::from([
        ("web".to_owned(), AddressPart::Open),
        ("db".to_owned(), AddressPart::SignedData),
        ("placed".to_owned(), AddressPart::SignedData),
    ]);
    let unplaced = unplace(
        &mut members,
        &admitted,
        &mut taken,
        MachineSubnet::parse("10.210.1.0/24").unwrap(),
    );
    assert_eq!(
        unplaced,
        BTreeSet::from(["db".to_owned(), "web".to_owned()])
    );
    let addresses = members
        .iter()
        .map(|member| (member.id.as_str(), member.ipv4.map(|ipv4| ipv4.octets()[3])))
        .collect::<Vec<_>>();
    assert_eq!(
        addresses,
        [
            ("web", Some(4)),
            ("db", Some(162)),
            ("placed", Some(161)),
            ("legacy", Some(201)),
        ]
    );
}

#[test]
fn interfaces_that_rely_on_router_advertisements_are_named() {
    let routes = "default via fe80::1 dev ens3 proto ra metric 1024 expires 1798sec pref medium
default via 2001:db8::1 dev ens4 proto static metric 1024 onlink pref medium
";
    let addresses = "2: ens5    inet6 2001:db8:5::7/64 scope global dynamic mngtmpaddr noprefixroute \\       valid_lft 86393sec preferred_lft 14393sec
3: ens4    inet6 2001:db8:4::7/64 scope global \\       valid_lft forever preferred_lft forever
";
    assert_eq!(
        router_advertised_interfaces(routes, addresses),
        BTreeSet::from(["ens3".to_owned(), "ens5".to_owned()])
    );
    assert!(router_advertised_interfaces("", "").is_empty());
}

#[test]
fn ip6tables_off_says_why_the_bridge_stays_ipv4_only_and_how_to_fix_it() {
    let off = Err(Ipv6Off::NoDockerUserChain);
    let line = ipv6_firewall_off(true, &off).expect("an IPv6 host with ip6tables off is told why");
    assert!(line.contains("stays IPv4-only"));
    assert!(
        line.ends_with(&Ipv6Off::NoDockerUserChain.to_string()),
        "{line}"
    );
    assert_eq!(ipv6_firewall_off(true, &Ok(())), None);
    assert_eq!(ipv6_firewall_off(false, &off), None);
}

#[test]
fn a_readdress_names_the_family_it_could_not_reach() {
    assert!(readdress_failure(true).contains("could not take IPv6"));
    assert!(readdress_failure(false).contains("could not drop IPv6"));
}

#[test]
fn docker_refuses_a_container_between_restarts_both_ways() {
    let answer = |status_code, message: &str| bollard::errors::Error::DockerResponseServerError {
        status_code,
        message: message.into(),
    };
    assert!(between_restarts(&answer(
        500,
        "container ec5dce3c is not connected to network ployz",
    )));
    assert!(between_restarts(&answer(
        404,
        "network sandbox for container ec5dce3c not found",
    )));
    assert!(!between_restarts(&answer(404, "No such container: gone")));
    assert!(!between_restarts(&answer(
        500,
        "container ec5dce3c is not connected to network other",
    )));
    assert!(!between_restarts(&answer(500, "Address already in use",)));
}

#[test]
fn a_member_between_restarts_rejoins_at_the_address_it_is_pinned_to() {
    use bollard::models::{ContainerSummaryHostConfig, ContainerSummaryNetworkSettings};
    let crash_looping = ContainerSummary {
        id: Some("crash-looping".into()),
        host_config: Some(ContainerSummaryHostConfig {
            network_mode: Some(DOCKER_NETWORK_NAME.into()),
            ..Default::default()
        }),
        network_settings: Some(ContainerSummaryNetworkSettings {
            networks: Some(HashMap::from([(
                DOCKER_NETWORK_NAME.to_owned(),
                bridge::address::endpoint(false, "10.210.1.7".parse().unwrap()),
            )])),
        }),
        ..Default::default()
    };
    let ipv4 = bridge_members(&[crash_looping])
        .first()
        .and_then(|member| member.ipv4);
    assert_eq!(ipv4, Some("10.210.1.7".parse().unwrap()));
}

#[test]
fn a_member_between_restarts_is_stopped_and_noted_only_when_docker_would_run_it_again() {
    use bollard::models::RestartPolicyNameEnum as Policy;
    let settle = |running, restarting, policy| settle(running, restarting, policy);
    // Docker is restarting it, whatever its policy.
    assert_eq!(
        settle(true, true, Some(Policy::ON_FAILURE)),
        Settle::StopAndNote
    );
    assert_eq!(settle(false, true, None), Settle::StopAndNote);
    // Exiting under a policy that restarts it whatever its exit.
    assert_eq!(
        settle(true, false, Some(Policy::ALWAYS)),
        Settle::StopAndNote
    );
    assert_eq!(
        settle(true, false, Some(Policy::UNLESS_STOPPED)),
        Settle::StopAndNote
    );
    // Exiting for good.
    assert_eq!(settle(true, false, Some(Policy::NO)), Settle::Stop);
    assert_eq!(settle(true, false, Some(Policy::EMPTY)), Settle::Stop);
    assert_eq!(settle(true, false, None), Settle::Stop);
    // Exiting under on-failure, before Docker knows its exit code.
    assert_eq!(settle(true, false, Some(Policy::ON_FAILURE)), Settle::Leave);
    // Already exited, for good or with its retries spent.
    assert_eq!(
        settle(false, false, Some(Policy::ON_FAILURE)),
        Settle::Leave
    );
    assert_eq!(settle(false, false, Some(Policy::ALWAYS)), Settle::Leave);
}

fn mesh_peer(seed: u8, subnet: &str) -> MeshPeer {
    MeshPeer {
        machine_id: MachineId::random(),
        name: ployz_core::MachineName::parse("peer").unwrap(),
        public_key: WireGuardPublicKey([seed; 32]),
        allowed_ips: [
            format!("fdcc::{seed}/128").parse().unwrap(),
            subnet.parse().unwrap(),
        ],
        selection: super::super::EndpointSelection::new(&[], None, SystemTime::now()),
    }
}

/// The device holding `peers`, each with its full allowed IPs; a later peer takes an
/// overlapping subnet from an earlier one, as WireGuard does.
fn device_of(peers: &[&MeshPeer]) -> Vec<Peer> {
    let mut device: Vec<Peer> = Vec::new();
    for peer in peers {
        let peer = wireguard_peer(peer, None);
        for held in &mut device {
            held.allowed_ips.retain(|ip| !peer.allowed_ips.contains(ip));
        }
        device.push(peer);
    }
    device
}

#[test]
fn a_lowered_mtu_and_probe_reports_stay_with_the_peer_that_owns_the_routes() {
    let old = mesh_peer(1, "10.210.1.0/24");
    let owners = route_owners(&device_of(&[&old]));
    assert!(owns_routes(&owners, old.public_key, &old.allowed_ips));

    // The old peer left and a new one took its IPv4 subnet. WireGuard gives the subnet to the
    // new one, so its reports count; a late report from the old one, though the bootstrap
    // peers may still name it, doesn't.
    let replacement = mesh_peer(2, "10.210.1.0/24");
    let owners = route_owners(&device_of(&[&old, &replacement]));
    assert!(owns_routes(
        &owners,
        replacement.public_key,
        &replacement.allowed_ips
    ));
    assert!(!owns_routes(&owners, old.public_key, &old.allowed_ips));

    // Two current peers whose subnets overlap: the subnet leads to whichever WireGuard peer
    // holds it, not the first one planned.
    let other = mesh_peer(3, "10.210.1.0/24");
    let owners = route_owners(&device_of(&[&old, &other]));
    assert!(owns_routes(&owners, other.public_key, &other.allowed_ips));
    assert!(!owns_routes(&owners, old.public_key, &old.allowed_ips));
}

/// Stands in for `ip`: the kernel's routes on `ployz-wg`, the writes and deletes asked of
/// it, and the prefixes whose writes and deletes fail.
#[derive(Default)]
struct FakeRoutes {
    kernel: BTreeMap<IpNet, routes::KernelRoute>,
    writes: Vec<IpNet>,
    deletes: Vec<IpNet>,
    failing: BTreeSet<IpNet>,
}

impl FakeRoutes {
    fn table(&self, ipv6: bool) -> BTreeMap<IpNet, routes::KernelRoute> {
        self.kernel
            .iter()
            .filter(|(prefix, _)| prefix.addr().is_ipv6() == ipv6)
            .map(|(prefix, route)| (*prefix, *route))
            .collect()
    }

    fn take(&mut self) -> (Vec<IpNet>, Vec<IpNet>) {
        (
            std::mem::take(&mut self.writes),
            std::mem::take(&mut self.deletes),
        )
    }

    fn refuse(prefix: IpNet) -> NetworkError {
        NetworkError::Io(std::io::Error::other(format!("refused {prefix}")))
    }
}

impl routes::RouteWriter for FakeRoutes {
    fn replace(&mut self, prefix: IpNet, route: &routes::RouteSpec) -> Result<(), NetworkError> {
        self.writes.push(prefix);
        if self.failing.contains(&prefix) {
            return Err(Self::refuse(prefix));
        }
        self.kernel.insert(
            prefix,
            routes::KernelRoute {
                source: route.source.map(IpAddr::V4),
                mtu: route.mtu,
            },
        );
        Ok(())
    }

    fn delete(&mut self, prefix: IpNet) -> Result<(), NetworkError> {
        self.deletes.push(prefix);
        if self.failing.contains(&prefix) {
            return Err(Self::refuse(prefix));
        }
        self.kernel.remove(&prefix);
        Ok(())
    }
}

fn wanted(
    device: &[Peer],
    lowered: &mut BTreeMap<MachineId, Lowered>,
) -> BTreeMap<IpNet, routes::RouteSpec> {
    desired_routes(device, &[], lowered, GATEWAY)
}

/// The one-second retry of a plan that didn't settle reapplies the same peers. At 250
/// Servers each retry rewrote 498 routes; now it writes none, and a join writes only the
/// joiner's two.
#[test]
fn an_unsettled_retry_writes_no_routes_and_a_join_writes_only_its_own() {
    let peers = (1..=3)
        .map(|seed| mesh_peer(seed, &format!("10.210.{seed}.0/24")))
        .collect::<Vec<_>>();
    let mut ip = FakeRoutes::default();
    let mut managed = routes::ManagedRoutes::default();
    let desired = wanted(
        &device_of(&peers.iter().collect::<Vec<_>>()),
        &mut BTreeMap::new(),
    );
    managed.install(&desired, &mut ip).unwrap();
    assert_eq!(ip.take().0.len(), 6);

    managed.install(&desired, &mut ip).unwrap();
    managed.prune(&desired, &mut ip);
    assert_eq!(ip.take(), (Vec::new(), Vec::new()));

    let joiner = mesh_peer(4, "10.210.4.0/24");
    let joined = peers.iter().chain([&joiner]).collect::<Vec<_>>();
    let desired = wanted(&device_of(&joined), &mut BTreeMap::new());
    managed.install(&desired, &mut ip).unwrap();
    managed.prune(&desired, &mut ip);
    let (mut writes, deletes) = ip.take();
    writes.sort();
    let mut own = joiner.allowed_ips.to_vec();
    own.sort();
    assert_eq!((writes, deletes), (own, Vec::new()));
}

/// A restart keeps `ployz-wg` and its peers, but not the knowledge of which routes the
/// kernel still holds: a route deleted while the daemon was down comes back, and a peer
/// that departed in the meantime loses both of its routes.
#[test]
fn a_restart_restores_a_missing_route_and_deletes_a_departed_peers() {
    let kept = mesh_peer(1, "10.210.1.0/24");
    let departed = mesh_peer(2, "10.210.2.0/24");
    let device = device_of(&[&kept, &departed]);
    let mut ip = FakeRoutes::default();
    managed_routes_for(&device, &mut ip);
    let [kept_v6, kept_v4] = kept.allowed_ips;
    ip.kernel.remove(&kept_v6);

    let mut managed = routes::ManagedRoutes::unconfirmed(peer_routes(device.iter()).unwrap());
    let departing = Key::new(departed.public_key.0);
    let desired = desired_routes(&device, &[&departing], &mut BTreeMap::new(), GATEWAY);
    managed.install(&desired, &mut ip).unwrap();
    managed.prune(&desired, &mut ip);
    assert_eq!(
        ip.kernel.keys().copied().collect::<BTreeSet<_>>(),
        BTreeSet::from([kept_v6, kept_v4])
    );
}

/// Install every route `device` leads to straight into `ip`'s kernel, as an earlier run did.
fn managed_routes_for(device: &[Peer], ip: &mut FakeRoutes) {
    let mut earlier = routes::ManagedRoutes::default();
    earlier
        .install(&wanted(device, &mut BTreeMap::new()), ip)
        .unwrap();
    ip.take();
}

/// An endpoint write sends a peer's full allowed IPs, so it can take an overlapping subnet
/// from a peer whose routes carry a lowered MTU. Both of that peer's routes go back to the
/// full MTU, and a late probe report from it can't lower them again.
#[test]
fn an_endpoint_write_that_takes_a_subnet_clears_the_old_mtu_for_good() {
    let old = mesh_peer(1, "10.210.1.0/24");
    let other = mesh_peer(3, "10.210.1.0/24");
    let mut ip = FakeRoutes::default();
    let mut managed = routes::ManagedRoutes::default();
    let lower = |lowered: &mut BTreeMap<MachineId, Lowered>| {
        lowered.insert(
            old.machine_id,
            Lowered {
                mtu: 1300,
                owner: old.public_key,
                routes: old.allowed_ips,
            },
        );
    };
    let mut lowered = BTreeMap::new();
    lower(&mut lowered);
    let before = device_of(&[&other, &old]);
    managed
        .install(&wanted(&before, &mut lowered), &mut ip)
        .unwrap();
    for route in old.allowed_ips {
        assert_eq!(ip.kernel.get(&route).unwrap().mtu, Some(1300));
    }
    ip.take();

    let after = device_of(&[&old, &other]);
    managed
        .install(&wanted(&after, &mut lowered), &mut ip)
        .unwrap();
    assert!(lowered.is_empty());
    assert!(ip.kernel.values().all(|route| route.mtu.is_none()));
    let (mut writes, _) = ip.take();
    writes.sort();
    let mut moved = old.allowed_ips.to_vec();
    moved.sort();
    assert_eq!(writes, moved);

    lower(&mut lowered);
    managed
        .install(&wanted(&after, &mut lowered), &mut ip)
        .unwrap();
    assert_eq!(ip.take(), (Vec::new(), Vec::new()));
    assert!(ip.kernel.values().all(|route| route.mtu.is_none()));
}

/// A write or delete that fails is tried again, and nothing that succeeded is.
#[test]
fn a_partial_route_change_retries_only_what_failed() {
    let [first, second, third] =
        [1, 2, 3].map(|seed| mesh_peer(seed, &format!("10.210.{seed}.0/24")));
    let [first, second, third] = [&first, &second, &third];
    let mut ip = FakeRoutes::default();
    let mut managed = routes::ManagedRoutes::default();
    let all = wanted(&device_of(&[first, second, third]), &mut BTreeMap::new());
    ip.failing.insert(second.allowed_ips[1]);
    assert!(managed.install(&all, &mut ip).is_err());
    assert_eq!(ip.take().0.len(), 6);
    ip.failing.clear();
    managed.install(&all, &mut ip).unwrap();
    assert_eq!(ip.take().0, vec![second.allowed_ips[1]]);

    let without_first = wanted(&device_of(&[second, third]), &mut BTreeMap::new());
    ip.failing.insert(first.allowed_ips[1]);
    managed.prune(&without_first, &mut ip);
    assert_eq!(ip.take().1.len(), 2);
    ip.failing.clear();
    managed.prune(&without_first, &mut ip);
    assert_eq!(ip.take(), (Vec::new(), vec![first.allowed_ips[1]]));
    managed.prune(&without_first, &mut ip);
    assert_eq!(ip.take(), (Vec::new(), Vec::new()));
}

/// The audit rewrites only a managed route the kernel lost or holds differently, in either
/// family, and leaves healthy and unmanaged routes alone. A table it couldn't read isn't
/// an empty one: each desired route of that family is written again, and nothing is
/// dropped unless its delete succeeds. A pending delete whose route is confirmed absent
/// stops being retried.
#[test]
fn the_audit_repairs_only_missing_or_wrong_managed_routes() {
    let healthy = mesh_peer(1, "10.210.1.0/24");
    let damaged = mesh_peer(2, "10.210.2.0/24");
    let leaving = mesh_peer(3, "10.210.3.0/24");
    let mut ip = FakeRoutes::default();
    let mut managed = routes::ManagedRoutes::default();
    managed
        .install(
            &wanted(
                &device_of(&[&healthy, &damaged, &leaving]),
                &mut BTreeMap::new(),
            ),
            &mut ip,
        )
        .unwrap();
    let desired = wanted(&device_of(&[&healthy, &damaged]), &mut BTreeMap::new());
    ip.failing.insert(leaving.allowed_ips[1]);
    managed.prune(&desired, &mut ip);
    ip.failing.clear();
    ip.kernel.remove(&leaving.allowed_ips[1]);
    ip.take();

    let [damaged_v6, damaged_v4] = damaged.allowed_ips;
    ip.kernel.remove(&damaged_v6);
    ip.kernel.get_mut(&damaged_v4).unwrap().mtu = Some(1380);
    let unmanaged: IpNet = "10.99.0.0/16".parse().unwrap();
    ip.kernel.insert(unmanaged, routes::KernelRoute::default());
    for (family, ipv6) in [(routes::Family::V4, false), (routes::Family::V6, true)] {
        let table = ip.table(ipv6);
        managed
            .audit(family, Some(&table), &desired, &mut ip)
            .unwrap();
    }
    let (mut writes, deletes) = ip.take();
    writes.sort();
    assert_eq!(
        (writes, deletes),
        (vec![damaged_v4, damaged_v6], Vec::new())
    );
    assert!(ip.kernel.contains_key(&unmanaged));
    for family in [routes::Family::V4, routes::Family::V6] {
        let table = ip.table(family == routes::Family::V6);
        managed
            .audit(family, Some(&table), &desired, &mut ip)
            .unwrap();
    }
    assert_eq!(ip.take(), (Vec::new(), Vec::new()));

    managed
        .audit(routes::Family::V6, None, &desired, &mut ip)
        .unwrap();
    let (mut writes, deletes) = ip.take();
    writes.sort();
    assert_eq!(
        (writes, deletes),
        (vec![healthy.allowed_ips[0], damaged_v6], Vec::new())
    );
    assert!(ip.kernel.contains_key(&unmanaged));
}

/// `ip -json route show` as iproute2 6.1 prints it: an IPv6 host route has no prefix length,
/// and a route's MTU sits in its metrics.
#[test]
fn ip_route_listings_read_host_prefixes_sources_and_mtus() {
    let v4 = br#"[{"dst":"10.210.1.0/24","scope":"link","prefsrc":"10.210.5.1","flags":[],"metrics":[{"mtu":1380}]},{"dst":"10.210.2.0/24","scope":"link","prefsrc":"10.210.5.1","flags":[]},{"dst":"default","flags":[]}]"#;
    let v6 = br#"[{"dst":"fdcc::1","metric":1024,"flags":[],"metrics":[{"mtu":1300}],"pref":"medium"},{"dst":"fdcc::2","metric":1024,"flags":[],"pref":"medium"},{"dst":"fe80::/64","protocol":"kernel","metric":256,"flags":[],"pref":"medium"}]"#;
    let source = Some(IpAddr::from([10, 210, 5, 1]));
    let route = |source, mtu| routes::KernelRoute { source, mtu };
    assert_eq!(
        routes::parse_routes(v4).unwrap(),
        BTreeMap::from([
            ("10.210.1.0/24".parse().unwrap(), route(source, Some(1380))),
            ("10.210.2.0/24".parse().unwrap(), route(source, None)),
        ])
    );
    assert_eq!(
        routes::parse_routes(v6).unwrap(),
        BTreeMap::from([
            ("fdcc::1/128".parse().unwrap(), route(None, Some(1300))),
            ("fdcc::2/128".parse().unwrap(), route(None, None)),
            ("fe80::/64".parse().unwrap(), route(None, None)),
        ])
    );
}
