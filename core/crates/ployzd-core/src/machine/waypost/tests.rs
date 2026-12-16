use std::{fs, path::Path};

use super::{
    Embedded,
    directory::{Directory, FILE, Fact, Withdrawal},
    key, owner, visit,
};
use crate::machine::{
    LocalMachine, LocalMachineStore, RecordOwner, StoreError,
    test_support::{ApprovingCluster, founder, member},
};
use iroh::{Endpoint, EndpointAddr, endpoint::presets};
use ployz_core::{
    AdvertisedEndpoint, ConfirmJoinRequest, Enrolled, ForgetRequest, Forgotten, LocalMachinePhase,
    MachineId, MachineName, RegisterRequest, RemovedMember, authority::Signed,
};

fn local(store: LocalMachineStore) -> LocalMachine {
    LocalMachine::new(RecordOwner::spawn(store).unwrap()).without_docker_or_volume_plugin()
}

fn entry(path: &Path) -> LocalMachine {
    let mut store = founder(path, "entry");
    store
        .approve_device(ApprovingCluster::new(1).device())
        .unwrap();
    local(store)
}

async fn attached(local: LocalMachine) -> Embedded {
    let ep = Endpoint::builder(presets::Minimal)
        .secret_key(key(&local.record()))
        .clear_ip_transports()
        .bind_addr("127.0.0.1:0")
        .unwrap()
        .bind()
        .await
        .unwrap();
    Embedded::attach(local, ep).unwrap()
}

// Go through both Servers. Only the Device can sign the entry's proposed allocation.
async fn enroll(entry: &LocalMachine, path: &Path, subnet: u8) -> LocalMachine {
    enroll_by(entry, path, subnet, 1).await
}

async fn enroll_by(entry: &LocalMachine, path: &Path, subnet: u8, device: u8) -> LocalMachine {
    let joiner = local(LocalMachineStore::open(path).unwrap());
    let record = joiner.record();
    let signer = ApprovingCluster::new(device);
    let mut request = RegisterRequest {
        join_approval: None,
        join_confirmation: None,
        machine_id: record.id(),
        assigned_subnet: Some(format!("10.210.{subnet}.0/24").parse().unwrap()),
        initial_policy: Default::default(),
        name: MachineName::parse(format!("node-{subnet}")).unwrap(),
        storage: ployz_core::StorageChoice::None,
        public_key: record.private_key().public_key(),
        waypost_key: record.waypost_key(),
        public_ip: None,
        advertised_endpoints: vec![AdvertisedEndpoint("127.0.0.1:51820".parse().unwrap())],
        runtime: Default::default(),
        capabilities: vec![ployz_core::JOIN_TRUST_CAPABILITY.to_owned()],
        first_key: None,
        adding_cli_approves: false,
    };
    assert!(entry.register(request.clone()).await.is_err());
    let mut draft = entry
        .pending_joins(Some(record.id()))
        .await
        .unwrap()
        .joins
        .pop()
        .unwrap();
    draft.signer = signer.device().into();
    request.join_approval = Some(Signed::sign(&draft, &signer.signer).unwrap());
    let registration = entry.register(request.clone()).await.unwrap();
    let Enrolled::Enrolled {
        join_confirmation: Some(confirmation),
        machine,
    } = joiner
        .enroll(member(registration, Some(signer.pin())))
        .await
        .unwrap()
    else {
        panic!("expected a sealed assignment")
    };
    assert!(!entry.record().accepts_machine(&machine));
    assert!(!Embedded::eligible(&joiner.record()));
    request.join_confirmation = Some(confirmation);
    let answer = entry.register(request.clone()).await.unwrap();
    let before = entry.record();
    assert_eq!(answer, entry.register(request).await.unwrap());
    assert_eq!(before.history, entry.record().history);
    joiner
        .confirm_join(ConfirmJoinRequest {
            restrictions: answer.restrictions.unwrap(),
        })
        .await
        .unwrap();
    assert!(Embedded::eligible(&joiner.record()));
    assert!(joiner.record().assignments().is_empty());
    assert!(entry.record().accepts_machine(&machine));
    joiner
}

async fn pull(
    receiver: &Embedded,
    source: &Embedded,
    resolution: Option<MachineId>,
) -> std::io::Result<bool> {
    let addr = EndpointAddr::new(source.ep.id()).with_ip_addr(source.ep.bound_sockets()[0]);
    visit::pull(
        &receiver.local,
        &receiver.local.record(),
        &receiver.ep,
        owner(&source.local.record()).unwrap(),
        addr,
        resolution,
        &mut None,
    )
    .await
}

async fn forget(entry: &LocalMachine, machine_id: MachineId) {
    assert_eq!(
        entry
            .forget(ForgetRequest {
                machine_id,
                approval: None
            })
            .await
            .unwrap(),
        Forgotten::Forgotten
    );
}

#[tokio::test]
async fn a_disputed_joiner_recovers_only_the_losing_binding_through_a_still_pinned_entry() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let a = attached(entry(&root.join("a"))).await;
    let b = attached(enroll(&a.local, &root.join("b"), 1).await).await;
    assert!(pull(&b, &a, None).await.unwrap());
    assert_eq!(b.local.record().phase(), LocalMachinePhase::Participating);
    let x = attached(enroll(&a.local, &root.join("x"), 2).await).await;
    let y = attached(enroll(&b.local, &root.join("y"), 2).await).await;
    let x_id = x.local.record().id();
    let y_id = y.local.record().id();
    assert!(pull(&x, &a, None).await.unwrap());
    assert!(pull(&y, &b, None).await.unwrap());
    // Each contender sees the rival before the two entries reconcile.
    assert!(pull(&x, &b, None).await.is_err());
    assert!(pull(&b, &a, None).await.unwrap());
    assert!(pull(&a, &b, None).await.unwrap());
    for site in [&a, &b] {
        assert_eq!(site.local.record().conflicts().count(), 2);
        assert_eq!(site.local.record().assignments().len(), 2);
    }
    let b_member = owner(&b.local.record()).unwrap();
    for (receiver, source) in [(&x, &a), (&y, &b)] {
        let pending = source.local.record().history.facts.clone();
        let receiver_record = receiver.local.record();
        receiver
            .local
            .receive_facts(
                owner(&source.local.record()).unwrap(),
                receiver_record.history.revision(),
                None,
                pending,
                true,
            )
            .await
            .unwrap();
        assert!(receiver.local.record().assignments().is_empty());
        assert_eq!(receiver.local.record().unroutable_members().count(), 4);
        assert!(pull(receiver, source, None).await.is_err());
    }
    assert!(pull(&x, &a, Some(y_id)).await.is_err());
    forget(&a.local, y_id).await;
    // The owner will not serve a member that it removed.
    assert!(pull(&y, &a, Some(x_id)).await.is_err());
    let unrelated = MachineId::random();
    forget(&a.local, unrelated).await;
    assert!(pull(&x, &a, Some(y_id)).await.unwrap());
    let current = x.local.record();
    assert!(!current.removes_member(unrelated, None));
    assert!(current.accepts_machine(x.local.record().machine().unwrap()));
    assert!(current.removes_member(y_id, None));
    assert!(current.assignments().iter().any(|m| m.id == b_member.id));
    assert!(pull(&x, &a, None).await.unwrap());
    assert!(x.local.record().removes_member(unrelated, None));
    assert!(y.local.record().assignments().is_empty());
    for site in [x, y, a, b] {
        site.router.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn a_stale_or_partial_offer_cannot_activate_a_joiner_even_with_a_real_signed_grant() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let a = entry(&root.join("a"));
    let b = enroll(&a, &root.join("b"), 1).await;
    let source = owner(&a.record()).unwrap();
    let facts = a.record().history.facts.clone();
    b.receive_facts(source.clone(), 0, None, facts.clone(), false)
        .await
        .unwrap();
    assert!(b.record().assignments().is_empty());
    let unrelated = MachineId::random();
    forget(&a, unrelated).await;
    b.receive_facts(
        source.clone(),
        0,
        None,
        a.record().history.facts.clone(),
        false,
    )
    .await
    .unwrap();
    assert!(b.record().removes_member(unrelated, None));
    assert!(b.record().assignments().is_empty());
    assert!(
        b.receive_facts(source.clone(), 0, None, facts.clone(), true)
            .await
            .is_err()
    );
    b.owner()
        .mutate(move |store| {
            store.remove_members(&[RemovedMember {
                id: source.id,
                public_key: Some(source.public_key),
            }])
        })
        .await
        .unwrap()
        .unwrap();
    assert!(
        b.receive_facts(owner(&a.record()).unwrap(), 1, None, facts, true)
            .await
            .is_err()
    );
    assert!(b.record().assignments().is_empty());
}

#[tokio::test]
async fn a_committed_withdrawal_survives_a_crash_before_the_record_and_detects_replacement() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a");
    let a = entry(&path);
    let b = enroll(&a, &dir.path().join("b"), 1).await;
    let old = fs::read(path.join(FILE)).unwrap();
    let record = a.record();
    let target = RemovedMember {
        id: b.record().id(),
        public_key: Some(b.record().private_key().public_key()),
    };
    let mut next = Directory::clone(&record.history);
    next.push(Fact::Deny(Withdrawal::issue(&record, target).unwrap()))
        .unwrap();
    next.write(&path, &record).unwrap();
    drop(a);
    let mut store = LocalMachineStore::open(&path).unwrap();
    assert!(store.record().removes_member(target.id, None));
    assert_eq!(store.record().assignments().len(), 1);
    for bytes in [old, Vec::new()] {
        drop(store);
        fs::write(path.join(FILE), bytes).unwrap();
        assert!(LocalMachineStore::open(&path).is_err());
        next.write(&path, &record).unwrap();
        store = LocalMachineStore::open(&path).unwrap();
    }
    drop(store);
    fs::remove_file(path.join(FILE)).unwrap();
    assert!(LocalMachineStore::open(&path).is_err());
    next.write(&path, &record).unwrap();
    let mut store = LocalMachineStore::open(&path).unwrap();
    store.begin_reset().unwrap();
    assert!(matches!(
        store.replace_directory(&next),
        Err(StoreError::AlreadyResetting)
    ));
    let file = path.join("machine.json");
    let persisted = fs::read(&file).unwrap();
    let mut changed = store.record().clone();
    changed.directory_checkpoint = None;
    fs::write(&file, serde_json::to_vec(&changed).unwrap()).unwrap();
    assert!(matches!(
        store.complete_reset(),
        Err(StoreError::OwnershipLost(_))
    ));
    assert!(path.join(FILE).exists());
    fs::write(&file, persisted).unwrap();
    store.complete_reset().unwrap();
}

#[tokio::test]
async fn a_departed_founder_cannot_strand_the_next_join_through_a_survivor() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let a = attached(entry(&root.join("a"))).await;
    let b = attached(enroll(&a.local, &root.join("b"), 1).await).await;
    assert!(pull(&b, &a, None).await.unwrap());
    let founder = a.local.record().id();
    forget(&b.local, founder).await;
    let d = attached(enroll(&b.local, &root.join("d"), 4).await).await;
    pull(&d, &b, None).await.unwrap();
    let record = d.local.record();
    assert_eq!(record.phase(), LocalMachinePhase::Participating);
    assert_eq!(record.assignments().len(), 2);
    assert!(record.removes_member(founder, None));
    assert!(record.accepts_machine(b.local.record().machine().unwrap()));
    for site in [a, b, d] {
        site.router.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn an_old_signing_device_cannot_veto_an_independent_join() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let a = attached(entry(&root.join("a"))).await;
    let b = enroll(&a.local, &root.join("b"), 1).await;
    a.local
        .owner()
        .mutate(|store| {
            store
                .approve_device(ApprovingCluster::new(2).device())
                .unwrap();
            store
                .remove_by_code(
                    &crate::machine::KeyChangeHeld::for_test(),
                    ApprovingCluster::new(1).device().code(),
                )
                .unwrap();
        })
        .await
        .unwrap();
    let d = attached(enroll_by(&a.local, &root.join("d"), 4, 2).await).await;
    pull(&d, &a, None).await.unwrap();
    let record = d.local.record();
    assert_eq!(record.phase(), LocalMachinePhase::Participating);
    assert!(record.accepts_machine(b.record().machine().unwrap()));
    // B is a customer-approved bootstrap pin. D cannot advertise B's unverifiable proof.
    assert_eq!(record.history.facts.len(), 1);
    for site in [a, d] {
        site.router.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn a_checkpoint_write_failure_forces_reopen_before_serving_more_members() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let path = root.join("a");
    let a = entry(&path);
    let b = enroll(&a, &root.join("b"), 1).await;
    let id = b.record().id();
    let machine = path.join("machine.json");
    let saved = path.join("before");
    fs::rename(&machine, &saved).unwrap();
    fs::create_dir(&machine).unwrap();
    let mut watch = a.owner().restart_requested();
    assert!(
        a.forget(ForgetRequest {
            machine_id: id,
            approval: None
        })
        .await
        .is_err()
    );
    assert!(a.record().assignments().is_empty());
    assert!(watch.has_changed().unwrap() && *watch.borrow_and_update());
    drop(a);
    fs::remove_dir(&machine).unwrap();
    fs::rename(saved, machine).unwrap();
    let store = LocalMachineStore::open(&path).unwrap();
    assert!(store.record().removes_member(id, None));
    assert_eq!(store.record().assignments().len(), 1);
}
