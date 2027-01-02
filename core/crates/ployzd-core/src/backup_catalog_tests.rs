use ployz_core::backup::{CatalogEntry, ManifestDigest, PendingUpload, Tier};

use super::*;

const START: u64 = 1_765_000_000;

fn keys() -> BackupKeys {
    BackupKeys::derive(&[7; 32])
}

fn reserved(reservation: Reservation) -> Reserved {
    match reservation {
        Reservation::Reserved(reserved) => reserved,
        other @ (Reservation::NothingDue | Reservation::Skipped { .. }) => {
            panic!("expected a reservation, got {other:?}")
        }
    }
}

async fn put_chunk(bucket: &Bucket, volume: VolumeOrigin, upload: u64, attempt: Uuid) {
    bucket
        .create(
            &attempt_prefix(volume, upload, attempt).join("00000000"),
            vec![1],
        )
        .await
        .unwrap();
}

async fn left(bucket: &Bucket, volume: VolumeOrigin) -> Vec<(u64, Uuid)> {
    let mut left: Vec<_> = bucket
        .list(&volume_prefix(volume))
        .await
        .unwrap()
        .iter()
        .filter_map(|key| upload_of(volume, key))
        .collect();
    left.sort();
    left
}

async fn holding(backups: &VolumeBackups<'_>, catalog: Catalog) {
    let empty = backups.read().await.unwrap();
    backups.write(&empty, &catalog).await.unwrap();
}

#[tokio::test]
async fn a_prune_drops_an_abandoned_upload_from_the_catalog_and_deletes_its_objects() {
    let bucket = Bucket::in_memory();
    let keys = keys();
    let volume = VolumeOrigin::from_bytes([1; 32]);
    let backups = VolumeBackups {
        bucket: &bucket,
        keys: &keys,
        volume,
    };
    let (kept, abandoned) = (Uuid::from_u128(1), Uuid::from_u128(2));
    let schedule = Schedule::FIXED;
    holding(
        &backups,
        Catalog {
            volume,
            next: 2,
            listed: vec![CatalogEntry {
                upload: 0,
                attempt: kept,
                manifest: ManifestDigest::of(b"full"),
                tier: Tier::Monthly,
                snapped: START,
                guid: 1,
                base: None,
                bound: 1 << 30,
            }],
            pending: vec![PendingUpload {
                upload: 1,
                started: START,
                attempt: abandoned,
            }],
        },
    )
    .await;
    put_chunk(&bucket, volume, 0, kept).await;
    put_chunk(&bucket, volume, 1, abandoned).await;

    backups
        .prune(&schedule, at(START) + schedule.abandon_after)
        .await
        .unwrap();

    assert_eq!(left(&bucket, volume).await, vec![(0, kept)]);
    let catalog = backups.read().await.unwrap().catalog;
    assert!(catalog.pending.is_empty());
    assert_eq!(catalog.listed.len(), 1);
    assert_eq!(catalog.next, 2);
}

#[tokio::test]
async fn a_sweep_takes_only_objects_the_catalog_cannot_name_again() {
    let bucket = Bucket::in_memory();
    let keys = keys();
    let volume = VolumeOrigin::from_bytes([1; 32]);
    let backups = VolumeBackups {
        bucket: &bucket,
        keys: &keys,
        volume,
    };
    let live = Uuid::from_u128(1);
    holding(
        &backups,
        Catalog {
            volume,
            next: 1,
            listed: Vec::new(),
            pending: vec![PendingUpload {
                upload: 0,
                started: START,
                attempt: live,
            }],
        },
    )
    .await;
    let replayed = Uuid::from_u128(9);
    let ahead = Uuid::from_u128(10);
    put_chunk(&bucket, volume, 0, live).await;
    put_chunk(&bucket, volume, 0, replayed).await;
    put_chunk(&bucket, volume, 1, ahead).await;

    backups.sweep().await.unwrap();

    assert_eq!(left(&bucket, volume).await, vec![(0, live), (1, ahead)]);
}

#[tokio::test]
async fn a_publish_after_a_prune_abandoned_its_reservation_is_refused_and_its_objects_go() {
    let bucket = Bucket::in_memory();
    let keys = keys();
    let volume = VolumeOrigin::from_bytes([1; 32]);
    let backups = VolumeBackups {
        bucket: &bucket,
        keys: &keys,
        volume,
    };
    let schedule = Schedule::FIXED;
    let upload = reserved(
        backups
            .reserve(&schedule, at(START), When::Due, |_| Since::Written)
            .await
            .unwrap(),
    );
    put_chunk(&bucket, volume, upload.upload, upload.attempt).await;

    backups
        .prune(&schedule, at(START) + schedule.abandon_after)
        .await
        .unwrap();

    assert_eq!(
        backups
            .publish(&upload, 1, ManifestDigest::of(b"manifest"), 1 << 30)
            .await
            .unwrap(),
        Published::Abandoned
    );
    assert!(bucket.list(&volume_prefix(volume)).await.unwrap().len() == 1);
    assert!(backups.read().await.unwrap().catalog.listed.is_empty());
}

#[tokio::test]
async fn a_published_backup_is_listed_once_and_its_diff_names_its_manifest() {
    let bucket = Bucket::in_memory();
    let keys = keys();
    let volume = VolumeOrigin::from_bytes([1; 32]);
    let backups = VolumeBackups {
        bucket: &bucket,
        keys: &keys,
        volume,
    };
    let schedule = Schedule::FIXED;
    let full = reserved(
        backups
            .reserve(&schedule, at(START), When::Due, |_| Since::Written)
            .await
            .unwrap(),
    );
    let manifest = ManifestDigest::of(b"full");
    assert_eq!(
        backups.publish(&full, 1, manifest, 1 << 30).await.unwrap(),
        Published::Listed
    );
    assert_eq!(
        backups.publish(&full, 1, manifest, 1 << 30).await.unwrap(),
        Published::Listed
    );
    let hourly = reserved(
        backups
            .reserve(&schedule, at(START) + schedule.hour, When::Due, |_| {
                Since::Written
            })
            .await
            .unwrap(),
    );
    assert_eq!(hourly.tier, Tier::Hourly);
    assert_eq!(
        hourly.base,
        Some(Base {
            upload: full.upload,
            manifest,
            guid: 1,
        })
    );
    let listed = backups.listed().await.unwrap();
    let bounds: Vec<_> = listed.iter().map(|entry| entry.bound).collect();
    assert_eq!(bounds, [1 << 30]);
}

#[tokio::test]
async fn back_up_now_takes_an_hourly_before_one_is_due_unless_nothing_was_written() {
    let bucket = Bucket::in_memory();
    let keys = keys();
    let volume = VolumeOrigin::from_bytes([1; 32]);
    let backups = VolumeBackups {
        bucket: &bucket,
        keys: &keys,
        volume,
    };
    let schedule = Schedule::FIXED;
    let full = reserved(
        backups
            .reserve(&schedule, at(START), When::Due, |_| Since::Written)
            .await
            .unwrap(),
    );
    backups
        .publish(&full, 1, ManifestDigest::of(b"full"), 1 << 30)
        .await
        .unwrap();
    let soon = at(START + 60);
    assert_eq!(
        backups
            .reserve(&schedule, soon, When::Due, |_| Since::Written)
            .await
            .unwrap(),
        Reservation::NothingDue
    );
    assert_eq!(
        backups
            .reserve(&schedule, soon, When::Now, |_| Since::Quiet)
            .await
            .unwrap(),
        Reservation::Skipped { snapped: START }
    );
    let now = reserved(
        backups
            .reserve(&schedule, soon, When::Now, |_| Since::Written)
            .await
            .unwrap(),
    );
    assert_eq!(now.tier, Tier::Hourly);
    assert_eq!(now.base.map(|base| base.upload), Some(full.upload));
}

#[tokio::test]
async fn a_resumed_upload_never_replaces_the_manifest_its_listed_attempt_names() {
    let bucket = Bucket::in_memory();
    let keys = keys();
    let volume = VolumeOrigin::from_bytes([1; 32]);
    let backups = VolumeBackups {
        bucket: &bucket,
        keys: &keys,
        volume,
    };
    let schedule = Schedule::FIXED;
    let full = reserved(
        backups
            .reserve(&schedule, at(START), When::Due, |_| Since::Written)
            .await
            .unwrap(),
    );
    let manifest = |chunks: Vec<u64>| {
        keys.seal(&Manifest {
            volume,
            upload: full.upload,
            tier: full.tier,
            snapped: full.snapped,
            attempt: full.attempt,
            guid: 1,
            base: None,
            record: ployz_core::authority::RecordDigest::of_body("{}"),
            bound: 1 << 30,
            chunks,
        })
        .unwrap()
    };
    let published = manifest(vec![64]);
    let digest = backups
        .put_manifest(&full, published.clone())
        .await
        .unwrap();
    assert_eq!(
        backups
            .put_manifest(&full, published.clone())
            .await
            .unwrap(),
        digest
    );
    assert!(matches!(
        backups.put_manifest(&full, manifest(vec![65])).await,
        Err(CatalogError::ManifestDiffers)
    ));
    backups.publish(&full, 1, digest, 1 << 30).await.unwrap();
    assert_eq!(
        backups.standing(full.attempt).await.unwrap(),
        Standing::Listed(digest)
    );

    assert_eq!(
        backups
            .put_manifest(&full, manifest(vec![65]))
            .await
            .unwrap(),
        digest
    );
    let key = attempt_prefix(volume, full.upload, full.attempt).join("manifest");
    assert_eq!(
        bucket.read(&key).await.unwrap().unwrap().bytes.as_ref(),
        published.as_slice()
    );
}

#[tokio::test]
async fn a_volume_moved_to_another_bucket_never_reuses_the_name_of_a_snapshot_it_still_holds() {
    let keys = keys();
    let (first, second) = (Bucket::in_memory(), Bucket::in_memory());
    let mut names = Vec::new();
    for (bucket, later) in [
        (&first, 0),
        (&second, 5),
        (&first, 6),
        (&first, 7),
        (&second, 8),
    ] {
        let backups = VolumeBackups {
            bucket,
            keys: &keys,
            volume: VolumeOrigin::from_bytes([1; 32]),
        };
        let reservation = backups
            .reserve(
                &Schedule::FIXED,
                at(START) + Duration::from_millis(later),
                When::Now,
                |_| Since::Written,
            )
            .await
            .unwrap();
        names.push(crate::backup_upload::snapshot_of(
            reserved(reservation).upload,
        ));
    }
    let distinct: std::collections::BTreeSet<_> = names.iter().collect();
    assert_eq!(distinct.len(), names.len(), "{names:?}");
}
