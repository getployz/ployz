//! The Cluster Sealing public key this computer pinned, by Organization.
//!
//! The CLI never seals to a key on Cloud's word. Over a connection the person chose that
//! Cloud doesn't carry, the local socket or SSH, the entry Server reports its own key.
//! Through Cloud, a relayed key is compared with the one `ployz device pin`, or `ployz
//! server add` founding a Cluster, read from a Server that way, and a seal goes ahead only
//! when they match.

use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
};

use ployz_core::{
    Hint, InspectRequest, MachineDetails, MachineName, RpcErrorCode, Sealing, SealingPublicKey, op,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::{
    cluster::{Call, Wait},
    connect::Client,
    failure::Failure,
};

/// The command that pins the key, named by every refusal here.
pub const PIN_COMMAND: &str = "ployz device pin --connect ssh://USER@SERVER";

/// A Cluster's Sealing public key as a Server reported it over a connection Cloud doesn't
/// carry.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Pin {
    pub public_key: SealingPublicKey,
    pub server: MachineName,
}

#[derive(Default, Serialize, Deserialize)]
struct PinFile {
    #[serde(default)]
    organizations: BTreeMap<String, Pin>,
}

#[derive(Debug, Error)]
pub enum PinError {
    #[error("couldn't read {path}")]
    Read { path: PathBuf, source: io::Error },
    #[error("couldn't write {path}")]
    Write { path: PathBuf, source: io::Error },
    #[error("{path} isn't a list of pinned Sealing Keys. Delete it, then pin again")]
    Malformed {
        path: PathBuf,
        source: serde_json::Error,
    },
}

impl From<PinError> for Failure {
    fn from(error: PinError) -> Self {
        Self::command(error)
    }
}

/// This computer's pins, kept beside its config.
pub struct Pins {
    path: PathBuf,
}

impl Pins {
    #[must_use]
    pub fn beside(config: &Path) -> Self {
        Self {
            path: crate::config_dir::ConfigDir::new(config).sealing_keys(),
        }
    }

    /// The key pinned for `organization`, if any.
    ///
    /// # Errors
    ///
    /// Fails when the file can't be read or isn't a pin file.
    pub fn get(&self, organization: &str) -> Result<Option<Pin>, PinError> {
        Ok(self.load()?.organizations.remove(organization))
    }

    /// Pin `pin` for `organization`, answering the pin it replaced.
    ///
    /// # Errors
    ///
    /// Fails when the file can't be read, isn't a pin file, or can't be written.
    pub fn set(&self, organization: &str, pin: Pin) -> Result<Option<Pin>, PinError> {
        let mut file = self.load()?;
        let replaced = file.organizations.insert(organization.to_owned(), pin);
        self.save(&file)?;
        Ok(replaced)
    }

    fn load(&self) -> Result<PinFile, PinError> {
        match std::fs::read(&self.path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|source| PinError::Malformed {
                path: self.path.clone(),
                source,
            }),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(PinFile::default()),
            Err(source) => Err(PinError::Read {
                path: self.path.clone(),
                source,
            }),
        }
    }

    fn save(&self, file: &PinFile) -> Result<(), PinError> {
        let write = |source| PinError::Write {
            path: self.path.clone(),
            source,
        };
        let contents =
            serde_json::to_vec_pretty(file).map_err(|error| write(io::Error::other(error)))?;
        crate::atomic_file::replace(&self.path, &contents, crate::atomic_file::OWNER_ONLY)
            .map_err(|error| write(error.into()))
    }
}

/// What a seal through a client trusts for the Cluster's key.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SealTo {
    /// The person chose the connection and Cloud doesn't carry it, so the entry Server
    /// reports its own key.
    Entry,
    /// Cloud chose or carries the connection, so only the key this computer pinned for
    /// the Organization counts. None when it pinned none.
    Pinned(Option<Pin>),
}

impl SealTo {
    /// What a seal through `client` trusts: the entry's own report over a connection
    /// the person chose, else the pin `pinned` reads for the Organization.
    ///
    /// # Errors
    ///
    /// As `pinned`, which runs only when the entry can't answer for itself.
    pub async fn of(
        client: &Client,
        pinned: impl AsyncFnOnce() -> Result<Option<Pin>, Failure>,
    ) -> Result<Self, Failure> {
        if Self::direct(client) {
            return Ok(Self::Entry);
        }
        Ok(Self::Pinned(pinned().await?))
    }

    /// Whether the person chose `client`'s connection and it reaches the Server's daemon
    /// over SSH or the local socket, which Cloud doesn't carry and which say who answers.
    /// A connection from Cloud's Server Access is Cloud's choice whatever its transport,
    /// and plain TCP authenticates no one.
    #[must_use]
    pub fn direct(client: &Client) -> bool {
        client
            .connection_source()
            .own_full_access(client.connection().transport())
    }

    /// The key to seal to through `client`. `relayed` is the key the Cluster's rows
    /// claim, which counts only when it is the pinned one.
    ///
    /// # Errors
    ///
    /// Refuses a key nothing here can check: a relayed key with no pin or another pin,
    /// or an entry that reports no key it holds. Nothing is sealed then.
    pub async fn key(
        &self,
        client: &mut Client,
        relayed: Option<SealingPublicKey>,
    ) -> Result<SealingPublicKey, Failure> {
        match self {
            Self::Entry => Ok(entry_pin(client).await?.public_key),
            Self::Pinned(pin) => {
                let Some(relayed) = relayed else {
                    return Err(Failure::coded(
                        RpcErrorCode::Unavailable,
                        "No online Server holds the Cluster's Sealing Key, so nothing can be \
                         sealed for it.",
                    ));
                };
                check(pin.as_ref(), relayed)
            }
        }
    }
}

/// `relayed`, a key Cloud passed on, when it is the one this computer pinned.
///
/// # Errors
///
/// Refuses with `conflict` when nothing is pinned or the pin is another key, naming the
/// command that pins it.
pub fn check(pin: Option<&Pin>, relayed: SealingPublicKey) -> Result<SealingPublicKey, Failure> {
    match pin {
        Some(pin) if pin.public_key == relayed => Ok(relayed),
        Some(pin) => Err(Failure::conflict(format!(
            "Ployz Cloud sent a Sealing Key other than the one this computer pinned from {}, \
             so nothing was sealed. If your Cluster's key changed, pin it again from a Server.",
            pin.server
        ))
        .hint(Hint::Next(PIN_COMMAND.to_owned()))),
        None => Err(Failure::conflict(
            "This computer hasn't pinned your Cluster's Sealing Key, so it can't check the key \
             Ployz Cloud sent, and nothing was sealed. Pin it once from a Server.",
        )
        .hint(Hint::Next(PIN_COMMAND.to_owned()))),
    }
}

/// The Sealing Key the entry Server reports holding, with its name.
///
/// # Errors
///
/// Fails when the Server doesn't answer, or holds no key it can open with.
pub async fn entry_pin(client: &mut Client) -> Result<Pin, Failure> {
    let details = client
        .call::<op::Inspect>(
            InspectRequest::default(),
            Call::read().waiting(Wait::standard()),
        )
        .await?;
    pin_from(details)
}

/// Pin, for `organization`, the key of the Cluster this computer founded through `client`,
/// as `ployz device pin` would. Through a connection Cloud chose or carries, nothing is
/// pinned, since only the founder's own report counts. A different key already pinned
/// stays unless it is `gave_up`, the key the person chose to start over from.
///
/// # Errors
///
/// Fails when the founder doesn't answer or holds no key it can open with, when another key
/// is pinned, or the pins can't be written.
pub async fn pin_founded(
    client: &mut Client,
    pins: &Pins,
    organization: &str,
    gave_up: Option<SealingPublicKey>,
) -> Result<Option<Pin>, Failure> {
    if !SealTo::direct(client) {
        return Ok(None);
    }
    let pin = entry_pin(client).await?;
    if let Some(pinned) = pins.get(organization)?
        && pinned.public_key != pin.public_key
        && Some(pinned.public_key) != gave_up
    {
        return Err(Failure::conflict(format!(
            "this computer pinned Sealing Key {} for this Organization, and the new Server holds {}; the pin stays",
            pinned.public_key, pin.public_key
        )));
    }
    pins.set(organization, pin.clone())?;
    Ok(Some(pin))
}

/// The key this computer pinned for `organization`, when it differs from `awaited`, the
/// key Cloud asks a new Server to wait for. Recovering it would hand that Server, and the
/// pin it would then make, a key Cloud chose.
///
/// # Errors
///
/// Fails when the pins can't be read.
pub fn pinned_other_than(
    pins: &Pins,
    organization: &str,
    awaited: SealingPublicKey,
) -> Result<Option<Pin>, PinError> {
    Ok(pins
        .get(organization)?
        .filter(|pin| pin.public_key != awaited))
}

/// The pin an entry's own report gives.
fn pin_from(details: MachineDetails) -> Result<Pin, Failure> {
    match (details.sealing, details.machine) {
        (Some(Sealing::Held { public_key }), Some(machine)) => Ok(Pin {
            public_key,
            server: machine.name,
        }),
        (_, machine) => Err(Failure::conflict(format!(
            "Server {} holds no Sealing Key it can open with, so nothing can be sealed for it.",
            machine.map_or_else(
                || details.id.to_string(),
                |machine| machine.name.to_string()
            )
        ))
        .hint(Hint::Inspect("ployz status".to_owned()))),
    }
}

#[cfg(test)]
#[path = "sealing_pin_tests.rs"]
mod tests;
