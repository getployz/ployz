use std::collections::BTreeSet;

use ployz_core::{ContainerId, Routed, RoutesRead};

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PlannedCopies {
    pub planned_in: BTreeSet<ContainerId>,
    pub retiring: BTreeSet<ContainerId>,
    pub in_snapshot: BTreeSet<ContainerId>,
}

#[must_use]
pub fn fenced_retry_has_nothing_stale(
    read: &RoutesRead,
    planned: &PlannedCopies,
    brought_in: &BTreeSet<ContainerId>,
) -> bool {
    read.complete
        && read
            .routes
            .iter()
            .filter(|(machine, _)| !read.down.contains(*machine))
            .all(|(_, routed)| {
                routed.as_ref().is_some_and(|routed| {
                    if !routed.iter().all(|(copy, routed)| {
                        *routed == Routed::In
                            && (planned.in_snapshot.contains(copy) || brought_in.contains(copy))
                    }) {
                        return false;
                    }
                    let stale: BTreeSet<&ContainerId> = routed
                        .keys()
                        .filter(|copy| {
                            !planned.planned_in.contains(copy) && !brought_in.contains(copy)
                        })
                        .chain(&planned.retiring)
                        .collect();
                    stale.len() <= ployz_core::FENCED_RETIREMENTS
                })
            })
}
