use ployz_core::{
    EndSessionRequest, MachineId, MachineTarget, RpcError, RpcErrorCode, SessionEnded,
    authority::{EndSession, Signed},
    op,
};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::Session;
use crate::cluster::{Call, Deadline};
use crate::connect::TARGET_RPC_TIMEOUT;

#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(tag = "answer", rename_all = "snake_case")]
pub enum SessionEndAnswer {
    Ended {
        machine: MachineId,
        ended: SessionEnded,
    },
    Refused {
        machine: MachineId,
        code: RpcErrorCode,
        reason: String,
    },
}

impl Session {
    /// Hand `end` to each Machine the entry lists, one at a time. A Machine that refuses or
    /// doesn't answer is reported and the rest still get it.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] when the session is closed or the entry can't list
    /// its Machines.
    pub async fn end_session(
        &self,
        end: Signed<EndSession>,
    ) -> Result<Vec<SessionEndAnswer>, RpcError> {
        let mut client = self.client()?;
        self.until_closed(async {
            let machines = client.machines().await?;
            let mut answers = Vec::with_capacity(machines.len());
            for observed in machines {
                let machine = observed.machine.id;
                let sent = client
                    .call_shared::<op::EndSession>(
                        EndSessionRequest { end: end.clone() },
                        Call::once()
                            .to(&MachineTarget::from(&machine))
                            .within(Deadline::Target(TARGET_RPC_TIMEOUT)),
                    )
                    .await
                    .map_err(crate::connect::rpc_error);
                answers.push(match sent {
                    Ok(ended) => SessionEndAnswer::Ended { machine, ended },
                    Err(error) => SessionEndAnswer::Refused {
                        machine,
                        code: error.code,
                        reason: error.message,
                    },
                });
            }
            Ok(answers)
        })
        .await
    }
}
