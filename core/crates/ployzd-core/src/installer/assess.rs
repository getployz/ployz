use std::{
    fs, io,
    os::unix::fs::FileTypeExt,
    path::{Path, PathBuf},
};

use ployz_core::probe_document::ProbeDocument;

use super::{Error, InstallPaths};

pub(super) use ployz_host::{
    PoolPlace, ZFS_SMOKE_BYTES, assess, read_memory_total, read_root_filesystem,
    read_secure_boot_variable, read_virtualization, root_room_blocker,
};

/// What the host answered to a question about itself, or why it didn't. A caller that goes on
/// without an answer says so where it asks: [`Fact::or_report`] names the cause and the fallback,
/// and a caller that stops matches `Unknown` and refuses.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Fact<T> {
    Known(T),
    Unknown(String),
}

impl<T> From<Result<T, String>> for Fact<T> {
    fn from(result: Result<T, String>) -> Self {
        result.map_or_else(Self::Unknown, Self::Known)
    }
}

impl<T> Fact<T> {
    pub(super) fn map<U>(self, change: impl FnOnce(T) -> U) -> Fact<U> {
        match self {
            Self::Known(answer) => Fact::Known(change(answer)),
            Self::Unknown(cause) => Fact::Unknown(cause),
        }
    }

    /// The answer, or `fallback` after printing that `what` couldn't be asked and why.
    pub(super) fn or_report(self, what: &str, fallback: T) -> T {
        match self {
            Self::Known(answer) => answer,
            Self::Unknown(cause) => {
                eprintln!("Couldn't {what}: {cause}");
                fallback
            }
        }
    }
}

pub(super) fn read_facts(
    paths: &InstallPaths,
) -> Result<ployz_core::probe_document::HostFacts, Error> {
    Ok(ployz_host::read_facts(&paths.host())?)
}

/// The document `ployzd install --probe --json` prints and the check-in reads.
pub(super) fn probe_json(document: &ProbeDocument) -> Result<String, Error> {
    document.to_json().map_err(|error| Error::Io {
        stage: "print host probe",
        source: io::Error::other(error),
    })
}

pub(super) fn empty_device(device: &Path) -> Result<PathBuf, Error> {
    let path = fs::canonicalize(device).map_err(|source| Error::Io {
        stage: "resolve ZFS device",
        source,
    })?;
    let metadata = fs::metadata(&path).map_err(|source| Error::Io {
        stage: "inspect ZFS device",
        source,
    })?;
    if !metadata.file_type().is_block_device() {
        return Err(super::refuse(
            "assess ZFS device",
            format!("{} is not a block device", device.display()),
        ));
    }
    let (disks, errors) = ployz_host::read_disks(read_root_filesystem()?);
    if let Some(error) = errors.into_iter().next() {
        return Err(error.into());
    }
    if let Some(reason) = ployz_host::device_blocker(disks.as_deref().unwrap_or_default(), &path) {
        return Err(super::refuse("assess ZFS device", reason.message));
    }
    Ok(path)
}

/// Refuses a root disk under the floor before host preparation changes anything. A disk
/// listing that fails refuses nothing, as the probe's doesn't.
pub(super) fn verify_disk() -> Result<(), Error> {
    let (disks, errors) = ployz_host::read_disks(read_root_filesystem()?);
    for error in errors {
        eprintln!(
            "Couldn't check the disk size: {}",
            ployz_core::error_chain::inline(&error)
        );
    }
    match ployz_host::disk_blocker(disks.as_deref().unwrap_or_default()) {
        Some(blocker) => Err(super::refuse("check the disk", blocker.message)),
        None => Ok(()),
    }
}
