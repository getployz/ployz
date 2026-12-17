//! Material installed as files Caddy loads, one immutable pair per chain and key.
//!
//! A pair's name is a digest of its host, chain and key, so a path a loaded Caddy config
//! names never changes under it. A config Caddy refuses leaves the one it serves usable,
//! because the files that config names stay until [`Installs::prune`] is told otherwise.

use std::{
    collections::BTreeSet,
    fs::{self, OpenOptions},
    io::{self, Read as _},
    os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _, PermissionsExt as _},
    path::{Path, PathBuf},
    time::SystemTime,
};

use ployz_core::private_fs::{Durability, Replace, TempName, replace_file};
use sha2::{Digest as _, Sha256};

use super::{Expect, MAX_CHAIN_BYTES, MAX_KEY_BYTES, Material, MaterialError, Trust};
use crate::filesystem::set_ployz_group;

/// The directory holds keys: only root writes it, and the ployz group may enter it.
const DIRECTORY_MODE: u32 = 0o750;
const CERTIFICATE_MODE: u32 = 0o640;
const KEY_MODE: u32 = 0o600;
/// Under the daemon's data directory, beside `caddy.json`.
const CERTS_DIRECTORY: &str = "ingress/caddy/certs";
const CERTIFICATE_SUFFIX: &str = ".crt";
const KEY_SUFFIX: &str = ".key";

/// One installed pair, named by its stem.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(crate) struct Installed {
    stem: String,
}

impl Installed {
    /// The certificate's file name in the certificate directory.
    #[must_use]
    pub(crate) fn certificate_file(&self) -> String {
        format!("{}{CERTIFICATE_SUFFIX}", self.stem)
    }

    /// The key's file name in the certificate directory.
    #[must_use]
    pub(crate) fn key_file(&self) -> String {
        format!("{}{KEY_SUFFIX}", self.stem)
    }

    /// The certificate path as Caddy's container sees it.
    #[must_use]
    pub(crate) fn caddy_certificate(&self) -> String {
        format!(
            "{}/{}",
            ployz_core::ingress_certs_dir(),
            self.certificate_file()
        )
    }

    /// The key path as Caddy's container sees it.
    #[must_use]
    pub(crate) fn caddy_key(&self) -> String {
        format!("{}/{}", ployz_core::ingress_certs_dir(), self.key_file())
    }

    /// The tag a Caddy TLS policy selects this pair by.
    #[must_use]
    pub(crate) fn tag(&self) -> &str {
        &self.stem
    }

    /// The pair `tag` names, from a loaded Caddy config or a restart's scan. It holds
    /// nothing until [`Installs::read`] checks the files again.
    #[must_use]
    pub(crate) fn from_tag(tag: &str) -> Option<Self> {
        is_stem(tag).then(|| Self {
            stem: tag.to_owned(),
        })
    }
}

/// Why installed material could not be read back.
#[derive(Debug, thiserror::Error)]
pub(crate) enum ReadError {
    #[error("read installed certificate material")]
    Io(#[from] io::Error),
    #[error(transparent)]
    Material(#[from] MaterialError),
    /// The files no longer hold what their name was made from.
    #[error("installed certificate material changed after install")]
    Changed,
}

/// `<data_dir>/ingress/caddy/certs`, which Caddy's `/config` mount shows as
/// `ingress_certs_dir()`.
///
/// Writes take `&mut self`, so one owner installs and prunes and never both at once.
#[derive(Debug)]
pub(crate) struct Installs {
    directory: PathBuf,
}

impl Installs {
    #[must_use]
    pub(crate) fn under(data_dir: &Path) -> Self {
        Self {
            directory: data_dir.join(CERTS_DIRECTORY),
        }
    }

    /// Every complete pair here, for a restart to find what it installed before. Each is
    /// checked again only by [`Installs::read`].
    ///
    /// # Errors
    /// The directory is a symlink or could not be listed.
    pub(crate) fn installed(&self) -> io::Result<BTreeSet<Installed>> {
        let mut found = BTreeSet::new();
        match fs::symlink_metadata(&self.directory) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(found),
            result => check_is_directory(&result?)?,
        }
        for entry in fs::read_dir(&self.directory)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(installed) = name
                .to_str()
                .and_then(|name| name.strip_suffix(CERTIFICATE_SUFFIX))
                .and_then(Installed::from_tag)
            else {
                continue;
            };
            let is_file = |suffix| {
                fs::symlink_metadata(self.path(&installed, suffix))
                    .is_ok_and(|metadata| metadata.file_type().is_file())
            };
            if is_file(CERTIFICATE_SUFFIX) && is_file(KEY_SUFFIX) {
                found.insert(installed);
            }
        }
        Ok(found)
    }

    /// Write `material`'s pair unless the same pair is already there.
    ///
    /// # Errors
    /// The directory is a symlink or not a directory, or a write failed. A failed write
    /// leaves every earlier pair as it was.
    pub(crate) fn install(&mut self, material: &Material) -> io::Result<Installed> {
        self.prepare()?;
        let installed = Installed {
            stem: stem(material),
        };
        self.write(
            &installed,
            KEY_SUFFIX,
            material.key_pem().as_bytes(),
            KEY_MODE,
        )?;
        self.write(
            &installed,
            CERTIFICATE_SUFFIX,
            material.chain_pem().as_bytes(),
            CERTIFICATE_MODE,
        )?;
        Ok(installed)
    }

    /// Read `installed` back and check it again as fresh input.
    ///
    /// # Errors
    /// The files are missing, symlinks or oversize, fail [`Material::validate`], or no
    /// longer hold the pair their name was made from.
    pub(crate) fn read(
        &self,
        installed: &Installed,
        expect: &Expect<'_>,
        trust: &Trust,
        now: SystemTime,
    ) -> Result<Material, ReadError> {
        self.check_directory()?;
        let chain = read_limited(&self.path(installed, CERTIFICATE_SUFFIX), MAX_CHAIN_BYTES)?;
        let key = zeroize::Zeroizing::new(read_limited(
            &self.path(installed, KEY_SUFFIX),
            MAX_KEY_BYTES,
        )?);
        let material = Material::validate(&chain, &key, expect, trust, now)?;
        if stem(&material) != installed.stem {
            return Err(ReadError::Changed);
        }
        Ok(material)
    }

    /// Remove every pair this directory holds except `keep`, and any write a crash left.
    /// Call it only once the Caddy config that serves names no other pair, so a refused
    /// load can still fall back to what `keep` holds. Files with other names are left.
    ///
    /// # Errors
    /// The directory is a symlink or a removal failed.
    pub(crate) fn prune(&mut self, keep: &BTreeSet<Installed>) -> io::Result<()> {
        match fs::symlink_metadata(&self.directory) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            result => check_is_directory(&result?)?,
        }
        for entry in fs::read_dir(&self.directory)? {
            let entry = entry?;
            if !entry.file_type()?.is_file() {
                continue;
            }
            let name = entry.file_name();
            let Some(stem) = name.to_str().and_then(owned_stem) else {
                continue;
            };
            if !keep.iter().any(|installed| installed.stem == stem) {
                fs::remove_file(entry.path())?;
            }
        }
        Ok(())
    }

    fn prepare(&self) -> io::Result<()> {
        match fs::symlink_metadata(&self.directory) {
            Ok(metadata) => check_is_directory(&metadata)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                if let Some(parent) = self.directory.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::DirBuilder::new()
                    .mode(DIRECTORY_MODE)
                    .create(&self.directory)?;
            }
            Err(error) => return Err(error),
        }
        fs::set_permissions(&self.directory, fs::Permissions::from_mode(DIRECTORY_MODE))?;
        set_ployz_group(&self.directory)
    }

    fn check_directory(&self) -> io::Result<()> {
        check_is_directory(&fs::symlink_metadata(&self.directory)?)
    }

    fn write(
        &self,
        installed: &Installed,
        suffix: &str,
        contents: &[u8],
        mode: u32,
    ) -> io::Result<()> {
        let path = self.path(installed, suffix);
        match read_limited(&path, contents.len()) {
            Ok(held) if held == contents => {
                drop(zeroize::Zeroizing::new(held));
                return Ok(());
            }
            Ok(held) => drop(zeroize::Zeroizing::new(held)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            // A symlink, a directory or an oversize file: the rename below replaces the name.
            Err(_) => {}
        }
        // A unique temporary is created new, so a planted symlink there is refused.
        replace_file(
            &path,
            contents,
            Replace {
                mode,
                durability: Durability::FileAndDirectory,
                temp: TempName::Unique,
            },
        )?;
        set_ployz_group(&path)
    }

    fn path(&self, installed: &Installed, suffix: &str) -> PathBuf {
        self.directory.join(format!("{}{suffix}", installed.stem))
    }
}

/// A fixed-length digest of the host, chain and key, so a 253-character host stays under
/// `NAME_MAX` and a pair's name never names other bytes.
fn stem(material: &Material) -> String {
    let mut digest = Sha256::new();
    for part in [
        material.host().as_str(),
        material.chain_pem(),
        material.key_pem(),
    ] {
        digest.update((part.len() as u64).to_le_bytes());
        digest.update(part.as_bytes());
    }
    hex::encode(digest.finalize())
}

fn is_stem(stem: &str) -> bool {
    stem.len() == 64
        && stem
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// The stem of a file this module writes: a pair's file, or a temporary a crash left.
fn owned_stem(name: &str) -> Option<&str> {
    let pair = name
        .strip_suffix(CERTIFICATE_SUFFIX)
        .or_else(|| name.strip_suffix(KEY_SUFFIX));
    // `TempName::Unique` writes `.{name}.{pid}.{n}.tmp`.
    let temporary = || {
        let rest = name.strip_prefix('.')?.strip_suffix(".tmp")?;
        let (stem, _) = rest.split_once('.')?;
        Some(stem)
    };
    pair.or_else(temporary).filter(|stem| is_stem(stem))
}

fn check_is_directory(metadata: &fs::Metadata) -> io::Result<()> {
    if metadata.file_type().is_dir() {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "certificate directory is not a directory",
        ))
    }
}

/// Read a regular file without following a symlink, refusing one over `limit` bytes.
fn read_limited(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(path)?;
    if !file.metadata()?.file_type().is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "not a regular file",
        ));
    }
    let mut contents = Vec::new();
    file.take(u64::try_from(limit).unwrap_or(u64::MAX).saturating_add(1))
        .read_to_end(&mut contents)?;
    if contents.len() > limit {
        drop(zeroize::Zeroizing::new(contents));
        return Err(io::Error::new(io::ErrorKind::InvalidData, "file too large"));
    }
    Ok(contents)
}
