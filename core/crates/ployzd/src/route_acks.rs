//! Which Machines' Ingress Proxies must ack a route change, sampled from the
//! replicated Machine rows and Corrosion membership.

use std::{
    collections::{BTreeMap, BTreeSet},
    io,
};

use ployz_core::{
    Claim, ContainerId, Machine, MachineId, MachineName, ManagementAddress, MembershipEvidence,
    QualifiedService, ResolvedServiceSpec,
};

use crate::corrosion::{
    AdminClient, Error as CorrosionError, IngressRouteRow, MachineView, ReplicatedObservations,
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
    /// Whether a guard judging a copy of `spec` needs every listed proxy's ack.
    pub(crate) fn must_ack(&self, spec: &ResolvedServiceSpec) -> bool {
        *self != Self::NoneMustAck && spec.publishes_hostname()
    }

    pub(crate) fn listed(&self) -> impl Iterator<Item = MachineId> + '_ {
        let (named, unnamed) = match self {
            Self::Known(named) => (Some(named), None),
            Self::Incomplete { named, unnamed } => (Some(named), Some(unnamed)),
            Self::NoneMustAck | Self::Unread => (None, None),
        };
        named
            .into_iter()
            .flat_map(BTreeMap::keys)
            .chain(unnamed.into_iter().flatten())
            .copied()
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

/// The Machines a proxy drops from its routes, the same Down set `ReadRoutes`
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
    let named = up
        .into_iter()
        .filter(|machine| {
            machine.accepts_ingress || !(skips_disabled && disabled.contains(&machine.id))
        })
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
    }
}

pub(crate) fn every_machine_skips_disabled_acks(
    machines: &ReplicatedObservations<Machine, MachineId>,
) -> bool {
    every_machine_advertises(machines, ployz_core::INGRESS_DISABLE_CAPABILITY)
}

pub(crate) fn every_machine_advertises(
    machines: &ReplicatedObservations<Machine, MachineId>,
    capability: &str,
) -> bool {
    machines.incomplete_ids.is_empty()
        && machines
            .observations
            .iter()
            .all(|machine| machine.runtime.claim(capability) == Claim::Advertises)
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

/// Each Machine's route row for one Service, `None` for a row whose containers are unknown.
pub(crate) type Routes = BTreeMap<MachineId, Option<BTreeSet<ContainerId>>>;

fn containers(row: IngressRouteRow) -> Option<BTreeSet<ContainerId>> {
    match row {
        IngressRouteRow::Acked(ack) => Some(ack.containers),
        IngressRouteRow::UnknownContainers => None,
    }
}

pub(crate) fn routed(
    rows: BTreeMap<(MachineId, QualifiedService), IngressRouteRow>,
    service: &QualifiedService,
) -> Routes {
    rows.into_iter()
        .filter(|((_, routed), _)| routed == service)
        .map(|((machine, _), row)| (machine, containers(row)))
        .collect()
}

pub(crate) fn routed_by_service(
    rows: BTreeMap<(MachineId, QualifiedService), IngressRouteRow>,
) -> BTreeMap<QualifiedService, Routes> {
    let mut routed = BTreeMap::<_, Routes>::new();
    for ((machine, service), row) in rows {
        routed
            .entry(service)
            .or_default()
            .insert(machine, containers(row));
    }
    routed
}

#[cfg(test)]
#[path = "route_acks_tests.rs"]
mod tests;
