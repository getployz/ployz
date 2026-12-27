//! Local Machine operations as Live Observation and membership changes
//! from this Machine's Local Machine Phase.

use std::{collections::BTreeMap, path::PathBuf, sync::Arc, time::Duration};

use ployz_core::{
    ContainerDetails, ContainerId, DeploymentLogId, DeviceCode, InspectRequest, LocalMachinePhase,
    MachineDetails, MachineId, MachineName, MachineToken, MachineUpdated, ManagementClientLabel,
    PublicIpDiscovery, RpcError, UpdateMachineRequest,
};
use thiserror::Error;
use tokio_util::sync::CancellationToken;

use super::{
    LocalMachineRecord, RecordOwner, RecordOwnerStopped, StoreError, has_cluster_identity,
    store::Rediscovered,
};

use crate::{
    docker::ContainerRuntime,
    host_capacity, host_facts,
    network::{NetworkError, discover_network},
    sealing_key::{KeyFile, SealingKey},
};

const REDISCOVERY_RETRY_MIN: Duration = Duration::from_millis(250);
const REDISCOVERY_RETRY_MAX: Duration = Duration::from_secs(5);

/// Live Observation and membership operations for this Machine.
#[derive(Clone)]
pub struct LocalMachine {
    owner: RecordOwner,
    /// The call this handle serves. An Operator's starts are checked against who admitted
    /// each Container.
    call: Call,
    /// The daemon's shared Machines view, which route reads use instead of the store.
    machines: Option<crate::owners::MachineView>,
    containers: Option<ContainerRuntime>,
    without_docker_or_volume_plugin: bool,
    plugin: crate::storage::Plugin,
    zpool: PathBuf,
    proc_root: PathBuf,
    settled: container::SettledCreations,
    approvals: Arc<ConsumptionLog>,
    deploy_leases: Arc<deploy_lease::DeployLeases>,
    pacing: private_access::Pacing,
    /// The lock `Volume.Seed`, `SetVolumeSize`, `Fence`, and `Land` hold through each switch,
    /// and every create or start of a Provisioned Volume's holder waits out.
    switch: Arc<tokio::sync::Mutex<()>>,
    /// This handle runs inside a switch whose guard its caller holds, so it takes no
    /// switch lock of its own. A clone never carries it.
    in_switch: switch::InSwitch,
    /// The work management keys started that outlives its call, which each key change ends
    /// for a key it leaves short of Full scope.
    bound: bound::BoundWork,
    published_routes: Option<tokio::sync::watch::Receiver<crate::ingress::PublishedRoutes>>,
    route_waits: Option<crate::live_routes::Waits>,
    /// How many calls have asked for the switch lock, which a test awaits to know a call
    /// queued behind it.
    #[cfg(any(test, feature = "test-support"))]
    switch_asked: Arc<tokio::sync::watch::Sender<usize>>,
    #[cfg(test)]
    fence_parked: Arc<tokio::sync::watch::Sender<usize>>,
    #[cfg(any(test, feature = "test-support"))]
    peers: Option<PeerInspect>,
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) inventory_for_test: Option<PeerInventory>,
    #[cfg(any(test, feature = "test-support"))]
    ensure_pause: Option<container::EnsurePause>,
}

#[cfg(any(test, feature = "test-support"))]
pub type PeerInventory = Arc<
    dyn Fn() -> futures_util::future::BoxFuture<
            'static,
            Result<
                (
                    Vec<ployz_core::ContainerObservation>,
                    Vec<ployz_core::MachineName>,
                ),
                Error,
            >,
        > + Send
        + Sync,
>;

const PEER_INSPECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);
/// Outlasts one read of a peer's containers, so its change never reads as silence.
const ROUTES_SETTLE: std::time::Duration = std::time::Duration::from_secs(4);

/// How a test answers another Machine's copy in place of the mesh.
#[cfg(any(test, feature = "test-support"))]
pub type PeerInspect = std::sync::Arc<
    dyn Fn(
            MachineId,
            ContainerId,
        ) -> futures_util::future::BoxFuture<'static, Option<ContainerDetails>>
        + Send
        + Sync,
>;

mod admission;
mod backup;
mod backup_restore;
mod bound;
mod call;
mod cluster_proof;
mod departure;
mod directory;
mod enroll;
mod membership;
mod mirror;
mod newest_commit;
pub mod order;
pub use membership::RuntimeTelemetry;
pub(crate) use order::Claims;
mod approval_clock;
mod consumption;
mod container;
pub mod deploy_lease;
mod forget;
mod holder_copies;
mod ingress_doors;
mod login;
mod preview_close;
mod private_access;
mod register;
mod replaced;
mod reserved;
mod rule_copy;
mod settings;
pub(crate) use admission::KeptSelected;
pub use admission::{Admit, AdmittedBy, AdmittedSpec};
pub use backup::BackupError;
#[cfg(any(test, feature = "test-support"))]
pub use bound::STOP_WITHIN;
pub use bound::{Bound, Cause, Recheck, Seen, Tie, Work};
pub(crate) use call::Checked;
pub use call::FullCaller;
pub use call::{Call, Caller, Scope};
pub use consumption::ConsumptionLog;
pub use consumption::LogUnavailable;
#[cfg(any(test, feature = "test-support"))]
pub use container::names_content;
#[cfg(any(test, feature = "test-support"))]
pub use container::{EnsurePause, EnsurePausePoint};
#[cfg(any(test, feature = "test-support"))]
pub use private_access::Pacing;
pub use switch::{KeyChangeHeld, SwitchGuard};
pub(crate) use turns::ServiceTurn;
mod join_approval;
mod management_client;
mod push_target;
pub mod rule_deploy;
pub mod rule_grant;
pub mod rule_runner;
mod sealing;
pub use sealing::Error as SealingError;
mod sealing_recovery;
mod switch;
pub use sealing_recovery::Error as RecoveryError;
#[cfg(any(test, feature = "test-support"))]
pub use sealing_recovery::back_up;
mod turns;
mod upgrade;
mod volume_copy;

/// Failures from Local Machine operations. The RPC adapter maps these once.
#[derive(Debug, Error)]
pub enum Error {
    #[error(
        "The Server cannot read the verified Cluster membership yet. Try again when the assigned Servers agree."
    )]
    DirectoryUnavailable,
    #[error(transparent)]
    Enrollment(#[from] ployz_core::EnrollmentError),
    /// Machine-local storage admission or preparation failed with structured details.
    #[error(transparent)]
    StoragePreparation(#[from] ployz_core::RpcError),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("management credential has been revoked")]
    ManagementRevoked,
    #[error("only Cloud manages slots")]
    OnlyCloudManagesSlots,
    #[error("device- slots change only through `ployz device`")]
    DeviceSlot,
    #[error("only an approved Device manages Devices")]
    NeedsFullScope,
    #[error("This key may only read, so this Server changes nothing for it.")]
    ReadOnly,
    #[error("passkey {0} has the same key as an approved Device")]
    PasskeyIsDevice(DeviceCode),
    #[error("device {0} has the same key as a trusted passkey")]
    DeviceIsPasskey(DeviceCode),
    #[error("passkey {held} already holds this passkey's credential ID")]
    CredentialHeld { held: DeviceCode },
    /// A key one kind holds is never trusted as another, so a CI or agent key never reads
    /// as a Device or passkey.
    #[error("key {code} is already trusted here as a {held} key")]
    KeyHeld {
        code: DeviceCode,
        held: ployz_core::authority::KeyKind,
    },
    /// A key a Management Client slot holds keeps its connection, so it is never trusted as
    /// a CI or agent key.
    #[error("key {0} already holds a management client slot here")]
    KeyIsClient(DeviceCode),
    #[error("This Server refused the key change: {0}")]
    KeyRefused(ployz_core::authority::AuthorityRefusal),
    /// A SeedCopy's Copy step did not open here. The refusal names
    /// [`ployz_core::SEED_COPY_CAPABILITY`] in its details.
    #[error("This Server refused the copy of a Volume: {0}")]
    CopyRefused(ployz_core::authority::AuthorityRefusal),
    /// A preview this Server may not hold. The refusal names
    /// [`ployz_core::PREVIEW_HOME_CAPABILITY`] in its details.
    #[error("{0}")]
    PreviewRefused(ployz_core::PreviewRefusal),
    /// No version of a forget opened here. The refusal names
    /// [`ployz_core::FORGET_VERSIONS_CAPABILITY`] in its details.
    #[error("This Server refused to forget older versions: {}", forget::refusal_text(.0))]
    ForgetRefused(ployz_core::authority::AuthorityRefusal),
    /// A join for a Member this Machine saw removed. A removed Member comes back only with a
    /// new identity.
    #[error("Server {0} was removed from this Cluster. It can only join again as a new Server.")]
    MemberRemoved(MachineId),
    #[error("Machine is not participating")]
    NotParticipating,
    #[error("a Restore refused Deploy run {0} for this Service on this Server")]
    RunRestored(DeploymentLogId),
    /// The step's Deploy lease lapsed, or another run, a break or a restart took it.
    #[error("This Server no longer holds this run's Deploy lease for the Environment.")]
    DeployLeaseLost,
    /// An Operator's step with no lease, in an Environment another run holds a live lease on.
    #[error("A Deploy holds this Environment on this Server. Wait for it, or break its lease.")]
    DeployLeaseHeld,
    #[error("{0}")]
    Unavailable(&'static str),
    #[error(
        "Waiting for {}, which isn't answering. Turn it on, or remove it if it's gone, then try again.",
        .0.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ")
    )]
    ServersSilent(Vec<ployz_core::MachineName>),
    /// As [`Self::ServersSilent`], for a version no Server that answered ever ran. A new
    /// approval of it stands once its signer's clock passes the last takeover.
    #[error(
        "Waiting for {}, which isn't answering. Turn it on, remove it if it's gone, or wait two minutes and deploy again.",
        .0.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ")
    )]
    ApprovalWaits(Vec<ployz_core::MachineName>),
    #[error(
        "Ployz isn't answering on {servers}, so no Server can confirm new routes. Run `sudo systemctl restart ployz` there, or turn that Server off, then try again.",
        servers = .0.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ")
    )]
    RoutesHeldUp(Vec<ployz_core::MachineName>),
    #[error("this Server has not received the Cluster network yet")]
    ClusterNetworkPending,
    #[error(transparent)]
    WorkNotStopped(#[from] bound::WorkNotStopped),
    #[error("Docker is not available")]
    DockerUnavailable,
    /// A Leave was removing this Machine from the Cluster as the call failed with
    /// `source`, so its answer is `source`'s, marked with the Server.
    #[error("Server {server} is being removed from the Cluster")]
    Departing {
        server: MachineName,
        #[source]
        source: Box<Error>,
    },
    #[error("at least one Machine update is required")]
    EmptyUpdate,
    #[error("push target {0}")]
    InvalidPushTarget(&'static str),
    /// Device enforcement refused an Operator's creation, or a step of one under a signed
    /// version. The refusal names [`ployz_core::SIGNED_VERSION_CAPABILITY`] in its details.
    #[error("{}", admission::refusal_text(.0))]
    DeployRefused(ployz_core::authority::AuthorityRefusal),
    /// A rule build's grant failed a check before anything opened. The refusal names
    /// [`ployz_core::BUILD_GRANT_RULE_CAPABILITY`] in its details.
    #[error("This Server refused the rule build's grant: {0}")]
    RuleGrantRefused(ployz_core::authority::AuthorityRefusal),
    /// Device enforcement refused an Operator's Container change under an automatic
    /// deploy rule. The refusal names [`ployz_core::DEPLOY_RULE_CAPABILITY`] in its
    /// details.
    #[error("{0}")]
    RuleDeployRefused(rule_deploy::RuleDeployRefusal),
    /// GitHub did not prove a rule build: its token failed to verify or match the rule.
    #[error("This Server refused the rule build's GitHub token: {0}")]
    RuleProofRefused(crate::github::oidc::ProofRefusal),
    /// This Server could not read the approved branch's head from GitHub.
    #[error("{0}")]
    RuleRunnerRefused(rule_runner::RuleRunnerRefusal),
    #[error("This Server could not read the approved branch's head from GitHub")]
    RuleHeadUnread(#[source] crate::github::head::HeadError),
    /// Device enforcement refused an Operator's `Build` or `MintBuildGrant`. The refusal
    /// names `capability` in its details.
    #[error("{}", ployz_core::BUILD_REFUSED_BY_ENFORCEMENT)]
    BuildRefused { capability: &'static str },
    /// Device enforcement refused an Operator's `SetPrivateAccess` turning Private Access on
    /// without an approval of its auth key.
    #[error("This Server joins a tailnet only with your approval: {0}")]
    PrivateAccessRefused(ployz_core::authority::AuthorityRefusal),
    /// Device enforcement refused an Operator's `RestoreTrash` or `EmptyTrash` without a
    /// person's approval of those entries on this Server.
    #[error("This Server restores or empties its Trash only with your approval: {0}")]
    TrashRefused(ployz_core::authority::AuthorityRefusal),
    /// Device enforcement refused an Operator's `RestoreTrashInto` without a person's
    /// approval of that entry, Volume and birth on this Server.
    #[error("This Server restores its Trash into a new Volume only with your approval: {0}")]
    TrashIntoRefused(ployz_core::authority::AuthorityRefusal),
    /// Device enforcement refused an Operator's delete of a Volume that has no Trash without a
    /// person's approval of that copy on this Server.
    #[error(
        "This Server deletes a volume that skips the Trash only from an approved device or over SSH: {0}"
    )]
    VolumeDeleteRefused(ployz_core::authority::AuthorityRefusal),
    #[error("{}", removal_refusal(.0))]
    RemovalRefused(ployz_core::authority::AuthorityRefusal),
    /// Device enforcement refused an Operator's stop or forget of a Mirror without a
    /// person's approval of removing that Mirror.
    #[error("This Server removes a mirror only with your approval: {0}")]
    MirrorStopRefused(ployz_core::authority::AuthorityRefusal),
    #[error("ployz.machine.join.device-approval.v1 needs a signed join approval: {0}")]
    JoinRefused(ployz_core::authority::AuthorityRefusal),
    #[error("could not keep the record of join approvals")]
    JoinRecord(#[source] std::io::Error),
    #[error("the join of Machine {0} has already been admitted")]
    JoinConsumed(MachineId),
    #[error("could not keep the record of consumed approvals")]
    ApprovalRecord(#[source] std::io::Error),
    #[error(transparent)]
    ApprovalRecordUnavailable(#[from] LogUnavailable),
    #[error(transparent)]
    RecordOwner(#[from] RecordOwnerStopped),
    #[error(transparent)]
    IngressProxyServiceSpec(#[from] ployz_core::IngressProxyServiceSpecError),
    #[error("This isn't a router spec Ployz builds.")]
    PrivateAccessRouterSpec,
    #[error(transparent)]
    Backup(#[from] BackupError),
    #[error(transparent)]
    SettingConflict(#[from] super::SettingConflict),
    #[error("Private Access needs a Tailscale auth key.")]
    PrivateAccessKeyMissing,
    #[error(transparent)]
    PrivateAccessKey(crate::sealed_env::OpenError),
    #[error("Could not write the Tailscale auth key for the router.")]
    PrivateAccessKeyFile(#[source] std::io::Error),
    #[error("Could not change the Private Access node state on this Server.")]
    PrivateAccessState(#[source] std::io::Error),
    #[error(
        "Could not remove Private Access router {container_id}, so this Server is not off yet."
    )]
    PrivateAccessRouterStays {
        container_id: ContainerId,
        #[source]
        source: Box<crate::docker::Error>,
    },
    #[error("this Server opens only the Public and Tunnel Doors")]
    UnsupportedDoors,
    #[error("the Tunnel Door needs a sealed tunnel token")]
    TunnelTokenMissing,
    #[error(
        "This Server doesn't hold the Cluster's declaration of the {} Door yet, so it doesn't open it.",
        .0.as_str()
    )]
    DoorNotDeclared(ployz_core::IngressDoor),
    #[error(transparent)]
    TunnelToken(crate::sealed_env::OpenError),
    #[error("could not write the tunnel token for the Tunnel Connector")]
    TunnelTokenFile(#[source] std::io::Error),
    #[error("could not record whether the Tunnel Door is closed")]
    TunnelDoorMarker(#[source] std::io::Error),
    #[error("Ingress Proxy container {container_id} is {runtime} right after starting")]
    DoorNotRunning {
        container_id: ContainerId,
        runtime: ployz_core::ContainerRuntimeObservation,
    },
    #[error(transparent)]
    Network(#[from] NetworkError),
    #[error(transparent)]
    Docker(#[from] crate::docker::Error),
    #[error("{0}")]
    Cleanup(String),
    /// An Operator's pull asked for what this Server does only for a caller with Full
    /// access: write an image tag, or pull a free image with a registry login. The refusal
    /// names the route's capability in its details.
    #[error(transparent)]
    PullRefused(RpcError),
    #[error("local operation task failed")]
    OperationTask(#[from] tokio::task::JoinError),
    #[error("the caller stopped waiting")]
    CallerLeft,
    #[error("Register requires a client-selected Machine Subnet")]
    MissingAssignment,
    /// The Cluster declares Doors the client running this joiner's catch-up can't
    /// follow, or a declaration this Machine can't read.
    #[error(
        "Server {joiner} needs a newer Ployz. It cannot serve {capability}.",
        capability = ployz_core::SET_CLUSTER_DOORS_CAPABILITY
    )]
    JoinerCannotFollowDoors { joiner: MachineName },
    /// The Cluster has saved a registry login, and nobody claimed this joiner reads one: its
    /// daemon can't, or the CLI running the join is too old to say. The refusal's details name no
    /// `target`, since an older CLI would then blame that Server in its own words.
    #[error(
        "This Cluster has registry logins, and Ployz on {joiner} or where the join runs is too old to read them."
    )]
    JoinerCannotReadLogins { joiner: MachineName },
    #[error(
        "{} can't read a registry login until upgraded. Nothing was saved.",
        listed(.0)
    )]
    ServersCannotReadLogins(Vec<MachineName>),
    #[error(
        "This Server hasn't heard whether {} can read a registry login. Nothing was saved.",
        listed(.0)
    )]
    ServersNotHeard(Vec<MachineName>),
    #[error(transparent)]
    NotARegistry(#[from] ployz_core::NotARegistry),
    /// Nobody said where a registry this release doesn't know runs.
    #[error(
        "Ployz Cloud could read a login for a registry that runs on Ployz. Say that {0} and its sign-in don't. Nothing was saved."
    )]
    RegistryNotVouched(String),
    #[error("{0}. Nothing was saved.")]
    LoginNotSaved(crate::docker_image::LoginRefused),
    /// A spec that publishes the domain of a registry this Cluster keeps a login for.
    #[error(
        "This Cluster keeps a login for {0}, and a registry that runs on Ployz can't have one. Run `ployz registry logout {0}`, then deploy again."
    )]
    DomainKeepsLogin(String),
    /// This Machine holds no Sealing Key, or one that isn't the Cluster's, so it can't
    /// hand one to a joiner. The join stays unused for a retry.
    #[error(
        "This Server doesn't hold the Cluster's Sealing Key, so it can't add Server {joiner} yet. The add wasn't used up."
    )]
    JoinNeedsClusterKey { joiner: MachineName },
    #[error(transparent)]
    Admission(#[from] crate::mutation::Error),
    #[error(transparent)]
    Upgrade(#[from] crate::installer::upgrade::Error),
    #[error(transparent)]
    Seal(#[from] crate::sealing_key::SealError),
    #[error(transparent)]
    Sealing(#[from] SealingError),
    #[error(transparent)]
    Recovery(#[from] RecoveryError),
}

impl LocalMachine {
    /// A Local Machine over its record owner, with no Cluster or Docker collaborators.
    #[must_use]
    pub fn new(owner: RecordOwner) -> Self {
        Self {
            bound: bound::BoundWork::new(owner.watch()),
            approvals: owner.restart_approvals(),
            owner,
            call: Call::daemon(),
            machines: None,
            containers: None,
            without_docker_or_volume_plugin: false,
            plugin: crate::storage::Plugin::default(),
            zpool: PathBuf::from("zpool"),
            proc_root: PathBuf::from("/proc"),
            settled: container::SettledCreations::default(),
            deploy_leases: Arc::default(),
            pacing: private_access::Pacing::default(),
            switch: Arc::default(),
            in_switch: switch::InSwitch::default(),
            published_routes: None,
            route_waits: None,
            #[cfg(any(test, feature = "test-support"))]
            switch_asked: Arc::new(tokio::sync::watch::channel(0).0),
            #[cfg(test)]
            fence_parked: Arc::new(tokio::sync::watch::channel(0).0),
            #[cfg(any(test, feature = "test-support"))]
            peers: None,
            #[cfg(any(test, feature = "test-support"))]
            inventory_for_test: None,
            #[cfg(any(test, feature = "test-support"))]
            ensure_pause: None,
        }
    }

    /// Hold every `ensure_container` on this handle at `pause`'s point until the test
    /// releases it; clones made before this call never pause.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn pausing_ensure_for_test(mut self, pause: container::EnsurePause) -> Self {
        self.ensure_pause = Some(pause);
        self
    }

    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn with_pacing(mut self, pacing: private_access::Pacing) -> Self {
        self.pacing = pacing;
        self
    }

    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn with_zpool(mut self, program: impl Into<PathBuf>) -> Self {
        self.zpool = program.into();
        self
    }

    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn with_peers(mut self, peers: PeerInspect) -> Self {
        self.peers = Some(peers);
        self
    }

    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn with_proc_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.proc_root = root.into();
        self
    }

    #[must_use]
    pub fn with_plugin(mut self, plugin: crate::storage::Plugin) -> Self {
        self.plugin = plugin;
        self
    }

    #[must_use]
    pub fn plugin(&self) -> &crate::storage::Plugin {
        &self.plugin
    }

    #[must_use]
    pub fn with_published_routes(mut self, published: impl Into<crate::serving::Routes>) -> Self {
        let published = published.into();
        let live = crate::live_routes::LiveRoutes::new(
            self.record().id(),
            published.clone(),
            std::sync::Arc::new(crate::live_routes::Pool::default()),
        );
        self.route_waits = Some(crate::live_routes::Waits::new(live));
        self.published_routes = Some(published.watch());
        self
    }

    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn with_route_waits(mut self, waits: crate::live_routes::Waits) -> Self {
        self.route_waits = Some(waits);
        self
    }

    #[must_use]
    pub fn route_waits(&self) -> Option<&crate::live_routes::Waits> {
        self.route_waits.as_ref()
    }

    #[must_use]
    pub fn with_machine_view(mut self, machines: Option<crate::owners::MachineView>) -> Self {
        self.machines = machines;
        self
    }

    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn with_peer_containers_for_test(mut self, read: PeerInventory) -> Self {
        self.inventory_for_test = Some(read);
        self
    }

    #[must_use]
    pub fn with_containers(mut self, containers: Option<ContainerRuntime>) -> Self {
        self.containers = containers;
        self
    }

    #[must_use]
    pub fn without_docker_or_volume_plugin(mut self) -> Self {
        self.containers = None;
        self.without_docker_or_volume_plugin = true;
        self
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn with_empty_storage(self) -> Self {
        let plugin = crate::storage::test_support::FakePlugin::default();
        for route in ["Storage.Demote", "Storage.Seal"] {
            plugin.reply(
                route,
                serde_json::json!({"Ok": {"demoted": [], "stuck": [], "failed": []}}),
            );
        }
        let (client, _server) = plugin.serve(&tempfile::tempdir().unwrap().keep());
        let (runtime, _docker) =
            crate::docker::test_support::fake_runtime_with(Default::default()).await;
        self.with_containers(Some(runtime)).with_plugin(client)
    }

    /// Whether `other` keeps the creations that settled in the same place this one does.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn shares_settled_creations_with(&self, other: &Self) -> bool {
        self.settled.is_shared_with(&other.settled)
    }

    #[must_use]
    pub fn has_cluster(&self) -> bool {
        self.record().has_cluster_identity()
    }

    #[must_use]
    pub fn containers(&self) -> Option<&ContainerRuntime> {
        self.containers.as_ref()
    }

    /// The Docker this Machine runs containers on, which a Machine without it refuses.
    pub fn docker(&self) -> Result<&ContainerRuntime, Error> {
        self.containers.as_ref().ok_or(Error::DockerUnavailable)
    }

    /// Restore previously approved local Private Access and ingress placements.
    pub async fn restore_held_at_boot(&self) {
        if let Err(error) = self.restore_private_access().await {
            tracing::warn!(
                error = %ployz_core::error_chain::inline(&error),
                "could not place the Private Access router this Machine held again; it stays as it is until the next `ployz private-access on`"
            );
        }
        let unplaced = match self.restore_doors().await {
            Ok(Some(set)) => set.failure.map(|failure| failure.error.message),
            Ok(None) => None,
            Err(error) => Some(ployz_core::error_chain::inline(&error)),
        };
        if let Some(error) = unplaced {
            tracing::warn!(%error, "could not restore the Ingress Doors this Machine held");
        }
    }

    /// The persisted Local Machine record as last published by its owner.
    #[must_use]
    pub fn record(&self) -> Arc<LocalMachineRecord> {
        self.owner.record()
    }

    #[must_use]
    pub fn owner(&self) -> &RecordOwner {
        &self.owner
    }

    pub(crate) fn require_management_access(&self) -> Result<(), Error> {
        if let Caller::Management(remote) = self.call.caller()
            && !self.record().accepts_management_client(&remote)
        {
            return Err(Error::ManagementRevoked);
        }
        Ok(())
    }

    /// Refuse a slot change from any management client other than Cloud's.
    /// Local-socket callers carry no client key and keep full authority.
    pub fn require_slot_authority(
        caller: Caller,
        record: &LocalMachineRecord,
    ) -> Result<(), Error> {
        let Caller::Management(remote) = caller else {
            return Ok(());
        };
        let label = record.accepted_label(&remote);
        if label.is_some_and(ManagementClientLabel::is_cloud) {
            return Ok(());
        }
        tracing::warn!(
            slot = label.map_or("none", ManagementClientLabel::as_str),
            "refused SetManagementClient: only Cloud manages slots"
        );
        Err(Error::OnlyCloudManagesSlots)
    }

    pub(crate) async fn route_membership(&self) -> Result<crate::route_acks::Membership, Error> {
        self.viewed_route_membership().await
    }

    /// # Errors
    /// Refuses a missing or disputed local membership.
    pub async fn viewed_route_membership(&self) -> Result<crate::route_acks::Membership, Error> {
        let record = self.record();
        record.require_participating()?;
        let view = self
            .machines
            .as_ref()
            .and_then(crate::owners::MachineView::current);
        let projected = crate::owners::ViewedMachines::reproject(&record, view.as_deref());
        Ok(crate::route_acks::required_ackers(&projected))
    }

    /// The other Servers that keep this one's proxy from confirming any route.
    #[must_use]
    pub fn holding_up_routes(&self) -> Vec<(MachineId, ployz_core::MachineName)> {
        (self.machines.as_ref())
            .and_then(crate::owners::MachineView::current)
            .map(|view| view.holding_up(&self.record()))
            .unwrap_or_default()
    }

    /// Refuse a step that `spec`'s proxies would have to confirm while this Server's can't:
    /// the wait after it could only time out. A scan or probe under way gets
    /// [`ROUTES_SETTLE`] to finish first.
    pub async fn require_confirmable_routes(
        &self,
        spec: &ployz_core::ResolvedServiceSpec,
    ) -> Result<(), Error> {
        let Some(machines) = self.machines.as_ref().filter(|_| spec.publishes_hostname()) else {
            return Ok(());
        };
        let mut views = machines.watch();
        let settled = views.wait_for(|_| self.holding_up_routes().is_empty());
        let _ = tokio::time::timeout(ROUTES_SETTLE, settled).await;
        let held_up_by = self.holding_up_routes();
        if held_up_by.is_empty() {
            return Ok(());
        }
        let names = held_up_by.into_iter().map(|(_, name)| name).collect();
        Err(Error::RoutesHeldUp(names))
    }

    /// `container` as `machine` observes it now, with the environment and Config content
    /// a store row drops. `None` when it didn't answer within [`PEER_INSPECT_TIMEOUT`], so
    /// the two guard reads of one In fit the caller's wait.
    pub(crate) async fn inspect_peer(
        &self,
        machine: MachineId,
        container: ContainerId,
    ) -> Option<ContainerDetails> {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(peers) = &self.peers {
            return peers(machine, container).await;
        }
        let before = self.record();
        let peer = before.assignments().iter().find(|row| row.id == machine)?;
        let result = crate::mesh_peer::inspect_peer(
            &peer.name,
            peer.management_address(),
            container,
            PEER_INSPECT_TIMEOUT,
        )
        .await?;
        let after = self.record();
        (after.accepts_machine(peer) && before.directory_checkpoint == after.directory_checkpoint)
            .then_some(result)
    }

    /// The network committed when this Machine founded or joined its Cluster.
    ///
    /// # Errors
    ///
    /// Returns an error until the Machine has its network.
    pub fn cluster_network(&self) -> Result<ipnet::Ipv4Net, Error> {
        self.record()
            .roster_network()
            .ok_or(Error::ClusterNetworkPending)
    }

    /// Live Observation of this Machine's identity, Local Machine Phase, and
    /// advertised reachability.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Network`] when endpoint discovery fails, [`Error::DockerUnavailable`] when requested
    /// telemetry cannot reach Docker, or a Docker error when a telemetry probe fails.
    pub async fn inspect(&self, request: InspectRequest) -> Result<MachineDetails, Error> {
        let record = self.record();
        let token = match request.token {
            Some(token) => Some(
                self.token(token.public_ip, &request.advertised_endpoints)
                    .await?,
            ),
            None => None,
        };
        let advertised_endpoints = if !request.advertised_endpoints.is_empty() {
            request.advertised_endpoints
        } else if let Some(machine) = record.machine() {
            machine.advertised_endpoints.clone()
        } else if let Some(token) = &token {
            token.advertised_endpoints.clone()
        } else {
            discover_network(PublicIpDiscovery::Auto).await?.endpoints
        };
        let telemetry = match request.telemetry {
            ployz_core::InspectTelemetry::None => None,
            ployz_core::InspectTelemetry::BridgeCapacity => {
                let containers = self.docker()?;
                Some(ployz_core::TelemetryObservation::BridgeCapacity {
                    bridge: containers.bridge_capacity().await?,
                })
            }
            ployz_core::InspectTelemetry::Full => {
                let containers = self.docker()?;
                let (host, bridge) =
                    tokio::try_join!(containers.telemetry(), containers.bridge_capacity())?;
                Some(ployz_core::TelemetryObservation::Full { host, bridge })
            }
        };
        let storage = if request.include_storage {
            self.observe_storage().await
        } else {
            None
        };
        let upgrade =
            match crate::installer::upgrade::latest(self.owner.data_dir(), self.owner.run_dir())
                .await
            {
                Ok(upgrade) => upgrade,
                Err(error) => {
                    tracing::warn!(%error, "could not read the latest upgrade attempt");
                    None
                }
            };
        let sealing = if record.has_cluster_identity() {
            SealingKey::observe(self.owner.data_dir())
                .map(|file| file.sealing(record.recovery_seed()))
        } else {
            None
        };
        let recovery_holders = match &sealing {
            Some(ployz_core::Sealing::Held { .. }) => match self.recovery_holders().await {
                Ok(holders) => Some(holders.into_iter().map(|holder| holder.code).collect()),
                Err(error) => {
                    tracing::warn!(%error, "could not read who holds a copy of the Sealing Key");
                    None
                }
            },
            _ => None,
        };
        let rtts = if request.include_rtts && record.phase() == LocalMachinePhase::Participating {
            let samples = self
                .machines
                .as_ref()
                .map(crate::owners::MachineView::rtts)
                .unwrap_or_default();
            self.trusted_rtts(&samples)
        } else {
            Vec::new()
        };
        Ok(MachineDetails {
            id: record.id(),
            phase: record.phase(),
            machine: record.machine().cloned(),
            public_key: record.wireguard_private_key.public_key(),
            advertised_endpoints,
            rtts,
            management_clients: record.management_clients().cloned().collect(),
            devices: record.devices().collect(),
            removed_keys: record.removed_keys().to_vec(),
            removed_grants: record.removed_grants().to_vec(),
            passkeys: record.passkeys().to_vec(),
            grants: record.grants().to_vec(),
            founding: record.founding(),
            telemetry,
            storage,
            upgrade,
            token,
            sealing,
            recovery_holders,
        })
    }

    fn trusted_rtts(
        &self,
        samples: &BTreeMap<String, Duration>,
    ) -> Vec<ployz_core::RttObservation> {
        use super::waypost::owner;
        use ployz_core::authority::Member;

        let record = self.record();
        let Some(member) = owner(&record) else {
            return Vec::new();
        };
        let viewed = self
            .machines
            .as_ref()
            .and_then(crate::owners::MachineView::current);
        record
            .assignments()
            .iter()
            .map(Member::from)
            .filter(|pin| pin.id != member.id)
            .map(|pin| ployz_core::RttObservation {
                machine_id: pin.id,
                name: viewed
                    .as_ref()
                    .and_then(|view| view.get(&pin.id))
                    .filter(|machine| Member::from(*machine) == pin)
                    .map(|machine| machine.name.clone()),
                waypost_rtt_ns: samples
                    .get(pin.id.as_str())
                    .and_then(|rtt| rtt.as_nanos().try_into().ok()),
                path: None,
                wireguard: None,
            })
            .collect()
    }

    /// The Sealing Key this Machine holds as a member of its Cluster, read from its data dir
    /// alone: what a confirmation can carry without a replicated read. A key file that holds
    /// no key, or that could not be read, names none.
    #[must_use]
    pub fn held_sealing(&self, phase: LocalMachinePhase) -> Option<ployz_core::Sealing> {
        held_key(&self.owner, phase).map(|public_key| ployz_core::Sealing::Held { public_key })
    }

    /// The build attest key this Machine derives from the Sealing Key its file holds, on
    /// the phases [`Self::held_sealing`] reports one.
    #[must_use]
    pub fn held_attest(
        &self,
        phase: LocalMachinePhase,
    ) -> Option<ployz_core::authority::AttestKey> {
        self.held_sealing_key(phase)
            .map(|key| key.attest().attest())
    }

    /// The Sealing Key this Machine's file holds, on the phases [`Self::held_sealing`]
    /// reports one.
    pub(crate) fn held_sealing_key(&self, phase: LocalMachinePhase) -> Option<SealingKey> {
        if !has_cluster_identity(&phase) {
            return None;
        }
        SealingKey::load(self.owner.data_dir()).ok().flatten()
    }

    async fn token(
        &self,
        public_ip: PublicIpDiscovery,
        requested_endpoints: &[ployz_core::AdvertisedEndpoint],
    ) -> Result<MachineToken, Error> {
        let record = self.record();
        let discovered = discover_network(public_ip).await?;
        let capacity = host_capacity::observe();
        // A hint for whoever approves this Machine's join; unread, it names nothing.
        let first_key = ployz_core::first_key::FirstKeyFile::beside(self.owner.data_dir())
            .peek()
            .ok()
            .flatten()
            .and_then(|state| state.waiting().map(ployz_core::first_key::LineKey::hint));
        Ok(MachineToken {
            waypost_key: record.waypost_key(),
            id: record.id(),
            public_key: record.wireguard_private_key.public_key(),
            public_ip: discovered.public_ip,
            advertised_endpoints: if requested_endpoints.is_empty() {
                discovered.endpoints
            } else {
                requested_endpoints.to_vec()
            },
            runtime: host_facts::local_runtime(self.owner.data_dir()).await,
            memory_total_bytes: capacity.memory_total_bytes,
            disk_total_bytes: capacity.disk_total_bytes,
            disk_available_bytes: capacity.disk_available_bytes,
            first_key,
        })
    }

    /// Refresh this participating Machine's unpinned public IP and Advertised
    /// Endpoints from discovery, waiting out busy installation admission until
    /// `shutdown`. A failure keeps the stored row.
    pub async fn rediscover_addresses(&self, shutdown: CancellationToken) {
        match self.try_rediscover_addresses(&shutdown).await {
            Ok(Rediscovered::Unchanged) => {}
            Ok(Rediscovered::Updated(machine)) => tracing::info!(
                public_ip = ?machine.public_ip,
                advertised_endpoints = ?machine.advertised_endpoints,
                "rediscovered this Machine's addresses"
            ),
            Ok(Rediscovered::PublicIpLookupFailed) => tracing::warn!(
                "public IP lookup failed; keeping the stored public IP and Advertised Endpoints"
            ),
            Err(error) => tracing::warn!(
                error = %ployz_core::error_chain::inline(&error),
                "could not rediscover this Machine's addresses; keeping the stored ones"
            ),
        }
    }

    async fn try_rediscover_addresses(
        &self,
        shutdown: &CancellationToken,
    ) -> Result<Rediscovered, Error> {
        let record = self.record();
        let pinned = record.pinned_addresses();
        let (LocalMachinePhase::Participating, Some(machine)) = (record.phase(), record.machine())
        else {
            return Ok(Rediscovered::Unchanged);
        };
        if pinned.public_ip && pinned.advertised_endpoints {
            return Ok(Rediscovered::Unchanged);
        }
        let public_ip = match (pinned.public_ip, machine.public_ip) {
            (false, _) => PublicIpDiscovery::Auto,
            (true, Some(address)) => PublicIpDiscovery::Override(address),
            (true, None) => PublicIpDiscovery::Disabled,
        };
        let discovered = discover_network(public_ip).await?;
        let mut retry = REDISCOVERY_RETRY_MIN;
        loop {
            let discovered = discovered.clone();
            match self
                .finish_mutation(move |local| async move {
                    Ok(local
                        .owner
                        .mutate(move |store| store.rediscover(discovered))
                        .await??)
                })
                .await
            {
                Err(Error::Admission(crate::mutation::Error::Busy)) => {}
                outcome => return outcome,
            }
            tokio::select! {
                () = shutdown.cancelled() => return Ok(Rediscovered::Unchanged),
                () = tokio::time::sleep(retry) => {}
            }
            retry = (retry * 2).min(REDISCOVERY_RETRY_MAX);
        }
    }

    /// Apply a local Machine update and best-effort publish it.
    ///
    /// # Errors
    ///
    /// Returns [`Error::EmptyUpdate`] when no field is set,
    /// or fails if the Machine lacks a current verified assignment or the update cannot be saved.
    pub async fn update_machine(
        &self,
        request: UpdateMachineRequest,
    ) -> Result<MachineUpdated, Error> {
        // Policy edits run beside other shared work, and a Build takes no turn, so they
        // affect new admission without waiting for one. The shared turn still checks the
        // caller under a lock every key change takes. Ordinary mutations remain serialized;
        // all updates exclude installation.
        if request.update.is_policy_edit() {
            return self
                .finish_shared(move |local| async move { local.update_admitted(request).await })
                .await;
        }
        self.finish_mutation(move |local| async move { local.update_admitted(request).await })
            .await
    }

    async fn update_admitted(
        &self,
        request: UpdateMachineRequest,
    ) -> Result<MachineUpdated, Error> {
        if request.update.is_empty() {
            return Err(Error::EmptyUpdate);
        }
        let record = self.record();
        record.require_participating()?;
        let view = self
            .machines
            .as_ref()
            .and_then(crate::owners::MachineView::current);
        let visible =
            crate::owners::ViewedMachines::reproject(&record, view.as_deref()).observations;
        let update = request.update;
        // The Machine publisher wakes on the changed record and publishes it.
        let machine = self
            .owner
            .mutate(move |store| store.update(update, &visible))
            .await??;
        Ok(MachineUpdated { machine })
    }
}

/// The public half of the Sealing Key `owner`'s file holds, on the phases a Machine has a
/// Cluster identity in.
pub(super) fn held_key(
    owner: &RecordOwner,
    phase: LocalMachinePhase,
) -> Option<ployz_core::SealingPublicKey> {
    if !has_cluster_identity(&phase) {
        return None;
    }
    SealingKey::observe(owner.data_dir()).and_then(KeyFile::held)
}

fn listed(servers: &[MachineName]) -> String {
    let names: Vec<_> = servers.iter().map(MachineName::as_str).collect();
    format!("Server {}", names.join(", "))
}

fn removal_refusal(refusal: &ployz_core::authority::AuthorityRefusal) -> String {
    use ployz_core::authority::AuthorityRefusal;
    if let AuthorityRefusal::Expired = refusal {
        return "This approval expired. Remove the server again.".to_owned();
    }
    format!("This Server removes another only with your approval: {refusal}")
}

#[cfg(test)]
mod tests {
    use ployz_core::{AdvertisedEndpoint, MachineName};

    fn owner() -> (tempfile::TempDir, crate::machine::RecordOwner) {
        let dir = tempfile::tempdir().unwrap();
        let owner = crate::machine::RecordOwner::spawn(
            crate::machine::LocalMachineStore::open(dir.path()).unwrap(),
        )
        .unwrap();
        (dir, owner)
    }

    #[tokio::test]
    async fn a_confirmation_tells_only_a_sealing_key_a_member_holds() {
        use ployz_core::LocalMachinePhase;
        let (dir, owner) = owner();
        let machine = super::LocalMachine::new(owner);
        assert_eq!(machine.held_sealing(LocalMachinePhase::Participating), None);

        let key = crate::sealing_key::SealingKey::generate();
        crate::sealing_key::SealingKey::set(dir.path(), Some(&key)).unwrap();
        let held = Some(ployz_core::Sealing::Held {
            public_key: key.public_key(),
        });
        assert_eq!(machine.held_sealing(LocalMachinePhase::Participating), held);
        assert_eq!(machine.held_sealing(LocalMachinePhase::Joining), held);
        assert_eq!(machine.held_sealing(LocalMachinePhase::Uninitialized), None);
    }

    #[tokio::test]
    async fn inspect_answers_when_upgrade_evidence_cannot_be_read() {
        let (dir, owner) = owner();
        std::fs::write(dir.path().join("upgrade-attempt.json"), b"not json").unwrap();
        let details = super::LocalMachine::new(owner)
            .inspect(ployz_core::InspectRequest {
                advertised_endpoints: vec![AdvertisedEndpoint("192.0.2.1:51820".parse().unwrap())],
                token: None,
                include_rtts: false,
                include_storage: false,
                telemetry: ployz_core::InspectTelemetry::None,
            })
            .await
            .unwrap();

        assert_eq!(details.upgrade, None);
    }

    #[tokio::test]
    async fn rediscovery_waits_for_installation_admission_then_applies() {
        let dir = tempfile::tempdir().unwrap();
        let public_ip: std::net::IpAddr = "198.51.100.7".parse().unwrap();
        let stale = AdvertisedEndpoint("192.0.2.250:51820".parse().unwrap());
        let mut store = crate::machine::LocalMachineStore::open(dir.path()).unwrap();
        store
            .enroll(ployz_core::EnrollRequest {
                role: ployz_core::EnrollAs::Founder {
                    initial_policy: Default::default(),
                    name: MachineName::parse("edge").unwrap(),
                    cluster_network: "10.210.0.0/16".parse().unwrap(),
                    public_ip: Some(public_ip),
                    advertised_endpoints: vec![stale],
                    grant: None,
                },
                wireguard_mtu: None,
                pinned: ployz_core::PinnedAddresses {
                    public_ip: true,
                    advertised_endpoints: false,
                },
            })
            .unwrap();
        let owner = crate::machine::RecordOwner::spawn(store).unwrap();
        let local = super::LocalMachine::new(owner.clone());
        let upgrade = owner.mutation_gate().try_installation().unwrap();
        let shutdown = tokio_util::sync::CancellationToken::new();

        let rediscovery = tokio::spawn({
            let shutdown = shutdown.clone();
            async move { local.rediscover_addresses(shutdown).await }
        });
        // Paused across the Busy retries at 250ms and 750ms, which never leave the
        // runtime; resumed before the apply waits on the record owner's thread.
        tokio::time::pause();
        tokio::time::sleep(std::time::Duration::from_millis(600)).await;
        let held = owner
            .record()
            .machine()
            .unwrap()
            .advertised_endpoints
            .clone();
        drop(upgrade);
        tokio::time::resume();
        tokio::time::timeout(std::time::Duration::from_secs(10), rediscovery)
            .await
            .unwrap()
            .unwrap();

        assert_eq!(held, vec![stale]);
        let endpoints = owner
            .record()
            .machine()
            .unwrap()
            .advertised_endpoints
            .clone();
        assert!(
            endpoints.contains(&AdvertisedEndpoint(std::net::SocketAddr::new(
                public_ip, 51820
            ))),
            "{endpoints:?}"
        );
        assert!(!endpoints.contains(&stale), "{endpoints:?}");
    }
}
