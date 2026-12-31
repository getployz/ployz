use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::Path,
    time::{Duration, SystemTime},
};

use futures_util::{StreamExt as _, stream};
use ployz_core::{
    BackedUp, BackupBucket, BackupBucketSet, BackupNowDone, BackupNowRequest, BackupsChanged,
    BucketBackups, BucketContents, BucketKeyCopyRead, BucketRecordRead, BucketVolume,
    ChangeBackupsRequest, ClusterBackups, DockerVolumeName, FailedBackup, KeepKeyCopyRequest,
    KeyCopy, KeyCopyKept, ListBucketBackupsRequest, ListedBackup, ListedBucket, PlatformPurpose,
    ReadBucketKeyCopyRequest, ReadBucketRecordRequest, SealingPublicKey, ServiceMode,
    SetBackupBucketRequest, VolumeOrigin,
    authority::{
        AuthorityRefusal, BackupEdit, BucketApproval, BucketFacts, BucketPlace, BucketRecord,
        InstalledBucket, NamedOrigin, ReadChange, RecordDigest, backups, bucket,
    },
    backup::{BackupKeys, BucketCredentials, BucketKeyCopy, KeyCopyLine},
};
use ployz_decide::backup::{self as decide, Accept, Record, Schedule};
use serde::{Deserialize, Serialize};

use super::{Error, LocalMachine};
use crate::backup_catalog::{CatalogError, Published, Reservation, VolumeBackups, When};
use crate::backup_restore::opened_manifest;
use crate::backup_upload::{Upload, UploadError, Uploaded, kept, kept_volumes, retire};
use crate::bucket::{Bucket, BucketError, key_copy_key, record_key};
use crate::filesystem::atomic_write;
use crate::machine::waypost::setting::fits_backups;
use crate::sealing_key::SealingKey;
use crate::volume_copy::{
    BACKUP_KEEP_ROUTE, BackupKeep, BackupKeepRequest, BackupKept, BackupReleased,
};

const HELD_FILE: &str = "backups.json";
const LISTING_TIMEOUT: Duration = Duration::from_secs(7);
/// The catalogs or manifests one listing reads from the bucket at once.
const READS_AT_ONCE: usize = 8;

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
    bucket: &BucketPlace,
    now: SystemTime,
    tried: Result<(), String>,
) {
    failed.retain(|kept| kept.volume != volume);
    if let Err(reason) = tried {
        failed.push(FailedBackup {
            volume,
            bucket: bucket.clone(),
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
            check_jitter: fixed.check_jitter / scale,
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
    #[error("This Server changes backups only with your approval: {0}")]
    ChangeRefused(AuthorityRefusal),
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
    #[error("This Volume has no backup. Add one: ployz backup add VOLUME")]
    NoBackup,
    #[error("This Cluster has no bucket {0}. Add it first.")]
    UnknownBucket(String),
    #[error("{} still backs up {}. Remove those backups first: ployz backup rm VOLUME", .bucket, .volumes.join(", "))]
    BucketInUse {
        bucket: String,
        volumes: Vec<String>,
    },
    #[error("A newer change to these backups is already in place. Look again, then repeat yours.")]
    ChangeOlder,
    #[error("That's too many Volumes for one approval. Change them in smaller groups.")]
    TooManyVolumes,
    #[error("No other bucket of this Cluster holds a readable copy of the Sealing Key.")]
    NoOtherKeyCopy,
    #[error("The copy of the Sealing Key in {bucket} wasn't rewritten: {why}")]
    KeyCopyMissed { bucket: String, why: String },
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
    #[error(
        "The bucket holds no copy of this Cluster's Sealing Key under a Recovery code. Ployz 0.5 doesn't read a copy an earlier Ployz wrote."
    )]
    NoKeyCopyInBucket,
    #[error(
        "The bucket holds no backup bucket record that opens with this Cluster's Sealing Key. Recover the key first: ployz recover --bucket"
    )]
    NotThisCluster,
    #[error("Bucket credentials are taken only over a direct connection to this Server.")]
    CloudRouted,
    #[error(
        "The bucket holds another Cluster's backups or data this Cluster can't open, so nothing was written. Choose an empty bucket."
    )]
    OtherCluster,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct HeldBucket {
    place: BucketPlace,
    approval: BucketApproval,
    generation: u64,
    digest: RecordDigest,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TakenWhileTrusted {
    buckets: Vec<HeldBucket>,
    changes: BTreeSet<RecordDigest>,
}

impl TakenWhileTrusted {
    fn bucket(&self, place: &BucketPlace) -> Option<&HeldBucket> {
        self.buckets.iter().find(|held| held.place == *place)
    }

    fn keep(&mut self, bucket: HeldBucket) {
        self.buckets.retain(|held| held.place != bucket.place);
        self.buckets.push(bucket);
    }
}

#[derive(Debug, Default)]
struct Choices {
    volumes: BTreeMap<VolumeOrigin, (NamedOrigin, BucketPlace)>,
    named: Vec<NamedOrigin>,
    removed: BTreeMap<BucketPlace, u64>,
    generation: u64,
}

impl Choices {
    fn read(changes: &[(ReadChange, bool)]) -> Self {
        let mut volumes = BTreeMap::<VolumeOrigin, Vec<_>>::new();
        let mut removed = BTreeMap::new();
        let mut generation = 0;
        for (ReadChange { change, digest }, counts) in changes {
            generation = generation.max(change.generation);
            let record = Record {
                generation: change.generation,
                digest: *digest,
            };
            match &change.edit {
                BackupEdit::Volumes {
                    volumes: named,
                    bucket,
                } => {
                    for named in named {
                        let chosen = counts.then_some((named, bucket.as_ref()));
                        (volumes.entry(named.volume).or_default()).push((record, chosen));
                    }
                }
                BackupEdit::RemoveBucket(place) => {
                    let highest = removed.entry(place.clone()).or_insert(0);
                    *highest = change.generation.max(*highest);
                }
            }
        }
        let standing: Vec<_> = (volumes.into_iter())
            .filter_map(|(volume, changes)| Some((volume, decide::stands(changes).flatten()?)))
            .collect();
        Self {
            named: standing
                .iter()
                .map(|(_, (named, _))| (*named).clone())
                .collect(),
            volumes: (standing.into_iter())
                .filter_map(|(volume, (named, place))| {
                    Some((volume, (named.clone(), place?.clone())))
                })
                .collect(),
            removed,
            generation,
        }
    }

    fn uses(&self, place: &BucketPlace) -> bool {
        self.volumes.values().any(|(_, at)| at == place)
    }

    fn removed_at_or_after(&self, place: &BucketPlace, generation: u64) -> Option<u64> {
        let removed = self.removed.get(place).copied();
        removed.filter(|removed| generation <= *removed && !self.uses(place))
    }

    fn still_wanted(&self, offered: &HeldBucket) -> Result<(), BackupError> {
        match self.removed_at_or_after(&offered.place, offered.generation) {
            Some(held) => Err(BackupError::Older {
                held,
                offered: offered.generation,
            }),
            None => Ok(()),
        }
    }
}

pub(super) struct Buckets {
    pub(super) key: SealingKey,
    opened: Vec<(BucketPlace, Result<Opened, Error>)>,
    choices: Choices,
}

impl Buckets {
    pub(super) fn recorded(&self, digest: RecordDigest) -> Option<&Opened> {
        self.usable().find(|opened| opened.digest() == digest)
    }

    fn usable(&self) -> impl Iterator<Item = &Opened> {
        self.opened
            .iter()
            .filter_map(|(_, opened)| opened.as_ref().ok())
    }

    fn at(&self, place: &BucketPlace) -> Option<&Result<Opened, Error>> {
        (self.opened.iter())
            .find(|(at, _)| at == place)
            .map(|(_, opened)| opened)
    }

    fn of(&self, volume: &VolumeOrigin) -> Option<&BucketPlace> {
        let (_, place) = self.choices.volumes.get(volume)?;
        self.at(place).map(|_| place)
    }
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
                place: record.place(),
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

/// Store `approval` and its key copy in a bucket that is empty or already this Cluster's.
/// A record or key copy this Cluster can't open is left as it is, and a write that lost a race
/// is refused rather than repeated.
async fn store_in_bucket(
    bucket: &Bucket,
    key: &SealingKey,
    approval: &BucketApproval,
    key_copy: &KeyCopy,
) -> Result<(), BackupError> {
    let held = bucket.read(&record_key()).await?;
    let same = match &held {
        Some(held) => {
            open_stored(&held.bytes, key).map_err(|_| BackupError::OtherCluster)? == *approval
        }
        None => false,
    };
    keep_key_copy_in(bucket, key.public_key(), key_copy).await?;
    if same {
        return Ok(());
    }
    let stored = key
        .backup_keys()
        .seal_record(&serde_json::to_vec(approval).map_err(invalid_data)?);
    match held {
        Some(held) => bucket.replace(&record_key(), stored, &held.etag).await?,
        None => bucket.create(&record_key(), stored).await?,
    };
    Ok(())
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
        KeyCopy::OtherBucket => Err(BackupError::NoOtherKeyCopy),
    }
}

async fn replace_key_copy(
    bucket: &Bucket,
    public_key: SealingPublicKey,
    backup: ployz_core::SealingKeyBackup,
    generation: Option<u64>,
) -> Result<(), BackupError> {
    let held = bucket.read(&key_copy_key()).await?;
    let current = match &held {
        Some(held) => match serde_json::from_slice::<BucketKeyCopy>(&held.bytes) {
            Ok(current) if current.public_key == public_key => Some(current),
            _ => return Err(BackupError::OtherCluster),
        },
        None => None,
    };
    if let Some(current) = &current {
        if current.backup == backup {
            return Ok(());
        }
        if generation.is_some_and(|generation| generation <= current.generation) {
            return Err(BackupError::KeyCopyNewer);
        }
    }
    let copy = BucketKeyCopy {
        line: KeyCopyLine::V1,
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
    open_stored(&got.bytes, key)
}

fn open_stored(bytes: &[u8], key: &SealingKey) -> Result<BucketApproval, BackupError> {
    let record = key
        .backup_keys()
        .open_record(bytes)
        .map_err(|_| BackupError::NotThisCluster)?;
    let approval: BucketApproval =
        serde_json::from_slice(record).map_err(|_| BackupError::NotThisCluster)?;
    let installed =
        bucket::installed(&approval, key.public_key()).map_err(|_| BackupError::NotThisCluster)?;
    open_credentials(&installed.record, key).map_err(|_| BackupError::NotThisCluster)?;
    Ok(approval)
}

/// Every Volume in `bucket` whose catalog opens, in the bucket's order, with each listed
/// backup whose manifest opens, newest first. Each read carries the place its answer goes,
/// so the order the bucket answers in changes nothing.
async fn listed_volumes(
    bucket: &Bucket,
    keys: &BackupKeys,
) -> Result<Vec<BucketVolume>, BucketError> {
    let volumes = bucket.volumes().await?;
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
    while let Some((place, volume, listed)) = catalogs.next().await {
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
    while let Some((place, nth, upload, listed)) = manifests.next().await {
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

fn read_held(data_dir: &Path) -> Result<TakenWhileTrusted, BackupError> {
    match std::fs::read(data_dir.join(HELD_FILE)) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|error| BackupError::File(io::Error::new(io::ErrorKind::InvalidData, error))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(TakenWhileTrusted::default()),
        Err(error) => Err(BackupError::File(error)),
    }
}

fn keep_held(data_dir: &Path, held: &TakenWhileTrusted) -> Result<(), BackupError> {
    let bytes = serde_json::to_vec(held)
        .map_err(|error| BackupError::File(io::Error::new(io::ErrorKind::InvalidData, error)))?;
    atomic_write(&data_dir.join(HELD_FILE), &bytes, 0o600).map_err(BackupError::File)
}

fn said(place: &BucketPlace) -> String {
    format!(
        "{}/{}",
        place.endpoint.as_str().trim_end_matches('/'),
        place.bucket
    )
}

struct Backed {
    volume: VolumeOrigin,
    name: DockerVolumeName,
    place: BucketPlace,
}

fn replaced<'a>(
    offered: &'a ReadChange,
    held: &'a [(ReadChange, bool)],
) -> impl Iterator<Item = u64> + 'a {
    let touches = |edit: &BackupEdit| match (&offered.change.edit, edit) {
        (BackupEdit::Volumes { volumes, .. }, BackupEdit::Volumes { volumes: held, .. }) => {
            (volumes.iter()).any(|named| held.iter().any(|held| held.volume == named.volume))
        }
        (BackupEdit::RemoveBucket(place), BackupEdit::RemoveBucket(held)) => place == held,
        (BackupEdit::Volumes { .. }, BackupEdit::RemoveBucket(_))
        | (BackupEdit::RemoveBucket(_), BackupEdit::Volumes { .. }) => false,
    };
    held.iter()
        .filter(move |(held, _)| touches(&held.change.edit))
        .map(|(held, _)| held.change.generation)
}

impl Opened {
    async fn contents(
        &self,
        key: &SealingKey,
        keys: &BackupKeys,
    ) -> Result<BucketBackups, BackupError> {
        let volumes = listed_volumes(&self.bucket, keys).await?;
        let record = bucket::installed(&self.held.approval, key.public_key())
            .map_err(|_| BackupError::NotThisCluster)?
            .record;
        Ok(BucketBackups {
            record: self.digest(),
            bucket: BackupBucket {
                endpoint: record.endpoint,
                bucket: record.bucket,
                region: record.region,
                generation: record.generation,
            },
            volumes,
        })
    }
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
        let place = bucket::place(&approval);
        let at = place.as_ref().and_then(|place| held.bucket(place));
        let (_, opened) = take_offer(&approval, &facts, &key, at)?;
        Choices::read(&self.record().backup_changes(&held.changes)).still_wanted(&opened.held)?;
        let key_copy = match key_copy {
            KeyCopy::OtherBucket => self.other_key_copy(&opened.held.place).await?,
            KeyCopy::Wrapped { .. } | KeyCopy::InBucket => key_copy,
        };
        store_in_bucket(&opened.bucket, &key, &approval, &key_copy).await?;
        self.finish_mutation(move |local| async move {
            let record = local.record();
            let key = local.sealing_for_backups()?;
            let trusted = record.trusted_keys();
            let facts = BucketFacts {
                cluster: Some(key.public_key()),
                trusted: &trusted,
            };
            let data_dir = local.owner.data_dir();
            let mut held = read_held(data_dir)?;
            let at = place.as_ref().and_then(|place| held.bucket(place));
            let (accept, opened) = take_offer(&approval, &facts, &key, at)?;
            let choices = Choices::read(&record.backup_changes(&held.changes));
            choices.still_wanted(&opened.held)?;
            if accept == Accept::Take {
                held.keep(opened.held.clone());
                keep_held(data_dir, &held)?;
            }
            let HeldBucket {
                place: _,
                approval,
                generation,
                digest,
            } = opened.held;
            local.publish_bucket(approval).await?;
            tracing::info!(generation, %digest, "took the backup bucket record");
            Ok(BackupBucketSet { generation, digest })
        })
        .await
    }

    async fn other_key_copy(&self, place: &BucketPlace) -> Result<KeyCopy, Error> {
        let buckets = self.raise_held_buckets().await?;
        let mut newest: Option<BucketKeyCopy> = None;
        for other in buckets.usable().filter(|other| other.held.place != *place) {
            match read_key_copy(&other.bucket).await {
                Ok(Some(copy))
                    if copy.public_key == buckets.key.public_key()
                        && newest
                            .as_ref()
                            .is_none_or(|newest| newest.generation < copy.generation) =>
                {
                    newest = Some(copy);
                }
                Ok(_) => {}
                Err(error) => {
                    tracing::warn!(%error, "passed over a bucket's copy of the Sealing Key");
                }
            }
        }
        let copy = newest.ok_or(BackupError::NoOtherKeyCopy)?;
        Ok(KeyCopy::Wrapped {
            backup: copy.backup,
            generation: Some(copy.generation),
        })
    }

    pub async fn change_backups(
        &self,
        ChangeBackupsRequest { approval }: ChangeBackupsRequest,
    ) -> Result<BackupsChanged, Error> {
        self.finish_mutation(move |local| async move {
            let key = local.sealing_for_backups()?;
            let trusted = local.record().trusted_keys();
            let facts = BucketFacts {
                cluster: Some(key.public_key()),
                trusted: &trusted,
            };
            let offered = backups::verify(&approval, &facts).map_err(BackupError::ChangeRefused)?;
            if !fits_backups(&approval) {
                return Err(BackupError::TooManyVolumes.into());
            }
            let generation = offered.change.generation;
            let buckets = local.raise(key)?;
            let held = read_held(local.owner.data_dir())?;
            let changes = local.record().backup_changes(&held.changes);
            if changes
                .iter()
                .any(|(change, _)| change.digest == offered.digest)
            {
                return Ok(BackupsChanged { generation });
            }
            if replaced(&offered, &changes).any(|held| held >= generation) {
                return Err(BackupError::ChangeOlder.into());
            }
            match &offered.change.edit {
                BackupEdit::Volumes {
                    bucket: Some(place),
                    ..
                } if buckets.at(place).is_none() => {
                    return Err(BackupError::UnknownBucket(said(place)).into());
                }
                BackupEdit::Volumes { .. } => {}
                BackupEdit::RemoveBucket(place) => {
                    let volumes: Vec<String> = (buckets.choices.volumes.values())
                        .filter(|(_, at)| at == place)
                        .map(|(named, _)| format!("{} in {}", named.name, named.namespace))
                        .collect();
                    if !volumes.is_empty() {
                        let bucket = said(place);
                        return Err(BackupError::BucketInUse { bucket, volumes }.into());
                    }
                    let standing = local.record().highest_signed_bucket_generation(place);
                    if standing.is_some_and(|standing| standing > generation) {
                        return Err(BackupError::ChangeOlder.into());
                    }
                }
            }
            local.publish_backups(approval).await?;
            local.raise(buckets.key)?;
            tracing::info!(generation, digest = %offered.digest, "took a change to the backups");
            Ok(BackupsChanged { generation })
        })
        .await
    }

    pub async fn keep_key_copy(
        &self,
        KeepKeyCopyRequest { backup, generation }: KeepKeyCopyRequest,
    ) -> Result<KeyCopyKept, Error> {
        let buckets = self.raise_held_buckets().await?;
        if buckets.opened.is_empty() {
            return Ok(KeyCopyKept::NoBucket);
        }
        let mut missed = None;
        let mut wrote = false;
        for (place, opened) in &buckets.opened {
            let written = match opened {
                Ok(opened) => replace_key_copy(
                    &opened.bucket,
                    buckets.key.public_key(),
                    backup.clone(),
                    Some(generation),
                )
                .await
                .map_err(|error| error.to_string()),
                Err(error) => Err(error.to_string()),
            };
            match written {
                Ok(()) => wrote = true,
                Err(why) => {
                    missed.get_or_insert(BackupError::KeyCopyMissed {
                        bucket: said(place),
                        why,
                    });
                }
            }
        }
        match missed {
            Some(missed) if wrote => {
                return Ok(KeyCopyKept::Partly {
                    first_failure: missed.to_string(),
                });
            }
            Some(missed) => return Err(missed.into()),
            None => {}
        }
        tracing::info!("rewrote the buckets' copies of the Sealing Key");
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
        ListBucketBackupsRequest { without_backups }: ListBucketBackupsRequest,
    ) -> Result<ClusterBackups, Error> {
        let buckets = self.raise_held_buckets().await?;
        let keys = buckets.key.backup_keys();
        let listed = buckets.opened.iter().map(async |(place, opened)| {
            let contents = match opened {
                Err(error) => BucketContents::Unread {
                    why: error.to_string(),
                },
                Ok(_) if without_backups => BucketContents::NotAsked,
                Ok(opened) => {
                    match tokio::time::timeout(
                        LISTING_TIMEOUT,
                        opened.contents(&buckets.key, &keys),
                    )
                    .await
                    {
                        Ok(Ok(backups)) => BucketContents::Read(backups),
                        Ok(Err(error)) => BucketContents::Unread {
                            why: error.to_string(),
                        },
                        Err(_) => BucketContents::Unread {
                            why: BucketError::Unanswered.to_string(),
                        },
                    }
                }
            };
            ListedBucket {
                place: place.clone(),
                contents,
            }
        });
        let record = self.record();
        let generation = (buckets.opened.iter())
            .filter_map(|(place, _)| record.highest_signed_bucket_generation(place))
            .fold(buckets.choices.generation, u64::max);
        Ok(ClusterBackups {
            buckets: futures_util::future::join_all(listed).await,
            backed_up: (buckets.choices.volumes.iter())
                .filter(|(volume, _)| buckets.of(volume).is_some())
                .map(|(_, (of, bucket))| BackedUp {
                    of: of.clone(),
                    bucket: bucket.clone(),
                })
                .collect(),
            named: buckets.choices.named.clone(),
            generation,
            failed: (failed().iter())
                .filter(|kept| buckets.of(&kept.volume) == Some(&kept.bucket))
                .cloned()
                .collect(),
        })
    }

    pub(super) async fn raise_held_buckets(&self) -> Result<Buckets, Error> {
        // A Machine with no Sealing Key has no bucket to open: answer before taking a turn,
        // so the hourly loop on a Machine in no Cluster touches no lock.
        self.sealing_for_backups()?;
        self.finish_mutation(move |local| async move {
            let key = local.sealing_for_backups()?;
            local.raise(key)
        })
        .await
    }

    fn raise(&self, key: SealingKey) -> Result<Buckets, Error> {
        let record = self.record();
        let data_dir = self.owner.data_dir();
        let before = read_held(data_dir)?;
        let changes = record.backup_changes(&before.changes);
        let choices = Choices::read(&changes);
        let mut held = TakenWhileTrusted {
            buckets: before.buckets.clone(),
            changes: (changes.iter())
                .filter(|(_, counts)| *counts)
                .map(|(change, _)| change.digest)
                .collect(),
        };
        let mut opened = Vec::new();
        for place in record.bucket_places() {
            let at = held.bucket(&place).cloned();
            let setting = record.bucket_approval(&place, at.as_ref().map(|held| held.digest));
            let taken = match setting {
                Ok(None) => continue,
                Ok(Some(approval)) => {
                    take_installed(&approval, &key, at.as_ref()).map_err(Error::from)
                }
                Err(conflict) => Err(conflict.into()),
            };
            let generation = match &taken {
                Ok((_, taken)) => Some(taken.held.generation),
                Err(_) => record.highest_signed_bucket_generation(&place),
            };
            if generation.is_some_and(|generation| {
                (choices.removed_at_or_after(&place, generation)).is_some()
            }) {
                continue;
            }
            if let Ok((Accept::Take, taken)) = &taken {
                held.keep(taken.held.clone());
            }
            opened.push((place, taken.map(|(_, taken)| taken)));
        }
        if held != before {
            keep_held(data_dir, &held)?;
        }
        Ok(Buckets {
            key,
            opened,
            choices,
        })
    }

    pub async fn backup_now(
        &self,
        BackupNowRequest { volume }: BackupNowRequest,
    ) -> Result<BackupNowDone, Error> {
        let Ok(mut alone) = BACKING_UP.try_lock() else {
            return Ok(BackupNowDone::AlreadyRunning);
        };
        let mut buckets = self.raise_held_buckets().await?;
        let place = buckets.of(&volume).ok_or(BackupError::NoBackup)?.clone();
        let keys = buckets.key.backup_keys();
        let name = self
            .writable_volumes()
            .await?
            .into_iter()
            .find_map(|(origin, name)| (origin == volume).then_some(name))
            .ok_or(BackupError::NotWritten)?;
        let at = (buckets.opened.iter())
            .position(|(at, _)| *at == place)
            .ok_or(BackupError::NoBackup)?;
        let now = SystemTime::now();
        let opened = buckets.opened.remove(at).1.inspect_err(|error| {
            let reason = ployz_core::error_chain::inline(error);
            note(&mut failed(), volume, &place, now, Err(reason));
        })?;
        let reservation = self
            .upload(&opened, &keys, volume, &name)
            .settle_and_reserve(&schedule(), now, When::Now)
            .await
            .inspect_err(|error| {
                let reason = ployz_core::error_chain::inline(error);
                note(&mut failed(), volume, &place, now, Err(reason));
            })
            .map_err(BackupError::from)?;
        let reserved = match reservation {
            Reservation::Reserved(reserved) => reserved,
            Reservation::Skipped { snapped } => {
                note(&mut failed(), volume, &place, now, Ok(()));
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
                .after_upload(
                    (&place, &opened),
                    &keys,
                    volume,
                    SystemTime::now(),
                    uploaded,
                )
                .await;
            buckets.opened.push((place, Ok(opened)));
            if let Err(error) = local.refresh_holds(&buckets, &mut alone, false).await {
                tracing::warn!(error = %ployz_core::error_chain::inline(&error), "the backup holds' refresh failed");
            }
        });
        Ok(BackupNowDone::Started {
            upload: reserved.upload,
        })
    }

    pub(crate) async fn back_up_hourly(&self) -> Result<(), Error> {
        let mut absent = BACKING_UP.lock().await;
        let buckets = match self.raise_held_buckets().await {
            Ok(buckets) => buckets,
            Err(Error::Backup(BackupError::NoSealingKey)) => return Ok(()),
            Err(error) => return Err(error),
        };
        if buckets.opened.is_empty() && buckets.choices.generation == 0 {
            return Ok(());
        }
        let keys = buckets.key.backup_keys();
        let volumes = self.backed_up_here(&buckets).await?;
        let sweeps = self.sweep_turn(SystemTime::now());
        for (place, opened) in &buckets.opened {
            let bucket = said(place);
            let opened = match opened {
                Ok(opened) => opened,
                Err(error) => {
                    tracing::warn!(%bucket, error = %ployz_core::error_chain::inline(error), "a backup bucket can't be used");
                    continue;
                }
            };
            if sweeps {
                let here: Vec<VolumeOrigin> = (volumes.iter())
                    .filter(|backed| backed.place == *place)
                    .map(|backed| backed.volume)
                    .collect();
                self.delete_expired_of_volumes_not_backed_up_here(opened, &keys, &here)
                    .await;
            }
            match self.keep_holder_copies(&opened.bucket, &buckets.key).await {
                Ok(0) => {}
                Ok(written) => tracing::info!(
                    %bucket,
                    written,
                    "kept holders' copies of the Sealing Key in the bucket"
                ),
                Err(error) => {
                    tracing::warn!(%bucket, error = %ployz_core::error_chain::inline(&error), "the holders' copies of the Sealing Key weren't kept");
                }
            }
        }
        failed().retain(|kept| volumes.iter().any(|backed| backed.volume == kept.volume));
        for Backed {
            volume,
            name,
            place,
        } in &volumes
        {
            let now = SystemTime::now();
            let opened = match buckets.at(place) {
                Some(Ok(opened)) => opened,
                Some(Err(error)) => {
                    let reason = ployz_core::error_chain::inline(error);
                    note(&mut failed(), *volume, place, now, Err(reason));
                    continue;
                }
                None => continue,
            };
            let uploaded = self
                .upload(opened, &keys, *volume, name)
                .run(&schedule(), now)
                .await;
            self.after_upload((place, opened), &keys, *volume, now, uploaded)
                .await;
        }
        self.refresh_holds(&buckets, &mut absent, true).await
    }

    async fn delete_expired_of_volumes_not_backed_up_here(
        &self,
        opened: &Opened,
        keys: &BackupKeys,
        here: &[VolumeOrigin],
    ) {
        let listed = match opened.bucket.volumes().await {
            Ok(listed) => listed,
            Err(error) => {
                tracing::warn!(error = %ployz_core::error_chain::inline(&error), "a backup bucket's Volumes couldn't be listed");
                return;
            }
        };
        for volume in listed.into_iter().filter(|volume| !here.contains(volume)) {
            if let Err(error) = self.tidy(opened, keys, volume, SystemTime::now()).await {
                tracing::warn!(%volume, error = %ployz_core::error_chain::inline(&error), "a Volume's backup failed");
            }
        }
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
            .and_then(crate::owners::MachineView::current)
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
        (place, opened): (&BucketPlace, &Opened),
        keys: &BackupKeys,
        volume: VolumeOrigin,
        now: SystemTime,
        uploaded: Result<Uploaded, UploadError>,
    ) {
        if let Some(tried) = tried(&uploaded) {
            note(&mut failed(), volume, place, now, tried);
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
        buckets: &Buckets,
        absent: &mut Absent,
        hourly: bool,
    ) -> Result<(), Error> {
        if self.docker().is_err() {
            return Ok(());
        }
        let keys = buckets.key.backup_keys();
        let volumes = self.backed_up_here(buckets).await?;
        let data_dir = self.owner.data_dir();
        if hourly {
            let mut gone = Vec::new();
            for volume in kept_volumes(data_dir).map_err(BackupError::from)? {
                if volumes.iter().any(|backed| backed.volume == volume) {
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
        for Backed {
            volume,
            name,
            place,
        } in &volumes
        {
            let listed = match buckets.at(place) {
                Some(Ok(opened)) => VolumeBackups {
                    bucket: &opened.bucket,
                    keys: &keys,
                    volume: *volume,
                }
                .uploads_to_hold()
                .await
                .inspect_err(|error| {
                    tracing::warn!(%volume, %error, "kept a Volume's backup holds as they are");
                })
                .ok(),
                Some(Err(_)) | None => None,
            };
            let keep = match listed {
                Some(mut uploads) => {
                    if let Some(resumed) = kept(data_dir, *volume).map_err(BackupError::from)? {
                        uploads.push(resumed.upload);
                        uploads.extend(resumed.base.map(|base| base.upload));
                    }
                    BackupKeep::Listed(uploads)
                }
                None => BackupKeep::Unread,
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

    async fn backed_up_here(&self, buckets: &Buckets) -> Result<Vec<Backed>, Error> {
        Ok((self.writable_volumes().await?.into_iter())
            .filter_map(|(volume, name)| {
                let place = buckets.of(&volume)?.clone();
                Some(Backed {
                    volume,
                    name,
                    place,
                })
            })
            .collect())
    }

    async fn writable_volumes(&self) -> Result<Vec<(VolumeOrigin, DockerVolumeName)>, Error> {
        let Ok(containers) = self.docker() else {
            return Ok(Vec::new());
        };
        let machine_id = self.record().id();
        let mut writing: Vec<(VolumeOrigin, DockerVolumeName)> = Vec::new();
        for container in containers.lifecycle().list_managed(&machine_id).await? {
            if container.resolved_spec.mode == ServiceMode::Global {
                continue;
            }
            for volume in container
                .resolved_spec
                .volume_graph()
                .mounted_provisioned_volumes()
            {
                let Some(name) = volume.source.docker_volume_name() else {
                    continue;
                };
                let Ok(origin) = VolumeOrigin::expected(volume.source.birth(), name) else {
                    continue;
                };
                if writing.iter().any(|(seen, _)| *seen == origin) {
                    continue;
                }
                if matches!(
                    self.local_copy(name).await.ok().flatten(),
                    Some(ployz_core::VolumeCopy::Root {
                        readonly: false,
                        ..
                    })
                ) {
                    writing.push((origin, name.clone()));
                }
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
