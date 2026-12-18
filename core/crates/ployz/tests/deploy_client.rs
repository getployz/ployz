//! Session-level preview/confirm/run behaviour against a fake Machine.
#[path = "deploy_client/cleanup_report.rs"]
mod cleanup_report;
#[path = "deploy_client/operate.rs"]
mod operate;
#[path = "deploy_client/support.rs"]
#[expect(
    dead_code,
    reason = "the SDK agent tests share this mock and use helpers this suite does not"
)]
mod support;
use crate::support::{inspect_telemetry as inspect_telemetry_fixture, memory};
use support::*;

use std::{num::NonZeroU64, process::Stdio, sync::atomic::Ordering, time::Duration};

use ployz::deploy::{
    DeployClientExt as _, DeployError, DeployEvent, DeployIntent, DeployOperation, DeployOutcome,
    DeployWarning, ExecutionError, FailedOperation, OperationStatus, PlanError, PruneRefusal,
    VolumeFate,
};
use ployz_core::{
    ContainerId, MachineId, MachineStorageObservation, Namespace, OperationPhase,
    ProvisionedVolumeMaximumBytes, QualifiedService, RequestedServiceSpec, ServiceName,
    ServiceOutcome, ServiceResult,
};
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn exec_honors_remote_exit_while_terminal_stdin_remains_open() {
    let machine = machine('a', "one");
    let service = DeployService::new(machine.clone()).with_exec_exit(17);
    service
        .listed_containers()
        .lock()
        .unwrap()
        .push(running_container(&machine, &spec("web")));
    let (address, server) = listening(service).await;
    let command = format!(
        "{} --why=test --connect tcp://{address} exec -T web true",
        env!("CARGO_BIN_EXE_ployz")
    );
    let mut exec = tokio::process::Command::new("script")
        .args(["--quiet", "--return", "--command", &command, "/dev/null"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let terminal_stdin = exec.stdin.take().unwrap();

    let status = tokio::time::timeout(Duration::from_secs(2), exec.wait())
        .await
        .expect("CLI must exit before terminal stdin closes")
        .unwrap();

    assert_eq!(status.code(), Some(17));
    drop(terminal_stdin);
    server.abort();
}

#[tokio::test]
async fn deploy_creates_containers_owned_by_the_intent_namespace() {
    let service = DeployService::new(machine('a', "one"));
    let created = service.created_namespaces();
    let (mut client, server) = connected(service).await;
    client
        .run(
            DeployIntent::apply_one(
                Namespace::parse("shop").unwrap(),
                spec("web"),
                skip_health(),
            ),
            &CancellationToken::new(),
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        *created.lock().unwrap(),
        [Namespace::parse("shop").unwrap()]
    );
    server.abort();
}

#[tokio::test]
async fn deploy_returns_success_for_a_completed_run() {
    let machine = machine('a', "one");
    let service = DeployService::new(machine.clone());
    let (mut client, server) = connected(service).await;
    let spec = spec("web");

    let outcome = client
        .run(
            DeployIntent::apply_one(Namespace::parse("app").unwrap(), spec, skip_health()),
            &CancellationToken::new(),
            None,
        )
        .await
        .unwrap();

    let DeployOutcome::Success { completed, .. } = outcome else {
        panic!("expected success: {outcome:?}");
    };
    assert_eq!(completed.len(), 1);
    assert!(matches!(
        completed.first(),
        Some(DeployOperation::RunContainer {
            machine_id,
            spec,
            skip_health_monitor: true,
        }) if *machine_id == machine.machine.id && spec.name.as_str() == "web"
    ));
    server.abort();
}

#[tokio::test]
async fn service_lifecycle_commands_change_each_named_service_container() {
    // A stop holds each In copy out of rotation before it stops it.
    for (action, rpcs) in [("start", 2), ("stop", 4)] {
        let machine = machine('a', "one");
        let service = DeployService::new(machine.clone());
        let mut api = deployed_container(&machine, &spec("api"));
        api.try_update(|parts| parts.container_id = ContainerId::parse("2".repeat(64)).unwrap())
            .unwrap();
        service
            .listed_containers()
            .lock()
            .unwrap()
            .extend([deployed_container(&machine, &spec("web")), api]);
        let mutating_rpcs = service.mutating_rpcs();
        let (address, server) = listening(service).await;

        let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_ployz"))
            .arg("--why=test")
            .args(["service", action])
            .args(["--connect", &format!("tcp://{address}"), "web", "api"])
            .output()
            .await
            .unwrap();

        assert!(
            output.status.success(),
            "{action}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(mutating_rpcs.load(Ordering::SeqCst), rpcs, "{action}");
        server.abort();
    }
}

#[tokio::test]
async fn provisioned_volume_deploy_reaches_container_creation() {
    let mut target = machine('a', "one");
    target.storage = Some(MachineStorageObservation::Ready);
    let service = DeployService::new(target);
    let created = service.created_namespaces();
    let (mut client, server) = connected(service).await;
    let mut requested = spec("web");
    add_named_volume(&mut requested, "data");
    let mut volumes = requested.volume_graph().volumes().to_vec();
    let mounts = requested.volume_graph().mounts().to_vec();
    let source = &mut volumes
        .first_mut()
        .expect("fixture mounts one volume")
        .source;
    let (name, labels) = match source.kind() {
        ployz_core::RawVolumeSource::Ordinary { name, labels, .. } => {
            (name.clone(), labels.clone())
        }
        ployz_core::RawVolumeSource::External { .. }
        | ployz_core::RawVolumeSource::Bind { .. }
        | ployz_core::RawVolumeSource::Provisioned { .. }
        | ployz_core::RawVolumeSource::Tmpfs { .. } => unreachable!("fixture starts ordinary"),
    };
    *source = ployz_core::RawVolumeSource::Provisioned {
        name,
        maximum_bytes: ProvisionedVolumeMaximumBytes::new(NonZeroU64::new(157_286_400).unwrap()),
        labels,
        birth: None,
    }
    .admit()
    .expect("valid volume declaration");
    requested
        .set_volume_graph(ployz_core::ServiceVolumeGraph::parse(volumes, mounts).unwrap())
        .unwrap();
    let intent =
        DeployIntent::apply_one(Namespace::parse("app").unwrap(), requested, skip_health());

    let outcome = client
        .run(intent, &CancellationToken::new(), None)
        .await
        .unwrap();

    assert!(matches!(outcome, DeployOutcome::Success { .. }));
    assert_eq!(*created.lock().unwrap(), [Namespace::parse("app").unwrap()]);
    server.abort();
}

fn replicated_on_both(name: &str) -> RequestedServiceSpec {
    let mut spec = spec(name);
    spec.mode =
        serde_json::from_value(serde_json::json!({ "mode": "replicated", "replicas": 2 })).unwrap();
    spec
}

#[tokio::test]
async fn deploy_pulls_an_always_image_on_every_target_before_any_container_change() {
    let (one, two) = (machine('a', "one"), machine('b', "two"));
    let service = DeployService::new(one.clone()).with_machines(vec![one.clone(), two.clone()]);
    let (pulls, creation_pulls, created) = (
        service.image_pulls(),
        service.creation_pulls(),
        service.created_specs(),
    );
    let (mut client, server) = connected(service).await;

    let outcome = client
        .run(
            DeployIntent::apply_one(
                Namespace::parse("app").unwrap(),
                replicated_on_both("web"),
                skip_health(),
            ),
            &CancellationToken::new(),
            None,
        )
        .await
        .unwrap();

    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    assert_eq!(created.lock().unwrap().len(), 2);
    let pulls = pulls.lock().unwrap().clone();
    let pulled = pulls
        .iter()
        .map(|pull| pull.machine)
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(pulled, [one.machine.id, two.machine.id].into());
    for pull in &pulls {
        assert_eq!(pull.image, "nginx");
        assert_eq!(pull.policy, ployz_core::PullPolicy::Always);
        assert_eq!(
            pull.mutations_before, 0,
            "pulled after a Container change: {pull:?}"
        );
    }
    assert_eq!(
        creation_pulls.load(Ordering::SeqCst),
        0,
        "creation pulled an image the pull phase already placed"
    );
    server.abort();
}

#[tokio::test]
async fn a_registry_pull_failure_on_one_machine_fails_the_deploy_with_nothing_touched() {
    let (one, two) = (machine('a', "one"), machine('b', "two"));
    let service = DeployService::new(one.clone())
        .with_machines(vec![one, two.clone()])
        .fail_pulls_on(two.machine.id);
    let (mutating, created) = (service.mutating_rpcs(), service.created_specs());
    let (mut client, server) = connected(service).await;

    let outcome = client
        .run(
            DeployIntent::apply_one(
                Namespace::parse("app").unwrap(),
                replicated_on_both("web"),
                skip_health(),
            ),
            &CancellationToken::new(),
            None,
        )
        .await
        .unwrap();

    let DeployOutcome::Failed { completed, .. } = outcome else {
        panic!("expected a failed Deploy: {outcome:?}");
    };
    assert!(completed.is_empty());
    assert!(created.lock().unwrap().is_empty());
    assert_eq!(mutating.load(Ordering::SeqCst), 0);
    server.abort();
}

#[tokio::test]
async fn a_missing_image_fails_the_deploy_naming_the_image() {
    let one = machine('a', "one");
    let service = DeployService::new(one.clone())
        .missing_image()
        .fail_pulls_on(one.machine.id);
    let (mut client, server) = connected(service).await;

    let outcome = client
        .run(
            DeployIntent::apply_one(Namespace::parse("app").unwrap(), spec("web"), skip_health()),
            &CancellationToken::new(),
            None,
        )
        .await
        .unwrap();

    let DeployOutcome::Failed {
        failed: FailedOperation::Operation { error, .. },
        ..
    } = outcome
    else {
        panic!("expected a failed Deploy: {outcome:?}");
    };
    let failure = ployz_core::deploy_progress::Failure::of(&error, &[]);
    assert_eq!(
        failure.reason,
        "Image nginx not found, or its registry needs credentials"
    );
    assert_eq!(
        failure.cause,
        ["Docker responded with status code 404: nginx:latest: not found"]
    );
    server.abort();
}

#[tokio::test]
async fn an_image_absent_under_pull_policy_never_says_nothing_was_pulled() {
    let one = machine('a', "one");
    let service = DeployService::new(one.clone())
        .missing_image()
        .fail_pulls_on(one.machine.id);
    let (mut client, server) = connected(service).await;
    let mut web = spec("web");
    web.container.pull_policy = ployz_core::PullPolicy::Never;

    let outcome = client
        .run(
            DeployIntent::apply_one(Namespace::parse("app").unwrap(), web, skip_health()),
            &CancellationToken::new(),
            None,
        )
        .await
        .unwrap();

    let DeployOutcome::Failed {
        failed: FailedOperation::Operation { error, .. },
        ..
    } = outcome
    else {
        panic!("expected a failed Deploy: {outcome:?}");
    };
    assert_eq!(
        ployz_core::deploy_progress::Failure::of(&error, &[]).reason,
        "Image nginx is not on this Server, and the pull policy is Never"
    );
    server.abort();
}

#[tokio::test]
async fn volume_ensure_failure_is_reported_on_the_container_operation() {
    let machine = machine('a', "one");
    let (mut client, server) =
        connected(DeployService::new(machine.clone()).fail_create_volume("volume create failed"))
            .await;
    let mut spec = spec("web");
    add_named_volume(&mut spec, "data");

    let outcome = client
        .run(
            DeployIntent::apply_one(Namespace::parse("app").unwrap(), spec, skip_health()),
            &CancellationToken::new(),
            None,
        )
        .await
        .unwrap();

    let DeployOutcome::Failed {
        completed,
        failed,
        unexecuted,
        ..
    } = outcome
    else {
        panic!("expected partial failure: {outcome:?}");
    };
    assert!(completed.is_empty());
    assert!(matches!(
        failed,
        FailedOperation::Operation {
            operation: DeployOperation::RunContainer { spec, .. },
            error: ExecutionError::Machine {
                action: ployz_core::MachineAction::CreateContainer,
                ..
            },
        } if spec.name.as_str() == "web"
    ));
    assert!(unexecuted.is_empty());
    server.abort();
}

#[tokio::test(start_paused = true)]
async fn created_but_unverified_volume_fails_the_container_operation() {
    let machine = machine('a', "one");
    let (mut client, server, _) = connected_in_memory(
        DeployService::new(machine)
            .fail_create_volume_verification("Docker inspect response was malformed"),
    )
    .await;
    let mut spec = spec("web");
    add_named_volume(&mut spec, "data");

    let outcome = client
        .run(
            DeployIntent::apply_one(Namespace::parse("app").unwrap(), spec, skip_health()),
            &CancellationToken::new(),
            None,
        )
        .await
        .unwrap();

    let DeployOutcome::Failed {
        completed,
        failed,
        unexecuted,
        ..
    } = outcome
    else {
        panic!("expected partial failure: {outcome:?}");
    };
    assert!(completed.is_empty());
    let FailedOperation::Operation {
        operation: DeployOperation::RunContainer { .. },
        error:
            ExecutionError::Machine {
                action: ployz_core::MachineAction::CreateContainer,
                error,
            },
    } = &failed
    else {
        panic!("unexpected failed operation: {failed:?}");
    };
    assert!(
        error.message.contains("was created") && error.message.contains("could not be verified"),
        "{}",
        error.message
    );
    assert!(unexecuted.is_empty());
    server.abort();
}

#[tokio::test]
async fn deploy_surfaces_a_planning_error_instead_of_an_outcome() {
    let (mut client, server) = connected(DeployService::empty()).await;

    let error = client
        .run(
            DeployIntent::apply_one(Namespace::parse("app").unwrap(), spec("web"), skip_health()),
            &CancellationToken::new(),
            None,
        )
        .await
        .unwrap_err();

    assert!(matches!(
        error,
        DeployError::Plan(PlanError::NoEligibleMachines { .. })
    ));
    assert!(
        error
            .to_string()
            .contains("no Machines in the Deploy Snapshot"),
        "{error}"
    );
    server.abort();
}

#[tokio::test]
async fn preview_returns_operations_and_mutates_nothing() {
    let machine = machine('a', "one");
    let service = DeployService::new(machine.clone());
    let mutating = service.mutating_rpcs();
    let (mut client, server) = connected(service).await;
    let spec = spec("web");

    let preview = client
        .preview(DeployIntent::apply_one(
            Namespace::parse("app").unwrap(),
            spec,
            skip_health(),
        ))
        .await
        .unwrap();

    assert_eq!(mutating.load(Ordering::SeqCst), 0);
    assert_eq!(preview.operations.len(), 1);
    assert!(matches!(
        preview.operations.first().map(|row| &row.operation),
        Some(DeployOperation::RunContainer {
            machine_id,
            spec,
            skip_health_monitor: true,
        }) if *machine_id == machine.machine.id && spec.name.as_str() == "web"
    ));
    server.abort();
}

#[tokio::test]
async fn confirm_executes_the_previewed_operations_without_re_planning() {
    let machine = machine('a', "one");
    let spec = spec("web");
    let service = DeployService::new(machine.clone());
    let mutating = service.mutating_rpcs();
    let listed = service.listed_containers();
    let (mut client, server) = connected(service).await;
    let intent = DeployIntent::apply_one(
        Namespace::parse("app").unwrap(),
        spec.clone(),
        skip_health(),
    );

    let preview = client.preview(intent).await.unwrap();
    assert_eq!(mutating.load(Ordering::SeqCst), 0);
    assert!(matches!(
        preview.operations.first().map(|row| &row.operation),
        Some(DeployOperation::RunContainer { spec, .. }) if spec.name.as_str() == "web"
    ));

    listed
        .lock()
        .unwrap()
        .push(running_container(&machine, &spec));

    let outcome = client
        .confirm(&preview, &CancellationToken::new(), None)
        .await;
    assert!(mutating.load(Ordering::SeqCst) > 0);
    let DeployOutcome::Success { completed, .. } = outcome else {
        panic!("expected success: {outcome:?}");
    };
    assert_eq!(completed.len(), 1);
    assert!(
        matches!(
            completed.first(),
            Some(DeployOperation::RunContainer { spec, .. }) if spec.name.as_str() == "web"
        ),
        "confirm must execute the previewed RunContainer: {completed:?}"
    );
    server.abort();
}

#[tokio::test]
async fn preview_rejects_a_visible_owner_of_the_hostname() {
    let mut machine = machine('a', "one");
    machine.machine.public_ip = Some("192.0.2.1".parse().unwrap());
    let service = DeployService::new(machine.clone());
    let mut owner_spec: RequestedServiceSpec = serde_json::from_value(serde_json::json!({
        "name": "web",
        "mode": { "mode": "replicated", "replicas": 1 },
        "container": { "image": "nginx", "pull_policy": "always" },
        "ports": [{
            "mode": "ingress",
            "hostname": "api.opaque.ployz.example",
            "load_balancer_port": 80,
            "container_port": 8080,
            "http_protocol": "http"
        }]
    }))
    .unwrap();
    let mut owner = running_container(&machine, &owner_spec);
    owner
        .try_update(|parts| parts.namespace = Namespace::parse("blog").unwrap())
        .unwrap();
    service.listed_containers().lock().unwrap().push(owner);
    let (mut client, server) = connected(service).await;
    owner_spec.name = ployz_core::ServiceName::parse("api").unwrap();

    let error = client
        .preview(DeployIntent::apply_one(
            Namespace::parse("shop").unwrap(),
            owner_spec,
            skip_health(),
        ))
        .await
        .unwrap_err();

    assert!(matches!(
        &error,
        DeployError::Plan(PlanError::HostnameConflict { hostname, owner, .. })
            if hostname.as_str() == "api.opaque.ployz.example"
                && *owner == QualifiedService::parse("blog/web").unwrap()
    ));
    assert_eq!(
        error.to_string(),
        "hostname api.opaque.ployz.example is already published by blog/web: remove it from that Service first, or use another hostname"
    );
    server.abort();
}

#[tokio::test]
async fn preview_surfaces_a_planning_error_instead_of_a_preview() {
    let (mut client, server) = connected(DeployService::empty()).await;

    let error = client
        .preview(DeployIntent::apply_one(
            Namespace::parse("app").unwrap(),
            spec("web"),
            skip_health(),
        ))
        .await
        .unwrap_err();

    assert!(matches!(
        error,
        DeployError::Plan(PlanError::NoEligibleMachines { .. })
    ));
    server.abort();
}

#[tokio::test]
async fn preview_namespace_removal_refuses_the_reserved_namespace() {
    let (mut client, server) = connected(DeployService::empty()).await;
    let error = client
        .preview_namespace_removal(&Namespace::system(), VolumeFate::Preserve)
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        DeployError::Namespace(ployz::namespace::NamespaceError::Reserved { .. })
    ));
    server.abort();
}

#[tokio::test]
async fn confirm_ignores_changed_preview_payload_and_replays_with_fresh_pending_rows() {
    let machine = machine('a', "one");
    let target = machine.machine.id;
    let service = DeployService::new(machine);
    let created = service.created_specs();
    let (mut client, server) = connected(service).await;
    let plan = client
        .preview(DeployIntent::apply_one(
            Namespace::parse("app").unwrap(),
            spec("web"),
            skip_health(),
        ))
        .await
        .unwrap();
    let mut displayed: ployz_core::DeployPreview =
        serde_json::from_value(serde_json::to_value(plan.preview()).unwrap()).unwrap();
    displayed.namespace = Namespace::parse("forged").unwrap();
    let row = displayed.operations.first_mut().unwrap();
    row.machine_id = MachineId::random();
    row.index = 42;
    row.status = OperationStatus::Completed;
    row.operation = DeployOperation::RemoveContainer {
        machine_id: row.machine_id,
        container_id: ContainerId::parse("f".repeat(64)).unwrap(),
        purpose: ployz_core::RemoveContainerPurpose::Rollout,
        anonymous_volumes: ployz_core::AnonymousVolumes::keep(),
    };

    for _ in 0..2 {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let outcome = client
            .confirm(&plan, &CancellationToken::new(), Some(tx))
            .await;
        let first = rx.recv().await.expect("first progress event");
        let DeployEvent::Progress {
            rows,
            completed,
            total,
            ..
        } = first
        else {
            panic!("expected initial progress");
        };
        assert_eq!((completed, total), (0, 1));
        let row = rows.first().unwrap();
        assert_eq!(row.index, 0);
        assert_eq!(row.machine_id, target);
        assert_eq!(row.operation.machine_id(), target);
        assert_eq!(row.status, OperationStatus::Pending);
        assert!(matches!(
            row.operation,
            DeployOperation::RunContainer { .. }
        ));
        assert!(matches!(outcome, DeployOutcome::Success { .. }));
        while let Ok(event) = rx.try_recv() {
            if let DeployEvent::Progress { rows, .. } = event {
                assert!(
                    rows.iter()
                        .all(|row| row.machine_id == target && row.index == 0)
                );
            }
        }
    }
    let created = created.lock().unwrap();
    assert_eq!(created.len(), 2);
    assert!(created.iter().all(|spec| spec.name.as_str() == "web"));
    server.abort();
}

#[tokio::test]
async fn empty_target_is_noop_and_confirm_succeeds_with_zero_operations() {
    let machine = machine('a', "one");
    let (mut client, server) = connected(DeployService::new(machine)).await;
    let preview = client
        .preview(DeployIntent::new(
            Namespace::parse("app").unwrap(),
            Vec::new(),
            skip_health(),
        ))
        .await
        .unwrap();
    assert!(preview.noop());
    assert!(preview.operations.is_empty());
    let outcome = client
        .confirm(&preview, &CancellationToken::new(), None)
        .await;
    assert_eq!(
        outcome,
        DeployOutcome::Success {
            completed: Vec::new(),
            services: Vec::new(),
        }
    );
    server.abort();
}

#[tokio::test]
async fn full_preview_confirms_prune_operations_without_replanning() {
    let machine = machine('a', "one");
    let service = DeployService::new(machine.clone());
    let mut debug = running_container(&machine, &spec("debug"));
    debug
        .try_update(|parts| parts.container_id = ContainerId::parse("2".repeat(64)).unwrap())
        .unwrap();
    service.listed_containers().lock().unwrap().push(debug);
    let (mut client, server) = connected(service).await;
    let preview = client
        .preview(DeployIntent::apply_all(
            Namespace::parse("app").unwrap(),
            [&spec("web")],
            skip_health(),
        ))
        .await
        .unwrap();
    assert_eq!(preview.prune_refusal, None);
    assert!(
        preview.operations.iter().any(|row| {
            matches!(
                row.operation,
                DeployOperation::RemoveContainer { container_id, .. }
                    if container_id.as_str() == "2".repeat(64)
            )
        }),
        "full preview must include the prune: {:?}",
        preview.operations
    );
    let planned: Vec<_> = preview
        .operations
        .iter()
        .map(|row| row.operation.clone())
        .collect();
    let outcome = client
        .confirm(&preview, &CancellationToken::new(), None)
        .await;
    assert_eq!(
        outcome,
        DeployOutcome::Success {
            completed: planned,
            services: vec![ServiceOutcome {
                service: ServiceName::parse("web").unwrap(),
                result: ServiceResult::New,
            }],
        }
    );
    server.abort();
}

#[tokio::test]
async fn partial_preview_does_not_prune_an_unselected_imperative_service() {
    let machine = machine('a', "one");
    let service = DeployService::new(machine.clone());
    let mut debug = running_container(&machine, &spec("debug"));
    debug
        .try_update(|parts| parts.container_id = ContainerId::parse("2".repeat(64)).unwrap())
        .unwrap();
    service.listed_containers().lock().unwrap().push(debug);
    let (mut client, server) = connected(service).await;
    let preview = client
        .preview(DeployIntent::apply_one(
            Namespace::parse("app").unwrap(),
            spec("web"),
            skip_health(),
        ))
        .await
        .unwrap();
    assert_eq!(preview.prune_refusal, Some(PruneRefusal::SelectedServices));
    assert!(
        !preview
            .operations
            .iter()
            .any(|row| matches!(row.operation, DeployOperation::RemoveContainer { .. })),
        "partial preview must not prune: {:?}",
        preview.operations
    );
    server.abort();
}

#[tokio::test]
async fn abort_during_health_wait_settles_a_cancelled_outcome() {
    let machine = machine('a', "one");
    let service = DeployService::new(machine).hold_health();
    let (mut client, server) = connected(service).await;
    let mut options = skip_health();
    options.skip_health_monitor = false;
    let preview = client
        .preview(DeployIntent::apply_one(
            Namespace::parse("app").unwrap(),
            health_spec("web"),
            options,
        ))
        .await
        .unwrap();
    let cancel = CancellationToken::new();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let running = client.confirm(&preview, &cancel, Some(tx));
    tokio::pin!(running);
    loop {
        tokio::select! {
            event = rx.recv() => {
                let Some(event) = event else { break };
                if let DeployEvent::Progress { rows, .. } = &event
                    && rows.iter().any(|row| {
                        matches!(
                            &row.status,
                            OperationStatus::Running {
                                phase: OperationPhase::CreatingContainer,
                                ..
                            }
                        )
                    })
                {
                    cancel.cancel();
                }
            }
            outcome = &mut running => {
                let DeployOutcome::Failed { failed, .. } = outcome else {
                    panic!("expected cancelled failure: {outcome:?}");
                };
                assert!(matches!(
                    failed,
                    FailedOperation::Operation {
                        error: ExecutionError::Cancelled,
                        ..
                    }
                ));
                break;
            }
        }
    }
    server.abort();
}

#[tokio::test]
async fn preview_includes_dns_warnings() {
    let mut machine = machine('a', "one");
    machine.machine.public_ip = Some("192.0.2.1".parse().unwrap());
    let service = DeployService::new(machine);
    let mutating = service.mutating_rpcs();
    let (mut client, server) = connected(service).await;
    let spec: RequestedServiceSpec = serde_json::from_value(serde_json::json!({
        "name": "web",
        "mode": { "mode": "replicated", "replicas": 1 },
        "container": { "image": "nginx", "pull_policy": "always" },
        "ports": [
            {
                "mode": "ingress",
                "hostname": "preview-deploy.invalid",
                "load_balancer_port": 80,
                "container_port": 8080,
                "http_protocol": "http"
            }
        ]
    }))
    .unwrap();

    let preview = client
        .preview(DeployIntent::apply_one(
            Namespace::parse("app").unwrap(),
            spec,
            skip_health(),
        ))
        .await
        .unwrap();

    assert_eq!(mutating.load(Ordering::SeqCst), 0);
    assert!(
        preview.warnings.iter().any(|warning| match warning {
            DeployWarning::IngressHostname { message } => {
                message.contains("preview-deploy.invalid")
                    && message.contains("192.0.2.1")
                    && !message.to_ascii_lowercase().contains("certificate")
            }
            DeployWarning::ObservationFailed { .. }
            | DeployWarning::ObservationOmitted { .. }
            | DeployWarning::StorageHeadroom { .. }
            | DeployWarning::RetiredDiskDisclaimer
            | DeployWarning::StorageObservationUnknown { .. }
            | DeployWarning::LeftRunning { .. }
            | DeployWarning::CleanupUnconfirmed { .. }
            | DeployWarning::MixedAfterReturn { .. }
            | DeployWarning::RouteReadUnanswered { .. }
            | DeployWarning::ObserverRelativeHostnameConflict
            | DeployWarning::SkippedDependencyHealth { .. }
            | DeployWarning::ImagePortMismatch { .. }
            | DeployWarning::MovedOff { .. }
            | DeployWarning::CopiesShare { .. }
            | DeployWarning::NotInStore { .. }
            | DeployWarning::SnapshotMissed { .. }
            | DeployWarning::Moved { .. }
            | DeployWarning::WentBack { .. }
            | DeployWarning::Unrecognized => false,
        }),
        "DNS warning must match the CLI body: {:?}",
        preview.warnings
    );
    server.abort();
}
