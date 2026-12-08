use std::os::unix::fs::PermissionsExt as _;

use ployz_core::backup::{BackupKeys, Tier};
use uuid::Uuid;

use super::*;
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
        guid: Some(TARGET),
    }
}

fn at(reserved: &Reserved, volume: VolumeOrigin, index: u64) -> ChunkAt {
    ChunkAt {
        volume,
        upload: reserved.upload,
        attempt: reserved.attempt,
        index,
    }
}

#[tokio::test]
async fn a_failed_send_stores_no_short_chunk_and_its_retry_rewrites_every_chunk() {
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
    let prefix = attempt_prefix(volume, reserved.upload, reserved.attempt);
    let mut short = record(TARGET, 0);
    short.extend_from_slice(b"abc");
    zfs.sends(&short, 1);

    let failed = send(&zfs.path(), &backups, &reserved, "tank/v", TARGET, None).await;

    assert!(matches!(failed, Err(UploadError::Send(_))), "{failed:?}");
    assert!(bucket.list(&prefix).await.unwrap().is_empty());

    let mut earlier = record(TARGET, 0);
    earlier.extend_from_slice(b"uvwxyz");
    let first = prefix.clone().join("00000000");
    bucket
        .put(&first, keys.seal_chunk(at(&reserved, volume, 0), &earlier))
        .await
        .unwrap();
    let mut whole = record(TARGET, 0);
    whole.extend_from_slice(b"abcdef");
    zfs.sends(&whole, 0);

    let chunks = send(&zfs.path(), &backups, &reserved, "tank/v", TARGET, None)
        .await
        .unwrap();

    assert_eq!(chunks, vec![whole.len() as u64]);
    let stored = bucket.read(&first).await.unwrap().unwrap();
    assert_eq!(
        keys.open_chunk(at(&reserved, volume, 0), &stored.bytes)
            .unwrap(),
        whole
    );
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
