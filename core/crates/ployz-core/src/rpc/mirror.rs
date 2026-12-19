use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum MirrorAsk {
    /// To the Server that will hold the Mirror: a slot for the Volume `home` writes, made
    /// once per `request`, which the client mints once.
    Start {
        home: crate::MachineId,
        request: String,
    },
    /// To the Mirror's Server: slot `slot` and its copy to the Trash.
    Stop { slot: crate::SlotId },
    /// To the Volume's own Server: a point held for slot `slot` on `to`, and its pull.
    Pull {
        to: crate::MachineId,
        slot: crate::SlotId,
    },
    /// To the Volume's own Server: its holds for slot `slot` on `to` let go, once `to`
    /// answers that it has no such slot.
    Forget {
        to: crate::MachineId,
        slot: crate::SlotId,
    },
    /// To the Volume's own Server: its Mirrors of the Volume.
    List,
    /// To the Volume's own Server, once no Container runs on it: fence the Volume for the
    /// one Server `to` a Move lands it on. It stamps `ployz:fenced-for = to` and atomically
    /// renames `<pool>/ployz/<name>` into `<pool>/ployz-fenced/<name>` (`readonly=on`,
    /// `mountpoint=none`). A resend for `to` answers the fence made; a fence for any other
    /// Server is refused.
    Fence { to: crate::MachineId },
    /// To the destination Server: verify `signed` (`admit_spec` + `new_birth.continues(&slot_origin)`),
    /// stamp `ployz:origin = origin`, and atomically rename `<pool>/ployz-mirror/<name>/fs`
    /// into `<pool>/ployz/<into>`.
    Land {
        slot: crate::SlotId,
        into: crate::DockerVolumeName,
        origin: crate::VolumeOrigin,
        point: crate::SnapshotGuid,
        signed: Box<crate::EnsureContainerRequest>,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MirrorVolumeRequest {
    pub name: crate::DockerVolumeName,
    pub ask: MirrorAsk,
    /// A person's approval of removing the Mirror, which an Operator's stop or forget
    /// needs and a Full caller's doesn't.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval: Option<crate::authority::Signed<crate::authority::MirrorStopStep>>,
    /// The lease of the run this step belongs to; see [`DeployLease`](crate::DeployLease).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deploy_lease: Option<crate::DeployLease>,
}
