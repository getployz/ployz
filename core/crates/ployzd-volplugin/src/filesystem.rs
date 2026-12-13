use std::{
    fs, io,
    os::unix::fs::{MetadataExt, OpenOptionsExt, chown},
    path::Path,
};

use ployz_core::private_fs::{Durability, Replace, TempName, replace_file};

/// Mode of the Machine API socket, whether systemd or ployzd binds it.
pub const MACHINE_API_SOCKET_MODE: u32 = 0o660;
/// Mode of the Ployz runtime and data directories.
pub const PLOYZ_DIR_MODE: u32 = 0o750;

/// A single process owns this claim. A child between fork and exec can
/// hold a duplicate descriptor when its parent releases the claim.
#[derive(Debug)]
pub struct ProcessLock(fs::File);

impl ProcessLock {
    /// Returns None when another process owns the file.
    ///
    /// # Errors
    /// Returns any failure to open or lock the file.
    pub fn claim(path: impl AsRef<Path>, mode: u32) -> io::Result<Option<Self>> {
        let file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(mode)
            .open(path)?;
        match file.try_lock() {
            Ok(()) => Ok(Some(Self(file))),
            Err(fs::TryLockError::WouldBlock) => Ok(None),
            Err(fs::TryLockError::Error(error)) => Err(error),
        }
    }
}

impl Drop for ProcessLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// The file [`atomic_write`] writes before it renames it over `path`.
#[must_use]
pub fn temporary_path(path: &Path) -> std::path::PathBuf {
    TempName::Sibling.path(path)
}

pub fn atomic_write(path: &Path, contents: &[u8], mode: u32) -> io::Result<()> {
    replace_file(
        path,
        contents,
        Replace {
            mode,
            durability: Durability::FileAndDirectory,
            temp: TempName::Sibling,
        },
    )
    .map_err(io::Error::from)
}

pub fn set_ployz_group(path: &Path) -> io::Result<()> {
    let metadata = fs::metadata(path)?;
    let gid = if fs::metadata("/proc/self")?.uid() == 0 {
        group_gid("ployz").unwrap_or(0)
    } else {
        metadata.gid()
    };
    chown(path, None, Some(gid))
}

fn group_gid(name: &str) -> Option<u32> {
    fs::read_to_string("/etc/group")
        .ok()?
        .lines()
        .find_map(|line| {
            let mut fields = line.split(':');
            (fields.next()? == name)
                .then(|| fields.nth(1)?.parse().ok())
                .flatten()
        })
}

#[cfg(test)]
mod tests {
    use std::{fs, os::unix::fs::MetadataExt as _};

    use super::{ProcessLock, atomic_write, temporary_path};

    #[test]
    fn a_childs_duplicate_descriptor_cannot_block_a_daemon_restart() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("socket.lock");
        let claim = || ProcessLock::claim(&path, 0o600).unwrap();
        let owner = claim().unwrap();
        let inherited = owner.0.try_clone().unwrap();
        assert!(claim().is_none());
        drop(owner);
        let successor = claim().expect("the owner has finished");
        drop(inherited);
        assert!(claim().is_none());
        drop(successor);
        assert!(claim().is_some());
    }

    #[test]
    fn an_atomic_write_replaces_the_file_at_its_mode_and_reuses_a_stale_sibling_temporary() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("spec.json");
        assert_eq!(temporary_path(&path), directory.path().join("spec.tmp"));
        fs::write(&path, b"old").unwrap();
        fs::write(
            temporary_path(&path),
            b"stale and longer than the new bytes",
        )
        .unwrap();
        atomic_write(&path, b"new", 0o640).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new");
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o640);
        assert!(!temporary_path(&path).exists());
    }

    #[test]
    fn a_bare_file_name_is_written_and_then_its_empty_directory_cannot_be_synced() {
        let name = format!("atomic-write-bare-{}.json", std::process::id());
        let path = std::path::Path::new(&name);
        let error = atomic_write(path, b"bare", 0o600).unwrap_err();
        let written = fs::read(path);
        let _ = fs::remove_file(path);
        assert_eq!(written.unwrap(), b"bare");
        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
        assert_eq!(error.to_string(), "No such file or directory (os error 2)");
    }

    #[test]
    fn a_path_with_no_parent_is_an_io_error() {
        for path in ["", "/"] {
            atomic_write(std::path::Path::new(path), b"x", 0o600).unwrap_err();
        }
    }

    #[test]
    fn an_atomic_write_that_fails_returns_the_io_error() {
        let directory = tempfile::tempdir().unwrap();
        let error =
            atomic_write(&directory.path().join("absent").join("file"), b"x", 0o600).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
    }
}
