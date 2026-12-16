use std::io;

use ployz_core::{
    BackupBucketSet, BackupNowDone, BackupNowRequest, BucketBackups, BucketKeyCopyRead,
    BucketRecordRead, KeepKeyCopyRequest, KeyCopyKept, ListBucketBackupsRequest, PlatformPurpose,
    ReadBucketKeyCopyRequest, ReadBucketRecordRequest, SetBackupBucketRequest,
    authority::{AuthorityRefusal, BucketApproval, BucketRecord, bucket},
    backup::{BucketCredentials, BucketKeyCopy},
};

use super::{Error, LocalMachine};
use crate::backup_catalog::CatalogError;
use crate::backup_upload::UploadError;
use crate::bucket::{Bucket, BucketError, key_copy_key, record_key};
use crate::sealing_key::SealingKey;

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

async fn read_key_copy(bucket: &Bucket) -> Result<Option<BucketKeyCopy>, BackupError> {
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

impl LocalMachine {
    pub async fn set_backup_bucket(
        &self,
        _: SetBackupBucketRequest,
    ) -> Result<BackupBucketSet, Error> {
        Err(Error::Unavailable("Backup bucket approval is unavailable."))
    }

    pub async fn keep_key_copy(&self, _: KeepKeyCopyRequest) -> Result<KeyCopyKept, Error> {
        Err(Error::Unavailable(
            "Storing a Sealing Key copy in a backup bucket is unavailable.",
        ))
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
        let key = self
            .held_sealing_key(self.record().phase())
            .ok_or(BackupError::NoSealingKey)?;
        let bucket = Bucket::reach(&bucket).map_err(BackupError::from)?;
        Ok(BucketRecordRead {
            approval: stored_record(&bucket, &key).await?,
        })
    }

    pub async fn list_bucket_backups(
        &self,
        _: ListBucketBackupsRequest,
    ) -> Result<BucketBackups, Error> {
        Err(Error::Unavailable(
            "Listing backups requires an approved backup bucket.",
        ))
    }

    pub async fn backup_now(&self, _: BackupNowRequest) -> Result<BackupNowDone, Error> {
        Err(Error::Unavailable(
            "Taking a backup requires an approved backup bucket.",
        ))
    }
}

#[cfg(test)]
#[path = "backup_tests.rs"]
mod tests;
