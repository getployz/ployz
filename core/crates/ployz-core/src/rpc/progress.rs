use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

use super::{CodecError, OpaquePayload, RpcResponse};
use crate::ContainerId;

/// What a Machine reports doing for one call on a progress row.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct ServerWork {
    pub phase: ServerPhase,
    /// How long, in milliseconds, the one Docker or disk request the call waits on has
    /// been out, when the frame says only that the Machine still answers: Docker
    /// answered a ping and a synced write finished. `None` when the call's own work
    /// moved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub busy_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub slow_disk: bool,
}

impl ServerWork {
    #[must_use]
    pub const fn waiting(&self) -> bool {
        self.busy_ms.is_some() || matches!(self.phase, ServerPhase::Queued { .. })
    }
}

/// The step a call on a progress row is at.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerPhase {
    /// The Machine checks the call against its keys, signatures and records.
    Admitting,
    /// Waiting for other work on the Machine to finish. `ahead` counts the creates
    /// before this one when it waits its turn to create.
    Queued {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        ahead: Option<u32>,
    },
    /// Docker pulls the image: `layers_done` of the `layers` it has announced so far.
    Pulling {
        layers_done: u32,
        layers: u32,
    },
    Creating,
    Starting,
    /// The Machine reads the new Container's health until it settles or its deadline,
    /// the one the spec sets, passes.
    Settling {
        container_id: ContainerId,
        #[ts(type = "number")]
        elapsed_ms: u64,
        #[ts(type = "number")]
        deadline_ms: u64,
    },
    /// The Machine moves the Container in or out of routing.
    Rotating,
    Stopping,
    Removing,
    PreparingVolumes,
}

impl ServerPhase {
    #[must_use]
    pub const fn step(&self) -> ServerStep {
        match self {
            Self::Admitting => ServerStep::Admitting,
            Self::Queued { .. } => ServerStep::Queued,
            Self::Pulling { .. } => ServerStep::Pulling,
            Self::Creating => ServerStep::Creating,
            Self::Starting => ServerStep::Starting,
            Self::Settling { .. } => ServerStep::Settling,
            Self::Rotating => ServerStep::Rotating,
            Self::Stopping => ServerStep::Stopping,
            Self::Removing => ServerStep::Removing,
            Self::PreparingVolumes => ServerStep::PreparingVolumes,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ServerStep {
    Admitting,
    Queued,
    Pulling,
    Creating,
    Starting,
    Settling,
    Rotating,
    Stopping,
    Removing,
    PreparingVolumes,
    #[serde(other)]
    Unrecognized,
}

impl ServerStep {
    #[must_use]
    pub const fn doing(self) -> &'static str {
        match self {
            Self::Admitting => "checking the request",
            Self::Queued => "queued",
            Self::Pulling => "pulling",
            Self::Creating => "creating",
            Self::Starting => "starting",
            Self::Settling => "waiting for health",
            Self::Rotating => "switching",
            Self::Stopping => "stopping",
            Self::Removing => "removing",
            Self::PreparingVolumes => "preparing volumes",
            Self::Unrecognized => "working",
        }
    }
}

/// One message on a progress row's stream: a frame while the Machine works, then the
/// call's answer, which is the response a unary row sends.
#[derive(Clone, Debug, PartialEq)]
pub enum ProgressFrame {
    Progress(ServerWork),
    Answer(RpcResponse),
}

#[derive(Serialize, Deserialize)]
struct WireProgress {
    progress: ServerWork,
}

impl ProgressFrame {
    pub fn encode(&self) -> Result<OpaquePayload, CodecError> {
        match self {
            Self::Progress(work) => OpaquePayload::from_json(&WireProgress {
                progress: work.clone(),
            }),
            Self::Answer(response) => response.encode(),
        }
    }

    pub fn decode(payload: &OpaquePayload) -> Result<Self, CodecError> {
        let value: Value = payload.decode_json()?;
        if value.get("progress").is_some() {
            let frame: WireProgress =
                serde_json::from_value(value).map_err(CodecError::DecodeJson)?;
            return Ok(Self::Progress(frame.progress));
        }
        payload.decode_response().map(Self::Answer)
    }
}
