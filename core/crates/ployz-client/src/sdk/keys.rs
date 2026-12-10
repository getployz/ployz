//! A key a person's passkey trusts from Ployz Cloud: each Member the step names is handed
//! it, and each checks the passkey's approval itself before it trusts the key.

use ployz_core::{
    DeviceSet, KeyStepRequest, MachineId, MachineTarget, RpcError, RpcErrorCode,
    authority::{KeyChange, KeyStep, Signed},
    op,
};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::Session;
use crate::cluster::{Call, Deadline};
use crate::connect::TARGET_RPC_TIMEOUT;

/// What one Member said to a trust step: what it changed, or why it refused.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(tag = "answer", rename_all = "snake_case")]
pub enum KeyTrustAnswer {
    Set {
        machine: MachineId,
        set: DeviceSet,
    },
    Refused {
        machine: MachineId,
        code: RpcErrorCode,
        reason: String,
    },
}

impl Session {
    /// Hand `step`, a trust a person's passkey approved, to each Member it names, one at a
    /// time. A Member that refuses or doesn't answer is reported and the rest still get it.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] when the session is closed or `step` isn't a trust.
    pub async fn trust_key(&self, step: Signed<KeyStep>) -> Result<Vec<KeyTrustAnswer>, RpcError> {
        let body = step
            .open()
            .map_err(|refusal| RpcError::invalid_argument(refusal.to_string()))?;
        let KeyChange::Trust { members, .. } = body.change else {
            return Err(RpcError::invalid_argument("This step removes a key."));
        };
        let client = self.client()?;
        self.until_closed(async {
            let mut answers = Vec::with_capacity(members.len());
            for member in members {
                let target = MachineTarget::from(&member.id);
                let sent = client
                    .call_shared::<op::KeyStep>(
                        KeyStepRequest { step: step.clone() },
                        Call::once()
                            .to(&target)
                            .within(Deadline::Target(TARGET_RPC_TIMEOUT)),
                    )
                    .await
                    .map_err(crate::connect::rpc_error);
                answers.push(match sent {
                    Ok(set) => KeyTrustAnswer::Set {
                        machine: member.id,
                        set,
                    },
                    Err(error) => KeyTrustAnswer::Refused {
                        machine: member.id,
                        code: error.code,
                        reason: error.message,
                    },
                });
            }
            Ok(answers)
        })
        .await
    }

    /// Hand `step`, a removal a person signed, to `machine`, which checks the signature
    /// itself.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] when the session is closed or `step` isn't a removal.
    pub async fn remove_key(
        &self,
        step: Signed<KeyStep>,
        machine: MachineId,
    ) -> Result<KeyTrustAnswer, RpcError> {
        let body = step
            .open()
            .map_err(|refusal| RpcError::invalid_argument(refusal.to_string()))?;
        if !matches!(body.change, KeyChange::Remove { .. }) {
            return Err(RpcError::invalid_argument("This step trusts a key."));
        }
        let client = self.client()?;
        self.until_closed(async {
            let sent = client
                .call_shared::<op::KeyStep>(
                    KeyStepRequest { step },
                    Call::once()
                        .to(&MachineTarget::from(&machine))
                        .within(Deadline::Target(TARGET_RPC_TIMEOUT)),
                )
                .await
                .map_err(crate::connect::rpc_error);
            Ok(match sent {
                Ok(set) => KeyTrustAnswer::Set { machine, set },
                Err(error) => KeyTrustAnswer::Refused {
                    machine,
                    code: error.code,
                    reason: error.message,
                },
            })
        })
        .await
    }
}
