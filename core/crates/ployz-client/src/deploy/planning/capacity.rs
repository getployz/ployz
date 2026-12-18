//! Address-capacity filtering and plan-wide budgeting.

use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
};

use ployz_core::MachineId;

use super::{DeploySnapshot, PlanError};

#[derive(Clone, Copy)]
pub(super) struct EndpointDemand {
    count: u64,
    uses_hook: bool,
}

#[derive(Clone, Copy)]
pub(super) enum EndpointOperation {
    Unchanged,
    /// The running Container stays and takes the change in place.
    Update,
    Create,
    Replace,
}

impl EndpointOperation {
    /// Whether the current Container keeps running under its own endpoint and ports.
    pub(super) const fn keeps_container(self) -> bool {
        matches!(self, Self::Unchanged | Self::Update)
    }
}

impl EndpointDemand {
    pub(super) fn for_operation(operation: EndpointOperation, hook_pending: bool) -> Self {
        let changes = !operation.keeps_container();
        let uses_hook = changes && hook_pending;
        Self {
            count: u64::from(changes) + u64::from(uses_hook),
            uses_hook,
        }
    }

    pub(super) fn uses_hook(self) -> bool {
        self.uses_hook
    }
}

#[derive(Clone)]
pub(super) struct CapacityBudget<'unasked> {
    free: Option<BTreeMap<MachineId, Free>>,
    unasked_weighed: &'unasked RefCell<BTreeSet<MachineId>>,
}

#[derive(Clone)]
enum Free {
    Read(i64),
    Unasked,
}

impl Free {
    fn room(&self) -> Option<i64> {
        match self {
            Self::Read(free) => Some(*free),
            Self::Unasked => None,
        }
    }

    fn add(&mut self, delta: i64) {
        if let Self::Read(free) = self {
            *free = free.saturating_add(delta);
        }
    }
}

impl<'unasked> CapacityBudget<'unasked> {
    pub(super) fn from_snapshot(
        snapshot: &DeploySnapshot,
        unasked_weighed: &'unasked RefCell<BTreeSet<MachineId>>,
    ) -> Self {
        Self {
            free: snapshot.capacity.as_ref().map(|capacity| {
                capacity
                    .iter()
                    .map(|(id, capacity)| {
                        (
                            *id,
                            Free::Read(
                                i64::try_from(capacity.free_endpoints()).unwrap_or(i64::MAX),
                            ),
                        )
                    })
                    .chain(snapshot.unasked.iter().map(|id| (*id, Free::Unasked)))
                    .collect()
            }),
            unasked_weighed,
        }
    }

    pub(super) fn note_if_unasked(&self, machine_id: &MachineId) {
        if let Some(Free::Unasked) = self.free.as_ref().and_then(|free| free.get(machine_id)) {
            self.unasked_weighed.borrow_mut().insert(*machine_id);
        }
    }

    pub(super) fn fits(&self, machine_id: &MachineId, count: u64) -> bool {
        count == 0
            || self.free.as_ref().is_none_or(|free| {
                free.get(machine_id).is_some_and(|free| {
                    free.room()
                        .is_none_or(|room| u64::try_from(room).is_ok_and(|room| room >= count))
                })
            })
    }

    pub(super) fn fits_demand(&self, machine_id: &MachineId, demand: EndpointDemand) -> bool {
        self.fits(machine_id, demand.count)
    }

    pub(super) fn reserve(&mut self, machine_id: &MachineId, demand: EndpointDemand) -> bool {
        self.note_if_unasked(machine_id);
        if !self.fits_demand(machine_id, demand) {
            return false;
        }
        if demand.count > 0 {
            self.add(
                machine_id,
                -i64::try_from(demand.count).expect("a Service demands at most a few addresses"),
            );
        }
        true
    }

    pub(super) fn release(&mut self, machine_id: &MachineId) {
        self.add(machine_id, 1);
    }

    /// Undo one `release`: an address of `machine_id` stays in use after all.
    pub(super) fn take(&mut self, machine_id: &MachineId) {
        self.add(machine_id, -1);
    }

    fn add(&mut self, machine_id: &MachineId, delta: i64) {
        if let Some(free) = self.free.as_mut().and_then(|free| free.get_mut(machine_id)) {
            free.add(delta);
        }
    }

    pub(super) fn error_for<'a>(
        &self,
        machine_ids: impl IntoIterator<Item = &'a MachineId>,
    ) -> PlanError {
        if self.free.as_ref().is_some_and(|free| {
            machine_ids
                .into_iter()
                .any(|machine_id| !free.contains_key(machine_id))
        }) {
            PlanError::CapacityUnknown
        } else {
            PlanError::InsufficientCapacity
        }
    }

    pub(super) fn can_supply_persistent<'a>(
        &self,
        machine_ids: impl IntoIterator<Item = &'a MachineId>,
        required: usize,
    ) -> bool {
        if required == 0 {
            return true;
        }
        let Some(free) = &self.free else {
            return true;
        };
        let required = u64::try_from(required).unwrap_or(u64::MAX);
        let mut available = 0_u64;
        for machine_id in machine_ids {
            let Some(room) = free.get(machine_id).map(Free::room) else {
                continue;
            };
            let Some(room) = room else {
                return true;
            };
            available = available.saturating_add(u64::try_from(room).unwrap_or(0));
            if available >= required {
                return true;
            }
        }
        false
    }
}
