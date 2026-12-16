//! Fake enroll HTTP and Machine RPC for membership join tests.

use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

use ployz_core::{
    AdvertisedEndpoint, ClusterNamed, ContainerDetails, ContainerId, ContainerKind, ContainerList,
    ContainerLocator, ContainerNow, ContainerObservation, ContainerRuntimeObservation,
    ContainerWant, ContractDescription, CopyRotation, CreationKey, DESCRIBE_CONTRACT_CAPABILITY,
    ENROLL_FOR_RECOVERY_CAPABILITY, EnrollAs, EnrollRequest, Enrolled, EnsuredContainer,
    HealthObservation, Left, LeftPhase, LocalMachinePhase, Machine, MachineDetails, MachineId,
    MachineImages, MachineList, MachineName, MachineNow, MachineObservation, MachineToken,
    MembershipObservation, NewContainer, OpaquePayload, PROTOCOL_MAJOR, RecoverySeed, Registered,
    RpcError, RpcRequestBody, RunRotation, RunTarget, SET_CLUSTER_NAME_CAPABILITY,
    SealingKeyBackup, SealingKeyWrapped, SealingPublicKey, SetManagementClientResponse,
    VolumeInventory, WRAP_SEALING_KEY_CAPABILITY, WireGuardPublicKey,
};

pub fn fake_wrapped() -> SealingKeyWrapped {
    SealingKeyWrapped {
        public_key: SealingPublicKey::from_bytes([7; 32]),
        backup: SealingKeyBackup::from_bytes(b"wrapped sealing key".to_vec()),
    }
}

/// The Management Capability the fake daemon mints for any Management Client Set.
pub fn fixture_capability() -> ployz_core::ManagementCapability {
    ployz_core::ManagementCapability::new(
        ployz_core::ManagementIdentity::from_bytes([0xa1; 32]),
        [0xb2; 32],
    )
}
use ployz_testkit::fake_machine::{FakeMachine, reply, unused};
use tonic::{Request, Response, Status};

#[path = "enroll_http.rs"]
mod enroll_http;
#[path = "servers.rs"]
mod servers;
use crate::support::inspect_telemetry as inspect_telemetry_fixture;

pub use enroll_http::{CallbackReply, EnrollListen, EventLog, ReportReply};
pub use servers::{
    DEVICE_SEED, cli, device_cli, serve_access, serve_local_machine, serve_machine,
    serve_restarting_machine, signed_in_join,
};

pub const TOKEN: &str = "pmet_test";

/// A file holding [`TOKEN`], for `--token-file`.
pub fn token_file() -> &'static str {
    static FILE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    FILE.get_or_init(|| {
        // One file per test process: nextest runs tests in parallel processes, and a
        // shared file read mid-rewrite is empty.
        let path = format!(
            "{}/cloud-init-enroll-token-{}",
            env!("CARGO_TARGET_TMPDIR"),
            std::process::id()
        );
        std::fs::write(&path, format!("{TOKEN}\n")).unwrap();
        path
    })
}
pub const PAIRING: &str = "pairing-secret";
pub const RESET_PUBLIC_KEY: WireGuardPublicKey = WireGuardPublicKey([0xff; 32]);

fn consume_transient_failure(remaining: &AtomicUsize) -> bool {
    remaining
        .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |remaining| {
            remaining.checked_sub(1)
        })
        .is_ok()
}

/// The Founder half of an Enroll the fake daemon applied.
#[derive(Clone, Debug, PartialEq)]
pub struct FounderEnroll {
    pub initial_policy: ployz_core::InitialMachinePolicy,
    pub name: MachineName,
    pub cluster_network: ipnet::Ipv4Net,
    pub public_ip: Option<std::net::IpAddr>,
    pub advertised_endpoints: Vec<AdvertisedEndpoint>,
    pub wireguard_mtu: Option<u32>,
    pub pinned: ployz_core::PinnedAddresses,
    pub grant: Option<ployz_core::FoundingGrant>,
}

/// The Member half of an Enroll the fake daemon applied.
#[derive(Clone, Debug)]
pub struct MemberEnroll {
    pub registration: Registered,
    pub pin: Option<ployz_core::JoinPin>,
    pub pinned: ployz_core::PinnedAddresses,
}

#[derive(Clone)]
pub struct JoinDaemon {
    initial_phase: LocalMachinePhase,
    inner: Arc<JoinInner>,
    peers: Vec<Machine>,
}

struct JoinInner {
    registration: Registered,
    current_machine: Mutex<Machine>,
    public_key: Mutex<WireGuardPublicKey>,
    daemon_version: Mutex<String>,
    joined: AtomicBool,
    /// How this daemon reports its Machine came to its Cluster.
    founding: Mutex<ployz_core::Founding>,
    enrolled: Mutex<Option<(EnrollRequest, WireGuardPublicKey)>>,
    join_request: Mutex<Option<MemberEnroll>>,
    join_attempts: AtomicUsize,
    lose_lifecycle_reply: AtomicBool,
    predates_confirmation: AtomicBool,
    initialize_requests: Mutex<Vec<FounderEnroll>>,
    register_request: Mutex<Option<ployz_core::RegisterRequest>>,
    lose_initialize_reply: AtomicBool,
    startup_inspect_failures: AtomicUsize,
    replace_identity_on_initialize: AtomicBool,
    cloud_managed: AtomicBool,
    set_management_client_attempts: AtomicUsize,
    transient_set_management_client_failures: AtomicUsize,
    events: Mutex<EventLog>,
    revoked_on_publication: Mutex<Option<EventLog>>,
    resets: AtomicUsize,
    containers: Mutex<Vec<ContainerObservation>>,
    create_attempts: AtomicUsize,
    transient_create_failures: AtomicUsize,
    ensure_requests: Mutex<Vec<NewContainer>>,
    door_requests: Mutex<Vec<ployz_core::SetIngressDoorsRequest>>,
    keys: Mutex<BTreeMap<CreationKey, ContainerId>>,
    ensure_attempts: AtomicUsize,
    transient_ensure_failures: AtomicUsize,
    target_inspect_attempts: AtomicUsize,
    transient_target_inspect_failures: AtomicUsize,
    fail_ensure: AtomicBool,
    fail_target_inspect: AtomicBool,
    /// Answers its own Container list as unreachable.
    fail_list: AtomicBool,
    /// Whether catch-up has listed this joined Server's Containers, which it does before it
    /// reads the Server's role.
    listed_since_join: AtomicBool,
    assigned_membership: Mutex<MembershipObservation>,
    own_id: Mutex<Option<MachineId>>,
    recovery_rpcs: AtomicBool,
    recovery_seeds: Mutex<Vec<RecoverySeed>>,
    wrap_calls: AtomicUsize,
    refuses_unsigned_joins: AtomicBool,
    /// Claims `join-trust.v1` and takes the restrictions a confirmation answers with.
    takes_restrictions: AtomicBool,
    /// Restarts as a real daemon does after it enrolls: the first call after the enroll
    /// finds every connection open before it closed.
    restarts_after_enroll: AtomicBool,
    restart_pending: AtomicBool,
    restarts: tokio::sync::watch::Sender<u64>,
    restrictions_taken: AtomicUsize,
}

impl JoinDaemon {
    pub fn with_peers(mut self, peers: Vec<Machine>) -> Self {
        self.peers = peers;
        self
    }

    pub fn new(registration: Registered) -> Self {
        Self {
            initial_phase: LocalMachinePhase::Uninitialized,
            peers: Vec::new(),
            inner: Arc::new(JoinInner {
                public_key: Mutex::new(registration.assigned_machine.public_key),
                current_machine: Mutex::new(registration.assigned_machine.clone()),
                registration,
                daemon_version: Mutex::new(env!("CARGO_PKG_VERSION").into()),
                joined: AtomicBool::new(false),
                founding: Mutex::new(ployz_core::Founding::Unrecorded),
                enrolled: Mutex::new(None),
                join_request: Mutex::new(None),
                join_attempts: AtomicUsize::new(0),
                lose_lifecycle_reply: AtomicBool::new(false),
                predates_confirmation: AtomicBool::new(false),
                initialize_requests: Mutex::new(Vec::new()),
                register_request: Mutex::new(None),
                lose_initialize_reply: AtomicBool::new(false),
                startup_inspect_failures: AtomicUsize::new(0),
                replace_identity_on_initialize: AtomicBool::new(false),
                cloud_managed: AtomicBool::new(false),
                set_management_client_attempts: AtomicUsize::new(0),
                transient_set_management_client_failures: AtomicUsize::new(0),
                events: Mutex::new(EventLog::default()),
                revoked_on_publication: Mutex::new(None),
                resets: AtomicUsize::new(0),
                containers: Mutex::new(Vec::new()),
                create_attempts: AtomicUsize::new(0),
                transient_create_failures: AtomicUsize::new(0),
                ensure_requests: Mutex::new(Vec::new()),
                door_requests: Mutex::new(Vec::new()),
                keys: Mutex::new(BTreeMap::new()),
                ensure_attempts: AtomicUsize::new(0),
                transient_ensure_failures: AtomicUsize::new(0),
                target_inspect_attempts: AtomicUsize::new(0),
                transient_target_inspect_failures: AtomicUsize::new(0),
                fail_ensure: AtomicBool::new(false),
                fail_target_inspect: AtomicBool::new(false),
                fail_list: AtomicBool::new(false),
                listed_since_join: AtomicBool::new(false),
                assigned_membership: Mutex::new(MembershipObservation::Up),
                own_id: Mutex::new(None),
                recovery_rpcs: AtomicBool::new(false),
                recovery_seeds: Mutex::new(Vec::new()),
                wrap_calls: AtomicUsize::new(0),
                refuses_unsigned_joins: AtomicBool::new(false),
                takes_restrictions: AtomicBool::new(false),
                restarts_after_enroll: AtomicBool::new(false),
                restart_pending: AtomicBool::new(false),
                restarts: tokio::sync::watch::Sender::new(0),
                restrictions_taken: AtomicUsize::new(0),
            }),
        }
    }

    pub fn join_request(&self) -> MemberEnroll {
        self.inner
            .join_request
            .lock()
            .unwrap()
            .clone()
            .expect("Join was called")
    }

    pub fn set_daemon_version(&self, version: &str) {
        *self.inner.daemon_version.lock().unwrap() = version.into();
    }

    pub fn initialize_request(&self) -> FounderEnroll {
        self.initialize_requests()
            .last()
            .cloned()
            .expect("Initialize was called")
    }

    pub fn initialize_requests(&self) -> Vec<FounderEnroll> {
        self.inner.initialize_requests.lock().unwrap().clone()
    }

    pub fn registered(&self) -> bool {
        self.inner.register_request.lock().unwrap().is_some()
    }

    pub fn register_request(&self) -> ployz_core::RegisterRequest {
        self.inner
            .register_request
            .lock()
            .unwrap()
            .clone()
            .expect("Register was called")
    }

    pub fn reset_count(&self) -> usize {
        self.inner.resets.load(Ordering::SeqCst)
    }

    pub fn public_key(&self) -> WireGuardPublicKey {
        *self.inner.public_key.lock().unwrap()
    }

    pub fn founder_tail_attempts(&self) -> [usize; 2] {
        [
            self.inner.create_attempts.load(Ordering::SeqCst),
            self.inner
                .set_management_client_attempts
                .load(Ordering::SeqCst),
        ]
    }

    pub fn with_containers(self, containers: Vec<ContainerObservation>) -> Self {
        *self.inner.containers.lock().unwrap() = containers;
        self
    }

    pub fn containers(&self) -> Vec<ContainerObservation> {
        self.inner.containers.lock().unwrap().clone()
    }

    pub fn revoked_on_publication(self, events: EventLog) -> Self {
        *self.inner.revoked_on_publication.lock().unwrap() = Some(events);
        self
    }

    /// A Server that already participates as its assigned Machine, as a forgotten one does.
    pub fn participating(self) -> Self {
        self.inner.joined.store(true, Ordering::SeqCst);
        self
    }

    pub fn joining(mut self) -> Self {
        self.initial_phase = LocalMachinePhase::Joining;
        self
    }

    /// Report `founding` for the Machine, as a daemon that kept it does.
    pub fn founded(self, founding: ployz_core::Founding) -> Self {
        *self.inner.founding.lock().unwrap() = founding;
        self
    }

    /// A Server still resetting, which Cloud enrolls as the identity it is about to drop.
    pub fn resetting(mut self) -> Self {
        self.initial_phase = LocalMachinePhase::Resetting;
        self
    }

    /// Report `id` as this daemon's own, as an entry Machine other than the one being added does.
    pub fn with_id(self, id: MachineId) -> Self {
        *self.inner.own_id.lock().unwrap() = Some(id);
        self
    }

    /// The Machine this daemon describes itself as: the one it holds, which a join replaces
    /// with the Machine Cloud assigned.
    fn id(&self) -> MachineId {
        self.inner
            .own_id
            .lock()
            .unwrap()
            .unwrap_or_else(|| self.inner.current_machine.lock().unwrap().id)
    }

    /// Answer a member enroll whose registration carries no capsule as ployzd does: refused,
    /// with nothing enrolled.
    pub fn refusing_unsigned_joins(self) -> Self {
        self.inner
            .refuses_unsigned_joins
            .store(true, Ordering::SeqCst);
        self
    }

    pub fn with_events(self, events: EventLog) -> Self {
        *self.inner.events.lock().unwrap() = events;
        self
    }

    pub fn with_recovery_rpcs(self) -> Self {
        self.inner.recovery_rpcs.store(true, Ordering::SeqCst);
        self
    }

    pub fn recovery_seeds(&self) -> Vec<RecoverySeed> {
        self.inner.recovery_seeds.lock().unwrap().clone()
    }

    pub fn wrap_calls(&self) -> usize {
        self.inner.wrap_calls.load(Ordering::SeqCst)
    }

    pub fn lose_lifecycle_reply(self) -> Self {
        self.inner
            .lose_lifecycle_reply
            .store(true, Ordering::SeqCst);
        self
    }

    pub fn replace_identity_on_initialize(self) -> Self {
        self.inner
            .replace_identity_on_initialize
            .store(true, Ordering::SeqCst);
        self
    }

    /// A joiner that claims `join-trust.v1`, so it waits for the restrictions its
    /// confirmation is answered with, and restarts after it enrolls as a real daemon does.
    pub fn taking_restrictions_after_a_restart(self) -> Self {
        self.inner.takes_restrictions.store(true, Ordering::SeqCst);
        self.inner
            .restarts_after_enroll
            .store(true, Ordering::SeqCst);
        self
    }

    /// How many times this joiner took its restrictions.
    pub fn restrictions_taken(&self) -> usize {
        self.inner.restrictions_taken.load(Ordering::SeqCst)
    }

    /// Changes each time the daemon restarts, closing every connection open before it.
    pub fn restarts(&self) -> tokio::sync::watch::Receiver<u64> {
        self.inner.restarts.subscribe()
    }

    /// Restart now if an enroll asked for it: every connection open before closes, and
    /// the call that found the restart never answers.
    async fn restart_if_enrolled(&self) {
        if self.inner.restart_pending.swap(false, Ordering::SeqCst) {
            self.inner
                .restarts
                .send_modify(|generation| *generation += 1);
            std::future::pending::<()>().await;
        }
    }

    /// Answer an approved join as a daemon from before join confirmations: with none.
    pub fn predating_confirmation(self) -> Self {
        self.inner
            .predates_confirmation
            .store(true, Ordering::SeqCst);
        self
    }

    fn confirmation(
        &self,
        enroll: &EnrollRequest,
    ) -> Option<ployz_core::authority::join::JoinConfirmation> {
        match &enroll.role {
            EnrollAs::Member { registration, .. }
                if registration.assigned_machine.join_approval.is_some()
                    && !self.inner.predates_confirmation.load(Ordering::SeqCst) =>
            {
                Some(JOIN_CONFIRMATION)
            }
            EnrollAs::Member { .. } | EnrollAs::Founder { .. } => None,
        }
    }

    pub fn join_attempts(&self) -> usize {
        self.inner.join_attempts.load(Ordering::SeqCst)
    }

    pub fn transient_founder_tail_failures(self, failures: usize) -> Self {
        self.inner
            .lose_initialize_reply
            .store(failures > 0, Ordering::SeqCst);
        self.inner
            .transient_create_failures
            .store(failures, Ordering::SeqCst);
        self.inner
            .transient_set_management_client_failures
            .store(failures, Ordering::SeqCst);
        self
    }

    fn record(&self, event: &'static str) {
        self.inner.events.lock().unwrap().record(event);
    }

    pub fn fail_target_inspect(self) -> Self {
        self.inner.fail_target_inspect.store(true, Ordering::SeqCst);
        self
    }

    pub fn fail_ensure(self) -> Self {
        self.inner.fail_ensure.store(true, Ordering::SeqCst);
        self
    }

    pub fn transient_ensure_failures(self, failures: usize) -> Self {
        self.inner
            .transient_ensure_failures
            .store(failures, Ordering::SeqCst);
        self
    }

    /// Make this many of catch-up's role reads transiently unavailable.
    pub fn transient_target_inspect_failures(self, failures: usize) -> Self {
        self.inner
            .transient_target_inspect_failures
            .store(failures, Ordering::SeqCst);
        self
    }

    /// Answer every Container list as unreachable, as a Server that never answers does.
    pub fn failing_list(self) -> Self {
        self.inner.fail_list.store(true, Ordering::SeqCst);
        self
    }

    /// Set the entry Machine's membership observation for the assigned Machine.
    pub fn with_membership(self, membership: MembershipObservation) -> Self {
        *self.inner.assigned_membership.lock().unwrap() = membership;
        self
    }

    pub fn ensure_requests(&self) -> Vec<NewContainer> {
        self.inner.ensure_requests.lock().unwrap().clone()
    }

    pub fn door_requests(&self) -> Vec<ployz_core::SetIngressDoorsRequest> {
        self.inner.door_requests.lock().unwrap().clone()
    }

    pub fn ensure_attempts(&self) -> usize {
        self.inner.ensure_attempts.load(Ordering::SeqCst)
    }

    /// Count catch-up's reads of this joined Server's role.
    pub fn target_inspect_attempts(&self) -> usize {
        self.inner.target_inspect_attempts.load(Ordering::SeqCst)
    }

    /// Run a new Container once per creation key; a resend of the same key gets the first one.
    /// Only Global slots, whose keys start `global:`, count as ensures.
    #[expect(
        clippy::result_large_err,
        reason = "MachineRpc uses tonic::Status as the error type"
    )]
    fn run_new(&self, new: NewContainer) -> Result<Response<OpaquePayload>, Status> {
        self.inner.create_attempts.fetch_add(1, Ordering::SeqCst);
        if new.slot.creation_key.as_str().starts_with("global:") {
            self.inner.ensure_attempts.fetch_add(1, Ordering::SeqCst);
            if consume_transient_failure(&self.inner.transient_ensure_failures) {
                return Err(Status::unavailable("transient ensure failure"));
            }
            if self.inner.fail_ensure.load(Ordering::SeqCst) {
                return reply(RpcError::unavailable("ensure failed"));
            }
            self.inner.ensure_requests.lock().unwrap().push(new.clone());
            let machine = self.inner.current_machine.lock().unwrap().clone();
            let eligibility = ployz_core::resolved_placement_eligibility(
                &new.resolved_spec,
                &new.slot.namespace,
                &machine,
                None,
            );
            if eligibility != ployz_core::ServicePlacementEligibility::Eligible {
                return reply(RpcError::conflict(
                    "target Global slot is ineligible or unknown",
                ));
            }
        }
        let existing = self
            .inner
            .keys
            .lock()
            .unwrap()
            .get(&new.slot.creation_key)
            .copied();
        let container = match existing {
            Some(container_id) => self.set_running(container_id, &RunRotation::Pending)?,
            None => {
                let mut containers = self.inner.containers.lock().unwrap();
                let n = containers.len() + 1;
                let container_id = ContainerId::parse(format!("{n:064x}")).unwrap();
                let container =
                    ContainerObservation::try_from(ployz_core::ContainerObservationParts {
                        rotation: None,
                        r#gen: None,
                        container_id,
                        display_name: format!("{}-{n}", new.resolved_spec.name),
                        created_at_unix_nanos: n as i64,
                        machine_id: self.inner.registration.assigned_machine.id,
                        namespace: new.slot.namespace,
                        kind: new.slot.kind,
                        runtime: ContainerRuntimeObservation::Running {
                            health: HealthObservation::Healthy,
                        },
                        effective_healthcheck: None,
                        resolved_spec: new.resolved_spec,
                        address: None,
                        labels: Default::default(),
                        stopped: false,
                        run: None,
                        log_driver: None,
                        admission: None,
                        replaced_by: None,
                        handed_off: None,
                    })
                    .unwrap();
                containers.push(container.clone());
                drop(containers);
                self.inner
                    .keys
                    .lock()
                    .unwrap()
                    .insert(new.slot.creation_key, container_id);
                self.record("deploy_ingress");
                container
            }
        };
        if consume_transient_failure(&self.inner.transient_create_failures) {
            return Err(Status::unavailable("lost Ingress container creation reply"));
        }
        ensured(ContainerNow::Present(container))
    }

    #[expect(
        clippy::result_large_err,
        reason = "MachineRpc uses tonic::Status as the error type"
    )]
    fn set_running(
        &self,
        container_id: ContainerId,
        rotation: &RunRotation,
    ) -> Result<ContainerObservation, Status> {
        let mut containers = self.inner.containers.lock().unwrap();
        let container = containers
            .iter_mut()
            .find(|container| container.container_id == container_id)
            .ok_or_else(|| Status::not_found("container not found"))?;
        if !matches!(
            container.runtime,
            ContainerRuntimeObservation::Running { .. }
        ) {
            container
                .try_update(|parts| {
                    parts.runtime = ContainerRuntimeObservation::Running {
                        health: HealthObservation::Healthy,
                    }
                })
                .unwrap();
            self.record("deploy_ingress");
        }
        if matches!(rotation, RunRotation::In { .. }) {
            container
                .try_update(|parts| parts.rotation = Some(CopyRotation::In))
                .unwrap();
        }
        Ok(container.clone())
    }
}

#[expect(
    clippy::result_large_err,
    reason = "MachineRpc uses tonic::Status as the error type"
)]
fn ensured(now: ContainerNow) -> Result<Response<OpaquePayload>, Status> {
    reply(EnsuredContainer::Ensured {
        now,
        health: None,
        verified: None,
        rotation_written: false,
    })
}

#[tonic::async_trait]
impl FakeMachine for JoinDaemon {
    async fn describe_contract(
        &self,
        _request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        let mut capabilities = vec![DESCRIBE_CONTRACT_CAPABILITY, SET_CLUSTER_NAME_CAPABILITY];
        if self.inner.recovery_rpcs.load(Ordering::SeqCst) {
            capabilities.extend([ENROLL_FOR_RECOVERY_CAPABILITY, WRAP_SEALING_KEY_CAPABILITY]);
        }
        reply(ContractDescription {
            attest: None,
            machine_id: self.id(),
            protocol_major: PROTOCOL_MAJOR,
            daemon_version: self.inner.daemon_version.lock().unwrap().clone(),
            capabilities: capabilities
                .into_iter()
                .map(|name| {
                    ployz_core::CapabilityName::parse(name)
                        .expect("catalogued capability names are valid")
                })
                .collect(),
            sealing: None,
        })
    }

    async fn inspect(
        &self,
        request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        if self
            .inner
            .revoked_on_publication
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|events| events.entries().contains(&"publish"))
        {
            return Err(Status::unauthenticated(
                "original management key was revoked",
            ));
        }
        if consume_transient_failure(&self.inner.startup_inspect_failures) {
            return Err(Status::unavailable("first startup is still in progress"));
        }
        let request = request
            .into_inner()
            .decode_request()
            .map_err(|error| Status::invalid_argument(error.to_string()))?;
        let RpcRequestBody::Inspect(inspect) = request.body else {
            return Err(Status::invalid_argument("expected Inspect"));
        };
        let joined = self.inner.joined.load(Ordering::SeqCst);
        // A plain Inspect after catch-up observed this joined Server is it reading the role.
        if self.inner.listed_since_join.load(Ordering::SeqCst)
            && inspect == ployz_core::InspectRequest::default()
        {
            self.inner
                .target_inspect_attempts
                .fetch_add(1, Ordering::SeqCst);
            if self.inner.fail_target_inspect.load(Ordering::SeqCst) {
                return Err(Status::failed_precondition(
                    "target Machine cannot provide capacity",
                ));
            }
            if consume_transient_failure(&self.inner.transient_target_inspect_failures) {
                return Err(Status::unavailable("target Machine is not ready"));
            }
        }
        let telemetry = inspect_telemetry_fixture::observation(inspect.telemetry);
        let sealing = self.inner.current_machine.lock().unwrap().runtime.sealing;
        reply(MachineDetails {
            devices: Vec::new(),
            removed_keys: Vec::new(),
            removed_grants: Vec::new(),
            id: self.id(),
            phase: if joined {
                LocalMachinePhase::Participating
            } else {
                self.initial_phase.clone()
            },
            machine: (joined || self.initial_phase == LocalMachinePhase::Joining)
                .then(|| self.inner.current_machine.lock().unwrap().clone()),
            public_key: self.public_key(),
            advertised_endpoints: self
                .inner
                .registration
                .assigned_machine
                .advertised_endpoints
                .clone(),
            store_version: Default::default(),
            rtts: Vec::new(),
            passkeys: Vec::new(),
            management_clients: self
                .inner
                .cloud_managed
                .load(Ordering::SeqCst)
                .then(|| ployz_core::ManagementClientLabel::parse("cloud").unwrap())
                .into_iter()
                .collect(),
            telemetry,
            storage: None,
            upgrade: None,
            // As the daemon does: a requested public IP or endpoint list replaces discovery.
            token: inspect.token.map(|token| MachineToken {
                id: self.inner.current_machine.lock().unwrap().id,
                waypost_key: ployz_core::WaypostPublicKey([8; 32]),
                public_key: self.public_key(),
                public_ip: match token.public_ip {
                    ployz_core::PublicIpDiscovery::Override(address) => Some(address),
                    ployz_core::PublicIpDiscovery::Auto
                    | ployz_core::PublicIpDiscovery::Disabled => None,
                },
                advertised_endpoints: if inspect.advertised_endpoints.is_empty() {
                    self.inner
                        .registration
                        .assigned_machine
                        .advertised_endpoints
                        .clone()
                } else {
                    inspect.advertised_endpoints.clone()
                },
                runtime: ployz_core::MachineRuntime {
                    daemon_version: self.inner.daemon_version.lock().unwrap().clone(),
                    capabilities: self
                        .inner
                        .takes_restrictions
                        .load(Ordering::SeqCst)
                        .then(|| ployz_core::JOIN_TRUST_CAPABILITY.to_owned())
                        .into_iter()
                        .collect(),
                    ..Default::default()
                },
                memory_total_bytes: None,
                disk_total_bytes: None,
                disk_available_bytes: None,
                first_key: None,
            }),
            sealing,
            founding: *self.inner.founding.lock().unwrap(),
            grants: Vec::new(),
        })
    }

    async fn set_management_client(
        &self,
        request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        self.inner
            .set_management_client_attempts
            .fetch_add(1, Ordering::SeqCst);
        if consume_transient_failure(&self.inner.transient_set_management_client_failures) {
            return Err(Status::unavailable("transient SetManagementClient failure"));
        }
        let decoded = request
            .into_inner()
            .decode_request()
            .map_err(|error| Status::invalid_argument(error.to_string()))?;
        let RpcRequestBody::SetManagementClient(set) = decoded.body else {
            return Err(Status::invalid_argument("expected SetManagementClient"));
        };
        match set {
            ployz_core::SetManagementClientRequest::Set { label } => {
                if label.as_str() != "cloud" {
                    return Err(Status::invalid_argument("enroll must set the cloud slot"));
                }
                self.inner.cloud_managed.store(true, Ordering::SeqCst);
                self.record("set_management_client");
            }
            ployz_core::SetManagementClientRequest::Clear { .. } => {
                self.inner.cloud_managed.store(false, Ordering::SeqCst);
                return reply(SetManagementClientResponse { capability: None });
            }
        }
        reply(SetManagementClientResponse {
            capability: Some(fixture_capability()),
        })
    }

    async fn enroll(
        &self,
        request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        let decoded = request
            .into_inner()
            .decode_request()
            .map_err(|error| Status::invalid_argument(error.to_string()))?;
        let RpcRequestBody::Enroll(enroll) = decoded.body else {
            return Err(Status::invalid_argument("expected Enroll"));
        };
        if let EnrollAs::Member { registration, .. } = &enroll.role
            && registration.sealing_key.is_none()
            && self.inner.refuses_unsigned_joins.load(Ordering::SeqCst)
        {
            self.inner.join_attempts.fetch_add(1, Ordering::SeqCst);
            return Err(ployz_core::hinted_status(
                tonic::Code::PermissionDenied,
                &ployz_core::authority::AuthorityRefusal::Unsigned {
                    purpose: ployz_core::authority::Purpose::Join,
                },
                serde_json::json!({
                    "capability": ployz_core::JOIN_APPROVAL_CAPABILITY,
                    "next": "ployz device approve --join CODE from an approved device",
                }),
            ));
        }
        self.apply_enroll(enroll)
    }

    async fn enroll_for_recovery(
        &self,
        request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        if !self.inner.recovery_rpcs.load(Ordering::SeqCst) {
            return Err(Status::unimplemented("EnrollForRecovery"));
        }
        let decoded = request
            .into_inner()
            .decode_request()
            .map_err(|error| Status::invalid_argument(error.to_string()))?;
        let RpcRequestBody::EnrollForRecovery(request) = decoded.body else {
            return Err(Status::invalid_argument("expected EnrollForRecovery"));
        };
        self.record("enroll_for_recovery");
        self.inner
            .recovery_seeds
            .lock()
            .unwrap()
            .push(request.recovery);
        self.apply_enroll(request.enroll)
    }

    async fn wrap_sealing_key(
        &self,
        request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        if !self.inner.recovery_rpcs.load(Ordering::SeqCst) {
            return Err(Status::unimplemented("WrapSealingKey"));
        }
        let decoded = request
            .into_inner()
            .decode_request()
            .map_err(|error| Status::invalid_argument(error.to_string()))?;
        let RpcRequestBody::WrapSealingKey(_) = decoded.body else {
            return Err(Status::invalid_argument("expected WrapSealingKey"));
        };
        self.record("wrap_sealing_key");
        self.inner.wrap_calls.fetch_add(1, Ordering::SeqCst);
        reply(fake_wrapped())
    }

    async fn update_machine(
        &self,
        request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        let decoded = request
            .into_inner()
            .decode_request()
            .map_err(|error| Status::invalid_argument(error.to_string()))?;
        self.record("update_machine");
        let RpcRequestBody::UpdateMachine(request) = decoded.body else {
            return Err(Status::invalid_argument("expected UpdateMachine"));
        };
        let mut current = self.inner.current_machine.lock().unwrap();
        let machine = ployz_core::apply_machine_update(&current, &self.peers, request.update)
            .map_err(|error| Status::invalid_argument(error.to_string()))?;
        *current = machine.clone();
        reply(ployz_core::MachineUpdated { machine })
    }
    async fn register(
        &self,
        request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        let decoded = request
            .into_inner()
            .decode_request()
            .map_err(|error| Status::invalid_argument(error.to_string()))?;
        let RpcRequestBody::Register(request) = decoded.body else {
            return Err(Status::invalid_argument("expected Register"));
        };
        let assignment = ployz_core::allocate_enrollment(
            &request,
            &ployz_core::EnrollmentSnapshot {
                network: "10.210.0.0/16".parse().unwrap(),
                machines: self.peers.clone(),
                doors: None,
            },
            &[],
        )
        .map_err(|error| Status::invalid_argument(error.to_string()))?;
        *self.inner.register_request.lock().unwrap() = Some(request);
        reply(Registered {
            assigned_machine: assignment.machine,
            ..self.inner.registration.clone()
        })
    }
    async fn list_machines(
        &self,
        _request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        let assigned = MachineObservation::new(
            self.inner.current_machine.lock().unwrap().clone(),
            self.inner.assigned_membership.lock().unwrap().clone(),
        );
        let mut machines = vec![assigned];
        machines.extend(self.peers.iter().cloned().map(up_machine));
        reply(MachineList {
            enrollment: Some(ployz_core::EnrollmentSnapshot {
                network: "10.210.0.0/16".parse().unwrap(),
                machines: self.peers.clone(),
                doors: None,
            }),
            machines,
        })
    }
    async fn list_containers(
        &self,
        _request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        if self.inner.joined.load(Ordering::SeqCst) {
            self.inner.listed_since_join.store(true, Ordering::SeqCst);
        }
        if self.inner.fail_list.load(Ordering::SeqCst) {
            return reply(RpcError::unavailable("unreachable"));
        }
        reply(ContainerList {
            containers: self.inner.containers.lock().unwrap().clone(),
        })
    }
    async fn inspect_container(
        &self,
        request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        let decoded = request
            .into_inner()
            .decode_request()
            .map_err(|error| Status::invalid_argument(error.to_string()))?;
        let RpcRequestBody::InspectContainer(inspect) = decoded.body else {
            return Err(Status::invalid_argument("expected InspectContainer"));
        };
        let container = self
            .inner
            .containers
            .lock()
            .unwrap()
            .iter()
            .find(|container| container.container_id == inspect.container_id)
            .cloned()
            .ok_or_else(|| Status::not_found("container not found"))?;
        reply(ContainerDetails {
            container,
            environment: None,
            image_id: None,
            last_check: None,
            run: None,
            last_exit_code: None,
            leaving: false,
        })
    }

    async fn list_volumes(
        &self,
        _request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        reply(VolumeInventory::default())
    }

    async fn check_container(
        &self,
        _request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        reply(ployz_core::ContainerAdmitted {})
    }

    async fn ensure_container(
        &self,
        request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        let decoded = request
            .into_inner()
            .decode_request()
            .map_err(|error| Status::invalid_argument(error.to_string()))?;
        let RpcRequestBody::EnsureContainer(ensure) = decoded.body else {
            return Err(Status::invalid_argument("expected EnsureContainer"));
        };
        match ensure.want {
            ContainerWant::Running {
                container: RunTarget::New(new),
                ..
            } => self.run_new(new),
            ContainerWant::Running {
                container: RunTarget::Existing(ContainerLocator::Id(container_id)),
                rotation,
                ..
            } => {
                let container = self.set_running(container_id, &rotation)?;
                ensured(ContainerNow::Present(container))
            }
            ContainerWant::Gone {
                container: ContainerLocator::Id(container_id),
                ..
            } => {
                self.inner
                    .containers
                    .lock()
                    .unwrap()
                    .retain(|container| container.container_id != container_id);
                ensured(ContainerNow::Absent {
                    of: ContainerLocator::Id(container_id),
                })
            }
            ContainerWant::Running {
                container: RunTarget::Existing(ContainerLocator::Key(_)),
                ..
            }
            | ContainerWant::Gone {
                container: ContainerLocator::Key(_),
                ..
            }
            | ContainerWant::Stopped { .. }
            | ContainerWant::Out { .. }
            | ContainerWant::Held { .. } => unused(),
        }
    }
    /// Set the Ingress Proxy as a daemon does: the holder, then Caddy, each created
    /// once. Attempts and failures count with ensures, as they replace the ingress ones.
    async fn set_ingress_doors(
        &self,
        request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        let decoded = request
            .into_inner()
            .decode_request()
            .map_err(|error| Status::invalid_argument(error.to_string()))?;
        let RpcRequestBody::SetIngressDoors(doors) = decoded.body else {
            return Err(Status::invalid_argument("expected SetIngressDoors"));
        };
        self.inner.create_attempts.fetch_add(1, Ordering::SeqCst);
        self.inner.ensure_attempts.fetch_add(1, Ordering::SeqCst);
        if consume_transient_failure(&self.inner.transient_ensure_failures) {
            return Err(Status::unavailable("transient ensure failure"));
        }
        if self.inner.fail_ensure.load(Ordering::SeqCst) {
            return reply(RpcError::unavailable("ensure failed"));
        }
        let proxy = doors.proxy_service;
        let mut changed = false;
        self.inner.door_requests.lock().unwrap().push(doors);
        let mut set = ployz_core::IngressDoorsSet::default();
        for (identity, spec, service_id) in [
            (
                ployz_core::QualifiedService::system_ingress_holder(),
                ployz_core::holder_service_spec("pause:test", ployz_core::IngressPorts::Public),
                ployz_core::ServiceId::parse("d".repeat(32)).unwrap(),
            ),
            (
                ployz_core::QualifiedService::system_ingress(),
                ployz_core::caddy_service_spec("caddy:test"),
                proxy,
            ),
        ] {
            let machine_id = self.inner.registration.assigned_machine.id;
            let mut containers = self.inner.containers.lock().unwrap();
            let (now, change) = match containers.iter_mut().find(|container| {
                container.machine_id == machine_id && container.identity() == identity
            }) {
                Some(container)
                    if matches!(
                        container.runtime,
                        ContainerRuntimeObservation::Running { .. }
                    ) =>
                {
                    (container.clone(), ployz_core::DoorChange::Unchanged)
                }
                Some(container) => {
                    container
                        .try_update(|parts| {
                            parts.runtime = ContainerRuntimeObservation::Running {
                                health: HealthObservation::Healthy,
                            };
                        })
                        .unwrap();
                    (container.clone(), ployz_core::DoorChange::Started)
                }
                None => {
                    let n = containers.len() + 1;
                    let container =
                        ContainerObservation::try_from(ployz_core::ContainerObservationParts {
                            rotation: None,
                            r#gen: None,
                            container_id: ContainerId::parse(format!("{n:064x}")).unwrap(),
                            display_name: identity.name.to_string(),
                            created_at_unix_nanos: n as i64,
                            machine_id,
                            namespace: identity.namespace.clone(),
                            kind: ContainerKind::ServiceContainer,
                            runtime: ContainerRuntimeObservation::Running {
                                health: HealthObservation::Healthy,
                            },
                            effective_healthcheck: None,
                            resolved_spec: spec
                                .to_resolved(
                                    service_id,
                                    ployz_core::ResolvedUpdateConfig::default(),
                                )
                                .expect("door mounts are scoped"),
                            address: None,
                            labels: Default::default(),
                            stopped: false,
                            run: None,
                            log_driver: None,
                            admission: None,
                            handed_off: None,
                            replaced_by: None,
                        })
                        .unwrap();
                    containers.push(container.clone());
                    (container, ployz_core::DoorChange::Created)
                }
            };
            drop(containers);
            changed |= change != ployz_core::DoorChange::Unchanged;
            let outcome = Some(ployz_core::DoorOutcome { now, change });
            if identity == ployz_core::QualifiedService::system_ingress() {
                set.proxy = outcome;
            } else {
                set.holder = outcome;
            }
        }
        if changed {
            self.record("deploy_ingress");
        }
        if consume_transient_failure(&self.inner.transient_create_failures) {
            return Err(Status::unavailable("lost Ingress container creation reply"));
        }
        reply(set)
    }
    async fn list_images(
        &self,
        _request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        reply(MachineImages {
            containerd_store: false,
            images: Vec::new(),
            docker_root: None,
        })
    }
    async fn read_live_routes(
        &self,
        request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        let request = request
            .into_inner()
            .decode_request()
            .map_err(|error| Status::invalid_argument(error.to_string()))?;
        let RpcRequestBody::ReadLiveRoutes(read) = request.body else {
            return Err(Status::invalid_argument("expected ReadLiveRoutes"));
        };
        reply(ployz_testkit::fake_machine::live_routes(
            &read.questions,
            false,
            Default::default(),
            |_| Default::default(),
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
    async fn pull_image(
        &self,
        _request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        reply(ployz_core::ImagePulled::default())
    }
    async fn set_device(
        &self,
        request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        let decoded = request
            .into_inner()
            .decode_request()
            .map_err(|error| Status::invalid_argument(error.to_string()))?;
        let RpcRequestBody::SetDevice(ployz_core::SetDeviceRequest::Approve { key }) = decoded.body
        else {
            return Err(Status::invalid_argument("expected a SetDevice approval"));
        };
        self.record("set_device");
        reply(ployz_core::DeviceSet::Approved { code: key.code() })
    }

    async fn set_cluster_name(
        &self,
        request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        let decoded = request
            .into_inner()
            .decode_request()
            .map_err(|error| Status::invalid_argument(error.to_string()))?;
        let RpcRequestBody::SetClusterName(set) = decoded.body else {
            return Err(Status::invalid_argument("expected SetClusterName"));
        };
        reply(ClusterNamed {
            name: Some(set.name),
        })
    }

    async fn confirm_join(
        &self,
        request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        self.restart_if_enrolled().await;
        let decoded = request
            .into_inner()
            .decode_request()
            .map_err(|error| Status::invalid_argument(error.to_string()))?;
        let RpcRequestBody::ConfirmJoin(_) = decoded.body else {
            return Err(Status::invalid_argument("expected ConfirmJoin"));
        };
        if !self.inner.takes_restrictions.load(Ordering::SeqCst) {
            return Err(Status::unimplemented(
                "ConfirmJoin is not used by this fixture",
            ));
        }
        self.inner.restrictions_taken.fetch_add(1, Ordering::SeqCst);
        reply(ployz_core::JoinConfirmed {})
    }

    async fn leave(
        &self,
        _request: Request<OpaquePayload>,
    ) -> Result<Response<OpaquePayload>, Status> {
        if !self.inner.joined.load(Ordering::SeqCst)
            && self.inner.enrolled.lock().unwrap().is_none()
        {
            return reply(Left::Left {
                phase: LeftPhase::Uninitialized,
                reset_warning: None,
            });
        }
        self.inner.resets.fetch_add(1, Ordering::SeqCst);
        self.inner.joined.store(false, Ordering::SeqCst);
        *self.inner.founding.lock().unwrap() = ployz_core::Founding::Unrecorded;
        *self.inner.enrolled.lock().unwrap() = None;
        *self.inner.public_key.lock().unwrap() = RESET_PUBLIC_KEY;
        self.inner.cloud_managed.store(false, Ordering::SeqCst);
        if self
            .inner
            .lose_lifecycle_reply
            .swap(false, Ordering::SeqCst)
        {
            return Err(Status::unavailable("lost lifecycle reply"));
        }
        reply(Left::Left {
            phase: LeftPhase::Resetting,
            reset_warning: None,
        })
    }
}

/// What the fake joiner answers an approved join with, as a real one does from its capsule.
pub const JOIN_CONFIRMATION: ployz_core::authority::join::JoinConfirmation =
    ployz_core::authority::join::JoinConfirmation([5; 32]);

/// The registration an enforcing Machine hands back once a Device approved the join.
pub fn approved_registration() -> Registered {
    use ployz_core::authority::{JoinApproval, Signed, Signer, Timestamp, join::JoinAllocation};
    let mut registration = registration();
    let machine = &registration.assigned_machine;
    let signer = Signer::from_seed(&[1; 32]);
    let issued_at = Timestamp::now();
    let body = JoinApproval {
        cluster: ployz_core::SealingPublicKey::from_bytes([3; 32]),
        machine: JoinAllocation::from(machine),
        network: "10.210.0.0/16".parse().unwrap(),
        sealing_recipient: machine.public_key,
        devices: vec![signer.public().into()],
        passkeys: Vec::new(),
        admitting_machines: vec![founder_machine().id],
        bootstrap: vec![JoinAllocation::from(&founder_machine())],
        issued_at,
        expires_at: issued_at.plus(60_000),
        signer: signer.public().into(),
        proposal: None,
        grants: Vec::new(),
    };
    registration.assigned_machine.join_approval = Some(Signed::sign(&body, &signer).unwrap());
    registration
}

pub fn registration() -> Registered {
    Registered {
        assigned_machine: joiner_machine(),
        sealing_key: None,
        devices: Vec::new(),
        grants: Vec::new(),
        restrictions: None,
    }
}

pub fn ingress_on(machine: &Machine) -> ContainerObservation {
    let spec = ployz_core::caddy_service_spec("caddy:2.10.0");
    let spec = spec
        .to_resolved(
            ployz_core::ServiceId::parse("c".repeat(32)).unwrap(),
            ployz_core::ResolvedUpdateConfig::default(),
        )
        .expect("volume graph is scoped");
    ployz_core::ContainerObservation::try_from(ployz_core::ContainerObservationParts {
        rotation: None,
        r#gen: None,
        container_id: ContainerId::parse("a".repeat(64)).unwrap(),
        display_name: "ingress-a".into(),
        created_at_unix_nanos: 1,
        machine_id: machine.id,
        namespace: ployz_core::Namespace::system(),
        kind: ContainerKind::ServiceContainer,
        runtime: ContainerRuntimeObservation::Running {
            health: HealthObservation::Healthy,
        },
        effective_healthcheck: None,
        resolved_spec: spec,
        address: None,
        labels: Default::default(),
        stopped: false,
        run: None,
        log_driver: None,
        handed_off: None,
        admission: None,
        replaced_by: None,
    })
    .unwrap()
}

fn up_machine(machine: Machine) -> MachineObservation {
    MachineObservation::new(machine, MembershipObservation::Up)
}

/// The policy `server add` sends when no flag shapes it.
pub fn default_policy() -> ployz_core::InitialMachinePolicy {
    ployz_core::InitialMachinePolicy {
        labels: in_default_region(),
        ..Default::default()
    }
}

/// The labels Cloud assigns a Server that joined with no region.
fn in_default_region()
-> std::collections::BTreeMap<ployz_core::MachineLabelKey, ployz_core::MachineLabelValue> {
    [("region".parse().unwrap(), "default".parse().unwrap())].into()
}

fn joiner_machine() -> Machine {
    Machine {
        labels: in_default_region(),
        accepts_builds: true,
        accepts_services: true,
        accepts_ingress: true,
        id: MachineId::parse("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa").unwrap(),
        name: MachineName::parse("joiner").unwrap(),
        subnet: "10.210.1.0/24".parse().unwrap(),
        public_key: WireGuardPublicKey([1; 32]),
        waypost_key: ployz_core::WaypostPublicKey([8; 32]),
        public_ip: None,
        advertised_endpoints: vec![AdvertisedEndpoint("192.0.2.2:51820".parse().unwrap())],
        runtime: Default::default(),
        join_approval: None,
        build_concurrency: None,
    }
}

/// `machine` as another Server of the Cluster, already participating.
pub fn other_server(machine: &Machine) -> JoinDaemon {
    JoinDaemon::new(Registered {
        assigned_machine: machine.clone(),
        sealing_key: None,
        devices: Vec::new(),
        grants: Vec::new(),
        restrictions: None,
    })
    .participating()
}

pub fn founder_machine() -> Machine {
    Machine {
        labels: in_default_region(),
        accepts_builds: true,
        accepts_services: true,
        accepts_ingress: true,
        id: MachineId::parse("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb").unwrap(),
        name: MachineName::parse("founder").unwrap(),
        subnet: "10.210.0.0/24".parse().unwrap(),
        public_key: WireGuardPublicKey([2; 32]),
        waypost_key: ployz_core::WaypostPublicKey([9; 32]),
        public_ip: None,
        advertised_endpoints: vec![AdvertisedEndpoint("192.0.2.1:51820".parse().unwrap())],
        runtime: Default::default(),
        join_approval: None,
        build_concurrency: None,
    }
}

impl JoinDaemon {
    #[expect(
        clippy::result_large_err,
        reason = "MachineRpc uses tonic::Status as the error type"
    )]
    fn apply_enroll(&self, enroll: EnrollRequest) -> Result<Response<OpaquePayload>, Status> {
        if let EnrollAs::Member { .. } = enroll.role {
            self.inner.join_attempts.fetch_add(1, Ordering::SeqCst);
        }
        let stored = self.inner.enrolled.lock().unwrap().clone();
        if self.inner.joined.load(Ordering::SeqCst) {
            if stored == Some((enroll.clone(), self.public_key())) {
                return reply(Enrolled::Enrolled {
                    machine: self.inner.current_machine.lock().unwrap().clone(),
                    join_confirmation: self.confirmation(&enroll),
                });
            }
            let current = self.inner.current_machine.lock().unwrap().clone();
            return reply(Enrolled::Refused {
                now: MachineNow {
                    id: current.id,
                    phase: LocalMachinePhase::Participating,
                    machine: Some(current),
                },
                error: RpcError::conflict("this Machine already holds a different enrollment"),
            });
        }
        let machine = match enroll.role.clone() {
            EnrollAs::Member { registration, pin } => {
                *self.inner.founding.lock().unwrap() = ployz_core::Founding::Joined;
                if registration.assigned_machine.public_key != self.public_key() {
                    return reply(RpcError::invalid_argument(
                        "assigned public key does not match this Machine",
                    ));
                }
                let machine = registration.assigned_machine.clone();
                *self.inner.join_request.lock().unwrap() = Some(MemberEnroll {
                    registration,
                    pin,
                    pinned: enroll.pinned,
                });
                machine
            }
            EnrollAs::Founder {
                name,
                cluster_network,
                initial_policy,
                public_ip,
                advertised_endpoints,
                grant,
            } => {
                *self.inner.founding.lock().unwrap() = match grant {
                    None | Some(ployz_core::FoundingGrant::Unrecognized) => {
                        ployz_core::Founding::Unrecorded
                    }
                    Some(ployz_core::FoundingGrant::Standalone) => ployz_core::Founding::Standalone,
                    Some(ployz_core::FoundingGrant::Claim { claim }) => {
                        ployz_core::Founding::Claim { claim }
                    }
                };
                let mut machine = self.inner.current_machine.lock().unwrap().clone();
                machine.name = name.clone();
                machine.labels = initial_policy.labels.clone();
                machine.accepts_builds = initial_policy.accepts_builds;
                machine.accepts_services = initial_policy.accepts_services;
                machine.accepts_ingress = initial_policy.accepts_ingress;
                self.inner
                    .initialize_requests
                    .lock()
                    .unwrap()
                    .push(FounderEnroll {
                        initial_policy,
                        name,
                        cluster_network,
                        public_ip,
                        advertised_endpoints,
                        wireguard_mtu: enroll.wireguard_mtu,
                        pinned: enroll.pinned,
                        grant,
                    });
                self.record("initialize");
                machine
            }
        };
        *self.inner.current_machine.lock().unwrap() = machine.clone();
        *self.inner.enrolled.lock().unwrap() = Some((enroll.clone(), self.public_key()));
        self.inner.joined.store(true, Ordering::SeqCst);
        match enroll.role {
            EnrollAs::Member { .. } => {
                if self.inner.restarts_after_enroll.load(Ordering::SeqCst) {
                    self.inner.restart_pending.store(true, Ordering::SeqCst);
                }
                if self
                    .inner
                    .lose_lifecycle_reply
                    .swap(false, Ordering::SeqCst)
                {
                    return Err(Status::unavailable("lost lifecycle reply"));
                }
            }
            EnrollAs::Founder { .. } => {
                if self
                    .inner
                    .replace_identity_on_initialize
                    .swap(false, Ordering::SeqCst)
                {
                    *self.inner.public_key.lock().unwrap() = WireGuardPublicKey([99; 32]);
                    return Err(Status::unavailable(
                        "another operator replaced this Machine",
                    ));
                }
                if self
                    .inner
                    .lose_initialize_reply
                    .swap(false, Ordering::SeqCst)
                {
                    self.inner
                        .startup_inspect_failures
                        .store(1, Ordering::SeqCst);
                    return Err(Status::unavailable("lost Initialize reply"));
                }
            }
        }
        let join_confirmation = self.confirmation(&enroll);
        reply(Enrolled::Enrolled {
            machine,
            join_confirmation,
        })
    }
}
