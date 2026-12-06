//! A Cluster's Sealing Key copied to a passkey's recovery key, and handed back by the
//! passkey's holder to a Machine that awaits it. Both seals bind the Sealing public key as
//! associated data.

use zeroize::Zeroizing;

use crate::{
    PasskeyCopy, PasskeyRecoveryKey, SealedSealingKey, SealingPublicKey, WireGuardPublicKey,
    hpke_suite::{self, OpenAs, OpenFailed, SealAs, SealFailed},
    separation,
};

/// `secret`, the private half of `sealing`, copied to `recipient`.
///
/// # Errors
/// [`SealFailed`] when `recipient` is of low order.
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

/// The private half of `sealing` handed to the Machine whose WireGuard key is `recipient`.
///
/// # Errors
/// [`SealFailed`] when `recipient` is of low order.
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

/// The secret `sealed` hands to the holder of `wireguard`, sealed for `sealing`.
///
/// # Errors
/// [`OpenFailed::Malformed`] for a blob that is not a sealed 32-byte secret, and
/// [`OpenFailed::Unopenable`] for one sealed to another key or for another Sealing key.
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
