use super::*;
use crate::test_dir::TestDir;

fn request(into: &str, guid: &str) -> SeedCopyRequest {
    serde_json::from_value(serde_json::json!({
        "seed": {
            "name": "shop-production_vol-0000000a",
            "into": into,
            "guid": guid,
        },
        "step": { "body": "{}", "signatures": [] },
    }))
    .unwrap()
}

#[test]
fn a_second_step_into_a_running_restore_is_refused_and_settles_nothing_of_the_first() {
    let dir = TestDir::new("backup-restores");
    let wanted = request("shop-production_vol-0000000b", "7");
    let first = StepDigest::of("first");
    let second = StepDigest::of("second");

    assert_eq!(keep(&dir.0, &wanted, first, false).unwrap(), Kept::Started);
    assert_eq!(keep(&dir.0, &wanted, first, false).unwrap(), Kept::Running);
    assert!(matches!(
        keep(&dir.0, &wanted, second, false),
        Err(Error::Backup(BackupError::RestoreRunning))
    ));

    settle(
        &dir.0,
        &wanted,
        second,
        Ended::Failed("not this one".into()),
    );
    let held = read(&path(&dir.0, &wanted.seed.into)).unwrap().unwrap();
    assert_eq!((held.step, held.failed), (first, None));

    settle(
        &dir.0,
        &wanted,
        first,
        Ended::Failed("the bucket refused this key".into()),
    );
    assert!(matches!(
        keep(&dir.0, &wanted, first, false),
        Err(Error::Backup(BackupError::Restore(failure))) if failure == "the bucket refused this key"
    ));
    assert_eq!(keep(&dir.0, &wanted, second, false).unwrap(), Kept::Started);
}

#[test]
fn a_poll_after_a_landed_restore_settles_answers_landed_and_starts_nothing() {
    let dir = TestDir::new("backup-restores-landed");
    let wanted = request("shop-production_vol-0000000c", "7");
    let step = StepDigest::of("landed");

    assert_eq!(keep(&dir.0, &wanted, step, false).unwrap(), Kept::Started);
    settle(&dir.0, &wanted, step, Ended::Landed);

    assert_eq!(keep(&dir.0, &wanted, step, true).unwrap(), Kept::Landed);
    assert_eq!(
        keep(&dir.0, &wanted, StepDigest::of("signed again"), true).unwrap(),
        Kept::Landed
    );
    assert!(!restoring().contains_key(&wanted.seed.into.to_string()));
    assert!(matches!(
        keep(
            &dir.0,
            &request("shop-production_vol-0000000c", "8"),
            step,
            true
        ),
        Err(Error::Backup(BackupError::Restore(_)))
    ));
    assert!(matches!(
        keep(&dir.0, &wanted, step, false),
        Err(Error::Backup(BackupError::Restore(_)))
    ));
    assert!(claim_kept(&dir.0).is_empty());
}
