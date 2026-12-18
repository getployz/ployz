use std::{fs, path::Path, time::Duration};

use super::{
    Embedded, PeerUpdates, REFRESH_MAX, REFRESH_MIN, RefreshBackoff, RefreshPass,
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
        capabilities: vec![
            ployz_core::JOIN_TRUST_CAPABILITY.to_owned(),
            ployz_core::SET_CLUSTER_DOORS_CAPABILITY.to_owned(),
        ],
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
    let addr =
        EndpointAddr::new(source.ep.id()).with_ip_addr(*source.ep.bound_sockets().first().unwrap());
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
    // B has not yet admitted X. It must not disclose any grants.
    assert!(pull(&x, &b, None).await.is_err());
    assert!(pull(&b, &a, None).await.unwrap());
    assert!(pull(&a, &b, None).await.unwrap());
    for site in [&a, &b] {
        assert_eq!(site.local.record().conflicts().count(), 2);
        assert_eq!(site.local.record().assignments().len(), 2);
    }
    let b_member = owner(&b.local.record()).unwrap();
    // N is approved after the collision. Neither isolated contender knows it.
    let n = attached(enroll(&a.local, &root.join("n"), 3).await).await;
    assert!(pull(&n, &a, None).await.unwrap());
    for (receiver, source) in [(&x, &a), (&y, &b)] {
        let before = receiver.local.record().history.digest();
        assert!(pull(receiver, source, None).await.unwrap());
        assert_eq!(receiver.local.record().history.digest(), before);
        assert!(receiver.local.record().assignments().is_empty());
        assert_eq!(receiver.local.record().unroutable_members().count(), 4);
        assert!(pull(receiver, source, None).await.is_err());
    }
    x.router.shutdown().await.unwrap();
    x.local.owner().close().await.unwrap();
    drop(x);
    let x = attached(local(LocalMachineStore::open(root.join("x")).unwrap())).await;
    assert!(x.local.record().assignments().is_empty());
    assert_eq!(x.local.record().unroutable_members().count(), 4);
    assert!(pull(&x, &a, Some(y_id)).await.is_err());
    forget(&n.local, y_id).await;
    assert!(pull(&a, &n, None).await.unwrap());
    // Until the current contact confirms the complete removal, X stays
    // isolated. N's original signature alone cannot establish N's admission.
    let saved = a.local.record();
    let from = owner(&saved).unwrap();
    let incoming = saved
        .history
        .facts
        .iter()
        .find_map(|fact| match fact {
            Fact::Deny(report) if report.target.id == y_id => Some(report.clone()),
            Fact::Join(_) | Fact::Deny(_) | Fact::Dispute(_) | Fact::Setting(_) => None,
        })
        .unwrap();
    let confirmation = key(&saved).sign(&incoming.reaffirmation(&from).unwrap());
    for (signature, complete) in [(None, true), (Some(confirmation), false)] {
        let before = x.local.record().history.revision();
        x.local
            .receive_facts(
                from.clone(),
                before,
                Some(y_id),
                vec![(Fact::Deny(incoming.clone()), signature)],
                complete,
            )
            .await
            .unwrap();
        assert!(x.local.record().assignments().is_empty());
        assert!(!x.local.record().removes_member(y_id, None));
    }
    // The removed caller learns only its own refusal, never X's status.
    assert!(pull(&y, &a, Some(x_id)).await.unwrap());
    assert!(y.local.record().removes_member(y_id, None));
    assert!(
        y.local
            .record()
            .history
            .facts
            .contains(&Fact::Deny(incoming))
    );
    assert!(!y.local.record().removes_member(x_id, None));
    assert!(pull(&y, &a, Some(x_id)).await.is_err());
    let unrelated = MachineId::random();
    forget(&a.local, unrelated).await;
    assert!(pull(&x, &a, Some(y_id)).await.unwrap());
    let current = x.local.record();
    assert!(!current.removes_member(unrelated, None));
    assert!(current.accepts_machine(x.local.record().machine().unwrap()));
    assert!(current.removes_member(y_id, None));
    assert!(current.assignments().iter().any(|m| m.id == b_member.id));
    assert!(!current.accepts_machine(n.local.record().machine().unwrap()));
    assert!(pull(&x, &a, None).await.unwrap());
    assert!(x.local.record().removes_member(unrelated, None));
    assert!(y.local.record().assignments().is_empty());
    for site in [x, y, a, b, n] {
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
    let offer = |machine: &LocalMachine| {
        machine
            .record()
            .history
            .facts
            .iter()
            .cloned()
            .map(|f| (f, None))
            .collect::<Vec<_>>()
    };
    let facts = offer(&a);
    b.receive_facts(source.clone(), 0, None, facts.clone(), false)
        .await
        .unwrap();
    assert!(b.record().assignments().is_empty());
    let unrelated = MachineId::random();
    forget(&a, unrelated).await;
    b.receive_facts(source.clone(), 0, None, offer(&a), false)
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
    replace_signer(&a.local).await;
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
async fn a_restart_withdraws_the_last_report_until_a_fresh_one_is_published() {
    use crate::owners::{KEY, TOPIC};
    let dir = tempfile::tempdir().unwrap();
    let host = attached(entry(dir.path())).await;
    let name = host.local.record().id().to_string();
    let old = host.node.set(TOPIC, KEY, "before the restart").unwrap();
    let local = host.local.clone();
    host.router.shutdown().await.unwrap();
    host.ep.close().await;
    drop(host);

    let host = attached(local).await;
    assert_eq!(host.node.get(&name, TOPIC, KEY).unwrap(), None);
    let fresh = host.node.set(TOPIC, KEY, "after the restart").unwrap();
    assert!(fresh.version > old.version);
    assert_eq!(host.node.get(&name, TOPIC, KEY).unwrap(), Some(fresh));
    host.router.shutdown().await.unwrap();
}

#[tokio::test]
async fn losing_the_listener_wakes_an_idle_founder_for_restart() {
    for stopping in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let host = attached(entry(dir.path())).await;
        let restart = host.local.owner().restart_requested();
        let endpoint = host.ep.clone();
        let stop = tokio_util::sync::CancellationToken::new();
        let mut running = std::pin::pin!(host.run(stop.clone()));
        assert!(futures_util::poll!(&mut running).is_pending());
        if stopping {
            stop.cancel();
        }
        endpoint.close().await;
        if let std::task::Poll::Ready(result) = futures_util::poll!(&mut running) {
            result.unwrap();
        } else {
            stop.cancel();
            running.await.unwrap();
        }
        assert_eq!(*restart.borrow(), !stopping);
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

async fn replace_signer(local: &LocalMachine) {
    local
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
}

#[tokio::test]
async fn a_missed_withdrawal_survives_the_loss_of_its_authors_signing_device() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let a = attached(entry(&root.join("a"))).await;
    let y = enroll(&a.local, &root.join("y"), 1).await;
    let p = attached(enroll(&a.local, &root.join("p"), 2).await).await;
    assert!(pull(&p, &a, None).await.unwrap());
    assert!(
        p.local
            .record()
            .accepts_machine(y.record().machine().unwrap())
    );
    let b = attached(enroll(&a.local, &root.join("b"), 3).await).await;
    assert!(pull(&b, &a, None).await.unwrap());
    forget(&b.local, y.record().id()).await;
    assert!(pull(&a, &b, None).await.unwrap());
    replace_signer(&p.local).await;
    pull(&p, &a, None).await.unwrap();
    let record = p.local.record();
    assert!(record.removes_member(y.record().id(), None));
    assert!(!record.accepts_machine(b.local.record().machine().unwrap()));
    for site in [a, b, p] {
        site.router.shutdown().await.unwrap();
    }
}
struct Collision {
    _dir: tempfile::TempDir,
    a: Embedded,
    b: Embedded,
    x: Embedded,
    y: Embedded,
}

impl Collision {
    async fn new(initial: LocalMachinePhase) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let a = attached(entry(&root.join("a"))).await;
        let b = attached(enroll(&a.local, &root.join("b"), 1).await).await;
        assert!(pull(&b, &a, None).await.unwrap());
        let x = attached(enroll(&a.local, &root.join("x"), 2).await).await;
        let y = attached(enroll(&b.local, &root.join("y"), 2).await).await;
        if initial == LocalMachinePhase::Participating {
            assert!(pull(&x, &a, None).await.unwrap());
        }
        assert_eq!(x.local.record().phase(), initial);
        assert!(pull(&y, &b, None).await.unwrap());
        assert!(pull(&b, &a, None).await.unwrap());
        assert!(pull(&a, &b, None).await.unwrap());
        assert!(pull(&x, &a, None).await.unwrap());
        assert!(pull(&y, &b, None).await.unwrap());
        assert!(x.local.record().assignments().is_empty());
        assert!(y.local.record().assignments().is_empty());
        Self {
            _dir: dir,
            a,
            b,
            x,
            y,
        }
    }
}

#[tokio::test]
async fn an_isolated_caller_can_still_learn_that_a_recovery_contact_was_removed() {
    let Collision { a, b, x, y, _dir } = Collision::new(LocalMachinePhase::Participating).await;
    let b_id = b.local.record().id();
    let rival = y.local.record().id();
    forget(&a.local, b_id).await;
    forget(&b.local, rival).await;
    let _ = pull(&x, &b, Some(rival)).await;
    assert!(
        x.local.record().assignments().is_empty(),
        "a stale contact released another entry's warning"
    );
    let _ = pull(&x, &a, Some(rival)).await;
    let _ = pull(&x, &b, Some(rival)).await;
    let record = x.local.record();
    assert!(
        record.assignments().is_empty(),
        "a withdrawn contact restored the routes"
    );
    assert!(record.removes_member(b_id, None));
    assert!(!record.removes_member(rival, None));
    forget(&a.local, rival).await;
    assert!(pull(&x, &a, Some(rival)).await.unwrap());
    assert_eq!(x.local.record().assignments().len(), 2);
    for site in [x, y, a, b] {
        site.router.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn opposite_removals_converge_without_reinstalling_the_losing_peers() {
    let Collision { a, b, x, y, _dir } = Collision::new(LocalMachinePhase::Participating).await;
    let x_id = x.local.record().id();
    let y_id = y.local.record().id();
    forget(&a.local, y_id).await;
    forget(&b.local, x_id).await;
    assert!(pull(&x, &a, Some(y_id)).await.unwrap());
    assert!(pull(&y, &b, Some(x_id)).await.unwrap());
    assert!(pull(&a, &b, None).await.unwrap());
    assert!(pull(&b, &a, None).await.unwrap());
    for (receiver, source) in [(&x, &a), (&y, &b)] {
        let _ = pull(receiver, source, None).await;
        let record = receiver.local.record();
        assert!(
            record.assignments().is_empty(),
            "the removed caller kept ordinary routes"
        );
        assert!(record.removes_member(record.id(), None));
        assert_eq!(record.phase(), LocalMachinePhase::Participating);
    }
    for site in [x, y, a, b] {
        site.router.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn a_dispute_can_heal_after_the_entry_that_warned_us_is_withdrawn() {
    let Collision { a, b, x, y, _dir } = Collision::new(LocalMachinePhase::Participating).await;
    let a_id = a.local.record().id();
    let rival = y.local.record().id();
    forget(&b.local, a_id).await;
    forget(&b.local, rival).await;
    assert!(pull(&x, &b, Some(rival)).await.unwrap());
    if x.local.record().assignments().is_empty() {
        assert!(pull(&x, &b, Some(rival)).await.unwrap());
    }
    let record = x.local.record();
    assert!(record.removes_member(a_id, None));
    assert!(record.removes_member(rival, None));
    assert_eq!(record.assignments().len(), 2);
    assert!(record.accepts_machine(b.local.record().machine().unwrap()));
    for site in [x, y, a, b] {
        site.router.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn a_partial_inventory_must_not_release_a_disputed_binding() {
    let Collision { a, b, x, y, _dir } = Collision::new(LocalMachinePhase::Participating).await;
    let y_id = y.local.record().id();
    forget(&b.local, y_id).await;
    let saved = b.local.record();
    let partial = saved
        .history
        .facts
        .iter()
        .filter(|fact| matches!(fact, Fact::Deny(report) if report.target.id == y_id))
        .cloned()
        .map(|fact| (fact, None))
        .collect();
    a.local
        .receive_facts(
            owner(&saved).unwrap(),
            a.local.record().history.revision(),
            None,
            partial,
            false,
        )
        .await
        .unwrap();
    assert_eq!(a.local.record().conflicts().count(), 2);
    assert_eq!(a.local.record().assignments().len(), 2);
    assert!(pull(&a, &b, None).await.unwrap());
    assert_eq!(a.local.record().assignments().len(), 3);
    assert!(
        a.local
            .record()
            .accepts_machine(x.local.record().machine().unwrap())
    );
    for site in [x, y, a, b] {
        site.router.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn a_warning_before_the_join_grant_also_stops_ordinary_imports() {
    let Collision { a, b, x, y, _dir } = Collision::new(LocalMachinePhase::Joining).await;
    let rival = y.local.record().id();
    forget(&b.local, rival).await;
    let _ = pull(&x, &b, None).await;
    assert_eq!(x.local.record().phase(), LocalMachinePhase::Joining);
    assert!(x.local.record().assignments().is_empty());
    assert!(!x.local.record().removes_member(rival, None));
    assert!(pull(&a, &b, None).await.unwrap());
    assert!(pull(&x, &a, Some(rival)).await.unwrap());
    assert_eq!(x.local.record().phase(), LocalMachinePhase::Joining);
    assert!(pull(&x, &a, None).await.unwrap());
    assert_eq!(x.local.record().phase(), LocalMachinePhase::Participating);
    assert_eq!(x.local.record().assignments().len(), 3);
    for site in [x, y, a, b] {
        site.router.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn resume_membership_succeeds_while_an_installation_or_upgrade_is_active() {
    let dir = tempfile::tempdir().unwrap();
    let machine = entry(dir.path());
    let gate = machine.owner().mutation_gate().clone();
    let _guard = gate.try_installation().unwrap();
    gate.mark_active("upgrade-restart-check").unwrap();

    machine
        .resume_membership()
        .await
        .expect("daemon startup must succeed while the installer or upgrade worker holds the lock");
}

#[test]
fn refresh_backoff_backs_off_only_on_steady_passes_and_resets_immediately() {
    assert_eq!(
        RefreshPass::Steady.combine(RefreshPass::Steady),
        RefreshPass::Steady
    );
    assert_eq!(
        RefreshPass::Steady.combine(RefreshPass::Changed),
        RefreshPass::Changed
    );
    assert_eq!(
        RefreshPass::Changed.combine(RefreshPass::Incomplete),
        RefreshPass::Incomplete
    );
    assert_eq!(
        RefreshPass::Steady.combine(RefreshPass::Incomplete),
        RefreshPass::Incomplete
    );

    let mut backoff = RefreshBackoff::new();
    let steady: Vec<_> = (0..7)
        .map(|_| backoff.delay_after(RefreshPass::Steady))
        .collect();
    assert_eq!(
        steady,
        [
            Duration::from_secs(1),
            Duration::from_secs(2),
            Duration::from_secs(4),
            Duration::from_secs(8),
            Duration::from_secs(16),
            REFRESH_MAX,
            REFRESH_MAX,
        ]
    );

    // Any visit error or timeout drops immediately back to 1 s and stays there
    // while failures continue, keeping partition-heal withdrawal fast.
    assert_eq!(backoff.delay_after(RefreshPass::Incomplete), REFRESH_MIN);
    assert_eq!(backoff.delay_after(RefreshPass::Incomplete), REFRESH_MIN);
    assert_eq!(backoff.delay_after(RefreshPass::Steady), REFRESH_MIN);
    assert_eq!(
        backoff.delay_after(RefreshPass::Steady),
        Duration::from_secs(2)
    );

    // Any peer returning new facts also resets immediately to 1 s.
    assert_eq!(backoff.delay_after(RefreshPass::Changed), REFRESH_MIN);
    assert_eq!(backoff.delay_after(RefreshPass::Steady), REFRESH_MIN);
    assert_eq!(
        backoff.delay_after(RefreshPass::Steady),
        Duration::from_secs(2)
    );

    // Explicit wake resets back to 1 s as well.
    backoff.reset();
    assert_eq!(backoff.delay_after(RefreshPass::Steady), REFRESH_MIN);
}

#[tokio::test]
async fn peer_updates_wakes_once_per_new_digest_and_prunes_departed_peers() {
    let dir = tempfile::tempdir().unwrap();
    let a = entry(&dir.path().join("a"));
    let b = enroll(&a, &dir.path().join("b"), 1).await;
    let b_id = b.record().id();
    let active = a.record().assignments().to_vec();
    let updates = PeerUpdates::default();

    let first = [1u8; 32];
    let second = [2u8; 32];

    updates.notice(b_id, first, &active);
    let mut wake = std::pin::pin!(updates.notified());
    assert!(futures_util::poll!(&mut wake).is_ready());

    // Repeating the same digest must not wake again, preventing ping-pong when
    // two healthy peers keep unequal histories after declining an old proof.
    updates.notice(b_id, first, &active);
    let mut quiet = std::pin::pin!(updates.notified());
    assert!(futures_util::poll!(&mut quiet).is_pending());

    // A newer digest from the same peer wakes immediately.
    updates.notice(b_id, second, &active);
    assert!(futures_util::poll!(&mut quiet).is_ready());

    // Departed peers are pruned when another active peer visits so the map stays bounded.
    let remaining = vec![a.record().machine().unwrap().clone()];
    updates.notice(a.record().id(), first, &remaining);
    let seen = updates.seen.lock().unwrap();
    assert!(!seen.contains_key(&b_id));
    assert_eq!(seen.get(&a.record().id()), Some(&first));
}

#[tokio::test]
async fn a_peer_visiting_with_a_newer_directory_wakes_the_idle_refresh_loop() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let a = attached(entry(&root.join("a"))).await;
    let b = attached(enroll(&a.local, &root.join("b"), 1).await).await;
    let c = attached(enroll(&a.local, &root.join("c"), 2).await).await;
    assert!(pull(&b, &a, None).await.unwrap());
    assert!(pull(&c, &a, None).await.unwrap());
    assert_eq!(
        a.local.record().history.digest(),
        b.local.record().history.digest()
    );

    // A steady visit with matching digests returns promptly without waking the peer.
    {
        let started = std::time::Instant::now();
        assert!(!pull(&b, &a, None).await.unwrap());
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "steady visit held instead of returning promptly: {:?}",
            started.elapsed()
        );
        let mut wake = std::pin::pin!(a.peer_updates.notified());
        assert!(futures_util::poll!(&mut wake).is_pending());

        // A setting committed on B wakes A on B's immediate visit, so A does
        // not wait out its steady-state backoff sleep.
        let name = ployz_core::ClusterName::parse("fast-wake").unwrap();
        assert!(b.local.set_cluster_name(name.clone()).await.unwrap());
        assert!(!pull(&b, &a, None).await.unwrap());
        assert!(futures_util::poll!(&mut wake).is_ready());

        // A repeated visit with the same digest does not re-wake A.
        assert!(!pull(&b, &a, None).await.unwrap());
        let mut quiet = std::pin::pin!(a.peer_updates.notified());
        assert!(futures_util::poll!(&mut quiet).is_pending());

        assert!(pull(&a, &b, None).await.unwrap());
        assert_eq!(a.local.record().cluster_name(), Some(name));

        // A Forget committed on B also wakes A immediately.
        let c_id = c.local.record().id();
        forget(&b.local, c_id).await;
        assert!(!pull(&b, &a, None).await.unwrap());
        assert!(futures_util::poll!(&mut quiet).is_ready());
        assert!(pull(&a, &b, None).await.unwrap());
        assert!(a.local.record().removes_member(c_id, None));
    }

    for site in [a, b, c] {
        site.router.shutdown().await.unwrap();
    }
}

mod settings;
