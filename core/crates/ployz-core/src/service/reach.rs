//! Which copies of a Service a proxy can reach: the Machines whose private path is lost or
//! unmeasured and the route kept from the last pass, shared by Internal DNS and the Ingress
//! Proxy so both read one fallback.

use std::collections::{BTreeMap, BTreeSet};

use crate::{
    ContainerId, MachineId, ProxyRoutes, ServiceContainer, ServingContainer, authority::Member,
    carried_in_view, proxy_routes, reachable_routes, signed_view,
};

/// One pass's routes: the route a proxy carries and acks, and the copies a client can reach now.
pub struct ReachPass {
    /// The observed copies a proxy may route: [`signed_view`] of them.
    pub view: Vec<ServiceContainer>,
    /// Every copy [`proxy_routes`] keeps, which the next pass carries.
    pub routes: ProxyRoutes,
    /// `routes` without the copies seen stopped or withdrawn, and without the copies on an
    /// unmeasured Machine while one on a measured Machine remains, for what a proxy dials or
    /// answers.
    pub reachable: ProxyRoutes,
}

/// The Machines whose private path is lost or has no result, and the route a proxy carries
/// between passes.
pub struct Reach {
    local_id: MachineId,
    owners: BTreeMap<MachineId, Member>,
    down: BTreeSet<MachineId>,
    /// No path result: a route stays carried and is stale, but yields to a measured copy.
    unmeasured: BTreeSet<MachineId>,
    /// Kept while no copy of a Service is reachable.
    routed: ProxyRoutes,
}

impl Reach {
    #[must_use]
    pub fn new(local_id: MachineId) -> Self {
        Self {
            local_id,
            owners: BTreeMap::new(),
            down: BTreeSet::new(),
            unmeasured: BTreeSet::new(),
            routed: ProxyRoutes::new(),
        }
    }

    /// Previously loaded copies may only be carried under the same assignment.
    pub fn bind(&mut self, assignments: impl IntoIterator<Item = Member>) {
        let next: BTreeMap<_, _> = assignments
            .into_iter()
            .map(|member| (member.id, member))
            .collect();
        if self.owners == next {
            return;
        }
        for copies in self.routed.values_mut() {
            copies.retain(|copy| {
                let id = &copy.as_observation().machine_id;
                next.get(id)
                    .is_some_and(|member| self.owners.get(id) == Some(member))
            });
        }
        self.owners = next;
    }

    pub fn update_down(&mut self, mut down: BTreeSet<MachineId>) {
        down.remove(&self.local_id);
        self.down = down;
    }

    /// The Machines with no service path result.
    pub fn update_unmeasured(&mut self, mut unmeasured: BTreeSet<MachineId>) {
        unmeasured.remove(&self.local_id);
        self.unmeasured = unmeasured;
    }

    /// The routes the observed `containers` give, carrying the route kept by [`Self::keep`].
    ///
    /// Only a copy admitted signed is routed now or carried from an earlier pass, so an
    /// unsigned copy never stands in for a signed one that is Pending or on a Down Machine.
    /// A stale scan can retain an existing route but cannot introduce a new one, and an
    /// unmeasured Machine's scan counts as stale.
    pub fn pass(
        &self,
        containers: &[ServiceContainer],
        incomplete: &BTreeSet<ContainerId>,
        stale: &BTreeSet<MachineId>,
    ) -> ReachPass {
        let view = signed_view(containers);
        let carried = carried_in_view(&self.routed, &view, incomplete);
        let is_down = |machine: &MachineId| self.down.contains(machine);
        let unmeasured = |machine: &MachineId| self.unmeasured.contains(machine);
        let stale = |machine: &MachineId| stale.contains(machine) || unmeasured(machine);
        let kept: BTreeSet<_> = carried
            .values()
            .flatten()
            .map(|routed| routed.as_observation())
            .filter(|row| stale(&row.machine_id))
            .map(|row| (row.machine_id, row.container_id))
            .collect();
        let eligible = view.iter().filter(|copy| {
            let row = copy.as_observation();
            !stale(&row.machine_id) || kept.contains(&(row.machine_id, row.container_id))
        });
        let routes = proxy_routes(eligible, is_down, &carried);
        let mut reachable = reachable_routes(
            &routes,
            view.iter().map(ServiceContainer::as_observation),
            is_down,
        );
        for copies in reachable.values_mut() {
            let on = |copy: &ServingContainer| copy.as_observation().machine_id;
            if copies
                .iter()
                .any(|copy| !unmeasured(&on(copy)) && !is_down(&on(copy)))
            {
                copies.retain(|copy| !unmeasured(&on(copy)));
            }
        }
        ReachPass {
            view,
            routes,
            reachable,
        }
    }

    /// Carry `routes` into the next pass.
    pub fn keep(&mut self, routes: ProxyRoutes) {
        self.routed = routes;
    }
}
