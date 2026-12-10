use crate::ServerWork;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{CodecError, OpaquePayload, RpcResponse};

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
