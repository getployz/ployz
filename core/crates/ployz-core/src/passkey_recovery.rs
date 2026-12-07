use zeroize::Zeroizing;

use crate::{
    PasskeyCopy, PasskeyRecoveryKey, SealedSealingKey, SealingPublicKey, WireGuardPublicKey,
    hpke_suite::{self, OpenAs, OpenFailed, SealAs, SealFailed},
    separation,
};

pub fn copy(
    secret: &[u8; 32],
    sealing: &SealingPublicKey,
    recipient: &PasskeyRecoveryKey,
) -> Result<PasskeyCopy, SealFailed> {
    hpke_suite::seal(
        SealAs::Base,
        recipient.as_bytes(),
        separation::PASSKEY_COPY,
        sealing.as_bytes(),
        secret,
    )
    .map(PasskeyCopy::from_bytes)
}

pub fn hand_off(
    secret: &[u8; 32],
    sealing: &SealingPublicKey,
    recipient: &WireGuardPublicKey,
) -> Result<SealedSealingKey, SealFailed> {
    hpke_suite::seal(
        SealAs::Base,
        &recipient.0,
        separation::PASSKEY_RECOVER,
        sealing.as_bytes(),
        secret,
    )
    .map(SealedSealingKey::from_bytes)
}

pub fn open_hand_off(
    sealed: &SealedSealingKey,
    sealing: &SealingPublicKey,
    wireguard: &[u8; 32],
) -> Result<Zeroizing<[u8; 32]>, OpenFailed> {
    let opened = hpke_suite::open(
        OpenAs::Base,
        wireguard,
        separation::PASSKEY_RECOVER,
        sealing.as_bytes(),
        sealed.as_bytes(),
    )?;
    <[u8; 32]>::try_from(opened.as_slice())
        .map(Zeroizing::new)
        .map_err(|_| OpenFailed::Malformed)
}

#[cfg(test)]
#[path = "passkey_recovery_tests.rs"]
mod tests;
