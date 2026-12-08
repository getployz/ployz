use std::{
    collections::BTreeMap,
    io,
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

use crate::backup_catalog::{
    CatalogError, Published, Reservation, Reserved, Standing, VolumeBackups, When,
};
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
    #[error("the volume plugin refused: {0}")]
    Plugin(#[from] RpcError),
    #[error("the snapshot taken for this backup belongs to another Volume")]
    Misplaced,
    #[error("zfs send built on snapshot {0}, not the backup this one diffs from")]
    OtherBase(u64),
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
    Retired(Retired),
    Published(Published),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Retired {
    Listed,
    Gone,
    BaseElsewhere,
    TargetChanged,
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
        match self.resume_or_reserve(schedule, now, When::Due).await? {
            Reservation::NothingDue => Ok(Uploaded::NothingDue),
            Reservation::Skipped { .. } => Ok(Uploaded::Quiet),
            Reservation::Reserved(reserved) => self.finish(reserved).await,
        }
    }

    pub(crate) async fn resume_or_reserve(
        &self,
        schedule: &Schedule,
        now: SystemTime,
        when: When,
    ) -> Result<Reservation, UploadError> {
        if let Some(reserved) = self.kept()? {
            return Ok(Reservation::Reserved(reserved));
        }
        let reservation = self.reserve(schedule, now, when).await?;
        if let Reservation::Reserved(reserved) = &reservation {
            self.keep(reserved)?;
        }
        Ok(reservation)
    }

    pub(crate) async fn finish(&self, reserved: Reserved) -> Result<Uploaded, UploadError> {
        let uploaded = self.upload(reserved).await;
        match &uploaded {
            Ok(Uploaded::PoolFull)
            | Err(
                UploadError::Catalog(CatalogError::Bucket(_))
                | UploadError::Bucket(_)
                | UploadError::Plugin(_)
                | UploadError::Kept(_),
            ) => {}
            Ok(_) | Err(_) => self.forget()?,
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

    async fn upload(&self, mut reserved: Reserved) -> Result<Uploaded, UploadError> {
        match self.backups.standing(reserved.attempt).await? {
            Standing::Listed(_) => return Ok(Uploaded::Retired(Retired::Listed)),
            Standing::Gone => return Ok(Uploaded::Retired(Retired::Gone)),
            Standing::Pending => {}
        }
        if let Some(base) = reserved.base {
            let since = self
                .since(vec![BackupPoint {
                    upload: base.upload,
                    guid: base.guid,
                }])
                .await?;
            if since.first().is_none_or(|since| *since == Since::Elsewhere) {
                return Ok(Uploaded::Retired(Retired::BaseElsewhere));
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
        if snapped.origin != Some(self.backups.volume) {
            return Err(UploadError::Misplaced);
        }
        match reserved.guid {
            Some(recorded) if recorded != guid => {
                return Ok(Uploaded::Retired(Retired::TargetChanged));
            }
            Some(_) => {}
            None => {
                reserved.guid = Some(guid);
                self.keep(&reserved)?;
            }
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
    let mut child = Command::new(zfs)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| UploadError::Send(format!("could not run zfs send: {error}")))?;
    let mut stdout = child.stdout.take().expect("zfs send stdout is piped");
    let record = begin::read(&mut stdout, guid, begin::READ_BOUND)
        .await
        .map_err(|error| UploadError::Send(error.to_string()))?;
    let from = begin::from_guid(&record);
    if from != base.as_ref().map_or(0, |base| base.guid) {
        return Err(UploadError::OtherBase(from));
    }
    let mut stream = record.as_slice().chain(stdout);
    let prefix = attempt_prefix(backups.volume, reserved.upload, reserved.attempt);
    let landed = backups.bucket.sizes(&prefix).await?;
    let put = async |index: u64, plaintext: &[u8]| -> Result<(), UploadError> {
        let key = prefix.clone().join(format!("{index:08}"));
        let sealed = backups.keys.seal_chunk(
            ChunkAt {
                volume: backups.volume,
                upload: reserved.upload,
                attempt: reserved.attempt,
                index,
            },
            plaintext,
        );
        let stored = landed
            .iter()
            .any(|(at, size)| *at == key && *size == sealed.len() as u64);
        if !stored {
            backups.bucket.put(&key, sealed).await?;
        }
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
