use std::os::unix::fs::PermissionsExt as _;

use ployz_core::authority::RecordDigest;
use ployz_core::backup::{BackupKeys, Tier};
use uuid::Uuid;

use super::*;
use crate::backup_catalog::Settled;
use crate::bucket::Bucket;

const TARGET: u64 = 9;

fn record(to: u64, from: u64) -> Vec<u8> {
    let mut record = Vec::with_capacity(begin::RECORD_BYTES);
    record.extend_from_slice(&[0; 8]);
    record.extend_from_slice(&0x2_F5BA_CBACu64.to_le_bytes());
    record.extend_from_slice(&1u64.to_le_bytes());
    record.extend_from_slice(&[0; 16]);
    record.extend_from_slice(&to.to_le_bytes());
    record.extend_from_slice(&from.to_le_bytes());
    record.resize(begin::RECORD_BYTES, 0);
    record
}

struct FakeZfs {
    dir: tempfile::TempDir,
}

impl FakeZfs {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("zfs");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\ncat '{0}/stream'\nexit $(cat '{0}/exit')\n",
                dir.path().display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        Self { dir }
    }

    fn sends(&self, stream: &[u8], exit: u8) {
        std::fs::write(self.dir.path().join("stream"), stream).unwrap();
        std::fs::write(self.dir.path().join("exit"), exit.to_string()).unwrap();
    }

    fn path(&self) -> PathBuf {
        self.dir.path().join("zfs")
    }
}

fn reserved(base: Option<ployz_core::backup::Base>) -> Reserved {
    Reserved {
        upload: 3,
        attempt: Uuid::from_u128(5),
        tier: Tier::Hourly,
        snapped: 1_765_000_000,
        base,
    }
}

#[tokio::test]
async fn a_failed_send_stores_no_short_chunk() {
    let zfs = FakeZfs::new();
    let bucket = Bucket::in_memory();
    let keys = BackupKeys::derive(&[7; 32]);
    let volume = VolumeOrigin::from_bytes([1; 32]);
    let backups = VolumeBackups {
        bucket: &bucket,
        keys: &keys,
        volume,
    };
    let reserved = reserved(None);
    let mut short = record(TARGET, 0);
    short.extend_from_slice(b"abc");
    zfs.sends(&short, 1);

    let failed = send(&zfs.path(), &backups, &reserved, "tank/v", TARGET, None).await;

    assert!(matches!(failed, Err(UploadError::Send(_))), "{failed:?}");
    assert!(
        bucket
            .list(&attempt_prefix(volume, reserved.upload, reserved.attempt))
            .await
            .unwrap()
            .is_empty()
    );
}

async fn objects(bucket: &Bucket, prefix: &object_store::path::Path) -> Vec<(String, Vec<u8>)> {
    let mut objects = Vec::new();
    for key in bucket.list(prefix).await.unwrap() {
        let bytes = bucket.read(&key).await.unwrap().unwrap().bytes.to_vec();
        objects.push((key.to_string(), bytes));
    }
    objects.sort();
    objects
}

#[tokio::test]
async fn a_retry_never_writes_to_an_attempt_whose_publish_lands_late() {
    for publish_lands_first in [true, false] {
        let zfs = FakeZfs::new();
        let bucket = Bucket::in_memory();
        let keys = BackupKeys::derive(&[7; 32]);
        let volume = VolumeOrigin::from_bytes([1; 32]);
        let backups = VolumeBackups {
            bucket: &bucket,
            keys: &keys,
            volume,
        };
        let schedule = Schedule::FIXED;
        let start = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_765_000_000);
        let reserve = async |when: When| match backups
            .reserve(&schedule, start, when, |_| Since::Written)
            .await
            .unwrap()
        {
            Reservation::Reserved(reserved) => reserved,
            other @ (Reservation::NothingDue | Reservation::Skipped { .. }) => {
                panic!("expected a reservation, got {other:?}")
            }
        };
        let first = reserve(When::Due).await;
        let mut stream = record(TARGET, 0);
        stream.extend_from_slice(b"first");
        zfs.sends(&stream, 0);
        let chunks = send(&zfs.path(), &backups, &first, "tank/v", TARGET, None)
            .await
            .unwrap();
        let digest = backups
            .put_manifest(
                &first,
                keys.seal(&Manifest {
                    volume,
                    upload: first.upload,
                    tier: first.tier,
                    snapped: first.snapped,
                    attempt: first.attempt,
                    guid: TARGET,
                    base: None,
                    record: RecordDigest::of_body("{}"),
                    bound: 1 << 30,
                    chunks,
                })
                .unwrap(),
            )
            .await
            .unwrap();
        let first_prefix = attempt_prefix(volume, first.upload, first.attempt);
        let stored = objects(&bucket, &first_prefix).await;

        if publish_lands_first {
            backups.publish(&first, TARGET, digest).await.unwrap();
        }
        let settled = backups.retire(first.attempt).await.unwrap();
        let late = backups.publish(&first, TARGET, digest).await.unwrap();
        let second = reserve(When::Now).await;
        let mut stream = record(TARGET + 1, 0);
        stream.extend_from_slice(b"second");
        zfs.sends(&stream, 0);
        send(&zfs.path(), &backups, &second, "tank/v", TARGET + 1, None)
            .await
            .unwrap();

        assert_ne!(second.attempt, first.attempt);
        assert_eq!(objects(&bucket, &first_prefix).await, stored);
        let listed = backups.listed().await.unwrap();
        if publish_lands_first {
            assert_eq!(settled, Settled::Listed);
            assert!(listed.iter().any(|entry| entry.attempt == first.attempt));
        } else {
            assert_eq!(settled, Settled::Retired);
            assert_eq!(late, Published::Abandoned);
            assert!(listed.is_empty());
        }
    }
}

#[tokio::test]
async fn a_diff_built_on_another_snapshot_than_its_base_stores_nothing() {
    let zfs = FakeZfs::new();
    let bucket = Bucket::in_memory();
    let keys = BackupKeys::derive(&[7; 32]);
    let volume = VolumeOrigin::from_bytes([1; 32]);
    let backups = VolumeBackups {
        bucket: &bucket,
        keys: &keys,
        volume,
    };
    let reserved = reserved(None);
    let mut stream = record(TARGET, 5);
    stream.extend_from_slice(b"diff");
    zfs.sends(&stream, 0);

    let sent = send(
        &zfs.path(),
        &backups,
        &reserved,
        "tank/v",
        TARGET,
        Some(SendBase { upload: 2, guid: 4 }),
    )
    .await;

    assert!(matches!(sent, Err(UploadError::OtherBase(5))), "{sent:?}");
    assert!(
        bucket
            .list(&attempt_prefix(volume, reserved.upload, reserved.attempt))
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn a_volume_with_no_origin_mark_backs_up_only_under_its_own_name() {
    for (marked, of, listed) in [
        (None, "app_data", true),
        (None, "app_other", false),
        (Some(VolumeOrigin::from_bytes([1; 32])), "app_data", false),
    ] {
        let zfs = FakeZfs::new();
        let mut stream = record(TARGET, 0);
        stream.extend_from_slice(b"data");
        zfs.sends(&stream, 0);
        let dir = tempfile::tempdir().unwrap();
        let fake = crate::storage::test_support::FakePlugin::default();
        fake.reply(
            BACKUP_SINCE_ROUTE,
            serde_json::json!({"Ok": BackupSince { since: Vec::new() }}),
        );
        fake.reply(
            BACKUP_SNAP_ROUTE,
            serde_json::json!({"Ok": BackupSnapped {
                dataset: "tank/v".into(),
                guid: Some(SnapshotGuid::new(TARGET)),
                origin: marked,
                bound: 1 << 30,
            }}),
        );
        let (plugin, server) = fake.serve(dir.path());
        let bucket = Bucket::in_memory();
        let keys = BackupKeys::derive(&[7; 32]);
        let name = DockerVolumeName::parse("app_data").unwrap();
        let upload = Upload {
            backups: VolumeBackups {
                bucket: &bucket,
                keys: &keys,
                volume: VolumeOrigin::legacy(&DockerVolumeName::parse(of).unwrap()),
            },
            plugin: &plugin,
            zfs: &zfs.path(),
            data_dir: dir.path(),
            name: &name,
            record: RecordDigest::of_body("{}"),
        };
        let start = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_765_000_000);

        let ran = upload.run(&Schedule::FIXED, start).await;

        if listed {
            assert!(
                matches!(ran, Ok(Uploaded::Published(Published::Listed))),
                "{ran:?}"
            );
        } else {
            assert!(matches!(ran, Err(UploadError::Misplaced)), "{ran:?}");
        }
        assert_eq!(
            upload.backups.listed().await.unwrap().len(),
            usize::from(listed)
        );
        server.abort();
    }
}
