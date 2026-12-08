use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::authority::{BucketApproval, RecordDigest};
use crate::backup::{BucketCredentials, ManifestDigest, Tier};
use crate::{SealingKeyBackup, SealingPublicKey, VolumeOrigin};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct SetBackupBucketRequest {
    pub approval: BucketApproval,
    /// The bucket's copy of the Sealing Key under the Recovery code; the bucket is refused
    /// without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub key_copy: Option<KeyCopy>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "from", rename_all = "snake_case", deny_unknown_fields)]
pub enum KeyCopy {
    /// Written to the bucket as sent.
    Wrapped { backup: SealingKeyBackup },
    /// Already in the bucket, as after `ployz recover --bucket`.
    InBucket,
}

/// A bucket reached with credentials the caller holds, not a signed record.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct BucketAccess {
    #[ts(type = "string")]
    pub endpoint: url::Url,
    pub bucket: String,
    pub region: String,
    #[ts(type = "{ access_key_id: string, secret_access_key: string }")]
    pub credentials: BucketCredentials,
}

/// Rewrite the bucket's copy of the Sealing Key after the Recovery code changed.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct KeepKeyCopyRequest {
    pub backup: SealingKeyBackup,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum KeyCopyKept {
    Written,
    /// The Cluster has no backup bucket, so there was nothing to rewrite.
    NoBucket,
}

/// Read the bucket's copy of the Sealing Key, so a new Cluster can be founded awaiting it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct ReadBucketKeyCopyRequest {
    pub bucket: BucketAccess,
}

/// The bucket's copy of the Sealing Key under the Recovery code. Holds no secret.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct BucketKeyCopyRead {
    pub public_key: SealingPublicKey,
    pub backup: SealingKeyBackup,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct ReadBucketRecordRequest {
    pub bucket: BucketAccess,
}

/// The bucket record a Cluster stored in its bucket, checked to open with this Server's
/// Sealing Key.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct BucketRecordRead {
    pub approval: BucketApproval,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct ListBucketBackupsRequest {}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct BucketBackups {
    pub record: RecordDigest,
    pub volumes: Vec<BucketVolume>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct BucketVolume {
    pub volume: VolumeOrigin,
    pub backups: Vec<ListedBackup>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct ListedBackup {
    #[ts(type = "number")]
    pub upload: u64,
    #[ts(type = "'hourly' | 'daily' | 'weekly' | 'monthly'")]
    pub tier: Tier,
    #[ts(type = "number")]
    pub snapped: u64,
    #[ts(type = "number")]
    pub guid: u64,
    #[ts(type = "string")]
    pub manifest: ManifestDigest,
    #[ts(type = "number")]
    pub bound: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct BackupBucketSet {
    #[ts(type = "number")]
    pub generation: u64,
    pub digest: RecordDigest,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct BackupNowRequest {
    pub volume: VolumeOrigin,
}

/// Back up now answers before the upload ends; its result lands in the Volume's catalog.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum BackupNowDone {
    Started {
        #[ts(type = "number")]
        upload: u64,
    },
    AlreadyRunning,
    /// Nothing was written since the backup snapped at this Unix time.
    UpToDate {
        #[ts(type = "number")]
        snapped: u64,
    },
}
