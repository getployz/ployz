//! One Server's Trash as Ployz Cloud drives it: listed by any Operator, restored or emptied
//! only with a person's approval of exactly those entries on that Server, which the Server
//! checks itself. `ployz volume trash` reaches the Server's own socket instead.

use ployz_core::{
    Claim, EmptyTrashRequest, ListTrashRequest, MachineId, MachineTarget,
    ProvisionedVolumeMaximumBytes, RESTORE_TRASH_INTO_CAPABILITY, Replace, RestoreTrashIntoRequest,
    RestoreTrashRequest, RpcError, RpcErrorCode, TRASH_APPROVAL_CAPABILITY, TrashEmptied, TrashId,
    TrashList, TrashRestore, TrashRestored, TrashRestoredInto,
    authority::{Signed, TrashAction, TrashApproval, TrashIntoApproval},
    op,
};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::{Session, exact_target, resolve_target};
use crate::cluster::{Call, Deadline};
use crate::connect::{Client, TARGET_RPC_TIMEOUT};
use crate::volume::{restore::copies, trash::proven};

/// What a restore of each entry an approval names came to: the entries restored, and why
/// each other one wasn't.
#[derive(Clone, Debug, Default, Serialize, Deserialize, TS)]
pub struct TrashRestores {
    pub restored: Vec<TrashRestored>,
    pub failed: Vec<RestoreFailure>,
}

/// An entry that wasn't restored, with the code and words its Server, or the check
/// between pin and promote, refused it with. An `unavailable`, `internal` or unknown code
/// may follow a restore that happened, so the same approval sent again finishes it.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
pub struct RestoreFailure {
    pub id: TrashId,
    pub code: RpcErrorCode,
    pub reason: String,
}

impl Session {
    /// `machine`'s Trash as it lists it now. A Server whose Ployz lists it only to its own
    /// socket is refused as `unsupported` before it is asked.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] when the session is closed, `machine` is not a
    /// visible Machine Target, its Ployz predates Cloud's Trash, or it doesn't answer.
    pub async fn list_trash(&self, machine: &str) -> Result<TrashList, RpcError> {
        let target = resolve_target(machine)?;
        let mut client = self.client()?;
        self.until_closed(async {
            let machines = client.machines().await?;
            let observed = crate::cluster::visible_machine(&target, &machines)?;
            if observed.machine.runtime.claim(TRASH_APPROVAL_CAPABILITY) == Claim::Lacks {
                return Err(RpcError::unsupported(format!(
                    "{} runs an older Ployz that shows its Trash only on the Server. Upgrade \
                     it to see its Trash here.",
                    observed.machine.name
                )));
            }
            let here = MachineTarget::from(&observed.machine.id);
            client
                .call_shared::<op::ListTrash>(
                    ListTrashRequest {},
                    Call::once().to(&here).while_answering(),
                )
                .await
                .map_err(crate::connect::rpc_error)
        })
        .await
    }

    /// Restore each entry `approval` names on `machine`, one at a time. A deleted root is
    /// pinned first, then made the Volume's data once every Server shows it holds no copy
    /// of it, as `ployz volume trash restore` does. An entry that fails is reported and the
    /// rest still go.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] when the session is closed, `machine` is not a
    /// visible Machine Target, or `approval` isn't a restore of `machine`'s entries.
    pub async fn restore_trash(
        &self,
        machine: &str,
        approval: Signed<TrashApproval>,
    ) -> Result<TrashRestores, RpcError> {
        let target = resolve_target(machine)?;
        let body = approval
            .open()
            .map_err(|refusal| RpcError::invalid_argument(refusal.to_string()))?;
        if body.action == TrashAction::Empty {
            return Err(RpcError::invalid_argument(
                "This approval is for deleting, not restoring.",
            ));
        }
        let replace = body.action.replace();
        let client = self.client()?;
        self.until_closed(async {
            let here = crate::cluster::exact_machine(&client, &target).await?;
            let mut outcome = TrashRestores::default();
            for id in body.ids {
                match restore_one(&client, here, (id, replace), &approval).await {
                    Ok(restored) => outcome.restored.push(restored),
                    Err(error) => outcome.failed.push(RestoreFailure {
                        id,
                        code: error.code,
                        reason: error.message,
                    }),
                }
            }
            Ok(outcome)
        })
        .await
    }

    /// Restore the one entry `approval` names on `machine` into the new Volume it names,
    /// bounded by `bound`. The Server keeps the new Volume hidden until a Deploy creates
    /// it there. A Server whose Ployz predates it is refused as `unsupported` before it is
    /// asked.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] when the session is closed, `machine` is not a
    /// visible Machine Target or isn't the Server `approval` names, its Ployz predates
    /// restoring into a new Volume, `approval` doesn't open, or the Server refuses it or
    /// doesn't answer.
    pub async fn restore_trash_into(
        &self,
        machine: &str,
        bound: ProvisionedVolumeMaximumBytes,
        approval: Signed<TrashIntoApproval>,
    ) -> Result<TrashRestoredInto, RpcError> {
        let target = resolve_target(machine)?;
        let body = ployz_core::authority::trash::open_into(&approval)
            .map_err(|refusal| RpcError::invalid_argument(refusal.to_string()))?;
        let request = RestoreTrashIntoRequest {
            deploy_lease: None,
            id: body.id,
            into: body.into,
            birth: body.birth,
            bound,
            approval: Some(approval),
        };
        let mut client = self.client()?;
        self.until_closed(async {
            let machines = client.machines().await?;
            let observed = crate::cluster::visible_machine(&target, &machines)?;
            if observed.machine.id != body.machine {
                return Err(RpcError::invalid_argument(format!(
                    "This approval restores a Trash entry on another Server than {}.",
                    observed.machine.name
                )));
            }
            if observed
                .machine
                .runtime
                .claim(RESTORE_TRASH_INTO_CAPABILITY)
                == Claim::Lacks
            {
                return Err(RpcError::unsupported(format!(
                    "{} runs an older Ployz that can't restore its Trash into a new volume. \
                     Upgrade it to restore here.",
                    observed.machine.name
                )));
            }
            let here = MachineTarget::from(&observed.machine.id);
            client
                .call_shared::<op::RestoreTrashInto>(request, once(&here))
                .await
                .map_err(crate::connect::rpc_error)
        })
        .await
    }

    /// Empty exactly the entries `approval` names on `machine`, pinned ones included.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] when the session is closed, `machine` is not a
    /// Machine Target, `approval` isn't an empty, or the Server refuses it or doesn't
    /// answer.
    pub async fn empty_trash(
        &self,
        machine: &str,
        approval: Signed<TrashApproval>,
    ) -> Result<TrashEmptied, RpcError> {
        let body = approval
            .open()
            .map_err(|refusal| RpcError::invalid_argument(refusal.to_string()))?;
        if body.action != TrashAction::Empty {
            return Err(RpcError::invalid_argument(
                "This approval is for restoring, not deleting.",
            ));
        }
        let client = self.client()?;
        let target = exact_target(&client, machine).await?;
        let request = EmptyTrashRequest {
            ids: body.ids,
            bulk: false,
            approval: Some(approval),
        };
        self.until_closed(async {
            client
                .call_shared::<op::EmptyTrash>(request, Call::once().to(&target).while_answering())
                .await
                .map_err(crate::connect::rpc_error)
        })
        .await
    }
}

async fn restore_one(
    client: &Client,
    here: MachineId,
    (id, replace): (TrashId, Option<Replace>),
    approval: &Signed<TrashApproval>,
) -> Result<TrashRestored, RpcError> {
    let first = restore_call(client, here, id, (false, replace), approval).await?;
    let TrashRestore::Pinned { .. } = first.state else {
        return Ok(first);
    };
    let view = client.runtime_rows().await?;
    let seen = copies(client, &view, &first.name, true).await;
    proven(&first.name, id, here, replace.is_some(), &view, &seen)
        .map_err(|refused| refused.report())?;
    restore_call(client, here, id, (true, replace), approval).await
}

async fn restore_call(
    client: &Client,
    here: MachineId,
    id: ployz_core::TrashId,
    (promote, replace): (bool, Option<Replace>),
    approval: &Signed<TrashApproval>,
) -> Result<TrashRestored, RpcError> {
    client
        .call_shared::<op::RestoreTrash>(
            RestoreTrashRequest {
                deploy_lease: None,
                id,
                promote,
                replace,
                approval: Some(approval.clone()),
            },
            once(&MachineTarget::from(&here)),
        )
        .await
        .map_err(crate::connect::rpc_error)
}

fn once(target: &MachineTarget) -> crate::cluster::Once<'_, crate::cluster::patience::Total> {
    Call::once()
        .to(target)
        .within(Deadline::Target(TARGET_RPC_TIMEOUT))
}
