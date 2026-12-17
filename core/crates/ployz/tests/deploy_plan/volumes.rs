use super::support::*;
use ployz_core::{
    BlockedKind, ContainerKind, CopyRole, DependencyCondition, DockerVolume,
    DockerVolumeStorageObservation, HttpProtocol, IngressHost, MachineFailure,
    MachineStorageObservation, PortPublication, PreDeployHook, PreservedVolume,
    ProvisionedVolumeMaximumBytes, PruneRefusal, RpcError, RpcErrorCode, ServiceAttempt,
    ServiceDependency, ServiceName, VolumeObservationFailure,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    num::{NonZeroU32, NonZeroU64},
};

fn maximum_bytes(bytes: u64) -> ProvisionedVolumeMaximumBytes {
    ProvisionedVolumeMaximumBytes::new(NonZeroU64::new(bytes).unwrap())
}

fn automatic_provisioned_intent() -> DeployIntent {
    let mut service = requested(ServiceMode::Replicated {
        replicas: NonZeroU32::new(1).unwrap(),
    });
    add_named_volume(&mut service, "data");
    make_provisioned(&mut service, "data", 1_073_741_824);
    DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&service],
        PlanOptions::default(),
    )
}

fn replicated(name: &str) -> RequestedServiceSpec {
    let mut service = requested(ServiceMode::Replicated {
        replicas: NonZeroU32::new(1).unwrap(),
    });
    service.name = ServiceName::parse(name).unwrap();
    service
}

/// Plans `services` with an unrelated stateless `web` beside them, as a Deploy runner
/// does, and returns the Services it blocked.
fn blocked_beside_web(
    services: &[&RequestedServiceSpec],
    snapshot: &DeploySnapshot,
) -> (DeployPreview, Vec<(String, String)>) {
    let web = replicated("web");
    let intent = DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        services.iter().copied().chain([&web]),
        PlanOptions::default(),
    );
    let preview = runner_preview(&intent, snapshot).unwrap();
    assert!(
        operations(&preview).iter().any(|operation| matches!(
            operation,
            DeployOperation::RunContainer { spec, .. } if spec.name.as_str() == "web"
        )),
        "{:?}",
        operations(&preview)
    );
    let blocked = preview
        .blocked
        .iter()
        .map(|blocked| (blocked.service.to_string(), blocked.error.message.clone()))
        .collect();
    (preview, blocked)
}

fn assert_only_web_runs(preview: &DeployPreview) {
    assert!(
        preview.volumes_to_create.is_empty(),
        "{:?}",
        preview.volumes_to_create
    );
    assert!(
        operations(preview).iter().all(|operation| operation
            .spec()
            .is_none_or(|spec| spec.name.as_str() == "web")),
        "{:?}",
        operations(preview)
    );
}

fn listing_failure(machine: char) -> MachineFailure<RpcError> {
    MachineFailure {
        machine_id: machine_id(machine),
        error: RpcError::unavailable("target Machine RPC timed out")
            .with_details(Default::default()),
    }
}

/// A Docker Volume whose inspect failed on the only Server that can run its Service may
/// hold data there, so only that Service waits.
#[test]
fn unavailable_named_volume_blocks_only_a_dependent_service() {
    let mut dependent = replicated("api");
    add_named_volume(&mut dependent, "data");
    let snapshot = DeploySnapshot {
        machines: vec![machine('1', "first")],
        volume_snapshot: VolumeSnapshot::try_from_parts(
            Vec::new(),
            vec![VolumeObservationFailure {
                id: DockerVolumeId {
                    machine_id: machine_id('1'),
                    name: app_volume("data"),
                },
                error: RpcError::unavailable("volume detail failed")
                    .with_details(Default::default()),
            }],
            Vec::new(),
            Vec::new(),
        )
        .expect("valid Volume Snapshot fixture"),
        ..storage_snapshot()
    };

    let (preview, blocked) = blocked_beside_web(&[&dependent], &snapshot);

    assert_eq!(
        blocked,
        [(
            "api".to_owned(),
            "first did not answer, so whether it holds Docker volume data is unknown. \
             Bring first back, or forget it with ployz server forget first if it's gone for good. Until then, deploy the other services by name"
                .to_owned()
        )]
    );
    assert_only_web_runs(&preview);
    assert_eq!(
        preview.prune_refusal,
        Some(PruneRefusal::IncompleteSnapshot)
    );
}

/// A Volume is on one Server, so a Service that mounts one can't run replicas in two
/// regions. An Environment saved before the Config Store refused it still deploys its
/// other Services.
#[test]
fn a_volume_service_counted_in_two_regions_blocks_only_itself() {
    for provisioned in [false, true] {
        let mut api = by_region(replicated("api"), &[("fsn", 1), ("syd", 1)]);
        add_named_volume(&mut api, "data");
        if provisioned {
            make_provisioned(&mut api, "data", 1024 * 1024 * 1024);
        }
        let snapshot = DeploySnapshot {
            machines: vec![
                in_region(machine('1', "first"), "fsn"),
                in_region(machine('2', "second"), "syd"),
            ],
            ..storage_snapshot()
        };

        let (preview, blocked) = blocked_beside_web(&[&api], &snapshot);

        assert_eq!(
            blocked,
            [(
                "api".to_owned(),
                "api has a Volume, so its replicas run in one region".to_owned()
            )]
        );
        assert_only_web_runs(&preview);
    }
}

#[test]
fn named_volume_planning_keeps_a_machine_with_a_complete_inventory() {
    let mut service = requested(ServiceMode::Replicated {
        replicas: NonZeroU32::new(1).unwrap(),
    });
    add_named_volume(&mut service, "data");
    let snapshot = DeploySnapshot {
        machines: vec![machine('1', "incomplete"), machine('2', "healthy")],
        volume_snapshot: VolumeSnapshot::try_from_parts(
            Vec::new(),
            Vec::new(),
            vec![MachineFailure {
                machine_id: machine_id('1'),
                error: RpcError::unavailable("Docker did not answer")
                    .with_details(Default::default()),
            }],
            Vec::new(),
        )
        .expect("valid Volume Snapshot fixture"),
        ..storage_snapshot()
    };

    let plan = plan_deploy([&service], &snapshot, PlanOptions::default()).unwrap();

    assert!(matches!(
        operations(&plan).as_slice(),
        [DeployOperation::RunContainer { machine_id: run, .. }]
            if *run == machine_id('2')
    ));
    assert_eq!(
        plan.volumes_to_create
            .first()
            .expect("missing managed Volume is previewed")
            .machine_id,
        machine_id('2')
    );
}

/// A Service whose every candidate went unread can only start where its Volume may
/// already be, so it waits and the rest of the Deploy goes ahead (#3561).
#[test]
fn a_service_whose_only_candidates_went_unread_blocks_only_itself() {
    for (provisioned, expected) in [
        (
            false,
            "machine-3 did not answer, so whether it holds Docker volume data is unknown. \
             Bring machine-3 back, or forget it with ployz server forget machine-3 if it's gone for good. Until then, deploy the other services by name",
        ),
        (
            true,
            "machine-3 did not answer, so Volume data's copies are unknown. \
             Bring machine-3 back, or forget it with ployz server forget machine-3 if it's gone for good. Until then, deploy the other services by name",
        ),
    ] {
        let mut pinned = replicated("api");
        pinned.placement.constraints = [label_constraint("machine-3")].into();
        add_named_volume(&mut pinned, "data");
        if provisioned {
            make_provisioned(&mut pinned, "data", ployz_core::STORAGE_GIB);
        }
        let snapshot = listing_gap_snapshot(&[]);

        let (preview, blocked) = blocked_beside_web(&[&pinned], &snapshot);

        assert_eq!(blocked, [("api".to_owned(), expected.to_owned())]);
        assert_only_web_runs(&preview);
    }
}
/// Three Servers with Managed volumes. machine-3 is Up but its Docker Volume listing
/// failed. Its ZFS storage still answered, so `holder` and its Volumes are located.
fn listing_gap_snapshot(holders: &[(char, &[&str])]) -> DeploySnapshot {
    let machines =
        [('1', "machine-1"), ('2', "machine-2"), ('3', "machine-3")].map(|(id, name)| {
            let mut machine = machine(id, name);
            machine.storage = Some(MachineStorageObservation::Ready);
            machine
        });
    let mut snapshot = DeploySnapshot {
        machines: machines.to_vec(),
        volume_snapshot: VolumeSnapshot::try_from_parts(
            Vec::new(),
            Vec::new(),
            vec![listing_failure('3')],
            Vec::new(),
        )
        .expect("valid Volume Snapshot fixture"),
        ..storage_snapshot()
    };
    for (holder, names) in holders {
        let capacity = snapshot
            .storage_capacity
            .get_mut(&machine_id(*holder))
            .expect("fixture has capacity for the holder")
            .as_mut()
            .expect("fixture capacity is observed");
        for name in *names {
            capacity
                .volumes
                .insert(app_volume(name), maximum_bytes(ployz_core::STORAGE_GIB));
        }
    }
    snapshot
}

/// A Managed volume whose Up holder failed its Docker Volume listing blocks only its
/// Service; unrelated Services deploy (#3561).
#[test]
fn a_managed_volume_whose_holder_listing_failed_blocks_only_its_service() {
    let mut service = replicated("mu");
    for name in ["data", "more"] {
        add_named_volume(&mut service, name);
        make_provisioned(&mut service, name, ployz_core::STORAGE_GIB);
    }
    let snapshot = listing_gap_snapshot(&[('3', &["data", "more"])]);

    let (preview, blocked) = blocked_beside_web(&[&service], &snapshot);

    assert_eq!(
        blocked,
        [(
            "mu".to_owned(),
            "machine-3 did not answer, so Volume data's copies are unknown. \
             Bring machine-3 back, or forget it with ployz server forget machine-3 if it's gone for good. Until then, deploy the other services by name"
                .to_owned()
        )]
    );
    assert_only_web_runs(&preview);
}

/// Volumes held on different Servers have no common Server whether or not the unread one
/// answers, so the conflict still fails the Deploy.
#[test]
fn volumes_split_across_an_unread_server_still_conflict() {
    let mut service = replicated("mu");
    for name in ["data", "more"] {
        add_named_volume(&mut service, name);
        make_provisioned(&mut service, name, ployz_core::STORAGE_GIB);
    }
    let web = replicated("web");
    let intent = DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&service, &web],
        PlanOptions::default(),
    );
    for holders in [
        [('1', &["data"][..]), ('3', &["more"][..])],
        [('1', &["more"][..]), ('3', &["data"][..])],
    ] {
        let PlanError::Service { source, .. } =
            runner_preview(&intent, &listing_gap_snapshot(&holders)).unwrap_err()
        else {
            panic!("the conflict names its Service")
        };
        let error = source.to_string();

        assert!(error.contains("no machines available"), "{error}");
        assert!(
            error.contains("is already on Machine 'machine-1'"),
            "{error}"
        );
    }
}

/// machine-3 lists its Docker Volumes, but the inspect of each of `failed` there fails.
/// `listed` are Docker Volumes machine-1 lists, and `holders` hold Managed volumes.
fn inspect_gap_snapshot(
    holders: &[(char, &[&str])],
    listed: &[&str],
    failed: &[&str],
) -> DeploySnapshot {
    let mut snapshot = listing_gap_snapshot(holders);
    snapshot.volume_snapshot = VolumeSnapshot::try_from_parts(
        listed
            .iter()
            .map(|name| observed_volume(machine_id('1'), name))
            .collect(),
        failed
            .iter()
            .map(|name| VolumeObservationFailure {
                id: DockerVolumeId {
                    machine_id: machine_id('3'),
                    name: app_volume(name),
                },
                error: RpcError::unavailable("volume detail failed")
                    .with_details(Default::default()),
            })
            .collect(),
        Vec::new(),
        Vec::new(),
    )
    .expect("valid Volume Snapshot fixture");
    snapshot
}

fn assert_conflict(services: &[&RequestedServiceSpec], snapshot: &DeploySnapshot) {
    let intent = DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        services.iter().copied(),
        PlanOptions::default(),
    );
    let error = runner_preview(&intent, snapshot).unwrap_err();
    let error = if let PlanError::Service { source, .. } = &error {
        source.to_string()
    } else {
        error.to_string()
    };
    assert!(error.contains("no machines available"), "{error}");
    assert!(
        error.contains("is already on Machine 'machine-1'"),
        "{error}"
    );
}

/// A failed inspect leaves a split between Servers as fatal as a failed listing does.
#[test]
fn volumes_split_across_a_failed_inspect_still_conflict() {
    let mut managed = replicated("mu");
    let mut docker = replicated("dv");
    for name in ["data", "more"] {
        add_named_volume(&mut managed, name);
        make_provisioned(&mut managed, name, ployz_core::STORAGE_GIB);
        add_named_volume(&mut docker, name);
    }
    for (data, more) in [('1', '3'), ('3', '1')] {
        let snapshot = inspect_gap_snapshot(
            &[(data, &["data"]), (more, &["more"])],
            &[],
            &[if more == '3' { "more" } else { "data" }],
        );
        assert_conflict(&[&managed], &snapshot);
    }
    for (listed, failed) in [("data", "more"), ("more", "data")] {
        assert_conflict(&[&docker], &inspect_gap_snapshot(&[], &[listed], &[failed]));
    }
}

/// A Docker Volume whose inspect failed exists on that Server, so it is never created
/// elsewhere, even when no Deploy applied it yet.
#[test]
fn a_docker_volume_whose_inspect_failed_is_never_created_elsewhere() {
    let mut service = replicated("dv");
    add_named_volume(&mut service, "data");

    let (preview, blocked) =
        blocked_beside_web(&[&service], &inspect_gap_snapshot(&[], &[], &["data"]));

    assert_eq!(
        blocked,
        [(
            "dv".to_owned(),
            "machine-3 did not answer, so whether it holds Docker volume data is unknown. \
             Bring machine-3 back, or forget it with ployz server forget machine-3 if it's gone for good. Until then, deploy the other services by name"
                .to_owned()
        )]
    );
    assert_only_web_runs(&preview);
}

/// Services sharing a Managed volume on the unread holder wait together.
#[test]
fn services_sharing_a_managed_volume_on_an_unread_holder_wait_together() {
    let mut services = ["mu", "mv"].map(replicated);
    for service in &mut services {
        add_named_volume(service, "data");
        make_provisioned(service, "data", ployz_core::STORAGE_GIB);
    }
    let snapshot = listing_gap_snapshot(&[('3', &["data"])]);

    let (preview, blocked) = blocked_beside_web(&[&services[0], &services[1]], &snapshot);

    assert_eq!(
        blocked
            .iter()
            .map(|(service, _)| service.as_str())
            .collect::<Vec<_>>(),
        ["mu", "mv"]
    );
    assert_only_web_runs(&preview);
}

/// A Managed volume held on an answering Server is provably unaffected by another
/// Server's failed listing.
#[test]
fn a_managed_volume_on_an_answering_server_deploys_beside_a_listing_gap() {
    let mut service = replicated("mu");
    add_named_volume(&mut service, "data");
    make_provisioned(&mut service, "data", ployz_core::STORAGE_GIB);
    let snapshot = listing_gap_snapshot(&[('2', &["data"])]);

    let (preview, blocked) = blocked_beside_web(&[&service], &snapshot);

    assert!(blocked.is_empty(), "{blocked:?}");
    assert!(
        operations(&preview).iter().any(|operation| matches!(
            operation,
            DeployOperation::RunContainer { spec, machine_id: run, .. }
                if spec.name.as_str() == "mu" && *run == machine_id('2')
        )),
        "{:?}",
        operations(&preview)
    );
}
fn explicitly_targeted_provisioned_deploy(
    storage: Option<MachineStorageObservation>,
    volumes: Vec<DockerVolume>,
) -> Result<DeployPreview, PlanError> {
    let mut service = requested(ServiceMode::Replicated {
        replicas: NonZeroU32::new(1).unwrap(),
    });
    service.placement.constraints = [label_constraint("first")].into();
    add_named_volume(&mut service, "data");
    make_provisioned(&mut service, "data", 1_073_741_824);
    add_named_volume(&mut service, "cache");
    service.pre_deploy = Some(PreDeployHook {
        command: vec!["prepare".into()].try_into().unwrap(),
        environment: Default::default(),
        privileged: None,
        timeout_millis: None,
        user: None,
    });
    let intent = DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&service],
        PlanOptions::default(),
    );
    let mut target = machine('1', "first");
    target.storage = storage;
    preview_deploy(
        &intent,
        &DeploySnapshot {
            machines: vec![target],
            volume_snapshot: VolumeSnapshot::try_from_observations(volumes)
                .expect("valid Volume Snapshot fixture"),
            ..storage_snapshot()
        },
    )
}

#[test]
fn missing_managed_volumes_are_informational_and_container_order_stays_exact() {
    let preview =
        explicitly_targeted_provisioned_deploy(Some(MachineStorageObservation::Ready), Vec::new())
            .unwrap();

    assert!(matches!(
        operations(&preview).as_slice(),
        [
            DeployOperation::PrepareVolumes { .. },
            DeployOperation::RunHook { .. },
            DeployOperation::RunContainer { .. }
        ]
    ));
    assert_eq!(preview.volumes_to_create.len(), 2);
    let cache = preview
        .volumes_to_create
        .first()
        .expect("ordinary Volume is previewed first");
    let data = preview
        .volumes_to_create
        .get(1)
        .expect("Provisioned Volume is previewed second");
    assert_eq!(cache.machine_id, machine_id('1'));
    assert_eq!(
        cache.machine_name.as_ref().map(MachineName::as_str),
        Some("first")
    );
    assert_eq!(cache.name.as_str(), "app_cache");
    assert!(cache.maximum_bytes.is_none());
    assert_eq!(data.name.as_str(), "app_data");
    assert_eq!(data.maximum_bytes, Some(maximum_bytes(1_073_741_824)));
}

#[test]
fn stateless_explicit_target_requires_storage_preparation() {
    let error = explicitly_targeted_provisioned_deploy(
        Some(MachineStorageObservation::Stateless),
        Vec::new(),
    )
    .unwrap_err()
    .to_string();

    assert!(error.contains("first"), "{error}");
    assert!(error.contains("cannot host Managed volumes"), "{error}");
    assert!(
        error.contains("pick a Server with Managed volumes"),
        "{error}"
    );
}

#[test]
fn missing_storage_evidence_reports_that_storage_could_not_be_checked() {
    assert_eq!(
        explicitly_targeted_provisioned_deploy(None, Vec::new()),
        Err(PlanError::ProvisionedVolumeStorageUnknown {
            names: vec![MachineName::parse("first").unwrap()],
            pool_missing: None,
        })
    );
}

#[test]
fn existing_plain_volume_is_not_adopted_as_provisioned() {
    let error = explicitly_targeted_provisioned_deploy(
        Some(MachineStorageObservation::Pool {
            size_bytes: NonZeroU64::new(10 * 1024_u64.pow(3)).unwrap(),
            used_bytes: 0,
            free_bytes: 10 * 1024_u64.pow(3),
        }),
        vec![observed_volume(machine_id('1'), "data")],
    )
    .unwrap_err()
    .to_string();

    assert!(error.contains("app_data"), "{error}");
    assert!(error.contains("already uses Docker storage"), "{error}");
    assert!(
        error.contains("Automatic conversion to managed storage is unavailable"),
        "{error}"
    );
}

#[test]
fn ordinary_volume_does_not_adopt_an_existing_provisioned_volume() {
    let mut requested = requested(ServiceMode::Replicated {
        replicas: NonZeroU32::new(1).unwrap(),
    });
    requested.placement.constraints = [label_constraint("first")].into();
    add_named_volume(&mut requested, "data");
    let mut existing = observed_volume(machine_id('1'), "data");
    existing.storage = DockerVolumeStorageObservation::Provisioned {
        mountpoint: MachinePath::parse("/var/lib/ployz-volumes/app_data").unwrap(),
        bound_bytes: NonZeroU64::new(1_073_741_824).unwrap(),
        used_bytes: 0,
        role: None,
        slot_role: None,
    };

    let error = plan_deploy(
        [&requested],
        &DeploySnapshot {
            machines: vec![machine('1', "first")],
            volume_snapshot: VolumeSnapshot::try_from_observations(vec![existing]).unwrap(),
            ..storage_snapshot()
        },
        PlanOptions::default(),
    )
    .unwrap_err()
    .to_string();

    assert!(error.contains("app_data"), "{error}");
    assert!(error.contains("no machines available"), "{error}");
}

#[test]
fn omitted_driver_means_exactly_local_with_no_options() {
    let mut requested = requested(ServiceMode::Replicated {
        replicas: NonZeroU32::new(1).unwrap(),
    });
    add_named_volume(&mut requested, "data");
    for mut existing in [
        {
            let mut volume = observed_volume(machine_id('1'), "data");
            volume.storage = DockerVolumeStorageObservation::Plain {
                driver: "foreign".into(),
            };
            volume
        },
        {
            let mut volume = observed_volume(machine_id('1'), "data");
            volume.options.insert("type".into(), "tmpfs".into());
            volume
        },
    ] {
        existing.id.machine_id = machine_id('1');
        let error = plan_deploy(
            [&requested],
            &DeploySnapshot {
                machines: vec![machine('1', "first")],
                volume_snapshot: VolumeSnapshot::try_from_observations(vec![existing]).unwrap(),
                ..storage_snapshot()
            },
            PlanOptions::default(),
        )
        .unwrap_err();
        assert!(matches!(error, PlanError::NoEligibleMachines { .. }));
    }
}

#[test]
fn existing_matching_provisioned_volume_is_reused_without_creation() {
    let mut existing = observed_volume(machine_id('1'), "data");
    existing.options = BTreeMap::from([("size".into(), "1073741824b".into())]);
    existing.storage = DockerVolumeStorageObservation::Provisioned {
        mountpoint: MachinePath::parse("/var/lib/ployz-volumes/app_data").unwrap(),
        bound_bytes: NonZeroU64::new(1_073_741_824).unwrap(),
        used_bytes: 0,
        role: None,
        slot_role: None,
    };

    let preview = explicitly_targeted_provisioned_deploy(
        Some(MachineStorageObservation::Pool {
            size_bytes: NonZeroU64::new(10 * 1024_u64.pow(3)).unwrap(),
            used_bytes: 0,
            free_bytes: 10 * 1024_u64.pow(3),
        }),
        vec![existing],
    )
    .unwrap();

    assert_eq!(preview.volumes_to_create.len(), 1);
    assert_eq!(
        preview
            .volumes_to_create
            .first()
            .expect("missing ordinary Volume is previewed")
            .name
            .as_str(),
        "app_cache"
    );
}

#[test]
fn a_grown_provisioned_volume_is_reused_despite_the_size_docker_froze_at_create() {
    let mut existing = observed_volume(machine_id('1'), "data");
    existing.options = BTreeMap::from([("size".into(), "536870912b".into())]);
    existing.storage = DockerVolumeStorageObservation::Provisioned {
        mountpoint: MachinePath::parse("/var/lib/ployz-volumes/app_data").unwrap(),
        bound_bytes: NonZeroU64::new(1_073_741_824).unwrap(),
        used_bytes: 0,
        role: None,
        slot_role: None,
    };

    let preview = explicitly_targeted_provisioned_deploy(
        Some(MachineStorageObservation::Pool {
            size_bytes: NonZeroU64::new(10 * 1024_u64.pow(3)).unwrap(),
            used_bytes: 0,
            free_bytes: 10 * 1024_u64.pow(3),
        }),
        vec![existing],
    )
    .unwrap();

    assert!(
        preview
            .volumes_to_create
            .iter()
            .all(|volume| volume.name.as_str() != "app_data"),
        "{:?}",
        preview.volumes_to_create
    );
}

#[test]
fn provisioned_volume_requires_requested_labels() {
    let mut existing = observed_volume(machine_id('1'), "data");
    existing.options = BTreeMap::from([("size".into(), "1073741824b".into())]);
    existing.labels.remove(labels::NAMESPACE);
    existing.storage = DockerVolumeStorageObservation::Provisioned {
        mountpoint: MachinePath::parse("/var/lib/ployz-volumes/app_data").unwrap(),
        bound_bytes: NonZeroU64::new(1_073_741_824).unwrap(),
        used_bytes: 0,
        role: None,
        slot_role: None,
    };

    let error = explicitly_targeted_provisioned_deploy(
        Some(MachineStorageObservation::Ready),
        vec![existing],
    )
    .unwrap_err();

    assert!(matches!(
        error,
        PlanError::ExistingProvisionedVolumeMismatch { .. }
    ));
}

fn deploy_over_live_bound(bound_bytes: u64) -> Result<DeployPreview, PlanError> {
    let mut existing = observed_volume(machine_id('1'), "data");
    existing.options = BTreeMap::from([("size".into(), "1073741824b".into())]);
    existing.storage = DockerVolumeStorageObservation::Provisioned {
        mountpoint: MachinePath::parse("/var/lib/ployz-volumes/app_data").unwrap(),
        bound_bytes: NonZeroU64::new(bound_bytes).unwrap(),
        used_bytes: 0,
        role: None,
        slot_role: None,
    };
    explicitly_targeted_provisioned_deploy(
        Some(MachineStorageObservation::Pool {
            size_bytes: NonZeroU64::new(10 * 1024_u64.pow(3)).unwrap(),
            used_bytes: 0,
            free_bytes: 10 * 1024_u64.pow(3),
        }),
        vec![existing],
    )
}

#[test]
fn a_volume_grown_above_its_requested_size_is_reused_by_a_later_deploy() {
    let preview = deploy_over_live_bound(2_147_483_648).unwrap();

    assert!(
        preview
            .volumes_to_create
            .iter()
            .all(|volume| volume.name.as_str() != "app_data"),
        "{:?}",
        preview.volumes_to_create
    );
}

#[test]
fn a_volume_whose_live_bound_is_below_the_request_is_refused_not_grown() {
    let error = deploy_over_live_bound(536_870_912).unwrap_err();

    assert!(
        matches!(error, PlanError::ExistingProvisionedVolumeMismatch { .. }),
        "{error}"
    );
    assert!(
        error.to_string().contains("neither grows nor replaces"),
        "{error}"
    );
}

#[test]
fn automatic_provisioned_volume_uses_a_storage_ready_machine() {
    let intent = automatic_provisioned_intent();
    let mut stateless = machine('1', "stateless");
    stateless.storage = Some(MachineStorageObservation::Stateless);
    let mut ready = machine('2', "ready");
    ready.storage = Some(MachineStorageObservation::Ready);

    let preview = preview_deploy(
        &intent,
        &DeploySnapshot {
            machines: vec![stateless, ready],
            volume_snapshot: VolumeSnapshot::try_from_observations(vec![observed_volume(
                machine_id('1'),
                "data",
            )])
            .expect("valid Volume Snapshot fixture"),
            ..storage_snapshot()
        },
    )
    .unwrap();

    assert!(matches!(
        operations(&preview).as_slice(),
        [DeployOperation::PrepareVolumes { .. }, DeployOperation::RunContainer { machine_id: target, .. }] if target == &machine_id('2')
    ));
    assert!(matches!(
        &preview.volumes_to_create[..],
        [item] if item.machine_id == machine_id('2')
            && item.maximum_bytes.is_some()
    ));
    assert!(!preview.storage.is_empty());
    assert_eq!(preview.warnings, []);
}

#[test]
fn a_volume_with_a_writer_deploys_beside_a_missing_pool_and_warns_about_it() {
    let intent = automatic_provisioned_intent();
    let mut snapshot = copies_snapshot(&[('1', CopyRole::Writer)], vec![provisioned_row('1')]);
    pool_missing(&mut snapshot, '2');
    let [_, unknown] = snapshot.machines.as_mut_slice() else {
        panic!("two fixture Servers")
    };
    unknown.machine.name = MachineName::parse("unknown").unwrap();

    let preview = preview_deploy(&intent, &snapshot).unwrap();

    assert!(matches!(
        operations(&preview).as_slice(),
        [DeployOperation::PrepareVolumes { .. }, DeployOperation::RunContainer { machine_id: target, .. }] if target == &machine_id('1')
    ));
    let warning = ployz_core::DeployWarning::StorageObservationUnknown {
        machine_id: machine_id('2'),
        machine_name: Some(MachineName::parse("unknown").unwrap()),
        pool_missing: true,
    };
    assert!(preview.warnings.contains(&warning));
    assert_eq!(
        warning.to_string(),
        "The storage pool on unknown is missing, so this deploy placed no Managed volume on it. Reconnect its disk to place Managed volumes there again."
    );
}

#[test]
fn automatic_provisioned_volume_reports_unknown_storage_guidance() {
    let intent = automatic_provisioned_intent();
    let mut stateless = machine('1', "stateless");
    stateless.storage = Some(MachineStorageObservation::Stateless);

    let error = preview_deploy(
        &intent,
        &DeploySnapshot {
            machines: vec![stateless, machine('2', "unobserved")],
            ..storage_snapshot()
        },
    )
    .unwrap_err();

    assert_eq!(
        error,
        PlanError::ProvisionedVolumeStorageUnknown {
            names: vec![MachineName::parse("unobserved").unwrap()],
            pool_missing: None,
        }
    );
    let error = error.to_string();
    assert!(error.contains("storage could not be checked"), "{error}");
    assert!(error.contains("unobserved"), "{error}");
}

#[test]
fn automatic_provisioned_volume_does_not_move_an_existing_plain_volume() {
    let intent = automatic_provisioned_intent();
    let mut pinned = machine('1', "pinned");
    pinned.storage = Some(MachineStorageObservation::Ready);
    let mut other = machine('2', "other");
    other.storage = Some(MachineStorageObservation::Ready);

    let error = preview_deploy(
        &intent,
        &DeploySnapshot {
            machines: vec![pinned, other],
            volume_snapshot: VolumeSnapshot::try_from_observations(vec![observed_volume(
                machine_id('1'),
                "data",
            )])
            .expect("valid Volume Snapshot fixture"),
            ..storage_snapshot()
        },
    )
    .unwrap_err()
    .to_string();

    assert!(error.contains("app_data"), "{error}");
    assert!(error.contains("pinned"), "{error}");
    assert!(
        error.contains("Automatic conversion to managed storage is unavailable"),
        "{error}"
    );
}

#[test]
fn automatic_provisioned_volume_keeps_its_existing_machine_pin() {
    let intent = automatic_provisioned_intent();
    let mut pinned = machine('1', "pinned");
    pinned.storage = Some(MachineStorageObservation::Stateless);
    let mut other = machine('2', "other");
    other.storage = Some(MachineStorageObservation::Ready);
    let mut existing = observed_volume(machine_id('1'), "data");
    existing.options = BTreeMap::from([("size".into(), "1073741824b".into())]);
    existing.storage = DockerVolumeStorageObservation::Provisioned {
        mountpoint: MachinePath::parse("/var/lib/ployz-volumes/app_data").unwrap(),
        bound_bytes: NonZeroU64::new(1_073_741_824).unwrap(),
        used_bytes: 0,
        role: None,
        slot_role: None,
    };

    assert_no_eligible(
        preview_deploy(
            &intent,
            &DeploySnapshot {
                machines: vec![pinned, other],
                volume_snapshot: VolumeSnapshot::try_from_observations(vec![existing])
                    .expect("valid Volume Snapshot fixture"),
                ..storage_snapshot()
            },
        ),
        &[EliminatingConstraint::VolumeAlreadyOn {
            volume: app_volume("data"),
            located_on: vec![MachineName::parse("pinned").unwrap()],
        }],
        &["app_data", "pinned"],
    );
}

fn provisioned_row(machine: char) -> DockerVolume {
    provisioned_row_of(machine, "data")
}

fn provisioned_row_of(machine: char, volume: &str) -> DockerVolume {
    let mut existing = observed_volume(machine_id(machine), volume);
    existing.options = BTreeMap::from([("size".into(), "1073741824b".into())]);
    existing.storage = DockerVolumeStorageObservation::Provisioned {
        mountpoint: MachinePath::parse(format!("/var/lib/ployz-volumes/app_{volume}")).unwrap(),
        bound_bytes: NonZeroU64::new(1_073_741_824).unwrap(),
        used_bytes: 0,
        role: None,
        slot_role: None,
    };
    existing
}

/// Two ready Machines whose storage reports `copies` of `app_data`, and Docker `rows`.
fn copies_snapshot(copies: &[(char, CopyRole)], rows: Vec<DockerVolume>) -> DeploySnapshot {
    copies_snapshot_of(&app_volume("data"), copies, rows)
}

/// Two ready Machines whose storage reports `copies` of `volume`, and Docker `rows`.
fn copies_snapshot_of(
    volume: &DockerVolumeName,
    copies: &[(char, CopyRole)],
    rows: Vec<DockerVolume>,
) -> DeploySnapshot {
    let mut snapshot = storage_snapshot();
    for (machine, role) in copies {
        let Some(Ok(capacity)) = snapshot.storage_capacity.get_mut(&machine_id(*machine)) else {
            panic!("fixture capacity for {machine}")
        };
        capacity.copies.insert(
            volume.clone(),
            ployz_core::ProvisionedCopy::new(
                ployz_core::CopyPlace::of(*role, None),
                maximum_bytes(1_073_741_824),
                0,
            ),
        );
    }
    let mut first = machine('1', "first");
    first.storage = Some(MachineStorageObservation::Ready);
    let mut second = machine('2', "second");
    second.storage = Some(MachineStorageObservation::Ready);
    snapshot.machines = vec![first, second];
    snapshot.volume_snapshot =
        VolumeSnapshot::try_from_observations(rows).expect("valid Volume Snapshot fixture");
    snapshot
}

#[test]
fn only_a_writer_copy_pins_a_provisioned_volume() {
    let intent = automatic_provisioned_intent();
    for (case, copies) in [
        ("a daemon that reports no copies", vec![]),
        ("a writer", vec![('1', CopyRole::Writer)]),
        (
            "a writer beside a slot",
            vec![('1', CopyRole::Writer), ('2', CopyRole::Slot)],
        ),
    ] {
        let preview = preview_deploy(
            &intent,
            &copies_snapshot(&copies, vec![provisioned_row('1')]),
        )
        .unwrap_or_else(|error| panic!("{case}: {error}"));
        assert!(
            matches!(
                operations(&preview).as_slice(),
                [DeployOperation::PrepareVolumes { .. }, DeployOperation::RunContainer { machine_id: target, .. }] if target == &machine_id('1')
            ),
            "{case}: {:?}",
            operations(&preview)
        );
        assert!(preview.volumes_to_create.is_empty(), "{case}");
    }
}

/// Plan `intent` as the Store runner does: a Service whose Volume nothing can mount
/// is blocked while the rest are planned.
fn runner_preview(
    intent: &DeployIntent,
    snapshot: &DeploySnapshot,
) -> Result<DeployPreview, PlanError> {
    let mut intent = intent.clone();
    intent.options.block_unmountable = true;
    preview_deploy(&intent, snapshot)
}

#[test]
fn a_direct_preview_refuses_a_volume_without_a_writer_as_a_whole() {
    let intent = automatic_provisioned_intent();

    let error =
        preview_deploy(&intent, &copies_snapshot(&[('2', CopyRole::Slot)], vec![])).unwrap_err();

    assert!(
        matches!(
            &error,
            PlanError::NoWriter { .. } | PlanError::Service { .. }
        ),
        "{error}"
    );
    assert!(
        error
            .to_string()
            .contains("Volume data has no writer; second holds its only copy"),
        "{error}"
    );
}

#[test]
fn a_provisioned_volume_without_a_writer_refuses_and_names_the_way_back() {
    let placed = || {
        automatic_provisioned_intent()
            .with_first_copies([(app_volume("data"), machine_id('1'))].into())
    };
    let backup = "ployz volume restore --backup <digest> --into <new name>";
    for (case, intent, copies, rows, commands) in [
        (
            "a slot alone",
            automatic_provisioned_intent(),
            vec![('2', CopyRole::Slot)],
            vec![],
            vec!["ployz volume restore data --from second", backup],
        ),
        (
            "a switching root",
            automatic_provisioned_intent(),
            vec![('1', CopyRole::Switching)],
            vec![provisioned_row('1')],
            vec!["ployz volume release data"],
        ),
        (
            "slots on both",
            automatic_provisioned_intent(),
            vec![('1', CopyRole::Slot), ('2', CopyRole::Slot)],
            vec![],
            vec![backup],
        ),
        (
            "a deployed volume's slot",
            placed().with_deployed_volumes([app_volume("data")].into()),
            vec![('2', CopyRole::Slot)],
            vec![],
            vec!["ployz volume restore data --from second", backup],
        ),
        (
            "a slot beside a restored volume's trash",
            placed(),
            vec![('2', CopyRole::Slot)],
            vec![],
            vec!["ployz volume trash restore <id> --server first --into <new name>"],
        ),
    ] {
        let preview = runner_preview(&intent, &copies_snapshot(&copies, rows)).unwrap();
        let rpc = only_blocked(&preview);
        for command in commands {
            assert!(rpc.message.contains(command), "{case}: {}", rpc.message);
        }
        for deletes in ["volume rm", "server rm", "mirror rm", "delete each"] {
            assert!(!rpc.message.contains(deletes), "{case}: {}", rpc.message);
        }
        assert_eq!(rpc.code, RpcErrorCode::Conflict, "{case}");
        assert_eq!(rpc.details.get("reason").unwrap(), "no_writer", "{case}");
    }
}

/// A staged move whose hand-over failed and passed back leaves the new Volume's copy on the
/// Server it was moving to, while its source writes again. Releasing that copy would make a
/// stale root writable, and reusing its name lands on other data, so the retry stages a new
/// move. The move staged the Service and the new Volume's creation, so both are discarded,
/// in that order, and the source never. Only while the source has no writer is it a move to
/// finish with a release.
#[test]
fn a_failed_move_handed_back_to_its_writer_stages_a_new_move_and_keeps_the_leftover() {
    let mut intent = automatic_provisioned_intent();
    intent.moves.insert(
        app_volume("data"),
        ployz_core::VolumeMove {
            from: app_volume("data-old"),
            to: machine_id('2'),
            max_downtime_secs: 20,
            keep_mirror: true,
        },
    );
    for (case, source, expected, refused) in [
        (
            "its source writes again",
            Some(CopyRole::Writer),
            vec![
                "Volume data already has a copy on second",
                "ployz diff",
                "ployz discard api",
                "ployz discard volumes.data,",
                "ployz volume mirror data-old --to second --wait",
                "ployz service move api --to second",
            ],
            vec![
                "volume release",
                "volume rm",
                "mirror rm",
                "--from",
                "ployz discard volumes.data-old",
            ],
        ),
        (
            "its source handed over",
            Some(CopyRole::Switching),
            vec!["ployz volume release data"],
            vec!["discard"],
        ),
        (
            "no source copy",
            None,
            vec!["ployz volume release data"],
            vec!["discard"],
        ),
    ] {
        let mut snapshot = copies_snapshot(&[('2', CopyRole::Switching)], vec![]);
        if let Some(role) = source {
            let Some(Ok(capacity)) = snapshot.storage_capacity.get_mut(&machine_id('1')) else {
                panic!("fixture capacity for first")
            };
            capacity.copies.insert(
                app_volume("data-old"),
                ployz_core::ProvisionedCopy::new(
                    ployz_core::CopyPlace::of(role, None),
                    maximum_bytes(1_073_741_824),
                    0,
                ),
            );
        }
        let preview = runner_preview(&intent, &snapshot).unwrap();
        let rpc = only_blocked(&preview);
        let mut after = 0;
        for line in expected {
            let at = rpc.message[after..]
                .find(line)
                .unwrap_or_else(|| panic!("{case}: {line:?} in order in {}", rpc.message));
            after += at + line.len();
        }
        for line in refused {
            assert!(!rpc.message.contains(line), "{case}: {}", rpc.message);
        }
        assert_eq!(rpc.code, RpcErrorCode::Conflict, "{case}");
    }
}

#[test]
fn a_volume_on_a_server_no_row_matches_stops_its_service_as_a_conflict() {
    let (web, db) = web_and_db();
    let db = by_rows(db, serde_json::json!([{"pool": "boat", "count": 1}]), "fsn");
    let mut snapshot = copies_snapshot(&[('2', CopyRole::Writer)], vec![provisioned_row('2')]);
    snapshot.machines = snapshot
        .machines
        .into_iter()
        .zip([Some("boat"), None])
        .map(|(machine, pool)| {
            let machine = in_region(machine, "fsn");
            match pool {
                Some(pool) => in_pool(machine, pool),
                None => machine,
            }
        })
        .collect();
    let intent = DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&web, &db],
        PlanOptions::default(),
    );

    let preview = runner_preview(&intent, &snapshot).unwrap();

    let [blocked] = preview.blocked.as_slice() else {
        panic!("{:?}", preview.blocked)
    };
    assert_eq!(blocked.service, db.name);
    assert_eq!(blocked.error.code, RpcErrorCode::Conflict);
    assert_eq!(
        blocked.error.details.get("reason"),
        Some(&serde_json::json!("volume_outside_rows"))
    );
    assert!(
        blocked.error.message.starts_with("its Volume data is on "),
        "{}",
        blocked.error.message
    );
}

#[test]
fn a_volume_outside_its_row_is_a_conflict_before_the_row_waits_or_the_region_is_checked() {
    let (web, db) = web_and_db();
    for (row, regions) in [
        (
            serde_json::json!([{"pool": "boat", "count": 1}]),
            ["fsn", "fsn"],
        ),
        (
            serde_json::json!([{"region": "fsn", "pool": "boat", "count": 1}]),
            ["fsn", "syd"],
        ),
    ] {
        let db = by_rows(db.clone(), row, "fsn");
        let mut snapshot = copies_snapshot(&[('2', CopyRole::Writer)], vec![provisioned_row('2')]);
        snapshot.machines = snapshot
            .machines
            .into_iter()
            .zip(regions)
            .map(|(machine, region)| in_region(machine, region))
            .collect();
        if regions == ["fsn", "syd"] {
            let [first, _] = snapshot.machines.as_mut_slice() else {
                panic!("two Machines")
            };
            *first = in_pool(first.clone(), "boat");
        }
        let intent = DeployIntent::apply_all(
            Namespace::parse("app").unwrap(),
            [&web, &db],
            PlanOptions::default(),
        );

        let preview = runner_preview(&intent, &snapshot).unwrap();

        let [blocked] = preview.blocked.as_slice() else {
            panic!("{regions:?}: {:?}", preview.blocked)
        };
        assert_eq!(blocked.service, db.name);
        assert_eq!(
            blocked.error.details.get("reason"),
            Some(&serde_json::json!("volume_outside_rows")),
            "{regions:?}: {}",
            blocked.error.message
        );
    }
}

#[test]
fn a_service_sharing_a_volume_with_a_row_its_server_cant_fill_is_refused() {
    let api = by_rows(
        sharing_anywhere("api", &["data"]),
        serde_json::json!([{"count": 1}, {"pool": "boat", "count": 1}]),
        "fsn",
    );
    let worker = sharing_anywhere("worker", &["data"]);
    let mut snapshot = copies_snapshot(&[('2', CopyRole::Writer)], vec![provisioned_row('2')]);
    snapshot.machines = snapshot
        .machines
        .into_iter()
        .zip([Some("boat"), None])
        .map(|(machine, pool)| {
            let machine = in_region(machine, "fsn");
            match pool {
                Some(pool) => in_pool(machine, pool),
                None => machine,
            }
        })
        .collect();
    let intent = DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&api, &worker],
        PlanOptions::default(),
    );

    let preview = runner_preview(&intent, &snapshot).unwrap();

    let (planned, _) = planned_and_blocked(&preview);
    assert_eq!(planned, names(&["worker"]));
    let [blocked] = preview.blocked.as_slice() else {
        panic!("{:?}", preview.blocked)
    };
    assert_eq!(blocked.service, api.name);
    assert_eq!(
        blocked.error.details.get("reason"),
        Some(&serde_json::json!("volume_outside_rows")),
        "{}",
        blocked.error.message
    );
}

#[test]
fn a_volume_outside_the_region_stops_its_service_and_stays_where_it_is() {
    let (web, db) = web_and_db();
    let (web, db) = (kept_in(web, "fsn"), kept_in(db, "fsn"));
    let mut snapshot = copies_snapshot(&[('2', CopyRole::Writer)], vec![provisioned_row('2')]);
    snapshot.machines = snapshot
        .machines
        .into_iter()
        .zip(["fsn", "syd"])
        .map(|(machine, region)| in_region(machine, region))
        .collect();
    snapshot.containers = vec![container('a', '2', &db, &service_id('a'))];
    let intent = DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&web, &db],
        PlanOptions::default(),
    );

    let preview = runner_preview(&intent, &snapshot).unwrap();

    let planned: Vec<_> = operations(&preview)
        .iter()
        .filter_map(|operation| operation.service_name().cloned())
        .collect();
    assert_eq!(planned, std::slice::from_ref(&web.name));
    let [blocked] = preview.blocked.as_slice() else {
        panic!("{:?}", preview.blocked)
    };
    assert_eq!(blocked.service, db.name);
    assert_eq!(blocked.kind, ployz_core::BlockedKind::Wait);
    let rpc = &blocked.error;
    assert_eq!(
        rpc.message,
        "its Volume data is in syd. Move it with ployz volume move data --to <a server in fsn>, or run it in syd"
    );
    assert_eq!(
        rpc.details.get("reason"),
        Some(&serde_json::json!("volume_outside_region"))
    );
    assert_eq!(rpc.details.get("volume"), Some(&serde_json::json!("data")));
    assert_eq!(rpc.details.get("region"), Some(&serde_json::json!("fsn")));
    assert_eq!(
        rpc.details.get("volume_region"),
        Some(&serde_json::json!("syd"))
    );
    assert!(preview.volumes_to_create.is_empty());

    preview_deploy(&intent, &snapshot).unwrap_err();
}

#[test]
fn a_shared_volume_in_one_region_stops_only_the_service_kept_in_another() {
    let mut api = kept_in(spec("api"), "fsn");
    let mut worker = kept_in(spec("worker"), "syd");
    for spec in [&mut api, &mut worker] {
        add_named_volume(spec, "data");
        make_provisioned(spec, "data", 1_073_741_824);
    }
    let mut snapshot = copies_snapshot(&[('2', CopyRole::Writer)], vec![provisioned_row('2')]);
    snapshot.machines = snapshot
        .machines
        .into_iter()
        .zip(["syd", "fsn"])
        .map(|(machine, region)| in_region(machine, region))
        .collect();
    let intent = DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&api, &worker],
        PlanOptions::default(),
    );

    let preview = runner_preview(&intent, &snapshot).unwrap();

    let planned: BTreeSet<_> = operations(&preview)
        .iter()
        .filter_map(|operation| operation.service_name().cloned())
        .collect();
    assert_eq!(planned, BTreeSet::from([api.name]));
    let [blocked] = preview.blocked.as_slice() else {
        panic!("{:?}", preview.blocked)
    };
    assert_eq!(blocked.service, worker.name);
    assert_eq!(
        blocked.error.message,
        "worker and api share the Volume data, so they have to run in the same region. data is in fsn and worker is set to syd. Set worker to fsn"
    );
    assert_eq!(blocked.kind, ployz_core::BlockedKind::Refusal);
}

/// No Server suits a Volume that Services kept in two regions share, so the one left out
/// is refused, and so is a Service that depends on it.
#[test]
fn a_service_left_out_of_a_shared_volume_is_refused_with_its_dependent() {
    let api = sharing("api", "fsn", &["data"]);
    let worker = sharing("worker", "syd", &["data"]);
    let web = spec("web");
    let intent = DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&api, &worker, &web],
        PlanOptions::default(),
    )
    .with_dependencies(BTreeMap::from([(
        web.name.clone(),
        vec![ServiceDependency {
            service: worker.name.clone(),
            condition: DependencyCondition::ServiceHealthy,
        }],
    )]));

    let preview = runner_preview(&intent, &shared_data_snapshot()).unwrap();

    let blocked: BTreeMap<_, _> = preview
        .blocked
        .iter()
        .map(|blocked| (blocked.service.as_str(), blocked.kind))
        .collect();
    assert_eq!(
        blocked,
        BTreeMap::from([
            ("web", ployz_core::BlockedKind::Refusal),
            ("worker", ployz_core::BlockedKind::Refusal)
        ])
    );
}

/// A Volume outside the region that only that region's Services mount is no shared-Volume
/// refusal: its Service waits as it would alone, and the Service it shares another
/// Volume with starts.
#[test]
fn a_volume_only_one_region_mounts_keeps_its_service_waiting_beside_a_shared_one() {
    let api = sharing("api", "fsn", &["data"]);
    let worker = sharing("worker", "fsn", &["data", "scratch"]);
    let intent = DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&api, &worker],
        PlanOptions::default(),
    );
    let mut snapshot = shared_data_snapshot();
    snapshot.volume_snapshot = VolumeSnapshot::try_from_observations(vec![
        provisioned_row('2'),
        provisioned_row_of('1', "scratch"),
    ])
    .unwrap();

    let preview = runner_preview(&intent, &snapshot).unwrap();

    let (planned, _) = planned_and_blocked(&preview);
    assert_eq!(planned, names(&["api"]));
    let [blocked] = preview.blocked.as_slice() else {
        panic!("{:?}", preview.blocked)
    };
    assert_eq!(blocked.service, worker.name);
    assert_eq!(
        blocked.error.message,
        "its Volume scratch is in syd. Move it with ployz volume move scratch --to <a server in fsn>, or run it in syd"
    );
    assert_eq!(
        blocked.error.details.get("reason"),
        Some(&serde_json::json!("volume_outside_region"))
    );
    assert_eq!(blocked.kind, ployz_core::BlockedKind::Wait);
}

/// A shared Docker volume is refused as a managed one is: the Service kept in its region
/// still starts.
#[test]
fn a_shared_docker_volume_stops_only_the_service_kept_outside_its_region() {
    let mut api = kept_in(spec("api"), "fsn");
    let mut worker = kept_in(spec("worker"), "syd");
    for spec in [&mut api, &mut worker] {
        add_named_volume(spec, "data");
    }
    let intent = DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&api, &worker],
        PlanOptions::default(),
    );
    let snapshot = DeploySnapshot {
        machines: vec![
            in_region(machine('1', "first"), "syd"),
            in_region(machine('2', "second"), "fsn"),
        ],
        volume_snapshot: VolumeSnapshot::try_from_observations(vec![observed_volume(
            machine_id('2'),
            "data",
        )])
        .unwrap(),
        ..storage_snapshot()
    };

    let preview = runner_preview(&intent, &snapshot).unwrap();

    let (planned, blocked) = planned_and_blocked(&preview);
    assert_eq!(planned, names(&["api"]));
    assert_eq!(
        blocked,
        BTreeMap::from([(
            "worker".to_owned(),
            "worker and api share the Volume data, so they have to run in the same region. data is in fsn and worker is set to syd. Set worker to fsn".to_owned()
        )])
    );
    assert_eq!(kinds(&preview), [ployz_core::BlockedKind::Refusal]);
}

fn shared_data_snapshot() -> DeploySnapshot {
    let mut snapshot = copies_snapshot(&[('2', CopyRole::Writer)], vec![provisioned_row('2')]);
    snapshot.machines = snapshot
        .machines
        .into_iter()
        .zip(["syd", "fsn"])
        .map(|(machine, region)| in_region(machine, region))
        .collect();
    snapshot
}

/// [`shared_data_snapshot`] before any Server holds `data`.
fn no_data_snapshot() -> DeploySnapshot {
    let mut snapshot = copies_snapshot(&[], vec![]);
    snapshot.machines = snapshot
        .machines
        .into_iter()
        .zip(["syd", "fsn"])
        .map(|(machine, region)| in_region(machine, region))
        .collect();
    snapshot
}

fn sharing(name: &str, region: &str, volumes: &[&str]) -> RequestedServiceSpec {
    kept_in(sharing_anywhere(name, volumes), region)
}

/// A Service that names no region, so a Server in any region will do.
fn sharing_anywhere(name: &str, volumes: &[&str]) -> RequestedServiceSpec {
    let mut service = spec(name);
    for volume in volumes {
        add_named_volume(&mut service, volume);
        make_provisioned(&mut service, volume, 1_073_741_824);
    }
    service
}

/// No Server joining lhr brings `data` there: api keeps it in fsn. So worker is refused
/// now and never told to wait for a Server.
#[test]
fn a_service_sharing_a_volume_kept_in_another_region_is_refused_though_its_region_has_no_server() {
    let api = sharing("api", "fsn", &["data"]);
    let worker = sharing("worker", "lhr", &["data"]);
    let intent = DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&api, &worker],
        PlanOptions::default(),
    );

    let preview = runner_preview(&intent, &shared_data_snapshot()).unwrap();

    let (planned, blocked) = planned_and_blocked(&preview);
    assert_eq!(planned, names(&["api"]));
    assert_eq!(
        blocked,
        BTreeMap::from([(
            "worker".to_owned(),
            "worker and api share the Volume data, so they have to run in the same region. data is in fsn and worker is set to lhr. Set worker to fsn".to_owned()
        )])
    );
    assert_eq!(kinds(&preview), [ployz_core::BlockedKind::Refusal]);
}

/// A Volume no Server holds yet is made where its first Service starts, so which of two
/// Services kept in different regions got it would turn on which region has a Server. Both
/// are refused, whichever does, and the rest of the Deploy goes ahead.
#[test]
fn services_in_two_regions_sharing_a_volume_not_made_yet_are_both_refused() {
    let api = sharing("api", "fsn", &["data"]);
    let web = spec("web");
    let line = |facts: &str| {
        format!(
            "api and worker share the Volume data, so they have to run in the same region. \
             data isn't made yet. {facts}. Set them all to one region"
        )
    };
    for other in ["lhr", "syd"] {
        let worker = sharing("worker", other, &["data"]);
        let intent = DeployIntent::apply_all(
            Namespace::parse("app").unwrap(),
            [&api, &worker, &web],
            PlanOptions::default(),
        );

        let preview = runner_preview(&intent, &no_data_snapshot()).unwrap();

        let (planned, blocked) = planned_and_blocked(&preview);
        assert_eq!(planned, names(&["web"]), "{other}");
        assert_eq!(
            blocked,
            BTreeMap::from([
                (
                    "api".to_owned(),
                    line(&format!("api is set to fsn and worker is set to {other}"))
                ),
                (
                    "worker".to_owned(),
                    line(&format!("api is set to fsn and worker is set to {other}"))
                ),
            ]),
            "{other}"
        );
        assert_eq!(
            kinds(&preview),
            [
                ployz_core::BlockedKind::Refusal,
                ployz_core::BlockedKind::Refusal
            ],
            "{other}"
        );
    }
}

/// What `preview` planned and what it blocked, by Service, with each blocked one's message.
fn planned_and_blocked(preview: &DeployPreview) -> (BTreeSet<String>, BTreeMap<String, String>) {
    let planned = operations(preview)
        .iter()
        .filter_map(|operation| operation.service_name())
        .map(ToString::to_string)
        .collect();
    let blocked = preview
        .blocked
        .iter()
        .map(|entry| (entry.service.to_string(), entry.error.message.clone()))
        .collect();
    (planned, blocked)
}

fn names(services: &[&str]) -> BTreeSet<String> {
    services.iter().map(ToString::to_string).collect()
}

#[test]
fn the_services_a_stuck_one_tied_together_start_without_it() {
    let api = sharing("api", "fsn", &["data"]);
    let worker = sharing("worker", "syd", &["data", "logs"]);
    let cron = sharing("cron", "syd", &["logs"]);
    let intent = DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&api, &worker, &cron],
        PlanOptions::default(),
    );

    let preview = runner_preview(&intent, &shared_data_snapshot()).unwrap();

    let (planned, blocked) = planned_and_blocked(&preview);
    assert_eq!(planned, names(&["api", "cron"]));
    assert_eq!(
        blocked,
        BTreeMap::from([(
            "worker".to_owned(),
            "worker and api share the Volume data, so they have to run in the same region. data is in fsn and worker is set to syd. Set worker to fsn".to_owned()
        )])
    );
}

#[test]
fn a_service_whose_volumes_are_in_two_regions_is_told_so_and_not_to_run_in_either() {
    let api = sharing("api", "fsn", &["data"]);
    let worker = sharing("worker", "syd", &["data", "logs"]);
    let cron = sharing("cron", "syd", &["logs"]);
    let intent = DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&api, &worker, &cron],
        PlanOptions::default(),
    );
    let mut snapshot = shared_data_snapshot();
    snapshot.volume_snapshot = VolumeSnapshot::try_from_observations(vec![
        provisioned_row('2'),
        provisioned_row_of('1', "logs"),
    ])
    .unwrap();

    let preview = runner_preview(&intent, &snapshot).unwrap();

    let (planned, blocked) = planned_and_blocked(&preview);
    assert_eq!(planned, names(&["api", "cron"]));
    assert_eq!(
        blocked,
        BTreeMap::from([(
            "worker".to_owned(),
            "data is in fsn and logs is in syd, and worker runs in one region. Run the Services \
             that share them in one region, or split worker"
                .to_owned()
        )])
    );
    let [entry] = preview.blocked.as_slice() else {
        panic!("{:?}", preview.blocked)
    };
    assert_eq!(entry.kind, ployz_core::BlockedKind::Refusal);
    assert_eq!(
        entry.error.details.get("reason"),
        Some(&serde_json::json!("volumes_apart"))
    );
    assert_eq!(entry.error.details.get("to"), None);
}

/// A Deploy of one Service by name leaves the Services it shares a Volume with where they
/// are, so no later Deploy starts it either.
#[test]
fn a_service_deployed_by_name_is_refused_the_way_a_full_deploy_refuses_it() {
    let mut two_volumes = shared_data_snapshot();
    two_volumes.volume_snapshot = VolumeSnapshot::try_from_observations(vec![
        provisioned_row('2'),
        provisioned_row_of('1', "logs"),
    ])
    .unwrap();
    for (case, mounts, snapshot, line) in [
        (
            "one shared Volume",
            &["data"][..],
            shared_data_snapshot(),
            "worker and api share the Volume data, so they have to run in the same region. data is in fsn and worker is set to syd. Set worker to fsn",
        ),
        (
            "Volumes in two regions",
            &["data", "logs"][..],
            two_volumes,
            "data is in fsn and logs is in syd, and worker runs in one region. Run the Services \
             that share them in one region, or split worker",
        ),
    ] {
        let api = sharing("api", "fsn", &["data"]);
        let worker = sharing("worker", "syd", mounts);
        let cron = sharing("cron", "syd", &["logs"]);
        let full = DeployIntent::apply_all(
            Namespace::parse("app").unwrap(),
            [&api, &worker, &cron],
            PlanOptions::default(),
        );
        let mut by_name = full.clone();
        by_name.options.selected = vec![ServiceAttempt {
            name: worker.name.clone(),
        }];
        let left_out = |intent: &DeployIntent| {
            let preview = runner_preview(intent, &snapshot).unwrap();
            preview
                .blocked
                .into_iter()
                .find(|blocked| blocked.service == worker.name)
                .map(|blocked| (blocked.error.message, blocked.kind))
        };

        let refused = Some((line.to_owned(), ployz_core::BlockedKind::Refusal));
        assert_eq!(left_out(&full), refused, "{case}, full");
        assert_eq!(left_out(&by_name), refused, "{case}, by name");
    }
}

/// A Volume is on one Server, so it suits neither of two Services kept in different
/// regions, whichever Server holds it. One with no region label is in default.
#[test]
fn a_volume_shared_across_regions_on_a_server_in_neither_is_refused_for_both() {
    let api = sharing("api", "fsn", &["data"]);
    let worker = sharing("worker", "syd", &["data"]);
    let mut snapshot = shared_data_snapshot();
    let holder = snapshot.machines.last_mut().unwrap();
    holder.machine.labels.clear();
    let mut third = in_region(machine('3', "third"), "fsn");
    third.storage = Some(MachineStorageObservation::Ready);
    snapshot.machines.push(third);
    let intent = DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&api, &worker],
        PlanOptions::default(),
    );

    let preview = runner_preview(&intent, &snapshot).unwrap();

    let (planned, blocked) = planned_and_blocked(&preview);
    assert_eq!(planned, BTreeSet::new());
    assert_eq!(
        blocked,
        BTreeMap::from([
            (
                "api".to_owned(),
                "api and worker share the Volume data, so they have to run in the same region. data is in default and api is set to fsn. Set api to default".to_owned()
            ),
            (
                "worker".to_owned(),
                "worker and api share the Volume data, so they have to run in the same region. data is in default and worker is set to syd. Set worker to default".to_owned()
            ),
        ])
    );
    assert_eq!(
        kinds(&preview),
        [
            ployz_core::BlockedKind::Refusal,
            ployz_core::BlockedKind::Refusal
        ]
    );
    for entry in &preview.blocked {
        assert_eq!(entry.error.details.get("to"), None, "{}", entry.service);
    }
}

/// A Service that names no region can run beside one kept in fsn, so a Volume they share is
/// never refused for that. Where its Server sits is down to the Servers' labels, which a
/// label command changes without touching the config: the Service kept in fsn waits.
#[test]
fn a_service_naming_no_region_leaves_a_shared_volume_to_wait_on_labels_alone() {
    let free = sharing_anywhere("free", &["data"]);
    let solo = sharing("solo", "fsn", &["data"]);
    let full = DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&free, &solo],
        PlanOptions::default(),
    );
    let mut by_name = full.clone();
    by_name.options.selected = vec![ServiceAttempt { name: solo.name }];

    for (case, regions, holder_has_region, why) in [
        (
            "holder with no region label, in default",
            ["syd", "fsn"],
            false,
            "its Volume data is in default. Move it with ployz volume move data --to <a server in fsn>, or run it in default",
        ),
        (
            "holder in syd",
            ["fsn", "syd"],
            true,
            "its Volume data is in syd. Move it with ployz volume move data --to <a server in fsn>, or run it in syd",
        ),
    ] {
        let mut snapshot = shared_data_snapshot();
        snapshot.machines = snapshot
            .machines
            .into_iter()
            .zip(regions)
            .map(|(machine, region)| in_region(machine, region))
            .collect();
        if !holder_has_region {
            snapshot.machines.last_mut().unwrap().machine.labels.clear();
        }
        let mut third = in_region(machine('3', "third"), "fsn");
        third.storage = Some(MachineStorageObservation::Ready);
        snapshot.machines.push(third);
        for (scope, intent, started) in [
            ("full", &full, names(&["free"])),
            ("by name", &by_name, names(&[])),
        ] {
            let preview = runner_preview(intent, &snapshot).unwrap();

            let (planned, blocked) = planned_and_blocked(&preview);
            assert_eq!(planned, started, "{case}, {scope}");
            assert_eq!(
                blocked,
                BTreeMap::from([("solo".to_owned(), why.to_owned())]),
                "{case}, {scope}"
            );
            let [entry] = preview.blocked.as_slice() else {
                panic!("{case}, {scope}: {:?}", preview.blocked)
            };
            assert_eq!(entry.kind, ployz_core::BlockedKind::Wait, "{case}, {scope}");
            assert_eq!(
                entry.error.details.get("reason"),
                Some(&serde_json::json!("volume_outside_region")),
                "{case}, {scope}"
            );
        }
    }
}

/// `free` can run in either region, so it is no reason the Volume can't be in one. The
/// line names the Services that are.
#[test]
fn a_refusal_of_a_shared_volume_leaves_out_a_service_naming_no_region() {
    let api = sharing("api", "fsn", &["data"]);
    let worker = sharing("worker", "syd", &["data"]);
    let free = sharing_anywhere("free", &["data"]);
    let mut snapshot = shared_data_snapshot();
    snapshot.machines.last_mut().unwrap().machine.labels.clear();
    let mut third = in_region(machine('3', "third"), "fsn");
    third.storage = Some(MachineStorageObservation::Ready);
    snapshot.machines.push(third);
    let intent = DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&api, &worker, &free],
        PlanOptions::default(),
    );

    let preview = runner_preview(&intent, &snapshot).unwrap();

    let (planned, blocked) = planned_and_blocked(&preview);
    assert_eq!(planned, names(&["free"]));
    assert_eq!(
        blocked,
        BTreeMap::from([
            (
                "api".to_owned(),
                "api and worker share the Volume data, so they have to run in the same region. data is in default and api is set to fsn. Set api to default".to_owned()
            ),
            (
                "worker".to_owned(),
                "worker and api share the Volume data, so they have to run in the same region. data is in default and worker is set to syd. Set worker to default".to_owned()
            ),
        ])
    );
    assert_eq!(
        kinds(&preview),
        [
            ployz_core::BlockedKind::Refusal,
            ployz_core::BlockedKind::Refusal
        ]
    );
}

/// Two Services kept in different regions hold `data` and `logs` apart, so no region can
/// run a Service that mounts both. A Server joining the region it asks for changes
/// nothing, so it is refused now and never told to wait.
#[test]
fn a_service_whose_volumes_are_held_apart_is_refused_though_its_region_has_no_server() {
    let api = sharing("api", "fsn", &["data"]);
    let cron = sharing("cron", "syd", &["logs"]);
    let worker = sharing("worker", "lhr", &["data", "logs"]);
    let mut snapshot = shared_data_snapshot();
    snapshot.volume_snapshot = VolumeSnapshot::try_from_observations(vec![
        provisioned_row('2'),
        provisioned_row_of('1', "logs"),
    ])
    .unwrap();
    let full = DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&api, &cron, &worker],
        PlanOptions::default(),
    );
    let mut by_name = full.clone();
    by_name.options.selected = vec![ServiceAttempt { name: worker.name }];
    let line = "data is in fsn and logs is in syd, and worker runs in one region. Run the \
                Services that share them in one region, or split worker";

    for (case, intent) in [("full", &full), ("by name", &by_name)] {
        let preview = runner_preview(intent, &snapshot).unwrap();

        let (_, blocked) = planned_and_blocked(&preview);
        assert_eq!(
            blocked,
            BTreeMap::from([("worker".to_owned(), line.to_owned())]),
            "{case}"
        );
        assert_eq!(
            kinds(&preview),
            [ployz_core::BlockedKind::Refusal],
            "{case}"
        );
    }
    let (planned, _) = planned_and_blocked(&runner_preview(&full, &snapshot).unwrap());
    assert_eq!(planned, names(&["api", "cron"]));
}

/// Nothing else mounts this Service's Volume, so an empty region is still a Wait: a
/// Server joining it says where the Volume is.
#[test]
fn a_service_alone_on_its_volume_still_waits_for_a_server_in_its_region() {
    let worker = sharing("worker", "lhr", &["data"]);
    let intent = DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&worker],
        PlanOptions::default(),
    );

    let preview = runner_preview(&intent, &shared_data_snapshot()).unwrap();

    assert_eq!(only_blocked(&preview).message, "no Server in lhr");
    assert_eq!(kinds(&preview), [ployz_core::BlockedKind::Wait]);
}

#[test]
fn services_sharing_a_volume_none_can_mount_each_say_their_own_reason() {
    let aaa = sharing("aaa", "lhr", &["data"]);
    let worker = sharing("worker", "syd", &["data"]);
    let intent = DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&aaa, &worker],
        PlanOptions::default(),
    );

    let preview = runner_preview(&intent, &shared_data_snapshot()).unwrap();

    let (planned, blocked) = planned_and_blocked(&preview);
    assert_eq!(planned, BTreeSet::new());
    assert_eq!(
        blocked,
        BTreeMap::from([
            (
                "aaa".to_owned(),
                "aaa and worker share the Volume data, so they have to run in the same region. data is in fsn and aaa is set to lhr. Set aaa to fsn".to_owned()
            ),
            (
                "worker".to_owned(),
                "worker and aaa share the Volume data, so they have to run in the same region. data is in fsn and worker is set to syd. Set worker to fsn".to_owned()
            ),
        ])
    );
    assert_eq!(
        kinds(&preview),
        [
            ployz_core::BlockedKind::Refusal,
            ployz_core::BlockedKind::Refusal
        ]
    );
}

#[test]
fn each_service_left_out_of_a_chain_gets_its_own_reason() {
    let api = sharing("api", "fsn", &["data"]);
    let aaa = sharing("aaa", "lhr", &["data"]);
    let worker = sharing("worker", "syd", &["data", "logs"]);
    let cron = sharing("cron", "syd", &["logs"]);
    let intent = DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&api, &aaa, &worker, &cron],
        PlanOptions::default(),
    );

    let preview = runner_preview(&intent, &shared_data_snapshot()).unwrap();

    let (planned, blocked) = planned_and_blocked(&preview);
    assert_eq!(planned, names(&["api", "cron"]));
    assert_eq!(
        blocked,
        BTreeMap::from([
            (
                "aaa".to_owned(),
                "aaa, api and worker share the Volume data, so they have to run in the same region. data is in fsn and aaa is set to lhr. Set aaa to fsn".to_owned()
            ),
            (
                "worker".to_owned(),
                "worker, aaa and api share the Volume data, so they have to run in the same region. data is in fsn and worker is set to syd. Set worker to fsn".to_owned()
            ),
        ])
    );
}

#[test]
fn a_region_no_server_is_in_stops_a_service_with_a_volume_and_not_the_deploy() {
    let (web, db) = web_and_db();
    let (web, db) = (web, kept_in(db, "lhr"));
    let mut snapshot = copies_snapshot(&[('2', CopyRole::Writer)], vec![provisioned_row('2')]);
    snapshot.containers = vec![container('a', '2', &db, &service_id('a'))];
    let intent = DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&web, &db],
        PlanOptions::default(),
    );

    let preview = runner_preview(&intent, &snapshot).unwrap();

    let [blocked] = preview.blocked.as_slice() else {
        panic!("{:?}", preview.blocked)
    };
    assert_eq!(blocked.service, db.name);
    assert_eq!(blocked.kind, ployz_core::BlockedKind::Wait);
    assert_eq!(
        blocked.error.details.get("reason"),
        Some(&serde_json::json!("region_unmatched"))
    );
    assert_eq!(preview.placed_on.keys().collect::<Vec<_>>(), [&web.name]);
}

/// Whether each Service `preview` blocked waits or is refused, in the order it lists them.
fn kinds(preview: &DeployPreview) -> Vec<ployz_core::BlockedKind> {
    preview.blocked.iter().map(|blocked| blocked.kind).collect()
}

/// The one Service `preview` blocked, and why. Fails when it planned work instead.
fn only_blocked(preview: &DeployPreview) -> RpcError {
    assert!(preview.operations.is_empty(), "{:?}", operations(preview));
    let [blocked] = preview.blocked.as_slice() else {
        panic!("{:?}", preview.blocked)
    };
    blocked.error.clone()
}

#[test]
fn a_silent_machine_leaves_the_writer_unknown_instead_of_naming_a_copy() {
    let intent = automatic_provisioned_intent();
    for (case, silent) in [
        ("not asked", None),
        (
            "storage read failed",
            Some(RpcError::unavailable("connection lost").with_details(Default::default())),
        ),
    ] {
        let mut snapshot = copies_snapshot(&[('2', CopyRole::Slot)], vec![]);
        snapshot.machines.push(machine('3', "third"));
        match silent {
            None => snapshot.storage_capacity.remove(&machine_id('3')),
            Some(error) => snapshot
                .storage_capacity
                .insert(machine_id('3'), Err(error)),
        };

        let rpc = only_blocked(&runner_preview(&intent, &snapshot).unwrap());

        assert_eq!(
            rpc.message,
            "third did not answer, so Volume data's copies are unknown. Bring third back, or forget it with ployz server forget third if it's gone for good. Until then, deploy the other services by name",
            "{case}"
        );
        assert_eq!(rpc.code, RpcErrorCode::Unavailable, "{case}");
    }
}

#[test]
fn a_cloud_volume_without_a_writer_is_named_as_authored() {
    let volume = "3f2a6c1e-8d4b-4e7a-9c15-2b6d8e0f4a71";
    let intent = ployz_core::config::lower_deployment(
        serde_json::from_value(serde_json::json!({
            "namespace": "app",
            "snapshots": [{
                "serviceId": "web",
                "config": {"version": 2, "privateDns": "web", "healthcheck": {"type": "none"},
                    "restartPolicy": "on-failure",
                    "source": {"type": "image", "version": 1, "image": "nginx:latest", "credentials": {"type": "none"}},
                    "mounts": [{"volumeResourceId": volume, "volumeName": "echo", "mountPath": "/data"}]}
            }],
            "volumes": [{"volumeResourceId": volume, "storage": {"kind": "provisioned", "maximumBytes": 1_073_741_824}}]
        }))
        .unwrap(),
    )
    .unwrap();
    let physical = app_volume(&format!("vol-{volume}"));

    let preview = runner_preview(
        &intent,
        &copies_snapshot_of(&physical, &[('1', CopyRole::Switching)], vec![]),
    )
    .unwrap();

    assert_eq!(
        only_blocked(&preview).message,
        "Volume echo is mid-Move; it is held as first (switching); ployz volume release echo stops it"
    );
}

/// The Deploy Intent of one Service mounting Managed Volume `echo`, which a Deploy
/// applied before when `deployed`.
fn lowered_echo(deployed: bool) -> (DeployIntent, DockerVolumeName) {
    lowered_echo_in(
        serde_json::json!({"kind": "provisioned", "maximumBytes": 1_073_741_824}),
        deployed,
    )
}

/// The Deploy Intent of one Service mounting Volume `echo` kept in `storage`, which a
/// Deploy applied before when `deployed`.
fn lowered_echo_in(storage: serde_json::Value, deployed: bool) -> (DeployIntent, DockerVolumeName) {
    let volume = "3f2a6c1e-8d4b-4e7a-9c15-2b6d8e0f4a71";
    let intent = ployz_core::config::lower_deployment(
        serde_json::from_value(serde_json::json!({
            "namespace": "app",
            "snapshots": [{
                "serviceId": "web",
                "config": {"version": 2, "privateDns": "web", "healthcheck": {"type": "none"},
                    "restartPolicy": "on-failure",
                    "source": {"type": "image", "version": 1, "image": "nginx:latest", "credentials": {"type": "none"}},
                    "mounts": [{"volumeResourceId": volume, "volumeName": "echo", "mountPath": "/data"}]}
            }],
            "volumes": [{"volumeResourceId": volume, "storage": storage, "deployed": deployed}]
        }))
        .unwrap(),
    )
    .unwrap();
    (intent, app_volume(&format!("vol-{volume}")))
}

/// Server `live` up and holding nothing, and Server `holder` in `membership`, holding
/// Docker Volume `physical` when it answers.
fn docker_holder_snapshot(
    physical: &DockerVolumeName,
    membership: MembershipObservation,
) -> DeploySnapshot {
    let mut holder = machine('3', "holder");
    holder.membership = membership.clone();
    let mut snapshot = DeploySnapshot {
        machines: vec![machine('1', "live"), holder],
        ..Default::default()
    };
    if membership == MembershipObservation::Down {
        snapshot.machines.get_mut(1).unwrap().membership_evidence =
            Some(ployz_core::MembershipEvidence::Down);
        snapshot.container_omissions.push(machine_id('3'));
        snapshot.volume_snapshot = VolumeSnapshot::try_from_parts(
            Vec::new(),
            Vec::new(),
            Vec::new(),
            vec![machine_id('3')],
        )
        .unwrap();
    } else {
        let mut row = observed_volume(machine_id('3'), "unused");
        row.id.name = physical.clone();
        snapshot.volume_snapshot = VolumeSnapshot::try_from_observations(vec![row]).unwrap();
    }
    snapshot
}

/// A Docker Volume an earlier Deploy applied may sit on a Down Server that no listing
/// reached. Creating it on another Server would start the Service on an empty copy,
/// and a later Deploy would remove the one holding the data (#3526).
#[test]
fn a_deployed_docker_volume_whose_server_is_down_is_not_attempted() {
    let (intent, physical) = lowered_echo_in(serde_json::json!({"kind": "docker"}), true);

    let preview = runner_preview(
        &intent,
        &docker_holder_snapshot(&physical, MembershipObservation::Down),
    )
    .unwrap();

    assert!(
        preview.volumes_to_create.is_empty(),
        "{:?}",
        preview.volumes_to_create
    );
    assert_eq!(
        only_blocked(&preview).message,
        "holder did not answer, so whether it holds Docker volume echo is unknown. \
         Bring holder back, or forget it with ployz server forget holder if it's gone for good. Until then, deploy the other services by name"
    );
}

/// Once the Server is back, the Deploy runs the Service beside its original copy and
/// creates no other.
#[test]
fn a_deployed_docker_volume_whose_server_returned_stays_on_it() {
    let (intent, physical) = lowered_echo_in(serde_json::json!({"kind": "docker"}), true);

    let preview = runner_preview(
        &intent,
        &docker_holder_snapshot(&physical, MembershipObservation::Up),
    )
    .unwrap();

    assert!(preview.blocked.is_empty(), "{:?}", preview.blocked);
    assert!(
        preview.volumes_to_create.is_empty(),
        "{:?}",
        preview.volumes_to_create
    );
    let targets = operations(&preview)
        .into_iter()
        .filter_map(|operation| {
            let DeployOperation::RunContainer { machine_id, .. } = operation else {
                return None;
            };
            Some(machine_id)
        })
        .collect::<Vec<_>>();
    assert_eq!(targets, [machine_id('3')]);
}

/// A Docker Volume no Deploy applied yet has no copy anywhere, so a Down Server
/// holds none, and the Deploy creates it on a Server that answers.
#[test]
fn a_new_docker_volume_is_created_while_another_server_is_down() {
    let (intent, physical) = lowered_echo_in(serde_json::json!({"kind": "docker"}), false);

    let preview = runner_preview(
        &intent,
        &docker_holder_snapshot(&physical, MembershipObservation::Down),
    )
    .unwrap();

    assert!(preview.blocked.is_empty(), "{:?}", preview.blocked);
    assert_eq!(
        preview.volumes_to_create.len(),
        1,
        "{:?}",
        operations(&preview)
    );
}

/// A Service mounting a deployed Docker Volume and a deployed Managed one, both on a
/// Down Server, is Not attempted while another Service still deploys.
#[test]
fn a_service_with_both_volume_kinds_on_a_down_server_blocks_only_itself() {
    let image = serde_json::json!({"type": "image", "version": 1, "image": "nginx:latest", "credentials": {"type": "none"}});
    let intent = ployz_core::config::lower_deployment(
        serde_json::from_value(serde_json::json!({
            "namespace": "app",
            "snapshots": [
                {"serviceId": "db", "config": {"version": 2, "privateDns": "db", "healthcheck": {"type": "none"},
                    "restartPolicy": "on-failure", "source": image,
                    "mounts": [
                        {"volumeResourceId": "a-cache", "volumeName": "cache", "mountPath": "/cache"},
                        {"volumeResourceId": "b-data", "volumeName": "data", "mountPath": "/data"}
                    ]}},
                {"serviceId": "web", "config": {"version": 2, "privateDns": "web", "healthcheck": {"type": "none"},
                    "restartPolicy": "on-failure", "source": image}}
            ],
            "volumes": [
                {"volumeResourceId": "a-cache", "storage": {"kind": "docker"}, "deployed": true},
                {"volumeResourceId": "b-data", "storage": {"kind": "provisioned", "maximumBytes": 1_073_741_824}, "deployed": true}
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    let mut snapshot =
        docker_holder_snapshot(&app_volume("vol-a-cache"), MembershipObservation::Down);
    let mut live = machine('1', "live");
    live.storage = Some(MachineStorageObservation::Ready);
    *snapshot.machines.get_mut(0).unwrap() = live;
    snapshot.storage_capacity = storage_snapshot()
        .storage_capacity
        .into_iter()
        .filter(|(machine, _)| *machine == machine_id('1'))
        .collect();

    let preview = runner_preview(&intent, &snapshot).unwrap();

    let [blocked] = preview.blocked.as_slice() else {
        panic!("{:?}", preview.blocked)
    };
    assert_eq!(blocked.service.as_str(), "db", "{blocked:?}");
    assert!(
        operations(&preview).iter().any(|operation| matches!(
            operation,
            DeployOperation::RunContainer { spec, .. } if spec.name.as_str() == "web"
        )),
        "{:?}",
        operations(&preview)
    );
}

/// A Server this Deploy could not read, beside an answering Server `live`: no
/// listing shows the Volume anywhere.
fn unread_holder_snapshot(
    unread: impl FnOnce(&mut MachineObservation, &mut VolumeSnapshot),
) -> DeploySnapshot {
    let mut holder = machine('3', "holder");
    holder.machine.runtime.daemon_version = "0.3.8".into();
    let mut volumes = VolumeSnapshot::default();
    unread(&mut holder, &mut volumes);
    DeploySnapshot {
        machines: vec![machine('1', "live"), holder],
        volume_snapshot: volumes,
        ..Default::default()
    }
}

fn unrecognized(holder: &mut MachineObservation, volumes: &mut VolumeSnapshot) {
    holder.membership = MembershipObservation::Unrecognized("drifting".into());
    holder.membership_evidence = Some(ployz_core::MembershipEvidence::Unrecognized {
        raw: "drifting".into(),
    });
    *volumes = omitted();
}

/// The Volume listing a Server that invites no RPC leaves out.
fn omitted() -> VolumeSnapshot {
    VolumeSnapshot::try_from_parts(Vec::new(), Vec::new(), Vec::new(), vec![machine_id('3')])
        .unwrap()
}

fn unknown(holder: &mut MachineObservation, volumes: &mut VolumeSnapshot) {
    holder.membership = MembershipObservation::Unknown;
    *volumes = omitted();
}

fn listing_failed(_: &mut MachineObservation, volumes: &mut VolumeSnapshot) {
    *volumes = VolumeSnapshot::try_from_parts(
        Vec::new(),
        Vec::new(),
        vec![MachineFailure {
            machine_id: machine_id('3'),
            error: RpcError::unavailable("Docker did not answer").with_details(Default::default()),
        }],
        Vec::new(),
    )
    .unwrap();
}

fn assert_holder_unknown(preview: &DeployPreview) {
    assert!(
        preview.volumes_to_create.is_empty(),
        "{:?}",
        preview.volumes_to_create
    );
    assert_eq!(
        only_blocked(preview).message,
        "holder did not answer, so whether it holds Docker volume echo is unknown. \
         Bring holder back, or forget it with ployz server forget holder if it's gone for good. Until then, deploy the other services by name"
    );
}

/// No RPC reaches a Server whose membership this Entry cannot decode, so its Volumes
/// are never listed (#3540).
#[test]
fn a_deployed_docker_volume_whose_server_is_unrecognized_is_not_attempted() {
    let (intent, _) = lowered_echo_in(serde_json::json!({"kind": "docker"}), true);

    let preview = runner_preview(&intent, &unread_holder_snapshot(unrecognized)).unwrap();

    assert_holder_unknown(&preview);
}

/// An Up Server whose Docker Volume listing failed may hold the copy it did not list
/// (#3540).
#[test]
fn a_deployed_docker_volume_whose_server_listing_failed_is_not_attempted() {
    let (intent, _) = lowered_echo_in(serde_json::json!({"kind": "docker"}), true);

    let preview = runner_preview(&intent, &unread_holder_snapshot(listing_failed)).unwrap();

    assert_holder_unknown(&preview);
}

fn missing_profile(holder: &mut MachineObservation, volumes: &mut VolumeSnapshot) {
    unknown(holder, volumes);
    holder.machine.runtime = Default::default();
    holder.machine.accepts_services = false;
}

#[test]
fn a_deployed_docker_volume_waits_for_an_unread_server_without_a_profile() {
    let (intent, _) = lowered_echo_in(serde_json::json!({"kind": "docker"}), true);

    for membership in [
        MembershipObservation::Unknown,
        MembershipObservation::Conflict,
    ] {
        let snapshot = unread_holder_snapshot(|holder, volumes| {
            missing_profile(holder, volumes);
            holder.membership = membership;
        });
        assert_holder_unknown(&runner_preview(&intent, &snapshot).unwrap());
    }
}

#[test]
fn a_deployed_docker_volume_waits_when_the_entry_does_not_list_its_holder() {
    let (intent, _) = lowered_echo_in(serde_json::json!({"kind": "docker"}), true);
    let snapshot = DeploySnapshot {
        machines: vec![machine('1', "live")],
        ..Default::default()
    };

    let preview = runner_preview(&intent, &snapshot).unwrap();

    assert!(
        preview.volumes_to_create.is_empty(),
        "{:?}",
        preview.volumes_to_create
    );
    assert_eq!(only_blocked(&preview).code, RpcErrorCode::Unavailable);
}

#[test]
fn a_deployed_docker_volume_waits_for_an_unasked_server() {
    let (intent, _) = lowered_echo_in(serde_json::json!({"kind": "docker"}), true);
    let mut snapshot = unread_holder_snapshot(|holder, _| {
        holder.machine.runtime = Default::default();
        holder.machine.accepts_services = false;
    });
    snapshot.unasked.insert(machine_id('3'));

    assert_holder_unknown(&runner_preview(&intent, &snapshot).unwrap());
}

#[test]
fn a_new_docker_volume_is_created_beside_an_unread_server() {
    let (new, _) = lowered_echo_in(serde_json::json!({"kind": "docker"}), false);

    for unread in [unrecognized, unknown, listing_failed, missing_profile] {
        let preview = runner_preview(&new, &unread_holder_snapshot(unread)).unwrap();

        assert!(preview.blocked.is_empty(), "{:?}", preview.blocked);
        assert_eq!(
            preview.volumes_to_create.len(),
            1,
            "{:?}",
            operations(&preview)
        );
    }
}

#[test]
fn a_deployed_volume_no_member_holds_refuses_instead_of_starting_empty() {
    let (intent, physical) = lowered_echo(true);

    let preview = runner_preview(&intent, &copies_snapshot_of(&physical, &[], vec![])).unwrap();

    let rpc = only_blocked(&preview);
    for command in [
        "ployz volume restore echo --from <server>",
        "ployz volume restore --backup <digest> --into <new name>",
    ] {
        assert!(rpc.message.contains(command), "{}", rpc.message);
    }
    assert_eq!(rpc.details.get("reason").unwrap(), "no_writer");
}

#[test]
fn a_deployed_volume_beside_a_missing_pool_waits_for_the_pool() {
    let (intent, physical) = lowered_echo(true);
    let mut snapshot = copies_snapshot_of(&physical, &[], vec![]);
    pool_missing(&mut snapshot, '2');

    let rpc = only_blocked(&runner_preview(&intent, &snapshot).unwrap());

    assert!(
        rpc.message
            .starts_with("The storage pool on second is missing"),
        "{}",
        rpc.message
    );
    assert!(!rpc.message.contains("volume rm"), "{}", rpc.message);
}

#[test]
fn a_new_volume_is_not_created_while_a_pool_is_missing() {
    let (intent, physical) = lowered_echo(false);
    let mut snapshot = copies_snapshot_of(&physical, &[], vec![]);
    pool_missing(&mut snapshot, '2');

    let rpc = only_blocked(&runner_preview(&intent, &snapshot).unwrap());

    assert!(
        rpc.message
            .starts_with("The storage pool on second is missing"),
        "{}",
        rpc.message
    );
}

fn pool_missing(snapshot: &mut DeploySnapshot, hex: char) {
    snapshot.storage_capacity.insert(
        machine_id(hex),
        Err(ployz_core::StorageCapacityError::PoolMissing.into_rpc_error()),
    );
    for machine in &mut snapshot.machines {
        if machine.machine.id == machine_id(hex) {
            machine.storage = None;
        }
    }
}

fn refusal(intent: &DeployIntent, snapshot: &DeploySnapshot) -> String {
    match runner_preview(intent, snapshot) {
        Ok(preview) => only_blocked(&preview).message,
        Err(error) => error.to_string(),
    }
}

#[test]
fn a_volume_whose_only_server_has_lost_its_pool_says_so() {
    let (intent, physical) = lowered_echo(false);
    let mut snapshot = copies_snapshot_of(&physical, &[], vec![]);
    snapshot
        .machines
        .retain(|machine| machine.machine.id == machine_id('2'));
    pool_missing(&mut snapshot, '2');

    let message = refusal(&intent, &snapshot);

    assert!(
        message.starts_with("The storage pool on second is missing"),
        "{message}"
    );
}

#[test]
fn a_new_global_volume_is_not_created_while_a_pool_is_missing() {
    let mut service = requested(ServiceMode::Global);
    add_named_volume(&mut service, "data");
    make_provisioned(&mut service, "data", 1_073_741_824);
    let intent = DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&service],
        PlanOptions::default(),
    );
    let mut snapshot = copies_snapshot(&[], vec![]);
    pool_missing(&mut snapshot, '2');

    let message = refusal(&intent, &snapshot);

    assert!(
        message.contains("The storage pool on second is missing"),
        "{message}"
    );
}

#[test]
fn a_global_redeploy_keeps_the_replica_on_a_server_whose_pool_is_missing() {
    let mut old = requested(ServiceMode::Global);
    add_named_volume(&mut old, "data");
    make_provisioned(&mut old, "data", 1_073_741_824);
    let mut new = old.clone();
    new.container.image = "ghcr.io/getployz/api:2".into();
    let mut snapshot = copies_snapshot(&[('1', CopyRole::Writer)], vec![provisioned_row('1')]);
    snapshot.containers = vec![
        container('b', '1', &old, &service_id('a')),
        container('c', '2', &old, &service_id('a')),
    ];
    pool_missing(&mut snapshot, '2');

    let (preview, blocked) = blocked_beside_web(&[&new], &snapshot);

    assert!(
        blocked
            .iter()
            .any(|(_, message)| message.starts_with("The storage pool on second is missing")),
        "{blocked:?}"
    );
    assert!(
        !operations(&preview).iter().any(|operation| matches!(
            operation,
            DeployOperation::RemoveContainer { container_id: removed, .. }
                if *removed == container_id('c')
        )),
        "{:?}",
        operations(&preview)
    );
}

#[test]
fn a_global_redeploy_with_only_a_docker_volume_is_not_held_by_a_missing_pool() {
    let mut old = requested(ServiceMode::Global);
    add_named_volume(&mut old, "data");
    let mut new = old.clone();
    new.container.image = "ghcr.io/getployz/api:2".into();
    let mut snapshot = copies_snapshot(&[('1', CopyRole::Writer)], vec![provisioned_row('1')]);
    snapshot.containers = vec![
        container('b', '1', &old, &service_id('a')),
        container('c', '2', &old, &service_id('a')),
    ];
    pool_missing(&mut snapshot, '2');

    let (_, blocked) = blocked_beside_web(&[&new], &snapshot);

    assert!(
        !blocked.iter().any(|(service, _)| service.as_str() == "api"),
        "{blocked:?}"
    );
}

#[test]
fn a_deployed_volume_with_a_silent_machine_leaves_its_copies_unknown() {
    let (intent, physical) = lowered_echo(true);
    let mut snapshot = copies_snapshot_of(&physical, &[], vec![]);
    snapshot.storage_capacity.remove(&machine_id('2'));

    let rpc = only_blocked(&runner_preview(&intent, &snapshot).unwrap());

    assert_eq!(rpc.code, RpcErrorCode::Unavailable, "{}", rpc.message);
    assert!(
        rpc.message.contains("copies are unknown"),
        "{}",
        rpc.message
    );
}

#[test]
fn a_volume_no_deploy_applied_yet_is_created() {
    let (intent, physical) = lowered_echo(false);

    let preview = runner_preview(&intent, &copies_snapshot_of(&physical, &[], vec![])).unwrap();

    assert_eq!(
        preview.volumes_to_create.len(),
        1,
        "{:?}",
        operations(&preview)
    );
}

#[test]
fn a_deployed_volume_no_member_holds_leaves_a_deploy_of_another_service_alone() {
    let mut db = requested(ServiceMode::Replicated {
        replicas: NonZeroU32::new(1).unwrap(),
    });
    db.name = ServiceName::parse("db").unwrap();
    add_named_volume(&mut db, "data");
    make_provisioned(&mut db, "data", 1_073_741_824);
    let web = requested(ServiceMode::Replicated {
        replicas: NonZeroU32::new(1).unwrap(),
    });
    let intent = DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&web, &db],
        PlanOptions {
            selected: vec![ServiceAttempt {
                name: web.name.clone(),
            }],
            ..PlanOptions::default()
        },
    )
    .with_deployed_volumes([app_volume("data")].into());

    let preview = runner_preview(&intent, &copies_snapshot(&[], vec![])).unwrap();

    assert!(
        operations(&preview)
            .iter()
            .all(|operation| operation.service_name() != Some(&db.name))
    );
}

/// Deploys `selected` (all of `web` and `db` when empty) onto one Machine whose `data`
/// Volume lost its labels.
fn deploy_over_mismatched_volume(selected: &[&ServiceName]) -> Result<DeployPreview, PlanError> {
    let (web, db) = web_and_db();
    let mut existing = observed_volume(machine_id('1'), "data");
    existing.options = BTreeMap::from([("size".into(), "1073741824b".into())]);
    existing.labels.remove(labels::NAMESPACE);
    existing.storage = DockerVolumeStorageObservation::Provisioned {
        mountpoint: MachinePath::parse("/var/lib/ployz-volumes/app_data").unwrap(),
        bound_bytes: NonZeroU64::new(1_073_741_824).unwrap(),
        used_bytes: 0,
        role: None,
        slot_role: None,
    };
    let mut target = machine('1', "first");
    target.storage = Some(MachineStorageObservation::Ready);
    let intent = DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&web, &db],
        PlanOptions {
            selected: selected
                .iter()
                .map(|name| ServiceAttempt {
                    name: (*name).clone(),
                })
                .collect(),
            ..PlanOptions::default()
        },
    );
    preview_deploy(
        &intent,
        &DeploySnapshot {
            machines: vec![target],
            volume_snapshot: VolumeSnapshot::try_from_observations(vec![existing])
                .expect("valid Volume Snapshot fixture"),
            ..storage_snapshot()
        },
    )
}

#[test]
fn a_mismatched_volume_leaves_a_deploy_of_another_service_alone() {
    let (web, db) = web_and_db();

    let preview = deploy_over_mismatched_volume(&[&web.name]).unwrap();
    let planned: Vec<_> = operations(&preview)
        .iter()
        .filter_map(|operation| operation.service_name().cloned())
        .collect();
    assert_eq!(planned, std::slice::from_ref(&web.name));
    assert!(preview.volumes_to_create.is_empty());

    for selected in [vec![&db.name], vec![]] {
        let error = deploy_over_mismatched_volume(&selected).unwrap_err();
        let PlanError::Service { service, source } = &error else {
            panic!("{error}")
        };
        assert_eq!(service, "db");
        assert!(
            matches!(
                **source,
                PlanError::ExistingProvisionedVolumeMismatch { .. }
            ),
            "{source}"
        );
    }
}

/// `web`, which mounts nothing, and `db`, which mounts Managed Volume `data`.
fn web_and_db() -> (RequestedServiceSpec, RequestedServiceSpec) {
    let mut db = spec("db");
    add_named_volume(&mut db, "data");
    make_provisioned(&mut db, "data", 1_073_741_824);
    (spec("web"), db)
}

#[test]
fn a_full_deploy_blocks_only_the_service_whose_volume_has_no_writer() {
    let (web, db) = web_and_db();
    let intent = DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&web, &db],
        PlanOptions::default(),
    );

    let preview =
        runner_preview(&intent, &copies_snapshot(&[('2', CopyRole::Slot)], vec![])).unwrap();

    let planned: Vec<_> = operations(&preview)
        .iter()
        .filter_map(|operation| operation.service_name().cloned())
        .collect();
    assert_eq!(
        planned,
        std::slice::from_ref(&web.name),
        "{:?}",
        operations(&preview)
    );
    assert!(preview.volumes_to_create.is_empty());
    let [blocked] = preview.blocked.as_slice() else {
        panic!("{:?}", preview.blocked)
    };
    assert_eq!(blocked.service, db.name);
    assert_eq!(blocked.error.code, RpcErrorCode::Conflict);
    assert_eq!(blocked.error.details.get("reason").unwrap(), "no_writer");
    assert!(
        blocked
            .error
            .message
            .starts_with("Volume data has no writer; second holds its only copy"),
        "{}",
        blocked.error.message
    );
    assert_eq!(preview.depths.keys().collect::<Vec<_>>(), [&web.name]);
    assert_eq!(preview.placed_on.keys().collect::<Vec<_>>(), [&web.name]);
}

#[test]
fn a_failover_that_never_started_waits_while_the_server_it_went_past_runs_its_service() {
    let (web, db) = web_and_db();
    let intent = DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&web, &db],
        PlanOptions::default(),
    );
    let staged =
        ployz_core::VolumeOrigin::legacy(&ployz_core::DockerVolumeName::parse("app_data").unwrap());
    let another = ployz_core::VolumeOrigin::legacy(
        &ployz_core::DockerVolumeName::parse("app_other").unwrap(),
    );
    let hold = |dropped, running, origin| FailoverHold {
        writer: "first".to_owned(),
        on: "second".to_owned(),
        on_id: machine_id('2'),
        running,
        dropped,
        origins: vec![origin],
    };
    let never_started = "db still runs on first, and its failover to second never started, so this deploy leaves db on first. Keep it there with ployz volume retire data --on second, which drops the failover and discards it; nothing is lost.";
    let dropped_running = "db still runs on first, and its dropped failover to second is still staged, so this deploy leaves db on first. Discard it with ployz volume retire data --on second; nothing is lost.";
    let dropped_stopped = "db's dropped failover to second is still staged, so this deploy doesn't start db there. Discard it with ployz volume retire data --on second, then deploy to start db on first again.";
    for (case, held, refusal) in [
        (
            "never started",
            Some(hold(false, true, staged)),
            Some(never_started),
        ),
        (
            "dropped, still staged",
            Some(hold(true, true, staged)),
            Some(dropped_running),
        ),
        (
            "dropped, writer stopped",
            Some(hold(true, false, staged)),
            Some(dropped_stopped),
        ),
        (
            "dropped, mounts another volume",
            Some(hold(true, true, another)),
            None,
        ),
        ("no failover", None, None),
    ] {
        let mut snapshot = copies_snapshot(&[('2', CopyRole::Writer)], vec![provisioned_row('2')]);
        snapshot.failover_holds = held
            .map(|hold| BTreeMap::from([(db.name.clone(), hold)]))
            .unwrap_or_default();
        let preview = runner_preview(&intent, &snapshot).unwrap();
        let planned: Vec<_> = operations(&preview)
            .iter()
            .filter_map(|operation| operation.service_name().cloned())
            .collect();
        match refusal {
            Some(refusal) => {
                assert_eq!(planned, std::slice::from_ref(&web.name), "{case}");
                let [blocked] = preview.blocked.as_slice() else {
                    panic!("{case}: {:?}", preview.blocked)
                };
                assert_eq!(blocked.service, db.name, "{case}");
                assert_eq!(blocked.kind, BlockedKind::Wait, "{case}");
                assert_eq!(
                    blocked.error.details.get("reason").unwrap(),
                    "failover_never_started",
                    "{case}"
                );
                assert_eq!(blocked.error.message, refusal, "{case}");
            }
            None => {
                assert!(preview.blocked.is_empty(), "{case}: {:?}", preview.blocked);
                assert!(planned.contains(&db.name), "{case}: {planned:?}");
            }
        }
    }
}

/// db runs on `second`, which holds its Volume and no longer accepts services, as after
/// `ployz server drain second`.
fn drained_volume_snapshot(db: &RequestedServiceSpec) -> DeploySnapshot {
    let mut snapshot = copies_snapshot(&[('2', CopyRole::Writer)], vec![provisioned_row('2')]);
    snapshot
        .machines
        .get_mut(1)
        .unwrap()
        .machine
        .accepts_services = false;
    snapshot.containers = vec![container('a', '2', db, &service_id('a'))];
    snapshot
}

#[test]
fn a_volume_on_a_server_that_accepts_no_services_blocks_only_its_service() {
    let (web, db) = web_and_db();
    let intent = DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&web, &db],
        PlanOptions::default(),
    );

    let preview = runner_preview(&intent, &drained_volume_snapshot(&db)).unwrap();

    let planned: Vec<_> = operations(&preview)
        .iter()
        .filter_map(|operation| operation.service_name().cloned())
        .collect();
    assert_eq!(
        planned,
        std::slice::from_ref(&web.name),
        "{:?}",
        operations(&preview)
    );
    let [blocked] = preview.blocked.as_slice() else {
        panic!("{:?}", preview.blocked)
    };
    assert_eq!(blocked.service, db.name);
    assert_eq!(blocked.error.code, RpcErrorCode::Conflict);
    assert_eq!(
        blocked.error.details.get("reason").unwrap(),
        "volume_server_takes_no_services"
    );
    assert_eq!(
        blocked.error.message,
        "Volume data is on second, which doesn't run services. Turn them back on with ployz \
         server set second --accepts-services=true"
    );
}

#[test]
fn a_direct_preview_names_the_volume_its_server_and_the_way_back() {
    let (_, db) = web_and_db();
    let intent = DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&db],
        PlanOptions::default(),
    );

    let error = preview_deploy(&intent, &drained_volume_snapshot(&db)).unwrap_err();

    assert_eq!(
        error.to_string(),
        "Volume data is on second, which doesn't run services. Turn them back on with ployz \
         server set second --accepts-services=true"
    );
}

#[test]
fn a_service_that_depends_on_a_blocked_one_is_blocked_too() {
    let (web, db) = web_and_db();
    let intent = DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&web, &db],
        PlanOptions::default(),
    )
    .with_dependencies(BTreeMap::from([(
        web.name,
        vec![ServiceDependency {
            service: db.name.clone(),
            condition: DependencyCondition::ServiceHealthy,
        }],
    )]));

    let preview =
        runner_preview(&intent, &copies_snapshot(&[('2', CopyRole::Slot)], vec![])).unwrap();

    assert!(
        operations(&preview).is_empty(),
        "{:?}",
        operations(&preview)
    );
    let blocked: Vec<_> = preview
        .blocked
        .iter()
        .map(|blocked| (blocked.service.as_str(), blocked.error.message.as_str()))
        .collect();
    assert_eq!(blocked.first().map(|entry| entry.0), Some("db"));
    assert_eq!(
        blocked.get(1).copied(),
        Some(("web", "depends on db, which was not attempted"))
    );
    assert!(
        preview.dependencies.is_empty(),
        "{:?}",
        preview.dependencies
    );
    assert!(preview.depths.is_empty(), "{:?}", preview.depths);
}

#[test]
fn a_service_handing_a_hostname_to_a_blocked_one_is_blocked_too() {
    let publishing = |name: &str| {
        let mut spec = spec(name);
        spec.ports = vec![PortPublication::Ingress {
            hostname: IngressHost::parse("api.example.com").unwrap(),
            load_balancer_port: NonZeroU16::new(80).unwrap(),
            container_port: NonZeroU16::new(80).unwrap(),
            http_protocol: HttpProtocol::Http,
            login: None,
        }];
        spec
    };
    let web = spec("web");
    let mut api = publishing("api");
    add_named_volume(&mut api, "data");
    make_provisioned(&mut api, "data", 1_073_741_824);
    let intent = DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&web, &api],
        PlanOptions::default(),
    );
    let mut snapshot = copies_snapshot(&[('2', CopyRole::Slot)], vec![]);
    snapshot
        .containers
        .push(container('c', '1', &publishing("web"), &service_id('a')));

    let preview = runner_preview(&intent, &snapshot).unwrap();

    assert!(
        operations(&preview).is_empty(),
        "web keeps publishing the hostname: {:?}",
        operations(&preview)
    );
    let blocked: Vec<_> = preview
        .blocked
        .iter()
        .map(|blocked| (blocked.service.as_str(), blocked.error.message.as_str()))
        .collect();
    assert_eq!(blocked.first().map(|entry| entry.0), Some("api"));
    assert_eq!(
        blocked.get(1).copied(),
        Some((
            "web",
            "hands hostname api.example.com to api, which was not attempted"
        ))
    );
}

#[test]
fn a_blocked_dependent_prepares_none_of_its_volumes() {
    let (mut web, db) = web_and_db();
    add_named_volume(&mut web, "shared");
    make_provisioned(&mut web, "shared", 1_073_741_824);
    let mut api = spec("api");
    add_named_volume(&mut api, "shared");
    make_provisioned(&mut api, "shared", 1_073_741_824);
    add_named_volume(&mut api, "own");
    make_provisioned(&mut api, "own", 1_073_741_824);
    let intent = DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&web, &db, &api],
        PlanOptions::default(),
    )
    .with_dependencies(BTreeMap::from([(
        api.name.clone(),
        vec![ServiceDependency {
            service: db.name.clone(),
            condition: DependencyCondition::ServiceHealthy,
        }],
    )]));

    let preview =
        runner_preview(&intent, &copies_snapshot(&[('2', CopyRole::Slot)], vec![])).unwrap();

    assert!(
        preview
            .blocked
            .iter()
            .any(|blocked| blocked.service == api.name),
        "{:?}",
        preview.blocked
    );
    let own = app_volume("own");
    assert!(
        preview
            .volumes_to_create
            .iter()
            .all(|volume| volume.name != own),
        "{:?}",
        preview.volumes_to_create
    );
    assert!(
        !format!("{:?}", operations(&preview)).contains(own.as_str()),
        "{:?}",
        operations(&preview)
    );
}

#[test]
fn a_silent_volume_server_leaves_a_deploy_of_another_service_alone() {
    let mut db = requested(ServiceMode::Replicated {
        replicas: NonZeroU32::new(1).unwrap(),
    });
    db.name = ServiceName::parse("db").unwrap();
    add_named_volume(&mut db, "data");
    make_provisioned(&mut db, "data", 1_073_741_824);
    let web = requested(ServiceMode::Replicated {
        replicas: NonZeroU32::new(1).unwrap(),
    });
    let intent = DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&web, &db],
        PlanOptions {
            selected: vec![ServiceAttempt {
                name: web.name.clone(),
            }],
            ..PlanOptions::default()
        },
    )
    .with_deployed_volumes([app_volume("data")].into());
    let mut snapshot = copies_snapshot(&[], vec![]);
    snapshot.storage_capacity.remove(&machine_id('2'));

    let preview = preview_deploy(&intent, &snapshot).unwrap();

    assert!(
        operations(&preview)
            .iter()
            .all(|operation| operation.service_name() != Some(&db.name))
    );

    let depends = intent.clone().with_dependencies(BTreeMap::from([(
        web.name,
        vec![ployz_core::ServiceDependency {
            service: db.name.clone(),
            condition: ployz_core::DependencyCondition::ServiceStarted,
        }],
    )]));
    assert!(matches!(
        preview_deploy(&depends, &snapshot),
        Err(PlanError::Service { source, .. })
            if matches!(*source, PlanError::CopiesUnknown { .. })
    ));

    let mut pinned = intent;
    for service in &mut pinned.target {
        if service.name == db.name {
            service.placement.constraints = [label_constraint("second")].into();
        }
    }
    snapshot.machines.last_mut().unwrap().membership = MembershipObservation::Down;
    let preview = preview_deploy(&pinned, &snapshot).unwrap();
    assert!(
        operations(&preview)
            .iter()
            .all(|operation| operation.service_name() != Some(&db.name))
    );
}

#[test]
fn a_blocked_dependent_gives_back_the_endpoint_its_shared_reservation_took() {
    let (web, db) = web_and_db();
    let mut api = spec("api");
    let mut worker = spec("worker");
    for spec in [&mut api, &mut worker] {
        add_named_volume(spec, "shared");
        make_provisioned(spec, "shared", 1_073_741_824);
    }
    let intent = DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&db, &api, &worker, &web],
        PlanOptions::default(),
    )
    .with_dependencies(BTreeMap::from([(
        api.name.clone(),
        vec![ServiceDependency {
            service: db.name,
            condition: DependencyCondition::ServiceHealthy,
        }],
    )]));
    // Exactly the two endpoints api and worker reserve together; web needs the one api gives back.
    let snapshot = DeploySnapshot {
        capacity: capacity([('1', 2), ('2', 0)]),
        ..copies_snapshot(&[('2', CopyRole::Slot)], vec![])
    };

    let preview = runner_preview(&intent, &snapshot).unwrap();

    let blocked: Vec<_> = preview
        .blocked
        .iter()
        .map(|blocked| blocked.service.as_str())
        .collect();
    assert_eq!(blocked, ["db", "api"]);
    let planned: Vec<_> = operations(&preview)
        .iter()
        .filter_map(|operation| operation.service_name().cloned())
        .collect();
    assert_eq!(planned, [worker.name, web.name.clone()]);
    assert_eq!(
        preview.placed_on.get(&web.name),
        Some(&[machine_id('1')].into())
    );
}

#[test]
fn a_blocked_service_keeps_the_endpoint_its_old_hook_was_credited_for() {
    let (mut web, db) = web_and_db();
    let mut api = spec("api");
    let mut worker = spec("worker");
    for spec in [&mut api, &mut worker] {
        add_named_volume(spec, "shared");
        make_provisioned(spec, "shared", 1_073_741_824);
    }
    api.pre_deploy = Some(PreDeployHook {
        command: vec!["migrate".into()].try_into().unwrap(),
        environment: Default::default(),
        privileged: None,
        timeout_millis: None,
        user: None,
    });
    let mut old_api = api.clone();
    old_api.container.image = "ghcr.io/getployz/api:0".into();
    let mut old_hook = container('8', '1', &old_api, &service_id('a'));
    old_hook
        .try_update(|parts| {
            parts.kind = ContainerKind::PreDeployHook;
            parts.address = Some(container_address(200));
        })
        .unwrap();
    // On first, 2 endpoints are free. api's reservation first credits its old hook, takes
    // one for a new hook and none for the Container it replaces, and worker takes one.
    // Blocked, api gives back only its hook: its old Container and hook keep running, so
    // one endpoint is left for web.
    let snapshot = DeploySnapshot {
        capacity: capacity([('1', 2), ('2', 0)]),
        containers: vec![container('a', '1', &old_api, &service_id('a')), old_hook],
        ..copies_snapshot(&[('2', CopyRole::Slot)], vec![])
    };
    for (replicas, fits) in [(1, true), (2, false)] {
        web.mode = ServiceMode::Replicated {
            replicas: NonZeroU32::new(replicas).unwrap(),
        };
        let intent = DeployIntent::apply_all(
            Namespace::parse("app").unwrap(),
            [&db, &api, &worker, &web],
            PlanOptions::default(),
        )
        .with_dependencies(BTreeMap::from([(
            api.name.clone(),
            vec![ServiceDependency {
                service: db.name.clone(),
                condition: DependencyCondition::ServiceHealthy,
            }],
        )]));

        let preview = runner_preview(&intent, &snapshot);

        if fits {
            let preview = preview.unwrap_or_else(|error| panic!("{replicas} replicas: {error}"));
            let blocked: Vec<_> = preview
                .blocked
                .iter()
                .map(|blocked| blocked.service.as_str())
                .collect();
            assert_eq!(blocked, ["db", "api"]);
            assert_eq!(
                preview.placed_on.get(&web.name),
                Some(&[machine_id('1')].into())
            );
        } else {
            assert!(
                matches!(
                    preview,
                    Err(PlanError::Service { ref service, ref source })
                        if service == "web" && matches!(**source, PlanError::InsufficientCapacity)
                ),
                "{replicas} replicas: {preview:?}"
            );
        }
    }
}

#[test]
fn a_blocked_service_taking_back_its_credited_hook_keeps_the_machine_in_debt() {
    let (mut web, db) = web_and_db();
    let mut api = spec("api");
    let mut worker = spec("worker");
    for spec in [&mut api, &mut worker] {
        add_named_volume(spec, "a_shared");
        make_provisioned(spec, "a_shared", 1_073_741_824);
        spec.placement.constraints = [label_constraint("first")].into();
    }
    let mut c = spec("c");
    let mut d = spec("d");
    for spec in [&mut c, &mut d, &mut web] {
        spec.placement.constraints = [label_constraint("second")].into();
    }
    for spec in [&mut c, &mut d] {
        add_named_volume(spec, "z_shared");
        make_provisioned(spec, "z_shared", 1_073_741_824);
    }
    api.pre_deploy = Some(PreDeployHook {
        command: vec!["migrate".into()].try_into().unwrap(),
        environment: Default::default(),
        privileged: None,
        timeout_millis: None,
        user: None,
    });
    let mut old_api = api.clone();
    old_api.container.image = "ghcr.io/getployz/api:0".into();
    let mut old_hook = container('8', '2', &old_api, &service_id('a'));
    old_hook
        .try_update(|parts| {
            parts.kind = ContainerKind::PreDeployHook;
            parts.address = Some(container_address(200));
        })
        .unwrap();
    // second has one free endpoint. api's reservation credits its old hook there, and c and
    // d spend both. Blocked, api takes its credit back, which leaves second one endpoint in
    // debt; blocked c's refund only pays that debt, so d's Container takes the last one.
    let snapshot = DeploySnapshot {
        capacity: capacity([('1', 3), ('2', 1)]),
        containers: vec![container('a', '1', &old_api, &service_id('a')), old_hook],
        ..copies_snapshot(&[('2', CopyRole::Slot)], vec![])
    };
    let dependency = vec![ServiceDependency {
        service: db.name.clone(),
        condition: DependencyCondition::ServiceHealthy,
    }];
    let intent = DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&db, &api, &worker, &c, &d, &web],
        PlanOptions::default(),
    )
    .with_dependencies(BTreeMap::from([
        (api.name.clone(), dependency.clone()),
        (c.name.clone(), dependency),
    ]));

    let preview = runner_preview(&intent, &snapshot);

    assert!(
        matches!(
            preview,
            Err(PlanError::Service { ref service, ref source })
                if service == "web" && matches!(**source, PlanError::InsufficientCapacity)
        ),
        "{preview:?}"
    );
}

#[test]
fn blocked_services_are_reported_in_deploy_order() {
    let (_, db) = web_and_db();
    let mut api = spec("api");
    let mut worker = spec("worker");
    for spec in [&mut api, &mut worker] {
        add_named_volume(spec, "shared");
        make_provisioned(spec, "shared", 1_073_741_824);
    }
    let intent = DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&db, &api, &worker],
        PlanOptions::default(),
    );
    let mut snapshot = copies_snapshot(&[('2', CopyRole::Slot)], vec![]);
    let Some(Ok(second)) = snapshot.storage_capacity.get_mut(&machine_id('2')) else {
        panic!("fixture capacity for second")
    };
    second.copies.insert(
        app_volume("shared"),
        ployz_core::ProvisionedCopy::new(
            ployz_core::CopyPlace::Slot(None),
            maximum_bytes(1_073_741_824),
            0,
        ),
    );

    let preview = runner_preview(&intent, &snapshot).unwrap();

    let blocked: Vec<_> = preview
        .blocked
        .iter()
        .map(|blocked| blocked.service.as_str())
        .collect();
    assert_eq!(blocked, ["db", "api", "worker"]);
}

#[test]
fn a_shared_volume_without_a_writer_blocks_only_the_services_that_share_it() {
    let other = spec("other");
    let mut api = spec("api");
    let mut worker = spec("worker");
    for spec in [&mut api, &mut worker] {
        add_named_volume(spec, "data");
        make_provisioned(spec, "data", 1_073_741_824);
    }
    let web = spec("web");
    let intent = DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&other, &api, &worker, &web],
        PlanOptions::default(),
    )
    .with_dependencies(BTreeMap::from([(
        web.name.clone(),
        vec![ServiceDependency {
            service: api.name.clone(),
            condition: DependencyCondition::ServiceHealthy,
        }],
    )]));
    let mut silent = copies_snapshot(&[('2', CopyRole::Slot)], vec![]);
    silent.machines.push(machine('3', "third"));
    silent.storage_capacity.remove(&machine_id('3'));
    for (case, snapshot, reason, code) in [
        (
            "no writer",
            copies_snapshot(&[('2', CopyRole::Slot)], vec![]),
            "Volume data has no writer; second holds its only copy",
            RpcErrorCode::Conflict,
        ),
        (
            "copies unknown",
            silent,
            "third did not answer, so Volume data's copies are unknown",
            RpcErrorCode::Unavailable,
        ),
    ] {
        let preview = runner_preview(&intent, &snapshot).unwrap();

        let planned: Vec<_> = operations(&preview)
            .iter()
            .filter_map(|operation| operation.service_name().cloned())
            .collect();
        assert_eq!(planned, std::slice::from_ref(&other.name), "{case}");
        let [api, worker, web] = preview.blocked.as_slice() else {
            panic!("{case}: {:?}", preview.blocked)
        };
        for sharer in [api, worker] {
            assert_eq!(sharer.error.code, code, "{case}");
            assert!(
                sharer.error.message.starts_with(reason),
                "{case}: {}",
                sharer.error.message
            );
        }
        assert_eq!(
            (api.service.as_str(), worker.service.as_str()),
            ("api", "worker"),
            "{case}"
        );
        assert_eq!(web.service.as_str(), "web", "{case}");
        assert_eq!(web.error.code, RpcErrorCode::Conflict, "{case}");
        assert_eq!(
            web.error.message, "depends on api, which was not attempted",
            "{case}"
        );
        assert!(preview.volumes_to_create.is_empty(), "{case}");
        assert!(
            preview_deploy(&intent, &snapshot).is_err(),
            "{case}: a direct preview still refuses the whole Deploy"
        );
    }
}

#[test]
fn unselected_provisioned_service_leaves_stateless_machine_unchanged() {
    let applied = requested(ServiceMode::Replicated {
        replicas: NonZeroU32::new(1).unwrap(),
    });
    let mut unchanged = requested(ServiceMode::Replicated {
        replicas: NonZeroU32::new(1).unwrap(),
    });
    unchanged.name = ServiceName::parse("storage").unwrap();
    unchanged.placement.constraints = [label_constraint("stateless")].into();
    add_named_volume(&mut unchanged, "data");
    make_provisioned(&mut unchanged, "data", 1_073_741_824);
    let intent = DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&applied, &unchanged],
        PlanOptions {
            selected: vec![ServiceAttempt {
                name: applied.name.clone(),
            }],
            ..PlanOptions::default()
        },
    );
    let mut stateless = machine('1', "stateless");
    stateless.storage = Some(MachineStorageObservation::Stateless);

    let preview = preview_deploy(
        &intent,
        &DeploySnapshot {
            machines: vec![stateless],
            ..storage_snapshot()
        },
    )
    .unwrap();

    assert!(
        operations(&preview)
            .iter()
            .all(|operation| operation.service_name() != Some(&unchanged.name))
    );
    assert!(preview.volumes_to_create.is_empty());
}

fn global_service(name: &str, machine_name: &str, bytes: u64) -> RequestedServiceSpec {
    let mut service = requested(ServiceMode::Global);
    service.name = ServiceName::parse(name).unwrap();
    service.placement.constraints = [label_constraint(machine_name)].into();
    add_named_volume(&mut service, "data");
    make_provisioned(&mut service, "data", bytes);
    service
}

#[test]
fn provisioned_volume_aliases_cannot_conflict_on_one_docker_volume() {
    let mut requested = requested(ServiceMode::Replicated {
        replicas: NonZeroU32::new(1).unwrap(),
    });
    add_named_volume(&mut requested, "data");
    make_provisioned(&mut requested, "data", 1_073_741_824);
    let mut volumes = requested.volume_graph().volumes().to_vec();
    let mut mounts = requested.volume_graph().mounts().to_vec();
    let mut alias = ServiceVolume {
        reference: ServiceVolumeReference::parse("data-alias").unwrap(),
        source: volumes.first().unwrap().source.clone(),
    };
    let mut raw = alias.source.kind().clone();
    let ployz_core::RawVolumeSource::Provisioned {
        maximum_bytes: alias_maximum,
        ..
    } = &mut raw
    else {
        unreachable!("data fixture is provisioned")
    };
    *alias_maximum = maximum_bytes(2_147_483_648);
    alias.source = raw.admit().unwrap();
    volumes.push(alias);
    mounts.push(ServiceMount {
        volume: ServiceVolumeReference::parse("data-alias").unwrap(),
        target: ContainerPath::parse("/alias").unwrap(),
        read_only: false,
        no_copy: false,
        subpath: None,
    });
    assert_eq!(
        ployz_core::ServiceVolumeGraph::parse(volumes, mounts),
        Err(
            ployz_core::ServiceVolumeGraphError::IncompatibleVolumeAliases {
                name: DockerVolumeName::parse("data").unwrap(),
            }
        )
    );
}

#[test]
fn disjoint_global_volumes_may_have_different_bounds() {
    let first = global_service("first", "first", 1_073_741_824);
    let second = global_service("second", "second", 2_147_483_648);
    let intent = DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&first, &second],
        PlanOptions::default(),
    );

    let mut first_machine = machine('1', "first");
    first_machine.storage = Some(MachineStorageObservation::Ready);
    let mut second_machine = machine('2', "second");
    second_machine.storage = Some(MachineStorageObservation::Ready);
    preview_deploy(
        &intent,
        &DeploySnapshot {
            machines: vec![first_machine, second_machine],
            ..storage_snapshot()
        },
    )
    .unwrap();
}

#[test]
fn partial_apply_rejects_different_bounds_for_colocated_global_volumes() {
    let first = global_service("first", "first", 1_073_741_824);
    let second = global_service("second", "first", 2_147_483_648);
    let intent = DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&first, &second],
        PlanOptions {
            selected: vec![ServiceAttempt {
                name: first.name.clone(),
            }],
            ..PlanOptions::default()
        },
    );

    let result = preview_deploy(
        &intent,
        &DeploySnapshot {
            machines: vec![machine('1', "first")],
            ..storage_snapshot()
        },
    );
    assert!(
        matches!(
            &result,
            Err(PlanError::Service { source, .. })
                if matches!(source.as_ref(), PlanError::ConflictingDockerVolumeDefinitions { .. })
        ),
        "unexpected result: {result:?}"
    );
}

#[test]
fn a_volume_definition_conflict_placement_decides_keeps_its_retry() {
    let mut first = global_service("first", "first", 1_073_741_824);
    first.placement.constraints =
        [ployz_core::PlacementConstraint::parse("node.labels.a == yes").unwrap()].into();
    let mut second = global_service("second", "first", 2_147_483_648);
    second.placement.constraints =
        [ployz_core::PlacementConstraint::parse("node.labels.b == yes").unwrap()].into();
    let intent = DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&first, &second],
        PlanOptions::default(),
    );
    let labelled = |hex, name, labels: &[&str]| {
        let mut machine = machine(hex, name);
        machine.machine.labels = labels
            .iter()
            .map(|label| (label.parse().unwrap(), "yes".parse().unwrap()))
            .collect();
        machine.storage = Some(MachineStorageObservation::Ready);
        machine
    };

    let refused = preview_deploy(
        &intent,
        &DeploySnapshot {
            machines: vec![
                labelled('1', "both", &["a", "b"]),
                labelled('2', "second", &["b"]),
            ],
            ..storage_snapshot()
        },
    )
    .unwrap_err();
    assert!(
        matches!(
            &refused,
            PlanError::Service { source, .. }
                if matches!(source.as_ref(), PlanError::ConflictingDockerVolumeDefinitions { .. })
        ),
        "{refused:?}"
    );
    assert!(!refused.same_again(), "{refused}");

    preview_deploy(
        &intent,
        &DeploySnapshot {
            machines: vec![
                labelled('1', "both", &["a"]),
                labelled('2', "second", &["b"]),
            ],
            ..storage_snapshot()
        },
    )
    .expect("a label taken off the Server lets the identical Deploy through");
}

#[test]
fn colocated_global_services_reject_conflicting_provisioned_labels() {
    let first = global_service("first", "first", 1_073_741_824);
    let mut second = global_service("second", "first", 1_073_741_824);
    let mut volumes = second.volume_graph().volumes().to_vec();
    let mounts = second.volume_graph().mounts().to_vec();
    let mut raw = volumes.first().unwrap().source.kind().clone();
    let ployz_core::RawVolumeSource::Provisioned { labels, .. } = &mut raw else {
        unreachable!("global_service adds a Provisioned Volume")
    };
    labels.insert("backup".into(), "daily".into());
    volumes.first_mut().unwrap().source = raw.admit().unwrap();
    second
        .set_volume_graph(ployz_core::ServiceVolumeGraph::parse(volumes, mounts).unwrap())
        .unwrap();
    let intent = DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&first, &second],
        PlanOptions::default(),
    );

    let result = preview_deploy(
        &intent,
        &DeploySnapshot {
            machines: vec![machine('1', "first")],
            ..storage_snapshot()
        },
    );

    assert!(matches!(
        result,
        Err(PlanError::Service { source, .. })
            if matches!(source.as_ref(), PlanError::ConflictingDockerVolumeDefinitions { .. })
    ));
}

#[test]
fn preview_distinguishes_provisioned_and_ordinary_volume_creates() {
    let mut requested = requested(ServiceMode::Global);
    add_named_volume(&mut requested, "data");
    make_provisioned(&mut requested, "data", 1_073_741_824);
    add_named_volume(&mut requested, "cache");
    let intent = DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&requested],
        PlanOptions::default(),
    );

    let mut ready = machine('1', "first");
    ready.storage = Some(MachineStorageObservation::Ready);
    let preview = preview_deploy(
        &intent,
        &DeploySnapshot {
            machines: vec![ready],
            ..storage_snapshot()
        },
    )
    .unwrap();

    assert!(matches!(
        operations(&preview).as_slice(),
        [
            DeployOperation::PrepareVolumes { .. },
            DeployOperation::RunContainer { .. }
        ]
    ));
    assert!(preview.volumes_to_create.iter().any(|item| {
        item.name.as_str() == "app_data" && item.maximum_bytes == Some(maximum_bytes(1_073_741_824))
    }));
    assert!(
        preview
            .volumes_to_create
            .iter()
            .any(|item| { item.name.as_str() == "app_cache" && item.maximum_bytes.is_none() })
    );
}

#[test]
fn duplicate_target_services_fail_before_volume_resolution() {
    let requested = requested(ServiceMode::Replicated {
        replicas: NonZeroU32::new(1).unwrap(),
    });
    let intent = DeployIntent::new(
        Namespace::parse("app").unwrap(),
        vec![requested.clone(), requested],
        PlanOptions::default(),
    );
    assert_eq!(
        preview_deploy(&intent, &DeploySnapshot::default()),
        Err(PlanError::DuplicateTargetService {
            service: ServiceName::parse("api").unwrap(),
        })
    );
}

#[test]
fn already_owned_volume_names_are_not_prefixed_again() {
    let mut requested = requested(ServiceMode::Replicated {
        replicas: NonZeroU32::new(1).unwrap(),
    });
    add_named_volume(&mut requested, "data");
    let requested = scoped_spec(&requested);
    let plan = plan_deploy(
        [&requested],
        &DeploySnapshot {
            machines: vec![machine('1', "first")],
            volume_snapshot: VolumeSnapshot::try_from_observations(vec![owned_volume(
                machine_id('1'),
                "data",
            )])
            .expect("valid Volume Snapshot fixture"),
            ..storage_snapshot()
        },
        PlanOptions::default(),
    )
    .unwrap();
    assert!(plan.volumes_to_create.is_empty());
    assert!(plan.preserved_volumes.is_empty());
}

#[test]
fn sibling_target_volume_is_not_listed_as_preserved_on_a_partial_deploy() {
    let mut web = requested(ServiceMode::Replicated {
        replicas: NonZeroU32::new(1).unwrap(),
    });
    web.name = ServiceName::parse("web").unwrap();
    add_named_volume(&mut web, "web-data");
    let mut worker = requested(ServiceMode::Replicated {
        replicas: NonZeroU32::new(1).unwrap(),
    });
    worker.name = ServiceName::parse("worker").unwrap();
    add_named_volume(&mut worker, "worker-data");
    let plan = preview_deploy(
        &DeployIntent::new(
            Namespace::parse("app").unwrap(),
            vec![web, worker],
            PlanOptions {
                selected: vec![ServiceAttempt {
                    name: ServiceName::parse("web").unwrap(),
                }],
                ..PlanOptions::default()
            },
        ),
        &DeploySnapshot {
            machines: vec![machine('1', "first")],
            volume_snapshot: VolumeSnapshot::try_from_observations(vec![
                owned_volume(machine_id('1'), "web-data"),
                owned_volume(machine_id('1'), "worker-data"),
            ])
            .expect("valid Volume Snapshot fixture"),
            ..storage_snapshot()
        },
    )
    .unwrap();
    assert!(
        plan.preserved_volumes.is_empty(),
        "{:?}",
        plan.preserved_volumes
    );
}

#[test]
fn omitted_owned_volume_is_preserved_in_plan_order() {
    let requested = requested(ServiceMode::Global);
    let plan = plan_deploy(
        [&requested],
        &DeploySnapshot {
            machines: vec![machine('1', "first")],
            volume_snapshot: VolumeSnapshot::try_from_observations(vec![
                owned_volume(machine_id('1'), "keep-b"),
                owned_volume(machine_id('1'), "keep-a"),
            ])
            .expect("valid Volume Snapshot fixture"),
            ..storage_snapshot()
        },
        PlanOptions::default(),
    )
    .unwrap();
    assert_eq!(
        plan.preserved_volumes,
        [
            PreservedVolume {
                id: owned_volume(machine_id('1'), "keep-a").id,
                machine_name: Some(MachineName::parse("first").unwrap()),
            },
            PreservedVolume {
                id: owned_volume(machine_id('1'), "keep-b").id,
                machine_name: Some(MachineName::parse("first").unwrap()),
            },
        ]
    );
}

// These fixtures exercise volume identity and eligibility with ample physical capacity.
fn storage_snapshot() -> DeploySnapshot {
    DeploySnapshot {
        storage_capacity: "0123456789abcdef"
            .chars()
            .map(|id| {
                let machine = machine(id, "fixture");
                (
                    machine.machine.id,
                    Ok(ployz_core::StorageCapacity {
                        backing: ployz_core::StorageBacking::Fixed {
                            pool_size_bytes: 1024 * ployz_core::STORAGE_GIB,
                        },
                        unmanaged_used_bytes: 0,
                        slot_bound_bytes: 0,
                        volumes: BTreeMap::new(),
                        copies: BTreeMap::new(),
                    }),
                )
            })
            .collect(),
        ..Default::default()
    }
}

/// A full Deploy whose `db` mounts a Volume on a Server that didn't return its storage
/// capacity blocks only `db`: `web` is still planned, and `db` is reported not
/// attempted. That holds whether the Volume's copies are known or not, and however
/// the Server went silent.
#[test]
fn a_silent_volume_server_blocks_only_the_service_that_mounts_its_volume() {
    let mut db = requested(ServiceMode::Replicated {
        replicas: NonZeroU32::new(1).unwrap(),
    });
    db.name = ServiceName::parse("db").unwrap();
    add_named_volume(&mut db, "data");
    make_provisioned(&mut db, "data", 1_073_741_824);
    let web = requested(ServiceMode::Replicated {
        replicas: NonZeroU32::new(1).unwrap(),
    });
    let fresh = DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&web, &db],
        PlanOptions::default(),
    );
    let deployed = fresh
        .clone()
        .with_deployed_volumes([app_volume("data")].into());
    let timed_out =
        RpcError::unavailable("target Machine RPC timed out").with_details(Default::default());
    for (case, intent, copies, silent, down) in [
        ("copies unknown, not asked", &deployed, vec![], None, false),
        (
            "writer known, not asked",
            &deployed,
            vec![('2', CopyRole::Writer)],
            None,
            false,
        ),
        (
            "writer known, timed out",
            &deployed,
            vec![('2', CopyRole::Writer)],
            Some(timed_out),
            false,
        ),
        (
            "writer known, Server down",
            &deployed,
            vec![('2', CopyRole::Writer)],
            None,
            true,
        ),
        ("new volume, Server down", &fresh, vec![], None, true),
    ] {
        let rows = if copies.is_empty() {
            vec![]
        } else {
            vec![provisioned_row('2')]
        };
        let mut snapshot = copies_snapshot(&copies, rows);
        match silent {
            None => snapshot.storage_capacity.remove(&machine_id('2')),
            Some(error) => snapshot
                .storage_capacity
                .insert(machine_id('2'), Err(error)),
        };
        if down {
            for machine in &mut snapshot.machines {
                if machine.machine.id == machine_id('2') {
                    machine.membership = MembershipObservation::Down;
                }
            }
        }

        // A direct preview still refuses as a whole.
        assert!(preview_deploy(intent, &snapshot).is_err(), "{case}");
        let preview =
            runner_preview(intent, &snapshot).unwrap_or_else(|error| panic!("{case}: {error:?}"));
        let [blocked] = preview.blocked.as_slice() else {
            panic!("{case}: {:?}", preview.blocked)
        };
        assert_eq!(blocked.service, db.name, "{case}");
        assert!(
            operations(&preview)
                .iter()
                .any(|operation| operation.service_name() == Some(&web.name)),
            "{case}: {:?}",
            operations(&preview)
        );
        assert!(
            operations(&preview)
                .iter()
                .all(|operation| operation.service_name() != Some(&db.name)),
            "{case}"
        );
    }
}

#[test]
fn an_answering_servers_storage_refusal_wins_over_a_down_server_in_either_order() {
    let mut db = requested(ServiceMode::Replicated {
        replicas: NonZeroU32::new(1).unwrap(),
    });
    db.name = ServiceName::parse("db").unwrap();
    add_named_volume(&mut db, "data");
    make_provisioned(&mut db, "data", 1_073_741_824);
    let web = requested(ServiceMode::Replicated {
        replicas: NonZeroU32::new(1).unwrap(),
    });
    let intent = DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&web, &db],
        PlanOptions::default(),
    );
    for (down, refusing) in [('1', '2'), ('2', '1')] {
        let mut snapshot = copies_snapshot(&[], vec![]);
        snapshot.storage_capacity.remove(&machine_id(down));
        snapshot.storage_capacity.insert(
            machine_id(refusing),
            Err(RpcError::new(
                ployz_core::RpcErrorCode::Internal,
                "zfs list failed",
            )),
        );
        for machine in &mut snapshot.machines {
            if machine.machine.id == machine_id(down) {
                machine.membership = MembershipObservation::Down;
            }
        }

        let preview = runner_preview(&intent, &snapshot);

        assert!(
            preview.is_err(),
            "{down} down, {refusing} refusing: {:?}",
            preview.map(|plan| plan.blocked)
        );
    }
}

/// A Volume that sits on an answering Machine it can't use there still refuses the
/// whole Deploy under the runner: only a Volume on a down or silent Server waits.
#[test]
fn a_volume_on_an_answering_server_it_cannot_use_still_refuses_under_the_runner() {
    let intent = automatic_provisioned_intent();
    let mut pinned = machine('1', "pinned");
    pinned.storage = Some(MachineStorageObservation::Stateless);
    let mut other = machine('2', "other");
    other.storage = Some(MachineStorageObservation::Ready);
    let mut existing = provisioned_row('1');
    existing.options = BTreeMap::from([("size".into(), "1073741824b".into())]);
    let snapshot = DeploySnapshot {
        machines: vec![pinned, other],
        volume_snapshot: VolumeSnapshot::try_from_observations(vec![existing])
            .expect("valid Volume Snapshot fixture"),
        ..storage_snapshot()
    };

    let preview = runner_preview(&intent, &snapshot);
    assert!(preview.is_err(), "{:?}", preview.map(|plan| plan.blocked));
}

/// A Service blocked because its Volume's Server is silent gives back what its
/// placement took, so a later Service can use the same host port there.
#[test]
fn a_service_blocked_on_a_silent_volume_server_gives_back_its_host_port() {
    let mut db = requested(ServiceMode::Replicated {
        replicas: NonZeroU32::new(1).unwrap(),
    });
    db.name = ServiceName::parse("db").unwrap();
    add_named_volume(&mut db, "data");
    make_provisioned(&mut db, "data", 1_073_741_824);
    db.ports.push(host_port(8080));
    let mut web = requested(ServiceMode::Replicated {
        replicas: NonZeroU32::new(1).unwrap(),
    });
    web.ports.push(host_port(8080));
    web.placement.constraints =
        [PlacementConstraint::parse(format!("node.id == {}", machine_id('2'))).unwrap()].into();
    let intent = DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&db, &web],
        PlanOptions::default(),
    )
    .with_deployed_volumes([app_volume("data")].into());
    let mut snapshot = copies_snapshot(&[('2', CopyRole::Writer)], vec![provisioned_row('2')]);
    snapshot.storage_capacity.remove(&machine_id('2'));

    let preview = runner_preview(&intent, &snapshot).unwrap_or_else(|error| panic!("{error:?}"));
    let [blocked] = preview.blocked.as_slice() else {
        panic!("{:?}", preview.blocked)
    };
    assert_eq!(blocked.service, db.name);
    assert!(
        operations(&preview)
            .iter()
            .any(|operation| operation.service_name() == Some(&web.name)
                && operation.machine_id() == machine_id('2')),
        "{:?}",
        operations(&preview)
    );
}

/// Services sharing a Volume on a down Server wait together, and the rest of the
/// Deploy goes ahead.
#[test]
fn services_sharing_a_volume_on_a_down_server_block_only_themselves() {
    let mut db = requested(ServiceMode::Replicated {
        replicas: NonZeroU32::new(1).unwrap(),
    });
    db.name = ServiceName::parse("db").unwrap();
    add_named_volume(&mut db, "data");
    make_provisioned(&mut db, "data", 1_073_741_824);
    let mut worker = db.clone();
    worker.name = ServiceName::parse("worker").unwrap();
    let web = requested(ServiceMode::Replicated {
        replicas: NonZeroU32::new(1).unwrap(),
    });
    let intent = DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&db, &worker, &web],
        PlanOptions::default(),
    )
    .with_deployed_volumes([app_volume("data")].into());
    let mut snapshot = copies_snapshot(&[('2', CopyRole::Writer)], vec![provisioned_row('2')]);
    for machine in &mut snapshot.machines {
        if machine.machine.id == machine_id('2') {
            machine.membership = MembershipObservation::Down;
        }
    }

    let preview = runner_preview(&intent, &snapshot).unwrap_or_else(|error| panic!("{error:?}"));
    let blocked = preview
        .blocked
        .iter()
        .map(|blocked| blocked.service.clone())
        .collect::<BTreeSet<_>>();
    assert_eq!(blocked, BTreeSet::from([db.name.clone(), worker.name]));
    assert!(
        operations(&preview)
            .iter()
            .any(|operation| operation.service_name() == Some(&web.name)),
        "{:?}",
        operations(&preview)
    );
}

/// Plain Volumes split across two answering Servers still refuse the whole Deploy under
/// the runner, though no Server was asked for its storage: a plain Volume needs none.
#[test]
fn plain_volumes_on_answering_servers_still_refuse_under_the_runner() {
    let mut db = requested(ServiceMode::Replicated {
        replicas: NonZeroU32::new(1).unwrap(),
    });
    db.name = ServiceName::parse("db").unwrap();
    add_named_volume(&mut db, "a");
    add_named_volume(&mut db, "b");
    let web = requested(ServiceMode::Replicated {
        replicas: NonZeroU32::new(1).unwrap(),
    });
    let intent = DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&db, &web],
        PlanOptions::default(),
    );
    let snapshot = DeploySnapshot {
        machines: vec![machine('1', "first"), machine('2', "second")],
        volume_snapshot: VolumeSnapshot::try_from_observations(vec![
            observed_volume(machine_id('1'), "a"),
            observed_volume(machine_id('2'), "b"),
        ])
        .expect("valid Volume Snapshot fixture"),
        ..Default::default()
    };

    assert!(preview_deploy(&intent, &snapshot).is_err());
    let preview = runner_preview(&intent, &snapshot);
    assert!(preview.is_err(), "{:?}", preview.map(|plan| plan.blocked));
}

/// A Global Service with no replica on the unread Server yet touches nothing there, so it
/// starts on the Servers that answered.
#[test]
fn a_new_global_service_starts_beside_an_unread_server() {
    let mut service = requested(ServiceMode::Global);
    add_named_volume(&mut service, "data");
    let snapshot = DeploySnapshot {
        machines: vec![machine('1', "machine-1"), machine('3', "machine-3")],
        volume_snapshot: VolumeSnapshot::try_from_parts(
            vec![observed_volume(machine_id('1'), "data")],
            Vec::new(),
            vec![listing_failure('3')],
            Vec::new(),
        )
        .unwrap(),
        ..storage_snapshot()
    };

    let (preview, blocked) = blocked_beside_web(&[&service], &snapshot);

    assert!(blocked.is_empty(), "{blocked:?}");
    assert!(
        operations(&preview).iter().any(|operation| matches!(
            operation,
            DeployOperation::RunContainer { spec, machine_id: run, .. }
                if spec.name.as_str() == "api" && *run == machine_id('1')
        )),
        "{:?}",
        operations(&preview)
    );
}

#[test]
fn a_global_service_with_an_unread_server_keeps_its_replicas() {
    let mut old = requested(ServiceMode::Global);
    add_named_volume(&mut old, "data");
    let mut new = old.clone();
    new.container.image = "ghcr.io/getployz/api:2".into();
    let inspect_failure = VolumeObservationFailure {
        id: DockerVolumeId {
            machine_id: machine_id('3'),
            name: app_volume("data"),
        },
        error: RpcError::unavailable("volume detail failed").with_details(Default::default()),
    };
    for (named, machines) in [
        (Vec::new(), vec![listing_failure('3')]),
        (vec![inspect_failure], Vec::new()),
    ] {
        let snapshot = DeploySnapshot {
            machines: vec![machine('1', "machine-1"), machine('3', "machine-3")],
            containers: vec![
                container('b', '1', &old, &service_id('a')),
                container('c', '3', &old, &service_id('a')),
            ],
            volume_snapshot: VolumeSnapshot::try_from_parts(
                vec![observed_volume(machine_id('1'), "data")],
                named,
                machines,
                Vec::new(),
            )
            .unwrap(),
            ..storage_snapshot()
        };

        let (preview, blocked) = blocked_beside_web(&[&new], &snapshot);

        assert_eq!(
            blocked,
            [(
                "api".to_owned(),
                "machine-3 did not answer, so whether it holds Docker volume data is unknown. \
                 Bring machine-3 back, or forget it with ployz server forget machine-3 if it's gone for good. Until then, deploy the other services by name"
                    .to_owned()
            )]
        );
        assert!(
            !operations(&preview).iter().any(|operation| matches!(
                operation,
                DeployOperation::RemoveContainer { container_id: removed, .. }
                    if *removed == container_id('c')
            )),
            "{:?}",
            operations(&preview)
        );
        assert_only_web_runs(&preview);
    }
}

/// The Server and first-copy mark of each Volume `intent` creates on `snapshot`, with the
/// Services the runner blocked.
fn first_copies_planned(
    intent: &DeployIntent,
    snapshot: &DeploySnapshot,
) -> (Vec<(MachineId, Option<ployz_core::FirstCopy>)>, Vec<String>) {
    let preview = runner_preview(intent, snapshot).unwrap();
    (
        preview
            .volumes_to_create
            .iter()
            .map(|create| (create.machine_id, create.first_copy.clone()))
            .collect(),
        preview
            .blocked
            .iter()
            .map(|blocked| blocked.error.message.clone())
            .collect(),
    )
}

#[test]
fn the_approved_first_server_wins_over_free_space_and_a_conflicting_plan_waits() {
    let mut intent = automatic_provisioned_intent();
    let service = intent.target.first_mut().expect("provisioned service");
    service.mount_graph = service.mount_graph.with_births(|name| {
        Some(ployz_core::VolumeBirth {
            namespace: intent.namespace.clone(),
            name: name.to_string(),
            made_at: ployz_core::authority::Timestamp::from_millis(100).unwrap(),
            nonce: ployz_core::BirthNonce::from_bytes([32; 16]),
            adopts: None,
            first_on: Some(machine_id('1')),
            restored: false,
        })
    });
    let mut snapshot = copies_snapshot(&[], vec![]);
    for peer in &mut snapshot.machines {
        peer.machine
            .runtime
            .capabilities
            .insert(ployz_core::VOLUME_ORIGIN_CAPABILITY.into());
    }
    let (creates, blocked) = first_copies_planned(&intent, &snapshot);
    assert_eq!(creates, [(machine_id('1'), Some(ployz_core::FirstCopy {}))]);
    assert!(blocked.is_empty());
    let other = intent.with_first_copies([(app_volume("data"), machine_id('2'))].into());
    let (creates, blocked) = first_copies_planned(&other, &snapshot);
    assert!(creates.is_empty());
    assert_eq!(blocked.len(), 1);
}

/// While no Server holds a copy, a Volume an earlier Deployment placed starts only on
/// that Server, so a late step of that Deployment can't leave a second first copy. A
/// Writer a Move put elsewhere is registered where it is.
#[test]
fn a_first_copy_starts_where_an_earlier_deploy_placed_it() {
    let pinned = |machine: char| {
        automatic_provisioned_intent()
            .with_first_copies([(app_volume("data"), machine_id(machine))].into())
    };
    let first = Some(ployz_core::FirstCopy {});
    for (case, intent, copies, created) in [
        (
            "unplaced",
            automatic_provisioned_intent(),
            vec![],
            (machine_id('2'), first.clone()),
        ),
        (
            "placed on first",
            pinned('1'),
            vec![],
            (machine_id('1'), first),
        ),
        (
            "moved to second",
            pinned('1'),
            vec![('2', CopyRole::Writer)],
            (machine_id('2'), None),
        ),
    ] {
        let (creates, blocked) = first_copies_planned(&intent, &copies_snapshot(&copies, vec![]));
        assert_eq!(creates, [created], "{case}");
        assert!(blocked.is_empty(), "{case}: {blocked:?}");
    }
}

/// A Volume placed on a Server that can't take it now waits for that Server, and is not
/// started on another one beside a late step that may still make it there. That holds for
/// a Server this plan's view doesn't list too, which may only be one the Entry Machine
/// hasn't heard of yet.
#[test]
fn a_first_copy_waits_for_the_server_it_was_placed_on() {
    let intent = automatic_provisioned_intent()
        .with_first_copies([(app_volume("data"), machine_id('2'))].into());
    let mut unlisted = copies_snapshot(&[], vec![]);
    unlisted
        .machines
        .retain(|machine| machine.machine.id != machine_id('2'));
    unlisted.storage_capacity.remove(&machine_id('2'));
    let mut refusing = copies_snapshot(&[], vec![]);
    refusing
        .machines
        .iter_mut()
        .filter(|machine| machine.machine.id == machine_id('2'))
        .for_each(|machine| machine.machine.accepts_services = false);
    let mut full = copies_snapshot(&[], vec![]);
    if let Some(Ok(capacity)) = full.storage_capacity.get_mut(&machine_id('2')) {
        capacity.backing = ployz_core::StorageBacking::Fixed {
            pool_size_bytes: ployz_core::STORAGE_GIB / 2,
        };
    }
    let unlisted_refusal = format!(
        "Volume data was placed on a Server missing from this view (id {id}). Check that Server held no data in data before you remove data and add it again.",
        id = machine_id('2')
    );
    for (case, snapshot, refusal) in [
        ("unlisted", unlisted, unlisted_refusal.as_str()),
        (
            "refuses services",
            refusing,
            "Volume data was placed on second, which can't run this service. Let second run it, or remove data and add it again. It holds no data yet.",
        ),
        (
            "out of room",
            full,
            "Volume data was placed on second, which has no room for it. Free space on second, or remove data and add it again. It holds no data yet.",
        ),
    ] {
        let (creates, blocked) = first_copies_planned(&intent, &snapshot);
        assert!(creates.is_empty(), "{case}: {creates:?}");
        assert_eq!(blocked, [refusal], "{case}");
    }
}

/// `db` runs on a Provisioned Volume today, and one Deploy moves the Volume to a new
/// `worker`. A Server refuses a second Container running on the Volume, so `worker`
/// starts only after `db` is published, which removes `db`'s old copy.
#[test]
fn a_volume_handed_to_another_service_starts_the_taker_after_the_dropper() {
    let mut held = replicated("db");
    add_named_volume(&mut held, "data");
    make_provisioned(&mut held, "data", 1_073_741_824);
    let db = replicated("db");
    let mut worker = replicated("worker");
    add_named_volume(&mut worker, "data");
    make_provisioned(&mut worker, "data", 1_073_741_824);
    let mut snapshot = copies_snapshot(&[('1', CopyRole::Writer)], vec![provisioned_row('1')]);
    snapshot.containers = vec![container('c', '1', &held, &service_id('a'))];
    let intent = DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&worker, &db],
        PlanOptions::default(),
    )
    .with_deployed_volumes([app_volume("data")].into());

    let plan = preview_deploy(&intent, &snapshot).unwrap();

    assert_eq!(
        plan.dependencies,
        vec![(db.name, worker.name)],
        "{:?}",
        operations(&plan)
    );
}

/// `db` hands its Volume to `worker` and moves to another Server in the same Deploy, so
/// its old copy leaves through the removals that run after `db` is published. `worker`
/// starts only once those are done, not as soon as `db` publishes.
#[test]
fn a_volume_handed_over_by_a_service_moving_away_waits_for_its_old_copys_removal() {
    use ployz::deploy::GroupRole;

    let mut held = replicated("db");
    add_named_volume(&mut held, "data");
    make_provisioned(&mut held, "data", 1_073_741_824);
    let mut db = replicated("db");
    db.placement.constraints = [label_constraint("second")].into();
    let mut worker = replicated("worker");
    add_named_volume(&mut worker, "data");
    make_provisioned(&mut worker, "data", 1_073_741_824);
    let mut snapshot = copies_snapshot(&[('1', CopyRole::Writer)], vec![provisioned_row('1')]);
    snapshot.containers = vec![container('c', '1', &held, &service_id('a'))];
    let intent = DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&worker, &db],
        PlanOptions::default(),
    )
    .with_deployed_volumes([app_volume("data")].into());

    let plan = ployz::deploy::plan_deploy(&intent, &snapshot).unwrap();

    assert!(
        plan.groups()
            .iter()
            .any(|group| group.role == GroupRole::Removals(db.name.clone())),
        "db's old copy leaves through its removals: {:?}",
        plan.groups()
    );
    let drained = plan.groups().iter().find_map(|group| match &group.role {
        GroupRole::Service {
            service, drained, ..
        } if *service == worker.name => Some(drained.clone()),
        GroupRole::Prelude
        | GroupRole::Service { .. }
        | GroupRole::Removals(_)
        | GroupRole::Tail(_) => None,
    });
    assert_eq!(drained, Some(vec![db.name]), "{:?}", plan.groups());
}

/// `db` hands `data` to `worker` but can't start, since the `logs` it now mounts has no
/// writer. Its old copy keeps `data`, so `worker` is not attempted either, and is told why.
#[test]
fn a_service_taking_a_volume_from_a_blocked_service_is_blocked_too() {
    let mut held = replicated("db");
    add_named_volume(&mut held, "data");
    make_provisioned(&mut held, "data", 1_073_741_824);
    let mut db = replicated("db");
    add_named_volume(&mut db, "logs");
    make_provisioned(&mut db, "logs", 1_073_741_824);
    let mut worker = replicated("worker");
    add_named_volume(&mut worker, "data");
    make_provisioned(&mut worker, "data", 1_073_741_824);
    let mut snapshot = copies_snapshot(&[('1', CopyRole::Writer)], vec![provisioned_row('1')]);
    let Some(Ok(capacity)) = snapshot.storage_capacity.get_mut(&machine_id('2')) else {
        panic!("fixture capacity for 2")
    };
    capacity.copies.insert(
        app_volume("logs"),
        ployz_core::ProvisionedCopy::new(
            ployz_core::CopyPlace::of(CopyRole::Slot, None),
            maximum_bytes(1_073_741_824),
            0,
        ),
    );
    snapshot.containers = vec![container('c', '1', &held, &service_id('a'))];
    let intent = DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&worker, &db],
        PlanOptions::default(),
    )
    .with_deployed_volumes([app_volume("data"), app_volume("logs")].into());

    let preview = runner_preview(&intent, &snapshot).unwrap();

    let blocked: Vec<_> = preview
        .blocked
        .iter()
        .map(|entry| (entry.service.as_str(), entry.error.message.as_str()))
        .collect();
    let [(first, _), taker] = blocked.as_slice() else {
        panic!("{blocked:?}")
    };
    assert_eq!(*first, "db", "{blocked:?}");
    assert_eq!(
        *taker,
        (
            "worker",
            "takes Volume data from db, which was not attempted"
        ),
        "{blocked:?}"
    );
    assert!(
        operations(&preview).is_empty(),
        "{:?}",
        operations(&preview)
    );
}

/// `db` hands both its hostname and its Volume to `worker`. The hostname makes `db` wait
/// for `worker`, and the Volume makes `worker` wait for `db`, so the refusal names both.
#[test]
fn a_hostname_and_a_volume_handed_opposite_ways_are_refused_with_the_reason() {
    let ingress = PortPublication::Ingress {
        hostname: IngressHost::parse("api.example.com").unwrap(),
        load_balancer_port: NonZeroU16::new(80).unwrap(),
        container_port: NonZeroU16::new(80).unwrap(),
        http_protocol: HttpProtocol::Http,
        login: None,
    };
    let mut held = replicated("db");
    held.ports = vec![ingress.clone()];
    add_named_volume(&mut held, "data");
    make_provisioned(&mut held, "data", 1_073_741_824);
    let db = replicated("db");
    let mut worker = replicated("worker");
    worker.ports = vec![ingress];
    add_named_volume(&mut worker, "data");
    make_provisioned(&mut worker, "data", 1_073_741_824);
    let mut snapshot = copies_snapshot(&[('1', CopyRole::Writer)], vec![provisioned_row('1')]);
    snapshot.containers = vec![container('c', '1', &held, &service_id('a'))];
    let intent = DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&worker, &db],
        PlanOptions::default(),
    )
    .with_deployed_volumes([app_volume("data")].into());

    let error = preview_deploy(&intent, &snapshot).unwrap_err();

    assert_eq!(
        error.to_string(),
        "hostname api.example.com is published by app/db and can't move to worker in the same Deploy: worker takes Volume data from db; remove it from db and deploy, then add it to worker"
    );
}

/// `db` and `worker` swap their Volumes. Each would start only after the other's old copy
/// is gone, so the Deploy is refused with the reason rather than as a bare cycle.
#[test]
fn two_services_swapping_volumes_are_refused_with_the_reason() {
    let mut db_today = replicated("db");
    add_named_volume(&mut db_today, "data");
    make_provisioned(&mut db_today, "data", 1_073_741_824);
    let mut worker_today = replicated("worker");
    add_named_volume(&mut worker_today, "logs");
    make_provisioned(&mut worker_today, "logs", 1_073_741_824);
    let mut db = replicated("db");
    add_named_volume(&mut db, "logs");
    make_provisioned(&mut db, "logs", 1_073_741_824);
    let mut worker = replicated("worker");
    add_named_volume(&mut worker, "data");
    make_provisioned(&mut worker, "data", 1_073_741_824);
    let mut snapshot = copies_snapshot(
        &[('1', CopyRole::Writer)],
        vec![provisioned_row('1'), provisioned_row_of('1', "logs")],
    );
    let Some(Ok(capacity)) = snapshot.storage_capacity.get_mut(&machine_id('1')) else {
        panic!("fixture capacity for 1")
    };
    capacity.copies.insert(
        app_volume("logs"),
        ployz_core::ProvisionedCopy::new(
            ployz_core::CopyPlace::of(CopyRole::Writer, None),
            maximum_bytes(1_073_741_824),
            0,
        ),
    );
    snapshot.containers = vec![
        container('c', '1', &db_today, &service_id('a')),
        container('d', '1', &worker_today, &service_id('b')),
    ];
    let intent = DeployIntent::apply_all(
        Namespace::parse("app").unwrap(),
        [&worker, &db],
        PlanOptions::default(),
    )
    .with_deployed_volumes([app_volume("data"), app_volume("logs")].into());

    let error = preview_deploy(&intent, &snapshot).unwrap_err();

    assert_eq!(
        error.to_string(),
        "Volume logs can't move from worker to db in the same Deploy: worker takes Volume data from db; remove it from worker and deploy, then add it to db"
    );
}

#[test]
fn a_staged_move_hands_over_even_onto_a_server_holding_a_stopped_copy() {
    let mut moved = requested(ServiceMode::Replicated {
        replicas: NonZeroU32::new(1).unwrap(),
    });
    add_named_volume(&mut moved, "data-2");
    make_provisioned(&mut moved, "data-2", 1_073_741_824);
    let mut running = requested(ServiceMode::Replicated {
        replicas: NonZeroU32::new(1).unwrap(),
    });
    add_named_volume(&mut running, "data");
    make_provisioned(&mut running, "data", 1_073_741_824);
    let mut earlier = requested(ServiceMode::Replicated {
        replicas: NonZeroU32::new(1).unwrap(),
    });
    add_named_volume(&mut earlier, "data-1");
    make_provisioned(&mut earlier, "data-1", 1_073_741_824);
    let provisioned = |(machine, logical): (char, &str)| {
        let mut volume = observed_volume(machine_id(machine), logical);
        volume.options = BTreeMap::from([("size".into(), "1073741824b".into())]);
        volume.storage = DockerVolumeStorageObservation::Provisioned {
            mountpoint: MachinePath::parse(format!("/var/lib/ployz-volumes/app_{logical}"))
                .unwrap(),
            bound_bytes: NonZeroU64::new(1_073_741_824).unwrap(),
            used_bytes: 0,
            role: None,
            slot_role: None,
        };
        volume
    };
    let source = container('b', '1', &running, &service_id('a'));
    let mut stopped = container('c', '2', &earlier, &service_id('a')).into_parts();
    stopped.runtime = ContainerRuntimeObservation::Exited { code: 255 };
    let stopped = ContainerObservation::try_from(stopped).unwrap();
    let staged = |requested: &RequestedServiceSpec| {
        let mut intent = DeployIntent::apply_all(
            Namespace::parse("app").unwrap(),
            [requested],
            PlanOptions::default(),
        );
        intent
            .first_copies
            .insert(app_volume("data-2"), machine_id('2'));
        intent.moves.insert(
            app_volume("data-2"),
            ployz_core::VolumeMove {
                from: app_volume("data"),
                to: machine_id('2'),
                max_downtime_secs: 20,
                keep_mirror: false,
            },
        );
        intent
    };
    let intent = staged(&moved);
    let machines = || {
        ['1', '2'].map(|hex| {
            let mut observed = machine(hex, "fixture");
            observed.storage = Some(MachineStorageObservation::Ready);
            observed
        })
    };

    for (case, leftover) in [
        ("no copy there", None),
        ("a stopped copy there", Some(&stopped)),
    ] {
        let preview = preview_deploy(
            &intent,
            &DeploySnapshot {
                machines: machines().to_vec(),
                containers: [Some(&source), leftover]
                    .into_iter()
                    .flatten()
                    .cloned()
                    .collect(),
                volume_snapshot: VolumeSnapshot::try_from_observations(
                    [Some(('1', "data")), leftover.map(|_| ('2', "data-1"))]
                        .into_iter()
                        .flatten()
                        .map(provisioned)
                        .collect::<Vec<_>>(),
                )
                .expect("valid Volume Snapshot fixture"),
                ..storage_snapshot()
            },
        )
        .unwrap_or_else(|error| panic!("{case}: {error}"));
        let planned = operations(&preview);
        let handed = planned.iter().position(|operation| {
            matches!(
                operation,
                DeployOperation::ReplaceContainer(ReplacementOperation {
                    machine_id: to,
                    old_container_id,
                    hand_over: Some(hand_over),
                    ..
                }) if *to == machine_id('2')
                    && *old_container_id == container_id('b')
                    && hand_over.from == machine_id('1')
                    && hand_over.prepare.is_some()
            )
        });
        assert!(handed.is_some(), "{case}: {planned:?}");
        assert!(
            !planned.iter().any(|operation| matches!(
                operation,
                DeployOperation::PrepareVolumes { specs, .. } if specs.iter().any(|spec| spec
                    .volume_graph()
                    .mounted_provisioned_volumes()
                    .filter_map(|volume| volume.source.docker_volume_name())
                    .any(|name| *name == app_volume("data-2")))
            )),
            "{case} makes the new Volume fresh: {planned:?}"
        );
        let removed = planned.iter().position(|operation| {
            matches!(
                operation,
                DeployOperation::RemoveContainer { machine_id: on, container_id: removed, .. }
                    if *on == machine_id('2') && *removed == container_id('c')
            )
        });
        assert_eq!(
            removed.is_some_and(|removed| Some(removed) < handed),
            leftover.is_some(),
            "{case}: {planned:?}"
        );
    }

    let landed = container('d', '2', &moved, &service_id('a'));
    let mut updated = moved.clone();
    updated.container.image = "ghcr.io/getployz/api:2".into();
    for (case, requested) in [
        ("an unchanged Deploy", &moved),
        ("an image update", &updated),
    ] {
        let intent = staged(requested).with_deployed_volumes([app_volume("data-2")].into());
        let preview = preview_deploy(
            &intent,
            &DeploySnapshot {
                machines: machines().to_vec(),
                containers: vec![landed.clone()],
                volume_snapshot: VolumeSnapshot::try_from_observations(vec![provisioned((
                    '2', "data-2",
                ))])
                .expect("valid Volume Snapshot fixture"),
                ..storage_snapshot()
            },
        )
        .unwrap_or_else(|error| panic!("{case} after the move: {error}"));
        let planned = operations(&preview);
        assert!(
            !planned.iter().any(|operation| matches!(
                operation,
                DeployOperation::ReplaceContainer(ReplacementOperation {
                    hand_over: Some(_),
                    ..
                })
            )),
            "{case} after the move: {planned:?}"
        );
    }
}
