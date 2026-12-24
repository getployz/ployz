use std::{
    collections::BTreeMap,
    net::{IpAddr, SocketAddr},
};

use ployz_core::{MACHINE_API_PORT, MachineId, ManagementAddress};
use ployz_decide::route_acks::Ackers;

use crate::{live_routes::Proxy, owners::ViewedMachines};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Membership {
    pub ackers: Ackers,
    pub(crate) addresses: BTreeMap<MachineId, ManagementAddress>,
}

impl Membership {
    #[must_use]
    pub fn proxies(&self) -> Vec<Proxy> {
        self.addresses
            .iter()
            .map(|(id, address)| Proxy {
                id: *id,
                address: SocketAddr::new(IpAddr::V6(address.0), MACHINE_API_PORT),
            })
            .collect()
    }
}

/// No assignment, profile or disabled Ingress proves that a proxy has stopped serving. A
/// Machine whose profile expired, as when it is off, is still listed under its assigned name.
#[must_use]
pub fn required_ackers(machines: &ViewedMachines) -> Membership {
    let named = machines
        .observations
        .iter()
        .map(|machine| (machine.id, machine.name.clone()))
        .collect::<BTreeMap<_, _>>();
    let unnamed: Vec<_> = machines
        .incomplete_ids
        .iter()
        .filter(|id| !named.contains_key(id))
        .copied()
        .collect();
    let ackers = if named.is_empty()
        || !machines.conflicts.is_empty()
        || named.len() != machines.observations.len()
    {
        Ackers::Unread
    } else if unnamed.is_empty() {
        Ackers::Known(named)
    } else {
        Ackers::Incomplete { named, unnamed }
    };
    let addresses = if ackers == Ackers::Unread {
        BTreeMap::new()
    } else {
        machines
            .observations
            .iter()
            .map(|machine| (machine.id, machine.management_address()))
            .collect()
    };
    Membership { ackers, addresses }
}

#[cfg(test)]
#[path = "route_acks_tests.rs"]
mod tests;
