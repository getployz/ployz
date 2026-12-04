//! Which Machines' Ingress Proxies must ack a route change, sampled from the
//! replicated Machine rows and Corrosion membership.

use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    net::{IpAddr, SocketAddr},
};

use ployz_core::{
    Claim, MACHINE_API_PORT, Machine, MachineId, MachineName, ManagementAddress,
    MembershipEvidence, ResolvedServiceSpec,
};

use crate::{
    corrosion::{AdminClient, Error as CorrosionError, MachineView, ReplicatedObservations},
    live_routes::Proxy,
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Ackers {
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

/// One round's membership: the Machines that must ack, and the Machines the
/// sample reported Down, whose ingress routes no longer count.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Membership {
    pub(crate) ackers: Ackers,
    pub(crate) down: BTreeSet<MachineId>,
    /// Where each named acker's Machine API listens.
    pub(crate) addresses: BTreeMap<MachineId, ManagementAddress>,
}

impl Membership {
    /// The named ackers' proxies, to read their live routes.
    pub(crate) fn proxies(&self) -> Vec<Proxy> {
        self.addresses
            .iter()
            .map(|(id, address)| Proxy {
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

/// The Machines a proxy drops from its routes, the same Down set `ReadLiveRoutes`
/// and the LastIn guard read.
pub(crate) async fn load_down(
    machines: &MachineView,
    admin: &AdminClient,
    local: &MachineId,
) -> Result<BTreeSet<MachineId>, CorrosionError> {
    let machines = machines.current().ok_or_else(|| {
        CorrosionError::Io(io::Error::new(
            io::ErrorKind::NotConnected,
            "the Machine view has not observed the store yet",
        ))
    })?;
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

pub(crate) fn required_ackers(
    machines: &ReplicatedObservations<Machine, MachineId>,
    disabled: &BTreeSet<MachineId>,
    local: &MachineId,
    states: Option<&BTreeMap<ManagementAddress, MembershipEvidence>>,
) -> Membership {
    let (down, up): (Vec<&Machine>, Vec<&Machine>) =
        machines.observations.iter().partition(|machine| {
            reported_down(&machine.id, machine.management_address(), local, states)
        });
    let any_up = !up.is_empty();
    let skips_disabled = every_machine_skips_disabled_acks(machines);
    let acking = up
        .into_iter()
        .filter(|machine| {
            machine.accepts_ingress || !(skips_disabled && disabled.contains(&machine.id))
        })
        .collect::<Vec<_>>();
    let addresses = acking
        .iter()
        .map(|machine| (machine.id, machine.management_address()))
        .collect();
    let named = acking
        .into_iter()
        .map(|machine| (machine.id, machine.name.clone()))
        .collect::<BTreeMap<_, _>>();
    let ackers = if !machines.incomplete_ids.is_empty() {
        Ackers::Incomplete {
            named,
            unnamed: machines.incomplete_ids.clone(),
        }
    } else if named.is_empty() && any_up {
        Ackers::NoneMustAck
    } else {
        Ackers::Known(named)
    };
    Membership {
        ackers,
        down: down.into_iter().map(|machine| machine.id).collect(),
        addresses,
    }
}

pub(crate) fn every_machine_skips_disabled_acks(
    machines: &ReplicatedObservations<Machine, MachineId>,
) -> bool {
    machines.incomplete_ids.is_empty()
        && machines.observations.iter().all(|machine| {
            machine
                .runtime
                .claim(ployz_core::INGRESS_DISABLE_CAPABILITY)
                == Claim::Advertises
        })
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
