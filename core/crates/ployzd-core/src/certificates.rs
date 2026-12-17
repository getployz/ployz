//! Certificate renewal timing and hostname checks.

pub(crate) mod issuer;
pub(crate) mod material;
pub mod peer;
pub mod service;

pub use service::{Certificates, Config, Inputs, PublishError, Service};

use futures_util::future::join_all;
use ployz_core::{
    ClusterRoute, ContainerObservation, HeldDoor, HostnameProbe, IngressHost, Machine, MachineId,
    VerifyAnswer,
};
use std::{
    collections::BTreeSet,
    net::{IpAddr, SocketAddr},
    time::{Duration, SystemTime},
};

/// Instant `fraction` of the certificate's own lifetime has elapsed.
#[must_use]
pub(crate) fn renewal_window(
    not_before: SystemTime,
    not_after: SystemTime,
    fraction: f64,
) -> Option<SystemTime> {
    let lifetime = not_after.duration_since(not_before).ok()?;
    if lifetime.is_zero() {
        return None;
    }
    Some(saturating_add(not_before, lifetime.mul_f64(fraction)))
}

/// Jitter in `[0, span)` from the Machine identity.
#[must_use]
pub(crate) fn machine_jitter(machine_id: &MachineId, span: Duration) -> Duration {
    if span.is_zero() {
        return Duration::ZERO;
    }
    let seed = machine_id
        .as_str()
        .as_bytes()
        .iter()
        .fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
            (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
        });
    let nanos = span.as_nanos().saturating_mul(u128::from(seed)) / (u128::from(u64::MAX) + 1);
    Duration::from_nanos(u64::try_from(nanos).unwrap_or(u64::MAX))
}

fn saturating_add(time: SystemTime, duration: Duration) -> SystemTime {
    time.checked_add(duration).unwrap_or(time)
}

/// Addresses the ordering Machine must see the challenge on before validation.
///
/// Direct: the resolved ingress Machines. Via a proxy: every resolved proxy address.
#[must_use]
pub(crate) fn challenge_probe_addresses(
    resolved: &[IpAddr],
    ingress_ips: &BTreeSet<IpAddr>,
    route: ClusterRoute,
) -> Vec<SocketAddr> {
    resolved
        .iter()
        .copied()
        .filter(|address| route == ClusterRoute::ViaProxy || ingress_ips.contains(address))
        .map(|address| SocketAddr::new(address, 80))
        .collect()
}

/// Which Servers hold the Public Door open, from their running door Containers, and
/// which hold it closed for the Tunnel Door. A Server with both, mid-switch, is open.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct DoorStanding {
    pub(crate) public: BTreeSet<MachineId>,
    pub(crate) closed: BTreeSet<MachineId>,
}

pub(crate) fn door_standing(observations: &[ContainerObservation]) -> DoorStanding {
    let mut standing = DoorStanding::default();
    for observation in observations
        .iter()
        .filter(|observation| observation.runtime.may_serve())
    {
        match observation.door() {
            Some(HeldDoor::Public) => {
                standing.public.insert(observation.machine_id);
            }
            Some(HeldDoor::Closed) => {
                standing.closed.insert(observation.machine_id);
            }
            Some(HeldDoor::Tunnel) | None => {}
        }
    }
    standing
        .closed
        .retain(|machine_id| !standing.public.contains(machine_id));
    standing
}

/// The Machines that take part in ordering: every one but those with the Public Door
/// closed, which Let's Encrypt can't reach.
pub(crate) fn ordering_machines<'m>(
    machines: &'m [Machine],
    standing: &'m DoorStanding,
) -> impl Iterator<Item = &'m MachineId> {
    machines
        .iter()
        .map(|machine| &machine.id)
        .filter(|machine_id| !standing.closed.contains(machine_id))
}

fn ingress_challenge_ips(
    machines: &[Machine],
    observations: &[ContainerObservation],
) -> BTreeSet<IpAddr> {
    let ingress: BTreeSet<_> = observations
        .iter()
        .filter(|observation| observation.is_system_ingress() && observation.runtime.may_serve())
        .map(|observation| observation.machine_id)
        .collect();
    let standing = door_standing(observations);
    machines
        .iter()
        .filter(|machine| ingress.contains(&machine.id) && !standing.closed.contains(&machine.id))
        .flat_map(machine_challenge_ips)
        .collect()
}

fn machine_challenge_ips(machine: &Machine) -> impl Iterator<Item = IpAddr> {
    machine.public_ip.into_iter().chain(
        machine
            .advertised_endpoints
            .iter()
            .map(|endpoint| endpoint.0.ip()),
    )
}

/// Fetch the verify path from each address with `hostname` as `Host`, without following redirects.
pub(crate) async fn verify_answers(
    probe: &HostnameProbe,
    hostname: &IngressHost,
    addresses: &[SocketAddr],
) -> Vec<(IpAddr, VerifyAnswer)> {
    join_all(
        addresses
            .iter()
            .map(|address| async move { (address.ip(), probe.answer(hostname, *address).await) }),
    )
    .await
}

#[cfg(test)]
#[path = "certificates_tests.rs"]
mod tests;
