use std::{io, path::Path, time::SystemTime};

use ployz_core::{
    BackupBucketSet, BackupNowDone, BackupNowRequest, PlatformPurpose, SetBackupBucketRequest,
    authority::{
        AuthorityRefusal, BucketApproval, BucketFacts, InstalledBucket, RecordDigest, bucket,
    },
    backup::BucketCredentials,
};
use ployz_decide::backup::{self as decide, Accept, Record, Schedule};
use serde::{Deserialize, Serialize};

use super::{Error, LocalMachine};
use crate::backup_catalog::{CatalogError, VolumeBackups};
use crate::bucket::{Bucket, BucketError};
use crate::filesystem::atomic_write;
use crate::sealing_key::SealingKey;

const HELD_FILE: &str = "backup-bucket.json";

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
    #[error("Could not keep this Server's backup bucket record.")]
    File(#[source] io::Error),
    #[error(transparent)]
    Bucket(#[from] BucketError),
    #[error(transparent)]
    Catalog(#[from] CatalogError),
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct HeldBucket {
    approval: BucketApproval,
    generation: u64,
    digest: RecordDigest,
}

impl HeldBucket {
    fn floor(&self) -> Record<RecordDigest> {
        Record {
            generation: self.generation,
            digest: self.digest,
        }
    }
}

struct Opened {
    held: HeldBucket,
    bucket: Bucket,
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
    if record.endpoint.scheme() != "https" {
        return Err(BackupError::Insecure(record.endpoint));
    }
    let opened = key
        .open_platform(PlatformPurpose::BackupBucket, &record.credentials)
        .ok_or(BackupError::Credentials)?;
    let credentials: BucketCredentials =
        serde_json::from_slice(&opened).map_err(|_| BackupError::Credentials)?;
    if credentials.access_key_id.is_empty() || credentials.secret_access_key.is_empty() {
        return Err(BackupError::Credentials);
    }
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
    fn sealing_for_backups(&self) -> Result<SealingKey, BackupError> {
        self.held_sealing_key(self.record().phase())
            .ok_or(BackupError::NoSealingKey)
    }

    pub(crate) async fn set_backup_bucket(
        &self,
        SetBackupBucketRequest { approval }: SetBackupBucketRequest,
    ) -> Result<BackupBucketSet, Error> {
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

    async fn raise_held_bucket(&self) -> Result<(Opened, SealingKey), Error> {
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
            let (_, opened) = take_installed(&held.approval, &key, Some(&held))?;
            Ok((opened, key))
        })
        .await
    }

    pub(crate) async fn backup_now(
        &self,
        BackupNowRequest { volume }: BackupNowRequest,
    ) -> Result<BackupNowDone, Error> {
        let (opened, key) = self.raise_held_bucket().await?;
        let keys = key.backup_keys();
        let backups = VolumeBackups {
            bucket: &opened.bucket,
            keys: &keys,
            volume,
        };
        backups
            .prune(&Schedule::FIXED, SystemTime::now())
            .await
            .map_err(BackupError::Catalog)?;
        backups.sweep().await.map_err(BackupError::Catalog)?;
        Ok(BackupNowDone {})
    }
}

#[cfg(test)]
#[path = "backup_tests.rs"]
mod tests;
