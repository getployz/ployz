use crate::cluster::Call;
use crate::deploy::DeployClientExt as _;
use std::{process, time::Duration};

use crate::{
    connect::Client,
    deploy::{
        DeployOperation, DeployOutcome, DeployPlan, ExecutionError, FailedOperation, HookFailure,
        ReplacementCompensation, ReplacementOperation, StopAttempt,
    },
};
use ployz_core::{
    ContainerId, ContainerKind, ContainerLocator, ContainerObservation, ContainerPath,
    ContainerRuntimeObservation, ContainerWant, CreationKey, DockerVolumeName, Drain,
    EnsureContainerRequest, InspectContainerRequest, Machine, MachineId, MachineTarget, Namespace,
    NewContainer, ResolvedServiceSpec, RunRotation, RunTarget, ServiceId, ServiceMount,
    ServiceVolume, ServiceVolumeGraph, ServiceVolumeReference, SlotKey, UpdateOrder, op,
};
use ployz_testkit::{Cluster, ClusterPlan};
use tokio_util::sync::CancellationToken;

/// The Deploy executes in-process here, and a debug build's Deploy outgrows a test
/// thread's 2 MiB, so it runs on 16 MiB as the CLI runner's thread does.
#[test]
#[ignore = "informing: requires the privileged Ployz testkit image"]
fn deploy_execution_preserves_partial_effects_and_never_repairs_them() {
    let ran = std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(preserves_partial_effects_and_never_repairs_them());
        })
        .unwrap()
        .join();
    if let Err(panic) = ran {
        std::panic::resume_unwind(panic);
    }
}

async fn preserves_partial_effects_and_never_repairs_them() {
    let plan = ClusterPlan::new(&format!("l3-deploy-{}", process::id()), 2).unwrap();
    let cluster = Cluster::create(plan).unwrap();
    let machines = cluster.initialize_two().await.unwrap();
    let direct = cluster.api_address(0).unwrap();
    let mut client = crate::connect::connect(
        std::path::Path::new("/missing-ployz-test-config"),
        Some(&direct),
        None,
    )
    .await
    .unwrap();
    assert_target_local_volume(&cluster, &mut client, &machines[1]).await;
    assert_startup_health_outcomes(&cluster, &mut client, &machines[0]).await;
    assert_unreachable_middle_keeps_prefix(&cluster, &mut client, &machines).await;
    assert_replacement_health_compensation(&cluster, &mut client, &machines[0]).await;
    assert_failed_hooks_are_retained_and_rerun(&cluster, &mut client, &machines[0]).await;
    assert_unhealthy_service_is_not_repaired(&cluster, &mut client, &machines).await;
}

async fn assert_startup_health_outcomes(cluster: &Cluster, client: &mut Client, machine: &Machine) {
    let healthy_id = ServiceId::random();
    let mut healthy = service_spec(&healthy_id, "healthy-startup");
    healthy.container.healthcheck = Some(healthcheck("true", 2));
    healthy.update.monitor_millis = Some(3_000);
    let healthy_plan = deploy_plan(vec![run_with_health_monitor(machine, &healthy)]);
    let healthy_outcome = client
        .confirm(&healthy_plan, &CancellationToken::new(), None)
        .await;
    assert!(matches!(
        healthy_outcome,
        crate::deploy::DeployOutcome::Success { .. }
    ));
    let healthy_containers = wait_for_service(client, &healthy_id, 1).await;
    assert!(matches!(
        healthy_containers.first().unwrap().runtime,
        ContainerRuntimeObservation::Running {
            health: ployz_core::HealthObservation::Healthy
        }
    ));
    remove_all(client, healthy_containers).await;

    let unhealthy_id = ServiceId::random();
    let mut unhealthy = service_spec(&unhealthy_id, "unhealthy-startup");
    unhealthy.container.healthcheck = Some(healthcheck("false", 1));
    unhealthy.update.monitor_millis = Some(1_000);
    let unhealthy_plan = deploy_plan(vec![run_with_health_monitor(machine, &unhealthy)]);
    assert!(matches!(
        client
            .confirm(&unhealthy_plan, &CancellationToken::new(), None)
            .await,
        DeployOutcome::Failed {
            failed: FailedOperation::Operation {
                error: ExecutionError::Health { .. },
                ..
            },
            ..
        }
    ));
    let unhealthy_containers = wait_for_service(client, &unhealthy_id, 1).await;
    wait_for_runtime(
        client,
        machine,
        &unhealthy_containers.first().unwrap().container_id,
        ContainerRuntimeObservation::Running {
            health: ployz_core::HealthObservation::Unhealthy,
        },
    )
    .await;
    remove_all(client, unhealthy_containers).await;

    for (name, healthcheck) in [
        ("crash-with-healthcheck", Some(healthcheck("true", 1))),
        ("crash-without-healthcheck", None),
    ] {
        let service_id = ServiceId::random();
        let mut crashing = service_spec(&service_id, name);
        crashing.container.command = vec!["sh".into(), "-c".into(), "exit 23".into()];
        crashing.container.healthcheck = healthcheck;
        crashing.update.monitor_millis = Some(1_000);
        let plan = deploy_plan(vec![run_with_health_monitor(machine, &crashing)]);
        let outcome = client.confirm(&plan, &CancellationToken::new(), None).await;
        assert!(
            matches!(
                outcome,
                DeployOutcome::Failed {
                    failed: FailedOperation::Operation {
                        error: ExecutionError::Health { .. },
                        ..
                    },
                    ..
                }
            ),
            "{outcome:?}"
        );
        let retained = wait_for_service(client, &service_id, 1).await;
        wait_for_runtime(
            client,
            machine,
            &retained.first().unwrap().container_id,
            ContainerRuntimeObservation::Restarting,
        )
        .await;
        assert!(docker_exists(
            cluster,
            0,
            &retained.first().unwrap().container_id
        ));
        remove_all(client, retained).await;
    }
}

async fn assert_target_local_volume(cluster: &Cluster, client: &mut Client, machine: &Machine) {
    let volume = named_volume("deploy-data", "ployz-l3-deploy-data");
    let service_id = ServiceId::random();
    let mut spec = service_spec(&service_id, "volume-owner");
    let reference = volume.reference.clone();
    spec.set_volume_graph(
        ServiceVolumeGraph::parse(
            vec![volume],
            vec![ServiceMount {
                volume: reference,
                target: ContainerPath::parse("/data").unwrap(),
                read_only: false,
                no_copy: false,
                subpath: None,
            }],
        )
        .unwrap()
        .scope_to_namespace(&Namespace::parse("app").unwrap())
        .unwrap()
        .try_into()
        .unwrap(),
    )
    .unwrap();
    let plan = deploy_plan(vec![run_without_health_monitor(machine, &spec)]);

    let outcome = client.confirm(&plan, &CancellationToken::new(), None).await;

    assert!(
        matches!(outcome, crate::deploy::DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    assert!(
        cluster
            .machine_shell(1, "docker volume inspect app_ployz-l3-deploy-data")
            .is_ok()
    );
    assert!(
        cluster
            .machine_shell(0, "docker volume inspect app_ployz-l3-deploy-data")
            .is_err()
    );
    let containers = wait_for_service(client, &service_id, 1).await;
    remove_all(client, containers).await;
    cluster
        .machine_shell(1, "docker volume rm app_ployz-l3-deploy-data")
        .unwrap();
}

async fn assert_unreachable_middle_keeps_prefix(
    cluster: &Cluster,
    client: &mut Client,
    machines: &[Machine; 2],
) {
    let service_id = ServiceId::random();
    let spec = service_spec(&service_id, "partial-deploy");
    let operations = vec![
        run_without_health_monitor(&machines[0], &spec),
        run_without_health_monitor(
            &machines[1],
            &service_spec(&ServiceId::random(), "unreachable"),
        ),
        run_without_health_monitor(&machines[0], &spec),
    ];
    let plan = deploy_plan(operations.clone());
    cluster.remote_machine_api_rule(0, "--insert").unwrap();

    let outcome = client.confirm(&plan, &CancellationToken::new(), None).await;

    cluster.remote_machine_api_rule(0, "--delete").unwrap();
    let DeployOutcome::Failed {
        completed,
        failed,
        unexecuted,
        ..
    } = &outcome
    else {
        panic!("expected unreachable-middle failure: {outcome:?}");
    };
    assert_eq!(completed, operations.get(..1).unwrap());
    assert!(matches!(
        failed,
        FailedOperation::Operation {
            error: ExecutionError::Machine { error, .. },
            ..
        } if error.code == ployz_core::RpcErrorCode::Unavailable
    ));
    assert_eq!(unexecuted, operations.get(2..).unwrap());
    let containers = wait_for_service(client, &service_id, 1).await;
    assert_eq!(containers.len(), 1);
    assert_eq!(containers.first().unwrap().machine_id, machines[0].id);
    remove_all(client, containers).await;
}

async fn assert_replacement_health_compensation(
    cluster: &Cluster,
    client: &mut Client,
    machine: &Machine,
) {
    for order in [UpdateOrder::StartFirst, UpdateOrder::StopFirst] {
        let service_id = ServiceId::random();
        let old_spec = service_spec(&service_id, "replace-health");
        let old = run_container(client, machine.id, old_spec.clone()).await;
        wait_running(client, machine, &old).await;

        let mut failing = old_spec;
        failing.container.healthcheck = Some(healthcheck("false", 1));
        failing.update.order = order;
        failing.update.monitor_millis = Some(0);
        let suffix_spec = service_spec(&ServiceId::random(), "untouched-suffix");
        let operations = vec![
            DeployOperation::ReplaceContainer(ReplacementOperation {
                machine_id: machine.id,
                old_container_id: old,
                spec: failing,
                skip_health_monitor: false,
                hand_over: None,
            }),
            run_without_health_monitor(machine, &suffix_spec),
        ];
        let plan = deploy_plan(operations.clone());

        let outcome = client.confirm(&plan, &CancellationToken::new(), None).await;

        let DeployOutcome::Failed {
            failed:
                FailedOperation::Replacement {
                    error: ExecutionError::Health { container_id, .. },
                    compensation,
                    ..
                },
            unexecuted,
            ..
        } = &outcome
        else {
            panic!("unexpected replacement failure: {outcome:?}");
        };
        assert!(match (order, compensation) {
            (
                UpdateOrder::StartFirst,
                ReplacementCompensation::OldUntouched { stop_new_container },
            ) => stop_new_container.stopped(),
            (
                UpdateOrder::StopFirst,
                ReplacementCompensation::OldStopped {
                    stop_new_container,
                    restore_old_container,
                },
            ) => {
                stop_new_container
                    .as_ref()
                    .is_some_and(StopAttempt::stopped)
                    && restore_old_container.restored()
            }
            _ => false,
        });
        assert_eq!(unexecuted, operations.get(1..).unwrap());
        let failed_new = *container_id;
        assert!(docker_running(cluster, 0, &old));
        assert!(!docker_running(cluster, 0, &failed_new));
        assert!(
            cluster
                .machine_shell(0, &format!("docker inspect {failed_new}"))
                .is_ok()
        );
        let retained = wait_for_service(client, &service_id, 2).await;
        assert!(
            retained
                .iter()
                .any(|container| container.container_id == old)
        );
        assert!(
            retained
                .iter()
                .any(|container| container.container_id == failed_new)
        );
        remove_all(client, retained).await;
    }
}

async fn assert_failed_hooks_are_retained_and_rerun(
    cluster: &Cluster,
    client: &mut Client,
    machine: &Machine,
) {
    let nonzero_id = ServiceId::random();
    let mut nonzero = service_spec(&nonzero_id, "hook-nonzero");
    nonzero.pre_deploy = Some(ployz_core::PreDeployHook {
        command: vec!["sh".into(), "-c".into(), "exit 7".into()]
            .try_into()
            .unwrap(),
        environment: Default::default(),
        privileged: None,
        timeout_millis: Some(5_000),
        user: None,
    });
    let suffix =
        run_without_health_monitor(machine, &service_spec(&ServiceId::random(), "hook-suffix"));
    let plan = deploy_plan(vec![hook(machine, &nonzero), suffix.clone()]);

    let first = client.confirm(&plan, &CancellationToken::new(), None).await;
    let first_id = failed_hook_id(&first, &suffix);
    let second = client.confirm(&plan, &CancellationToken::new(), None).await;
    let second_id = failed_hook_id(&second, &suffix);
    assert_ne!(first_id, second_id);
    assert!(docker_exists(cluster, 0, &first_id));
    assert!(docker_exists(cluster, 0, &second_id));

    let timeout_id = ServiceId::random();
    let mut timeout = service_spec(&timeout_id, "hook-timeout");
    timeout.pre_deploy = Some(ployz_core::PreDeployHook {
        command: vec!["sleep".into(), "30".into()].try_into().unwrap(),
        environment: Default::default(),
        privileged: None,
        timeout_millis: Some(50),
        user: None,
    });
    let timeout_plan = deploy_plan(vec![hook(machine, &timeout), suffix]);
    let timed_out = client
        .confirm(&timeout_plan, &CancellationToken::new(), None)
        .await;
    let DeployOutcome::Failed {
        failed:
            FailedOperation::Operation {
                error:
                    ExecutionError::Hook {
                        container_id,
                        failure: HookFailure::TimedOut { stop_error: None },
                    },
                ..
            },
        ..
    } = timed_out
    else {
        panic!("unexpected timed-out hook outcome: {timed_out:?}");
    };
    let timed_out_id = container_id;
    assert!(docker_exists(cluster, 0, &timed_out_id));
    assert!(!docker_running(cluster, 0, &timed_out_id));

    let retained = wait_for_service(client, &nonzero_id, 2).await;
    remove_all(client, retained).await;
    let retained = wait_for_service(client, &timeout_id, 1).await;
    remove_all(client, retained).await;
}

async fn assert_unhealthy_service_is_not_repaired(
    cluster: &Cluster,
    client: &mut Client,
    machines: &[Machine; 2],
) {
    let service_id = ServiceId::random();
    let mut spec = service_spec(&service_id, "no-repair");
    spec.container.healthcheck = Some(healthcheck("false", 1));
    // Started directly: a Deploy would refuse to finish on an unhealthy Container.
    run_container(client, machines[0].id, spec).await;
    let before = wait_for_service(client, &service_id, 1).await;
    let id = before.first().unwrap().container_id;
    // real-wait: gives the real cluster's repair loop time to act; a repair that never happens emits no event
    tokio::time::sleep(Duration::from_secs(3)).await;
    let after = wait_for_service(client, &service_id, 1).await;
    assert_eq!(after.first().unwrap().container_id, id);
    assert_eq!(after.first().unwrap().machine_id, machines[0].id);
    assert_eq!(docker_health(cluster, 0, &id).as_deref(), Some("unhealthy"));
    remove_all(client, after).await;
}

fn failed_hook_id(
    outcome: &crate::deploy::DeployOutcome<ExecutionError>,
    suffix: &DeployOperation,
) -> ContainerId {
    let DeployOutcome::Failed {
        failed:
            FailedOperation::Operation {
                error:
                    ExecutionError::Hook {
                        container_id,
                        failure: HookFailure::Exit { code: 7 },
                    },
                ..
            },
        unexecuted,
        ..
    } = outcome
    else {
        panic!("unexpected hook outcome: {outcome:?}");
    };
    assert_eq!(unexecuted, &vec![suffix.clone()]);
    *container_id
}

fn deploy_plan(operations: Vec<DeployOperation>) -> DeployPlan {
    DeployPlan::for_execution_test(operations, Namespace::parse("app").unwrap())
}

fn named_volume(reference: &str, name: &str) -> ServiceVolume {
    ServiceVolume {
        reference: ServiceVolumeReference::parse(reference).unwrap(),
        source: ployz_core::RawVolumeSource::Ordinary {
            name: DockerVolumeName::parse(name).unwrap(),
            driver: ployz_core::VolumeDriver::parse("local", Default::default()).unwrap(),
            labels: Default::default(),
            birth: None,
        }
        .admit()
        .expect("valid volume declaration"),
    }
}

fn run_without_health_monitor(machine: &Machine, spec: &ResolvedServiceSpec) -> DeployOperation {
    DeployOperation::RunContainer {
        machine_id: machine.id,
        spec: spec.clone(),
        skip_health_monitor: true,
    }
}

fn run_with_health_monitor(machine: &Machine, spec: &ResolvedServiceSpec) -> DeployOperation {
    DeployOperation::RunContainer {
        machine_id: machine.id,
        spec: spec.clone(),
        skip_health_monitor: false,
    }
}

fn hook(machine: &Machine, spec: &ResolvedServiceSpec) -> DeployOperation {
    DeployOperation::RunHook {
        machine_id: machine.id,
        spec: spec.clone(),
        old_hook_containers: Vec::new(),
    }
}

fn service_spec(service_id: &ServiceId, name: &str) -> ResolvedServiceSpec {
    serde_json::from_value(serde_json::json!({
        "service_id": service_id,
        "name": name,
        "mode": { "mode": "replicated", "replicas": 1 },
        "container": {
            "image": "alpine:3.23.3",
            "command": ["sleep", "30"],
            "pull_policy": "missing"
        }
    }))
    .unwrap()
}

fn healthcheck(command: &str, retries: u32) -> ployz_core::HealthcheckSpec {
    ployz_core::HealthcheckSpec::Configured(ployz_core::ConfiguredHealthcheck {
        test: ployz_core::HealthcheckCommand::parse(["CMD", command]).unwrap(),
        interval_millis: Some(50),
        timeout_millis: Some(50),
        start_period_millis: None,
        start_interval_millis: None,
        retries: Some(retries),
        deadline_millis: None,
    })
}

async fn poll_again(interval: Duration) {
    // real-wait: polls the real cluster's RPC for a state change it does not stream
    tokio::time::sleep(interval).await;
}

async fn wait_running(client: &mut Client, machine: &Machine, container_id: &ContainerId) {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if inspect_container(client, machine.id, *container_id)
                .await
                .is_ok_and(|container| {
                    matches!(
                        container.runtime,
                        ContainerRuntimeObservation::Running { .. }
                    )
                })
            {
                break;
            }
            poll_again(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
}

async fn wait_for_service(
    client: &mut Client,
    service_id: &ServiceId,
    count: usize,
) -> Vec<ContainerObservation> {
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if let Ok(live) = client
                .live_services(ployz_core::EnvironmentValues::Redacted)
                .await
                && let Some(service) = live
                    .services()
                    .into_iter()
                    .find(|service| service.service_id == *service_id)
            {
                let containers = service
                    .members()
                    .map(|container| container.as_observation().clone())
                    .collect::<Vec<_>>();
                if containers.len() == count {
                    return containers;
                }
            }
            poll_again(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap()
}

async fn wait_for_runtime(
    client: &mut Client,
    machine: &Machine,
    container_id: &ContainerId,
    expected: ContainerRuntimeObservation,
) {
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if inspect_container(client, machine.id, *container_id)
                .await
                .is_ok_and(|container| container.runtime == expected)
            {
                break;
            }
            poll_again(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap()
}

async fn remove_all(client: &mut Client, containers: Vec<ContainerObservation>) {
    for container in containers {
        remove_container(client, container.machine_id, container.container_id).await;
    }
}

async fn run_container(
    client: &mut Client,
    machine_id: MachineId,
    resolved_spec: ResolvedServiceSpec,
) -> ContainerId {
    let slot = SlotKey {
        namespace: Namespace::parse("app").unwrap(),
        service: resolved_spec.name.clone(),
        kind: ContainerKind::ServiceContainer,
        creation_key: CreationKey::try_from(uuid::Uuid::new_v4().to_string()).unwrap(),
    };
    ensure(
        client,
        machine_id,
        ContainerWant::Running {
            container: RunTarget::New(NewContainer {
                r#gen: ployz_core::Gen::FIRST,
                slot,
                resolved_spec,
                deployment_id: None,
                registry_auth: None,
                registry_login: None,
                image_prepared: false,
                answer: ployz_core::AnswerWhen::Started,
                image_id: None,
                replaces: None,
                source_built: None,
            }),
            rotation: RunRotation::Pending,
            run: None,
        },
    )
    .await
    .present()
    .unwrap()
    .container_id
}

async fn ensure(
    client: &mut Client,
    machine_id: MachineId,
    want: ContainerWant,
) -> ployz_core::ContainerNow {
    client
        .call::<op::EnsureContainer>(
            EnsureContainerRequest {
                deploy_lease: None,
                want,
                rule: None,
                versions: Vec::new(),
            },
            Call::converging().to(&MachineTarget::from(&machine_id)),
        )
        .await
        .unwrap()
        .into_result()
        .unwrap()
}

async fn inspect_container(
    client: &mut Client,
    machine_id: MachineId,
    container_id: ContainerId,
) -> Result<ContainerObservation, crate::connect::ConnectError> {
    client
        .call::<op::InspectContainer>(
            InspectContainerRequest { container_id },
            Call::target_read(&MachineTarget::from(&machine_id)),
        )
        .await
        .map(|details| details.container)
}

async fn remove_container(client: &mut Client, machine_id: MachineId, container_id: ContainerId) {
    ensure(
        client,
        machine_id,
        ContainerWant::Gone {
            container: ContainerLocator::Id(container_id),
            drain: Drain::NONE,
            anonymous_volumes: ployz_core::AnonymousVolumes::keep(),
        },
    )
    .await;
}

fn docker_exists(cluster: &Cluster, machine_index: usize, container_id: &ContainerId) -> bool {
    cluster
        .machine_shell(machine_index, &format!("docker inspect {container_id}"))
        .is_ok()
}

fn docker_running(cluster: &Cluster, machine_index: usize, container_id: &ContainerId) -> bool {
    cluster
        .machine_shell(
            machine_index,
            &format!("docker inspect --format '{{{{.State.Running}}}}' {container_id}"),
        )
        .is_ok_and(|value| value.trim() == "true")
}

fn docker_health(
    cluster: &Cluster,
    machine_index: usize,
    container_id: &ContainerId,
) -> Option<String> {
    cluster
        .machine_shell(
            machine_index,
            &format!(
                "docker inspect --format '{{{{if .State.Health}}}}{{{{.State.Health.Status}}}}{{{{end}}}}' {container_id}"
            ),
        )
        .ok()
        .map(|value| value.trim().to_owned())
}
