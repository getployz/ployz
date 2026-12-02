use super::support::*;
#[test]
fn pre_deploy_hook_stops_active_predecessors_and_runs_before_replacement() {
    let mut requested = requested(ServiceMode::Replicated {
        replicas: NonZeroU32::new(1).unwrap(),
    });
    requested.pre_deploy = Some(PreDeployHook {
        command: vec!["db".into(), "migrate".into()].try_into().unwrap(),
        environment: Default::default(),
        privileged: None,
        timeout_millis: None,
        user: None,
    });
    let mut current = requested.clone();
    current.container.image = "ghcr.io/getployz/api:old".into();
    let current_service_id = service_id('a');
    let mut running_hook = container('c', '1', &current, &current_service_id);
    running_hook
        .try_update(|parts| parts.kind = ContainerKind::PreDeployHook)
        .unwrap();
    let mut stopped_hook = container('d', '1', &current, &current_service_id);
    stopped_hook
        .try_update(|parts| {
            parts.kind = ContainerKind::PreDeployHook;
            parts.runtime = ContainerRuntimeObservation::Exited { code: 0 };
        })
        .unwrap();
    let mut paused_hook = container('e', '1', &current, &current_service_id);
    paused_hook
        .try_update(|parts| {
            parts.kind = ContainerKind::PreDeployHook;
            parts.runtime = ContainerRuntimeObservation::Paused;
        })
        .unwrap();
    let snapshot = DeploySnapshot {
        machines: vec![machine('1', "first")],
        containers: vec![
            container('b', '1', &current, &current_service_id),
            running_hook,
            stopped_hook,
            paused_hook,
        ],
        ..Default::default()
    };

    let plan = plan_deploy([&requested], &snapshot, PlanOptions::default()).unwrap();

    assert!(matches!(
        operations(&plan).as_slice(),
        [
            DeployOperation::StopHook { container_id: running, .. },
            DeployOperation::StopHook { container_id: paused, .. },
            DeployOperation::RunHook { old_hook_containers, .. },
            DeployOperation::ReplaceContainer(..),
        ] if running == &container_id('c')
            && paused == &container_id('e')
            && old_hook_containers == &vec![
                (machine_id('1'), container_id('c')),
                (machine_id('1'), container_id('d')),
                (machine_id('1'), container_id('e')),
            ]
    ));
}

#[test]
fn replacement_requires_one_temporary_endpoint() {
    let mut requested = requested(ServiceMode::Replicated {
        replicas: NonZeroU32::new(1).unwrap(),
    });
    let mut current = requested.clone();
    current.container.image = "ghcr.io/getployz/api:old".into();
    requested.update.order = Some(UpdateOrder::StartFirst);
    let snapshot = |free| DeploySnapshot {
        machines: vec![machine('1', "first")],
        containers: vec![container('b', '1', &current, &service_id('a'))],
        capacity: capacity([('1', free)]),
        ..Default::default()
    };

    assert_eq!(
        plan_deploy([&requested], &snapshot(0), PlanOptions::default()),
        Err(PlanError::InsufficientCapacity {
            part: ployz_core::AddressPart::Open
        })
    );
    assert!(plan_deploy([&requested], &snapshot(1), PlanOptions::default()).is_ok());
}

/// Every copy a Deploy replaces keeps its address until the Deploy's single traffic switch,
/// stop-first or not, so a Server recreating N copies needs N free addresses at once.
#[test]
fn a_server_recreating_many_copies_needs_a_free_address_for_each() {
    let services = ["a", "b", "c"].map(|name| {
        let mut spec = requested(ServiceMode::Replicated {
            replicas: NonZeroU32::new(1).unwrap(),
        });
        spec.name = ServiceName::parse(name).unwrap();
        spec
    });
    let snapshot = |free| DeploySnapshot {
        machines: vec![machine('1', "founder")],
        containers: services
            .iter()
            .zip(['b', 'c', 'd'])
            .map(|(spec, id)| container(id, '1', spec, &service_id(id)))
            .collect(),
        capacity: Some(BTreeMap::from([(
            machine_id('1'),
            BridgeEndpointCapacity::new(
                253,
                3,
                ployz_core::FreeAddresses {
                    open: free,
                    ..ployz_core::FreeAddresses::each(32)
                },
            ),
        )])),
        ..Default::default()
    };
    let recreate = || PlanOptions {
        force_recreate: true,
        ..PlanOptions::default()
    };
    for order in [UpdateOrder::StartFirst, UpdateOrder::StopFirst] {
        let services = services.clone().map(|mut spec| {
            spec.update.order = Some(order);
            spec
        });
        let refused = plan_deploy(services.iter(), &snapshot(2), recreate());
        assert!(
            matches!(
                &refused,
                Err(PlanError::Service { service, source })
                    if service == "c"
                        && matches!(**source, PlanError::InsufficientCapacity { .. })
            ),
            "{order:?}: {refused:?}"
        );
        assert!(plan_deploy(services.iter(), &snapshot(3), recreate()).is_ok());
    }
}

#[test]
fn hook_and_replacement_each_require_a_spare_endpoint() {
    let mut requested = requested(ServiceMode::Replicated {
        replicas: NonZeroU32::new(1).unwrap(),
    });
    requested.pre_deploy = Some(PreDeployHook {
        command: vec!["db".into(), "migrate".into()].try_into().unwrap(),
        environment: Default::default(),
        privileged: None,
        timeout_millis: None,
        user: None,
    });
    let mut current = requested.clone();
    current.container.image = "ghcr.io/getployz/api:old".into();
    let snapshot = |free| DeploySnapshot {
        machines: vec![machine('1', "first")],
        containers: vec![container('b', '1', &current, &service_id('a'))],
        capacity: capacity([('1', free)]),
        ..Default::default()
    };

    assert_eq!(
        plan_deploy([&requested], &snapshot(1), PlanOptions::default()),
        Err(PlanError::InsufficientCapacity {
            part: ployz_core::AddressPart::Open
        })
    );
    let plan = plan_deploy([&requested], &snapshot(2), PlanOptions::default()).unwrap();
    assert!(matches!(
        operations(&plan).as_slice(),
        [
            DeployOperation::RunHook { .. },
            DeployOperation::ReplaceContainer(_)
        ]
    ));
}

#[test]
fn replaced_hooks_credit_all_reclaimed_endpoints() {
    let mut requested = requested(ServiceMode::Replicated {
        replicas: NonZeroU32::new(1).unwrap(),
    });
    requested.pre_deploy = Some(PreDeployHook {
        command: vec!["db".into(), "migrate".into()].try_into().unwrap(),
        environment: Default::default(),
        privileged: None,
        timeout_millis: None,
        user: None,
    });
    let mut current = requested.clone();
    current.container.image = "ghcr.io/getployz/api:old".into();
    let current_service_id = service_id('a');
    let mut old_hook = container('c', '1', &current, &current_service_id);
    old_hook
        .try_update(|parts| {
            parts.kind = ContainerKind::PreDeployHook;
            parts.address = Some(open_address(10));
        })
        .unwrap();
    let mut other_old_hook = container('d', '1', &current, &current_service_id);
    other_old_hook
        .try_update(|parts| {
            parts.kind = ContainerKind::PreDeployHook;
            parts.address = Some(open_address(11));
        })
        .unwrap();
    let plan = plan_deploy(
        [&requested],
        &DeploySnapshot {
            machines: vec![machine('1', "first")],
            containers: vec![
                container('b', '1', &current, &current_service_id),
                old_hook,
                other_old_hook,
            ],
            capacity: capacity([('1', 0)]),
            ..Default::default()
        },
        PlanOptions::default(),
    )
    .unwrap();

    assert!(matches!(
        operations(&plan).as_slice(),
        [
            DeployOperation::StopHook { .. },
            DeployOperation::StopHook { .. },
            DeployOperation::RunHook { .. },
            DeployOperation::ReplaceContainer(_)
        ]
    ));
}

#[test]
fn hook_capacity_is_charged_only_to_its_selected_machine() {
    let mut requested = requested(ServiceMode::Replicated {
        replicas: NonZeroU32::new(2).unwrap(),
    });
    requested.pre_deploy = Some(PreDeployHook {
        command: vec!["db".into(), "migrate".into()].try_into().unwrap(),
        environment: Default::default(),
        privileged: None,
        timeout_millis: None,
        user: None,
    });
    let plan = plan_deploy(
        [&requested],
        &DeploySnapshot {
            machines: vec![machine('1', "first"), machine('2', "second")],
            capacity: capacity([('1', 2), ('2', 1)]),
            ..Default::default()
        },
        PlanOptions::default(),
    )
    .unwrap();

    assert!(matches!(
        operations(&plan).as_slice(),
        [
            DeployOperation::RunHook { machine_id: hook, .. },
            DeployOperation::RunContainer { machine_id: first, .. },
            DeployOperation::RunContainer { machine_id: second, .. }
        ] if hook == first && first != second
    ));
}

#[test]
fn global_hook_uses_a_changed_machine_with_an_extra_slot() {
    let mut requested = requested(ServiceMode::Global);
    requested.pre_deploy = Some(PreDeployHook {
        command: vec!["db".into(), "migrate".into()].try_into().unwrap(),
        environment: Default::default(),
        privileged: None,
        timeout_millis: None,
        user: None,
    });
    let machines = vec![machine('1', "first"), machine('2', "second")];
    let baseline = plan_deploy(
        [&requested],
        &DeploySnapshot {
            machines: machines.clone(),
            ..Default::default()
        },
        PlanOptions::default(),
    )
    .unwrap();
    let ordered = operations(&baseline)
        .into_iter()
        .filter_map(|operation| match operation {
            DeployOperation::RunContainer { machine_id, .. } => Some(machine_id),
            DeployOperation::WaitHealthy { .. }
            | DeployOperation::StopContainer { .. }
            | DeployOperation::RemoveContainer { .. }
            | DeployOperation::ReplaceContainer(_)
            | DeployOperation::UpdateContainer(_)
            | DeployOperation::StopHook { .. }
            | DeployOperation::RunHook { .. }
            | DeployOperation::PrepareVolumes { .. }
            | DeployOperation::RemoveVolume { .. } => None,
        })
        .collect::<Vec<_>>();
    let [first, hook] = ordered.as_slice() else {
        panic!("Global baseline should create exactly two Containers")
    };
    let plan = plan_deploy(
        [&requested],
        &DeploySnapshot {
            machines,
            capacity: Some(BTreeMap::from([
                (
                    *first,
                    BridgeEndpointCapacity::new(1, 0, ployz_core::FreeAddresses::each(1)),
                ),
                (
                    *hook,
                    BridgeEndpointCapacity::new(2, 0, ployz_core::FreeAddresses::each(2)),
                ),
            ])),
            ..Default::default()
        },
        PlanOptions::default(),
    )
    .unwrap();

    assert!(matches!(
        operations(&plan).first(),
        Some(DeployOperation::RunHook { machine_id, .. }) if machine_id == hook
    ));
}

#[test]
fn planning_does_not_count_hook_containers_toward_replicated_count() {
    let requested = requested(ServiceMode::Replicated {
        replicas: NonZeroU32::new(1).unwrap(),
    });
    let current_service_id = service_id('a');
    let mut hook = container('c', '1', &requested, &current_service_id);
    hook.try_update(|parts| parts.kind = ContainerKind::PreDeployHook)
        .unwrap();
    let snapshot = DeploySnapshot {
        machines: vec![machine('1', "first")],
        containers: vec![container('b', '1', &requested, &current_service_id), hook],
        ..Default::default()
    };

    let plan = plan_deploy([&requested], &snapshot, PlanOptions::default()).unwrap();

    assert!(plan.operations.is_empty());
}

#[test]
fn two_namespaces_can_each_own_the_same_service_name() {
    let requested = requested(ServiceMode::Global);
    let mut other = container('c', '1', &requested, &service_id('d'));
    other
        .try_update(|parts| parts.namespace = Namespace::parse("shop-prod").unwrap())
        .unwrap();
    let plan = plan_deploy(
        [&requested],
        &DeploySnapshot {
            machines: vec![machine('1', "first")],
            containers: vec![container('b', '1', &requested, &service_id('a')), other],
            ..Default::default()
        },
        PlanOptions::default(),
    )
    .unwrap();

    assert!(plan.operations.is_empty());
}

#[test]
fn unmatched_placement_returns_no_eligible_machines() {
    let mut requested = requested(ServiceMode::Global);
    requested.placement.constraints = [label_constraint("missing")].into();

    assert_no_eligible(
        plan_deploy(
            [&requested],
            &DeploySnapshot {
                machines: vec![machine('1', "first")],
                ..Default::default()
            },
            PlanOptions::default(),
        ),
        &[EliminatingConstraint::UnknownPlacement {
            targets: vec![label_constraint("missing")],
        }],
        &["placement constraints 'node.labels.fixture==missing' matched no Machine"],
    );
}

#[test]
fn global_missing_volume_is_previewed_on_every_container_target() {
    let mut requested = requested(ServiceMode::Global);
    add_named_volume(&mut requested, "data");
    let plan = plan_deploy(
        [&requested],
        &DeploySnapshot {
            machines: vec![machine('1', "first"), machine('2', "second")],
            ..Default::default()
        },
        PlanOptions::default(),
    )
    .unwrap();

    assert!(matches!(
        operations(&plan).as_slice(),
        [
            DeployOperation::RunContainer { machine_id: first_container, .. },
            DeployOperation::RunContainer { machine_id: second_container, .. },
        ] if first_container == &machine_id('1')
            && second_container == &machine_id('2')
    ));
    assert_eq!(
        plan.volumes_to_create
            .iter()
            .map(|item| item.machine_id)
            .collect::<Vec<_>>(),
        [machine_id('1'), machine_id('2')]
    );
}

#[test]
fn force_recreate_replaces_an_otherwise_matching_container() {
    let requested = requested(ServiceMode::Global);
    let current_service_id = service_id('a');
    let plan = plan_deploy(
        [&requested],
        &DeploySnapshot {
            machines: vec![machine('1', "first")],
            containers: vec![container('b', '1', &requested, &current_service_id)],
            ..Default::default()
        },
        PlanOptions {
            force_recreate: true,
            skip_health_monitor: false,
            ..Default::default()
        },
    )
    .unwrap();

    assert!(matches!(
        operations(&plan).as_slice(),
        [DeployOperation::ReplaceContainer(ReplacementOperation { old_container_id, .. })]
            if old_container_id == &container_id('b')
    ));
}

/// A key rotation recreates the Services it signs again; one they only reference, such
/// as a database, keeps its Container.
#[test]
fn recreating_one_service_keeps_an_unchanged_service_beside_it() {
    let api = requested(ServiceMode::Global);
    let mut web = api.clone();
    web.name = ServiceName::parse("web").unwrap();
    let plan = plan_deploy(
        [&web, &api],
        &DeploySnapshot {
            machines: vec![machine('1', "first")],
            containers: vec![
                container('b', '1', &web, &service_id('a')),
                container('c', '1', &api, &service_id('d')),
            ],
            ..Default::default()
        },
        PlanOptions {
            recreate: [web.name.clone()].into(),
            ..Default::default()
        },
    )
    .unwrap();

    assert!(matches!(
        operations(&plan).as_slice(),
        [DeployOperation::ReplaceContainer(ReplacementOperation { old_container_id, .. })]
            if old_container_id == &container_id('b')
    ));
}

#[test]
fn no_op_plan_does_not_run_a_pre_deploy_hook() {
    let mut requested = requested(ServiceMode::Global);
    requested.pre_deploy = Some(PreDeployHook {
        command: vec!["db".into(), "migrate".into()].try_into().unwrap(),
        environment: Default::default(),
        privileged: None,
        timeout_millis: None,
        user: None,
    });
    let current_service_id = service_id('a');
    let plan = plan_deploy(
        [&requested],
        &DeploySnapshot {
            machines: vec![machine('1', "first")],
            containers: vec![container('b', '1', &requested, &current_service_id)],
            ..Default::default()
        },
        PlanOptions::default(),
    )
    .unwrap();

    assert!(plan.operations.is_empty());
}

#[test]
fn a_changed_pre_deploy_hook_alone_runs_it_and_replaces_the_container() {
    let current = requested(ServiceMode::Replicated {
        replicas: NonZeroU32::new(1).unwrap(),
    });
    let mut requested = current.clone();
    requested.pre_deploy = Some(PreDeployHook {
        command: vec!["db".into(), "migrate".into()].try_into().unwrap(),
        environment: Default::default(),
        privileged: None,
        timeout_millis: None,
        user: None,
    });
    let plan = plan_deploy(
        [&requested],
        &DeploySnapshot {
            machines: vec![machine('1', "first")],
            containers: vec![container('b', '1', &current, &service_id('a'))],
            ..Default::default()
        },
        PlanOptions::default(),
    )
    .unwrap();

    assert!(matches!(
        operations(&plan).as_slice(),
        [
            DeployOperation::RunHook { .. },
            DeployOperation::ReplaceContainer(..),
        ]
    ));
}

#[test]
fn existing_service_mode_cannot_change() {
    let current = requested(ServiceMode::Global);
    let requested = requested(ServiceMode::Replicated {
        replicas: NonZeroU32::new(1).unwrap(),
    });
    let current_service_id = service_id('a');

    assert_eq!(
        plan_deploy(
            [&requested],
            &DeploySnapshot {
                machines: vec![machine('1', "first")],
                containers: vec![container('b', '1', &current, &current_service_id)],
                ..Default::default()
            },
            PlanOptions::default(),
        ),
        Err(PlanError::ServiceModeCannotChange)
    );
}

#[test]
fn incompatible_volume_excludes_only_its_machine() {
    let mut requested = requested(ServiceMode::Replicated {
        replicas: NonZeroU32::new(1).unwrap(),
    });
    add_named_volume(&mut requested, "data");
    let mut volumes = requested.volume_graph().volumes().to_vec();
    let mounts = requested.volume_graph().mounts().to_vec();
    let mut raw = volumes.first().unwrap().source.kind().clone();
    let ployz_core::RawVolumeSource::Ordinary { driver, .. } = &mut raw else {
        unreachable!();
    };
    *driver = ployz_core::VolumeDriver::parse("nfs", Default::default()).unwrap();
    volumes.first_mut().unwrap().source = raw.admit().unwrap();
    requested
        .set_volume_graph(ployz_core::ServiceVolumeGraph::parse(volumes, mounts).unwrap())
        .unwrap();

    let plan = plan_deploy(
        [&requested],
        &DeploySnapshot {
            machines: vec![machine('1', "first"), machine('2', "second")],
            volume_snapshot: VolumeSnapshot::try_from_observations(vec![observed_volume(
                machine_id('1'),
                "data",
            )])
            .expect("valid Volume Snapshot fixture"),
            ..Default::default()
        },
        PlanOptions::default(),
    )
    .unwrap();
    assert!(
        matches!(
            operations(&plan).as_slice(),
            [DeployOperation::RunContainer { machine_id: container_machine, .. }]
                if container_machine == &machine_id('2')
        ),
        "unexpected operations: {:?}",
        plan.operations
    );
    assert_eq!(
        plan.volumes_to_create
            .first()
            .expect("missing managed Volume is previewed")
            .machine_id,
        machine_id('2')
    );
}

#[test]
fn multi_replica_named_volume_replacement_never_overlaps_requested_replicas() {
    let mut requested = requested(ServiceMode::Replicated {
        replicas: NonZeroU32::new(3).unwrap(),
    });
    add_named_volume(&mut requested, "data");
    let mut current = requested.clone();
    current.container.image = "ghcr.io/getployz/api:old".into();
    let current_service_id = service_id('a');
    let plan = plan_deploy(
        [&requested],
        &DeploySnapshot {
            machines: vec![machine('1', "first")],
            containers: vec![
                container('b', '1', &current, &current_service_id),
                container('c', '1', &current, &current_service_id),
                container('d', '1', &current, &current_service_id),
            ],
            volume_snapshot: VolumeSnapshot::try_from_observations(vec![observed_volume(
                machine_id('1'),
                "data",
            )])
            .expect("valid Volume Snapshot fixture"),
            ..Default::default()
        },
        PlanOptions::default(),
    )
    .unwrap();

    assert_eq!(plan.operations.len(), 3);
    assert!(plan.operations.iter().all(|row| matches!(
        &row.operation,
        DeployOperation::ReplaceContainer(ReplacementOperation { spec, .. })
            if spec.update.order == UpdateOrder::StopFirst
    )));
}

#[test]
fn global_replacement_stops_other_containers_with_conflicting_host_ports_first() {
    let mut requested = requested(ServiceMode::Global);
    requested.ports = vec![host_port(8080), host_port(9090)];
    let mut first_old = requested.clone();
    first_old.container.image = "ghcr.io/getployz/api:old".into();
    first_old.ports = vec![host_port(8080)];
    let mut second_old = first_old.clone();
    second_old.ports = vec![host_port(9090)];
    let current_service_id = service_id('a');

    let plan = plan_deploy(
        [&requested],
        &DeploySnapshot {
            machines: vec![machine('1', "first")],
            containers: vec![
                container('b', '1', &first_old, &current_service_id),
                container('c', '1', &second_old, &current_service_id),
            ],
            ..Default::default()
        },
        PlanOptions::default(),
    )
    .unwrap();

    assert!(matches!(
        operations(&plan).as_slice(),
        [
            DeployOperation::StopContainer {
                container_id: stopped,
                purpose: ployz_core::StopContainerPurpose::FreeHostPorts,
                ..
            },
            DeployOperation::ReplaceContainer(ReplacementOperation {
                old_container_id: replaced,
                ..
            }),
            DeployOperation::RemoveContainer { container_id: removed, .. },
        ] if stopped == &container_id('c')
            && replaced == &container_id('b')
            && removed == &container_id('c')
    ));
}

#[test]
fn each_service_is_one_group_with_its_hook_inside_and_edges_from_depends_on() {
    use ployz::deploy::{GroupRole, ServiceGroup, Stage};
    use ployz_core::{DependencyCondition, DeployIntent, ServiceDependency};

    let mut db = requested(ServiceMode::Replicated {
        replicas: NonZeroU32::new(2).unwrap(),
    });
    db.name = ServiceName::parse("db").unwrap();
    db.pre_deploy = Some(PreDeployHook {
        command: vec!["db".into(), "migrate".into()].try_into().unwrap(),
        environment: Default::default(),
        privileged: None,
        timeout_millis: None,
        user: None,
    });
    let mut web = requested(ServiceMode::Replicated {
        replicas: NonZeroU32::new(1).unwrap(),
    });
    web.name = ServiceName::parse("web").unwrap();
    let intent = DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&db, &web],
        PlanOptions::default(),
    )
    .with_dependencies(BTreeMap::from([(
        web.name.clone(),
        vec![ServiceDependency {
            service: db.name.clone(),
            condition: DependencyCondition::ServiceStarted,
        }],
    )]));
    let snapshot = DeploySnapshot {
        machines: vec![machine('1', "first"), machine('2', "second")],
        ..Default::default()
    };

    let plan = ployz::deploy::plan_deploy(&intent, &snapshot).unwrap();

    assert!(matches!(
        operations(&plan).as_slice(),
        [
            DeployOperation::RunHook { .. },
            DeployOperation::RunContainer { .. },
            DeployOperation::RunContainer { .. },
            DeployOperation::RunContainer { .. },
        ]
    ));
    assert_eq!(
        plan.groups(),
        [
            ServiceGroup {
                role: GroupRole::Service {
                    service: db.name.clone(),
                    dependencies: Vec::new(),
                    drained: Vec::new(),
                    publish: true,
                },
                steps: vec![Stage::Serial(0), Stage::Parallel(vec![1, 2])],
            },
            ServiceGroup {
                role: GroupRole::Service {
                    service: web.name,
                    dependencies: vec![db.name],
                    drained: Vec::new(),
                    publish: true,
                },
                steps: vec![Stage::Parallel(vec![3])],
            },
        ]
    );
}

/// Plan `requested` over Machines 1 and 2, each running one old replica.
fn replace_on_two_machines(
    mut requested: RequestedServiceSpec,
    order: UpdateOrder,
) -> (Vec<DeployOperation>, Vec<ployz::deploy::ServiceGroup>) {
    let mut current = requested.clone();
    current.container.image = "ghcr.io/getployz/api:old".into();
    let snapshot = DeploySnapshot {
        machines: vec![machine('1', "first"), machine('2', "second")],
        containers: vec![
            container('b', '1', &current, &service_id('a')),
            container('c', '2', &current, &service_id('a')),
        ],
        capacity: capacity([('1', 4), ('2', 4)]),
        ..Default::default()
    };
    requested.update.order = Some(order);
    let intent = ployz_core::DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&requested],
        PlanOptions::default(),
    );
    let plan = ployz::deploy::plan_deploy(&intent, &snapshot).unwrap();
    (operations(&plan), plan.groups().to_vec())
}

/// The order each replacement runs with and the Machines of each step.
fn replacement_walk(
    operations: &[DeployOperation],
    groups: &[ployz::deploy::ServiceGroup],
) -> (Vec<UpdateOrder>, Vec<Vec<MachineId>>) {
    use ployz::deploy::Stage;

    let orders = operations
        .iter()
        .map(|operation| {
            let DeployOperation::ReplaceContainer(replaced) = operation else {
                panic!("expected only replacements: {operation:?}");
            };
            replaced.spec.update.order
        })
        .collect();
    let [group] = groups else {
        panic!("expected one Service group: {groups:?}");
    };
    assert!(
        matches!(
            group.role,
            ployz::deploy::GroupRole::Service { publish: true, .. }
        ),
        "every replacement order publishes"
    );
    let steps = group
        .steps
        .iter()
        .map(|step| match step {
            Stage::Parallel(indices) => indices
                .iter()
                .map(|index| operations.get(*index).unwrap().machine_id())
                .collect(),
            Stage::Serial(index) => panic!("replacement {index} ran serially"),
        })
        .collect();
    (orders, steps)
}

#[test]
fn stop_first_takes_every_replica_in_one_step_and_rolling_one_machine_per_step() {
    let (one, two) = (machine_id('1'), machine_id('2'));
    let replicated = requested(ServiceMode::Replicated {
        replicas: NonZeroU32::new(2).unwrap(),
    });
    for (order, steps) in [
        (UpdateOrder::StartFirst, vec![vec![two, one]]),
        (UpdateOrder::StopFirst, vec![vec![two, one]]),
        (UpdateOrder::Rolling, vec![vec![two], vec![one]]),
    ] {
        let (operations, groups) = replace_on_two_machines(replicated.clone(), order);
        assert_eq!(
            replacement_walk(&operations, &groups),
            (vec![order; 2], steps),
            "{order:?}"
        );
    }
}

#[test]
fn a_host_port_forces_stop_first_but_keeps_a_chosen_rolling() {
    let (one, two) = (machine_id('1'), machine_id('2'));
    let mut global = requested(ServiceMode::Global);
    global.ports.push(host_port(8080));
    for (order, ran, steps) in [
        (
            UpdateOrder::StartFirst,
            UpdateOrder::StopFirst,
            vec![vec![one, two]],
        ),
        (
            UpdateOrder::Rolling,
            UpdateOrder::Rolling,
            vec![vec![one], vec![two]],
        ),
    ] {
        let (operations, groups) = replace_on_two_machines(global.clone(), order);
        assert_eq!(
            replacement_walk(&operations, &groups),
            (vec![ran; 2], steps),
            "{order:?}"
        );
    }
}
