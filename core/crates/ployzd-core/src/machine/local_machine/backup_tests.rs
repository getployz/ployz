use ployz_core::{
    Ciphertext, SealingPublicKey,
    authority::{BucketRecord, Signed, Signer, SignerKey, Timestamp},
};

use super::*;

fn device() -> Signer {
    Signer::from_seed(&[7; 32])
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
