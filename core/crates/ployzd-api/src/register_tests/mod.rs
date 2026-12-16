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

#[tokio::test]
async fn register_requires_an_available_directory_even_with_a_published_profile() {
    let (data_dir, store, founder) = founded_store("ployzd-no-directory");
    let (replicated, server) = fake_cluster::store().await;
    replicated.publish_local_machine(&founder).await.unwrap();
    let owner = RecordOwner::spawn(store).unwrap();
    let service = machine_service(owner.clone(), replicated, None);
    let identity = request("joiner", WireGuardPublicKey([1; 32]));
    let refused = rpc_register(&service, identity.clone()).await.unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::Unavailable, "{refused:?}");
    assert!(owner.record().assignments().is_empty());
    let _waypost = ployzd_core::machine::waypost::serve_test_directory(&owner);
    register_published(&service.local(), &identity)
        .await
        .unwrap();
    server.abort();
    drop(service);
    let _ = std::fs::remove_dir_all(data_dir);
}

#[tokio::test]
async fn register_rpc_exact_replay_returns_the_original_joinable_assignment() {
    let (data_dir, store, founder) = open_entry("ployzd-register-replay");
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
    identity.waypost_key = target_store.record().waypost_key();

    let first = register_published(&service.local(), &identity)
        .await
        .unwrap();
    let replay = rpc_register(&service, identity).await.unwrap();

    assert_eq!(replay.assigned_machine.id, first.assigned_machine.id);
    assert_eq!(
        replay.assigned_machine.subnet,
        first.assigned_machine.subnet
    );
    assert!(
        service
            .local()
            .record()
            .accepts_machine(&first.assigned_machine)
    );
    assert!(
        replicated
            .raw_profile(first.assigned_machine.id.as_str())
            .await
            .unwrap()
            .is_none()
    );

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
    identity.waypost_key = joiner_store.record().waypost_key();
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
    identity.waypost_key = joiner_store.record().waypost_key();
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
    assert!(local.record().accepts_machine(&founder));
    assert!(local.record().accepts_machine(&first.assigned_machine));
    assert!(replicated.raw_profile(id.as_str()).await.unwrap().is_none());
    let replayed = local.register(identity.clone()).await.unwrap();
    assert_eq!(
        ployz_core::Registered {
            restrictions: first.restrictions.clone(),
            ..replayed
        },
        first
    );
    let mut changed = identity.clone();
    changed.waypost_key = waypost_key();
    assert!(matches!(
        local.register(changed).await,
        Err(LocalMachineError::JoinConsumed(_))
    ));
    let mut rekeyed = identity;
    rekeyed.public_key = WireGuardPublicKey([22; 32]);
    assert!(matches!(
        register_published(&local, &rekeyed).await,
        Err(LocalMachineError::JoinConsumed(_))
    ));
    assert!(local.record().accepts_machine(&first.assigned_machine));
    server.abort();
    drop(local);
    let _ = std::fs::remove_dir_all(data_dir);
}

#[tokio::test]
async fn a_resend_keeps_only_the_signed_bootstrap_even_after_later_admissions() {
    let (entry, replicated, founder, data_dir, server) = participating().await;
    let candidate = |name: &str, octet: u8| {
        let mut member = request(name, WireGuardPublicKey([octet; 32]));
        member.assigned_subnet = Some(format!("10.210.{octet}.0/24").parse().unwrap());
        member
    };
    let published = |name: &'static str, octet: u8| {
        let entry = &entry;
        let request = candidate(name, octet);
        async move {
            register_published(entry, &request)
                .await
                .unwrap()
                .assigned_machine
        }
    };
    let earlier = published("earlier", 2).await;
    let gone = published("gone", 5).await;
    forget(&entry, gone.id).await;
    replicated.publish_local_machine(&gone).await.unwrap();
    assert!(
        entry
            .replicated()
            .unwrap()
            .peer(&gone.id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(entry.record().removes_member(gone.id, None));

    let join_dir = tempfile::tempdir().unwrap();
    let mut joiner = LocalMachineStore::open(join_dir.path()).unwrap();
    let mut identity = candidate("joiner", 3);
    identity.public_key = joiner.record().wireguard_private_key.public_key();
    identity.machine_id = joiner.record().id();
    identity.waypost_key = joiner.record().waypost_key();
    let first = register_approved(&entry, &identity).await.unwrap();
    let approval = first.assigned_machine.join_approval.clone().unwrap();
    assert_eq!(joiner.enroll(member(first)).unwrap(), EnrollPlan::Fresh(()));
    let later = published("later", 4).await;
    let resent = entry.register(identity).await.unwrap();
    assert_eq!(resent.assigned_machine.join_approval, Some(approval));
    assert!(matches!(
        joiner.enroll(member(resent)).unwrap(),
        EnrollPlan::Replay(_)
    ));
    let bootstrap = signed_bootstrap(&joiner);
    assert_eq!(bootstrap.len(), 2);
    assert!(bootstrap.contains(&(&founder).into()));
    assert!(bootstrap.contains(&(&earlier).into()));
    assert!(
        !bootstrap
            .iter()
            .any(|peer| peer.id == later.id || peer.id == gone.id)
    );
    assert!(joiner.record().assignments().is_empty());

    server.abort();
    drop(entry);
    let _ = std::fs::remove_dir_all(data_dir);
}

async fn forget(local: &LocalMachine, machine_id: MachineId) {
    assert!(matches!(
        local
            .forget(ployz_core::ForgetRequest {
                machine_id,
                approval: None
            })
            .await
            .unwrap(),
        ployz_core::Forgotten::Forgotten
    ));
}

/// A forgotten Server never comes back under its old ID: a rerun of its add while it was
/// still joining, a plain add once it had joined, and a replayed Register are all refused,
/// and a new Server can join.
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
        forget(&local, row.id).await;

        assert!(matches!(
            register_published(&local, rerun).await,
            Err(LocalMachineError::MemberRemoved(id)) if id == row.id
        ));
        assert_eq!(replicated.raw_profile(row.id.as_str()).await.unwrap(), None);
        assert!(local.record().removes_member(row.id, None));
    }

    let mut fresh = request("back", WireGuardPublicKey([32; 32]));
    fresh.assigned_subnet = joining.assigned_subnet;
    let listed = register_published(&local, &fresh)
        .await
        .unwrap()
        .assigned_machine;
    assert!(local.record().accepts_machine(&listed));
    server.abort();
    drop(local);
    let _ = std::fs::remove_dir_all(data_dir);
}

#[tokio::test]
async fn a_member_is_removed_by_forget_even_if_its_observation_is_already_gone() {
    use ployz_core::authority::{AuthorityRefusal, MismatchField};

    let (local, store, data_dir, server) = sqlite_entry("ployzd-removed-evidence").await;
    let replicated = local.replicated().unwrap().clone();
    let founder = local.record().machine().unwrap().clone();
    let mut listed = request("listed", WireGuardPublicKey([2; 32]));
    listed.assigned_subnet = Some("10.210.2.0/24".parse().unwrap());
    let listed = register_published(&local, &listed)
        .await
        .unwrap()
        .assigned_machine;
    let unarrived = register_published(&local, &request("unarrived", WireGuardPublicKey([3; 32])))
        .await
        .unwrap()
        .assigned_machine;
    store.publish_local_machine(&listed).await.unwrap();
    let before = ployzd_core::corrosion::ViewedMachines::new(replicated.machines().await.unwrap());
    assert!(!local.record().removes_member(unarrived.id, None));
    assert!(local.record().accepts_machine(&unarrived));

    store.remove_machine(&listed.id).await.unwrap();
    assert!(replicated.peer(&listed.id).await.unwrap().is_some());
    assert!(local.record().accepts_machine(&listed));
    assert!(!local.record().removes_member(listed.id, None));

    let mut fresh = request("replacement", WireGuardPublicKey([4; 32]));
    fresh.assigned_subnet = Some(listed.subnet);
    let result = register_published(&local, &fresh)
        .await
        .map(|registered| registered.assigned_machine.subnet);
    assert!(
        matches!(
            result,
            Err(LocalMachineError::JoinRefused(AuthorityRefusal::Mismatch {
                field: MismatchField::UnusedSubnet
            }))
        ),
        "{result:?}"
    );
    assert!(
        !local
            .record()
            .assignments()
            .iter()
            .any(|row| row.id == fresh.machine_id)
    );

    let offline = local.clone().with_cluster(None);
    assert!(matches!(
        offline
            .forget(ployz_core::ForgetRequest {
                machine_id: listed.id,
                approval: None
            })
            .await,
        Err(LocalMachineError::ClusterStoreUnavailable)
    ));
    assert!(
        local
            .record()
            .removes_member(listed.id, Some(listed.public_key))
    );
    assert!(!local.record().accepts_machine(&listed));
    let assigned = register_published(&local, &fresh)
        .await
        .unwrap()
        .assigned_machine;
    assert_eq!(assigned.subnet, listed.subnet);
    assert!(local.record().accepts_machine(&assigned));
    replicated.publish_local_machine(&listed).await.unwrap();
    assert!(
        store
            .raw_profile(listed.id.as_str())
            .await
            .unwrap()
            .is_none()
    );
    store.publish_local_machine(&listed).await.unwrap();
    let stale = local
        .list_machines(
            Some(std::sync::Arc::new(before)),
            ployz_core::ListMachinesRequest::projected(ployz_core::ListedProjection::Allocation),
        )
        .await
        .unwrap();
    let allocation = stale.enrollment.unwrap().machines;
    assert!(allocation.iter().any(|machine| machine.id == founder.id));
    assert!(allocation.iter().all(|machine| machine.id != listed.id));
    assert!(allocation.iter().any(|machine| machine.id == assigned.id));
    assert!(allocation.iter().any(|machine| machine.id == unarrived.id));
    let observed = replicated.machines().await.unwrap().observations;
    assert!(observed.iter().all(|machine| machine.id != listed.id));
    assert!(
        store
            .raw_profile(listed.id.as_str())
            .await
            .unwrap()
            .is_some()
    );
    forget(&local, listed.id).await;
    assert!(
        store
            .raw_profile(listed.id.as_str())
            .await
            .unwrap()
            .is_none()
    );
    assert!(!local.record().accepts_machine(&listed));
    assert!(!local.record().removes_member(unarrived.id, None));
    server.abort();
    drop(local);
    let _ = std::fs::remove_dir_all(data_dir);
}

#[tokio::test]
async fn forget_withdraws_an_in_flight_read_and_denies_the_wireguard_key_of_a_sql_alias() {
    use ployzd_core::corrosion::fake_cluster::{corrosion_db, held_identity_store};

    let (store, hold, server) = held_identity_store(corrosion_db()).await;
    let (data_dir, owner, founder) = open_entry("ployzd-member-alias");
    store.publish_local_machine(&founder).await.unwrap();
    let local = LocalMachine::new(owner).with_cluster(Some((
        store.clone(),
        AdminClient::new("/no/such/ployz-admin.sock"),
    )));
    let replicated = local.replicated().unwrap().clone();
    let admitted = register_published(&local, &request("admitted", WireGuardPublicKey([9; 32])))
        .await
        .unwrap()
        .assigned_machine;
    let alias = ployz_core::Machine {
        id: MachineId::random(),
        subnet: "10.210.3.0/24".parse().unwrap(),
        waypost_key: waypost_key(),
        ..admitted.clone()
    };
    let mut other = request("other", WireGuardPublicKey([4; 32]));
    other.assigned_subnet = Some("10.210.4.0/24".parse().unwrap());
    let other = register_published(&local, &other)
        .await
        .unwrap()
        .assigned_machine;
    store.publish_local_machine(&admitted).await.unwrap();
    store.publish_local_machine(&alias).await.unwrap();
    assert!(replicated.peer(&alias.id).await.unwrap().is_none());
    assert_eq!(
        local.machine_at(&alias.management_address()),
        Some(admitted.id)
    );
    assert_eq!(
        local.machine_at(&admitted.management_address()),
        Some(admitted.id)
    );
    assert_eq!(
        local.machine_at(&other.management_address()),
        Some(other.id)
    );
    assert!(replicated.peer(&admitted.id).await.unwrap().is_some());

    let gate = hold.hold("SELECT info FROM machines WHERE id = ?", 1);
    let read = tokio::spawn({
        let replicated = replicated.clone();
        let id = admitted.id;
        async move { replicated.peer(&id).await }
    });
    gate.wait().await;
    forget(&local, admitted.id).await;
    gate.wait().await;
    assert_eq!(read.await.unwrap().unwrap(), None);
    assert!(
        local
            .record()
            .removes_member(alias.id, Some(alias.public_key))
    );
    assert_eq!(replicated.peer(&alias.id).await.unwrap(), None);
    assert_eq!(local.machine_at(&admitted.management_address()), None);
    assert_eq!(local.machine_at(&alias.management_address()), None);
    assert_eq!(
        local.machine_at(&other.management_address()),
        Some(other.id)
    );
    forget(&local, other.id).await;
    assert_eq!(local.machine_at(&other.management_address()), None);
    server.abort();
    drop(local);
    let _ = std::fs::remove_dir_all(data_dir);
}

/// An Entry over the SQLite schema Corrosion runs.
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
    let (data_dir, store, founder) = open_entry(prefix);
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
    assert!(local.record().accepts_machine(&assigned));
    assert!(
        replicated
            .raw_profile(assigned.id.as_str())
            .await
            .unwrap()
            .is_none()
    );

    let mut joined = assigned.without_join_approval();
    joined.runtime.daemon_version = "0.3.0".into();
    joined.runtime.management_identity =
        Some(ployzd_core::management::ManagementSecret::generate().public_key());
    replicated.publish_local_machine(&joined).await.unwrap();
    register_published(&local, &identity).await.unwrap();
    assert_eq!(
        replicated.raw_profile(joined.id.as_str()).await.unwrap(),
        Some(joined.clone())
    );

    joined.runtime.building = Some(!joined.runtime.is_building());
    replicated.publish_local_machine(&joined).await.unwrap();
    assert_eq!(
        replicated.raw_profile(joined.id.as_str()).await.unwrap(),
        Some(joined)
    );
    server.abort();
    drop(local);
    let _ = std::fs::remove_dir_all(data_dir);
}

#[tokio::test]
async fn stale_register_never_adopts_an_old_profile_with_a_different_binding() {
    let (local, raw, data_dir, server) = sqlite_entry("ployzd-register-old-profile").await;
    let identity = request("joiner", WireGuardPublicKey([41; 32]));
    let assigned = register_published(&local, &identity)
        .await
        .unwrap()
        .assigned_machine;
    let mut old = assigned.without_join_approval();
    old.waypost_key = waypost_key();
    old.runtime.daemon_version = "old".into();
    raw.publish_local_machine(&old).await.unwrap();
    let replay = register_published(&local, &identity).await.unwrap();
    assert_eq!(replay.assigned_machine, assigned);
    assert_eq!(raw.raw_profile(old.id.as_str()).await.unwrap(), Some(old));
    let projected = local
        .replicated()
        .unwrap()
        .peer(&assigned.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(projected.waypost_key, assigned.waypost_key);
    assert!(projected.runtime.daemon_version.is_empty());
    server.abort();
    drop(local);
    let _ = std::fs::remove_dir_all(data_dir);
}

#[tokio::test]
async fn register_requires_a_valid_assignment_and_preserves_it_on_refusal() {
    let (data_dir, store, founder) = open_entry("ployzd-register-publication");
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
        replicated.raw_profiles().await.unwrap().observations,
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
        assert!(
            service
                .local()
                .record()
                .accepts_machine(&first.assigned_machine)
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
    let (entry_dir, entry_store, founder) = open_entry("ployzd-confirm-waits");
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
    identity.waypost_key = target_store.record().waypost_key();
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
async fn replayed_enroll_preserves_the_joiners_published_runtime() {
    let (replicated, server) = fake_cluster::store_with_subscriptions().await;
    let cluster = || {
        Some((
            replicated.clone(),
            AdminClient::new("/no/such/ployz-admin.sock"),
        ))
    };
    let (entry_dir, entry_store, founder) = open_entry("ployzd-register-republish");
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
    identity.waypost_key = target_store.record().waypost_key();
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
    let pin = (&founder).into();
    target_store
        .mutate(move |store| store.trust_members(vec![pin]))
        .await
        .unwrap()
        .unwrap();
    let shutdown = tokio_util::sync::CancellationToken::new();
    let view = MachineView::start(target.replicated().unwrap().clone(), shutdown.clone());
    let publisher = tokio::spawn(run_machine_publisher(
        Some((replicated.clone(), view.clone())),
        target_store,
        ployzd_core::corrosion::LiveRuntime::unobserved(),
        shutdown.clone(),
    ));
    let served = ployz_core::served_capabilities();
    assert!(!served.is_empty());
    let capabilities = || async {
        replicated
            .raw_profile(identity.machine_id.as_str())
            .await
            .unwrap()
            .map(|machine| machine.runtime.capabilities)
    };
    let republished = || eventually(|| async { capabilities().await.as_ref() == Some(&served) });
    republished()
        .await
        .expect("the joined Machine publishes itself");
    let published = replicated
        .raw_profile(identity.machine_id.as_str())
        .await
        .unwrap()
        .unwrap();
    assert!(
        !published.runtime.daemon_version.is_empty(),
        "a self-published row names its daemon version"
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
        entry.record().accepts_machine(&published),
        "the entry trusts the joined Machine from the confirmation it answered"
    );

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
    shutdown.cancel();
    publisher.await.unwrap().unwrap();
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
    let (entry_dir, entry_store, founder) = open_entry(prefix);
    replicated.publish_local_machine(&founder).await.unwrap();
    let entry = LocalMachine::new(entry_store).with_cluster(cluster());
    let dir = std::env::temp_dir().join(format!("{prefix}-joiner-{}", MachineId::random()));
    let store = RecordOwner::spawn(LocalMachineStore::open(&dir).unwrap()).unwrap();
    let mut identity = request("joiner", store.record().wireguard_private_key.public_key());
    identity.machine_id = store.record().id();
    identity.waypost_key = store.record().waypost_key();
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

    assert!(
        matches!(
            error,
            LocalMachineError::JoinRefused(ployz_core::authority::AuthorityRefusal::Mismatch {
                field: ployz_core::authority::MismatchField::MachineAllocation,
            })
        ),
        "{error:?}"
    );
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
