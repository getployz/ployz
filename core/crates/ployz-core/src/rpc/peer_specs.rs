//! The Service specs one Server keeps for the others, so a Service that ran only on a
//! Server that is gone can still be read, variables included, from one that is left.

use crate::{
    Gen, MachineId, MachineName, Namespace, ResolvedServiceSpec, ServiceId, authority::Timestamp,
};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct ListPeerSpecsRequest {}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct PeerSpecs {
    pub specs: Vec<PeerSpec>,
    /// The Servers whose every Service `specs` holds, as of their last change copied here. A
    /// Server missing here may have run a Service `specs` doesn't show.
    #[serde(default)]
    pub whole: Vec<MachineId>,
}

/// Drop every spec kept here for one Service, whichever Server ran it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct DropPeerSpecsRequest {
    pub namespace: Namespace,
    pub service_id: ServiceId,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct PeerSpecsDropped {
    pub dropped: u32,
}

/// The newest spec of one Service on one other Server, as that Server last answered. The
/// Server may be off, or no longer part of the Cluster.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct PeerSpec {
    pub machine_id: MachineId,
    /// The Server's name when the spec was copied.
    pub machine_name: MachineName,
    pub namespace: Namespace,
    /// The gen of the copy that ran `spec`. Of two Servers' specs for one Service, the
    /// higher is the newer.
    pub r#gen: Gen,
    /// Whether a person had stopped that copy.
    #[serde(default)]
    pub stopped: bool,
    /// Sealed values stay sealed. Every other value and Config content is plain.
    pub spec: ResolvedServiceSpec,
    /// When this Server copied it, on its own clock.
    pub copied_at: Timestamp,
}
