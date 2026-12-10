//! Deploy Intent, Plan Options, Preview, and Outcome shared by the CLI planner and `@ployz/sdk`.

use crate::ContainerObservation;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::{self, Display, Formatter},
};
use ts_rs::TS;

use serde::{Deserialize, Serialize};

use super::{
    ByteQuantity, ContainerRuntimeObservation, HealthObservation, LastHealthCheck,
    RequestedServiceSpec, ResolvedServiceSpec,
};
use crate::{
    ContainerId, DockerVolumeId, DockerVolumeName, IngressHost, MachineId, MachineName, Namespace,
    ObservedVolume, Operator, ProvisionedVolumeMaximumBytes, QualifiedService, RpcError, ServiceId,
    ServiceName,
};
use thiserror::Error;

/// Planner knobs for one Deploy.
///
/// `selected` is the Service list this command applies. Empty means full
/// reconciliation of `DeployIntent.target`. Non-empty means partial. `prune`
/// says how far a full reconciliation removes what the target lacks.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct PlanOptions {
    /// Recreate containers even when the resolved spec matches.
    pub force_recreate: bool,
    /// Services whose Containers it recreates even when the resolved spec matches,
    /// beside `force_recreate`, which recreates every Service's.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    #[ts(optional, as = "Option<Vec<ServiceName>>")]
    pub recreate: BTreeSet<ServiceName>,
    /// Skip waiting on container health after start or replace.
    pub skip_health_monitor: bool,
    /// Caller-supplied entropy keeps the planner pure while varying equal-priority placement.
    pub placement_seed: u64,
    /// Service Names this command applies. Empty means full reconciliation.
    #[serde(default)]
    pub selected: Vec<ServiceAttempt>,
    /// Services this command retires, each absent from the target. A targeted
    /// command also has each in `selected`.
    #[serde(default, skip_serializing_if = "ServiceRemovals::is_empty")]
    #[ts(optional, as = "Option<Vec<ServiceName>>")]
    pub removals: ServiceRemovals,
    /// Who runs this Deploy. The runner sets it; a refusal's way back depends on it.
    #[serde(default, skip_serializing_if = "Operator::is_cloud")]
    #[ts(optional, as = "Option<Operator>")]
    pub operator: Operator,
    /// Plan the other Services when one mounts a Volume nothing can mount, listing it in
    /// `DeployPreview.blocked`. Only a runner that records each Service's outcome sets it;
    /// without it that Service refuses the whole Deploy.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(optional, as = "Option<bool>")]
    pub block_unmountable: bool,
    /// What a full reconciliation removes beyond `removals`. Absent, it removes
    /// every observed Service of the Namespace the target lacks.
    #[serde(default, skip_serializing_if = "PruneScope::is_namespace")]
    #[ts(optional, as = "Option<PruneScope>")]
    pub prune: PruneScope,
    /// The runs that can no longer change the Namespace: each ended, or lost its
    /// runner to a later claim. A copy one of them left Pending is no run's, so the
    /// Deploy removes it before starting anything. Only a runner that holds the
    /// Environment's claim sets it; empty, every Pending copy stays until the Deploy
    /// succeeds. Never serialized.
    #[serde(skip)]
    #[ts(skip)]
    pub ended_runs: BTreeSet<crate::DeploymentLogId>,
    /// The Services this runner hands a signature or a rule's proof for. It replaces a
    /// copy of one that its Machine reports it ran unsigned, since that copy answers for
    /// nothing once a signed one runs. Never serialized.
    #[serde(skip)]
    #[ts(skip)]
    pub signed: BTreeSet<ServiceName>,
    #[serde(skip)]
    #[ts(skip)]
    pub admitted_prune: AdmittedPrune,
}

/// The Services a Deployment's admission let its prune remove, as its runner hands them
/// to the planner. A prune that finds any other skips whole, since nobody reviewed it.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum AdmittedPrune {
    /// A command a person runs prunes what it observes.
    #[default]
    Unbound,
    /// These runtime names, and no others.
    Names(BTreeSet<ServiceName>),
    /// Admitted by a Store that didn't record the names, so it prunes nothing.
    Unrecorded,
}

impl AdmittedPrune {
    /// Why a prune of `would_remove` is refused, if it is.
    #[must_use]
    pub fn refusal(&self, would_remove: &[QualifiedService]) -> Option<PruneRefusal> {
        if would_remove.is_empty() {
            return None;
        }
        match self {
            Self::Unbound => None,
            Self::Names(names) => would_remove
                .iter()
                .any(|service| !names.contains(&service.name))
                .then_some(PruneRefusal::Unadmitted),
            Self::Unrecorded => Some(PruneRefusal::UnrecordedAdmission),
        }
    }
}

impl PlanOptions {
    /// Whether it recreates `service`'s Containers even when the resolved spec matches.
    #[must_use]
    pub fn recreates(&self, service: &ServiceName) -> bool {
        self.force_recreate || self.recreate.contains(service)
    }

    /// Whether this Deploy hands its Servers a signature or rule proof for `service`.
    #[must_use]
    pub fn signs(&self, service: &ServiceName) -> bool {
        self.signed.contains(service)
    }

    /// Who runs this Deploy, which the planner reads instead of the loose runner fields.
    /// A Deploy is a runner's exactly when it blocks unmountable Services, the one flag
    /// a runner always sets; `ended_runs` means nothing without it.
    #[must_use]
    pub fn mode(&self) -> PlanMode<'_> {
        if self.block_unmountable {
            PlanMode::Runner {
                operator: self.operator,
                ended_runs: &self.ended_runs,
            }
        } else {
            PlanMode::Interactive {
                operator: self.operator,
            }
        }
    }

    /// These options as `runner` plans them: driven as its operator, recording each
    /// Service's outcome, with its `ended_runs` as the runs that can no longer change
    /// the Namespace, and recreating what its claim lists. The one place a runner sets
    /// what `mode` reads.
    #[must_use]
    pub fn as_runner(self, runner: RunnerOptions) -> Self {
        Self {
            operator: runner.operator,
            block_unmountable: true,
            ended_runs: runner.ended_runs,
            recreate: runner.recreate,
            signed: runner.signed,
            admitted_prune: runner.admitted_prune,
            ..self
        }
    }

    /// The runner these options plan as, or none for a command a person runs.
    #[must_use]
    pub fn runner(&self) -> Option<RunnerOptions> {
        match self.mode() {
            PlanMode::Runner {
                operator,
                ended_runs,
            } => Some(RunnerOptions {
                operator,
                ended_runs: ended_runs.clone(),
                recreate: self.recreate.clone(),
                signed: self.signed.clone(),
                admitted_prune: self.admitted_prune.clone(),
            }),
            PlanMode::Interactive { .. } => None,
        }
    }
}

/// What a runner sets on the `PlanOptions` it plans with, which the Store's lowering
/// cannot know: who drives the Deploy, the runs that can no longer change the
/// Namespace, the Services its claim recreates, and those it signs. Applied by
/// `PlanOptions::as_runner`, so a runner that lowers the Intent again keeps them all.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RunnerOptions {
    /// Who drives the Deploy, which a refusal's way back depends on.
    pub operator: Operator,
    /// The runs that can no longer change the Namespace.
    pub ended_runs: BTreeSet<crate::DeploymentLogId>,
    /// The Services whose Containers it recreates even when the resolved spec matches,
    /// as the claimed Deployment lists them.
    pub recreate: BTreeSet<ServiceName>,
    /// The Services it hands a signature or a rule's proof for.
    pub signed: BTreeSet<ServiceName>,
    pub admitted_prune: AdmittedPrune,
}

/// How the planner treats a Deploy, read from `PlanOptions::mode`. Never serialized: the
/// wire keeps `PlanOptions`' own fields.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlanMode<'a> {
    /// A command a person runs and sees refused whole: a Volume nothing can mount fails
    /// the Deploy, and no run's leftovers are removed.
    Interactive {
        /// Who drives the Deploy, as the Intent says; Ployz Cloud's when it doesn't.
        operator: Operator,
    },
    /// A runner that records each Service's outcome.
    Runner {
        /// Who drives the Deploy, which a refusal's way back depends on.
        operator: Operator,
        /// The runs that can no longer change the Namespace.
        ended_runs: &'a BTreeSet<crate::DeploymentLogId>,
    },
}

impl PlanMode<'_> {
    /// Whether a Service mounting a Volume nothing can mount is blocked and reported
    /// while the rest of the Deploy goes ahead, instead of refusing the whole Deploy.
    #[must_use]
    pub const fn blocks_unmountable(&self) -> bool {
        matches!(self, Self::Runner { .. })
    }

    #[must_use]
    pub const fn operator(&self) -> Operator {
        match self {
            Self::Interactive { operator } | Self::Runner { operator, .. } => *operator,
        }
    }
}

/// How far a full reconciliation removes what its target lacks.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum PruneScope {
    /// Every observed Service of the Namespace the target lacks.
    #[default]
    Namespace,
    /// Only `PlanOptions.removals`. Every other observed Service the target lacks
    /// is kept and reported.
    Removals,
}

impl PruneScope {
    #[must_use]
    pub const fn is_namespace(&self) -> bool {
        matches!(self, Self::Namespace)
    }
}

/// Services a targeted Deploy tears down by name. It can name only Services,
/// never a Volume.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(transparent)]
#[ts(as = "Vec<ServiceName>")]
pub struct ServiceRemovals(BTreeSet<ServiceName>);

impl ServiceRemovals {
    pub fn from_names(names: impl IntoIterator<Item = ServiceName>) -> Self {
        Self(names.into_iter().collect())
    }

    pub fn iter(&self) -> impl Iterator<Item = &ServiceName> {
        self.0.iter()
    }

    #[must_use]
    pub fn contains(&self, name: &ServiceName) -> bool {
        self.0.contains(name)
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn extend(&mut self, names: impl IntoIterator<Item = ServiceName>) {
        self.0.extend(names);
    }
}

/// One Service Name this Deploy will apply from the target.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct ServiceAttempt {
    /// Service Name to apply from `DeployIntent.target`.
    pub name: ServiceName,
}

/// Complete desired Services plus which of those Services this command applies.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct DeployIntent {
    /// Namespace that will own Containers this Deploy creates.
    pub namespace: Namespace,
    /// Complete desired Services for this Cluster.
    pub target: Vec<RequestedServiceSpec>,
    /// Planner knobs for this Deploy, including the selected Service list.
    pub options: PlanOptions,
    #[serde(default)]
    dependencies: BTreeMap<ServiceName, Vec<ServiceDependency>>,
    /// The sealed login each Service's private image is pulled with. Each reaches only
    /// the Machines pulling that Service's image, never a Deploy Preview.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[ts(as = "Option<BTreeMap<ServiceName, crate::SealedLogin>>", optional)]
    pub registry_logins: BTreeMap<ServiceName, crate::SealedLogin>,
    /// The authored name of each Volume whose Docker name does not carry it, such as a
    /// Cloud Volume named by its ID. Messages name a Volume by it.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[ts(as = "Option<BTreeMap<DockerVolumeName, String>>", optional)]
    pub volume_names: BTreeMap<DockerVolumeName, String>,
    /// The Volumes an earlier Deploy applied. Each holds data on some Server, so
    /// finding no copy of a Managed one on any member means its data left the
    /// Cluster, and a Down Server may hold an unseen Docker one. Before 0.3.8 this
    /// listed Managed Volumes only.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    #[ts(as = "Option<BTreeSet<DockerVolumeName>>", optional)]
    pub deployed_volumes: BTreeSet<DockerVolumeName>,
    /// The Server an earlier Deployment chose for each Managed Volume's first copy. While
    /// no Server holds a copy, the Volume starts only there, so two Deploys never make
    /// two first copies.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[ts(as = "Option<BTreeMap<DockerVolumeName, MachineId>>", optional)]
    pub first_copies: BTreeMap<DockerVolumeName, MachineId>,
    /// Each new Volume a staged move fills from another, by its Docker name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[ts(as = "Option<BTreeMap<DockerVolumeName, VolumeMove>>", optional)]
    pub moves: BTreeMap<DockerVolumeName, VolumeMove>,
    /// The Cluster Domain generated domains live under. Ployz Cloud publishes DNS for
    /// every hostname one label under it, so messages never ask for a record there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cluster_domain: Option<IngressHost>,
}

impl DeployIntent {
    /// Complete desired Services and planning options.
    ///
    /// Empty `options.selected` means full reconciliation of `target`. Names in
    /// `selected` that are absent from `target` are not planned; they are not a
    /// prune.
    #[must_use]
    pub fn new(
        namespace: Namespace,
        target: Vec<RequestedServiceSpec>,
        options: PlanOptions,
    ) -> Self {
        Self {
            namespace,
            target,
            options,
            dependencies: BTreeMap::new(),
            registry_logins: BTreeMap::new(),
            volume_names: BTreeMap::new(),
            deployed_volumes: BTreeSet::new(),
            first_copies: BTreeMap::new(),
            moves: BTreeMap::new(),
            cluster_domain: None,
        }
    }

    /// Full reconciliation of every spec: `target` is those specs and `selected` stays empty.
    #[must_use]
    pub fn apply_all<'a>(
        namespace: Namespace,
        specs: impl IntoIterator<Item = &'a RequestedServiceSpec>,
        options: PlanOptions,
    ) -> Self {
        Self::new(namespace, specs.into_iter().cloned().collect(), options)
    }

    /// One-spec target; `selected` is that name, so the Deploy is partial.
    #[must_use]
    pub fn apply_one(
        namespace: Namespace,
        spec: RequestedServiceSpec,
        mut options: PlanOptions,
    ) -> Self {
        options.selected = vec![ServiceAttempt {
            name: spec.name.clone(),
        }];
        Self::new(namespace, vec![spec], options)
    }

    /// `depends_on` edges used to expand and order `selected` inside the planner.
    #[must_use]
    pub fn with_dependencies(
        mut self,
        dependencies: BTreeMap<ServiceName, Vec<ServiceDependency>>,
    ) -> Self {
        self.dependencies = dependencies;
        self
    }

    /// Authored names for Volumes whose Docker names do not carry them.
    #[must_use]
    pub fn with_volume_names(mut self, names: BTreeMap<DockerVolumeName, String>) -> Self {
        self.volume_names = names;
        self
    }

    /// The Managed Volumes an earlier Deploy applied.
    #[must_use]
    pub fn with_deployed_volumes(mut self, volumes: BTreeSet<DockerVolumeName>) -> Self {
        self.deployed_volumes = volumes;
        self
    }

    /// The Server each Managed Volume's first copy was placed on.
    #[must_use]
    pub fn with_first_copies(
        mut self,
        first_copies: BTreeMap<DockerVolumeName, MachineId>,
    ) -> Self {
        self.first_copies = first_copies;
        self
    }

    #[must_use]
    pub fn with_moves(mut self, moves: BTreeMap<DockerVolumeName, VolumeMove>) -> Self {
        self.moves = moves;
        self
    }

    /// The Cluster Domain this Deploy's generated domains live under.
    #[must_use]
    pub fn with_cluster_domain(mut self, cluster_domain: Option<IngressHost>) -> Self {
        self.cluster_domain = cluster_domain;
        self
    }

    /// Planner `depends_on` edges used to expand and order `selected`.
    #[must_use]
    pub fn dependencies(&self) -> &BTreeMap<ServiceName, Vec<ServiceDependency>> {
        &self.dependencies
    }

    /// Service Names this command applies, including explicitly selected dependencies.
    #[must_use]
    pub fn applied_names(&self) -> BTreeSet<&ServiceName> {
        if self.options.selected.is_empty() {
            return self.target.iter().map(|spec| &spec.name).collect();
        }
        let present = self
            .target
            .iter()
            .map(|spec| &spec.name)
            .collect::<BTreeSet<_>>();
        let mut included = BTreeSet::new();
        let mut pending = self
            .options
            .selected
            .iter()
            .map(|attempt| &attempt.name)
            .filter(|name| present.contains(name))
            .collect::<Vec<_>>();
        while let Some(name) = pending.pop() {
            if included.insert(name) {
                pending.extend(
                    self.dependencies
                        .get(name)
                        .into_iter()
                        .flatten()
                        .map(|dependency| &dependency.service)
                        .filter(|dependency| present.contains(dependency)),
                );
            }
        }
        included
    }

    /// Why pruning is refused for this Intent and Snapshot completeness.
    #[must_use]
    pub fn prune_refusal(&self, snapshot_complete: bool) -> Option<PruneRefusal> {
        if !snapshot_complete {
            Some(PruneRefusal::IncompleteSnapshot)
        } else if !self.options.selected.is_empty() {
            Some(PruneRefusal::SelectedServices)
        } else if self.options.prune == PruneScope::Removals {
            Some(PruneRefusal::RemovalsOnly)
        } else {
            None
        }
    }
}

/// Condition on one Service dependency edge.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum DependencyCondition {
    /// Preserve dependency ordering only.
    ServiceStarted,
    /// Wait until every observed dependency Service Container may serve.
    ServiceHealthy,
}

/// One parsed dependency edge used by Deploy planning.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct ServiceDependency {
    /// Service that the dependent Service requires.
    pub service: ServiceName,
    /// Condition the dependency must satisfy before the dependent starts.
    pub condition: DependencyCondition,
}

/// Evidence from executing a Deploy Plan: every operation completed, or the completed
/// operations plus the failed operation and every operation that was not attempted.
/// A preflight rejection may name a later operation before any operation runs.
/// `services` holds where each deployed Service ended, in plan order.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[derive(TS)]
pub enum DeployOutcome<E> {
    /// Every planned operation completed.
    Success {
        completed: Vec<DeployOperation>,
        #[serde(default)]
        services: Vec<ServiceOutcome>,
    },
    /// The plan failed at `failed`; `unexecuted` contains every operation not attempted.
    Failed {
        completed: Vec<DeployOperation>,
        failed: FailedOperation<E>,
        unexecuted: Vec<DeployOperation>,
        #[serde(default)]
        services: Vec<ServiceOutcome>,
    },
    /// The store handed this Deploy's environment to another runner while it ran.
    Interrupted {
        completed: Vec<DeployOperation>,
        unexecuted: Vec<DeployOperation>,
        #[serde(default)]
        services: Vec<ServiceOutcome>,
    },
}

impl<E> DeployOutcome<E> {
    /// Where each deployed Service ended, in plan order.
    #[must_use]
    pub fn services(&self) -> &[ServiceOutcome] {
        match self {
            Self::Success { services, .. }
            | Self::Failed { services, .. }
            | Self::Interrupted { services, .. } => services,
        }
    }
}

/// Where one Service of a Deploy ended.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct ServiceOutcome {
    pub service: ServiceName,
    pub result: ServiceResult,
}

/// A Service ends a Deploy wholly on one side: every replica new, every
/// replica old, every replica changed in place, or untouched because the Deploy
/// stopped before it. `Unconfirmed` means some proxies never confirmed routing its
/// new copies, so it may serve either side. `Newer` means a newer Deploy's copies
/// serve it.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ServiceResult {
    New,
    Old,
    /// Its copies kept serving and took the change in place.
    Updated,
    NotStarted,
    Unconfirmed,
    Newer,
    /// Sent by a newer Ployz than this one.
    #[serde(other)]
    Unrecognized,
}

/// Why a Deploy Operation did not complete.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FailedOperation<E> {
    /// The named operation returned `error` or caused the plan to be rejected in preflight.
    Operation {
        operation: DeployOperation,
        error: E,
    },
    /// Replacement failed its health check, or failed at any step after a stop-first stop;
    /// `compensation` is what ran next.
    Replacement {
        operation: ReplacementOperation,
        error: E,
        compensation: ReplacementCompensation<E>,
    },
}

/// Compensation after a failed replacement.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ReplacementCompensation<E> {
    /// The old container was left as it was; `stop_new_container` is the stop attempt on the new one.
    OldUntouched { stop_new_container: StopAttempt<E> },
    /// Stop-first replacement withdrew and stopped the old container;
    /// `restore_old_container` brings it back In. `stop_new_container` is
    /// `None` when the new container never started.
    OldStopped {
        stop_new_container: Option<StopAttempt<E>>,
        restore_old_container: RestoreAttempt<E>,
    },
}

/// The stop attempt on the new container during compensation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StopAttempt<E> {
    /// The container stopped, or was already gone.
    Stopped,
    /// The stop returned `error`.
    Failed { error: E },
}

impl<E> StopAttempt<E> {
    /// Whether the container stopped or was already gone.
    #[must_use]
    pub const fn stopped(&self) -> bool {
        matches!(self, Self::Stopped)
    }

    /// The sentence a user reads; the error stays out of it.
    #[must_use]
    pub const fn line(&self) -> &'static str {
        match self {
            Self::Stopped => "Stopped the new Container.",
            Self::Failed { .. } => "Could not stop the new Container.",
        }
    }
}

impl<E> ReplacementCompensation<E> {
    /// What the compensation did, one sentence per attempt, in order.
    #[must_use]
    pub fn lines(&self) -> Vec<&'static str> {
        match self {
            Self::OldUntouched { stop_new_container } => vec![stop_new_container.line()],
            Self::OldStopped {
                stop_new_container,
                restore_old_container,
            } => stop_new_container
                .iter()
                .map(StopAttempt::line)
                .chain([restore_old_container.line()])
                .collect(),
        }
    }
}

impl<E> From<Result<(), E>> for StopAttempt<E> {
    fn from(result: Result<(), E>) -> Self {
        match result {
            Ok(()) => Self::Stopped,
            Err(error) => Self::Failed { error },
        }
    }
}

/// The attempt to restore the old container after a failed stop-first replacement.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RestoreAttempt<E> {
    /// The old container is In again and every live proxy routes it.
    Restored,
    /// Another Deploy holds the old container; it stays Held.
    LeftHeld,
    /// The old container was not serving before this Deploy; nothing to restore.
    NotServing,
    /// A newer Deploy's copy is In, so the old container can never be In again.
    NewerServing,
    /// A Restore of this run fenced it off the old container; whether it serves again is the Restore's.
    TakenBack,
    /// The restore, or the wait for the proxies to route the old container, returned `error`.
    Failed { error: E },
}

impl<E> RestoreAttempt<E> {
    /// The sentence a user reads; the error stays out of it.
    #[must_use]
    pub const fn line(&self) -> &'static str {
        match self {
            Self::Restored => "Restored the old Container; it serves again.",
            Self::LeftHeld => "The old Container is left Held by another Deploy.",
            Self::NotServing => {
                "The old Container was not serving before this Deploy; nothing to restore."
            }
            Self::NewerServing => {
                "A newer deploy is already serving; the old Container will not serve again."
            }
            Self::TakenBack => "Left the old Container to `ployz service start`.",
            Self::Failed { .. } => {
                "Could not restore the old Container. It stays stopped until you deploy the Service again."
            }
        }
    }
}

impl<E> From<Result<(), E>> for RestoreAttempt<E> {
    fn from(result: Result<(), E>) -> Self {
        match result {
            Ok(()) => Self::Restored,
            Err(error) => Self::Failed { error },
        }
    }
}

impl<E> RestoreAttempt<E> {
    /// Whether the old container serves again.
    #[must_use]
    pub const fn restored(&self) -> bool {
        matches!(self, Self::Restored)
    }
}

/// Replace one container with a newly resolved spec on the same Machine.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct ReplacementOperation {
    /// Machine that hosts both containers.
    pub machine_id: MachineId,
    pub old_container_id: ContainerId,
    pub spec: ResolvedServiceSpec,
    /// Skip waiting on container health after the replacement starts.
    pub skip_health_monitor: bool,
    /// A move: the old Container runs on another Server, and its data Volume reaches
    /// `machine_id` through that Server's Mirror there, under the Baton.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub hand_over: Option<HandOver>,
}

impl ReplacementOperation {
    #[must_use]
    pub fn old_machine(&self) -> MachineId {
        self.hand_over
            .as_ref()
            .map_or(self.machine_id, |hand_over| hand_over.from)
    }
}

/// A stateful Service's move to the Server of its Mirror, stop-first.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct HandOver {
    pub from: MachineId,
    /// The old Volume, which stays there Not in use.
    pub old_volume: DockerVolumeName,
    pub new_volume: DockerVolumeName,
    /// The longest gap the move may estimate before it stops the old Container.
    pub max_downtime_secs: u32,
    pub keep_mirror: bool,
    /// The new copy's Volumes, prepared on `machine_id` once the new Volume landed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub prepare: Option<crate::ServiceStorageSpec>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct VolumeMove {
    pub from: DockerVolumeName,
    pub to: MachineId,
    pub max_downtime_secs: u32,
    pub keep_mirror: bool,
}

/// What a running Container takes from its new spec without a restart.
#[derive(
    Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize, TS,
)]
#[serde(rename_all = "snake_case")]
pub enum InPlaceChange {
    /// CPU and memory limits, which Docker applies to the running Container.
    #[default]
    Limits,
    /// A placement its Machine still satisfies. Only the recorded spec changes.
    Placement,
}

/// Change a running Container to its new spec, in place.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct ContainerUpdateOperation {
    pub machine_id: MachineId,
    pub container_id: ContainerId,
    /// The spec the Container serves once the change is made.
    pub spec: ResolvedServiceSpec,
    /// Absent in a plan made before placement changed in place, which changed limits.
    #[serde(default)]
    pub change: InPlaceChange,
}

/// Why a Deploy stops a Container.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum StopContainerPurpose {
    /// Complete a lifecycle change and wait for replicated consumers to drop it.
    #[default]
    Lifecycle,
    /// Free a Docker host-port bind before the following replacement starts.
    FreeHostPorts,
}

/// Why a Deploy removes a Container. What happens to its anonymous Volumes is the
/// removal's [`crate::AnonymousVolumes`], never this.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum RemoveContainerPurpose {
    /// Roll a Service out: it keeps serving from its other copies, so the copy leaves
    /// routing only beside another In copy.
    #[default]
    Rollout,
    /// Retire a Service the Deploy removes: the copy may be its last.
    Retire,
}

/// One step in a Deploy Plan.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DeployOperation {
    /// Fresh admission and preparation of every provisioned Volume for this Machine.
    PrepareVolumes {
        /// Machine that owns the local Volumes.
        machine_id: MachineId,
        /// Assigned storage requirements, including reused Volumes, prepared as one batch.
        specs: Vec<crate::ServiceStorageSpec>,
    },
    /// Wait for every observed Service Container of `dependency` before starting `dependent`.
    WaitHealthy {
        machine_id: MachineId,
        dependent: QualifiedService,
        dependency: QualifiedService,
    },
    /// Create and start a container from `spec`.
    RunContainer {
        machine_id: MachineId,
        spec: ResolvedServiceSpec,
        skip_health_monitor: bool,
    },
    StopContainer {
        machine_id: MachineId,
        container_id: ContainerId,
        #[serde(default)]
        purpose: StopContainerPurpose,
    },
    /// Remove a stopped container.
    RemoveContainer {
        machine_id: MachineId,
        container_id: ContainerId,
        #[serde(default)]
        purpose: RemoveContainerPurpose,
        /// What the removal asks for the Container's anonymous Volumes, which the plan
        /// decides from the copies it keeps ([`crate::AnonymousVolumes::of`]).
        #[serde(flatten)]
        #[ts(flatten)]
        anonymous_volumes: crate::AnonymousVolumes,
    },
    /// Replace `old_container_id` with a new container from the replacement spec.
    ReplaceContainer(ReplacementOperation),
    /// Apply the spec's CPU and memory limits, or its placement, to `container_id`
    /// in place. The Container keeps its id whether the Machine applies them or not.
    UpdateContainer(ContainerUpdateOperation),
    /// Stop a pre-deploy hook container that is still running, before [`Self::RunHook`]
    /// starts the next one.
    StopHook {
        machine_id: MachineId,
        container_id: ContainerId,
    },
    /// Run the start hook for a replacement, with prior hook containers to clean up.
    RunHook {
        machine_id: MachineId,
        spec: ResolvedServiceSpec,
        old_hook_containers: Vec<(MachineId, ContainerId)>,
    },
    /// Destroy a named Docker Volume, and only the copy observed when `id` names one.
    /// Namespace removal may emit this; `preview_deploy` never does.
    RemoveVolume { id: ObservedVolume },
}

/// Observer-relative plan-plus-warnings offered for confirmation before one Deploy executes.
///
/// Live Observation shaped for a decision, not persisted state or execution authority.
/// The client retains a separately admitted plan for confirmation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct DeployPreview {
    /// Capacity budget for every Machine receiving provisioned storage.
    #[serde(default)]
    pub storage: Vec<MachineStorageBudget>,
    pub namespace: Namespace,
    /// Pending rows for the operations this snapshot would execute.
    pub operations: Vec<OperationRow>,
    /// Observer-relative warnings for this snapshot, including ingress DNS misses.
    pub warnings: Vec<DeployWarning>,
    /// Missing managed Docker Volumes the shown container operations would create on their target
    /// Machines during preparation or Volume Ensure. These are informational;
    /// provisioned storage preparation appears separately in `operations`.
    #[serde(default)]
    pub volumes_to_create: Vec<VolumeToCreate>,
    /// Visible Services in the Namespace that the Deploy Intent no longer declares.
    #[serde(default)]
    pub would_remove: Vec<QualifiedService>,
    /// Docker Volumes owned by this Namespace that this Deploy Intent no longer
    /// declares. They are not deleted.
    #[serde(default)]
    pub preserved_volumes: Vec<PreservedVolume>,
    /// Why pruning will not run. `None` means obsolete Services are removed.
    #[serde(default)]
    pub prune_refusal: Option<PruneRefusal>,
    /// The graph depth at which each deployed Service starts: 0 without a
    /// deployed dependency, else one more than its deepest deployed dependency.
    #[serde(default)]
    pub depths: BTreeMap<ServiceName, u32>,
    /// Each `(dependency, dependent)` pair among the deployed Services. The
    /// dependent starts after its dependency, and waits for it to be healthy
    /// unless the Deploy skips health checks.
    #[serde(default)]
    pub dependencies: Vec<(ServiceName, ServiceName)>,
    /// The Servers each deployed Service has a copy on once every operation
    /// completes: copies the Deploy keeps, and copies it starts or updates.
    #[serde(default)]
    pub placed_on: BTreeMap<ServiceName, BTreeSet<MachineId>>,
    /// Services this Deploy plans nothing for because they cannot run: a Volume with
    /// no writer or unknown copies, or a dependency so blocked. Each is reported as
    /// not attempted, while the other Services deploy. A Deploy that does all it planned
    /// ends Applied with these waiting, unless one is a [`BlockedKind::Refusal`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<BlockedService>>")]
    pub blocked: Vec<BlockedService>,
    /// Services this Deploy starts only in part: the replicas counted in a region no Server
    /// can run them in now wait, and the replicas in every other region deploy. A Service
    /// whose every region waits is in `blocked` instead.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<WaitingReplicas>>")]
    pub waiting: Vec<WaitingReplicas>,
    /// Copies this Deploy starts on another Server than the one their old copy ran on.
    /// Each old copy is removed once the Deploy switches, as any replaced copy is.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<CopyMove>>")]
    pub moves: Vec<CopyMove>,
}

/// One copy of a Service a Deploy moves to another Server.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct CopyMove {
    pub service: ServiceName,
    pub from: MachineId,
    pub to: MachineId,
}

/// The replicas of a Service that wait while the rest of it deploys.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct WaitingReplicas {
    pub service: ServiceName,
    /// Each region no Server can run the Service in now, with the replicas of its count
    /// there this Deploy did not bring to its version. Never empty.
    pub regions: BTreeMap<crate::Region, RegionWait>,
    /// For a Service that sets its replicas by rows, each row that waits, in authored
    /// order; `regions` holds their sums. Empty otherwise.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<RowWait>>")]
    pub rows: Vec<RowWait>,
    /// Why, as the refusal a Service gets when every region of its counts waits, with
    /// `details.reason` naming it (`region_unmatched`).
    pub error: RpcError,
}

/// The replicas of one region's count a Deploy left as they were. At least one.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct RegionWait {
    /// Replicas that do not run.
    pub waiting: u32,
    /// Replicas that run what they ran before this Deploy.
    pub outdated: u32,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct RowWait {
    pub row: crate::ReplicaRowSpec,
    #[serde(flatten)]
    #[ts(flatten)]
    pub wait: RegionWait,
}

impl WaitingReplicas {
    /// How many replicas do not run.
    #[must_use]
    pub fn waiting(&self) -> u32 {
        self.regions.values().map(|region| region.waiting).sum()
    }

    /// How many replicas run what they ran before this Deploy.
    #[must_use]
    pub fn outdated(&self) -> u32 {
        self.regions.values().map(|region| region.outdated).sum()
    }
}

/// One Service a Deploy did not start in full, and why: every wait of a
/// [`DeployPreview`] in one shape.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Wait<'preview> {
    pub service: &'preview ServiceName,
    pub error: &'preview RpcError,
    /// Whether a later Deploy of the same config starts it. Replicas left behind
    /// always wait: a Server in their region starts them.
    pub kind: BlockedKind,
    /// The replicas left behind while the rest of the Service deployed. `None` when the
    /// Deploy planned nothing for the Service.
    pub partial: Option<&'preview WaitingReplicas>,
}

/// A Service a Deploy could not plan, and why.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct BlockedService {
    pub service: ServiceName,
    /// Why, with `details.reason` naming the refusal (`no_writer`).
    pub error: RpcError,
    /// Whether it waits or is refused. Absent from previews written before 0.4.0,
    /// which read as a wait: every reason then was one.
    #[serde(default)]
    #[ts(optional, as = "Option<BlockedKind>")]
    pub kind: BlockedKind,
}

/// What it takes for a blocked Service to deploy.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum BlockedKind {
    /// A condition outside its config that clears without a config change: a
    /// Server comes back, a move is retried, a Volume's holder answers. A later
    /// Deploy of the same config starts it.
    #[default]
    Wait,
    /// Its config can't be placed as written: only a config change deploys it.
    Refusal,
    /// Sent by a newer Ployz than this one.
    #[serde(other)]
    Unrecognized,
}

/// One managed Docker Volume current observations indicate a container operation would create.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct VolumeToCreate {
    /// Machine where the container operation will ensure the Volume.
    pub machine_id: MachineId,
    /// Human-facing Machine Name from this observer's snapshot when known.
    #[serde(default)]
    pub machine_name: Option<MachineName>,
    /// Physical Docker Volume Name that is currently absent on the Machine.
    pub name: DockerVolumeName,
    /// Positive Provisioned Volume bound; absent for an ordinary named Volume.
    #[serde(default)]
    pub maximum_bytes: Option<ProvisionedVolumeMaximumBytes>,
    /// Set when no Server holds a copy of this Managed Volume, so this makes its first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub first_copy: Option<FirstCopy>,
}

/// A Managed Volume's first copy. The Store records the Server it goes on, and a
/// Server it recorded stands until the Volume or the Cluster goes.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct FirstCopy {}

/// A Namespace-owned Docker Volume this Deploy keeps because it is omitted
/// from this Deploy's target.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct PreservedVolume {
    /// Machine-local Docker Volume identity.
    pub id: DockerVolumeId,
    /// Machine Name from this observer's snapshot when known.
    #[serde(default)]
    pub machine_name: Option<MachineName>,
}

/// Why a full reconciliation must not remove visible drift.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum PruneRefusal {
    /// Required Container or Docker Volume evidence is missing from this Machine's visible fan-out.
    IncompleteSnapshot,
    /// The command named specific Services, so it is not a full reconciliation.
    SelectedServices,
    /// The Deploy removes only the Services its `removals` name: the ones its
    /// Config Store held and dropped. Every other Service the target lacks is kept
    /// and reported as [`DeployWarning::NotInStore`]. A Config Store Deploy
    /// admitted with `no_prune`, or before it pruned by default.
    RemovalsOnly,
    /// A full prune found a Service its Deployment's admission didn't let it remove.
    Unadmitted,
    /// The Deployment was admitted by a Store that didn't record what its prune may
    /// remove.
    UnrecordedAdmission,
    /// Sent by a newer Ployz than this one.
    #[serde(other)]
    Unrecognized,
}

impl Display for PruneRefusal {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::IncompleteSnapshot => f.write_str(
                "Pruning is disabled because the Deploy Snapshot is incomplete relative to this Machine's current visible fan-out; required Container or Docker Volume evidence is missing. This is not Cluster completeness.",
            ),
            Self::SelectedServices => f.write_str(
                "Pruning is disabled because this command named specific Services, so it is not a full reconciliation.",
            ),
            Self::RemovalsOnly => f.write_str(
                "Pruning was off for this deploy: only the services this environment removed are removed; any other service running in it is kept and reported.",
            ),
            Self::Unadmitted => f.write_str(
                "Pruning was skipped because this deploy found services to remove that its review didn't cover. Deploy again to review them.",
            ),
            Self::UnrecordedAdmission => f.write_str(
                "Pruning was skipped because this deployment was queued before Ployz recorded what it may remove. Upgrade the runner.",
            ),
            Self::Unrecognized => f.write_str(
                "Pruning was off for this deploy, for a reason this version of Ployz can't show.",
            ),
        }
    }
}

impl DeployPreview {
    /// Plan rows plus observer-relative warnings. `noop` is empty operations.
    #[must_use]
    pub fn new(
        operations: Vec<OperationRow>,
        warnings: Vec<DeployWarning>,
        namespace: Namespace,
    ) -> Self {
        Self {
            namespace,
            operations,
            warnings,
            storage: Vec::new(),
            volumes_to_create: Vec::new(),
            would_remove: Vec::new(),
            preserved_volumes: Vec::new(),
            prune_refusal: None,
            depths: BTreeMap::new(),
            dependencies: Vec::new(),
            placed_on: BTreeMap::new(),
            blocked: Vec::new(),
            waiting: Vec::new(),
            moves: Vec::new(),
        }
    }

    /// Relevant Servers whose failed observations leave this Deploy incomplete.
    #[must_use]
    pub fn has_observation_gaps(&self) -> bool {
        self.warnings
            .iter()
            .any(|warning| warning.observation_gap().is_some())
    }

    /// Every Service this Deploy did not start in full: the ones it planned nothing for
    /// (`blocked`), then the ones with replicas left behind (`waiting`).
    pub fn waits(&self) -> impl Iterator<Item = Wait<'_>> {
        let whole = self.blocked.iter().map(|blocked| Wait {
            service: &blocked.service,
            error: &blocked.error,
            kind: blocked.kind,
            partial: None,
        });
        let partial = self.waiting.iter().map(|waiting| Wait {
            service: &waiting.service,
            error: &waiting.error,
            kind: BlockedKind::Wait,
            partial: Some(waiting),
        });
        whole.chain(partial)
    }

    /// The replicas `service` has left behind while the rest of it deployed.
    #[must_use]
    pub fn waiting_replicas(&self, service: &ServiceName) -> Option<&WaitingReplicas> {
        self.waits()
            .filter(|wait| wait.service == service)
            .find_map(|wait| wait.partial)
    }

    /// Whether this Deploy has nothing to do: no operations, no blocked Service and no
    /// replicas waiting. Planned stops and removals are operations; `warnings`,
    /// `would_remove` and `volumes_to_create` do not count on their own.
    #[must_use]
    pub fn noop(&self) -> bool {
        self.operations.is_empty() && self.blocked.is_empty() && self.waiting.is_empty()
    }
}

/// Kind of Machine observation that failed or was omitted while gathering a snapshot.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ObservationKind {
    Container,
    Volume,
    /// Sent by a newer Ployz than this one.
    #[serde(other)]
    Unrecognized,
}

impl Display for ObservationKind {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Container => f.write_str("container"),
            Self::Volume => f.write_str("volume"),
            Self::Unrecognized => f.write_str("observation"),
        }
    }
}

/// A named observation gap qualified against this Deploy's bound work.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct ObservationGap {
    pub machine_name: MachineName,
    pub reason: ObservationGapReason,
}

/// Evidence for an incomplete observation; it does not claim Machine lifecycle.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ObservationGapReason {
    Failed,
    Down,
    /// Down, and its own ployzd answered that its disk is full.
    DiskFull,
    /// Sent by a newer Ployz than this one.
    #[serde(other)]
    Unrecognized,
}

/// The Server a failover that never started went past, which holds the newest data.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct OldWriter {
    /// The Server, by name.
    pub on: String,
    pub machine_id: MachineId,
    /// Its Server said the Service's copy runs there now.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub running: bool,
    /// Its copy there was retired, so only Start anyway brings it back.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub retired: bool,
}

/// A warning attached to a Deploy Preview. Display matches the CLI warning body.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DeployWarning {
    /// A stateful Service moved to another Server: how long it was down, beside the
    /// estimate the move went on, and whether a Mirror of its new Volume is starting.
    Moved {
        service: ServiceName,
        to: String,
        down_ms: u64,
        estimated_ms: u64,
        /// The old Server, by name, starting a Mirror of the new Volume.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        mirror_on: Option<String>,
    },
    /// A move went back: its new copy never took traffic and the old one serves again.
    /// The new copy's Volume stays on the new Server, not in use.
    WentBack {
        service: ServiceName,
        on: String,
        left_on: String,
        volume: String,
        /// What the new copy wrote after the move; none when its Server didn't say.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        written_bytes: Option<u64>,
    },
    /// A Server a confirmation went past, or one it handed the Service to on the old line,
    /// still holds an old copy's Baton, so that copy may run beside the new one. Retire on
    /// it, signed by a person, stops it for good.
    OldCopy {
        service: ServiceName,
        /// The Server, by name.
        on: String,
        machine_id: MachineId,
        birth: crate::baton::ServiceBirth,
        /// The Baton number it holds, or the last one seen there when it isn't answering.
        #[ts(type = "number")]
        number: u64,
        /// The line that number is on, `None` for the one no confirmation began or when it
        /// isn't answering.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        branch: Option<crate::canonical::StepDigest>,
        /// It didn't answer this plan, so what it holds now is unknown.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[ts(as = "Option<bool>", optional)]
        unanswered: bool,
        /// Its Server keeps the copy stopped, since a holder it reached listed it.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[ts(as = "Option<bool>", optional)]
        held_back: bool,
        /// This copy is a failover that never started, and the Server here wrote last.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        old_writer: Option<OldWriter>,
    },
    /// The admitted storage budget leaves less than one GiB beyond the OS reserve.
    StorageHeadroom {
        /// Machine with limited remaining capacity.
        machine_id: MachineId,
        /// Bytes left after preparation and the OS reserve.
        remaining_bytes: u64,
    },
    #[serde(rename = "unbudgeted_disk_usage")]
    RetiredDiskDisclaimer,

    /// Listing containers or volumes on `machine_id` returned `message`.
    ObservationFailed {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        gap: Option<ObservationGap>,
        kind: ObservationKind,
        machine_id: MachineId,
        /// The Machine's name, set only on an uncounted failure whose name is unique.
        /// Absent from previews written before 0.3.11.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        machine_name: Option<MachineName>,
        message: String,
    },
    /// Listing containers or volumes on `machine_id` produced no terminal response.
    ObservationOmitted {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        gap: Option<ObservationGap>,
        kind: ObservationKind,
        machine_id: MachineId,
    },
    /// A placement-matching Machine could not report required storage capability.
    StorageObservationUnknown {
        /// Machine whose storage capability could not be checked.
        machine_id: MachineId,
        /// The Machine's name. Absent from previews written before 0.3.6.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        machine_name: Option<MachineName>,
        /// The Machine answered that its storage pool is missing.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[ts(as = "Option<bool>", optional)]
        pool_missing: bool,
    },
    /// An Ingress Hostname misses this Cluster. `message` is the CLI warning body.
    IngressHostname { message: String },
    /// Conflict detection used this Machine's current view and does not claim uniqueness.
    ObserverRelativeHostnameConflict,
    /// `--skip-health` weakened one `service_healthy` edge to ordering only.
    SkippedDependencyHealth {
        dependent: QualifiedService,
        dependency: QualifiedService,
    },
    /// On each of `machines`, the pulled image exposes TCP ports and none of them is
    /// a port the Service's domains send traffic to. Each Machine is judged on what
    /// it pulled; `exposed` joins the mismatching Machines' reports. The lists are
    /// sorted without repeats. `service_id` outlives a rename of `service`.
    ImagePortMismatch {
        service: ServiceName,
        service_id: ServiceId,
        image: String,
        machines: Vec<MachineId>,
        exposed: Vec<u16>,
        routed: Vec<u16>,
    },
    /// Cleanup could not withdraw this copy: it keeps running on `machine`
    /// until a later Deploy or a user command removes it.
    LeftRunning {
        service: QualifiedService,
        container_id: ContainerId,
        /// The Machine's name when the plan knows it, else its id.
        machine: String,
        reason: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[ts(optional, as = "Option<bool>")]
        unrouted: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[ts(optional, as = "Option<bool>")]
        unanswered: bool,
    },
    /// Cleanup could not confirm the removal of this copy.
    CleanupUnconfirmed {
        service: QualifiedService,
        container_id: ContainerId,
        machine: String,
        reason: String,
    },
    /// Cleanup could not reach or confirm `machine` (cut off or powered off).
    /// If it restarts and confirms the new copies within its boot pass, it takes
    /// its replaced copies out of traffic. Otherwise they keep serving beside
    /// the new copies. Either way they keep running until the next Deploy.
    MixedAfterReturn {
        /// The Machine's name when the plan knows it, else its id.
        machine: String,
    },
    /// `machine` left a read of the proxies' live routes unanswered, and the Deploy read
    /// again.
    RouteReadUnanswered {
        /// The Machine's name when the plan knows it, else its id. `None` is the entry
        /// when the client doesn't know which Machine it enters.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        machine: Option<String>,
    },
    /// `machine` was skipped, so `service`'s new copies started on `started_on`
    /// instead. A copy `machine` already ran keeps running and answering beside them
    /// until a Deploy that reaches `machine` removes it.
    MovedOff {
        service: QualifiedService,
        machine: MachineName,
        started_on: Vec<MachineName>,
    },
    /// The plan puts `copies` of `service`'s replicas of one row on `machine`, since no
    /// other Server the row matches can take one now, or the others are ones the
    /// Service avoids.
    CopiesShare {
        service: ServiceName,
        /// The row, for a Service that sets its replicas by rows.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        row: Option<Box<crate::ReplicaRowSpec>>,
        machine: MachineName,
        copies: u32,
        why: SharedBecause,
    },
    /// `service` runs in the Namespace, and neither the target nor the removals
    /// name it: another Config Store, or a direct Deploy, put it there. A Deploy
    /// admitted with `--no-prune` keeps it; any other full Deploy removes it.
    NotInStore { service: QualifiedService },
    /// The snapshot `service` asks for of `of`'s Volumes before its new Containers start
    /// wasn't taken, and the Deploy went on without it.
    SnapshotMissed {
        service: ServiceName,
        of: ServiceName,
        reason: String,
    },
    /// A warning introduced after this build.
    #[serde(other)]
    Unrecognized,
}

/// Why a row's copies share a Server.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum SharedBecause {
    /// No other Server the row matches can take a copy now.
    NoOtherServer,
    /// The others are Servers the Service avoids.
    OthersAvoided,
}

impl DeployWarning {
    /// Cleanup left a copy running, or its Machine may serve one once it returns.
    #[must_use]
    pub const fn leaves_a_copy_running(&self) -> bool {
        matches!(
            self,
            Self::LeftRunning { .. } | Self::MixedAfterReturn { .. }
        )
    }

    #[must_use]
    pub const fn may_serve_the_old_version(&self) -> bool {
        matches!(
            self,
            Self::LeftRunning {
                unrouted: false,
                ..
            } | Self::MixedAfterReturn { .. }
        )
    }

    /// The copy cleanup left running: its Service, Container, Machine and why.
    #[must_use]
    pub fn left_running(&self) -> Option<(&QualifiedService, &ContainerId, &str, &str)> {
        match self {
            Self::LeftRunning {
                service,
                container_id,
                machine,
                reason,
                ..
            } => Some((service, container_id, machine, reason)),
            Self::StorageHeadroom { .. }
            | Self::RetiredDiskDisclaimer
            | Self::ObservationFailed { .. }
            | Self::ObservationOmitted { .. }
            | Self::StorageObservationUnknown { .. }
            | Self::IngressHostname { .. }
            | Self::ObserverRelativeHostnameConflict
            | Self::SkippedDependencyHealth { .. }
            | Self::ImagePortMismatch { .. }
            | Self::CleanupUnconfirmed { .. }
            | Self::MixedAfterReturn { .. }
            | Self::RouteReadUnanswered { .. }
            | Self::MovedOff { .. }
            | Self::CopiesShare { .. }
            | Self::NotInStore { .. }
            | Self::SnapshotMissed { .. }
            | Self::Moved { .. }
            | Self::WentBack { .. }
            | Self::OldCopy { .. }
            | Self::Unrecognized => None,
        }
    }

    /// A relevant, independently evidenced gap. Legacy and generic warnings have none.
    #[must_use]
    pub fn observation_gap(&self) -> Option<(MachineId, &ObservationGap)> {
        match self {
            Self::ObservationFailed {
                machine_id, gap, ..
            }
            | Self::ObservationOmitted {
                machine_id, gap, ..
            } => gap.as_ref().map(|gap| (*machine_id, gap)),
            Self::StorageHeadroom { .. }
            | Self::RetiredDiskDisclaimer
            | Self::StorageObservationUnknown { .. }
            | Self::IngressHostname { .. }
            | Self::ObserverRelativeHostnameConflict
            | Self::SkippedDependencyHealth { .. }
            | Self::ImagePortMismatch { .. }
            | Self::LeftRunning { .. }
            | Self::CleanupUnconfirmed { .. }
            | Self::MixedAfterReturn { .. }
            | Self::RouteReadUnanswered { .. }
            | Self::MovedOff { .. }
            | Self::CopiesShare { .. }
            | Self::NotInStore { .. }
            | Self::SnapshotMissed { .. }
            | Self::Moved { .. }
            | Self::WentBack { .. }
            | Self::OldCopy { .. }
            | Self::Unrecognized => None,
        }
    }
}

impl Display for DeployWarning {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Moved { service, to, down_ms, estimated_ms, mirror_on } => {
                let secs = |ms: &u64| ms.div_ceil(1000);
                write!(f, "{service} moved to {to}: down {} s, estimated {} s.", secs(down_ms), secs(estimated_ms))?;
                match mirror_on {
                    Some(on) => write!(f, " Its new volume isn't protected yet: {on} is starting a mirror of it."),
                    None => f.write_str(" Its new volume isn't protected yet: add a mirror to protect it."),
                }
            }
            Self::WentBack { service, on, left_on, volume, written_bytes } => {
                write!(f, "{service} went back to {on}. Its copy on {left_on} never took traffic, and its data stays there as {volume}, not in use.")?;
                match written_bytes {
                    Some(0) => Ok(()),
                    Some(bytes) => write!(f, " That copy wrote {} MiB after the move; none of it is on {on}.", bytes.div_ceil(1 << 20)),
                    None => write!(f, " {left_on} didn't say whether that copy wrote anything after the move."),
                }
            }
            Self::OldCopy { service, on, old_writer: Some(OldWriter { on: writer, retired: true, .. }), .. } => write!(f, "{service}'s failover to {on} never started, and its copy on {writer} was retired. Retire the failover on {on}, then start {service} on {writer} with ployz volume start-anyway."),
            Self::OldCopy { service, on, old_writer: Some(OldWriter { on: writer, running: true, .. }), .. } => write!(f, "{service} still runs on {writer}, and its failover to {on} never started. Retire the failover on {on} to keep {service} on {writer}."),
            Self::OldCopy { service, on, old_writer: Some(OldWriter { on: writer, .. }), .. } => write!(f, "{service}'s failover to {on} never started and {service} isn't running on {writer}, so this deploy starts {service} on {on} from its Mirror's point. The copy on {writer} is kept stopped."),
            Self::OldCopy { service, on, unanswered: true, .. } => write!(f, "An old {service} may still be running on {on}. Retire it there once {on} answers."),
            Self::OldCopy { service, on, held_back: true, .. } => write!(f, "An old {service} on {on} is kept stopped. Retire it there so it never starts again."),
            Self::OldCopy { service, on, .. } => write!(f, "In use by an old {service} on {on}. Retire it there to stop it for good."),
            Self::StorageHeadroom { machine_id, remaining_bytes } => write!(f, "Machine {machine_id} has only {remaining_bytes} bytes of disk headroom after storage preparation and the OS reserve"),
            Self::RetiredDiskDisclaimer => f.write_str("Storage admission covers provisioned Volumes; image pulls and application writes may need additional disk space."),
            Self::ObservationFailed { kind, machine_id, machine_name, message, gap } => match (gap, machine_name) {
                (Some(gap), _) => write!(f, "Could not fully observe {kind}s on Server {}: {message}", gap.machine_name),
                (None, Some(name)) => write!(f, "{kind} observation failed on Server {name}: {message}"),
                (None, None) => write!(f, "{kind} observation failed on {machine_id}: {message}"),
            },
            Self::ObservationOmitted { kind, machine_id, gap } => match gap {
                Some(gap) if gap.reason == ObservationGapReason::DiskFull => write!(f, "Server {} is down because its disk is full; deployment observations are incomplete. Free space there and it comes back on its own.", gap.machine_name),
                Some(gap) => write!(f, "Server {} was observed Down by this Entry; deployment observations are incomplete.", gap.machine_name),
                None => write!(f, "{kind} observation omitted {machine_id}"),
            },
            Self::StorageObservationUnknown { machine_id, machine_name, pool_missing } => match machine_name {
                Some(name) if *pool_missing => write!(
                    f,
                    "The storage pool on {name} is missing, so this deploy placed no Managed volume on it. Reconnect its disk to place Managed volumes there again."
                ),
                Some(name) => write!(
                    f,
                    "Server {name} did not report its storage, so this deploy placed no Managed volume on it."
                ),
                None => write!(
                    f,
                    "storage could not be checked on Machine {machine_id}; Provisioned Volume placement ignored that Machine"
                ),
            },
            Self::IngressHostname { message } => f.write_str(message),
            Self::ObserverRelativeHostnameConflict => f.write_str(
                "Some Server observations are incomplete, so hostname conflicts weren't fully checked. Resolve the observation warnings, then deploy again.",
            ),
            Self::SkippedDependencyHealth {
                dependent,
                dependency,
            } => write!(
                f,
                "--skip-health treats dependency {dependent} -> {dependency} as service_started"
            ),
            Self::ImagePortMismatch {
                service,
                image,
                exposed,
                routed,
                ..
            } => write!(
                f,
                "{service}'s image {image} exposes {}; its domains send to {}. Set the domain port or PORT.",
                join_ports(exposed),
                join_ports(routed),
            ),
            // The short ID `service ls` and `docker ps` show tells two copies on one
            // Machine apart.
            Self::LeftRunning {
                service,
                container_id,
                machine,
                reason,
                unrouted,
                ..
            } => {
                let copy = container_id.as_str().get(..12).unwrap_or(container_id.as_str());
                if *unrouted {
                    write!(
                        f,
                        "{service} copy {copy} left running on {machine}, no longer serving ({reason}). The next deploy removes it."
                    )
                } else {
                    write!(
                        f,
                        "{service} copy {copy} left running on {machine} and may still get requests ({reason}). The next deploy cleans it up."
                    )
                }
            }
            Self::CleanupUnconfirmed {
                service,
                container_id,
                machine,
                reason,
            } => write!(
                f,
                "{service} copy {} removal unconfirmed on {machine} ({reason}).",
                container_id.as_str().get(..12).unwrap_or(container_id.as_str())
            ),
            Self::MixedAfterReturn { machine } => write!(
                f,
                "If {machine} restarts and confirms the new copies within a few minutes of starting, it takes its replaced copies out of traffic. Otherwise they keep answering beside the new copies. Either way they keep running, and a left worker still takes jobs, until the next deploy."
            ),
            Self::RouteReadUnanswered { machine } => write!(
                f,
                "{} didn't answer a route check in time, so the deploy checked again.",
                machine.as_deref().unwrap_or("The Machine this Deploy connects to")
            ),
            Self::NotInStore { service } => write!(
                f,
                "{service}: running, not in this environment; kept."
            ),
            Self::MovedOff {
                service,
                machine,
                started_on,
            } => write!(
                f,
                "{service}: {machine} was skipped, so its new copies started on {}. Any copy still on {machine} keeps answering until a deploy reaches {machine}.",
                started_on
                    .iter()
                    .map(MachineName::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Self::CopiesShare {
                service,
                row,
                machine,
                copies,
                why,
            } => {
                write!(f, "{service}")?;
                if let Some(row) = row {
                    write!(f, " → {row}")?;
                }
                let why = match why {
                    SharedBecause::NoOtherServer => "no other matching Server can take one",
                    SharedBecause::OthersAvoided => "it avoids the other matching Servers",
                };
                write!(f, ": {copies} copies share {machine}, {why}")
            }
            Self::SnapshotMissed {
                service,
                of,
                reason,
            } => write!(
                f,
                "{service}: started without a snapshot of {of} first: {reason}."
            ),
            Self::Unrecognized => f.write_str(
                "This deploy has a warning this version of Ployz can't show. Upgrade Ployz to see it.",
            ),
        }
    }
}

fn join_ports(ports: &[u16]) -> String {
    ports
        .iter()
        .map(u16::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Machine RPC invoked while executing one Deploy Operation.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub enum MachineAction {
    /// Prepare the Machine-local batch of provisioned Volumes.
    PrepareVolumes,
    CreateContainer,
    StartContainer,
    InspectContainer,
    StopContainer,
    RemoveContainer,
    RemoveVolume,
    /// Change a running Container's CPU and memory limits in place.
    UpdateContainerLimits,
    UpdateContainerPlacement,
    /// Make a Service image present before any Container changes.
    PullImage,
    ListContainers,
    ReadRoutes,
    MoveVolume,
}

impl Display for MachineAction {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::PrepareVolumes => "prepare Volumes",
            Self::MoveVolume => "move the Volume",
            Self::CreateContainer => "create Container",
            Self::StartContainer => "start Container",
            Self::InspectContainer => "inspect Container",
            Self::StopContainer => "stop Container",
            Self::RemoveContainer => "remove Container",
            Self::RemoveVolume => "remove Volume",
            Self::UpdateContainerLimits => "update Container limits",
            Self::UpdateContainerPlacement => "update Container placement",
            Self::PullImage => "pull image",
            Self::ListContainers => "list Containers",
            Self::ReadRoutes => "read routes",
        })
    }
}

/// Why health monitoring rejected a started container.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HealthFailure {
    Cancelled,
    TimedOut {
        /// The wait the Container had to pass its first check in.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        deadline_millis: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        last_check: Option<LastHealthCheck>,
    },
    Runtime {
        observation: ContainerRuntimeObservation,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        last_check: Option<LastHealthCheck>,
    },
}

impl Display for HealthFailure {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        let last_check = match self {
            Self::Cancelled => return f.write_str("cancelled"),
            Self::TimedOut {
                deadline_millis,
                last_check,
            } => {
                match deadline_millis {
                    Some(millis) => write!(
                        f,
                        "did not become healthy within {:?}",
                        std::time::Duration::from_millis(*millis)
                    )?,
                    None => f.write_str("timed out")?,
                }
                last_check
            }
            Self::Runtime {
                observation,
                last_check,
            } => {
                Display::fmt(observation, f)?;
                last_check
            }
        };
        if let Some(last_check) = last_check {
            write!(f, "; {last_check}")?;
        }
        Ok(())
    }
}

/// Docker OOM-killed a process of a Container, which ran under this limit.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct OutOfMemory {
    /// The Service's memLimit; `None` when it has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub memory_bytes: Option<ByteQuantity>,
}

/// A stopped Container's last run, as Docker still holds it when the runner reads it.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct LastRun {
    /// The code its newest exit had; `None` when Docker didn't say, or none is stored yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub exit_code: Option<i64>,
    /// Its newest line, scrubbed of Sealed values.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_line: Option<String>,
}

/// Why a `service_healthy` dependency gate failed.
#[derive(Clone, Debug, Error, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DependencyHealthFailure {
    #[error("deploy cancelled")]
    Cancelled,
    #[error("no Service Containers were observed")]
    NoContainers,
    #[error("container observation failed: {}", crate::error_chain::inline(error))]
    Observation { error: RpcError },
    #[error("container {container_id} failed health monitoring: {failure}")]
    Container {
        container_id: ContainerId,
        failure: HealthFailure,
    },
    /// The Machine a dependent starts on never routed the dependency's new Deploy.
    #[error("machine {machine_id} did not route the dependency's Deploy in time")]
    NotRouted { machine_id: MachineId },
}

/// Why a pre-deploy hook container did not succeed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HookFailure {
    Cancelled { stop_error: Option<RpcError> },
    TimedOut { stop_error: Option<RpcError> },
    Exit { code: i64 },
}

impl Display for HookFailure {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        let stop_error = match self {
            Self::Cancelled { stop_error } => {
                f.write_str("cancelled")?;
                stop_error
            }
            Self::TimedOut { stop_error } => {
                f.write_str("timed out")?;
                stop_error
            }
            Self::Exit { code } => return write!(f, "exited with code {code}"),
        };
        if let Some(error) = stop_error {
            write!(
                f,
                "; stop also failed: {}",
                crate::error_chain::inline(error).escape_debug()
            )?;
        }
        Ok(())
    }
}

/// Error from preflighting or executing one Deploy Operation.
#[derive(Clone, Debug, Error, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ExecutionError {
    #[error("{action} failed: {}", crate::error_chain::inline(error))]
    Machine {
        action: MachineAction,
        error: RpcError,
    },
    #[error("container {container_id} failed health monitoring: {failure}")]
    Health {
        container_id: ContainerId,
        failure: HealthFailure,
        /// Docker OOM-killed a process of the Container while it was checked.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        out_of_memory: Option<OutOfMemory>,
        /// What Docker held of the run that ended, which the runner
        /// reads once the Container stops: Machines don't send it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        last_run: Option<LastRun>,
        /// The Leave that was removing the Server as it answered, so the Container's
        /// end was the Leave's doing.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        departing: Option<crate::Departure>,
    },
    #[error("dependency {dependency} failed health gate: {failure}")]
    DependencyHealth {
        dependency: QualifiedService,
        failure: DependencyHealthFailure,
    },
    #[error("hook container {container_id} failed: {failure}")]
    Hook {
        container_id: ContainerId,
        failure: HookFailure,
    },
    #[error("a newer deploy is already serving {service}")]
    NewerServing { service: QualifiedService },
    /// Before any step, Restores put back the copies of `services` earlier Deploys
    /// stopped partway, so this Deploy stopped and the next one plans from them.
    #[error("{}", stopped_partway(services))]
    StoppedPartway {
        /// In plan order.
        services: Vec<PartwayService>,
    },
    /// A Restore of this run fenced it off `service`; `cause` is how the step itself failed.
    #[error(
        "`ployz service start` took {service} back while this deploy ran. This deploy stopped."
    )]
    TakenBack {
        service: ServiceName,
        cause: Box<ExecutionError>,
    },
    /// A move refused before anything changed, or one that couldn't finish.
    #[error("{failure}")]
    Move {
        service: ServiceName,
        failure: String,
    },
    #[error("deploy cancelled")]
    Cancelled,
    /// Sent by a newer Ployz than this one.
    #[error("a failure this version of Ployz can't show")]
    #[serde(other)]
    Unrecognized,
}

/// What the Restores did for one Service whose last Deploy stopped partway.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct PartwayService {
    pub service: ServiceName,
    /// Every Restore brought the old version back.
    pub restored: bool,
    /// Each Server whose Restore failed, by name, with why.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[ts(optional, as = "Option<BTreeMap<String, String>>")]
    pub failed_on: BTreeMap<String, String>,
}

fn stopped_partway(services: &[PartwayService]) -> String {
    let mut sentences = services
        .iter()
        .map(|partway| {
            let service = &partway.service;
            if !partway.failed_on.is_empty() {
                let on = partway
                    .failed_on
                    .iter()
                    .map(|(server, reason)| format!("{server} ({})", reason.trim_end_matches('.')))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!(
                    "{service}'s last deploy stopped partway, and its old version couldn't be brought back on {on}."
                )
            } else if partway.restored {
                format!("{service}'s last deploy stopped partway. Its old version is back.")
            } else {
                format!("{service}'s last deploy stopped partway.")
            }
        })
        .collect::<Vec<_>>();
    sentences.push("Deploy again.".to_owned());
    sentences.join(" ")
}

impl ExecutionError {
    #[must_use]
    pub fn taken_back(self, service: ServiceName) -> Self {
        if matches!(self, Self::TakenBack { .. }) {
            return self;
        }
        Self::TakenBack {
            service,
            cause: Box::new(self),
        }
    }

    /// Whether a cancel stopped the work, rather than the work failing. The
    /// cancel may be the Deployment's own, a takeover's or a failure elsewhere in
    /// the run's. A hook whose stop also failed may still run, so that is a failure.
    #[must_use]
    pub const fn cancelled(&self) -> bool {
        matches!(
            self,
            Self::Cancelled
                | Self::Health {
                    failure: HealthFailure::Cancelled,
                    ..
                }
                | Self::DependencyHealth {
                    failure: DependencyHealthFailure::Cancelled
                        | DependencyHealthFailure::Container {
                            failure: HealthFailure::Cancelled,
                            ..
                        },
                    ..
                }
                | Self::Hook {
                    failure: HookFailure::Cancelled { stop_error: None },
                    ..
                }
        )
    }
}

/// Live evidence of one in-flight Deploy. Not a Watch frame.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[derive(TS)]
pub enum DeployEvent {
    /// Full snapshot of every planned row.
    Progress {
        completed: u32,
        total: u32,
        rows: Vec<OperationRow>,
        /// When the new copies were confirmed In and listed, or the last step of a
        /// plan with no switch succeeded. The runner records this independently of Outcome.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional, type = "number")]
        live_at: Option<i64>,
        /// When the Deploy sent it, in Unix milliseconds, so a reader that falls behind
        /// still dates each change by when it happened.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional, type = "number")]
        sent_ms: Option<i64>,
    },
    /// Runtime outcome, before any remaining cleanup.
    Outcome {
        outcome: DeployOutcome<ExecutionError>,
        /// When the last Service switched traffic, in Unix seconds. Absent when
        /// the plan was empty, failed, or a switch could not be confirmed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional, type = "number")]
        live_at: Option<i64>,
    },
    /// Image Cleanup after the Outcome; only when the caller left cleanup automatic.
    ImagesPruned { report: super::ImageCleanupReport },
    /// After the Outcome, each old copy of `service` the Deploy took out of rotation
    /// is gone, or was left running with a warning before this.
    Retired { service: ServiceName },
    /// Something the Deploy found while executing that it does not stop for.
    Warning { warning: DeployWarning },
    /// A step of the Deploy started or ended, at `at` in Unix milliseconds, for one
    /// Service or the whole Deploy.
    Step {
        name: crate::deploy_steps::StepName,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        service: Option<ServiceName>,
        #[ts(type = "number")]
        at: i64,
        ended: bool,
    },
}

/// One planned operation plus its current execution status.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct OperationRow {
    /// Zero-based index in the Deploy Plan.
    pub index: u32,
    pub machine_id: MachineId,
    /// Human-facing Machine Name when known from the snapshot.
    #[serde(default)]
    pub machine_name: Option<MachineName>,
    pub operation: DeployOperation,
    /// Container display name when known.
    #[serde(default)]
    pub display_name: Option<String>,
    /// Service Name when known from the spec or snapshot.
    #[serde(default)]
    pub service_name: Option<ServiceName>,
    /// Current status of this row.
    pub status: OperationStatus,
}

/// Status of one operation in a Deploy Progress snapshot.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum OperationStatus {
    Pending,
    Running {
        phase: OperationPhase,
        /// What the Server last reported doing for the call under way, when that call
        /// reports progress.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        work: Option<crate::ServerWork>,
    },
    Completed,
    Failed {
        error: ExecutionError,
    },
    Unexecuted,
    /// Sent by a newer Ployz than this one.
    #[serde(other)]
    Unrecognized,
}

/// Phase of a running operation. Wait phases carry clocks.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum OperationPhase {
    Starting,
    PullingImage,
    CreatingContainer,
    StartingContainer,
    WaitingForHealth {
        container_id: ContainerId,
        #[serde(default)]
        health: Option<HealthObservation>,
        elapsed_ms: u64,
        deadline_ms: u64,
    },
    WaitingForHook {
        container_id: ContainerId,
        elapsed_ms: u64,
        deadline_ms: u64,
    },
    /// The new Container is ready and serves once its Service's pointer is published.
    WaitingForSwitch {
        container_id: ContainerId,
    },
    /// The new Container serves, and the old copies it replaced drain and go.
    RetiringOld {
        container_id: ContainerId,
    },
    StoppingContainer,
    RemovingContainer,
    RemovingVolume,
    /// Docker is changing the running Container's limits in place.
    UpdatingContainer,
    Compensating,
    /// Sent by a newer Ployz than this one.
    #[serde(other)]
    Unrecognized,
}

impl OperationRow {
    /// The Service this operation belongs to: the row's, else its operation's.
    #[must_use]
    pub fn service_name(&self) -> Option<&ServiceName> {
        self.service_name
            .as_ref()
            .or_else(|| self.operation.service_name())
    }

    /// A not-yet-started row for one planned operation.
    #[must_use]
    pub fn pending(
        index: u32,
        operation: DeployOperation,
        machine_name: Option<MachineName>,
        display_name: Option<String>,
        service_name: Option<ServiceName>,
    ) -> Self {
        Self {
            index,
            machine_id: operation.machine_id(),
            machine_name,
            display_name,
            service_name: service_name.or_else(|| operation.service_name().cloned()),
            operation,
            status: OperationStatus::Pending,
        }
    }
}

impl DeployOperation {
    /// The Machine that executes this operation; for `RemoveVolume`, the Machine holding
    /// the Volume.
    #[must_use]
    pub fn machine_id(&self) -> MachineId {
        match self {
            Self::PrepareVolumes { machine_id, .. }
            | Self::WaitHealthy { machine_id, .. }
            | Self::RunContainer { machine_id, .. }
            | Self::StopContainer { machine_id, .. }
            | Self::RemoveContainer { machine_id, .. }
            | Self::StopHook { machine_id, .. }
            | Self::RunHook { machine_id, .. } => *machine_id,
            Self::ReplaceContainer(replacement) => replacement.machine_id,
            Self::UpdateContainer(update) => update.machine_id,
            Self::RemoveVolume { id } => id.id.machine_id,
        }
    }

    /// Whether this operation leaves a Service Container serving the new spec: a
    /// fresh start, or a running Container updated in place.
    #[must_use]
    pub const fn serves_new_spec(&self) -> bool {
        matches!(
            self,
            Self::RunContainer { .. } | Self::ReplaceContainer(_) | Self::UpdateContainer(_)
        )
    }

    /// Service Name when this operation carries a spec.
    #[must_use]
    pub fn service_name(&self) -> Option<&ServiceName> {
        match self {
            Self::WaitHealthy { dependent, .. } => Some(&dependent.name),
            Self::RunContainer { spec, .. } | Self::RunHook { spec, .. } => Some(&spec.name),
            Self::ReplaceContainer(replacement) => Some(&replacement.spec.name),
            Self::UpdateContainer(update) => Some(&update.spec.name),
            Self::StopContainer { .. }
            | Self::RemoveContainer { .. }
            | Self::StopHook { .. }
            | Self::PrepareVolumes { .. }
            | Self::RemoveVolume { .. } => None,
        }
    }

    /// Container ID when this operation names an existing container.
    #[must_use]
    pub fn container_id(&self) -> Option<ContainerId> {
        match self {
            Self::StopContainer { container_id, .. }
            | Self::RemoveContainer { container_id, .. }
            | Self::StopHook { container_id, .. } => Some(*container_id),
            Self::ReplaceContainer(replacement) => Some(replacement.old_container_id),
            Self::UpdateContainer(update) => Some(update.container_id),
            Self::WaitHealthy { .. }
            | Self::RunContainer { .. }
            | Self::RunHook { .. }
            | Self::PrepareVolumes { .. }
            | Self::RemoveVolume { .. } => None,
        }
    }

    /// Resolved Service specification carried by a container-creation operation.
    #[must_use]
    pub fn spec(&self) -> Option<&ResolvedServiceSpec> {
        match self {
            Self::RunContainer { spec, .. } | Self::RunHook { spec, .. } => Some(spec),
            Self::ReplaceContainer(replacement) => Some(&replacement.spec),
            Self::UpdateContainer(update) => Some(&update.spec),
            Self::WaitHealthy { .. }
            | Self::StopContainer { .. }
            | Self::RemoveContainer { .. }
            | Self::StopHook { .. }
            | Self::PrepareVolumes { .. }
            | Self::RemoveVolume { .. } => None,
        }
    }
}

/// The complete storage budget for a planned Machine placement.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct MachineStorageBudget {
    /// Durable identity of the Machine selected by this plan.
    pub machine_id: MachineId,
    /// Human-facing name from the same observation.
    pub machine_name: MachineName,
    /// Aggregate capacity for the selected provisioned Volumes on this Machine.
    pub budget: crate::StorageBudget,
}

/// What `Gone` asks for the Container's anonymous Volumes: keep them, or remove them
/// relying on one named copy. Outside the wire, only [`Self::keep`] and [`Self::of`] make one, so no caller
/// asks to remove them without naming the copy that took the Container's place.
///
/// A Machine advertising [`crate::CONTAINER_REPLACES_CAPABILITY`] removes them only when
/// its own record says it made the named copy to replace this Container
/// ([`NewContainer::replaces`]), and that copy runs, In or Held, with no stop taking it
/// out. It keeps them for anything else, a `ployz.container.ensure.v1` caller's bare
/// remove included. An older Machine removes them whenever asked, so it is only ever
/// asked to keep them: no older Machine reports the record [`Self::of`] needs.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct AnonymousVolumes {
    /// Frozen with `ployz.container.ensure.v1`, whose `Gone` without it removes them.
    #[serde(rename = "anonymous_volumes", default = "Disposal::when_omitted")]
    #[ts(optional, as = "Option<Disposal>", inline)]
    disposal: Disposal,
    /// The copy the removal relies on, under [`crate::CONTAINER_REPLACES_CAPABILITY`].
    /// An older Machine ignores it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    replaced_by: Option<ContainerId>,
}

impl AnonymousVolumes {
    /// Keep them.
    #[must_use]
    pub const fn keep() -> Self {
        Self {
            disposal: Disposal::Keep,
            replaced_by: None,
        }
    }

    /// What removing `old` asks for its anonymous Volumes, when the caller keeps each copy
    /// `kept` accepts. It asks to remove them only when `old`'s Machine reports the copy it
    /// made to take `old`'s place ([`crate::ContainerObservationParts::replaced_by`]) and
    /// the caller keeps that copy, and names it. Only a Machine advertising
    /// [`crate::CONTAINER_REPLACES_CAPABILITY`] reports one. Otherwise it asks to keep them.
    #[must_use]
    pub fn of(old: &ContainerObservation, kept: impl FnOnce(&ContainerId) -> bool) -> Self {
        match old.replaced_by {
            Some(replacement) if kept(&replacement) => Self {
                disposal: Disposal::Remove,
                replaced_by: Some(replacement),
            },
            _ => Self::keep(),
        }
    }

    /// The copy a removal of them relies on. `None` when the ask keeps them, or removes
    /// them naming no copy, as only a caller before
    /// [`crate::CONTAINER_REPLACES_CAPABILITY`] asks.
    #[must_use]
    pub fn replaced_by(self) -> Option<ContainerId> {
        match self.disposal {
            Disposal::Remove => self.replaced_by,
            Disposal::Keep => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
enum Disposal {
    /// They go with the Container.
    Remove,
    /// They stay, since deleting data is a Volume decision.
    Keep,
}

impl Disposal {
    fn when_omitted() -> Self {
        Self::Remove
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_values_from_a_newer_ployz_read_in_a_preview_and_an_outcome() {
        use crate::scrub::excerpt::{LogText, Withheld};

        let warning: DeployWarning = serde_json::from_value(serde_json::json!({
            "type": "observation_failed", "kind": "future_kind", "machine_id": "a".repeat(32),
            "message": "x", "gap": { "machine_name": "edge", "reason": "future_reason" },
        }))
        .unwrap();
        let DeployWarning::ObservationFailed { kind, gap, .. } = warning else {
            panic!("{warning:?}");
        };
        assert_eq!(kind, ObservationKind::Unrecognized);
        assert_eq!(gap.unwrap().reason, ObservationGapReason::Unrecognized);
        let outcome: ServiceOutcome =
            serde_json::from_value(serde_json::json!({ "service": "web", "result": "future" }))
                .unwrap();
        assert_eq!(outcome.result, ServiceResult::Unrecognized);
        let logs: [LogText; 2] = serde_json::from_value(serde_json::json!([
            { "status": "future_status" },
            { "status": "withheld", "why": "future_why" },
        ]))
        .unwrap();
        assert_eq!(
            logs,
            [
                LogText::Unrecognized,
                LogText::Withheld {
                    why: Withheld::Unrecognized
                }
            ]
        );
    }

    #[test]
    fn a_runtime_failure_kind_from_a_newer_ployz_reads() {
        let summary: crate::config::RuntimeOutcomeSummary =
            serde_json::from_value(serde_json::json!({
                "type": "failed", "completed": 1, "unexecuted": 0, "reason": "future_reason",
            }))
            .unwrap();
        assert!(matches!(
            summary,
            crate::config::RuntimeOutcomeSummary::Failed {
                reason: crate::config::RuntimeFailureKind::Unrecognized,
                ..
            }
        ));
    }

    #[test]
    fn plan_options_a_runner_did_not_set_read_as_before() {
        let before = serde_json::json!({
            "force_recreate": false,
            "skip_health_monitor": false,
            "placement_seed": 0,
            "selected": []
        });
        let options: PlanOptions = serde_json::from_value(before.clone()).unwrap();
        assert_eq!(options.operator, Operator::Cloud);
        assert!(!options.block_unmountable);
        assert_eq!(serde_json::to_value(&options).unwrap(), before);
        let runner = PlanOptions {
            operator: Operator::Cli,
            block_unmountable: true,
            ..options
        };
        let written = serde_json::to_value(&runner).unwrap();
        assert_eq!(written.get("operator"), Some(&serde_json::json!("cli")));
        assert_eq!(
            written.get("block_unmountable"),
            Some(&serde_json::json!(true))
        );
    }

    #[test]
    fn a_runner_is_the_options_it_sets_and_serializes_the_same_fields() {
        let ended = BTreeSet::from([crate::DeploymentLogId::parse("run-1").unwrap()]);
        let interactive = PlanOptions::default();
        assert_eq!(
            interactive.mode(),
            PlanMode::Interactive {
                operator: Operator::Cloud
            }
        );
        assert!(!interactive.mode().blocks_unmountable());
        assert_eq!(interactive.mode().operator(), Operator::Cloud);
        let told_cli = PlanOptions {
            operator: Operator::Cli,
            ..PlanOptions::default()
        };
        assert_eq!(
            told_cli.mode().operator(),
            Operator::Cli,
            "an Intent that names its operator keeps it without block_unmountable"
        );

        let runner = interactive.as_runner(RunnerOptions {
            admitted_prune: AdmittedPrune::default(),
            operator: Operator::Cli,
            ended_runs: ended.clone(),
            recreate: BTreeSet::new(),
            signed: BTreeSet::new(),
        });
        assert_eq!(
            runner.mode(),
            PlanMode::Runner {
                operator: Operator::Cli,
                ended_runs: &ended,
            }
        );
        assert!(runner.mode().blocks_unmountable());
        assert_eq!(runner.mode().operator(), Operator::Cli);
        assert_eq!(
            serde_json::to_value(&runner).unwrap(),
            serde_json::json!({
                "force_recreate": false,
                "skip_health_monitor": false,
                "placement_seed": 0,
                "selected": [],
                "operator": "cli",
                "block_unmountable": true,
            }),
            "ended_runs is never serialized"
        );
    }

    #[test]
    fn a_runner_reads_back_as_the_options_it_was_given() {
        let ended: BTreeSet<_> = ["run-1", "run-2"]
            .into_iter()
            .map(|run| crate::DeploymentLogId::parse(run).unwrap())
            .collect();
        let given = RunnerOptions {
            admitted_prune: AdmittedPrune::default(),
            operator: Operator::Cli,
            ended_runs: ended,
            recreate: BTreeSet::from([ServiceName::parse("web").unwrap()]),
            signed: BTreeSet::new(),
        };
        assert_eq!(PlanOptions::default().runner(), None);
        assert_eq!(
            PlanOptions::default().as_runner(given.clone()).runner(),
            Some(given)
        );
    }

    #[test]
    fn a_runner_keeps_the_options_the_store_lowered() {
        let lowered = PlanOptions {
            force_recreate: true,
            placement_seed: 7,
            prune: PruneScope::Removals,
            ..PlanOptions::default()
        };
        let runner = lowered.clone().as_runner(RunnerOptions {
            admitted_prune: AdmittedPrune::default(),
            operator: Operator::Cloud,
            ended_runs: BTreeSet::new(),
            recreate: BTreeSet::new(),
            signed: BTreeSet::new(),
        });
        assert_eq!(
            runner,
            PlanOptions {
                block_unmountable: true,
                ..lowered
            }
        );
    }

    #[test]
    fn unknown_storage_warning_without_a_name_reads_as_before() {
        let machine_id = MachineId::random();
        let before = serde_json::json!({
            "type": "storage_observation_unknown",
            "machine_id": machine_id,
        });
        let warning: DeployWarning = serde_json::from_value(before.clone()).unwrap();
        assert_eq!(
            warning,
            DeployWarning::StorageObservationUnknown {
                machine_id,
                machine_name: None,
                pool_missing: false,
            }
        );
        assert_eq!(serde_json::to_value(&warning).unwrap(), before);
        assert!(warning.to_string().contains(&machine_id.to_string()));
    }

    #[test]
    fn a_warning_kind_from_a_newer_ployz_reads_beside_known_ones() {
        let warnings: Vec<DeployWarning> = serde_json::from_value(serde_json::json!([
            { "type": "unbudgeted_disk_usage" },
            { "type": "future_kind", "foo": 1 },
        ]))
        .unwrap();
        let [known, unknown] = warnings.as_slice() else {
            panic!("expected both warnings: {warnings:?}");
        };
        assert_eq!(known, &DeployWarning::RetiredDiskDisclaimer);
        assert_eq!(unknown, &DeployWarning::Unrecognized);
        assert_eq!(
            unknown.to_string(),
            "This deploy has a warning this version of Ployz can't show. Upgrade Ployz to see it."
        );
    }

    #[test]
    fn uncounted_observation_failure_names_its_server_and_reads_old_previews() {
        let machine_id = MachineId::random();
        let before = serde_json::json!({
            "type": "observation_failed",
            "kind": "volume",
            "machine_id": machine_id,
            "message": "target Machine RPC timed out",
        });
        let mut warning: DeployWarning = serde_json::from_value(before.clone()).unwrap();
        assert_eq!(serde_json::to_value(&warning).unwrap(), before);
        assert_eq!(
            warning.to_string(),
            format!("volume observation failed on {machine_id}: target Machine RPC timed out")
        );
        let DeployWarning::ObservationFailed { machine_name, .. } = &mut warning else {
            panic!("expected an observation failure");
        };
        *machine_name = Some(MachineName::parse("machine-3").unwrap());
        assert_eq!(
            warning.to_string(),
            "volume observation failed on Server machine-3: target Machine RPC timed out"
        );
    }

    #[test]
    fn compensation_lines_say_what_became_of_each_container_in_order() {
        let restored = ReplacementCompensation::<String>::OldStopped {
            stop_new_container: Some(StopAttempt::Stopped),
            restore_old_container: RestoreAttempt::Restored,
        };
        assert_eq!(
            restored.lines(),
            [
                "Stopped the new Container.",
                "Restored the old Container; it serves again."
            ]
        );
        let held = ReplacementCompensation::<String>::OldStopped {
            stop_new_container: None,
            restore_old_container: RestoreAttempt::LeftHeld,
        };
        assert_eq!(
            held.lines(),
            ["The old Container is left Held by another Deploy."]
        );
    }
}
