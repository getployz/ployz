//! Services and their Containers, as catch-up, Drain retirement and Deploy summary tests
//! observe them.

use ployz_core::{
    ContainerId, ContainerKind, ContainerObservation, ContainerResources,
    ContainerRuntimeObservation, HealthObservation, Machine, MachineId, MachineName, Namespace,
    Placement, PullPolicy, QualifiedService, RequestedServiceSpec, ResolvedServiceSpec,
    ResolvedUpdateConfig, RestartPolicy, ServiceContainerSpec, ServiceId, ServiceMode, ServiceName,
    ServiceObservation, UpdateConfig, WireGuardPublicKey, service_containers,
};

#[must_use]
pub fn machine(hex: char, name: &str) -> Machine {
    Machine {
        labels: Default::default(),
        accepts_builds: true,
        accepts_services: true,
        accepts_ingress: true,
        id: MachineId::parse(hex.to_string().repeat(32)).unwrap(),
        name: MachineName::parse(name).unwrap(),
        subnet: format!("10.210.{}.0/24", hex.to_digit(16).unwrap())
            .parse()
            .unwrap(),
        public_key: WireGuardPublicKey([hex as u8; 32]),
        waypost_key: ployz_core::WaypostPublicKey([8; 32]),
        public_ip: None,
        advertised_endpoints: Vec::new(),
        runtime: Default::default(),
        join_approval: None,
        build_concurrency: None,
    }
}

#[must_use]
pub fn qualified(namespace: &str, name: &str) -> QualifiedService {
    QualifiedService::new(
        Namespace::parse(namespace).unwrap(),
        ServiceName::parse(name).unwrap(),
    )
}

#[must_use]
pub fn service_id(hex: char) -> ServiceId {
    ServiceId::parse(hex.to_string().repeat(32)).unwrap()
}

#[must_use]
pub fn container_id(hex: char) -> ContainerId {
    ContainerId::parse(hex.to_string().repeat(64)).unwrap()
}

#[must_use]
pub fn requested(mode: ServiceMode) -> RequestedServiceSpec {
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
        preferences: None,
        ports: Vec::new(),
        mount_graph: Default::default(),
        pre_deploy: None,
        update: UpdateConfig::default(),
    }
}

#[must_use]
pub fn global_service(
    identity: QualifiedService,
    id: char,
    placement: Placement,
    container: ContainerObservation,
) -> ServiceObservation {
    global_service_with_image(identity, id, placement, container, "ghcr.io/getployz/api:1")
}

#[must_use]
pub fn global_service_with_image(
    identity: QualifiedService,
    id: char,
    placement: Placement,
    container: ContainerObservation,
    image: &str,
) -> ServiceObservation {
    let mut spec = requested(ServiceMode::Global);
    spec.name = identity.name.clone();
    spec.placement = placement;
    spec.container.image = image.into();
    grouped(
        identity,
        spec.to_resolved(service_id(id), ResolvedUpdateConfig::default())
            .expect("volume graph is scoped"),
        container,
    )
}

#[must_use]
pub fn grouped(
    identity: QualifiedService,
    spec: ResolvedServiceSpec,
    mut container: ContainerObservation,
) -> ServiceObservation {
    container
        .try_update(|parts| {
            parts.namespace = identity.namespace.clone();
            parts.resolved_spec = spec.clone();
        })
        .unwrap();
    ServiceObservation {
        identity,
        service_id: spec.service_id,
        containers: service_containers([container]),
        hook_containers: Vec::new(),
    }
}

#[must_use]
pub fn running_on(machine: &Machine, hex: char) -> ContainerObservation {
    container_on(
        machine,
        hex,
        ContainerRuntimeObservation::Running {
            health: HealthObservation::Healthy,
        },
    )
}

fn container_on(
    machine: &Machine,
    hex: char,
    runtime: ContainerRuntimeObservation,
) -> ContainerObservation {
    ployz_core::ContainerObservation::try_from(ployz_core::ContainerObservationParts {
        rotation: None,
        r#gen: None,
        container_id: container_id(hex),
        display_name: format!("slot-{hex}"),
        created_at_unix_nanos: 0,
        machine_id: machine.id,
        namespace: Namespace::parse("app").unwrap(),
        kind: ContainerKind::ServiceContainer,
        runtime,
        effective_healthcheck: None,
        resolved_spec: requested(ServiceMode::Global)
            .to_resolved(service_id('a'), ResolvedUpdateConfig::default())
            .expect("volume graph is scoped"),
        address: None,
        labels: Default::default(),
        stopped: false,
        run: None,
        log_driver: None,
        admission: None,
        replaced_by: None,
        handed_off: None,
    })
    .unwrap()
}

/// A rule in force on Servers `1` and `2` that deploys `api` in `namespace` on each push to
/// `main` of repository 7.
#[must_use]
pub fn covering(namespace: &str) -> ployz_core::RuleInstall {
    use ployz_core::authority::{
        AddedFromGithub, RulesAsked, ServiceSource, Signed, Signer, SignerKey, Timestamp,
    };
    let signer = Signer::from_seed(&[7; 32]);
    let build = serde_json::json!({
        "buildMethod": "railpack", "dockerfilePath": null, "command": null
    });
    let asked = RulesAsked {
        held: Vec::new(),
        machines: vec![machine('1', "s1").id, machine('2', "s2").id],
        running: Vec::new(),
        removed: Default::default(),
        added: vec![AddedFromGithub {
            spec: requested(ServiceMode::Global),
            source: ServiceSource {
                repository: "acme/api".into(),
                repository_id: 7,
                owner_id: 8,
                branch: "main".into(),
                root_dir: ".".into(),
                build: serde_json::from_value(build).unwrap(),
            },
        }],
        turned_on: None,
        silent: Vec::new(),
        present: None,
        repositories: Vec::new(),
        seed: ployz_core::RuleId::from_bytes([5; 16]),
    };
    let mut rules = asked
        .draft(
            (
                ployz_core::SealingPublicKey::from_bytes([1; 32]),
                &Namespace::parse(namespace).unwrap(),
            ),
            &[],
            (Timestamp::now(), SignerKey::from(signer.public())),
        )
        .unwrap();
    let rule = rules.remove(0);
    ployz_core::RuleInstall {
        rule: Signed::sign(&rule.rule, &signer).unwrap(),
        templates: rule.templates,
    }
}

/// `api` asked for `replicas` copies, and the spec each of them runs.
#[must_use]
pub fn replicated_copy(replicas: u32) -> (RequestedServiceSpec, ResolvedServiceSpec) {
    let spec = requested(ServiceMode::Replicated {
        replicas: std::num::NonZeroU32::new(replicas).unwrap(),
    });
    let resolved = spec
        .to_resolved(service_id('a'), ResolvedUpdateConfig::default())
        .expect("volume graph is scoped");
    (spec, resolved)
}

/// `api` in `app` asked for `replicas` copies across Servers `1` to `servers`, where each
/// Server in `running` already runs one up-to-date copy.
#[must_use]
pub fn replicated_plan(servers: u32, running: &[char], replicas: u32) -> crate::deploy::DeployPlan {
    let (spec, resolved) = replicated_copy(replicas);
    let machines: Vec<_> = (1..=servers)
        .map(|n| {
            let hex = char::from_digit(n, 16).unwrap();
            machine(hex, &format!("server-{hex}"))
        })
        .collect();
    let containers = running
        .iter()
        .map(|hex| {
            let on = machines
                .iter()
                .find(|machine| machine.id == MachineId::parse(hex.to_string().repeat(32)).unwrap())
                .expect("a running copy sits on a listed Server");
            let mut copy = running_on(on, *hex);
            copy.try_update(|parts| parts.resolved_spec = resolved.clone())
                .unwrap();
            copy
        })
        .collect();
    let snapshot = crate::deploy::DeploySnapshot {
        machines: machines
            .into_iter()
            .map(|machine| {
                ployz_core::MachineObservation::new(machine, ployz_core::MembershipObservation::Up)
            })
            .collect(),
        containers,
        ..Default::default()
    };
    let intent = ployz_core::DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&spec],
        Default::default(),
    );
    crate::deploy::plan_deploy(&intent, &snapshot).unwrap()
}
