use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::authority::{BackupApproval, BucketApproval, BucketPlace, NamedOrigin, RecordDigest};
use crate::backup::{BucketCredentials, ManifestDigest, Tier};
use crate::{SealingKeyBackup, SealingPublicKey, VolumeOrigin};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct SetBackupBucketRequest {
    pub approval: BucketApproval,
    pub key_copy: KeyCopy,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "from", rename_all = "snake_case", deny_unknown_fields)]
pub enum KeyCopy {
    Wrapped {
        backup: SealingKeyBackup,
        generation: Option<u64>,
    },
    InBucket,
    /// The copy another of the Cluster's buckets holds, so one Recovery code opens both.
    OtherBucket,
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

/// Rewrite every bucket's copy of the Sealing Key after the Recovery code changed.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct KeepKeyCopyRequest {
    pub backup: SealingKeyBackup,
    #[ts(type = "number")]
    pub generation: u64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum KeyCopyKept {
    Written,
    Partly { first_failure: String },
    NoBucket,
}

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
pub struct ListBucketBackupsRequest {
    /// Answer which bucket backs each Volume up, without reading a bucket.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(optional, as = "Option<bool>")]
    pub without_backups: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct ClusterBackups {
    pub buckets: Vec<ListedBucket>,
    /// The Volumes with a backup, by the bucket a person chose.
    pub backed_up: Vec<BackedUp>,
    /// Each Volume whose last choice still counts, one to stop included, as the person who made it saw it.
    pub named: Vec<NamedOrigin>,
    /// The highest generation any bucket or change holds. The next one signed goes above it.
    #[ts(type = "number")]
    pub generation: u64,
    /// The Volumes the asked Server writes and couldn't back up on its last try.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<FailedBackup>>", optional)]
    pub failed: Vec<FailedBackup>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct FailedBackup {
    pub volume: VolumeOrigin,
    pub bucket: BucketPlace,
    #[ts(type = "number")]
    pub at: u64,
    pub reason: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct BackedUp {
    pub of: NamedOrigin,
    pub bucket: BucketPlace,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct ListedBucket {
    pub place: BucketPlace,
    pub contents: BucketContents,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum BucketContents {
    Read(BucketBackups),
    NotAsked,
    /// The bucket, or its record, can't be used now.
    Unread {
        why: String,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct ChangeBackupsRequest {
    pub approval: BackupApproval,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct BackupsChanged {
    #[ts(type = "number")]
    pub generation: u64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct BucketBackups {
    pub record: RecordDigest,
    pub bucket: BackupBucket,
    pub volumes: Vec<BucketVolume>,
    /// The Volumes with backups here that couldn't be read.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<UnreadVolume>>", optional)]
    pub unread: Vec<UnreadVolume>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct UnreadVolume {
    pub volume: VolumeOrigin,
    pub why: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct BackupBucket {
    #[ts(type = "string")]
    pub endpoint: url::Url,
    pub bucket: String,
    pub region: String,
    #[ts(type = "number")]
    pub generation: u64,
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
    pub guid: crate::SnapshotGuid,
    #[ts(type = "string")]
    pub manifest: ManifestDigest,
    #[ts(type = "number")]
    pub bound: u64,
    #[ts(type = "number")]
    pub kept_until: u64,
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
