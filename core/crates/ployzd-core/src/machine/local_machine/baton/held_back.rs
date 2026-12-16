use std::{future::Future, time::Duration};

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
}

impl BootGate {
    pub(crate) fn new(boot: BootPassWait) -> Self {
        Self { boot }
    }

    pub(super) async fn clear_to_restart<F: Future<Output = PeersSay<MachineIds>>>(
        &self,
        birth: &ServiceBirth,
        own: &Record<MachineIds>,
        ask: impl FnOnce() -> F,
    ) -> bool {
        self.boot.passed().await;
        if LocalMachine::held_back(birth, own) {
            return false;
        }
        match ask().await {
            PeersSay::NotListed => !LocalMachine::held_back(birth, own),
            PeersSay::NoAnswer => false,
            PeersSay::Skipped(_) => {
                LocalMachine::hold_back(birth, own);
                false
            }
        }
    }
}

impl LocalMachine {
    pub(super) async fn peers_on(
        &self,
        birth: &ServiceBirth,
        own: &Record<MachineIds>,
    ) -> PeersSay<MachineIds> {
        let Ok(record) = self.inventory_record() else {
            return PeersSay::NoAnswer;
        };
        let me = record.id();
        let deadline = Instant::now() + PEER_ASK;
        let asks = record
            .assignments()
            .iter()
            .filter(|machine| machine.id != me)
            .map(|machine| async move {
                let status =
                    crate::mesh_peer::baton_status(machine.management_address(), PEER_ASK).await;
                (machine.id, status)
            });
        let result = first_skip(asks, birth, (me, own), deadline).await;
        // A withdrawal is not evidence that the local holder handed
        // off its Baton. A newer branch still wins, as does any saved mark.
        if self.check_inventory_record(&record).is_err() {
            return PeersSay::NoAnswer;
        }
        result
    }

    pub(super) async fn answers(&self, machine: MachineId) -> bool {
        let Ok(record) = self.inventory_record() else {
            return false;
        };
        let Some(peer) = record.assignments().iter().find(|peer| peer.id == machine) else {
            return false;
        };
        crate::mesh_peer::answers(peer.management_address(), PEER_ASK).await
            && self.check_inventory_record(&record).is_ok()
    }

    pub(super) async fn record_on(
        &self,
        machine: MachineId,
        birth: &ServiceBirth,
    ) -> Option<Record<MachineIds>> {
        let record = self.inventory_record().ok()?;
        let peer = record
            .assignments()
            .iter()
            .find(|peer| peer.id == machine)?;
        let answer = crate::mesh_peer::baton_status(peer.management_address(), PEER_ASK).await?;
        self.check_inventory_record(&record).ok()?;
        let mut matching = answer
            .batons
            .into_iter()
            .filter(|kept| kept.birth == *birth);
        let kept = matching.next()?;
        matching.next().is_none().then_some(kept.record)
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
    let mut complete = true;
    let mut listings = Vec::new();
    let until = tokio::time::sleep_until(deadline);
    tokio::pin!(until);
    loop {
        tokio::select! {
            () = &mut until => { complete = false; break; },
            next = pending.next() => match next {
                None => break,
                Some((holder, Some(status))) => {
                    if let Some(line) = listing(&status, birth, me, own) {
                        listings.push(Listing { holder, line });
                    } else if status.running.contains(birth) || status.batons.iter().any(|kept| {
                        kept.birth == *birth && (!matches!(kept.record, Record::Passed(_))
                            || kept.record.number() >= own.number())
                    }) {
                        complete = false;
                    }
                }
                Some((_, None)) => complete = false,
            },
        }
    }
    if !listings.is_empty() {
        PeersSay::Skipped(listings)
    } else if complete {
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
