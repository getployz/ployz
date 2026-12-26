//! The internal routes the daemon drives on the volume plugin.

use ployz_core::{
    DockerVolumeName, ManagementAddress, SlotId, Snapshot, SnapshotGuid, SnapshotName, VolumeOrigin,
};
use serde::{Deserialize, Serialize};

/// A Volume as Docker's Get and List read it from the plugin, and as
/// [`VOLUME_STATUSES_ROUTE`] answers it.
#[derive(Debug, Serialize, Deserialize)]
pub struct PluginVolume {
    #[serde(rename = "Name")]
    pub name: String,
    #[serde(rename = "Mountpoint")]
    pub mountpoint: String,
    #[serde(rename = "Status")]
    pub status: crate::VolumePluginStatus,
}

/// The plugin's words, after a Volume's name, for a root it refused because a Container
/// that mounts the name expects other data.
pub const HELD_FOR_OTHER_DATA: &str = "is mounted by a Container approved for other data";

/// The plugin's words for a root it held back because Docker did not list the Containers
/// that mount the name in time.
pub const DOCKER_NOT_ANSWERING: &str = "Docker is not answering on this Machine";

pub const STORAGE_INSPECT_ROUTE: &str = "Storage.Inspect";
pub const STORAGE_PREPARE_ROUTE: &str = "Storage.Prepare";
pub const STORAGE_DEMOTE_ROUTE: &str = "Storage.Demote";
pub const STORAGE_SEAL_ROUTE: &str = "Storage.Seal";
pub const VOLUME_INSPECT_ROUTE: &str = "Volume.Inspect";
pub const VOLUME_STATUSES_ROUTE: &str = "Volume.Statuses";
pub const VOLUME_SEED_ROUTE: &str = "Volume.Seed";
pub const VOLUME_SEED_COPY_ROUTE: &str = "Volume.SeedCopy";
pub const VOLUME_SIZE_SET_ROUTE: &str = "Volume.Size.Set";
pub const TRASH_LIST_ROUTE: &str = "Ployz.Trash.List";
pub const TRASH_RESTORE_ROUTE: &str = "Ployz.Trash.Restore";
pub const TRASH_RESTORE_INTO_ROUTE: &str = "Ployz.Trash.RestoreInto";
pub const TRASH_EMPTY_ROUTE: &str = "Ployz.Trash.Empty";
pub const TRASH_SIGN_ROUTE: &str = "Ployz.Trash.Sign";
pub const TRASH_SWEEP_ROUTE: &str = "Ployz.Trash.Sweep";
pub const PREVIEW_CLOSE_ROUTE: &str = "Ployz.Preview.Close";
pub const SNAPSHOT_TAKE_ROUTE: &str = "Ployz.Snapshot.Take";
pub const SNAPSHOT_LIST_ROUTE: &str = "Ployz.Snapshot.List";
pub const ADOPT_ROUTE: &str = "Ployz.Volume.Adopt";
pub const BIRTH_ROUTE: &str = "Ployz.Volume.Birth";
pub const SNAPSHOT_TICK_ROUTE: &str = "Ployz.Snapshot.Tick";
pub const SEND_POINT_ROUTE: &str = "Volume.SendPoint";
pub const BACKUP_SNAP_ROUTE: &str = "Ployz.Backup.Snap";
pub const BACKUP_SINCE_ROUTE: &str = "Ployz.Backup.Since";
pub const BACKUP_KEEP_ROUTE: &str = "Ployz.Backup.Keep";
pub const BACKUP_RECEIVE_ROUTE: &str = "Ployz.Backup.Receive";
pub const BACKUP_RECEIVE_HEADER: &str = "x-ployz-backup-receive";
pub const VOLUME_FENCE_ROUTE: &str = "Ployz.Volume.Fence";

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FenceRequest {
    pub name: DockerVolumeName,
    pub to: ployz_core::MachineId,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BackupReceiveRequest {
    pub into: DockerVolumeName,
    pub step: ployz_core::authority::StepDigest,
    pub guid: SnapshotGuid,
    pub base: Option<SnapshotGuid>,
    pub snapshot: SnapshotName,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SeedCopy {
    pub seed: ployz_core::SeedVolumeRequest,
    pub copy: CopyBinding,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct CopyBinding {
    pub birth: VolumeOrigin,
    pub source: VolumeOrigin,
    pub taken_at: ployz_core::authority::Timestamp,
    pub step: ployz_core::authority::StepDigest,
    pub window: StartWindow,
    #[serde(default)]
    pub from: CopySource,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CopySource {
    #[default]
    Point,
    Backup {
        bound: u64,
    },
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StartWindow {
    Open {
        closes: ployz_core::authority::Timestamp,
    },
    Closed,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SendPointRequest {
    pub name: DockerVolumeName,
    pub target: SnapshotName,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SendPoint {
    pub dataset: String,
    pub guid: SnapshotGuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<VolumeOrigin>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SnapshotTakeRequest {
    pub name: DockerVolumeName,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keep: Vec<SnapshotGuid>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct RestoreTrashIntoPluginRequest {
    pub id: ployz_core::TrashId,
    pub into: DockerVolumeName,
    pub origin: VolumeOrigin,
    pub bound: ployz_core::ProvisionedVolumeMaximumBytes,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct AdoptRequest {
    pub name: DockerVolumeName,
    pub origin: ployz_core::VolumeOrigin,
}

/// Keep `birth` with the data of `name`, whose origin must be its digest.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct BirthRequest {
    pub name: DockerVolumeName,
    pub birth: ployz_core::VolumeBirth,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct TakenSnapshot {
    pub taken: Option<SnapshotGuid>,
    pub newest: Option<SnapshotGuid>,
    #[serde(default)]
    pub unwritten: Option<SnapshotGuid>,
    #[serde(default)]
    pub written_after_kept: Vec<SnapshotGuid>,
}

/// A size change as the daemon admitted it.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SizeSetRequest {
    #[serde(flatten)]
    pub size: ployz_core::SetVolumeSizeRequest,
    /// A person asked for it, so a shrink's old bound counts for its snapshots for a week.
    #[serde(default)]
    pub signed: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SnapshotTickRequest {
    pub hour: String,
    #[serde(default)]
    pub keep: Vec<SnapshotGuid>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct SnapshotTicked {
    pub taken: Vec<String>,
    pub pruned: Vec<String>,
    #[serde(default)]
    pub nearly_full: Vec<String>,
    /// The Volume whose Mirror point a full Pool needs gone but a send still reads.
    #[serde(default)]
    pub sending: Option<DockerVolumeName>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct BackupSnapRequest {
    pub name: DockerVolumeName,
    pub upload: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct BackupSnapped {
    pub dataset: String,
    pub guid: Option<SnapshotGuid>,
    #[serde(default)]
    pub origin: Option<ployz_core::VolumeOrigin>,
    pub bound: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct BackupKeepRequest {
    pub writing: Vec<BackupKept>,
    pub absent_before: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct BackupReleased {
    pub absent: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct BackupKept {
    pub name: DockerVolumeName,
    pub keep: BackupKeep,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "catalog", content = "uploads", rename_all = "snake_case")]
pub enum BackupKeep {
    Unread,
    Listed(Vec<u64>),
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct BackupPoint {
    pub upload: u64,
    pub guid: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct BackupSinceRequest {
    pub name: DockerVolumeName,
    pub points: Vec<BackupPoint>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct BackupSince {
    pub since: Vec<ployz_decide::backup::Since>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PullRequest {
    pub name: DockerVolumeName,
    pub from: ManagementAddress,
    pub target: SnapshotName,
}

pub const MIRROR_HOLD_PREFIX: &str = "ployz-mirror:";
pub const MIRROR_START_ROUTE: &str = "Ployz.Mirror.Start";
pub const MIRROR_STOP_ROUTE: &str = "Ployz.Mirror.Stop";
pub const MIRROR_PULL_ROUTE: &str = "Ployz.Mirror.Pull";
pub const MIRROR_POINT_ROUTE: &str = "Ployz.Mirror.Point";
pub const MIRROR_HOLD_ROUTE: &str = "Ployz.Mirror.Hold";
pub const MIRROR_HOLDS_ROUTE: &str = "Ployz.Mirror.Holds";
pub const MIRROR_LAND_ROUTE: &str = "Ployz.Mirror.Land";
pub const VOLUME_USAGE_ROUTE: &str = "Ployz.Volume.Usage";

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct MirrorStartRequest {
    pub name: DockerVolumeName,
    pub home: ManagementAddress,
    pub request: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum MirrorStarted {
    Slot { slot: SlotId },
    Stopped,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct MirrorStopRequest {
    pub name: DockerVolumeName,
    pub slot: SlotId,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct MirrorPullRequest {
    pub name: DockerVolumeName,
    pub slot: SlotId,
    pub from: ManagementAddress,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upto: Option<SnapshotName>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum MirrorSeen {
    Gone,
    Here {
        newest: Option<Snapshot>,
        pulling: Option<SnapshotName>,
        failure: Option<String>,
        #[serde(default)]
        size_bytes: Option<u64>,
    },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct MirrorPointRequest {
    pub name: DockerVolumeName,
    pub tag: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct MirrorHoldRequest {
    pub name: DockerVolumeName,
    pub tag: String,
    pub keep: Vec<Snapshot>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct VolumeUsageRequest {
    pub name: DockerVolumeName,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct MirrorHoldsRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<DockerVolumeName>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct MirrorHold {
    pub name: DockerVolumeName,
    pub tag: String,
    pub snapshots: Vec<Snapshot>,
}

/// Record a person's signature on the Trash entry that holds the copy `deleted` was.
#[derive(Debug, Deserialize, Serialize)]
pub struct SignTrashRequest {
    pub deleted: ployz_core::VolumeIncarnation,
    /// Unix seconds when the person signed; `None` for a caller that is the person.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signed_at: Option<u64>,
}

#[derive(Debug, Default, Deserialize, Serialize)]
pub struct TrashSwept {
    pub hours: u64,
    pub advanced: bool,
    pub destroyed: Vec<ployz_core::TrashId>,
    pub failed: Vec<ployz_core::TrashFailure>,
}
