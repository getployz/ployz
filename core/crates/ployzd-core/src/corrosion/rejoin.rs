//! Targeted Corrosion SWIM rejoin when enrolled peers stay absent from membership.
//!
//! During a large join wave, SWIM's `O(log N)` UDP `Alive` broadcasts can drop while
//! WireGuard handshakes are still settling, leaving a small tail of enrolled peers
//! completely absent (`unknown`) from `MembershipStates` until random probing hits them.
//! Calling `{"Cluster": "Rejoin"}` re-announces and pulls active membership from
//! bootstrap peers without waiting minutes for random probing.

use std::{collections::BTreeSet, time::Duration};

use ployz_core::{Machine, MachineId, ManagementAddress};
use tokio_util::sync::CancellationToken;

use super::{AdminClient, MachineView, MembershipStates};

/// Grace period after first observing an unknown peer so normal SWIM gossip
/// propagation completes without issuing a rejoin.
const INITIAL_GRACE: Duration = Duration::from_secs(15);

/// Wait intervals after rejoin attempts 1, 2, and 3 before checking again.
const RETRY_BACKOFF: [Duration; 3] = [
    Duration::from_secs(30),
    Duration::from_secs(60),
    Duration::from_secs(60),
];

/// Periodic check interval when all peers are known or retries are exhausted.
const IDLE_CHECK_INTERVAL: Duration = Duration::from_secs(60);

#[derive(Debug, Default)]
struct RejoinTracker {
    tracked: BTreeSet<ManagementAddress>,
    attempts: usize,
}

#[derive(Debug, Eq, PartialEq)]
enum RejoinDecision {
    Idle,
    GraceWait(Duration),
    Rejoin {
        attempt: usize,
        wait_after: Duration,
    },
    Exhausted,
}

impl RejoinTracker {
    fn observe(&mut self, unknown: BTreeSet<ManagementAddress>) -> RejoinDecision {
        if unknown.is_empty() {
            self.tracked.clear();
            self.attempts = 0;
            return RejoinDecision::Idle;
        }
        if unknown != self.tracked {
            self.tracked = unknown;
            self.attempts = 0;
            return RejoinDecision::GraceWait(INITIAL_GRACE);
        }
        if let Some(&wait_after) = RETRY_BACKOFF.get(self.attempts) {
            self.attempts += 1;
            return RejoinDecision::Rejoin {
                attempt: self.attempts,
                wait_after,
            };
        }
        RejoinDecision::Exhausted
    }
}

/// Enrolled, non-leaving peer addresses absent from Corrosion's `MembershipStates`.
fn unknown_peer_addresses(
    local_id: MachineId,
    machines: &[Machine],
    membership: &MembershipStates,
) -> BTreeSet<ManagementAddress> {
    machines
        .iter()
        .filter(|machine| machine.id != local_id && !machine.runtime.leaving)
        .map(Machine::management_address)
        .filter(|address| !membership.contains_key(address))
        .collect()
}

/// Watch enrolled Machines and ask Corrosion to rejoin SWIM when peers stay absent
/// from `MembershipStates` past the grace period. Stops when `shutdown` is cancelled.
pub async fn rejoin_unknown_peers(
    local_id: MachineId,
    view: MachineView,
    admin: AdminClient,
    shutdown: CancellationToken,
) {
    let mut topology = view.topology();
    let mut tracker = RejoinTracker::default();

    loop {
        let unknown = match view.current() {
            Some(snapshot)
                if snapshot
                    .observations
                    .iter()
                    .any(|machine| machine.id != local_id && !machine.runtime.leaving) =>
            {
                match admin.sample_membership().await {
                    Ok(membership) => {
                        unknown_peer_addresses(local_id, &snapshot.observations, &membership)
                    }
                    Err(error) => {
                        tracing::debug!(
                            error = %ployz_core::error_chain::inline(&error),
                            "SWIM rejoin check skipped: couldn't sample membership"
                        );
                        if !sleep_or_shutdown(INITIAL_GRACE, &shutdown).await {
                            return;
                        }
                        continue;
                    }
                }
            }
            _ => BTreeSet::new(),
        };

        let unknown_count = unknown.len();
        match tracker.observe(unknown) {
            RejoinDecision::Idle | RejoinDecision::Exhausted => {
                tokio::select! {
                    () = shutdown.cancelled() => return,
                    () = tokio::time::sleep(IDLE_CHECK_INTERVAL) => {}
                    changed = topology.changed() => {
                        if changed.is_err() {
                            return;
                        }
                    }
                }
            }
            RejoinDecision::GraceWait(delay) => {
                if !sleep_or_shutdown(delay, &shutdown).await {
                    return;
                }
            }
            RejoinDecision::Rejoin {
                attempt,
                wait_after,
            } => {
                match admin.rejoin().await {
                    Ok(()) => {
                        tracing::info!(
                            unknown_peers = unknown_count,
                            attempt,
                            "requested Corrosion SWIM rejoin for unknown enrolled peers"
                        );
                    }
                    Err(error) => {
                        tracing::debug!(
                            unknown_peers = unknown_count,
                            attempt,
                            error = %ployz_core::error_chain::inline(&error),
                            "Corrosion SWIM rejoin request failed"
                        );
                    }
                }
                if !sleep_or_shutdown(wait_after, &shutdown).await {
                    return;
                }
            }
        }
    }
}

async fn sleep_or_shutdown(delay: Duration, shutdown: &CancellationToken) -> bool {
    tokio::select! {
        () = shutdown.cancelled() => false,
        () = tokio::time::sleep(delay) => true,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use ployz_core::{
        Machine, MachineId, MachineName, MachineRuntime, ManagementAddress, MembershipEvidence,
        WireGuardPublicKey,
    };

    use super::{
        INITIAL_GRACE, RETRY_BACKOFF, RejoinDecision, RejoinTracker, unknown_peer_addresses,
    };

    fn addr(n: u16) -> ManagementAddress {
        ManagementAddress(std::net::Ipv6Addr::new(0xfdcc, 0, 0, 0, 0, 0, 0, n))
    }

    fn machine(byte: u8, leaving: bool) -> Machine {
        Machine {
            labels: Default::default(),
            accepts_builds: true,
            accepts_services: true,
            accepts_ingress: true,
            id: MachineId::random(),
            name: MachineName::parse(format!("node-{byte}")).unwrap(),
            subnet: format!("10.210.{byte}.0/24").parse().unwrap(),
            public_key: WireGuardPublicKey([byte; 32]),
            public_ip: None,
            advertised_endpoints: Vec::new(),
            runtime: MachineRuntime {
                leaving,
                ..MachineRuntime::default()
            },
            join_approval: None,
            build_concurrency: None,
        }
    }

    #[test]
    fn tracker_waits_grace_retries_with_backoff_then_stops() {
        let mut tracker = RejoinTracker::default();
        let unknown = BTreeSet::from([addr(2), addr(3)]);

        assert_eq!(tracker.observe(BTreeSet::new()), RejoinDecision::Idle);
        assert_eq!(
            tracker.observe(unknown.clone()),
            RejoinDecision::GraceWait(INITIAL_GRACE)
        );
        for (index, &expected_wait) in RETRY_BACKOFF.iter().enumerate() {
            assert_eq!(
                tracker.observe(unknown.clone()),
                RejoinDecision::Rejoin {
                    attempt: index + 1,
                    wait_after: expected_wait,
                }
            );
        }
        assert_eq!(tracker.observe(unknown.clone()), RejoinDecision::Exhausted);
        assert_eq!(tracker.observe(unknown), RejoinDecision::Exhausted);
    }

    #[test]
    fn tracker_resets_when_unknown_set_clears_or_changes() {
        let mut tracker = RejoinTracker::default();
        let two = BTreeSet::from([addr(2), addr(3)]);
        let one = BTreeSet::from([addr(3)]);

        assert_eq!(
            tracker.observe(two.clone()),
            RejoinDecision::GraceWait(INITIAL_GRACE)
        );
        assert_eq!(
            tracker.observe(two),
            RejoinDecision::Rejoin {
                attempt: 1,
                wait_after: RETRY_BACKOFF[0],
            }
        );
        // Peer 2 converged; peer 3 remains unknown and starts a fresh grace window.
        assert_eq!(
            tracker.observe(one.clone()),
            RejoinDecision::GraceWait(INITIAL_GRACE)
        );
        assert_eq!(
            tracker.observe(one),
            RejoinDecision::Rejoin {
                attempt: 1,
                wait_after: RETRY_BACKOFF[0],
            }
        );
        // All peers converged; tracker returns to Idle with zero rejoins.
        assert_eq!(tracker.observe(BTreeSet::new()), RejoinDecision::Idle);
    }

    #[test]
    fn unknown_peers_excludes_local_leaving_and_known_membership_states() {
        let local = machine(1, false);
        let up = machine(2, false);
        let down = machine(3, false);
        let leaving = machine(4, true);
        let unknown = machine(5, false);

        let membership = BTreeMap::from([
            (up.management_address(), MembershipEvidence::Up),
            (down.management_address(), MembershipEvidence::Down),
        ]);
        let machines = vec![local.clone(), up, down, leaving, unknown.clone()];

        assert_eq!(
            unknown_peer_addresses(local.id, &machines, &membership),
            BTreeSet::from([unknown.management_address()])
        );
    }
}
