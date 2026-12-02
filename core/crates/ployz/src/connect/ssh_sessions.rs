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

use crate::context::SshDestination;

/// Sessions this computer keeps open at once over one Server's shared SSH connection. sshd
/// refuses an eleventh by default (`MaxSessions 10`), and ssh then opens a connection of
/// its own for it: the login a 1 GB Server can't take ninety of.
pub(super) const SESSIONS: usize = 8;

const SLOT_WAIT: Duration = Duration::from_secs(20);
const SLOT_POLL: Duration = Duration::from_millis(250);

/// The locks that keep this computer's sessions to one Server within its shared connection,
/// across every `ployz` process running here. Each is a file lock, so a process that dies
/// gives its own back.
pub(super) struct SessionLocks {
    directory: PathBuf,
    key: String,
}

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

    /// One of [`SESSIONS`] places, held until the returned file drops. A dial that finds
    /// none free for 20 seconds fails as one to retry, so a caller can try another Server.
    pub(super) async fn session(&self) -> io::Result<File> {
        let until = Instant::now() + SLOT_WAIT;
        loop {
            for place in 0..SESSIONS {
                if let Some(held) = self.try_lock(&format!("session{place}"))? {
                    return Ok(held);
                }
            }
            if Instant::now() >= until {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    format!(
                        "all {SESSIONS} SSH sessions this computer keeps to the Server are in use"
                    ),
                ));
            }
            tokio::time::sleep(SLOT_POLL).await;
        }
    }

    /// The right to start the shared connection, so that processes dialing at once share
    /// the first one's connection instead of each opening its own.
    pub(super) async fn master(&self) -> io::Result<File> {
        loop {
            if let Some(held) = self.try_lock("master")? {
                return Ok(held);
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
