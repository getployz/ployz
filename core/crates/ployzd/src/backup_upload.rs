use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    process::Stdio,
    time::SystemTime,
};

use ployz_core::{
    DockerVolumeName, RpcError,
    authority::RecordDigest,
    backup::{ChunkAt, Manifest, ManifestDigest},
};
use ployz_decide::backup::{Schedule, Since};
use tokio::{
    io::{AsyncRead, AsyncReadExt as _},
    process::Command,
};

use crate::backup_catalog::{CatalogError, Published, Reservation, Reserved, VolumeBackups};
use crate::bucket::{BucketError, attempt_prefix};
use crate::filesystem::atomic_write;
use crate::storage::Plugin;
use crate::volume_copy::{
    BACKUP_KEEP_ROUTE, BACKUP_SINCE_ROUTE, BACKUP_SNAP_ROUTE, BackupKeepRequest, BackupSince,
    BackupSinceRequest, BackupSnapRequest, BackupSnapped,
};
use crate::volume_send::begin;

pub(crate) const CHUNK_BYTES: usize = 64 << 20;
const UPLOADS_DIR: &str = "backup-uploads";

#[derive(Debug, thiserror::Error)]
pub enum UploadError {
    #[error(transparent)]
    Catalog(#[from] CatalogError),
    #[error(transparent)]
    Bucket(#[from] BucketError),
    #[error("the volume plugin refused: {0}")]
    Plugin(#[from] RpcError),
    #[error("the snapshot taken for this backup belongs to another Volume")]
    Misplaced,
    #[error("zfs send failed: {0}")]
    Send(String),
    #[error("could not keep the upload in progress")]
    Kept(#[source] io::Error),
    #[error("the manifest doesn't encode: {0}")]
    Encode(#[from] serde_json::Error),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Uploaded {
    NothingDue,
    Quiet,
    PoolFull,
    Published(Published),
}

pub(crate) struct Upload<'a> {
    pub(crate) backups: VolumeBackups<'a>,
    pub(crate) plugin: &'a Plugin,
    pub(crate) zfs: &'a Path,
    pub(crate) data_dir: &'a Path,
    pub(crate) name: &'a DockerVolumeName,
    pub(crate) record: RecordDigest,
}

pub(crate) fn snapshot_of(upload: u64) -> String {
    format!("backup-{upload}")
}

impl Upload<'_> {
    pub(crate) async fn run(
        &self,
        schedule: &Schedule,
        now: SystemTime,
    ) -> Result<Uploaded, UploadError> {
        let reserved = match self.kept()? {
            Some(reserved) => reserved,
            None => match self.reserve(schedule, now).await? {
                Reservation::NothingDue => return Ok(Uploaded::NothingDue),
                Reservation::Skipped(_) => return Ok(Uploaded::Quiet),
                Reservation::Reserved(reserved) => {
                    self.keep(&reserved)?;
                    reserved
                }
            },
        };
        let uploaded = self.upload(&reserved).await;
        if !matches!(uploaded, Ok(Uploaded::PoolFull) | Err(_)) {
            self.forget()?;
        }
        let uploaded = uploaded?;
        self.hold_listed().await?;
        Ok(uploaded)
    }

    async fn reserve(
        &self,
        schedule: &Schedule,
        now: SystemTime,
    ) -> Result<Reservation, UploadError> {
        let listed = self.backups.listed_uploads().await?;
        let since: BackupSince = self
            .plugin
            .call(
                BACKUP_SINCE_ROUTE,
                &BackupSinceRequest {
                    name: self.name.clone(),
                    snapshots: listed.iter().map(|upload| snapshot_of(*upload)).collect(),
                },
            )
            .await?;
        let written: BTreeMap<u64, Option<bool>> = listed.into_iter().zip(since.written).collect();
        Ok(self
            .backups
            .reserve(schedule, now, |entry| {
                match written.get(&entry.upload).copied().flatten() {
                    Some(true) => Since::Written,
                    Some(false) => Since::Quiet,
                    None => Since::Elsewhere,
                }
            })
            .await?)
    }

    async fn upload(&self, reserved: &Reserved) -> Result<Uploaded, UploadError> {
        let snapped: BackupSnapped = self
            .plugin
            .call(
                BACKUP_SNAP_ROUTE,
                &BackupSnapRequest {
                    name: self.name.clone(),
                    snapshot: snapshot_of(reserved.upload),
                },
            )
            .await?;
        let Some(guid) = snapped.guid else {
            return Ok(Uploaded::PoolFull);
        };
        if snapped.origin != Some(self.backups.volume) {
            return Err(UploadError::Misplaced);
        }
        let mut args = vec!["send".to_owned(), "-c".to_owned()];
        if let Some(base) = reserved.base {
            args.push("-i".to_owned());
            args.push(format!("{}@{}", snapped.dataset, snapshot_of(base.upload)));
        }
        args.push(format!(
            "{}@{}",
            snapped.dataset,
            snapshot_of(reserved.upload)
        ));
        let mut child = Command::new(self.zfs)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| UploadError::Send(format!("could not run zfs send: {error}")))?;
        let mut stdout = child.stdout.take().expect("zfs send stdout is piped");
        let record = begin::read(&mut stdout, guid.get(), begin::READ_BOUND)
            .await
            .map_err(|error| UploadError::Send(error.to_string()))?;
        let chunks = self
            .put_chunks(reserved, record.as_slice().chain(stdout))
            .await?;
        let output = child
            .wait_with_output()
            .await
            .map_err(|error| UploadError::Send(error.to_string()))?;
        if !output.status.success() {
            return Err(UploadError::Send(
                String::from_utf8_lossy(&output.stderr).trim().to_owned(),
            ));
        }
        let manifest = Manifest {
            volume: self.backups.volume,
            upload: reserved.upload,
            tier: reserved.tier,
            snapped: reserved.snapped,
            attempt: reserved.attempt,
            base: reserved.base,
            record: self.record,
            chunks,
        };
        let sealed = self.backups.keys.seal(&manifest)?;
        let digest = ManifestDigest::of(&sealed);
        self.backups
            .bucket
            .put(
                &attempt_prefix(self.backups.volume, reserved.upload, reserved.attempt)
                    .join("manifest"),
                sealed,
            )
            .await?;
        Ok(Uploaded::Published(
            self.backups.publish(reserved, digest).await?,
        ))
    }

    async fn put_chunks(
        &self,
        reserved: &Reserved,
        mut stream: impl AsyncRead + Unpin,
    ) -> Result<Vec<u64>, UploadError> {
        let prefix = attempt_prefix(self.backups.volume, reserved.upload, reserved.attempt);
        let landed = self.backups.bucket.list(&prefix).await?;
        let mut chunks = Vec::new();
        let mut buffer = vec![0; CHUNK_BYTES];
        loop {
            let filled = fill(&mut stream, &mut buffer)
                .await
                .map_err(|error| UploadError::Send(error.to_string()))?;
            if filled == 0 {
                return Ok(chunks);
            }
            let index = chunks.len() as u64;
            let key = prefix.clone().join(format!("{index:08}"));
            if !landed.contains(&key) {
                let plaintext = buffer.get(..filled).unwrap_or_default();
                let sealed = self.backups.keys.seal_chunk(
                    ChunkAt {
                        volume: self.backups.volume,
                        upload: reserved.upload,
                        attempt: reserved.attempt,
                        index,
                    },
                    plaintext,
                );
                self.backups.bucket.put(&key, sealed).await?;
            }
            chunks.push(filled as u64);
        }
    }

    async fn hold_listed(&self) -> Result<(), UploadError> {
        let keep = self
            .backups
            .listed_uploads()
            .await?
            .into_iter()
            .map(snapshot_of)
            .collect();
        self.plugin
            .call::<()>(
                BACKUP_KEEP_ROUTE,
                &BackupKeepRequest {
                    name: self.name.clone(),
                    keep,
                },
            )
            .await?;
        Ok(())
    }

    fn kept_path(&self) -> PathBuf {
        self.data_dir
            .join(UPLOADS_DIR)
            .join(format!("{}.json", self.backups.volume))
    }

    fn kept(&self) -> Result<Option<Reserved>, UploadError> {
        match std::fs::read(self.kept_path()) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes).ok()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(UploadError::Kept(error)),
        }
    }

    fn keep(&self, reserved: &Reserved) -> Result<(), UploadError> {
        let path = self.kept_path();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(UploadError::Kept)?;
        }
        atomic_write(&path, &serde_json::to_vec(reserved)?, 0o600).map_err(UploadError::Kept)
    }

    fn forget(&self) -> Result<(), UploadError> {
        match std::fs::remove_file(self.kept_path()) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(UploadError::Kept(error)),
        }
    }
}

async fn fill(stream: &mut (impl AsyncRead + Unpin), buffer: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while let Some(rest) = buffer.get_mut(filled..)
        && !rest.is_empty()
    {
        let read = stream.read(rest).await?;
        if read == 0 {
            break;
        }
        filled += read;
    }
    Ok(filled)
}
