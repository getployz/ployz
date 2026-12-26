//! Machine placement and replacement planning.

use std::collections::{BTreeMap, BTreeSet};

use ployz_core::{
    AnonymousVolumes, ContainerId, ContainerObservation, CopyRotation, HookContainer, HostBind,
    MachineId, Namespace, PortPublication, Region, RegionWait, ReplicaRowSpec,
    RequestedServiceSpec, ResolvedServiceSpec, ResolvedUpdateConfig, ServiceContainer, ServiceId,
    ServiceMode, ServiceName, ServiceObservation, SpecChange, UPDATE_CONTAINER_LIMITS_CAPABILITY,
    UPDATE_CONTAINER_PLACEMENT_CAPABILITY, UPDATE_CONTAINER_REPLICAS_CAPABILITY, UpdateOrder,
    compare_observed,
};

use super::capacity::{CapacityBudget, EndpointDemand, EndpointOperation};
use super::volumes::VolumePlacement;
use super::{DeployOperation, PlanError, PlanOptions, ReplacementOperation};
use ployz_core::{ContainerUpdateOperation, InPlaceChange, PlacementAdmission, admit_placement};

#[derive(Clone)]
pub(super) struct PlacementState<'unasked> {
    unobserved: BTreeMap<MachineId, ployz_core::MachineObservation>,
    /// The copies this Deploy has placed on each Machine so far, across Services.
    occupancy: BTreeMap<MachineId, usize>,
    capacity: CapacityBudget<'unasked>,
    sockets: HostSockets,
    reservations: BTreeMap<ServiceName, ReplicatedReservation>,
    updaters: InPlaceUpdaters,
    hosts: BTreeMap<ServiceName, BTreeSet<MachineId>>,
    shared: BTreeMap<ServiceName, Vec<ployz_core::DeployWarning>>,
}

/// Shared Docker Volume trials own their budget and commit only accepted anchors.
pub(super) struct PlacementReservations<'unasked> {
    capacity: CapacityBudget<'unasked>,
    sockets: HostSockets,
    reservations: BTreeMap<ServiceName, ReplicatedReservation>,
    updaters: InPlaceUpdaters,
}

impl<'unasked> PlacementReservations<'unasked> {
    pub(super) fn new(
        snapshot: &super::DeploySnapshot,
        unasked_weighed: &'unasked std::cell::RefCell<BTreeSet<MachineId>>,
    ) -> Self {
        Self {
            capacity: CapacityBudget::from_snapshot(snapshot, unasked_weighed),
            sockets: HostSockets::from_snapshot(snapshot),
            reservations: BTreeMap::new(),
            updaters: InPlaceUpdaters::from_snapshot(snapshot),
        }
    }

    pub(super) fn reserve_on<'spec>(
        &mut self,
        machine_id: MachineId,
        requested: impl Iterator<Item = &'spec RequestedServiceSpec>,
        observed: &[ServiceObservation],
        options: &PlanOptions,
    ) -> Result<(), PlanError> {
        let mut budget = (self.capacity.clone(), self.sockets.clone());
        let reservations = requested
            .map(|spec| {
                let observed = ployz_core::service_for_name(observed, &spec.name)
                    .ok()
                    .flatten();
                reserve_replicated_service_demand(
                    &mut budget,
                    spec,
                    observed,
                    machine_id,
                    options,
                    &self.updaters,
                )
                .map(|reservation| (spec.name.clone(), reservation))
            })
            .collect::<Result<Vec<_>, _>>()?;
        (self.capacity, self.sockets) = budget;
        self.reservations.extend(reservations);
        Ok(())
    }

    pub(super) fn into_placement(
        self,
        snapshot: &super::DeploySnapshot,
        namespace: &Namespace,
    ) -> PlacementState<'unasked> {
        PlacementState {
            unobserved: snapshot
                .machines
                .iter()
                .filter(|machine| {
                    matches!(
                        machine.membership_evidence,
                        Some(ployz_core::MembershipEvidence::Unrecognized { .. })
                    ) || matches!(
                        machine.membership,
                        ployz_core::MembershipObservation::Unknown
                            | ployz_core::MembershipObservation::Conflict
                            | ployz_core::MembershipObservation::Unrecognized(_)
                    )
                })
                .map(|machine| (machine.machine.id, machine.clone()))
                .collect(),
            occupancy: BTreeMap::new(),
            capacity: self.capacity,
            // Socket effects are applied in Deploy order, including unreserved Services.
            sockets: HostSockets::from_snapshot(snapshot),
            reservations: self.reservations,
            updaters: self.updaters,
            hosts: hosts(&snapshot.services_in(namespace)),
            shared: BTreeMap::new(),
        }
    }
}

pub fn hosts<'c>(
    services: impl IntoIterator<Item = &'c ServiceObservation>,
) -> BTreeMap<ServiceName, BTreeSet<MachineId>> {
    let mut hosts = BTreeMap::<ServiceName, BTreeSet<MachineId>>::new();
    for service in services {
        let running = service
            .containers
            .iter()
            .map(ServiceContainer::as_observation)
            .filter(|copy| super::super::is_active_runtime(&copy.runtime))
            .collect::<Vec<_>>();
        // Under its Service's name, and under each name a rename left a copy routing.
        let names = std::iter::once(service.identity.name.clone())
            .chain(running.iter().map(|copy| copy.service_name().clone()))
            .collect::<BTreeSet<_>>();
        for name in names {
            hosts
                .entry(name)
                .or_default()
                .extend(running.iter().map(|copy| copy.machine_id));
        }
    }
    hosts
}

#[derive(Default)]
pub struct Steer {
    pub preferred: BTreeSet<MachineId>,
    pub avoided: BTreeSet<MachineId>,
}

impl Steer {
    pub fn rank(&self, machine: &MachineId) -> (bool, std::cmp::Reverse<bool>) {
        (
            self.avoided.contains(machine),
            std::cmp::Reverse(self.preferred.contains(machine)),
        )
    }

    fn is_empty(&self) -> bool {
        self.preferred.is_empty() && self.avoided.is_empty()
    }

    pub fn of<'m>(
        requested: &RequestedServiceSpec,
        machines: impl IntoIterator<Item = &'m ployz_core::Machine>,
        hosts: &BTreeMap<ServiceName, BTreeSet<MachineId>>,
    ) -> Self {
        let Some(preferences) = &requested.preferences else {
            return Self::default();
        };
        let mut steer = Self::default();
        for machine in machines {
            let runs = |service: &ServiceName| {
                hosts
                    .get(service)
                    .is_some_and(|on| on.contains(&machine.id))
            };
            if let Some(prefer) = &preferences.prefer
                && prefer.names(machine, runs)
            {
                steer.preferred.insert(machine.id);
            }
            if let Some(avoid) = &preferences.avoid
                && avoid.names(machine, runs)
            {
                steer.avoided.insert(machine.id);
            }
        }
        steer
    }
}

impl PlacementState<'_> {
    pub(super) fn can_update_in_place(
        &self,
        service_id: ServiceId,
        current: &[ServiceContainer],
        requested: &RequestedServiceSpec,
        options: &PlanOptions,
    ) -> bool {
        self.updaters
            .can_update(service_id, current, requested, options)
    }

    /// Whether this Deploy keeps `container` running: as it is, or changed in place.
    pub(super) fn keeps_container(
        container: &ServiceContainer,
        requested: &RequestedServiceSpec,
        options: &PlanOptions,
        landing: Landing,
    ) -> bool {
        container_fate(container, requested, options, landing) != ContainerFate::Replace
    }

    pub(super) fn capacity_fits(&self, machine_id: &MachineId, count: u64) -> bool {
        self.capacity.fits(machine_id, count)
    }

    pub(super) fn take_reservation(
        &mut self,
        service: &ServiceName,
    ) -> Option<ReplicatedReservation> {
        self.reservations.remove(service)
    }

    /// Cancel `service`'s shared reservation and restore the endpoints it committed. The old
    /// hooks it counted as free stay in use: a Service this Deploy does not attempt keeps them.
    pub(super) fn release(&mut self, service: &ServiceName) {
        self.shared.remove(service);
        let Some(reservation) = self.reservations.remove(service) else {
            return;
        };
        for choice in &reservation.choices {
            if matches!(
                choice.action,
                ReplicaAction::Create | ReplicaAction::Replace { .. }
            ) {
                self.capacity.release(&choice.machine_id);
            }
        }
        if let Some(machine_id) = reservation.hook_machine {
            self.capacity.release(&machine_id);
        }
        for machine_id in &reservation.credited_hooks {
            self.capacity.take(machine_id);
        }
    }

    pub(super) fn capacity_error_for<'a>(
        &self,
        machine_ids: impl IntoIterator<Item = &'a MachineId>,
    ) -> PlanError {
        self.capacity.error_for(machine_ids)
    }

    pub(super) fn release_hooks(&mut self, hooks: &[HookContainer]) {
        release_hooks(&mut self.capacity, hooks);
    }

    pub(super) fn steer(
        &self,
        requested: &RequestedServiceSpec,
        machines: &[&ployz_core::MachineObservation],
    ) -> Steer {
        Steer::of(
            requested,
            machines.iter().map(|machine| &machine.machine),
            &self.hosts,
        )
    }

    pub(super) fn shared(&self) -> impl Iterator<Item = &ployz_core::DeployWarning> {
        self.shared.values().flatten()
    }
}

/// Snapshot-local claims, retained per owner so releasing one Container never
/// releases another Container's overlapping publication. Hooks bind no ports.
#[derive(Clone)]
struct HostSockets {
    claims: Vec<(MachineId, Option<ContainerId>, Vec<PortPublication>)>,
}

impl HostSockets {
    pub(super) fn from_snapshot(snapshot: &super::DeploySnapshot) -> Self {
        Self {
            claims: snapshot
                .containers
                .iter()
                .filter(|container| {
                    container.kind == ployz_core::ContainerKind::ServiceContainer
                        && super::super::is_active_runtime(&container.runtime)
                })
                .map(|container| {
                    (
                        container.machine_id,
                        Some(container.container_id),
                        container.resolved_spec.ports.clone(),
                    )
                })
                .collect(),
        }
    }

    fn release(&mut self, machine: MachineId, container: ContainerId) {
        self.claims.retain(|(owner_machine, owner, _)| {
            *owner_machine != machine || *owner != Some(container)
        });
    }

    fn fits(
        &self,
        machine: MachineId,
        requested: &RequestedServiceSpec,
        existing: Option<&ServiceContainer>,
        operation: EndpointOperation,
        pre_stops: &[ContainerId],
    ) -> bool {
        if operation.keeps_container() {
            return true;
        }
        let released = existing
            .filter(|container| determine_update_order(Some(container), requested).stops_first())
            .map(|container| container.as_observation().container_id);
        // ponytail: linear claim scan; index by Machine/socket if large Deploys make this costly.
        !self.claims.iter().any(|(owner_machine, owner, ports)| {
            *owner_machine == machine
                && (released.is_none() || *owner != released)
                && !owner.is_some_and(|owner| pre_stops.contains(&owner))
                && ports.iter().any(|old| {
                    requested
                        .ports
                        .iter()
                        .any(|new| host_ports_conflict(old, new))
                })
        })
    }

    fn admit(
        &mut self,
        machine: MachineId,
        requested: &RequestedServiceSpec,
        existing: Option<&ServiceContainer>,
        operation: EndpointOperation,
    ) -> Result<(), PlanError> {
        if !self.fits(machine, requested, existing, operation, &[]) {
            return Err(socket_error(requested));
        }
        if !operation.keeps_container() {
            if let Some(container) = existing {
                self.release(machine, container.as_observation().container_id);
            }
            self.claims.push((machine, None, requested.ports.clone()));
        }
        Ok(())
    }
}

/// Whether `machine` has none of `requested`'s host ports taken.
pub(super) fn fits_host_ports(
    snapshot: &super::DeploySnapshot,
    machine: MachineId,
    requested: &RequestedServiceSpec,
) -> bool {
    HostSockets::from_snapshot(snapshot).fits(
        machine,
        requested,
        None,
        EndpointOperation::Create,
        &[],
    )
}

fn socket_error(requested: &RequestedServiceSpec) -> PlanError {
    PlanError::HostPortConflict {
        service: requested.name.clone(),
    }
}

pub(super) fn validate_host_ports(requested: &RequestedServiceSpec) -> Result<(), PlanError> {
    for (index, port) in requested.ports.iter().enumerate() {
        if requested
            .ports
            .iter()
            .skip(index + 1)
            .any(|other| host_ports_conflict(port, other))
        {
            return Err(PlanError::ConflictingHostPublications {
                service: requested.name.clone(),
            });
        }
    }
    Ok(())
}

pub(super) struct GlobalPlacement<'placement> {
    pub(super) service_id: &'placement ServiceId,
    pub(super) current: &'placement [ServiceContainer],
    pub(super) hooks: &'placement [HookContainer],
    pub(super) volumes: VolumePlacement<'placement>,
    pub(super) landing: Landing,
}

pub(super) fn plan_global(
    target: GlobalPlacement<'_>,
    placement: &mut PlacementState,
    options: &PlanOptions,
) -> Result<(Vec<DeployOperation>, Option<MachineId>), PlanError> {
    let GlobalPlacement {
        service_id,
        current,
        hooks,
        volumes,
        landing,
    } = target;
    let (requested, machines) = volumes.into_parts();
    let endpoint_demand = EndpointDemand::for_operation;
    let endpoint_operation =
        |machine_id| global_endpoint_operation(current, machine_id, requested, options, landing);
    let has_changes = machines
        .iter()
        .any(|machine| !endpoint_operation(machine.machine.id).keeps_container());
    if requested.pre_deploy.is_some() && has_changes {
        release_hooks(&mut placement.capacity, hooks);
    }
    let capacity_error = placement
        .capacity
        .error_for(machines.iter().filter_map(|machine| {
            (!endpoint_operation(machine.machine.id).keeps_container())
                .then_some(&machine.machine.id)
        }));
    let emitter = ReplicaEmitter {
        service_id,
        requested,
        options,
        updaters: &placement.updaters,
    };
    let mut used = BTreeSet::new();
    let mut operations = Vec::new();
    let hook_machine = requested.pre_deploy.as_ref().and_then(|_| {
        machines.iter().find_map(|machine| {
            let operation = endpoint_operation(machine.machine.id);
            (!operation.keeps_container()
                && placement
                    .capacity
                    .fits_demand(&machine.machine.id, endpoint_demand(operation, true)))
            .then_some(machine.machine.id)
        })
    });
    if requested.pre_deploy.is_some() && hook_machine.is_none() && has_changes {
        return Err(capacity_error);
    }

    for machine in machines {
        let machine_id = machine.machine.id;
        *placement.occupancy.entry(machine_id).or_default() += 1;
        if let Some(kept) = on_machine(current, machine_id)
            .find(|container| is_up_to_date(container, requested, options))
        {
            used.insert(kept.as_observation().container_id);
            continue;
        }

        if let Some((container, change)) = on_machine(current, machine_id).find_map(|container| {
            match container_fate(container, requested, options, landing) {
                ContainerFate::Update(change) => Some((container, change)),
                ContainerFate::Replace | ContainerFate::Keep => None,
            }
        }) {
            used.insert(container.as_observation().container_id);
            emitter.emit(
                &mut placement.sockets,
                &mut operations,
                machine_id,
                Replica::Update(container, change),
            )?;
            continue;
        }

        if let Some(container) = on_machine(current, machine_id)
            .find(|container| reusable_global(container, requested, options))
        {
            used.insert(container.as_observation().container_id);
            emitter.emit(
                &mut placement.sockets,
                &mut operations,
                machine_id,
                Replica::Reuse(container),
            )?;
            continue;
        }

        if let Some(container) = on_machine(current, machine_id)
            .filter(|container| replaced_on_machine(container, requested, options))
            .min_by_key(|container| !container.as_observation().runtime.may_serve())
        {
            let observation = container.as_observation();
            let demand =
                endpoint_demand(EndpointOperation::Replace, hook_machine == Some(machine_id));
            if !placement.capacity.reserve(&machine_id, demand) {
                return Err(capacity_error);
            }
            used.insert(observation.container_id);
            let siblings = on_machine(current, machine_id).collect::<Vec<_>>();
            let pre_stops = conflicting_siblings(
                requested,
                Some(container),
                EndpointOperation::Replace,
                &siblings,
            );
            emitter.emit(
                &mut placement.sockets,
                &mut operations,
                machine_id,
                Replica::Replace {
                    old: container,
                    pre_stops,
                },
            )?;
        } else {
            let demand =
                endpoint_demand(EndpointOperation::Create, hook_machine == Some(machine_id));
            if !placement.capacity.reserve(&machine_id, demand) {
                return Err(capacity_error);
            }
            emitter.emit(
                &mut placement.sockets,
                &mut operations,
                machine_id,
                Replica::Create,
            )?;
        }
    }

    remove_unused(&mut operations, requested, current, &used, placement);
    Ok((operations, hook_machine))
}

fn reusable_global(
    container: &ServiceContainer,
    requested: &RequestedServiceSpec,
    options: &PlanOptions,
) -> bool {
    let observation = container.as_observation();
    !options.recreates(&requested.name)
        && !unsigned_for_signed(observation, requested, options)
        && !super::super::is_active_runtime(&observation.runtime)
        && observation.creation_key().is_some()
        && observation.resolved_spec
            == resolve(
                requested,
                observation.service_id(),
                observation.resolved_spec.update.order,
            )
}

fn global_endpoint_operation(
    current: &[ServiceContainer],
    machine_id: MachineId,
    requested: &RequestedServiceSpec,
    options: &PlanOptions,
    landing: Landing,
) -> EndpointOperation {
    if on_machine(current, machine_id).any(|container| {
        is_up_to_date(container, requested, options)
            || reusable_global(container, requested, options)
    }) {
        EndpointOperation::Unchanged
    } else if on_machine(current, machine_id).any(|container| {
        matches!(
            container_fate(container, requested, options, landing),
            ContainerFate::Update(_)
        )
    }) {
        EndpointOperation::Update
    } else if on_machine(current, machine_id)
        .any(|container| replaced_on_machine(container, requested, options))
    {
        EndpointOperation::Replace
    } else {
        EndpointOperation::Create
    }
}

/// Whether a Global deploy replaces `container` on its Machine rather than create beside
/// it: it runs, or it is a copy a signed deploy must not reuse, whose slot a create of the
/// same spec would find taken.
fn replaced_on_machine(
    container: &ServiceContainer,
    requested: &RequestedServiceSpec,
    options: &PlanOptions,
) -> bool {
    let observation = container.as_observation();
    super::super::is_active_runtime(&observation.runtime)
        || unsigned_for_signed(observation, requested, options)
}

/// Whether a signed deploy of `requested` finds a copy its Machine admitted free. That
/// copy keeps no name, so the deploy replaces it with one that does.
/// One from a Machine that doesn't report stays.
fn unsigned_for_signed(
    observation: &ContainerObservation,
    requested: &RequestedServiceSpec,
    options: &PlanOptions,
) -> bool {
    options.signs(&requested.name) && unsigned(observation)
}

fn unsigned(observation: &ContainerObservation) -> bool {
    observation.admission == Some(ployz_core::Admission::Free)
}

fn on_machine(
    current: &[ServiceContainer],
    machine_id: MachineId,
) -> impl Iterator<Item = &ServiceContainer> {
    current
        .iter()
        .filter(move |container| container.as_observation().machine_id == machine_id)
}

pub(super) type Shortfall = BTreeMap<(Region, Option<ReplicaRowSpec>), RegionWait>;

/// A replicated Service's counts by region: the regions that start replicas, and the ones
/// `waiting` because no Server of theirs can take one now.
///
/// While a region waits, every count is filled by the replicas on its own region's Servers
/// first. A region that starts starts only what those don't fill. A waiting region still
/// short takes replicas no other region needs, past their region's count or on a Server in
/// none of the counted regions, those nearest this Deploy's version first. A replica that
/// fills no count is removed. So a Server's label alone neither moves nor removes a replica
/// while a region waits, and a replica kept in a waiting region's place goes once that
/// region starts its own.
pub(super) struct Spread<'a> {
    requested: &'a RequestedServiceSpec,
    /// Whether this Deploy signs the Service, so a copy admitted unsigned is outdated.
    signed: bool,
    regions: Vec<RegionShare>,
    waiting: Vec<RegionShare>,
}

/// How near a Container in a waiting region is to the replica this Deploy asks for,
/// from the furthest.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Standing {
    NotServing,
    Outdated,
    Settled,
}

pub(super) struct RegionShare {
    pub(super) region: Region,
    pub(super) row: Option<ReplicaRowSpec>,
    pub(super) spec: RequestedServiceSpec,
    count: usize,
    labelled: BTreeSet<MachineId>,
}

impl<'a> Spread<'a> {
    pub(super) fn of(
        requested: &'a RequestedServiceSpec,
        snapshot: &super::DeploySnapshot,
        options: &PlanOptions,
    ) -> Self {
        let replicated = matches!(requested.mode, ServiceMode::Replicated { .. });
        let labelled = |matches: &dyn Fn(&ployz_core::Machine) -> bool| {
            snapshot
                .machines
                .iter()
                .filter(|machine| matches(&machine.machine))
                .map(|machine| machine.machine.id)
                .collect()
        };
        let regions = if requested.rows.is_empty() {
            requested
                .regions
                .iter()
                .filter(|_| replicated)
                .map(|(region, count)| RegionShare {
                    region: region.clone(),
                    row: None,
                    spec: requested.held_to(region),
                    count: count.get() as usize,
                    labelled: labelled(&|machine| Region::of(machine) == *region),
                })
                .collect()
        } else {
            requested
                .rows
                .iter()
                .filter(|_| replicated)
                .map(|row| RegionShare {
                    region: row.region.clone(),
                    row: Some(row.clone()),
                    spec: requested.held_to_row(row),
                    count: row.count.get() as usize,
                    labelled: labelled(&|machine| row.admits(machine)),
                })
                .collect()
        };
        Self {
            requested,
            signed: options.signs(&requested.name),
            regions,
            waiting: Vec::new(),
        }
    }

    fn anywhere(requested: &'a RequestedServiceSpec, options: &PlanOptions) -> Self {
        Self {
            requested,
            signed: options.signs(&requested.name),
            regions: Vec::new(),
            waiting: Vec::new(),
        }
    }

    pub(super) fn wait_for(&mut self, away: &[super::RegionAway]) {
        let (waiting, starting) = std::mem::take(&mut self.regions)
            .into_iter()
            .partition(|share| away.iter().any(|away| share.is(away)));
        self.regions = starting;
        self.waiting = waiting;
    }

    /// The waiting regions' part of the rule on [`Spread`], `placed` being the Containers
    /// the regions that start already keep or stop: the Containers they keep as they are,
    /// and what each is still short of on its own Servers. A replica it keeps on the old
    /// version, there or in its place elsewhere, is outdated; the rest of what it is short
    /// of waits.
    fn hold(
        &self,
        current: &[ServiceContainer],
        placed: &BTreeSet<ContainerId>,
    ) -> (BTreeSet<ContainerId>, Shortfall) {
        let mut nearest = current
            .iter()
            .map(ServiceContainer::as_observation)
            .map(|observation| (self.standing(observation), observation))
            .collect::<Vec<_>>();
        nearest.sort_by_key(|(standing, _)| std::cmp::Reverse(*standing));
        let candidates = nearest
            .iter()
            .filter(|(standing, observation)| {
                *standing > Standing::NotServing && !placed.contains(&observation.container_id)
            })
            .collect::<Vec<_>>();
        let mut narrowest = (0..self.waiting.len()).collect::<Vec<_>>();
        narrowest.sort_by_key(|share| {
            self.waiting
                .get(*share)
                .map_or(0, |share| share.labelled.len())
        });
        let fits = candidates
            .iter()
            .map(|(_, observation)| {
                narrowest
                    .iter()
                    .copied()
                    .filter(|share| {
                        self.waiting
                            .get(*share)
                            .is_some_and(|share| share.labelled.contains(&observation.machine_id))
                    })
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        let room = self
            .waiting
            .iter()
            .map(|share| share.count)
            .collect::<Vec<_>>();
        let mut kept = BTreeSet::new();
        let mut own = vec![Vec::new(); self.waiting.len()];
        for ((standing, observation), share) in
            candidates.iter().zip(match_copies_to_rows(&fits, &room))
        {
            if let Some(own) = share.and_then(|share| own.get_mut(share)) {
                own.push((*standing, observation.container_id));
                kept.insert(observation.container_id);
            }
        }
        let mut spare = nearest
            .iter()
            .map(|(standing, observation)| (*standing, observation.container_id))
            .filter(|(_, container_id)| {
                !placed.contains(container_id) && !kept.contains(container_id)
            })
            .collect::<Vec<_>>()
            .into_iter();
        let count = |count: usize| u32::try_from(count).unwrap_or(u32::MAX);
        let mut short = BTreeMap::new();
        for (share, own) in self.waiting.iter().zip(own) {
            let in_its_place = spare
                .by_ref()
                .take(share.count - own.len())
                .collect::<Vec<_>>();
            kept.extend(in_its_place.iter().map(|(_, container_id)| *container_id));
            let settled = own
                .iter()
                .filter(|(standing, _)| *standing == Standing::Settled)
                .count();
            let outdated = own
                .iter()
                .chain(&in_its_place)
                .filter(|(standing, _)| *standing == Standing::Outdated)
                .count();
            if settled < share.count {
                let wait = RegionWait {
                    waiting: count(share.count - settled - outdated),
                    outdated: count(outdated),
                };
                short.insert((share.region.clone(), share.row.clone()), wait);
            }
        }
        (kept, short)
    }

    fn standing(&self, observation: &ContainerObservation) -> Standing {
        if !observation.runtime.may_serve() || !serving_rotation(observation) {
            return Standing::NotServing;
        }
        // It stays in its region's place until a signed copy replaces it, which keeps its
        // name.
        if self.signed && unsigned(observation) {
            return Standing::Outdated;
        }
        match compare_observed(observation, self.requested) {
            SpecChange::UpToDate | SpecChange::NeedsPlacementUpdate => Standing::Settled,
            SpecChange::NeedsUpdate | SpecChange::NeedsRecreate => Standing::Outdated,
        }
    }

    pub(super) fn requested(&self) -> &'a RequestedServiceSpec {
        self.requested
    }

    pub(super) fn regions(&self) -> &[RegionShare] {
        &self.regions
    }

    pub(super) fn replicas(&self) -> Option<usize> {
        let ServiceMode::Replicated { replicas } = self.requested.mode else {
            return None;
        };
        Some(if self.regions.is_empty() {
            replicas.get() as usize
        } else {
            self.regions.iter().map(|share| share.count).sum()
        })
    }

    pub(super) fn supplied<'c>(
        &self,
        containers: impl IntoIterator<Item = &'c ServiceContainer>,
    ) -> usize {
        let mut quota = Quota::of(self);
        containers
            .into_iter()
            .filter(|container| quota.take(&container.as_observation().machine_id))
            .count()
    }
}

#[must_use]
pub fn match_copies_to_rows(fits: &[Vec<usize>], room: &[usize]) -> Vec<Option<usize>> {
    let mut row_of = vec![None; fits.len()];
    for copy in 0..fits.len() {
        let mut seen = vec![false; room.len()];
        augment(copy, fits, room, &mut row_of, &mut seen);
    }
    row_of
}

fn augment(
    copy: usize,
    fits: &[Vec<usize>],
    room: &[usize],
    row_of: &mut [Option<usize>],
    seen: &mut [bool],
) -> bool {
    for &row in fits.get(copy).into_iter().flatten() {
        match seen.get_mut(row) {
            Some(seen) if !*seen => *seen = true,
            _ => continue,
        }
        let holders = (0..row_of.len())
            .filter(|other| row_of.get(*other) == Some(&Some(row)))
            .collect::<Vec<_>>();
        if holders.len() < room.get(row).copied().unwrap_or(0)
            || holders
                .into_iter()
                .any(|other| augment(other, fits, room, row_of, seen))
        {
            if let Some(slot) = row_of.get_mut(copy) {
                *slot = Some(row);
            }
            return true;
        }
    }
    false
}

impl RegionShare {
    pub(super) fn is(&self, away: &super::RegionAway) -> bool {
        away.region == self.region && away.row.as_ref().map(|away| &away.row) == self.row.as_ref()
    }
}

struct Quota<'a> {
    spread: &'a Spread<'a>,
    left: Vec<usize>,
}

impl<'a> Quota<'a> {
    fn of(spread: &'a Spread<'a>) -> Self {
        Self {
            spread,
            left: spread.regions.iter().map(|share| share.count).collect(),
        }
    }

    fn narrowest_open_share(&self, machine: &MachineId) -> Option<usize> {
        self.spread
            .regions
            .iter()
            .enumerate()
            .filter(|(index, share)| {
                share.labelled.contains(machine)
                    && self.left.get(*index).is_some_and(|left| *left > 0)
            })
            .min_by_key(|(index, share)| (share.labelled.len(), *index))
            .map(|(index, _)| index)
    }

    fn open(&self, machine: &MachineId) -> bool {
        self.spread.regions.is_empty() || self.narrowest_open_share(machine).is_some()
    }

    fn take(&mut self, machine: &MachineId) -> bool {
        if !self.open(machine) {
            return false;
        }
        if let Some(left) = self
            .narrowest_open_share(machine)
            .and_then(|share| self.left.get_mut(share))
        {
            *left -= 1;
        }
        true
    }
}

pub(super) enum CapacityAdmission {
    Pending { error: PlanError, landing: Landing },
    Reserved { reservation: ReplicatedReservation },
}

#[derive(Clone)]
pub(super) struct ReplicatedReservation {
    choices: Vec<ReplicaChoice>,
    hook_machine: Option<MachineId>,
    /// The Machine of each old hook the reservation counted as free before it was made.
    credited_hooks: Vec<MachineId>,
}

impl ReplicatedReservation {
    fn trial_steps(&self) -> impl Iterator<Item = TrialStep> {
        self.choices
            .iter()
            .filter_map(|choice| match choice.action {
                ReplicaAction::Unchanged(_) => None,
                ReplicaAction::Update(_, change) => Some(TrialStep::Updates(change)),
                ReplicaAction::Replace { .. } => Some(TrialStep::Replaces),
                ReplicaAction::Create => Some(TrialStep::Starts),
            })
    }
}

#[derive(Clone, Copy)]
struct Round {
    holders_only: bool,
    skip_avoided: bool,
}

#[derive(Clone)]
struct ReplicaChoice {
    machine_id: MachineId,
    action: ReplicaAction,
    region_index: Option<usize>,
}

#[derive(Clone)]
enum ReplicaAction {
    Unchanged(ContainerId),
    /// The Container stays and takes the requested change in place.
    Update(ContainerId, InPlaceChange),
    Replace {
        container_id: ContainerId,
        pre_stops: Vec<ContainerId>,
    },
    Create,
}

pub(super) struct ReplicatedPlacement<'a> {
    pub(super) spread: &'a Spread<'a>,
    pub(super) volumes: VolumePlacement<'a>,
    pub(super) admission: CapacityAdmission,
}

pub(super) fn plan_replicated(
    service_id: &ServiceId,
    current: &[ServiceContainer],
    target: ReplicatedPlacement<'_>,
    placement: &mut PlacementState,
    options: &PlanOptions,
) -> Result<(Vec<DeployOperation>, Option<MachineId>, Shortfall), PlanError> {
    let (requested, machines) = target.volumes.into_parts();
    let reservation = match target.admission {
        CapacityAdmission::Reserved { reservation } => reservation,
        CapacityAdmission::Pending { error, landing } => {
            let steer = Steer::of(
                requested,
                machines.iter().map(|machine| &machine.machine),
                &placement.hosts,
            );
            let select = |steer: &Steer, capacity: &mut CapacityBudget| {
                let mut sockets = placement.sockets.clone();
                select_replicated(
                    target.spread,
                    current,
                    machines.iter().map(|machine| machine.machine.id).collect(),
                    (&placement.occupancy, steer),
                    (capacity, &mut sockets),
                    error.clone(),
                    (options, landing),
                )
            };
            let mut trial = placement.capacity.clone();
            match select(&steer, &mut trial) {
                Ok(reservation) => {
                    placement.capacity = trial;
                    reservation
                }
                Err(_) if !steer.is_empty() => select(&Steer::default(), &mut placement.capacity)?,
                Err(error) => return Err(error),
            }
        }
    };
    let by_id = current
        .iter()
        .map(|container| (container.as_observation().container_id, container))
        .collect::<BTreeMap<_, _>>();
    let shared = shared_copies(
        target.spread,
        &machines,
        &reservation.choices,
        &placement.hosts,
    );
    if shared.is_empty() {
        placement.shared.remove(&requested.name);
    } else {
        placement.shared.insert(requested.name.clone(), shared);
    }
    let mut used = BTreeSet::new();
    let mut pre_stopped = BTreeSet::new();
    let mut operations = Vec::new();
    let emitter = ReplicaEmitter {
        service_id,
        requested,
        options,
        updaters: &placement.updaters,
    };
    let observed = |container_id| {
        *by_id
            .get(&container_id)
            .expect("placement choices retain observed Containers")
    };
    for ReplicaChoice {
        machine_id, action, ..
    } in reservation.choices
    {
        *placement.occupancy.entry(machine_id).or_default() += 1;
        placement
            .hosts
            .entry(requested.name.clone())
            .or_default()
            .insert(machine_id);
        let replica = match action {
            ReplicaAction::Unchanged(container_id) => {
                used.insert(container_id);
                let copy = observed(container_id);
                if !placement.updaters.recounts(copy, requested) {
                    continue;
                }
                Replica::Update(copy, InPlaceChange::Placement)
            }
            ReplicaAction::Update(container_id, change) => {
                used.insert(container_id);
                Replica::Update(observed(container_id), change)
            }
            ReplicaAction::Replace {
                container_id,
                pre_stops,
            } => {
                used.insert(container_id);
                pre_stopped.extend(pre_stops.iter().copied());
                Replica::Replace {
                    old: observed(container_id),
                    pre_stops,
                }
            }
            ReplicaAction::Create => Replica::Create,
        };
        emitter.emit(&mut placement.sockets, &mut operations, machine_id, replica)?;
    }
    let placed = used.union(&pre_stopped).copied().collect();
    let (kept, short) = target.spread.hold(current, &placed);
    used.extend(kept);
    remove_unused(&mut operations, requested, current, &used, placement);
    Ok((operations, reservation.hook_machine, short))
}

fn shared_copies(
    spread: &Spread<'_>,
    machines: &[&ployz_core::MachineObservation],
    choices: &[ReplicaChoice],
    hosts: &BTreeMap<ServiceName, BTreeSet<MachineId>>,
) -> Vec<ployz_core::DeployWarning> {
    let requested = spread.requested;
    if requested.rows.is_empty() && requested.preferences.is_none() {
        return Vec::new();
    }
    let steer = Steer::of(
        requested,
        machines.iter().map(|machine| &machine.machine),
        hosts,
    );
    let mut copies = BTreeMap::<(Option<usize>, MachineId), u32>::new();
    for choice in choices {
        *copies
            .entry((choice.region_index, choice.machine_id))
            .or_default() += 1;
    }
    copies
        .iter()
        .filter(|(_, copies)| **copies > 1)
        .filter_map(|((region_index, machine_id), count)| {
            let share = region_index.and_then(|index| spread.regions.get(index));
            let matched =
                |machine: &MachineId| share.is_none_or(|share| share.labelled.contains(machine));
            let left_out = machines
                .iter()
                .map(|machine| machine.machine.id)
                .filter(|other| matched(other) && !copies.keys().any(|(_, taken)| taken == other))
                .collect::<Vec<_>>();
            let why = if !left_out.is_empty()
                && left_out.iter().all(|other| steer.avoided.contains(other))
            {
                ployz_core::SharedBecause::OthersAvoided
            } else {
                ployz_core::SharedBecause::NoOtherServer
            };
            Some(ployz_core::DeployWarning::CopiesShare {
                service: requested.name.clone(),
                row: share.and_then(|share| share.row.clone()).map(Box::new),
                machine: machines
                    .iter()
                    .find(|machine| machine.machine.id == *machine_id)?
                    .machine
                    .name
                    .clone(),
                copies: *count,
                why,
            })
        })
        .collect()
}

/// A replicated Service none of whose regions can start a replica: the removals of the
/// Containers no count needs, and what each region is still short of.
pub(super) fn withdraw(
    spread: &Spread<'_>,
    current: &[ServiceContainer],
    requested: &RequestedServiceSpec,
    placement: &mut PlacementState,
) -> (Vec<DeployOperation>, Shortfall) {
    let (kept, short) = spread.hold(current, &BTreeSet::new());
    let mut operations = Vec::new();
    remove_unused(&mut operations, requested, current, &kept, placement);
    (operations, short)
}

/// The removals of every Container but those that serve `requested` as it is, or none while
/// too few do.
pub(super) fn tidy(
    current: &[ServiceContainer],
    requested: &RequestedServiceSpec,
    options: &PlanOptions,
    placement: &mut PlacementState,
) -> Vec<DeployOperation> {
    let kept: BTreeSet<ContainerId> = (current.iter())
        .filter(|container| is_up_to_date(container, requested, options))
        .map(|container| container.as_observation().container_id)
        .collect();
    let wanted = match requested.mode {
        ServiceMode::Replicated { replicas } => replicas.get() as usize,
        ServiceMode::Global => 1,
    };
    let mut operations = Vec::new();
    if kept.len() >= wanted {
        remove_unused(&mut operations, requested, current, &kept, placement);
    }
    operations
}

/// What one Machine's copy of a Service becomes, as [`ReplicaEmitter::emit`] writes it.
enum Replica<'a> {
    /// The Container stays and takes the requested change in place.
    Update(&'a ServiceContainer, InPlaceChange),
    /// A stopped Container of the requested spec is started again.
    Reuse(&'a ServiceContainer),
    /// A new Container replaces `old`, after `pre_stops` free its host ports.
    Replace {
        old: &'a ServiceContainer,
        pre_stops: Vec<ContainerId>,
    },
    Create,
}

/// Writes the operations of one Machine's copy for both placements of a Service, so the
/// order of its socket claims and its operations is written once.
struct ReplicaEmitter<'a> {
    service_id: &'a ServiceId,
    requested: &'a RequestedServiceSpec,
    options: &'a PlanOptions,
    updaters: &'a InPlaceUpdaters,
}

impl ReplicaEmitter<'_> {
    fn emit(
        &self,
        sockets: &mut HostSockets,
        operations: &mut Vec<DeployOperation>,
        machine_id: MachineId,
        replica: Replica<'_>,
    ) -> Result<(), PlanError> {
        let Self {
            service_id,
            requested,
            options,
            updaters,
        } = self;
        match replica {
            Replica::Update(container, change) => {
                let observation = container.as_observation();
                let spec = match change {
                    InPlaceChange::Limits => resolve(
                        requested,
                        **service_id,
                        determine_update_order(Some(container), requested),
                    ),
                    InPlaceChange::Placement => {
                        updaters.placed_spec(container, **service_id, requested)
                    }
                };
                operations.push(DeployOperation::UpdateContainer(ContainerUpdateOperation {
                    machine_id,
                    container_id: observation.container_id,
                    spec,
                    change,
                }));
            }
            Replica::Reuse(container) => {
                sockets.admit(machine_id, requested, None, EndpointOperation::Create)?;
                operations.push(DeployOperation::RunContainer {
                    machine_id,
                    spec: container.as_observation().resolved_spec.clone(),
                    skip_health_monitor: options.skip_health_monitor,
                });
            }
            Replica::Replace { old, pre_stops } => {
                let running = &old.as_observation().resolved_spec;
                let (had, wants) = (
                    governed_count(running.volume_graph(), &running.container.shared_writes),
                    governed_count(requested.volume_graph(), &requested.container.shared_writes),
                );
                if matches!(requested.mode, ServiceMode::Replicated { .. })
                    && had > 0
                    && wants > 0
                    && had != wants
                {
                    return Err(PlanError::StatefulVolumeCount {
                        service: requested.name.clone(),
                        running: had,
                        wanted: wants,
                    });
                }
                for container_id in pre_stops {
                    sockets.release(machine_id, container_id);
                    operations.push(DeployOperation::StopContainer {
                        machine_id,
                        container_id,
                        purpose: ployz_core::StopContainerPurpose::FreeHostPorts,
                    });
                }
                sockets.admit(machine_id, requested, Some(old), EndpointOperation::Replace)?;
                operations.push(DeployOperation::ReplaceContainer(ReplacementOperation {
                    machine_id,
                    old_container_id: old.as_observation().container_id,
                    spec: resolve(
                        requested,
                        **service_id,
                        determine_update_order(Some(old), requested),
                    ),
                    skip_health_monitor: options.skip_health_monitor,
                    hand_over: None,
                }));
            }
            Replica::Create => {
                sockets.admit(machine_id, requested, None, EndpointOperation::Create)?;
                operations.push(DeployOperation::RunContainer {
                    machine_id,
                    spec: resolve(
                        requested,
                        **service_id,
                        determine_update_order(None, requested),
                    ),
                    skip_health_monitor: options.skip_health_monitor,
                });
            }
        }
        Ok(())
    }
}

/// The same Container selection and admission for ordinary placement and shared Volume trials.
fn select_replicated(
    spread: &Spread<'_>,
    current: &[ServiceContainer],
    mut machines: Vec<MachineId>,
    ranks: (&BTreeMap<MachineId, usize>, &Steer),
    budget: (&mut CapacityBudget, &mut HostSockets),
    capacity_error: PlanError,
    fate: (&PlanOptions, Landing),
) -> Result<ReplicatedReservation, PlanError> {
    let (capacity, sockets) = budget;
    let (options, landing) = fate;
    let (occupancy, steer) = ranks;
    let requested = spread.requested;
    let keeps = |container: &ServiceContainer| {
        container_fate(container, requested, options, landing) != ContainerFate::Replace
    };
    let Some(replicas) = spread.replicas() else {
        return Err(capacity_error);
    };
    let mut by_machine = BTreeMap::<MachineId, Vec<&ServiceContainer>>::new();
    for container in current {
        by_machine
            .entry(container.as_observation().machine_id)
            .or_default()
            .push(container);
    }
    for containers in by_machine.values_mut() {
        containers.sort_by_key(|container| {
            (
                container_fate(container, requested, options, landing),
                container.as_observation().runtime.may_serve(),
            )
        });
    }
    let on_machines = |counts: &dyn Fn(&ServiceContainer) -> bool| {
        spread.supplied(
            machines
                .iter()
                .flat_map(|id| by_machine.get(id).into_iter().flatten().copied())
                .filter(|container| counts(container)),
        )
    };
    let existing = on_machines(&|_| true);
    let up_to_date = on_machines(&|container| keeps(container));
    let required = replicas
        .saturating_sub(existing)
        .saturating_add(usize::from(
            requested.pre_deploy.is_some() && up_to_date < replicas,
        ));
    if !capacity.can_supply_persistent(&machines, required) {
        return Err(capacity_error);
    }
    let bound = stays_put(requested);
    machines.sort_by_key(|id| {
        let containers = by_machine.get(id);
        let up_to_date = containers
            .into_iter()
            .flatten()
            .filter(|container| keeps(container))
            .count();
        let held = if bound {
            containers.map_or(0, Vec::len)
        } else {
            0
        };
        (
            std::cmp::Reverse(up_to_date),
            std::cmp::Reverse(held),
            std::cmp::Reverse(steer.preferred.contains(id)),
            steer.avoided.contains(id),
            occupancy.get(id).copied().unwrap_or(0),
        )
    });
    let mut choices = Vec::new();
    let mut cursor = 0;
    let mut hook_pending = requested.pre_deploy.is_some();
    let mut hook_machine = None;
    let mut quota = Quota::of(spread);
    // While a region waits, a replica goes to a Machine that holds one of the Service's
    // Containers before one that would start it anew.
    let holders: &[bool] = if spread.waiting.is_empty() {
        &[false]
    } else {
        &[true, false]
    };
    let skip_avoided_first: &[bool] = if steer.avoided.is_empty() {
        &[false]
    } else {
        &[true, false]
    };
    let rounds = skip_avoided_first
        .iter()
        .flat_map(|&skip_avoided| {
            holders.iter().map(move |&holders_only| Round {
                holders_only,
                skip_avoided,
            })
        })
        .collect::<Vec<_>>();
    for _ in 0..replicas {
        let mut socket_blocked = false;
        let mut selected = None;
        'machines: for round in &rounds {
            for _ in 0..machines.len() {
                let machine_id = *machines
                    .get(cursor % machines.len())
                    .expect("eligible Machines are non-empty");
                cursor += 1;
                capacity.note_if_unasked(&machine_id);
                if !quota.open(&machine_id) {
                    continue;
                }
                let remaining = by_machine.get(&machine_id).map_or(&[][..], Vec::as_slice);
                if round.holders_only && remaining.is_empty() {
                    continue;
                }
                let existing = remaining.last().copied();
                if round.skip_avoided
                    && steer.avoided.contains(&machine_id)
                    && !existing.is_some_and(|container| bound || keeps(container))
                {
                    continue;
                }
                let operation = replicated_operation(existing, requested, options, landing);
                let pre_stops = conflicting_siblings(requested, existing, operation, remaining);
                if !sockets.fits(machine_id, requested, existing, operation, &pre_stops) {
                    socket_blocked = true;
                    continue;
                }
                let demand = EndpointDemand::for_operation(operation, hook_pending);
                if capacity.reserve(&machine_id, demand) {
                    selected = Some((machine_id, operation, pre_stops, demand));
                    break 'machines;
                }
            }
        }
        let Some((machine_id, operation, pre_stops, demand)) = selected else {
            return Err(if socket_blocked {
                socket_error(requested)
            } else {
                capacity_error
            });
        };
        let share = quota.narrowest_open_share(&machine_id);
        quota.take(&machine_id);
        if demand.uses_hook() {
            hook_pending = false;
            hook_machine = Some(machine_id);
        }
        let remaining = by_machine.entry(machine_id).or_default();
        let existing = remaining.pop();
        for container_id in &pre_stops {
            sockets.release(machine_id, *container_id);
        }
        remaining.retain(|container| !pre_stops.contains(&container.as_observation().container_id));
        sockets.admit(machine_id, requested, existing, operation)?;
        let action = match existing.map(|container| {
            (
                container.as_observation().container_id,
                container_fate(container, requested, options, landing),
            )
        }) {
            Some((container_id, ContainerFate::Keep)) => ReplicaAction::Unchanged(container_id),
            Some((container_id, ContainerFate::Update(change))) => {
                ReplicaAction::Update(container_id, change)
            }
            Some((container_id, ContainerFate::Replace)) => ReplicaAction::Replace {
                container_id,
                pre_stops,
            },
            None => ReplicaAction::Create,
        };
        choices.push(ReplicaChoice {
            machine_id,
            action,
            region_index: share,
        });
    }
    Ok(ReplicatedReservation {
        choices,
        hook_machine,
        credited_hooks: Vec::new(),
    })
}

/// Whether a Service's copies stay on the Machines they run on when replaced: they mount
/// something besides tmpfs, publish a host port, are held by a placement constraint other
/// than their region's, or stop before their replacement starts, which only a replacement
/// on the same Machine does.
fn stays_put(requested: &RequestedServiceSpec) -> bool {
    requested.update.order.is_some_and(UpdateOrder::stops_first)
        || requested
            .placement
            .constraints
            .iter()
            .any(|constraint| Region::required_by(constraint).is_none())
        || requested
            .ports
            .iter()
            .any(|port| matches!(port, PortPublication::Host { .. }))
        || requested.volume_graph().mounted_volumes().any(|volume| {
            !matches!(
                volume.source.kind(),
                ployz_core::RawVolumeSource::Tmpfs { .. }
            )
        })
}

// Only unselected same-Service siblings can be retired to free a replacement's ports.
// Stopping does not release endpoint capacity; removal still happens at the service tail.
fn conflicting_siblings(
    requested: &RequestedServiceSpec,
    existing: Option<&ServiceContainer>,
    operation: EndpointOperation,
    remaining: &[&ServiceContainer],
) -> Vec<ContainerId> {
    let Some(existing) = existing.filter(|_| matches!(operation, EndpointOperation::Replace))
    else {
        return Vec::new();
    };
    remaining
        .iter()
        .filter_map(|container| {
            let observation = container.as_observation();
            (observation.container_id != existing.as_observation().container_id
                && super::super::is_active_runtime(&observation.runtime)
                && observation.resolved_spec.ports.iter().any(|old| {
                    requested
                        .ports
                        .iter()
                        .any(|new| host_ports_conflict(old, new))
                }))
            .then_some(observation.container_id)
        })
        .collect()
}

fn remove_unused(
    operations: &mut Vec<DeployOperation>,
    requested: &RequestedServiceSpec,
    current: &[ServiceContainer],
    used: &BTreeSet<ContainerId>,
    placement: &mut PlacementState,
) {
    // A copy this Deploy replaces is used for its slot, but not kept.
    let replaced: BTreeSet<ContainerId> = operations
        .iter()
        .filter_map(|operation| match operation {
            DeployOperation::ReplaceContainer(replacement) => Some(replacement.old_container_id),
            DeployOperation::PrepareVolumes { .. }
            | DeployOperation::WaitHealthy { .. }
            | DeployOperation::RunContainer { .. }
            | DeployOperation::StopContainer { .. }
            | DeployOperation::RemoveContainer { .. }
            | DeployOperation::UpdateContainer(_)
            | DeployOperation::StopHook { .. }
            | DeployOperation::RunHook { .. }
            | DeployOperation::RemoveVolume { .. } => None,
        })
        .collect();
    let kept = |id: &ContainerId| used.contains(id) && !replaced.contains(id);
    for container in current {
        let observation = container.as_observation();
        let unknown_placement = placement
            .unobserved
            .get(&observation.machine_id)
            .is_some_and(|machine| {
                !matches!(
                    ployz_core::requested_placement_eligibility(
                        requested,
                        &observation.namespace,
                        &machine.machine,
                        machine.storage.as_ref()
                    ),
                    ployz_core::ServicePlacementEligibility::Ineligible(_)
                )
            });
        if !used.contains(&observation.container_id) && !unknown_placement {
            // TODO: placement changes remove now-ineligible containers; there is no
            // deploy-time Machine filter that leaves excluded containers running.
            operations.push(DeployOperation::RemoveContainer {
                machine_id: observation.machine_id,
                container_id: observation.container_id,
                purpose: ployz_core::RemoveContainerPurpose::Rollout,
                // Only a copy this Deploy keeps can have taken this one's place, as one an
                // earlier attempt made to replace it.
                anonymous_volumes: AnonymousVolumes::of(observation, kept),
            });
            placement
                .sockets
                .release(observation.machine_id, observation.container_id);
        }
    }
}

fn is_up_to_date(
    container: &ServiceContainer,
    requested: &RequestedServiceSpec,
    options: &PlanOptions,
) -> bool {
    container_fate(container, requested, options, Landing::Replace) == ContainerFate::Keep
}

/// Machines whose daemon changes a running Container in place, by what it changes.
#[derive(Clone, Default)]
struct InPlaceUpdaters {
    limits: BTreeSet<MachineId>,
    placement: BTreeSet<MachineId>,
    replicas: BTreeSet<MachineId>,
}

impl InPlaceUpdaters {
    fn from_snapshot(snapshot: &super::DeploySnapshot) -> Self {
        let advertising = |capability| {
            snapshot
                .machines
                .iter()
                .filter(|machine| machine.machine.runtime.capabilities.contains(capability))
                .map(|machine| machine.machine.id)
                .collect()
        };
        Self {
            limits: advertising(UPDATE_CONTAINER_LIMITS_CAPABILITY),
            placement: advertising(UPDATE_CONTAINER_PLACEMENT_CAPABILITY),
            replicas: advertising(UPDATE_CONTAINER_REPLICAS_CAPABILITY),
        }
    }

    /// Whether a copy this Deploy keeps says another replica count than `requested` and its
    /// Machine records the new one. An older Machine keeps the old count.
    fn recounts(&self, container: &ServiceContainer, requested: &RequestedServiceSpec) -> bool {
        let observation = container.as_observation();
        observation.resolved_spec.mode != requested.mode
            && self.replicas.contains(&observation.machine_id)
    }

    fn placed_spec(
        &self,
        container: &ServiceContainer,
        service_id: ServiceId,
        requested: &RequestedServiceSpec,
    ) -> ResolvedServiceSpec {
        let stored = &container.as_observation().resolved_spec;
        ResolvedServiceSpec {
            service_id,
            mode: if self.recounts(container, requested) {
                requested.mode.clone()
            } else {
                stored.mode.clone()
            },
            placement: requested.placement.clone(),
            regions: requested.regions.clone(),
            rows: requested.rows.clone(),
            preferences: requested.preferences.clone(),
            ..stored.clone()
        }
    }

    /// Whether every copy of the Service that would take the requested change
    /// in place runs on a Machine whose daemon makes that change, and at least
    /// one would. A new placement also has to pass [`admit_placement`] over the
    /// copy's spec.
    fn can_update(
        &self,
        service_id: ServiceId,
        current: &[ServiceContainer],
        requested: &RequestedServiceSpec,
        options: &PlanOptions,
    ) -> bool {
        let mut any = false;
        for container in current {
            let ContainerFate::Update(change) =
                container_fate(container, requested, options, Landing::InPlace)
            else {
                continue;
            };
            let observation = container.as_observation();
            let updates = match change {
                InPlaceChange::Limits => self.limits.contains(&observation.machine_id),
                InPlaceChange::Placement => {
                    self.placement.contains(&observation.machine_id)
                        && admit_placement(
                            &observation.resolved_spec,
                            &self.placed_spec(container, service_id, requested),
                        ) == Ok(PlacementAdmission::Record)
                }
            };
            if !updates {
                return false;
            }
            any = true;
        }
        any
    }
}

/// How one Deploy lands a change of one Service that a running copy can take
/// in place: new limits, or a new placement its Machine still satisfies.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Landing {
    /// Every serving copy takes the change under its own id.
    InPlace,
    /// New Containers carry the change, as a Deploy without the capability does.
    Replace,
}

/// What one step of an in-place trial does to a copy of the Service.
pub(super) enum TrialStep {
    Replaces,
    Starts,
    Updates(InPlaceChange),
}

impl TrialStep {
    pub(super) fn of(operation: &DeployOperation) -> Option<Self> {
        match operation {
            DeployOperation::ReplaceContainer(_) => Some(Self::Replaces),
            DeployOperation::RunContainer { .. } => Some(Self::Starts),
            DeployOperation::UpdateContainer(update) => Some(Self::Updates(update.change)),
            DeployOperation::PrepareVolumes { .. }
            | DeployOperation::WaitHealthy { .. }
            | DeployOperation::StopContainer { .. }
            | DeployOperation::RemoveContainer { .. }
            | DeployOperation::StopHook { .. }
            | DeployOperation::RunHook { .. }
            | DeployOperation::RemoveVolume { .. } => None,
        }
    }
}

impl Landing {
    /// Plan one Service in place when that trial [stands](Self::stands), else with
    /// replacement, on a budget the abandoned trial never touched.
    pub(super) fn decide<Budget: Clone, Planned>(
        worth_trying: bool,
        budget: &mut Budget,
        mut plan: impl FnMut(&mut Budget, Self) -> Result<Planned, PlanError>,
        stands: impl FnOnce(&Planned) -> bool,
    ) -> Result<Planned, PlanError> {
        if worth_trying {
            let mut trial = budget.clone();
            let planned = plan(&mut trial, Self::InPlace)?;
            if stands(&planned) {
                *budget = trial;
                return Ok(planned);
            }
        }
        plan(budget, Self::Replace)
    }

    /// A new placement stands beside copies that start, so a Service that spreads
    /// or grows keeps the copies it has. New limits do not: a user is told that
    /// every copy takes them on a new Container when the Deploy also starts one.
    ///
    /// A copy updated in place keeps its gen and reads as the new spec, beside
    /// started copies of a newer gen. A Machine coming back sets Out a copy a Deploy
    /// would make anew, or one its Service has more of than it asks for, never a
    /// copy for its gen alone. So a copy whose in-place update missed it keeps
    /// serving on its old limits or placement until the next Deploy.
    pub(super) fn stands(steps: impl IntoIterator<Item = TrialStep>) -> bool {
        let (mut starts, mut new_limits) = (false, false);
        for step in steps {
            match step {
                TrialStep::Replaces => return false,
                TrialStep::Starts => starts = true,
                TrialStep::Updates(InPlaceChange::Limits) => new_limits = true,
                TrialStep::Updates(InPlaceChange::Placement) => {}
            }
        }
        !(starts && new_limits)
    }
}

/// What a Deploy does with one observed Container of the requested Service,
/// ordered from the most to the least work.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
enum ContainerFate {
    Replace,
    Update(InPlaceChange),
    Keep,
}

fn container_fate(
    container: &ServiceContainer,
    requested: &RequestedServiceSpec,
    options: &PlanOptions,
    landing: Landing,
) -> ContainerFate {
    let observation = container.as_observation();
    if options.recreates(&requested.name)
        || unsigned_for_signed(observation, requested, options)
        || !observation.runtime.may_serve()
        || !serving_rotation(observation)
    {
        return ContainerFate::Replace;
    }
    match compare_observed(observation, requested) {
        SpecChange::UpToDate => ContainerFate::Keep,
        SpecChange::NeedsUpdate if landing == Landing::InPlace => {
            ContainerFate::Update(InPlaceChange::Limits)
        }
        SpecChange::NeedsPlacementUpdate if landing == Landing::InPlace => {
            ContainerFate::Update(InPlaceChange::Placement)
        }
        SpecChange::NeedsUpdate | SpecChange::NeedsPlacementUpdate | SpecChange::NeedsRecreate => {
            ContainerFate::Replace
        }
    }
}

/// A copy another run left Pending, Held or Out is not routed, so it is no
/// replica until replaced. A copy with no recorded rotation predates rotation.
pub(super) fn serving_rotation(observation: &ContainerObservation) -> bool {
    match &observation.rotation {
        None | Some(CopyRotation::In) => true,
        Some(CopyRotation::Pending | CopyRotation::Held(_) | CopyRotation::Out) => {
            observation.namespace == Namespace::system()
        }
    }
}

fn reserve_replicated_service_demand(
    budget: &mut (CapacityBudget, HostSockets),
    requested: &RequestedServiceSpec,
    observed: Option<&ServiceObservation>,
    machine_id: MachineId,
    options: &PlanOptions,
    updaters: &InPlaceUpdaters,
) -> Result<ReplicatedReservation, PlanError> {
    let current = observed.map_or(&[][..], |service| service.containers.as_slice());
    let reserve = |budget: &mut (CapacityBudget, HostSockets), landing| {
        let (capacity, sockets) = budget;
        let mut credited_hooks = Vec::new();
        if let ServiceMode::Replicated { replicas } = requested.mode
            && requested.pre_deploy.is_some()
            && current
                .iter()
                .filter(|container| {
                    container.as_observation().machine_id == machine_id
                        && container_fate(container, requested, options, landing)
                            != ContainerFate::Replace
                })
                .count()
                < replicas.get() as usize
        {
            credited_hooks.extend(
                observed
                    .into_iter()
                    .flat_map(|service| &service.hook_containers)
                    .filter(|hook| hook.as_observation().address.is_some())
                    .map(|hook| hook.as_observation().machine_id),
            );
            for machine_id in &credited_hooks {
                capacity.release(machine_id);
            }
        }
        let error = capacity.error_for([&machine_id]);
        let mut reservation = select_replicated(
            &Spread::anywhere(requested, options),
            current,
            vec![machine_id],
            (&BTreeMap::new(), &Steer::default()),
            (capacity, sockets),
            error,
            (options, landing),
        )?;
        reservation.credited_hooks = credited_hooks;
        for container in current {
            let observation = container.as_observation();
            if !reservation
                .choices
                .iter()
                .any(|choice| match &choice.action {
                    ReplicaAction::Unchanged(id)
                    | ReplicaAction::Update(id, _)
                    | ReplicaAction::Replace {
                        container_id: id, ..
                    } => *id == observation.container_id,
                    ReplicaAction::Create => false,
                })
            {
                sockets.release(observation.machine_id, observation.container_id);
            }
        }
        Ok(reservation)
    };
    Landing::decide(
        observed.is_some_and(|service| {
            updaters.can_update(service.service_id, current, requested, options)
        }),
        budget,
        reserve,
        |reservation| Landing::stands(reservation.trial_steps()),
    )
}

fn release_hooks<'a>(
    capacity: &mut CapacityBudget,
    hooks: impl IntoIterator<Item = &'a HookContainer>,
) {
    for hook in hooks {
        let hook = hook.as_observation();
        if hook.address.is_some() {
            capacity.release(&hook.machine_id);
        }
    }
}

fn replicated_operation(
    existing: Option<&ServiceContainer>,
    requested: &RequestedServiceSpec,
    options: &PlanOptions,
    landing: Landing,
) -> EndpointOperation {
    match existing.map(|container| container_fate(container, requested, options, landing)) {
        Some(ContainerFate::Keep) => EndpointOperation::Unchanged,
        Some(ContainerFate::Update(_)) => EndpointOperation::Update,
        Some(ContainerFate::Replace) => EndpointOperation::Replace,
        None => EndpointOperation::Create,
    }
}

fn governed_count(
    graph: &ployz_core::ServiceVolumeGraph,
    shared: &BTreeSet<ployz_core::ServiceVolumeReference>,
) -> usize {
    graph
        .mounted_provisioned_volumes()
        .filter(|volume| !shared.contains(&volume.reference))
        .filter_map(|volume| volume.source.docker_volume_name())
        .collect::<BTreeSet<_>>()
        .len()
}

/// Whether `requested` mounts other data than `current` where it mounts a managed Volume. A
/// Volume adopted where it is keeps its data.
fn changes_data(current: &ServiceContainer, requested: &RequestedServiceSpec) -> bool {
    let running = current.as_observation().resolved_spec.volume_graph();
    let wanted = requested.volume_graph();
    (wanted.mounts().iter()).any(|mount| {
        let new = &wanted.volume_for(mount).source;
        (running.mounts().iter())
            .filter(|old| old.target == mount.target)
            .map(|old| &running.volume_for(old).source)
            .filter(|old| old.managed_docker_volume_name().is_some())
            .any(|old| {
                new.docker_volume_name() != old.docker_volume_name()
                    || (old.birth().is_some() && old.birth() != new.birth())
            })
    })
}

/// A host port the current Container holds, or other data for it to mount, forces stop-first
/// over any order but `rolling`; a stateful Volume picks stop-first only when no order is
/// given.
fn determine_update_order(
    current: Option<&ServiceContainer>,
    requested: &RequestedServiceSpec,
) -> UpdateOrder {
    let holds_host_port = current.is_some_and(|current| {
        current
            .as_observation()
            .resolved_spec
            .ports
            .iter()
            .any(|old| {
                requested
                    .ports
                    .iter()
                    .any(|new| host_ports_conflict(old, new))
            })
    });
    let changes_data = current.is_some_and(|current| changes_data(current, requested));
    match requested.update.order {
        Some(order) if order.stops_first() => order,
        _ if holds_host_port || changes_data => UpdateOrder::StopFirst,
        Some(order) => order,
        None if requested.volume_graph().mounted_volumes().any(|volume| {
            matches!(
                volume.source.kind(),
                ployz_core::RawVolumeSource::External { .. }
                    | ployz_core::RawVolumeSource::Ordinary { .. }
                    | ployz_core::RawVolumeSource::Provisioned { .. }
            )
        }) =>
        {
            UpdateOrder::StopFirst
        }
        None => UpdateOrder::StartFirst,
    }
}

fn host_ports_conflict(left: &PortPublication, right: &PortPublication) -> bool {
    let (
        PortPublication::Host {
            bind: left_bind,
            published_port: left_port,
            transport_protocol: left_protocol,
            ..
        },
        PortPublication::Host {
            bind: right_bind,
            published_port: right_port,
            transport_protocol: right_protocol,
            ..
        },
    ) = (left, right)
    else {
        return false;
    };
    left_port == right_port
        && left_protocol == right_protocol
        && binds_overlap(left_bind, right_bind)
}

fn binds_overlap(left: &HostBind, right: &HostBind) -> bool {
    match (left, right) {
        (HostBind::All, _) | (_, HostBind::All) => true,
        (HostBind::Address { address: left }, HostBind::Address { address: right }) => {
            left == right
                || (left.is_ipv4() == right.is_ipv4()
                    && (left.is_unspecified() || right.is_unspecified()))
        }
        (HostBind::Address { address }, HostBind::Prefix { prefix })
        | (HostBind::Prefix { prefix }, HostBind::Address { address }) => {
            prefix.contains(address)
                || (address.is_unspecified() && address.is_ipv4() == prefix.network().is_ipv4())
        }
        (HostBind::Prefix { prefix: left }, HostBind::Prefix { prefix: right }) => {
            left.contains(&right.network()) || right.contains(&left.network())
        }
    }
}

fn resolve(
    requested: &RequestedServiceSpec,
    service_id: ServiceId,
    order: UpdateOrder,
) -> ResolvedServiceSpec {
    requested
        .to_resolved(
            service_id,
            ResolvedUpdateConfig {
                order,
                monitor_millis: requested.update.monitor_millis,
                snapshot_before_start: requested.update.snapshot_before_start.clone(),
            },
        )
        .expect("volume graph is scoped")
}
