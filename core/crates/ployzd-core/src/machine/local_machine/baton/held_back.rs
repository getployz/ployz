use std::{collections::HashSet, future::Future, time::Duration};

use futures_util::{StreamExt as _, stream::FuturesUnordered};
use ployz_core::{
    MachineId,
    authority::StepDigest,
    baton::{BatonStatus, MachineIds, Number, Record, ServiceBirth},
};
use ployz_decide::baton::{Listing, PeersSay, listing_line};
use tokio::time::Instant;

use crate::{boot_pass::BootPassWait, machine::local_machine::LocalMachine};

pub(super) const PEER_ASK: Duration = Duration::from_secs(3);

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

    pub(super) async fn clear_to_restart<F: Future<Output = PeersSay<MachineIds>>>(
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
        if asked.insert(birth.clone()) && matches!(ask().await, PeersSay::Skipped(_)) {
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
    ) -> PeersSay<MachineIds> {
        let me = self.record().id();
        let deadline = Instant::now() + PEER_ASK;
        let viewed = self
            .machines
            .as_ref()
            .and_then(crate::corrosion::MachineView::current);
        let addresses = |machines: &[ployz_core::Machine]| -> Vec<_> {
            machines
                .iter()
                .map(|machine| (machine.id, machine.management_address()))
                .collect()
        };
        let peers = match viewed {
            Some(viewed) => addresses(&viewed.observations),
            None => {
                let Ok(replicated) = self.replicated() else {
                    return PeersSay::NoAnswer;
                };
                let Ok(Ok(machines)) =
                    tokio::time::timeout_at(deadline, replicated.machines()).await
                else {
                    return PeersSay::NoAnswer;
                };
                addresses(&machines.observations)
            }
        };
        let asks = peers
            .into_iter()
            .filter(|(id, _)| *id != me)
            .map(|(id, address)| async move {
                (id, crate::mesh_peer::baton_status(address, PEER_ASK).await)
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

    pub(super) async fn record_on(
        &self,
        machine: MachineId,
        birth: &ServiceBirth,
    ) -> Option<Record<MachineIds>> {
        let replicated = self.replicated().ok()?;
        let asked = async {
            let peer = replicated.peer(&machine).await.ok()??;
            crate::mesh_peer::baton_status(peer.management_address(), PEER_ASK).await
        };
        tokio::time::timeout(PEER_ASK, asked)
            .await
            .ok()??
            .batons
            .into_iter()
            .find(|kept| kept.birth == *birth)
            .map(|kept| kept.record)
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

pub(super) async fn first_skip<F: Future<Output = (MachineId, Option<BatonStatus>)>>(
    asks: impl IntoIterator<Item = F>,
    birth: &ServiceBirth,
    (me, own): (MachineId, &Record<MachineIds>),
    deadline: Instant,
) -> PeersSay<MachineIds> {
    let mut pending: FuturesUnordered<F> = asks.into_iter().collect();
    let mut heard = false;
    let mut listings = Vec::new();
    let until = tokio::time::sleep_until(deadline);
    tokio::pin!(until);
    loop {
        tokio::select! {
            () = &mut until => break,
            next = pending.next() => match next {
                None => break,
                Some((holder, Some(status))) => {
                    heard = true;
                    if let Some(line) = listing(&status, birth, me, own) {
                        listings.push(Listing { holder, line });
                    }
                }
                Some((_, None)) => {}
            },
        }
    }
    if !listings.is_empty() {
        PeersSay::Skipped(listings)
    } else if heard {
        PeersSay::NotListed
    } else {
        PeersSay::NoAnswer
    }
}

pub(super) fn listing(
    status: &BatonStatus,
    birth: &ServiceBirth,
    me: MachineId,
    own: &Record<MachineIds>,
) -> Option<StepDigest> {
    status
        .batons
        .iter()
        .filter(|kept| kept.birth == *birth)
        .find_map(|kept| listing_line(&kept.record, &me, Some(own)).cloned())
}

#[cfg(test)]
#[path = "held_back_tests.rs"]
mod tests;
