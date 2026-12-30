use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use futures_util::TryStreamExt as _;
use ployz_core::{
    DockerVolumeName, SeedCopyRequest, StorageCapacityError, SwitchError, VolumeCopyView,
    VolumeOrigin, authority::StepDigest, backup::ManifestDigest,
};
use serde::{Deserialize, Serialize};

use super::{Error, LocalMachine, backup::BackupError, volume_copy::Admitted};
use crate::backup_catalog::VolumeBackups;
use crate::backup_restore::{RestoreError, chain, stream};
use crate::filesystem::atomic_write;
use crate::volume_copy::{
    BACKUP_RECEIVE_HEADER, BACKUP_RECEIVE_ROUTE, BackupReceiveRequest, CopySource,
};

const RESTORES_DIR: &str = "backup-restores";
const RETRY_FIRST: Duration = Duration::from_secs(5);
const RETRY_MOST: Duration = Duration::from_secs(300);
const TRIES: u32 = 20;

static RESTORING: Mutex<BTreeMap<String, StepDigest>> = Mutex::new(BTreeMap::new());

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct PendingRestore {
    request: SeedCopyRequest,
    step: StepDigest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    failed: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    landed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    manifest: Option<ManifestDigest>,
}

#[derive(Debug, Eq, PartialEq)]
pub(super) enum Kept {
    Landed,
    Started,
    Running,
}

fn path(data_dir: &Path, into: &DockerVolumeName) -> PathBuf {
    data_dir.join(RESTORES_DIR).join(format!("{into}.json"))
}

fn read(path: &Path) -> Result<Option<PendingRestore>, Error> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes).ok()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(BackupError::File(error).into()),
    }
}

fn write(data_dir: &Path, kept: &PendingRestore) -> Result<(), Error> {
    let path = path(data_dir, &kept.request.seed.into);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(BackupError::File)?;
    }
    let bytes =
        serde_json::to_vec(kept).map_err(|error| BackupError::File(io::Error::other(error)))?;
    atomic_write(&path, &bytes, 0o600).map_err(BackupError::File)?;
    Ok(())
}

fn restoring() -> std::sync::MutexGuard<'static, BTreeMap<String, StepDigest>> {
    RESTORING
        .lock()
        .expect("the restores running are not poisoned")
}

fn keep(
    data_dir: &Path,
    request: &SeedCopyRequest,
    step: StepDigest,
    manifest: Option<ManifestDigest>,
) -> Result<Kept, Error> {
    let mut running = restoring();
    let into = request.seed.into.to_string();
    match running.get(&into) {
        Some(held) if *held == step => return Ok(Kept::Running),
        Some(_) => return Err(BackupError::RestoreRunning.into()),
        None => {}
    }
    match read(&path(data_dir, &request.seed.into))? {
        Some(held) if held.landed => {
            return match held.request.seed.guid == request.seed.guid && held.manifest == manifest {
                true => Ok(Kept::Landed),
                false => Err(BackupError::Restore(
                    "this Volume already holds another restore".to_owned(),
                )
                .into()),
            };
        }
        Some(PendingRestore {
            step: kept,
            failed: Some(failure),
            ..
        }) if kept == step => return Err(BackupError::Restore(failure).into()),
        _ => {}
    }
    write(
        data_dir,
        &PendingRestore {
            request: request.clone(),
            step,
            failed: None,
            landed: false,
            manifest,
        },
    )?;
    running.insert(into, step);
    Ok(Kept::Started)
}

/// Forget a landed restore whose Volume left this Server since, so the same backup can be
/// restored under its name again.
pub(super) fn forget_landed(data_dir: &Path, into: &DockerVolumeName) -> Result<(), Error> {
    let _running = restoring();
    let path = path(data_dir, into);
    if read(&path)?.is_some_and(|held| held.landed) {
        std::fs::remove_file(&path).map_err(BackupError::File)?;
    }
    Ok(())
}

fn claim_kept(data_dir: &Path) -> Vec<(SeedCopyRequest, StepDigest)> {
    let mut running = restoring();
    let Ok(entries) = std::fs::read_dir(data_dir.join(RESTORES_DIR)) else {
        return Vec::new();
    };
    let mut claimed = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|extension| extension != "json") {
            continue;
        }
        match read(&path) {
            Ok(Some(PendingRestore {
                request,
                step,
                failed: None,
                landed: false,
                ..
            })) => {
                let into = request.seed.into.to_string();
                if path != self::path(data_dir, &request.seed.into) || running.contains_key(&into) {
                    continue;
                }
                running.insert(into, step);
                claimed.push((request, step));
            }
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(error = %ployz_core::error_chain::inline(&error), "could not read a kept restore");
            }
        }
    }
    claimed
}

fn settle(data_dir: &Path, request: &SeedCopyRequest, step: StepDigest, ended: Ended) {
    let mut running = restoring();
    let kept = path(data_dir, &request.seed.into);
    let settled = match (read(&kept), ended) {
        (Ok(Some(held)), _) if held.step != step => Ok(()),
        (Ok(Some(held)), Ended::Landed) => write(
            data_dir,
            &PendingRestore {
                landed: true,
                ..held
            },
        ),
        (Ok(Some(held)), Ended::Failed(failure)) => write(
            data_dir,
            &PendingRestore {
                failed: Some(failure),
                ..held
            },
        ),
        (other, _) => other.map(drop),
    };
    if let Err(error) = settled {
        tracing::warn!(error = %ployz_core::error_chain::inline(&error), "could not settle a kept restore");
    }
    let into = request.seed.into.to_string();
    if running.get(&into) == Some(&step) {
        running.remove(&into);
    }
}

enum Ended {
    Landed,
    Failed(String),
}

impl LocalMachine {
    pub(super) async fn keep_restore(
        &self,
        request: SeedCopyRequest,
        step: StepDigest,
        fence: Option<super::deploy_lease::DeployFence>,
    ) -> Result<Kept, Error> {
        let local = self.clone();
        tokio::task::spawn_blocking(move || {
            let manifest = ployz_core::authority::copy::open_listed(&request.step)
                .ok()
                .and_then(|opened| opened.backup)
                .map(|source| source.manifest);
            let kept = keep(local.owner.data_dir(), &request, step, manifest)?;
            if kept == Kept::Started {
                local.restore_in_background(request, step, fence);
            }
            Ok(kept)
        })
        .await
        .map_err(|error| BackupError::File(io::Error::other(error)))?
    }

    pub(super) async fn resume_backup_restores(&self) {
        let data_dir = self.owner.data_dir().to_path_buf();
        let claimed = tokio::task::spawn_blocking(move || claim_kept(&data_dir))
            .await
            .unwrap_or_default();
        for (request, step) in claimed {
            self.restore_in_background(request, step, None);
        }
    }

    /// Restore in the background, holding `fence`, the Deploy fence of the step that
    /// started it, until the restore ends.
    pub(super) fn restore_in_background(
        &self,
        request: SeedCopyRequest,
        step: StepDigest,
        fence: Option<super::deploy_lease::DeployFence>,
    ) {
        let local = self.clone();
        tokio::spawn(async move {
            let _fence = fence;
            let mut wait = RETRY_FIRST;
            let mut tries = 0;
            let ended = loop {
                tries += 1;
                match local.restore(&request, step).await {
                    Ok(()) => break Ended::Landed,
                    Err(Retry::Again(error)) if tries >= TRIES => break Ended::Failed(error),
                    Err(Retry::Again(error)) => {
                        tracing::warn!(volume = %request.seed.into, error, "a restore from a backup will try again");
                        tokio::time::sleep(wait).await;
                        wait = (wait * 2).min(RETRY_MOST);
                    }
                    Err(Retry::Never(failure)) => break Ended::Failed(failure),
                }
            };
            match &ended {
                Ended::Landed => {
                    tracing::info!(volume = %request.seed.into, "restored a Volume from a backup");
                }
                Ended::Failed(failure) => {
                    tracing::warn!(volume = %request.seed.into, failure, "a restore from a backup failed");
                }
            }
            let data_dir = local.owner.data_dir().to_path_buf();
            let settled =
                tokio::task::spawn_blocking(move || settle(&data_dir, &request, step, ended)).await;
            if let Err(error) = settled {
                tracing::warn!(%error, "could not settle a kept restore");
            }
        });
    }

    async fn restore(&self, request: &SeedCopyRequest, digest: StepDigest) -> Result<(), Retry> {
        let step = &ployz_core::authority::copy::open_listed(&request.step)
            .map_err(|refusal| Retry::Never(refusal.to_string()))?;
        let source = step
            .backup
            .ok_or_else(|| Retry::Never("the step copies no backup".to_owned()))?;
        let buckets = self.raise_held_buckets().await.map_err(Retry::from)?;
        let opened = buckets
            .recorded(source.record)
            .ok_or_else(|| Retry::Never(BackupError::OtherRecord.to_string()))?;
        let keys = Arc::new(buckets.key.backup_keys());
        let volume: VolumeOrigin = step.origin;
        let backups = VolumeBackups {
            bucket: &opened.bucket,
            keys: &keys,
            volume,
        };
        let chain = chain(&backups, source.manifest).await?;
        let newest = chain.last().ok_or(RestoreError::Gone)?;
        if newest.guid != step.point.get()
            || newest.snapped.checked_mul(1000) != Some(step.taken_at.as_millis())
        {
            return Err(Retry::Never(
                "the backup in the bucket isn't the one the restore approved".to_owned(),
            ));
        }
        let birth =
            VolumeOrigin::of(&step.birth).map_err(|error| Retry::Never(error.to_string()))?;
        let seeded = self.seed_backup(request, newest.bound).await?;
        if seeded.landed(birth) {
            return Ok(());
        }
        let mut base = None;
        for manifest in &chain {
            let link = BackupReceiveRequest {
                into: request.seed.into.clone(),
                step: digest,
                guid: ployz_core::SnapshotGuid::new(manifest.guid),
                base,
                snapshot: format!("f-{}", manifest.snapped).parse().map_err(|_| {
                    Retry::Never("a backup's time doesn't name a snapshot".to_owned())
                })?,
            };
            let broke = Arc::new(Mutex::new(None));
            let noted = Arc::clone(&broke);
            let body = reqwest::Body::wrap_stream(
                stream(opened.bucket.clone(), Arc::clone(&keys), volume, manifest).inspect_err(
                    move |error| {
                        let retry = match error.retryable() {
                            true => Retry::Again(error.to_string()),
                            false => Retry::Never(error.to_string()),
                        };
                        *noted.lock().expect("the stream's failure is not poisoned") = Some(retry);
                    },
                ),
            );
            let received = self
                .plugin
                .stream::<()>(BACKUP_RECEIVE_ROUTE, (BACKUP_RECEIVE_HEADER, &link), body)
                .await;
            if let Err(error) = received {
                let broke = broke
                    .lock()
                    .expect("the stream's failure is not poisoned")
                    .take();
                return Err(broke.unwrap_or(Retry::Again(error.message)));
            }
            base = Some(link.guid);
        }
        let seeded = self.seed_backup(request, newest.bound).await?;
        if seeded.landed(birth) {
            Ok(())
        } else {
            Err(Retry::Again(
                "the restored copy hasn't landed yet".to_owned(),
            ))
        }
    }

    async fn seed_backup(
        &self,
        request: &SeedCopyRequest,
        bound: u64,
    ) -> Result<VolumeCopyView, Retry> {
        match self
            .admit_copy(request.clone(), CopySource::Backup { bound })
            .await
        {
            Ok(Admitted::Seeded(view)) => Ok(*view),
            Ok(Admitted::Backup(..)) => {
                Err(Retry::Never("the restore admitted no seed".to_owned()))
            }
            Err(error) => Err(Retry::from(error)),
        }
    }
}

pub(super) fn carries_birth(request: &SeedCopyRequest, view: &VolumeCopyView) -> bool {
    ployz_core::authority::copy::open_listed(&request.step)
        .ok()
        .and_then(|step| VolumeOrigin::of(&step.birth).ok())
        .is_some_and(|birth| view.landed(birth))
}

enum Retry {
    Again(String),
    Never(String),
}

impl From<RestoreError> for Retry {
    fn from(error: RestoreError) -> Self {
        match error.retryable() {
            true => Self::Again(error.to_string()),
            false => Self::Never(error.to_string()),
        }
    }
}

impl From<Error> for Retry {
    fn from(error: Error) -> Self {
        let refused = matches!(
            &error,
            Error::CopyRefused(_)
                | Error::Backup(BackupError::Restore(_) | BackupError::OtherRecord)
        ) || matches!(&error, Error::Backup(BackupError::Bucket(bucket)) if bucket.lasting())
            || matches!(
                &error,
                Error::StoragePreparation(rpc) if matches!(
                    rpc.evidence::<SwitchError>(),
                    Some(
                        SwitchError::Precondition
                            | SwitchError::NoWriter
                            | SwitchError::RestorePointGone
                            | SwitchError::Foreign
                            | SwitchError::Expired
                    )
                ) || matches!(
                    rpc.evidence::<StorageCapacityError>(),
                    Some(
                        StorageCapacityError::InsufficientStorage { .. }
                            | StorageCapacityError::PoolCannotGrow { .. }
                    )
                )
            );
        let message = ployz_core::error_chain::inline(&error);
        match refused {
            true => Self::Never(message),
            false => Self::Again(message),
        }
    }
}

#[cfg(test)]
#[path = "backup_restore_tests.rs"]
mod tests;
