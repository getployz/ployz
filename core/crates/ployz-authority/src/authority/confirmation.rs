//! The body a `BatonAsk::Confirm` carries. No release signs or verifies one any more and every
//! Server refuses the ask, but the shape stays so the ask still parses and is refused for
//! good. [`SkippedHolder`] also names the holders a retire goes past.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::proposal::ProposalRef;
use super::{canonical::Timestamp, keys::SignerKey};
use crate::{
    DockerVolumeName, MachineId, Namespace, SealingPublicKey, ServiceName, SlotId, SnapshotGuid,
    VolumeOrigin, baton::ServiceBirth,
};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfirmationStep {
    pub cluster: SealingPublicKey,
    pub namespace: Namespace,
    pub proposal: ProposalRef,
    pub signer: SignerKey,
    pub service: ServiceName,
    pub birth: ServiceBirth,
    pub skipped: SkippedHolder,
    /// Servers earlier confirmations went past, which the new holder keeps listing.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub before: Vec<SkippedHolder>,
    /// The Server a move that was running when this was drafted was handing `skipped`'s
    /// copy to, which may hold the number after it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handing_to: Option<SkippedHolder>,
    pub target: MachineId,
    pub volumes: Vec<ConfirmedVolume>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct SkippedHolder {
    pub machine: MachineId,
    /// The last Baton number seen there.
    #[ts(type = "number")]
    pub number: u64,
}

/// One Volume the Service starts on, on the target, at the point a first start must find.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfirmedVolume {
    pub name: DockerVolumeName,
    pub origin: VolumeOrigin,
    pub point: SnapshotGuid,
    /// When the point was taken, to the second: writes after it may be lost.
    pub taken_at: Timestamp,
    /// The Mirror the Volume lands from, on the target. Absent for a Volume the target
    /// already holds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mirror: Option<ConfirmedMirror>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfirmedMirror {
    /// The physical name of the Volume the Mirror copies.
    pub of: DockerVolumeName,
    pub slot: SlotId,
}
