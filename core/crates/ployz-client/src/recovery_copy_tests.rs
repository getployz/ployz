use ployz_core::{SealingPublicKey, hpke_suite, recovery_copy};

use super::*;

fn cluster(seed: u8) -> ([u8; 32], SealingPublicKey) {
    let secret = [seed; 32];
    (
        secret,
        SealingPublicKey::from_bytes(hpke_suite::public_key(&secret)),
    )
}

fn copy_for(device_seed: &[u8; 32], organization: &str, key: &[u8; 32]) -> RecoveryCopy {
    let sealing = SealingPublicKey::from_bytes(hpke_suite::public_key(key));
    let recipient = DeviceRecipient::derive(device_seed, organization, &sealing).recipient();
    recovery_copy::copy(key, &sealing, &recipient).unwrap()
}

#[tokio::test]
async fn a_kept_copy_opens_to_the_identical_key_with_no_cloud() {
    let config = tempfile::tempdir().unwrap();
    let config = config.path().join("config.json");
    let device = [3; 32];
    let (secret, sealing) = cluster(1);
    LocalCopies::beside(&config)
        .keep(sealing, &copy_for(&device, NO_ORGANIZATION, &secret))
        .unwrap();
    let (other, other_sealing) = cluster(2);
    LocalCopies::beside(&config)
        .keep(other_sealing, &copy_for(&device, NO_ORGANIZATION, &other))
        .unwrap();

    let opened = opened_copy(&device, &config, sealing)
        .await
        .unwrap()
        .unwrap();

    assert_eq!(*opened, secret);
    let file = ConfigDir::new(&config).sealing_key_copies();
    use std::os::unix::fs::PermissionsExt as _;
    assert_eq!(
        std::fs::metadata(file).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

#[tokio::test]
async fn a_copy_for_another_device_or_another_key_refuses() {
    let config = tempfile::tempdir().unwrap();
    let config = config.path().join("config.json");
    let (secret, sealing) = cluster(1);
    let (_, awaited_elsewhere) = cluster(2);
    LocalCopies::beside(&config)
        .keep(sealing, &copy_for(&[4; 32], NO_ORGANIZATION, &secret))
        .unwrap();
    LocalCopies::beside(&config)
        .keep(
            awaited_elsewhere,
            &copy_for(&[3; 32], NO_ORGANIZATION, &secret),
        )
        .unwrap();

    for awaited in [sealing, awaited_elsewhere] {
        assert!(matches!(
            opened_copy(&[3; 32], &config, awaited).await,
            Err(CopyError::Unopenable)
        ));
    }
}

#[tokio::test]
async fn a_damaged_copies_file_refuses_and_a_missing_one_holds_nothing() {
    let config = tempfile::tempdir().unwrap();
    let config = config.path().join("config.json");
    let (_, sealing) = cluster(1);

    assert!(
        opened_copy(&[3; 32], &config, sealing)
            .await
            .unwrap()
            .is_none()
    );

    std::fs::write(ConfigDir::new(&config).sealing_key_copies(), b"{\"half").unwrap();
    assert!(matches!(
        opened_copy(&[3; 32], &config, sealing).await,
        Err(CopyError::Damaged(_))
    ));
}

#[test]
fn a_copy_made_in_an_organization_still_opens() {
    let device = [3; 32];
    let (secret, sealing) = cluster(1);
    let copy = copy_for(&device, "org_1", &secret);

    assert!(open(&device, &[NO_ORGANIZATION], &copy, sealing).is_err());
    let opened = open(&device, &[NO_ORGANIZATION, "org_1"], &copy, sealing).unwrap();
    assert_eq!(*opened, secret);
}
