//! Lower resolved Cloud service settings to typed runtime deployment requests.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    BuildMethod, ConfigError, FileMode, ServiceCommand, ServiceConfig, ServiceEnvValue,
    ServiceHealthcheck, ServiceSource, ValuePart, VolumeKind, parse_service_config,
};
use crate::{
    ByteQuantity, ConfigFileName, ConfigMount, ConfigName, ConfigSpec, ConfiguredHealthcheck,
    ContainerResources, CpuNanos, DependencyCondition, DeployIntent, EnvValue, HealthcheckCommand,
    HealthcheckSpec, HttpHealthcheck, HttpProtocol, IngressHost, Namespace, Operator, Placement,
    PlanOptions, PortPublication, PreDeployCommand, PreDeployHook, PruneScope, PullPolicy,
    RawVolumeSource, Region, RequestedServiceSpec, RestartPolicy, SealedIdentity, ServiceAttempt,
    ServiceConfigGraph, ServiceContainerSpec, ServiceDependency, ServiceMode, ServiceMount,
    ServiceName, ServiceRemovals, ServiceVolume, ServiceVolumeGraph, UpdateConfig, VolumeDriver,
};

pub const DEFAULT_SERVICE_PORT: u16 = 8080;

struct PortVariable<'a> {
    environment: &'a BTreeMap<String, EnvValue>,
    read: bool,
}

impl PortVariable<'_> {
    fn target_port(
        &mut self,
        explicit: Option<u16>,
        path: &str,
    ) -> Result<std::num::NonZeroU16, ConfigError> {
        let port = match explicit {
            Some(port) => Some(port),
            None => {
                self.read = true;
                match self.environment.get("PORT") {
                    None => Some(DEFAULT_SERVICE_PORT),
                    Some(value) => value.text().and_then(|value| value.parse().ok()),
                }
            }
        };
        port.and_then(std::num::NonZeroU16::new).ok_or_else(|| {
            ConfigError::at(path, "Expected a target port or PORT variable from 1–65535")
        })
    }
}

/// Who a Service's Sealed values open for: only a Deploy that knows its Organization
/// and Environment, of an authored Service, carries them.
fn sealed_identity(
    sealed_for: Option<&SealedFor>,
    service_id: Option<&str>,
) -> Result<SealedIdentity, ConfigError> {
    let sealed = || ConfigError::at("env", "A sealed value needs the Deploy's Environment");
    let sealed_for = sealed_for.ok_or_else(sealed)?;
    let service = service_id
        .and_then(|id| uuid::Uuid::parse_str(id).ok())
        .ok_or_else(sealed)?;
    Ok(SealedIdentity {
        organization: sealed_for.organization.clone(),
        environment: sealed_for.environment,
        service,
    })
}

/// Captured node settings plus adapter-resolved runtime inputs for one Namespace.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LowerDeploymentInput {
    /// The Namespace every lowered Service runs in.
    pub namespace: Namespace,
    /// Each Service's captured settings and resolved inputs.
    pub snapshots: Vec<LowerDeploymentSnapshot>,
    /// The Volumes the Namespace holds; mounts of any other are left out.
    #[serde(default)]
    pub volumes: Vec<LowerDeploymentVolume>,
    /// The Configs the Namespace holds, their files resolved; mounts of any other are
    /// left out. Written only when there are some, so inputs from before Configs read the same.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub configs: Vec<LowerDeploymentConfig>,
    /// Service ID by lineage, from the attempt's frozen variable producers. References
    /// resolved through it order the deploy.
    #[serde(default)]
    pub lineages: BTreeMap<String, String>,
    /// Omitted preserves partial-deploy behavior; empty reconciles the complete target.
    pub selected: Option<Vec<ServiceAttempt>>,
    /// Services this Deploy retires, each also in `selected` when it names any.
    /// Written only when there are some.
    #[serde(default, skip_serializing_if = "ServiceRemovals::is_empty")]
    pub removals: ServiceRemovals,
    /// What a full Deploy removes beyond `removals`. Written only when limited, so
    /// inputs from before it read the same.
    #[serde(default, skip_serializing_if = "PruneScope::is_namespace")]
    pub prune: PruneScope,
    /// The Cluster Domain generated domains were expanded under, when any were.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cluster_domain: Option<IngressHost>,
    /// Whose Sealing Key opens a Sealed value in `resolved_env`: the Organization and
    /// Environment the Deploy is for. Required once any Service's env holds one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sealed_for: Option<SealedFor>,
    /// The region every Service is kept in: the Environment's default. Written only
    /// when set, so inputs from before regions read the same; none is default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<Region>,
}

impl LowerDeploymentInput {
    /// What the build of Service `service` takes: its own snapshot, nothing selected and
    /// nothing retired. A build reads no Config, and Config files may hold secrets.
    #[must_use]
    pub fn narrowed_to(mut self, service: &ServiceName) -> Self {
        self.configs = Vec::new();
        self.removals = ServiceRemovals::default();
        self.snapshots.retain(|snapshot| snapshot.serves(service));
        self.selected = Some(Vec::new());
        self
    }
}

/// The Organization and Environment a Deploy's Sealed values were sealed for.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SealedFor {
    pub organization: String,
    pub environment: uuid::Uuid,
}

/// One Service's captured settings and the runtime inputs resolved for it.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LowerDeploymentSnapshot {
    /// The authored Service's ID, when it has one: references to it resolve by it.
    pub service_id: Option<String>,
    /// Its authored Service settings, as captured.
    pub config: Value,
    /// Replicas overriding the authored count, such as a PR Environment's one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replicas: Option<u8>,
    /// Its variables with every reference resolved, by key. A value sealed in the
    /// browser stays Sealed, or a Template around it, for the Machine to open.
    #[serde(default)]
    pub resolved_env: BTreeMap<String, EnvValue>,
    /// Run in order after the service's own pre-deploy command, in the same hook.
    #[serde(default)]
    pub setup_commands: Vec<String>,
    /// How Ployz builds the image its source was replaced with; None when the Service
    /// pulls its authored image. A Railpack image keeps its shell ENTRYPOINT for the
    /// start command, any other has the start command replace it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub built_with: Option<BuildMethod>,
}

impl LowerDeploymentSnapshot {
    /// Whether this snapshot's config names Service `service`.
    pub fn serves(&self, service: &ServiceName) -> bool {
        self.config.pointer("/privateDns").and_then(Value::as_str) == Some(service.as_str())
    }

    /// Built by `method` from a source that is not an image yet: the config's source
    /// becomes the pending image of Service `service`, which binding replaces with
    /// verified content.
    pub fn build_with(&mut self, method: BuildMethod, service: &ServiceName) {
        self.built_with = Some(method);
        if let Some(config) = self.config.as_object_mut() {
            config.insert(
                "source".into(),
                serde_json::to_value(ServiceSource::pending(service))
                    .expect("a Service source is JSON"),
            );
        }
    }
}

/// One Volume the Namespace holds.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LowerDeploymentVolume {
    /// The authored Volume's ID, as mounts name it.
    pub volume_resource_id: String,
    /// Fixed once the Volume's first Deployment is requested.
    pub storage: VolumeKind,
    /// A Deploy applied it, so its data is on some Server. Written only when set.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deployed: bool,
    /// Where its data began, once an approval recorded it. None for a Volume still to be
    /// born and for one from before births, whose mounts read as Legacy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub birth: Option<crate::VolumeBirth>,
    /// The Server an earlier Deployment chose for its first copy. Written only when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_copy: Option<crate::MachineId>,
    /// A staged move fills it from this Volume, by resource ID. Written only when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moved_from: Option<(String, crate::config::Moved)>,
    /// Shared Writes were on when the Deploy was admitted, so each Container that mounts
    /// it may run beside another on its Server. Written only when set.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shared_writes: bool,
}

/// One Config the Namespace holds, its references resolved.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LowerDeploymentConfig {
    /// The authored Config's ID, as mounts name it.
    pub config_resource_id: String,
    pub name: ConfigName,
    /// The Service lineages its files reference: Services mounting it wait for them.
    #[serde(default)]
    pub references: BTreeSet<String>,
    pub files: BTreeMap<ConfigFileName, LowerDeploymentConfigFile>,
}

/// One resolved Config file and the owner and mode it is mounted with.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LowerDeploymentConfigFile {
    pub content: String,
    pub mode: FileMode,
    pub uid: u32,
    pub gid: u32,
}

impl std::fmt::Debug for LowerDeploymentConfigFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LowerDeploymentConfigFile")
            .field("content_len", &self.content.len())
            .field("mode", &self.mode)
            .field("uid", &self.uid)
            .field("gid", &self.gid)
            .finish()
    }
}

/// Lower captured authored settings and adapter-supplied image/environment inputs.
/// No source lookup, build, provider execution, or Cluster observation occurs here.
/// Missing PORT defaults to 8080; authored values take precedence, including invalid ones.
/// Domains without an explicit target use that same container PORT. An HTTP healthcheck probes
/// the port every domain sends traffic to; with no domains, or domains on different ports, PORT.
/// Each mounted Config file mounts read-only at `<dir>/<file>`, named `<config>/<file>`.
///
/// # Errors
/// Returns ConfigError when a source lacks a pullable image, a setting is unsupported by the runtime,
/// or resolved ports, limits, mounts, or commands cannot form a valid runtime request.
pub fn lower_deployment(input: LowerDeploymentInput) -> Result<DeployIntent, ConfigError> {
    let volume_sources: BTreeMap<_, _> = input
        .volumes
        .iter()
        .map(|v| {
            // A birth from another Namespace names data that Environment approved, never
            // this one's, so the Volume starts as a new one here.
            let birth = v
                .birth
                .as_ref()
                .filter(|birth| birth.namespace == input.namespace);
            (
                v.volume_resource_id.as_str(),
                (v.storage, v.deployed, birth, v.shared_writes),
            )
        })
        .collect();
    let config_sources: BTreeMap<_, _> = input
        .configs
        .iter()
        .map(|c| (c.config_resource_id.as_str(), c))
        .collect();
    let snapshots = input
        .snapshots
        .into_iter()
        .map(|mut snapshot| Ok((parse_service_config(snapshot.config.take())?, snapshot)))
        .collect::<Result<Vec<_>, ConfigError>>()?;
    let dependencies = deployment_dependencies(&snapshots, &input.lineages, &config_sources)?;
    let namespace = &input.namespace;
    let sources = Sources {
        namespace,
        sealed_for: input.sealed_for.as_ref(),
        volumes: &volume_sources,
        configs: &config_sources,
        region: input.region.as_ref(),
    };
    let first_copies = input
        .volumes
        .iter()
        .filter_map(|volume| {
            let machine = volume
                .first_copy
                .or_else(|| volume.moved_from.as_ref().map(|(_, moved)| moved.to))?;
            let name = crate::DockerVolumeName::for_resource(&volume.volume_resource_id).ok()?;
            Some((namespace.volume_name(&name), machine))
        })
        .collect();
    let moves = input
        .volumes
        .iter()
        .filter_map(|volume| {
            let (from, moved) = volume.moved_from.as_ref()?;
            let name = crate::DockerVolumeName::for_resource(&volume.volume_resource_id).ok()?;
            let from = crate::DockerVolumeName::for_resource(from).ok()?;
            Some((
                namespace.volume_name(&name),
                crate::VolumeMove {
                    from: namespace.volume_name(&from),
                    to: moved.to,
                    max_downtime_secs: moved.max_downtime_secs,
                    keep_mirror: moved.keep_mirror,
                },
            ))
        })
        .collect();
    let mut target: Vec<RequestedServiceSpec> = Vec::new();
    let mut volume_names = BTreeMap::new();
    let mut deployed_volumes = BTreeSet::new();
    for (parsed, snapshot) in snapshots {
        let Some(lowered) = lower_snapshot(&sources, parsed, snapshot)? else {
            continue;
        };
        volume_names.extend(lowered.volume_names);
        deployed_volumes.extend(lowered.deployed_volumes);
        target.push(lowered.spec);
    }
    let selected = input.selected.unwrap_or_else(|| {
        target
            .iter()
            .map(|spec| ServiceAttempt {
                name: spec.name.clone(),
            })
            .collect()
    });
    Ok(DeployIntent::new(
        input.namespace,
        target,
        PlanOptions {
            admitted_prune: crate::AdmittedPrune::default(),
            force_recreate: false,
            recreate: std::collections::BTreeSet::new(),
            skip_health_monitor: false,
            placement_seed: 0,
            selected,
            removals: input.removals,
            operator: Operator::default(),
            block_unmountable: false,
            prune: input.prune,
            ended_runs: std::collections::BTreeSet::new(),
            signed: std::collections::BTreeSet::new(),
            tidied: std::collections::BTreeSet::new(),
            returning: std::collections::BTreeMap::new(),
        },
    )
    .with_dependencies(dependencies)
    .with_volume_names(volume_names)
    .with_deployed_volumes(deployed_volumes)
    .with_first_copies(first_copies)
    .with_moves(moves)
    .with_cluster_domain(input.cluster_domain))
}

/// What the Namespace holds and the Deploy is for, as every Service's lowering reads it.
struct Sources<'a> {
    namespace: &'a Namespace,
    sealed_for: Option<&'a SealedFor>,
    /// Storage, whether a Deploy applied it, the birth its mounts carry, and whether it
    /// has Shared Writes on.
    volumes: &'a BTreeMap<&'a str, (VolumeKind, bool, Option<&'a crate::VolumeBirth>, bool)>,
    configs: &'a BTreeMap<&'a str, &'a LowerDeploymentConfig>,
    region: Option<&'a Region>,
}

struct LoweredService {
    spec: RequestedServiceSpec,
    /// The declared name a physical Docker Volume was mounted under.
    volume_names: BTreeMap<crate::DockerVolumeName, String>,
    deployed_volumes: BTreeSet<crate::DockerVolumeName>,
}

/// A Service's mounted Volumes, and what the Deploy Intent records about them by physical name.
struct LoweredVolumes {
    volumes: Vec<ServiceVolume>,
    mounts: Vec<ServiceMount>,
    names: BTreeMap<crate::DockerVolumeName, String>,
    deployed: BTreeSet<crate::DockerVolumeName>,
    shared: BTreeSet<crate::ServiceVolumeReference>,
}

struct LoweredConfigs {
    configs: Vec<ConfigSpec>,
    mounts: Vec<ConfigMount>,
}

struct Limits {
    replicas: super::Replicas,
    cpu_nanos: Option<CpuNanos>,
    memory_bytes: Option<i64>,
    restart: RestartPolicy,
}

/// One Service's lowering, part by part in the order a refusal is raised; `None` when it
/// has no source yet.
fn lower_snapshot(
    sources: &Sources<'_>,
    parsed: ServiceConfig,
    snapshot: LowerDeploymentSnapshot,
) -> Result<Option<LoweredService>, ConfigError> {
    let ServiceConfig {
        settings: config,
        mounts: configured_mounts,
        configs: configured_configs,
        ..
    } = parsed;
    let image = match &config.source {
        ServiceSource::Empty { .. } => return Ok(None),
        ServiceSource::Git { .. } | ServiceSource::ImageFrom { .. } => {
            return Err(ConfigError::at(
                "source",
                "Git service is missing a pullable image",
            ));
        }
        ServiceSource::Image { image, .. } => image,
    };
    let (mut environment, sealed_identity) = lower_environment(
        snapshot.resolved_env,
        sources.sealed_for,
        snapshot.service_id.as_deref(),
    )?;
    let mut port_variable = PortVariable {
        environment: &environment,
        read: config.routes.is_empty()
            && !matches!(
                config.healthcheck,
                ServiceHealthcheck::Http { port: Some(_), .. }
            ),
    };
    let route_ports = config
        .routes
        .iter()
        .map(|route| port_variable.target_port(route.target_port, "routes"))
        .collect::<Result<Vec<_>, _>>()?;
    let healthcheck = lower_healthcheck(&config.healthcheck, &route_ports, &mut port_variable)?;
    if port_variable.read {
        environment
            .entry("PORT".into())
            .or_insert_with(|| EnvValue::Text(DEFAULT_SERVICE_PORT.to_string()));
    }
    let limits = lower_limits(&config, snapshot.replicas)?;
    let LoweredVolumes {
        volumes,
        mounts,
        names: volume_names,
        deployed: deployed_volumes,
        shared: shared_writes,
    } = lower_volumes(sources, configured_mounts)?;
    let configs = lower_configs(sources, configured_configs)?;
    let ports = lower_ports(&config.routes, route_ports)?;
    // Managed hostnames are Cloud's authored shorthand; Cloud expands them into
    // explicit routes before lowering because only it knows the Cluster Domain.
    if !config.managed_hostnames.is_empty() {
        return Err(ConfigError::at(
            "managedHostnames",
            "Expand managed hostnames into explicit routes before deploying",
        ));
    }
    let pre_deploy = lower_hook(
        config.pre_deploy_command.as_ref(),
        snapshot.setup_commands,
        config.pre_deploy_timeout,
    )?;
    let (entrypoint, command) = lower_start_command(
        config.start_command.as_ref(),
        config.replaces_entrypoint(),
        snapshot.built_with,
    )?;
    let runs_image_entrypoint =
        entrypoint.is_empty() && snapshot.built_with != Some(BuildMethod::Railpack);
    let (placement, regions, rows) = lower_placement(
        &limits.replicas,
        &sources.region.cloned().unwrap_or_default(),
    );
    let stop_signal = config.stop_signal;
    let mut spec = RequestedServiceSpec {
        name: config.private_dns,
        mode: ServiceMode::Replicated {
            replicas: limits.replicas.total().try_into().map_err(lowering_error)?,
        },
        container: ServiceContainerSpec {
            image: image.clone(),
            command,
            environment,
            sealed_identity,
            pull_policy: PullPolicy::Missing,
            restart: limits.restart,
            healthcheck,
            resources: ContainerResources {
                cpu_nanos: limits.cpu_nanos,
                memory_bytes: limits
                    .memory_bytes
                    .map(ByteQuantity::try_from)
                    .transpose()
                    .map_err(lowering_error)?,
                ..Default::default()
            },
            entrypoint,
            labels: crate::ContainerLabels::parse(
                snapshot
                    .service_id
                    .map(|id| (crate::labels::CLOUD_SERVICE_ID.into(), id))
                    .into_iter()
                    .collect(),
            )
            .map_err(lowering_error)?,
            hostname: None,
            extra_hosts: Vec::new(),
            cap_add: Vec::new(),
            cap_drop: Vec::new(),
            init: None,
            user: None,
            working_directory: None,
            tty: false,
            open_stdin: false,
            privileged: false,
            pid_mode: None,
            stop_timeout_secs: Some(i64::from(
                config
                    .stop_grace_period
                    .unwrap_or(super::STOP_GRACE_PERIOD_DEFAULT),
            )),
            stop_signal: None,
            sysctls: BTreeMap::new(),
            network: None,
            shared_writes,
        },
        placement,
        regions,
        rows,
        preferences: config.placement.map(Box::new),
        ports,
        mount_graph: Default::default(),
        pre_deploy,
        update: UpdateConfig {
            order: config.update_order.map(Into::into),
            monitor_millis: None,
            snapshot_before_start: config.snapshot_before_start.clone(),
        },
    };
    spec.container.stop_signal = stop_signal
        .map(super::ServiceStopSignal::name)
        .or_else(|| {
            (!runs_image_entrypoint)
                .then(|| spec.container.default_stop_signal())
                .flatten()
        })
        .map(str::to_owned);
    spec.set_volume_graph(ServiceVolumeGraph::parse(volumes, mounts).map_err(lowering_error)?)
        .map_err(mount_error)?;
    spec.set_config_graph(
        ServiceConfigGraph::parse(configs.configs, configs.mounts).map_err(lowering_error)?,
    )
    .map_err(mount_error)?;
    Ok(Some(LoweredService {
        spec,
        volume_names,
        deployed_volumes,
    }))
}

/// Where a Service with `replicas` runs, as lowering writes it: counts by region set
/// the per-region counts and no constraint; one count runs in the Environment's
/// `region`.
#[must_use]
pub fn lower_placement(
    replicas: &super::Replicas,
    region: &Region,
) -> (
    Placement,
    BTreeMap<Region, std::num::NonZeroU32>,
    Vec<crate::ReplicaRowSpec>,
) {
    let rows = replicas
        .rows()
        .into_iter()
        .flatten()
        .map(|row| crate::ReplicaRowSpec {
            region: row.region.clone().unwrap_or_else(|| region.clone()),
            pool: row.pool.clone(),
            labels: row.labels.clone(),
            without: row.without.clone(),
            count: row.count.into(),
        })
        .collect::<Vec<_>>();
    let placement = Placement {
        constraints: match replicas {
            super::Replicas::Count(_) => Some(region.constraint()),
            super::Replicas::PerRegion(_) | super::Replicas::Rows(_) => None,
        }
        .into_iter()
        .collect(),
    };
    let mut regions = BTreeMap::<Region, std::num::NonZeroU32>::new();
    let counts = replicas
        .per_region()
        .into_iter()
        .flatten()
        .map(|(region, count)| (region.clone(), (*count).into()))
        .chain(rows.iter().map(|row| (row.region.clone(), row.count)));
    for (region, count) in counts {
        regions
            .entry(region)
            .and_modify(|sum| *sum = sum.saturating_add(count.get()))
            .or_insert(count);
    }
    (placement, regions, rows)
}

fn lower_environment(
    environment: BTreeMap<String, EnvValue>,
    sealed_for: Option<&SealedFor>,
    service_id: Option<&str>,
) -> Result<(BTreeMap<String, EnvValue>, Option<SealedIdentity>), ConfigError> {
    let sealed_identity = environment
        .values()
        .any(EnvValue::is_sealed)
        .then(|| sealed_identity(sealed_for, service_id))
        .transpose()?;
    Ok((environment, sealed_identity))
}

fn lower_healthcheck(
    healthcheck: &ServiceHealthcheck,
    route_ports: &[std::num::NonZeroU16],
    port_variable: &mut PortVariable<'_>,
) -> Result<Option<HealthcheckSpec>, ConfigError> {
    Ok(match healthcheck {
        ServiceHealthcheck::None => Some(HealthcheckSpec::Disabled),
        ServiceHealthcheck::Http {
            path,
            port,
            timeout_seconds,
        } => {
            let (port, reads) =
                http_healthcheck_port(*port, route_ports, port_variable.environment)?;
            port_variable.read |= reads;
            Some(HealthcheckSpec::Http(HttpHealthcheck {
                path: path.clone(),
                port,
                timeout_seconds: *timeout_seconds,
            }))
        }
        ServiceHealthcheck::Command {
            command,
            timeout_seconds,
        } => Some(command_healthcheck(command, *timeout_seconds)),
    })
}

/// The port an HTTP healthcheck probes: its own, else the port the routes share, else
/// the Service's PORT, else [`DEFAULT_SERVICE_PORT`]. The flag says it read PORT, so a
/// spec without PORT gets the default set, for an app that reads it to listen there.
///
/// # Errors
/// An explicit port of 0, or a PORT that is no port.
pub fn http_healthcheck_port(
    explicit: Option<u16>,
    route_ports: &[std::num::NonZeroU16],
    environment: &BTreeMap<String, EnvValue>,
) -> Result<(std::num::NonZeroU16, bool), ConfigError> {
    let mut variable = PortVariable {
        environment,
        read: false,
    };
    let port = match (explicit, route_ports.split_first()) {
        (Some(port), _) => variable.target_port(Some(port), "healthcheck.port")?,
        (None, Some((first, rest))) if rest.iter().all(|port| port == first) => *first,
        (None, _) => variable.target_port(None, "healthcheck")?,
    };
    Ok((port, variable.read))
}

fn lower_limits(
    config: &super::AuthoredServiceConfig,
    replicas_override: Option<u8>,
) -> Result<Limits, ConfigError> {
    let replicas = match replicas_override.map(std::num::NonZeroU8::new) {
        Some(Some(count)) => config.replicas.in_first_largest_share(count),
        Some(None) => super::Replicas::Count(0),
        None => config.replicas.clone(),
    };
    if !(1..=u32::from(super::REPLICAS_MAX)).contains(&replicas.total()) {
        return Err(ConfigError::at(
            "replicas",
            "Runtime deployment requires 1–50 replicas",
        ));
    }
    let cpu_nanos = config
        .cpu_limit
        .map(CpuNanos::from_cpus)
        .transpose()
        .map_err(|_| ConfigError::at("cpuLimit", "Invalid CPU limit"))?;
    if cpu_nanos.is_some_and(|n| n.get() == 0) {
        return Err(ConfigError::at(
            "cpuLimit",
            "CPU limit is below one nanocpu",
        ));
    }
    // Whole bytes: 1GiB is stored as 1.073741824 GB, a hair under in floating point.
    let memory_bytes = config
        .mem_limit
        .map(|gb| (gb * 1_000_000_000.0).round() as i64);
    if memory_bytes == Some(0) {
        return Err(ConfigError::at(
            "memLimit",
            "Memory limit is below one byte",
        ));
    }
    let restart = match config.restart_policy.0 {
        RestartPolicy::OnFailure { .. } => RestartPolicy::OnFailure {
            maximum_retry_count: Some(i64::from(config.max_retries)),
        },
        policy @ (RestartPolicy::No | RestartPolicy::Always | RestartPolicy::UnlessStopped) => {
            policy
        }
    };
    Ok(Limits {
        replicas,
        cpu_nanos,
        memory_bytes,
        restart,
    })
}

/// The Volumes a Service mounts, leaving out those the Namespace does not hold.
fn lower_volumes(
    sources: &Sources<'_>,
    configured_mounts: Vec<super::ServiceDeployMount>,
) -> Result<LoweredVolumes, ConfigError> {
    let mut lowered = LoweredVolumes {
        volumes: Vec::new(),
        mounts: Vec::new(),
        names: BTreeMap::new(),
        deployed: BTreeSet::new(),
        shared: BTreeSet::new(),
    };
    for mount in configured_mounts {
        let Some((storage, deployed, birth, shared)) =
            sources.volumes.get(mount.volume_resource_id.as_str())
        else {
            continue;
        };
        let name = crate::DockerVolumeName::for_resource(&mount.volume_resource_id)
            .map_err(lowering_error)?;
        let reference: crate::ServiceVolumeReference = name
            .as_str()
            .to_owned()
            .try_into()
            .map_err(lowering_error)?;
        lowered.names.insert(
            sources.namespace.volume_name(&name),
            mount.volume_name.clone(),
        );
        if *deployed {
            lowered
                .deployed
                .insert(sources.namespace.volume_name(&name));
        }
        if *shared {
            lowered.shared.insert(reference.clone());
        }
        let source = match storage {
            VolumeKind::Docker {} => RawVolumeSource::Ordinary {
                name,
                driver: VolumeDriver::parse("local", BTreeMap::new()).map_err(lowering_error)?,
                labels: BTreeMap::new(),
                birth: birth.cloned(),
            },
            VolumeKind::Provisioned { maximum_bytes } => RawVolumeSource::Provisioned {
                name,
                maximum_bytes: *maximum_bytes,
                labels: BTreeMap::new(),
                birth: birth.cloned(),
            },
        };
        lowered.volumes.push(ServiceVolume {
            reference: reference.clone(),
            source: source.try_into().map_err(lowering_error)?,
        });
        lowered.mounts.push(ServiceMount {
            volume: reference,
            target: mount
                .mount_path
                .clone()
                .try_into()
                .map_err(lowering_error)?,
            read_only: false,
            no_copy: false,
            subpath: None,
        });
    }
    Ok(lowered)
}

/// The Configs a Service mounts, one file at a time, leaving out those the Namespace does not hold.
fn lower_configs(
    sources: &Sources<'_>,
    configured_configs: Vec<super::ServiceDeployConfig>,
) -> Result<LoweredConfigs, ConfigError> {
    let mut lowered = LoweredConfigs {
        configs: Vec::new(),
        mounts: Vec::new(),
    };
    for mount in configured_configs {
        let Some(config) = sources.configs.get(mount.config_resource_id.as_str()) else {
            continue;
        };
        for (file, resolved) in &config.files {
            let name = format!("{}/{file}", config.name);
            if !lowered.configs.iter().any(|spec| spec.name == name) {
                lowered.configs.push(ConfigSpec {
                    name: name.clone(),
                    content: resolved.content.clone().into_bytes(),
                });
            }
            lowered.mounts.push(ConfigMount {
                config_name: name,
                target: Some(
                    format!("{}/{file}", mount.mount_dir)
                        .try_into()
                        .map_err(lowering_error)?,
                ),
                uid: Some(u64::from(resolved.uid)),
                gid: Some(u64::from(resolved.gid)),
                mode: Some(resolved.mode.bits()),
            });
        }
    }
    Ok(lowered)
}

fn lower_ports(
    routes: &[super::ServiceRoute],
    route_ports: Vec<std::num::NonZeroU16>,
) -> Result<Vec<PortPublication>, ConfigError> {
    let mut ports = Vec::new();
    for (route, container_port) in routes.iter().zip(route_ports) {
        ports.push(PortPublication::Ingress {
            hostname: IngressHost::parse(route.hostname.clone()).map_err(lowering_error)?,
            load_balancer_port: std::num::NonZeroU16::new(443).expect("HTTPS port is nonzero"),
            container_port,
            http_protocol: HttpProtocol::Https,
            login: route
                .login
                .as_ref()
                .map(super::ServiceRouteLogin::lowered)
                .transpose()
                .map_err(lowering_error)?,
        });
    }
    Ok(ports)
}

/// The pre-deploy hook: the Service's own command, then each setup command.
///
/// # Errors
/// A setup command that is empty or too long.
pub fn lower_hook(
    pre_deploy_command: Option<&ServiceCommand>,
    setup_commands: Vec<String>,
    timeout_seconds: Option<u16>,
) -> Result<Option<PreDeployHook>, ConfigError> {
    let shell = |command: &str| vec!["/bin/sh".into(), "-c".into(), command.into()];
    let mut setups = Vec::new();
    for mut setup in setup_commands {
        super::validation::trimmed(&mut setup, "setupCommands", 2000)?;
        setups.push(setup);
    }
    let own = pre_deploy_command.map(|command| match command {
        ServiceCommand::Line(line) => line.clone(),
        ServiceCommand::Args(args) => shell_quoted(args),
    });
    let hook_command = match (pre_deploy_command, setups.as_slice()) {
        (None, []) => None,
        (Some(ServiceCommand::Args(args)), []) => Some(args.clone()),
        (Some(ServiceCommand::Line(line)), []) => Some(shell(line)),
        (None, [only]) => Some(shell(only)),
        // Each command is its own positional argument run by its own shell, so a
        // trailing comment or quote in one can never swallow or change the next.
        _ => Some(
            [
                "/bin/sh",
                "-c",
                r#"for c do /bin/sh -c "$c" || exit; done"#,
                "sh",
            ]
            .into_iter()
            .map(String::from)
            .chain(own)
            .chain(setups)
            .collect(),
        ),
    };
    hook_command
        .map(|value| {
            Ok::<_, ConfigError>(PreDeployHook {
                command: PreDeployCommand::parse(value).map_err(lowering_error)?,
                environment: BTreeMap::new(),
                privileged: None,
                timeout_millis: timeout_seconds.map(|seconds| u64::from(seconds) * 1000),
                user: None,
            })
        })
        .transpose()
}

fn shell_quoted(args: &[String]) -> String {
    args.iter()
        .map(|arg| format!("'{}'", arg.replace('\'', r"'\''")))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The entrypoint and command a start command sets.
///
/// Railpack's `/bin/bash -c` ENTRYPOINT runs a line as one shell string.
fn lower_start_command(
    start_command: Option<&ServiceCommand>,
    replaces_entrypoint: bool,
    built_with: Option<BuildMethod>,
) -> Result<(Vec<String>, Vec<String>), ConfigError> {
    let railpack = built_with == Some(BuildMethod::Railpack);
    let args = match start_command {
        None => return Ok((Vec::new(), Vec::new())),
        Some(ServiceCommand::Line(line)) if railpack => {
            return Ok((Vec::new(), vec![line.clone()]));
        }
        Some(ServiceCommand::Line(line)) => super::split_start_command(line)?,
        Some(ServiceCommand::Args(args)) => args.clone(),
    };
    Ok(if replaces_entrypoint || railpack {
        (args, Vec::new())
    } else {
        (Vec::new(), args)
    })
}

fn mount_error(error: crate::ServiceSpecGraphError) -> ConfigError {
    match error {
        crate::ServiceSpecGraphError::RootMountTarget => {
            ConfigError::at("mounts", "A volume cannot mount at the container root /")
        }
        crate::ServiceSpecGraphError::DuplicateMountTarget { .. } => {
            ConfigError::at("mounts", "Two mounts resolve to the same container path")
        }
        error @ (crate::ServiceSpecGraphError::Volume(_)
        | crate::ServiceSpecGraphError::Config(_)) => lowering_error(error),
    }
}

const HEALTHCHECK_INTERVAL_MILLIS: u64 = 10_000;
const HEALTHCHECK_TIMEOUT_MILLIS: u64 = 5_000;
const HEALTHCHECK_START_INTERVAL_MILLIS: u64 = 1_000;
const HEALTHCHECK_RETRIES: u32 = 3;

/// The check a command healthcheck runs, given `timeout_seconds` for its first pass.
#[must_use]
pub fn command_healthcheck(command: &ServiceCommand, timeout_seconds: u16) -> HealthcheckSpec {
    let timeout = u64::from(timeout_seconds) * 1_000;
    let test = match command {
        ServiceCommand::Line(line) => vec!["CMD-SHELL".to_owned(), line.clone()],
        ServiceCommand::Args(args) => std::iter::once("CMD".to_owned())
            .chain(args.iter().cloned())
            .collect(),
    };
    HealthcheckSpec::Configured(ConfiguredHealthcheck {
        test: HealthcheckCommand::parse(test)
            .expect("a CMD or CMD-SHELL test never begins with NONE"),
        interval_millis: Some(HEALTHCHECK_INTERVAL_MILLIS),
        timeout_millis: Some(HEALTHCHECK_TIMEOUT_MILLIS),
        start_period_millis: Some(timeout),
        start_interval_millis: Some(HEALTHCHECK_START_INTERVAL_MILLIS),
        retries: Some(HEALTHCHECK_RETRIES),
        deadline_millis: Some(timeout),
    })
}

fn deployment_dependencies(
    snapshots: &[(ServiceConfig, LowerDeploymentSnapshot)],
    lineages: &BTreeMap<String, String>,
    configs: &BTreeMap<&str, &LowerDeploymentConfig>,
) -> Result<BTreeMap<ServiceName, Vec<ServiceDependency>>, ConfigError> {
    let deployed = || {
        snapshots
            .iter()
            .filter(|(config, _)| !matches!(config.settings.source, ServiceSource::Empty { .. }))
    };
    let by_id: BTreeMap<&str, &ServiceConfig> = deployed()
        .filter_map(|(config, snapshot)| Some((snapshot.service_id.as_deref()?, config)))
        .collect();
    let mut graph: BTreeMap<&ServiceName, (&ServiceConfig, BTreeSet<&ServiceName>)> =
        BTreeMap::new();
    for (config, _) in deployed() {
        let name = &config.settings.private_dns;
        let from_env = config
            .env
            .values()
            .filter_map(|value| match value {
                ServiceEnvValue::Literal { parts, .. } => parts.as_ref(),
                ServiceEnvValue::Secret { .. } => None,
            })
            .flatten()
            .filter_map(ValuePart::service_lineage);
        let from_configs = config
            .configs
            .iter()
            .filter_map(|mount| configs.get(mount.config_resource_id.as_str()))
            .flat_map(|mounted| &mounted.references)
            .map(String::as_str);
        let references = from_env
            .chain(from_configs)
            .filter_map(|lineage_id| by_id.get(lineages.get(lineage_id)?.as_str()))
            .map(|dependency| &dependency.settings.private_dns)
            .filter(|dependency| *dependency != name)
            .collect();
        graph.insert(name, (config, references));
    }
    let names: BTreeSet<&ServiceName> = graph.keys().copied().collect();
    for (config, _) in deployed() {
        for after in &config.settings.after {
            let Some(after) = names.get(after) else {
                continue;
            };
            if let Some((_, references)) = graph.get_mut(&config.settings.private_dns) {
                references.insert(after);
            }
        }
    }
    // ponytail: per-edge reachability keeps this small; use SCCs if large environments make it costly.
    let reaches = |from: &ServiceName, target: &ServiceName| {
        let mut pending = vec![from];
        let mut visited = BTreeSet::new();
        while let Some(name) = pending.pop() {
            if name == target {
                return true;
            }
            if visited.insert(name) {
                pending.extend(graph.get(name).into_iter().flat_map(|(_, next)| next));
            }
        }
        false
    };
    for (name, (config, _)) in &graph {
        if let Some(after) = config
            .settings
            .after
            .iter()
            .find(|after| reaches(after, name))
        {
            return Err(ConfigError::at(
                "after",
                format!("{name} can't start after {after}: {after} already waits for {name}."),
            ));
        }
    }
    Ok(graph
        .iter()
        .filter_map(|(name, (_, references))| {
            let edges: Vec<_> = references
                .iter()
                .filter(|dependency| !reaches(dependency, name))
                .map(|dependency| ServiceDependency {
                    service: (*dependency).clone(),
                    // Normal startup already monitors Docker health. An authored check also
                    // gates unchanged dependencies.
                    condition: match graph
                        .get(dependency)
                        .map(|(config, _)| &config.settings.healthcheck)
                    {
                        Some(
                            ServiceHealthcheck::Http { .. } | ServiceHealthcheck::Command { .. },
                        ) => DependencyCondition::ServiceHealthy,
                        Some(ServiceHealthcheck::None) | None => {
                            DependencyCondition::ServiceStarted
                        }
                    },
                })
                .collect();
            (!edges.is_empty()).then(|| ((*name).clone(), edges))
        })
        .collect())
}

fn lowering_error(_: impl std::fmt::Display) -> ConfigError {
    ConfigError::at(
        "service",
        "Authored service could not be lowered to a runtime specification",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sealed_identity_needs_the_deploy_environment_and_an_authored_service() {
        let sealed_for = SealedFor {
            organization: "org".into(),
            environment: uuid::Uuid::from_u128(2),
        };
        let service = uuid::Uuid::from_u128(3).to_string();
        let identity = sealed_identity(Some(&sealed_for), Some(&service)).unwrap();
        assert_eq!(identity.organization, "org");
        assert_eq!(identity.environment, sealed_for.environment);
        assert_eq!(identity.service.to_string(), service);
        assert!(sealed_identity(None, Some(&service)).is_err());
        assert!(sealed_identity(Some(&sealed_for), None).is_err());
        assert!(sealed_identity(Some(&sealed_for), Some("web")).is_err());
    }
}
