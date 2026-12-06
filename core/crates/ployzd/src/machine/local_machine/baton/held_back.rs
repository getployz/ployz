use std::time::Duration;

use futures_util::future::join_all;
use ployz_core::{
    MachineId,
    baton::{BatonStatus, ServiceBirth},
};

use crate::machine::local_machine::LocalMachine;

const PEER_ASK: Duration = Duration::from_secs(3);

static HELD_BACK: std::sync::Mutex<Vec<ServiceBirth>> = std::sync::Mutex::new(Vec::new());

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum PeersSay {
    Skipped,
    NotListed,
    NoAnswer,
}

impl LocalMachine {
    pub(super) async fn peers_on(&self, birth: &ServiceBirth) -> PeersSay {
        let me = self.record().id();
        let Ok(replicated) = self.replicated() else {
            return PeersSay::NoAnswer;
        };
        let asked = async {
            let Ok(machines) = replicated.machines().await else {
                return PeersSay::NoAnswer;
            };
            let asks = machines
                .observations
                .into_iter()
                .filter(|machine| machine.id != me)
                .map(|machine| async move {
                    let peer = replicated.peer(&machine.id).await.ok()??;
                    crate::mesh_peer::baton_status(peer.management_address(), PEER_ASK).await
                });
            let answers: Vec<BatonStatus> = join_all(asks).await.into_iter().flatten().collect();
            if answers.iter().any(|status| lists(status, birth, me)) {
                PeersSay::Skipped
            } else if answers.is_empty() {
                PeersSay::NoAnswer
            } else {
                PeersSay::NotListed
            }
        };
        tokio::time::timeout(PEER_ASK, asked)
            .await
            .unwrap_or(PeersSay::NoAnswer)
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

    pub(crate) fn every_held_back() -> Vec<ServiceBirth> {
        HELD_BACK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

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
