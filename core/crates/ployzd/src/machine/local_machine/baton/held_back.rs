use std::{collections::HashSet, future::Future, time::Duration};

use futures_util::{StreamExt as _, stream::FuturesUnordered};
use ployz_core::{
    MachineId,
    authority::StepDigest,
    baton::{BatonStatus, MachineIds, Number, Record, ServiceBirth, past_closed},
};
use ployz_decide::baton::{PassedOver, PeersSay, mark_holds, passed_over};
use tokio::time::Instant;

use crate::{boot_pass::BootPassWait, machine::local_machine::LocalMachine};

const PEER_ASK: Duration = Duration::from_secs(3);

type Hold = (ServiceBirth, Option<StepDigest>, Number);

static HELD_BACK: std::sync::Mutex<Vec<Hold>> = std::sync::Mutex::new(Vec::new());

pub(crate) struct BootGate {
    boot: BootPassWait,
    asked: tokio::sync::Mutex<HashSet<ServiceBirth>>,
}

impl BootGate {
    pub(crate) fn new(boot: BootPassWait) -> Self {
        Self {
            boot,
            asked: tokio::sync::Mutex::new(HashSet::new()),
        }
    }

    pub(super) async fn clear_to_restart<F: Future<Output = PeersSay>>(
        &self,
        birth: &ServiceBirth,
        own: &Record<MachineIds>,
        ask: impl FnOnce() -> F,
    ) -> bool {
        self.boot.passed().await;
        let mut asked = self.asked.lock().await;
        if LocalMachine::held_back(birth, own) {
            return false;
        }
        if asked.insert(birth.clone()) && ask().await == PeersSay::Skipped {
            LocalMachine::hold_back(birth, own);
            return false;
        }
        true
    }
}

impl LocalMachine {
    pub(super) async fn peers_on(
        &self,
        birth: &ServiceBirth,
        own: &Record<MachineIds>,
    ) -> PeersSay {
        let me = self.record().id();
        let deadline = Instant::now() + PEER_ASK;
        let Ok(replicated) = self.replicated() else {
            return PeersSay::NoAnswer;
        };
        let Ok(Ok(machines)) = tokio::time::timeout_at(deadline, replicated.machines()).await
        else {
            return PeersSay::NoAnswer;
        };
        let replicated = &replicated;
        let asks = machines
            .observations
            .into_iter()
            .filter(|machine| machine.id != me)
            .map(|machine| async move {
                let peer = replicated.peer(&machine.id).await.ok()??;
                crate::mesh_peer::baton_status(peer.management_address(), PEER_ASK).await
            });
        first_skip(asks, birth, (me, own), deadline).await
    }

    pub(super) async fn answers(&self, machine: MachineId) -> bool {
        let Ok(replicated) = self.replicated() else {
            return false;
        };
        let asked = async {
            let Ok(Some(peer)) = replicated.peer(&machine).await else {
                return false;
            };
            crate::mesh_peer::answers(peer.management_address(), PEER_ASK).await
        };
        tokio::time::timeout(PEER_ASK, asked).await.unwrap_or(false)
    }

    pub(super) async fn never_started(
        &self,
        machine: MachineId,
        birth: &ServiceBirth,
        number: Number,
    ) -> bool {
        let Ok(replicated) = self.replicated() else {
            return false;
        };
        let asked = async {
            let Ok(Some(peer)) = replicated.peer(&machine).await else {
                return None;
            };
            crate::mesh_peer::baton_status(peer.management_address(), PEER_ASK).await
        };
        let Ok(Some(status)) = tokio::time::timeout(PEER_ASK, asked).await else {
            return false;
        };
        status.batons.iter().any(|kept| {
            kept.birth == *birth
                && kept.record.held().is_some_and(|held| {
                    held.number == number
                        && held.branch.is_some()
                        && held.started.is_empty()
                        && !held.served
                })
        })
    }

    pub(super) fn hold_back(birth: &ServiceBirth, own: &Record<MachineIds>) {
        let mut held = HELD_BACK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = hold(birth, own);
        if !held.contains(&entry) {
            held.push(entry);
        }
    }

    pub(super) fn held_back(birth: &ServiceBirth, own: &Record<MachineIds>) -> bool {
        HELD_BACK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(&hold(birth, own))
    }

    pub(crate) fn every_held_back() -> Vec<ServiceBirth> {
        HELD_BACK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .map(|(birth, _, _)| birth.clone())
            .collect()
    }
}

fn hold(birth: &ServiceBirth, own: &Record<MachineIds>) -> Hold {
    (birth.clone(), own.branch().cloned(), own.number())
}

pub(super) async fn start_past<F: Future<Output = PeersSay>>(
    marked: Option<&Option<StepDigest>>,
    own: &Record<MachineIds>,
    ask: impl FnOnce() -> F,
) -> Option<PassedOver> {
    if !mark_holds(marked, Some(own)) {
        return None;
    }
    Some(passed_over(ask().await))
}

pub(super) async fn first_skip<F: Future<Output = Option<BatonStatus>>>(
    asks: impl IntoIterator<Item = F>,
    birth: &ServiceBirth,
    (me, own): (MachineId, &Record<MachineIds>),
    deadline: Instant,
) -> PeersSay {
    let mut pending: FuturesUnordered<F> = asks.into_iter().collect();
    let mut heard = false;
    let until = tokio::time::sleep_until(deadline);
    tokio::pin!(until);
    loop {
        tokio::select! {
            () = &mut until => break,
            next = pending.next() => match next {
                None => break,
                Some(Some(status)) if lists(&status, birth, me, own) => return PeersSay::Skipped,
                Some(Some(_)) => heard = true,
                Some(None) => {}
            },
        }
    }
    if heard {
        PeersSay::NotListed
    } else {
        PeersSay::NoAnswer
    }
}

pub(super) fn lists(
    status: &BatonStatus,
    birth: &ServiceBirth,
    me: MachineId,
    own: &Record<MachineIds>,
) -> bool {
    status.batons.iter().any(|kept| {
        kept.birth == *birth
            && kept.record.held().is_some_and(|held| {
                held.branch.is_some()
                    && held.skipped.iter().any(|skipped| {
                        skipped.machine == me && !past_closed(Some(own), &me, skipped.number)
                    })
            })
    })
}

#[cfg(test)]
#[path = "held_back_tests.rs"]
mod tests;
