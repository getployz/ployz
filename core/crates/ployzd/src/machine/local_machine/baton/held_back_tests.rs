use std::time::Duration;

use ployz_core::{
    BirthNonce, DeploymentLogId, MachineId, Namespace,
    authority::{StepDigest, Timestamp},
    baton::{BatonStatus, Held, KeptBaton, Number, Record, ServiceBirth, Skipped},
};

use super::{BootGate, PeersSay, first_skip, lists};
use crate::boot_pass::boot_pass_signal;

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
    assert!(lists(&holding(branch, 'a'), &birth(4), machine('a')));
    assert!(!lists(&holding(branch, 'b'), &birth(4), machine('a')));
    assert!(!lists(&holding(branch, 'a'), &birth(5), machine('a')));
    assert!(!lists(&holding(None, 'a'), &birth(4), machine('a')));
}

#[tokio::test(start_paused = true)]
async fn a_restart_at_daemon_start_waits_for_the_boot_pass() {
    let (passed, boot) = boot_pass_signal();
    let waiting = tokio::spawn(async move { boot.until_passed(Duration::from_secs(300)).await });
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert!(!waiting.is_finished());
    drop(passed);
    assert!(waiting.await.unwrap());
    let (gone, boot) = boot_pass_signal();
    drop(gone);
    assert!(boot.until_passed(Duration::from_secs(300)).await);
}

#[tokio::test(start_paused = true)]
async fn every_supervisor_start_waits_for_the_boot_pass_and_asks_peers_first() {
    let (passed, boot) = boot_pass_signal();
    let gate = std::sync::Arc::new(BootGate::new(boot));
    let skipped = birth(21);
    let asked = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let restart = {
        let (gate, skipped, asked) = (gate.clone(), skipped.clone(), asked.clone());
        tokio::spawn(async move {
            gate.clear_to_restart(
                &skipped,
                || async move {
                    asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    PeersSay::Skipped
                },
                Duration::from_secs(300),
            )
            .await
        })
    };
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert!(!restart.is_finished());
    drop(passed);
    assert!(!restart.await.unwrap());
    assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 1);
    let again = gate
        .clear_to_restart(
            &skipped,
            || async { PeersSay::NoAnswer },
            Duration::from_secs(300),
        )
        .await;
    assert!(!again);
    let other = birth(22);
    assert!(
        gate.clear_to_restart(
            &other,
            || async { PeersSay::NoAnswer },
            Duration::from_secs(300)
        )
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
        first_skip(asks, &birth(4), me, deadline).await,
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
        first_skip(quiet, &birth(4), me, deadline).await,
        PeersSay::NotListed
    );
}
