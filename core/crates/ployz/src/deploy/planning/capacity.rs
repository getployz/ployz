//! Address-capacity filtering and plan-wide budgeting.
//!
//! A new Container takes an address in its Service's part of the Machine Subnet. The copy
//! it replaces keeps its own address until the Deploy's single traffic switch has passed
//! and the copy is removed, whether it stopped first or not, so a replacement spends an
//! address for the whole Deploy just as a new copy does. Removals free nothing a later
//! Service of the same Deploy can use.

use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use ployz_core::{AddressPart, ContainerAddress, MachineId, ServiceName};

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

/// The part each Service of the Deploy takes its new addresses in.
pub(super) type Parts = Arc<BTreeMap<ServiceName, AddressPart>>;

/// Free endpoints per Machine: on the bridge, and in each part of its Machine Subnet. A
/// new Container needs both. A count goes negative when a reservation's credit for an old
/// hook is taken back after the addresses it freed were spent: the Machine is in debt,
/// and later refunds pay the debt before they free anything.
#[derive(Clone)]
pub(super) struct CapacityBudget<'unasked> {
    free: Option<BTreeMap<MachineId, Free>>,
    parts: Parts,
    unasked_weighed: &'unasked RefCell<BTreeSet<MachineId>>,
}

#[derive(Clone)]
enum Free {
    Read {
        bridge: i64,
        parts: BTreeMap<AddressPart, i64>,
    },
    Unasked,
}

impl Free {
    fn of(capacity: &ployz_core::BridgeEndpointCapacity) -> Self {
        let count = |count: u64| i64::try_from(count).unwrap_or(i64::MAX);
        Self::Read {
            bridge: count(capacity.free_endpoints()),
            parts: AddressPart::ALL
                .into_iter()
                .map(|part| (part, count(capacity.free_in(part))))
                .collect(),
        }
    }

    fn room(&self, part: AddressPart) -> Option<i64> {
        match self {
            Self::Read { bridge, parts } => {
                Some((*bridge).min(parts.get(&part).copied().unwrap_or(0)))
            }
            Self::Unasked => None,
        }
    }

    fn add(&mut self, part: AddressPart, delta: i64) {
        let Self::Read { bridge, parts } = self else {
            return;
        };
        *bridge = bridge.saturating_add(delta);
        let free = parts.entry(part).or_default();
        *free = free.saturating_add(delta);
    }
}

impl<'unasked> CapacityBudget<'unasked> {
    pub(super) fn from_snapshot(
        snapshot: &DeploySnapshot,
        parts: Parts,
        unasked_weighed: &'unasked RefCell<BTreeSet<MachineId>>,
    ) -> Self {
        Self {
            free: snapshot.capacity.as_ref().map(|capacity| {
                capacity
                    .iter()
                    .map(|(id, capacity)| (*id, Free::of(capacity)))
                    .chain(snapshot.unasked.iter().map(|id| (*id, Free::Unasked)))
                    .collect()
            }),
            parts,
            unasked_weighed,
        }
    }

    pub(super) fn note_if_unasked(&self, machine_id: &MachineId) {
        if let Some(Free::Unasked) = self.free.as_ref().and_then(|free| free.get(machine_id)) {
            self.unasked_weighed.borrow_mut().insert(*machine_id);
        }
    }

    /// The part `service` takes its new addresses in.
    fn part(&self, service: &ServiceName) -> AddressPart {
        *self
            .parts
            .get(service)
            .expect("every Service the Deploy places has a part")
    }

    /// Whether removing an old Container of `service` at `address` frees one in the part
    /// the Service's new Containers take. An address nobody observed frees nothing.
    pub(super) fn frees_for(
        &self,
        service: &ServiceName,
        address: Option<ContainerAddress>,
    ) -> bool {
        address.is_some_and(|address| {
            AddressPart::of_last_octet(address.0.octets()[3]) == self.part(service)
        })
    }

    pub(super) fn fits(&self, machine_id: &MachineId, service: &ServiceName, count: u64) -> bool {
        count == 0
            || self.free.as_ref().is_none_or(|free| {
                free.get(machine_id).is_some_and(|free| {
                    free.room(self.part(service))
                        .is_none_or(|room| u64::try_from(room).is_ok_and(|room| room >= count))
                })
            })
    }

    pub(super) fn fits_demand(
        &self,
        machine_id: &MachineId,
        service: &ServiceName,
        demand: EndpointDemand,
    ) -> bool {
        self.fits(machine_id, service, demand.count)
    }

    pub(super) fn reserve(
        &mut self,
        machine_id: &MachineId,
        service: &ServiceName,
        demand: EndpointDemand,
    ) -> bool {
        self.note_if_unasked(machine_id);
        if !self.fits_demand(machine_id, service, demand) {
            return false;
        }
        if demand.count > 0 {
            self.add(
                machine_id,
                service,
                -i64::try_from(demand.count).expect("a Service demands at most a few addresses"),
            );
        }
        true
    }

    pub(super) fn release(&mut self, machine_id: &MachineId, service: &ServiceName) {
        self.add(machine_id, service, 1);
    }

    /// Undo one `release`: an address of `machine_id` stays in use after all.
    pub(super) fn take(&mut self, machine_id: &MachineId, service: &ServiceName) {
        self.add(machine_id, service, -1);
    }

    fn add(&mut self, machine_id: &MachineId, service: &ServiceName, delta: i64) {
        let part = self.part(service);
        if let Some(free) = self.free.as_mut().and_then(|free| free.get_mut(machine_id)) {
            free.add(part, delta);
        }
    }

    pub(super) fn error_for<'a>(
        &self,
        machine_ids: impl IntoIterator<Item = &'a MachineId>,
        service: &ServiceName,
    ) -> PlanError {
        if self.free.as_ref().is_some_and(|free| {
            machine_ids
                .into_iter()
                .any(|machine_id| !free.contains_key(machine_id))
        }) {
            PlanError::CapacityUnknown
        } else {
            PlanError::InsufficientCapacity {
                part: self.part(service),
            }
        }
    }

    pub(super) fn can_supply_persistent<'a>(
        &self,
        machine_ids: impl IntoIterator<Item = &'a MachineId>,
        service: &ServiceName,
        required: usize,
    ) -> bool {
        if required == 0 {
            return true;
        }
        let Some(free) = &self.free else {
            return true;
        };
        let part = self.part(service);
        let required = u64::try_from(required).unwrap_or(u64::MAX);
        let mut available = 0_u64;
        for machine_id in machine_ids {
            let Some(room) = free.get(machine_id).map(|free| free.room(part)) else {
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
