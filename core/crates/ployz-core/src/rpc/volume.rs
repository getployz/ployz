//! Docker Volume DTOs: inventory, removal, storage inspection and preparation.

use serde::{Deserialize, Serialize};

use crate::authority::{Signed, VolumeDeleteApproval};
use crate::rpc_error::RpcError;
use crate::{DockerVolume, DockerVolumeId, DockerVolumeName, VolumeIncarnation};

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct ListVolumesRequest {
    /// Select only this complete, redacted owner scan. A miss refuses the read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed: Option<[u8; 32]>,
    /// The lease of a run reading copies for a first-copy decision in its Environment. The
    /// Machine refuses the read unless it is its current live grant for that Environment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deploy_lease: Option<crate::DeployLease>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RemoveVolumeRequest {
    pub name: DockerVolumeName,
    #[serde(default)]
    pub force: bool,
    /// The lease of the run this step belongs to; see [`DeployLease`](crate::DeployLease).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deploy_lease: Option<crate::DeployLease>,
    /// A person's approval of deleting it here. An Operator's delete of a Volume that has no
    /// Trash needs one; without one, a Volume that has it waits there for a person.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval: Option<Signed<VolumeDeleteApproval>>,
}

/// Remove the Docker Volume `name` only while it is still the copy `incarnation` names.
/// The Machine answers `not_found` when no Volume has the name, and refuses `conflict`
/// with `details.reason` `volume_changed` and the copy it `found` when the name
/// designates another copy now.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RemoveVolumeExactRequest {
    pub name: DockerVolumeName,
    pub incarnation: VolumeIncarnation,
    #[serde(default)]
    pub force: bool,
    /// The lease of the run this step belongs to; see [`DeployLease`](crate::DeployLease).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deploy_lease: Option<crate::DeployLease>,
    /// A person's approval of deleting it here. An Operator's delete of a Volume that has no
    /// Trash needs one; without one, a Volume that has it waits there for a person.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval: Option<Signed<VolumeDeleteApproval>>,
}

/// One Docker Volume whose name is present but whose current detail is unavailable.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, thiserror::Error)]
#[error("Docker Volume {} on Machine {} could not be inspected: {error}; resolve the reported Docker or storage error on that Machine, then inspect the Volume again", id.name, id.machine_id)]
pub struct VolumeObservationFailure {
    pub id: DockerVolumeId,
    pub error: RpcError,
}

/// Partial live inventory for one Machine.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct VolumeInventory {
    #[serde(default)]
    pub volumes: Vec<DockerVolume>,
    #[serde(default)]
    pub failures: Vec<VolumeObservationFailure>,
    /// The copy each listed Volume's name designates, for those whose copy this Machine
    /// can tell apart. A Machine lists them only when it serves
    /// `ployz.volume.remove-exact.v1`, so a Volume named here can be removed by its copy.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub incarnations: Vec<VolumeIncarnationEntry>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct VolumeIncarnationEntry {
    pub name: DockerVolumeName,
    pub incarnation: VolumeIncarnation,
    /// Where the copy's data began, so a Service can mount it again after it left it. A
    /// Machine keeps it from the first Container that mounted the copy since it could.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub birth: Option<crate::VolumeBirth>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct VolumeRemoved {
    /// Its data stays in this Server's Trash until a person deletes or restores it. False
    /// from a Server that destroys every Trash entry after 7 days.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub waits: bool,
}

/// Request fresh storage commitments and physical backing capacity.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct InspectStorageRequest {}

/// Secure mounted provisioned storage for the complete set of local placements.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PrepareVolumesRequest {
    /// Complete assigned storage requirements, including reused Volumes.
    pub specs: Vec<crate::ServiceStorageSpec>,
    /// The lease of the run this step belongs to; see [`DeployLease`](crate::DeployLease).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deploy_lease: Option<crate::DeployLease>,
}

/// Provisioned Volumes whose datasets and Docker metadata are ready for use.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PreparedVolumes {
    /// Durable names ready to be reused by the upcoming Container creations.
    pub names: Vec<DockerVolumeName>,
}

/// List this Machine's Kept Volumes.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct ListKeptVolumesRequest {}

/// This Machine's Kept Volumes that Docker still has, oldest first.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct KeptVolumes {
    pub volumes: Vec<KeptVolume>,
}

/// An anonymous Docker Volume this Machine kept when it removed a Container, with
/// what that Container was.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct KeptVolume {
    pub name: DockerVolumeName,
    pub namespace: crate::Namespace,
    pub service: crate::ServiceName,
    /// The removed Container, by the ID this Machine gave it.
    pub container: crate::ContainerId,
    /// Where that Container mounted it.
    pub path: crate::ContainerPath,
    /// Unix seconds when this Machine removed the Container and kept the Volume.
    pub kept_at: i64,
    /// Bytes its files take on disk. `None` when this Machine couldn't measure it in time.
    #[serde(default)]
    pub size_bytes: Option<u64>,
    /// Which copy it is, for an approval to delete it. `None` when this Machine can't tell,
    /// or is too old to say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub incarnation: Option<VolumeIncarnation>,
}

/// Remove these Kept Volumes. The Machine removes each only while its own record says
/// it kept it and no Container, running or not, mounts it, and never forces Docker.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct RemoveKeptVolumesRequest {
    pub volumes: Vec<DockerVolumeName>,
    /// The lease of the run this step belongs to; see [`DeployLease`](crate::DeployLease).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deploy_lease: Option<crate::DeployLease>,
    /// A person's approval of deleting each of `volumes` here, which an Operator's removal
    /// needs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval: Option<Signed<VolumeDeleteApproval>>,
}

/// One result per requested Volume, in the order asked.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct KeptVolumesRemoved {
    pub results: Vec<KeptVolumeRemoval>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct KeptVolumeRemoval {
    pub volume: DockerVolumeName,
    pub outcome: KeptVolumeRemovalOutcome,
}

/// What happened to one requested Volume. Open: a status this build does not know
/// decodes as `unrecognized`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum KeptVolumeRemovalOutcome {
    /// The Volume no longer exists on this Machine.
    Removed,
    /// These Containers, running or not, mount it, so it stays. Docker's IDs, which
    /// may name a Container Ployz didn't make.
    InUse {
        #[serde(default)]
        containers: Vec<crate::ContainerId>,
    },
    /// This Machine has no record of keeping it, so it stays.
    NotKept,
    /// It was kept, since the step was admitted, in an Environment the step's Deploy fence
    /// doesn't cover, so it stays.
    Leased,
    /// Docker refused for another reason; the Volume may remain.
    Failed { message: String },
    /// A status introduced after this build.
    #[serde(other)]
    Unrecognized,
}
