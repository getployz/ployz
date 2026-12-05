//! A copy this Server holds that a newer branch went past. At daemon start the Baton's
//! supervisor asks every other Server, at once and within [`PEER_ASK`], whether a branch
//! holder lists this Server as skipped for the copy's Service birth. When one does, it
//! keeps the copy stopped, and this Server reports it held back until a Retire passes
//! its Baton to nobody. When nobody answers in time, it starts the copy as before.

use std::time::Duration;

use futures_util::future::join_all;
use ployz_core::{
    MachineId,
    baton::{BatonStatus, ServiceBirth},
};

use crate::machine::local_machine::LocalMachine;

const PEER_ASK: Duration = Duration::from_secs(3);

static HELD_BACK: std::sync::Mutex<Vec<ServiceBirth>> = std::sync::Mutex::new(Vec::new());

impl LocalMachine {
    /// Whether another Server's branch holder lists this Server as skipped for `birth`,
    /// asking every peer at once within [`PEER_ASK`]. A peer that doesn't answer counts as
    /// not listing it.
    pub(super) async fn skipped_by_a_peer(&self, birth: &ServiceBirth) -> bool {
        let me = self.record().id();
        let Ok(replicated) = self.replicated() else {
            return false;
        };
        let asked = async {
            let Ok(machines) = replicated.machines().await else {
                return false;
            };
            let asks = machines
                .observations
                .into_iter()
                .filter(|machine| machine.id != me)
                .map(|machine| async move {
                    let peer = replicated.peer(&machine.id).await.ok()??;
                    crate::mesh_peer::baton_status(peer.management_address(), PEER_ASK).await
                });
            join_all(asks)
                .await
                .iter()
                .flatten()
                .any(|status| lists(status, birth, me))
        };
        tokio::time::timeout(PEER_ASK, asked).await.unwrap_or(false)
    }

    pub(super) fn hold_back(birth: &ServiceBirth) {
        let mut held = HELD_BACK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !held.contains(birth) {
            held.push(birth.clone());
        }
    }

    pub(super) fn held_back(birth: &ServiceBirth) -> bool {
        HELD_BACK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(birth)
    }

    /// Every Service birth whose copy here is held back.
    pub(crate) fn every_held_back() -> Vec<ServiceBirth> {
        HELD_BACK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

/// Waits until the boot pass is over, or its sender is gone, or `bound` passed.
pub(super) async fn until_boot_passed(
    mut boot: tokio::sync::watch::Receiver<bool>,
    bound: Duration,
) {
    if tokio::time::timeout(bound, boot.wait_for(|passed| *passed))
        .await
        .is_err()
    {
        tracing::warn!("the Baton's reconcile stopped waiting for the boot pass");
    }
}

/// Whether a branch holder in `status` lists `me` as skipped for `birth`.
pub(super) fn lists(status: &BatonStatus, birth: &ServiceBirth, me: MachineId) -> bool {
    status.batons.iter().any(|kept| {
        kept.birth == *birth
            && kept.record.held().is_some_and(|held| {
                held.branch.is_some() && held.skipped.iter().any(|skipped| skipped.machine == me)
            })
    })
}

#[cfg(test)]
#[path = "held_back_tests.rs"]
mod tests;
