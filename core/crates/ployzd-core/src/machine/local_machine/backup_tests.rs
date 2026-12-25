use ployz_core::{
    Ciphertext, DeviceKey, SealingPublicKey,
    authority::{BucketRecord, Signed, Signer, SignerKey, Timestamp, TrustedKeys},
};

use super::*;
use crate::machine::{KeyChangeHeld, RecordOwner, test_support::founder};
use crate::test_dir::TestDir;
use ployz_core::authority::KeyRef;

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

#[test]
fn backups_open_only_the_current_setting_and_never_fall_back_to_the_held_floor() {
    let key = SealingKey::generate();
    let dir = TestDir::new("backup-setting");
    std::fs::create_dir_all(&dir.0).unwrap();
    let second = signed(&record(key.public_key(), 2), &device());
    assert!(matches!(
        raise(None, &key, &dir.0),
        Err(BackupError::NoBucket)
    ));
    assert_eq!(
        raise(Some(&second), &key, &dir.0).unwrap().held.generation,
        2
    );
    assert_eq!(read_held(&dir.0).unwrap().unwrap().generation, 2);

    let third = signed(&record(key.public_key(), 3), &device());
    assert_eq!(
        raise(Some(&third), &key, &dir.0).unwrap().held.generation,
        3
    );
    assert!(matches!(
        raise(None, &key, &dir.0),
        Err(BackupError::NoBucket)
    ));
    assert!(matches!(
        raise(Some(&second), &key, &dir.0),
        Err(BackupError::Older {
            held: 3,
            offered: 2
        })
    ));
    let mut redirected = record(key.public_key(), 3);
    redirected.bucket = "elsewhere".into();
    assert!(matches!(
        raise(Some(&signed(&redirected, &device())), &key, &dir.0),
        Err(BackupError::Forked(3))
    ));
    let rotated = SealingKey::generate();
    assert!(raise(Some(&third), &rotated, &dir.0).is_err());
    assert_eq!(read_held(&dir.0).unwrap().unwrap().generation, 3);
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

fn wrapped(key: &SealingKey, generation: Option<u64>) -> KeyCopy {
    KeyCopy::Wrapped {
        backup: super::super::sealing_recovery::back_up(key, &ployz_core::RecoveryCode::generate()),
        generation,
    }
}

async fn contents(bucket: &Bucket) -> [Option<bytes::Bytes>; 2] {
    let read = |key| async move { bucket.read(&key).await.unwrap().map(|held| held.bytes) };
    [read(key_copy_key()).await, read(record_key()).await]
}

/// What Ployz 0.4 and earlier keep at `ployz/sealing-key`: a copy with no `line`.
fn copy_from_0x(key: &SealingKey) -> Vec<u8> {
    let backup =
        super::super::sealing_recovery::back_up(key, &ployz_core::RecoveryCode::generate());
    serde_json::to_vec(&serde_json::json!({
        "public_key": key.public_key(),
        "backup": backup,
        "generation": 1,
    }))
    .unwrap()
}

#[tokio::test]
async fn a_key_copy_ployz_0x_wrote_seeds_no_recovery() {
    let bucket = Bucket::in_memory();
    let key = SealingKey::generate();
    bucket
        .put(&key_copy_key(), copy_from_0x(&key))
        .await
        .unwrap();
    for _ in 0..2 {
        assert!(matches!(
            read_key_copy(&bucket).await,
            Err(BackupError::NoKeyCopyInBucket)
        ));
    }
    bucket.delete(&key_copy_key()).await.unwrap();
    let KeyCopy::Wrapped { backup, .. } = wrapped(&key, None) else {
        unreachable!()
    };
    replace_key_copy(&bucket, key.public_key(), backup.clone(), Some(1))
        .await
        .unwrap();
    let kept = read_key_copy(&bucket).await.unwrap().unwrap();
    assert_eq!((kept.public_key, kept.backup), (key.public_key(), backup));
}

#[tokio::test]
async fn a_bucket_another_cluster_holds_is_left_as_it_is() {
    let key = SealingKey::generate();
    let other = SealingKey::generate();
    let ours = signed(&record(key.public_key(), 1), &device());
    let theirs = serde_json::to_vec(&signed(&record(other.public_key(), 1), &device())).unwrap();
    let their_copy = serde_json::to_vec(&BucketKeyCopy {
        line: KeyCopyLine::V1,
        public_key: other.public_key(),
        backup: super::super::sealing_recovery::back_up(
            &other,
            &ployz_core::RecoveryCode::generate(),
        ),
        generation: 4,
    })
    .unwrap();
    let held = [
        [Some(their_copy.clone()), None],
        [Some(copy_from_0x(&key)), None],
        [Some(b"not a key copy".to_vec()), None],
        [None, Some(other.backup_keys().seal_record(&theirs))],
        [Some(their_copy), Some(theirs)],
    ];
    for written in held {
        let bucket = Bucket::in_memory();
        for (at, bytes) in [key_copy_key(), record_key()].into_iter().zip(written) {
            if let Some(bytes) = bytes {
                bucket.put(&at, bytes).await.unwrap();
            }
        }
        let before = contents(&bucket).await;
        for key_copy in [wrapped(&key, Some(9)), wrapped(&key, None)] {
            assert!(matches!(
                store_in_bucket(&bucket, &key, &ours, &key_copy).await,
                Err(BackupError::OtherCluster)
            ));
        }
        if before[0].is_some() {
            let KeyCopy::Wrapped { backup, .. } = wrapped(&key, None) else {
                unreachable!()
            };
            assert!(matches!(
                replace_key_copy(&bucket, key.public_key(), backup, Some(9)).await,
                Err(BackupError::OtherCluster)
            ));
        }
        assert_eq!(contents(&bucket).await, before);
    }
}

#[tokio::test]
async fn a_cluster_re_adds_and_retries_its_own_bucket() {
    let bucket = Bucket::in_memory();
    let key = SealingKey::generate();
    let first = signed(&record(key.public_key(), 1), &device());
    let copy = wrapped(&key, Some(1));
    store_in_bucket(&bucket, &key, &first, &copy).await.unwrap();
    assert_eq!(stored_record(&bucket, &key).await.unwrap(), first);
    let kept = contents(&bucket).await;
    store_in_bucket(&bucket, &key, &first, &copy).await.unwrap();
    assert_eq!(contents(&bucket).await, kept);

    let second = signed(&record(key.public_key(), 2), &device());
    store_in_bucket(&bucket, &key, &second, &copy)
        .await
        .unwrap();
    assert_eq!(stored_record(&bucket, &key).await.unwrap(), second);
    let kept = contents(&bucket).await;
    let third = signed(&record(key.public_key(), 3), &device());
    for stale in [wrapped(&key, Some(1)), KeyCopy::InBucket] {
        let refused = store_in_bucket(&bucket, &key, &third, &stale).await;
        if matches!(stale, KeyCopy::InBucket) {
            refused.unwrap();
            assert_eq!(stored_record(&bucket, &key).await.unwrap(), third);
        } else {
            assert!(matches!(refused, Err(BackupError::KeyCopyNewer)));
            assert_eq!(contents(&bucket).await, kept);
        }
    }

    bucket.delete(&record_key()).await.unwrap();
    store_in_bucket(&bucket, &key, &third, &copy).await.unwrap();
    assert_eq!(stored_record(&bucket, &key).await.unwrap(), third);
}

async fn raised(local: &LocalMachine) -> Result<BucketApproval, Error> {
    local
        .raise_held_bucket()
        .await
        .map(|(opened, _)| opened.held.approval)
}

async fn remove_device(local: &LocalMachine, by: &Signer) {
    let key = KeyRef::Signing {
        key: by.public().into(),
    };
    local
        .owner
        .mutate(move |store| store.remove_key(&KeyChangeHeld::for_test(), key))
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn a_server_keeps_the_bucket_it_installed_after_the_approving_device_is_removed() {
    let dir = TestDir::new("backup-installed");
    let mut store = founder(&dir.0, "entry");
    let [approver, successor, last] = [7, 8, 9].map(|seed| Signer::from_seed(&[seed; 32]));
    for signer in [&approver, &successor, &last] {
        store.approve_device(signer.public().into()).unwrap();
    }
    let local =
        LocalMachine::new(RecordOwner::spawn(store).unwrap()).without_docker_or_volume_plugin();
    let cluster = local.record().membership_cluster.unwrap();
    let held_file = dir.0.join(HELD_FILE);
    let by = |generation, signer: &Signer| {
        let mut record = record(cluster, generation);
        record.signer = SignerKey::Device(signer.public().into());
        signed(&record, signer)
    };

    let first = by(1, &approver);
    local.publish_bucket(first.clone()).await.unwrap();
    assert_eq!(raised(&local).await.unwrap(), first);
    let installed_first = std::fs::read(&held_file).unwrap();
    remove_device(&local, &approver).await;
    // This Server took `first` while its Device was trusted, so backups go on.
    assert_eq!(raised(&local).await.unwrap(), first);
    // Without that installation, `first` needs a trusted approval again.
    std::fs::remove_file(&held_file).unwrap();
    assert!(matches!(
        raised(&local).await,
        Err(Error::SettingConflict(_))
    ));
    std::fs::write(&held_file, &installed_first).unwrap();
    // The removed Device can't pick a new destination.
    assert!(local.publish_bucket(by(2, &approver)).await.is_err());
    assert_eq!(raised(&local).await.unwrap(), first);

    // A trusted successor replaces it, with `first` kept only as history.
    let second = by(2, &successor);
    local.publish_bucket(second.clone()).await.unwrap();
    assert_eq!(raised(&local).await.unwrap(), second);
    remove_device(&local, &successor).await;
    assert_eq!(raised(&local).await.unwrap(), second);
    // An older installation never stands in for the current head.
    std::fs::write(&held_file, &installed_first).unwrap();
    assert!(matches!(
        raised(&local).await,
        Err(Error::SettingConflict(_))
    ));
}

#[tokio::test]
async fn an_unreadable_backup_or_catalog_hides_and_shifts_no_other_in_the_listing() {
    use ployz_core::backup::{Catalog, CatalogEntry, Manifest, ManifestDigest, Tier};
    use uuid::Uuid;

    let bucket = Bucket::in_memory();
    let keys = SealingKey::generate().backup_keys();
    let [first, unopenable, empty, last] =
        [1, 2, 3, 4].map(|byte| VolumeOrigin::from_bytes([byte; 32]));
    let manifest_key = |volume, upload| {
        crate::bucket::attempt_prefix(volume, upload, Uuid::from_u128(upload.into()))
            .join("manifest")
    };
    for (volume, uploads, bounds) in [
        (first, 4, 100),
        (unopenable, 4, 200),
        (empty, 0, 300),
        (last, 4, 400),
    ] {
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
                chunks: vec![1],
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
async fn listings_share_one_bound_that_a_dropped_or_hung_one_gives_back() {
    let listing = || async {
        stream::iter(0..READS_AT_ONCE)
            .map(|_| in_turn(std::future::pending::<()>()))
            .buffered(READS_AT_ONCE)
            .collect::<Vec<_>>()
            .await
    };
    let waited = || async {
        let start = tokio::time::Instant::now();
        let turn = in_turn(std::future::ready(()));
        tokio::time::timeout(Duration::from_secs(60), turn)
            .await
            .unwrap();
        start.elapsed()
    };

    let dropped = tokio::time::timeout(Duration::from_secs(1), listing());
    let (dropped, waited_for_dropped) = tokio::join!(dropped, waited());
    assert!(dropped.is_err());
    assert_eq!(waited_for_dropped, Duration::from_secs(1));

    let hung = tokio::spawn(listing());
    tokio::task::yield_now().await;
    assert_eq!(waited().await, LONGEST_TURN);
    hung.abort();
}

#[tokio::test(start_paused = true)]
async fn a_listing_never_reads_the_bucket_of_another_record_or_a_stalled_one() {
    let [first, second] = ["first", "second"].map(RecordDigest::of_body);
    let bucket = async |name: &str| {
        let bucket = Bucket::in_memory();
        bucket
            .put(&record_key(), name.as_bytes().to_vec())
            .await
            .unwrap();
        bucket
    };
    let name = async |bucket: &Bucket| bucket.read(&record_key()).await.unwrap().unwrap().bytes;

    let running = shared(first, bucket("a").await);
    assert_eq!(name(&shared(first, bucket("b").await)).await, "a");
    tokio::time::advance(LONGEST_TURN).await;
    let after_a_stall = shared(first, bucket("c").await);
    assert_eq!(name(&after_a_stall).await, "c");
    let replaced = shared(second, bucket("d").await);
    assert_eq!(name(&replaced).await, "d");
    drop((running, after_a_stall));
}
