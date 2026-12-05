use std::time::Duration;

use ployz_core::{
    BirthNonce, DeploymentLogId, MachineId, Namespace,
    authority::{StepDigest, Timestamp},
    baton::{BatonStatus, Held, KeptBaton, Number, Record, ServiceBirth, Skipped},
};

use super::{lists, until_boot_passed};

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
    let (passed, boot) = tokio::sync::watch::channel(false);
    let waiting = tokio::spawn(until_boot_passed(boot, Duration::from_secs(300)));
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert!(!waiting.is_finished());
    passed.send_replace(true);
    waiting.await.unwrap();
    let (gone, boot) = tokio::sync::watch::channel(false);
    drop(gone);
    until_boot_passed(boot, Duration::from_secs(300)).await;
}
