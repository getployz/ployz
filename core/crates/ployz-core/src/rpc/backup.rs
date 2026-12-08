use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::VolumeOrigin;
use crate::authority::{BucketApproval, RecordDigest};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct SetBackupBucketRequest {
    pub approval: BucketApproval,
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
