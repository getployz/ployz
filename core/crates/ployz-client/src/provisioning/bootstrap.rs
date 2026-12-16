use std::{
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    time::Duration,
};

use ployz_core::{
    MachineVersion, RELEASE_PUBLIC_KEYS, RELEASE_SIGNATURE_ASSET, from_release_mirrors,
    release_mirrors, verify_release_checksums,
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
    /// The [`release_mirrors`]: GitHub or, when GitHub can't be reached, ployz.sh.
    Published,
    /// A local release directory, for tests.
    #[cfg(test)]
    Local(PathBuf),
}

const RELEASE: &str = concat!("v", env!("CARGO_PKG_VERSION"));

impl Release {
    /// Download this release's `checksums.txt` and its signature from the [`release_mirrors`]
    /// and verify them, without the archive itself.
    pub(super) async fn verify(architecture: &str) -> Result<Self, ProvisionError> {
        let archive = daemon_archive(architecture)?;
        let client = download_client()?;
        let failed = |stage| move |source| ProvisionError::BootstrapDownload { stage, source };
        let mirrors = release_mirrors();
        let mirrors = mirrors.each_ref().map(String::as_str);
        let checksums = from_release_mirrors(mirrors, &format!("{RELEASE}/checksums.txt"), |url| {
            download(&client, url)
        })
        .await
        .map_err(failed("download bootstrap release checksums"))?;
        let signature = from_release_mirrors(
            mirrors,
            &format!("{RELEASE}/{RELEASE_SIGNATURE_ASSET}"),
            |url| download_if_present(&client, url),
        )
        .await
        .map_err(failed("download bootstrap release checksums signature"))?;
        Self::from_checksums(
            &RELEASE_PUBLIC_KEYS,
            archive,
            &checksums,
            signature.as_deref(),
            Mirrors::Published,
        )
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
        Self::from_checksums(
            &[&ployz_testkit::release_key::release_public_key()],
            daemon_archive(architecture)?,
            &checksums,
            read_if_present(RELEASE_SIGNATURE_ASSET)?.as_deref(),
            Mirrors::Local(release.to_owned()),
        )
    }

    fn from_checksums(
        public_keys: &[&str],
        archive: &'static str,
        checksums: &[u8],
        signature: Option<&[u8]>,
        mirrors: Mirrors,
    ) -> Result<Self, ProvisionError> {
        let signature = verify_signature(public_keys, checksums, signature)?;
        Ok(Self {
            archive,
            sha256: checksum_for(checksums, archive)?,
            checksums: checksums.to_vec(),
            signature: signature.as_bytes().to_vec(),
            mirrors,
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
            Mirrors::Published => release_mirrors()
                .iter()
                .map(|mirror| format!("{mirror}/{RELEASE}/{}", self.archive))
                .collect(),
            #[cfg(test)]
            Mirrors::Local(directory) => {
                vec![format!("file://{}", directory.join(self.archive).display())]
            }
        }
    }

    /// Download the archive here and extract its daemon, once its sha256 matches.
    pub(super) async fn download(&self) -> Result<Bootstrap, ProvisionError> {
        let archive = match &self.mirrors {
            Mirrors::Published => {
                let client = download_client()?;
                let mirrors = release_mirrors();
                let mirrors = mirrors.each_ref().map(String::as_str);
                from_release_mirrors(mirrors, &format!("{RELEASE}/{}", self.archive), |url| {
                    download(&client, url)
                })
                .await
                .map_err(|source| ProvisionError::BootstrapDownload {
                    stage: "download bootstrap daemon archive",
                    source,
                })?
            }
            #[cfg(test)]
            Mirrors::Local(directory) => {
                fs::read(directory.join(self.archive)).map_err(|source| {
                    ProvisionError::BootstrapIo {
                        stage: "read local bootstrap release",
                        source,
                    }
                })?
            }
        };
        Bootstrap::extract(self, &archive).await
    }
}

fn download_client() -> Result<reqwest::Client, ProvisionError> {
    ployz_core::http_client_builder()
        .https_only(true)
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(30))
        .user_agent("ployz-bootstrap")
        .build()
        .map_err(|source| ProvisionError::BootstrapDownload {
            stage: "build bootstrap download client",
            source,
        })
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

pub(super) async fn installed_is_current(
    command: Command,
    budget: Duration,
) -> Result<bool, ProvisionError> {
    let observed = match command_version("check installed daemon", command, budget).await {
        Ok(observed) => observed,
        // A missing executable is NotFound locally and exit 127 over SSH.
        Err(ProvisionError::BootstrapIo { source, .. })
            if source.kind() == io::ErrorKind::NotFound =>
        {
            return Ok(false);
        }
        Err(ProvisionError::BootstrapCommand { status, .. }) if status.code() == Some(127) => {
            return Ok(false);
        }
        Err(error) => return Err(error),
    };
    let version = MachineVersion::parse(&observed)?;
    if !version.on_current_line() {
        return Err(ProvisionError::IncompatibleDaemon(version));
    }
    Ok(observed == env!("CARGO_PKG_VERSION"))
}

async fn command_version(
    stage: &'static str,
    command: Command,
    budget: Duration,
) -> Result<String, ProvisionError> {
    let output = command_output(command, budget)
        .await
        .map_err(|source| ProvisionError::BootstrapIo { stage, source })?;
    if !output.status.success() {
        return Err(ProvisionError::BootstrapCommand {
            stage,
            status: output.status,
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

pub(super) async fn verify_command_version(
    stage: &'static str,
    command: Command,
    budget: Duration,
) -> Result<(), ProvisionError> {
    let observed = command_version(stage, command, budget).await?;
    if observed == env!("CARGO_PKG_VERSION") {
        Ok(())
    } else {
        Err(ProvisionError::BootstrapVerification(format!(
            "bootstrap daemon reported version {observed:?}, expected {}",
            env!("CARGO_PKG_VERSION")
        )))
    }
}

async fn download(client: &reqwest::Client, url: String) -> Result<Vec<u8>, reqwest::Error> {
    let response = client.get(url).send().await?.error_for_status()?;
    Ok(response.bytes().await?.to_vec())
}

/// Download `url`, or `None` when the release does not publish it.
async fn download_if_present(
    client: &reqwest::Client,
    url: String,
) -> Result<Option<Vec<u8>>, reqwest::Error> {
    let response = client.get(url).send().await?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    Ok(Some(response.error_for_status()?.bytes().await?.to_vec()))
}

fn verify_signature<'signature>(
    public_keys: &[&str],
    checksums: &[u8],
    signature: Option<&'signature [u8]>,
) -> Result<&'signature str, ProvisionError> {
    let version = MachineVersion::parse(env!("CARGO_PKG_VERSION"))
        .map_err(|error| ProvisionError::BootstrapVerification(error.to_string()))?;
    let signature = signature.ok_or_else(|| ProvisionError::BootstrapUnsigned(version.clone()))?;
    let signature = std::str::from_utf8(signature).map_err(|error| {
        ProvisionError::BootstrapVerification(format!(
            "{RELEASE_SIGNATURE_ASSET} is not UTF-8: {error}"
        ))
    })?;
    verify_release_checksums(public_keys, checksums, signature, &version)
        .map_err(ProvisionError::BootstrapSignature)?;
    Ok(signature)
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
    use super::*;

    async fn serve_status(status: &'static str) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = [0_u8; 1024];
            let _ = stream.read(&mut request).await.unwrap();
            let response =
                format!("HTTP/1.1 {status}\r\ncontent-length: 4\r\nconnection: close\r\n\r\nbody");
            stream.write_all(response.as_bytes()).await.unwrap();
        });
        format!("http://{addr}/checksums.txt.minisig")
    }

    #[tokio::test]
    async fn missing_signature_reads_as_absent_and_other_failures_stay_errors() {
        let client = ployz_core::http_client_builder()
            .no_proxy()
            .build()
            .unwrap();

        let url = serve_status("404 Not Found").await;
        assert_eq!(download_if_present(&client, url).await.unwrap(), None);

        let url = serve_status("200 OK").await;
        let present = download_if_present(&client, url).await.unwrap();
        assert_eq!(present.as_deref(), Some(b"body".as_slice()));

        let url = serve_status("500 Internal Server Error").await;
        let failed = download_if_present(&client, url).await.unwrap_err();
        assert_eq!(
            failed.status(),
            Some(reqwest::StatusCode::INTERNAL_SERVER_ERROR)
        );
    }

    #[tokio::test]
    async fn the_bootstrap_falls_back_past_a_refused_mirror() {
        let client = ployz_core::http_client_builder()
            .no_proxy()
            .build()
            .unwrap();
        let fallback = serve_status("200 OK").await;
        let fallback = fallback.trim_end_matches("/checksums.txt.minisig");
        let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let refused = format!("http://{}", closed.local_addr().unwrap());
        drop(closed);
        let fetched = from_release_mirrors([&refused, fallback], "checksums.txt.minisig", |url| {
            download(&client, url)
        })
        .await
        .unwrap();
        assert_eq!(fetched, b"body");
    }
}
