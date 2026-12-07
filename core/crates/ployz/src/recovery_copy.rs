//! This Device's recovery copy of the Sealing Key: made once per key through a Server that
//! holds it, kept in Cloud, and opened here to hand the key to a Server that awaits it.

use std::path::Path;
use std::time::Duration;

use ployz_core::{
    DeviceKey, InspectRequest, RecoverWithCopyRequest, RecoveryCopy, Sealing, SealingPublicKey,
    WrapRecoveryCopyRequest,
    authority::{
        HolderRef, Recover, RecoveryDeclaration, Signed, Signer, Timestamp, UnixSeconds,
        canonical::CanonicalError, recovery::MAX_LIFETIME_SECONDS,
    },
    op,
    recovery_copy::{DeviceRecipient, hand_off},
};
use reqwest::Method;
use serde::Deserialize;
use serde_json::json;
use thiserror::Error as ThisError;

use sha2::{Digest as _, Sha256};

use crate::cloud::{
    self,
    account::Credential,
    login::{CredentialStore, LoginError, SignedIn},
};
use crate::cluster::{Call, Client, Wait};
use crate::config_dir::ConfigDir;
use crate::connect::ConnectError;
use crate::device::key::{self, KeyError};

const COPIES: &str = "recovery-copies";
const OFFER_WITHIN: Duration = Duration::from_secs(10);

#[derive(Debug, ThisError)]
pub(crate) enum CopyError {
    #[error("the Server refused the recovery copy")]
    Server(#[from] ConnectError),
    #[error("Ployz Cloud refused the recovery copy")]
    Cloud(#[from] LoginError),
    #[error("this computer's Device key couldn't be read")]
    Key(#[from] KeyError),
    #[error("the recovery statement has no canonical form")]
    Unsigned(#[from] CanonicalError),
    #[error("this computer's recovery copy doesn't open to the Sealing Key the Server awaits")]
    Unopenable,
    #[error("the Sealing Key can't be sealed to this Server's WireGuard key")]
    HandOff,
}

/// Copy the Sealing Key `client`'s entry holds to this Device, once per key and sign-in.
/// Anything that stops it leaves the next command to try again.
pub(crate) async fn offer(credential: &Credential, client: &mut Client, config: &Path) {
    let Credential::Device(signed_in) = credential else {
        return;
    };
    let Some(Sealing::Held {
        public_key: sealing_key,
    }) = client.entry_sealing()
    else {
        return;
    };
    let notes = ConfigDir::new(config).recovery_copies();
    let note = note_of(signed_in, sealing_key);
    let mut noted = read_notes(&notes);
    if noted.contains(&note) {
        return;
    }
    let made = tokio::time::timeout(
        OFFER_WITHIN,
        make(credential, signed_in, client, config, sealing_key),
    )
    .await;
    match made {
        Ok(Ok(true)) => {
            noted.push(note);
            let written = serde_json::to_vec(&noted)
                .map_err(std::io::Error::other)
                .and_then(|contents| {
                    crate::atomic_file::replace(&notes, &contents, crate::atomic_file::OWNER_ONLY)
                        .map_err(std::io::Error::from)
                });
            if let Err(error) = written {
                tracing::debug!(%error, "couldn't note the recovery copy");
            }
        }
        Ok(Ok(false)) => {}
        Ok(Err(error)) => tracing::debug!(%error, "no recovery copy made"),
        Err(_) => tracing::debug!("no recovery copy made in time"),
    }
}

/// A sign-in's copies go with its session in Cloud, so a note names the session it was
/// made in by a digest of its token, and a new sign-in copies again.
fn note_of(signed_in: &SignedIn, sealing_key: SealingPublicKey) -> String {
    let mut digest = Sha256::new();
    for part in [
        signed_in.token().expose().as_bytes(),
        signed_in.organization.id.as_bytes(),
        sealing_key.as_bytes(),
    ] {
        digest.update((part.len() as u64).to_be_bytes());
        digest.update(part);
    }
    ployz_core::hex::encode(&digest.finalize())
}

fn read_notes(path: &Path) -> Vec<String> {
    std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

async fn make(
    credential: &Credential,
    signed_in: &SignedIn,
    client: &mut Client,
    config: &Path,
    sealing_key: SealingPublicKey,
) -> Result<bool, CopyError> {
    let Some(seed) = key::load(&key::path(config))? else {
        return Ok(false);
    };
    let signer = Signer::from_seed(&seed);
    let device = DeviceKey::from(signer.public());
    if held_copy(credential, device, sealing_key).await?.is_some() {
        return Ok(true);
    }
    let (issued_at, expires_at) = window();
    let declaration = RecoveryDeclaration {
        holder: HolderRef::Device { key: device },
        recipient: DeviceRecipient::derive(&seed, &signed_in.organization.id, &sealing_key)
            .recipient(),
        sealing_key,
        issued_at,
        expires_at,
    };
    let wrapped = client
        .call::<op::WrapRecoveryCopy>(
            WrapRecoveryCopyRequest {
                declaration: Signed::sign(&declaration, &signer)?,
            },
            Call::keyed(),
        )
        .await?;
    cloud::account::call::<serde::de::IgnoredAny>(
        credential,
        Method::POST,
        COPIES,
        Some(&json!({
            "device": device,
            "sealing_public_key": sealing_key,
            "copy": wrapped.copy,
        })),
    )
    .await?;
    Ok(true)
}

/// Hand the Server `client` enters the Sealing Key it awaits, opened from this Device's
/// copy. `None` when this computer isn't a signed-in Device holding a copy of that key.
///
/// # Errors
/// Returns why a copy this Device holds didn't recover the key.
pub(crate) async fn recover(
    client: &mut Client,
    config: &Path,
) -> Result<Option<SealingPublicKey>, CopyError> {
    let credential = match cloud::account::from_env(&CredentialStore::beside(config)).await {
        Ok(credential @ Credential::Device(_)) => credential,
        _ => return Ok(None),
    };
    let Credential::Device(signed_in) = &credential else {
        return Ok(None);
    };
    let Some(seed) = key::load(&key::path(config))? else {
        return Ok(None);
    };
    let details = client
        .call::<op::Inspect>(
            InspectRequest::default(),
            Call::read().waiting(Wait::standard()),
        )
        .await?;
    let Some(Sealing::AwaitsRecovery {
        public_key: awaited,
    }) = details.sealing
    else {
        return Ok(None);
    };
    let signer = Signer::from_seed(&seed);
    let device = DeviceKey::from(signer.public());
    let Some(copy) = held_copy(&credential, device, awaited).await? else {
        return Ok(None);
    };
    let secret = DeviceRecipient::derive(&seed, &signed_in.organization.id, &awaited)
        .open(&copy, &awaited)
        .map_err(|_| CopyError::Unopenable)?;
    if SealingPublicKey::from_bytes(ployz_core::hpke_suite::public_key(&secret)) != awaited {
        return Err(CopyError::Unopenable);
    }
    let sealed =
        hand_off(&secret, &awaited, &details.public_key).map_err(|_| CopyError::HandOff)?;
    let (issued_at, expires_at) = window();
    let statement = Recover {
        machine: details.id,
        wireguard_key: details.public_key,
        sealing_key: awaited,
        issued_at,
        expires_at,
    };
    let recovered = client
        .call::<op::RecoverWithCopy>(
            RecoverWithCopyRequest {
                statement: Signed::sign(&statement, &signer)?,
                sealed,
            },
            Call::keyed().waiting(Wait::standard()),
        )
        .await?;
    Ok(Some(recovered.public_key))
}

async fn held_copy(
    credential: &Credential,
    device: DeviceKey,
    sealing_key: SealingPublicKey,
) -> Result<Option<RecoveryCopy>, LoginError> {
    #[derive(Deserialize)]
    struct Held {
        copy: RecoveryCopy,
    }
    let query: String =
        url::form_urlencoded::byte_serialize(sealing_key.to_string().as_bytes()).collect();
    let path = format!("{COPIES}?device={device}&sealing_public_key={query}");
    match cloud::account::call::<Held>(credential, Method::GET, &path, None).await {
        Ok(held) => Ok(Some(held.copy)),
        Err(LoginError::Status { status: 404, .. }) => Ok(None),
        Err(error) => Err(error),
    }
}

fn window() -> (UnixSeconds, UnixSeconds) {
    let now = UnixSeconds::of(Timestamp::now());
    (
        now,
        UnixSeconds::from_secs(now.as_secs() + MAX_LIFETIME_SECONDS),
    )
}
