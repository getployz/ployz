//! Release selection, acquisition, verification, and activation.

use std::{
    ffi::OsStr,
    fs::{self, File},
    io,
    os::unix::fs::PermissionsExt,
    path::Path,
    sync::OnceLock,
    time::Duration,
};

#[cfg(not(test))]
use std::os::unix::fs::chown;

use sha2::{Digest, Sha256};
use tempfile::TempDir;
use tokio::{process::Command, time::timeout};

use super::{Error, InstallPaths, daemon_archive, run_command};
use ployz_core::{
    MachineRelease, MachineUpgradeStage, MachineVersion, RELEASE_SIGNATURE_ASSET, ReleaseCache,
    ReleaseDownloadError, ReleaseDownloads,
    private_fs::{Durability, create_private_file},
    release_channel_url, verify_release_checksums,
};

const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(30);

/// Where releases come from.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum ReleaseSource {
    /// Ployz's published releases, from the [`ployz_core::release_mirrors`], and its
    /// channel endpoint. The signed checksums decide what installs.
    Published,
    /// A release directory: the daemon archive, `checksums.txt` and its signature that `ployz`
    /// staged beside the daemon it runs this installer from. Signed checksums still decide
    /// what installs.
    Local(std::path::PathBuf),
}

impl ReleaseSource {
    async fn channel(&self, name: &str) -> Result<String, Error> {
        let pointer = format!("{}/{name}", MachineVersion::current_line());
        let bytes = match self {
            Self::Published => {
                fetch(
                    &format!("{}/{pointer}", release_channel_url()),
                    "resolve release channel",
                )
                .await?
            }
            Self::Local(directory) => {
                fs::read(directory.join(pointer)).map_err(|source| Error::Io {
                    stage: "read local release channel",
                    source,
                })?
            }
        };
        String::from_utf8(bytes).map_err(|error| {
            Error::ReleaseSelection(format!(
                "{name} channel is not UTF-8: {error}",
                error = ployz_core::error_chain::inline(&error),
            ))
        })
    }

    async fn release_file_if_present(
        &self,
        target: &MachineVersion,
        file: &str,
        stage: &'static str,
    ) -> Result<Option<Vec<u8>>, Error> {
        match self {
            Self::Published => {
                let downloads = shared_downloads()?;
                downloads
                    .get(&format!("v{target}/{file}"))
                    .await
                    .map_err(|error| mirror_error(stage, error))
            }
            Self::Local(directory) => match fs::read(directory.join(file)) {
                Ok(bytes) => Ok(Some(bytes)),
                Err(source) if source.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(source) => Err(Error::Io {
                    stage: "read local release artifact",
                    source,
                }),
            },
        }
    }

    async fn archive(
        &self,
        target: &MachineVersion,
        file: &str,
        sha256: &str,
        stage: &'static str,
    ) -> Result<Vec<u8>, Error> {
        let path = match self {
            Self::Published => {
                let downloads = shared_downloads()?;
                let path = ReleaseCache::on_host().archive(target, sha256, file);
                downloads
                    .archive(&format!("v{target}/{file}"), &path, sha256)
                    .await
                    .map_err(|error| mirror_error(stage, error))?;
                path
            }
            Self::Local(directory) => directory.join(file),
        };
        match fs::read(&path) {
            Ok(bytes) => Ok(bytes),
            Err(source) if source.kind() == io::ErrorKind::NotFound => Err(
                Error::ReleaseSelection(format!("{stage}: release {target} has no {file}")),
            ),
            Err(source) => Err(Error::Io {
                stage: "read release archive",
                source,
            }),
        }
    }

    fn public_keys(&self) -> Vec<String> {
        #[cfg(test)]
        if matches!(self, Self::Local(_)) {
            return vec![ployz_testkit::release_key::release_public_key()];
        }
        let keys = ployz_core::RELEASE_PUBLIC_KEYS.map(str::to_owned).to_vec();
        #[cfg(feature = "verify-faults")]
        let keys = [keys, vec![VERIFY_RELEASE_PUBLIC_KEY.to_owned()]].concat();
        keys
    }
}

/// `ployz_testkit::release_key`, whose secret is public. Only a `verify-faults` daemon,
/// which no release ships, trusts it, so `ployz server upgrade` can be proven on disposable
/// Machines against a release a local mirror serves.
#[cfg(feature = "verify-faults")]
const VERIFY_RELEASE_PUBLIC_KEY: &str = "untrusted comment: ployz test release key\nRWRwbG95enRzdOpKbGPinFIKvvVQexMuxfmVR3auvr57kkIe6mkURtIs\n";

pub(super) fn check_version(version: &MachineVersion) -> Result<(), Error> {
    if !version.on_current_line() {
        return Err(Error::ReleaseSelection(format!(
            "Ployz {version} belongs to another release line. Choose a version on {} or use a fresh Server.",
            MachineVersion::current_line()
        )));
    }
    Ok(())
}

pub(super) fn check_request(request: &MachineRelease) -> Result<(), Error> {
    if let MachineRelease::Exact(version) = request {
        check_version(version)?;
    }
    Ok(())
}

pub(super) async fn resolve_release(
    request: &MachineRelease,
    source: &ReleaseSource,
    installed: Option<&MachineVersion>,
) -> Result<MachineVersion, Error> {
    if let Some(installed) = installed {
        check_version(installed)?;
    }
    let (channel, allows_prerelease) = match request {
        MachineRelease::Exact(version) => {
            check_version(version)?;
            return Ok(version.clone());
        }
        MachineRelease::Stable => ("stable", false),
        MachineRelease::Beta => ("beta", true),
    };
    let Ok(pointer) = parse_channel_version(&source.channel(channel).await?) else {
        return Err(Error::ReleaseSelection(format!(
            "release line {} has no {channel} release yet",
            MachineVersion::current_line()
        )));
    };
    if !pointer.on_current_line() {
        return Err(Error::ReleaseSelection(format!(
            "{} {channel} channel points at {pointer} on another release line",
            MachineVersion::current_line()
        )));
    }
    if pointer.is_prerelease() && !allows_prerelease {
        return Err(Error::ReleaseSelection(format!(
            "stable channel points at prerelease {pointer}"
        )));
    }
    Ok(installed
        .filter(|installed| **installed > pointer)
        .cloned()
        .unwrap_or(pointer))
}

#[cfg(test)]
pub(super) fn on_this_line(patch: &str) -> String {
    format!(
        "{}.{}.{patch}",
        env!("CARGO_PKG_VERSION_MAJOR"),
        env!("CARGO_PKG_VERSION_MINOR")
    )
}

fn parse_channel_version(value: &str) -> Result<MachineVersion, Error> {
    let value = value.trim();
    let value = value.strip_prefix('v').unwrap_or(value);
    MachineVersion::parse(value).map_err(|_| Error::InvalidVersion {
        value: value.to_owned(),
    })
}

pub(super) async fn fetch(url: &str, stage: &str) -> Result<Vec<u8>, Error> {
    fetch_if_present(url, stage)
        .await?
        .ok_or_else(|| Error::ReleaseSelection(format!("{stage}: {url} was not found")))
}

/// Download `url`, or `None` when the server answers 404.
async fn fetch_if_present(url: &str, stage: &str) -> Result<Option<Vec<u8>>, Error> {
    get_if_present(&download_client()?, url.to_owned())
        .await
        .map_err(|error| download_error(stage, &error))
}

fn download_client() -> Result<reqwest::Client, Error> {
    ployz_core::http_client_builder()
        .https_only(true)
        .connect_timeout(DOWNLOAD_TIMEOUT)
        .read_timeout(DOWNLOAD_TIMEOUT)
        .user_agent("ployzd-installer")
        .build()
        .map_err(|error| download_error("build download client", &error))
}

fn shared_downloads() -> Result<&'static ReleaseDownloads, Error> {
    static DOWNLOADS: OnceLock<ReleaseDownloads> = OnceLock::new();
    if let Some(downloads) = DOWNLOADS.get() {
        return Ok(downloads);
    }
    let downloads = ReleaseDownloads::published("ployzd-installer", |line| println!("{line}"))
        .map_err(|error| download_error("build download client", &error))?;
    Ok(DOWNLOADS.get_or_init(|| downloads))
}

fn mirror_error(stage: &str, error: ReleaseDownloadError) -> Error {
    match error {
        ReleaseDownloadError::Unreachable(unreachable) => Error::Download {
            headline: unreachable.headline(),
            source: Box::new(unreachable),
        },
        ReleaseDownloadError::NotFound { .. } => Error::ReleaseSelection(format!(
            "{stage}: {}",
            ployz_core::error_chain::inline(&error)
        )),
        ReleaseDownloadError::Io { .. } | ReleaseDownloadError::Mismatch { .. } => {
            Error::Verification(format!(
                "{stage}: {}",
                ployz_core::error_chain::inline(&error)
            ))
        }
    }
}

async fn get_if_present(
    client: &reqwest::Client,
    url: String,
) -> Result<Option<Vec<u8>>, reqwest::Error> {
    let response = client.get(url).send().await?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    let bytes = response.error_for_status()?.bytes().await?;
    Ok(Some(bytes.to_vec()))
}

fn download_error(stage: &str, error: &reqwest::Error) -> Error {
    Error::ReleaseSelection(format!(
        "{stage}: {error}",
        error = ployz_core::error_chain::inline(error),
    ))
}

pub(super) async fn install_binaries(
    source: &ReleaseSource,
    paths: &InstallPaths,
    installed: Option<&MachineVersion>,
    target: &MachineVersion,
    progress: &mut impl FnMut(MachineUpgradeStage) -> Result<(), Error>,
) -> Result<bool, Error> {
    if installed == Some(target) {
        println!(
            "ployzd {} retained",
            installed.expect("a skipped replacement has an installed release")
        );
        return Ok(false);
    }

    progress(MachineUpgradeStage::Acquiring)?;
    let started = std::time::Instant::now();
    let archive = daemon_archive()?;
    let stage = staging_directory(&paths.bin_dir)?;
    let archive_path = stage.path().join(archive);
    let checksum = release_checksum(source, target, archive).await?;
    let archive_bytes = source
        .archive(target, archive, &checksum, "download daemon archive")
        .await?;
    progress(MachineUpgradeStage::Verifying)?;
    verify_checksum(&archive_bytes, archive, &checksum)?;
    write_private(&archive_path, &archive_bytes, "stage daemon archive")?;
    extract_archive(&archive_path, stage.path())?;
    let daemon = stage.path().join("ployzd");
    let uninstall = stage.path().join("ployz-uninstall");
    verify_executable(&daemon, target, paths.pacing.version_command_timeout).await?;
    verify_uninstall(&uninstall)?;
    sync_staged_files(&daemon, &uninstall, stage.path())?;
    progress(MachineUpgradeStage::Activating)?;
    activate(&daemon, &uninstall, paths)?;
    super::finished(&format!("Installed ployzd {target}"), started);
    Ok(true)
}

pub(super) async fn installed_release(
    paths: &InstallPaths,
) -> Result<Option<MachineVersion>, Error> {
    let version = reported_release(paths).await?;
    if let Some(version) = &version {
        check_version(version)?;
    }
    Ok(version)
}

/// The installed release `ployzd install` builds on. An earlier line's installer can replace
/// this line's daemon, and that daemon can't read this line's record. A record that `check_data_dir`
/// read proves the Server is on this line, so the install replaces such a daemon as if none were
/// installed.
pub(super) async fn release_to_replace(
    paths: &InstallPaths,
    record_on_this_line: bool,
) -> Result<Option<MachineVersion>, Error> {
    let Some(version) = reported_release(paths).await? else {
        return Ok(None);
    };
    let current = MachineVersion::parse(env!("CARGO_PKG_VERSION"))
        .expect("the workspace version is a release version");
    if record_on_this_line && !version.on_current_line() && version < current {
        println!(
            "Replacing ployzd {version}, which an earlier release line installed over this Server"
        );
        return Ok(None);
    }
    check_version(&version)?;
    Ok(Some(version))
}

async fn reported_release(paths: &InstallPaths) -> Result<Option<MachineVersion>, Error> {
    let path = paths.daemon();
    if !path.is_file() {
        return Ok(None);
    }
    let output = version_command(
        &path,
        "inspect installed daemon",
        paths.pacing.version_command_timeout,
    )
    .await?;
    if !output.status.success() {
        return Err(Error::Verification(format!(
            "installed daemon version check exited with {}",
            output.status
        )));
    }
    MachineVersion::parse(String::from_utf8_lossy(&output.stdout).trim())
        .map(Some)
        .map_err(|_| Error::Verification("installed daemon reported an invalid version".into()))
}

async fn release_checksum(
    source: &ReleaseSource,
    target: &MachineVersion,
    archive: &str,
) -> Result<String, Error> {
    let cache = ReleaseCache::on_host();
    if *source == ReleaseSource::Published
        && let Some(kept) = cache.signed_checksums(target)
    {
        match verified_checksum(source, target, archive, &kept.checksums, kept.signature) {
            Ok(checksum) => return Ok(checksum),
            Err(_) => cache.forget(target),
        }
    }
    // Every published release has checksums.txt, so without one there is no release.
    let checksums = source
        .release_file_if_present(target, "checksums.txt", "download release checksums")
        .await?
        .ok_or_else(|| Error::ReleaseSelection(format!("no such release {target}")))?;
    let signature = source
        .release_file_if_present(
            target,
            RELEASE_SIGNATURE_ASSET,
            "download release checksums signature",
        )
        .await?
        .ok_or_else(|| Error::Unsigned(target.clone()))?;
    let checksum = verified_checksum(source, target, archive, &checksums, signature.clone())?;
    if *source == ReleaseSource::Published {
        cache
            .keep_signed_checksums(target, &checksums, &signature)
            .map_err(|source| Error::Io {
                stage: "keep release checksums",
                source,
            })?;
    }
    Ok(checksum)
}

fn verified_checksum(
    source: &ReleaseSource,
    target: &MachineVersion,
    archive: &str,
    checksums: &[u8],
    signature: Vec<u8>,
) -> Result<String, Error> {
    let signature = String::from_utf8(signature)
        .map_err(|_| Error::Verification(format!("{RELEASE_SIGNATURE_ASSET} is not UTF-8")))?;
    verify_release_checksums(&source.public_keys(), checksums, &signature, target)
        .map_err(Error::Signature)?;
    checksum_for(checksums, archive)
        .ok_or_else(|| Error::Verification(format!("checksums.txt has no hash for {archive}")))
}

pub(super) fn checksum_for(checksums: &[u8], archive: &str) -> Option<String> {
    let checksums = std::str::from_utf8(checksums).ok()?;
    checksums.lines().find_map(|line| {
        let mut fields = line.split_whitespace();
        let hash = fields.next()?;
        let name = fields.next()?.trim_start_matches('*');
        (name == archive && valid_checksum(hash)).then(|| hash.to_ascii_lowercase())
    })
}

fn valid_checksum(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub(super) fn verify_checksum(bytes: &[u8], archive: &str, expected: &str) -> Result<(), Error> {
    let actual = hex::encode(Sha256::digest(bytes));
    if actual == expected {
        Ok(())
    } else {
        Err(Error::Verification(format!(
            "{} checksum was {actual}, expected {expected}",
            Path::new(archive)
                .file_name()
                .and_then(OsStr::to_str)
                .unwrap_or("daemon archive")
        )))
    }
}

fn extract_archive(archive: &Path, destination: &Path) -> Result<(), Error> {
    #[expect(
        clippy::disallowed_methods,
        reason = "the installer runs as its own process: ployzd install under the person who runs it, the upgrade worker under its 15min RuntimeMaxSec"
    )]
    let mut command = std::process::Command::new("tar");
    command
        // Release archives are produced by a different build user. The daemon must not inherit
        // that user's numeric ownership when root installs it on a Machine.
        .args(["--no-same-owner", "-xzf"])
        .arg(archive)
        .arg("-C")
        .arg(destination);
    run_command("extract staged daemon archive", &mut command)?;
    Ok(())
}

async fn verify_executable(
    path: &Path,
    target: &MachineVersion,
    version_timeout: Duration,
) -> Result<(), Error> {
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).map_err(|source| Error::Io {
        stage: "mark staged daemon executable",
        source,
    })?;
    let output = version_command(path, "preflight staged daemon", version_timeout).await?;
    if !output.status.success() {
        return Err(Error::Verification(format!(
            "staged daemon version check exited with {}",
            output.status
        )));
    }
    let observed = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if observed == target.to_string() {
        Ok(())
    } else {
        Err(Error::Verification(format!(
            "staged daemon reported version {observed:?}, expected {target}"
        )))
    }
}

async fn version_command(
    path: &Path,
    stage: &str,
    limit: Duration,
) -> Result<std::process::Output, Error> {
    #[expect(
        clippy::disallowed_methods,
        reason = "the caller's limit, and kill_on_drop past it"
    )]
    let mut command = Command::new(path);
    command.arg("version").kill_on_drop(true);
    match timeout(limit, command.output()).await {
        Ok(Ok(output)) => Ok(output),
        Ok(Err(error)) => Err(Error::Command {
            stage: stage.into(),
            message: ployz_core::error_chain::inline(&error),
        }),
        Err(_) => Err(Error::Command {
            stage: stage.into(),
            message: format!("timed out after {}ms", limit.as_millis()),
        }),
    }
}

fn verify_uninstall(path: &Path) -> Result<(), Error> {
    let metadata = path.metadata().map_err(|source| Error::Io {
        stage: "preflight staged uninstall command",
        source,
    })?;
    if metadata.is_file() && metadata.len() != 0 {
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).map_err(|source| Error::Io {
            stage: "mark staged uninstall command executable",
            source,
        })
    } else {
        Err(Error::Verification(
            "daemon archive does not contain a usable ployz-uninstall command".into(),
        ))
    }
}

fn sync_staged_files(daemon: &Path, uninstall: &Path, staging: &Path) -> Result<(), Error> {
    for path in [daemon, uninstall] {
        File::open(path)
            .and_then(|file| file.sync_all())
            .map_err(|source| Error::Io {
                stage: "persist verified staged release",
                source,
            })?;
    }
    File::open(staging)
        .and_then(|directory| directory.sync_all())
        .map_err(|source| Error::Io {
            stage: "persist verified staging directory",
            source,
        })
}

pub(super) fn staging_directory(parent: &Path) -> Result<TempDir, Error> {
    fs::create_dir_all(parent).map_err(|source| Error::Io {
        stage: "create daemon installation directory",
        source,
    })?;
    tempfile::Builder::new()
        .prefix(".ployz-stage-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(parent)
        .map_err(|source| Error::Io {
            stage: "create private daemon staging directory",
            source,
        })
}

pub(super) fn write_private(path: &Path, bytes: &[u8], stage: &'static str) -> Result<(), Error> {
    create_private_file(path, bytes, Durability::File).map_err(|source| Error::Io { stage, source })
}

fn activate(daemon: &Path, uninstall: &Path, paths: &InstallPaths) -> Result<(), Error> {
    let installed = paths.daemon();
    let previous = paths.bin_dir.join("ployzd.previous");
    let directory = File::open(&paths.bin_dir).map_err(|source| Error::Io {
        stage: "open daemon installation directory",
        source,
    })?;
    match fs::remove_file(&previous) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(source) => {
            return Err(Error::Io {
                stage: "remove previous daemon release",
                source,
            });
        }
    }
    if installed.exists() {
        fs::hard_link(&installed, &previous).map_err(|source| Error::Io {
            stage: "retain previous daemon release",
            source,
        })?;
        root_ownership(&previous, "secure retained previous daemon release")?;
    }
    directory.sync_all().map_err(|source| Error::Io {
        stage: "persist previous daemon release",
        source,
    })?;
    fs::rename(daemon, &installed).map_err(|source| Error::Io {
        stage: "activate verified daemon",
        source,
    })?;
    root_ownership(&installed, "secure activated daemon")?;
    directory.sync_all().map_err(|source| Error::Io {
        stage: "persist daemon activation",
        source,
    })?;
    let installed_uninstall = paths.bin_dir.join("ployz-uninstall");
    fs::rename(uninstall, &installed_uninstall).map_err(|source| Error::Io {
        stage: "activate uninstall command",
        source,
    })?;
    root_ownership(&installed_uninstall, "secure activated uninstall command")?;
    directory.sync_all().map_err(|source| Error::Io {
        stage: "persist uninstall command activation",
        source,
    })
}

/// Move the daemon [`activate`] retained back into place.
pub(super) fn restore_previous(paths: &InstallPaths) -> Result<(), Error> {
    fs::rename(paths.bin_dir.join("ployzd.previous"), paths.daemon()).map_err(|source| {
        Error::Io {
            stage: "restore previous daemon release",
            source,
        }
    })?;
    File::open(&paths.bin_dir)
        .and_then(|directory| directory.sync_all())
        .map_err(|source| Error::Io {
            stage: "persist restored daemon release",
            source,
        })
}

pub async fn update_cli(bin_dir: &Path) -> Result<(), Error> {
    let limit = super::host::INSTALL_UNITS_TIMEOUT.saturating_sub(Duration::from_secs(20));
    timeout(limit, replace_older_cli(bin_dir))
        .await
        .map_err(|_| Error::Command {
            stage: "update the ployz CLI".into(),
            message: format!("timed out after {}s", limit.as_secs()),
        })?
}

async fn replace_older_cli(bin_dir: &Path) -> Result<(), Error> {
    let installed = bin_dir.join("ployz");
    if !installed.is_file() {
        return Ok(());
    }
    let target = MachineVersion::parse(env!("CARGO_PKG_VERSION"))
        .map_err(|_| Error::Verification("this daemon has no release version".into()))?;
    match cli_version(&installed).await {
        Some(current) if current < target => {}
        _ => return Ok(()),
    }
    let arch = match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        other => return Err(Error::UnsupportedArchitecture(other.into())),
    };
    let archive = ployz_core::cli_archive("linux", arch)
        .ok_or_else(|| Error::UnsupportedArchitecture(arch.into()))?;
    let source = ReleaseSource::Published;
    let checksum = release_checksum(&source, &target, archive).await?;
    let bytes = source
        .archive(&target, archive, &checksum, "download CLI archive")
        .await?;
    verify_checksum(&bytes, archive, &checksum)?;
    let stage = staging_directory(bin_dir)?;
    let archive_path = stage.path().join(archive);
    write_private(&archive_path, &bytes, "stage CLI archive")?;
    #[expect(
        clippy::disallowed_methods,
        reason = "update_cli's timeout, and kill_on_drop past it"
    )]
    let extracted = Command::new("tar")
        .args(["--no-same-owner", "-xzf"])
        .arg(&archive_path)
        .arg("-C")
        .arg(stage.path())
        .kill_on_drop(true)
        .status()
        .await
        .map_err(|source| Error::Io {
            stage: "extract staged CLI archive",
            source,
        })?;
    if !extracted.success() {
        return Err(Error::Verification(format!(
            "extracting {archive} exited with {extracted}"
        )));
    }
    let staged = stage.path().join("ployz");
    fs::set_permissions(&staged, fs::Permissions::from_mode(0o755)).map_err(|source| {
        Error::Io {
            stage: "mark staged CLI executable",
            source,
        }
    })?;
    if cli_version(&staged).await.as_ref() != Some(&target) {
        return Err(Error::Verification(format!(
            "the {archive} of release {target} reports another version"
        )));
    }
    root_ownership(&staged, "secure staged CLI")?;
    fs::rename(&staged, &installed).map_err(|source| Error::Io {
        stage: "activate verified CLI",
        source,
    })
}

async fn cli_version(path: &Path) -> Option<MachineVersion> {
    #[expect(
        clippy::disallowed_methods,
        reason = "a 10s timeout, and kill_on_drop past it"
    )]
    let mut command = Command::new(path);
    command.arg("--version").kill_on_drop(true);
    let output = timeout(Duration::from_secs(10), command.output())
        .await
        .ok()?
        .ok()?;
    output.status.success().then_some(())?;
    MachineVersion::parse(String::from_utf8_lossy(&output.stdout).trim()).ok()
}

fn root_ownership(path: &Path, stage: &'static str) -> Result<(), Error> {
    #[cfg(not(test))]
    chown(path, Some(0), Some(0)).map_err(|source| Error::Io { stage, source })?;
    #[cfg(test)]
    let _ = (path, stage);
    Ok(())
}

#[cfg(test)]
#[path = "release_mirror_tests.rs"]
mod mirror_tests;

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[tokio::test]
    async fn channels_follow_this_line_and_never_downgrade() {
        let version = on_this_line;
        let root = tempfile::tempdir().unwrap();
        let source = ReleaseSource::Local(root.path().to_owned());
        let line = root.path().join(MachineVersion::current_line());
        fs::create_dir_all(&line).unwrap();
        // The unscoped pointer belongs to the live installer and may name a newer line.
        fs::write(root.path().join("stable"), "v99.0.0\n").unwrap();
        fs::write(line.join("stable"), format!("v{}\n", version("3"))).unwrap();
        fs::write(line.join("beta"), format!("v{}\n", version("5-beta.2"))).unwrap();
        let resolve = async |request: &MachineRelease, installed: Option<&str>| {
            let installed = installed.map(|version| MachineVersion::parse(version).unwrap());
            resolve_release(request, &source, installed.as_ref())
                .await
                .map(|version| version.to_string())
        };
        let installed = version("4");

        assert_eq!(
            resolve(&MachineRelease::Stable, None).await.unwrap(),
            version("3")
        );
        assert_eq!(
            resolve(&MachineRelease::Beta, None).await.unwrap(),
            version("5-beta.2")
        );
        assert_eq!(
            resolve(&MachineRelease::Stable, Some(&installed))
                .await
                .unwrap(),
            installed
        );
        assert_eq!(
            resolve(&MachineRelease::Beta, Some(&installed))
                .await
                .unwrap(),
            version("5-beta.2")
        );
        let older = MachineRelease::Exact(MachineVersion::parse(version("0")).unwrap());
        assert_eq!(
            resolve(&older, Some(&installed)).await.unwrap(),
            version("0")
        );

        fs::write(line.join("stable"), format!("v{}\n", version("6-beta.1"))).unwrap();
        assert!(matches!(
            resolve(&MachineRelease::Stable, None).await,
            Err(Error::ReleaseSelection(message)) if message.contains("prerelease")
        ));

        for request in [MachineRelease::Stable, older] {
            assert!(matches!(
                resolve(&request, Some("0.4.0")).await,
                Err(Error::ReleaseSelection(_))
            ));
        }
        assert!(matches!(
            resolve(&MachineRelease::parse("2.0.0").unwrap(), None).await,
            Err(Error::ReleaseSelection(_))
        ));

        fs::write(line.join("stable"), "#!/bin/sh\nset -eu\n").unwrap();
        assert!(matches!(
            resolve(&MachineRelease::Stable, None).await,
            Err(Error::ReleaseSelection(message)) if message.contains("has no stable release")
        ));

        // A pointer misfiled under this line never moves a Machine onto another line.
        fs::write(line.join("beta"), "v99.0.0\n").unwrap();
        assert!(matches!(
            resolve(&MachineRelease::Beta, None).await,
            Err(Error::ReleaseSelection(message)) if message.contains("another release line")
        ));
    }

    #[tokio::test]
    async fn a_release_without_checksums_does_not_exist() {
        // #2888: every published release has checksums.txt, so its absence means no release.
        let root = tempfile::tempdir().unwrap();
        let source = ReleaseSource::Local(root.path().to_owned());
        let target = MachineVersion::parse("0.3.0-beta.99").unwrap();
        let error = release_checksum(&source, &target, "ployzd.tar.gz")
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "release selection: no such release 0.3.0-beta.99"
        );
    }

    #[test]
    fn checksum_parser_requires_the_requested_daemon_archive() {
        let archive = "ployzd_linux_amd64.tar.gz";
        let checksum = "2d20468cbeb9745b56fdf16897f963773baeecf45c4ea2e00a46e8d82da6ee9f";
        assert_eq!(
            checksum_for(format!("{checksum}  {archive}\n").as_bytes(), archive),
            Some(checksum.into())
        );
        assert_eq!(checksum_for(b"bad  other.tar.gz\n", archive), None);
    }

    #[test]
    fn staging_directory_is_private_and_removed_on_drop() {
        let parent = tempfile::tempdir().unwrap();
        let path = {
            let staging = staging_directory(parent.path()).unwrap();
            assert_eq!(
                staging.path().metadata().unwrap().permissions().mode() & 0o777,
                0o700
            );
            staging.path().to_owned()
        };
        assert!(!path.exists());
    }
}
