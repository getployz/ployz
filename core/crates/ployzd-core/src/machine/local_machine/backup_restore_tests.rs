use super::*;
use crate::test_dir::TestDir;

fn manifest(byte: &str) -> ManifestDigest {
    ManifestDigest::try_from(byte.repeat(64)).unwrap()
}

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

    assert_eq!(
        keep(&dir.0, &wanted, first, Some(manifest("a"))).unwrap(),
        Kept::Started
    );
    assert_eq!(
        keep(&dir.0, &wanted, first, Some(manifest("a"))).unwrap(),
        Kept::Running
    );
    assert!(matches!(
        keep(&dir.0, &wanted, second, Some(manifest("a"))),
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
        keep(&dir.0, &wanted, first, Some(manifest("a"))),
        Err(Error::Backup(BackupError::Restore(failure))) if failure == "the bucket refused this key"
    ));
    assert_eq!(
        keep(&dir.0, &wanted, second, Some(manifest("a"))).unwrap(),
        Kept::Started
    );
}

#[test]
fn a_poll_after_a_landed_restore_settles_answers_landed_and_starts_nothing() {
    let dir = TestDir::new("backup-restores-landed");
    let wanted = request("shop-production_vol-0000000c", "7");
    let step = StepDigest::of("landed");

    assert_eq!(
        keep(&dir.0, &wanted, step, Some(manifest("a"))).unwrap(),
        Kept::Started
    );
    settle(&dir.0, &wanted, step, Ended::Landed);

    assert_eq!(
        keep(&dir.0, &wanted, step, Some(manifest("a"))).unwrap(),
        Kept::Landed
    );
    assert_eq!(
        keep(
            &dir.0,
            &wanted,
            StepDigest::of("signed again"),
            Some(manifest("a"))
        )
        .unwrap(),
        Kept::Landed
    );
    assert!(!restoring().contains_key(&wanted.seed.into.to_string()));
    assert!(matches!(
        keep(
            &dir.0,
            &request("shop-production_vol-0000000c", "8"),
            step,
            Some(manifest("a"))
        ),
        Err(Error::Backup(BackupError::Restore(_)))
    ));
    assert!(matches!(
        keep(&dir.0, &wanted, step, Some(manifest("b"))),
        Err(Error::Backup(BackupError::Restore(_)))
    ));
    assert!(claim_kept(&dir.0).is_empty());

    forget_landed(&dir.0, &wanted.seed.into).unwrap();
    assert_eq!(
        keep(
            &dir.0,
            &wanted,
            StepDigest::of("after the Volume was removed"),
            Some(manifest("a"))
        )
        .unwrap(),
        Kept::Started
    );
}

#[test]
fn a_restore_with_no_room_fails_at_once_and_one_a_later_try_can_make_goes_on() {
    let full = StorageCapacityError::PoolCannotGrow {
        required_bytes: 4,
        capacity_bytes: 2,
        committed_bytes: 3,
        requested_bytes: 1,
    };
    let short = StorageCapacityError::InsufficientStorage {
        required_growth_bytes: 3,
        available_bytes: 2,
        reserve_bytes: 1,
    };
    for error in [full, short] {
        assert!(matches!(
            Retry::from(Error::StoragePreparation(error.into_rpc_error())),
            Retry::Never(_)
        ));
    }
    let away = StorageCapacityError::PoolMissing.into_rpc_error();
    assert!(matches!(
        Retry::from(Error::StoragePreparation(away)),
        Retry::Again(_)
    ));
}
