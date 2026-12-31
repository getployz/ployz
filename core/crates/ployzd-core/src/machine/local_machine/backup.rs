use std::{
    collections::BTreeMap,
    io,
    path::Path,
    time::{Duration, SystemTime},
};

use futures_util::{StreamExt as _, stream};
use ployz_core::{
    BackupBucket, BackupBucketSet, BackupNowDone, BackupNowRequest, BucketBackups,
    BucketKeyCopyRead, BucketRecordRead, BucketVolume, DockerVolumeName, FailedBackup,
    KeepKeyCopyRequest, KeyCopy, KeyCopyKept, ListBucketBackupsRequest, ListedBackup,
    PlatformPurpose, ReadBucketKeyCopyRequest, ReadBucketRecordRequest, SealingPublicKey,
    SetBackupBucketRequest, VolumeOrigin,
    authority::{
        AuthorityRefusal, BucketApproval, BucketFacts, BucketRecord, InstalledBucket, RecordDigest,
        bucket,
    },
    backup::{BackupKeys, BucketCredentials, BucketKeyCopy},
};
use ployz_decide::backup::{self as decide, Accept, Record, Schedule};
use serde::{Deserialize, Serialize};

use super::{Error, LocalMachine};
use crate::backup_catalog::{CatalogError, Published, Reservation, VolumeBackups, When};
use crate::backup_restore::opened_manifest;
use crate::backup_upload::{Upload, UploadError, Uploaded, kept, kept_volumes, retire};
use crate::bucket::{Bucket, BucketError, key_copy_key, record_key};
use crate::filesystem::atomic_write;
use crate::sealing_key::SealingKey;
use crate::volume_copy::{
    BACKUP_KEEP_ROUTE, BackupKeep, BackupKeepRequest, BackupKept, BackupReleased,
};

const HELD_FILE: &str = "backup-bucket.json";
const READS_AT_ONCE: usize = 8;
/// How long a listing waits for the bucket's next answer.
const NEXT_ANSWER: Duration = Duration::from_secs(7);

static BACKING_UP: tokio::sync::Mutex<Absent> = tokio::sync::Mutex::const_new(Absent {
    datasets: Vec::new(),
    volumes: Vec::new(),
});

static FAILED: std::sync::Mutex<Vec<FailedBackup>> = std::sync::Mutex::new(Vec::new());

fn tried(uploaded: &Result<Uploaded, UploadError>) -> Option<Result<(), String>> {
    let reason = match uploaded {
        Ok(Uploaded::NothingDue) => return None,
        Ok(Uploaded::Quiet | Uploaded::Published(Published::Listed)) => return Some(Ok(())),
        Ok(Uploaded::PoolFull) => "this Server's volume storage is almost full".to_owned(),
        Ok(Uploaded::BaseElsewhere) => {
            "this Server no longer has the snapshot it builds on".to_owned()
        }
        Ok(Uploaded::Published(Published::BaseGone)) => {
            "the backup it builds on was removed during the upload".to_owned()
        }
        Ok(Uploaded::Published(Published::Abandoned)) => {
            "the upload took too long and was dropped".to_owned()
        }
        Err(error) => ployz_core::error_chain::inline(error),
    };
    Some(Err(reason))
}

fn note(
    failed: &mut Vec<FailedBackup>,
    volume: VolumeOrigin,
    name: &DockerVolumeName,
    now: SystemTime,
    tried: Result<(), String>,
) {
    failed.retain(|kept| kept.volume != volume);
    if let Err(reason) = tried {
        failed.push(FailedBackup {
            volume,
            name: name.clone(),
            at: now
                .duration_since(SystemTime::UNIX_EPOCH)
                .map_or(0, |since| since.as_secs()),
            reason,
        });
    }
}

fn failed() -> std::sync::MutexGuard<'static, Vec<FailedBackup>> {
    FAILED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

struct Absent {
    datasets: Vec<String>,
    volumes: Vec<VolumeOrigin>,
}

fn schedule() -> Schedule {
    #[cfg(feature = "verify-faults")]
    if let Some(scale) = std::env::var("PLOYZ_VERIFY_BACKUP_SCALE")
        .ok()
        .and_then(|scale| scale.parse::<u32>().ok())
        .filter(|scale| *scale > 0)
    {
        let fixed = Schedule::FIXED;
        return Schedule {
            hour: fixed.hour / scale,
            day: fixed.day / scale,
            week: fixed.week / scale,
            month: fixed.month / scale,
            hourly_kept: fixed.hourly_kept / scale,
            daily_kept: fixed.daily_kept / scale,
            weekly_kept: fixed.weekly_kept / scale,
            monthly_kept: fixed.monthly_kept / scale,
            abandon_after: fixed.abandon_after / scale,
        };
    }
    Schedule::FIXED
}

#[derive(Debug, thiserror::Error)]
pub enum BackupError {
    #[error("This Server takes a backup bucket only with your approval: {0}")]
    Refused(AuthorityRefusal),
    #[error("The backup bucket's endpoint must be https: {0}")]
    Insecure(url::Url),
    #[error("The backup bucket's credentials don't open with this Cluster's Sealing Key.")]
    Credentials,
    #[error(
        "This Server already holds backup bucket generation {held}, newer than generation {offered}."
    )]
    Older { held: u64, offered: u64 },
    #[error("This Server holds another backup bucket record of generation {0}.")]
    Forked(u64),
    #[error("This Server holds no Sealing Key, so it can't open a backup bucket.")]
    NoSealingKey,
    #[error("No backup bucket is set for this Cluster.")]
    NoBucket,
    #[error("This Server doesn't run the Service that writes this Volume, so it can't back it up.")]
    NotWritten,
    #[error("Could not keep this Server's backup bucket record.")]
    File(#[source] io::Error),
    #[error(transparent)]
    Bucket(#[from] BucketError),
    #[error(transparent)]
    Catalog(#[from] CatalogError),
    #[error(transparent)]
    Upload(#[from] UploadError),
    #[error(
        "This restore reads the bucket with a record this Server no longer holds. Approve the restore again."
    )]
    OtherRecord,
    #[error("Another restore into this Volume is still running. Try again once it ends.")]
    RestoreRunning,
    #[error("The restore from this backup failed: {0}")]
    Restore(String),
    #[error(
        "The bucket already holds a newer copy of the Sealing Key, under another recovery code."
    )]
    KeyCopyNewer,
    #[error("The bucket holds no copy of this Cluster's Sealing Key under a Recovery code.")]
    NoKeyCopyInBucket,
    #[error(
        "The bucket holds no backup bucket record that opens with this Cluster's Sealing Key. Recover the key first: ployz recover --bucket"
    )]
    NotThisCluster,
    #[error("Bucket credentials are taken only over a direct connection to this Server.")]
    CloudRouted,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct HeldBucket {
    approval: BucketApproval,
    generation: u64,
    digest: RecordDigest,
}

/// The longest a Machine waits between two sweeps of the bucket's Volumes it doesn't hold.
const SWEEP_CYCLE_HOURS: usize = 24;

impl HeldBucket {
    fn floor(&self) -> Record<RecordDigest> {
        Record {
            generation: self.generation,
            digest: self.digest,
        }
    }
}

pub(super) struct Opened {
    held: HeldBucket,
    pub(super) bucket: Bucket,
}

impl Opened {
    pub(super) const fn digest(&self) -> RecordDigest {
        self.held.digest
    }
}

fn take_offer(
    approval: &BucketApproval,
    facts: &BucketFacts<'_>,
    key: &SealingKey,
    held: Option<&HeldBucket>,
) -> Result<(Accept, Opened), BackupError> {
    let verified = bucket::verify(approval, facts).map_err(BackupError::Refused)?;
    let checked = InstalledBucket {
        record: verified.record,
        digest: verified.digest,
    };
    admit(approval, checked, key, held)
}

fn take_installed(
    approval: &BucketApproval,
    key: &SealingKey,
    held: Option<&HeldBucket>,
) -> Result<(Accept, Opened), BackupError> {
    let checked = bucket::installed(approval, key.public_key()).map_err(BackupError::Refused)?;
    admit(approval, checked, key, held)
}

fn admit(
    approval: &BucketApproval,
    InstalledBucket { record, digest }: InstalledBucket,
    key: &SealingKey,
    held: Option<&HeldBucket>,
) -> Result<(Accept, Opened), BackupError> {
    let credentials = open_credentials(&record, key)?;
    let offered = Record {
        generation: record.generation,
        digest,
    };
    let accept =
        decide::accept(held.map(HeldBucket::floor).as_ref(), &offered).map_err(|refused| {
            match refused {
                decide::Refused::Older => BackupError::Older {
                    held: held.map_or(0, |held| held.generation),
                    offered: offered.generation,
                },
                decide::Refused::Forked => BackupError::Forked(offered.generation),
            }
        })?;
    let bucket = Bucket::open(
        &record.endpoint,
        &record.bucket,
        &record.region,
        &credentials,
    )?;
    Ok((
        accept,
        Opened {
            held: HeldBucket {
                approval: approval.clone(),
                generation: offered.generation,
                digest,
            },
            bucket,
        },
    ))
}

fn open_credentials(
    record: &BucketRecord,
    key: &SealingKey,
) -> Result<BucketCredentials, BackupError> {
    if record.endpoint.scheme() != "https" {
        return Err(BackupError::Insecure(record.endpoint.clone()));
    }
    let opened = key
        .open_platform(PlatformPurpose::BackupBucket, &record.credentials)
        .ok_or(BackupError::Credentials)?;
    let credentials: BucketCredentials =
        serde_json::from_slice(&opened).map_err(|_| BackupError::Credentials)?;
    if credentials.access_key_id.is_empty() || credentials.secret_access_key.is_empty() {
        return Err(BackupError::Credentials);
    }
    Ok(credentials)
}

fn invalid_data(error: serde_json::Error) -> BackupError {
    BackupError::File(io::Error::new(io::ErrorKind::InvalidData, error))
}

async fn keep_key_copy_in(
    bucket: &Bucket,
    public_key: SealingPublicKey,
    copy: &KeyCopy,
) -> Result<(), BackupError> {
    match copy {
        KeyCopy::Wrapped { backup, generation } => {
            replace_key_copy(bucket, public_key, backup.clone(), *generation).await
        }
        KeyCopy::InBucket => match read_key_copy(bucket).await? {
            Some(copy) if copy.public_key == public_key => Ok(()),
            _ => Err(BackupError::NoKeyCopyInBucket),
        },
    }
}

async fn replace_key_copy(
    bucket: &Bucket,
    public_key: SealingPublicKey,
    backup: ployz_core::SealingKeyBackup,
    generation: Option<u64>,
) -> Result<(), BackupError> {
    let held = bucket.read(&key_copy_key()).await?;
    let current = held
        .as_ref()
        .and_then(|held| serde_json::from_slice::<BucketKeyCopy>(&held.bytes).ok())
        .filter(|current| current.public_key == public_key);
    if let Some(current) = &current {
        if current.backup == backup {
            return Ok(());
        }
        if generation.is_some_and(|generation| generation <= current.generation) {
            return Err(BackupError::KeyCopyNewer);
        }
    }
    let copy = BucketKeyCopy {
        public_key,
        backup,
        generation: generation
            .unwrap_or_else(|| current.map_or(1, |current| current.generation.saturating_add(1))),
    };
    let bytes = serde_json::to_vec(&copy).map_err(invalid_data)?;
    let written = match held {
        Some(held) => bucket.replace(&key_copy_key(), bytes, &held.etag).await,
        None => bucket.create(&key_copy_key(), bytes).await,
    };
    match written {
        Ok(_) => Ok(()),
        Err(BucketError::Conflict(_)) => Err(BackupError::KeyCopyNewer),
        Err(error) => Err(error.into()),
    }
}

pub(super) async fn read_key_copy(bucket: &Bucket) -> Result<Option<BucketKeyCopy>, BackupError> {
    let Some(got) = bucket.read(&key_copy_key()).await? else {
        return Ok(None);
    };
    serde_json::from_slice(&got.bytes)
        .map(Some)
        .map_err(|_| BackupError::NoKeyCopyInBucket)
}

async fn stored_record(bucket: &Bucket, key: &SealingKey) -> Result<BucketApproval, BackupError> {
    let got = bucket
        .read(&record_key())
        .await?
        .ok_or(BackupError::NotThisCluster)?;
    let record = key
        .backup_keys()
        .open_record(&got.bytes)
        .map_err(|_| BackupError::NotThisCluster)?;
    let approval: BucketApproval =
        serde_json::from_slice(record).map_err(|_| BackupError::NotThisCluster)?;
    let installed =
        bucket::installed(&approval, key.public_key()).map_err(|_| BackupError::NotThisCluster)?;
    open_credentials(&installed.record, key).map_err(|_| BackupError::NotThisCluster)?;
    Ok(approval)
}

async fn answered<T>(read: impl Future<Output = T>) -> Result<T, BucketError> {
    tokio::time::timeout(NEXT_ANSWER, read)
        .await
        .map_err(|_| BucketError::Unanswered)
}

/// Every Volume in `bucket` whose catalog opens, in the bucket's order, with each listed
/// backup whose manifest opens, newest first. Each read carries the place its answer goes,
/// so the order the bucket answers in changes nothing.
async fn listed_volumes(
    bucket: &Bucket,
    keys: &BackupKeys,
) -> Result<Vec<BucketVolume>, BucketError> {
    let volumes = answered(bucket.volumes()).await??;
    let mut catalogs = stream::iter(volumes.into_iter().enumerate())
        .map(|(place, volume)| async move {
            let backups = VolumeBackups {
                bucket,
                keys,
                volume,
            };
            (place, volume, backups.listed().await)
        })
        .buffered(READS_AT_ONCE)
        .boxed();
    let mut found = BTreeMap::new();
    let mut entries = Vec::new();
    while let Some((place, volume, listed)) = answered(catalogs.next()).await? {
        let listed = match listed {
            Ok(listed) => listed,
            Err(error) => {
                tracing::warn!(%volume, error = %ployz_core::error_chain::inline(&error), "passed over a Volume whose catalog doesn't open");
                continue;
            }
        };
        let kept_until = decide::kept_until(
            &schedule(),
            &listed
                .iter()
                .map(|entry| decide::Listed {
                    backup: entry.upload,
                    tier: entry.tier,
                    snapped: SystemTime::UNIX_EPOCH + Duration::from_secs(entry.snapped),
                    base: entry.base,
                })
                .collect::<Vec<_>>(),
        );
        found.insert(place, (volume, Vec::new()));
        entries.extend(
            listed
                .into_iter()
                .zip(kept_until)
                .enumerate()
                .map(|(nth, (entry, kept_until))| (place, volume, nth, entry, kept_until)),
        );
    }
    let mut manifests = stream::iter(entries)
        .map(|(place, volume, nth, entry, kept_until)| async move {
            let backups = VolumeBackups {
                bucket,
                keys,
                volume,
            };
            let listed = opened_manifest(&backups, &entry)
                .await
                .map(|manifest| ListedBackup {
                    upload: entry.upload,
                    tier: entry.tier,
                    snapped: entry.snapped,
                    guid: ployz_core::SnapshotGuid::new(entry.guid),
                    manifest: entry.manifest,
                    bound: manifest.bound,
                    kept_until: kept_until
                        .duration_since(SystemTime::UNIX_EPOCH)
                        .map_or(0, |since| since.as_secs()),
                });
            (place, nth, entry.upload, listed)
        })
        .buffered(READS_AT_ONCE)
        .boxed();
    while let Some((place, nth, upload, listed)) = answered(manifests.next()).await? {
        let Some((volume, backups)) = found.get_mut(&place) else {
            continue;
        };
        match listed {
            Ok(backup) => backups.push((nth, backup)),
            Err(error) => {
                tracing::warn!(%volume, upload, error = %ployz_core::error_chain::inline(&error), "passed over a backup whose manifest doesn't open");
            }
        }
    }
    Ok(found
        .into_values()
        .map(|(volume, mut backups)| {
            backups.sort_by_key(|(nth, backup)| (std::cmp::Reverse(backup.snapped), *nth));
            BucketVolume {
                volume,
                backups: backups.into_iter().map(|(_, backup)| backup).collect(),
            }
        })
        .collect())
}

fn read_held(data_dir: &Path) -> Result<Option<HeldBucket>, BackupError> {
    match std::fs::read(data_dir.join(HELD_FILE)) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|error| BackupError::File(io::Error::new(io::ErrorKind::InvalidData, error))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(BackupError::File(error)),
    }
}

fn keep_held(data_dir: &Path, held: &HeldBucket) -> Result<(), BackupError> {
    let bytes = serde_json::to_vec(held)
        .map_err(|error| BackupError::File(io::Error::new(io::ErrorKind::InvalidData, error)))?;
    atomic_write(&data_dir.join(HELD_FILE), &bytes, 0o600).map_err(BackupError::File)
}

pub(super) async fn bucket_known(local: &LocalMachine) -> Result<bool, Error> {
    if read_held(local.owner.data_dir())?.is_some() {
        return Ok(true);
    }
    Ok(!local
        .replicated()?
        .unverified_backup_buckets()
        .await?
        .is_empty())
}

impl LocalMachine {
    pub(super) fn sealing_for_backups(&self) -> Result<SealingKey, BackupError> {
        self.held_sealing_key(self.record().phase())
            .ok_or(BackupError::NoSealingKey)
    }

    pub async fn set_backup_bucket(
        &self,
        SetBackupBucketRequest { approval, key_copy }: SetBackupBucketRequest,
    ) -> Result<BackupBucketSet, Error> {
        let key = self.sealing_for_backups()?;
        let trusted = self.record().trusted_keys();
        let facts = BucketFacts {
            cluster: Some(key.public_key()),
            trusted: &trusted,
        };
        let held = read_held(self.owner.data_dir())?;
        let (_, opened) = take_offer(&approval, &facts, &key, held.as_ref())?;
        keep_key_copy_in(&opened.bucket, key.public_key(), &key_copy).await?;
        let stored = serde_json::to_vec(&approval).map_err(invalid_data)?;
        opened
            .bucket
            .put(&record_key(), key.backup_keys().seal_record(&stored))
            .await
            .map_err(BackupError::from)?;
        self.finish_mutation(move |local| async move {
            let record = local.record();
            let key = local.sealing_for_backups()?;
            let trusted = record.trusted_keys();
            let facts = BucketFacts {
                cluster: Some(key.public_key()),
                trusted: &trusted,
            };
            let data_dir = local.owner.data_dir();
            let held = read_held(data_dir)?;
            let (accept, opened) = take_offer(&approval, &facts, &key, held.as_ref())?;
            if accept == Accept::Take {
                keep_held(data_dir, &opened.held)?;
            }
            let HeldBucket {
                approval,
                generation,
                digest,
            } = opened.held;
            local
                .replicated()?
                .publish_backup_bucket(generation, digest, &approval)
                .await?;
            tracing::info!(generation, %digest, "took the backup bucket record");
            Ok(BackupBucketSet { generation, digest })
        })
        .await
    }

    pub async fn keep_key_copy(
        &self,
        KeepKeyCopyRequest { backup, generation }: KeepKeyCopyRequest,
    ) -> Result<KeyCopyKept, Error> {
        let (opened, key) = match self.raise_held_bucket().await {
            Ok(held) => held,
            Err(Error::Backup(BackupError::NoBucket)) => return Ok(KeyCopyKept::NoBucket),
            Err(error) => return Err(error),
        };
        replace_key_copy(&opened.bucket, key.public_key(), backup, Some(generation)).await?;
        tracing::info!("rewrote the bucket's copy of the Sealing Key");
        Ok(KeyCopyKept::Written)
    }

    pub async fn read_bucket_key_copy(
        &self,
        ReadBucketKeyCopyRequest { bucket }: ReadBucketKeyCopyRequest,
    ) -> Result<BucketKeyCopyRead, Error> {
        if self.call.cloud_routed() {
            return Err(BackupError::CloudRouted.into());
        }
        let bucket = Bucket::reach(&bucket).map_err(BackupError::from)?;
        let BucketKeyCopy {
            public_key, backup, ..
        } = read_key_copy(&bucket)
            .await?
            .ok_or(BackupError::NoKeyCopyInBucket)?;
        Ok(BucketKeyCopyRead { public_key, backup })
    }

    pub async fn read_bucket_record(
        &self,
        ReadBucketRecordRequest { bucket }: ReadBucketRecordRequest,
    ) -> Result<BucketRecordRead, Error> {
        if self.scope_now()?.full()?.cloud_routed() {
            return Err(BackupError::CloudRouted.into());
        }
        let key = self.sealing_for_backups()?;
        let bucket = Bucket::reach(&bucket).map_err(BackupError::from)?;
        Ok(BucketRecordRead {
            approval: stored_record(&bucket, &key).await?,
        })
    }

    pub async fn list_bucket_backups(
        &self,
        ListBucketBackupsRequest {}: ListBucketBackupsRequest,
    ) -> Result<BucketBackups, Error> {
        let (opened, key) = self.raise_held_bucket().await?;
        let volumes = listed_volumes(&opened.bucket, &key.backup_keys())
            .await
            .map_err(BackupError::from)?;
        let record = bucket::installed(&opened.held.approval, key.public_key())
            .map_err(|_| BackupError::NotThisCluster)?
            .record;
        Ok(BucketBackups {
            record: opened.digest(),
            bucket: BackupBucket {
                endpoint: record.endpoint,
                bucket: record.bucket,
                region: record.region,
                generation: record.generation,
            },
            volumes,
            failed: failed().clone(),
        })
    }

    pub(super) async fn raise_held_bucket(&self) -> Result<(Opened, SealingKey), Error> {
        let published = self.replicated()?.unverified_backup_buckets().await?;
        self.finish_mutation(move |local| async move {
            let key = local.sealing_for_backups()?;
            let data_dir = local.owner.data_dir();
            let held = read_held(data_dir)?;
            for approval in &published {
                match take_installed(approval, &key, held.as_ref()) {
                    Ok((Accept::Take, opened)) => {
                        keep_held(data_dir, &opened.held)?;
                        return Ok((opened, key));
                    }
                    Ok((Accept::Same, opened)) => return Ok((opened, key)),
                    Err(error) => {
                        tracing::debug!(%error, "passed over a published backup bucket record");
                    }
                }
            }
            let held = held.ok_or(BackupError::NoBucket)?;
            match take_installed(&held.approval, &key, Some(&held))? {
                (Accept::Same, opened) => Ok((opened, key)),
                (Accept::Take, _) => Err(BackupError::Forked(held.generation).into()),
            }
        })
        .await
    }

    pub async fn backup_now(
        &self,
        BackupNowRequest { volume }: BackupNowRequest,
    ) -> Result<BackupNowDone, Error> {
        let Ok(mut alone) = BACKING_UP.try_lock() else {
            return Ok(BackupNowDone::AlreadyRunning);
        };
        let (opened, key) = self.raise_held_bucket().await?;
        let keys = key.backup_keys();
        let name = self
            .written_volumes()
            .await?
            .into_iter()
            .find_map(|(origin, name)| (origin == volume).then_some(name))
            .ok_or(BackupError::NotWritten)?;
        let now = SystemTime::now();
        let reservation = self
            .upload(&opened, &keys, volume, &name)
            .settle_and_reserve(&schedule(), now, When::Now)
            .await
            .inspect_err(|error| {
                let reason = ployz_core::error_chain::inline(error);
                note(&mut failed(), volume, &name, now, Err(reason));
            })
            .map_err(BackupError::from)?;
        let reserved = match reservation {
            Reservation::Reserved(reserved) => reserved,
            Reservation::Skipped { snapped } => {
                note(&mut failed(), volume, &name, now, Ok(()));
                return Ok(BackupNowDone::UpToDate { snapped });
            }
            Reservation::NothingDue => return Err(BackupError::NotWritten.into()),
        };
        let local = self.clone();
        tokio::spawn(async move {
            let uploaded = local
                .upload(&opened, &keys, volume, &name)
                .finish(reserved)
                .await;
            local
                .after_upload(&opened, &keys, volume, &name, SystemTime::now(), uploaded)
                .await;
            if let Err(error) = local.refresh_holds(&opened, &keys, &mut alone, false).await {
                tracing::warn!(error = %ployz_core::error_chain::inline(&error), "the backup holds' refresh failed");
            }
        });
        Ok(BackupNowDone::Started {
            upload: reserved.upload,
        })
    }

    pub(crate) async fn back_up_hourly(&self) -> Result<(), Error> {
        let mut absent = BACKING_UP.lock().await;
        let (opened, key) = match self.raise_held_bucket().await {
            Ok(held) => held,
            Err(Error::Backup(BackupError::NoBucket | BackupError::NoSealingKey)) => {
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        let keys = key.backup_keys();
        let volumes = self.written_volumes().await?;
        let listed = if self.sweep_turn(SystemTime::now()) {
            opened.bucket.volumes().await.map_err(BackupError::Bucket)?
        } else {
            Vec::new()
        };
        for volume in listed {
            if volumes.iter().any(|(origin, _)| *origin == volume) {
                continue;
            }
            if let Err(error) = self.tidy(&opened, &keys, volume, SystemTime::now()).await {
                tracing::warn!(%volume, error = %ployz_core::error_chain::inline(&error), "a Volume's backup failed");
            }
        }
        failed().retain(|kept| volumes.iter().any(|(origin, _)| *origin == kept.volume));
        for (volume, name) in &volumes {
            let now = SystemTime::now();
            let uploaded = self
                .upload(&opened, &keys, *volume, name)
                .run(&schedule(), now)
                .await;
            self.after_upload(&opened, &keys, *volume, name, now, uploaded)
                .await;
        }
        self.refresh_holds(&opened, &keys, &mut absent, true).await
    }

    /// Whether this hour is this Machine's turn to tidy the bucket's Volumes it doesn't
    /// hold. Members take turns in ID order over at most [`SWEEP_CYCLE_HOURS`] hours, so a
    /// Cluster lists the bucket a few times an hour rather than once per Member, and every
    /// Machine still sweeps at least once a cycle however many rows outlive their Machines.
    /// Views that disagree cost at most a skipped or doubled turn. Without a Machines view,
    /// every hour is its turn.
    fn sweep_turn(&self, now: SystemTime) -> bool {
        let Some(viewed) = self
            .machines
            .as_ref()
            .and_then(crate::corrosion::MachineView::current)
        else {
            return true;
        };
        let mut ids: Vec<_> = viewed
            .observations
            .iter()
            .map(|machine| machine.id)
            .collect();
        ids.sort_unstable();
        let own = self.record().id();
        let Some(turn) = ids.iter().position(|id| *id == own) else {
            return true;
        };
        let hour = now
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
            / 3600;
        let cycle = ids.len().min(SWEEP_CYCLE_HOURS) as u64;
        hour % cycle == turn as u64 % cycle
    }

    async fn after_upload(
        &self,
        opened: &Opened,
        keys: &BackupKeys,
        volume: VolumeOrigin,
        name: &DockerVolumeName,
        now: SystemTime,
        uploaded: Result<Uploaded, UploadError>,
    ) {
        if let Some(tried) = tried(&uploaded) {
            note(&mut failed(), volume, name, now, tried);
        }
        match uploaded {
            Ok(uploaded) => tracing::info!(%volume, ?uploaded, "a Volume's backup ran"),
            Err(error) => {
                tracing::warn!(%volume, error = %ployz_core::error_chain::inline(&error), "a Volume's backup failed");
            }
        }
        if let Err(error) = self.tidy(opened, keys, volume, now).await {
            tracing::warn!(%volume, error = %ployz_core::error_chain::inline(&error), "a Volume's backup prune failed");
        }
    }

    async fn refresh_holds(
        &self,
        opened: &Opened,
        keys: &BackupKeys,
        absent: &mut Absent,
        hourly: bool,
    ) -> Result<(), Error> {
        if self.docker().is_err() {
            return Ok(());
        }
        let volumes = self.written_volumes().await?;
        let data_dir = self.owner.data_dir();
        if hourly {
            let mut gone = Vec::new();
            for volume in kept_volumes(data_dir).map_err(BackupError::from)? {
                if volumes.iter().any(|(origin, _)| *origin == volume) {
                    continue;
                }
                if absent.volumes.contains(&volume) {
                    retire(data_dir, volume).map_err(BackupError::from)?;
                } else {
                    gone.push(volume);
                }
            }
            absent.volumes = gone;
        }
        let mut writing = Vec::new();
        for (volume, name) in &volumes {
            let backups = VolumeBackups {
                bucket: &opened.bucket,
                keys,
                volume: *volume,
            };
            let keep = match backups.uploads_to_hold().await {
                Ok(mut uploads) => {
                    if let Some(resumed) = kept(data_dir, *volume).map_err(BackupError::from)? {
                        uploads.push(resumed.upload);
                        uploads.extend(resumed.base.map(|base| base.upload));
                    }
                    BackupKeep::Listed(uploads)
                }
                Err(error) => {
                    tracing::warn!(%volume, %error, "kept a Volume's backup holds as they are");
                    BackupKeep::Unread
                }
            };
            writing.push(BackupKept {
                name: name.clone(),
                keep,
            });
        }
        let absent_before = if hourly {
            absent.datasets.clone()
        } else {
            Vec::new()
        };
        let released: BackupReleased = self
            .plugin
            .call(
                BACKUP_KEEP_ROUTE,
                &BackupKeepRequest {
                    writing,
                    absent_before,
                },
            )
            .await
            .map_err(|error| BackupError::Upload(error.into()))?;
        if hourly {
            absent.datasets = released.absent;
        }
        Ok(())
    }

    async fn written_volumes(&self) -> Result<Vec<(VolumeOrigin, DockerVolumeName)>, Error> {
        let Ok(containers) = self.docker() else {
            return Ok(Vec::new());
        };
        let lifecycle = containers.lifecycle();
        let held: Vec<VolumeOrigin> = lifecycle
            .batons()
            .await?
            .iter()
            .filter_map(|kept| kept.record.held())
            .flat_map(|held| held.volumes.iter().map(|mount| mount.volume))
            .collect();
        let mut writing: Vec<(VolumeOrigin, DockerVolumeName)> = Vec::new();
        for volume in lifecycle
            .every_governed()
            .await?
            .into_iter()
            .flat_map(|governed| governed.volumes)
        {
            if held.contains(&volume.0) && !writing.contains(&volume) {
                writing.push(volume);
            }
        }
        for volume in lifecycle.written_from_before_births().await? {
            if writing.iter().all(|(_, name)| *name != volume.1) {
                writing.push(volume);
            }
        }
        Ok(writing)
    }

    fn upload<'a>(
        &'a self,
        opened: &'a Opened,
        keys: &'a BackupKeys,
        volume: VolumeOrigin,
        name: &'a DockerVolumeName,
    ) -> Upload<'a> {
        Upload {
            backups: VolumeBackups {
                bucket: &opened.bucket,
                keys,
                volume,
            },
            plugin: &self.plugin,
            zfs: Path::new("zfs"),
            data_dir: self.owner.data_dir(),
            name,
            record: opened.held.digest,
        }
    }

    async fn tidy(
        &self,
        opened: &Opened,
        keys: &BackupKeys,
        volume: VolumeOrigin,
        now: SystemTime,
    ) -> Result<(), BackupError> {
        let backups = VolumeBackups {
            bucket: &opened.bucket,
            keys,
            volume,
        };
        backups.prune(&schedule(), now).await?;
        backups.sweep().await?;
        Ok(())
    }
}

#[cfg(test)]
#[path = "backup_tests.rs"]
mod tests;
