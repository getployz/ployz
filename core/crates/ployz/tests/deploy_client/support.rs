//! Mock Machine RPC and fixtures for deploy_client tests.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use ployz::{
    connect::{Client, SystemConnector, connect_selected_with},
    context::{Connection, ConnectionSource, SelectedConnections},
    deploy::PlanOptions,
};
use ployz_core::{
    AdvertisedEndpoint, AnswerWhen, CapabilityName, ContainerDetails, ContainerId, ContainerKind,
    ContainerList, ContainerLocator, ContainerNow, ContainerPath, ContainerRuntimeObservation,
    ContractDescription, CopyRotation, DockerVolume, DockerVolumeName, EnsuredContainer,
    ExecResponseFrame, HealthObservation, HealthVerdict, HealthcheckSpec, LocalMachinePhase,
    MACHINE_STORAGE_OBSERVATION_CAPABILITY, Machine, MachineDetails, MachineId, MachineImages,
    MachineList, MachineName, MachineObservation, MachineRpcServer, MembershipObservation,
    Namespace, OpaquePayload, PROTOCOL_MAJOR, QualifiedService, RequestedServiceSpec,
    ResolvedServiceSpec, ResolvedUpdateConfig, RotationEdge, RpcError, RpcRequestBody, RunTarget,
    ServiceId, ServiceMount, ServiceVolume, ServiceVolumeGraph, ServiceVolumeReference,
    UpdateOrder, VolumeInventory, WireGuardPublicKey,
};
use ployz_testkit::{
    fake_machine::{Fake, FakeMachine, FakeStream, Proxies, reply, unused},
    rotation,
};
use tokio::net::TcpListener;
use tokio_stream::wrappers::TcpListenerStream;
use tonic::{Request, Response, Status, Streaming, transport::Server};

use super::{inspect_telemetry_fixture, memory};
pub(super) use memory::connected_in_memory;

#[path = "../support/build.rs"]
mod build_fixture;
pub(super) use build_fixture::BuildFixture;

#[derive(Clone)]
pub(super) struct DeployService {
    pub(super) builds: Option<Arc<BuildFixture>>,
    machines: Vec<MachineObservation>,
    /// The listed Machine this copy answers as on its own socket; `None` for the entry.
    this: Option<MachineId>,
    runtime_incomplete: Option<Vec<MachineId>>,
    create_volume_error: Option<RpcError>,
    create_volume_verification_error: Option<RpcError>,
    containers: Arc<AtomicUsize>,
    created_namespaces: Arc<Mutex<Vec<Namespace>>>,
    created_specs: Arc<Mutex<Vec<ResolvedServiceSpec>>>,
    listed_containers: Arc<Mutex<Vec<ployz_core::ContainerObservation>>>,
    mutating_rpcs: Arc<AtomicUsize>,
    /// Containers created per creation key, so a resent run answers the same Container.
    slots: Arc<Mutex<BTreeMap<String, ContainerId>>>,
    inspect_error: Option<RpcError>,
    inspect_storage_error: Option<RpcError>,
    exec_exit: Option<i32>,
    runtime: ContainerRuntimeObservation,
    /// Docker OOM-killed a process of each Container, as its inspect reports.
    oom_killed: bool,
    /// Once released, a Starting Container turns healthy and starts serving.
    health_release: Option<Arc<tokio::sync::watch::Sender<bool>>>,
    health_waits: Arc<tokio::sync::Notify>,
    /// The Machine answers an In ask without a health verdict and leaves the copy where it was.
    unread_health: bool,
    effective_healthcheck: Option<HealthcheckSpec>,
    removed: Arc<Mutex<BTreeSet<ContainerId>>>,
    /// Containers the Machine can no longer inspect, as when one has been removed.
    pub(super) uninspectable: BTreeSet<ContainerId>,
    /// Containers whose inspect runs out of time, as when Docker stalls.
    pub(super) stalled_inspects: BTreeSet<ContainerId>,
    start_error: Option<RpcError>,
    listing_failures: Vec<MachineId>,
    pub(super) listing_blocked: Option<Arc<tokio::sync::Notify>>,
    /// What `ListMachines` answers instead of the Machines, once set.
    pub(super) machines_error: Arc<Mutex<Option<RpcError>>>,
    /// Once set, counts `DescribeContract` calls and answers only the first; the rest
    /// never return.
    pub(super) describe_once: Option<Arc<AtomicUsize>>,
    /// Once set, `DescribeContract` is refused as unauthenticated, with this message.
    pub(super) describe_refusal: Arc<Mutex<Option<String>>>,
    pub(super) advertises: Vec<&'static str>,
    /// Docker Volumes created and not yet removed.
    pub(super) volumes: Arc<Mutex<Vec<DockerVolume>>>,
    /// Volume copies every Machine reports from storage.
    pub(super) copies: Arc<Mutex<BTreeMap<DockerVolumeName, ployz_core::ProvisionedCopy>>>,
    /// Removed copies stay. A listed Container no want touched keeps the rotation it
    /// was listed with.
    rotations: Arc<Mutex<BTreeMap<ContainerId, Rotated>>>,
    /// Copies that were In and left: a proxy that never drops a route keeps them.
    unrouted: Arc<Mutex<BTreeSet<ContainerId>>>,
    unroutes: Arc<tokio::sync::Notify>,
    proxies: Arc<Proxies>,
    /// Machines whose proxy adds copies as they go In but never drops one.
    sticky_proxies: BTreeSet<MachineId>,
    image_pulls: Arc<Mutex<Vec<ImagePullCall>>>,
    /// Creations that arrived without a prepared image, so the Machine pulled inside them.
    creation_pulls: Arc<AtomicUsize>,
    /// Machines whose registry rejects every pull.
    pull_failures: BTreeSet<MachineId>,
    /// What a rejected pull answers.
    pull_failure: RpcError,
    /// The ingress role each `UpdateMachine` set, which `ListMachines` then answers.
    ingress_roles: Arc<Mutex<BTreeMap<MachineId, bool>>>,
    /// What an `UpdateMachine` turning the ingress role off answers instead.
    role_off_refusal: Option<RpcError>,
    /// Machines an `UpdateMachine` never comes back from, as one the entry can't reach.
    silent_updates: BTreeSet<MachineId>,
    /// `ListMachines` answers this many more times, on any route, with every replicated
    /// row lacking the ingress role, as before a role just set on a Server's own record
    /// reached the rows. `Inspect` answers the record.
    row_lag: Arc<AtomicUsize>,
    /// The only Machine `start_error` fails on; every Machine when `None`.
    start_error_on: Option<MachineId>,
    /// What removing a Container answers instead, so it stays where it was.
    removal_refusal: Option<RpcError>,
    /// Once set, a removal waits until it is released, as a copy's stop grace runs.
    removal_release: Option<Arc<tokio::sync::watch::Sender<bool>>>,
    removal_waits: Arc<tokio::sync::Notify>,
    /// Each Machine's listing also shows the Containers created there and not yet removed.
    lists_created: bool,
    /// Another operator's Ingress Proxy starts on the Server once a start there fails or a
    /// Container there is removed.
    rival_proxy: bool,
    exits_after_start: bool,
    /// The Sealing the daemon reports, in its confirmation and Inspect; none by default.
    sealing: Option<ployz_core::Sealing>,
    /// It mints and reads Build Grants, as a Machine a GitHub build pushes to.
    grants: bool,
    mint_refusal: Option<RpcError>,
    /// It checks a rule's builds: the first creation proved by a token gets this verified
    /// build back, and the token has expired by the next, so only the verified build
    /// admits a creation after it.
    rule_checks: Option<RuleChecks>,
    /// The receipt it answers for each session-signed version it admitted, by body.
    admissions:
        BTreeMap<ployz_core::authority::VersionBodyDigest, ployz_core::authority::ReceiptProof>,
    /// The signed versions each new creation carried.
    presented:
        Arc<Mutex<Vec<Vec<ployz_core::authority::Signed<ployz_core::authority::ServiceVersion>>>>>,
}

#[derive(Clone)]
struct RuleChecks {
    issues: ployz_core::authority::VerifiedBuild,
    expired: Arc<std::sync::atomic::AtomicBool>,
}

#[derive(Clone, Debug)]
pub(super) struct Rotated {
    service: QualifiedService,
    pub(super) rotation: CopyRotation,
}

/// One `PullImage` a Machine answered.
#[derive(Clone, Debug)]
pub(super) struct ImagePullCall {
    pub(super) machine: MachineId,
    pub(super) image: String,
    pub(super) policy: ployz_core::PullPolicy,
    /// Mutating Machine RPCs answered before this pull.
    pub(super) mutations_before: usize,
}

/// The refusal of a call to a fake that lists no Machine.
fn lists_no_machine() -> Status {
    Status::unavailable("this fake lists no Machine")
}

impl DeployService {
    pub(super) fn new(machine: MachineObservation) -> Self {
        Self {
            machines: vec![machine],
            ..Self::empty()
        }
    }

    pub(super) fn empty() -> Self {
        Self {
            builds: None,
            machines: Vec::new(),
            this: None,
            runtime_incomplete: None,
            create_volume_error: None,
            create_volume_verification_error: None,
            containers: Arc::new(AtomicUsize::new(0)),
            created_namespaces: Arc::new(Mutex::new(Vec::new())),
            created_specs: Arc::new(Mutex::new(Vec::new())),
            listed_containers: Arc::new(Mutex::new(Vec::new())),
            mutating_rpcs: Arc::new(AtomicUsize::new(0)),
            slots: Arc::new(Mutex::new(BTreeMap::new())),
            inspect_error: None,
            inspect_storage_error: None,
            exec_exit: None,
            runtime: ContainerRuntimeObservation::Running {
                health: HealthObservation::Healthy,
            },
            oom_killed: false,
            health_release: None,
            health_waits: Arc::new(tokio::sync::Notify::new()),
            unread_health: false,
            effective_healthcheck: None,
            removed: Arc::new(Mutex::new(BTreeSet::new())),
            uninspectable: BTreeSet::new(),
            stalled_inspects: BTreeSet::new(),
            start_error: None,
            listing_failures: Vec::new(),
            listing_blocked: None,
            machines_error: Arc::new(Mutex::new(None)),
            describe_once: None,
            describe_refusal: Arc::new(Mutex::new(None)),
            advertises: Vec::new(),
            volumes: Arc::new(Mutex::new(Vec::new())),
            copies: Arc::new(Mutex::new(BTreeMap::new())),
            rotations: Arc::new(Mutex::new(BTreeMap::new())),
            unrouted: Arc::new(Mutex::new(BTreeSet::new())),
            unroutes: Arc::new(tokio::sync::Notify::new()),
            proxies: Arc::default(),
            sticky_proxies: BTreeSet::new(),
            image_pulls: Arc::new(Mutex::new(Vec::new())),
            creation_pulls: Arc::new(AtomicUsize::new(0)),
            pull_failures: BTreeSet::new(),
            pull_failure: RpcError::internal("registry refused the pull"),
            ingress_roles: Arc::default(),
            role_off_refusal: None,
            silent_updates: BTreeSet::new(),
            row_lag: Arc::default(),
            start_error_on: None,
            removal_refusal: None,
            removal_release: None,
            removal_waits: Arc::new(tokio::sync::Notify::new()),
            lists_created: false,
            rival_proxy: false,
            exits_after_start: false,
            sealing: None,
            grants: false,
            mint_refusal: None,
            rule_checks: None,
            admissions: BTreeMap::new(),
            presented: Arc::default(),
        }
    }

    /// This fake answering as `machine` on that Machine's own socket. Every copy shares
    /// what the fake records, as one Cluster's Servers share their store.
    pub(super) fn answering_as(&self, machine: MachineId) -> Self {
        Self {
            this: Some(machine),
            ..self.clone()
        }
    }

    /// The Machine whose socket a request arrived on: the entry is the first listed.
    fn here(&self) -> Option<MachineId> {
        self.this
            .or_else(|| self.machines.first().map(|observed| observed.machine.id))
    }

    pub(super) fn fail_create_volume(mut self, message: &str) -> Self {
        self.create_volume_error = Some(RpcError::internal(message));
        self
    }

    pub(super) fn fail_create_volume_verification(mut self, message: &str) -> Self {
        self.create_volume_verification_error = Some(RpcError::unavailable(message));
        self
    }

    pub(super) fn with_exec_exit(mut self, code: i32) -> Self {
        self.exec_exit = Some(code);
        self
    }

    pub(super) fn fail_starts(mut self, message: &str) -> Self {
        self.start_error = Some(RpcError::unavailable(message));
        self
    }

    /// Like [`Self::fail_starts`], on `machine_id` only.
    pub(super) fn fail_starts_on(self, machine_id: MachineId, message: &str) -> Self {
        Self {
            start_error_on: Some(machine_id),
            ..self.fail_starts(message)
        }
    }

    /// Every Container removal is refused, so a failed start's Container stays.
    pub(super) fn refuse_removals(mut self, message: &str) -> Self {
        self.removal_refusal = Some(RpcError::unavailable(message));
        self
    }

    /// Every Container removal answers `error`, so the Container stays.
    pub(super) fn fail_removals(mut self, error: RpcError) -> Self {
        self.removal_refusal = Some(error);
        self
    }

    /// Every Container removal waits until [`Self::release_removals`].
    pub(super) fn hold_removals(mut self) -> Self {
        self.removal_release = Some(Arc::new(tokio::sync::watch::Sender::new(false)));
        self
    }

    pub(super) fn release_removals(&self) {
        self.removal_release
            .as_ref()
            .expect("hold_removals")
            .send_replace(true);
    }

    /// Returns once a removal has begun, even one that began before this call.
    pub(super) async fn removal_waited(&self) {
        self.removal_waits.notified().await;
    }

    /// The next `reads` `ListMachines` answers show no Server with the ingress role, while
    /// each Server's own record, which `Inspect` answers, holds the role it was given.
    pub(super) fn rows_lag_ingress(self, reads: usize) -> Self {
        self.row_lag.store(reads, Ordering::SeqCst);
        self
    }

    /// Each Machine lists the Containers created on it that weren't removed, as Docker
    /// keeps them.
    pub(super) fn lists_created(mut self) -> Self {
        self.lists_created = true;
        self
    }

    /// Another operator's Ingress Proxy starts on a Server right after a start fails or a
    /// Container is removed there.
    pub(super) fn rival_proxy(mut self) -> Self {
        self.rival_proxy = true;
        self
    }

    /// Its Cluster holds Sealing public key `public_key`, as its daemon reports.
    pub(super) fn sealed_with(mut self, public_key: ployz_core::SealingPublicKey) -> Self {
        self.sealing = Some(ployz_core::Sealing::Held { public_key });
        self
    }

    /// It mints Build Grants, and reads each as having received nothing yet.
    pub(super) fn checking_rules(mut self, issues: ployz_core::authority::VerifiedBuild) -> Self {
        self.rule_checks = Some(RuleChecks {
            issues,
            expired: Arc::default(),
        });
        self
    }

    /// The verified build a creation under a rule gets back, or the refusal a Server
    /// gives one whose proof no longer holds. A registry rule's image sits on a private
    /// registry, so its Server's own pull needs the creation's login.
    fn check_rule(
        &self,
        proof: Option<&ployz_core::authority::RuleProof>,
        login: Option<&ployz_core::SealedLogin>,
    ) -> Result<Option<ployz_core::authority::VerifiedBuild>, RpcError> {
        use ployz_core::authority::RuleEvidence;
        let Some(checks) = &self.rule_checks else {
            return Ok(None);
        };
        match proof.map(|proof| &proof.evidence) {
            Some(RuleEvidence::Registry) if login.is_some() => Ok(None),
            Some(RuleEvidence::Registry) => Err(RpcError::forbidden(
                "the registry refused the Server's pull without a login",
            )),
            Some(RuleEvidence::Online(_)) if !checks.expired.swap(true, Ordering::SeqCst) => {
                Ok(Some(checks.issues))
            }
            Some(RuleEvidence::Verified(verified)) if *verified == checks.issues => Ok(None),
            Some(RuleEvidence::Online(_)) => Err(RpcError::forbidden("the image token expired")),
            _ => Err(RpcError::forbidden("no proof of the rule's build")),
        }
    }

    pub(super) fn minting_grants(mut self) -> Self {
        self.grants = true;
        self
    }

    pub(super) fn refusing_mints(mut self, refusal: RpcError) -> Self {
        self.mint_refusal = Some(refusal);
        self
    }

    /// `machine_id` answers every container listing with an error.
    pub(super) fn fail_listing_on(mut self, machine_id: MachineId) -> Self {
        self.listing_failures.push(machine_id);
        self
    }

    pub(super) fn never_unroute_on(mut self, machine_id: MachineId) -> Self {
        self.sticky_proxies.insert(machine_id);
        self
    }

    pub(super) fn unread_health(mut self) -> Self {
        self.unread_health = true;
        self
    }

    pub(super) fn hold_health(mut self) -> Self {
        self.runtime = ContainerRuntimeObservation::Running {
            health: HealthObservation::Starting,
        };
        self
    }

    /// Containers report Starting until [`Self::release_health`].
    pub(super) fn turn_healthy_on_release(mut self) -> Self {
        self.runtime = ContainerRuntimeObservation::Running {
            health: HealthObservation::Starting,
        };
        self.health_release = Some(Arc::new(tokio::sync::watch::Sender::new(false)));
        self
    }

    pub(super) fn release_health(&self) {
        self.health_release
            .as_ref()
            .expect("turn_healthy_on_release")
            .send_replace(true);
    }

    /// Returns once a health wait has begun, even one that began before this call.
    pub(super) async fn health_waited(&self) {
        self.health_waits.notified().await;
    }

    /// Containers report `healthcheck` as the one Docker runs for them.
    pub(super) fn with_effective_healthcheck(mut self, healthcheck: HealthcheckSpec) -> Self {
        self.effective_healthcheck = Some(healthcheck);
        self
    }

    fn current_runtime(&self) -> ContainerRuntimeObservation {
        if self
            .health_release
            .as_ref()
            .is_some_and(|released| *released.borrow())
        {
            ContainerRuntimeObservation::Running {
                health: HealthObservation::Healthy,
            }
        } else {
            self.runtime.clone()
        }
    }

    /// The verdict a Machine answers a health wait with; a held health wait times
    /// out at once when its healthcheck has a deadline, and without one never answers.
    async fn settle(&self) -> HealthVerdict {
        self.health_waits.notify_one();
        if let Some(released) = &self.health_release {
            let _ = released.subscribe().wait_for(|released| *released).await;
        }
        let observation = self.current_runtime();
        let ContainerRuntimeObservation::Running { health } = &observation else {
            return HealthVerdict::Failed {
                observation,
                last_check: None,
                oom_killed: self.oom_killed,
                last_exit_code: None,
                departing: None,
            };
        };
        if *health == HealthObservation::Starting {
            let Some(deadline) = self
                .effective_healthcheck
                .as_ref()
                .and_then(HealthcheckSpec::deadline)
            else {
                return std::future::pending().await;
            };
            return HealthVerdict::TimedOut {
                deadline_millis: u64::try_from(deadline.as_millis()).ok(),
                last_check: None,
                oom_killed: false,
                departing: None,
            };
        }
        if matches!(
            health,
            HealthObservation::Healthy | HealthObservation::NotConfigured
        ) {
            HealthVerdict::Healthy
        } else {
            HealthVerdict::Failed {
                observation,
                last_check: None,
                oom_killed: self.oom_killed,
                last_exit_code: None,
                departing: None,
            }
        }
    }

    pub(super) fn crash_containers(mut self) -> Self {
        self.runtime = ContainerRuntimeObservation::Exited { code: 1 };
        self
    }

    pub(super) fn exit_after_start(mut self) -> Self {
        self.exits_after_start = true;
        self
    }

    /// Containers crash and Docker keeps restarting them.
    pub(super) fn restart_containers(mut self) -> Self {
        self.runtime = ContainerRuntimeObservation::Restarting;
        self
    }

    /// Containers exit 137 with Docker's inspect saying it OOM-killed them.
    pub(super) fn oom_kill_containers(mut self) -> Self {
        self.runtime = ContainerRuntimeObservation::Exited { code: 137 };
        self.oom_killed = true;
        self
    }

    pub(super) fn fail_pulls_on(mut self, machine: MachineId) -> Self {
        self.pull_failures.insert(machine);
        self
    }

    pub(super) fn image_pulls(&self) -> Arc<Mutex<Vec<ImagePullCall>>> {
        self.image_pulls.clone()
    }

    pub(super) fn creation_pulls(&self) -> Arc<AtomicUsize> {
        self.creation_pulls.clone()
    }

    /// Rejected pulls answer as Docker does for a tag the registry doesn't have.
    pub(super) fn missing_image(mut self) -> Self {
        self.pull_failure = RpcError::not_found("image pull failed").with_causes(vec![
            "Docker responded with status code 404: nginx:latest: not found".into(),
        ]);
        self
    }

    pub(super) fn with_machines(mut self, machines: Vec<MachineObservation>) -> Self {
        self.machines = machines;
        self
    }

    pub(super) fn runtime_incomplete(mut self, incomplete: Vec<MachineId>) -> Self {
        self.runtime_incomplete = Some(incomplete);
        self
    }

    pub(super) fn refuse_role_off(mut self, message: &str) -> Self {
        self.role_off_refusal = Some(RpcError::unavailable(message));
        self
    }

    /// An `UpdateMachine` for `machine` never comes back.
    pub(super) fn silent_updates_on(mut self, machine: MachineId) -> Self {
        self.silent_updates.insert(machine);
        self
    }

    /// With [`Self::rival_proxy`], another operator's Ingress Proxy now runs on `machine_id`.
    fn rival_starts(&self, machine_id: MachineId) {
        if !self.rival_proxy {
            return;
        }
        let rival = ContainerId::parse("f".repeat(64)).unwrap();
        let ingress = QualifiedService::system_ingress();
        let mut proxy = self.observed(machine_id, rival, resolved(spec(ingress.name.as_str())));
        proxy
            .try_update(|parts| {
                parts.namespace = ingress.namespace;
                parts.runtime = ContainerRuntimeObservation::Running {
                    health: HealthObservation::Healthy,
                };
            })
            .unwrap();
        let mut listed = self.listed_containers.lock().unwrap();
        if !listed
            .iter()
            .any(|container| container.container_id == rival)
        {
            listed.push(proxy);
        }
    }

    fn start_error(&self, machine_id: MachineId) -> Option<&RpcError> {
        self.start_error
            .as_ref()
            .filter(|_| self.start_error_on.is_none_or(|on| on == machine_id))
    }

    /// The Machines as `ListMachines` answers them, with each role `UpdateMachine` set.
    fn listed_machines(&self) -> Vec<MachineObservation> {
        let roles = self.ingress_roles.lock().unwrap();
        let mut machines = self.machines.clone();
        for observed in &mut machines {
            if let Some(role) = roles.get(&observed.machine.id) {
                observed.machine.accepts_ingress = *role;
            }
        }
        machines
    }

    pub(super) fn lose_pool(mut self) -> Self {
        self.inspect_storage_error =
            Some(ployz_core::StorageCapacityError::PoolMissing.into_rpc_error());
        self
    }

    pub(super) fn fail_inspects(mut self, message: &str) -> Self {
        self.inspect_error = Some(RpcError::unavailable(message));
        self
    }

    pub(super) fn mutating_rpcs(&self) -> Arc<AtomicUsize> {
        self.mutating_rpcs.clone()
    }

    /// Every Machine runs `web` of `app` as Containers `c..c` and `d..d`, the ones whose
    /// lines [`Self::tail_logs`] serves.
    pub(super) fn with_web_containers(self) -> Self {
        let spec = spec("web");
        let containers = self
            .machines
            .iter()
            .flat_map(|machine| {
                ['c', 'd'].map(|id| running_container_in(machine, &spec, "app", id))
            })
            .collect::<Vec<_>>();
        self.listed_containers.lock().unwrap().extend(containers);
        self
    }

    pub(super) fn listed_containers(&self) -> Arc<Mutex<Vec<ployz_core::ContainerObservation>>> {
        self.listed_containers.clone()
    }

    pub(super) fn with_rotation(self, container: ContainerId, rotation: CopyRotation) -> Self {
        let service = self.identity(&container);
        self.rotations
            .lock()
            .unwrap()
            .insert(container, Rotated { service, rotation });
        self
    }

    pub(super) fn rotations(&self) -> Arc<Mutex<BTreeMap<ContainerId, Rotated>>> {
        self.rotations.clone()
    }

    pub(super) fn unrouted(&self) -> Arc<Mutex<BTreeSet<ContainerId>>> {
        self.unrouted.clone()
    }

    pub(super) async fn unrouted_copy(&self, container_id: &ContainerId) {
        loop {
            let unrouted = self.unroutes.notified();
            tokio::pin!(unrouted);
            unrouted.as_mut().enable();
            if self.unrouted.lock().unwrap().contains(container_id) {
                return;
            }
            unrouted.await;
        }
    }

    pub(super) fn created_namespaces(&self) -> Arc<Mutex<Vec<Namespace>>> {
        self.created_namespaces.clone()
    }

    pub(super) fn removed_containers(&self) -> Arc<Mutex<BTreeSet<ContainerId>>> {
        Arc::clone(&self.removed)
    }

    pub(super) fn created_specs(&self) -> Arc<Mutex<Vec<ResolvedServiceSpec>>> {
        self.created_specs.clone()
    }

    /// It admitted `version` while its session was live, and answers `receipt` for it.
    pub(super) fn admitted(
        mut self,
        version: &ployz_core::authority::Signed<ployz_core::authority::ServiceVersion>,
        receipt: ployz_core::authority::ReceiptProof,
    ) -> Self {
        let asked = ployz_core::authority::SessionAdmission::of(version).unwrap();
        self.admissions.insert(asked.version, receipt);
        self
    }

    pub(super) fn presented(
        &self,
    ) -> Arc<Mutex<Vec<Vec<ployz_core::authority::Signed<ployz_core::authority::ServiceVersion>>>>>
    {
        self.presented.clone()
    }

    fn record_mutation(&self) {
        self.mutating_rpcs.fetch_add(1, Ordering::SeqCst);
    }

    #[expect(
        clippy::result_large_err,
        reason = "tonic Status is the MachineRpc error type"
    )]
    fn located(&self, locator: &ContainerLocator) -> Result<ContainerId, Status> {
        match locator {
            ContainerLocator::Id(container_id) => Ok(*container_id),
            ContainerLocator::Key(slot) => self
                .slots
                .lock()
                .unwrap()
                .get(&slot.creation_key.as_str().to_owned())
                .copied()
                .ok_or_else(|| Status::not_found("no Container at that slot")),
        }
    }

    fn rotation(&self, container_id: &ContainerId) -> CopyRotation {
        if let Some(rotated) = self.rotations.lock().unwrap().get(container_id) {
            return rotated.rotation.clone();
        }
        self.listed_containers
            .lock()
            .unwrap()
            .iter()
            .find(|container| container.container_id == *container_id)
            .map(|container| container.rotation().clone())
            .unwrap_or_default()
    }

    fn rotate(&self, container_id: ContainerId, rotation: CopyRotation) {
        if self.rotation(&container_id) == CopyRotation::In && rotation != CopyRotation::In {
            self.unrouted.lock().unwrap().insert(container_id);
            self.unroutes.notify_waiters();
        }
        let identity = self.identity(&container_id);
        let mut rotations = self.rotations.lock().unwrap();
        let service = rotations
            .get(&container_id)
            .map_or(identity, |rotated| rotated.service.clone());
        rotations.insert(container_id, Rotated { service, rotation });
    }

    fn identity(&self, container_id: &ContainerId) -> QualifiedService {
        self.listed_containers
            .lock()
            .unwrap()
            .iter()
            .find(|container| container.container_id == *container_id)
            .map_or_else(
                || QualifiedService::new(Namespace::parse("app").unwrap(), spec("web").name),
                ployz_core::ContainerObservation::identity,
            )
    }

    /// How a proxy sees a copy: with the rotation its owner wrote.
    fn proxied(
        &self,
        container_id: ContainerId,
        service: &QualifiedService,
    ) -> ployz_core::ContainerObservation {
        let listed = self
            .listed_containers
            .lock()
            .unwrap()
            .iter()
            .find(|container| container.container_id == container_id)
            .cloned();
        let mut observed = listed.unwrap_or_else(|| {
            let machine_id = self.machines.first().unwrap().machine.id;
            self.observed(machine_id, container_id, resolved(spec("web")))
        });
        let rotation = self.rotation(&container_id);
        observed
            .try_update(|parts| {
                parts.namespace = service.namespace.clone();
                parts.resolved_spec.name = service.name.clone();
                parts.rotation = Some(rotation);
            })
            .unwrap();
        observed
    }

    /// Each proxy routes by the real proxy rule; a sticky one still lists every
    /// copy that left In.
    fn routes(
        &self,
        service: &QualifiedService,
    ) -> BTreeMap<MachineId, Option<BTreeSet<ContainerId>>> {
        let removed = self.removed.lock().unwrap().clone();
        let mut copies: BTreeMap<ContainerId, QualifiedService> = self
            .listed_containers
            .lock()
            .unwrap()
            .iter()
            .map(|container| (container.container_id, container.identity()))
            .collect();
        copies.extend(
            self.rotations
                .lock()
                .unwrap()
                .iter()
                .map(|(id, rotated)| (*id, rotated.service.clone())),
        );
        let ours = |id: &ContainerId| copies.get(id) == Some(service) && !removed.contains(id);
        let mut routes = self.proxies.read(
            service,
            self.machines.iter().map(|observed| observed.machine.id),
            copies
                .keys()
                .filter(|id| ours(id))
                .map(|id| self.proxied(*id, service)),
        );
        let unrouted: BTreeSet<ContainerId> = self
            .unrouted
            .lock()
            .unwrap()
            .iter()
            .filter(|id| ours(id))
            .copied()
            .collect();
        for (machine, listed) in &mut routes {
            if let (true, Some(listed)) = (self.sticky_proxies.contains(machine), listed) {
                listed.extend(unrouted.iter().copied());
            }
        }
        routes
    }

    async fn turn(
        &self,
        machine_id: MachineId,
        container_id: ContainerId,
        resolved_spec: ResolvedServiceSpec,
        want: &ployz_core::ContainerWant,
    ) -> Result<Option<HealthVerdict>, EnsuredContainer> {
        let observed = || {
            ContainerNow::Present(self.observed(machine_id, container_id, resolved_spec.clone()))
        };
        match rotation::decide(&container_id, &self.rotation(&container_id), want) {
            Err(refusal) => Err(EnsuredContainer::Refused {
                now: observed(),
                refusal,
            }),
            Ok(RotationEdge::Write(CopyRotation::In)) if self.unread_health => {
                Err(EnsuredContainer::Ensured {
                    now: observed(),
                    health: None,
                    verified: None,
                    rotation_written: false,
                })
            }
            Ok(RotationEdge::Write(CopyRotation::In)) => {
                let health = self.settle().await;
                if health == HealthVerdict::Healthy {
                    self.rotate(container_id, CopyRotation::In);
                    Ok(Some(health))
                } else {
                    Err(EnsuredContainer::Ensured {
                        now: observed(),
                        health: Some(health),
                        verified: None,
                        rotation_written: false,
                    })
                }
            }
            Ok(RotationEdge::Write(rotation)) => {
                self.rotate(container_id, rotation);
                Ok(None)
            }
            Ok(RotationEdge::Keep | RotationEdge::Remove | RotationEdge::Refused(_)) => Ok(None),
        }
    }

    fn observed(
        &self,
        machine_id: MachineId,
        container_id: ContainerId,
        resolved_spec: ResolvedServiceSpec,
    ) -> ployz_core::ContainerObservation {
        ployz_core::ContainerObservation::try_from(ployz_core::ContainerObservationParts {
            rotation: Some(self.rotation(&container_id)),
            r#gen: None,
            container_id,
            display_name: format!("{}-1", resolved_spec.name),
            created_at_unix_nanos: 0,
            machine_id,
            namespace: Namespace::parse("app").unwrap(),
            kind: ContainerKind::ServiceContainer,
            runtime: self.current_runtime(),
            effective_healthcheck: self.effective_healthcheck.clone(),
            resolved_spec,
            address: None,
            labels: BTreeMap::new(),
            stopped: false,
            run: None,
            log_driver: None,
            admission: None,
            replaced_by: None,
            handed_off: None,
        })
        .unwrap()
    }
}

fn resolved(spec: RequestedServiceSpec) -> ResolvedServiceSpec {
    spec.to_resolved(
        ServiceId::random(),
        ResolvedUpdateConfig {
            order: UpdateOrder::StartFirst,
            monitor_millis: None,
            snapshot_before_start: Vec::new(),
        },
    )
    .expect("volume graph is scoped")
}

#[tonic::async_trait]
impl FakeMachine for DeployService {
    async fn inspect_storage(
        &self,
        _request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        if let Some(error) = &self.inspect_storage_error {
            return reply(error.clone());
        }
        reply(ployz_core::StorageCapacity {
            backing: ployz_core::StorageBacking::Unallocated {
                host_total_bytes: 100 * ployz_core::STORAGE_GIB,
                host_available_bytes: 90 * ployz_core::STORAGE_GIB,
            },
            unmanaged_used_bytes: 0,
            slot_bound_bytes: 0,
            volumes: BTreeMap::new(),
            copies: self.copies.lock().unwrap().clone(),
        })
    }

    async fn prepare_volumes(
        &self,
        _request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        self.record_mutation();
        reply(ployz_core::PreparedVolumes { names: Vec::new() })
    }

    async fn build(
        &self,
        request: Request<tonic::Streaming<OpaquePayload>>,
    ) -> Result<Response<FakeStream>, Status> {
        let frames = self
            .builds
            .clone()
            .ok_or_else(|| Status::unimplemented("Build is not used by this fixture"))?
            .stream(self.here().ok_or_else(lists_no_machine)?, request)?;
        Ok(frames.map(|frames| Box::pin(frames) as FakeStream))
    }

    async fn describe_contract(
        &self,
        _request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        if let Some(described) = &self.describe_once
            && described.fetch_add(1, Ordering::SeqCst) > 0
        {
            std::future::pending::<()>().await;
        }
        if let Some(refusal) = self.describe_refusal.lock().unwrap().clone() {
            return Err(Status::unauthenticated(refusal));
        }
        let mut capabilities: BTreeSet<_> = [MACHINE_STORAGE_OBSERVATION_CAPABILITY]
            .map(|name| CapabilityName::parse(name).unwrap())
            .into();
        if self.grants {
            capabilities.extend(
                [
                    ployz_core::MINT_BUILD_GRANT_CAPABILITY,
                    ployz_core::INSPECT_BUILD_GRANT_CAPABILITY,
                ]
                .map(|name| CapabilityName::parse(name).unwrap()),
            );
        }
        capabilities
            .extend((self.advertises.iter()).map(|name| CapabilityName::parse(*name).unwrap()));
        if self.builds.is_some() {
            capabilities.extend(
                [
                    ployz_core::BUILD_CAPABILITY,
                    ployz_core::ENSURE_IMAGE_INGEST_CAPABILITY,
                    ployz_core::PULL_IMAGE_FROM_MACHINE_CAPABILITY,
                    ployz_core::PRUNE_IMAGES_CAPABILITY,
                ]
                .map(|name| CapabilityName::parse(name).unwrap()),
            );
        }
        reply(ContractDescription {
            attest: None,
            machine_id: self.here().unwrap_or_else(MachineId::random),
            protocol_major: PROTOCOL_MAJOR,
            daemon_version: "test".into(),
            capabilities,
            sealing: self.sealing,
        })
    }

    async fn list_machines(
        &self,
        _request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        if let Some(error) = self.machines_error.lock().unwrap().clone() {
            return reply(error);
        }
        let mut machines = self.listed_machines();
        let lags = self
            .row_lag
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |reads| {
                reads.checked_sub(1)
            })
            .is_ok();
        if lags {
            for observed in &mut machines {
                observed.machine.accepts_ingress = false;
            }
        }
        reply(MachineList {
            enrollment: None,
            machines,
        })
    }

    async fn runtime_changes(
        &self,
        _request: Request<OpaquePayload>,
    ) -> Result<Response<FakeStream>, Status> {
        use ployz_core::{MachineRow, Row, RowKind, RowOp, RuntimeChange};
        let incomplete = self
            .runtime_incomplete
            .clone()
            .ok_or_else(|| Status::unimplemented("RuntimeChanges is not used by this fixture"))?;
        let machines = self.listed_machines();
        let entry = machines
            .first()
            .map(|observed| observed.machine.id)
            .ok_or_else(|| Status::internal("the fixture lists no Machine"))?;
        let ops = machines
            .into_iter()
            .map(|observed| {
                RowOp::Put(Row::Machine(MachineRow {
                    machine: observed.machine,
                    membership: observed.membership,
                    membership_evidence: observed.membership_evidence,
                    heard: None,
                    joined_at: None,
                }))
            })
            .chain(incomplete.iter().map(|id| RowOp::Incomplete {
                kind: RowKind::Machine,
                key: id.to_string(),
            }))
            .collect();
        let mut changes = Vec::new();
        for change in [
            RuntimeChange::Snapshot { entry },
            RuntimeChange::Rows {
                ops,
                at: String::new(),
            },
            RuntimeChange::Ready,
        ] {
            changes.push(
                OpaquePayload::from_json(&change)
                    .map_err(|error| Status::internal(error.to_string()))?,
            );
        }
        Ok(Response::new(Box::pin(tokio_stream::iter(
            changes.into_iter().map(Ok),
        ))))
    }

    async fn list_containers(
        &self,
        _request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        if let Some(blocked) = &self.listing_blocked {
            blocked.notify_one();
            std::future::pending::<()>().await;
        }
        let machine_id = self.here().ok_or_else(lists_no_machine)?;
        if self.listing_failures.contains(&machine_id) {
            return reply(RpcError::unavailable("listing failed"));
        }
        let listed: Vec<_> = self
            .listed_containers
            .lock()
            .unwrap()
            .iter()
            .filter(|container| container.machine_id == machine_id)
            .cloned()
            .collect();
        reply(ContainerList {
            containers: listed
                .into_iter()
                .map(|mut container| {
                    let rotation = self.rotation(&container.container_id);
                    container
                        .try_update(|parts| parts.rotation = Some(rotation))
                        .unwrap();
                    container
                })
                .collect(),
        })
    }

    async fn list_volumes(
        &self,
        _request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        reply(VolumeInventory {
            volumes: self.volumes.lock().unwrap().clone(),
            failures: Vec::new(),
            incarnations: Vec::new(),
        })
    }

    async fn inspect(
        &self,
        request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        let machine_id = self.here().ok_or_else(lists_no_machine)?;
        let request = request
            .into_inner()
            .decode_request()
            .map_err(|error| Status::invalid_argument(error.to_string()))?;
        let RpcRequestBody::Inspect(inspect) = request.body else {
            return Err(Status::invalid_argument("expected Inspect"));
        };
        let telemetry = inspect_telemetry_fixture::observation(inspect.telemetry);
        // The Machine's own record, which a role change reaches before its replicated row.
        let record = self
            .listed_machines()
            .into_iter()
            .find(|observed| observed.machine.id == machine_id)
            .map(|observed| observed.machine);
        reply(MachineDetails {
            devices: Vec::new(),
            removed_keys: Vec::new(),
            removed_grants: Vec::new(),
            id: machine_id,
            phase: LocalMachinePhase::Participating,
            machine: record,
            public_key: WireGuardPublicKey([0; 32]),
            advertised_endpoints: Vec::new(),
            rtts: Vec::new(),
            passkeys: Vec::new(),
            management_clients: Vec::new(),
            telemetry,
            storage: self.machines.first().and_then(|machine| machine.storage),
            upgrade: None,
            token: None,
            sealing: self.sealing,
            founding: Default::default(),
            grants: Vec::new(),
        })
    }
    async fn enroll(
        &self,
        _request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        self.record_mutation();
        unused()
    }
    async fn register(
        &self,
        _request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        self.record_mutation();
        unused()
    }
    async fn set_management_client(
        &self,
        _request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        self.record_mutation();
        unused()
    }
    async fn inspect_container(
        &self,
        request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        let RpcRequestBody::InspectContainer(inspect) =
            request.into_inner().decode_request().unwrap().body
        else {
            return Err(Status::invalid_argument("expected inspect_container"));
        };
        if let Some(error) = &self.inspect_error {
            return reply(error.clone());
        }
        if self.uninspectable.contains(&inspect.container_id) {
            return Err(Status::not_found("no such container"));
        }
        if self.stalled_inspects.contains(&inspect.container_id) {
            return Err(Status::deadline_exceeded("docker did not answer"));
        }
        let service = self.identity(&inspect.container_id);
        let listed = self
            .listed_containers
            .lock()
            .unwrap()
            .iter()
            .find(|listed| listed.container_id == inspect.container_id)
            .map(|listed| listed.resolved_spec.clone());
        let spec = listed.unwrap_or_else(|| {
            spec(service.name.as_str())
                .to_resolved(
                    ServiceId::random(),
                    ResolvedUpdateConfig {
                        order: UpdateOrder::StartFirst,
                        monitor_millis: None,
                        snapshot_before_start: Vec::new(),
                    },
                )
                .expect("volume graph is scoped")
        });
        reply(ContainerDetails {
            image_id: None,
            last_check: None,
            run: None,
            environment: Some(BTreeMap::from([
                ("TOKEN".into(), "live-only-sentinel".into()),
                ("PLAIN".into(), "from-docker".into()),
            ])),
            container: ployz_core::ContainerObservation::try_from(
                ployz_core::ContainerObservationParts {
                    rotation: Some(self.rotation(&inspect.container_id)),
                    r#gen: None,
                    container_id: inspect.container_id,
                    display_name: "web-1".into(),
                    created_at_unix_nanos: 0,
                    machine_id: self.here().unwrap_or_else(MachineId::random),
                    namespace: service.namespace,
                    kind: ContainerKind::ServiceContainer,
                    runtime: if self.exits_after_start
                        && self
                            .slots
                            .lock()
                            .unwrap()
                            .values()
                            .any(|created| *created == inspect.container_id)
                    {
                        ContainerRuntimeObservation::Exited { code: 1 }
                    } else {
                        self.current_runtime()
                    },
                    effective_healthcheck: self.effective_healthcheck.clone(),
                    resolved_spec: spec,
                    address: None,
                    labels: BTreeMap::new(),
                    stopped: false,
                    run: None,
                    log_driver: None,
                    admission: None,
                    handed_off: None,
                    replaced_by: None,
                },
            )
            .unwrap(),
            last_exit_code: matches!(self.runtime, ContainerRuntimeObservation::Restarting)
                .then_some(1),
            leaving: false,
        })
    }
    async fn remove_volume(
        &self,
        request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        self.record_mutation();
        let machine_id = self.here().ok_or_else(lists_no_machine)?;
        let RpcRequestBody::RemoveVolume(remove) =
            request.into_inner().decode_request().unwrap().body
        else {
            return Err(Status::invalid_argument("expected remove_volume"));
        };
        self.volumes
            .lock()
            .unwrap()
            .retain(|volume| volume.id.machine_id != machine_id || volume.id.name != remove.name);
        reply(ployz_core::VolumeRemoved {})
    }
    async fn check_container(
        &self,
        _request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        reply(ployz_core::ContainerAdmitted {})
    }

    async fn admitted_versions(
        &self,
        request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        let RpcRequestBody::AdmittedVersions(asked) =
            request.into_inner().decode_request().unwrap().body
        else {
            return Err(Status::invalid_argument("expected admitted_versions"));
        };
        let admitted = (asked.versions.iter())
            .map(|asked| {
                let receipt = *self.admissions.get(&asked.version)?;
                Some(ployz_core::SessionAdmitted {
                    at: ployz_core::authority::Timestamp::now(),
                    receipt,
                })
            })
            .collect();
        reply(ployz_core::VersionsAdmitted {
            admitted,
            trust: None,
        })
    }

    async fn ensure_container(
        &self,
        request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        self.record_mutation();
        let machine_id = self.here().ok_or_else(lists_no_machine)?;
        let RpcRequestBody::EnsureContainer(ensure) =
            request.into_inner().decode_request().unwrap().body
        else {
            return Err(Status::invalid_argument("expected ensure_container"));
        };
        let want = ensure.want.clone();
        let mut verified = None;
        if let ployz_core::ContainerWant::Running {
            container: RunTarget::New(new),
            ..
        } = &want
        {
            self.presented.lock().unwrap().push(ensure.versions.clone());
            match self.check_rule(ensure.rule.as_deref(), new.registry_login.as_ref()) {
                Ok(issued) => verified = issued,
                Err(refusal) => return reply(refusal),
            }
        }
        let settled = matches!(
            &want,
            ployz_core::ContainerWant::Running { container: RunTarget::New(new), .. }
                if new.answer == AnswerWhen::Settled
        );
        let turned = async |container_id: ContainerId| {
            self.turn(machine_id, container_id, resolved(spec("web")), &want)
                .await
        };
        let (now, turned_health) = match ensure.want {
            ployz_core::ContainerWant::Running {
                container: RunTarget::New(new),
                ..
            } => {
                if !new.image_prepared {
                    self.creation_pulls.fetch_add(1, Ordering::SeqCst);
                    if self.pull_failures.contains(&machine_id) {
                        return reply(self.pull_failure.clone());
                    }
                }
                if let Some(error) = &self.create_volume_error {
                    return reply(error.clone());
                }
                if let Some(error) = &self.create_volume_verification_error {
                    let mut error = error.clone();
                    error.message = format!(
                        "Docker Volume was created but could not be verified: {}",
                        error.message
                    );
                    return reply(error);
                }
                let key = new.slot.creation_key.as_str().to_owned();
                let existing = self.slots.lock().unwrap().get(&key).copied();
                let container_id = match existing {
                    Some(container_id) => container_id,
                    None => {
                        self.created_namespaces
                            .lock()
                            .unwrap()
                            .push(new.slot.namespace.clone());
                        self.created_specs
                            .lock()
                            .unwrap()
                            .push(new.resolved_spec.clone());
                        let n = self.containers.fetch_add(1, Ordering::SeqCst) + 1;
                        let container_id = ContainerId::parse(format!("{n:064x}")).unwrap();
                        self.slots.lock().unwrap().insert(key, container_id);
                        self.rotations.lock().unwrap().insert(
                            container_id,
                            Rotated {
                                service: QualifiedService::new(
                                    new.slot.namespace.clone(),
                                    new.resolved_spec.name.clone(),
                                ),
                                rotation: CopyRotation::Pending,
                            },
                        );
                        container_id
                    }
                };
                if let Some(error) = self.start_error(machine_id) {
                    self.rival_starts(machine_id);
                    return reply(error.clone());
                }
                let mut observed = self.observed(machine_id, container_id, new.resolved_spec);
                observed
                    .try_update(|parts| {
                        parts.namespace = new.slot.namespace.clone();
                        if let Some(deploy) = &new.deployment_id {
                            parts
                                .labels
                                .insert("ployz.deployment.id".into(), deploy.to_string());
                        }
                    })
                    .unwrap();
                if self.lists_created && existing.is_none() {
                    self.listed_containers
                        .lock()
                        .unwrap()
                        .push(observed.clone());
                }
                (ContainerNow::Present(observed), None)
            }
            ployz_core::ContainerWant::Running {
                container: RunTarget::Existing(locator),
                ..
            } => {
                if let Some(error) = self.start_error(machine_id) {
                    return reply(error.clone());
                }
                let container_id = self.located(&locator)?;
                match turned(container_id).await {
                    Ok(health) => (
                        ContainerNow::Present(self.observed(
                            machine_id,
                            container_id,
                            resolved(spec("web")),
                        )),
                        health,
                    ),
                    Err(answer) => return reply(answer),
                }
            }
            ployz_core::ContainerWant::Stopped { container, .. }
            | ployz_core::ContainerWant::Out { container, .. }
            | ployz_core::ContainerWant::Held { container, .. } => {
                let container_id = self.located(&container)?;
                if let Err(answer) = turned(container_id).await {
                    return reply(answer);
                }
                (
                    ContainerNow::Present(self.observed(
                        machine_id,
                        container_id,
                        resolved(spec("web")),
                    )),
                    None,
                )
            }
            ployz_core::ContainerWant::Gone { container, .. } => {
                self.removal_waits.notify_one();
                if let Some(released) = &self.removal_release {
                    let _ = released.subscribe().wait_for(|released| *released).await;
                }
                if let Some(refusal) = &self.removal_refusal {
                    return reply(refusal.clone());
                }
                if let Ok(container_id) = self.located(&container) {
                    if let Err(answer) = turned(container_id).await {
                        return reply(answer);
                    }
                    self.removed.lock().unwrap().insert(container_id);
                    if self.lists_created {
                        self.listed_containers
                            .lock()
                            .unwrap()
                            .retain(|listed| listed.container_id != container_id);
                    }
                    self.rival_starts(machine_id);
                }
                (ContainerNow::Absent { of: container }, None)
            }
        };
        let health = if settled {
            Some(self.settle().await)
        } else {
            turned_health
        };
        reply(EnsuredContainer::Ensured {
            now,
            health,
            verified,
            rotation_written: false,
        })
    }
    async fn exec(
        &self,
        request: Request<Streaming<OpaquePayload>>,
    ) -> Result<Response<FakeStream>, Status> {
        self.record_mutation();
        let Some(code) = self.exec_exit else {
            return unused();
        };
        let (sender, receiver) = tokio::sync::mpsc::channel(2);
        for frame in [
            ExecResponseFrame::ExecId("test-exec".into()),
            ExecResponseFrame::Exit(code),
        ] {
            sender.send(Ok(frame.encode().unwrap())).await.unwrap();
        }
        tokio::spawn(async move {
            let mut requests = request.into_inner();
            while let Ok(Some(_)) = requests.message().await {}
            drop(sender);
        });
        Ok(Response::new(Box::pin(
            tokio_stream::wrappers::ReceiverStream::new(receiver),
        )))
    }
    /// Docker holds `line 1`..`line 10`, then a line printing its env's PLAIN and one
    /// leaking its TOKEN. A Service-wide read interleaves Containers `d..d` (odd lines)
    /// and `c..c` (even lines).
    async fn tail_logs(
        &self,
        request: Request<OpaquePayload>,
    ) -> Result<Response<FakeStream>, Status> {
        let machine_id = self.here().ok_or_else(lists_no_machine)?;
        let RpcRequestBody::TailLogs(tail) = request.into_inner().decode_request().unwrap().body
        else {
            return Err(Status::invalid_argument("expected tail_logs"));
        };
        let ployz_core::LiveLogTarget::Container(id) = tail.target else {
            return unused();
        };
        let other = ContainerId::parse("d".repeat(64)).unwrap();
        let mut stored = (1..=12_i64)
            .filter(|n| (id == other) == (n % 2 == 1))
            .map(|n| {
                let text = match n {
                    11 => "plain from-docker".to_owned(),
                    12 => "token=live-only-sentinel".to_owned(),
                    _ => format!("line {n}"),
                };
                (n, text)
            })
            .collect::<Vec<_>>();
        let keep = usize::try_from(tail.options.tail).unwrap_or(stored.len());
        stored.drain(..stored.len().saturating_sub(keep));
        let metadata = ployz_core::LogMetadata {
            origin: ployz_core::LogOrigin::Service {
                service_id: ServiceId::random(),
                service_name: ployz_core::ServiceName::parse("web").unwrap(),
                container_id: id,
                hook: None,
            },
            machine_id,
            machine_name: MachineName::parse("one").unwrap(),
        };
        let frames = stored
            .into_iter()
            .map(|(ts, text)| {
                ployz_core::LogEntry {
                    metadata: metadata.clone(),
                    timestamp_unix_nanos: ts,
                    body: ployz_core::LogBody::Stdout(format!("{text}\n").into_bytes()),
                }
                .encode()
                .unwrap()
            })
            .collect::<Vec<_>>();
        Ok(Response::new(Box::pin(tokio_stream::iter(
            frames.into_iter().map(Ok),
        ))))
    }
    async fn list_images(
        &self,
        _request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        let machine = self.here().ok_or_else(lists_no_machine)?;
        let images = self
            .builds
            .as_ref()
            .map(|builds| {
                builds.listed.lock().unwrap().push(machine);
                builds.images(machine)
            })
            .unwrap_or(MachineImages {
                containerd_store: self.builds.is_some(),
                images: Vec::new(),
                docker_root: None,
            });
        reply(images)
    }
    async fn ensure_image_ingest(
        &self,
        _request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        if let Some(builds) = &self.builds {
            let machine = self.here().ok_or_else(lists_no_machine)?;
            let machine = self
                .machines
                .iter()
                .find(|observed| observed.machine.id == machine)
                .unwrap();
            return reply(builds.open(&machine.machine));
        }
        self.record_mutation();
        unused()
    }
    async fn mint_build_grant(
        &self,
        _request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        if !self.grants {
            return unused();
        }
        self.record_mutation();
        if let Some(refusal) = self.mint_refusal.clone() {
            return reply(refusal);
        }
        let grant = ployz_core::BuildGrant::new(
            ployz_core::ManagementIdentity::from_bytes([1; 32]),
            [2; 32],
        );
        reply(ployz_core::BuildGrantMinted {
            id: ployz_core::BuildGrantId::parse("d".repeat(64)).unwrap(),
            key: ployz_core::MintedKey::Grant { grant },
            expires_in_seconds: 600,
        })
    }
    async fn inspect_build_grant(
        &self,
        _request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        if !self.grants {
            return unused();
        }
        reply(ployz_core::BuildGrantInspected {
            pushed: None,
            expires_in_seconds: 600,
        })
    }
    /// The holder then Caddy, each created once per Machine and running as Containers
    /// here run. A start error fails the holder's stage, as a taken port does.
    async fn set_ingress_doors(
        &self,
        request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        self.record_mutation();
        let machine_id = self.here().ok_or_else(lists_no_machine)?;
        let RpcRequestBody::SetIngressDoors(doors) =
            request.into_inner().decode_request().unwrap().body
        else {
            return Err(Status::invalid_argument("expected set_ingress_doors"));
        };
        if let Some(error) = self.start_error(machine_id) {
            self.rival_starts(machine_id);
            return reply(ployz_core::IngressDoorsSet {
                failure: Some(ployz_core::IngressDoorsFailure {
                    stage: ployz_core::IngressStage::Holder,
                    error: error.clone(),
                }),
                ..Default::default()
            });
        }
        let mut set = ployz_core::IngressDoorsSet::default();
        for (identity, spec) in [
            (
                QualifiedService::system_ingress_holder(),
                ployz_core::holder_service_spec("pause:test", ployz_core::IngressPorts::Public),
            ),
            (
                QualifiedService::system_ingress(),
                ployz_core::caddy_service_spec("caddy:test"),
            ),
        ] {
            let key = format!("doors:{machine_id}:{identity}");
            let existing = self.slots.lock().unwrap().get(&key).copied();
            let container_id = existing.unwrap_or_else(|| {
                let n = self.containers.fetch_add(1, Ordering::SeqCst) + 1;
                let container_id = ContainerId::parse(format!("{n:064x}")).unwrap();
                self.slots.lock().unwrap().insert(key, container_id);
                container_id
            });
            let resolved_spec = spec
                .to_resolved(doors.proxy_service, ResolvedUpdateConfig::default())
                .expect("door mounts are scoped");
            let mut now = self.observed(machine_id, container_id, resolved_spec);
            now.try_update(|parts| parts.namespace = identity.namespace.clone())
                .unwrap();
            if self.lists_created && existing.is_none() {
                self.listed_containers.lock().unwrap().push(now.clone());
            }
            let outcome = Some(ployz_core::DoorOutcome {
                now,
                change: if existing.is_some() {
                    ployz_core::DoorChange::Unchanged
                } else {
                    ployz_core::DoorChange::Created
                },
            });
            if identity == QualifiedService::system_ingress() {
                set.proxy = outcome;
            } else {
                set.holder = outcome;
            }
        }
        reply(set)
    }
    async fn read_live_routes(
        &self,
        request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        let RpcRequestBody::ReadLiveRoutes(read) =
            request.into_inner().decode_request().unwrap().body
        else {
            panic!("expected a live routes read");
        };
        reply(ployz_testkit::fake_machine::live_routes(
            &read.questions,
            true,
            |service| self.routes(service),
        ))
    }
    async fn read_routed_addresses(
        &self,
        _request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        unused()
    }
    async fn read_routed_copies(
        &self,
        _request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        unused()
    }
    async fn prune_images(
        &self,
        _request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        if self.builds.is_none() {
            return unused();
        }
        reply(ployz_core::ImagesRemoved::default())
    }
    async fn pull_image(
        &self,
        request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        let machine = self.here().ok_or_else(lists_no_machine)?;
        let RpcRequestBody::PullImage(pull) = request.into_inner().decode_request().unwrap().body
        else {
            return Err(Status::invalid_argument("expected pull_image"));
        };
        let held = pull.policy != ployz_core::PullPolicy::Always
            && self.builds.as_ref().is_some_and(|builds| {
                let content = ployz_core::ImageRef::new(&pull.image).content_text();
                builds
                    .images(machine)
                    .images
                    .iter()
                    .any(|summary| Some(summary.id.as_str()) == content)
            });
        if self.pull_failures.contains(&machine) && !held {
            return reply(self.pull_failure.clone());
        }
        self.image_pulls.lock().unwrap().push(ImagePullCall {
            machine,
            image: pull.image,
            policy: pull.policy,
            mutations_before: self.mutating_rpcs.load(Ordering::SeqCst),
        });
        reply(ployz_core::ImagePulled::default())
    }
    async fn await_peer_pull_sent(
        &self,
        _request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        let machine = self.here().ok_or_else(lists_no_machine)?;
        let reports = self
            .builds
            .as_ref()
            .is_some_and(|builds| builds.reports_sent.lock().unwrap().contains(&machine));
        if !reports {
            return Err(Status::unimplemented(
                "ployz.image.pull-from-machine.sent.v1",
            ));
        }
        reply(ployz_core::PeerPullSent::Sent)
    }
    async fn pull_image_from_machine(
        &self,
        request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        if let Some(builds) = &self.builds {
            let machine = self.here().ok_or_else(lists_no_machine)?;
            let RpcRequestBody::PullImageFromMachine(pull) =
                request.into_inner().decode_request().unwrap().body
            else {
                panic!("expected peer pull");
            };
            let gate = builds.pull_gate.lock().unwrap().clone();
            if let Some(gate) = gate {
                gate.wait().await;
            }
            let hold = builds.pull_holds.lock().unwrap().get(&machine).cloned();
            if let Some(hold) = hold {
                hold.notified().await;
            }
            return reply(builds.pull(machine, pull));
        }
        self.record_mutation();
        unused()
    }
    async fn publish_certificate_material(
        &self,
        _request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        self.record_mutation();
        unused()
    }
    async fn update_machine(
        &self,
        request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        self.record_mutation();
        let machine_id = self.here().ok_or_else(lists_no_machine)?;
        if self.silent_updates.contains(&machine_id) {
            std::future::pending::<()>().await;
        }
        let RpcRequestBody::UpdateMachine(update) =
            request.into_inner().decode_request().unwrap().body
        else {
            return Err(Status::invalid_argument("expected update_machine"));
        };
        if let Some(role) = update.update.accepts_ingress {
            if let (false, Some(refusal)) = (role, &self.role_off_refusal) {
                return reply(refusal.clone());
            }
            self.ingress_roles.lock().unwrap().insert(machine_id, role);
        }
        let machine = self
            .listed_machines()
            .into_iter()
            .find(|observed| observed.machine.id == machine_id)
            .ok_or_else(|| Status::not_found("no such Machine"))?
            .machine;
        reply(ployz_core::MachineUpdated { machine })
    }
    async fn leave(
        &self,
        _request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        self.record_mutation();
        unused()
    }
    async fn forget(
        &self,
        _request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        self.record_mutation();
        unused()
    }
}

pub(super) async fn connected(
    service: DeployService,
) -> (
    Client,
    tokio::task::JoinHandle<Result<(), tonic::transport::Error>>,
) {
    let (fleet, server) = serve_fleet(service).await;
    let client = connect_selected_with(
        SelectedConnections {
            source: ConnectionSource::Direct,
            connections: vec![Connection::tcp(fleet.entry)],
        },
        Arc::new(SystemConnector::default()),
    )
    .await
    .unwrap()
    .with_routes(ployz::cluster::Routes::chosen(fleet.routes(), false));
    (client, server)
}

/// The entry's address. Every other listed Machine also listens on a socket of its own,
/// stopped with the entry's handle.
pub(super) async fn listening(
    service: DeployService,
) -> (
    std::net::SocketAddr,
    tokio::task::JoinHandle<Result<(), tonic::transport::Error>>,
) {
    let (fleet, server) = serve_fleet(service).await;
    (fleet.entry, server)
}

/// The entry, the first listed Machine, and each other listed Machine on a socket of its
/// own, answering only as itself, so a call to a Server goes over that Server's connection.
pub(super) struct Fleet {
    pub(super) entry: std::net::SocketAddr,
    entry_id: Option<MachineId>,
    /// Each listed Machine's own socket, in listed order, the entry's left out.
    pub(super) servers: Vec<(MachineId, std::net::SocketAddr)>,
}

impl Fleet {
    /// A route to each Server's own socket, named by the Machine that answers there.
    pub(super) fn routes(&self) -> Vec<Connection> {
        self.servers
            .iter()
            .map(|(machine, address)| Connection::tcp(*address).with_machine_id(*machine))
            .collect()
    }

    /// The entry's connection, then each Server's own route, as Cloud hands them over.
    pub(super) fn connections(&self) -> Vec<Connection> {
        let entry = Connection::tcp(self.entry);
        let entry = match self.entry_id {
            Some(machine) => entry.with_machine_id(machine),
            None => entry,
        };
        std::iter::once(entry).chain(self.routes()).collect()
    }

    /// Write a Ployz config to `path` whose current context, `lab`, holds the entry's
    /// connection, then each Server's own, every one naming the Machine that answers there.
    pub(super) fn write_config(&self, path: &std::path::Path) {
        let mut text = format!(
            "current_context: lab\ncontexts:\n  lab:\n    connections:\n      - tcp: {}\n",
            self.entry
        );
        if let Some(entry_id) = self.entry_id {
            text.push_str(&format!("        machine_id: {entry_id}\n"));
        }
        for (machine, address) in &self.servers {
            text.push_str(&format!(
                "      - tcp: {address}\n        machine_id: {machine}\n"
            ));
        }
        std::fs::write(path, text).unwrap();
    }
}

/// Serve `service` as its entry and as each other Machine it lists. Aborting the handle
/// stops every socket.
pub(super) async fn serve_fleet(
    service: DeployService,
) -> (
    Fleet,
    tokio::task::JoinHandle<Result<(), tonic::transport::Error>>,
) {
    let entry_id = service.here();
    let mut served = tokio::task::JoinSet::new();
    let (entry, entry_served) = bound(service.clone()).await;
    served.spawn(entry_served);
    let mut servers = Vec::new();
    for observed in &service.machines {
        let id = observed.machine.id;
        if Some(id) == entry_id {
            continue;
        }
        let (address, server) = bound(service.answering_as(id)).await;
        served.spawn(server);
        servers.push((id, address));
    }
    let server = tokio::spawn(async move {
        while let Some(ended) = served.join_next().await {
            ended.expect("a fake Machine's server task panicked")?;
        }
        Ok(())
    });
    (
        Fleet {
            entry,
            entry_id,
            servers,
        },
        server,
    )
}

async fn bound(
    service: DeployService,
) -> (
    std::net::SocketAddr,
    impl Future<Output = Result<(), tonic::transport::Error>> + Send + 'static,
) {
    let tcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = tcp.local_addr().unwrap();
    let server = Server::builder()
        .add_service(MachineRpcServer::new(Fake(service)))
        .serve_with_incoming(TcpListenerStream::new(tcp));
    (address, server)
}

pub(super) fn health_spec(name: &str) -> RequestedServiceSpec {
    serde_json::from_value(serde_json::json!({
        "name": name,
        "mode": { "mode": "replicated", "replicas": 1 },
        "container": {
            "image": "nginx",
            "pull_policy": "always",
            "healthcheck": { "state": "configured", "test": ["CMD", "true"] }
        },
        "update": { "monitor_millis": 60_000 }
    }))
    .unwrap()
}

pub(super) fn spec(name: &str) -> RequestedServiceSpec {
    serde_json::from_value(serde_json::json!({
        "name": name,
        "mode": { "mode": "replicated", "replicas": 1 },
        "container": { "image": "nginx", "pull_policy": "always" }
    }))
    .unwrap()
}

pub(super) fn running_container(
    machine: &MachineObservation,
    spec: &RequestedServiceSpec,
) -> ployz_core::ContainerObservation {
    running_container_in(machine, spec, "app", '1')
}

/// A running Container of `spec` that a Deploy brought In.
pub(super) fn deployed_container(
    machine: &MachineObservation,
    spec: &RequestedServiceSpec,
) -> ployz_core::ContainerObservation {
    let mut container = running_container(machine, spec);
    container
        .try_update(|parts| parts.rotation = Some(ployz_core::CopyRotation::In))
        .unwrap();
    container
}

/// A running Container of `spec` in `namespace`, its ID `id` repeated.
pub(super) fn running_container_in(
    machine: &MachineObservation,
    spec: &RequestedServiceSpec,
    namespace: &str,
    id: char,
) -> ployz_core::ContainerObservation {
    let namespace = Namespace::parse(namespace).unwrap();
    let mut spec = spec.clone();
    spec.set_volume_graph(
        spec.volume_graph()
            .clone()
            .scope_to_namespace(&namespace)
            .unwrap(),
    )
    .unwrap();
    let resolved = spec
        .to_resolved(
            ServiceId::random(),
            ResolvedUpdateConfig {
                order: UpdateOrder::StartFirst,
                monitor_millis: spec.update.monitor_millis,
                snapshot_before_start: Vec::new(),
            },
        )
        .expect("volume graph is scoped");
    ployz_core::ContainerObservation::try_from(ployz_core::ContainerObservationParts {
        rotation: None,
        r#gen: None,
        container_id: ContainerId::parse(id.to_string().repeat(64)).unwrap(),
        display_name: format!("{}-1", spec.name),
        created_at_unix_nanos: 0,
        machine_id: machine.machine.id,
        namespace,
        kind: ContainerKind::ServiceContainer,
        runtime: ContainerRuntimeObservation::Running {
            health: HealthObservation::NotConfigured,
        },
        effective_healthcheck: None,
        resolved_spec: resolved,
        address: None,
        labels: BTreeMap::new(),
        stopped: false,
        run: None,
        log_driver: None,
        handed_off: None,
        admission: None,
        replaced_by: None,
    })
    .unwrap()
}

pub(super) fn add_named_volume(requested: &mut RequestedServiceSpec, name: &str) {
    let reference = ServiceVolumeReference::parse(name).unwrap();
    requested
        .set_volume_graph(
            ServiceVolumeGraph::parse(
                vec![ServiceVolume {
                    reference: reference.clone(),
                    source: ployz_core::RawVolumeSource::Ordinary {
                        name: DockerVolumeName::parse(name).unwrap(),
                        driver: ployz_core::VolumeDriver::parse("local", BTreeMap::new()).unwrap(),
                        labels: Default::default(),
                        birth: None,
                    }
                    .admit()
                    .expect("valid volume declaration"),
                }],
                vec![ServiceMount {
                    volume: reference,
                    target: ContainerPath::parse(format!("/{name}")).unwrap(),
                    read_only: false,
                    no_copy: false,
                    subpath: None,
                }],
            )
            .unwrap(),
        )
        .unwrap();
}

pub(super) fn skip_health() -> PlanOptions {
    PlanOptions {
        skip_health_monitor: true,
        ..PlanOptions::default()
    }
}

pub(super) fn machine(hex: char, name: &str) -> MachineObservation {
    MachineObservation::new(
        Machine {
            labels: Default::default(),
            accepts_builds: true,
            accepts_services: true,
            // An ingress Machine makes every deploy set its Ingress Proxy, which tests of
            // other work don't want in their counts.
            accepts_ingress: false,
            id: MachineId::parse(hex.to_string().repeat(32)).unwrap(),
            name: MachineName::parse(name).unwrap(),
            subnet: format!("10.210.{}.0/24", hex.to_digit(16).unwrap())
                .parse()
                .unwrap(),
            public_key: WireGuardPublicKey([hex as u8; 32]),
            waypost_key: ployz_core::WaypostPublicKey([8; 32]),
            public_ip: None,
            advertised_endpoints: Vec::<AdvertisedEndpoint>::new(),
            runtime: Default::default(),
            join_approval: None,
            build_concurrency: None,
        },
        MembershipObservation::Up,
    )
}
