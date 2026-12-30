use std::{
    collections::BTreeMap,
    io,
    num::NonZeroU64,
    path::{Path, PathBuf},
    process::Stdio,
    time::SystemTime,
};

use ployz_core::{
    DockerVolumeName, RpcError, SnapshotGuid, VolumeOrigin,
    authority::RecordDigest,
    backup::{ChunkAt, Manifest},
};
use ployz_decide::backup::{Schedule, Since};
use tokio::{
    io::{AsyncRead, AsyncReadExt as _},
    process::Command,
};

use crate::backup_catalog::{CatalogError, Published, Reservation, Reserved, VolumeBackups, When};
use crate::bucket::{BucketError, attempt_prefix};
use crate::filesystem::atomic_write;
use crate::storage::Plugin;
use crate::volume_copy::{
    BACKUP_SINCE_ROUTE, BACKUP_SNAP_ROUTE, BackupPoint, BackupSince, BackupSinceRequest,
    BackupSnapRequest, BackupSnapped,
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
    #[error("the volume plugin refused")]
    Plugin(#[from] RpcError),
    #[error("the snapshot taken for this backup belongs to another Volume")]
    Misplaced,
    #[error("zfs send built on snapshot {0}, not the backup this one diffs from")]
    OtherBase(u64),
    #[error("zfs send failed: {0}")]
    Send(String),
    #[error("could not keep the upload in progress")]
    Kept(#[source] io::Error),
    #[error("the manifest doesn't encode")]
    Encode(#[from] serde_json::Error),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Uploaded {
    NothingDue,
    Quiet,
    PoolFull,
    BaseElsewhere,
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

pub(crate) struct SendBase {
    pub(crate) upload: u64,
    pub(crate) guid: u64,
}

impl Upload<'_> {
    pub(crate) async fn run(
        &self,
        schedule: &Schedule,
        now: SystemTime,
    ) -> Result<Uploaded, UploadError> {
        match self.settle_and_reserve(schedule, now, When::Due).await? {
            Reservation::NothingDue => Ok(Uploaded::NothingDue),
            Reservation::Skipped { .. } => Ok(Uploaded::Quiet),
            Reservation::Reserved(reserved) => self.finish(reserved).await,
        }
    }

    pub(crate) async fn settle_and_reserve(
        &self,
        schedule: &Schedule,
        now: SystemTime,
        when: When,
    ) -> Result<Reservation, UploadError> {
        if let Some(earlier) = self.kept()? {
            let settled = self.backups.retire(earlier.attempt).await?;
            tracing::info!(volume = %self.backups.volume, upload = earlier.upload, ?settled, "settled an interrupted backup");
            self.forget()?;
        }
        let reservation = self.reserve(schedule, now, when).await?;
        if let Reservation::Reserved(reserved) = &reservation {
            self.keep(reserved)?;
        }
        Ok(reservation)
    }

    pub(crate) async fn finish(&self, reserved: Reserved) -> Result<Uploaded, UploadError> {
        let uploaded = self.upload(reserved).await;
        if matches!(
            uploaded,
            Ok(Uploaded::BaseElsewhere | Uploaded::Published(_))
        ) {
            self.forget()?;
        }
        uploaded
    }

    async fn since(&self, points: Vec<BackupPoint>) -> Result<Vec<Since>, UploadError> {
        let since: BackupSince = self
            .plugin
            .call(
                BACKUP_SINCE_ROUTE,
                &BackupSinceRequest {
                    name: self.name.clone(),
                    points,
                },
            )
            .await?;
        Ok(since.since)
    }

    async fn reserve(
        &self,
        schedule: &Schedule,
        now: SystemTime,
        when: When,
    ) -> Result<Reservation, UploadError> {
        let listed = self.backups.listed().await?;
        let since = self
            .since(
                listed
                    .iter()
                    .map(|entry| BackupPoint {
                        upload: entry.upload,
                        guid: entry.guid,
                    })
                    .collect(),
            )
            .await?;
        let since: BTreeMap<(u64, u64), Since> = listed
            .iter()
            .map(|entry| (entry.upload, entry.guid))
            .zip(since)
            .collect();
        Ok(self
            .backups
            .reserve(schedule, now, when, |entry| {
                since
                    .get(&(entry.upload, entry.guid))
                    .copied()
                    .unwrap_or(Since::Elsewhere)
            })
            .await?)
    }

    async fn upload(&self, reserved: Reserved) -> Result<Uploaded, UploadError> {
        if let Some(base) = reserved.base {
            let since = self
                .since(vec![BackupPoint {
                    upload: base.upload,
                    guid: base.guid,
                }])
                .await?;
            if since.first().is_none_or(|since| *since == Since::Elsewhere) {
                return Ok(Uploaded::BaseElsewhere);
            }
        }
        let snapped: BackupSnapped = self
            .plugin
            .call(
                BACKUP_SNAP_ROUTE,
                &BackupSnapRequest {
                    name: self.name.clone(),
                    upload: reserved.upload,
                },
            )
            .await?;
        let Some(guid) = snapped.guid.map(SnapshotGuid::get) else {
            return Ok(Uploaded::PoolFull);
        };
        let origin = snapped
            .origin
            .unwrap_or_else(|| VolumeOrigin::legacy(self.name));
        if origin != self.backups.volume {
            return Err(UploadError::Misplaced);
        }
        let chunks = send(
            self.zfs,
            &self.backups,
            &reserved,
            &snapped.dataset,
            guid,
            reserved.base.map(|base| SendBase {
                upload: base.upload,
                guid: base.guid,
            }),
        )
        .await?;
        let manifest = Manifest {
            volume: self.backups.volume,
            upload: reserved.upload,
            tier: reserved.tier,
            snapped: reserved.snapped,
            attempt: reserved.attempt,
            guid,
            base: reserved.base,
            record: self.record,
            bound: snapped.bound,
            chunks,
        };
        let digest = self
            .backups
            .put_manifest(&reserved, self.backups.keys.seal(&manifest)?)
            .await?;
        Ok(Uploaded::Published(
            self.backups.publish(&reserved, guid, digest).await?,
        ))
    }

    fn kept(&self) -> Result<Option<Reserved>, UploadError> {
        kept(self.data_dir, self.backups.volume)
    }

    fn keep(&self, reserved: &Reserved) -> Result<(), UploadError> {
        let path = kept_path(self.data_dir, self.backups.volume);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(UploadError::Kept)?;
        }
        atomic_write(&path, &serde_json::to_vec(reserved)?, 0o600).map_err(UploadError::Kept)
    }

    fn forget(&self) -> Result<(), UploadError> {
        retire(self.data_dir, self.backups.volume)
    }
}

fn kept_path(data_dir: &Path, volume: VolumeOrigin) -> PathBuf {
    data_dir.join(UPLOADS_DIR).join(format!("{volume}.json"))
}

pub(crate) fn kept(data_dir: &Path, volume: VolumeOrigin) -> Result<Option<Reserved>, UploadError> {
    match std::fs::read(kept_path(data_dir, volume)) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes).ok()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(UploadError::Kept(error)),
    }
}

pub(crate) fn retire(data_dir: &Path, volume: VolumeOrigin) -> Result<(), UploadError> {
    match std::fs::remove_file(kept_path(data_dir, volume)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(UploadError::Kept(error)),
    }
}

pub(crate) fn kept_volumes(data_dir: &Path) -> Result<Vec<VolumeOrigin>, UploadError> {
    let entries = match std::fs::read_dir(data_dir.join(UPLOADS_DIR)) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(UploadError::Kept(error)),
    };
    let mut volumes = Vec::new();
    for entry in entries {
        let name = entry.map_err(UploadError::Kept)?.file_name();
        if let Some(volume) = name
            .to_str()
            .and_then(|name| name.strip_suffix(".json"))
            .and_then(|origin| VolumeOrigin::parse(origin).ok())
        {
            volumes.push(volume);
        }
    }
    Ok(volumes)
}

pub(crate) async fn send(
    zfs: &Path,
    backups: &VolumeBackups<'_>,
    reserved: &Reserved,
    dataset: &str,
    guid: u64,
    base: Option<SendBase>,
) -> Result<Vec<u64>, UploadError> {
    let mut args = vec!["send".to_owned(), "-c".to_owned()];
    if let Some(base) = &base {
        args.push("-i".to_owned());
        args.push(format!("{dataset}@{}", snapshot_of(base.upload)));
    }
    args.push(format!("{dataset}@{}", snapshot_of(reserved.upload)));
    #[expect(
        clippy::disallowed_methods,
        reason = "a streaming send: begin::READ_BOUND bounds its first record, and a later stall holds only the backup task under BACKING_UP"
    )]
    let mut child = Command::new(zfs)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| UploadError::Send(format!("could not run zfs send: {error}")))?;
    let mut stdout = child.stdout.take().expect("zfs send stdout is piped");
    let begun = begin::read(&mut stdout, guid, begin::READ_BOUND)
        .await
        .map_err(|error| UploadError::Send(error.to_string()))?;
    let from = begun.base_guid().map(NonZeroU64::get);
    if from != base.as_ref().map(|base| base.guid) {
        return Err(UploadError::OtherBase(from.unwrap_or(0)));
    }
    let mut stream = begun.bytes().as_slice().chain(stdout);
    let prefix = attempt_prefix(backups.volume, reserved.upload, reserved.attempt);
    let put = async |index: u64, plaintext: &[u8]| -> Result<(), UploadError> {
        let sealed = backups.keys.seal_chunk(
            ChunkAt {
                volume: backups.volume,
                upload: reserved.upload,
                attempt: reserved.attempt,
                index,
            },
            plaintext,
        );
        backups
            .bucket
            .put(&prefix.clone().join(format!("{index:08}")), sealed)
            .await?;
        Ok(())
    };
    let mut chunks = Vec::new();
    let mut buffer = vec![0; CHUNK_BYTES];
    let last = loop {
        let filled = fill(&mut stream, &mut buffer)
            .await
            .map_err(|error| UploadError::Send(error.to_string()))?;
        if filled < CHUNK_BYTES {
            break filled;
        }
        put(chunks.len() as u64, &buffer).await?;
        chunks.push(filled as u64);
    };
    drop(stream);
    let output = child
        .wait_with_output()
        .await
        .map_err(|error| UploadError::Send(error.to_string()))?;
    if !output.status.success() {
        return Err(UploadError::Send(
            String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        ));
    }
    if last > 0 {
        put(chunks.len() as u64, buffer.get(..last).unwrap_or_default()).await?;
        chunks.push(last as u64);
    }
    Ok(chunks)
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

#[cfg(test)]
#[path = "backup_upload_tests.rs"]
mod tests;
