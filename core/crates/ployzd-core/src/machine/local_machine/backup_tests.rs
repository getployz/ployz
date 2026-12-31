use ployz_core::{
    Ciphertext, DeviceKey, SealingPublicKey,
    authority::{BucketRecord, Signed, Signer, SignerKey, Timestamp, TrustedKeys},
};

use super::*;
use crate::test_dir::TestDir;

fn device() -> Signer {
    Signer::from_seed(&[7; 32])
}

fn trusted() -> TrustedKeys {
    TrustedKeys::new(vec![DeviceKey::from(device().public())], vec![], [])
}

fn credentials(cluster: SealingPublicKey, purpose: PlatformPurpose) -> Ciphertext {
    ployz_core::seal_platform(
        &cluster,
        purpose,
        br#"{"access_key_id":"id","secret_access_key":"secret"}"#,
    )
    .unwrap()
}

fn record(cluster: SealingPublicKey, generation: u64) -> BucketRecord {
    BucketRecord {
        cluster,
        generation,
        endpoint: "https://account.r2.cloudflarestorage.com".parse().unwrap(),
        bucket: "backups".into(),
        region: "auto".into(),
        credentials: credentials(cluster, PlatformPurpose::BackupBucket),
        issued_at: Timestamp::now(),
        signer: SignerKey::Device(device().public().into()),
    }
}

fn signed(record: &BucketRecord, by: &Signer) -> BucketApproval {
    BucketApproval::Signed(Signed::sign(record, by).unwrap())
}

fn offer(
    key: &SealingKey,
    approval: &BucketApproval,
    held: Option<&HeldBucket>,
) -> Result<(Accept, Opened), BackupError> {
    take_offer(
        approval,
        &BucketFacts {
            cluster: Some(key.public_key()),
            trusted: &trusted(),
        },
        key,
        held,
    )
}

#[test]
fn a_server_takes_a_bucket_its_own_key_approved_and_opens_its_credentials() {
    let key = SealingKey::generate();
    let (accept, opened) =
        offer(&key, &signed(&record(key.public_key(), 1), &device()), None).unwrap();
    assert_eq!(accept, Accept::Take);
    assert_eq!(opened.held.generation, 1);
}

#[test]
fn a_bucket_stays_in_use_after_its_signer_is_removed() {
    let key = SealingKey::generate();
    let approval = signed(&record(key.public_key(), 1), &device());
    let (_, opened) = offer(&key, &approval, None).unwrap();
    let held = opened.held;

    assert!(matches!(
        take_installed(&held.approval, &key, Some(&held)),
        Ok((Accept::Same, _))
    ));
    assert!(matches!(
        take_offer(
            &signed(&record(key.public_key(), 2), &device()),
            &BucketFacts {
                cluster: Some(key.public_key()),
                trusted: &TrustedKeys::new(vec![], vec![], []),
            },
            &key,
            Some(&held),
        ),
        Err(BackupError::Refused(_))
    ));
}

#[test]
fn a_bucket_record_no_trusted_key_signed_is_refused() {
    let key = SealingKey::generate();
    let stranger = Signer::from_seed(&[42; 32]);
    let mut record = record(key.public_key(), 1);
    record.signer = SignerKey::Device(stranger.public().into());
    assert!(matches!(
        offer(&key, &signed(&record, &stranger), None),
        Err(BackupError::Refused(_))
    ));
}

#[test]
fn a_bucket_record_for_another_cluster_is_refused() {
    let key = SealingKey::generate();
    let other = SealingKey::generate().public_key();
    let mut record = record(key.public_key(), 1);
    record.cluster = other;
    assert!(matches!(
        offer(&key, &signed(&record, &device()), None),
        Err(BackupError::Refused(_))
    ));
}

#[test]
fn a_bucket_whose_credentials_dont_open_here_is_refused() {
    let key = SealingKey::generate();
    for credentials in [
        credentials(
            SealingKey::generate().public_key(),
            PlatformPurpose::BackupBucket,
        ),
        credentials(key.public_key(), PlatformPurpose::PrivateAccess),
        ployz_core::seal_platform(
            &key.public_key(),
            PlatformPurpose::BackupBucket,
            b"not credentials",
        )
        .unwrap(),
        ployz_core::seal_platform(
            &key.public_key(),
            PlatformPurpose::BackupBucket,
            br#"{"access_key_id":"","secret_access_key":"secret"}"#,
        )
        .unwrap(),
    ] {
        let mut record = record(key.public_key(), 1);
        record.credentials = credentials;
        assert!(matches!(
            offer(&key, &signed(&record, &device()), None),
            Err(BackupError::Credentials)
        ));
    }
}

#[test]
fn a_bucket_at_a_plain_http_endpoint_is_refused() {
    let key = SealingKey::generate();
    let mut record = record(key.public_key(), 1);
    record.endpoint = "http://account.r2.cloudflarestorage.com".parse().unwrap();
    assert!(matches!(
        offer(&key, &signed(&record, &device()), None),
        Err(BackupError::Insecure(_))
    ));
}

#[test]
fn the_held_generation_survives_a_restart_and_refuses_an_older_or_forked_record() {
    let key = SealingKey::generate();
    let dir = TestDir::new("backup-bucket");
    std::fs::create_dir_all(&dir.0).unwrap();
    let (_, newer) = offer(&key, &signed(&record(key.public_key(), 3), &device()), None).unwrap();
    keep_held(&dir.0, &newer.held).unwrap();

    let held = read_held(&dir.0).unwrap().unwrap();
    let older = signed(&record(key.public_key(), 2), &device());
    assert!(matches!(
        offer(&key, &older, Some(&held)),
        Err(BackupError::Older {
            held: 3,
            offered: 2
        })
    ));
    let mut fork = record(key.public_key(), 3);
    fork.bucket = "elsewhere".into();
    assert!(matches!(
        offer(&key, &signed(&fork, &device()), Some(&held)),
        Err(BackupError::Forked(3))
    ));
    assert!(matches!(
        offer(&key, &held.approval, Some(&held)),
        Ok((Accept::Same, _))
    ));
}

#[tokio::test]
async fn a_bucket_takes_only_a_copy_of_its_own_sealing_key() {
    let bucket = Bucket::in_memory();
    let key = SealingKey::generate();
    assert!(matches!(
        keep_key_copy_in(&bucket, key.public_key(), &KeyCopy::InBucket).await,
        Err(BackupError::NoKeyCopyInBucket)
    ));
    let other = SealingKey::generate();
    let backup =
        super::super::sealing_recovery::back_up(&other, &ployz_core::RecoveryCode::generate());
    keep_key_copy_in(
        &bucket,
        other.public_key(),
        &KeyCopy::Wrapped {
            backup,
            generation: Some(1),
        },
    )
    .await
    .unwrap();
    assert!(matches!(
        keep_key_copy_in(&bucket, key.public_key(), &KeyCopy::InBucket).await,
        Err(BackupError::NoKeyCopyInBucket)
    ));
    keep_key_copy_in(&bucket, other.public_key(), &KeyCopy::InBucket)
        .await
        .unwrap();
    assert_eq!(
        read_key_copy(&bucket).await.unwrap().unwrap().public_key,
        other.public_key()
    );
}

#[tokio::test]
async fn a_rotation_whose_reply_arrives_late_leaves_the_newer_copy_in_the_bucket() {
    let bucket = Bucket::in_memory();
    let key = SealingKey::generate();
    let wrapped =
        || super::super::sealing_recovery::back_up(&key, &ployz_core::RecoveryCode::generate());
    let (first, second) = (wrapped(), wrapped());
    replace_key_copy(&bucket, key.public_key(), second.clone(), Some(2))
        .await
        .unwrap();
    assert!(matches!(
        replace_key_copy(&bucket, key.public_key(), first, Some(1)).await,
        Err(BackupError::KeyCopyNewer)
    ));
    replace_key_copy(&bucket, key.public_key(), second.clone(), Some(2))
        .await
        .unwrap();
    let kept = read_key_copy(&bucket).await.unwrap().unwrap();
    assert_eq!((kept.backup, kept.generation), (second, 2));
    let made_here = wrapped();
    keep_key_copy_in(
        &bucket,
        key.public_key(),
        &KeyCopy::Wrapped {
            backup: made_here.clone(),
            generation: None,
        },
    )
    .await
    .unwrap();
    let kept = read_key_copy(&bucket).await.unwrap().unwrap();
    assert_eq!((kept.backup, kept.generation), (made_here, 3));
}

#[tokio::test]
async fn only_a_record_this_cluster_stored_is_adopted_from_the_bucket() {
    let bucket = Bucket::in_memory();
    let key = SealingKey::generate();
    assert!(matches!(
        stored_record(&bucket, &key).await,
        Err(BackupError::NotThisCluster)
    ));
    let theirs = signed(&record(key.public_key(), 3), &Signer::from_seed(&[9; 32]));
    let unsealed = serde_json::to_vec(&theirs).unwrap();
    bucket.put(&record_key(), unsealed.clone()).await.unwrap();
    assert!(matches!(
        stored_record(&bucket, &key).await,
        Err(BackupError::NotThisCluster)
    ));
    let other = SealingKey::generate();
    bucket
        .put(&record_key(), other.backup_keys().seal_record(&unsealed))
        .await
        .unwrap();
    assert!(matches!(
        stored_record(&bucket, &key).await,
        Err(BackupError::NotThisCluster)
    ));
    let mut sealed_elsewhere = record(key.public_key(), 3);
    sealed_elsewhere.credentials = credentials(other.public_key(), PlatformPurpose::BackupBucket);
    let elsewhere = serde_json::to_vec(&signed(&sealed_elsewhere, &device())).unwrap();
    bucket
        .put(&record_key(), key.backup_keys().seal_record(&elsewhere))
        .await
        .unwrap();
    assert!(matches!(
        stored_record(&bucket, &key).await,
        Err(BackupError::NotThisCluster)
    ));
    bucket
        .put(&record_key(), key.backup_keys().seal_record(&unsealed))
        .await
        .unwrap();
    assert_eq!(stored_record(&bucket, &key).await.unwrap(), theirs);
}

#[test]
fn a_volumes_failure_stays_until_a_backup_lands_or_nothing_is_left_to_back_up() {
    let volume = VolumeOrigin::from_bytes([7; 32]);
    let name = DockerVolumeName::parse("shop-production_vol-1").unwrap();
    let mut failed = Vec::new();
    let mut run = |uploaded: Result<Uploaded, UploadError>| {
        if let Some(tried) = tried(&uploaded) {
            note(&mut failed, volume, &name, SystemTime::UNIX_EPOCH, tried);
        }
        failed.len()
    };

    assert_eq!(run(Err(UploadError::Misplaced)), 1);
    assert_eq!(run(Ok(Uploaded::NothingDue)), 1);
    assert_eq!(run(Ok(Uploaded::Published(Published::Listed))), 0);
    for dropped in [
        Uploaded::PoolFull,
        Uploaded::BaseElsewhere,
        Uploaded::Published(Published::BaseGone),
        Uploaded::Published(Published::Abandoned),
    ] {
        assert_eq!(run(Ok(dropped)), 1);
        assert_eq!(run(Ok(Uploaded::Quiet)), 0);
    }
}

fn manifest_key(volume: VolumeOrigin, upload: u64) -> object_store::path::Path {
    crate::bucket::attempt_prefix(volume, upload, uuid::Uuid::from_u128(upload.into()))
        .join("manifest")
}

async fn store_backups(
    bucket: &Bucket,
    keys: &BackupKeys,
    volume: VolumeOrigin,
    uploads: u64,
    bounds: u64,
    first_chunks: usize,
) {
    use ployz_core::backup::{Catalog, CatalogEntry, Manifest, ManifestDigest, Tier};
    use uuid::Uuid;

    let mut listed = Vec::new();
    for upload in 0..uploads {
        let manifest = Manifest {
            volume,
            upload,
            tier: Tier::Monthly,
            snapped: 1_765_000_000 + upload / 2,
            attempt: Uuid::from_u128(upload.into()),
            guid: upload + 1,
            base: None,
            record: RecordDigest::of_body("{}"),
            bound: bounds + upload,
            chunks: vec![1; if upload == 0 { first_chunks } else { 1 }],
        };
        let sealed = keys.seal(&manifest).unwrap();
        listed.push(CatalogEntry {
            upload,
            attempt: manifest.attempt,
            manifest: ManifestDigest::of(&sealed),
            tier: manifest.tier,
            snapped: manifest.snapped,
            guid: manifest.guid,
            base: None,
        });
        bucket
            .put(&manifest_key(volume, upload), sealed)
            .await
            .unwrap();
    }
    let catalog = Catalog {
        volume,
        next: uploads,
        listed,
        pending: Vec::new(),
    };
    let sealed = keys.seal(&catalog).unwrap();
    bucket
        .put(&crate::bucket::catalog_key(volume), sealed)
        .await
        .unwrap();
}

#[tokio::test]
async fn an_unreadable_backup_or_catalog_hides_and_shifts_no_other_in_the_listing() {
    let bucket = Bucket::in_memory();
    let keys = SealingKey::generate().backup_keys();
    let [first, unopenable, empty, last] =
        [1, 2, 3, 4].map(|byte| VolumeOrigin::from_bytes([byte; 32]));
    for (volume, uploads, bounds) in [
        (first, 4, 100),
        (unopenable, 4, 200),
        (empty, 0, 300),
        (last, 4, 400),
    ] {
        store_backups(&bucket, &keys, volume, uploads, bounds, 1).await;
    }
    bucket.delete(&manifest_key(first, 0)).await.unwrap();
    bucket
        .put(&manifest_key(first, 2), b"corrupt".to_vec())
        .await
        .unwrap();
    bucket
        .put(&crate::bucket::catalog_key(unopenable), b"corrupt".to_vec())
        .await
        .unwrap();

    let listed: Vec<_> = listed_volumes(&bucket, &keys)
        .await
        .unwrap()
        .into_iter()
        .map(|BucketVolume { volume, backups }| {
            let backups: Vec<_> = backups
                .iter()
                .map(|backup| (backup.upload, backup.bound))
                .collect();
            (volume, backups)
        })
        .collect();
    assert_eq!(
        listed,
        [
            (first, vec![(3, 103), (1, 101)]),
            (empty, vec![]),
            (last, vec![(2, 402), (3, 403), (0, 400), (1, 401)]),
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn a_listing_takes_as_long_as_the_bucket_keeps_answering() {
    let keys = SealingKey::generate().backup_keys();
    let volume = VolumeOrigin::from_bytes([1; 32]);
    let backups = async |each, byte, first_chunks| {
        let bucket = Bucket::in_memory_reading_in(each, byte);
        store_backups(&bucket, &keys, volume, 24, 100, first_chunks).await;
        let listed = listed_volumes(&bucket, &keys).await?;
        Ok::<_, BucketError>(
            listed
                .iter()
                .map(|volume| volume.backups.len())
                .sum::<usize>(),
        )
    };
    let [steady, silent] = [3, 60].map(Duration::from_secs);

    assert_eq!(backups(steady, Duration::ZERO, 1).await.unwrap(), 24);
    let slow_first = backups(steady, Duration::from_micros(500), 8000).await;
    assert_eq!(slow_first.unwrap(), 24);
    assert!(matches!(
        backups(silent, Duration::ZERO, 1).await,
        Err(BucketError::Unanswered)
    ));
}
