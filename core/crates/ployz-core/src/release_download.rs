//! Downloads release assets from the [`release_mirrors`]. Each asset gets a few attempts; a
//! mirror that times out or can't be reached hands over to the other, and an archive resumes
//! from the bytes an earlier attempt or run kept. The signed checksums decide what installs, so
//! which mirror served the bytes never matters.

use std::{
    fs::{self, DirBuilder, File, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
    time::Duration,
};

use reqwest::{StatusCode, header};
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::{
    MachineLayout, MachineVersion, mirror_unreachable,
    private_fs::{Durability, Replace, TempName, replace_file},
    release_mirrors,
};

pub const RELEASE_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
pub const RELEASE_READ_TIMEOUT: Duration = Duration::from_secs(30);
const ATTEMPTS: u32 = 4;
const FIRST_BACKOFF: Duration = Duration::from_secs(1);

#[derive(Debug, Error)]
pub enum ReleaseDownloadError {
    #[error("{asset} is not published")]
    NotFound { asset: String },
    #[error("download {asset}")]
    Network {
        asset: String,
        #[source]
        source: reqwest::Error,
    },
    #[error("keep {}", path.display())]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("{asset} checksum was {actual}, expected {expected}")]
    Mismatch {
        asset: String,
        actual: String,
        expected: String,
    },
}

/// Where an archive [`ReleaseDownloads::archive`] returned came from.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Fetched {
    /// A verified copy an earlier run kept.
    Kept,
    Downloaded,
}

pub struct ReleaseDownloads {
    client: reqwest::Client,
    mirrors: [String; 2],
    /// The mirror the next asset starts on: the last one that answered.
    current: AtomicUsize,
    said: AtomicBool,
    say: Box<dyn Fn(&str) + Send + Sync>,
    backoff: Duration,
}

impl ReleaseDownloads {
    /// Downloads from the published [`release_mirrors`], saying once through `say` when a
    /// mirror is slow or unreachable.
    ///
    /// # Errors
    ///
    /// Returns the failure to build the HTTP client.
    pub fn published(
        user_agent: &str,
        say: impl Fn(&str) + Send + Sync + 'static,
    ) -> Result<Self, reqwest::Error> {
        let client = crate::http_client_builder()
            .https_only(true)
            .connect_timeout(RELEASE_CONNECT_TIMEOUT)
            .read_timeout(RELEASE_READ_TIMEOUT)
            .user_agent(user_agent)
            .build()?;
        Ok(Self::new(client, release_mirrors(), say))
    }

    pub fn new(
        client: reqwest::Client,
        mirrors: [String; 2],
        say: impl Fn(&str) + Send + Sync + 'static,
    ) -> Self {
        Self {
            client,
            mirrors,
            current: AtomicUsize::new(0),
            said: AtomicBool::new(false),
            say: Box::new(say),
            backoff: FIRST_BACKOFF,
        }
    }

    /// The wait before the second attempt; each later one waits twice as long.
    #[must_use]
    pub fn with_backoff(mut self, backoff: Duration) -> Self {
        self.backoff = backoff;
        self
    }

    /// The mirrors' hosts, for a person: `github.com or ployz.sh`.
    #[must_use]
    pub fn hosts(&self) -> String {
        let [primary, fallback] = &self.mirrors;
        format!("{} or {}", host(primary), host(fallback))
    }

    /// Download `asset`, a path under a release download base such as `v0.4.6/checksums.txt`,
    /// or `None` when the release doesn't publish it.
    ///
    /// # Errors
    ///
    /// Returns the last attempt's failure.
    pub async fn get(&self, asset: &str) -> Result<Option<Vec<u8>>, ReleaseDownloadError> {
        let network = |source| ReleaseDownloadError::Network {
            asset: asset.to_owned(),
            source,
        };
        self.across_mirrors(asset, async |url| {
            let response = self.client.get(url).send().await.map_err(network)?;
            if response.status() == StatusCode::NOT_FOUND {
                return Ok(None);
            }
            let response = response.error_for_status().map_err(network)?;
            Ok(Some(response.bytes().await.map_err(network)?.to_vec()))
        })
        .await
    }

    /// Put `asset` at `path` once its sha256 is `sha256`. A verified file already there is
    /// kept, and the bytes an interrupted download left at `path.part` are resumed with a
    /// Range request.
    ///
    /// # Errors
    ///
    /// Returns the last attempt's failure, a file that can't be written, or a download whose
    /// sha256 differs. A mismatched download is removed, so the next run starts over.
    pub async fn archive(
        &self,
        asset: &str,
        path: &Path,
        sha256: &str,
    ) -> Result<Fetched, ReleaseDownloadError> {
        let failed = |path: &Path| {
            let path = path.to_owned();
            move |source| ReleaseDownloadError::Io { path, source }
        };
        match sha256_of(path) {
            Ok(actual) if actual == sha256 => return Ok(Fetched::Kept),
            Ok(_) => fs::remove_file(path).map_err(failed(path))?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(source) => return Err(failed(path)(source)),
        }
        if let Some(directory) = path.parent() {
            private_directory(directory).map_err(failed(directory))?;
        }
        let part = part_path(path);
        let mut resumed = part_len(&part).map_err(failed(&part))? > 0;
        loop {
            self.across_mirrors(asset, async |url| self.fetch_into(url, &part, asset).await)
                .await?;
            let actual = sha256_of(&part).map_err(failed(&part))?;
            if actual == sha256 {
                fs::rename(&part, path).map_err(failed(path))?;
                return Ok(Fetched::Downloaded);
            }
            remove_if_present(&part).map_err(failed(&part))?;
            if !resumed {
                return Err(ReleaseDownloadError::Mismatch {
                    asset: asset.to_owned(),
                    actual,
                    expected: sha256.to_owned(),
                });
            }
            resumed = false;
        }
    }

    /// Append what `url` serves past `part`'s length to `part`, or write it whole when the
    /// mirror ignores the Range.
    async fn fetch_into(
        &self,
        url: String,
        part: &Path,
        asset: &str,
    ) -> Result<(), ReleaseDownloadError> {
        let network = |source| ReleaseDownloadError::Network {
            asset: asset.to_owned(),
            source,
        };
        let failed = |source| ReleaseDownloadError::Io {
            path: part.to_owned(),
            source,
        };
        let mut restarted = false;
        let (response, offset) = loop {
            let offset = part_len(part).map_err(failed)?;
            let mut request = self.client.get(&url);
            if offset > 0 {
                request = request.header(header::RANGE, format!("bytes={offset}-"));
            }
            let response = request.send().await.map_err(network)?;
            let status = response.status();
            if status == StatusCode::NOT_FOUND {
                return Err(ReleaseDownloadError::NotFound {
                    asset: asset.to_owned(),
                });
            }
            let resumes = status == StatusCode::PARTIAL_CONTENT
                && content_range_start(&response) == Some(offset);
            let unusable = offset > 0
                && (status == StatusCode::RANGE_NOT_SATISFIABLE
                    || (status == StatusCode::PARTIAL_CONTENT && !resumes));
            if unusable && !restarted {
                remove_if_present(part).map_err(failed)?;
                restarted = true;
                continue;
            }
            let response = response.error_for_status().map_err(network)?;
            break (response, if resumes { offset } else { 0 });
        };
        let mut response = response;
        let mut options = OpenOptions::new();
        options.create(true).mode(0o600);
        if offset > 0 {
            options.append(true);
        } else {
            options.write(true).truncate(true);
        }
        let mut file = options.open(part).map_err(failed)?;
        while let Some(chunk) = response.chunk().await.map_err(network)? {
            file.write_all(&chunk).map_err(failed)?;
        }
        file.sync_all().map_err(failed)
    }

    /// Fetch `asset` from the mirror that last answered, handing over to the other when it
    /// times out or can't be reached, and trying again on a server error. A 404, a TLS
    /// failure or a client error is the answer.
    async fn across_mirrors<T>(
        &self,
        asset: &str,
        mut fetch: impl AsyncFnMut(String) -> Result<T, ReleaseDownloadError>,
    ) -> Result<T, ReleaseDownloadError> {
        let mut mirror = self.current.load(Ordering::Relaxed);
        let mut attempt = 1;
        loop {
            let error = match fetch(format!("{}/{asset}", self.mirror(mirror))).await {
                Ok(fetched) => {
                    self.current.store(mirror, Ordering::Relaxed);
                    return Ok(fetched);
                }
                Err(error) => error,
            };
            let ReleaseDownloadError::Network { source, .. } = &error else {
                return Err(error);
            };
            let trouble = Trouble::of(source);
            let next = match trouble {
                Trouble::Final => return Err(error),
                Trouble::Busy => mirror,
                Trouble::Unreachable | Trouble::Slow => 1 - mirror,
            };
            if attempt == ATTEMPTS {
                return Err(error);
            }
            self.say_once(&match trouble {
                Trouble::Unreachable => format!(
                    "{} can't be reached from here; downloading from {}",
                    host(self.mirror(mirror)),
                    host(self.mirror(next))
                ),
                Trouble::Slow => format!(
                    "{} is slow from here; downloading from {}",
                    host(self.mirror(mirror)),
                    host(self.mirror(next))
                ),
                Trouble::Busy | Trouble::Final => format!(
                    "{} answered {}; trying again",
                    host(self.mirror(mirror)),
                    source
                        .status()
                        .map_or_else(String::new, |status| status.to_string())
                ),
            });
            if trouble != Trouble::Unreachable {
                tokio::time::sleep(self.backoff * 2_u32.pow(attempt - 1)).await;
            }
            attempt += 1;
            mirror = next;
        }
    }

    fn mirror(&self, index: usize) -> &str {
        self.mirrors.get(index).map_or("", String::as_str)
    }

    fn say_once(&self, line: &str) {
        if !self.said.swap(true, Ordering::Relaxed) {
            (self.say)(line);
        }
    }
}

/// How a failed attempt bears on the next one.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Trouble {
    /// Nothing answered: the other mirror is tried at once.
    Unreachable,
    /// A timeout, or a transfer cut off: the other mirror is tried after a pause.
    Slow,
    /// A 5xx or 429: the same mirror is tried after a pause.
    Busy,
    Final,
}

impl Trouble {
    fn of(error: &reqwest::Error) -> Self {
        if error.is_connect() && !error.is_timeout() && mirror_unreachable(error) {
            return Self::Unreachable;
        }
        if error.is_timeout() {
            return Self::Slow;
        }
        if let Some(status) = error.status() {
            return if status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS {
                Self::Busy
            } else {
                Self::Final
            };
        }
        if error.is_connect() {
            return if cut_off(error) {
                Self::Slow
            } else {
                Self::Final
            };
        }
        if error.is_body() || error.is_request() || error.is_decode() {
            Self::Slow
        } else {
            Self::Final
        }
    }
}

/// Whether the connection dropped while it was set up, as a flaky link does; a TLS refusal
/// says nothing about the link and stays an answer.
fn cut_off(error: &(dyn std::error::Error + 'static)) -> bool {
    let mut link = Some(error);
    while let Some(error) = link {
        if let Some(io) = error.downcast_ref::<io::Error>() {
            return matches!(
                io.kind(),
                io::ErrorKind::ConnectionReset
                    | io::ErrorKind::ConnectionAborted
                    | io::ErrorKind::BrokenPipe
                    | io::ErrorKind::UnexpectedEof
            );
        }
        link = error.source();
    }
    false
}

fn host(base: &str) -> &str {
    let rest = base.split_once("://").map_or(base, |(_, rest)| rest);
    rest.split('/').next().unwrap_or(rest)
}

fn content_range_start(response: &reqwest::Response) -> Option<u64> {
    response
        .headers()
        .get(header::CONTENT_RANGE)?
        .to_str()
        .ok()?
        .strip_prefix("bytes ")?
        .split_once('-')?
        .0
        .parse()
        .ok()
}

fn part_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".part");
    PathBuf::from(name)
}

fn part_len(part: &Path) -> io::Result<u64> {
    match fs::metadata(part) {
        Ok(metadata) => Ok(metadata.len()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(0),
        Err(error) => Err(error),
    }
}

fn remove_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        Ok(()) | Err(_) => Ok(()),
    }
}

fn private_directory(path: &Path) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(path)
}

/// The lowercase hex sha256 of the file at `path`.
///
/// # Errors
///
/// Returns the failure to read it.
pub fn sha256_of(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        let Some(read) = buffer.get(..read).filter(|read| !read.is_empty()) else {
            break;
        };
        hasher.update(read);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

/// A release's `checksums.txt` and its signature as a cache kept them. Nothing here is trusted
/// until the signature checks again.
pub struct KeptChecksums {
    pub checksums: Vec<u8>,
    pub signature: Vec<u8>,
}

/// Release downloads kept on a host, one release at a time: the signed checksums by version, and
/// each archive by version and sha256.
pub struct ReleaseCache {
    root: PathBuf,
}

impl ReleaseCache {
    /// The cache a Machine keeps, which needs root.
    #[must_use]
    pub fn on_host() -> Self {
        Self::new(MachineLayout::production().release_cache_dir())
    }

    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    fn release(&self, version: &MachineVersion) -> PathBuf {
        self.root.join(format!("v{version}"))
    }

    /// Where `version`'s archive `name` with sha256 `sha256` is kept.
    #[must_use]
    pub fn archive(&self, version: &MachineVersion, sha256: &str, name: &str) -> PathBuf {
        self.release(version).join(sha256).join(name)
    }

    #[must_use]
    pub fn signed_checksums(&self, version: &MachineVersion) -> Option<KeptChecksums> {
        let release = self.release(version);
        Some(KeptChecksums {
            checksums: fs::read(release.join(CHECKSUMS)).ok()?,
            signature: fs::read(release.join(crate::RELEASE_SIGNATURE_ASSET)).ok()?,
        })
    }

    /// Keep `version`'s verified checksums, and drop every other release kept here.
    ///
    /// # Errors
    ///
    /// Returns the failure to write them.
    pub fn keep_signed_checksums(
        &self,
        version: &MachineVersion,
        checksums: &[u8],
        signature: &[u8],
    ) -> io::Result<()> {
        let release = self.release(version);
        private_directory(&release)?;
        let replace = Replace {
            mode: 0o600,
            durability: Durability::File,
            temp: TempName::Unique,
        };
        replace_file(&release.join(CHECKSUMS), checksums, replace)?;
        replace_file(
            &release.join(crate::RELEASE_SIGNATURE_ASSET),
            signature,
            replace,
        )?;
        for entry in fs::read_dir(&self.root)?.flatten() {
            if entry.path() != release && entry.file_name().to_string_lossy().starts_with('v') {
                fs::remove_dir_all(entry.path())?;
            }
        }
        Ok(())
    }

    /// Drop `version`'s kept checksums, as when they no longer verify.
    pub fn forget(&self, version: &MachineVersion) {
        let release = self.release(version);
        let _ = fs::remove_file(release.join(CHECKSUMS));
        let _ = fs::remove_file(release.join(crate::RELEASE_SIGNATURE_ASSET));
    }
}

const CHECKSUMS: &str = "checksums.txt";

#[cfg(test)]
#[path = "release_download_tests.rs"]
mod tests;
