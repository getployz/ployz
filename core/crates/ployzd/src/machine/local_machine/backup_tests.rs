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
