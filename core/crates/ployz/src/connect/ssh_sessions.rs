use std::{
    fs::{File, OpenOptions},
    io,
    os::unix::fs::OpenOptionsExt as _,
    path::{Path, PathBuf},
    time::Duration,
};

use rustix::fs::{FlockOperation, flock};
use sha2::{Digest as _, Sha256};
use tokio::time::Instant;

use super::ConnectError;
use crate::context::SshDestination;

/// Sessions this computer keeps open at once over one Server's shared SSH connection. sshd
/// refuses an eleventh by default (`MaxSessions 10`), and ssh then opens a connection of
/// its own for it.
pub(super) const SESSIONS: usize = 8;

const SLOT_WAIT: Duration = Duration::from_secs(20);
const SLOT_POLL: Duration = Duration::from_millis(250);

pub(super) struct SessionLocks {
    directory: PathBuf,
    key: String,
}

pub(super) struct SessionSlot(#[expect(dead_code, reason = "held for its lock")] File);

pub(super) struct SharedConnectionTurn(#[expect(dead_code, reason = "held for its lock")] File);

impl SessionLocks {
    pub(super) fn beside(control_path: &Path, destination: &SshDestination) -> Option<Self> {
        let directory = control_path.parent()?.to_path_buf();
        let digest = Sha256::digest(
            format!(
                "{}:{}",
                destination.target(),
                destination.port().unwrap_or(22)
            )
            .as_bytes(),
        );
        let mut key = hex::encode(digest);
        key.truncate(20);
        Some(Self { directory, key })
    }

    pub(super) async fn session(&self) -> Result<SessionSlot, ConnectError> {
        let until = Instant::now() + SLOT_WAIT;
        loop {
            for place in 0..SESSIONS {
                if let Some(held) = self.try_lock(&format!("session{place}"))? {
                    return Ok(SessionSlot(held));
                }
            }
            if Instant::now() >= until {
                return Err(ConnectError::SshSessionsInUse);
            }
            tokio::time::sleep(SLOT_POLL).await;
        }
    }

    pub(super) async fn shared_connection_turn(&self) -> io::Result<SharedConnectionTurn> {
        loop {
            if let Some(held) = self.try_lock("master")? {
                return Ok(SharedConnectionTurn(held));
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    fn try_lock(&self, name: &str) -> io::Result<Option<File>> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(
                self.directory
                    .join(format!("ployz_ssh_{}.{name}.lock", self.key)),
            )?;
        match flock(&file, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => Ok(Some(file)),
            Err(rustix::io::Errno::WOULDBLOCK) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }
}
