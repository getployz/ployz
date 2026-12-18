//! Requested and resolved Service configuration with admitted mount graphs.

mod wire;
use wire::{RequestedServiceSpecWire, ResolvedServiceSpecWire, ServiceStorageSpecWire};

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    net::IpAddr,
    num::{NonZeroU16, NonZeroU32},
    time::Duration,
};

use ipnet::IpNet;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::{
    ByteQuantity, CpuNanos, Placement, ServiceConfigGraph, ServiceSpecGraphError,
    ServiceVolumeGraph,
};
use crate::PullPolicy;
use crate::{
    ContainerHostname, ContainerLabels, ContainerPath, EnvValue, ExtraHost, IngressHost,
    IngressLogin, MachinePath, PidMode, RestartPolicy, SealedIdentity, ServiceId, ServiceMount,
    ServiceName, ServiceVolume, ServiceVolumeReference, ValueError,
};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case", tag = "mode")]
pub enum ServiceMode {
    Replicated { replicas: NonZeroU32 },
    Global,
}

#[must_use]
pub fn same_service_mode_kind(left: &ServiceMode, right: &ServiceMode) -> bool {
    std::mem::discriminant(left) == std::mem::discriminant(right)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum HttpProtocol {
    Http,
    Https,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum TransportProtocol {
    Tcp,
    Udp,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum HostBind {
    All,
    Address {
        address: IpAddr,
    },
    Prefix {
        #[ts(as = "String")]
        prefix: IpNet,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(from = "PortPublicationWire", into = "PortPublicationWire")]
#[ts(as = "PortPublicationWire")]
pub enum PortPublication {
    Ingress {
        hostname: IngressHost,
        load_balancer_port: NonZeroU16,
        container_port: NonZeroU16,
        http_protocol: HttpProtocol,
        login: Option<IngressLogin>,
    },
    Host {
        bind: HostBind,
        published_port: NonZeroU16,
        container_port: NonZeroU16,
        transport_protocol: TransportProtocol,
    },
}

#[derive(Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case", tag = "mode")]
#[ts(rename = "PortPublication")]
enum PortPublicationWire {
    Ingress {
        hostname: IngressHost,
        load_balancer_port: NonZeroU16,
        container_port: NonZeroU16,
        http_protocol: HttpProtocol,
    },
    IngressLogin {
        hostname: IngressHost,
        load_balancer_port: NonZeroU16,
        container_port: NonZeroU16,
        http_protocol: HttpProtocol,
        login: IngressLogin,
    },
    Host {
        bind: HostBind,
        published_port: NonZeroU16,
        container_port: NonZeroU16,
        transport_protocol: TransportProtocol,
    },
}

impl From<PortPublicationWire> for PortPublication {
    fn from(wire: PortPublicationWire) -> Self {
        match wire {
            PortPublicationWire::Ingress {
                hostname,
                load_balancer_port,
                container_port,
                http_protocol,
            } => Self::Ingress {
                hostname,
                load_balancer_port,
                container_port,
                http_protocol,
                login: None,
            },
            PortPublicationWire::IngressLogin {
                hostname,
                load_balancer_port,
                container_port,
                http_protocol,
                login,
            } => Self::Ingress {
                hostname,
                load_balancer_port,
                container_port,
                http_protocol,
                login: Some(login),
            },
            PortPublicationWire::Host {
                bind,
                published_port,
                container_port,
                transport_protocol,
            } => Self::Host {
                bind,
                published_port,
                container_port,
                transport_protocol,
            },
        }
    }
}

impl From<PortPublication> for PortPublicationWire {
    fn from(publication: PortPublication) -> Self {
        match publication {
            PortPublication::Ingress {
                hostname,
                load_balancer_port,
                container_port,
                http_protocol,
                login: None,
            } => Self::Ingress {
                hostname,
                load_balancer_port,
                container_port,
                http_protocol,
            },
            PortPublication::Ingress {
                hostname,
                load_balancer_port,
                container_port,
                http_protocol,
                login: Some(login),
            } => Self::IngressLogin {
                hostname,
                load_balancer_port,
                container_port,
                http_protocol,
                login,
            },
            PortPublication::Host {
                bind,
                published_port,
                container_port,
                transport_protocol,
            } => Self::Host {
                bind,
                published_port,
                container_port,
                transport_protocol,
            },
        }
    }
}

#[derive(Clone, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct ConfigSpec {
    pub name: String,
    #[serde(default)]
    pub content: Vec<u8>,
}

impl fmt::Debug for ConfigSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConfigSpec")
            .field("name", &self.name)
            .field("content_len", &self.content.len())
            .finish()
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct ConfigMount {
    pub config_name: String,
    /// Omission defaults to `/{config_name}`. Admitted specs retain the canonical target.
    #[serde(default)]
    pub target: Option<ContainerPath>,
    #[serde(default)]
    pub uid: Option<u64>,
    #[serde(default)]
    pub gid: Option<u64>,
    #[serde(default)]
    pub mode: Option<u32>,
}

/// Docker's healthcheck disable token. Configured commands cannot begin with it.
pub const HEALTHCHECK_DISABLE_SENTINEL: &str = "NONE";

/// A present Healthcheck: disabled, a Docker command, or a Machine-local HTTP probe.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case", tag = "state")]
pub enum HealthcheckSpec {
    Disabled,
    Configured(ConfiguredHealthcheck),
    Http(HttpHealthcheck),
}

impl HealthcheckSpec {
    /// Borrow the Configured payload, if this Healthcheck is Configured.
    #[must_use]
    pub fn as_configured(&self) -> Option<&ConfiguredHealthcheck> {
        match self {
            Self::Configured(configured) => Some(configured),
            Self::Disabled | Self::Http(_) => None,
        }
    }

    /// How long after a start the first passing result is waited for; Disabled never waits.
    #[must_use]
    pub fn deadline(&self) -> Option<Duration> {
        match self {
            Self::Disabled => None,
            Self::Configured(configured) => Some(healthcheck_deadline(Some(configured))),
            Self::Http(check) => Some(Duration::from_secs(u64::from(check.timeout_seconds))),
        }
    }
}

/// How long after a start a Configured Healthcheck's first passing result is
/// waited for: its own deadline, else start period plus retries of interval and
/// timeout, plus a 5s margin. `None` is an image check with unknown timings,
/// which gets Docker's defaults.
#[must_use]
pub fn healthcheck_deadline(healthcheck: Option<&ConfiguredHealthcheck>) -> Duration {
    if let Some(deadline) = healthcheck.and_then(|check| check.deadline_millis) {
        return Duration::from_millis(deadline);
    }
    let interval = healthcheck
        .and_then(|check| check.interval_millis)
        .unwrap_or(30_000);
    let timeout = healthcheck
        .and_then(|check| check.timeout_millis)
        .unwrap_or(30_000);
    let retries = u64::from(healthcheck.and_then(|check| check.retries).unwrap_or(3));
    Duration::from_millis(
        healthcheck
            .and_then(|check| check.start_period_millis)
            .unwrap_or_default()
            .saturating_add(interval.saturating_add(timeout).saturating_mul(retries))
            .saturating_add(5_000),
    )
}

pub const HEALTHCHECK_TIMEOUT_MAX: u16 = 3600;

/// A bounded HTTP probe executed by the owning Machine, without image tooling.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct HttpHealthcheck {
    #[serde(deserialize_with = "http_healthcheck_path")]
    pub path: String,
    pub port: NonZeroU16,
    #[serde(deserialize_with = "http_healthcheck_timeout")]
    pub timeout_seconds: u16,
}

fn http_healthcheck_path<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<String, D::Error> {
    let path = String::deserialize(deserializer)?;
    if !path.starts_with('/') || path.len() > 2000 || path.chars().any(char::is_control) {
        return Err(serde::de::Error::custom(
            "HTTP healthcheck requires an absolute URL path",
        ));
    }
    Ok(path)
}

fn http_healthcheck_timeout<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<u16, D::Error> {
    let seconds = u16::deserialize(deserializer)?;
    if !(1..=HEALTHCHECK_TIMEOUT_MAX).contains(&seconds) {
        return Err(serde::de::Error::custom(
            "HTTP healthcheck timeout must be 1–3600 seconds",
        ));
    }
    Ok(seconds)
}

/// A Healthcheck command that is non-empty and does not begin with Docker's disable sentinel.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(try_from = "Vec<String>", into = "Vec<String>")]
#[ts(type = "[string, ...string[]]")]
pub struct HealthcheckCommand(Vec<String>);

impl HealthcheckCommand {
    /// Parse a Healthcheck command.
    ///
    /// # Errors
    ///
    /// Returns [`ValueError`] when `test` is empty or begins with
    /// [`HEALTHCHECK_DISABLE_SENTINEL`].
    pub fn parse<I, S>(test: I) -> Result<Self, ValueError>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let test = test.into_iter().map(Into::into).collect::<Vec<_>>();
        if test.is_empty()
            || test
                .first()
                .is_some_and(|command| command == HEALTHCHECK_DISABLE_SENTINEL)
        {
            return Err(ValueError::new(
                "healthcheck command",
                test.join(" "),
                "a non-empty command that does not begin with NONE",
            ));
        }
        Ok(Self(test))
    }

    /// The command tokens: never empty, never starting with `NONE`.
    #[must_use]
    pub fn as_slice(&self) -> &[String] {
        &self.0
    }
}

impl From<HealthcheckCommand> for Vec<String> {
    fn from(command: HealthcheckCommand) -> Self {
        command.0
    }
}

impl TryFrom<Vec<String>> for HealthcheckCommand {
    type Error = ValueError;

    fn try_from(test: Vec<String>) -> Result<Self, Self::Error> {
        Self::parse(test)
    }
}

/// Timing and command for a Configured Healthcheck.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct ConfiguredHealthcheck {
    pub test: HealthcheckCommand,
    #[serde(default)]
    pub interval_millis: Option<u64>,
    #[serde(default)]
    pub timeout_millis: Option<u64>,
    #[serde(default)]
    pub start_period_millis: Option<u64>,
    #[serde(default)]
    pub start_interval_millis: Option<u64>,
    #[serde(default)]
    pub retries: Option<u32>,
    /// How long a deploy waits for the first healthy result, overriding the timing-derived wait.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline_millis: Option<u64>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct DeviceMapping {
    pub machine_path: MachinePath,
    pub container_path: ContainerPath,
    pub cgroup_permissions: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct DeviceReservation {
    #[serde(default)]
    pub driver: Option<String>,
    #[serde(default)]
    pub count: Option<i64>,
    #[serde(default)]
    pub device_ids: Vec<String>,
    #[serde(default)]
    pub capabilities: Vec<Vec<String>>,
    #[serde(default)]
    pub options: BTreeMap<String, String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct Ulimit {
    pub soft: i64,
    pub hard: i64,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct ContainerResources {
    #[serde(default)]
    pub cpu_nanos: Option<CpuNanos>,
    #[serde(default)]
    pub memory_bytes: Option<ByteQuantity>,
    #[serde(default)]
    pub memory_reservation_bytes: Option<ByteQuantity>,
    #[serde(default)]
    pub shared_memory_bytes: Option<ByteQuantity>,
    #[serde(default)]
    pub devices: Vec<DeviceMapping>,
    #[serde(default)]
    pub device_reservations: Vec<DeviceReservation>,
    #[serde(default)]
    pub ulimits: BTreeMap<String, Ulimit>,
}

impl ContainerResources {
    /// The limits Docker changes on a running Container.
    #[must_use]
    pub const fn limits(&self) -> ContainerLimits {
        ContainerLimits {
            cpu_nanos: self.cpu_nanos,
            memory_bytes: self.memory_bytes,
            memory_reservation_bytes: self.memory_reservation_bytes,
        }
    }
}

/// The resource limits Docker applies to a running Container in place. Absent
/// means unlimited.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct ContainerLimits {
    #[serde(default)]
    pub cpu_nanos: Option<CpuNanos>,
    #[serde(default)]
    pub memory_bytes: Option<ByteQuantity>,
    #[serde(default)]
    pub memory_reservation_bytes: Option<ByteQuantity>,
}

/// A pre-deploy hook command with at least one argument.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(try_from = "Vec<String>", into = "Vec<String>")]
#[ts(type = "[string, ...string[]]")]
pub struct PreDeployCommand(Vec<String>);

impl PreDeployCommand {
    /// Parse a hook command without applying healthcheck sentinel rules.
    ///
    /// # Errors
    ///
    /// Returns [`ValueError`] when the command has no arguments.
    pub fn parse<I, S>(command: I) -> Result<Self, ValueError>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let command = command.into_iter().map(Into::into).collect::<Vec<_>>();
        if command.is_empty() {
            return Err(ValueError::new(
                "pre-deploy command",
                "",
                "a non-empty command",
            ));
        }
        Ok(Self(command))
    }

    /// The command and its arguments, never empty.
    #[must_use]
    pub fn as_slice(&self) -> &[String] {
        &self.0
    }
}

impl From<PreDeployCommand> for Vec<String> {
    fn from(command: PreDeployCommand) -> Self {
        command.0
    }
}

impl TryFrom<Vec<String>> for PreDeployCommand {
    type Error = ValueError;

    fn try_from(command: Vec<String>) -> Result<Self, Self::Error> {
        Self::parse(command)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct PreDeployHook {
    pub command: PreDeployCommand,
    #[serde(default)]
    pub environment: BTreeMap<String, EnvValue>,
    #[serde(default)]
    pub privileged: Option<bool>,
    #[serde(default)]
    pub timeout_millis: Option<u64>,
    #[serde(default)]
    pub user: Option<String>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct UpdateConfig {
    /// Absence means derive the order from the deploy snapshot.
    #[serde(default)]
    pub order: Option<UpdateOrder>,
    #[serde(default)]
    pub monitor_millis: Option<u64>,
    /// Services whose Volumes a Deploy snapshots before this Service's first new Container
    /// starts. A Server never reads it, so changing it replaces no Container.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<ServiceName>>")]
    pub snapshot_before_start: Vec<ServiceName>,
}

/// Update configuration after deploy-time order resolution.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct ResolvedUpdateConfig {
    pub order: UpdateOrder,
    #[serde(default)]
    pub monitor_millis: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<ServiceName>>")]
    pub snapshot_before_start: Vec<ServiceName>,
}

impl Default for ResolvedUpdateConfig {
    fn default() -> Self {
        Self {
            order: UpdateOrder::StartFirst,
            monitor_millis: None,
            snapshot_before_start: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum UpdateOrder {
    StartFirst,
    /// Stop every old replica, then start every new one.
    StopFirst,
    /// Stop-first one Machine at a time.
    Rolling,
}

impl UpdateOrder {
    /// The old Container stops before its replacement starts.
    #[must_use]
    pub const fn stops_first(self) -> bool {
        matches!(self, Self::StopFirst | Self::Rolling)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpecChange {
    UpToDate,
    NeedsUpdate,
    /// Only the placement or the counts by region differ, on a Replicated Service.
    /// The Container can keep running wherever the new ones still allow its Machine.
    NeedsPlacementUpdate,
    NeedsRecreate,
}

/// Runtime configuration shared by requested and resolved Service Specs.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct ServiceContainerSpec {
    pub image: String,
    #[serde(default)]
    pub command: Vec<String>,
    #[serde(default)]
    pub entrypoint: Vec<String>,
    #[serde(default)]
    pub environment: BTreeMap<String, EnvValue>,
    /// Who the environment's Sealed values were sealed for. Absent while the
    /// environment holds only text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub sealed_identity: Option<SealedIdentity>,
    /// User Docker labels, excluding Ployz's reserved management namespace.
    #[serde(default)]
    pub labels: ContainerLabels,
    /// The container's UTS hostname, with no Ployz identity or routing meaning.
    #[serde(default)]
    pub hostname: Option<ContainerHostname>,
    /// Container-local Docker `/etc/hosts` entries.
    #[serde(default)]
    pub extra_hosts: Vec<ExtraHost>,
    #[serde(default)]
    pub cap_add: Vec<String>,
    #[serde(default)]
    pub cap_drop: Vec<String>,
    #[serde(default)]
    pub healthcheck: Option<HealthcheckSpec>,
    pub pull_policy: PullPolicy,
    #[serde(default)]
    pub init: Option<bool>,
    #[serde(default)]
    pub user: Option<String>,
    #[serde(default)]
    pub working_directory: Option<ContainerPath>,
    #[serde(default)]
    pub tty: bool,
    #[serde(default)]
    pub open_stdin: bool,
    #[serde(default)]
    pub privileged: bool,
    #[serde(default)]
    pub pid_mode: Option<PidMode>,
    #[serde(default)]
    pub resources: ContainerResources,
    /// Docker's StopTimeout; None is Docker's own, 10 seconds.
    #[serde(default)]
    pub stop_timeout_secs: Option<i64>,
    /// Docker's StopSignal, a signal name; None is the image's STOPSIGNAL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub stop_signal: Option<String>,
    #[serde(default)]
    pub sysctls: BTreeMap<String, String>,
    #[serde(default)]
    pub restart: RestartPolicy,
    /// The network namespace the Container joins. Absent means the ployz
    /// bridge. It never names a Container id, the daemon resolves the holder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub network: Option<ServiceNetwork>,
    /// The Volumes this Container may write beside another running Service Container
    /// on one Server: those with Shared Writes on when its Deploy was admitted. Fixed at
    /// create, so turning Shared Writes off reaches a Server with its next Deploy.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    #[ts(optional, as = "Option<Vec<ServiceVolumeReference>>")]
    pub shared_writes: BTreeSet<ServiceVolumeReference>,
}

impl ServiceContainerSpec {
    /// The stop signal a Service gets when it names none: SIGTERM when its start command
    /// replaces the image's, since a shell or framework the image's STOPSIGNAL was chosen
    /// for may not be what runs. None leaves the image's own.
    #[must_use]
    pub fn default_stop_signal(&self) -> Option<&'static str> {
        (!(self.command.is_empty() && self.entrypoint.is_empty()))
            .then(|| ServiceStopSignal::Sigterm.name())
    }
}

/// A network namespace a Container joins instead of the ployz bridge.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ServiceNetwork {
    /// The running reserved Ingress holder on the same Machine.
    IngressHolder,
    /// The Tunnel Origin's own bridge, which the Machine's firewall lets reach only
    /// DNS and Cloudflare's edge.
    Tunnel,
    /// The running reserved Tunnel Origin on the same Machine.
    TunnelOrigin,
    /// A value this build does not know. Creation refuses it.
    #[serde(other)]
    Unrecognized,
}

/// One Service's placement constraints and scoped mounted storage requirements.
/// Storage preparation does not need a container identity or an update strategy.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(try_from = "ServiceStorageSpecWire", into = "ServiceStorageSpecWire")]
#[ts(as = "ServiceStorageSpecWire")]
pub struct ServiceStorageSpec {
    /// Selectors that the preparing Machine must still satisfy.
    pub placement: Placement,
    /// Admitted mounts with Namespace-scoped managed Volume names.
    pub volumes: crate::ResolvedServiceVolumeGraph,
}

impl ServiceStorageSpec {
    /// Scoped Volume declarations and the mounts that use them.
    #[must_use]
    pub fn volume_graph(&self) -> &crate::ResolvedServiceVolumeGraph {
        &self.volumes
    }
}

impl TryFrom<&RequestedServiceSpec> for ServiceStorageSpec {
    type Error = crate::ServiceVolumeGraphError;

    /// Project the requirements after Namespace scoping.
    ///
    /// # Errors
    /// Rejects managed Volumes whose Namespace scope is unresolved.
    fn try_from(spec: &RequestedServiceSpec) -> Result<Self, Self::Error> {
        Ok(Self {
            placement: spec.placement.clone(),
            volumes: spec.volume_graph().clone().try_into()?,
        })
    }
}

impl From<&ResolvedServiceSpec> for ServiceStorageSpec {
    fn from(spec: &ResolvedServiceSpec) -> Self {
        Self {
            placement: spec.placement.clone(),
            volumes: spec.volume_graph().clone(),
        }
    }
}

/// Normalized deploy input before placement and container-specific resolution.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(
    try_from = "RequestedServiceSpecWire",
    into = "RequestedServiceSpecWire"
)]
#[ts(as = "RequestedServiceSpecWire")]
pub struct RequestedServiceSpec {
    pub name: ServiceName,
    pub mode: ServiceMode,
    pub container: ServiceContainerSpec,
    pub placement: Placement,
    /// How many replicas run in each region, for a Service that sets its replicas by
    /// region. It runs only on Servers in these regions, and `mode` holds their sum.
    /// Empty for one count. For replicas set by rows, each region's sum of its rows.
    pub regions: BTreeMap<crate::Region, std::num::NonZeroU32>,
    /// The rows of a Service that sets its replicas by rows, in authored order. Each runs
    /// its count on its own Servers, and `regions` holds their sums. Empty otherwise.
    pub rows: Vec<crate::ReplicaRowSpec>,
    /// Where new replicas go first and which Servers they skip. Only the planner reads
    /// it; a Server neither checks nor signs it.
    pub preferences: Option<Box<crate::PlacementPreferences>>,
    pub ports: Vec<PortPublication>,
    pub mount_graph: crate::ServiceMountGraph,
    pub pre_deploy: Option<PreDeployHook>,
    pub update: UpdateConfig,
}

/// The exact, fully resolved Service Spec attached to one created container.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(try_from = "ResolvedServiceSpecWire", into = "ResolvedServiceSpecWire")]
#[ts(as = "ResolvedServiceSpecWire")]
pub struct ResolvedServiceSpec {
    pub service_id: ServiceId,
    pub name: ServiceName,
    pub mode: ServiceMode,
    pub container: ServiceContainerSpec,
    pub placement: Placement,
    /// As [`RequestedServiceSpec::regions`], the same on every replica.
    pub regions: BTreeMap<crate::Region, std::num::NonZeroU32>,
    /// As [`RequestedServiceSpec::rows`], the same on every replica.
    pub rows: Vec<crate::ReplicaRowSpec>,
    pub preferences: Option<Box<crate::PlacementPreferences>>,
    pub ports: Vec<PortPublication>,
    pub mount_graph: crate::ResolvedServiceMountGraph,
    pub pre_deploy: Option<PreDeployHook>,
    pub update: ResolvedUpdateConfig,
}

impl RequestedServiceSpec {
    /// This Service on the Servers of `region` alone, to find the Servers that take one
    /// region's replicas.
    #[must_use]
    pub fn held_to(&self, region: &crate::Region) -> Self {
        let mut held = self.clone();
        held.placement.constraints.insert(region.constraint());
        held
    }

    /// This Service held to the share of its replicas `machine` is in: the first of its
    /// rows that matches it, or its region's count. None when it is in none, or the
    /// Service sets neither rows nor counts by region.
    #[must_use]
    pub fn held_on(&self, machine: &impl crate::MachineFacts) -> Option<Self> {
        if !self.rows.is_empty() {
            return self
                .rows
                .iter()
                .find(|row| row.admits(machine))
                .map(|row| self.held_to_row(row));
        }
        let region = crate::Region::of(machine);
        self.regions
            .contains_key(&region)
            .then(|| self.held_to(&region))
    }

    #[must_use]
    pub fn held_to_row(&self, row: &crate::ReplicaRowSpec) -> Self {
        let mut held = self.clone();
        held.rows = vec![row.clone()];
        held.regions = [(row.region.clone(), row.count)].into();
        held
    }

    /// Admitted Volume declarations and mounts.
    #[must_use]
    pub fn volume_graph(&self) -> &ServiceVolumeGraph {
        self.mount_graph.volume_graph()
    }
    /// Admitted Config declarations and mounts.
    #[must_use]
    pub fn config_graph(&self) -> &ServiceConfigGraph {
        self.mount_graph.config_graph()
    }

    /// Replace Volume declarations atomically while preserving combined mount admission.
    ///
    /// # Errors
    /// Rejects colliding or root destinations.
    pub fn set_volume_graph(
        &mut self,
        volumes: ServiceVolumeGraph,
    ) -> Result<(), ServiceSpecGraphError> {
        self.mount_graph = self.mount_graph.with_volumes(volumes)?;
        Ok(())
    }

    /// Replace Config declarations atomically while preserving combined mount admission.
    ///
    /// # Errors
    /// Rejects colliding or root destinations.
    pub fn set_config_graph(
        &mut self,
        configs: ServiceConfigGraph,
    ) -> Result<(), ServiceSpecGraphError> {
        self.mount_graph = self.mount_graph.with_configs(configs)?;
        Ok(())
    }

    /// Service Volume definitions in this spec's graph.
    #[must_use]
    pub fn volumes(&self) -> &[ServiceVolume] {
        self.volume_graph().volumes()
    }

    #[must_use]
    pub fn mounts(&self) -> &[ServiceMount] {
        self.volume_graph().mounts()
    }

    #[must_use]
    pub fn configs(&self) -> &[ConfigSpec] {
        self.config_graph().configs()
    }

    #[must_use]
    pub fn config_mounts(&self) -> &[ConfigMount] {
        self.config_graph().mounts()
    }

    /// Copy this spec onto a Service Container after placement.
    ///
    /// # Errors
    ///
    /// Rejects managed sources that have not been scoped to a Namespace.
    pub fn to_resolved(
        &self,
        service_id: ServiceId,
        update: ResolvedUpdateConfig,
    ) -> Result<ResolvedServiceSpec, crate::ServiceVolumeGraphError> {
        Ok(ResolvedServiceSpec {
            service_id,
            name: self.name.clone(),
            mode: self.mode.clone(),
            container: self.container.clone(),
            placement: self.placement.clone(),
            regions: self.regions.clone(),
            rows: self.rows.clone(),
            preferences: self.preferences.clone(),
            ports: self.ports.clone(),
            mount_graph: self.mount_graph.clone().try_into()?,
            pre_deploy: self.pre_deploy.clone(),
            update,
        })
    }
}

impl ResolvedServiceSpec {
    #[must_use]
    pub fn publishes_hostname(&self) -> bool {
        self.ports
            .iter()
            .any(|port| matches!(port, crate::PortPublication::Ingress { .. }))
    }

    /// Admitted Volume declarations and mounts.
    #[must_use]
    pub fn volume_graph(&self) -> &crate::ResolvedServiceVolumeGraph {
        self.mount_graph.volume_graph()
    }
    /// Admitted Config declarations and mounts.
    #[must_use]
    pub fn config_graph(&self) -> &ServiceConfigGraph {
        self.mount_graph.config_graph()
    }

    /// Replace Volume declarations atomically while preserving combined mount admission.
    ///
    /// # Errors
    /// Rejects colliding or root destinations.
    pub fn set_volume_graph(
        &mut self,
        volumes: crate::ResolvedServiceVolumeGraph,
    ) -> Result<(), ServiceSpecGraphError> {
        self.mount_graph = self.mount_graph.with_volumes(volumes)?;
        Ok(())
    }

    /// Service Volume definitions in this spec's graph.
    #[must_use]
    pub fn volumes(&self) -> &[ServiceVolume] {
        self.volume_graph().volumes()
    }

    #[must_use]
    pub fn mounts(&self) -> &[ServiceMount] {
        self.volume_graph().mounts()
    }

    #[must_use]
    pub fn configs(&self) -> &[ConfigSpec] {
        self.config_graph().configs()
    }

    #[must_use]
    pub fn config_mounts(&self) -> &[ConfigMount] {
        self.config_graph().mounts()
    }

    /// Record no Healthcheck as Disabled, for a Container Docker runs with no probe.
    /// Returns whether the spec changed.
    ///
    /// Up to 0.2.4, a Service set to none lowered to no Healthcheck. Today a user
    /// Service only lowers through `lower_deployment`, which always sets one, so on a
    /// user Container this is a legacy record, and with no probe running Disabled
    /// describes it exactly. Without this, the first Deploy after the upgrade would
    /// recreate it (#3023). The system Namespace stores none on purpose and is never
    /// adopted.
    pub fn adopt_unprobed(&mut self) -> bool {
        if self.container.healthcheck.is_some() {
            return false;
        }
        self.container.healthcheck = Some(HealthcheckSpec::Disabled);
        true
    }

    /// Rebuild the deploy input this resolved spec came from.
    #[must_use]
    pub fn to_requested(&self) -> RequestedServiceSpec {
        RequestedServiceSpec {
            name: self.name.clone(),
            mode: self.mode.clone(),
            container: self.container.clone(),
            placement: self.placement.clone(),
            regions: self.regions.clone(),
            rows: self.rows.clone(),
            preferences: self.preferences.clone(),
            ports: self.ports.clone(),
            mount_graph: self.mount_graph.to_requested(),
            pre_deploy: self.pre_deploy.clone(),
            update: UpdateConfig {
                order: Some(self.update.order),
                monitor_millis: self.update.monitor_millis,
                snapshot_before_start: self.update.snapshot_before_start.clone(),
            },
        }
    }
}

mod serving_shape;
pub use serving_shape::{ServingShape, global_creation_key};

mod comparison;
pub use comparison::{compare_observed, compare_specs};

/// The signal that asks a replica to stop.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "UPPERCASE")]
pub enum ServiceStopSignal {
    Sigterm,
    Sigint,
    Sigquit,
    Sighup,
    Sigusr1,
    Sigusr2,
    Sigwinch,
}

impl ServiceStopSignal {
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Sigterm => "SIGTERM",
            Self::Sigint => "SIGINT",
            Self::Sigquit => "SIGQUIT",
            Self::Sighup => "SIGHUP",
            Self::Sigusr1 => "SIGUSR1",
            Self::Sigusr2 => "SIGUSR2",
            Self::Sigwinch => "SIGWINCH",
        }
    }
}

/// Seconds a replica has to stop when `stopGracePeriod` is unset.
pub const STOP_GRACE_PERIOD_DEFAULT: u16 = 30;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn update_order_parses_rolling_and_defaults_to_start_first() {
        let config: UpdateConfig = serde_json::from_value(json!({"order": "rolling"})).unwrap();
        assert_eq!(config.order, Some(UpdateOrder::Rolling));
        assert!(UpdateOrder::Rolling.stops_first());
        assert!(!UpdateOrder::StartFirst.stops_first());
        let config: UpdateConfig = serde_json::from_value(json!({})).unwrap();
        assert_eq!(config.order, None);
        assert_eq!(
            ResolvedUpdateConfig::default().order,
            UpdateOrder::StartFirst
        );
    }

    #[test]
    fn config_debug_prints_content_length_not_bytes() {
        let config = ConfigSpec {
            name: "settings".into(),
            content: b"token=secret".to_vec(),
        };
        assert_eq!(
            format!("{config:?}"),
            r#"ConfigSpec { name: "settings", content_len: 12 }"#
        );
    }

    #[test]
    fn resource_quantities_reject_negative_and_overflow_on_the_wire() {
        for field in [
            "cpu_nanos",
            "memory_bytes",
            "memory_reservation_bytes",
            "shared_memory_bytes",
        ] {
            for invalid in [json!(-1), json!(9_223_372_036_854_775_808_u64)] {
                assert!(
                    serde_json::from_value::<ContainerResources>(json!({field: invalid})).is_err(),
                    "{field}"
                );
            }
            for valid in [json!(0), json!(9_223_372_036_854_775_807_i64)] {
                let resources: ContainerResources =
                    serde_json::from_value(json!({field: valid})).unwrap();
                assert_eq!(
                    serde_json::to_value(resources).unwrap().get(field),
                    Some(&valid)
                );
            }
        }
        let resources: ContainerResources = serde_json::from_value(json!({
            "ulimits": {"nofile": {"soft": -1, "hard": -1}},
            "device_reservations": [{"count": -1}]
        }))
        .unwrap();
        assert_eq!(resources.ulimits.get("nofile").unwrap().soft, -1);
        assert_eq!(
            resources.device_reservations.first().unwrap().count,
            Some(-1)
        );
    }

    #[test]
    fn pre_deploy_hook_rejects_empty_command_on_the_wire() {
        assert!(PreDeployCommand::parse(Vec::<String>::new()).is_err());
        assert!(serde_json::from_value::<PreDeployHook>(json!({"command": []})).is_err());
        let mut requested = json!({
            "name": "api", "mode": {"mode": "replicated", "replicas": 1},
            "container": {"image": "alpine", "pull_policy": "missing"},
            "pre_deploy": {"command": ["migrate"]}
        });
        serde_json::from_value::<RequestedServiceSpec>(requested.clone()).unwrap();
        *requested.pointer_mut("/pre_deploy/command").unwrap() = json!([]);
        assert!(serde_json::from_value::<RequestedServiceSpec>(requested).is_err());
        for command in [json!(["NONE"]), json!(["sh", "-c", "migrate"])] {
            let hook: PreDeployHook = serde_json::from_value(json!({"command": command})).unwrap();
            assert_eq!(
                serde_json::to_value(hook).unwrap().get("command").unwrap(),
                &command
            );
        }
    }

    fn configured(test: &[&str]) -> HealthcheckSpec {
        HealthcheckSpec::Configured(ConfiguredHealthcheck {
            test: HealthcheckCommand::parse(test.iter().copied()).unwrap(),
            interval_millis: Some(1_000),
            timeout_millis: Some(2_000),
            start_period_millis: Some(3_000),
            start_interval_millis: Some(4_000),
            retries: Some(5),
            deadline_millis: None,
        })
    }

    #[test]
    fn healthcheck_command_rejects_empty_and_disable_sentinel() {
        assert!(HealthcheckCommand::parse(Vec::<String>::new()).is_err());
        assert!(HealthcheckCommand::parse(["NONE"]).is_err());
        assert!(HealthcheckCommand::parse(["NONE", "CMD", "true"]).is_err());
        assert_eq!(
            HealthcheckCommand::parse(["CMD", "true"])
                .unwrap()
                .as_slice(),
            ["CMD", "true"]
        );
    }

    #[test]
    fn healthcheck_spec_serializes_disabled_and_configured() {
        assert_eq!(
            serde_json::to_value(HealthcheckSpec::Disabled).unwrap(),
            json!({ "state": "disabled" })
        );
        assert_eq!(
            serde_json::from_value::<HealthcheckSpec>(json!({ "state": "disabled" })).unwrap(),
            HealthcheckSpec::Disabled
        );
        let configured = configured(&["CMD", "true"]);
        let value = serde_json::to_value(&configured).unwrap();
        assert_eq!(
            value,
            json!({
                "state": "configured",
                "test": ["CMD", "true"],
                "interval_millis": 1000,
                "timeout_millis": 2000,
                "start_period_millis": 3000,
                "start_interval_millis": 4000,
                "retries": 5
            })
        );
        assert_eq!(
            serde_json::from_value::<HealthcheckSpec>(value).unwrap(),
            configured
        );
    }

    #[test]
    fn healthcheck_spec_rejects_empty_configured_and_sentinel_command() {
        for invalid in [
            json!({ "state": "configured", "test": [] }),
            json!({ "state": "configured", "test": ["NONE"] }),
            json!({ "state": "configured", "test": ["NONE", "CMD", "true"] }),
            json!({ "test": ["CMD", "true"], "disabled": true }),
        ] {
            assert!(
                serde_json::from_value::<HealthcheckSpec>(invalid.clone()).is_err(),
                "{invalid} should be rejected"
            );
        }
    }

    #[test]
    fn disabled_healthchecks_compare_equal() {
        let left: HealthcheckSpec = serde_json::from_value(json!({ "state": "disabled" })).unwrap();
        let right: HealthcheckSpec =
            serde_json::from_value(json!({ "state": "disabled", "interval_millis": 9 })).unwrap();
        assert_eq!(left, right);
        assert_eq!(left, HealthcheckSpec::Disabled);
        assert_ne!(left, configured(&["CMD", "true"]));
    }
}
