pub(super) use std::{
    collections::BTreeMap,
    num::{NonZeroU16, NonZeroU32},
};

pub(super) use ployz::deploy::{
    DeployIntent, DeployOperation, DeployPreview, DeploySnapshot, EliminatingConstraint,
    EliminatingConstraints, PlanError, PlanOptions, ReplacementOperation, ServiceAttempt,
    VolumeSnapshot, preview_deploy,
};

pub(super) fn plan_deploy<'a>(
    requested: impl IntoIterator<Item = &'a RequestedServiceSpec>,
    snapshot: &DeploySnapshot,
    options: PlanOptions,
) -> Result<DeployPreview, PlanError> {
    preview_deploy(
        &DeployIntent::apply_all(Namespace::parse("app").unwrap(), requested, options),
        snapshot,
    )
}

pub(super) fn operations(preview: &DeployPreview) -> Vec<DeployOperation> {
    preview
        .operations
        .iter()
        .map(|row| row.operation.clone())
        .collect()
}

pub(super) fn assert_no_eligible(
    result: Result<DeployPreview, PlanError>,
    expected: &[EliminatingConstraint],
    display_needles: &[&str],
) {
    let error = result.expect_err("plan should find no eligible Machine");
    let display = error.to_string();
    assert_eq!(
        error,
        PlanError::NoEligibleMachines {
            constraints: EliminatingConstraints::new(expected.to_vec()),
        }
    );
    assert!(
        display.starts_with("no machines available that satisfy all constraints: "),
        "{display}"
    );
    for needle in display_needles {
        assert!(
            display.contains(needle),
            "expected {needle:?} in {display:?}"
        );
    }
}

pub(super) use ployz_core::{
    AdvertisedEndpoint, BridgeEndpointCapacity, ContainerId, ContainerKind, ContainerObservation,
    ContainerPath, ContainerResources, ContainerRuntimeObservation, DeviceMapping,
    DeviceReservation, DockerVolume, DockerVolumeId, DockerVolumeName,
    DockerVolumeStorageObservation, HealthObservation, HostBind, Machine, MachineId, MachineName,
    MachineObservation, MachinePath, MembershipObservation, Namespace, PidMode, Placement,
    PlacementConstraint, PortPublication, PreDeployHook, ProvisionedVolumeMaximumBytes, PullPolicy,
    RequestedServiceSpec, ResolvedUpdateConfig, RestartPolicy, ServiceContainerSpec, ServiceId,
    ServiceMode, ServiceMount, ServiceName, ServiceVolume, ServiceVolumeReference, SpecChange,
    TransportProtocol, Ulimit, UpdateConfig, UpdateOrder, WireGuardPublicKey, compare_specs,
    labels,
};
pub(super) fn spec(name: &str) -> RequestedServiceSpec {
    let mut requested = requested(ServiceMode::Replicated {
        replicas: NonZeroU32::new(1).unwrap(),
    });
    requested.name = ServiceName::parse(name).unwrap();
    requested
}

pub(super) fn requested(mode: ServiceMode) -> RequestedServiceSpec {
    RequestedServiceSpec {
        name: ServiceName::parse("api").unwrap(),
        mode,
        container: ServiceContainerSpec {
            shared_writes: Default::default(),
            image: "ghcr.io/getployz/api:1".into(),
            command: Vec::new(),
            entrypoint: Vec::new(),
            environment: Default::default(),
            sealed_identity: None,
            labels: Default::default(),
            hostname: None,
            extra_hosts: Vec::new(),
            cap_add: Vec::new(),
            cap_drop: Vec::new(),
            healthcheck: None,
            pull_policy: PullPolicy::Missing,
            init: None,
            user: None,
            working_directory: None,
            tty: false,
            open_stdin: false,
            privileged: false,
            pid_mode: None,
            resources: ContainerResources::default(),
            stop_timeout_secs: None,
            stop_signal: None,
            sysctls: Default::default(),
            network: None,
            restart: RestartPolicy::default(),
        },
        placement: Placement::default(),
        regions: Default::default(),
        rows: Default::default(),
        ports: Vec::new(),
        mount_graph: Default::default(),
        pre_deploy: None,
        update: UpdateConfig::default(),
    }
}

pub(super) fn machine(hex: char, name: &str) -> MachineObservation {
    MachineObservation::new(
        Machine {
            id: machine_id(hex),
            name: MachineName::parse(name).unwrap(),
            labels: BTreeMap::from([("fixture".parse().unwrap(), name.parse().unwrap())]),
            accepts_builds: true,
            accepts_services: true,
            accepts_ingress: true,
            subnet: format!("10.210.{}.0/24", hex.to_digit(16).unwrap())
                .parse()
                .unwrap(),
            public_key: WireGuardPublicKey([hex as u8; 32]),
            public_ip: None,
            advertised_endpoints: Vec::<AdvertisedEndpoint>::new(),
            runtime: Default::default(),
            join_approval: None,
            build_concurrency: None,
        },
        MembershipObservation::Up,
    )
}

pub(super) fn machine_id(hex: char) -> MachineId {
    MachineId::parse(hex.to_string().repeat(32)).unwrap()
}

pub(super) fn capacity(
    entries: impl IntoIterator<Item = (char, u64)>,
) -> Option<BTreeMap<MachineId, BridgeEndpointCapacity>> {
    Some(
        entries
            .into_iter()
            .map(|(machine, free)| {
                (
                    machine_id(machine),
                    BridgeEndpointCapacity::new(free, 0, ployz_core::FreeAddresses::each(free)),
                )
            })
            .collect(),
    )
}

pub(super) fn service_id(hex: char) -> ServiceId {
    ServiceId::parse(hex.to_string().repeat(32)).unwrap()
}

pub(super) fn container_id(hex: char) -> ContainerId {
    ContainerId::parse(hex.to_string().repeat(64)).unwrap()
}

pub(super) fn add_named_volume(requested: &mut RequestedServiceSpec, name: &str) {
    let reference = ServiceVolumeReference::parse(name).unwrap();
    let mut volumes = requested.volume_graph().volumes().to_vec();
    let mut mounts = requested.volume_graph().mounts().to_vec();
    volumes.push(ServiceVolume {
        reference: reference.clone(),
        source: ployz_core::RawVolumeSource::Ordinary {
            name: DockerVolumeName::parse(name).unwrap(),
            driver: ployz_core::VolumeDriver::parse("local", BTreeMap::new()).unwrap(),
            labels: Default::default(),
            birth: None,
        }
        .admit()
        .expect("valid volume declaration"),
    });
    mounts.push(ServiceMount {
        volume: reference,
        target: ContainerPath::parse(format!("/{name}")).unwrap(),
        read_only: false,
        no_copy: false,
        subpath: None,
    });
    requested
        .set_volume_graph(ployz_core::ServiceVolumeGraph::parse(volumes, mounts).unwrap())
        .unwrap();
}

pub(super) fn make_provisioned(spec: &mut RequestedServiceSpec, reference: &str, bytes: u64) {
    let mut volumes = spec.volume_graph().volumes().to_vec();
    let mounts = spec.volume_graph().mounts().to_vec();
    let volume = volumes
        .iter_mut()
        .find(|volume| volume.reference.as_str() == reference)
        .expect("fixture volume exists");
    let ployz_core::RawVolumeSource::Ordinary { name, labels, .. } = volume.source.kind() else {
        panic!("fixture volume starts ordinary")
    };
    volume.source = ployz_core::RawVolumeSource::Provisioned {
        name: name.clone(),
        maximum_bytes: ProvisionedVolumeMaximumBytes::new(
            std::num::NonZeroU64::new(bytes).unwrap(),
        ),
        labels: labels.clone(),
        birth: None,
    }
    .admit()
    .expect("valid volume declaration");
    spec.set_volume_graph(ployz_core::ServiceVolumeGraph::parse(volumes, mounts).unwrap())
        .unwrap();
}

pub(super) fn app_volume(logical: &str) -> DockerVolumeName {
    Namespace::parse("app")
        .unwrap()
        .volume_name(&DockerVolumeName::parse(logical).unwrap())
}

pub(super) fn observed_volume(machine_id: MachineId, logical: &str) -> DockerVolume {
    DockerVolume {
        id: DockerVolumeId {
            machine_id,
            name: app_volume(logical),
        },
        options: Default::default(),
        labels: BTreeMap::from([
            (labels::MANAGED.to_owned(), String::new()),
            (labels::NAMESPACE.to_owned(), "app".to_owned()),
        ]),
        storage: DockerVolumeStorageObservation::Plain {
            driver: "local".into(),
        },
    }
}

pub(super) fn owned_volume(machine_id: MachineId, logical: &str) -> DockerVolume {
    observed_volume(machine_id, logical)
}

pub(super) fn unowned_volume(machine_id: MachineId, logical: &str) -> DockerVolume {
    let mut volume = observed_volume(machine_id, logical);
    volume.labels.clear();
    volume
}

pub(super) fn scoped_spec(spec: &RequestedServiceSpec) -> RequestedServiceSpec {
    let namespace = Namespace::parse("app").unwrap();
    let mut spec = spec.clone();
    let mut volumes = spec.volume_graph().volumes().to_vec();
    let mounts = spec.volume_graph().mounts().to_vec();
    for volume in &mut volumes {
        volume.source.scope_to_namespace(&namespace);
    }
    spec.set_volume_graph(ployz_core::ServiceVolumeGraph::parse(volumes, mounts).unwrap())
        .unwrap();
    spec
}

pub(super) fn host_port(port: u16) -> PortPublication {
    PortPublication::Host {
        bind: HostBind::All,
        published_port: NonZeroU16::new(port).unwrap(),
        container_port: NonZeroU16::new(port).unwrap(),
        transport_protocol: TransportProtocol::Tcp,
    }
}

pub(super) fn container(
    hex: char,
    machine_hex: char,
    requested: &RequestedServiceSpec,
    service_id: &ServiceId,
) -> ContainerObservation {
    ployz_core::ContainerObservation::try_from(ployz_core::ContainerObservationParts {
        rotation: None,
        r#gen: None,
        container_id: container_id(hex),
        display_name: format!("{}-{hex}", requested.name),
        created_at_unix_nanos: 0,
        machine_id: machine_id(machine_hex),
        namespace: Namespace::parse("app").unwrap(),
        kind: ContainerKind::ServiceContainer,
        runtime: ContainerRuntimeObservation::Running {
            health: HealthObservation::Healthy,
        },
        effective_healthcheck: None,
        resolved_spec: scoped_spec(requested)
            .to_resolved(
                *service_id,
                ResolvedUpdateConfig {
                    order: UpdateOrder::StartFirst,
                    monitor_millis: requested.update.monitor_millis,
                },
            )
            .expect("volume graph is scoped"),
        address: None,
        labels: Default::default(),
        stopped: false,
        run: None,
        log_driver: None,
        admission: None,
        replaced_by: None,
    })
    .unwrap()
}

pub(super) fn in_region(mut machine: MachineObservation, region: &str) -> MachineObservation {
    machine
        .machine
        .labels
        .insert("region".parse().unwrap(), region.parse().unwrap());
    machine
}

pub(super) fn in_pool(machine: MachineObservation, pool: &str) -> MachineObservation {
    with_label(machine, "pool", pool)
}

pub(super) fn with_label(
    mut machine: MachineObservation,
    key: &str,
    value: &str,
) -> MachineObservation {
    machine
        .machine
        .labels
        .insert(key.parse().unwrap(), value.parse().unwrap());
    machine
}

/// `spec` with its replicas set by the authored `rows`, lowered as a Deploy lowers them in
/// an Environment in `region`.
pub(super) fn by_rows(
    mut spec: RequestedServiceSpec,
    rows: serde_json::Value,
    region: &str,
) -> RequestedServiceSpec {
    let replicas: ployz_core::config::Replicas = serde_json::from_value(rows).unwrap();
    (spec.placement, spec.regions, spec.rows) =
        ployz_core::config::lower_placement(&replicas, &ployz_core::Region::parse(region).unwrap());
    spec.mode = ServiceMode::Replicated {
        replicas: NonZeroU32::new(replicas.total()).unwrap(),
    };
    spec
}

pub(super) fn kept_in(mut spec: RequestedServiceSpec, region: &str) -> RequestedServiceSpec {
    spec.placement.constraints = [ployz_core::Region::parse(region).unwrap().constraint()].into();
    spec
}

pub(super) fn by_region(
    mut spec: RequestedServiceSpec,
    counts: &[(&str, u32)],
) -> RequestedServiceSpec {
    spec.regions = counts
        .iter()
        .map(|(region, count)| {
            (
                ployz_core::Region::parse(*region).unwrap(),
                NonZeroU32::new(*count).unwrap(),
            )
        })
        .collect();
    spec.mode = ServiceMode::Replicated {
        replicas: NonZeroU32::new(counts.iter().map(|(_, count)| count).sum()).unwrap(),
    };
    spec
}

pub(super) fn label_constraint(value: &str) -> PlacementConstraint {
    PlacementConstraint::parse(format!("node.labels.fixture == {value}")).unwrap()
}

/// An address in the Open part of a Machine Subnet, as a signed Container without data holds.
pub(super) fn open_address(last: u8) -> ployz_core::ContainerAddress {
    ployz_core::ContainerAddress(std::net::Ipv4Addr::new(10, 210, 1, last))
}

/// An address in the Free part, as a runner's unsigned Container holds.
pub(super) fn free_address(last: u8) -> ployz_core::ContainerAddress {
    ployz_core::ContainerAddress(std::net::Ipv4Addr::new(10, 210, 1, last))
}
