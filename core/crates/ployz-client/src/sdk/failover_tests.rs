use ployz_core::{
    BirthNonce, MachineId, Namespace, SlotId, SnapshotGuid,
    authority::{SkippedHolder, Timestamp},
    baton::ServiceBirth,
};

use super::still_staged;
use crate::failover::FailoverChoice;

fn choice(point: u64, taken_at_seconds: u64) -> FailoverChoice {
    FailoverChoice {
        server: MachineId::parse("b".repeat(32)).unwrap(),
        server_name: "machine-2".to_owned(),
        volume: ployz_core::DockerVolumeName::parse("app_vol-data").unwrap(),
        slot: SlotId::new(4),
        point: SnapshotGuid::new(point),
        taken_at: Timestamp::from_millis(taken_at_seconds * 1000).unwrap(),
        birth: ServiceBirth {
            namespace: Namespace::parse("app").unwrap(),
            made_at: Timestamp::from_millis(1).unwrap(),
            nonce: BirthNonce::from_bytes([3; 16]),
        },
        skipped: SkippedHolder {
            machine: MachineId::parse("a".repeat(32)).unwrap(),
            number: 5,
        },
        before: Vec::new(),
        blocked: None,
    }
}

#[test]
fn a_mirror_that_moved_past_the_staged_point_is_refused_before_signing() {
    let staged = choice(7, 100);
    assert!(still_staged(vec![choice(7, 100)], &staged, 100).is_ok());
    assert!(still_staged(vec![choice(8, 160)], &staged, 100).is_err());
    assert!(still_staged(vec![choice(8, 100)], &staged, 100).is_err());
    assert!(still_staged(vec![choice(7, 100)], &staged, 160).is_err());
}
