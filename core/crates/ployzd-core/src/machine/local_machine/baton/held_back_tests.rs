use std::time::Duration;

use ployz_core::{
    BirthNonce, DeploymentLogId, MachineId, Namespace,
    authority::{StepDigest, Timestamp},
    baton::{
        BatonStatus, Held, KeptBaton, MachineIds, Number, Passed, Record, ServiceBirth, Skipped,
    },
};

use super::{BootGate, Listing, PeersSay, first_skip, listing};
use crate::boot_pass::boot_pass_signal;
use crate::machine::local_machine::LocalMachine;

type Ask =
    std::pin::Pin<Box<dyn std::future::Future<Output = (MachineId, Option<BatonStatus>)> + Send>>;

fn machine(fill: char) -> MachineId {
    MachineId::parse(fill.to_string().repeat(32)).unwrap()
}

fn birth(nonce: u8) -> ServiceBirth {
    ServiceBirth {
        namespace: Namespace::parse("app").unwrap(),
        made_at: Timestamp::from_millis(1).unwrap(),
        nonce: BirthNonce::from_bytes([nonce; 16]),
    }
}

fn held(
    number: u64,
    branch: Option<StepDigest>,
    skipped: Vec<Skipped<MachineIds>>,
) -> Record<MachineIds> {
    Record::Held(Held {
        never_started: false,
        number: Number(number),
        branch,
        owner: DeploymentLogId::parse("r3").unwrap(),
        volumes: Vec::new(),
        started: Vec::new(),
        skipped,
        fault: None,
        served: true,
        service: None,
        moved: false,
    })
}

fn old_copy() -> Record<MachineIds> {
    held(7, None, Vec::new())
}

fn holding(branch: Option<StepDigest>, skipped: char) -> BatonStatus {
    BatonStatus {
        batons: vec![KeptBaton {
            birth: birth(4),
            record: Record::Held(Held {
                never_started: false,
                number: Number(8),
                branch,
                owner: DeploymentLogId::parse("r3").unwrap(),
                volumes: Vec::new(),
                started: Vec::new(),
                skipped: vec![Skipped {
                    machine: machine(skipped),
                    number: Number(7),
                }],
                fault: None,
                served: true,
                service: None,
                moved: false,
            }),
        }],
        mirrors: Vec::new(),
        held_back: Vec::new(),
        running: Vec::new(),
    }
}

#[test]
fn a_returning_server_stays_stopped_only_when_a_branch_holder_lists_it() {
    let branch = Some(StepDigest::of("confirmation"));
    let own = old_copy();
    assert!(listing(&holding(branch, 'a'), &birth(4), machine('a'), &own).is_some());
    assert!(listing(&holding(branch, 'b'), &birth(4), machine('a'), &own).is_none());
    assert!(listing(&holding(branch, 'a'), &birth(5), machine('a'), &own).is_none());
    assert!(listing(&holding(None, 'a'), &birth(4), machine('a'), &own).is_none());
}

#[test]
fn a_listing_holds_back_only_the_copy_it_went_past() {
    let branch = Some(StepDigest::of("confirmation"));
    let me = machine('a');
    let gone_past = Skipped {
        machine: me,
        number: Number(7),
    };
    let retired = Record::Passed(Passed {
        never_started: false,
        number: Number(7),
        branch: None,
        run: DeploymentLogId::parse("retire").unwrap(),
        successor: None,
        volumes: Vec::new(),
        skipped: Vec::new(),
        gave: Vec::new(),
        service: None,
        signed: true,
    });
    let cases = [
        (
            "the old copy, still Held at the number gone past",
            old_copy(),
            true,
        ),
        (
            "the old copy, restarted on its own line since",
            held(8, None, Vec::new()),
            true,
        ),
        ("retired", retired, false),
        (
            "holding the line that went past it, at a later number",
            held(9, branch, vec![gone_past]),
            false,
        ),
    ];
    for (case, own, holds) in cases {
        assert_eq!(
            listing(&holding(branch, 'a'), &birth(4), me, &own).is_some(),
            holds,
            "{case}"
        );
    }
}

#[test]
fn a_hold_ends_once_this_server_takes_the_line_again() {
    let birth = birth(31);
    LocalMachine::hold_back(&birth, &old_copy());
    assert!(LocalMachine::held_back(&birth, &old_copy()));
    let retaken = held(
        9,
        Some(StepDigest::of("confirmation")),
        vec![Skipped {
            machine: machine('a'),
            number: Number(7),
        }],
    );
    assert!(!LocalMachine::held_back(&birth, &retaken));
    let same_number = held(7, Some(StepDigest::of("failed back")), Vec::new());
    assert!(!LocalMachine::held_back(&birth, &same_number));
}

#[tokio::test(start_paused = true)]
async fn a_restart_at_daemon_start_waits_for_the_boot_pass() {
    let (passed, boot) = boot_pass_signal();
    let waiting = tokio::spawn(async move { boot.passed().await });
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert!(!waiting.is_finished());
    passed.pass();
    waiting.await.unwrap();
    let (gone, boot) = boot_pass_signal();
    drop(gone);
    boot.passed().await;
}

#[tokio::test(start_paused = true)]
async fn every_supervisor_start_waits_for_the_real_boot_pass_and_asks_peers_first() {
    let (passed, boot) = boot_pass_signal();
    let gate = std::sync::Arc::new(BootGate::new(boot));
    let skipped = birth(21);
    let asked = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let restart = {
        let (gate, skipped, asked) = (gate.clone(), skipped.clone(), asked.clone());
        tokio::spawn(async move {
            gate.clear_to_restart(&skipped, &old_copy(), || async move {
                asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                PeersSay::Skipped(vec![Listing {
                    holder: machine('b'),
                    line: StepDigest::of("confirmation"),
                }])
            })
            .await
        })
    };
    tokio::time::sleep(crate::boot_pass::BOOT_PASS_WAIT * 2).await;
    assert!(!restart.is_finished());
    drop(passed);
    assert!(!restart.await.unwrap());
    assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 1);
    let again = gate
        .clear_to_restart(&skipped, &old_copy(), || async { PeersSay::NoAnswer })
        .await;
    assert!(!again);
    let other = birth(22);
    assert!(
        !gate
            .clear_to_restart(&other, &old_copy(), || async { PeersSay::NoAnswer })
            .await
    );
    assert!(
        gate.clear_to_restart(&other, &old_copy(), || async { PeersSay::NotListed })
            .await
    );
    assert!(
        !gate
            .clear_to_restart(&other, &old_copy(), || async { PeersSay::NoAnswer })
            .await
    );
}

#[tokio::test(start_paused = true)]
async fn a_peer_that_lists_this_server_holds_it_back_while_another_never_answers() {
    let me = machine('a');
    let line = StepDigest::of("confirmation");
    let silent = async {
        (
            machine('c'),
            std::future::pending::<Option<BatonStatus>>().await,
        )
    };
    let later = StepDigest::of("later confirmation");
    let lister = async move { (machine('b'), Some(holding(Some(line), 'a'))) };
    let later_lister = async move { (machine('d'), Some(holding(Some(later), 'a'))) };
    let asks: Vec<Ask> = vec![Box::pin(silent), Box::pin(lister), Box::pin(later_lister)];
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    let PeersSay::Skipped(mut listings) =
        first_skip(asks, &birth(4), (me, &old_copy()), deadline).await
    else {
        panic!("a listing holds it back");
    };
    listings.sort_by_key(|listing| listing.holder);
    assert_eq!(
        listings,
        vec![
            Listing {
                holder: machine('b'),
                line,
            },
            Listing {
                holder: machine('d'),
                line: later,
            },
        ]
    );
    let quiet: Vec<Ask> = vec![
        Box::pin(async {
            (
                machine('c'),
                std::future::pending::<Option<BatonStatus>>().await,
            )
        }),
        Box::pin(async { (machine('b'), Some(holding(None, 'a'))) }),
    ];
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    assert_eq!(
        first_skip(quiet, &birth(5), (me, &old_copy()), deadline).await,
        PeersSay::NoAnswer
    );
    let newer: Vec<Ask> = vec![Box::pin(async { (machine('b'), Some(holding(None, 'a'))) })];
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    assert_eq!(
        first_skip(newer, &birth(4), (me, &old_copy()), deadline).await,
        PeersSay::NoAnswer
    );
    let answered: Vec<Ask> = vec![Box::pin(async { (machine('b'), Some(holding(None, 'a'))) })];
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    assert_eq!(
        first_skip(answered, &birth(5), (me, &old_copy()), deadline).await,
        PeersSay::NotListed
    );
}

#[tokio::test]
async fn withdrawing_an_unrelated_server_does_not_permanently_stop_a_held_writer() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = crate::machine::test_support::founder(dir.path(), "survivor");
    store
        .remove_members(&[ployz_core::RemovedMember {
            id: MachineId::random(),
            public_key: None,
        }])
        .unwrap();
    let local = LocalMachine::new(crate::machine::RecordOwner::spawn(store).unwrap());
    let (passed, boot) = boot_pass_signal();
    passed.pass();
    let held = old_copy();
    let id = birth(42);
    let gate = BootGate::new(boot);
    assert!(
        gate.clear_to_restart(&id, &held, || local.peers_on(&id, &held))
            .await
    );
    // A concrete record of being passed over still wins over an empty census.
    LocalMachine::hold_back(&id, &held);
    assert!(
        !gate
            .clear_to_restart(&id, &held, || local.peers_on(&id, &held))
            .await
    );
}

#[tokio::test]
async fn a_saved_mark_survives_removal_of_the_holder_and_restart() {
    use crate::docker::{ContainerRuntime, LocalDocker, MachineSpecStore, baton_gate::Governed};
    use ployz_core::{
        ContainerId, DockerVolumeName, QualifiedService, VolumeOrigin,
        baton::{Kind, Mount, Started},
    };
    use ployz_decide::baton::PassedOverMark;

    let dir = tempfile::tempdir().unwrap();
    let mut store = crate::machine::test_support::founder(dir.path(), "survivor");
    let path = dir.path().join("specs.db");
    let id = birth(43);
    let holder = MachineId::random();
    let line = StepDigest::of("confirmation");
    let db = MachineSpecStore::open(&path).await.unwrap();
    db.mark_passed_over(
        &id,
        &PassedOverMark {
            holder,
            branch: None,
            line,
        },
    )
    .await
    .unwrap();
    drop(db);
    store
        .remove_members(&[ployz_core::RemovedMember {
            id: holder,
            public_key: None,
        }])
        .unwrap();
    let db = MachineSpecStore::open(&path).await.unwrap();
    let client =
        bollard::Docker::connect_with_http("http://127.0.0.1:1", 1, bollard::API_DEFAULT_VERSION)
            .unwrap();
    let runtime =
        ContainerRuntime::new(LocalDocker::from_client(client, String::new()), db.clone());
    let local = LocalMachine::new(crate::machine::RecordOwner::spawn(store).unwrap())
        .with_containers(Some(runtime.clone()));
    let old = ContainerId::parse("a".repeat(64)).unwrap();
    let new = ContainerId::parse("b".repeat(64)).unwrap();
    let origin = VolumeOrigin::parse(&"d".repeat(64)).unwrap();
    let governed = Governed {
        container: new,
        service: QualifiedService::new(
            id.namespace.clone(),
            ployz_core::ServiceName::parse("db").unwrap(),
        ),
        kind: Kind::Service,
        volumes: vec![(origin, DockerVolumeName::parse("data").unwrap())],
        running: true,
        exit: None,
        restart: None,
        may_begin: false,
    };
    for (named, branch, keep) in [
        (old, None, false),
        (new, None, false),
        (old, Some(line), true),
    ] {
        let Record::Held(mut copy) = held(8, branch, Vec::new()) else {
            unreachable!()
        };
        copy.started.push(Started {
            container: named,
            kind: Kind::Service,
        });
        copy.volumes.push(Mount {
            volume: origin,
            point: None,
        });
        let record = Record::Held(copy);
        db.keep_baton(&id, &record).await.unwrap();
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute(
                "INSERT INTO restored_copies (id, old) VALUES (?1, ?2)",
                [new.as_str(), old.as_str()],
            )
            .unwrap();
        let stopped = Governed {
            container: named,
            running: false,
            ..governed.clone()
        };
        let restart = {
            let _records = super::super::RECORDS.lock().await;
            LocalMachine::restart_candidate(runtime.lifecycle(), &stopped)
                .await
                .unwrap()
                .is_some()
        };
        let restored = local.judge_restored(&runtime, &governed).await.unwrap();
        assert_eq!((restart, restored), (keep, Some(keep)));
        assert_eq!(
            db.batons()
                .await
                .unwrap()
                .first()
                .unwrap()
                .record
                .held()
                .unwrap()
                .names(&new),
            named == new || keep
        );
    }
}
