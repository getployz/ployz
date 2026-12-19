use ployz_core::{DeviceKey, authority::HolderRef, recovery_copy::DeviceRecipient};

use super::*;

fn device(seed: u8) -> ([u8; 32], DeclaredHolder, SealingKey) {
    let secret = [seed; 32];
    let key = SealingKey::generate();
    let device = DeviceKey::from_bytes([seed.wrapping_add(100); 32]);
    let declared = DeclaredHolder {
        code: device.code(),
        holder: HolderRef::Device { key: device },
        recipient: DeviceRecipient::derive(&secret, "", &key.public_key()).recipient(),
    };
    (secret, declared, key)
}

fn copies(
    bucket: &Bucket,
) -> impl std::future::Future<Output = Vec<object_store::path::Path>> + '_ {
    async move {
        bucket
            .list(&object_store::path::Path::from("ployz/sealing-key-copies"))
            .await
            .unwrap()
    }
}

#[tokio::test]
async fn a_holders_bucket_copy_opens_with_its_secret_to_the_same_key() {
    let (secret, declared, key) = device(1);
    let bucket = Bucket::in_memory();

    assert!(keep_copy(&bucket, &key, declared.clone()).await.unwrap());

    let got = bucket
        .read(&holder_copy_key(declared.code))
        .await
        .unwrap()
        .unwrap();
    let kept: BucketHolderCopy = serde_json::from_slice(&got.bytes).unwrap();
    assert_eq!(kept.public_key, key.public_key());
    let opened = DeviceRecipient::derive(&secret, "", &key.public_key())
        .open(&kept.copy, &key.public_key())
        .unwrap();
    assert_eq!(*opened, *key.secret());
    assert!(
        DeviceRecipient::derive(&[9; 32], "", &key.public_key())
            .open(&kept.copy, &key.public_key())
            .is_err()
    );
}

#[tokio::test]
async fn keeping_copies_twice_writes_no_second_copy() {
    let (_, declared, key) = device(2);
    let bucket = Bucket::in_memory();
    keep_copy(&bucket, &key, declared.clone()).await.unwrap();
    let first = bucket
        .read(&holder_copy_key(declared.code))
        .await
        .unwrap()
        .unwrap();

    assert!(!keep_copy(&bucket, &key, declared.clone()).await.unwrap());

    let again = bucket
        .read(&holder_copy_key(declared.code))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(again.bytes, first.bytes);
    assert_eq!(copies(&bucket).await.len(), 1);
}

#[tokio::test]
async fn a_new_recipient_or_a_new_key_replaces_the_copy() {
    let (_, declared, key) = device(3);
    let bucket = Bucket::in_memory();
    keep_copy(&bucket, &key, declared.clone()).await.unwrap();
    let (_, mut moved, _) = device(4);
    moved.code = declared.code;
    moved.holder = declared.holder.clone();

    assert!(keep_copy(&bucket, &key, moved.clone()).await.unwrap());
    assert!(
        keep_copy(&bucket, &SealingKey::generate(), moved)
            .await
            .unwrap()
    );
    assert_eq!(copies(&bucket).await.len(), 1);
}

#[test]
fn a_holder_no_longer_trusted_keeps_no_copy() {
    let (_, kept, _) = device(5);
    let (_, removed, _) = device(6);

    let current = still_trusted(vec![kept.clone(), removed], &[kept.code]);

    assert_eq!(current, vec![kept]);
}
