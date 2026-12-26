//! Volume snapshots, mirrors, and ZFS-rename fence/landing wire types.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Landing {
    /// The giver's Volume, whose Mirror slot is here.
    pub source: crate::DockerVolumeName,
    pub slot: crate::SlotId,
    pub into: crate::DockerVolumeName,
    pub origin: crate::VolumeOrigin,
    pub point: crate::SnapshotGuid,
    /// When set, the Mirror dataset's `ployz:origin` must equal this value at rename time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_origin: Option<crate::VolumeOrigin>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct SnapshotVolumeRequest {
    pub name: crate::DockerVolumeName,
    pub ask: SnapshotAsk,
    /// The lease of the run this step belongs to; see [`DeployLease`](crate::DeployLease).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub deploy_lease: Option<crate::DeployLease>,
}

/// Who asks for a snapshot. Each names its snapshot, so a resend answers the one taken.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum SnapshotAsk {
    /// A person, under a request id the client mints once.
    Manual { request: String },
    /// `service`'s Deploy `deployment`, before its first new Container starts.
    Asked {
        deployment: crate::DeploymentLogId,
        service: crate::ServiceName,
    },
}

/// The snapshot a Server took, or found already taken under the same name.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, ts_rs::TS)]
pub struct VolumeSnapshotTaken {
    /// The part after `@`: `manual-<request>` or `asked-<deployment>-<service>`.
    pub snapshot: String,
    pub guid: crate::SnapshotGuid,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum VolumeMirrors {
    Started {
        slot: crate::SlotId,
    },
    /// The start's slot was stopped before; a late start never makes it again.
    Stopped,
    /// Source writer root was atomically renamed into `<pool>/ployz-fenced/<name>`.
    Fenced,
    /// Destination mirror dataset was atomically renamed into `<pool>/ployz/<into>`.
    Landed,
    Mirrors {
        mirrors: Vec<VolumeMirror>,
        /// The Volume on its own Server, answered to a list.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usage: Option<VolumeUsage>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        left: Vec<(crate::MachineId, crate::SlotId)>,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, ts_rs::TS)]
pub struct VolumeUsage {
    /// The data, as its size limit counts it.
    pub used_bytes: u64,
    /// What its snapshots hold on top.
    pub snapshot_bytes: u64,
    /// What was written since its newest snapshot.
    #[serde(default)]
    pub written_bytes: u64,
    pub limit_bytes: Option<u64>,
    #[serde(default)]
    pub running: Option<String>,
}

pub const MIRROR_PULL_EVERY: std::time::Duration = std::time::Duration::from_secs(15 * 60);

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct VolumeMirror {
    pub to: crate::MachineId,
    pub slot: crate::SlotId,
    /// The newest whole point the Mirror holds; none until its first pull lands.
    pub newest: Option<crate::Snapshot>,
    pub copying: Option<MirrorCopying>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pulling: Option<crate::SnapshotName>,
    /// Why its last pull failed, until one lands.
    pub failure: Option<String>,
    /// Why the Mirror's Server didn't answer.
    pub silent: Option<String>,
    #[serde(default)]
    pub size_bytes: Option<u64>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MirrorCopying {
    pub sent: u64,
    pub total: Option<u64>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct ListSnapshotsRequest {
    pub name: crate::DockerVolumeName,
}

/// A Volume's snapshots on the Server that writes it, newest first.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, ts_rs::TS)]
pub struct VolumeSnapshots {
    pub snapshots: Vec<ListedSnapshot>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, ts_rs::TS)]
pub struct ListedSnapshot {
    /// The part after `@`, as `volume restore --from` takes it.
    pub snapshot: String,
    pub guid: crate::SnapshotGuid,
    pub kind: SnapshotKind,
    pub created_unix_seconds: i64,
    /// What deleting it would free.
    pub used_bytes: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum SnapshotKind {
    /// Once an hour, when the Volume was written since its newest.
    Hourly,
    /// When its Service stopped for a Deploy or a move.
    BeforeDeploy,
    /// Asked for by its Service before a Deploy started new Containers.
    Asked,
    Manual,
}
