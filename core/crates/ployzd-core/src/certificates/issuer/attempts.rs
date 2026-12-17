//! This Machine's own record of the orders it started for one hostname, one file per hostname.
//! Only the local issuer writes it, and it holds no secret.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use ployz_core::IngressHost;
use ployz_decide::issuance::Attempts;

use crate::filesystem::atomic_write;

/// The record for `host`, empty when none was written. A record that does not parse is an
/// error, so a damaged file cannot reset the budget.
pub(crate) fn load(dir: &Path, host: &IngressHost) -> io::Result<Attempts> {
    match fs::read(path(dir, host)) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Attempts::default()),
        Err(error) => Err(error),
    }
}

pub(crate) fn save(dir: &Path, host: &IngressHost, attempts: &Attempts) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    atomic_write(&path(dir, host), &serde_json::to_vec(attempts)?, 0o600)
}

fn path(dir: &Path, host: &IngressHost) -> PathBuf {
    dir.join(format!("{}.json", host.as_str()))
}
