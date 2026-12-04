//! Whether a Deploy may stop a retiring copy without waiting for every proxy to drop it,
//! because a request that reaches its fenced address fails at once and retries another.

use std::collections::BTreeSet;

use ployz_core::{ContainerId, Routed, RoutesRead};

/// The copies of one Service the plan saw, for [`retries_cover`].
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PlannedCopies {
    pub planned_in: BTreeSet<ContainerId>,
    pub retiring: BTreeSet<ContainerId>,
    pub in_snapshot: BTreeSet<ContainerId>,
}

/// Whether every live proxy's routes for the whole Service, read with
/// [`ployz_core::Asked::Every`], leave a fenced retry nothing stale to drain. A proxy
/// unanswered, unknown or maybe routing a copy leaves it something, and so does one routing
/// a copy the plan never saw, whose address no one fences.
#[must_use]
pub fn retries_cover(
    read: &RoutesRead,
    planned: &PlannedCopies,
    brought_in: &BTreeSet<ContainerId>,
) -> bool {
    read.complete
        && read.routes.values().all(|routed| {
            routed.as_ref().is_some_and(|routed| {
                if !routed.iter().all(|(copy, routed)| {
                    *routed == Routed::In
                        && (planned.in_snapshot.contains(copy) || brought_in.contains(copy))
                }) {
                    return false;
                }
                let stale: BTreeSet<&ContainerId> = routed
                    .keys()
                    .filter(|copy| !planned.planned_in.contains(copy) && !brought_in.contains(copy))
                    .chain(&planned.retiring)
                    .collect();
                stale.len() <= ployz_core::FENCED_RETIREMENTS
            })
        })
}
