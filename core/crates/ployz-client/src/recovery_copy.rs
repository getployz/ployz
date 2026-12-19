//! This computer's copy of each Cluster's Sealing Key, sealed to its Device key and kept
//! beside `device.key`, so `ployz recover` on it brings the key back with no code and no
//! Cloud. Signed in, the copy also goes to Cloud.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Duration;

use ployz_core::{
    DeviceCode, DeviceKey, InspectRequest, MachineDetails, MachineId, MachineTarget,
    RecoverWithCopyRequest, RecoveryCopy, Sealing, SealingPublicKey, WrapRecoveryCopyRequest,
    authority::{
        CanonicalError, HolderRef, Recover, RecoveryDeclaration, Signed, Signer, Timestamp,
        UnixSeconds, recovery::MAX_LIFETIME_SECONDS,
    },
    op,
    recovery_copy::{DeviceRecipient, hand_off},
};
use reqwest::Method;
use serde::Deserialize;
use serde_json::json;
use thiserror::Error as ThisError;
use zeroize::Zeroizing;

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
const NO_ORGANIZATION: &str = "";

#[derive(Debug, ThisError)]
pub enum CopyError {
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
    #[error("this computer's recovery copies at {} can't be read", .0.display())]
    Damaged(std::path::PathBuf),
    #[error("this computer's recovery copy couldn't be saved")]
    Unsaved(#[source] std::io::Error),
    #[error("the Sealing Key can't be sealed to this Server's WireGuard key")]
    HandOff,
}

struct LocalCopies(std::path::PathBuf);

/// This computer's copy of one key, and the Servers it declared the copy to. A Server
/// that never heard of it, such as one recovered onto new hardware, hears again.
#[derive(Clone, Debug, serde::Serialize, Deserialize)]
struct LocalCopy {
    copy: RecoveryCopy,
    #[serde(default)]
    declared_to: BTreeSet<MachineId>,
}

impl LocalCopies {
    fn beside(config: &Path) -> Self {
        Self(ConfigDir::new(config).sealing_key_copies())
    }

    fn read(&self) -> Result<BTreeMap<SealingPublicKey, LocalCopy>, CopyError> {
        match std::fs::read(&self.0) {
            Ok(bytes) => {
                serde_json::from_slice(&bytes).map_err(|_| CopyError::Damaged(self.0.clone()))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
            Err(_) => Err(CopyError::Damaged(self.0.clone())),
        }
    }

    fn keep(&self, sealing_key: SealingPublicKey, copy: LocalCopy) -> Result<(), CopyError> {
        let mut copies = self.read()?;
        copies.insert(sealing_key, copy);
        let contents = serde_json::to_vec(&copies).map_err(|error| {
            CopyError::Unsaved(std::io::Error::new(std::io::ErrorKind::InvalidData, error))
        })?;
        crate::atomic_file::replace(&self.0, &contents, crate::atomic_file::OWNER_ONLY)
            .map_err(|error| CopyError::Unsaved(error.into()))
    }
}

/// Keep a copy of the Cluster's Sealing Key on this computer when it has none and, signed
/// in, hand it to Cloud once.
pub async fn offer(credential: Option<&Credential>, client: &mut Client, config: &Path) {
    if crate::ci_key::from_env().is_some() {
        return;
    }
    let Some(Sealing::Held {
        public_key: sealing_key,
    }) = client.entry_sealing()
    else {
        return;
    };
    match tokio::time::timeout(OFFER_WITHIN, keep(credential, client, config, sealing_key)).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => tracing::debug!(%error, "no recovery copy made"),
        Err(_) => tracing::debug!("no recovery copy made in time"),
    }
}

async fn keep(
    credential: Option<&Credential>,
    client: &mut Client,
    config: &Path,
    sealing_key: SealingPublicKey,
) -> Result<(), CopyError> {
    let Some(seed) = key::load(&key::path(config))? else {
        return Ok(());
    };
    if !vouched_for(credential, client, config, sealing_key)? {
        return Ok(());
    }
    let local = LocalCopies::beside(config);
    let entry = client.entry_machine();
    let held = local.read()?.remove(&sealing_key);
    let copy = match held {
        Some(held) if entry.is_none_or(|entry| held.declared_to.contains(&entry)) => held.copy,
        held => {
            let copy = wrap(&seed, client, sealing_key).await?;
            let mut declared_to = held.map(|held| held.declared_to).unwrap_or_default();
            declared_to.extend(entry);
            local.keep(
                sealing_key,
                LocalCopy {
                    copy: copy.clone(),
                    declared_to,
                },
            )?;
            copy
        }
    };
    if let Some(credential @ Credential::Device(signed_in)) = credential {
        upload(credential, signed_in, &seed, sealing_key, &copy, config).await?;
    }
    Ok(())
}

/// Whether this computer may keep a copy of `sealing_key` from `client`: over a
/// connection the person chose and Cloud doesn't carry, or one whose key matches the key
/// this computer pinned for its Organization. A Server Cloud picked can't make this computer
/// keep, or later recover onto, a key Cloud chose.
fn vouched_for(
    credential: Option<&Credential>,
    client: &Client,
    config: &Path,
    sealing_key: SealingPublicKey,
) -> Result<bool, CopyError> {
    if crate::sealing_pin::SealTo::direct(client) {
        return Ok(true);
    }
    let Some(Credential::Device(signed_in)) = credential else {
        return Ok(false);
    };
    let pinned = crate::sealing_pin::Pins::beside(config)
        .get(&signed_in.organization.id)
        .map_err(|_| CopyError::Damaged(ConfigDir::new(config).sealing_keys()))?;
    Ok(pinned.is_some_and(|pin| pin.public_key == sealing_key))
}

async fn wrap(
    seed: &[u8; 32],
    client: &mut Client,
    sealing_key: SealingPublicKey,
) -> Result<RecoveryCopy, CopyError> {
    let signer = Signer::from_seed(seed);
    let (issued_at, expires_at) = window();
    let declaration = RecoveryDeclaration {
        holder: HolderRef::Device {
            key: DeviceKey::from(signer.public()),
        },
        recipient: DeviceRecipient::derive(seed, NO_ORGANIZATION, &sealing_key).recipient(),
        sealing_key,
        issued_at,
        expires_at,
    };
    let wrapped = client
        .call::<op::WrapRecoveryCopy>(
            WrapRecoveryCopyRequest {
                declaration: Signed::sign(&declaration, &signer)?,
            },
            Call::converging(),
        )
        .await?;
    open(seed, &[NO_ORGANIZATION], &wrapped.copy, sealing_key)?;
    Ok(wrapped.copy)
}

async fn upload(
    credential: &Credential,
    signed_in: &SignedIn,
    seed: &[u8; 32],
    sealing_key: SealingPublicKey,
    copy: &RecoveryCopy,
    config: &Path,
) -> Result<(), CopyError> {
    let notes = ConfigDir::new(config).recovery_copies();
    let note = session_copy_note(signed_in, sealing_key);
    let mut noted = read_notes(&notes);
    if noted.contains(&note) {
        return Ok(());
    }
    cloud::account::call::<serde::de::IgnoredAny>(
        credential,
        Method::POST,
        COPIES,
        Some(&json!({
            "device": DeviceKey::from(Signer::from_seed(seed).public()),
            "sealing_public_key": sealing_key,
            "copy": copy,
        })),
    )
    .await?;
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
    Ok(())
}

fn session_copy_note(signed_in: &SignedIn, sealing_key: SealingPublicKey) -> String {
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

pub const RECOVER_LINE: &str = "ployz recover --connect ssh://root@HOST";

/// Hand the Server that awaits recovery the Sealing Key from this computer's copy, or
/// signed in from its copy in Cloud. `None` when this computer holds no copy of the
/// awaited key.
///
/// # Errors
/// [`CopyError::Unopenable`] or [`CopyError::Damaged`] for a copy that doesn't open to
/// the awaited key, and the Server's refusal of the hand-off.
pub async fn recover(
    client: &mut Client,
    config: &Path,
) -> Result<Option<SealingPublicKey>, CopyError> {
    recover_unless_ci(crate::ci_key::from_env().is_some(), client, config).await
}

/// [`recover`], which a CI key never runs: it holds no copy and gets none.
async fn recover_unless_ci(
    ci: bool,
    client: &mut Client,
    config: &Path,
) -> Result<Option<SealingPublicKey>, CopyError> {
    if ci {
        return Ok(None);
    }
    let Some(seed) = key::load(&key::path(config))? else {
        return Ok(None);
    };
    let details = client
        .call::<op::Inspect>(
            InspectRequest::default(),
            Call::read().waiting(Wait::standard()),
        )
        .await?;
    let awaited = match details.sealing {
        Some(Sealing::AwaitsRecovery { public_key }) => vec![public_key],
        Some(Sealing::NeedsAccess) => declared_to(config, details.id)?,
        _ => return Ok(None),
    };
    let mut refused = None;
    for awaited in awaited {
        match hand_over(&seed, config, client, &details, awaited).await {
            Ok(None) => {}
            Ok(Some(recovered)) => return Ok(Some(recovered)),
            Err(error) => refused = Some(error),
        }
    }
    refused.map_or(Ok(None), Err)
}

/// Hand `details`' Server the key `awaited` from this computer's copy, or its copy in Cloud.
async fn hand_over(
    seed: &[u8; 32],
    config: &Path,
    client: &mut Client,
    details: &MachineDetails,
    awaited: SealingPublicKey,
) -> Result<Option<SealingPublicKey>, CopyError> {
    let Some(secret) = opened_copy(seed, config, awaited).await? else {
        return Ok(None);
    };
    let sealed =
        hand_off(&secret, &awaited, &details.public_key).map_err(|_| CopyError::HandOff)?;
    let signer = Signer::from_seed(seed);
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
            Call::converging().waiting(Wait::standard()),
        )
        .await?;
    Ok(Some(recovered.public_key))
}

/// The keys of this computer's copies that it declared to `machine`, which lost its key
/// file and says only that it needs access.
fn declared_to(config: &Path, machine: MachineId) -> Result<Vec<SealingPublicKey>, CopyError> {
    Ok(LocalCopies::beside(config)
        .read()?
        .into_iter()
        .filter(|(_, held)| held.declared_to.contains(&machine))
        .map(|(public_key, _)| public_key)
        .collect())
}

/// A copy made before copies were kept locally names the Organization it was made in.
async fn opened_copy(
    seed: &[u8; 32],
    config: &Path,
    awaited: SealingPublicKey,
) -> Result<Option<Zeroizing<[u8; 32]>>, CopyError> {
    if let Some(held) = LocalCopies::beside(config).read()?.remove(&awaited) {
        return open(seed, &[NO_ORGANIZATION], &held.copy, awaited).map(Some);
    }
    let credential = match cloud::account::from_env(&CredentialStore::beside(config)).await {
        Ok(credential @ Credential::Device(_)) => credential,
        _ => return Ok(None),
    };
    let Credential::Device(signed_in) = &credential else {
        return Ok(None);
    };
    let device = DeviceKey::from(Signer::from_seed(seed).public());
    let Some(copy) = held_copy(&credential, device, awaited).await? else {
        return Ok(None);
    };
    open(
        seed,
        &[NO_ORGANIZATION, &signed_in.organization.id],
        &copy,
        awaited,
    )
    .map(Some)
}

fn open(
    seed: &[u8; 32],
    organizations: &[&str],
    copy: &RecoveryCopy,
    awaited: SealingPublicKey,
) -> Result<Zeroizing<[u8; 32]>, CopyError> {
    organizations
        .iter()
        .find_map(|organization| {
            DeviceRecipient::derive(seed, organization, &awaited)
                .open(copy, &awaited)
                .ok()
        })
        .filter(|secret| {
            SealingPublicKey::from_bytes(ployz_core::hpke_suite::public_key(secret)) == awaited
        })
        .ok_or(CopyError::Unopenable)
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

/// Who holds the Cluster's Sealing Key: the Servers that keep it, and the passkeys and
/// Devices any of them knows keep a copy.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize)]
pub struct Holders {
    pub servers: usize,
    pub copies: BTreeSet<DeviceCode>,
    /// Servers that hold the key but didn't say who holds a copy (an older daemon, or one
    /// that couldn't read its holders), so `copies` may be short.
    pub unreported: usize,
}

impl Holders {
    /// Every holder is a Server, so losing the Servers loses the key.
    #[must_use]
    pub fn servers_only(&self) -> bool {
        self.servers > 0 && self.copies.is_empty() && self.unreported == 0
    }
}

#[must_use]
pub fn holders<'a>(details: impl IntoIterator<Item = &'a MachineDetails>) -> Holders {
    let mut holders = Holders::default();
    for details in details {
        if !matches!(details.sealing, Some(Sealing::Held { .. })) {
            continue;
        }
        holders.servers += 1;
        match &details.recovery_holders {
            Some(copies) => holders.copies.extend(copies.iter().copied()),
            None => holders.unreported += 1,
        }
    }
    holders
}

/// Ask every Server the Cluster lists who holds the key. A Server that doesn't answer
/// is left out.
///
/// # Errors
/// When the Cluster's Servers can't be listed.
pub async fn read_holders(client: &mut Client) -> Result<Holders, ConnectError> {
    let machines = client.machines().await?;
    let asked = machines.iter().map(|observation| {
        let mut client = client.clone();
        let target = MachineTarget::from(&observation.machine.id);
        async move {
            client
                .call::<op::Inspect>(InspectRequest::default(), Call::target_read(&target))
                .await
                .ok()
        }
    });
    let details: Vec<MachineDetails> = futures_util::future::join_all(asked)
        .await
        .into_iter()
        .flatten()
        .collect();
    Ok(holders(&details))
}

fn window() -> (UnixSeconds, UnixSeconds) {
    let now = UnixSeconds::of(Timestamp::now());
    (
        now,
        UnixSeconds::from_secs(now.as_secs() + MAX_LIFETIME_SECONDS),
    )
}

#[cfg(test)]
#[path = "recovery_copy_tests.rs"]
mod tests;
