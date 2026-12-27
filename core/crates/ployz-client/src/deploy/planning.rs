use ployz_core::ServiceKey;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use thiserror::Error;

use ployz_core::{
    BlockedKind, BlockedService, ContainerAction, ContainerId, ContainerKind, ContainerObservation,
    CopyMove, CopyRotation, DataLoss, DependencyCondition, DeploymentLogId, DockerVolumeName,
    HookContainer, IngressHost, LeftVolume, MachineId, MachineObservation, MembershipObservation,
    Namespace, ObservedDataLoss, PlanMode, PortPublication, PreservedVolume, PruneRefusal,
    QualifiedService, Region, RequestedServiceSpec, ResolvedServiceSpec, RpcError,
    ServiceContainer, ServiceId, ServiceMode, ServiceName, ServiceObservation,
    ServicePlacementEligibility, UpdateOrder, VolumeToCreate, WaitingReplicas,
    explicit_ingress_hosts, hostname_owner_services, same_service_mode_kind,
};

use super::{
    DeployIntent, DeployOperation, DeployPreview, DeploySnapshot, DeployWarning,
    EliminatingConstraint, HeldIngress, HostnameRefusal, PlanError, PlanOptions, RegionAway,
    ReplacementOperation,
    schedule::{GroupRole, ServiceGroup, Stage, TaskKind, creates_container},
};

mod candidates;
pub(super) mod capacity;
#[cfg(test)]
pub(super) mod ingress_repairs;
mod moves;
mod observation;
mod placement;
mod storage;
mod volumes;

use candidates::{Candidates, Exclusion};
pub use placement::match_copies_to_rows;
use placement::{
    CapacityAdmission, GlobalPlacement, Landing, PlacementReservations, PlacementState,
    ReplicatedPlacement, ReplicatedReservation, Shortfall, Spread, TrialStep, plan_global,
    plan_replicated,
};
use volumes::{
    PlannedVolumes, VolumePlacement, VolumePlan, preserved_owned_volumes, scope_requested,
};

/// Whether Namespace removal keeps or destroys observer-visible managed volumes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VolumeFate {
    /// Leave owned Docker Volumes in place. They keep listing under the Namespace.
    Preserve,
    /// Destroy each preserved owned Docker Volume after Services are removed.
    Destroy,
}

/// Volume-bound target plus the expanded apply-set. Private planning phase.
struct BoundIntent {
    target: Vec<RequestedServiceSpec>,
    requested: Vec<RequestedServiceSpec>,
    handovers: Vec<HostnameHandover>,
    volume_handovers: Vec<VolumeHandover>,
    retiring: Vec<ServiceKey>,
}

/// A hostname this Deploy moves between two Services it applies: `from` publishes it
/// today and its new spec drops it, `to` claims it. `from` waits for `to` to be published
/// and routed, so the hostname moves once its new owner can answer.
struct HostnameHandover {
    hostname: IngressHost,
    from: ServiceName,
    to: ServiceName,
}

/// A Provisioned Volume this Deploy moves between two Services it applies: `from` runs on
/// it today and its new spec drops it, `to` mounts it. A Machine starts no second Service
/// Container on the Volume, so `to` waits until `from` is published and its old copies are
/// gone.
#[derive(Eq, PartialEq)]
struct VolumeHandover {
    volume: DockerVolumeName,
    from: ServiceName,
    to: ServiceName,
}

impl VolumeHandover {
    /// The Volume as its owner named it.
    fn volume(&self) -> &str {
        Namespace::declared_volume_name(&self.volume).unwrap_or(self.volume.as_str())
    }
}

/// Operations and prune results before pending rows are attached.
struct Planned {
    operations: Vec<DeployOperation>,
    groups: Vec<ServiceGroup>,
    volumes: PlannedVolumes,
    retiring: Vec<ServiceKey>,
    would_remove: Vec<QualifiedService>,
    preserved_volumes: Vec<PreservedVolume>,
    prune_refusal: Option<PruneRefusal>,
    warnings: Vec<DeployWarning>,
    blocked: Vec<BlockedService>,
    waiting: Vec<WaitingReplicas>,
    strays: BTreeMap<usize, ServiceName>,
    unasked_weighed: BTreeSet<MachineId>,
}

/// An admitted, immutable sequence of Deploy operations and its informational preview.
///
/// Created by planning; serialized preview rows cannot be confirmed.
///
/// ```compile_fail
/// use ployz::{connect::Client, deploy::DeployPreview};
/// use tokio_util::sync::CancellationToken;
/// async fn forged(client: &Client, preview: DeployPreview) {
///     client.confirm(&preview, &CancellationToken::new(), None).await;
/// }
/// ```
///
/// ```compile_fail
/// let plan: ployz::deploy::DeployPlan = serde_json::from_str("{}").unwrap();
/// ```
#[derive(Clone, Debug)]
pub struct DeployPlan {
    operations: Vec<DeployOperation>,
    groups: Vec<ServiceGroup>,
    preview: DeployPreview,
    /// The intent's sealed pull logins, for execution only; never in the preview.
    registry_logins: std::collections::BTreeMap<ployz_core::ServiceName, ployz_core::SealedLogin>,
    facts: Facts,
    unasked_weighed: BTreeSet<MachineId>,
}

/// What the executor reads of the plan's snapshot and removals, never in the preview.
#[derive(Clone, Debug, Default)]
pub(super) struct Facts {
    /// Every snapshot Machine's name, so a report names a Machine the plan places nothing on.
    pub(super) machine_names: BTreeMap<MachineId, ployz_core::MachineName>,
    /// The Services this Deploy takes out wherever they run: each named removal the
    /// snapshot observed, and each Service it prunes.
    pub(super) retiring: BTreeSet<ServiceKey>,
    /// Machines whose Containers the plan's snapshot did not list.
    pub(super) unobserved_containers: BTreeSet<MachineId>,
    pub(super) serving: BTreeMap<QualifiedService, BTreeMap<ContainerId, MachineId>>,
    pub(super) without_hostname: BTreeSet<ContainerId>,
    /// Machines whose Container listing went unanswered while the entry's path probes
    /// found large packets to them dropped, so a notice can give that cause.
    pub(super) dropped_large_packets: BTreeSet<MachineId>,
    /// Machines that read Up but left the Container listing unanswered with no dropped
    /// large packets to explain it, as while a daemon is stopped or frozen: their proxy
    /// keeps serving its last routes and nothing writes their ack, so no publish waits
    /// on them.
    pub(super) acks_unwritten: BTreeSet<MachineId>,
    /// The Namespace's copy at the highest gen the snapshot listed, which every new copy
    /// of this run is numbered above.
    pub(super) newest_copy: Option<ContainerObservation>,
    /// The removals of copies ended runs left Pending, by operation, with each copy's
    /// Service. Each removes its copy only while it is still Pending or Out, and one
    /// that fails fails nothing else.
    pub(super) strays: BTreeMap<usize, ServiceName>,
    pub(super) handed_off: BTreeSet<(MachineId, QualifiedService, DeploymentLogId, ServiceId)>,
    /// The Volume each Service in `handed_off` was being moved onto, when it was.
    pub(super) left_volumes: BTreeMap<ServiceName, LeftVolume>,
    pub(super) skips_proxy_wait: BTreeMap<QualifiedService, super::cleanup::PlannedCopies>,
    pub(super) image_hints: crate::image::ImageHints,
    pub(super) chosen_ssh: BTreeMap<MachineId, crate::shown::Shown>,
    pub(super) asked: BTreeMap<ServiceName, Asked>,
    pub(super) volume_names: BTreeMap<DockerVolumeName, String>,
}

#[derive(Clone, Debug, Default)]
pub(super) struct Asked {
    pub(super) volumes: Vec<AskedVolume>,
    pub(super) unknown: Vec<ServiceName>,
}

#[derive(Clone, Debug)]
pub(super) struct AskedVolume {
    pub(super) service: ServiceName,
    pub(super) server: MachineId,
    pub(super) volume: DockerVolumeName,
}

fn asked_snapshots(
    intent: &DeployIntent,
    snapshot: &DeploySnapshot,
) -> BTreeMap<ServiceName, Asked> {
    intent
        .target
        .iter()
        .filter(|spec| !spec.update.snapshot_before_start.is_empty())
        .map(|spec| {
            let mut asked = Asked::default();
            for of in &spec.update.snapshot_before_start {
                if !intent.target.iter().any(|named| named.name == *of) {
                    asked.unknown.push(of.clone());
                    continue;
                }
                let held: BTreeSet<(MachineId, DockerVolumeName)> = snapshot
                    .containers
                    .iter()
                    .filter(|copy| {
                        copy.kind == ContainerKind::ServiceContainer
                            && copy.namespace == intent.namespace
                            && copy.resolved_spec.name == *of
                            && super::is_active_runtime(&copy.runtime)
                    })
                    .flat_map(|copy| {
                        copy.resolved_spec
                            .volumes()
                            .iter()
                            .filter(|volume| {
                                matches!(
                                    volume.source.kind(),
                                    ployz_core::RawVolumeSource::Provisioned { .. }
                                )
                            })
                            .filter_map(|volume| volume.source.docker_volume_name())
                            .map(|name| (copy.machine_id, name.clone()))
                    })
                    .collect();
                asked
                    .volumes
                    .extend(held.into_iter().map(|(server, volume)| AskedVolume {
                        service: of.clone(),
                        server,
                        volume,
                    }));
            }
            (spec.name.clone(), asked)
        })
        .collect()
}

fn one_target_per_hostname(spec: &ResolvedServiceSpec) -> bool {
    let mut targets = BTreeMap::new();
    spec.ports.iter().all(|port| match port {
        PortPublication::Ingress {
            hostname,
            container_port,
            ..
        } => *targets.entry(hostname).or_insert(container_port) == container_port,
        PortPublication::Host { .. } => true,
    })
}

fn skips_proxy_wait(
    operations: &[DeployOperation],
    snapshot: &DeploySnapshot,
    namespace: &Namespace,
) -> BTreeMap<QualifiedService, super::cleanup::PlannedCopies> {
    let services: BTreeMap<ContainerId, QualifiedService> = snapshot
        .containers
        .iter()
        .map(|copy| (copy.container_id, copy.identity()))
        .collect();
    let mut retired: BTreeMap<QualifiedService, BTreeSet<ContainerId>> = BTreeMap::new();
    for operation in operations {
        let retiring = match operation {
            // Under the name the retiring copy routes under, which its unlisting is read by.
            DeployOperation::ReplaceContainer(replacement) => services
                .get(&replacement.old_container_id)
                .map(|service| (service.clone(), replacement.old_container_id)),
            DeployOperation::RemoveContainer {
                container_id,
                purpose: ployz_core::RemoveContainerPurpose::Rollout,
                ..
            } => services
                .get(container_id)
                .map(|service| (service.clone(), *container_id)),
            DeployOperation::RemoveContainer { .. }
            | DeployOperation::PrepareVolumes { .. }
            | DeployOperation::WaitHealthy { .. }
            | DeployOperation::RunContainer { .. }
            | DeployOperation::StopContainer { .. }
            | DeployOperation::UpdateContainer(_)
            | DeployOperation::StopHook { .. }
            | DeployOperation::RunHook { .. }
            | DeployOperation::RemoveVolume { .. } => None,
        };
        if let Some((service, copy)) = retiring {
            retired.entry(service).or_default().insert(copy);
        }
    }
    let specs: Vec<(QualifiedService, &ResolvedServiceSpec)> = snapshot
        .containers
        .iter()
        .map(|copy| (copy.identity(), &copy.resolved_spec))
        .chain(operations.iter().filter_map(|operation| match operation {
            DeployOperation::ReplaceContainer(replacement) => Some((
                QualifiedService::new(namespace.clone(), replacement.spec.name.clone()),
                &replacement.spec,
            )),
            DeployOperation::RunContainer { spec, .. } => Some((
                QualifiedService::new(namespace.clone(), spec.name.clone()),
                spec,
            )),
            DeployOperation::RemoveContainer { .. }
            | DeployOperation::PrepareVolumes { .. }
            | DeployOperation::WaitHealthy { .. }
            | DeployOperation::StopContainer { .. }
            | DeployOperation::UpdateContainer(_)
            | DeployOperation::StopHook { .. }
            | DeployOperation::RunHook { .. }
            | DeployOperation::RemoveVolume { .. } => None,
        }))
        .collect();
    retired
        .into_iter()
        .filter(|(_, retiring)| retiring.len() <= ployz_core::FENCED_RETIREMENTS)
        .filter(|(service, _)| {
            specs
                .iter()
                .all(|(of, spec)| of != service || one_target_per_hostname(spec))
        })
        .map(|(service, retiring)| {
            let copies = || {
                snapshot
                    .containers
                    .iter()
                    .filter(|copy| copy.identity() == service)
            };
            let planned_in = copies()
                .filter(|copy| *copy.rotation() == CopyRotation::In)
                .map(|copy| copy.container_id)
                .collect();
            let in_snapshot = copies().map(|copy| copy.container_id).collect();
            (
                service,
                super::cleanup::PlannedCopies {
                    planned_in,
                    retiring,
                    in_snapshot,
                },
            )
        })
        .collect()
}

impl DeployPlan {
    /// Informational output, never an input to execution.
    #[must_use]
    pub fn preview(&self) -> &DeployPreview {
        &self.preview
    }

    pub(super) fn operations(&self) -> &[DeployOperation] {
        &self.operations
    }

    /// The Servers the snapshot saw a copy of `service` In on.
    pub(super) fn serving(&self, service: &ServiceName) -> BTreeSet<MachineId> {
        (self.facts.serving.iter())
            .filter(|(key, _)| key.namespace == self.preview.namespace && key.name == *service)
            .flat_map(|(_, copies)| copies.values().copied())
            .collect()
    }

    /// Every Server this plan's run sends a change to: each operation's, the source each
    /// hand-over pulls from, each Server a hook clears an old one on, each Server an asked
    /// snapshot is taken on, and each Server a stop-first hand-off of an earlier run is
    /// restored on. A run that leases Servers needs all of these.
    #[must_use]
    pub fn servers(&self) -> BTreeSet<MachineId> {
        let operations = self.operations.iter().flat_map(|operation| {
            let from = if let DeployOperation::ReplaceContainer(replacement) = operation {
                replacement
                    .hand_over
                    .as_ref()
                    .map(|hand_over| hand_over.from)
            } else {
                None
            };
            std::iter::once(operation.machine_id()).chain(from)
        });
        let old_hooks = (self.operations.iter())
            .filter_map(|operation| {
                if let DeployOperation::RunHook {
                    old_hook_containers,
                    ..
                } = operation
                {
                    Some(old_hook_containers)
                } else {
                    None
                }
            })
            .flatten()
            .map(|(machine_id, _)| *machine_id);
        let asked = (self.facts.asked.values())
            .flat_map(|asked| asked.volumes.iter().map(|volume| volume.server));
        let handed_off = (self.facts.handed_off.iter()).map(|(machine_id, ..)| *machine_id);
        (operations.chain(old_hooks))
            .chain(asked)
            .chain(handed_off)
            .collect()
    }

    /// Service graph the executor walks, in execution order.
    #[must_use]
    pub fn groups(&self) -> &[ServiceGroup] {
        &self.groups
    }

    pub(super) const fn registry_logins(
        &self,
    ) -> &std::collections::BTreeMap<ployz_core::ServiceName, ployz_core::SealedLogin> {
        &self.registry_logins
    }

    #[must_use]
    pub const fn machine_names(&self) -> &BTreeMap<MachineId, ployz_core::MachineName> {
        &self.facts.machine_names
    }

    pub(super) const fn facts(&self) -> &Facts {
        &self.facts
    }

    pub(super) fn pending_rows(&self) -> Vec<super::OperationRow> {
        self.operations
            .iter()
            .zip(&self.preview.operations)
            .enumerate()
            .map(|(index, (operation, row))| {
                super::OperationRow::pending(
                    u32::try_from(index).unwrap_or(u32::MAX),
                    operation.clone(),
                    row.machine_name.clone(),
                    row.display_name.clone(),
                    row.service_name.clone(),
                )
            })
            .collect()
    }

    pub(super) fn hint_images(&mut self, hints: crate::image::ImageHints) {
        self.facts.image_hints = hints;
    }

    pub(super) fn prepend_warnings(&mut self, warnings: Vec<DeployWarning>) {
        self.preview.warnings.splice(0..0, warnings);
    }

    #[cfg(test)]
    pub(super) fn for_execution_test(
        operations: Vec<DeployOperation>,
        namespace: Namespace,
    ) -> Self {
        let groups = test_groups(&operations);
        Self::for_execution_test_with_groups(operations, namespace, groups)
    }

    #[cfg(test)]
    pub(super) fn for_execution_test_with_groups(
        operations: Vec<DeployOperation>,
        namespace: Namespace,
        groups: Vec<ServiceGroup>,
    ) -> Self {
        let rows = super::pending_rows(&operations, &DeploySnapshot::default());
        Self {
            operations,
            groups,
            preview: DeployPreview::new(rows, Vec::new(), namespace),
            registry_logins: std::collections::BTreeMap::new(),
            facts: Facts::default(),
            unasked_weighed: BTreeSet::new(),
        }
    }

    /// Its rows name the Service of each copy `snapshot` holds, as a planned Deploy's do.
    #[cfg(test)]
    pub(super) fn with_snapshot(mut self, snapshot: &DeploySnapshot) -> Self {
        self.preview.operations = super::pending_rows(&self.operations, snapshot);
        self
    }

    #[cfg(test)]
    pub(super) fn with_serving(
        mut self,
        service: QualifiedService,
        copies: BTreeMap<ContainerId, MachineId>,
    ) -> Self {
        self.facts.serving.insert(service, copies);
        self
    }

    /// This Deploy removes `services`, by name or by pruning.
    #[cfg(test)]
    pub(super) fn with_retiring(mut self, services: &[ServiceKey]) -> Self {
        self.facts.retiring = services.iter().cloned().collect();
        self
    }

    /// The entry's path probes found large packets to `machines` dropped.
    #[cfg(test)]
    pub(super) fn with_dropped_large_packets(mut self, machines: &[MachineId]) -> Self {
        self.facts.dropped_large_packets = machines.iter().copied().collect();
        self
    }

    pub(super) fn with_chosen_ssh(
        mut self,
        chosen_ssh: BTreeMap<MachineId, crate::shown::Shown>,
    ) -> Self {
        self.facts.chosen_ssh = chosen_ssh;
        self
    }

    #[cfg(test)]
    pub(super) fn with_machine_names(mut self, machines: &[MachineId]) -> Self {
        self.facts.machine_names = machines
            .iter()
            .map(|id| {
                let hex = id.to_string().chars().next().expect("a machine id");
                let name = ployz_core::MachineName::parse(format!("machine-{hex}")).unwrap();
                (*id, name)
            })
            .collect();
        self
    }

    /// The plan's snapshot listed no Containers on `machines`, as for a Down Machine.
    #[cfg(test)]
    pub(super) fn with_unobserved(mut self, machines: &[MachineId]) -> Self {
        self.facts.unobserved_containers.extend(machines);
        self
    }

    /// `machines` read Up but left the plan's listing unanswered, so they ack nothing.
    #[cfg(test)]
    pub(super) fn with_acks_unwritten(mut self, machines: &[MachineId]) -> Self {
        self.facts.unobserved_containers.extend(machines);
        self.facts.acks_unwritten.extend(machines);
        self
    }

    #[cfg(test)]
    pub(super) fn with_skips_proxy_wait(mut self, services: &[QualifiedService]) -> Self {
        let in_snapshot: BTreeSet<ContainerId> = self
            .operations
            .iter()
            .filter_map(|operation| match operation {
                DeployOperation::ReplaceContainer(replacement) => {
                    Some(replacement.old_container_id)
                }
                DeployOperation::RemoveContainer { container_id, .. } => Some(*container_id),
                DeployOperation::PrepareVolumes { .. }
                | DeployOperation::WaitHealthy { .. }
                | DeployOperation::RunContainer { .. }
                | DeployOperation::StopContainer { .. }
                | DeployOperation::UpdateContainer(_)
                | DeployOperation::StopHook { .. }
                | DeployOperation::RunHook { .. }
                | DeployOperation::RemoveVolume { .. } => None,
            })
            .collect();
        self.facts.skips_proxy_wait = services
            .iter()
            .map(|service| {
                let copies = super::cleanup::PlannedCopies {
                    in_snapshot: in_snapshot.clone(),
                    ..Default::default()
                };
                (service.clone(), copies)
            })
            .collect();
        self
    }

    /// The plan's snapshot listed `copy` as its Namespace's newest.
    #[cfg(test)]
    pub(super) fn with_newest_copy(mut self, copy: ContainerObservation) -> Self {
        self.facts.newest_copy = Some(copy);
        self
    }
}

/// One group per Service in operation order, each after the one before it, so
/// a flat test plan runs as the sequential executor ran it. Operations naming
/// no Service join the Service before them; leading Volume work is the prelude
/// and anything after the last Service is the tail.
#[cfg(test)]
pub(super) fn test_groups(operations: &[DeployOperation]) -> Vec<ServiceGroup> {
    let mut groups: Vec<ServiceGroup> = Vec::new();
    let mut ranges: Vec<(Option<ServiceName>, bool, std::ops::Range<usize>)> = Vec::new();
    for (index, operation) in operations.iter().enumerate() {
        let prelude = matches!(operation, DeployOperation::PrepareVolumes { .. });
        let service = operation.service_name().cloned();
        match ranges.last_mut() {
            Some((current, false, range))
                if !prelude && (service.is_none() || *current == service) && current.is_some() =>
            {
                range.end = index + 1;
            }
            Some((None, was_prelude, range)) if service.is_none() && prelude == *was_prelude => {
                range.end = index + 1;
            }
            _ => ranges.push((service, prelude, index..index + 1)),
        }
    }
    let mut previous: Option<ServiceName> = None;
    for (service, prelude, range) in ranges {
        match (service, prelude) {
            (None, true) => groups.push(unowned_group(operations, GroupRole::Prelude, range)),
            (None, false) => {
                let every_service = groups.iter().filter_map(ServiceGroup::service).cloned();
                let tail = GroupRole::Tail(every_service.collect());
                groups.push(unowned_group(operations, tail, range));
            }
            (Some(service), _) => {
                let dependencies = previous.iter().cloned().collect();
                groups.extend(service_group(
                    operations,
                    service.clone(),
                    (dependencies, Vec::new()),
                    range,
                ));
                previous = Some(service);
            }
        }
    }
    groups
}

/// A Service's group, and after it the group of its rollout's removals, which
/// run once the Service is published.
fn service_group(
    operations: &[DeployOperation],
    service: ServiceName,
    (dependencies, drained): (Vec<ServiceName>, Vec<ServiceName>),
    range: std::ops::Range<usize>,
) -> Vec<ServiceGroup> {
    let publish = operations
        .get(range.clone())
        .expect("group ranges index this plan's operations")
        .iter()
        .any(|operation| creates_container(operation) || rollout_removal(operation));
    let (steps, removals) = stages(operations, range, publish);
    let mut groups = vec![ServiceGroup {
        role: GroupRole::Service {
            service: service.clone(),
            dependencies,
            drained,
            publish,
        },
        steps,
    }];
    if !removals.is_empty() {
        groups.push(ServiceGroup {
            role: GroupRole::Removals(service),
            steps: removals,
        });
    }
    groups
}

/// A group of operations no Service owns, such as Volume work.
fn unowned_group(
    operations: &[DeployOperation],
    role: GroupRole,
    range: std::ops::Range<usize>,
) -> ServiceGroup {
    let (steps, _) = stages(operations, range, false);
    ServiceGroup { role, steps }
}

fn rollout_removal(operation: &DeployOperation) -> bool {
    TaskKind::of(operation) == TaskKind::Unroute
}

/// The steps of the operations in `range`, and apart from them, when
/// `split_removals`, what waits for the Service's flip: the rollout removals, and before them
/// each kept copy's change when new copies start. A rollout that fails discards its new copies,
/// and a kept copy that already said their count would bring them back in a later Deploy.
fn stages(
    operations: &[DeployOperation],
    range: std::ops::Range<usize>,
    split_removals: bool,
) -> (Vec<Stage>, Vec<Stage>) {
    let indexed = || {
        operations
            .iter()
            .enumerate()
            .take(range.end)
            .skip(range.start)
    };
    let starting = indexed().any(|(_, operation)| creates_container(operation));
    let rolling = indexed().any(|(_, operation)| {
        operation
            .spec()
            .is_some_and(|spec| spec.update.order == UpdateOrder::Rolling)
    });
    let mut steps: Vec<Stage> = Vec::new();
    let mut starts: Vec<usize> = Vec::new();
    let flush = |steps: &mut Vec<Stage>, starts: &mut Vec<usize>| {
        if !rolling {
            if !starts.is_empty() {
                steps.push(Stage::Parallel(std::mem::take(starts)));
            }
            return;
        }
        let mut machines: Vec<(MachineId, Vec<usize>)> = Vec::new();
        for index in starts.drain(..) {
            let machine = operations
                .get(index)
                .expect("group ranges index this plan's operations")
                .machine_id();
            match machines.iter_mut().find(|(owner, _)| *owner == machine) {
                Some((_, indices)) => indices.push(index),
                None => machines.push((machine, vec![index])),
            }
        }
        steps.extend(
            machines
                .into_iter()
                .map(|(_, indices)| Stage::Parallel(indices)),
        );
    };
    let mut removals = Vec::new();
    for (index, operation) in indexed() {
        let updates = TaskKind::of(operation) == TaskKind::Update;
        if split_removals && (rollout_removal(operation) || (starting && updates)) {
            removals.push(Stage::Serial(index));
        } else if creates_container(operation) {
            starts.push(index);
        } else {
            flush(&mut steps, &mut starts);
            steps.push(Stage::Serial(index));
        }
    }
    flush(&mut steps, &mut starts);
    (steps, removals)
}

impl std::ops::Deref for DeployPlan {
    type Target = DeployPreview;

    fn deref(&self) -> &Self::Target {
        self.preview()
    }
}

/// Plan removal of observer-visible compute for `namespace`.
///
/// Empty target is full reconciliation of nothing: owned Services are obsolete.
/// Managed volumes stay in `preserved_volumes` unless `volumes` is
/// [`VolumeFate::Destroy`] and pruning is not refused. Incomplete snapshots
/// reuse [`DeployIntent::prune_refusal`]; reserved names are refused at the
/// command boundary by [`crate::namespace::refuse_reserved`].
///
/// # Errors
///
/// Returns when [`preview_deploy`] cannot produce a preview.
pub fn plan_namespace_removal(
    namespace: &Namespace,
    snapshot: &DeploySnapshot,
    volumes: VolumeFate,
) -> Result<DeployPreview, PlanError> {
    Ok(prepare_namespace_removal(namespace, snapshot, volumes)?.preview)
}

pub(super) fn prepare_namespace_removal(
    namespace: &Namespace,
    snapshot: &DeploySnapshot,
    volumes: VolumeFate,
) -> Result<DeployPlan, PlanError> {
    let intent = DeployIntent::apply_all(namespace.clone(), [], PlanOptions::default());
    let mut planned = plan_operations(&intent, snapshot)?;
    if volumes == VolumeFate::Destroy && planned.prune_refusal.is_none() {
        let first = planned.operations.len();
        planned
            .operations
            .extend(planned.preserved_volumes.drain(..).map(|volume| {
                DeployOperation::RemoveVolume {
                    id: snapshot.volume_snapshot.observed(volume.id),
                }
            }));
        // Volume removal joins the tail so it runs after every stop, one at a time.
        let range = first..planned.operations.len();
        match planned.groups.last_mut() {
            Some(
                tail @ ServiceGroup {
                    role: GroupRole::Tail(_),
                    ..
                },
            ) if !range.is_empty() => {
                tail.steps.extend(range.map(Stage::Serial));
            }
            _ if !range.is_empty() => {
                let every_service = planned
                    .groups
                    .iter()
                    .filter_map(ServiceGroup::service)
                    .cloned()
                    .collect();
                let tail = GroupRole::Tail(every_service);
                planned
                    .groups
                    .push(unowned_group(&planned.operations, tail, range));
            }
            _ => {}
        }
    }
    Ok(seal_plan(planned, snapshot, namespace))
}

/// Data Loss implied by a Namespace-removal preview.
///
/// Preserve previews are empty. Destroy names each `RemoveVolume`. Completeness
/// is the caller's check; this listing is not a Cluster view.
#[must_use]
pub fn data_loss_from_plan(preview: &DeployPreview) -> ObservedDataLoss {
    ObservedDataLoss {
        data_loss: preview
            .operations
            .iter()
            .filter_map(|row| remove_volume_loss(&row.operation))
            .collect(),
    }
}

fn remove_volume_loss(operation: &DeployOperation) -> Option<DataLoss> {
    let DeployOperation::RemoveVolume { id } = operation else {
        return None;
    };
    Some(DataLoss::DockerVolume { id: id.clone() })
}

/// Calculate a Deploy Preview for this Intent against this Snapshot.
///
/// Expands applied Cluster Domain hostnames, binds Namespace volumes once, then
/// constructs pending operation rows. Does not mutate `intent`.
///
/// Matching and replacement use only Containers owned by
/// [`DeployIntent::namespace`]. Empty `options.selected` is a full
/// reconciliation of `target`. Non-empty
/// `selected` is partial: those names expand through dependencies that are also
/// in `target`. Other target Services are unchanged. Visible obsolete Services
/// owned by that user Namespace are removed after desired work when pruning is
/// not refused; otherwise they are listed as `would_remove`.
///
/// # Errors
///
/// Returns when hostname conflicts,
/// placement, volumes, service identity, or the apply-set dependency graph
/// cannot produce a preview.
pub fn preview_deploy(
    intent: &DeployIntent,
    snapshot: &DeploySnapshot,
) -> Result<DeployPreview, PlanError> {
    Ok(plan_deploy(intent, snapshot)?.preview)
}

/// Admit a Deploy for confirmation against this observer-relative snapshot.
///
/// # Errors
/// Returns the same admission failures as [`preview_deploy`].
pub fn plan_deploy(
    intent: &DeployIntent,
    snapshot: &DeploySnapshot,
) -> Result<DeployPlan, PlanError> {
    Ok(admit(intent, snapshot, plan_operations(intent, snapshot)?))
}

fn admit(intent: &DeployIntent, snapshot: &DeploySnapshot, mut planned: Planned) -> DeployPlan {
    let budgets = std::mem::take(&mut planned.volumes.budgets);
    let mut plan = seal_plan(planned, snapshot, &intent.namespace);
    plan.registry_logins.clone_from(&intent.registry_logins);
    plan.facts.asked = asked_snapshots(intent, snapshot);
    plan.facts.volume_names.clone_from(&intent.volume_names);
    for storage in &budgets {
        let budget = &storage.budget;
        let remaining_bytes = budget
            .available_bytes
            .saturating_sub(budget.reserve_bytes)
            .saturating_sub(budget.required_growth_bytes);
        if budget.required_growth_bytes > 0 && remaining_bytes < ployz_core::STORAGE_GIB {
            plan.preview.warnings.push(DeployWarning::StorageHeadroom {
                machine_id: storage.machine_id,
                remaining_bytes,
            });
        }
    }
    plan.preview.storage = budgets;
    plan
}

/// What brings back one ingress Server's Ingress Proxy.
#[derive(Clone, Debug, PartialEq)]
pub enum SlotAction {
    /// No Ingress Proxy Docker can start is observed there, so its daemon creates one.
    Create,
    /// The newest Ingress Proxy at rest there starts again as it is.
    Start(ContainerId),
    /// Its Ingress Proxy keeps restarting, the newest given. Starting or recreating it
    /// would crash the same way, so the Server's repair fails with no work.
    Restarting(ContainerId),
    /// The Server's containers went unobserved, so it was not checked.
    Unchecked(String),
}

/// One ingress Server's repair.
#[derive(Clone, Debug)]
pub struct SlotRepair {
    pub machine_id: MachineId,
    pub action: SlotAction,
}

/// Each ingress Server's repair, with the system Containers they were planned from: the
/// entry's stored rows, and the live listing of each Server asked.
#[derive(Clone, Debug)]
pub struct IngressRepairs {
    pub repairs: Vec<SlotRepair>,
    pub system: Vec<ContainerObservation>,
}

/// Plan each ingress Server of `snapshot` on its own: start the newest Ingress Proxy at
/// rest there, create one where none Docker can start is observed, and list the Servers
/// that went unobserved. Each Server's daemon chooses what it creates.
#[must_use]
pub fn plan_ingress_repairs(snapshot: &DeploySnapshot) -> Vec<SlotRepair> {
    let unchecked = snapshot
        .unobserved_ingress()
        .into_iter()
        .map(|(machine, cause)| SlotRepair {
            machine_id: machine.machine.id,
            action: SlotAction::Unchecked(cause),
        });
    let repairs = snapshot
        .empty_ingress()
        .into_iter()
        .map(|empty| SlotRepair {
            machine_id: empty.machine.machine.id,
            action: match empty.held {
                HeldIngress::Stopped(stopped) => SlotAction::Start(stopped.container_id),
                HeldIngress::Restarting(restarting) => {
                    SlotAction::Restarting(restarting.container_id)
                }
                HeldIngress::Dead(_) | HeldIngress::None => SlotAction::Create,
            },
        });
    let mut all: Vec<_> = repairs.chain(unchecked).collect();
    all.sort_by_key(|repair| repair.machine_id);
    all
}

/// `repairs` without the unchecked Servers that left since the plan read membership,
/// by `reread`, a later read of it: one no longer listed went with its ingress role.
/// A plan can read membership just before a Leave and then time out on the Server as
/// it goes (#3288). Without a re-read, the repairs stand.
#[must_use]
pub fn without_departed(
    repairs: Vec<SlotRepair>,
    reread: Option<&[MachineObservation]>,
) -> Vec<SlotRepair> {
    let Some(reread) = reread else {
        return repairs;
    };
    repairs
        .into_iter()
        .filter(|repair| {
            !matches!(repair.action, SlotAction::Unchecked(_))
                || reread
                    .iter()
                    .any(|machine| machine.machine.id == repair.machine_id)
        })
        .collect()
}

/// The Servers each deployed Service has a copy on once every operation completes.
/// An operation that names an observed copy replaces, updates, stops or removes it,
/// so every copy no operation names stays where it is.
fn placed_on(
    planned: &Planned,
    snapshot: &DeploySnapshot,
    namespace: &Namespace,
) -> BTreeMap<ServiceName, BTreeSet<MachineId>> {
    let named: BTreeSet<ContainerId> = planned
        .operations
        .iter()
        .filter_map(DeployOperation::container_id)
        .collect();
    let observed_services = snapshot.services_in(namespace);
    planned
        .groups
        .iter()
        .filter_map(ServiceGroup::service)
        .map(|service| {
            let id = resolved_id(&observed_services, service);
            let kept = observed_services
                .iter()
                .filter(|observed| id == Some(observed.service_id))
                .flat_map(|observed| &observed.containers)
                .map(ServiceContainer::as_observation)
                .filter(|copy| !named.contains(&copy.container_id))
                .map(|copy| copy.machine_id);
            let started = planned
                .operations
                .iter()
                .filter(|operation| {
                    matches!(
                        operation,
                        DeployOperation::RunContainer { .. }
                            | DeployOperation::ReplaceContainer(_)
                            | DeployOperation::UpdateContainer(_)
                    ) && operation.service_name() == Some(service)
                })
                .map(DeployOperation::machine_id);
            (service.clone(), kept.chain(started).collect())
        })
        .collect()
}

/// Each Service's copies that leave a Server for another: per Server, the copies a Deploy
/// starts less the running copies it removes, with each Server that loses copies paired
/// with one that gains them.
fn moves(planned: &Planned, snapshot: &DeploySnapshot, namespace: &Namespace) -> Vec<CopyMove> {
    let deployed = planned.groups.iter().filter_map(ServiceGroup::service);
    let services = snapshot.services_in(namespace);
    let names = by_service_id(&services, deployed, |name| name);
    let running = services
        .iter()
        .flat_map(|observed| {
            // A copy counts under the name this Deploy gives its Service, whatever name a
            // rename left it under.
            let name = names
                .get(&observed.service_id)
                .map_or_else(|| observed.identity.name.clone(), |name| (*name).clone());
            observed
                .containers
                .iter()
                .map(ServiceContainer::as_observation)
                .filter(|copy| super::is_active_runtime(&copy.runtime))
                .map(move |copy| (copy.container_id, name.clone()))
        })
        .collect::<BTreeMap<_, _>>();
    let mut change = BTreeMap::<ServiceName, BTreeMap<MachineId, isize>>::new();
    for operation in &planned.operations {
        match operation {
            DeployOperation::RunContainer {
                machine_id, spec, ..
            } => {
                *change
                    .entry(spec.name.clone())
                    .or_default()
                    .entry(*machine_id)
                    .or_default() += 1;
            }
            DeployOperation::RemoveContainer {
                machine_id,
                container_id,
                purpose: ployz_core::RemoveContainerPurpose::Rollout,
                ..
            } => {
                if let Some(service) = running.get(container_id) {
                    *change
                        .entry(service.clone())
                        .or_default()
                        .entry(*machine_id)
                        .or_default() -= 1;
                }
            }
            DeployOperation::PrepareVolumes { .. }
            | DeployOperation::WaitHealthy { .. }
            | DeployOperation::StopContainer { .. }
            | DeployOperation::RemoveContainer { .. }
            | DeployOperation::ReplaceContainer(_)
            | DeployOperation::UpdateContainer(_)
            | DeployOperation::StopHook { .. }
            | DeployOperation::RunHook { .. }
            | DeployOperation::RemoveVolume { .. } => {}
        }
    }
    let mut moves = Vec::new();
    for (service, by_machine) in change {
        let repeat = |sign: isize| {
            by_machine
                .iter()
                .filter(move |(_, count)| count.signum() == sign)
                .flat_map(|(machine_id, count)| {
                    std::iter::repeat_n(*machine_id, count.unsigned_abs())
                })
        };
        moves.extend(repeat(-1).zip(repeat(1)).map(|(from, to)| CopyMove {
            service: service.clone(),
            from,
            to,
        }));
    }
    moves
}

/// The Volume `new` mounts and `old` doesn't, with the one `old` has in its place.
fn left_volume(old: &ContainerObservation, new: &ContainerObservation) -> Option<LeftVolume> {
    let [old, new] = [old, new].map(|copy| {
        (copy.resolved_spec.volume_graph().mounted_volumes())
            .filter_map(|volume| volume.source.declared_name().cloned())
            .collect::<BTreeSet<_>>()
    });
    Some(LeftVolume {
        volume: new.difference(&old).next()?.clone(),
        back_on: old.difference(&new).next()?.clone(),
    })
}

fn seal_plan(planned: Planned, snapshot: &DeploySnapshot, namespace: &Namespace) -> DeployPlan {
    let not_switched = super::cleanup::Handoffs::not_switched(&snapshot.containers);
    let unasked_weighed = planned.unasked_weighed.clone();
    let skips_proxy_wait = skips_proxy_wait(&planned.operations, snapshot, namespace);
    let placed_on = placed_on(&planned, snapshot, namespace);
    let moves = moves(&planned, snapshot, namespace);
    let preview = DeployPreview {
        storage: Vec::new(),
        namespace: namespace.clone(),
        operations: super::pending_rows(&planned.operations, snapshot),
        warnings: planned.warnings,
        volumes_to_create: planned
            .volumes
            .creates
            .into_iter()
            .filter_map(|(machine_id, volume, first_copy)| {
                let (name, maximum_bytes) = match volume.source.kind() {
                    ployz_core::RawVolumeSource::Ordinary { name, .. } => (name.clone(), None),
                    ployz_core::RawVolumeSource::Provisioned {
                        name,
                        maximum_bytes,
                        ..
                    } => (name.clone(), Some(*maximum_bytes)),
                    ployz_core::RawVolumeSource::External { .. }
                    | ployz_core::RawVolumeSource::Bind { .. }
                    | ployz_core::RawVolumeSource::Tmpfs { .. } => return None,
                };
                Some(VolumeToCreate {
                    machine_id,
                    machine_name: snapshot
                        .machine(machine_id)
                        .map(|machine| machine.machine.name.clone()),
                    name,
                    maximum_bytes,
                    first_copy,
                })
            })
            .collect(),
        would_remove: planned.would_remove,
        preserved_volumes: planned.preserved_volumes,
        prune_refusal: planned.prune_refusal,
        depths: super::schedule::depths(&planned.groups),
        dependencies: super::schedule::dependencies(&planned.groups),
        placed_on,
        blocked: planned.blocked,
        waiting: planned.waiting,
        moves,
    };
    DeployPlan {
        operations: planned.operations,
        groups: planned.groups,
        preview,
        registry_logins: std::collections::BTreeMap::new(),
        facts: Facts {
            machine_names: super::progress::machine_names(snapshot),
            retiring: planned.retiring.into_iter().collect(),
            unobserved_containers: snapshot.listing_gaps().map(|gap| gap.machine).collect(),
            serving: snapshot
                .containers
                .iter()
                .filter(|copy| {
                    copy.kind == ployz_core::ContainerKind::ServiceContainer
                        && *copy.rotation() == ployz_core::CopyRotation::In
                })
                .fold(BTreeMap::new(), |mut serving, copy| {
                    serving
                        .entry(copy.identity())
                        .or_insert_with(BTreeMap::new)
                        .insert(copy.container_id, copy.machine_id);
                    serving
                }),
            without_hostname: snapshot
                .containers
                .iter()
                .filter(|copy| !copy.resolved_spec.publishes_hostname())
                .map(|copy| copy.container_id)
                .collect(),
            dropped_large_packets: snapshot
                .listing_gaps()
                .filter(|gap| gap.large_packets)
                .map(|gap| gap.machine)
                .collect(),
            acks_unwritten: snapshot
                .listing_gaps()
                .filter(|gap| {
                    gap.silent
                        && !gap.large_packets
                        && snapshot
                            .machine(gap.machine)
                            .is_some_and(|machine| machine.membership == MembershipObservation::Up)
                })
                .map(|gap| gap.machine)
                .collect(),
            newest_copy: snapshot
                .containers
                .iter()
                .chain(snapshot.census.iter().flat_map(|census| &census.containers))
                .filter(|copy| {
                    copy.kind == ContainerKind::ServiceContainer && copy.namespace == *namespace
                })
                .max_by_key(|copy| copy.copy_gen())
                .cloned(),
            skips_proxy_wait,
            strays: planned.strays,
            left_volumes: (snapshot.containers.iter())
                .filter(|copy| copy.namespace == *namespace && not_switched.holds(copy))
                .filter_map(|old| {
                    let new = (snapshot.containers.iter())
                        .find(|copy| Some(copy.container_id) == old.replaced_by)?;
                    Some((old.service_name().clone(), left_volume(old, new)?))
                })
                .collect(),
            handed_off: snapshot
                .containers
                .iter()
                .filter(|copy| not_switched.holds(copy))
                .filter_map(|copy| {
                    Some((
                        copy.machine_id,
                        copy.identity(),
                        copy.handed_off.clone()?,
                        copy.service_id(),
                    ))
                })
                .collect(),
            image_hints: crate::image::ImageHints::unread(),
            chosen_ssh: BTreeMap::new(),
            asked: BTreeMap::new(),
            volume_names: BTreeMap::new(),
        },
        unasked_weighed,
    }
}

fn plan_operations(intent: &DeployIntent, snapshot: &DeploySnapshot) -> Result<Planned, PlanError> {
    let bound = bind(intent, snapshot)?;
    let left = left_pending(intent, &bound.requested, snapshot);
    if left.is_empty() {
        return assemble_plan(intent, bound, snapshot);
    }
    // Placement plans as if these are gone, and each goes before any copy starts.
    // One its removal leaves running still holds its bridge endpoint, which the
    // Machine's free count never gave back, and its host ports, so a copy placed on
    // them fails to start rather than oversubscribing the Machine.
    let mut rest = snapshot.clone();
    rest.containers
        .retain(|container| !left.contains(&container.container_id));
    let mut planned = assemble_plan(intent, bound, &rest)?;
    let first = planned.operations.len();
    for container in snapshot
        .containers
        .iter()
        .filter(|container| left.contains(&container.container_id))
    {
        planned
            .strays
            .insert(planned.operations.len(), container.service_name().clone());
        planned.operations.push(DeployOperation::RemoveContainer {
            machine_id: container.machine_id,
            container_id: container.container_id,
            purpose: ployz_core::RemoveContainerPurpose::Rollout,
            anonymous_volumes: ployz_core::AnonymousVolumes::keep(),
        });
    }
    planned.groups.insert(
        0,
        ServiceGroup {
            role: GroupRole::Prelude,
            steps: vec![Stage::Parallel((first..planned.operations.len()).collect())],
        },
    );
    Ok(planned)
}

/// The copies that runs in a runner's `ended_runs` left Pending of a Service this
/// Deploy places. They were never routed and no run can bring them In, so the Deploy
/// removes them before it starts anything, and a failing Deploy repeated leaves only
/// its own. Only a copy in a slot its own run keyed counts: a Replica Move's copy
/// carries the label of the Deploy it moved, and a Global copy's key names no run.
fn left_pending(
    intent: &DeployIntent,
    requested: &[RequestedServiceSpec],
    snapshot: &DeploySnapshot,
) -> BTreeSet<ContainerId> {
    let PlanMode::Runner { ended_runs, .. } = intent.options.mode() else {
        return BTreeSet::new();
    };
    if ended_runs.is_empty() || intent.namespace.is_system() {
        return BTreeSet::new();
    }
    let services = snapshot.services_in(&intent.namespace);
    snapshot
        .containers
        .iter()
        .filter(|container| {
            container.namespace == intent.namespace
                && container.kind == ployz_core::ContainerKind::ServiceContainer
                && container.rotation == Some(CopyRotation::Pending)
                && requested.iter().any(|spec| {
                    spec.name == *container.service_name()
                        || resolved_id(&services, &spec.name) == Some(container.service_id())
                })
                && container
                    .deploy_label()
                    .is_some_and(|run| ended_runs.contains(&run) && container.made_under(&run))
        })
        .map(|container| container.container_id)
        .collect()
}

fn bind(intent: &DeployIntent, snapshot: &DeploySnapshot) -> Result<BoundIntent, PlanError> {
    check_removals(intent)?;
    let retiring = retiring_services(intent, snapshot);
    let volume_handovers = volume_handovers(intent, snapshot, &retiring)?;
    let handovers = hostname_handovers(intent, snapshot, &retiring, &volume_handovers)?;
    let specs = order_included(
        intent,
        &intent.applied_names(),
        &handovers,
        &volume_handovers,
    )?;
    let target: Vec<_> = intent
        .target
        .iter()
        .cloned()
        .map(|spec| scope_requested(spec, &intent.namespace))
        .collect::<Result<_, _>>()?;
    let requested = specs
        .into_iter()
        .map(|spec| {
            target
                .iter()
                .find(|candidate| candidate.name == spec.name)
                .expect("apply-set names are drawn from the Intent target")
                .clone()
        })
        .collect::<Vec<_>>();
    refuse_login_on_old_ingress(&requested, snapshot)?;
    Ok(BoundIntent {
        target,
        requested,
        handovers,
        volume_handovers,
        retiring,
    })
}

fn refuse_login_on_old_ingress(
    requested: &[RequestedServiceSpec],
    snapshot: &DeploySnapshot,
) -> Result<(), PlanError> {
    let Some(spec) = requested.iter().find(|spec| {
        spec.ports.iter().any(|port| {
            matches!(
                port,
                ployz_core::PortPublication::Ingress { login: Some(_), .. }
            )
        })
    }) else {
        return Ok(());
    };
    let names = snapshot
        .machines
        .iter()
        .filter(|machine| {
            machine.machine.accepts_ingress
                && machine
                    .machine
                    .runtime
                    .claim(ployz_core::INGRESS_LOGIN_CAPABILITY)
                    != ployz_core::Claim::Advertises
        })
        .map(|machine| machine.machine.name.clone())
        .collect::<Vec<_>>();
    if names.is_empty() {
        return Ok(());
    }
    Err(PlanError::IngressLoginUnsupported {
        service: spec.name.clone(),
        names,
    })
}

fn refuse_volume_in_several_regions(spec: &RequestedServiceSpec) -> Result<(), PlanError> {
    let mounts_volume = || {
        spec.volume_graph()
            .mounted_volumes()
            .any(|volume| volume.source.managed_docker_volume_name().is_some())
    };
    if spec.regions.len() > 1 && mounts_volume() {
        return Err(PlanError::VolumeInSeveralRegions {
            service: spec.name.clone(),
        });
    }
    Ok(())
}

fn prune_refusal(
    intent: &DeployIntent,
    services: &[ServiceObservation],
    snapshot: &DeploySnapshot,
) -> Option<PruneRefusal> {
    let complete = snapshot.is_observer_complete()
        && (intent.prune_refusal(true).is_some() || snapshot.census_misses().next().is_none());
    intent.prune_refusal(complete).or_else(|| {
        intent.options.admitted_prune.refusal(
            &routed_names(&obsolete_services(intent, services), services)
                .into_iter()
                .filter(|service| !intent.options.removals.contains(&service.name))
                .collect::<Vec<_>>(),
        )
    })
}

/// The Services this Deploy retires: what a full Deploy prunes, and the removals it
/// names. Absence is evidence only in a complete snapshot, so a partial one prunes
/// nothing. A named removal needs no such evidence: it goes ahead on the Servers the
/// snapshot observed, and the next full Deploy prunes a copy on one it couldn't check.
fn retiring_services(intent: &DeployIntent, snapshot: &DeploySnapshot) -> Vec<ServiceKey> {
    let services = retirable_services(intent, snapshot);
    let mut retiring = if prune_refusal(intent, &services, snapshot).is_none() {
        obsolete_services(intent, &services)
    } else {
        Vec::new()
    };
    for service in &services {
        if (intent.options.removals).take(&service.service_id, &service.identity.name)
            && !retiring.contains(&service.key())
        {
            retiring.push(service.key());
        }
    }
    retiring
}

#[derive(Debug, Error)]
pub(super) enum Widen {
    #[error("{0} is Global, so it touches every eligible Server")]
    Global(ServiceName),
    #[error("it deploys a reserved Namespace")]
    Reserved,
    #[error("it removes Services by name")]
    Removals,
    #[error("the client hasn't entered a Server")]
    NoEntry,
    #[error("the entry predates runtime rows")]
    PredatesRows,
    #[error("the entry's runtime rows didn't read: {0}")]
    RowsUnread(RpcError),
    #[error("the entry holds runtime rows it can't decode")]
    RowsUndecoded,
    #[error("Server {0} holds part of the Deploy but isn't in its membership read")]
    OffRoster(MachineId),
    #[error("reading the Servers it touches failed: {0}")]
    Unread(Box<super::DeployError>),
    #[error("planning the Servers it touches refused: {0}")]
    Refused(Box<super::DeployError>),
    #[error("{service} {does}, and the census hasn't heard from Server {machine}: {why}")]
    Unheard {
        service: ServiceName,
        does: &'static str,
        machine: MachineId,
        why: Box<RpcError>,
    },
    #[error("{service} runs a hook while another of its hooks runs on Server {machine}")]
    HookRunning {
        service: ServiceName,
        machine: MachineId,
    },
    #[error("a Service waits or is blocked")]
    Waits,
    #[error("it creates Docker Volumes")]
    CreatesVolumes,
    #[error("it places work on Server {0}, which it didn't list")]
    OffScope(MachineId),
    #[error("Server {0} lists the Namespace, but the entry's runtime rows don't show it yet")]
    Unrowed(MachineId),
    #[error("{}: {operation}", service.as_ref().map_or("", ServiceName::as_str))]
    Unwitnessed {
        service: Option<ServiceName>,
        operation: &'static str,
    },
}

pub(super) fn scopable(intent: &DeployIntent) -> Result<(), Widen> {
    if intent.namespace.is_system() {
        return Err(Widen::Reserved);
    }
    if !intent.options.removals.is_empty() {
        return Err(Widen::Removals);
    }
    match intent
        .target
        .iter()
        .find(|spec| matches!(spec.mode, ServiceMode::Global))
    {
        Some(spec) => Err(Widen::Global(spec.name.clone())),
        None => Ok(()),
    }
}

pub(super) fn scope(
    intent: &DeployIntent,
    view: &ployz_core::RuntimeView,
    roster: &[MachineObservation],
) -> Result<BTreeSet<MachineId>, Widen> {
    if [ployz_core::RowKind::Container, ployz_core::RowKind::Volume]
        .into_iter()
        .any(|kind| view.incomplete(kind).next().is_some())
    {
        return Err(Widen::RowsUndecoded);
    }
    let hostnames = intent
        .target
        .iter()
        .flat_map(|spec| explicit_ingress_hosts(&spec.ports))
        .collect::<BTreeSet<_>>();
    let mounted = intent
        .target
        .iter()
        .flat_map(|spec| {
            spec.volume_graph()
                .mounted_volumes()
                .filter_map(|volume| volume.source.docker_volume_name().cloned())
                .collect::<Vec<_>>()
        })
        .collect::<BTreeSet<_>>();
    let prefix = format!("{}_", intent.namespace);
    let holders = view
        .containers()
        .filter(|container| {
            container.namespace == intent.namespace
                || explicit_ingress_hosts(&container.resolved_spec.ports)
                    .any(|hostname| hostnames.contains(hostname))
        })
        .map(|container| container.machine_id)
        .chain(
            view.volumes()
                .filter(|volume| {
                    volume.id.name.as_str().starts_with(&prefix)
                        || mounted.contains(&volume.id.name)
                })
                .map(|volume| volume.id.machine_id),
        )
        .chain(intent.first_copies.values().copied())
        .collect::<BTreeSet<_>>();
    match holders
        .iter()
        .find(|holder| !roster.iter().any(|machine| machine.machine.id == **holder))
    {
        Some(off) => Err(Widen::OffRoster(*off)),
        None => Ok(holders),
    }
}

pub(super) fn services_starting_copies(plan: &DeployPlan) -> BTreeSet<&ServiceName> {
    plan.operations()
        .iter()
        .filter_map(|operation| {
            let DeployOperation::RunContainer { spec, .. } = operation else {
                return None;
            };
            Some(&spec.name)
        })
        .collect()
}

pub(super) fn picks(intent: &DeployIntent, snapshot: &DeploySnapshot) -> BTreeSet<MachineId> {
    plan_operations(intent, snapshot)
        .map(|planned| planned.unasked_weighed)
        .unwrap_or_default()
}

pub(super) fn witnessed(
    plan: &DeployPlan,
    snapshot: &DeploySnapshot,
    intent: &DeployIntent,
) -> Result<(), Widen> {
    let preview = plan.preview();
    if !preview.blocked.is_empty() || !preview.waiting.is_empty() {
        return Err(Widen::Waits);
    }
    if !preview.volumes_to_create.is_empty() {
        return Err(Widen::CreatesVolumes);
    }
    if let Some(machine_id) = plan.unasked_weighed.first() {
        return Err(Widen::OffScope(*machine_id));
    }
    let mounts = intent
        .target
        .iter()
        .filter(|spec| spec.volume_graph().mounted_volumes().next().is_some())
        .map(|spec| &spec.name)
        .collect::<BTreeSet<_>>();
    let mut unpaired_moves = BTreeMap::<(ServiceName, MachineId), usize>::new();
    for moved in &preview.moves {
        *unpaired_moves
            .entry((moved.service.clone(), moved.from))
            .or_default() += 1;
    }
    for operation in plan.operations() {
        if retires_by_name(operation) {
            continue;
        }
        let machine_id = operation.machine_id();
        if snapshot.unasked.contains(&machine_id) {
            return Err(Widen::OffScope(machine_id));
        }
        let mounts_a_volume = operation
            .service_name()
            .is_some_and(|name| mounts.contains(name));
        let because = if mounts_a_volume {
            Some("it mounts a Volume")
        } else if claims_a_hostname_anew(operation, snapshot, intent) {
            Some("it claims a hostname no running copy of its Service publishes")
        } else {
            unwitnessed(operation, snapshot, &mut unpaired_moves)
        };
        if let Some(because) = because {
            return Err(Widen::Unwitnessed {
                service: operation.service_name().cloned(),
                operation: because,
            });
        }
    }
    Ok(())
}

pub(super) fn hooks_run_alone(
    plan: &DeployPlan,
    snapshot: &DeploySnapshot,
    unlisted: &BTreeMap<MachineId, RpcError>,
) -> Result<(), Widen> {
    let stopped = plan
        .operations()
        .iter()
        .filter_map(|operation| {
            let DeployOperation::StopHook { container_id, .. } = operation else {
                return None;
            };
            Some(*container_id)
        })
        .collect::<BTreeSet<_>>();
    for operation in plan.operations() {
        let DeployOperation::RunHook { spec, .. } = operation else {
            continue;
        };
        if let Some((machine, why)) = unlisted.iter().next() {
            return Err(Widen::Unheard {
                service: spec.name.clone(),
                does: "runs a hook",
                machine: *machine,
                why: Box::new(why.clone()),
            });
        }
        if let Some(running) = snapshot
            .census
            .iter()
            .flat_map(|census| &census.containers)
            .find(|copy| {
                copy.kind == ContainerKind::PreDeployHook
                    && copy.resolved_spec.name == spec.name
                    && super::is_active_runtime(&copy.runtime)
                    && !stopped.contains(&copy.container_id)
            })
        {
            return Err(Widen::HookRunning {
                service: spec.name.clone(),
                machine: running.machine_id,
            });
        }
    }
    Ok(())
}

fn retires_by_name(operation: &DeployOperation) -> bool {
    matches!(
        operation,
        DeployOperation::RemoveContainer {
            purpose: ployz_core::RemoveContainerPurpose::Retire,
            ..
        }
    )
}

fn unwitnessed(
    operation: &DeployOperation,
    snapshot: &DeploySnapshot,
    unpaired_moves: &mut BTreeMap<(ServiceName, MachineId), usize>,
) -> Option<&'static str> {
    match operation {
        DeployOperation::ReplaceContainer(replacement) => {
            (!replaces_a_serving_copy_there(replacement, snapshot))
                .then_some("it replaces a copy that isn't running")
        }
        DeployOperation::RemoveContainer {
            machine_id,
            container_id,
            purpose: ployz_core::RemoveContainerPurpose::Rollout,
            ..
        } => (!moves_a_running_copy_off(*machine_id, *container_id, snapshot, unpaired_moves))
            .then_some("it takes a copy out"),
        DeployOperation::RemoveContainer { .. } => Some("it takes a copy out"),
        DeployOperation::RunContainer { .. }
        | DeployOperation::UpdateContainer(_)
        | DeployOperation::WaitHealthy { .. }
        | DeployOperation::RunHook { .. }
        | DeployOperation::StopHook { .. }
        | DeployOperation::StopContainer {
            purpose: ployz_core::StopContainerPurpose::FreeHostPorts,
            ..
        } => None,
        DeployOperation::StopContainer { .. } => Some("it takes a copy out"),
        DeployOperation::PrepareVolumes { .. } | DeployOperation::RemoveVolume { .. } => {
            Some("it prepares or removes Volumes")
        }
    }
}

fn replaces_a_serving_copy_there(
    replacement: &ReplacementOperation,
    snapshot: &DeploySnapshot,
) -> bool {
    snapshot.containers.iter().any(|copy| {
        copy.machine_id == replacement.machine_id
            && copy.container_id == replacement.old_container_id
            && super::is_active_runtime(&copy.runtime)
            && placement::serving_rotation(copy)
    })
}

fn moves_a_running_copy_off(
    machine_id: MachineId,
    container_id: ContainerId,
    snapshot: &DeploySnapshot,
    unpaired_moves: &mut BTreeMap<(ServiceName, MachineId), usize>,
) -> bool {
    let Some(copy) = snapshot.containers.iter().find(|copy| {
        copy.machine_id == machine_id
            && copy.container_id == container_id
            && super::is_active_runtime(&copy.runtime)
    }) else {
        return false;
    };
    let Some(unpaired) = unpaired_moves
        .get_mut(&(copy.service_name().clone(), machine_id))
        .filter(|unpaired| **unpaired > 0)
    else {
        return false;
    };
    *unpaired -= 1;
    true
}

fn claims_a_hostname_anew(
    operation: &DeployOperation,
    snapshot: &DeploySnapshot,
    intent: &DeployIntent,
) -> bool {
    let Some(spec) = operation.spec() else {
        return false;
    };
    let vouching = snapshot.containers.iter().filter(|copy| {
        copy.namespace == intent.namespace
            && copy.resolved_spec.name == spec.name
            && copy.signed() == intent.options.signs(&spec.name)
            && match operation.container_id() {
                Some(container_id) => {
                    copy.container_id == container_id && copy.machine_id == operation.machine_id()
                }
                None => {
                    super::is_active_runtime(&copy.runtime) && placement::serving_rotation(copy)
                }
            }
    });
    explicit_ingress_hosts(&spec.ports).any(|hostname| {
        !vouching.clone().any(|copy| {
            explicit_ingress_hosts(&copy.resolved_spec.ports).any(|held| held == hostname)
        })
    })
}

fn retirable_services(intent: &DeployIntent, snapshot: &DeploySnapshot) -> Vec<ServiceObservation> {
    let Some(census) = &snapshot.census else {
        return snapshot.services_in(&intent.namespace);
    };
    let listed = snapshot
        .containers
        .iter()
        .filter(|container| container.namespace == intent.namespace);
    let listed_ids = listed
        .clone()
        .map(|container| container.container_id)
        .collect::<BTreeSet<_>>();
    ployz_core::derive_services(
        listed.cloned().chain(
            census
                .containers
                .iter()
                .filter(|container| {
                    container.namespace == intent.namespace
                        && !listed_ids.contains(&container.container_id)
                })
                .cloned(),
        ),
    )
}

/// The hostnames moving between two Services this Deploy applies. Each one orders the
/// Service gaining it before the one dropping it, so a hostname whose gainer already
/// waits for its dropper can't move in this Deploy, and neither can one whose dropper
/// this Deploy leaves out.
fn hostname_handovers(
    intent: &DeployIntent,
    snapshot: &DeploySnapshot,
    retiring: &[ServiceKey],
    volume_handovers: &[VolumeHandover],
) -> Result<Vec<HostnameHandover>, PlanError> {
    let applied = intent.applied_names();
    let services = snapshot.services_in(&intent.namespace);
    let owners = |signed_only: bool| {
        hostname_owner_services(snapshot.containers.iter().filter(|container| {
            !retiring.contains(&container.service_key()) && (!signed_only || container.signed())
        }))
    };
    // A Service this Deploy signs takes a hostname from a publisher not admitted signed
    // without waiting for it, as `reject_hostname_conflicts` lets it.
    let (owners, signed_owners) = (owners(false), owners(true));
    let mut handovers: Vec<HostnameHandover> = Vec::new();
    for spec in intent
        .target
        .iter()
        .filter(|spec| applied.contains(&spec.name))
    {
        let owners = if intent.options.signs(&spec.name) {
            &signed_owners
        } else {
            &owners
        };
        let resolved = resolved_id(&services, &spec.name);
        for hostname in explicit_ingress_hosts(&spec.ports) {
            let Some((owner, owner_id)) = owners.get(hostname) else {
                continue;
            };
            if owner.namespace != intent.namespace
                || owner.name == spec.name
                || resolved == Some(*owner_id)
            {
                continue;
            }
            let Some(dropper) = intent.target.iter().find(|spec| spec.name == owner.name) else {
                continue;
            };
            if explicit_ingress_hosts(&dropper.ports).any(|kept| kept == hostname) {
                continue;
            }
            let refusal = if !applied.contains(&owner.name) {
                Some(HostnameRefusal::OwnerNotIncluded)
            } else {
                let edges = (handovers.as_slice(), volume_handovers);
                waits_for(intent, &applied, edges, &spec.name, &owner.name).map(|because| {
                    HostnameRefusal::GainerWaitsForOwner {
                        to: spec.name.clone(),
                        because,
                    }
                })
            };
            if let Some(refusal) = refusal {
                return Err(PlanError::HostnameConflict {
                    hostname: hostname.clone(),
                    owner: owner.clone(),
                    refusal,
                });
            }
            handovers.push(HostnameHandover {
                hostname: hostname.clone(),
                from: owner.name.clone(),
                to: spec.name.clone(),
            });
        }
    }
    Ok(handovers)
}

/// The Provisioned Volumes this Deploy moves from one applied Service to another. Each one
/// orders the Service dropping it before the one taking it up, so a Volume whose dropper
/// already waits for its taker can't move in this Deploy.
fn volume_handovers(
    intent: &DeployIntent,
    snapshot: &DeploySnapshot,
    retiring: &[ServiceKey],
) -> Result<Vec<VolumeHandover>, PlanError> {
    let applied = intent.applied_names();
    let mounted = |spec: &RequestedServiceSpec| -> BTreeSet<DockerVolumeName> {
        spec.volume_graph()
            .mounted_provisioned_volumes()
            .filter_map(|volume| {
                let mut source = volume.source.clone();
                source.scope_to_namespace(&intent.namespace);
                source.managed_docker_volume_name().cloned()
            })
            .collect()
    };
    let services = snapshot.services_in(&intent.namespace);
    let specs = intent
        .target
        .iter()
        .filter(|spec| applied.contains(&spec.name));
    let specs = by_service_id(&services, specs, |spec| &spec.name);
    let mut handovers = Vec::new();
    for container in snapshot.containers.iter().filter(|container| {
        container.namespace == intent.namespace
            && container.kind == ployz_core::ContainerKind::ServiceContainer
            && !retiring.contains(&container.service_key())
    }) {
        // The spec this Deploy gives the copy's Service, whatever name the copy routes under.
        let Some(from) = specs.get(&container.service_id()).copied() else {
            continue;
        };
        let kept = mounted(from);
        for held in container
            .resolved_spec
            .volume_graph()
            .mounted_provisioned_volumes()
            .filter_map(|volume| volume.source.managed_docker_volume_name())
            .filter(|held| !kept.contains(*held))
        {
            for to in intent.target.iter().filter(|spec| {
                spec.name != from.name
                    && applied.contains(&spec.name)
                    && mounted(spec).contains(held)
            }) {
                let handover = VolumeHandover {
                    volume: held.clone(),
                    from: from.name.clone(),
                    to: to.name.clone(),
                };
                if handovers.contains(&handover) {
                    continue;
                }
                if let Some(because) =
                    waits_for(intent, &applied, (&[], &handovers), &from.name, &to.name)
                {
                    return Err(PlanError::VolumeHandoverCycle {
                        volume: handover.volume().to_owned(),
                        from: handover.from,
                        to: handover.to,
                        because,
                    });
                }
                handovers.push(handover);
            }
        }
    }
    Ok(handovers)
}

/// Why `service` waits for `other` before it starts, if it does: a declared dependency or
/// a handover already ordered, directly or through other applied Services.
fn waits_for(
    intent: &DeployIntent,
    applied: &BTreeSet<&ServiceName>,
    (handovers, volume_handovers): (&[HostnameHandover], &[VolumeHandover]),
    service: &ServiceName,
    other: &ServiceName,
) -> Option<String> {
    let mut pending = VecDeque::from([(service, None)]);
    let mut seen = BTreeSet::new();
    while let Some((name, because)) = pending.pop_front() {
        if name == other {
            return because;
        }
        if !seen.insert(name) {
            continue;
        }
        let because = |step: String| {
            if name == service {
                format!("{name} {step}")
            } else {
                format!("{service} waits for {name}, which {step}")
            }
        };
        for dependency in intent.dependencies().get(name).into_iter().flatten() {
            if applied.contains(&&dependency.service) {
                let step = because(format!("depends on {}", dependency.service));
                pending.push_back((&dependency.service, Some(step)));
            }
        }
        for handover in handovers.iter().filter(|handover| handover.from == *name) {
            let step = because(format!("hands {} to {}", handover.hostname, handover.to));
            pending.push_back((&handover.to, Some(step)));
        }
        for handover in volume_handovers
            .iter()
            .filter(|handover| handover.to == *name)
        {
            let step = because(format!(
                "takes Volume {} from {}",
                handover.volume(),
                handover.from
            ));
            pending.push_back((&handover.from, Some(step)));
        }
    }
    None
}

fn hostname_policy_for(
    namespace: &Namespace,
    requested: &[RequestedServiceSpec],
    snapshot: &DeploySnapshot,
    (retiring, handovers): (&[ServiceKey], &[HostnameHandover]),
    options: &PlanOptions,
) -> Result<Vec<DeployWarning>, PlanError> {
    reject_hostname_conflicts(
        namespace,
        requested,
        snapshot,
        (retiring, handovers),
        options,
    )?;
    let mut warnings = Vec::new();
    if !snapshot.is_observer_complete()
        && requested
            .iter()
            .any(|spec| explicit_ingress_hosts(&spec.ports).next().is_some())
    {
        warnings.push(DeployWarning::ObserverRelativeHostnameConflict);
    }
    Ok(warnings)
}

fn volume_server_away(
    error: &PlanError,
    snapshot: &DeploySnapshot,
    spec: &RequestedServiceSpec,
) -> bool {
    let PlanError::NoEligibleMachines { constraints } = error else {
        return false;
    };
    let away = |volume: &ployz_core::DockerVolumeName, name: &ployz_core::MachineName| {
        let provisioned = spec
            .volume_graph()
            .mounted_provisioned_volumes()
            .any(|mounted| mounted.source.docker_volume_name() == Some(volume));
        snapshot.machine_named(name).is_some_and(|machine| {
            !machine.invites_rpc()
                || snapshot.silent(machine)
                || (provisioned && storage::capacity(snapshot, machine).is_err())
        })
    };
    let constraints = constraints.as_slice();
    let located = constraints
        .iter()
        .filter_map(|constraint| {
            if let EliminatingConstraint::VolumeAlreadyOn { volume, located_on } = constraint {
                Some((volume, located_on))
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    !located.is_empty()
        && located
            .iter()
            .all(|(volume, located_on)| located_on.iter().all(|machine| away(volume, machine)))
        && constraints.iter().all(|constraint| {
            matches!(
                constraint,
                EliminatingConstraint::VolumeAlreadyOn { .. }
                    | EliminatingConstraint::MachineDown { .. }
                    | EliminatingConstraint::Unanswered { .. }
            )
        })
}

/// The unknown storage of a Machine where `operations` start a Service that mounts a
/// provisioned Volume. The Deploy's storage budget needs it there.
fn silent_volume_server(
    operations: &[DeployOperation],
    snapshot: &DeploySnapshot,
) -> Option<PlanError> {
    operations
        .iter()
        .filter(|operation| {
            operation
                .spec()
                .is_some_and(|spec| spec.volume_graph().has_mounted_provisioned_volume())
        })
        .find_map(|operation| {
            let machine = snapshot.machine(operation.machine_id())?;
            storage::capacity(snapshot, machine).err()
        })
}

fn assemble_plan(
    intent: &DeployIntent,
    bound: BoundIntent,
    snapshot: &DeploySnapshot,
) -> Result<Planned, PlanError> {
    let BoundIntent {
        target,
        requested,
        handovers,
        volume_handovers,
        retiring,
    } = bound;
    let services = snapshot.services_in(&intent.namespace);
    let retirable = retirable_services(intent, snapshot);
    let would_remove = obsolete_services(intent, &retirable);
    let prune_refusal = prune_refusal(intent, &retirable, snapshot);
    let mut warnings = observation::warnings(
        &intent.namespace,
        &requested,
        &retiring,
        &intent.options.removals,
        snapshot,
    );
    if prune_refusal == Some(PruneRefusal::RemovalsOnly) {
        warnings.extend(
            routed_names(
                &would_remove
                    .iter()
                    .filter(|service| !retiring.contains(service))
                    .cloned()
                    .collect::<Vec<_>>(),
                &retirable,
            )
            .into_iter()
            .map(|service| DeployWarning::NotInStore { service }),
        );
    }
    warnings.extend(hostname_policy_for(
        &intent.namespace,
        &requested,
        snapshot,
        (&retiring, &handovers),
        &intent.options,
    )?);
    warnings.extend(storage_eligibility_warnings(
        &requested,
        &intent.namespace,
        snapshot,
    ));
    for spec in &requested {
        placement::validate_host_ports(spec)?;
        refuse_name_held_twice(spec, &services)?;
    }
    refuse_one_service_under_two_names(&requested, &services)?;
    let mut volume_plan = VolumePlan::new(snapshot, intent, &target, &requested)?;
    let name_errors_with_service = requested.len() > 1;
    let blocks_unmountable = intent.options.mode().blocks_unmountable();
    let unasked_weighed = std::cell::RefCell::default();
    let mut reservations = PlacementReservations::new(snapshot, &unasked_weighed);
    let mut blocked =
        volume_plan.reserve_shared(&requested, &services, &mut reservations, &intent.options)?;
    let mut budget = ServiceBudget {
        volumes: volume_plan,
        placement: reservations.into_placement(snapshot, &intent.namespace),
    };
    let mut service_operations = Vec::new();
    let mut waiting = Vec::new();
    let mut ranges = Vec::new();
    // `requested` places every dependency before its dependents, a hostname's gainer before
    // its dropper and a Volume's dropper before its taker, so a Service whose dependency,
    // gainer or dropper is blocked is seen after it.
    for spec in &requested {
        if blocked.iter().any(|entry| entry.service == spec.name) {
            continue;
        }
        // A Service blocked behind another is blocked the way that one is: it
        // waits while that one waits, and is refused while that one is.
        let kind_of = |service: &ServiceName| {
            blocked
                .iter()
                .find(|entry| entry.service == *service)
                .map(|entry| entry.kind)
        };
        if let Some((dependency, kind)) = blocked_behind(
            intent
                .dependencies()
                .get(&spec.name)
                .into_iter()
                .flatten()
                .filter_map(|dependency| Some((dependency, kind_of(&dependency.service)?))),
        ) {
            block_service(
                &mut blocked,
                &mut budget,
                &spec.name,
                (dependency_blocked(&dependency.service), kind),
                Reservation::Release,
            );
            continue;
        }
        if let Some((handover, kind)) = blocked_behind(
            handovers
                .iter()
                .filter(|handover| handover.from == spec.name)
                .filter_map(|handover| Some((handover, kind_of(&handover.to)?))),
        ) {
            block_service(
                &mut blocked,
                &mut budget,
                &spec.name,
                (handover_blocked(handover), kind),
                Reservation::Release,
            );
            continue;
        }
        if let Some((handover, kind)) = blocked_behind(
            volume_handovers
                .iter()
                .filter(|handover| handover.to == spec.name)
                .filter_map(|handover| Some((handover, kind_of(&handover.from)?))),
        ) {
            block_service(
                &mut blocked,
                &mut budget,
                &spec.name,
                (volume_handover_blocked(handover), kind),
                Reservation::Release,
            );
            continue;
        }
        let first = service_operations.len();
        // Placement spends capacity and host ports as it goes, so a Service blocked once
        // it is placed puts back the budget it found.
        let before = blocks_unmountable.then(|| budget.clone());
        let (operations, waits) = match plan_one_service(
            spec,
            &intent.namespace,
            snapshot,
            &services,
            &mut budget,
            &intent.options,
        ) {
            Ok(operations) => operations,
            // A Volume nobody can mount stops only the Services that mount it: the rest of
            // the Deploy goes ahead, and these are reported not attempted (bet 8).
            Err(
                error @ (PlanError::NoWriter { .. }
                | PlanError::CopiesUnknown { .. }
                | PlanError::VolumeHolderUnknown { .. }
                | PlanError::DockerVolumeUnseen { .. }
                | PlanError::VolumeServerTakesNoServices { .. }
                | PlanError::StatefulVolumeCount { .. }
                | PlanError::CannotMove { .. }
                | PlanError::FirstCopyUnfit { .. }
                | PlanError::RegionUnmatched { .. }
                | PlanError::VolumeInSeveralRegions { .. }
                | PlanError::VolumeOutsideRegion { .. }
                | PlanError::VolumeOutsideRows { .. }
                | PlanError::VolumesApart { .. }
                | PlanError::VolumeSharedAcrossRegions { .. }),
            ) if blocks_unmountable => {
                let kind = error.blocked_kind();
                block_service(
                    &mut blocked,
                    &mut budget,
                    &spec.name,
                    (error.into_rpc_error(), kind),
                    Reservation::Release,
                );
                continue;
            }
            Err(error) if blocks_unmountable && volume_server_away(&error, snapshot, spec) => {
                block_service(
                    &mut blocked,
                    &mut budget,
                    &spec.name,
                    (error.into_rpc_error(), BlockedKind::Wait),
                    Reservation::Release,
                );
                continue;
            }
            Err(source) => {
                return Err(service_error(
                    name_errors_with_service,
                    spec.name.as_str(),
                    source,
                ));
            }
        };
        let operations =
            moves::hand_over(intent, snapshot, spec, operations).map_err(|source| {
                service_error(name_errors_with_service, spec.name.as_str(), source)
            })?;
        // A Volume on a Server that didn't return its storage can't be budgeted there, so
        // only the Service mounting it waits; the rest of the Deploy goes ahead (bet 4).
        if blocks_unmountable && let Some(error) = silent_volume_server(&operations, snapshot) {
            block_service(
                &mut blocked,
                &mut budget,
                &spec.name,
                (error.into_rpc_error(), BlockedKind::Wait),
                before.map_or(Reservation::Release, |before| {
                    Reservation::Restore(Box::new(before))
                }),
            );
            continue;
        }
        waiting.extend(waits);
        warnings.extend(moved_off(spec, &intent.namespace, snapshot, &operations));
        if let Some(machine_id) = operations.iter().find_map(|operation| match operation {
            DeployOperation::RunContainer { machine_id, .. }
            | DeployOperation::ReplaceContainer(ReplacementOperation { machine_id, .. }) => {
                Some(*machine_id)
            }
            DeployOperation::UpdateContainer(_)
            | DeployOperation::WaitHealthy { .. }
            | DeployOperation::StopContainer { .. }
            | DeployOperation::RemoveContainer { .. }
            | DeployOperation::StopHook { .. }
            | DeployOperation::RunHook { .. }
            | DeployOperation::PrepareVolumes { .. }
            | DeployOperation::RemoveVolume { .. } => None,
        }) {
            for dependency in intent.dependencies().get(&spec.name).into_iter().flatten() {
                if dependency.condition != DependencyCondition::ServiceHealthy {
                    continue;
                }
                let dependent = QualifiedService::new(intent.namespace.clone(), spec.name.clone());
                let dependency =
                    QualifiedService::new(intent.namespace.clone(), dependency.service.clone());
                if intent.options.skip_health_monitor {
                    warnings.push(DeployWarning::SkippedDependencyHealth {
                        dependent,
                        dependency,
                    });
                } else {
                    service_operations.push(DeployOperation::WaitHealthy {
                        machine_id,
                        dependent,
                        dependency,
                    });
                }
            }
        }
        service_operations.extend(operations);
        ranges.push((spec.name.clone(), first..service_operations.len()));
    }
    // Shared components were blocked before the loop; in `requested` order the first
    // entry is the earliest root cause, which is the one the Deployment reports.
    blocked.sort_by_key(|entry| requested.iter().position(|spec| spec.name == entry.service));
    warnings.extend(budget.placement.shared().cloned());
    let before_volumes = service_operations.len();
    let volumes = budget.volumes.finish(&mut service_operations)?;
    moves::prepare_after_landing(&mut service_operations);
    let mut operations = service_operations;
    let prelude = operations.len() - before_volumes;
    let preserved_volumes = preserved_owned_volumes(&intent.namespace, &target, snapshot);
    let (removals, tail) = removal_operations(&retirable, &retiring, operations.len());
    operations.extend(removals);
    let mut groups = Vec::new();
    if prelude > 0 {
        groups.push(unowned_group(&operations, GroupRole::Prelude, 0..prelude));
    }
    let dependencies = intent.dependencies();
    for (name, range) in ranges {
        let range = range.start + prelude..range.end + prelude;
        let mut dependencies: Vec<ServiceName> = dependencies
            .get(&name)
            .into_iter()
            .flatten()
            .map(|dependency| dependency.service.clone())
            .collect();
        // A Service dropping a hostname replaces its copies only once the Service taking it
        // over is published and routed, so the hostname moves to a copy that answers.
        for handover in &handovers {
            if handover.from == name && !dependencies.contains(&handover.to) {
                dependencies.push(handover.to.clone());
            }
        }
        // A Service taking up a Volume another drops starts once the dropper is published
        // and its rollout removals are done, since a Server refuses a second Container
        // running on the Volume.
        let mut drained = Vec::new();
        for handover in volume_handovers
            .iter()
            .filter(|handover| handover.to == name)
        {
            if !dependencies.contains(&handover.from) {
                dependencies.push(handover.from.clone());
            }
            if !drained.contains(&handover.from) {
                drained.push(handover.from.clone());
            }
        }
        groups.extend(service_group(
            &operations,
            name,
            (dependencies, drained),
            range,
        ));
    }
    if !tail.is_empty() {
        groups.push(ServiceGroup {
            role: GroupRole::Tail(
                requested
                    .iter()
                    .map(|spec| spec.name.clone())
                    .filter(|name| !blocked.iter().any(|entry| entry.service == *name))
                    .collect(),
            ),
            steps: tail,
        });
    }
    let picked = operations
        .iter()
        .map(DeployOperation::machine_id)
        .collect::<BTreeSet<_>>();
    observation::release_unpicked(
        &mut warnings,
        &intent.namespace,
        &requested,
        !intent.options.removals.is_empty()
            || !retiring.is_empty()
            || (intent.prune_refusal(true).is_none()
                && prune_refusal == Some(PruneRefusal::IncompleteSnapshot)
                && !would_remove.is_empty()),
        snapshot,
        &picked,
        &intent.first_copies,
    );
    Ok(Planned {
        operations,
        groups,
        volumes,
        retiring,
        would_remove: routed_names(&would_remove, &retirable),
        preserved_volumes,
        prune_refusal,
        warnings,
        blocked,
        waiting,
        strays: BTreeMap::new(),
        unasked_weighed: unasked_weighed.take(),
    })
}

/// A replicated Service whose new copies start on other Servers because a Server it
/// could run on was skipped, as one that is down or doesn't answer is: one warning per
/// skipped Server, since any copy it already ran there keeps answering.
fn moved_off(
    requested: &RequestedServiceSpec,
    namespace: &Namespace,
    snapshot: &DeploySnapshot,
    operations: &[DeployOperation],
) -> Vec<DeployWarning> {
    if !matches!(requested.mode, ServiceMode::Replicated { .. }) {
        return Vec::new();
    }
    let started_on: BTreeSet<_> = operations
        .iter()
        .filter_map(|operation| match operation {
            DeployOperation::RunContainer { machine_id, .. }
            | DeployOperation::ReplaceContainer(ReplacementOperation { machine_id, .. }) => {
                snapshot.machine(*machine_id)
            }
            DeployOperation::UpdateContainer(_)
            | DeployOperation::WaitHealthy { .. }
            | DeployOperation::StopContainer { .. }
            | DeployOperation::RemoveContainer { .. }
            | DeployOperation::StopHook { .. }
            | DeployOperation::RunHook { .. }
            | DeployOperation::PrepareVolumes { .. }
            | DeployOperation::RemoveVolume { .. } => None,
        })
        .map(|machine| machine.machine.name.clone())
        .collect();
    if started_on.is_empty() {
        return Vec::new();
    }
    let candidates = snapshot.candidates(requested, namespace);
    [Exclusion::Down, Exclusion::Silent, Exclusion::Unreached]
        .into_iter()
        .flat_map(|why| candidates.excluded(why))
        .filter(|machine| {
            !matches!(
                ployz_core::requested_placement_eligibility(
                    requested,
                    namespace,
                    &machine.machine,
                    machine.storage.as_ref()
                ),
                ServicePlacementEligibility::Ineligible(_)
            )
        })
        .map(|machine| DeployWarning::MovedOff {
            service: QualifiedService::new(namespace.clone(), requested.name.clone()),
            machine: machine.machine.name.clone(),
            started_on: started_on.iter().cloned().collect(),
        })
        .collect()
}

/// Why a Service that depends on a blocked one is blocked too.
fn dependency_blocked(dependency: &ServiceName) -> RpcError {
    RpcError::conflict(format!("depends on {dependency}, which was not attempted")).with_details(
        serde_json::json!({ "reason": "dependency_blocked", "dependency": dependency }),
    )
}

/// Why a Service handing a hostname to a blocked one is blocked too: replacing its copies
/// would take the hostname from the only copies that answer.
fn handover_blocked(handover: &HostnameHandover) -> RpcError {
    RpcError::conflict(format!(
        "hands hostname {} to {}, which was not attempted",
        handover.hostname, handover.to
    ))
    .with_details(serde_json::json!({
        "reason": "dependency_blocked",
        "dependency": handover.to,
        "hostname": handover.hostname,
    }))
}

/// Why a Service taking up a Volume from a blocked one is blocked too: the blocked one's
/// old copy keeps running on the Volume, and a Server refuses a second Container on it.
fn volume_handover_blocked(handover: &VolumeHandover) -> RpcError {
    RpcError::conflict(format!(
        "takes Volume {} from {}, which was not attempted",
        handover.volume(),
        handover.from
    ))
    .with_details(serde_json::json!({
        "reason": "dependency_blocked",
        "dependency": handover.from,
        "volume": handover.volume(),
    }))
}

fn reject_hostname_conflicts(
    namespace: &Namespace,
    requested: &[RequestedServiceSpec],
    snapshot: &DeploySnapshot,
    (retiring, handovers): (&[ServiceKey], &[HostnameHandover]),
    options: &PlanOptions,
) -> Result<(), PlanError> {
    // A full Deploy may transfer a hostname from a Service it retires after desired work
    // succeeds, and a Service may hand one to another in the same Deploy. Recompute
    // ownership without the copies that give it up so other publishers still block it.
    // A Service this Deploy signs outranks a publisher not admitted signed, as every
    // Ingress Proxy ranks them, so only a signed publisher blocks it.
    let retiring = retiring.iter().collect::<BTreeSet<_>>();
    let services = snapshot.services_in(namespace);
    let owner_of = |hostname: &IngressHost, claimant: &ServiceName| {
        let signs = options.signs(claimant);
        // A copy of the Service handing the hostname to `claimant`, under whatever name.
        let handed_over = |container: &ContainerObservation| {
            container.namespace == *namespace
                && handovers.iter().any(|handover| {
                    handover.hostname == *hostname
                        && handover.to == *claimant
                        && resolved_id(&services, &handover.from) == Some(container.service_id())
                })
        };
        hostname_owner_services(snapshot.containers.iter().filter(|container| {
            !retiring.contains(&container.service_key())
                && !handed_over(container)
                && (!signs || container.signed())
        }))
        .remove(hostname)
        // A copy of the claimant's own Service under a rename's old name is no other owner.
        .filter(|(_, owner_id)| resolved_id(&services, claimant) != Some(*owner_id))
        .map(|(owner, _)| owner)
    };
    let mut claimed = BTreeMap::<&IngressHost, QualifiedService>::new();
    for spec in requested {
        let identity = QualifiedService::new(namespace.clone(), spec.name.clone());
        for hostname in explicit_ingress_hosts(&spec.ports) {
            // `owner_of` is already another Service than the claimant's; a spec of this
            // Deploy listing a hostname twice is still itself.
            let refused = match claimed.get(hostname) {
                Some(owner) => (*owner != identity).then(|| {
                    (
                        owner.clone(),
                        HostnameRefusal::RequestedTwice {
                            to: spec.name.clone(),
                        },
                    )
                }),
                None => owner_of(hostname, &spec.name)
                    .map(|owner| (owner, HostnameRefusal::StillPublished)),
            };
            if let Some((owner, refusal)) = refused {
                return Err(PlanError::HostnameConflict {
                    hostname: hostname.clone(),
                    owner,
                    refusal,
                });
            }
            claimed.entry(hostname).or_insert_with(|| identity.clone());
        }
    }
    Ok(())
}

/// The Service ID a Deploy of `name` updates: the Service a serving copy of which holds it.
fn resolved_id(services: &[ServiceObservation], name: &ServiceName) -> Option<ServiceId> {
    ployz_core::service_for_name(services, name)
        .ok()
        .flatten()
        .map(|service| service.service_id)
}

/// Each of `items` by the Service ID its name [resolves](resolved_id) to, the first when
/// two resolve to one.
fn by_service_id<'a, T>(
    services: &[ServiceObservation],
    items: impl IntoIterator<Item = &'a T>,
    name: impl Fn(&T) -> &ServiceName,
) -> BTreeMap<ServiceId, &'a T> {
    let mut by_id = BTreeMap::new();
    for item in items {
        if let Some(id) = resolved_id(services, name(item)) {
            by_id.entry(id).or_insert(item);
        }
    }
    by_id
}

/// The name each of `keys` routes under now, as a person reads it, in the order given.
fn routed_names(keys: &[ServiceKey], services: &[ServiceObservation]) -> Vec<QualifiedService> {
    keys.iter()
        .filter_map(|key| services.iter().find(|service| service.key() == *key))
        .map(|service| service.identity.clone())
        .collect()
}

/// Find observed Services absent from the full target, excluding reserved namespaces.
/// The caller must apply the intent's prune refusal before deleting them.
fn obsolete_services(intent: &DeployIntent, services: &[ServiceObservation]) -> Vec<ServiceKey> {
    if intent.namespace.is_system() {
        return Vec::new();
    }
    let declared = intent
        .target
        .iter()
        .map(|spec| &spec.name)
        .collect::<BTreeSet<_>>();
    // Two Services serving one declared name both stay: the Deploy refuses that name,
    // and removing either would delete someone's Service.
    let kept = declared
        .iter()
        .flat_map(|name| match ployz_core::service_for_name(services, name) {
            Ok(resolved) => [resolved.map(|resolved| resolved.service_id), None],
            Err((first, second)) => [Some(first), Some(second)],
        })
        .flatten()
        .collect::<BTreeSet<_>>();
    services
        .iter()
        .filter(|service| !kept.contains(&service.service_id))
        .map(ServiceObservation::key)
        .collect()
}

/// Refuse retirement a Deploy can't carry out exactly: of a Service it also
/// deploys, of one a targeted Deploy doesn't select, or in a reserved Namespace.
fn check_removals(intent: &DeployIntent) -> Result<(), PlanError> {
    if intent.options.removals.is_empty() {
        return Ok(());
    }
    if intent.namespace.is_system() {
        return Err(PlanError::RemovalInReservedNamespace {
            namespace: intent.namespace.clone(),
        });
    }
    for service in intent.options.removals.iter() {
        if intent.target.iter().any(|spec| spec.name == *service) {
            return Err(PlanError::RemovalInTarget {
                service: service.clone(),
            });
        }
        if !intent.options.selected.is_empty()
            && !intent
                .options
                .selected
                .iter()
                .any(|attempt| attempt.name == *service)
        {
            return Err(PlanError::RemovalNotSelected {
                service: service.clone(),
            });
        }
    }
    Ok(())
}

/// Removals of every copy of each obsolete Service, and the steps that run
/// them from index `first` on. A Pending copy keeps every proxy on the last
/// routed copy, so Pending copies go first, one at a time. The rest go Out in
/// one step: a copy still In that cannot serve keeps every proxy on an Out
/// sibling, whose own wait then never ends.
fn removal_operations(
    services: &[ServiceObservation],
    obsolete: &[ServiceKey],
    first: usize,
) -> (Vec<DeployOperation>, Vec<Stage>) {
    let obsolete = obsolete.iter().collect::<BTreeSet<_>>();
    let (pending, rest): (Vec<_>, Vec<_>) = services
        .iter()
        .filter(|service| obsolete.contains(&service.key()))
        .flat_map(|service| service.containers_for(ContainerAction::Remove))
        .partition(|container| *container.as_observation().rotation() == CopyRotation::Pending);
    let serial = first..first + pending.len();
    let at_once = serial.end..serial.end + rest.len();
    let mut steps: Vec<Stage> = serial.map(Stage::Serial).collect();
    if !at_once.is_empty() {
        steps.push(Stage::Parallel(at_once.collect()));
    }
    let operations = pending
        .into_iter()
        .chain(rest)
        .map(|container| {
            let observation = container.as_observation();
            DeployOperation::RemoveContainer {
                machine_id: observation.machine_id,
                container_id: observation.container_id,
                purpose: ployz_core::RemoveContainerPurpose::Retire,
                anonymous_volumes: ployz_core::AnonymousVolumes::keep(),
            }
        })
        .collect();
    (operations, steps)
}

fn order_included<'intent>(
    intent: &'intent DeployIntent,
    included: &BTreeSet<&'intent ServiceName>,
    handovers: &[HostnameHandover],
    volume_handovers: &[VolumeHandover],
) -> Result<Vec<&'intent RequestedServiceSpec>, PlanError> {
    let mut by_name = BTreeMap::new();
    for spec in &intent.target {
        if by_name.insert(&spec.name, spec).is_some() {
            return Err(PlanError::DuplicateTargetService {
                service: spec.name.clone(),
            });
        }
    }
    let mut walk = DependencyWalk {
        intent,
        included,
        handovers,
        volume_handovers,
        by_name,
        visiting: BTreeSet::new(),
        visited: BTreeSet::new(),
        ordered: Vec::new(),
    };
    for spec in &intent.target {
        if included.contains(&&spec.name) {
            walk.visit(&spec.name)?;
        }
    }
    Ok(walk.ordered)
}

/// Depth-first walk that places every Service after the ones it waits for.
struct DependencyWalk<'walk, 'intent> {
    intent: &'intent DeployIntent,
    included: &'walk BTreeSet<&'intent ServiceName>,
    handovers: &'walk [HostnameHandover],
    volume_handovers: &'walk [VolumeHandover],
    by_name: BTreeMap<&'intent ServiceName, &'intent RequestedServiceSpec>,
    visiting: BTreeSet<&'intent ServiceName>,
    visited: BTreeSet<&'intent ServiceName>,
    ordered: Vec<&'intent RequestedServiceSpec>,
}

impl<'intent> DependencyWalk<'_, 'intent> {
    fn visit(&mut self, name: &'intent ServiceName) -> Result<(), PlanError> {
        if self.visited.contains(name) {
            return Ok(());
        }
        if !self.visiting.insert(name) {
            return Err(PlanError::DependencyCycle {
                service: name.as_str().to_owned(),
            });
        }
        for before in self.before(name) {
            self.visit(before)?;
        }
        self.visiting.remove(name);
        self.visited.insert(name);
        if let Some(spec) = self.by_name.get(name) {
            self.ordered.push(*spec);
        }
        Ok(())
    }

    /// The applied Services `name` waits for: its declared dependencies, the Service
    /// taking over a hostname it drops, and the Service dropping a Volume it takes up.
    fn before(&self, name: &ServiceName) -> Vec<&'intent ServiceName> {
        let declared = self
            .intent
            .dependencies()
            .get(name)
            .into_iter()
            .flatten()
            .map(|dependency| &dependency.service)
            .filter(|dependency| self.included.contains(dependency));
        let gainers = self
            .handovers
            .iter()
            .filter(|handover| handover.from == *name)
            .map(|handover| &handover.to);
        let droppers = self
            .volume_handovers
            .iter()
            .filter(|handover| handover.to == *name)
            .map(|handover| &handover.from);
        declared
            .chain(gainers)
            .chain(droppers)
            .filter_map(|service| self.by_name.get_key_value(service).map(|(name, _)| *name))
            .collect()
    }
}

/// What planning a Service spends: Volume assignments and Machine capacity.
/// A trial that is abandoned leaves its clone behind and the budget untouched.
#[derive(Clone)]
struct ServiceBudget<'snapshot> {
    volumes: VolumePlan<'snapshot>,
    placement: PlacementState<'snapshot>,
}

/// What a Service blocked once `plan_one_service` placed it does with the budget it spent.
enum Reservation<'snapshot> {
    /// Give back what the Service had committed.
    Release,
    /// Put back the budget as it was before the Service was placed, then give back what it
    /// had committed.
    Restore(Box<ServiceBudget<'snapshot>>),
}

/// Which of the blocked Services a Service is behind says how it is blocked: a
/// refused one before a waiting one, since only a config change deploys it then.
fn blocked_behind<T>(blockers: impl Iterator<Item = (T, BlockedKind)>) -> Option<(T, BlockedKind)> {
    blockers.min_by_key(|(_, kind)| *kind == BlockedKind::Wait)
}

/// Report `service` not attempted with `error` and settle its share of the budget.
fn block_service<'snapshot>(
    blocked: &mut Vec<BlockedService>,
    budget: &mut ServiceBudget<'snapshot>,
    service: &ServiceName,
    (error, kind): (RpcError, BlockedKind),
    reservation: Reservation<'snapshot>,
) {
    blocked.push(BlockedService {
        service: service.clone(),
        error,
        kind,
    });
    if let Reservation::Restore(before) = reservation {
        *budget = *before;
    }
    budget.release(service);
}

impl ServiceBudget<'_> {
    /// Give back everything `service`, which this Deploy does not attempt, had committed.
    fn release(&mut self, service: &ServiceName) {
        self.volumes.release(service);
        self.placement.release(service);
    }
}

/// Refuses `spec` when two Services with different IDs hold its name: deploying either
/// Refuses two specs whose names one Service holds, as mid-rename under both: deploying
/// both would make one Service of two.
fn refuse_one_service_under_two_names(
    requested: &[RequestedServiceSpec],
    services: &[ServiceObservation],
) -> Result<(), PlanError> {
    let mut resolved = BTreeMap::<ServiceId, &ServiceName>::new();
    for spec in requested {
        let Some(service) = ployz_core::service_for_name(services, &spec.name)
            .ok()
            .flatten()
        else {
            continue;
        };
        if let Some(first) = resolved.insert(service.service_id, &spec.name) {
            return Err(PlanError::OneServiceTwoNames {
                service_id: service.service_id,
                first: first.clone(),
                second: spec.name.clone(),
            });
        }
    }
    Ok(())
}

/// splits the name's traffic or retires someone's Service.
fn refuse_name_held_twice(
    spec: &RequestedServiceSpec,
    services: &[ServiceObservation],
) -> Result<(), PlanError> {
    ployz_core::service_for_name(services, &spec.name)
        .map(|_| ())
        .map_err(|(first, second)| PlanError::NameHeldTwice {
            service: spec.name.clone(),
            first,
            second,
        })
}

/// One Service to place, with what the Cluster already runs of it.
struct ServiceTarget<'a, 'snapshot> {
    spread: &'a Spread<'a>,
    service_id: ServiceId,
    current: &'a [ServiceContainer],
    hooks: &'a [HookContainer],
    machines: Vec<&'snapshot MachineObservation>,
}

fn plan_one_service<'snapshot>(
    requested: &RequestedServiceSpec,
    namespace: &Namespace,
    snapshot: &'snapshot DeploySnapshot,
    services: &[ServiceObservation],
    budget: &mut ServiceBudget<'snapshot>,
    options: &PlanOptions,
) -> Result<(Vec<DeployOperation>, Option<WaitingReplicas>), PlanError> {
    refuse_volume_in_several_regions(requested)?;
    budget.volumes.refuse_volume_conflicts(requested)?;
    let mut spread = Spread::of(requested, snapshot, options);
    let order = match requested.mode {
        ServiceMode::Replicated { .. } => Order::Weighted,
        ServiceMode::Global => Order::Legacy,
    };
    let (machines, away) = spread_machines(&spread, namespace, snapshot, options, order)?;
    spread.wait_for(&away);
    let existing = ployz_core::service_for_name(services, &requested.name)
        .ok()
        .flatten()
        .filter(|service| service.identity.namespace == *namespace);
    let (service_id, current, hooks) = match existing {
        None => {
            let returning = options.returning.get(&requested.name).copied();
            (
                returning.unwrap_or_else(ServiceId::random),
                &[][..],
                &[][..],
            )
        }
        Some(service) => {
            if service.members().any(|container| {
                !same_service_mode_kind(
                    &container.as_observation().resolved_spec.mode,
                    &requested.mode,
                )
            }) {
                return Err(PlanError::ServiceModeCannotChange);
            }
            (
                service.service_id,
                service.containers.as_slice(),
                service.hook_containers.as_slice(),
            )
        }
    };
    if options.tidied.contains(&requested.name) {
        let removals = placement::tidy(current, requested, options, &mut budget.placement);
        return Ok((removals, None));
    }
    let starts = !machines.is_empty();
    let (operations, regions) = if starts {
        let target = |machines| ServiceTarget {
            spread: &spread,
            service_id,
            current,
            hooks,
            machines,
        };
        match budget.placement.take_reservation(&requested.name) {
            // The reservation fixed each copy's action when it was made.
            Some(reservation) => place_service(
                &target(machines),
                Some(reservation),
                budget,
                options,
                Landing::Replace,
            )?,
            None => {
                let place =
                    |budget: &mut ServiceBudget<'snapshot>,
                     mut machines: Vec<&'snapshot MachineObservation>| {
                        if matches!(requested.mode, ServiceMode::Replicated { .. }) {
                            budget
                                .volumes
                                .constrain_candidates(requested, &mut machines)?;
                        }
                        let target = target(machines);
                        Landing::decide(
                            budget
                                .placement
                                .can_update_in_place(service_id, current, requested, options),
                            budget,
                            |budget, landing| {
                                place_service(&target, None, budget, options, landing)
                            },
                            |(operations, _)| {
                                Landing::stands(operations.iter().filter_map(TrialStep::of))
                            },
                        )
                    };
                if order == Order::Legacy {
                    place(budget, machines)?
                } else {
                    let mut trial = budget.clone();
                    let planned = place(&mut trial, machines);
                    if planned
                        .as_ref()
                        .is_ok_and(|(operations, _)| !transfers(operations, current))
                    {
                        *budget = trial;
                        planned?
                    } else {
                        let (legacy_machines, _) =
                            spread_machines(&spread, namespace, snapshot, options, Order::Legacy)?;
                        let mut legacy = budget.clone();
                        let kept = place(&mut legacy, legacy_machines);
                        if legacy_keeps(&planned, &kept, current) {
                            *budget = legacy;
                            kept?
                        } else {
                            *budget = trial;
                            planned?
                        }
                    }
                }
            }
        }
    } else {
        // Every region the counts name is away, so nothing starts. A replica past a
        // region's count still goes, since a Server that takes no services can give one up.
        placement::withdraw(&spread, current, requested, &mut budget.placement)
    };
    let short = PlanError::RegionUnmatched {
        regions: away
            .into_iter()
            .filter_map(|mut away| {
                let key = (
                    away.region.clone(),
                    away.row.as_ref().map(|row| row.row.clone()),
                );
                let wait = regions.get(&key)?;
                if let Some(row) = &mut away.row {
                    row.waiting = wait.waiting;
                }
                Some(away)
            })
            .collect(),
    };
    let waiting = (!regions.is_empty()).then(|| {
        let mut by_region = BTreeMap::<Region, ployz_core::RegionWait>::new();
        let mut rows = Vec::new();
        for ((region, row), wait) in &regions {
            let sum = by_region.entry(region.clone()).or_default();
            sum.waiting += wait.waiting;
            sum.outdated += wait.outdated;
            rows.extend(row.clone().map(|row| (row, *wait)));
        }
        rows.sort_by_key(|(row, _)| requested.rows.iter().position(|authored| authored == row));
        WaitingReplicas {
            service: requested.name.clone(),
            regions: by_region,
            rows: rows
                .into_iter()
                .map(|(row, wait)| ployz_core::RowWait { row, wait })
                .collect(),
            error: short.clone().into_rpc_error(),
        }
    });
    match waiting {
        Some(_) if !starts && operations.is_empty() => Err(short),
        waiting => Ok((operations, waiting)),
    }
}

/// Place one Service under one way of landing a change its copies can take in place.
fn place_service<'snapshot>(
    target: &ServiceTarget<'_, 'snapshot>,
    reservation: Option<ReplicatedReservation>,
    budget: &mut ServiceBudget<'snapshot>,
    options: &PlanOptions,
    landing: Landing,
) -> Result<(Vec<DeployOperation>, Shortfall), PlanError> {
    let ServiceTarget {
        spread,
        current,
        hooks,
        machines,
        ..
    } = target;
    let requested = spread.requested();
    let placement = &mut budget.placement;
    let mut machines = machines.clone();
    let mut capacity_error = None;
    if let Some(replicas) = spread.replicas()
        && reservation.is_none()
    {
        let up_to_date = spread.supplied(current.iter().filter(|container| {
            machines
                .iter()
                .any(|machine| machine.machine.id == container.as_observation().machine_id)
                && PlacementState::keeps_container(container, requested, options, landing)
        }));
        if requested.pre_deploy.is_some() && up_to_date < replicas {
            placement.release_hooks(hooks);
        }
        let relevant = machines
            .iter()
            .map(|machine| machine.machine.id)
            .collect::<Vec<_>>();
        capacity_error = Some(placement.capacity_error_for(&relevant));
        machines.retain(|machine| {
            current.iter().any(|container| {
                container.as_observation().machine_id == machine.machine.id
                    && PlacementState::keeps_container(container, requested, options, landing)
            }) || placement.capacity_fits(&machine.machine.id, 1)
        });
        if machines.is_empty() {
            return Err(placement.capacity_error_for(&relevant));
        }
    }
    let steer = placement.steer(requested, &machines);
    let mut anchors = machines
        .iter()
        .map(|machine| machine.machine.id)
        .collect::<Vec<_>>();
    anchors.sort_by_key(|id| steer.rank(id));
    let mut refused = None;
    for &anchor in &anchors {
        let mut trial = budget.clone();
        let Some(volumes) = trial.volumes.place(requested, machines.clone(), anchor)? else {
            continue;
        };
        let makes_volume = volumes.makes_volume();
        match place_copies(
            target,
            volumes,
            reservation.clone(),
            capacity_error.clone(),
            &mut trial.placement,
            options,
            landing,
        ) {
            Ok(placed) => {
                *budget = trial;
                return Ok(placed);
            }
            Err(error) if makes_volume => {
                refused.get_or_insert(error);
            }
            Err(error) => return Err(error),
        }
    }
    Err(refused.unwrap_or_else(|| budget.placement.capacity_error_for(&anchors)))
}

fn place_copies(
    target: &ServiceTarget<'_, '_>,
    volumes: VolumePlacement<'_>,
    reservation: Option<ReplicatedReservation>,
    capacity_error: Option<PlanError>,
    placement: &mut PlacementState,
    options: &PlanOptions,
    landing: Landing,
) -> Result<(Vec<DeployOperation>, Shortfall), PlanError> {
    let ServiceTarget {
        spread,
        service_id,
        current,
        hooks,
        ..
    } = target;
    let requested = spread.requested();
    let (service_operations, hook_machine, short) = match requested.mode {
        ServiceMode::Replicated { .. } => plan_replicated(
            service_id,
            current,
            ReplicatedPlacement {
                spread,
                volumes,
                admission: match reservation {
                    Some(reservation) => CapacityAdmission::Reserved { reservation },
                    None => CapacityAdmission::Pending {
                        error: capacity_error.expect("unreserved capacity has relevant Machines"),
                        landing,
                    },
                },
            },
            placement,
            options,
        )?,
        ServiceMode::Global => {
            let (operations, hook_machine) = plan_global(
                GlobalPlacement {
                    service_id,
                    current,
                    hooks,
                    volumes,
                    landing,
                },
                placement,
                options,
            )?;
            (operations, hook_machine, BTreeMap::new())
        }
    };
    let mut operations =
        pre_deploy_operations(requested, hooks, &service_operations, hook_machine.as_ref());
    operations.extend(service_operations);
    Ok((operations, short))
}

fn service_error(name_errors_with_service: bool, service: &str, source: PlanError) -> PlanError {
    if name_errors_with_service {
        PlanError::Service {
            service: service.into(),
            source: Box::new(source),
        }
    } else {
        source
    }
}

/// The Machines a Service's replicas may run on, and the regions among its counts that no
/// Server can run a replica in now. Those regions wait when the Deploy starts what it can,
/// whether or not another region has a Server, and otherwise the Service is refused.
fn spread_machines<'snapshot>(
    spread: &Spread<'_>,
    namespace: &Namespace,
    snapshot: &'snapshot DeploySnapshot,
    options: &PlanOptions,
    order: Order,
) -> Result<(Vec<&'snapshot MachineObservation>, Vec<RegionAway>), PlanError> {
    if spread.regions().is_empty() {
        let mut machines = eligible_machines(spread.requested(), namespace, snapshot)?;
        order.apply(&mut machines, namespace, spread.requested(), options);
        return Ok((machines, Vec::new()));
    }
    let mut machines = Vec::new();
    let mut unmatched = Vec::new();
    for share in spread.regions() {
        match eligible_machines(&share.spec, namespace, snapshot) {
            Ok(mut eligible) => {
                if order == Order::Legacy {
                    order.apply(&mut eligible, namespace, &share.spec, options);
                }
                for machine in eligible {
                    if !machines
                        .iter()
                        .any(|kept: &&MachineObservation| kept.machine.id == machine.machine.id)
                    {
                        machines.push(machine);
                    }
                }
            }
            Err(PlanError::RegionUnmatched { regions }) => unmatched.extend(regions),
            Err(error) => return Err(error),
        }
    }
    if order == Order::Weighted {
        order.apply(&mut machines, namespace, spread.requested(), options);
    }
    if unmatched.is_empty() || options.mode().blocks_unmountable() {
        Ok((machines, unmatched))
    } else {
        Err(PlanError::RegionUnmatched { regions: unmatched })
    }
}

fn eligible_machines<'snapshot>(
    requested: &RequestedServiceSpec,
    namespace: &Namespace,
    snapshot: &'snapshot DeploySnapshot,
) -> Result<Vec<&'snapshot MachineObservation>, PlanError> {
    let candidates = placement_candidates(requested, namespace, snapshot)?;
    let mut unknown = Vec::new();
    let mut machines = Vec::new();
    for (machine, eligibility) in &candidates {
        match eligibility {
            ServicePlacementEligibility::Eligible => machines.push(*machine),
            ServicePlacementEligibility::Unknown(_) => {
                unknown.push(machine.machine.name.clone());
            }
            ServicePlacementEligibility::Ineligible(_) => {}
        }
    }
    if machines.is_empty() {
        if !unknown.is_empty() {
            let pool_missing = candidates
                .iter()
                .find(|(machine, _)| snapshot.pool_missing(machine.machine.id))
                .map(|(machine, _)| machine.machine.name.clone());
            return Err(PlanError::ProvisionedVolumeStorageUnknown {
                names: unknown,
                pool_missing,
            });
        }
        if !requested.placement.constraints.is_empty() && candidates.len() == 1 {
            return Err(PlanError::ProvisionedVolumeStorageRequired {
                machine: candidates
                    .first()
                    .expect("explicit placement resolved exactly one Machine")
                    .0
                    .machine
                    .name
                    .clone(),
            });
        }
        return Err(PlanError::ProvisionedVolumeStorageUnavailable);
    }
    Ok(machines)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Order {
    Weighted,
    Legacy,
}

impl Order {
    pub(super) fn apply(
        self,
        machines: &mut [&MachineObservation],
        namespace: &Namespace,
        requested: &RequestedServiceSpec,
        options: &PlanOptions,
    ) {
        let name = requested.name.as_str().bytes();
        match self {
            Self::Weighted => {
                let state = placement_state(
                    options.placement_seed,
                    namespace.as_str().bytes().chain(*b"/").chain(name),
                );
                machines.sort_by_cached_key(|machine| {
                    (
                        std::cmp::Reverse(memory_weighted_draw(state, machine)),
                        machine.machine.id,
                    )
                });
            }
            Self::Legacy => shuffle(machines, placement_state(options.placement_seed, name)),
        }
    }
}

const MEMORY_TICKET_BYTES: u64 = 256 << 20;
const MAX_MEMORY_TICKETS: u64 = 64;
const PLOYZ_RESERVED_MEMORY_BYTES: u64 = 512 << 20;

fn memory_tickets(machine: &MachineObservation) -> u64 {
    (machine
        .machine
        .runtime
        .memory_total_bytes
        .unwrap_or(0)
        .saturating_sub(PLOYZ_RESERVED_MEMORY_BYTES)
        .saturating_add(MEMORY_TICKET_BYTES / 2)
        / MEMORY_TICKET_BYTES)
        .clamp(1, MAX_MEMORY_TICKETS)
}

fn memory_weighted_draw(state: u64, machine: &MachineObservation) -> u64 {
    let mut state = placement_state(state, machine.machine.id.as_str().bytes());
    (0..memory_tickets(machine))
        .map(|_| {
            state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
            scramble(state)
        })
        .max()
        .unwrap_or(state)
}

fn legacy_keeps(
    planned: &Result<(Vec<DeployOperation>, Shortfall), PlanError>,
    kept: &Result<(Vec<DeployOperation>, Shortfall), PlanError>,
    current: &[ServiceContainer],
) -> bool {
    match (planned, kept) {
        (Ok((_, planned_short)), Ok((kept_operations, kept_short))) => {
            !transfers(kept_operations, current)
                && kept_short.iter().all(|(key, wait)| {
                    planned_short
                        .get(key)
                        .map_or(wait.waiting == 0, |planned| wait.waiting <= planned.waiting)
                })
        }
        (Ok(_), Err(_)) => false,
        (Err(_), _) => true,
    }
}

fn transfers(operations: &[DeployOperation], current: &[ServiceContainer]) -> bool {
    let running = |container_id: &ContainerId| {
        current.iter().any(|container| {
            let copy = container.as_observation();
            copy.container_id == *container_id && super::is_active_runtime(&copy.runtime)
        })
    };
    let mut change = BTreeMap::<MachineId, isize>::new();
    for operation in operations {
        match operation {
            DeployOperation::RunContainer { machine_id, .. } => {
                *change.entry(*machine_id).or_default() += 1;
            }
            DeployOperation::ReplaceContainer(replacement)
                if !running(&replacement.old_container_id) =>
            {
                *change.entry(replacement.machine_id).or_default() += 1;
            }
            DeployOperation::RemoveContainer {
                machine_id,
                container_id,
                purpose: ployz_core::RemoveContainerPurpose::Rollout,
                ..
            } if running(container_id) => {
                *change.entry(*machine_id).or_default() -= 1;
            }
            DeployOperation::PrepareVolumes { .. }
            | DeployOperation::WaitHealthy { .. }
            | DeployOperation::StopContainer { .. }
            | DeployOperation::RemoveContainer { .. }
            | DeployOperation::ReplaceContainer(_)
            | DeployOperation::UpdateContainer(_)
            | DeployOperation::StopHook { .. }
            | DeployOperation::RunHook { .. }
            | DeployOperation::RemoveVolume { .. } => {}
        }
    }
    change.values().any(|count| *count < 0) && change.values().any(|count| *count > 0)
}

pub fn place_one(
    requested: &RequestedServiceSpec,
    namespace: &Namespace,
    snapshot: &DeploySnapshot,
    options: &PlanOptions,
) -> Result<MachineId, PlanError> {
    let occupancy = |machine: &&MachineObservation| {
        snapshot
            .containers
            .iter()
            .filter(|container| {
                container.kind == ployz_core::ContainerKind::ServiceContainer
                    && container.machine_id == machine.machine.id
                    && container.namespace == *namespace
                    && container.resolved_spec.name == requested.name
            })
            .count()
    };
    let mut machines = destinations(requested, namespace, snapshot, options)?;
    let steer = placement::Steer::of(
        requested,
        machines.iter().map(|machine| &machine.machine),
        &placement::hosts(&snapshot.services_in(namespace)),
    );
    if machines
        .iter()
        .any(|machine| !steer.avoided.contains(&machine.machine.id))
    {
        machines.retain(|machine| !steer.avoided.contains(&machine.machine.id));
    }
    let machine = machines
        .into_iter()
        .min_by_key(|machine| {
            (
                std::cmp::Reverse(steer.preferred.contains(&machine.machine.id)),
                occupancy(machine),
            )
        })
        .expect("destinations names at least one Machine");
    Ok(machine.machine.id)
}

pub fn destinations<'snapshot>(
    requested: &RequestedServiceSpec,
    namespace: &Namespace,
    snapshot: &'snapshot DeploySnapshot,
    options: &PlanOptions,
) -> Result<Vec<&'snapshot MachineObservation>, PlanError> {
    let mut machines = eligible_machines(requested, namespace, snapshot)?;
    Order::Weighted.apply(&mut machines, namespace, requested, options);
    let free = |id: &MachineId| {
        snapshot.capacity.as_ref().map_or(Some(1), |capacity| {
            capacity
                .get(id)
                .map(ployz_core::BridgeEndpointCapacity::free_endpoints)
        })
    };
    let fits = |id: &MachineId| free(id).is_some_and(|free| free > 0);
    let fitting = machines
        .iter()
        .copied()
        .filter(|machine| {
            fits(&machine.machine.id)
                && placement::fits_host_ports(snapshot, machine.machine.id, requested)
        })
        .collect::<Vec<_>>();
    if !fitting.is_empty() {
        return Ok(fitting);
    }
    if machines.iter().any(|machine| fits(&machine.machine.id)) {
        Err(PlanError::HostPortConflict {
            service: requested.name.clone(),
        })
    } else if machines
        .iter()
        .any(|machine| free(&machine.machine.id).is_none())
    {
        Err(PlanError::CapacityUnknown)
    } else {
        Err(PlanError::InsufficientCapacity)
    }
}

#[must_use]
pub fn share_waits(
    held: &RequestedServiceSpec,
    namespace: &Namespace,
    snapshot: &DeploySnapshot,
) -> bool {
    matches!(
        eligible_machines(held, namespace, snapshot),
        Err(PlanError::RegionUnmatched { .. })
    )
}

/// The Machines that may take `requested`'s Containers, each with its storage eligibility.
fn placement_candidates<'snapshot>(
    requested: &RequestedServiceSpec,
    namespace: &Namespace,
    snapshot: &'snapshot DeploySnapshot,
) -> Result<Vec<(&'snapshot MachineObservation, ServicePlacementEligibility)>, PlanError> {
    let candidates = snapshot.candidates(requested, namespace);
    let placeable = candidates.placeable();
    if placeable.is_empty() {
        return Err(placement_error(requested, &candidates));
    }
    Ok(placeable)
}

fn storage_eligibility_warnings(
    requested: &[RequestedServiceSpec],
    namespace: &Namespace,
    snapshot: &DeploySnapshot,
) -> Vec<DeployWarning> {
    let mut warned = BTreeSet::new();
    requested
        .iter()
        .flat_map(|spec| {
            snapshot
                .machines
                .iter()
                .filter(|machine| machine.invites_rpc())
                .filter(move |machine| {
                    matches!(
                        ployz_core::requested_placement_eligibility(
                            spec,
                            namespace,
                            &machine.machine,
                            machine.storage.as_ref()
                        ),
                        ServicePlacementEligibility::Unknown(_)
                    )
                })
        })
        .filter(|machine| warned.insert(machine.machine.id))
        .map(|machine| DeployWarning::StorageObservationUnknown {
            machine_id: machine.machine.id,
            machine_name: Some(machine.machine.name.clone()),
            pool_missing: snapshot.pool_missing(machine.machine.id),
        })
        .collect()
}

/// The regions the configuration keeps `spec` in: the one its placement names, else those
/// its counts name. `None` when it names none, so a Server in any region will do.
fn configured_regions(spec: &RequestedServiceSpec) -> Option<BTreeSet<Region>> {
    match spec
        .placement
        .constraints
        .iter()
        .find_map(Region::required_by)
    {
        Some(region) => Some(BTreeSet::from([region])),
        None => (!spec.regions.is_empty()).then(|| spec.regions.keys().cloned().collect()),
    }
}

/// The one region the configuration keeps `spec` in.
fn region(spec: &RequestedServiceSpec) -> Option<Region> {
    only_region(&configured_regions(spec)?)
}

fn only_region(regions: &BTreeSet<Region>) -> Option<Region> {
    let mut regions = regions.iter();
    regions.next().filter(|_| regions.next().is_none()).cloned()
}

fn placement_error(spec: &RequestedServiceSpec, candidates: &Candidates<'_>) -> PlanError {
    if candidates.is_empty() {
        return PlanError::no_eligible_machines(vec![EliminatingConstraint::NoMachines]);
    }
    if let [row] = spec.rows.as_slice() {
        if let Some(servers) = candidates.away_in(|machine| row.admits(machine)) {
            return PlanError::RegionUnmatched {
                regions: vec![RegionAway {
                    region: row.region.clone(),
                    row: Some(super::RowAway {
                        row: row.clone(),
                        waiting: row.count.get(),
                    }),
                    servers,
                }],
            };
        }
    } else if let Some(region) = region(spec) {
        let pooled_out =
            matches!(spec.mode, ServiceMode::Replicated { .. }) && spec.rows.is_empty();
        if let Some(servers) = candidates.away_in(|machine| {
            Region::of(machine) == region
                && !(pooled_out && ployz_core::Pool::of(machine).is_some())
        }) {
            return PlanError::RegionUnmatched {
                regions: vec![RegionAway {
                    region,
                    row: None,
                    servers,
                }],
            };
        }
    }
    if candidates.matches_none() {
        return PlanError::no_eligible_machines(vec![EliminatingConstraint::UnknownPlacement {
            targets: spec.placement.constraints.iter().cloned().collect(),
        }]);
    }
    let names = |why| {
        candidates
            .excluded(why)
            .into_iter()
            .map(|machine| machine.machine.name.clone())
            .collect::<Vec<_>>()
    };
    let unchecked = names(Exclusion::ChecksNoOrigins);
    if !unchecked.is_empty() {
        return PlanError::VolumeOriginsUnchecked {
            service: spec.name.clone(),
            names: unchecked,
        };
    }
    let mut constraints = Vec::new();
    let down = names(Exclusion::Down);
    if !down.is_empty() {
        constraints.push(EliminatingConstraint::MachineDown { names: down });
    }
    let silent = names(Exclusion::Silent);
    if !silent.is_empty() {
        constraints.push(EliminatingConstraint::Unanswered { names: silent });
    }
    let refused = names(Exclusion::WorkNotAccepted);
    if !refused.is_empty() {
        constraints.push(EliminatingConstraint::WorkNotAccepted { names: refused });
    }
    PlanError::no_eligible_machines(constraints)
}

fn placement_state(seed: u64, bytes: impl Iterator<Item = u8>) -> u64 {
    bytes.fold(seed, |state, byte| {
        scramble(
            state
                .wrapping_add(u64::from(byte))
                .wrapping_add(0x9e37_79b9_7f4a_7c15),
        )
    })
}

fn scramble(mut state: u64) -> u64 {
    state = (state ^ (state >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    state = (state ^ (state >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    state ^ (state >> 31)
}

fn shuffle<T>(values: &mut [T], mut state: u64) {
    for upper in (1..values.len()).rev() {
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        values.swap(upper, scramble(state) as usize % (upper + 1));
    }
}

fn pre_deploy_operations(
    requested: &RequestedServiceSpec,
    hooks: &[HookContainer],
    service_operations: &[DeployOperation],
    hook_machine: Option<&MachineId>,
) -> Vec<DeployOperation> {
    if requested.pre_deploy.is_none() {
        // Removing a running hook would drain it first, so it waits for a
        // later deploy, after it exits.
        return hooks
            .iter()
            .map(HookContainer::as_observation)
            .filter(|observation| !super::is_active_runtime(&observation.runtime))
            .map(|observation| DeployOperation::RemoveContainer {
                machine_id: observation.machine_id,
                container_id: observation.container_id,
                purpose: ployz_core::RemoveContainerPurpose::Retire,
                anonymous_volumes: ployz_core::AnonymousVolumes::keep(),
            })
            .collect();
    }
    let target = service_operations
        .iter()
        .find_map(|operation| match operation {
            DeployOperation::RunContainer {
                machine_id, spec, ..
            }
            | DeployOperation::ReplaceContainer(ReplacementOperation {
                machine_id, spec, ..
            }) if hook_machine == Some(machine_id) => Some((machine_id, spec)),
            DeployOperation::RunContainer { .. }
            | DeployOperation::ReplaceContainer(_)
            | DeployOperation::UpdateContainer(_)
            | DeployOperation::WaitHealthy { .. }
            | DeployOperation::StopContainer { .. }
            | DeployOperation::RemoveContainer { .. }
            | DeployOperation::StopHook { .. }
            | DeployOperation::RunHook { .. }
            | DeployOperation::PrepareVolumes { .. }
            | DeployOperation::RemoveVolume { .. } => None,
        });
    let Some((machine_id, spec)) = target else {
        return Vec::new();
    };

    let mut operations = hooks
        .iter()
        .filter(|container| super::is_active_runtime(&container.as_observation().runtime))
        .map(|container| {
            let observation = container.as_observation();
            DeployOperation::StopHook {
                machine_id: observation.machine_id,
                container_id: observation.container_id,
            }
        })
        .collect::<Vec<_>>();
    operations.push(DeployOperation::RunHook {
        machine_id: *machine_id,
        spec: spec.clone(),
        old_hook_containers: hooks
            .iter()
            .map(|container| {
                let observation = container.as_observation();
                (observation.machine_id, observation.container_id)
            })
            .collect(),
    });
    operations
}

#[cfg(test)]
mod tests {
    use super::{BlockedKind, blocked_behind};

    #[test]
    fn a_service_behind_a_waiting_and_a_refused_one_is_refused() {
        let behind = [("db", BlockedKind::Wait), ("cache", BlockedKind::Refusal)];
        assert_eq!(
            blocked_behind(behind.into_iter()),
            Some(("cache", BlockedKind::Refusal))
        );
        assert_eq!(
            blocked_behind(behind.into_iter().take(1)),
            Some(("db", BlockedKind::Wait))
        );
    }
}
