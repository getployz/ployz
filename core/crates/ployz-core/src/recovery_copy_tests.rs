use base64::{Engine as _, engine::general_purpose::STANDARD};
use hpke::{Kem as _, Serializable as _, kem::X25519HkdfSha256};

use super::*;

const PRF_OUTPUT: &str = "0102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f20";
const RECOVERY_KEY: &str = "SeSHTiX+OJ7Tyfov0J0HeQfsxYCchhniEnEotqcsfHo=";
const SEALING_SECRET: &str = "404142434445464748494a4b4c4d4e4f505152535455565758595a5b5c5d5e5f";
const SEALING_KEY: &str = "eaYx7t4b+cmPEgMs3q3Q56B5OY/HhriMyEbsia+FpRo=";
const COPY: &str = "evA98Vni11dRwaiOtanoeYjxONznWW69o61/C7BKhzS9MMja0RTd+4yGTCg12qaXJW3yA2htlX/eqFSxJldtXPyaEKFb5xoxhFYABDmeSwM=";

fn bytes(hex: &str) -> [u8; 32] {
    crate::hex::decode(hex).unwrap()
}

fn recovery_private(prf_output: &[u8]) -> [u8; 32] {
    X25519HkdfSha256::derive_keypair(prf_output)
        .0
        .to_bytes()
        .into()
}

fn open_copy(copy: &[u8], prf_output: &[u8], sealing: &SealingPublicKey) -> Vec<u8> {
    hpke_suite::open(
        OpenAs::Base,
        &recovery_private(prf_output),
        separation::RECOVERY_COPY,
        sealing.as_bytes(),
        copy,
    )
    .unwrap()
    .to_vec()
}

#[test]
fn the_browser_vector_opens_to_its_sealing_key_with_the_key_its_prf_output_derives() {
    let prf_output = bytes(PRF_OUTPUT);
    let secret = bytes(SEALING_SECRET);
    let sealing = SealingPublicKey::from_bytes(hpke_suite::public_key(&secret));
    assert_eq!(sealing.to_string(), SEALING_KEY);
    let recipient =
        RecoveryRecipient::from_bytes(hpke_suite::public_key(&recovery_private(&prf_output)));
    assert_eq!(recipient.to_string(), RECOVERY_KEY);

    let fixed = STANDARD.decode(COPY).unwrap();
    assert_eq!(open_copy(&fixed, &prf_output, &sealing), secret);
    let copied = copy(&secret, &sealing, &recipient).unwrap();
    assert_eq!(open_copy(copied.as_bytes(), &prf_output, &sealing), secret);
}

#[test]
fn a_hand_off_opens_only_with_its_wireguard_key_for_its_sealing_key() {
    let secret = bytes(SEALING_SECRET);
    let sealing = SealingPublicKey::from_bytes(hpke_suite::public_key(&secret));
    let wireguard = hpke_suite::generate_private();
    let handed = hand_off(
        &secret,
        &sealing,
        &WireGuardPublicKey(hpke_suite::public_key(&wireguard)),
    )
    .unwrap();

    assert_eq!(
        *open_hand_off(&handed, &sealing, &wireguard).unwrap(),
        secret
    );
    let other = SealingPublicKey::from_bytes([3; 32]);
    assert_eq!(
        open_hand_off(&handed, &other, &wireguard).unwrap_err(),
        OpenFailed::Unopenable
    );
    assert_eq!(
        open_hand_off(&handed, &sealing, &hpke_suite::generate_private()).unwrap_err(),
        OpenFailed::Unopenable
    );
}

#[test]
fn a_device_recipient_is_its_own_for_each_seed_organization_and_sealing_key() {
    let sealing = SealingPublicKey::from_bytes([1; 32]);
    let recipient = |seed: u8, organization: &str, sealing: &SealingPublicKey| {
        DeviceRecipient::derive(&[seed; 32], organization, sealing).recipient()
    };
    let mine = recipient(7, "org_a", &sealing);

    assert_eq!(mine, recipient(7, "org_a", &sealing));
    assert_ne!(mine, recipient(8, "org_a", &sealing));
    assert_ne!(mine, recipient(7, "org_b", &sealing));
    assert_ne!(
        mine,
        recipient(7, "org_a", &SealingPublicKey::from_bytes([2; 32]))
    );
}

#[test]
fn a_devices_copy_opens_only_with_its_seed_for_its_sealing_key() {
    let secret = bytes(SEALING_SECRET);
    let sealing = SealingPublicKey::from_bytes(hpke_suite::public_key(&secret));
    let device = DeviceRecipient::derive(&[7; 32], "org_a", &sealing);
    let copied = copy(&secret, &sealing, &device.recipient()).unwrap();

    assert_eq!(*device.open(&copied, &sealing).unwrap(), secret);
    assert_eq!(
        DeviceRecipient::derive(&[8; 32], "org_a", &sealing)
            .open(&copied, &sealing)
            .unwrap_err(),
        OpenFailed::Unopenable
    );
    assert_eq!(
        device
            .open(&copied, &SealingPublicKey::from_bytes([3; 32]))
            .unwrap_err(),
        OpenFailed::Unopenable
    );
}
