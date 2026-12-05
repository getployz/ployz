//! Starting a stateful Service past a Server that holds its Baton and can't answer: onto a
//! Mirror of its Volume (a failover), or on the Server that handed it to one that went
//! silent (Start anyway), each under a person's signed confirmation; and Retire, which
//! keeps a Server a confirmation went past from running its copy again.

use futures_util::{StreamExt as _, stream};
use ployz_core::{
    DockerVolumeName, MachineId, MachineTarget, RpcError, SlotId, SnapshotGuid,
    authority::{ConfirmationStep, RetireStep, Signed, SkippedHolder, Timestamp},
    baton::{BatonAsk, BatonHandRequest, BatonHanded, BatonStatusRequest, Number, ServiceBirth},
    op,
};
use serde::Serialize;
use ts_rs::TS;

use crate::cluster::{Call, Deadline};
use crate::connect::{Client, TARGET_RPC_TIMEOUT};

const ASKED_AT_ONCE: usize = 8;

/// A Server whose Mirror of a Volume could start its Service, and what a confirmation
/// names for it: the Service birth, and the Server the Mirror copies with the last Baton
/// number its pull saw there, as that Server MACed them.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, TS)]
pub struct FailoverChoice {
    pub server: MachineId,
    pub server_name: String,
    /// The Volume the Mirror copies.
    pub volume: DockerVolumeName,
    pub slot: SlotId,
    /// The newest whole point the Mirror holds, which the Service starts from.
    pub point: SnapshotGuid,
    /// When it was taken: writes after it may be lost.
    pub taken_at: Timestamp,
    pub birth: ServiceBirth,
    pub skipped: SkippedHolder,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<SkippedHolder>>")]
    pub before: Vec<SkippedHolder>,
}

/// The Baton number a confirmation's target took.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, TS)]
pub struct ConfirmedStart {
    #[ts(type = "number")]
    pub number: u64,
}

/// The Baton number a Retire passed to nobody.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, TS)]
pub struct Retired {
    #[ts(type = "number")]
    pub number: u64,
}

/// Every Server that answers with a Mirror of `volume` its home stamped and that holds a
/// whole point, newest point first.
///
/// # Errors
/// Returns when the Cluster's Servers can't be listed.
pub async fn choices(
    client: &mut Client,
    volume: &DockerVolumeName,
) -> Result<Vec<FailoverChoice>, RpcError> {
    let machines = client.machines().await.map_err(RpcError::from)?;
    let client = &*client;
    let mut found: Vec<FailoverChoice> = stream::iter(machines)
        .map(|observed| async move {
            let id = observed.machine.id;
            let status = client
                .call_shared::<op::BatonStatus>(
                    BatonStatusRequest {
                        mirrors: vec![volume.clone()],
                    },
                    Call::once()
                        .to(&MachineTarget::from(&id))
                        .within(Deadline::Target(TARGET_RPC_TIMEOUT)),
                )
                .await
                .ok()?;
            let mirrored = status.mirrors.into_iter().next()?;
            let newest = mirrored.newest?;
            let baton = mirrored.stamped.baton;
            if baton.passed.is_some() {
                return None;
            }
            let holder = |machine, number: Number| SkippedHolder {
                machine,
                number: number.0,
            };
            Some(FailoverChoice {
                server: id,
                server_name: observed.machine.name.to_string(),
                volume: baton.volume,
                slot: baton.slot,
                point: newest.guid,
                taken_at: Timestamp::from_millis(
                    u64::try_from(newest.created_unix_seconds)
                        .unwrap_or(0)
                        .saturating_mul(1000),
                )
                .ok()?,
                birth: baton.birth,
                skipped: holder(baton.home, baton.number),
                before: baton
                    .skipped
                    .iter()
                    .map(|skipped| holder(skipped.machine, skipped.number))
                    .collect(),
            })
        })
        .buffer_unordered(ASKED_AT_ONCE)
        .filter_map(std::future::ready)
        .collect()
        .await;
    found.sort_by_key(|choice| std::cmp::Reverse(choice.taken_at));
    Ok(found)
}

/// Hand `step` to the Server it names as its target, which takes the Baton past the Server
/// it names and lands each Volume from its Mirror there.
///
/// # Errors
/// Returns a body that doesn't open, or the target's refusal.
pub async fn confirm(
    client: &Client,
    step: Signed<ConfirmationStep>,
) -> Result<ConfirmedStart, RpcError> {
    let target = step
        .open()
        .map_err(|refusal| RpcError::invalid_argument(refusal.to_string()))?
        .target;
    match hand(
        client,
        target,
        BatonAsk::Confirm {
            step: Box::new(step),
        },
    )
    .await?
    {
        BatonHanded::Taken { number } => Ok(ConfirmedStart { number: number.0 }),
        BatonHanded::Passed { .. } | BatonHanded::Retired { .. } => Err(RpcError::internal(
            "the target answered a confirmation with a pass",
        )),
    }
}

/// Hand a person's signed Retire to the Server it names, which passes the Baton number it
/// names to nobody.
///
/// # Errors
/// Returns a body that doesn't open, or the Server's refusal.
pub async fn retire(client: &Client, step: Signed<RetireStep>) -> Result<Retired, RpcError> {
    let machine = step
        .open()
        .map_err(|refusal| RpcError::invalid_argument(refusal.to_string()))?
        .machine;
    match hand(
        client,
        machine,
        BatonAsk::Retire {
            step: Box::new(step),
        },
    )
    .await?
    {
        BatonHanded::Retired { number } => Ok(Retired { number: number.0 }),
        BatonHanded::Passed { .. } | BatonHanded::Taken { .. } => Err(RpcError::internal(
            "the Server answered a Retire with another step",
        )),
    }
}

async fn hand(client: &Client, machine: MachineId, ask: BatonAsk) -> Result<BatonHanded, RpcError> {
    client
        .call_shared::<op::BatonHand>(
            BatonHandRequest { ask },
            Call::once()
                .to(&MachineTarget::from(&machine))
                .within(Deadline::Target(TARGET_RPC_TIMEOUT)),
        )
        .await
        .map_err(crate::connect::rpc_error)
}
