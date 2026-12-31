//! Deploy a [`Patch`] from this client: land it on what the Servers run, pin its tags, sign
//! each changed Service's version with this client's key, and roll it out under a Deploy
//! lease on every Server it touches. Running it again after it stopped partway finishes the
//! same rollout: [`overlay`] reads what the first run already did as done.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use ployz_core::authority::deploy::content_addressed;
use ployz_core::authority::fill_mount::{FillMount, FillMountTerms};
use ployz_core::authority::shown::Shown;
use ployz_core::authority::{
    CanonicalError, CopyStep, CopyTerms, PayloadDigest, RuleDraftError, RuleInstall,
    ServiceVersion, Signed, Signer, SignerKey, Timestamp,
};
use ployz_core::patch::{Base, Conflict, LastRan, Overlay, Patch, Target, overlay};
use ployz_core::{
    AcquireDeployLeaseRequest, ContainerObservation, CopyRotation, DeployEvent, DeployIntent,
    DeployLeaseAcquired, DeployLeaseId, DeployLeaseReleased, DeployLeaseRenewed, DeployOperation,
    DeployOutcome, DeploymentLogId, DockerVolumeName, EnvironmentValues, ExecutionError, Gen,
    LiveServices, MachineId, MachineObservation, Namespace, Operator, PlanOptions,
    ResolvedServiceSpec, RpcError, RpcErrorCode, SealingPublicKey, SeedCopyRequest,
    SeedVolumeRequest, ServiceContainer, ServiceId, ServiceMode, ServiceName, VolumeBirth,
    VolumeCopyView, VolumeOrigin,
};
use serde::Serialize;
use thiserror::Error;
use tokio_util::sync::CancellationToken;

use crate::connect::Client;
use crate::deploy::lease::{Held, LeaseAsk, LeaseCalls, LeaseError, Leases};
use crate::deploy::pipeline::{CensusTail, Rows, read_rows};
use crate::deploy::{Approvals, Approved, DeployError, DeployPlan, RuleProofs, cleanup::fresh_run};
use crate::drive::rules::{HeldRules, RuleHandedOut, RuleMissed};
use crate::image::{PinError, pin_image};
use crate::lost::Copies;
use crate::push_rules::{self, Before, Landing, PushTerms, SignedRule};

/// How long a Server keeps this run's lease without a renewal: past a re-plan's read of
/// every Server and its registry lookups, which renew nothing.
const LEASE_TTL: Duration = Duration::from_secs(60);
/// How long the run waits for another run's lease on a Server.
const LEASE_PATIENCE: Duration = Duration::from_secs(90);
/// How many times the run plans again under bigger leases when what it touches grows
/// while it takes them. Every lease it takes is followed by a plan.
const REPLANS: usize = 2;

#[derive(Debug, Error)]
pub enum PatchDeployError {
    #[error("The Patch conflicts with what the Servers run.")]
    Conflicts(Vec<Conflict>),
    #[error("Couldn't read what the Servers run.")]
    Read(#[source] RpcError),
    #[error("The Server this client entered by holds no Sealing Key, which a version signs for.")]
    NoCluster,
    /// A built image named by anything but its digest binds the signature to no content.
    #[error(
        "{service} names its built image {image} without a digest, so signing it would approve whatever later lands under that name. Build {service} again and deploy the image it names by digest."
    )]
    UnboundBuild { service: ServiceName, image: Shown },
    #[error(transparent)]
    Pin(#[from] PinError),
    #[error("A Service's spec has no form to sign.")]
    Sign(#[source] CanonicalError),
    /// A Patch's Deploy never makes a Managed Volume's first copy, which needs a lease on
    /// every Server that could hold it.
    #[error("This Patch would make new Managed Volumes; add each one to a Server first.")]
    Births { volumes: Vec<DockerVolumeName> },
    #[error("Volume {volume} already has a copy on another Server.")]
    CopyElsewhere {
        volume: DockerVolumeName,
        machines: Vec<MachineId>,
    },
    /// A Server that could hold a first copy wasn't leased or didn't list its copies, so a
    /// copy there can't be ruled out.
    #[error("Not every Server answered, so no Volume's first copy can be made.")]
    FirstCopyUnread { machines: Vec<MachineId> },
    #[error(transparent)]
    Plan(#[from] DeployError),
    #[error(transparent)]
    Lease(#[from] LeaseError),
    #[error("The Servers this Deploy touches kept changing while it took their leases.")]
    Unsettled,
    /// The rule's next deploy would mount the volume its own spec names again.
    #[error(
        "{service} deploys automatically, and its next automatic deploy would put the old volume back. Turn automatic deploys off for {service} first. Nothing was signed or changed."
    )]
    AutoDeploys { service: ServiceName },
    /// The copy on the old Volume's Server would stop only after the new one started.
    #[error(
        "{service} runs on another Server than its new volume. Make the volume on the Server {service} runs on. Nothing was changed."
    )]
    VolumeElsewhere { service: ServiceName },
    #[error("Volume {volume} couldn't be filled. Nothing was switched.")]
    Fill {
        volume: String,
        #[source]
        source: Box<RpcError>,
    },
    #[error("{service} changed since this was signed, so it still runs as it did. Sign it again.")]
    Changed { service: ServiceName },
    #[error(transparent)]
    Rule(#[from] RuleDraftError),
    #[error(
        "What this deploy signs for deploy on push changed since it was shown. Nothing was signed or deployed."
    )]
    RulesChanged,
    /// The next push would deploy the settings of the rule the Servers still hold.
    #[error(
        "No Server saved what a push deploys, so nothing was deployed{}",
        why(missed)
    )]
    RuleUnheld { missed: Vec<RuleMissed> },
}

fn why(missed: &[RuleMissed]) -> String {
    (missed.first()).map_or_else(|| ".".to_owned(), |missed| format!(": {}", missed.message))
}

impl crate::coded::Coded for PatchDeployError {
    fn code(&self) -> ployz_core::RpcErrorCode {
        use ployz_core::RpcErrorCode as Code;
        match self {
            Self::Conflicts(_) => Code::Conflict,
            Self::Read(error) => error.code.clone(),
            Self::NoCluster
            | Self::Births { .. }
            | Self::CopyElsewhere { .. }
            | Self::AutoDeploys { .. }
            | Self::VolumeElsewhere { .. }
            | Self::Changed { .. }
            | Self::RulesChanged
            | Self::Rule(_) => Code::Conflict,
            Self::Fill { source, .. } => source.code.clone(),
            Self::UnboundBuild { .. } => Code::InvalidArgument,
            Self::Pin(_)
            | Self::Lease(_)
            | Self::Unsettled
            | Self::FirstCopyUnread { .. }
            | Self::RuleUnheld { .. } => Code::Unavailable,
            Self::Sign(_) => Code::Internal,
            Self::Plan(DeployError::Plan(error)) => error.code(),
            Self::Plan(DeployError::Connect(_) | DeployError::Namespace(_)) => Code::Unavailable,
        }
    }

    fn evidence(&self) -> Option<serde_json::Value> {
        match self {
            Self::Conflicts(conflicts) => Some(serde_json::json!({ "conflicts": conflicts })),
            Self::Births { volumes } => Some(serde_json::json!({ "volumes": volumes })),
            Self::CopyElsewhere { volume, machines } => {
                Some(serde_json::json!({ "volume": volume, "machines": machines }))
            }
            Self::FirstCopyUnread { machines } => Some(serde_json::json!({ "machines": machines })),
            Self::UnboundBuild { service, image } => {
                Some(serde_json::json!({ "service": service, "image": image.to_string() }))
            }
            Self::AutoDeploys { service }
            | Self::VolumeElsewhere { service }
            | Self::Changed { service } => Some(serde_json::json!({ "service": service })),
            Self::Fill { volume, .. } => Some(serde_json::json!({ "volume": volume })),
            Self::RuleUnheld { missed } => Some(serde_json::json!({ "missed": missed })),
            Self::Read(_)
            | Self::NoCluster
            | Self::RulesChanged
            | Self::Pin(_)
            | Self::Sign(_)
            | Self::Plan(_)
            | Self::Lease(_)
            | Self::Unsettled
            | Self::Rule(_) => None,
        }
    }
}

/// The Services a Deploy touches beside its Patch, which changes none of the first two.
#[derive(Clone, Debug, Default)]
pub struct Beside {
    /// Those to remove the replaced copies of.
    pub tidied: BTreeSet<ServiceId>,
    /// Those to place again as they run, as [`misplaced`] finds them.
    pub placed: BTreeSet<ServiceId>,
    /// Those to start again, each as it last ran. A person agreed to each one.
    pub returning: Vec<ResolvedServiceSpec>,
    /// What it signs for deploy on push.
    pub push: PushTerms,
}

/// Whether a plan places a Service with a copy that isn't well, which restarts its copies.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Unwell {
    LeftOut,
    /// Only to ask the planner, never to deploy.
    Asked,
}

/// What a Patch's Deploy did.
#[derive(Debug)]
pub struct Deployed {
    pub overlay: Overlay,
    pub outcome: DeployOutcome<ExecutionError>,
    /// Whether this run held each Server's lease from its grant to its release. A Server
    /// held [`Held::Partial`] may have taken another run's steps meanwhile.
    pub held: BTreeMap<MachineId, Held>,
    /// Servers the plan touched that didn't answer the lease request.
    pub unreached: BTreeSet<MachineId>,
    /// The Servers the run couldn't read when it planned, so it changed nothing on them.
    pub unread: Unread,
    /// The automatic deploy rules it signed: each covers a Service it changed or removed.
    pub rules: Vec<SignedRule>,
}

/// The Servers a read of what the Cluster runs is missing.
#[derive(Clone, Debug, Default)]
pub struct Unread {
    pub failures: Vec<ployz_core::MachineFailure<RpcError>>,
    /// The Servers that weren't asked, as one that is down isn't.
    pub omitted: Vec<MachineId>,
    /// The Services the read shows some copies of, but fewer than they ask for: the rest may
    /// run on a Server it is missing.
    pub short: BTreeSet<(Namespace, ServiceId, ServiceName)>,
}

impl Unread {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.failures.is_empty() && self.omitted.is_empty()
    }

    /// The part of this that may still run a copy of a Service `touches` accepts, by the
    /// record each Server last shared with the entry. Every Server counts while no record
    /// can be read, and when such a Service is short: a Server that went away soon after it
    /// got a copy may not have shared it.
    pub async fn running(
        mut self,
        client: &Client,
        namespace: &Namespace,
        touches: impl Fn(&ServiceId, &ServiceName) -> bool,
    ) -> Self {
        if self.is_empty() {
            return self;
        }
        if let Rows::Read(view) = read_rows(client).await {
            let clear = clear(&view, &self.short, namespace, touches);
            self.failures
                .retain(|failure| !clear.contains(&failure.machine_id));
            self.omitted.retain(|machine| !clear.contains(machine));
        }
        self
    }

    /// The ID each of `names` ran under on these Servers when they last shared a record, so
    /// one that starts again elsewhere stays the same Service once its Server is back.
    pub(crate) async fn returning(
        &self,
        client: &Client,
        namespace: &Namespace,
        names: &BTreeSet<ServiceName>,
    ) -> BTreeMap<ServiceName, ServiceId> {
        if self.is_empty() {
            return BTreeMap::new();
        }
        let Rows::Read(view) = read_rows(client).await else {
            return BTreeMap::new();
        };
        ran_under(&view, &self.servers(), namespace, names)
    }

    fn servers(&self) -> BTreeSet<MachineId> {
        (self.failures.iter())
            .map(|failure| failure.machine_id)
            .chain(self.omitted.iter().copied())
            .collect()
    }
}

/// The ID of the newest copy `view` last saw on `machines`, a running one first, for each of
/// `names`.
fn ran_under(
    view: &ployz_core::RuntimeView,
    machines: &BTreeSet<MachineId>,
    namespace: &Namespace,
    names: &BTreeSet<ServiceName>,
) -> BTreeMap<ServiceName, ServiceId> {
    let mut copies: Vec<_> = (view.containers())
        .filter(|copy| copy.namespace == *namespace && machines.contains(&copy.machine_id))
        .filter(|copy| names.contains(&copy.resolved_spec.name))
        .collect();
    copies.sort_by_key(|copy| {
        (
            crate::deploy::is_active_runtime(&copy.runtime),
            copy.created_at_unix_nanos,
        )
    });
    (copies.into_iter())
        .map(|copy| {
            (
                copy.resolved_spec.name.clone(),
                copy.resolved_spec.service_id,
            )
        })
        .collect()
}

/// The Servers `view` shows running no copy of a Service `touches` accepts. A Server it
/// can't vouch for isn't one.
fn clear(
    view: &ployz_core::RuntimeView,
    short: &BTreeSet<(Namespace, ServiceId, ServiceName)>,
    namespace: &Namespace,
    touches: impl Fn(&ServiceId, &ServiceName) -> bool,
) -> BTreeSet<MachineId> {
    if (short.iter()).any(|(of, id, name)| of == namespace && touches(id, name)) {
        return BTreeSet::new();
    }
    let mut clear = view.vouched();
    for copy in view.containers() {
        if copy.namespace == *namespace
            && touches(&copy.resolved_spec.service_id, &copy.resolved_spec.name)
            && crate::deploy::is_active_runtime(&copy.runtime)
        {
            clear.remove(&copy.machine_id);
        }
    }
    clear
}

/// What the Servers show of one Service, those that didn't answer by what they last ran.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Sighting {
    /// A copy runs, or isn't known to have been stopped by a person.
    Present,
    /// No copy runs, and a person stopped the newest.
    Stopped,
    Nowhere,
    /// Nowhere, but nobody can tell what a Server that didn't answer ran.
    Unknown,
}

/// Where a switch onto a Volume has a Service, by the copies the Servers show of it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stand {
    /// A copy on the Volume takes its traffic.
    Switched,
    /// A copy on another Volume does.
    Back,
    /// None does, and a copy on the Volume runs.
    Unreached,
    /// None does, and only a copy on another Volume runs.
    Unsettled,
    /// No copy runs.
    Down,
}

/// What the Servers that answered run, by Namespace, and the Servers asked.
#[derive(Debug)]
pub struct Observed {
    pub machines: Vec<MachineObservation>,
    pub failures: Vec<ployz_core::MachineFailure<RpcError>>,
    /// The Servers that didn't answer.
    pub omitted: Vec<MachineId>,
    specs: BTreeMap<Namespace, Vec<ployz_core::ResolvedServiceSpec>>,
    /// Every copy, a stopped one too.
    copies: BTreeMap<Namespace, Vec<ContainerObservation>>,
    short: BTreeSet<(Namespace, ServiceId, ServiceName)>,
    /// The specs of copies that stopped while another copy of their Service runs.
    stopped: BTreeMap<Namespace, Vec<ployz_core::ResolvedServiceSpec>>,
    /// The specs of replaced copies that still run beside the newest version.
    beside: BTreeMap<Namespace, Vec<ployz_core::ResolvedServiceSpec>>,
    replaced: BTreeMap<Namespace, BTreeSet<ServiceId>>,
    /// The entry's rows, read only when a Server didn't answer.
    rows: Option<ployz_core::RuntimeView>,
    /// The copies kept of each Server's specs, read only when `rows` can't tell what a Server
    /// that didn't answer ran.
    kept: Option<Copies>,
}

impl Observed {
    pub(crate) fn of(
        machines: Vec<MachineObservation>,
        live: LiveServices<RpcError>,
        rows: Option<ployz_core::RuntimeView>,
    ) -> Self {
        let mut specs = BTreeMap::<Namespace, Vec<_>>::new();
        let mut stopped = BTreeMap::<Namespace, Vec<_>>::new();
        let mut seen = BTreeMap::<Namespace, Vec<_>>::new();
        let mut beside = BTreeMap::<Namespace, Vec<_>>::new();
        let mut replaced = BTreeMap::<Namespace, BTreeSet<_>>::new();
        for service in live.services() {
            let namespace = &service.identity.namespace;
            let mut copies: Vec<_> = (service.containers.iter())
                .map(ServiceContainer::as_observation)
                .collect();
            copies.sort_by_key(|copy| copy.newest_first());
            (seen.entry(namespace.clone()).or_default())
                .extend(copies.iter().map(|copy| (*copy).clone()));
            if runs_a_replaced_copy(&copies) {
                (replaced.entry(namespace.clone()).or_default()).insert(service.service_id);
            }
            let now: Vec<_> = current(copies.clone())
                .map(|copy| copy.resolved_spec.clone())
                .collect();
            for copy in copies {
                if now.contains(&copy.resolved_spec) {
                    continue;
                }
                let into = match crate::deploy::is_active_runtime(&copy.runtime) {
                    true => &mut beside,
                    false => &mut stopped,
                };
                (into.entry(namespace.clone()).or_default()).push(copy.resolved_spec.clone());
            }
            specs.entry(namespace.clone()).or_default().extend(now);
        }
        Self {
            machines,
            short: short(&live),
            copies: seen,
            failures: live.containers.failures,
            omitted: live.containers.omissions,
            specs,
            stopped,
            beside,
            replaced,
            rows,
            kept: None,
        }
    }

    /// The Servers that didn't answer.
    pub(crate) fn silent(&self) -> BTreeSet<MachineId> {
        (self.failures.iter().map(|failure| failure.machine_id))
            .chain(self.omitted.iter().copied())
            .collect()
    }

    /// Those of them whose last Services the entry's rows don't tell, as after it restarted.
    fn unvouched(&self) -> BTreeSet<MachineId> {
        let mut silent = self.silent();
        if let Some(rows) = &self.rows {
            let vouched = rows.vouched();
            silent.retain(|machine| !vouched.contains(machine));
        }
        silent
    }

    /// What the Servers that didn't answer last ran, or `None` when no Server that did can
    /// tell.
    fn last_ran(&self, namespace: &Namespace) -> Option<LastRan> {
        let unvouched = self.unvouched();
        let kept = match unvouched.is_empty() {
            true => Vec::new(),
            false => self.kept.as_ref()?.of(&unvouched)?,
        };
        let vouched = &self.silent() - &unvouched;
        let seen = match &self.rows {
            Some(rows) => LastRan::read(rows, &vouched, namespace)?,
            None => LastRan::default(),
        };
        Some(seen.and_kept(namespace, kept))
    }

    /// Whether a Server that answered has a copy of Service `id`, a stopped one too, or runs
    /// another as `name`.
    pub(crate) fn holds(&self, namespace: &Namespace, id: ServiceId, name: &ServiceName) -> bool {
        (self.copies.get(namespace).into_iter().flatten())
            .map(|copy| &copy.resolved_spec)
            .any(|spec| spec.service_id == id || spec.name == *name)
    }

    /// Every copy of `name` in `namespace`, the newest first, with those a Server that didn't
    /// answer was last seen to have.
    fn copies_of(&self, namespace: &Namespace, name: &ServiceName) -> Vec<&ContainerObservation> {
        let silent = self.silent();
        let last_seen = (self.rows.iter())
            .flat_map(|rows| rows.containers())
            .filter(|copy| silent.contains(&copy.machine_id) && copy.namespace == *namespace)
            .filter(|copy| copy.kind == ployz_core::ContainerKind::ServiceContainer);
        let mut copies: Vec<_> = (self.copies.get(namespace).into_iter().flatten())
            .chain(last_seen)
            .filter(|copy| copy.resolved_spec.name == *name)
            .collect();
        copies.sort_by_key(|copy| copy.newest_first());
        copies
    }

    /// The image the newest copy of `name` in `namespace` was made from.
    pub(crate) fn newest_image(&self, namespace: &Namespace, name: &ServiceName) -> Option<&str> {
        let copies = self.copies_of(namespace, name);
        (copies.first()).map(|copy| copy.resolved_spec.container.image.as_str())
    }

    /// What the Servers show of `name` in `namespace`.
    pub(crate) fn sighting(&self, namespace: &Namespace, name: &ServiceName) -> Sighting {
        let copies = self.copies_of(namespace, name);
        let Some(newest) = copies.first() else {
            return match self.last_ran(namespace) {
                None => Sighting::Unknown,
                Some(last) if last.ran_service(name) => Sighting::Present,
                Some(_) => Sighting::Nowhere,
            };
        };
        let by_a_person = newest.stopped && newest.handed_off.is_none();
        match by_a_person && running(&copies).is_empty() {
            true => Sighting::Stopped,
            false => Sighting::Present,
        }
    }

    /// The Services of `namespace` that still run a replaced copy beside the newest version.
    #[must_use]
    pub fn replaced(&self, namespace: &Namespace) -> BTreeSet<ServiceId> {
        self.replaced.get(namespace).cloned().unwrap_or_default()
    }

    /// The Servers with a copy of `service`, a stopped one too.
    #[must_use]
    pub fn runs_on(&self, namespace: &Namespace, service: ServiceId) -> BTreeSet<MachineId> {
        (self.copies.get(namespace).into_iter().flatten())
            .filter(|copy| copy.resolved_spec.service_id == service)
            .map(|copy| copy.machine_id)
            .collect()
    }

    /// What the copy of `service` runs that a Deploy cut short stopped before its new copy was
    /// in service: the next Deploy brings it back before anything else.
    #[must_use]
    pub fn handed_off(
        &self,
        namespace: &Namespace,
        service: ServiceId,
    ) -> Option<&ResolvedServiceSpec> {
        let copies = self.copies.get(namespace)?;
        let not_switched = crate::deploy::cleanup::Handoffs::not_switched(copies);
        (copies.iter())
            .find(|copy| copy.resolved_spec.service_id == service && not_switched.holds(copy))
            .map(|copy| &copy.resolved_spec)
    }

    /// Where a switch of `service` onto the Volume born as `onto` is.
    #[must_use]
    pub fn stand(&self, namespace: &Namespace, service: ServiceId, onto: &VolumeBirth) -> Stand {
        let copies = || {
            (self.copies.get(namespace).into_iter().flatten())
                .filter(|copy| copy.resolved_spec.service_id == service)
        };
        let on_it = |copy: &ContainerObservation| {
            (copy.resolved_spec.volume_graph())
                .mounted_provisioned_volumes()
                .any(|volume| volume.source.birth() == Some(onto))
        };
        let any = |up: fn(&ContainerObservation) -> bool, there| {
            copies().any(|copy| up(copy) && on_it(copy) == there)
        };
        let runs = |copy: &ContainerObservation| crate::deploy::is_active_runtime(&copy.runtime);
        match () {
            () if any(ContainerObservation::serves, true) => Stand::Switched,
            () if any(ContainerObservation::serves, false) => Stand::Back,
            () if any(runs, true) => Stand::Unreached,
            () if any(runs, false) => Stand::Unsettled,
            () => Stand::Down,
        }
    }

    /// Whether `machine` answered, so what this shows of it is what it runs.
    #[must_use]
    pub fn answered(&self, machine: MachineId) -> bool {
        !self.silent().contains(&machine)
            && self
                .machines
                .iter()
                .any(|listed| listed.machine.id == machine)
    }

    /// Whether a copy of `service` takes its traffic.
    #[must_use]
    pub fn serves(&self, namespace: &Namespace, service: ServiceId) -> bool {
        (self.copies.get(namespace).into_iter().flatten())
            .any(|copy| copy.resolved_spec.service_id == service && copy.serves())
    }

    /// Whether a copy of `service` waits for a Deploy: none ever put it in service, so a
    /// person's start of it wouldn't either.
    #[must_use]
    pub fn waits_for_deploy(&self, namespace: &Namespace, service: ServiceId) -> bool {
        (self.copies.get(namespace).into_iter().flatten()).any(|copy| {
            copy.resolved_spec.service_id == service && crate::deploy::cleanup::never_in(copy)
        })
    }

    /// What runs in `namespace`: nothing when no Server that answered runs it.
    #[must_use]
    pub fn base(&self, namespace: &Namespace) -> Base {
        Base::of(
            self.specs.get(namespace).into_iter().flatten(),
            self.complete(),
        )
        .observing(self.copies.get(namespace).into_iter().flatten())
        .beside(self.stopped.get(namespace).into_iter().flatten())
        .running_beside(self.beside.get(namespace).into_iter().flatten())
        .last_ran(self.last_ran(namespace))
    }

    /// Every Namespace a Server that answered runs a Service in.
    pub fn namespaces(&self) -> impl Iterator<Item = &Namespace> {
        self.specs.keys()
    }

    /// Whether every Server answered.
    #[must_use]
    pub fn complete(&self) -> bool {
        self.failures.is_empty() && self.omitted.is_empty()
    }

    #[must_use]
    pub fn unread(&self) -> Unread {
        Unread {
            failures: self.failures.clone(),
            omitted: self.omitted.clone(),
            short: self.short.clone(),
        }
    }
}

/// What the Servers run, read with each copy's spec.
///
/// # Errors
/// Returns when the Servers can't be listed.
pub async fn read_live(client: &mut Client) -> Result<Observed, RpcError> {
    read_live_within(client, crate::connect::target_read_timeout()).await
}

/// [`read_live`], waiting `budget` on each Server.
///
/// # Errors
/// As [`read_live`].
pub async fn read_live_within(client: &mut Client, budget: Duration) -> Result<Observed, RpcError> {
    let machines = client.machines().await.map_err(crate::connect::rpc_error)?;
    read_live_on(client, machines, budget).await
}

/// [`read_live_within`], of the Servers already listed as `machines`.
pub(crate) async fn read_live_on(
    client: &Client,
    machines: Vec<MachineObservation>,
    budget: Duration,
) -> Result<Observed, RpcError> {
    let live = client
        .live_services_until(&machines, EnvironmentValues::Included, budget, |_| false)
        .await
        .map_err(crate::connect::rpc_error)?;
    let complete = live.containers.failures.is_empty() && live.containers.omissions.is_empty();
    let rows = match complete {
        true => None,
        false => match read_rows(client).await {
            Rows::Read(view) => Some(view),
            Rows::Unsupported | Rows::Unread(_) => None,
        },
    };
    let mut observed = Observed::of(machines, live, rows);
    if !observed.unvouched().is_empty() {
        observed.kept = Some(Copies::read(client, &observed).await);
    }
    Ok(observed)
}

/// The part of `staged` the Servers already run, whoever deployed it: what its staging can
/// drop. Read under a Deploy lease on every Server, since a rollout can still discard copies
/// that serve already. Nothing while another run deploys or a Server doesn't answer.
///
/// # Errors
/// Returns when the Servers can't be listed.
pub async fn already_runs(client: &mut Client, staged: &Patch) -> Result<Patch, RpcError> {
    let namespace = staged.namespace();
    let nothing = Patch::empty(namespace.clone());
    let machines = client.machines().await.map_err(crate::connect::rpc_error)?;
    let ask = LeaseAsk {
        environment: namespace.clone(),
        holder_run: fresh_run(),
        ttl: LEASE_TTL,
        patience: Duration::ZERO,
    };
    let every = (machines.iter())
        .map(|machine| machine.machine.id)
        .collect();
    let Ok(leases) = Leases::acquire(client, &ask, &every).await else {
        return Ok(nothing);
    };
    let live = read_live(client).await;
    let leased = leases.unreached().is_empty();
    let held = leases.release(client).await;
    if !leased || held.values().any(|held| *held == Held::Partial) {
        return Ok(nothing);
    }
    Ok(ployz_core::patch::already_runs(
        staged,
        &live?.base(namespace),
    ))
}

/// The Services of `live` with some copies running, but fewer than the newest one asks for.
pub(crate) fn short(
    live: &LiveServices<RpcError>,
) -> BTreeSet<(Namespace, ServiceId, ServiceName)> {
    (live.services().iter())
        .filter_map(|service| {
            let running: Vec<_> = (service.containers.iter())
                .map(ServiceContainer::as_observation)
                .filter(|copy| crate::deploy::is_active_runtime(&copy.runtime))
                .collect();
            let newest = &(running.iter().min_by_key(|copy| copy.newest_first())?).resolved_spec;
            let ServiceMode::Replicated { replicas } = newest.mode else {
                return None;
            };
            (running.len() < replicas.get() as usize).then(|| {
                let namespace = service.identity.namespace.clone();
                (namespace, service.service_id, newest.name.clone())
            })
        })
        .collect()
}

/// The copies whose specs say what their Service is now. A copy that stopped for good keeps
/// the spec it ran, so the running ones say it, unless none runs. Once the newest spec serves
/// whole, it alone does: a Deploy keeps an older copy beside it while a Server that is off
/// may still route there, and a Server that was off comes back with its old copies.
fn current(copies: Vec<&ContainerObservation>) -> impl Iterator<Item = &ContainerObservation> {
    let running = running(&copies);
    let newest = whole(&running);
    let copies = if running.is_empty() { copies } else { running };
    (copies.into_iter()).filter(move |copy| newest.is_none_or(|spec| copy.resolved_spec == *spec))
}

fn running<'a>(copies: &[&'a ContainerObservation]) -> Vec<&'a ContainerObservation> {
    (copies.iter().copied())
        .filter(|copy| crate::deploy::is_active_runtime(&copy.runtime))
        .collect()
}

/// Whether a copy a Deploy left running, of another version or out of rotation, is still
/// there beside a newest version that serves whole.
fn runs_a_replaced_copy(copies: &[&ContainerObservation]) -> bool {
    let running = running(copies);
    whole(&running).is_some_and(|newest| {
        (running.iter())
            .any(|copy| copy.resolved_spec != *newest || copy.rotation == Some(CopyRotation::Out))
    })
}

/// The spec of the newest copies of a Service, when as many as it asks for are routed. A Global
/// one asks for one on each Server with a copy that isn't Out.
fn whole<'a>(running: &[&'a ContainerObservation]) -> Option<&'a ResolvedServiceSpec> {
    let made = |copy: &ContainerObservation| copy.r#gen.unwrap_or(Gen::FIRST);
    let latest = running.iter().map(|copy| made(copy)).max()?;
    let mut newest = (running.iter())
        .filter(|copy| made(copy) == latest)
        .map(|copy| &copy.resolved_spec);
    let spec = newest.next()?;
    if newest.any(|other| other != spec) {
        return None;
    }
    let routed: Vec<_> = (running.iter())
        .filter(|copy| copy.resolved_spec == *spec && copy.rotation == Some(CopyRotation::In))
        .map(|copy| copy.machine_id)
        .collect();
    let whole = match spec.mode {
        ServiceMode::Replicated { replicas } => routed.len() >= replicas.get() as usize,
        ServiceMode::Global => (running.iter())
            .filter(|copy| copy.rotation != Some(CopyRotation::Out))
            .all(|copy| routed.contains(&copy.machine_id)),
    };
    whole.then_some(spec)
}

/// The specs a Namespace's copies run, newest copy first and Sealed values as their
/// ciphertext: what a Patch lands on.
#[derive(Clone, Debug, Serialize)]
pub struct Installed {
    pub specs: Vec<ResolvedServiceSpec>,
    /// Whether every Server answered.
    pub complete: bool,
    /// What the ones that didn't last ran, or `None` when the entry can't tell.
    pub last_ran: Option<LastRan>,
}

/// What the Servers run in `namespace`, each copy's spec whole.
///
/// # Errors
/// Returns when the Servers can't be listed.
pub async fn installed(client: &mut Client, namespace: &Namespace) -> Result<Installed, RpcError> {
    let live = read_live(client).await?;
    Ok(Installed {
        specs: live.specs.get(namespace).cloned().unwrap_or_default(),
        complete: live.complete(),
        last_ran: live.last_ran(namespace),
    })
}

/// What a Patch's Deploy asks of the Cluster, one call per step.
pub(crate) trait Fleet: LeaseCalls {
    type Plan;
    async fn cluster(&mut self) -> Result<SealingPublicKey, PatchDeployError>;
    async fn read(&mut self, namespace: &Namespace) -> Result<Base, RpcError>;
    async fn pin(&self, image: &str) -> Result<String, PinError>;
    /// Every Server the last read listed: each could hold a Managed Volume's first copy.
    fn every(&self) -> BTreeSet<MachineId>;
    /// The Servers the last read is missing.
    fn unread(&self) -> Unread;
    /// The Volume copies `machine` holds, read under `lease`.
    async fn copies(
        &self,
        machine: MachineId,
        lease: ployz_core::DeployLease,
    ) -> Result<ployz_core::VolumeInventory, RpcError>;
    /// The Services of `namespace` a rule deploys by itself.
    async fn ruled(&mut self, namespace: &Namespace) -> Result<BTreeSet<ServiceName>, RpcError>;
    /// Every automatic deploy rule the Servers hold, ended ones too.
    async fn rules(&self) -> Result<HeldRules, RpcError>;
    /// Hand each of `rules` to every Server it names.
    async fn hold(&self, rules: Vec<RuleInstall>) -> Result<Vec<RuleHandedOut>, RpcError>;
    /// Ask `machine` to fill a new Volume: the same request again reads how far it is.
    async fn fill(
        &self,
        machine: MachineId,
        request: SeedCopyRequest,
    ) -> Result<VolumeCopyView, RpcError>;
    async fn plan(&mut self, intent: &DeployIntent) -> Result<Planned<Self::Plan>, DeployError>;
    async fn confirm(
        &self,
        plan: Self::Plan,
        approvals: Approvals,
        run: DeploymentLogId,
        cancellation: &CancellationToken,
        progress: Option<tokio::sync::mpsc::UnboundedSender<DeployEvent>>,
    ) -> DeployOutcome<ExecutionError>;
}

/// A plan, with the Servers its steps go to, the Managed Volumes it would start, and the
/// Services it starts on one Server and stops on another.
pub(crate) struct Planned<P> {
    pub plan: P,
    pub touched: BTreeSet<MachineId>,
    pub births: Vec<DockerVolumeName>,
    pub moves: BTreeSet<ServiceName>,
}

/// The Cluster as this client reaches it.
pub(crate) struct Live<'client> {
    client: &'client mut Client,
    machines: Vec<MachineObservation>,
    unread: Unread,
}

impl<'client> Live<'client> {
    fn new(client: &'client mut Client) -> Self {
        Self {
            client,
            machines: Vec::new(),
            unread: Unread::default(),
        }
    }

    /// The Cluster as `live` read it.
    pub(crate) fn reading(client: &'client mut Client, live: &Observed) -> Self {
        Self {
            client,
            machines: live.machines.clone(),
            unread: live.unread(),
        }
    }
}

/// The Sealing Key of the Cluster `client` reaches, which every signature names.
pub(crate) async fn cluster(client: &mut Client) -> Result<SealingPublicKey, PatchDeployError> {
    client
        .confirm_entry()
        .await
        .map_err(|error| PatchDeployError::Read(crate::connect::rpc_error(error)))?
        .and_then(ployz_core::Sealing::held_key)
        .ok_or(PatchDeployError::NoCluster)
}

impl LeaseCalls for Live<'_> {
    async fn acquire(
        &self,
        machine: MachineId,
        request: AcquireDeployLeaseRequest,
    ) -> Result<DeployLeaseAcquired, RpcError> {
        self.client.acquire(machine, request).await
    }

    async fn renew(
        &self,
        machine: MachineId,
        lease_id: DeployLeaseId,
    ) -> Result<DeployLeaseRenewed, RpcError> {
        self.client.renew(machine, lease_id).await
    }

    async fn release(
        &self,
        machine: MachineId,
        lease_id: DeployLeaseId,
    ) -> Result<DeployLeaseReleased, RpcError> {
        self.client.release(machine, lease_id).await
    }
}

impl Fleet for Live<'_> {
    type Plan = (DeployPlan, CensusTail);

    async fn cluster(&mut self) -> Result<SealingPublicKey, PatchDeployError> {
        cluster(self.client).await
    }

    async fn read(&mut self, namespace: &Namespace) -> Result<Base, RpcError> {
        let live = read_live(self.client).await?;
        let base = live.base(namespace);
        self.unread = live.unread();
        self.machines = live.machines;
        Ok(base)
    }

    async fn pin(&self, image: &str) -> Result<String, PinError> {
        Ok(pin_image(self.client, image).await?.as_str().to_owned())
    }

    fn every(&self) -> BTreeSet<MachineId> {
        (self.machines.iter())
            .map(|machine| machine.machine.id)
            .collect()
    }

    fn unread(&self) -> Unread {
        self.unread.clone()
    }

    async fn copies(
        &self,
        machine: MachineId,
        lease: ployz_core::DeployLease,
    ) -> Result<ployz_core::VolumeInventory, RpcError> {
        self.client
            .clone()
            .call::<ployz_core::op::ListVolumes>(
                ployz_core::ListVolumesRequest {
                    observed: None,
                    deploy_lease: Some(lease),
                },
                crate::cluster::Call::target_read(&ployz_core::MachineTarget::from(&machine)),
            )
            .await
            .map_err(crate::connect::rpc_error)
    }

    async fn ruled(&mut self, namespace: &Namespace) -> Result<BTreeSet<ServiceName>, RpcError> {
        crate::drive::rules::ruled(self.client, namespace).await
    }

    async fn rules(&self) -> Result<HeldRules, RpcError> {
        let silent = self.unread.servers();
        crate::drive::rules::held(&mut self.client.clone(), silent).await
    }

    async fn hold(&self, rules: Vec<RuleInstall>) -> Result<Vec<RuleHandedOut>, RpcError> {
        crate::drive::rules::hand_out(&mut self.client.clone(), rules).await
    }

    async fn fill(
        &self,
        machine: MachineId,
        request: SeedCopyRequest,
    ) -> Result<VolumeCopyView, RpcError> {
        (self.client.clone())
            .call::<ployz_core::op::SeedCopy>(
                request,
                crate::cluster::Call::keyed().to(&ployz_core::MachineTarget::from(&machine)),
            )
            .await
            .map_err(crate::connect::rpc_error)
    }

    async fn plan(&mut self, intent: &DeployIntent) -> Result<Planned<Self::Plan>, DeployError> {
        let machines = self.machines.clone();
        let (plan, census) =
            crate::deploy::pipeline::plan_namespace(self.client, intent, machines).await?;
        Ok(planned(plan, census))
    }

    async fn confirm(
        &self,
        (plan, census): Self::Plan,
        approvals: Approvals,
        run: DeploymentLogId,
        cancellation: &CancellationToken,
        progress: Option<tokio::sync::mpsc::UnboundedSender<DeployEvent>>,
    ) -> DeployOutcome<ExecutionError> {
        Approved::new(self.client.clone(), approvals)
            .confirm(&plan, Some(run), cancellation, progress, None, census)
            .await
    }
}

/// What a run must lease for `plan`: every Server it sends a change to, not only those its
/// operations run on.
fn planned(plan: DeployPlan, census: CensusTail) -> Planned<(DeployPlan, CensusTail)> {
    let births = (plan.preview().volumes_to_create.iter())
        .filter(|volume| volume.first_copy.is_some())
        .map(|volume| volume.name.clone())
        .collect();
    Planned {
        touched: plan.servers(),
        births,
        moves: moves(&plan.preview().operations),
        plan: (plan, census),
    }
}

fn moves(operations: &[ployz_core::OperationRow]) -> BTreeSet<ServiceName> {
    let on = |removed: bool| {
        (operations.iter())
            .filter(move |row| match removed {
                true => matches!(row.operation, DeployOperation::RemoveContainer { .. }),
                false => matches!(row.operation, DeployOperation::RunContainer { .. }),
            })
            .filter_map(|row| Some((row.service_name.as_ref()?, row.machine_id)))
    };
    on(false)
        .filter(|(service, started)| {
            on(true).any(|(other, removed)| other == *service && removed != *started)
        })
        .map(|(service, _)| service.clone())
        .collect()
}

/// Deploy `patch` and what is `beside` it, signing a version of each Service it changes or
/// places again with `signer`. `None` when its plan changes nothing on any
/// Server, as when an earlier run of it already finished.
///
/// # Errors
/// [`PatchDeployError::Conflicts`] before anything changes when the Patch no longer lands,
/// and the read, pin, plan and lease failures, each before any Server changed.
pub async fn deploy(
    client: &mut Client,
    patch: &Patch,
    signer: &Signer,
    cancellation: &CancellationToken,
    progress: Option<tokio::sync::mpsc::UnboundedSender<DeployEvent>>,
    first_copies: &FirstCopies,
    beside: &Beside,
) -> Result<Option<Deployed>, PatchDeployError> {
    let mut live = Live::new(client);
    run(
        &mut live,
        patch,
        Approval::Key(signer),
        cancellation,
        progress,
        first_copies,
        beside,
    )
    .await
}

/// What deploying `patch` and what is `beside` it would do, without taking a lease or changing
/// a Server: the overlay, and the plan's preview when it changes anything.
///
/// # Errors
/// As [`deploy`] before its first lease.
pub async fn preview(
    client: &mut Client,
    patch: &Patch,
    beside: &Beside,
) -> Result<(Overlay, Option<ployz_core::DeployPreview>), PatchDeployError> {
    previewed(client, patch, beside, Unwell::LeftOut).await
}

async fn previewed(
    client: &mut Client,
    patch: &Patch,
    beside: &Beside,
    unwell: Unwell,
) -> Result<(Overlay, Option<ployz_core::DeployPreview>), PatchDeployError> {
    let mut live = Live::new(client);
    let planned = plan(
        &mut live,
        patch,
        &FirstCopies::new(),
        (beside, unwell),
        placement_seed(),
    )
    .await?;
    Ok(match planned {
        Some((overlay, planned, _)) => (overlay, Some(planned.plan.0.preview().clone())),
        None => (Overlay::default(), None),
    })
}

/// The Services of `among` the planner would start, move or drop a copy of though nothing
/// changes them, as after a Server joined. One in `tidied` counts only when it would do more
/// than remove copies.
///
/// # Errors
/// As [`preview`], also when just one of them can't be placed.
pub async fn misplaced(
    client: &mut Client,
    namespace: &Namespace,
    among: BTreeSet<ServiceId>,
    tidied: &BTreeSet<ServiceId>,
) -> Result<BTreeSet<ServiceId>, PatchDeployError> {
    let beside = Beside {
        placed: among,
        ..Beside::default()
    };
    let (overlay, preview) = preview(client, &Patch::empty(namespace.clone()), &beside).await?;
    let ids: BTreeMap<_, _> = (overlay.targets.iter())
        .filter_map(|target| Some((&target.spec.name, target.service_id?)))
        .collect();
    Ok((preview.iter())
        .flat_map(|preview| &preview.operations)
        .filter_map(|row| Some((*ids.get(row.service_name.as_ref()?)?, &row.operation)))
        .filter(|(id, operation)| {
            !(tidied.contains(id) && matches!(operation, DeployOperation::RemoveContainer { .. }))
        })
        .map(|(id, _)| id)
        .collect())
}

/// The Servers the planner would start a copy of `service` on though none runs there now and
/// nothing changes it, when it isn't well and so is left as it runs.
///
/// # Errors
/// As [`preview`].
pub async fn held_back(
    client: &mut Client,
    namespace: &Namespace,
    service: ServiceId,
    runs_on: &BTreeSet<MachineId>,
) -> Result<BTreeSet<MachineId>, PatchDeployError> {
    let beside = Beside {
        placed: BTreeSet::from([service]),
        ..Beside::default()
    };
    let nothing = Patch::empty(namespace.clone());
    let (_, preview) = previewed(client, &nothing, &beside, Unwell::Asked).await?;
    Ok((preview.iter())
        .flat_map(|preview| &preview.operations)
        .filter(|row| matches!(row.operation, DeployOperation::RunContainer { .. }))
        .map(|row| row.machine_id)
        .filter(|machine| !runs_on.contains(machine))
        .collect())
}

/// The Managed Volumes a Deploy may make the first copy of, by name on the Server, each on
/// the Server its birth names. A Deploy without any refuses every first copy.
pub type FirstCopies = BTreeMap<DockerVolumeName, MachineId>;

/// What approves the versions a run starts.
#[derive(Clone, Copy)]
pub(crate) enum Approval<'a> {
    /// This client's key, which signs whatever the Patch lands as under the leases.
    Key(&'a Signer),
    /// Versions signed before the run, which start nothing else.
    Signed(&'a [Signed<ServiceVersion>]),
}

/// The terms of one signature that fills the new Volume `copy` names and lands `patch`, which
/// moves Services onto it, a returning one `beside` it too, with what the Deploy would do.
/// Changes nothing.
///
/// # Errors
/// As [`preview`], and [`PatchDeployError::AutoDeploys`] or
/// [`PatchDeployError::VolumeElsewhere`] for a Service that can't take the Volume.
pub async fn fill_terms(
    client: &mut Client,
    patch: &Patch,
    copy: CopyTerms,
    beside: &Beside,
) -> Result<(FillMountTerms, Option<ployz_core::DeployPreview>), PatchDeployError> {
    let mut live = Live::new(client);
    let coming = FirstCopies::from([(copy.into.clone(), copy.machine)]);
    let beside = (beside, Unwell::LeftOut);
    let planned = plan(&mut live, patch, &coming, beside, placement_seed()).await?;
    let (specs, preview) = match planned {
        Some((overlay, planned, _)) => (
            (overlay.targets.into_iter())
                .map(|target| target.spec)
                .collect(),
            Some(planned.plan.0.preview().clone()),
        ),
        None => (Vec::new(), None),
    };
    Ok((FillMountTerms { copy, specs }, preview))
}

/// Fill the new Volume `signed` names, then deploy `patch` with the versions signed beside
/// the copy. Each Service runs as it did until the Volume is whole and the Service is still
/// what the person signed a change of. Running it again finishes what an earlier run
/// began; `None` when that one finished.
///
/// # Errors
/// As [`deploy`], [`PatchDeployError::Fill`] when the Volume isn't filled, and
/// [`PatchDeployError::Changed`] when a Service no longer lands as signed. Each before any
/// Service changed.
pub async fn fill_and_deploy(
    client: &mut Client,
    (patch, beside): (&Patch, &Beside),
    signed: &FillMount,
    cancellation: &CancellationToken,
    progress: Option<tokio::sync::mpsc::UnboundedSender<DeployEvent>>,
) -> Result<Option<Deployed>, PatchDeployError> {
    let mut live = Live::new(client);
    fill_and_run(&mut live, (patch, beside), signed, cancellation, progress).await
}

pub(crate) async fn fill_and_run<F: Fleet>(
    fleet: &mut F,
    (patch, beside): (&Patch, &Beside),
    signed: &FillMount,
    cancellation: &CancellationToken,
    progress: Option<tokio::sync::mpsc::UnboundedSender<DeployEvent>>,
) -> Result<Option<Deployed>, PatchDeployError> {
    let copy = &signed.copy;
    let coming = FirstCopies::from([(copy.into.clone(), copy.machine)]);
    let before = plan(
        fleet,
        patch,
        &coming,
        (beside, Unwell::LeftOut),
        placement_seed(),
    )
    .await?;
    let Some((overlay, planned, _)) = before else {
        return Ok(None);
    };
    let changed = unsigned(&signed.versions, patch.namespace(), &overlay.targets);
    if let Some(service) = changed.map_err(PatchDeployError::Sign)? {
        return Err(PatchDeployError::Changed { service });
    }
    if planned.touched.is_empty() {
        return Ok(None);
    }
    fill(fleet, copy, &signed.step, cancellation).await?;
    run(
        fleet,
        patch,
        Approval::Signed(&signed.versions),
        cancellation,
        progress,
        &FirstCopies::new(),
        beside,
    )
    .await
}

/// How long a run waits between asks while a Server fills a Volume.
const FILL_POLL: Duration = Duration::from_secs(2);
/// How many asks in a row a Server may leave unanswered while it fills a Volume.
const FILL_SILENCE: usize = 15;

/// Send `step` until the Volume it makes holds the data it names, whole.
async fn fill<F: Fleet>(
    fleet: &F,
    copy: &CopyStep,
    step: &Signed<CopyStep>,
    cancellation: &CancellationToken,
) -> Result<(), PatchDeployError> {
    let failed = |source| PatchDeployError::Fill {
        volume: copy.birth.name.clone(),
        source: Box::new(source),
    };
    let origin = VolumeOrigin::of(&copy.birth).map_err(PatchDeployError::Sign)?;
    let request = SeedCopyRequest {
        seed: SeedVolumeRequest {
            name: copy.source.clone(),
            into: copy.into.clone(),
            guid: copy.point,
            deploy_lease: None,
        },
        step: step.clone(),
    };
    let mut silent = 0;
    loop {
        match fleet.fill(copy.machine, request.clone()).await {
            Ok(view) if view.landed(origin) => return Ok(()),
            Ok(_) => silent = 0,
            Err(error) if error.code == RpcErrorCode::Unavailable && silent < FILL_SILENCE => {
                silent += 1;
            }
            Err(error) => return Err(failed(error)),
        }
        tokio::select! {
            () = cancellation.cancelled() => {
                return Err(failed(RpcError::unavailable("Stopped while the volume was filling.")));
            }
            () = tokio::time::sleep(FILL_POLL) => {}
        }
    }
}

pub(crate) async fn run<F: Fleet>(
    fleet: &mut F,
    patch: &Patch,
    approval: Approval<'_>,
    cancellation: &CancellationToken,
    progress: Option<tokio::sync::mpsc::UnboundedSender<DeployEvent>>,
    first_copies: &FirstCopies,
    beside: &Beside,
) -> Result<Option<Deployed>, PatchDeployError> {
    let namespace = patch.namespace();
    let cluster = fleet.cluster().await?;
    let run = fresh_run();
    let ask = LeaseAsk {
        environment: namespace.clone(),
        holder_run: run.clone(),
        ttl: LEASE_TTL,
        patience: LEASE_PATIENCE,
    };
    let mut leases: Option<Leases> = None;
    let mut leased = BTreeSet::new();
    let mut replans = 0;
    let run_seed = placement_seed();
    let (overlay, planned, before) = loop {
        let (overlay, mut planned, before) = match plan(
            fleet,
            patch,
            first_copies,
            (beside, Unwell::LeftOut),
            run_seed,
        )
        .await
        {
            Ok(Some(planned)) => planned,
            Ok(None) => {
                release(fleet, leases).await;
                return Ok(None);
            }
            Err(error) => {
                release(fleet, leases).await;
                return Err(error);
            }
        };
        // A first copy starts only under a lease on every Server that could hold one.
        if !first_copies.is_empty() {
            planned.touched.extend(fleet.every());
        }
        if planned.touched.is_subset(&leased) {
            break (overlay, planned, before);
        }
        release(fleet, leases.take()).await;
        if replans == REPLANS {
            return Err(PatchDeployError::Unsettled);
        }
        replans += 1;
        leased.extend(planned.touched);
        leases = Some(Leases::acquire(fleet, &ask, &leased).await?);
    };
    let mut leases = leases.unwrap_or_else(|| Leases::none(namespace.clone()));
    if planned.touched.is_empty() {
        leases.release(fleet).await;
        return Ok(None);
    }
    if !first_copies.is_empty()
        && let Err(error) = no_copies(fleet, &leases, &fleet.every(), first_copies).await
    {
        leases.release(fleet).await;
        return Err(error);
    }
    leases.renew(fleet).await;
    let fleet: &F = fleet;
    let landing = Landing {
        namespace,
        before,
        overlay: &overlay,
        terms: &beside.push,
    };
    let approving = approved(fleet, cluster, approval, landing);
    let (versions, rules) = match renewing(fleet, &mut leases, approving).await {
        Ok(approved) => approved,
        Err(error) => {
            leases.release(fleet).await;
            return Err(error);
        }
    };
    let held: BTreeMap<MachineId, _> = (leased.iter())
        .filter_map(|machine| Some((*machine, leases.lease(machine)?)))
        .collect();
    let approvals = Approvals::signed(versions, RuleProofs::default()).leased(held);
    let confirm = fleet.confirm(planned.plan, approvals, run, cancellation, progress);
    let outcome = renewing(fleet, &mut leases, confirm).await;
    let unreached = leases.unreached().clone();
    Ok(Some(Deployed {
        overlay,
        outcome,
        held: leases.release(fleet).await,
        unreached,
        unread: fleet.unread(),
        rules,
    }))
}

/// Run `work` while renewing `leases`.
async fn renewing<T>(
    fleet: &impl LeaseCalls,
    leases: &mut Leases,
    work: impl Future<Output = T>,
) -> T {
    tokio::pin!(work);
    let mut renewals = tokio::time::interval(LEASE_TTL / 3);
    renewals.tick().await;
    loop {
        tokio::select! {
            done = &mut work => return done,
            _ = renewals.tick() => leases.renew(fleet).await,
        }
    }
}

/// The versions that start `landing`, and the rules signed beside them, which the Servers hold
/// before anything rolls out: a push after a Deploy that stopped partway then ships the
/// settings just signed, never the old ones.
async fn approved<F: Fleet>(
    fleet: &F,
    cluster: SealingPublicKey,
    approval: Approval<'_>,
    landing: Landing<'_>,
) -> Result<(Vec<Signed<ServiceVersion>>, Vec<SignedRule>), PatchDeployError> {
    let (namespace, targets) = (landing.namespace, &landing.overlay.targets);
    match approval {
        Approval::Key(signer) => {
            let versions =
                versions(signer, cluster, namespace, targets).map_err(PatchDeployError::Sign)?;
            Ok((
                versions,
                push_rules::sign(fleet, cluster, landing, signer).await?,
            ))
        }
        Approval::Signed(signed) => {
            match unsigned(signed, namespace, targets).map_err(PatchDeployError::Sign)? {
                None => Ok((signed.to_vec(), Vec::new())),
                Some(service) => Err(PatchDeployError::Changed { service }),
            }
        }
    }
}

fn placement_seed() -> u64 {
    uuid::Uuid::new_v4().as_u64_pair().0
}

/// What a Patch lands as, its plan, and what the Servers ran before it.
type Landed<P> = (Overlay, Planned<P>, Before);

/// Land `patch` on what the Servers run now, pin its tags, and plan its Deploy. `None`
/// when the Patch names nothing to deploy and nothing is beside it.
async fn plan<F: Fleet>(
    fleet: &mut F,
    patch: &Patch,
    first_copies: &FirstCopies,
    (beside, unwell): (&Beside, Unwell),
    placement_seed: u64,
) -> Result<Option<Landed<F::Plan>>, PatchDeployError> {
    let namespace = patch.namespace();
    let base = fleet
        .read(namespace)
        .await
        .map_err(PatchDeployError::Read)?
        .returning(&beside.returning);
    let mut overlay = overlay(patch, &base);
    if !overlay.conflicts.is_empty() {
        return Err(PatchDeployError::Conflicts(overlay.conflicts));
    }
    let switched: BTreeSet<ServiceName> = (overlay.targets.iter())
        .filter(|target| (target.service_id).is_some_and(|id| patch.switches_volume(&id)))
        .map(|target| target.spec.name.clone())
        .collect();
    if !switched.is_empty() {
        let ruled = (fleet.ruled(namespace).await).map_err(PatchDeployError::Read)?;
        if let Some(service) = switched.intersection(&ruled).next() {
            return Err(PatchDeployError::AutoDeploys {
                service: service.clone(),
            });
        }
    }
    overlay.place(&base, &beside.placed, unwell == Unwell::Asked);
    // A built image has no tag to pin: only its digest ties the signature to content.
    if let Some(target) = (overlay.targets.iter()).find(|target| {
        let image = &target.spec.container.image;
        ployz_core::is_built_image(image) && !content_addressed(image)
    }) {
        return Err(PatchDeployError::UnboundBuild {
            service: target.spec.name.clone(),
            image: Shown::text(&target.spec.container.image),
        });
    }
    let pinning: Vec<&mut Target> = (overlay.targets.iter_mut())
        .filter(|target| !content_addressed(&target.spec.container.image))
        .collect();
    // One registry round trip each, so they go at once.
    let fleet_ref: &F = fleet;
    let pinned = futures_util::future::join_all(
        (pinning.iter()).map(|target| fleet_ref.pin(&target.spec.container.image)),
    )
    .await;
    for (target, pinned) in pinning.into_iter().zip(pinned) {
        target.spec.container.image = pinned?;
    }
    let options = PlanOptions {
        operator: Operator::Cli,
        placement_seed,
        ..PlanOptions::default()
    };
    let intent = match overlay.intent(&base, &beside.tidied, namespace.clone(), options) {
        Ok(Some(intent)) => intent.with_first_copies(first_copies.clone()),
        Ok(None) => return Ok(None),
        Err(conflicts) => return Err(PatchDeployError::Conflicts(conflicts.to_vec())),
    };
    let mut planned = fleet.plan(&intent).await?;
    if let Some(service) = switched.intersection(&planned.moves).next() {
        return Err(PatchDeployError::VolumeElsewhere {
            service: service.clone(),
        });
    }
    planned
        .births
        .retain(|volume| !first_copies.contains_key(volume));
    if !planned.births.is_empty() {
        return Err(PatchDeployError::Births {
            volumes: planned.births,
        });
    }
    Ok(Some((overlay, planned, Before::of(&base))))
}

/// One version per target, signed by `signer`: a person's full-access key, whose version
/// needs no parent.
fn versions(
    signer: &Signer,
    cluster: SealingPublicKey,
    namespace: &Namespace,
    targets: &[Target],
) -> Result<Vec<Signed<ServiceVersion>>, CanonicalError> {
    let signed_at = Timestamp::now();
    targets
        .iter()
        .map(|target| {
            let body = ServiceVersion {
                cluster,
                namespace: namespace.clone(),
                service: target.spec.name.clone(),
                digest: PayloadDigest::of(&target.spec, namespace)?,
                signed_at,
                signer: SignerKey::from(signer.public()),
                proposal: None,
                forget_older: false,
                parent: None,
                from: None,
            };
            Signed::sign(&body, signer)
        })
        .collect()
}

/// The first of `targets` that no version in `signed` is of.
fn unsigned(
    signed: &[Signed<ServiceVersion>],
    namespace: &Namespace,
    targets: &[Target],
) -> Result<Option<ServiceName>, CanonicalError> {
    let signed: BTreeSet<_> = (signed.iter())
        .filter_map(|version| version.open().ok())
        .map(|body| (body.service, body.digest))
        .collect();
    for target in targets {
        let digest = PayloadDigest::of(&target.spec, namespace)?;
        if !signed.contains(&(target.spec.name.clone(), digest)) {
            return Ok(Some(target.spec.name.clone()));
        }
    }
    Ok(None)
}

/// Refuse a first copy unless every Server in `every` is leased and listed its copies
/// under the lease, and none but the copy's own Server holds one.
async fn no_copies<F: Fleet>(
    fleet: &F,
    leases: &Leases,
    every: &BTreeSet<MachineId>,
    first_copies: &FirstCopies,
) -> Result<(), PatchDeployError> {
    let read = crate::cluster::fan_out(every, |machine| async move {
        let Some(lease) = leases.lease(machine) else {
            return Ok(None);
        };
        fleet.copies(*machine, lease).await.map(Some)
    })
    .await;
    let mut listed = BTreeSet::new();
    let mut elsewhere = BTreeMap::<DockerVolumeName, Vec<MachineId>>::new();
    for answer in read.successes {
        let (machine, inventory) = (answer.machine_id, answer.value);
        listed.insert(machine);
        let held = (inventory.volumes.iter().map(|volume| &volume.id.name))
            .chain(inventory.failures.iter().map(|failure| &failure.id.name));
        for name in held {
            if first_copies.get(name).is_some_and(|home| *home != machine) {
                elsewhere.entry(name.clone()).or_default().push(machine);
            }
        }
    }
    if let Some((volume, machines)) = elsewhere.into_iter().next() {
        return Err(PatchDeployError::CopyElsewhere { volume, machines });
    }
    leases
        .first_copy(every, &listed)
        .map_err(|refused| PatchDeployError::FirstCopyUnread {
            machines: refused.unleased.into_iter().collect(),
        })
}

/// Managed Volume `name` of `maximum_bytes` born as `birth`, mounted at `target`, as a
/// Service spec declares it.
#[must_use]
pub fn volume_mount(
    name: &DockerVolumeName,
    maximum_bytes: ployz_core::ProvisionedVolumeMaximumBytes,
    birth: &ployz_core::VolumeBirth,
    target: &str,
) -> serde_json::Value {
    serde_json::json!({
        "volumes": [{
            "reference": name,
            "source": {"kind": "provisioned", "name": name, "maximum_bytes": maximum_bytes, "birth": birth},
        }],
        "mounts": [{"volume": name, "target": target}],
    })
}

async fn release(fleet: &impl LeaseCalls, leases: Option<Leases>) {
    if let Some(leases) = leases {
        leases.release(fleet).await;
    }
}

#[cfg(test)]
#[path = "patch_tests.rs"]
mod tests;
