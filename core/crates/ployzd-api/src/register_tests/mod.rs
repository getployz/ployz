use ployz_core::{LocalMachinePhase, MachineId, RegisterRequest, RpcErrorCode, WireGuardPublicKey};

use ployzd_core::machine::{
    EnrollPlan, LocalMachine, LocalMachineError, LocalMachineStore, RecordOwner,
};
use ployzd_core::owners::ViewedMachines;
use ployzd_core::sealing_key::SealingKey;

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
async fn register_refuses_a_mixed_protocol_before_drafting_or_consuming_a_join() {
    use ployz_core::{MachineRpc, op};
    let (data_dir, owner, founder) = open_store("ployzd-register-protocol");
    let service = machine_service(owner);
    let identity = request("joiner", WireGuardPublicKey([1; 32]));
    let mut old = op::Register::into_request(identity.clone());
    old.protocol_major = 1;
    let refused = service
        .register(tonic::Request::new(old.encode().unwrap()))
        .await
        .unwrap_err();
    assert_eq!(refused.code(), tonic::Code::InvalidArgument);
    let entry = service.local();
    assert_eq!(entry.record().assignments(), &[founder]);
    assert!(entry.pending_joins(None).await.unwrap().joins.is_empty());
    entry
        .require_unused_join(identity.machine_id)
        .await
        .unwrap();
    register_published(&entry, &identity).await.unwrap();
    drop((entry, service));
    let _ = std::fs::remove_dir_all(data_dir);
}

// Catches a join consumed by a Server that can't hand over the Cluster's own key: its
// joiner refuses that answer, and every retry replays it.
#[tokio::test]
async fn a_server_without_the_clusters_key_uses_no_join_until_it_holds_it_again() {
    use ployz_core::authority::Signed;
    let (data_dir, owner, _) = open_store("ployzd-register-keyless");
    let service = machine_service(owner);
    let entry = service.local();
    let cluster = SealingKey::load(&data_dir).unwrap().unwrap();
    let signer = join_signer();
    trust_device(&entry, &signer).await;
    let identity = request("joiner", WireGuardPublicKey([1; 32]));
    let mut body = {
        assert!(entry.register(identity.clone()).await.is_err());
        entry
            .pending_joins(None)
            .await
            .unwrap()
            .joins
            .pop()
            .unwrap()
    };
    body.signer = signer.public().into();
    body.devices = entry.record().devices().collect();
    let approved = RegisterRequest {
        join_approval: Some(Signed::sign(&body, &signer).unwrap()),
        ..identity.clone()
    };

    std::fs::remove_file(data_dir.join("sealing.key")).unwrap();
    let refused = rpc_register(&service, approved.clone()).await.unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::Unavailable);
    assert!(
        refused
            .details
            .get("next")
            .unwrap()
            .as_str()
            .unwrap()
            .contains("ployz recover")
    );
    entry
        .require_unused_join(identity.machine_id)
        .await
        .unwrap();

    // A key file that isn't the Cluster's drafts nothing a person could approve under it.
    SealingKey::set(&data_dir, Some(&SealingKey::generate())).unwrap();
    let other = request("other", WireGuardPublicKey([2; 32]));
    assert!(matches!(
        entry.register(other.clone()).await,
        Err(LocalMachineError::JoinNeedsClusterKey { .. })
    ));
    let drafted = entry.pending_joins(None).await.unwrap().joins;
    assert!(
        !drafted
            .iter()
            .any(|join| join.machine.id == other.machine_id)
    );

    SealingKey::set(&data_dir, Some(&cluster)).unwrap();
    let registered = entry.register(approved).await.unwrap();
    assert!(registered.sealing_key.is_some());
    drop((entry, service));
    let _ = std::fs::remove_dir_all(data_dir);
}

#[tokio::test]
async fn register_rpc_exact_replay_returns_the_original_joinable_assignment() {
    let (data_dir, store, _) = open_store("ployzd-register-replay");
    let service = machine_service(store);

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

    drop(service);
    drop(target);
    let _ = std::fs::remove_dir_all(data_dir);
    let _ = std::fs::remove_dir_all(target_dir);
}

#[tokio::test]
async fn register_does_not_reconstruct_membership_while_joining() {
    let (entry, _founder, data_dir) = participating();
    let joiner_dir =
        std::env::temp_dir().join(format!("ployzd-register-joining-{}", MachineId::random()));
    let joiner_store = RecordOwner::spawn(LocalMachineStore::open(&joiner_dir).unwrap()).unwrap();
    let public_key = joiner_store.record().wireguard_private_key.public_key();
    let mut identity = request("peer", public_key);
    identity.machine_id = joiner_store.record().id();
    identity.waypost_key = joiner_store.record().waypost_key();
    let registered = register_approved(&entry, &identity).await.unwrap();
    let joiner = LocalMachine::new(joiner_store).with_empty_storage().await;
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

    drop(entry);
    drop(joiner);
    let _ = std::fs::remove_dir_all(data_dir);
    let _ = std::fs::remove_dir_all(joiner_dir);
}

#[tokio::test]
async fn register_carries_the_entrys_devices_to_the_joiner_in_its_approval() {
    let (entry, _founder, data_dir) = participating();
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
    let joiner = LocalMachine::new(joiner_store).with_empty_storage().await;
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

    drop(entry);
    drop(joiner);
    let _ = std::fs::remove_dir_all(data_dir);
    let _ = std::fs::remove_dir_all(joiner_dir);
}

#[tokio::test]
async fn client_assignment_publishes_through_entry_and_a_rekeyed_register_is_refused() {
    let (local, founder, data_dir) = participating();
    let id = MachineId::random();
    let mut identity = request("edge", WireGuardPublicKey([21; 32]));
    identity.machine_id = id;
    identity.assigned_subnet = Some("10.210.1.0/24".parse().unwrap());
    let first = register_published(&local, &identity).await.unwrap();
    assert_eq!(first.assigned_machine.id, id);
    assert!(local.record().accepts_machine(&founder));
    assert!(local.record().accepts_machine(&first.assigned_machine));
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
    drop(local);
    let _ = std::fs::remove_dir_all(data_dir);
}

#[tokio::test]
async fn a_resend_keeps_only_the_signed_bootstrap_even_after_later_admissions() {
    let (entry, founder, data_dir) = participating();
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
    assert!(!entry.record().accepts_machine(&gone));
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
    let (local, _, data_dir) = participating();

    let joining = request("joining", WireGuardPublicKey([33; 32]));
    let mut joined = request("joined", WireGuardPublicKey([31; 32]));
    joined.assigned_subnet = Some("10.210.2.0/24".parse().unwrap());
    for (rerun, joins) in [(&joining, false), (&joined, true)] {
        let row = if joins {
            register_published(&local, rerun).await
        } else {
            register_approved(&local, rerun).await
        }
        .unwrap()
        .assigned_machine;
        assert_eq!(local.record().accepts_machine(&row), joins);
        forget(&local, row.id).await;

        assert!(matches!(
            register_published(&local, rerun).await,
            Err(LocalMachineError::MemberRemoved(id)) if id == row.id
        ));
        assert!(!local.record().accepts_machine(&row));
        assert!(local.record().removes_member(row.id, None));
    }

    let mut fresh = request("back", WireGuardPublicKey([32; 32]));
    fresh.assigned_subnet = joining.assigned_subnet;
    let listed = register_published(&local, &fresh)
        .await
        .unwrap()
        .assigned_machine;
    assert!(local.record().accepts_machine(&listed));
    drop(local);
    let _ = std::fs::remove_dir_all(data_dir);
}

#[tokio::test]
async fn a_member_is_removed_by_forget_even_if_its_observation_is_already_gone() {
    use ployz_core::authority::{AuthorityRefusal, MismatchField};

    let (local, founder, data_dir) = participating();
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
    let before = ViewedMachines::new(vec![listed.clone()], Vec::new());
    assert!(!local.record().removes_member(unarrived.id, None));
    assert!(local.record().accepts_machine(&unarrived));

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

    forget(&local, listed.id).await;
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
    forget(&local, listed.id).await;
    assert!(!local.record().accepts_machine(&listed));
    assert!(!local.record().removes_member(unarrived.id, None));
    drop(local);
    let _ = std::fs::remove_dir_all(data_dir);
}

#[tokio::test]
async fn forget_denies_the_wireguard_key_even_under_another_profile_id() {
    let (local, _, data_dir) = participating();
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
    let local = with_profiles(local, vec![admitted.clone(), alias.clone()]);
    assert!(
        !allocation(&local)
            .await
            .iter()
            .any(|row| row.id == alias.id)
    );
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
    forget(&local, admitted.id).await;
    assert!(
        !allocation(&local)
            .await
            .iter()
            .any(|row| row.id == admitted.id || row.id == alias.id)
    );
    assert!(
        local
            .record()
            .removes_member(alias.id, Some(alias.public_key))
    );
    assert_eq!(local.machine_at(&admitted.management_address()), None);
    assert_eq!(local.machine_at(&alias.management_address()), None);
    assert_eq!(
        local.machine_at(&other.management_address()),
        Some(other.id)
    );
    forget(&local, other.id).await;
    assert_eq!(local.machine_at(&other.management_address()), None);
    drop(local);
    let _ = std::fs::remove_dir_all(data_dir);
}

#[tokio::test]
async fn register_replay_preserves_the_members_current_profile() {
    let (entry, _, dir) = participating();
    let identity = request("joiner", WireGuardPublicKey([41; 32]));
    let assigned = register_published(&entry, &identity)
        .await
        .unwrap()
        .assigned_machine;
    let mut joined = assigned.without_join_approval();
    joined.runtime.daemon_version = "1.0.0".into();
    joined.runtime.management_identity =
        Some(ployzd_core::management::ManagementSecret::generate().public_key());
    let local = with_profiles(entry, vec![joined.clone()]);
    let replay = register_published(&local, &identity).await.unwrap();
    assert_eq!(replay.assigned_machine, assigned);
    assert!(allocation(&local).await.contains(&joined));
    drop(local);
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn stale_register_never_adopts_an_old_profile_with_a_different_binding() {
    let (local, _, data_dir) = participating();
    let identity = request("joiner", WireGuardPublicKey([41; 32]));
    let assigned = register_published(&local, &identity)
        .await
        .unwrap()
        .assigned_machine;
    let mut old = assigned.without_join_approval();
    old.waypost_key = waypost_key();
    old.runtime.daemon_version = "old".into();
    let local = with_profiles(local, vec![old]);
    let replay = register_published(&local, &identity).await.unwrap();
    assert_eq!(replay.assigned_machine, assigned);
    let projected = allocation(&local)
        .await
        .into_iter()
        .find(|row| row.id == assigned.id)
        .unwrap();
    assert_eq!(projected.waypost_key, assigned.waypost_key);
    assert!(projected.runtime.daemon_version.is_empty());
    drop(local);
    let _ = std::fs::remove_dir_all(data_dir);
}

#[tokio::test]
async fn register_requires_a_valid_assignment_and_preserves_it_on_refusal() {
    let (data_dir, store, founder) = open_store("ployzd-register-publication");
    let service = machine_service(store);
    let mut identity = request("peer", WireGuardPublicKey([1; 32]));
    identity.assigned_subnet = None;
    assert_eq!(
        rpc_register(&service, identity.clone())
            .await
            .unwrap_err()
            .code,
        RpcErrorCode::InvalidArgument
    );
    assert_eq!(service.local().record().assignments(), &[founder]);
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
    drop(service);
    let _ = std::fs::remove_dir_all(data_dir);
}

/// A Volume step holds a joiner's switch when its admitting Machine's restrictions arrive.
/// The joiner takes them only once the step ends, as every change to the keys it trusts
/// waits, so no step a removed key asked for still runs once they are in.
#[tokio::test(flavor = "multi_thread")]
async fn a_join_confirmation_waits_out_a_volume_step() {
    let (entry, _, entry_dir) = participating();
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
    let target = LocalMachine::new(target_store).with_empty_storage().await;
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
    drop((entry, target));
    let _ = std::fs::remove_dir_all(entry_dir);
    let _ = std::fs::remove_dir_all(target_dir);
}

#[tokio::test]
async fn replayed_enroll_after_confirmation_keeps_the_joiners_identity_and_key() {
    let (entry, entry_dir, joiner) = sealing_entry("ployzd-register-replay-confirmed").await;
    let registered = register_published(&entry, &joiner.identity).await.unwrap();
    let restrictions = registered.restrictions.clone().unwrap();
    joiner.machine.enroll(member(registered)).await.unwrap();
    joiner
        .machine
        .confirm_join(ployz_core::ConfirmJoinRequest { restrictions })
        .await
        .unwrap();
    let before = joiner.machine.record();
    let key = SealingKey::load(&joiner.dir).unwrap().unwrap();
    let replay = register_published(&entry, &joiner.identity).await.unwrap();
    assert!(matches!(
        joiner.machine.enroll(member(replay)).await.unwrap(),
        ployz_core::Enrolled::Enrolled { .. }
    ));
    assert_eq!(joiner.machine.record().machine(), before.machine());
    assert_eq!(joiner.machine.record().phase(), before.phase());
    assert_eq!(SealingKey::load(&joiner.dir).unwrap(), Some(key));
    drop((entry, joiner.machine));
    std::fs::remove_dir_all(entry_dir).unwrap();
    std::fs::remove_dir_all(joiner.dir).unwrap();
}

struct Joiner {
    dir: std::path::PathBuf,
    machine: LocalMachine,
    identity: RegisterRequest,
}

async fn sealing_entry(prefix: &str) -> (LocalMachine, std::path::PathBuf, Joiner) {
    let (entry_dir, entry_store, _) = open_store(prefix);
    let entry = LocalMachine::new(entry_store);
    let dir = std::env::temp_dir().join(format!("{prefix}-joiner-{}", MachineId::random()));
    let store = RecordOwner::spawn(LocalMachineStore::open(&dir).unwrap()).unwrap();
    let mut identity = request("joiner", store.record().wireguard_private_key.public_key());
    identity.machine_id = store.record().id();
    identity.waypost_key = store.record().waypost_key();
    let machine = LocalMachine::new(store).with_empty_storage().await;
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

fn found(name: &str) -> ployz_core::EnrollRequest {
    ployz_core::EnrollRequest {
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
    }
}

#[tokio::test]
async fn a_recovery_founder_waits_for_only_its_seeds_key_across_a_restart() {
    use ployz_core::{
        CopyFrom, EnrollForRecoveryRequest, Enrolled, RecoverSealingKeyRequest, RecoveryCode,
        RecoverySeed,
    };
    use ployzd_core::machine::RecoveryError;
    let dir = tempfile::tempdir().unwrap();
    let open = || {
        LocalMachine::new(RecordOwner::spawn(LocalMachineStore::open(dir.path()).unwrap()).unwrap())
            .without_docker_or_volume_plugin()
    };
    let code = RecoveryCode::generate();
    let (key, other) = (SealingKey::generate(), SealingKey::generate());
    let seed = |key: &SealingKey| RecoverySeed {
        expected_public_key: key.public_key(),
        backup: Some(ployzd_core::machine::local_machine::back_up(key, &code)),
    };
    let enroll = |local: &LocalMachine, recovery| {
        let local = local.clone();
        async move {
            local
                .enroll_for_recovery(EnrollForRecoveryRequest {
                    enroll: found("edge"),
                    recovery,
                })
                .await
        }
    };

    // The Cloud slot founds nothing.
    let local = open();
    assert!(matches!(
        enroll(&local.clone().at_operator_scope(), seed(&key)).await,
        Err(LocalMachineError::NeedsFullScope)
    ));
    assert_eq!(local.record().phase(), LocalMachinePhase::Uninitialized);

    let Enrolled::Enrolled { machine, .. } = enroll(&local, seed(&key)).await.unwrap() else {
        panic!("a recovery founding was refused");
    };
    // A lost reply replays; another seed or a plain Enroll of the same request is refused.
    assert!(matches!(
        enroll(&local, seed(&key)).await.unwrap(),
        Enrolled::Enrolled { machine: replayed, .. } if replayed == machine
    ));
    assert!(matches!(
        enroll(&local, seed(&other)).await.unwrap(),
        Enrolled::Refused { .. }
    ));
    assert!(matches!(
        local.enroll(found("edge")).await.unwrap(),
        Enrolled::Refused { .. }
    ));
    drop(local);

    // Restarted before the code arrives: it still waits for exactly that key, holding none.
    let local = open();
    assert_eq!(local.record().phase(), LocalMachinePhase::Participating);
    assert_eq!(local.record().membership_cluster(), Some(key.public_key()));
    assert_eq!(SealingKey::load(dir.path()).unwrap(), None);
    // It reports the key it awaits, so Cloud and the CLI offer recovery, not a hand-over.
    let awaits = Some(ployz_core::Sealing::AwaitsRecovery {
        public_key: key.public_key(),
    });
    assert_eq!(sealing(&local).await, awaits);
    // An unusable key file is replaced by recovery, so it awaits the same key.
    std::fs::write(dir.path().join("sealing.key"), b"not a key").unwrap();
    assert_eq!(sealing(&local).await, awaits);
    std::fs::remove_file(dir.path().join("sealing.key")).unwrap();
    assert!(matches!(
        local.wrap_sealing_key(ployz_core::WrapSealingKeyRequest { code: code.clone() }),
        Err(LocalMachineError::Recovery(RecoveryError::NotHeld))
    ));
    let recover = |code: &RecoveryCode, from| {
        local.recover_sealing_key(RecoverSealingKeyRequest {
            code: code.clone(),
            from,
        })
    };
    let foreign = seed(&other).backup.unwrap();
    assert!(matches!(
        recover(&code, CopyFrom::Sent { backup: foreign }).await,
        Err(LocalMachineError::Recovery(RecoveryError::OtherKey(awaited))) if awaited == key.public_key()
    ));
    assert!(matches!(
        recover(&RecoveryCode::generate(), CopyFrom::Seed).await,
        Err(LocalMachineError::Recovery(RecoveryError::WrongCode))
    ));
    assert_eq!(SealingKey::load(dir.path()).unwrap(), None);

    let recovered = recover(&code, CopyFrom::Seed).await.unwrap();
    assert_eq!(recovered.public_key, key.public_key());
    assert_eq!(recover(&code, CopyFrom::Seed).await.unwrap(), recovered);
    // The seed stays, but the key it held wins.
    assert_eq!(
        sealing(&local).await,
        Some(ployz_core::Sealing::Held {
            public_key: key.public_key()
        })
    );
    drop(local);
    let local = open();
    assert_eq!(
        SealingKey::load(dir.path())
            .unwrap()
            .map(|held| held.public_key()),
        Some(key.public_key())
    );
    assert_eq!(local.record().membership_cluster(), Some(key.public_key()));
}

#[test]
fn enroll_refuses_a_second_founding_and_keeps_the_sealing_key() {
    let data_dir =
        std::env::temp_dir().join(format!("ployzd-enroll-refound-{}", MachineId::random()));
    let mut store = LocalMachineStore::open(&data_dir).unwrap();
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
