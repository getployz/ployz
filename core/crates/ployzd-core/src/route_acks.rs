use std::{
    collections::{BTreeMap, BTreeSet},
    net::{IpAddr, SocketAddr},
};

use ployz_core::{
    MACHINE_API_PORT, Machine, MachineId, MachineName, ManagementAddress, MembershipEvidence,
    ResolvedServiceSpec,
};

use crate::{
    corrosion::{AdminClient, Error as CorrosionError, MachineView, ReplicatedObservations},
    live_routes::Proxy,
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Membership {
    required: BTreeMap<MachineId, (MachineName, ManagementAddress)>,
    unnamed: Vec<MachineId>,
    pub down: BTreeSet<MachineId>,
    any_up: bool,
}

impl Membership {
    pub(crate) fn must_ack(&self, spec: &ResolvedServiceSpec) -> bool {
        spec.publishes_hostname() && (!self.complete() || !self.required.is_empty())
    }

    pub(crate) fn complete(&self) -> bool {
        self.any_up && self.unnamed.is_empty()
    }

    pub(crate) fn all_acked(&self, acked: impl Fn(&MachineId) -> bool) -> bool {
        self.complete() && self.required.keys().all(acked)
    }

    pub(crate) fn unacked(&self, acked: impl Fn(&MachineId) -> bool) -> Vec<String> {
        self.required
            .iter()
            .filter(|(id, _)| !acked(id))
            .map(|(_, (name, _))| name.to_string())
            .chain(
                self.unnamed
                    .iter()
                    .filter(|id| !acked(id))
                    .map(ToString::to_string),
            )
            .collect()
    }

    /// The route read lists unreachable and partly observed Machines too.
    /// A complete list can still lack a live Machine to confirm a retirement.
    #[must_use]
    pub fn roster(&self) -> (BTreeSet<MachineId>, bool) {
        let ids = self.required.keys().chain(&self.unnamed).chain(&self.down);
        (ids.copied().collect(), self.unnamed.is_empty())
    }

    #[must_use]
    pub fn proxies(&self) -> Vec<Proxy> {
        self.required
            .iter()
            .map(|(id, (_, address))| Proxy {
                id: *id,
                address: SocketAddr::new(IpAddr::V6(address.0), MACHINE_API_PORT),
            })
            .collect()
    }
}

pub(crate) async fn sample_ackers(
    machines: &ReplicatedObservations<Machine, MachineId>,
    disabled: &BTreeSet<MachineId>,
    local: &MachineId,
    admin: &AdminClient,
) -> Membership {
    let states = admin
        .sample_membership()
        .await
        .inspect_err(|error| {
            tracing::warn!(
                error = %ployz_core::error_chain::inline(error),
                "membership sample failed; every Machine must ack"
            );
        })
        .ok();
    required_ackers(machines, disabled, local, states.as_ref())
}

pub async fn load_down(
    machines: &MachineView,
    admin: &AdminClient,
    local: &MachineId,
) -> Result<BTreeSet<MachineId>, CorrosionError> {
    let machines = machines.snapshot()?;
    let states = admin.sample_membership().await?;
    Ok(reported_down_at(
        machines
            .observations
            .iter()
            .map(|machine| (machine.id, machine.management_address())),
        local,
        &states,
    ))
}

pub(crate) fn reported_down_at(
    addresses: impl IntoIterator<Item = (MachineId, ManagementAddress)>,
    local: &MachineId,
    states: &BTreeMap<ManagementAddress, MembershipEvidence>,
) -> BTreeSet<MachineId> {
    addresses
        .into_iter()
        .filter(|(machine, address)| reported_down(machine, *address, local, Some(states)))
        .map(|(machine, _)| machine)
        .collect()
}

#[must_use]
pub fn required_ackers(
    machines: &ReplicatedObservations<Machine, MachineId>,
    disabled: &BTreeSet<MachineId>,
    local: &MachineId,
    states: Option<&BTreeMap<ManagementAddress, MembershipEvidence>>,
) -> Membership {
    let mut membership = Membership {
        unnamed: machines.incomplete_ids.clone(),
        required: BTreeMap::new(),
        down: BTreeSet::new(),
        any_up: false,
    };
    for machine in &machines.observations {
        let id = machine.id;
        let address = machine.management_address();
        if reported_down(&id, address, local, states) {
            membership.down.insert(id);
            continue;
        }
        membership.any_up = true;
        if machine.accepts_ingress || !disabled.contains(&id) {
            membership
                .required
                .insert(id, (machine.name.clone(), address));
        }
    }
    membership
}

/// Only explicit Down evidence counts: a Machine with no evidence is unknown, not Down.
fn reported_down(
    machine: &MachineId,
    address: ManagementAddress,
    local: &MachineId,
    states: Option<&BTreeMap<ManagementAddress, MembershipEvidence>>,
) -> bool {
    machine != local
        && states.is_some_and(|states| states.get(&address) == Some(&MembershipEvidence::Down))
}

#[cfg(test)]
#[path = "route_acks_tests.rs"]
mod tests;
