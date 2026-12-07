#[cfg(not(target_arch = "wasm32"))]
use hkdf::Hkdf;
#[cfg(not(target_arch = "wasm32"))]
use sha2_0_10::Sha256;
use zeroize::Zeroizing;

use crate::{
    RecoveryCopy, RecoveryRecipient, SealedSealingKey, SealingPublicKey, WireGuardPublicKey,
    hpke_suite::{self, OpenAs, OpenFailed, SealAs, SealFailed},
    separation,
};

/// The X25519 private key a Device opens its recovery copy with, derived from the seed of its
/// key file, so the copy needs nothing kept beside that file.
#[cfg(not(target_arch = "wasm32"))]
pub struct DeviceRecipient(Zeroizing<[u8; 32]>);

#[cfg(not(target_arch = "wasm32"))]
impl DeviceRecipient {
    #[must_use]
    pub fn derive(seed: &[u8; 32], organization: &str, sealing: &SealingPublicKey) -> Self {
        let mut info = separation::RECOVERY_RECIPIENT.to_vec();
        info.extend_from_slice(organization.as_bytes());
        info.extend_from_slice(sealing.as_bytes());
        let mut private = Zeroizing::new([0; 32]);
        Hkdf::<Sha256>::new(None, seed)
            .expand(&info, private.as_mut_slice())
            .expect("32 bytes is a valid HKDF-SHA256 output length");
        Self(private)
    }

    #[must_use]
    pub fn recipient(&self) -> RecoveryRecipient {
        RecoveryRecipient::from_bytes(hpke_suite::public_key(&self.0))
    }

    /// # Errors
    /// [`OpenFailed`] when `copy` was not sealed to this recipient for `sealing`.
    pub fn open(
        &self,
        copy: &RecoveryCopy,
        sealing: &SealingPublicKey,
    ) -> Result<Zeroizing<[u8; 32]>, OpenFailed> {
        let opened = hpke_suite::open(
            OpenAs::Base,
            &self.0,
            separation::RECOVERY_COPY,
            sealing.as_bytes(),
            copy.as_bytes(),
        )?;
        <[u8; 32]>::try_from(opened.as_slice())
            .map(Zeroizing::new)
            .map_err(|_| OpenFailed::Malformed)
    }
}

pub fn copy(
    secret: &[u8; 32],
    sealing: &SealingPublicKey,
    recipient: &RecoveryRecipient,
) -> Result<RecoveryCopy, SealFailed> {
    hpke_suite::seal(
        SealAs::Base,
        recipient.as_bytes(),
        separation::RECOVERY_COPY,
        sealing.as_bytes(),
        secret,
    )
    .map(RecoveryCopy::from_bytes)
}

pub fn hand_off(
    secret: &[u8; 32],
    sealing: &SealingPublicKey,
    recipient: &WireGuardPublicKey,
) -> Result<SealedSealingKey, SealFailed> {
    hpke_suite::seal(
        SealAs::Base,
        &recipient.0,
        separation::RECOVERY_HAND_OFF,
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
        separation::RECOVERY_HAND_OFF,
        sealing.as_bytes(),
        sealed.as_bytes(),
    )?;
    <[u8; 32]>::try_from(opened.as_slice())
        .map(Zeroizing::new)
        .map_err(|_| OpenFailed::Malformed)
}

#[cfg(test)]
#[path = "recovery_copy_tests.rs"]
mod tests;
