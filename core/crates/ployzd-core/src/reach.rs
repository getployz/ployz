//! Which copies of a Service a proxy can reach: the Machines whose private path is lost and
//! the route kept from the last pass, shared by Internal DNS and the Ingress Proxy so both
//! read one fallback.

use std::collections::BTreeSet;

use ployz_core::{
    ContainerId, MachineId, ProxyRoutes, ServiceContainer, carried_in_view, proxy_routes,
    reachable_routes, signed_view,
};

/// One pass's routes: the route a proxy carries and acks, and the copies a client can reach now.
pub struct ReachPass {
    /// The observed copies a proxy may route: [`signed_view`] of them.
    pub view: Vec<ServiceContainer>,
    /// Every copy [`proxy_routes`] keeps, which the next pass carries.
    pub routes: ProxyRoutes,
    /// `routes` without the copies seen stopped or withdrawn, for what a proxy dials or answers.
    pub reachable: ProxyRoutes,
}

/// The Machines whose private path is lost, and the route a proxy carries between passes.
pub struct Reach {
    local_id: MachineId,
    down: BTreeSet<MachineId>,
    /// Kept while no copy of a Service is reachable.
    routed: ProxyRoutes,
}

impl Reach {
    #[must_use]
    pub fn new(local_id: MachineId) -> Self {
        Self {
            local_id,
            down: BTreeSet::new(),
            routed: ProxyRoutes::new(),
        }
    }

    pub fn update_down(&mut self, mut down: BTreeSet<MachineId>) {
        down.remove(&self.local_id);
        self.down = down;
    }

    /// The routes the observed `containers` give, carrying the route kept by [`Self::keep`].
    ///
    /// Only a copy admitted signed is routed now or carried from an earlier pass, so an
    /// unsigned copy never stands in for a signed one that is Pending or on a Down Machine.
    /// A stale scan can retain an existing route but cannot introduce a new one.
    pub fn pass(
        &self,
        containers: &[ServiceContainer],
        incomplete: &BTreeSet<ContainerId>,
        stale: &BTreeSet<MachineId>,
    ) -> ReachPass {
        let view = signed_view(containers);
        let carried = carried_in_view(&self.routed, &view, incomplete);
        let is_down = |machine: &MachineId| self.down.contains(machine);
        let kept: BTreeSet<_> = carried
            .values()
            .flatten()
            .map(|routed| routed.as_observation())
            .filter(|row| stale.contains(&row.machine_id))
            .map(|row| (row.machine_id, row.container_id))
            .collect();
        let eligible = view.iter().filter(|copy| {
            let row = copy.as_observation();
            !stale.contains(&row.machine_id) || kept.contains(&(row.machine_id, row.container_id))
        });
        let routes = proxy_routes(eligible, is_down, &carried);
        let reachable = reachable_routes(
            &routes,
            view.iter().map(ServiceContainer::as_observation),
            is_down,
        );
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
