use futures_util::TryStreamExt as _;
use ployz_core::{
    authority::RecordDigest,
    backup::{Base, Catalog, Tier},
};
use uuid::Uuid;

use super::*;
use crate::bucket::catalog_key;

fn volume() -> VolumeOrigin {
    VolumeOrigin::from_bytes([1; 32])
}

fn keys() -> Arc<BackupKeys> {
    Arc::new(BackupKeys::derive(&[7; 32]))
}

struct Written {
    entry: CatalogEntry,
    manifest: Manifest,
    sealed: Vec<u8>,
}

/// Backup `upload` of `chunks`, sealed and stored, built on `base` when it is a diff.
async fn write(
    bucket: &Bucket,
    keys: &BackupKeys,
    upload: u64,
    guid: u64,
    base: Option<&Written>,
    chunks: &[&[u8]],
) -> Written {
    let attempt = Uuid::from_u128(u128::from(upload) + 100);
    let prefix = attempt_prefix(volume(), upload, attempt);
    for (index, chunk) in chunks.iter().enumerate() {
        let at = ChunkAt {
            volume: volume(),
            upload,
            attempt,
            index: index as u64,
        };
        bucket
            .put(
                &prefix.clone().join(format!("{index:08}")),
                keys.seal_chunk(at, chunk),
            )
            .await
            .unwrap();
    }
    let manifest = Manifest {
        volume: volume(),
        upload,
        tier: Tier::Hourly,
        snapped: 1_765_000_000 + upload,
        attempt,
        guid,
        base: base.map(|base| Base {
            upload: base.entry.upload,
            manifest: base.entry.manifest,
            guid: base.manifest.guid,
        }),
        record: RecordDigest::of_body("{}"),
        bound: 1 << 30,
        chunks: chunks.iter().map(|chunk| chunk.len() as u64).collect(),
    };
    let sealed = keys.seal(&manifest).unwrap();
    bucket
        .put(&prefix.join("manifest"), sealed.clone())
        .await
        .unwrap();
    Written {
        entry: CatalogEntry {
            upload,
            attempt,
            manifest: ManifestDigest::of(&sealed),
            tier: Tier::Hourly,
            snapped: manifest.snapped,
            guid,
            base: base.map(|base| base.entry.upload),
        },
        manifest,
        sealed,
    }
}

async fn list(bucket: &Bucket, keys: &BackupKeys, written: &[&Written]) {
    let catalog = Catalog {
        volume: volume(),
        next: 10,
        listed: written.iter().map(|written| written.entry).collect(),
        pending: Vec::new(),
    };
    bucket
        .put(&catalog_key(volume()), keys.seal(&catalog).unwrap())
        .await
        .unwrap();
}

async fn restored(
    bucket: &Bucket,
    keys: &Arc<BackupKeys>,
    chain: &[Manifest],
) -> Result<Vec<u8>, RestoreError> {
    let mut all = Vec::new();
    for manifest in chain {
        let chunks: Vec<Bytes> = stream(bucket.clone(), Arc::clone(keys), volume(), manifest)
            .try_collect()
            .await?;
        all.extend(chunks.concat());
    }
    Ok(all)
}

#[tokio::test]
async fn a_diff_restores_through_its_full_backup_first() {
    let (bucket, keys) = (Bucket::in_memory(), keys());
    let full = write(&bucket, &keys, 1, 11, None, &[b"full-a", b"full-b"]).await;
    let diff = write(&bucket, &keys, 2, 12, Some(&full), &[b"diff"]).await;
    list(&bucket, &keys, &[&full, &diff]).await;
    let backups = VolumeBackups {
        bucket: &bucket,
        keys: &keys,
        volume: volume(),
    };
    let chain = chain(&backups, diff.entry.manifest).await.unwrap();
    assert_eq!(chain, vec![full.manifest, diff.manifest]);
    assert_eq!(
        restored(&bucket, &keys, &chain).await.unwrap(),
        b"full-afull-bdiff"
    );
}

#[tokio::test]
async fn a_chain_refuses_a_parent_its_diff_does_not_name() {
    let (bucket, keys) = (Bucket::in_memory(), keys());
    let full = write(&bucket, &keys, 1, 11, None, &[b"full"]).await;
    let diff = write(&bucket, &keys, 2, 12, Some(&full), &[b"diff"]).await;
    let other = Manifest {
        chunks: vec![9],
        ..full.manifest.clone()
    };
    bucket
        .put(
            &attempt_prefix(volume(), 1, full.entry.attempt).join("manifest"),
            keys.seal(&other).unwrap(),
        )
        .await
        .unwrap();
    list(&bucket, &keys, &[&full, &diff]).await;
    let backups = VolumeBackups {
        bucket: &bucket,
        keys: &keys,
        volume: volume(),
    };
    assert!(matches!(
        chain(&backups, diff.entry.manifest).await,
        Err(RestoreError::Refused {
            upload: 1,
            cause: OpenFailed::NotTheBase
        })
    ));
}

#[tokio::test]
async fn a_chain_refuses_a_parent_of_another_snapshot() {
    let (bucket, keys) = (Bucket::in_memory(), keys());
    let full = write(&bucket, &keys, 1, 11, None, &[b"full"]).await;
    let mut diff = write(&bucket, &keys, 2, 12, Some(&full), &[b"diff"]).await;
    diff.manifest.base = diff.manifest.base.map(|base| Base { guid: 99, ..base });
    diff.sealed = keys.seal(&diff.manifest).unwrap();
    diff.entry.manifest = ManifestDigest::of(&diff.sealed);
    bucket
        .put(
            &attempt_prefix(volume(), 2, diff.entry.attempt).join("manifest"),
            diff.sealed.clone(),
        )
        .await
        .unwrap();
    list(&bucket, &keys, &[&full, &diff]).await;
    let backups = VolumeBackups {
        bucket: &bucket,
        keys: &keys,
        volume: volume(),
    };
    assert!(matches!(
        chain(&backups, diff.entry.manifest).await,
        Err(RestoreError::Refused {
            upload: 1,
            cause: OpenFailed::NotTheBase
        })
    ));
}

#[tokio::test]
async fn a_restore_refuses_a_forged_or_moved_chunk() {
    let (bucket, keys) = (Bucket::in_memory(), keys());
    let full = write(&bucket, &keys, 1, 11, None, &[b"first", b"second"]).await;
    list(&bucket, &keys, &[&full]).await;
    let backups = VolumeBackups {
        bucket: &bucket,
        keys: &keys,
        volume: volume(),
    };
    let chain = chain(&backups, full.entry.manifest).await.unwrap();
    let prefix = attempt_prefix(volume(), 1, full.entry.attempt);
    let first = bucket
        .read(&prefix.clone().join("00000000"))
        .await
        .unwrap()
        .unwrap();
    bucket
        .put(&prefix.clone().join("00000001"), first.bytes.to_vec())
        .await
        .unwrap();
    assert!(matches!(
        restored(&bucket, &keys, &chain).await,
        Err(RestoreError::Refused {
            upload: 1,
            cause: OpenFailed::Forged
        })
    ));
    let mut flipped = first.bytes.to_vec();
    if let Some(last) = flipped.last_mut() {
        *last ^= 1;
    }
    bucket.put(&prefix.join("00000000"), flipped).await.unwrap();
    assert!(matches!(
        restored(&bucket, &keys, &chain).await,
        Err(RestoreError::Refused {
            upload: 1,
            cause: OpenFailed::Forged
        })
    ));
}

#[tokio::test]
async fn a_chain_refuses_a_manifest_the_catalog_does_not_list() {
    let (bucket, keys) = (Bucket::in_memory(), keys());
    let full = write(&bucket, &keys, 1, 11, None, &[b"full"]).await;
    let swapped = write(&bucket, &keys, 5, 11, None, &[b"swapped"]).await;
    list(&bucket, &keys, &[&full]).await;
    bucket
        .put(
            &attempt_prefix(volume(), 1, full.entry.attempt).join("manifest"),
            swapped.sealed,
        )
        .await
        .unwrap();
    let backups = VolumeBackups {
        bucket: &bucket,
        keys: &keys,
        volume: volume(),
    };
    assert!(matches!(
        chain(&backups, full.entry.manifest).await,
        Err(RestoreError::Refused {
            upload: 1,
            cause: OpenFailed::Forged
        })
    ));
    assert!(matches!(
        chain(&backups, swapped.entry.manifest).await,
        Err(RestoreError::Gone)
    ));
}
