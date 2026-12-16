use std::{
    collections::{BTreeMap, BTreeSet},
    net::{IpAddr, SocketAddr},
};

use ployz_core::{
    MACHINE_API_PORT, MachineId, MachineName, ManagementAddress, ResolvedServiceSpec,
};

use crate::{live_routes::Proxy, owners::ViewedMachines};

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Ackers {
    Known(BTreeMap<MachineId, MachineName>),
    Incomplete {
        named: BTreeMap<MachineId, MachineName>,
        unnamed: Vec<MachineId>,
    },
    NoneMustAck,
    Unread,
}

impl Ackers {
    pub(crate) fn must_ack(&self, spec: &ResolvedServiceSpec) -> bool {
        *self != Self::NoneMustAck && spec.publishes_hostname()
    }

    pub(crate) fn complete(&self) -> bool {
        matches!(self, Self::Known(machines) if !machines.is_empty()) || *self == Self::NoneMustAck
    }

    pub(crate) fn unacked(&self, acked: impl Fn(&MachineId) -> bool) -> Vec<String> {
        let unacked_names = |machines: &BTreeMap<MachineId, MachineName>| {
            machines
                .iter()
                .filter(|(machine, _)| !acked(machine))
                .map(|(_, name)| name.to_string())
                .collect::<Vec<_>>()
        };
        match self {
            Self::Known(machines) => unacked_names(machines),
            Self::Incomplete { named, unnamed } => {
                let mut unacked = unacked_names(named);
                unacked.extend(
                    unnamed
                        .iter()
                        .filter(|machine| !acked(machine))
                        .map(|machine| machine.as_str().to_owned()),
                );
                unacked
            }
            Self::NoneMustAck => Vec::new(),
            Self::Unread => vec!["unknown, the Machine list was never read".to_owned()],
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Membership {
    pub ackers: Ackers,
    pub down: BTreeSet<MachineId>,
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

/// No assignment or profile proves that a proxy has stopped serving.
#[must_use]
pub fn required_ackers(machines: &ViewedMachines) -> Membership {
    let named = machines
        .observations
        .iter()
        .map(|machine| (machine.id, machine.name.clone()))
        .collect::<BTreeMap<_, _>>();
    let ackers = if named.is_empty()
        || !machines.conflicts.is_empty()
        || named.len() != machines.observations.len()
    {
        Ackers::Unread
    } else if machines.incomplete_ids.is_empty() {
        Ackers::Known(named)
    } else {
        Ackers::Incomplete {
            named,
            unnamed: machines.incomplete_ids.clone(),
        }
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
    Membership {
        ackers,
        down: BTreeSet::new(),
        addresses,
    }
}

#[cfg(test)]
#[path = "route_acks_tests.rs"]
mod tests;
