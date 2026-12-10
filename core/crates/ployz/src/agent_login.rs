use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use ployz_core::{DeviceCode, DeviceKey};
use serde::{Deserialize, Serialize};

use crate::cloud::account::{Credential, TokenFrom};
use crate::cloud::login::{LoginError, Organization, Secret};
use crate::device::DeviceSigning;
use crate::failure::Failure;

// Process config: decided before dispatch, read from any thread.
static ACTING: AtomicBool = AtomicBool::new(false);
static SERVING: AtomicBool = AtomicBool::new(false);

pub(crate) fn select(path: &str, config: Option<&Path>) -> Result<(), Failure> {
    let serving = path == "mcp";
    SERVING.store(serving, Ordering::Relaxed);
    let agent = match std::env::var_os(crate::env::LOGIN) {
        Some(value) if value == "agent" => true,
        Some(value) if !value.is_empty() => {
            return Err(Failure::usage(format!(
                "{} takes agent, or leave it unset for your own login.",
                crate::env::LOGIN
            )));
        }
        _ => {
            serving
                && (crate::cloud::account::env_token().is_some()
                    || config.is_none_or(|config| AgentLogin::path(config).exists()))
        }
    };
    ACTING.store(agent, Ordering::Relaxed);
    Ok(())
}

pub(crate) fn serving_mcp() -> bool {
    SERVING.load(Ordering::Relaxed)
}

/// Whether `PLOYZ_LOGIN` names the agent login, so nothing else stands in for it.
pub(crate) fn named() -> bool {
    std::env::var_os(crate::env::LOGIN).is_some_and(|value| value == "agent")
}

/// Whether this process acts as the agent login.
pub(crate) fn acting() -> bool {
    ACTING.load(Ordering::Relaxed)
}

/// What `agent.json` holds. Both secrets stay on this computer: Cloud keeps only a hash of
/// the token, and each Server only the key's public half.
#[derive(Serialize, Deserialize)]
pub(crate) struct AgentLogin {
    pub(crate) cloud: String,
    pub(crate) organization: Organization,
    pub(crate) token_id: String,
    pub(crate) token: Secret,
    /// The agent key's seed, as 64 hex digits.
    pub(crate) key: Secret,
}

impl AgentLogin {
    pub(crate) fn path(config: &Path) -> PathBuf {
        crate::config_dir::ConfigDir::new(config).agent_login()
    }

    /// The agent login stored beside `config`, or `None` when there is none.
    ///
    /// # Errors
    /// Returns a file that can't be read or isn't an agent login.
    pub(crate) fn load(config: &Path) -> Result<Option<Self>, LoginError> {
        let path = Self::path(config);
        match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map(Some)
                .map_err(|source| LoginError::Corrupt { path, source }),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(source) => Err(LoginError::Store { path, source }),
        }
    }

    /// Save it beside `config`, never over an agent login already there: of two logins at
    /// once, the second finds the first's and undoes its own.
    ///
    /// # Errors
    /// Returns `AlreadyExists` when an agent login is already there.
    pub(crate) fn create(&self, config: &Path) -> io::Result<()> {
        let contents = serde_json::to_vec_pretty(self).map_err(io::Error::other)?;
        crate::atomic_file::create(
            &Self::path(config),
            &contents,
            crate::atomic_file::OWNER_ONLY,
        )
    }

    pub(crate) fn credential(&self) -> Credential {
        Credential::Token {
            cloud: self.cloud.clone(),
            token: self.token.clone(),
            from: TokenFrom::AgentLogin,
        }
    }

    /// The agent key.
    ///
    /// # Errors
    /// Returns a command error when `agent.json` holds no key's 64 hex digits.
    pub(crate) fn signing(&self) -> Result<DeviceSigning, Failure> {
        hex::decode(self.key.expose())
            .ok()
            .and_then(|bytes| <[u8; 32]>::try_from(bytes).ok())
            .map(|seed| DeviceSigning::from_seed(&seed))
            .ok_or_else(|| {
                Failure::conflict(
                    "This computer's agent login holds no agent key. Run ployz logout --agent, then ployz login --agent again.",
                )
            })
    }

    /// The agent key's code, as `ployz key ls` shows it.
    ///
    /// # Errors
    /// As [`Self::signing`].
    pub(crate) fn code(&self) -> Result<DeviceCode, Failure> {
        let key: DeviceKey = self.signing()?.device_key();
        Ok(key.code())
    }
}
