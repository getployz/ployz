use std::time::Duration;

use ployz_core::{
    BirthNonce, DeploymentLogId, MachineId, Namespace,
    authority::{StepDigest, Timestamp},
    baton::{
        BatonStatus, Held, KeptBaton, MachineIds, Number, Passed, Record, ServiceBirth, Skipped,
    },
};

use super::{BootGate, PeersSay, first_skip, lists, start_past};
use crate::boot_pass::boot_pass_signal;
use crate::machine::local_machine::LocalMachine;
use ployz_decide::baton::PassedOverMark;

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
    }
}

#[test]
fn a_returning_server_stays_stopped_only_when_a_branch_holder_lists_it() {
    let branch = Some(StepDigest::of("confirmation"));
    let own = old_copy();
    assert!(lists(&holding(branch, 'a'), &birth(4), machine('a'), &own));
    assert!(!lists(&holding(branch, 'b'), &birth(4), machine('a'), &own));
    assert!(!lists(&holding(branch, 'a'), &birth(5), machine('a'), &own));
    assert!(!lists(&holding(None, 'a'), &birth(4), machine('a'), &own));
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
            lists(&holding(branch, 'a'), &birth(4), me, &own),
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
                PeersSay::Skipped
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
        gate.clear_to_restart(&other, &old_copy(), || async { PeersSay::NoAnswer })
            .await
    );
}

#[tokio::test(start_paused = true)]
async fn a_peer_that_lists_this_server_holds_it_back_while_another_never_answers() {
    let me = machine('a');
    let silent = std::future::pending::<Option<BatonStatus>>();
    let lister = async { Some(holding(Some(StepDigest::of("confirmation")), 'a')) };
    let asks: Vec<
        std::pin::Pin<Box<dyn std::future::Future<Output = Option<BatonStatus>> + Send>>,
    > = vec![Box::pin(silent), Box::pin(lister)];
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    assert_eq!(
        first_skip(asks, &birth(4), (me, &old_copy()), deadline).await,
        PeersSay::Skipped
    );
    let quiet: Vec<
        std::pin::Pin<Box<dyn std::future::Future<Output = Option<BatonStatus>> + Send>>,
    > = vec![
        Box::pin(std::future::pending::<Option<BatonStatus>>()),
        Box::pin(async { Some(holding(None, 'a')) }),
    ];
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    assert_eq!(
        first_skip(quiet, &birth(4), (me, &old_copy()), deadline).await,
        PeersSay::NotListed
    );
}

#[tokio::test(start_paused = true)]
async fn a_server_a_failover_went_past_starts_again_once_that_failover_is_retired() {
    let branch = Some(StepDigest::of("confirmation"));
    let me = machine('a');
    let own = old_copy();
    let failover_retired = BatonStatus {
        batons: vec![KeptBaton {
            birth: birth(4),
            record: Record::Passed(Passed {
                number: Number(8),
                branch,
                run: DeploymentLogId::parse("retire").unwrap(),
                successor: None,
                volumes: Vec::new(),
                skipped: vec![Skipped {
                    machine: me,
                    number: Number(7),
                }],
                gave: Vec::new(),
                service: None,
                signed: true,
            }),
        }],
        mirrors: Vec::new(),
        held_back: Vec::new(),
    };
    let cases = [
        (
            "the failover was retired",
            Some(PassedOverMark { branch: None }),
            Some(failover_retired),
            Some(PeersSay::NotListed),
        ),
        (
            "the failover still holds",
            Some(PassedOverMark { branch: None }),
            Some(holding(branch, 'a')),
            Some(PeersSay::Skipped),
        ),
        (
            "no peer answers",
            Some(PassedOverMark { branch: None }),
            None,
            Some(PeersSay::NoAnswer),
        ),
        ("never marked", None, Some(holding(branch, 'a')), None),
        (
            "marked on a line it left since",
            Some(PassedOverMark {
                branch: Some(StepDigest::of("earlier")),
            }),
            Some(holding(branch, 'a')),
            None,
        ),
    ];
    for (case, marked, status, expected) in cases {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        let asked = birth(4);
        let answer = start_past(marked.as_ref(), &own, || {
            first_skip([async { status }], &asked, (me, &own), deadline)
        })
        .await;
        assert_eq!(answer, expected, "{case}");
    }
}
