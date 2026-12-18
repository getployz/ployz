use std::{
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    time::Duration,
};

use ployz_core::{
    Fetched, MachineVersion, RELEASE_PUBLIC_KEYS, RELEASE_SIGNATURE_ASSET, ReleaseCache,
    ReleaseDownloadError, ReleaseDownloads, release_mirrors, verify_release_checksums,
};
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use tokio::time::timeout;

use super::ProvisionError;

pub(super) const VERSION_TIMEOUT: Duration = Duration::from_secs(10);

/// This CLI release's daemon archive for one Linux architecture, with the sha256 its
/// `checksums.txt` gives it once that file's signature checks against the release key.
pub(super) struct Release {
    archive: &'static str,
    sha256: String,
    checksums: Vec<u8>,
    signature: Vec<u8>,
    mirrors: Mirrors,
}

/// Where a [`Release`]'s archive is downloaded from.
enum Mirrors {
    /// The [`release_mirrors`], keeping what downloads in `kept`.
    Published {
        downloads: ReleaseDownloads,
        kept: Kept,
    },
    /// A local release directory, for tests.
    #[cfg(test)]
    Local(PathBuf),
}

/// Where downloads are kept so a rerun reuses them: the host's [`ReleaseCache`] when this CLI
/// sets up the host it runs on, else this user's cache directory.
struct Kept {
    cache: ReleaseCache,
}

const RELEASE: &str = concat!("v", env!("CARGO_PKG_VERSION"));

fn this_version() -> Result<MachineVersion, ProvisionError> {
    MachineVersion::parse(env!("CARGO_PKG_VERSION"))
        .map_err(|error| ProvisionError::BootstrapVerification(error.to_string()))
}

impl Release {
    /// Verify this release's `checksums.txt` and its signature for another host, downloading
    /// them from the [`release_mirrors`], without the archive itself.
    pub(super) async fn verify(architecture: &str) -> Result<Self, ProvisionError> {
        let cache = std::env::var_os("XDG_CACHE_HOME")
            .filter(|directory| !directory.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))
            .unwrap_or_else(std::env::temp_dir)
            .join("ployz")
            .join("releases");
        let kept = Kept {
            cache: ReleaseCache::new(cache),
        };
        Self::published(architecture, kept).await
    }

    /// [`Release::verify`] for the host this runs on, as root, reusing what an earlier run kept.
    pub(super) async fn verify_here() -> Result<Self, ProvisionError> {
        let kept = Kept {
            cache: ReleaseCache::on_host(),
        };
        Self::published(std::env::consts::ARCH, kept).await
    }

    async fn published(architecture: &str, kept: Kept) -> Result<Self, ProvisionError> {
        let archive = daemon_archive(architecture)?;
        let version = this_version()?;
        let downloads = ReleaseDownloads::published("ployz-bootstrap", |line| {
            crate::ui::note(line);
        })
        .map_err(|error| ProvisionError::BootstrapIo {
            stage: "set up the release download",
            source: io::Error::other(error),
        })?;
        if let Some(earlier) = kept.cache.signed_checksums(&version) {
            match verified(
                &RELEASE_PUBLIC_KEYS,
                archive,
                &earlier.checksums,
                Some(&earlier.signature),
            ) {
                Ok(sha256) => {
                    return Ok(Self {
                        archive,
                        sha256,
                        checksums: earlier.checksums,
                        signature: earlier.signature,
                        mirrors: Mirrors::Published { downloads, kept },
                    });
                }
                Err(_) => kept.cache.forget(&version),
            }
        }
        let checksums = downloads
            .get(&format!("{RELEASE}/checksums.txt"))
            .await
            .and_then(|checksums| {
                checksums.ok_or_else(|| ReleaseDownloadError::NotFound {
                    asset: format!("{RELEASE}/checksums.txt"),
                })
            })
            .map_err(download_failed(&downloads))?;
        let signature = downloads
            .get(&format!("{RELEASE}/{RELEASE_SIGNATURE_ASSET}"))
            .await
            .map_err(download_failed(&downloads))?;
        let sha256 = verified(
            &RELEASE_PUBLIC_KEYS,
            archive,
            &checksums,
            signature.as_deref(),
        )?;
        let signature = signature.unwrap_or_default();
        kept.cache
            .keep_signed_checksums(&version, &checksums, &signature)
            .map_err(|source| ProvisionError::BootstrapIo {
                stage: "keep the release checksums",
                source,
            })?;
        Ok(Self {
            archive,
            sha256,
            checksums,
            signature,
            mirrors: Mirrors::Published { downloads, kept },
        })
    }

    /// A release directory's release, verified like a download.
    #[cfg(test)]
    pub(super) fn from_release_dir(
        release: &Path,
        architecture: &str,
    ) -> Result<Self, ProvisionError> {
        let read_if_present = |name: &str| match fs::read(release.join(name)) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(source) => Err(ProvisionError::BootstrapIo {
                stage: "read local bootstrap release",
                source,
            }),
        };
        let checksums = fs::read(release.join("checksums.txt")).map_err(|source| {
            ProvisionError::BootstrapIo {
                stage: "read local bootstrap release",
                source,
            }
        })?;
        let archive = daemon_archive(architecture)?;
        let signature = read_if_present(RELEASE_SIGNATURE_ASSET)?;
        let sha256 = verified(
            &[&ployz_testkit::release_key::release_public_key()],
            archive,
            &checksums,
            signature.as_deref(),
        )?;
        Ok(Self {
            archive,
            sha256,
            checksums,
            signature: signature.unwrap_or_default(),
            mirrors: Mirrors::Local(release.to_owned()),
        })
    }

    /// The verified `checksums.txt` and its signature, by name. Staged beside the archive, they
    /// let the installer verify the archive itself without downloading anything.
    pub(super) fn signed_checksums(&self) -> [(&'static str, &[u8]); 2] {
        [
            ("checksums.txt", &self.checksums),
            (RELEASE_SIGNATURE_ASSET, &self.signature),
        ]
    }

    pub(super) fn archive(&self) -> &'static str {
        self.archive
    }

    /// The archive's sha256 from the verified `checksums.txt`.
    pub(super) fn sha256(&self) -> &str {
        &self.sha256
    }

    /// Where the archive can be downloaded, in the order to try them.
    pub(super) fn urls(&self) -> Vec<String> {
        match &self.mirrors {
            Mirrors::Published { .. } => release_mirrors()
                .iter()
                .map(|mirror| format!("{mirror}/{RELEASE}/{}", self.archive))
                .collect(),
            #[cfg(test)]
            Mirrors::Local(directory) => {
                vec![format!("file://{}", directory.join(self.archive).display())]
            }
        }
    }

    /// Download the archive, or reuse the one an earlier run kept, and extract its daemon once
    /// its sha256 matches.
    pub(super) async fn download(&self) -> Result<Bootstrap, ProvisionError> {
        let path = match &self.mirrors {
            Mirrors::Published { downloads, kept } => {
                let path = kept
                    .cache
                    .archive(&this_version()?, &self.sha256, self.archive);
                let fetched = downloads
                    .archive(&format!("{RELEASE}/{}", self.archive), &path, &self.sha256)
                    .await
                    .map_err(download_failed(downloads))?;
                if fetched == Fetched::Kept {
                    crate::ui::note(format!(
                        "Using Ployz {} downloaded earlier",
                        env!("CARGO_PKG_VERSION")
                    ));
                }
                path
            }
            #[cfg(test)]
            Mirrors::Local(directory) => directory.join(self.archive),
        };
        let archive = fs::read(&path).map_err(|source| ProvisionError::BootstrapIo {
            stage: "read the bootstrap daemon archive",
            source,
        })?;
        Bootstrap::extract(self, &archive).await
    }
}

fn download_failed(
    downloads: &ReleaseDownloads,
) -> impl Fn(ReleaseDownloadError) -> ProvisionError {
    let hosts = downloads.hosts();
    move |error| match error {
        ReleaseDownloadError::Io { source, .. } => ProvisionError::BootstrapIo {
            stage: "keep the downloaded release",
            source,
        },
        ReleaseDownloadError::Mismatch { .. } => {
            ProvisionError::BootstrapVerification(error.to_string())
        }
        ReleaseDownloadError::NotFound { .. } | ReleaseDownloadError::Network { .. } => {
            ProvisionError::BootstrapDownload {
                hosts: hosts.clone(),
                source: error,
            }
        }
    }
}

/// The daemon that sets up the host this runs on: the installed one when it already is this
/// CLI's release, so a rerun downloads nothing, else a verified download.
pub(super) enum Installer {
    Installed(PathBuf),
    Downloaded(Bootstrap),
}

impl Installer {
    pub(super) async fn for_this_host(installed: &Path) -> Result<Self, ProvisionError> {
        let mut command = Command::new(installed);
        command.arg("version");
        if verify_command_version("check installed daemon", command, VERSION_TIMEOUT)
            .await
            .is_ok()
        {
            return Ok(Self::Installed(installed.to_owned()));
        }
        Ok(Self::Downloaded(
            Release::verify_here().await?.download().await?,
        ))
    }
}

/// A verified copy of this CLI release's daemon, owned by a private directory that also holds
/// the release's archive and signed checksums, for the installer to install from.
pub(super) struct Bootstrap {
    /// Removes the extracted daemon on drop.
    _directory: TempDir,
    archive: PathBuf,
    daemon: PathBuf,
}

impl Bootstrap {
    async fn extract(release: &Release, archive: &[u8]) -> Result<Self, ProvisionError> {
        let actual = hex::encode(Sha256::digest(archive));
        if actual != release.sha256 {
            return Err(ProvisionError::BootstrapVerification(format!(
                "{} checksum was {actual}, expected {}",
                release.archive, release.sha256
            )));
        }
        let directory = tempfile::Builder::new()
            .prefix("ployz-bootstrap-")
            .tempdir()
            .map_err(|source| ProvisionError::BootstrapIo {
                stage: "create bootstrap directory",
                source,
            })?;
        let archive_path = directory.path().join(release.archive);
        fs::write(&archive_path, archive).map_err(|source| ProvisionError::BootstrapIo {
            stage: "stage bootstrap daemon archive",
            source,
        })?;
        for (name, bytes) in release.signed_checksums() {
            fs::write(directory.path().join(name), bytes).map_err(|source| {
                ProvisionError::BootstrapIo {
                    stage: "stage bootstrap release checksums",
                    source,
                }
            })?;
        }
        let daemon = directory.path().join("ployzd");
        let mut extract = Command::new("tar");
        extract
            .arg("-xzf")
            .arg(&archive_path)
            .arg("-C")
            .arg(directory.path())
            .arg("ployzd");
        command_status("extract bootstrap daemon", extract).await?;
        fs::set_permissions(&daemon, fs::Permissions::from_mode(0o700)).map_err(|source| {
            ProvisionError::BootstrapIo {
                stage: "mark bootstrap daemon executable",
                source,
            }
        })?;

        Ok(Self {
            _directory: directory,
            archive: archive_path,
            daemon,
        })
    }

    pub(super) fn archive(&self) -> &Path {
        &self.archive
    }

    pub(super) fn daemon(&self) -> &Path {
        &self.daemon
    }

    pub(super) async fn verify_local_version(&self) -> Result<(), ProvisionError> {
        let mut command = Command::new(&self.daemon);
        command.arg("version");
        verify_command_version("preflight bootstrap daemon", command, VERSION_TIMEOUT).await
    }
}

pub(super) async fn verify_command_version(
    stage: &'static str,
    command: Command,
    budget: Duration,
) -> Result<(), ProvisionError> {
    let output = command_output(command, budget)
        .await
        .map_err(|source| ProvisionError::BootstrapIo { stage, source })?;
    if !output.status.success() {
        return Err(ProvisionError::BootstrapCommand {
            stage,
            status: output.status,
        });
    }
    let observed = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if observed == env!("CARGO_PKG_VERSION") {
        Ok(())
    } else {
        Err(ProvisionError::BootstrapVerification(format!(
            "bootstrap daemon reported version {observed:?}, expected {}",
            env!("CARGO_PKG_VERSION")
        )))
    }
}

/// The archive's sha256 from `checksums`, once `signature` verifies them.
fn verified(
    public_keys: &[&str],
    archive: &str,
    checksums: &[u8],
    signature: Option<&[u8]>,
) -> Result<String, ProvisionError> {
    let version = this_version()?;
    let signature = signature.ok_or_else(|| ProvisionError::BootstrapUnsigned(version.clone()))?;
    let signature = std::str::from_utf8(signature).map_err(|error| {
        ProvisionError::BootstrapVerification(format!(
            "{RELEASE_SIGNATURE_ASSET} is not UTF-8: {error}"
        ))
    })?;
    verify_release_checksums(public_keys, checksums, signature, &version)
        .map_err(ProvisionError::BootstrapSignature)?;
    checksum_for(checksums, archive)
}

fn checksum_for(checksums: &[u8], archive_name: &str) -> Result<String, ProvisionError> {
    let checksums = std::str::from_utf8(checksums).map_err(|error| {
        ProvisionError::BootstrapVerification(format!("checksums.txt is not UTF-8: {error}"))
    })?;
    checksums
        .lines()
        .find_map(|line| {
            let mut fields = line.split_whitespace();
            let hash = fields.next()?;
            let name = fields.next()?.trim_start_matches('*');
            (name == archive_name
                && hash.len() == 64
                && hash.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .then(|| hash.to_ascii_lowercase())
        })
        .ok_or_else(|| {
            ProvisionError::BootstrapVerification(format!(
                "checksums.txt has no SHA-256 hash for {archive_name}"
            ))
        })
}

async fn command_status(stage: &'static str, command: Command) -> Result<(), ProvisionError> {
    let status = tokio::process::Command::from(command)
        .status()
        .await
        .map_err(|source| ProvisionError::BootstrapIo { stage, source })?;
    if status.success() {
        Ok(())
    } else {
        Err(ProvisionError::BootstrapCommand { stage, status })
    }
}

/// Capture bounded command output and explicitly kill and reap a timed-out child.
async fn command_output(mut command: Command, budget: Duration) -> io::Result<Output> {
    let mut stdout = tempfile::tempfile()?;
    let mut stderr = tempfile::tempfile()?;
    command
        .stdout(Stdio::from(stdout.try_clone()?))
        .stderr(Stdio::from(stderr.try_clone()?));
    let mut child = tokio::process::Command::from(command).spawn()?;
    let status = match timeout(budget, child.wait()).await {
        Ok(status) => status?,
        Err(_) => {
            if child.try_wait()?.is_none() {
                child.kill().await?;
            }
            let _ = child.wait().await;
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("timed out after {} seconds", budget.as_secs()),
            ));
        }
    };
    Ok(Output {
        status,
        stdout: read_from_start(&mut stdout)?,
        stderr: read_from_start(&mut stderr)?,
    })
}

fn read_from_start(file: &mut File) -> io::Result<Vec<u8>> {
    file.seek(SeekFrom::Start(0))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(bytes)
}

pub(super) fn daemon_archive(architecture: &str) -> Result<&'static str, ProvisionError> {
    ployz_core::daemon_archive(architecture)
        .ok_or_else(|| ProvisionError::UnsupportedArchitecture(architecture.to_owned()))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    fn daemon_reporting(directory: &Path, version: &str) -> PathBuf {
        let daemon = directory.join("ployzd");
        fs::write(&daemon, format!("#!/bin/sh\necho {version}\n")).unwrap();
        fs::set_permissions(&daemon, fs::Permissions::from_mode(0o755)).unwrap();
        daemon
    }

    #[tokio::test]
    async fn an_installed_daemon_of_this_release_downloads_nothing() {
        let directory = tempfile::tempdir().unwrap();
        let installed = daemon_reporting(directory.path(), env!("CARGO_PKG_VERSION"));
        let installer = Installer::for_this_host(&installed).await.unwrap();
        assert!(matches!(installer, Installer::Installed(path) if path == installed));
    }
}
