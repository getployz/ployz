//! Volume planning owns observer-relative evidence and assigned commitments.
//!
//! Choosing a location records its complete Volume definition. Locality and
//! capacity read those assignments; preview rows are derived only at finish.
//! Failed inventory reads remain errors when absence would authorize creation.

use ployz_core::Unheard;
use std::collections::{BTreeMap, BTreeSet};

use ployz_core::{
    BlockedService, CopyRole, DockerVolumeId, DockerVolumeName, DockerVolumeStorageObservation,
    FirstCopy, KnownCopy, MachineId, MachineName, MachineObservation, Namespace, Operator,
    PlacementConstraint, PreservedVolume, Region, RequestedServiceSpec, ServiceMode, ServiceName,
    ServiceObservation, ServicePlacementEligibility, ServicePlacementIneligibleReason,
    ServiceStorageSpec, ServiceVolume, ServiceVolumeGraph, VolumeSource, owned_volume_namespace,
};

use crate::deploy::{
    DeployIntent, DeployOperation, DeploySnapshot, EliminatingConstraint, PlanError, PlanOptions,
    SharedHome, Unfit, Unread,
};

use super::placement::PlacementReservations;

/// A Service that mounts a Volume, with the regions its configuration keeps it in. None
/// when it names no region.
type Mounter = (ServiceName, Option<BTreeSet<Region>>);

/// Owns volume evidence and assignments for one observer-relative Deploy.
///
/// Every selected location carries its full Volume definition. Locality, budget
/// checks, and creation previews derive from those assignments; there is no
/// independently mutable list of pins or missing Volume commitments.
#[derive(Clone)]
pub(super) struct VolumePlan<'snapshot> {
    snapshot: &'snapshot DeploySnapshot,
    namespace: Namespace,
    volume_names: &'snapshot BTreeMap<DockerVolumeName, String>,
    /// Deployed Volumes the applied Services mount. A lost one an unselected Service
    /// mounts leaves this Deploy alone.
    deployed_volumes: BTreeSet<DockerVolumeName>,
    /// The Server an earlier Deployment chose for each Managed Volume's first copy.
    first_copies: &'snapshot BTreeMap<DockerVolumeName, MachineId>,
    /// Staged moves, by the new Volume each fills.
    moves: &'snapshot BTreeMap<DockerVolumeName, ployz_core::VolumeMove>,
    /// Volumes a Global Service mounts: each Server makes its own, so none has a first copy.
    global: BTreeSet<DockerVolumeName>,
    /// Every Service of the target that mounts each Volume, by name. A Deploy of some
    /// Services leaves the rest where they are, so they still decide where a Volume they
    /// mount can be.
    mounted_by: BTreeMap<DockerVolumeName, Vec<Mounter>>,
    operator: Operator,
    assignments: BTreeMap<MachineId, BTreeMap<ServiceName, ServiceStorageSpec>>,
}

/// Informational projections derived from one completed assignment ledger.
pub(super) struct PlannedVolumes {
    /// Managed Volumes absent from the observed inventory and used by pending operations,
    /// each with whether it makes the Volume's first copy.
    pub(super) creates: Vec<(MachineId, ServiceVolume, Option<FirstCopy>)>,
    /// Complete commitments on Machines preparing Provisioned Volumes.
    pub(super) budgets: Vec<ployz_core::MachineStorageBudget>,
}

/// A Service specification coupled to locations whose Volume commitments are recorded.
/// Only `VolumePlan::place` constructs this; container planning consumes it.
pub(super) struct VolumePlacement<'placement> {
    requested: &'placement RequestedServiceSpec,
    machines: Vec<&'placement MachineObservation>,
    makes_volume: bool,
}

impl<'placement> VolumePlacement<'placement> {
    pub(super) fn makes_volume(&self) -> bool {
        self.makes_volume
    }

    /// Consume the assigned specification and its eligible locations together.
    pub(super) fn into_parts(
        self,
    ) -> (
        &'placement RequestedServiceSpec,
        Vec<&'placement MachineObservation>,
    ) {
        (self.requested, self.machines)
    }
}

impl<'snapshot> VolumePlan<'snapshot> {
    /// Validate all declared definitions before choosing any locations.
    ///
    /// # Errors
    /// Returns conflicting definitions, incompatible modes, or an applied Service's
    /// unresolved locality.
    pub(super) fn new(
        snapshot: &'snapshot DeploySnapshot,
        intent: &'snapshot DeployIntent,
        target: &[RequestedServiceSpec],
        requested: &[RequestedServiceSpec],
    ) -> Result<Self, PlanError> {
        reject_mixed_volume_modes(&managed_volume_uses(requested))?;
        let plan = Self {
            snapshot,
            namespace: intent.namespace.clone(),
            volume_names: &intent.volume_names,
            deployed_volumes: managed_volume_uses(requested)
                .into_keys()
                .filter(|name| intent.deployed_volumes.contains(name))
                .collect(),
            first_copies: &intent.first_copies,
            moves: &intent.moves,
            global: managed_volume_uses(target)
                .into_iter()
                .filter(|(_, uses)| uses.iter().any(|volume_use| volume_use.global))
                .map(|(name, _)| name)
                .collect(),
            mounted_by: managed_volume_uses(target)
                .into_iter()
                .map(|(name, uses)| {
                    let mut services = uses
                        .iter()
                        .map(|volume_use| {
                            let service = volume_use.service;
                            (service.name.clone(), super::configured_regions(service))
                        })
                        .collect::<Vec<_>>();
                    services.sort();
                    (name, services)
                })
                .collect(),
            operator: intent.options.mode().operator(),
            assignments: BTreeMap::new(),
        };
        plan.validate_provisioned_volume_definitions(target, requested)?;
        Ok(plan)
    }

    fn storage_budget<'volume>(
        &'volume self,
        machine: &MachineObservation,
        volumes: impl Iterator<Item = &'volume ServiceVolume>,
    ) -> Result<Option<ployz_core::StorageBudget>, PlanError> {
        let requested = super::storage::bounds(
            self.assignments
                .get(&machine.machine.id)
                .into_iter()
                .flat_map(|specs| specs.values())
                .flat_map(|spec| spec.volume_graph().mounted_volumes())
                .chain(volumes),
        );
        if requested.is_empty() {
            Ok(None)
        } else {
            super::storage::budget(self.snapshot, machine, &requested).map(Some)
        }
    }

    fn assigned_volumes(&self) -> impl Iterator<Item = (MachineId, &ServiceVolume)> {
        self.assignments.iter().flat_map(|(id, specs)| {
            specs.values().flat_map(move |spec| {
                spec.volume_graph()
                    .mounted_volumes()
                    .map(move |volume| (*id, volume))
            })
        })
    }

    /// Drop every commitment recorded for `service`, which this Deploy does not attempt.
    pub(super) fn release(&mut self, service: &ServiceName) {
        for specs in self.assignments.values_mut() {
            specs.remove(service);
        }
        self.assignments.retain(|_, specs| !specs.is_empty());
    }

    /// Record `spec` on `machine_id` when it mounts a Volume, all any reader looks at.
    fn assign(&mut self, machine_id: MachineId, spec: &RequestedServiceSpec) {
        if spec.volume_graph().mounted_volumes().next().is_none() {
            return;
        }
        self.assignments
            .entry(machine_id)
            .or_default()
            .entry(spec.name.clone())
            .or_insert_with(|| {
                ServiceStorageSpec::try_from(spec)
                    .expect("assigned Volume graph is Namespace-scoped")
            });
    }

    /// Whether a Service whose configuration leaves `region` out mounts `volume` too. It
    /// and a Service kept in `region` can never share a Server, so no one Server suits the
    /// Volume. A Service that names no region, or `region` among others, can share one, and
    /// only the Servers' labels stand in the way.
    fn kept_elsewhere(&self, volume: &DockerVolumeName, region: &Region) -> bool {
        self.mounted_by.get(volume).is_some_and(|services| {
            services.iter().any(|(_, kept_in)| {
                kept_in
                    .as_ref()
                    .is_some_and(|kept_in| !kept_in.contains(region))
            })
        })
    }

    pub(super) fn refuse_volume_conflicts(
        &self,
        spec: &RequestedServiceSpec,
    ) -> Result<(), PlanError> {
        if !matches!(spec.mode, ServiceMode::Replicated { .. }) {
            return Ok(());
        }
        for volume in mounted_managed_volumes(spec.volume_graph()) {
            if let Ok(VolumeLocality::Located { first, others }) = self.locality(volume)
                && let Some(refusal) = outside_rows(spec, self.snapshot, self, volume, |id| {
                    id == first || others.contains(&id)
                })
            {
                return Err(refusal);
            }
        }
        let Some(region) = super::region(spec) else {
            return Ok(());
        };
        shared_elsewhere(spec, &region, self.snapshot, self).map_or(Ok(()), Err)
    }

    fn incompatible_on(&self, machine_id: MachineId, volume: &ServiceVolume) -> bool {
        self.assigned_volumes().any(|(id, assigned)| {
            id == machine_id
                && managed_volume_name(volume) == managed_volume_name(assigned)
                && assigned.source.to_create_volume_request()
                    != volume.source.to_create_volume_request()
        }) || self.observed_locations().any(|located| {
            located.machine_id == machine_id
                && managed_volume_name(volume) == Some(located.name)
                && !located.matches(volume)
        })
    }

    fn locality(&self, volume: &ServiceVolume) -> Result<VolumeLocality, PlanError> {
        let assigned = self
            .assigned_volumes()
            .filter(|(_, assigned)| managed_volume_name(volume) == managed_volume_name(assigned))
            .map(|(id, _)| id)
            .collect::<BTreeSet<_>>();
        let mut locations = if assigned.is_empty() {
            self.observed_locations()
                .filter(|located| located.matches(volume))
                .filter(|located| {
                    self.copy_role(located.machine_id, located.name) == CopyRole::Writer
                })
                .map(|located| located.machine_id)
                .collect::<BTreeSet<_>>()
        } else {
            assigned
        };
        if let Some(first) = locations.pop_first() {
            return Ok(VolumeLocality::Located {
                first,
                others: locations,
            });
        }
        if matches!(
            volume.source.kind(),
            ployz_core::RawVolumeSource::Provisioned { .. }
        ) {
            if let Some(name) = managed_volume_name(volume) {
                let copies = self.copies_without_writer(name);
                // A deployed Volume no member holds left the Cluster with its Server.
                if !copies.is_empty() && !self.fills(volume) || self.deployed_volumes.contains(name)
                {
                    let authored = self.authored(name);
                    if let Some((machine, unread)) = self.unread_storage() {
                        return Err(PlanError::CopiesUnknown {
                            name: authored.to_owned(),
                            machine,
                            unread,
                        });
                    }
                    return Err(PlanError::NoWriter {
                        name: authored.to_owned(),
                        copies,
                        operator: self.operator,
                        trashed_on: self.trashed_on(name),
                        restage: self.restage(name),
                    });
                }
                if let Some((machine, unread @ Unread::PoolMissing)) = self.unread_storage() {
                    return Err(PlanError::CopiesUnknown {
                        name: self.authored(name).to_owned(),
                        machine,
                        unread,
                    });
                }
            }
            let mut unheard = None;
            for machine in &self.snapshot.machines {
                let Err(error) = super::storage::capacity(self.snapshot, machine) else {
                    continue;
                };
                let unanswered = match self.snapshot.storage_capacity.get(&machine.machine.id) {
                    Some(Err(read)) => read.target_unanswered() || read.timed_out(),
                    Some(Ok(_)) | None => !machine.invites_rpc(),
                };
                if !unanswered || managed_volume_name(volume).is_none() {
                    return Err(error);
                }
                unheard.get_or_insert(machine);
            }
            if let Some(machine) = unheard
                && !self.fills(volume)
            {
                return Err(self.holder_unknown(volume, machine));
            }
        } else if let Some(name) = managed_volume_name(volume) {
            let deployed = self.deployed_volumes.contains(name);
            if let Some(away) = self.snapshot.machines.iter().find(|machine| {
                self.snapshot.silent(machine) || (deployed && self.unread(machine, name))
            }) {
                return Err(self.holder_unknown(volume, away));
            }
            // Even when every listed Server answered, the Entry may not know the holder yet.
            if deployed {
                return Err(PlanError::DockerVolumeUnseen {
                    name: self.authored(name).to_owned(),
                });
            }
        }
        Ok(VolumeLocality::Absent)
    }

    /// Whether this Deploy fills `volume` from a snapshot or a backup. Only the Server its
    /// birth names can make it, so one that doesn't answer holds no copy of it, and a copy
    /// without a writer is the one an earlier run began.
    fn fills(&self, volume: &ServiceVolume) -> bool {
        (volume.source.birth()).is_some_and(|birth| birth.restored)
            && managed_volume_name(volume).is_some_and(|name| self.first_copies.contains_key(name))
    }

    fn unread_storage(&self) -> Option<(ployz_core::MachineName, Unread)> {
        let unread = |wanted: Unread| {
            self.snapshot.machines.iter().find_map(|machine| {
                (self.storage_unread(machine) == Some(wanted))
                    .then(|| (machine.machine.name.clone(), wanted))
            })
        };
        unread(Unread::PoolMissing)
            .or_else(|| unread(Unread::StorageNotResponding))
            .or_else(|| unread(Unread::Unheard(Unheard::DiskFull)))
            .or_else(|| unread(Unread::Unheard(Unheard::DockerDown)))
            .or_else(|| unread(Unread::Unheard(Unheard::DaemonSilent)))
            .or_else(|| unread(Unread::Unheard(Unheard::ReportedFull)))
            .or_else(|| unread(Unread::Unheard(Unheard::NoAnswer)))
    }

    fn storage_unread(&self, machine: &MachineObservation) -> Option<Unread> {
        match self.snapshot.storage_capacity.get(&machine.machine.id) {
            Some(Ok(_)) => None,
            _ if self.snapshot.pool_missing(machine.machine.id) => Some(Unread::PoolMissing),
            _ if self.snapshot.storage_not_responding(machine.machine.id) => {
                Some(Unread::StorageNotResponding)
            }
            _ => Some(Unread::Unheard(self.unheard_on(machine))),
        }
    }

    fn unheard_on(&self, machine: &MachineObservation) -> Unheard {
        (self.snapshot.unheard_on(&machine.machine.id)).unwrap_or(Unheard::NoAnswer)
    }

    /// Whether this Deploy cannot tell if `machine` holds Docker Volume `name`: it was
    /// outside the scope of the read, not answering, or missing a successful listing.
    fn unread(&self, machine: &MachineObservation, name: &DockerVolumeName) -> bool {
        let volumes = &self.snapshot.volume_snapshot;
        self.snapshot.unasked.contains(&machine.machine.id)
            || machine.membership == ployz_core::MembershipObservation::Down
            || !machine.invites_rpc()
            || volumes.machine_gap(machine.machine.id).is_some()
            || volumes.named_gap(machine.machine.id, name).is_some()
    }

    /// The refusal for a Service whose `volume` may sit on `machine`, which this Deploy
    /// did not read. It blocks only the Services that mount the Volume.
    fn holder_unknown(&self, volume: &ServiceVolume, machine: &MachineObservation) -> PlanError {
        let name = self
            .authored(managed_volume_name(volume).expect("mounted managed Volumes are named"))
            .to_owned();
        if matches!(
            volume.source.kind(),
            ployz_core::RawVolumeSource::Provisioned { .. }
        ) {
            PlanError::CopiesUnknown {
                name,
                machine: machine.machine.name.clone(),
                unread: self
                    .storage_unread(machine)
                    .unwrap_or_else(|| Unread::Unheard(self.unheard_on(machine))),
            }
        } else {
            PlanError::VolumeHolderUnknown {
                name,
                machine: machine.machine.name.clone(),
                unheard: self.unheard_on(machine),
            }
        }
    }

    /// `name` as the Volume's owner wrote it.
    fn authored<'name>(&'name self, name: &'name DockerVolumeName) -> &'name str {
        self.volume_names.get(name).map_or_else(
            || Namespace::declared_volume_name(name).unwrap_or(name.as_str()),
            String::as_str,
        )
    }

    /// The role a Machine's storage gives `name`. A Machine that reports no copies, or
    /// a Docker Volume its storage does not list, holds the writer.
    fn copy_role(&self, machine_id: MachineId, name: &DockerVolumeName) -> CopyRole {
        self.snapshot
            .storage_capacity
            .get(&machine_id)
            .and_then(|capacity| capacity.as_ref().ok())
            .and_then(|capacity| capacity.copies.get(name))
            .map_or(CopyRole::Writer, |copy| copy.place().role())
    }

    /// The staged move a failed hand-over left `name`'s copies from: one the Deploy hasn't
    /// made yet, whose source a Server reports as its writer again.
    fn restage(&self, name: &DockerVolumeName) -> Option<Box<crate::volume_recovery::Restage>> {
        if self.deployed_volumes.contains(name) {
            return None;
        }
        let staged = self.moves.get(name)?;
        let source_writes = self.snapshot.storage_capacity.values().any(|capacity| {
            capacity
                .as_ref()
                .ok()
                .and_then(|capacity| capacity.copies.get(&staged.from))
                .is_some_and(|copy| copy.place().role() == CopyRole::Writer)
        });
        let [(service, _)] = self.mounted_by.get(name)?.as_slice() else {
            return None;
        };
        let to = self.snapshot.machine(staged.to)?.machine.name.clone();
        source_writes.then(|| {
            Box::new(crate::volume_recovery::Restage {
                service: service.clone(),
                from: self.authored(&staged.from).to_owned(),
                to,
            })
        })
    }

    fn trashed_on(&self, name: &DockerVolumeName) -> Option<MachineName> {
        if self.deployed_volumes.contains(name) {
            return None;
        }
        let machine = self.snapshot.machine(*self.first_copies.get(name)?)?;
        Some(machine.machine.name.clone())
    }

    /// Every copy of `name` that is not a writer, by Machine name.
    fn copies_without_writer(&self, name: &DockerVolumeName) -> Vec<KnownCopy> {
        self.snapshot
            .storage_capacity
            .iter()
            .filter_map(|(machine_id, capacity)| Some((machine_id, capacity.as_ref().ok()?)))
            .filter_map(|(machine_id, capacity)| {
                let copy = capacity.copies.get(name)?;
                let role = copy.place().role();
                if role == CopyRole::Writer {
                    return None;
                }
                let machine = self.snapshot.machine(*machine_id)?;
                Some(KnownCopy {
                    machine: machine.machine.name.clone(),
                    role,
                })
            })
            .collect()
    }

    fn observed_locations(&self) -> impl Iterator<Item = VolumePresence<'_>> {
        self.snapshot
            .volume_snapshot
            .observations()
            .iter()
            .map(|observed| VolumePresence {
                machine_id: observed.id.machine_id,
                name: &observed.id.name,
                shape: VolumePresenceShape::DockerVolume(observed),
            })
            .chain(
                self.snapshot
                    .storage_capacity
                    .iter()
                    .filter_map(|(machine_id, capacity)| {
                        Some((machine_id, capacity.as_ref().ok()?))
                    })
                    .flat_map(|(machine_id, capacity)| {
                        capacity.roles().map(move |(name, _)| VolumePresence {
                            machine_id: *machine_id,
                            name,
                            shape: VolumePresenceShape::ProvisionedDataset,
                        })
                    }),
            )
    }

    /// Whether creating `volume` as `id` makes its first copy: a Managed Volume no Global
    /// Service mounts, with no copy seen on any Server.
    fn first_copy(&self, id: &DockerVolumeId, volume: &ServiceVolume) -> Option<FirstCopy> {
        let provisioned = matches!(
            volume.source.kind(),
            ployz_core::RawVolumeSource::Provisioned { .. }
        );
        let seen = self
            .observed_locations()
            .any(|located| *located.name == id.name)
            || !self.copies_without_writer(&id.name).is_empty();
        (provisioned && !seen && !self.global.contains(&id.name)).then_some(FirstCopy {})
    }

    /// Derive creation rows and complete budgets from the same assigned Volumes.
    ///
    /// # Errors
    /// Returns a typed storage admission error for any target Machine.
    pub(super) fn finish(
        mut self,
        operations: &mut Vec<DeployOperation>,
    ) -> Result<PlannedVolumes, PlanError> {
        let active_machines = operations
            .iter()
            .filter(|operation| {
                operation
                    .spec()
                    .is_some_and(|spec| spec.volume_graph().has_mounted_provisioned_volume())
            })
            .map(DeployOperation::machine_id)
            .collect::<BTreeSet<_>>();
        // Preparation can recreate Docker metadata for unchanged assigned Services too.
        let used = self
            .assigned_volumes()
            .filter_map(|(machine_id, volume)| {
                let name = managed_volume_name(volume)?;
                (active_machines.contains(&machine_id)
                    && matches!(
                        volume.source.kind(),
                        ployz_core::RawVolumeSource::Provisioned { .. }
                    )
                    || operations.iter().any(|operation| {
                        operation.machine_id() == machine_id
                            && operation.spec().is_some_and(|spec| {
                                spec.volume_graph()
                                    .mounted_volumes()
                                    .any(|mounted| managed_volume_name(mounted) == Some(name))
                            })
                    }))
                .then(|| {
                    (
                        DockerVolumeId {
                            machine_id,
                            name: name.clone(),
                        },
                        volume,
                    )
                })
            })
            .collect::<BTreeMap<_, _>>();
        let creates = used
            .into_iter()
            .filter(|(id, volume)| {
                !self
                    .snapshot
                    .volume_snapshot
                    .observations()
                    .iter()
                    .any(|observed| {
                        observed.id == *id && volume.source.matches_managed_volume(observed)
                    })
            })
            .map(|(id, volume)| {
                let first = self.first_copy(&id, volume);
                (id.machine_id, volume.clone(), first)
            })
            .collect();
        let mut budgets = Vec::new();
        let mut preparations = Vec::new();
        for id in active_machines {
            let specs = self
                .assignments
                .remove(&id)
                .expect("container planning requires recorded VolumePlacement")
                .into_values()
                .filter(|spec| spec.volume_graph().has_mounted_provisioned_volume())
                .collect::<Vec<_>>();
            let requested = super::storage::bounds(
                specs
                    .iter()
                    .flat_map(|spec| spec.volume_graph().mounted_volumes()),
            );
            let machine = self
                .snapshot
                .machine(id)
                .expect("assigned Machine belongs to the snapshot");
            budgets.push(ployz_core::MachineStorageBudget {
                machine_id: id,
                machine_name: machine.machine.name.clone(),
                budget: super::storage::budget(self.snapshot, machine, &requested)?,
            });
            preparations.push(DeployOperation::PrepareVolumes {
                machine_id: id,
                specs,
            });
        }
        operations.splice(..0, preparations);
        Ok(PlannedVolumes { creates, budgets })
    }
}

/// Bind non-external named volumes to `namespace`: physical Docker name and ownership labels.
///
/// # Errors
///
/// Returns [`PlanError::ConflictingDockerVolumeDefinitions`] when Namespace scoping makes two
/// Service Volume aliases describe incompatible sources for one Docker Volume.
pub(super) fn scope_requested(
    mut spec: RequestedServiceSpec,
    namespace: &Namespace,
) -> Result<RequestedServiceSpec, PlanError> {
    spec.mount_graph = match spec.mount_graph.scope_to_namespace(namespace) {
        Ok(graph) => graph,
        Err(ployz_core::ServiceVolumeGraphError::IncompatibleVolumeAliases { name }) => {
            return Err(PlanError::ConflictingDockerVolumeDefinitions { name });
        }
        Err(error) => unreachable!("scoping preserves Service Volume graph references: {error}"),
    };
    Ok(spec)
}

impl VolumePlan<'_> {
    fn validate_provisioned_volume_definitions(
        &self,
        target: &[RequestedServiceSpec],
        requested: &[RequestedServiceSpec],
    ) -> Result<(), PlanError> {
        let snapshot = self.snapshot;
        let mut definitions = BTreeMap::new();
        let name_errors_with_service = target.len() > 1;
        for spec in target {
            if !spec.volume_graph().has_mounted_provisioned_volume() {
                continue;
            }
            // Placement, locality and existing Volumes of a Service this Deploy leaves alone
            // must not hold it; its definitions still conflict with the applied ones.
            let applied = requested.iter().any(|applied| applied.name == spec.name);
            let result = (|| {
                let candidates = match super::placement_candidates(spec, &self.namespace, snapshot)
                {
                    Ok(candidates) => candidates,
                    Err(_) if !applied => return Ok(()),
                    Err(error) => return Err(error),
                };
                let found = candidates
                    .iter()
                    .map(|(machine, _)| *machine)
                    .collect::<Vec<_>>();
                Self::record_provisioned(&mut definitions, spec, &found)?;
                let mut machines = candidates
                    .into_iter()
                    .filter(|(_, eligibility)| {
                        *eligibility == ServicePlacementEligibility::Eligible
                    })
                    .map(|(machine, _)| machine)
                    .collect::<Vec<_>>();
                if !applied || machines.is_empty() {
                    return Ok(());
                }
                self.validate_provisioned_volumes(spec, &machines, snapshot)?;
                volume_constraints(spec, snapshot, self, &mut machines)?;
                Ok(())
            })();
            match result {
                // A Volume nobody can mount blocks only its Service, once that Service is
                // planned; the other definitions still get checked.
                Err(
                    PlanError::NoWriter { .. }
                    | PlanError::CopiesUnknown { .. }
                    | PlanError::VolumeHolderUnknown { .. }
                    | PlanError::DockerVolumeUnseen { .. }
                    | PlanError::VolumeServerTakesNoServices { .. }
                    | PlanError::FirstCopyUnfit { .. }
                    | PlanError::RegionUnmatched { .. }
                    | PlanError::VolumeOutsideRegion { .. }
                    | PlanError::VolumeOutsideRows { .. }
                    | PlanError::VolumesApart { .. }
                    | PlanError::VolumeSharedAcrossRegions { .. },
                ) => {}
                Err(error) if super::volume_server_away(&error, snapshot, spec) => {}
                result => result.map_err(|source| {
                    super::service_error(name_errors_with_service, spec.name.as_str(), source)
                })?,
            }
        }
        Ok(())
    }

    fn record_provisioned(
        definitions: &mut BTreeMap<DockerVolumeId, VolumeSource>,
        spec: &RequestedServiceSpec,
        machines: &[&MachineObservation],
    ) -> Result<(), PlanError> {
        for volume in spec.volume_graph().mounted_provisioned_volumes() {
            let ployz_core::RawVolumeSource::Provisioned { name, .. } = volume.source.kind() else {
                unreachable!("mounted_provisioned_volumes filters source kinds")
            };
            for machine in machines {
                let id = DockerVolumeId {
                    machine_id: machine.machine.id,
                    name: name.clone(),
                };
                if let Some(existing) = definitions.get(&id)
                    && existing != &volume.source
                {
                    return Err(PlanError::ConflictingDockerVolumeDefinitions {
                        name: name.clone(),
                    });
                }
                definitions.insert(id, volume.source.clone());
            }
        }
        Ok(())
    }

    fn validate_provisioned_volumes(
        &self,
        spec: &RequestedServiceSpec,
        machines: &[&MachineObservation],
        snapshot: &DeploySnapshot,
    ) -> Result<(), PlanError> {
        for volume in spec.volume_graph().mounted_provisioned_volumes() {
            let ployz_core::RawVolumeSource::Provisioned {
                name,
                maximum_bytes,
                ..
            } = volume.source.kind()
            else {
                unreachable!("mounted_provisioned_volumes filters source kinds")
            };
            for machine in machines {
                let Some(existing) =
                    snapshot
                        .volume_snapshot
                        .observations()
                        .iter()
                        .find(|existing| {
                            existing.id.machine_id == machine.machine.id
                                && existing.id.name == *name
                        })
                else {
                    continue;
                };
                if !matches!(
                    existing.storage,
                    DockerVolumeStorageObservation::Provisioned { .. }
                ) {
                    return Err(PlanError::ExistingPlainVolume {
                        name: name.clone(),
                        machine: machine.machine.name.clone(),
                    });
                }
                if !volume.source.matches_managed_volume(existing) {
                    return Err(PlanError::ExistingProvisionedVolumeMismatch {
                        name: name.clone(),
                        machine: machine.machine.name.clone(),
                        maximum_bytes: *maximum_bytes,
                    });
                }
            }
        }
        Ok(())
    }
}

/// Owned declared Docker Volumes omitted from this Deploy's target.
pub(super) fn preserved_owned_volumes(
    namespace: &Namespace,
    target: &[RequestedServiceSpec],
    snapshot: &DeploySnapshot,
) -> Vec<PreservedVolume> {
    let declared = declared_physical_names(target);
    let mut preserved = Vec::new();
    for volume in snapshot.volume_snapshot.observations() {
        if owned_volume_namespace(&volume.labels).as_ref() != Some(namespace) {
            continue;
        }
        if declared.contains(&volume.id.name) {
            continue;
        }
        let machine_name = snapshot
            .machine(volume.id.machine_id)
            .map(|machine| machine.machine.name.clone());
        preserved.push(PreservedVolume {
            id: volume.id.clone(),
            machine_name,
        });
    }
    preserved.sort_by(|left, right| {
        left.id
            .name
            .cmp(&right.id.name)
            .then_with(|| left.id.machine_id.cmp(&right.id.machine_id))
    });
    preserved
}

fn declared_physical_names(target: &[RequestedServiceSpec]) -> BTreeSet<DockerVolumeName> {
    target
        .iter()
        .flat_map(|spec| spec.volume_graph().mounted_volumes())
        .filter_map(|volume| match volume.source.kind() {
            ployz_core::RawVolumeSource::Ordinary { name, .. }
            | ployz_core::RawVolumeSource::Provisioned { name, .. } => Some(name.clone()),
            ployz_core::RawVolumeSource::External { .. }
            | ployz_core::RawVolumeSource::Bind { .. }
            | ployz_core::RawVolumeSource::Tmpfs { .. } => None,
        })
        .collect()
}

enum VolumeLocality {
    Absent,
    Located {
        first: MachineId,
        others: BTreeSet<MachineId>,
    },
}

#[derive(Clone, Copy)]
struct VolumePresence<'volume> {
    machine_id: MachineId,
    name: &'volume DockerVolumeName,
    shape: VolumePresenceShape<'volume>,
}

#[derive(Clone, Copy)]
enum VolumePresenceShape<'volume> {
    DockerVolume(&'volume ployz_core::DockerVolume),
    ProvisionedDataset,
}

impl VolumePresence<'_> {
    fn matches(self, volume: &ServiceVolume) -> bool {
        if managed_volume_name(volume) != Some(self.name) {
            return false;
        }
        match self.shape {
            VolumePresenceShape::DockerVolume(observed) => {
                volume.source.matches_managed_volume(observed)
            }
            // A bound mismatch must fail admission on the data's owner, not erase locality.
            VolumePresenceShape::ProvisionedDataset => matches!(
                volume.source.kind(),
                ployz_core::RawVolumeSource::Provisioned { .. }
            ),
        }
    }
}

#[derive(Clone, Copy)]
struct ManagedVolumeUse<'service> {
    service_name: &'service str,
    service: &'service RequestedServiceSpec,
    global: bool,
}

fn managed_volume_uses(
    requested: &[RequestedServiceSpec],
) -> BTreeMap<DockerVolumeName, Vec<ManagedVolumeUse<'_>>> {
    let mut uses = BTreeMap::<DockerVolumeName, Vec<ManagedVolumeUse<'_>>>::new();
    for spec in requested {
        let service_name = spec.name.as_str();
        for mount in spec.volume_graph().mounts() {
            let volume = spec.volume_graph().volume_for(mount);
            let Some(name) = managed_volume_name(volume) else {
                continue;
            };
            let uses = uses.entry(name.clone()).or_default();
            if !uses
                .iter()
                .any(|volume_use| volume_use.service_name == service_name)
            {
                uses.push(ManagedVolumeUse {
                    service_name,
                    service: spec,
                    global: matches!(spec.mode, ServiceMode::Global),
                });
            }
        }
    }
    uses
}

fn reject_mixed_volume_modes(
    volume_uses: &BTreeMap<DockerVolumeName, Vec<ManagedVolumeUse<'_>>>,
) -> Result<(), PlanError> {
    for (name, uses) in volume_uses {
        if let (Some(global), Some(replicated)) = (
            uses.iter().find(|volume_use| volume_use.global),
            uses.iter().find(|volume_use| !volume_use.global),
        ) {
            return Err(PlanError::MixedVolumeModes {
                name: name.clone(),
                global: global.service_name.into(),
                replicated: replicated.service_name.into(),
            });
        }
    }
    Ok(())
}

struct SharedVolumeComponent<'volume_use> {
    volumes: Vec<(
        &'volume_use DockerVolumeName,
        &'volume_use Vec<ManagedVolumeUse<'volume_use>>,
    )>,
}

impl<'volume_use> SharedVolumeComponent<'volume_use> {
    /// Each Service of the component once, by name.
    fn services(&self) -> BTreeMap<&'volume_use str, &'volume_use RequestedServiceSpec> {
        self.volumes
            .iter()
            .flat_map(|(_, uses)| uses.iter())
            .map(|volume_use| (volume_use.service_name, volume_use.service))
            .collect()
    }
}

fn shared_volume_components<'volume_use>(
    volume_uses: &'volume_use BTreeMap<DockerVolumeName, Vec<ManagedVolumeUse<'volume_use>>>,
) -> Vec<SharedVolumeComponent<'volume_use>> {
    let mut remaining = volume_uses
        .iter()
        .filter(|(_, uses)| uses.len() > 1 && uses.iter().all(|volume_use| !volume_use.global))
        .collect::<Vec<_>>();
    let mut components = Vec::new();
    while !remaining.is_empty() {
        let mut component = SharedVolumeComponent {
            volumes: vec![remaining.remove(0)],
        };
        while let Some(index) = remaining
            .iter()
            .position(|(_, uses)| shares_a_service(&component, uses))
        {
            component.volumes.push(remaining.remove(index));
        }
        components.push(component);
    }
    components
}

fn shares_a_service(
    component: &SharedVolumeComponent<'_>,
    candidate: &[ManagedVolumeUse<'_>],
) -> bool {
    candidate.iter().any(|candidate| {
        component.volumes.iter().any(|(_, uses)| {
            uses.iter()
                .any(|volume_use| volume_use.service_name == candidate.service_name)
        })
    })
}

impl VolumePlan<'_> {
    /// Reserve shared placement and its full mounted commitments together. In
    /// `PlanMode::Runner`, a shared Volume nobody can mount blocks every Service
    /// of its component instead of failing, and those are returned.
    ///
    /// # Errors
    /// Returns no common legal Machine, conflicting definitions, or endpoint admission failure.
    pub(super) fn reserve_shared(
        &mut self,
        requested: &[RequestedServiceSpec],
        observed_services: &[ServiceObservation],
        placement: &mut PlacementReservations,
        options: &PlanOptions,
    ) -> Result<Vec<BlockedService>, PlanError> {
        let snapshot = self.snapshot;
        let mut volume_uses = managed_volume_uses(requested);
        let mut blocked = Vec::new();
        if options.mode().blocks_unmountable() {
            for component in shared_volume_components(&volume_uses) {
                blocked.extend(left_out(&component, snapshot, self, options));
            }
            // The Services a left-out one tied together are grouped again without it:
            // they share a Server only where they still share a Volume.
            for uses in volume_uses.values_mut() {
                uses.retain(|volume_use| {
                    blocked
                        .iter()
                        .all(|entry| entry.service != volume_use.service.name)
                });
            }
        }
        for component in shared_volume_components(&volume_uses) {
            let machine = match shared_component_anchor(
                &component,
                snapshot,
                requested,
                observed_services,
                self,
                placement,
                options,
            ) {
                Ok(machine) => machine,
                Err(error) if options.mode().blocks_unmountable() => {
                    let shared = unmountable(error, snapshot, requested)?;
                    // A Service that cannot run on its own either says why in its own
                    // words; the rest are stopped by the one that holds them back.
                    blocked.extend(component.services().into_iter().map(|(name, service)| {
                        let own = volume_eligible_machine_ids(service, snapshot, self, options)
                            .err()
                            .map(|source| super::service_error(true, name, source))
                            .and_then(|error| unmountable(error, snapshot, requested).ok());
                        let error = own.unwrap_or_else(|| shared.clone());
                        BlockedService {
                            service: service.name.clone(),
                            kind: error.blocked_kind(),
                            error: error.into_rpc_error(),
                        }
                    }));
                    continue;
                }
                Err(error) => return Err(error),
            };
            for (_, uses) in &component.volumes {
                for volume_use in uses.iter() {
                    self.assign(machine, volume_use.service);
                }
            }
        }
        Ok(blocked)
    }
}

/// The refusal of a Volume nobody can mount, out of the Service context
/// `shared_component_anchor` gave it.
///
/// # Errors
/// Hands back any other error, which still fails the Deploy.
fn unmountable(
    error: PlanError,
    snapshot: &DeploySnapshot,
    requested: &[RequestedServiceSpec],
) -> Result<PlanError, PlanError> {
    let PlanError::Service { service, source } = error else {
        return Err(error);
    };
    if matches!(
        *source,
        PlanError::NoWriter { .. }
            | PlanError::CopiesUnknown { .. }
            | PlanError::VolumeHolderUnknown { .. }
            | PlanError::DockerVolumeUnseen { .. }
            | PlanError::FirstCopyUnfit { .. }
            | PlanError::RegionUnmatched { .. }
            | PlanError::VolumeOutsideRegion { .. }
            | PlanError::VolumeOutsideRows { .. }
            | PlanError::VolumesApart { .. }
            | PlanError::VolumeSharedAcrossRegions { .. }
    ) || requested
        .iter()
        .find(|spec| spec.name.as_str() == service)
        .is_some_and(|spec| super::volume_server_away(&source, snapshot, spec))
    {
        Ok(*source)
    } else {
        Err(PlanError::Service { service, source })
    }
}

/// The Services of `component` this Deploy leaves out so the rest can start: those with a
/// Volume outside the region they are kept in, and those whose own region has no Server.
/// Empty when no Service of the component can run.
fn left_out(
    component: &SharedVolumeComponent<'_>,
    snapshot: &DeploySnapshot,
    plan: &VolumePlan<'_>,
    options: &PlanOptions,
) -> Vec<BlockedService> {
    let results = component
        .services()
        .into_values()
        .map(|service| {
            (
                service,
                volume_eligible_machine_ids(service, snapshot, plan, options),
            )
        })
        .collect::<Vec<_>>();
    if results.iter().all(|(_, result)| result.is_err()) {
        return Vec::new();
    }
    results
        .into_iter()
        .filter_map(|(service, result)| {
            let error = result.err().filter(|error| {
                matches!(
                    error,
                    PlanError::RegionUnmatched { .. }
                        | PlanError::VolumeOutsideRegion { .. }
                        | PlanError::VolumeOutsideRows { .. }
                        | PlanError::VolumesApart { .. }
                        | PlanError::VolumeSharedAcrossRegions { .. }
                )
            })?;
            Some(BlockedService {
                service: service.name.clone(),
                kind: error.blocked_kind(),
                error: error.into_rpc_error(),
            })
        })
        .collect()
}

/// The Server a shared component's Services all run on.
fn shared_component_anchor(
    component: &SharedVolumeComponent<'_>,
    snapshot: &DeploySnapshot,
    requested: &[RequestedServiceSpec],
    observed_services: &[ServiceObservation],
    plan: &VolumePlan<'_>,
    placement: &mut PlacementReservations,
    options: &PlanOptions,
) -> Result<MachineId, PlanError> {
    let services = component.services();
    let mut eligible: Option<Vec<MachineId>> = None;
    for (name, service) in &services {
        let mut machines = volume_eligible_machine_ids(service, snapshot, plan, options)
            .map_err(|source| super::service_error(true, name, source))?;
        machines.retain(|id| {
            snapshot
                .machine(*id)
                .is_some_and(|machine| service.rows.iter().all(|row| row.admits(&machine.machine)))
        });
        match &mut eligible {
            Some(eligible) => eligible.retain(|machine_id| machines.contains(machine_id)),
            None => eligible = Some(machines),
        }
    }
    let eligible = eligible.expect("shared Volume component has a Service");
    let first_service_name = *services
        .keys()
        .next()
        .expect("shared Volume component has a Service");
    if eligible.is_empty() {
        return Err(super::service_error(
            true,
            first_service_name,
            no_eligible_shared(component, snapshot, plan),
        ));
    }
    let requested = requested
        .iter()
        .filter(|spec| services.contains_key(spec.name.as_str()));
    let mut admission_error = None;
    let fitting = eligible
        .iter()
        .copied()
        .filter(|id| {
            let machine = snapshot.machine(*id).expect("eligible Machine is observed");
            plan.storage_budget(
                machine,
                requested
                    .clone()
                    .flat_map(|spec| spec.volume_graph().mounted_volumes()),
            )
            .is_ok()
        })
        .collect::<Vec<_>>();
    let mut eligible = if fitting.is_empty() {
        eligible
    } else {
        fitting
    };
    let hosts = super::placement::hosts(observed_services);
    let steers = requested
        .clone()
        .map(|spec| {
            super::placement::Steer::of(
                spec,
                eligible
                    .iter()
                    .filter_map(|id| snapshot.machine(*id))
                    .map(|observed| &observed.machine),
                &hosts,
            )
        })
        .collect::<Vec<_>>();
    eligible.sort_by_key(|id| {
        let preferred = steers
            .iter()
            .filter(|steer| steer.preferred.contains(id))
            .count();
        let avoided = steers
            .iter()
            .filter(|steer| steer.avoided.contains(id))
            .count();
        (avoided, std::cmp::Reverse(preferred))
    });
    for machine_id in eligible {
        match placement.reserve_on(machine_id, requested.clone(), observed_services, options) {
            Ok(()) => return Ok(machine_id),
            Err(error) => admission_error = Some(error),
        }
    }
    Err(super::service_error(
        true,
        first_service_name,
        admission_error.expect("non-empty eligible Machines were tried"),
    ))
}

/// The refusal for `spec`, kept in `region`, when a Volume it mounts is outside the region
/// and a Service kept elsewhere mounts it too. The Services that share a Volume run where
/// the Server that writes it is, so it names that region, or that Server when it has none.
/// A Volume not made yet is in no region, so it names where each Service is kept.
/// When its located Volumes share no region, running it in that Volume's region would
/// fail the same way, so it names them all instead.
fn shared_elsewhere(
    spec: &RequestedServiceSpec,
    region: &Region,
    snapshot: &DeploySnapshot,
    plan: &VolumePlan<'_>,
) -> Option<PlanError> {
    let region_of = |id: &MachineId| Some(Region::of(&snapshot.machine(*id)?.machine));
    let mut volumes = Vec::new();
    let mut held = None;
    let mut shared: Option<BTreeSet<Region>> = None;
    for volume in mounted_managed_volumes(spec.volume_graph()) {
        let name = managed_volume_name(volume)?;
        let (first, others) = match plan.locality(volume) {
            Ok(VolumeLocality::Located { first, others }) => (first, others),
            Ok(VolumeLocality::Absent) => {
                if plan.kept_elsewhere(name, region) {
                    held.get_or_insert((name, SharedHome::Unmade));
                }
                continue;
            }
            Err(_) => continue,
        };
        let regions = std::iter::once(&first)
            .chain(&others)
            .filter_map(region_of)
            .collect::<BTreeSet<_>>();
        let Some(volume_region) = region_of(&first) else {
            continue;
        };
        if !regions.contains(region) && plan.kept_elsewhere(name, region) {
            held.get_or_insert((name, SharedHome::Region(volume_region.clone())));
        }
        volumes.push((plan.authored(name).to_owned(), volume_region));
        shared = Some(match shared {
            Some(shared) => shared.intersection(&regions).cloned().collect(),
            None => regions,
        });
    }
    let (name, home) = held?;
    if shared.is_some_and(|shared| shared.is_empty()) {
        volumes.sort();
        return Some(PlanError::VolumesApart {
            service: spec.name.clone(),
            volumes,
        });
    }
    Some(PlanError::VolumeSharedAcrossRegions {
        volume: plan.authored(name).to_owned(),
        service: spec.name.clone(),
        region: region.clone(),
        sharers: plan
            .mounted_by
            .get(name)
            .into_iter()
            .flatten()
            .filter(|(service, _)| *service != spec.name)
            .filter_map(|(service, kept_in)| {
                let kept_in = kept_in.as_ref().filter(|kept_in| !kept_in.is_empty())?;
                Some((service.clone(), kept_in.iter().cloned().collect()))
            })
            .collect(),
        home: Box::new(home),
    })
}

fn volume_eligible_machine_ids(
    spec: &RequestedServiceSpec,
    snapshot: &DeploySnapshot,
    plan: &VolumePlan<'_>,
    options: &PlanOptions,
) -> Result<Vec<MachineId>, PlanError> {
    plan.refuse_volume_conflicts(spec)?;
    let mut machines = super::eligible_machines(spec, &plan.namespace, snapshot)?;
    super::Order::Legacy.apply(&mut machines, &plan.namespace, spec, options);
    planned_volume_constraints(spec, snapshot, plan, &mut machines)?;
    Ok(machines
        .into_iter()
        .map(|machine| machine.machine.id)
        .collect())
}

impl<'snapshot> VolumePlan<'snapshot> {
    /// Select legal Volume locations and reserve every mounted commitment together.
    ///
    /// # Errors
    /// Returns incompatible definitions, unresolved locality, or no eligible Machine.
    pub(super) fn place<'placement>(
        &mut self,
        spec: &'placement RequestedServiceSpec,
        mut machines: Vec<&'placement MachineObservation>,
        anchor: MachineId,
    ) -> Result<Option<VolumePlacement<'placement>>, PlanError> {
        let snapshot = self.snapshot;
        // TODO: preserve the placement ceiling: do not filter by memory, image platform, or local image presence.
        let (mounted_volumes, missing_volumes) =
            planned_volume_constraints(spec, snapshot, self, &mut machines)?;
        if matches!(spec.mode, ServiceMode::Replicated { .. })
            && machines.iter().any(|machine| {
                self.storage_budget(machine, mounted_volumes.iter().copied())
                    .is_ok()
            })
        {
            machines.retain(|machine| {
                self.storage_budget(machine, mounted_volumes.iter().copied())
                    .is_ok()
            });
        }
        let makes_volume =
            matches!(spec.mode, ServiceMode::Replicated { .. }) && !missing_volumes.is_empty();
        if makes_volume {
            machines.retain(|machine| machine.machine.id == anchor);
            if machines.is_empty() {
                return Ok(None);
            }
        }
        for machine in &machines {
            self.assign(machine.machine.id, spec);
        }
        Ok(Some(VolumePlacement {
            requested: spec,
            machines,
            makes_volume,
        }))
    }
}

impl VolumePlan<'_> {
    /// Apply existing Volume locality before reserving container endpoints.
    ///
    /// # Errors
    /// Returns conflicting definitions, unresolved locality, or no eligible Machine.
    pub(super) fn constrain_candidates(
        &self,
        spec: &RequestedServiceSpec,
        machines: &mut Vec<&MachineObservation>,
    ) -> Result<(), PlanError> {
        planned_volume_constraints(spec, self.snapshot, self, machines).map(|_| ())
    }
}

fn planned_volume_constraints<'spec>(
    spec: &'spec RequestedServiceSpec,
    snapshot: &DeploySnapshot,
    plan: &VolumePlan<'_>,
    machines: &mut Vec<&MachineObservation>,
) -> Result<(Vec<&'spec ServiceVolume>, Vec<&'spec ServiceVolume>), PlanError> {
    plan.validate_provisioned_volumes(spec, machines, snapshot)?;
    volume_constraints(spec, snapshot, plan, machines)
}

fn volume_constraints<'spec>(
    spec: &'spec RequestedServiceSpec,
    snapshot: &DeploySnapshot,
    plan: &VolumePlan<'_>,
    machines: &mut Vec<&MachineObservation>,
) -> Result<(Vec<&'spec ServiceVolume>, Vec<&'spec ServiceVolume>), PlanError> {
    let mounted_volumes = mounted_managed_volumes(spec.volume_graph());
    let mut skipped = Vec::new();
    if !mounted_volumes.is_empty() {
        machines.retain(|machine| {
            let id = machine.machine.id;
            let volumes = &snapshot.volume_snapshot;
            let Some(message) = volumes.machine_gap(id).or_else(|| {
                mounted_volumes
                    .iter()
                    .filter_map(|volume| managed_volume_name(volume))
                    .find_map(|name| volumes.named_gap(id, name))
            }) else {
                return true;
            };
            skipped.push((machine.machine.id, machine.machine.name.clone(), message));
            false
        });
    }
    // The skipped Machines, narrowed by every Volume as the candidates are.
    let mut unread = snapshot
        .machines
        .iter()
        .filter(|machine| skipped.iter().any(|(id, ..)| *id == machine.machine.id))
        .collect::<Vec<_>>();
    // A Global rollout without an unread Machine would remove the replica it runs there.
    if matches!(spec.mode, ServiceMode::Global) {
        let runs_there = |machine: &&MachineObservation| {
            snapshot.containers.iter().any(|container| {
                container.machine_id == machine.machine.id
                    && container.namespace == plan.namespace
                    && container.resolved_spec.name == spec.name
            })
        };
        if let Some(machine) = unread.iter().copied().find(runs_there)
            && let Some(volume) = mounted_volumes.first()
        {
            return Err(plan.holder_unknown(volume, machine));
        }
        if let Some(volume) = mounted_volumes.iter().copied().find(|volume| {
            matches!(
                volume.source.kind(),
                ployz_core::RawVolumeSource::Provisioned { .. }
            )
        }) && let Some(machine) = snapshot
            .machines
            .iter()
            .filter(|machine| snapshot.pool_missing(machine.machine.id))
            .find(runs_there)
        {
            return Err(plan.holder_unknown(volume, machine));
        }
    }
    let mut first_located = None;
    let mut missing_volumes = Vec::new();
    for volume in mounted_volumes.iter().copied() {
        machines.retain(|machine| !plan.incompatible_on(machine.machine.id, volume));
        unread.retain(|machine| !plan.incompatible_on(machine.machine.id, volume));
        if matches!(spec.mode, ServiceMode::Global)
            && matches!(
                volume.source.kind(),
                ployz_core::RawVolumeSource::Provisioned { .. }
            )
            && machines.iter().any(|machine| {
                !plan.observed_locations().any(|located| {
                    located.machine_id == machine.machine.id && located.matches(volume)
                })
            })
            && let Some((machine, unread @ Unread::PoolMissing)) = plan.unread_storage()
        {
            return Err(PlanError::CopiesUnknown {
                name: plan
                    .authored(
                        managed_volume_name(volume).expect("mounted managed Volumes are named"),
                    )
                    .to_owned(),
                machine,
                unread,
            });
        }
        if matches!(spec.mode, ServiceMode::Replicated { .. }) {
            match plan.locality(volume)? {
                VolumeLocality::Located { first, others } => {
                    let located = |id: MachineId| id == first || others.contains(&id);
                    if let Some(error) = refused_location(spec, snapshot, plan, volume, located)
                        .or_else(|| outside_rows(spec, snapshot, plan, volume, located))
                        .or_else(|| outside_region(spec, snapshot, plan, volume, located, machines))
                    {
                        return Err(error);
                    }
                    machines.retain(|machine| located(machine.machine.id));
                    unread.retain(|machine| located(machine.machine.id));
                    first_located.get_or_insert(volume);
                }
                VolumeLocality::Absent => {
                    // A Volume whose inspect failed is still on that Machine.
                    let name =
                        managed_volume_name(volume).expect("mounted managed Volumes are named");
                    let held =
                        |id: MachineId| snapshot.volume_snapshot.named_gap(id, name).is_some();
                    if skipped.iter().any(|(id, ..)| held(*id)) {
                        machines.clear();
                        unread.retain(|machine| held(machine.machine.id));
                        first_located.get_or_insert(volume);
                    } else if let Some(id) = volume
                        .source
                        .birth()
                        .and_then(|b| b.first_on)
                        .or_else(|| plan.first_copies.get(name).copied())
                    {
                        // A late step may still act on the earlier plan. The
                        // Store cannot redirect the approved first copy.
                        if let Some(&planned) = plan.first_copies.get(name)
                            && planned != id
                        {
                            return Err(PlanError::FirstCopyUnfit {
                                volume: plan.authored(name).to_owned(),
                                machine: planned.to_string(),
                                unfit: Unfit::DifferentTarget,
                            });
                        }
                        let Some(pinned) = snapshot.machine(id) else {
                            return Err(PlanError::FirstCopyUnfit {
                                volume: plan.authored(name).to_owned(),
                                machine: id.to_string(),
                                unfit: Unfit::Unlisted,
                            });
                        };
                        if skipped.iter().any(|(skipped, ..)| *skipped == id) {
                            return Err(plan.holder_unknown(volume, pinned));
                        }
                        let excluded = !machines.iter().any(|machine| machine.machine.id == id);
                        let restored = (volume.source.birth()).is_some_and(|birth| birth.restored);
                        if excluded
                            || plan
                                .storage_budget(pinned, mounted_volumes.iter().copied())
                                .is_err()
                        {
                            return Err(PlanError::FirstCopyUnfit {
                                volume: plan.authored(name).to_owned(),
                                machine: pinned.machine.name.to_string(),
                                unfit: match (excluded, restored) {
                                    (true, true) => Unfit::ExcludedFromRestored,
                                    (true, false) => Unfit::Excluded,
                                    (false, true) => Unfit::NoRoomToRestore,
                                    (false, false) => Unfit::Full,
                                },
                            });
                        }
                        machines.retain(|machine| machine.machine.id == id);
                        unread.clear();
                        missing_volumes.push(volume);
                    } else {
                        missing_volumes.push(volume);
                    }
                }
            }
        }
    }
    // Only a Machine this Deploy did not read is left, and it may already hold the
    // Volumes, so the Service waits instead of failing the Deploy (#3561).
    if machines.is_empty()
        && let Some(machine) = unread.first()
        && let Some(volume) = first_located.or_else(|| mounted_volumes.first().copied())
    {
        return Err(plan.holder_unknown(volume, machine));
    }
    if machines.is_empty() {
        // ponytail: name the filter that emptied the set; no per-Machine matrix.
        let requested = &spec.placement.constraints;
        return Err(PlanError::no_eligible_machines(
            skipped
                .into_iter()
                .map(
                    |(_, machine, message)| EliminatingConstraint::VolumeInventoryUnavailable {
                        machine,
                        message,
                    },
                )
                .chain(
                    mounted_volumes
                        .iter()
                        .filter_map(|volume| managed_volume_name(volume))
                        .filter_map(|name| volume_anchor(snapshot, plan, name, requested)),
                )
                .collect(),
        ));
    }
    Ok((mounted_volumes, missing_volumes))
}

/// The refusal for a Volume whose every location is an up Machine that accepts no
/// services: the Service can run nowhere else, and nothing new starts there.
fn refused_location(
    spec: &RequestedServiceSpec,
    snapshot: &DeploySnapshot,
    plan: &VolumePlan<'_>,
    volume: &ServiceVolume,
    located: impl Fn(MachineId) -> bool,
) -> Option<PlanError> {
    let name = managed_volume_name(volume)?;
    let mut locations = snapshot
        .machines
        .iter()
        .filter(|machine| located(machine.machine.id))
        .peekable();
    let first = locations.peek()?.machine.name.clone();
    locations
        .all(|machine| {
            machine.invites_rpc()
                && matches!(
                    ployz_core::requested_placement_eligibility(
                        spec,
                        &plan.namespace,
                        &machine.machine,
                        machine.storage.as_ref()
                    ),
                    ServicePlacementEligibility::Ineligible(
                        ServicePlacementIneligibleReason::WorkNotAccepted
                    )
                )
        })
        .then(|| PlanError::VolumeServerTakesNoServices {
            volume: plan.authored(name).to_owned(),
            machine: first,
        })
}

/// The refusal for a Volume none of whose Servers is in the region `spec` is kept in,
/// while a Server in the region could run it. Nothing moves the Volume for it yet. A Volume
/// that a Service kept elsewhere mounts too is refused as shared instead, since no one
/// region suits every Service that mounts it.
fn outside_region(
    spec: &RequestedServiceSpec,
    snapshot: &DeploySnapshot,
    plan: &VolumePlan<'_>,
    volume: &ServiceVolume,
    located: impl Fn(MachineId) -> bool,
    candidates: &[&MachineObservation],
) -> Option<PlanError> {
    let region = super::region(spec)?;
    let mut holders = snapshot
        .machines
        .iter()
        .filter(|machine| located(machine.machine.id))
        .peekable();
    let first = &holders.peek()?.machine;
    let holder = first.name.clone();
    let volume_region = Region::of(first);
    if holders.any(|machine| Region::of(&machine.machine) == region) {
        return None;
    }
    if candidates.is_empty() {
        return None;
    }
    if let Some(refusal) = shared_elsewhere(spec, &region, snapshot, plan) {
        return Some(refusal);
    }
    Some(PlanError::VolumeOutsideRegion {
        volume: plan.authored(managed_volume_name(volume)?).to_owned(),
        machine: holder,
        volume_region,
        replicas: match spec.mode {
            ServiceMode::Replicated { replicas } => Some(replicas),
            ServiceMode::Global => None,
        },
        region,
    })
}

fn outside_rows(
    spec: &RequestedServiceSpec,
    snapshot: &DeploySnapshot,
    plan: &VolumePlan<'_>,
    volume: &ServiceVolume,
    located: impl Fn(MachineId) -> bool,
) -> Option<PlanError> {
    if spec.rows.is_empty() {
        return None;
    }
    let mut holders = snapshot
        .machines
        .iter()
        .filter(|machine| located(machine.machine.id))
        .peekable();
    let holder = holders.peek()?.machine.name.clone();
    if holders.any(|machine| spec.rows.iter().all(|row| row.admits(&machine.machine))) {
        return None;
    }
    Some(PlanError::VolumeOutsideRows {
        volume: plan.authored(managed_volume_name(volume)?).to_owned(),
        machine: holder,
    })
}

fn no_eligible_shared(
    component: &SharedVolumeComponent<'_>,
    snapshot: &DeploySnapshot,
    plan: &VolumePlan<'_>,
) -> PlanError {
    PlanError::no_eligible_machines(
        component
            .volumes
            .iter()
            .filter_map(|(name, uses)| {
                let mut requested = std::collections::BTreeSet::new();
                for volume_use in uses.iter() {
                    requested.extend(volume_use.service.placement.constraints.iter().cloned());
                }
                if requested.is_empty() {
                    volume_anchor(snapshot, plan, name, &requested)
                } else {
                    Some(EliminatingConstraint::SharedVolumeNoCommonMachine {
                        volume: (*name).clone(),
                        requested: requested.into_iter().collect(),
                    })
                }
            })
            .collect(),
    )
}

fn volume_anchor(
    snapshot: &DeploySnapshot,
    plan: &VolumePlan<'_>,
    name: &DockerVolumeName,
    requested: &std::collections::BTreeSet<PlacementConstraint>,
) -> Option<EliminatingConstraint> {
    let mut located_on = Vec::new();
    for located in plan
        .observed_locations()
        .filter(|located| located.name == name)
    {
        let Some(machine_name) = snapshot
            .machine(located.machine_id)
            .map(|machine| machine.machine.name.clone())
        else {
            continue;
        };
        if !located_on.contains(&machine_name) {
            located_on.push(machine_name);
        }
    }
    let hits_located = snapshot.machines.iter().any(|machine| {
        located_on.contains(&machine.machine.name)
            && requested
                .iter()
                .all(|constraint| constraint.matches(&machine.machine))
    });
    if located_on.is_empty() {
        if requested.is_empty() {
            None
        } else {
            Some(EliminatingConstraint::SharedVolumeNoCommonMachine {
                volume: name.clone(),
                requested: requested.iter().cloned().collect(),
            })
        }
    } else if requested.is_empty() || hits_located {
        Some(EliminatingConstraint::VolumeAlreadyOn {
            volume: name.clone(),
            located_on,
        })
    } else {
        Some(EliminatingConstraint::VolumeConflictsWithPlacement {
            volume: name.clone(),
            located_on,
            requested: requested.iter().cloned().collect(),
        })
    }
}

fn managed_volume_name(volume: &ServiceVolume) -> Option<&DockerVolumeName> {
    volume.source.managed_docker_volume_name()
}

fn mounted_managed_volumes(graph: &ServiceVolumeGraph) -> Vec<&ServiceVolume> {
    let mut by_docker_name = BTreeMap::<&DockerVolumeName, &ServiceVolume>::new();
    for volume in graph.mounted_volumes() {
        let Some(name) = managed_volume_name(volume) else {
            continue;
        };
        by_docker_name.entry(name).or_insert(volume);
    }
    by_docker_name.into_values().collect()
}
