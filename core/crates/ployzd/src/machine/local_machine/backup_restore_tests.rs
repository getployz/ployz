use super::*;
use crate::test_dir::TestDir;

fn request(into: &str) -> SeedCopyRequest {
    serde_json::from_value(serde_json::json!({
        "seed": {
            "name": "shop-production_vol-0000000a",
            "into": into,
            "guid": "7",
        },
        "step": { "body": "{}", "signatures": [] },
    }))
    .unwrap()
}

#[test]
fn a_second_step_into_a_running_restore_is_refused_and_settles_nothing_of_the_first() {
    let dir = TestDir::new("backup-restores");
    let wanted = request("shop-production_vol-0000000b");
    let first = StepDigest::of("first");
    let second = StepDigest::of("second");

    assert!(keep(&dir.0, &wanted, first).unwrap());
    assert!(!keep(&dir.0, &wanted, first).unwrap());
    assert!(matches!(
        keep(&dir.0, &wanted, second),
        Err(Error::Backup(BackupError::RestoreRunning))
    ));

    settle(
        &dir.0,
        &wanted,
        second,
        Ended::Failed("not this one".into()),
    );
    let held = read(&path(&dir.0, &wanted.seed.into)).unwrap().unwrap();
    assert_eq!(held.step, first);
    assert_eq!(held.failed, None);

    settle(
        &dir.0,
        &wanted,
        first,
        Ended::Failed("the bucket refused this key".into()),
    );
    assert!(matches!(
        keep(&dir.0, &wanted, first),
        Err(Error::Backup(BackupError::Restore(failure))) if failure == "the bucket refused this key"
    ));
    assert!(keep(&dir.0, &wanted, second).unwrap());
    let held = read(&path(&dir.0, &wanted.seed.into)).unwrap().unwrap();
    assert_eq!((held.step, held.failed), (second, None));
}
