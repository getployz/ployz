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

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct BackupNowDone {}
