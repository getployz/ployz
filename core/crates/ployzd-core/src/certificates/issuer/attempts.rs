//! This Machine's own record of the orders it started for one hostname. Only the local issuer
//! writes it, one file per hostname, and it holds no secret.

use std::{
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use ployz_core::IngressHost;
use serde::{Deserialize, Serialize};

use super::plan::ATTEMPT_BUDGET;
use crate::filesystem::atomic_write;

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Attempts {
    /// When this Machine first wanted the hostname with nothing usable, in Unix seconds.
    first_wanted: Option<u64>,
    /// The latest order starts, at most [`ATTEMPT_BUDGET`].
    starts: Vec<u64>,
    /// Failures since the last success.
    failures: u32,
    last_failure: Option<u64>,
}

impl Attempts {
    /// The record for `host`, empty when none was written. A record that does not parse is an
    /// error, so a damaged file cannot reset the budget.
    pub(crate) fn load(dir: &Path, host: &IngressHost) -> io::Result<Self> {
        match fs::read(path(dir, host)) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error),
        }
    }

    pub(crate) fn save(&self, dir: &Path, host: &IngressHost) -> io::Result<()> {
        fs::create_dir_all(dir)?;
        atomic_write(&path(dir, host), &serde_json::to_vec(self)?, 0o600)
    }

    #[must_use]
    pub(crate) fn first_wanted(&self) -> Option<SystemTime> {
        self.first_wanted.map(time)
    }

    #[must_use]
    pub(crate) fn starts(&self) -> Vec<SystemTime> {
        self.starts.iter().copied().map(time).collect()
    }

    #[must_use]
    pub(crate) fn failures(&self) -> u32 {
        self.failures
    }

    #[must_use]
    pub(crate) fn last_failure(&self) -> Option<SystemTime> {
        self.last_failure.map(time)
    }

    /// Notes that nothing usable is held from `now`, keeping an earlier note. Whether it changed.
    pub(crate) fn wanted(&mut self, now: SystemTime) -> bool {
        let changed = self.first_wanted.is_none();
        self.first_wanted.get_or_insert(seconds(now));
        changed
    }

    /// Usable material is held, so a later loss starts the rank delay again.
    pub(crate) fn served(&mut self) -> bool {
        self.first_wanted.take().is_some()
    }

    pub(crate) fn started(&mut self, now: SystemTime) {
        self.starts.push(seconds(now));
        self.starts.sort_unstable();
        let excess = self.starts.len().saturating_sub(ATTEMPT_BUDGET);
        self.starts.drain(..excess);
    }

    pub(crate) fn failed(&mut self, now: SystemTime) {
        self.failures = self.failures.saturating_add(1);
        self.last_failure = Some(seconds(now));
    }

    pub(crate) fn succeeded(&mut self) {
        self.failures = 0;
        self.last_failure = None;
        self.first_wanted = None;
    }
}

fn path(dir: &Path, host: &IngressHost) -> PathBuf {
    dir.join(format!("{}.json", host.as_str()))
}

fn seconds(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn time(seconds: u64) -> SystemTime {
    UNIX_EPOCH
        .checked_add(Duration::from_secs(seconds))
        .unwrap_or(UNIX_EPOCH)
}
