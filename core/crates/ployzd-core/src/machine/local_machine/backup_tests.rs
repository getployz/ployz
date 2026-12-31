use ployz_core::{
    Ciphertext, DeviceKey, SealingPublicKey,
    authority::{BucketRecord, Signed, Signer, SignerKey, Timestamp, TrustedKeys},
};

use super::*;
use crate::machine::{KeyChangeHeld, RecordOwner, test_support::founder};
use crate::test_dir::TestDir;
use ployz_core::authority::{BackupApproval, KeyRef};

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

fn floor(data_dir: &Path) -> HeldBucket {
    let place = record(SealingKey::generate().public_key(), 1).place();
    read_held(data_dir).unwrap().bucket(&place).unwrap().clone()
}

#[test]
fn the_held_generation_survives_a_restart_and_refuses_an_older_or_forked_record() {
    let key = SealingKey::generate();
    let dir = TestDir::new("backup-bucket");
    std::fs::create_dir_all(&dir.0).unwrap();
    let (_, newer) = offer(&key, &signed(&record(key.public_key(), 3), &device()), None).unwrap();
    let mut floors = TakenWhileTrusted::default();
    floors.keep(newer.held);
    keep_held(&dir.0, &floors).unwrap();

    let held = floor(&dir.0);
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
async fn backups_open_only_the_current_setting_and_never_fall_back_to_the_held_floor() {
    let dir = TestDir::new("backup-setting");
    let mut store = founder(&dir.0, "entry");
    store.approve_device(device().public().into()).unwrap();
    let local =
        LocalMachine::new(RecordOwner::spawn(store).unwrap()).without_docker_or_volume_plugin();
    let key = local.sealing_for_backups().unwrap();
    let approvals = [1, 2, 3].map(|at| signed(&record(key.public_key(), at), &device()));
    let hold = |approval: &BucketApproval| {
        let mut held = TakenWhileTrusted::default();
        held.keep(offer(&key, approval, None).unwrap().1.held);
        keep_held(&dir.0, &held).unwrap();
    };
    let [first, second, third] = &approvals;

    assert!(matches!(
        raised(&local).await,
        Err(Error::Backup(BackupError::NoBucket))
    ));
    hold(first);
    assert!(matches!(
        raised(&local).await,
        Err(Error::Backup(BackupError::NoBucket))
    ));
    local.publish_bucket(second.clone()).await.unwrap();
    assert_eq!(raised(&local).await.unwrap(), *second);
    assert_eq!(floor(&dir.0).generation, 2);

    let rotated = local.raise(SealingKey::generate()).unwrap();
    assert!(rotated.usable().next().is_none());
    assert_eq!(floor(&dir.0).generation, 2);

    hold(&signed(&record(key.public_key(), 2), &device()));
    assert!(matches!(
        raised(&local).await,
        Err(Error::Backup(BackupError::Forked(2)))
    ));
    hold(third);
    assert!(matches!(
        raised(&local).await,
        Err(Error::Backup(BackupError::Older {
            held: 3,
            offered: 2
        }))
    ));
    assert_eq!(floor(&dir.0).generation, 3);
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
    let buckets = local.raise_held_buckets().await?;
    let [(_, opened)] =
        <[_; 1]>::try_from(buckets.opened).map_err(|_| Error::from(BackupError::NoBucket))?;
    opened.map(|opened| opened.held.approval)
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

fn cluster_of(dir: &TestDir, signers: &[&Signer]) -> LocalMachine {
    let mut store = founder(&dir.0, "entry");
    for signer in signers {
        store.approve_device(signer.public().into()).unwrap();
    }
    LocalMachine::new(RecordOwner::spawn(store).unwrap()).without_docker_or_volume_plugin()
}

fn place(bucket: &str) -> BucketPlace {
    BucketPlace {
        endpoint: "https://account.r2.cloudflarestorage.com".parse().unwrap(),
        bucket: bucket.into(),
    }
}

async fn add_bucket(local: &LocalMachine, name: &str, by: &Signer, sealed_to: SealingPublicKey) {
    let cluster = local.record().membership_cluster.unwrap();
    let mut record = record(cluster, 1);
    record.bucket = name.into();
    record.credentials = credentials(sealed_to, PlatformPurpose::BackupBucket);
    record.signer = SignerKey::Device(by.public().into());
    local.publish_bucket(signed(&record, by)).await.unwrap();
}

fn origin(byte: u8) -> VolumeOrigin {
    VolumeOrigin::from_bytes([byte; 32])
}

fn volumes(origins: &[u8], bucket: Option<&str>) -> BackupEdit {
    BackupEdit::Volumes {
        volumes: (origins.iter())
            .map(|byte| NamedOrigin {
                volume: origin(*byte),
                namespace: ployz_core::Namespace::parse("app").unwrap(),
                name: format!("data{byte}"),
            })
            .collect(),
        bucket: bucket.map(place),
    }
}

fn choice(local: &LocalMachine, generation: u64, edit: BackupEdit, by: &Signer) -> BackupApproval {
    let change = ployz_core::authority::BackupChange {
        cluster: local.record().membership_cluster.unwrap(),
        generation,
        edit,
        issued_at: Timestamp::now(),
        signer: SignerKey::Device(by.public().into()),
    };
    BackupApproval::Signed(Signed::sign(&change, by).unwrap())
}

async fn choose(local: &LocalMachine, approval: BackupApproval) -> Result<(), BackupError> {
    let changed = local
        .change_backups(ChangeBackupsRequest { approval })
        .await;
    changed.map(|_| ()).map_err(|error| {
        let Error::Backup(refused) = error else {
            panic!("{error}");
        };
        refused
    })
}

async fn bucket_of(local: &LocalMachine, byte: u8) -> Option<BucketPlace> {
    let buckets = local.raise_held_buckets().await.unwrap();
    buckets.of(&origin(byte)).cloned()
}

#[tokio::test]
async fn a_bucket_backs_up_only_the_volumes_a_trusted_person_put_there() {
    let dir = TestDir::new("backup-choices");
    let local = cluster_of(&dir, &[&device()]);
    let key = local.sealing_for_backups().unwrap().public_key();
    add_bucket(&local, "a", &device(), key).await;
    add_bucket(&local, "b", &device(), key).await;
    let by = &device();
    assert_eq!(bucket_of(&local, 1).await, None);

    let to_a = choice(&local, 5, volumes(&[1, 2], Some("a")), by);
    choose(&local, to_a.clone()).await.unwrap();
    choose(&local, to_a.clone()).await.unwrap();
    assert_eq!(bucket_of(&local, 1).await, Some(place("a")));
    assert_eq!(bucket_of(&local, 2).await, Some(place("a")));
    assert_eq!(bucket_of(&local, 3).await, None);

    let stranger = Signer::from_seed(&[42; 32]);
    let elsewhere = choice(&local, 6, volumes(&[1], Some("b")), &stranger);
    assert!(matches!(
        choose(&local, elsewhere).await,
        Err(BackupError::ChangeRefused(_))
    ));
    let nowhere = choice(&local, 6, volumes(&[1], Some("c")), by);
    assert!(matches!(
        choose(&local, nowhere).await,
        Err(BackupError::UnknownBucket(_))
    ));
    let many: Vec<u8> = (1..=250).collect();
    let mut sizeable = volumes(&many, Some("a"));
    if let BackupEdit::Volumes { volumes, .. } = &mut sizeable {
        for named in volumes {
            named.name = "n".repeat(200);
        }
    }
    assert!(matches!(
        choose(&local, choice(&local, 6, sizeable, by)).await,
        Err(BackupError::TooManyVolumes)
    ));

    choose(&local, choice(&local, 7, volumes(&[1], Some("b")), by))
        .await
        .unwrap();
    choose(&local, choice(&local, 8, volumes(&[2], None), by))
        .await
        .unwrap();
    for (generation, edit) in [(6, volumes(&[1], Some("a"))), (8, volumes(&[2], Some("a")))] {
        assert!(matches!(
            choose(&local, choice(&local, generation, edit, by)).await,
            Err(BackupError::ChangeOlder)
        ));
    }
    choose(&local, to_a).await.unwrap();
    assert_eq!(bucket_of(&local, 1).await, Some(place("b")));
    assert_eq!(bucket_of(&local, 2).await, None);
}

#[tokio::test]
async fn a_bucket_in_use_stays_until_nothing_is_backed_up_to_it() {
    let dir = TestDir::new("backup-remove-bucket");
    let local = cluster_of(&dir, &[&device()]);
    let key = local.sealing_for_backups().unwrap().public_key();
    add_bucket(&local, "a", &device(), key).await;
    let by = &device();
    let remove = |generation| choice(&local, generation, BackupEdit::RemoveBucket(place("a")), by);
    choose(&local, choice(&local, 2, volumes(&[1], Some("a")), by))
        .await
        .unwrap();
    match choose(&local, remove(3)).await {
        Err(BackupError::BucketInUse { volumes, .. }) => assert_eq!(volumes, ["data1 in app"]),
        other => panic!("{other:?}"),
    }
    choose(&local, choice(&local, 4, volumes(&[1], None), by))
        .await
        .unwrap();
    choose(&local, remove(5)).await.unwrap();
    assert!(local.raise_held_buckets().await.unwrap().opened.is_empty());

    let mut again = record(key, 6);
    again.bucket = "a".into();
    local.publish_bucket(signed(&again, by)).await.unwrap();
    assert_eq!(local.raise_held_buckets().await.unwrap().opened.len(), 1);
    assert_eq!(bucket_of(&local, 1).await, None);
}

#[tokio::test]
async fn a_removal_signed_before_it_saw_a_new_backup_waits_until_that_backup_is_removed() {
    let dir = TestDir::new("backup-remove-raced");
    let local = cluster_of(&dir, &[&device()]);
    let key = local.sealing_for_backups().unwrap().public_key();
    add_bucket(&local, "a", &device(), key).await;
    let by = &device();
    choose(&local, choice(&local, 2, volumes(&[1], Some("a")), by))
        .await
        .unwrap();
    local
        .publish_backups(choice(&local, 3, BackupEdit::RemoveBucket(place("a")), by))
        .await
        .unwrap();
    assert_eq!(bucket_of(&local, 1).await, Some(place("a")));

    choose(&local, choice(&local, 4, volumes(&[1], None), by))
        .await
        .unwrap();
    assert!(local.raise_held_buckets().await.unwrap().opened.is_empty());
}

#[tokio::test]
async fn a_removed_bucket_is_never_written_to_again_by_its_old_approval() {
    let dir = TestDir::new("backup-replayed-bucket");
    let local = cluster_of(&dir, &[&device()]);
    let key = local.sealing_for_backups().unwrap().public_key();
    let by = &device();
    let mut old = record(key, 1);
    old.bucket = "a".into();
    old.credentials = credentials(key, PlatformPurpose::BackupBucket);
    let approval = signed(&old, by);
    local.publish_bucket(approval.clone()).await.unwrap();
    choose(
        &local,
        choice(&local, 2, BackupEdit::RemoveBucket(place("a")), by),
    )
    .await
    .unwrap();
    let replayed = local
        .set_backup_bucket(SetBackupBucketRequest {
            approval,
            key_copy: KeyCopy::InBucket,
        })
        .await;
    assert!(matches!(
        replayed,
        Err(Error::Backup(BackupError::Older { .. }))
    ));
}

#[tokio::test]
async fn a_bucket_this_server_never_took_can_be_removed_after_its_approver_leaves() {
    let dir = TestDir::new("backup-remove-untaken");
    let [approver, other] = [7, 8].map(|seed| Signer::from_seed(&[seed; 32]));
    let local = cluster_of(&dir, &[&approver, &other]);
    let key = local.sealing_for_backups().unwrap().public_key();
    add_bucket(&local, "a", &approver, key).await;
    remove_device(&local, &approver).await;
    let untaken = local.raise_held_buckets().await.unwrap();
    assert!(matches!(untaken.opened[..], [(_, Err(_))]));

    let remove = choice(&local, 2, BackupEdit::RemoveBucket(place("a")), &other);
    choose(&local, remove).await.unwrap();
    assert!(local.raise_held_buckets().await.unwrap().opened.is_empty());
}

#[tokio::test]
async fn volumes_stay_backed_up_after_the_device_that_chose_is_removed() {
    let dir = TestDir::new("backup-chooser");
    let [chooser, other] = [7, 8].map(|seed| Signer::from_seed(&[seed; 32]));
    let local = cluster_of(&dir, &[&chooser, &other]);
    let key = local.sealing_for_backups().unwrap().public_key();
    add_bucket(&local, "a", &other, key).await;
    choose(
        &local,
        choice(&local, 2, volumes(&[1], Some("a")), &chooser),
    )
    .await
    .unwrap();
    remove_device(&local, &chooser).await;
    assert_eq!(bucket_of(&local, 1).await, Some(place("a")));
    let late = choice(&local, 3, volumes(&[2], Some("a")), &chooser);
    assert!(matches!(
        choose(&local, late).await,
        Err(BackupError::ChangeRefused(_))
    ));
}

#[tokio::test]
async fn one_bucket_that_cant_be_opened_leaves_the_others_in_use() {
    let dir = TestDir::new("backup-bad-bucket");
    let local = cluster_of(&dir, &[&device()]);
    let key = local.sealing_for_backups().unwrap().public_key();
    add_bucket(
        &local,
        "bad",
        &device(),
        SealingKey::generate().public_key(),
    )
    .await;
    add_bucket(&local, "good", &device(), key).await;
    let listed = local
        .list_bucket_backups(ListBucketBackupsRequest {
            without_backups: true,
        })
        .await
        .unwrap();
    let states: Vec<_> = (listed.buckets.iter())
        .map(|bucket| (bucket.place.bucket.as_str(), &bucket.contents))
        .collect();
    assert!(matches!(
        states[..],
        [
            ("bad", BucketContents::Unread { .. }),
            ("good", BucketContents::NotAsked)
        ]
    ));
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

#[test]
fn a_volumes_failure_stays_until_a_backup_lands_or_nothing_is_left_to_back_up() {
    let volume = VolumeOrigin::from_bytes([7; 32]);
    let bucket = place("backups");
    let mut failed = Vec::new();
    let mut run = |uploaded: Result<Uploaded, UploadError>| {
        if let Some(tried) = tried(&uploaded) {
            note(&mut failed, volume, &bucket, SystemTime::UNIX_EPOCH, tried);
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
