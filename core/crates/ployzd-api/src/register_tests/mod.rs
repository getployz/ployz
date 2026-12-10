use ployz_core::{LocalMachinePhase, MachineId, RegisterRequest, RpcErrorCode, WireGuardPublicKey};

use ployzd_core::corrosion::{
    AdminClient, MachineView, ReplicatedStore, fake_cluster, run_machine_publisher,
};
use ployzd_core::machine::{
    EnrollPlan, LocalMachine, LocalMachineError, LocalMachineStore, RecordOwner,
};
use ployzd_core::sealing_key::SealingKey;

mod backfill;
mod doors;
mod floors;
mod harness;
mod join_approval;
mod policy;
mod recovery;
mod recovery_copy;
use harness::*;

#[tokio::test]
async fn register_rejects_an_uninitialized_machine() {
    let data_dir = std::env::temp_dir().join(format!(
        "ployzd-register-errors-{}",
        ployz_core::MachineId::random()
    ));
    let local =
        LocalMachine::new(RecordOwner::spawn(LocalMachineStore::open(&data_dir).unwrap()).unwrap());
    let empty = local
        .register(RegisterRequest {
            join_approval: None,
            join_confirmation: None,
            machine_id: MachineId::random(),
            assigned_subnet: None,
            advertised_endpoints: Vec::new(),
            ..request("peer", WireGuardPublicKey([1; 32]))
        })
        .await
        .unwrap_err();
    assert!(matches!(empty, LocalMachineError::NotParticipating));
    let uninitialized = local
        .register(request("peer", WireGuardPublicKey([1; 32])))
        .await
        .unwrap_err();
    assert!(matches!(uninitialized, LocalMachineError::NotParticipating));
    drop(local);
    let _ = std::fs::remove_dir_all(data_dir);
}

/// A founder answers RPCs as soon as it restarts Participating, before its
/// publisher writes the Cluster network: callers must read that as not ready.
#[tokio::test]
async fn unpublished_cluster_network_reads_as_unavailable() {
    let (replicated, server) = fake_cluster::store_without_network().await;
    let (data_dir, store, founder) = open_store("ployzd-unpublished-network");
    replicated.publish_local_machine(&founder).await.unwrap();
    let service = machine_service(store, replicated, None);

    let registered = rpc_register(&service, request("joiner", WireGuardPublicKey([1; 32])))
        .await
        .unwrap_err();
    assert_eq!(registered.code, RpcErrorCode::Unavailable, "{registered:?}");
    let listed = rpc_list_machines(&service).await.unwrap_err();
    assert_eq!(listed.code, RpcErrorCode::Unavailable, "{listed:?}");

    server.abort();
    drop(service);
    let _ = std::fs::remove_dir_all(data_dir);
}

#[tokio::test]
async fn register_rpc_exact_replay_returns_the_original_joinable_assignment() {
    let (data_dir, store, founder) = open_store("ployzd-register-replay");
    let (replicated, server) = fake_cluster::store().await;
    replicated.publish_local_machine(&founder).await.unwrap();
    let service = machine_service(store, replicated.clone(), None);

    let target_dir = std::env::temp_dir().join(format!(
        "ployzd-register-replay-target-{}",
        MachineId::random()
    ));
    let target_store = RecordOwner::spawn(LocalMachineStore::open(&target_dir).unwrap()).unwrap();
    let public_key = target_store.record().wireguard_private_key.public_key();
    let mut identity = request("joiner", public_key);
    identity.machine_id = target_store.record().id();

    let first = register_published(&service.local(), &identity)
        .await
        .unwrap();
    let replay = rpc_register(&service, identity).await.unwrap();

    assert_eq!(replay.assigned_machine.id, first.assigned_machine.id);
    assert_eq!(
        replay.assigned_machine.subnet,
        first.assigned_machine.subnet
    );
    assert_eq!(replicated.machines().await.unwrap().observations.len(), 2);

    let target = LocalMachine::new(target_store).with_empty_storage().await;
    target
        .enroll(ployz_core::EnrollRequest {
            role: ployz_core::EnrollAs::Member {
                pin: ployzd_core::machine::test_support::pin_of(&replay),
                registration: replay,
            },
            wireguard_mtu: None,
            pinned: Default::default(),
        })
        .await
        .unwrap();
    assert_eq!(target.record().phase(), LocalMachinePhase::Joining);

    server.abort();
    drop(service);
    drop(target);
    let _ = std::fs::remove_dir_all(data_dir);
    let _ = std::fs::remove_dir_all(target_dir);
}

#[tokio::test]
async fn register_does_not_reconstruct_membership_while_joining() {
    let (entry, replicated, _founder, data_dir, server) = participating().await;
    let joiner_dir =
        std::env::temp_dir().join(format!("ployzd-register-joining-{}", MachineId::random()));
    let joiner_store = RecordOwner::spawn(LocalMachineStore::open(&joiner_dir).unwrap()).unwrap();
    let public_key = joiner_store.record().wireguard_private_key.public_key();
    let mut identity = request("peer", public_key);
    identity.machine_id = joiner_store.record().id();
    let registered = register_approved(&entry, &identity).await.unwrap();
    let joiner = LocalMachine::new(joiner_store)
        .with_cluster(Some((
            replicated.clone(),
            AdminClient::new("/no/such/ployz-admin.sock"),
        )))
        .with_empty_storage()
        .await;
    joiner
        .enroll(ployz_core::EnrollRequest {
            role: ployz_core::EnrollAs::Member {
                pin: ployzd_core::machine::test_support::pin_of(&registered),
                registration: registered,
            },
            wireguard_mtu: None,
            pinned: Default::default(),
        })
        .await
        .unwrap();
    assert_eq!(joiner.record().phase(), LocalMachinePhase::Joining);

    let error = joiner
        .register(request("peer", public_key))
        .await
        .unwrap_err();
    assert!(matches!(error, LocalMachineError::NotParticipating));

    server.abort();
    drop(entry);
    drop(joiner);
    let _ = std::fs::remove_dir_all(data_dir);
    let _ = std::fs::remove_dir_all(joiner_dir);
}

#[tokio::test]
async fn register_carries_the_entrys_devices_to_the_joiner_in_its_approval() {
    let (entry, replicated, _founder, data_dir, server) = participating().await;
    let device = ployz_core::DeviceKey::from_bytes([5; 32]);
    entry
        .set_device(ployz_core::SetDeviceRequest::Approve { key: device })
        .await
        .unwrap();
    let joiner_dir =
        std::env::temp_dir().join(format!("ployzd-register-devices-{}", MachineId::random()));
    let joiner_store = RecordOwner::spawn(LocalMachineStore::open(&joiner_dir).unwrap()).unwrap();
    let mut identity = request(
        "peer",
        joiner_store.record().wireguard_private_key.public_key(),
    );
    identity.machine_id = joiner_store.record().id();
    let registered = register_approved(&entry, &identity).await.unwrap();
    let joiner = LocalMachine::new(joiner_store)
        .with_cluster(Some((
            replicated.clone(),
            AdminClient::new("/no/such/ployz-admin.sock"),
        )))
        .with_empty_storage()
        .await;
    joiner
        .enroll(ployz_core::EnrollRequest {
            role: ployz_core::EnrollAs::Member {
                pin: ployzd_core::machine::test_support::pin_of(&registered),
                registration: registered,
            },
            wireguard_mtu: None,
            pinned: Default::default(),
        })
        .await
        .unwrap();
    assert_eq!(
        joiner.record().management_scope(&device.into()),
        Some(ployz_core::ManagementScope::Full)
    );

    server.abort();
    drop(entry);
    drop(joiner);
    let _ = std::fs::remove_dir_all(data_dir);
    let _ = std::fs::remove_dir_all(joiner_dir);
}

#[tokio::test]
async fn client_assignment_publishes_through_entry_and_a_rekeyed_register_is_refused() {
    let (local, replicated, founder, data_dir, server) = participating().await;
    let id = MachineId::random();
    let mut identity = request("edge", WireGuardPublicKey([21; 32]));
    identity.machine_id = id;
    identity.assigned_subnet = Some("10.210.1.0/24".parse().unwrap());
    let first = register_published(&local, &identity).await.unwrap();
    assert_eq!(first.assigned_machine.id, id);
    assert_eq!(first.visible_peers, vec![founder]);
    assert_eq!(
        replicated.machine(id.as_str()).await.unwrap(),
        Some(first.assigned_machine.clone())
    );
    let replayed = local.register(identity.clone()).await.unwrap();
    assert_eq!(
        ployz_core::Registered {
            sealing_key: first.sealing_key.clone(),
            restrictions: first.restrictions.clone(),
            ..replayed
        },
        first
    );
    let mut rekeyed = identity;
    rekeyed.public_key = WireGuardPublicKey([22; 32]);
    assert!(matches!(
        register_published(&local, &rekeyed).await,
        Err(LocalMachineError::JoinConsumed(_))
    ));
    assert_eq!(
        replicated.machine(id.as_str()).await.unwrap(),
        Some(first.assigned_machine)
    );
    server.abort();
    drop(local);
    let _ = std::fs::remove_dir_all(data_dir);
}

#[tokio::test]
async fn a_joiner_that_does_not_learn_peers_gets_every_members_approval() {
    let (entry, _replicated, _founder, data_dir, server) = participating().await;
    let mut earlier = request("earlier", WireGuardPublicKey([2; 32]));
    earlier.assigned_subnet = Some("10.210.2.0/24".parse().unwrap());
    let earlier = register_published(&entry, &earlier)
        .await
        .unwrap()
        .assigned_machine;
    let mut plain = request("plain", WireGuardPublicKey([3; 32]));
    plain.assigned_subnet = Some("10.210.3.0/24".parse().unwrap());
    let full = register_approved(&entry, &plain).await.unwrap();
    assert!(earlier.join_approval.is_some());
    assert!(
        full.visible_peers
            .iter()
            .any(|peer| peer.id == earlier.id && peer.join_approval == earlier.join_approval)
    );
    server.abort();
    drop(entry);
    let _ = std::fs::remove_dir_all(data_dir);
}

#[tokio::test]
async fn a_slim_reply_drops_only_pinned_approvals_and_a_resend_learns_only_valid_members() {
    let (entry, replicated, founder, data_dir, server) = participating().await;
    let member = |name: &str, octet: u8| {
        let mut member = request(name, WireGuardPublicKey([octet; 32]));
        member.assigned_subnet = Some(format!("10.210.{octet}.0/24").parse().unwrap());
        member
    };
    let published = |name: &'static str, octet: u8| {
        let entry = &entry;
        let request = member(name, octet);
        async move {
            register_published(entry, &request)
                .await
                .unwrap()
                .assigned_machine
        }
    };
    let sorted = |mut peers: Vec<ployz_core::Machine>| {
        peers.sort_by_key(|peer| peer.id);
        peers
    };
    let earlier = published("earlier", 2).await;
    let gone = published("gone", 5).await;
    replicated.forget_machine(&gone.id).await.unwrap();
    entry.replicated().unwrap().machines().await.unwrap();
    assert!(entry.record().removes_member(gone.id, None));

    let join_dir = tempfile::tempdir().unwrap();
    let mut joiner = LocalMachineStore::open(join_dir.path()).unwrap();
    let mut identity = member("joiner", 3);
    identity.public_key = joiner.record().wireguard_private_key.public_key();
    identity.machine_id = joiner.record().id();
    identity
        .capabilities
        .push(ployz_core::JOIN_PEERS_CAPABILITY.to_owned());
    let first = register_approved(&entry, &identity).await.unwrap();
    let pinned = ployz_core::Machine {
        join_approval: None,
        ..earlier.clone()
    };
    assert_eq!(
        sorted(first.visible_peers.clone()),
        sorted(vec![founder.clone(), pinned.clone()])
    );
    let enroll = |registration: ployz_core::Registered| ployz_core::EnrollRequest {
        role: ployz_core::EnrollAs::Member {
            pin: ployzd_core::machine::test_support::pin_of(&registration),
            registration,
        },
        wireguard_mtu: None,
        pinned: Default::default(),
    };
    assert_eq!(joiner.enroll(enroll(first)).unwrap(), EnrollPlan::Fresh(()));

    let later = published("later", 4).await;
    let mut resent = entry.register(identity).await.unwrap();
    assert!(later.join_approval.is_some());
    assert_eq!(
        sorted(resent.visible_peers.clone()),
        sorted(vec![founder.clone(), pinned, later.clone()])
    );
    let forged = ployz_core::Machine {
        id: MachineId::random(),
        public_key: WireGuardPublicKey([9; 32]),
        subnet: "10.210.9.0/24".parse().unwrap(),
        ..later.clone()
    };
    resent.visible_peers.extend([gone.clone(), forged.clone()]);
    assert!(matches!(
        joiner.enroll(enroll(resent.clone())).unwrap(),
        EnrollPlan::Replay(_)
    ));
    assert!(joiner.learn_peers(resent.visible_peers).unwrap());
    let ids = |peers: Vec<ployz_core::Machine>| {
        sorted(peers)
            .into_iter()
            .map(|peer| peer.id)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        ids(joiner.record().bootstrap()),
        ids(vec![founder, earlier, later])
    );
    assert!(!joiner.record().accepts_machine(&gone));
    assert!(!joiner.record().accepts_machine(&forged));

    server.abort();
    drop(entry);
    let _ = std::fs::remove_dir_all(data_dir);
}

/// A forgotten Server never comes back under its old ID: a rerun of its add while it was
/// still joining, a plain add once it had joined, and a replayed Register are all refused,
/// and the Entry keeps the removal across restarts.
#[tokio::test]
async fn a_register_of_a_forgotten_server_is_refused_whether_it_had_joined_or_not() {
    let (local, replicated, data_dir, server) = sqlite_entry("ployzd-register-forgotten").await;

    let joining = request("joining", WireGuardPublicKey([33; 32]));
    let mut joined = request("joined", WireGuardPublicKey([31; 32]));
    joined.assigned_subnet = Some("10.210.2.0/24".parse().unwrap());
    for (rerun, joins) in [(&joining, false), (&joined, true)] {
        let mut row = register_published(&local, rerun)
            .await
            .unwrap()
            .assigned_machine;
        if joins {
            row.runtime.management_identity =
                Some(ployzd_core::management::ManagementSecret::generate().public_key());
            replicated.publish_local_machine(&row).await.unwrap();
        }
        replicated.forget_machine(&row.id).await.unwrap();

        assert!(matches!(
            register_published(&local, rerun).await,
            Err(LocalMachineError::MemberRemoved(id)) if id == row.id
        ));
        assert_eq!(replicated.machine(row.id.as_str()).await.unwrap(), None);
        assert!(local.record().removes_member(row.id, None));
    }

    let mut fresh = request("back", WireGuardPublicKey([32; 32]));
    fresh.assigned_subnet = Some("10.210.3.0/24".parse().unwrap());
    let listed = register_published(&local, &fresh)
        .await
        .unwrap()
        .assigned_machine;
    assert_eq!(
        replicated.machine(listed.id.as_str()).await.unwrap(),
        Some(listed)
    );
    server.abort();
    drop(local);
    let _ = std::fs::remove_dir_all(data_dir);
}

/// A Member is removed here only on evidence that its row was deleted. One merely missing
/// from the store, as on a joiner before catch-up, stays trusted. Once removed, its row
/// coming back is neither accepted nor pinned again.
#[tokio::test]
async fn a_member_is_removed_by_its_deleted_row_and_never_by_its_absence() {
    let (local, store, data_dir, server) = sqlite_entry("ployzd-removed-evidence").await;
    let replicated = local.replicated().unwrap().clone();
    let founder = local.record().machine().unwrap().clone();
    let peer = |hex: char, octet: u8| {
        let mut peer = founder.clone();
        peer.id = MachineId::parse(hex.to_string().repeat(32)).unwrap();
        peer.name = ployz_core::MachineName::parse(format!("peer-{hex}")).unwrap();
        peer.subnet = format!("10.210.{octet}.0/24").parse().unwrap();
        peer.public_key = WireGuardPublicKey([octet; 32]);
        peer
    };
    let (listed, unarrived) = (peer('b', 2), peer('c', 3));
    store.publish_local_machine(&listed).await.unwrap();
    let members = vec![(&founder).into(), (&listed).into(), (&unarrived).into()];
    local
        .owner()
        .mutate(move |record| record.trust_members(members).unwrap())
        .await
        .unwrap();

    replicated.machines().await.unwrap();
    assert!(!local.record().removes_member(unarrived.id, None));
    assert!(local.record().pins_machine(&unarrived));

    store.forget_machine(&listed.id).await.unwrap();
    replicated.machines().await.unwrap();
    assert!(
        local
            .record()
            .removes_member(listed.id, Some(listed.public_key))
    );
    assert!(!local.record().pins_machine(&listed));

    store.publish_local_machine(&listed).await.unwrap();
    let observed = replicated.machines().await.unwrap().observations;
    assert!(observed.iter().all(|machine| machine.id != listed.id));
    assert!(!local.record().pins_machine(&listed));
    assert!(!local.record().removes_member(unarrived.id, None));
    server.abort();
    drop(local);
    let _ = std::fs::remove_dir_all(data_dir);
}

#[tokio::test]
async fn a_member_read_alone_is_refused_by_a_deletion_that_shares_its_key() {
    use ployzd_core::corrosion::fake_cluster::{corrosion_db, held_identity_store};

    let (store, hold, server) = held_identity_store(corrosion_db()).await;
    store
        .publish_cluster_network("10.210.0.0/16".parse().unwrap())
        .await
        .unwrap();
    let (data_dir, owner, founder) = open_store("ployzd-member-alias");
    store.publish_local_machine(&founder).await.unwrap();
    let local = LocalMachine::new(owner).with_cluster(Some((
        store.clone(),
        AdminClient::new("/no/such/ployz-admin.sock"),
    )));
    let replicated = local.replicated().unwrap().clone();
    let peer = |hex: char, octet: u8, key: u8| {
        let mut peer = founder.clone();
        peer.id = MachineId::parse(hex.to_string().repeat(32)).unwrap();
        peer.name = ployz_core::MachineName::parse(format!("peer-{hex}")).unwrap();
        peer.subnet = format!("10.210.{octet}.0/24").parse().unwrap();
        peer.public_key = WireGuardPublicKey([key; 32]);
        peer
    };
    let (rekeyed, alias, other) = (peer('b', 2, 9), peer('c', 3, 9), peer('d', 4, 4));
    for machine in [&rekeyed, &alias, &other] {
        store.publish_local_machine(machine).await.unwrap();
    }
    let members = vec![(&rekeyed).into(), (&alias).into(), (&other).into()];
    local
        .owner()
        .mutate(move |record| record.trust_members(members).unwrap())
        .await
        .unwrap();

    assert_eq!(
        replicated.peer(&alias.id).await.unwrap(),
        Some(alias.clone())
    );
    assert_eq!(
        local.machine_at(&other.management_address()).await.unwrap(),
        Some(other.id)
    );
    assert!(
        local
            .machine_at(&alias.management_address())
            .await
            .unwrap()
            .is_some()
    );

    let gate = hold.hold("SELECT info FROM machines WHERE id = ?", 1);
    let read = tokio::spawn({
        let replicated = replicated.clone();
        let id = alias.id;
        async move { replicated.peer(&id).await }
    });
    gate.wait().await;
    store.forget_machine(&rekeyed.id).await.unwrap();
    gate.wait().await;
    assert_eq!(read.await.unwrap().unwrap(), None);
    assert!(
        local
            .record()
            .removes_member(alias.id, Some(alias.public_key))
    );
    assert_eq!(replicated.peer(&alias.id).await.unwrap(), None);
    assert_eq!(
        local.machine_at(&alias.management_address()).await.unwrap(),
        None
    );
    assert_eq!(
        local.machine_at(&other.management_address()).await.unwrap(),
        Some(other.id)
    );

    let gate = hold.hold(
        "SELECT id FROM machines__crsql_pks WHERE id IN (?, ?) \
         AND NOT EXISTS (SELECT 1 FROM machines WHERE machines.id = machines__crsql_pks.id)",
        1,
    );
    let sending = tokio::spawn({
        let local = local.clone();
        let address = other.management_address();
        async move { local.machine_at(&address).await }
    });
    gate.wait().await;
    local
        .forget(ployz_core::ForgetRequest {
            machine_id: other.id,
            approval: None,
        })
        .await
        .unwrap();
    gate.wait().await;
    assert_eq!(sending.await.unwrap().unwrap(), None);
    server.abort();
    drop(local);
    let _ = std::fs::remove_dir_all(data_dir);
}

/// An Entry over the SQLite schema Corrosion runs, so Register's SQL guards apply.
async fn sqlite_entry(
    prefix: &str,
) -> (
    LocalMachine,
    ReplicatedStore,
    std::path::PathBuf,
    tokio::task::JoinHandle<()>,
) {
    use ployzd_core::corrosion::fake_cluster::{corrosion_db, identity_store};

    let (replicated, server) = identity_store(corrosion_db()).await;
    replicated
        .publish_cluster_network("10.210.0.0/16".parse().unwrap())
        .await
        .unwrap();
    let (data_dir, store, founder) = open_store(prefix);
    replicated.publish_local_machine(&founder).await.unwrap();
    let local = LocalMachine::new(store).with_cluster(Some((
        replicated.clone(),
        AdminClient::new("/no/such/ployz-admin.sock"),
    )));
    (local, replicated, data_dir, server)
}

/// A Register that reaches an Entry after its Server joined, from Cloud on a stale
/// snapshot or a rerun of `ployz server add`, leaves the row that Server published.
#[tokio::test]
async fn register_keeps_a_row_its_machine_already_published() {
    let (local, replicated, data_dir, server) = sqlite_entry("ployzd-register-joined").await;

    let identity = request("joiner", WireGuardPublicKey([41; 32]));
    let assigned = register_published(&local, &identity)
        .await
        .unwrap()
        .assigned_machine;
    assert_eq!(
        replicated.machine(assigned.id.as_str()).await.unwrap(),
        Some(assigned.clone())
    );

    let mut joined = assigned;
    joined.runtime.daemon_version = "0.3.0".into();
    joined.runtime.management_identity =
        Some(ployzd_core::management::ManagementSecret::generate().public_key());
    replicated.publish_local_machine(&joined).await.unwrap();
    register_published(&local, &identity).await.unwrap();
    assert_eq!(
        replicated.machine(joined.id.as_str()).await.unwrap(),
        Some(joined.clone())
    );

    joined.runtime.building = Some(!joined.runtime.is_building());
    replicated.publish_local_machine(&joined).await.unwrap();
    assert_eq!(
        replicated.machine(joined.id.as_str()).await.unwrap(),
        Some(joined)
    );
    server.abort();
    drop(local);
    let _ = std::fs::remove_dir_all(data_dir);
}

/// A daemon without the `self_published` mark wrote rows that don't show who wrote
/// them: its own publish, and a Register an older Entry stored with the identity the
/// request named. A Register replaces such a row even under the same key, so the row
/// names no identity.
#[tokio::test]
async fn register_replaces_a_row_without_the_mark() {
    use ployzd_core::corrosion::fake_cluster::store_as_an_older_daemon;

    let (local, replicated, data_dir, server) = sqlite_entry("ployzd-register-unmarked").await;

    let identity = request("joiner", WireGuardPublicKey([41; 32]));
    let mut older = register_published(&local, &identity)
        .await
        .unwrap()
        .assigned_machine;
    older.runtime.daemon_version = "0.3.16".into();
    older.runtime.management_identity =
        Some(ployzd_core::management::ManagementSecret::generate().public_key());
    store_as_an_older_daemon(&replicated, &older).await;

    let assigned = register_published(&local, &identity)
        .await
        .unwrap()
        .assigned_machine;
    assert_eq!(
        replicated.machine(assigned.id.as_str()).await.unwrap(),
        Some(assigned)
    );
    server.abort();
    drop(local);
    let _ = std::fs::remove_dir_all(data_dir);
}

#[tokio::test]
async fn register_requires_a_valid_assignment_and_preserves_the_row_on_refusal() {
    let (data_dir, store, founder) = open_store("ployzd-register-publication");
    let (replicated, server) = fake_cluster::store().await;
    replicated.publish_local_machine(&founder).await.unwrap();
    let service = machine_service(store, replicated.clone(), None);
    let mut identity = request("peer", WireGuardPublicKey([1; 32]));
    identity.assigned_subnet = None;
    assert_eq!(
        rpc_register(&service, identity.clone())
            .await
            .unwrap_err()
            .code,
        RpcErrorCode::InvalidArgument
    );
    assert_eq!(
        replicated.machines().await.unwrap().observations,
        vec![founder]
    );
    identity.assigned_subnet = Some("10.210.1.0/24".parse().unwrap());
    let first = register_published(&service.local(), &identity)
        .await
        .unwrap();
    for change in 0..2 {
        let mut invalid = identity.clone();
        match change {
            0 => invalid.advertised_endpoints.clear(),
            _ => invalid.assigned_subnet = Some("10.211.1.0/24".parse().unwrap()),
        }
        assert!(rpc_register(&service, invalid).await.is_err());
        assert_eq!(
            replicated
                .machine(identity.machine_id.as_str())
                .await
                .unwrap(),
            Some(first.assigned_machine.clone())
        );
    }
    server.abort();
    drop(service);
    let _ = std::fs::remove_dir_all(data_dir);
}

/// A Volume step holds a joiner's switch when its admitting Machine's restrictions arrive.
/// The joiner takes them only once the step ends, as every change to the keys it trusts
/// waits, so no step a removed key asked for still runs once they are in.
#[tokio::test(flavor = "multi_thread")]
async fn a_join_confirmation_waits_out_a_volume_step() {
    let (replicated, server) = fake_cluster::store().await;
    let cluster = || {
        Some((
            replicated.clone(),
            AdminClient::new("/no/such/ployz-admin.sock"),
        ))
    };
    let (entry_dir, entry_store, founder) = open_store("ployzd-confirm-waits");
    replicated.publish_local_machine(&founder).await.unwrap();
    let entry = LocalMachine::new(entry_store).with_cluster(cluster());
    let target_dir = std::env::temp_dir().join(format!(
        "ployzd-confirm-waits-target-{}",
        MachineId::random()
    ));
    let target_store = RecordOwner::spawn(LocalMachineStore::open(&target_dir).unwrap()).unwrap();
    let mut identity = request(
        "joiner",
        target_store.record().wireguard_private_key.public_key(),
    );
    identity.machine_id = target_store.record().id();
    let target = LocalMachine::new(target_store)
        .with_cluster(cluster())
        .with_empty_storage()
        .await;
    let registered = register_published(&entry, &identity).await.unwrap();
    let restrictions = registered.restrictions.clone().unwrap();
    target
        .enroll(ployz_core::EnrollRequest {
            role: ployz_core::EnrollAs::Member {
                pin: ployzd_core::machine::test_support::pin_of(&registered),
                registration: registered,
            },
            wireguard_mtu: None,
            pinned: Default::default(),
        })
        .await
        .unwrap();

    let mut asked = target.switch_asked();
    let step = target.lock_switch().await.unwrap();
    let before = *asked.borrow();
    let mut confirming = tokio::spawn({
        let target = target.clone();
        async move {
            target
                .confirm_join(ployz_core::ConfirmJoinRequest { restrictions })
                .await
        }
    });
    let early = tokio::select! {
        confirmed = &mut confirming => Some(confirmed.unwrap()),
        queued = asked.wait_for(|asked| *asked > before) => {
            queued.unwrap();
            None
        }
    };
    assert!(
        early.is_none(),
        "the joiner took its restrictions while a Volume step held the switch: {early:?}"
    );
    drop(step);
    confirming.await.unwrap().unwrap();
    server.abort();
    drop((entry, target));
    let _ = std::fs::remove_dir_all(entry_dir);
    let _ = std::fs::remove_dir_all(target_dir);
}

#[tokio::test]
async fn replayed_enroll_republishes_runtime_over_a_register_row() {
    let (replicated, server) = fake_cluster::store_with_subscriptions().await;
    let cluster = || {
        Some((
            replicated.clone(),
            AdminClient::new("/no/such/ployz-admin.sock"),
        ))
    };
    let (entry_dir, entry_store, founder) = open_store("ployzd-register-republish");
    replicated.publish_local_machine(&founder).await.unwrap();
    let entry = LocalMachine::new(entry_store.clone()).with_cluster(cluster());

    let target_dir = std::env::temp_dir().join(format!(
        "ployzd-register-republish-target-{}",
        MachineId::random()
    ));
    let target_store = RecordOwner::spawn(LocalMachineStore::open(&target_dir).unwrap()).unwrap();
    let mut identity = request(
        "joiner",
        target_store.record().wireguard_private_key.public_key(),
    );
    identity.machine_id = target_store.record().id();
    let target = LocalMachine::new(target_store.clone())
        .with_cluster(cluster())
        .with_empty_storage()
        .await;
    let enroll = |registration| ployz_core::EnrollRequest {
        role: ployz_core::EnrollAs::Member {
            pin: ployzd_core::machine::test_support::pin_of(&registration),
            registration,
        },
        wireguard_mtu: None,
        pinned: Default::default(),
    };
    let registered = register_published(&entry, &identity).await.unwrap();
    let restrictions = registered.restrictions.clone().unwrap();
    target.enroll(enroll(registered)).await.unwrap();
    target
        .confirm_join(ployz_core::ConfirmJoinRequest { restrictions })
        .await
        .unwrap();
    let shutdown = tokio_util::sync::CancellationToken::new();
    let view = MachineView::start(replicated.clone(), shutdown.clone());
    let publisher = tokio::spawn(run_machine_publisher(
        Some((replicated.clone(), view.clone())),
        target_store,
        ployzd_core::corrosion::LiveRuntime::unobserved(),
        shutdown.clone(),
    ));
    // The founder publishes the Cluster network; a Machines view change for
    // another Machine's row must not make it write again.
    let entry_publisher = tokio::spawn(run_machine_publisher(
        Some((replicated.clone(), view.clone())),
        entry_store,
        ployzd_core::corrosion::LiveRuntime::unobserved(),
        shutdown.clone(),
    ));
    let network: ipnet::Ipv4Net = "10.210.0.0/16".parse().unwrap();
    let marker: ipnet::Ipv4Net = "10.0.0.0/8".parse().unwrap();
    replicated.publish_cluster_network(marker).await.unwrap();
    eventually(|| async { replicated.cluster_network().await.unwrap() == Some(network) })
        .await
        .expect("the founder publishes the Cluster network");
    let served = ployz_core::served_capabilities();
    assert!(!served.is_empty());
    let capabilities = || async {
        replicated
            .machine(identity.machine_id.as_str())
            .await
            .unwrap()
            .map(|machine| machine.runtime.capabilities)
    };
    let republished = || eventually(|| async { capabilities().await.as_ref() == Some(&served) });
    republished()
        .await
        .expect("the joined Machine publishes itself");
    let published = replicated
        .machine(identity.machine_id.as_str())
        .await
        .unwrap()
        .unwrap();
    assert!(
        !published.runtime.daemon_version.is_empty(),
        "a self-published row names its daemon version; an empty one reads as Unarrived"
    );
    // Settle the way a live cluster has: the Machines view holds the served row.
    let mut settled = view.watch();
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        settled.wait_for(|snapshot| {
            snapshot.as_ref().is_some_and(|snapshot| {
                snapshot.observations.iter().any(|machine| {
                    machine.id == identity.machine_id && machine.runtime.capabilities == served
                })
            })
        }),
    )
    .await
    .expect("the Machines view sees the served row")
    .unwrap();
    assert_eq!(target.record().phase(), LocalMachinePhase::Participating);
    assert!(
        entry.record().pins_machine(&published),
        "the entry trusts the joined Machine from the confirmation it answered"
    );
    replicated.publish_cluster_network(marker).await.unwrap();

    // `ployz server add` registers through the entry with an empty runtime,
    // then resends Enroll to a Machine that already participates.
    let registration = register_published(&entry, &identity).await.unwrap();
    assert!(
        registration
            .assigned_machine
            .runtime
            .capabilities
            .is_empty()
    );
    let replayed = target.enroll(enroll(registration)).await.unwrap();
    assert!(matches!(replayed, ployz_core::Enrolled::Enrolled { .. }));
    assert!(
        republished().await.is_ok(),
        "the row kept the Register runtime: {:?}",
        capabilities().await
    );
    // The founder saw the Register and restore as Machines view changes too.
    // real-wait: gives the founder's publisher time to react over the fake Cluster's
    // HTTP API; a rewrite that must not happen has no event to await.
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert_eq!(
        replicated.cluster_network().await.unwrap(),
        Some(marker),
        "a Machines view change rewrote the Cluster network"
    );

    shutdown.cancel();
    publisher.await.unwrap().unwrap();
    entry_publisher.await.unwrap().unwrap();
    server.abort();
    drop(entry);
    drop(target);
    let _ = std::fs::remove_dir_all(entry_dir);
    let _ = std::fs::remove_dir_all(target_dir);
}

async fn eventually<F, Fut>(mut done: F) -> Result<(), tokio::time::error::Elapsed>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !done().await {
            // real-wait: polls the fake Cluster store over its HTTP API, which signals no
            // row write.
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
    .await
}

struct Joiner {
    dir: std::path::PathBuf,
    machine: LocalMachine,
    identity: RegisterRequest,
}

async fn sealing_entry(prefix: &str) -> (LocalMachine, std::path::PathBuf, Joiner) {
    let (replicated, _server) = fake_cluster::store().await;
    let cluster = || {
        Some((
            replicated.clone(),
            AdminClient::new("/no/such/ployz-admin.sock"),
        ))
    };
    let (entry_dir, entry_store, founder) = open_store(prefix);
    replicated.publish_local_machine(&founder).await.unwrap();
    let entry = LocalMachine::new(entry_store).with_cluster(cluster());
    let dir = std::env::temp_dir().join(format!("{prefix}-joiner-{}", MachineId::random()));
    let store = RecordOwner::spawn(LocalMachineStore::open(&dir).unwrap()).unwrap();
    let mut identity = request("joiner", store.record().wireguard_private_key.public_key());
    identity.machine_id = store.record().id();
    let machine = LocalMachine::new(store)
        .with_cluster(cluster())
        .with_empty_storage()
        .await;
    (
        entry,
        entry_dir,
        Joiner {
            dir,
            machine,
            identity,
        },
    )
}

fn member(registration: ployz_core::Registered) -> ployz_core::EnrollRequest {
    ployz_core::EnrollRequest {
        role: ployz_core::EnrollAs::Member {
            pin: ployzd_core::machine::test_support::pin_of(&registration),
            registration,
        },
        wireguard_mtu: None,
        pinned: Default::default(),
    }
}

async fn sealing(machine: &LocalMachine) -> Option<ployz_core::Sealing> {
    machine
        .inspect(ployz_core::InspectRequest {
            advertised_endpoints: vec![ployz_core::AdvertisedEndpoint(
                "192.0.2.9:51820".parse().unwrap(),
            )],
            token: None,
            include_rtts: false,
            include_storage: false,
            telemetry: ployz_core::InspectTelemetry::None,
        })
        .await
        .unwrap()
        .sealing
}

#[tokio::test]
async fn enroll_hands_the_joiner_the_founders_sealing_key() {
    let (entry, entry_dir, joiner) = sealing_entry("ployzd-enroll-sealing").await;
    let founders = SealingKey::load(&entry_dir)
        .unwrap()
        .expect("the founder holds a key");

    let registration = register_approved(&entry, &joiner.identity).await.unwrap();
    joiner.machine.enroll(member(registration)).await.unwrap();

    assert_eq!(
        SealingKey::load(&joiner.dir).unwrap(),
        Some(founders.clone())
    );
    assert_eq!(
        sealing(&joiner.machine).await,
        Some(ployz_core::Sealing::Held {
            public_key: founders.public_key()
        })
    );
    assert_eq!(sealing(&entry).await, sealing(&joiner.machine).await);
}

#[tokio::test]
async fn enroll_refuses_a_sealing_key_sealed_to_another_machine() {
    let (entry, _entry_dir, joiner) = sealing_entry("ployzd-enroll-wrong-recipient").await;

    let mut registration = register_approved(&entry, &joiner.identity).await.unwrap();
    registration.sealing_key = Some(
        SealingKey::generate()
            .seal_to(&ployzd_core::network::WireGuardPrivateKey::generate().public_key())
            .unwrap(),
    );
    assert!(joiner.machine.enroll(member(registration)).await.is_err());

    assert_eq!(SealingKey::load(&joiner.dir).unwrap(), None);
    assert_eq!(
        joiner.machine.record().phase(),
        LocalMachinePhase::Uninitialized
    );
}

#[tokio::test]
async fn a_corrupt_sealing_key_reads_as_needs_access_and_admits_no_joiner() {
    let (entry, entry_dir, joiner) = sealing_entry("ployzd-register-corrupt-key").await;
    std::fs::write(entry_dir.join("sealing.key"), b"not a key").unwrap();

    assert!(register_approved(&entry, &joiner.identity).await.is_err());

    assert_eq!(
        sealing(&entry).await,
        Some(ployz_core::Sealing::NeedsAccess)
    );
    assert_eq!(
        joiner.machine.record().phase(),
        LocalMachinePhase::Uninitialized
    );
}

#[tokio::test]
async fn register_refuses_a_low_order_wireguard_key_instead_of_sealing_to_it() {
    let (entry, _entry_dir, mut joiner) = sealing_entry("ployzd-register-low-order").await;
    joiner.identity.public_key = WireGuardPublicKey([0; 32]);

    let error = register_approved(&entry, &joiner.identity)
        .await
        .unwrap_err();

    assert!(matches!(error, LocalMachineError::Seal(_)), "{error:?}");
}

#[test]
fn enroll_refuses_a_second_founding_and_keeps_the_sealing_key() {
    let data_dir =
        std::env::temp_dir().join(format!("ployzd-enroll-refound-{}", MachineId::random()));
    let mut store = LocalMachineStore::open(&data_dir).unwrap();
    let found = |name: &str| ployz_core::EnrollRequest {
        role: ployz_core::EnrollAs::Founder {
            initial_policy: Default::default(),
            name: ployz_core::MachineName::parse(name).unwrap(),
            cluster_network: "10.210.0.0/16".parse().unwrap(),
            public_ip: None,
            advertised_endpoints: vec![ployz_core::AdvertisedEndpoint(
                "192.0.2.1:51820".parse().unwrap(),
            )],
            grant: None,
        },
        wireguard_mtu: None,
        pinned: Default::default(),
    };
    assert_eq!(store.enroll(found("edge")).unwrap(), EnrollPlan::Fresh(()));
    let founded = SealingKey::load(&data_dir)
        .unwrap()
        .expect("the founder holds a key");

    for name in ["edge", "other"] {
        let plan = store.enroll(found(name)).unwrap();
        assert_ne!(plan, EnrollPlan::Fresh(()), "{name}");
        assert_eq!(SealingKey::load(&data_dir).unwrap(), Some(founded.clone()));
    }
}
