use super::*;
use ployz_core::OperationStatus;
use ployz_core::RunRotation;
use ployz_core::labels::CREATION_KEY;
use ployz_core::{MachineName, OperationRow};

#[tokio::test]
async fn dispatches_the_complete_algebra() {
    let first = machine('1');
    let second = machine('2');
    let old = container('a');
    let removed = container('b');
    let hook = container('c');
    let new_run = container('d');
    let replacement = container('e');
    let new_hook = container('f');
    let bind_conflict = container('8');
    let nested = container('9');
    let service = spec(None, None, None);
    let hook_spec = spec(None, None, Some(5_000));
    let operations = vec![
        DeployOperation::RunContainer {
            machine_id: first,
            spec: service.clone(),
            skip_health_monitor: true,
        },
        DeployOperation::StopContainer {
            machine_id: first,
            container_id: old,
            purpose: ployz_core::StopContainerPurpose::Lifecycle,
        },
        DeployOperation::StopContainer {
            machine_id: first,
            container_id: bind_conflict,
            purpose: ployz_core::StopContainerPurpose::FreeHostPorts,
        },
        DeployOperation::RemoveContainer {
            machine_id: first,
            container_id: removed,
            purpose: ployz_core::RemoveContainerPurpose::Rollout,
            anonymous_volumes: ployz_core::AnonymousVolumes::keep(),
        },
        DeployOperation::ReplaceContainer(ReplacementOperation {
            machine_id: first,
            old_container_id: old,
            spec: service.clone(),
            skip_health_monitor: true,
            hand_over: None,
        }),
        DeployOperation::StopHook {
            machine_id: second,
            container_id: hook,
        },
        DeployOperation::RunHook {
            machine_id: first,
            spec: hook_spec,
            old_hook_containers: vec![(second, hook)],
        },
        DeployOperation::RunContainer {
            machine_id: second,
            spec: service,
            skip_health_monitor: true,
        },
        DeployOperation::RemoveVolume {
            id: DockerVolumeId {
                machine_id: first,
                name: DockerVolumeName::parse("data").unwrap(),
            }
            .into(),
        },
    ];
    let plan = operations.clone();
    let client = Scripted::new(vec![
        created(Call::Run(first, ContainerKind::ServiceContainer), &new_run),
        observed(Call::Inspect(first, old), running()),
        ok(Call::Stop(first, old)),
        observed(Call::Inspect(first, bind_conflict), running()),
        ok(Call::Stop(first, bind_conflict)),
        created(
            Call::Run(first, ContainerKind::ServiceContainer),
            &replacement,
        ),
        ok(Call::StopNow(second, hook)),
        ok(Call::Discard(second, hook)),
        created(Call::Run(first, ContainerKind::PreDeployHook), &new_hook),
        observed(Call::Inspect(first, new_hook), exited(0)),
        created(Call::Run(second, ContainerKind::ServiceContainer), &nested),
        ok(Call::RemoveVolume(DockerVolumeId {
            machine_id: first,
            name: DockerVolumeName::parse("data").unwrap(),
        })),
        observed(Call::Inspect(first, old), running()),
        observed(Call::Inspect(first, removed), running()),
        ok(Call::Remove(first, removed)),
        ok(Call::Remove(first, old)),
    ]);
    let client = client.with_copy(&first, &old, CopyRotation::In).with_copy(
        &first,
        &removed,
        CopyRotation::In,
    );

    let outcome = execute_with(&plan, &client, &CancellationToken::new()).await;

    assert_eq!(
        outcome,
        DeployOutcome::Success {
            completed: operations,
            services: ended(&[("api", ServiceResult::New)]),
        }
    );
    for copy in [new_run, replacement, nested] {
        assert_eq!(client.rotation(&copy), Some(CopyRotation::In));
    }
    for copy in [old, removed] {
        assert_eq!(client.rotation(&copy), None, "the old copies are removed");
    }
    client.assert_done();
}

#[tokio::test]
async fn volume_ensure_failure_is_the_container_operation_failure() {
    let machine_id = machine('1');
    let operation = run(&machine_id, spec(None, None, None), true);
    let client = Scripted::new(vec![
        failed(
            Call::Run(machine_id, ContainerKind::ServiceContainer),
            "Volume Ensure failed after creating data",
        ),
        ok(Call::DiscardSlot(
            machine_id,
            ContainerKind::ServiceContainer,
        )),
    ]);

    let outcome = execute_with(
        std::slice::from_ref(&operation),
        &client,
        &CancellationToken::new(),
    )
    .await;

    assert!(matches!(
        outcome,
        DeployOutcome::Failed {
            completed,
            failed: FailedOperation::Operation {
                operation: failed,
                error: ExecutionError::Machine {
                    action: MachineAction::CreateContainer,
                    error,
                },
            },
            unexecuted,
            ..
        } if completed.is_empty()
            && failed == operation
            && error.message == "Volume Ensure failed after creating data"
            && unexecuted.is_empty()
    ));
    client.assert_done();
}

#[tokio::test]
async fn a_failure_at_each_position_keeps_the_exact_prefix_and_suffix() {
    let machine = machine('1');
    let operations = ['a', 'b', 'c']
        .map(|id| DeployOperation::StopContainer {
            machine_id: machine,
            container_id: container(id),
            purpose: ployz_core::StopContainerPurpose::Lifecycle,
        })
        .to_vec();
    let plan = operations.clone();

    for failed_index in 0..operations.len() {
        let steps = operations
            .iter()
            .take(failed_index + 1)
            .enumerate()
            .flat_map(|(index, operation)| {
                let DeployOperation::StopContainer { container_id, .. } = operation else {
                    unreachable!()
                };
                let inspect = observed(Call::Inspect(machine, *container_id), running());
                if index == failed_index {
                    vec![inspect, failed(Call::Stop(machine, *container_id), "boom")]
                } else {
                    vec![inspect, ok(Call::Stop(machine, *container_id))]
                }
            })
            .collect();
        let client = Scripted::new(steps);
        let outcome = execute_with(&plan, &client, &CancellationToken::new()).await;

        let DeployOutcome::Failed {
            completed,
            failed,
            unexecuted,
            ..
        } = &outcome
        else {
            panic!("expected failure at {failed_index}");
        };
        assert_eq!(completed, operations.get(..failed_index).unwrap());
        assert!(matches!(
            failed,
            FailedOperation::Operation {
                operation: DeployOperation::StopContainer { .. },
                error: ExecutionError::Machine { error, .. },
            } if error.message == "boom"
        ));
        assert_eq!(unexecuted, operations.get(failed_index + 1..).unwrap());
        client.assert_done();
    }
}

#[tokio::test]
async fn a_failed_run_removes_its_slot_and_keeps_the_run_error() {
    for cleanup in [
        ok(Call::DiscardSlot(
            machine('1'),
            ContainerKind::ServiceContainer,
        )),
        failed(
            Call::DiscardSlot(machine('1'), ContainerKind::ServiceContainer),
            "cleanup failed",
        ),
    ] {
        let machine = machine('1');
        let plan = vec![run(&machine, spec(None, None, None), false)];
        let client = Scripted::new(vec![
            failed(
                Call::Run(machine, ContainerKind::ServiceContainer),
                "start failed",
            ),
            cleanup,
        ]);

        let outcome = execute_with(&plan, &client, &CancellationToken::new()).await;

        assert!(matches!(
            outcome,
            DeployOutcome::Failed {
                failed: FailedOperation::Operation {
                    error: ExecutionError::Machine {
                        action: MachineAction::CreateContainer,
                        error,
                    },
                    ..
                },
                ..
            } if error.message == "start failed"
        ));
        client.assert_done();
    }
}

/// `plan`'s rows as the report sees them, each Server named `machine-<hex>` from its ID.
fn named_rows(plan: &crate::deploy::DeployPlan) -> Vec<OperationRow> {
    plan.pending_rows()
        .into_iter()
        .map(|row| {
            let hex = row
                .machine_id
                .to_string()
                .chars()
                .next()
                .expect("a machine id");
            OperationRow {
                machine_name: Some(MachineName::parse(format!("machine-{hex}")).unwrap()),
                ..row
            }
        })
        .collect()
}

/// The report's failure for a start on `machine_id` that `answer` fails.
async fn failed_start_on(machine_id: MachineId, answer: RpcError) -> ployz_store::Failure {
    let plan = crate::deploy::DeployPlan::for_execution_test(
        vec![run(&machine_id, spec(None, None, None), false)],
        test_namespace(),
    );
    let client = Scripted::new(vec![
        Step(
            Call::Run(machine_id, ContainerKind::ServiceContainer),
            Reply::Error(answer.clone()),
        ),
        Step(
            Call::DiscardSlot(machine_id, ContainerKind::ServiceContainer),
            Reply::Error(answer),
        ),
    ]);

    let outcome = super::super::execute_operation_sequence(
        &plan,
        &run_id(),
        &client,
        &CancellationToken::new(),
        None,
    )
    .await;

    client.assert_done();
    let DeployOutcome::Failed {
        failed:
            FailedOperation::Operation {
                operation,
                error:
                    error @ ExecutionError::Machine {
                        action: MachineAction::CreateContainer,
                        error: answered,
                    },
            },
        ..
    } = &outcome
    else {
        panic!("the start should fail: {outcome:?}");
    };
    assert_eq!(answered.code, RpcErrorCode::NotFound);
    ployz_store::Failure::on(error, &named_rows(&plan), Some(operation.machine_id()))
}

/// A Server removed while a rolling deploy works on other Servers is gone from the
/// entry Machine's routing by its turn. The deploy names the removed Server, not the
/// Machine ID routing could not find (#3151).
#[tokio::test]
async fn a_server_removed_before_its_turn_is_named() {
    let removed = machine('2');

    let failure = failed_start_on(removed, no_server_named(&removed)).await;

    assert_eq!(
        failure.reason,
        "Server machine-2 was removed while the deploy ran"
    );
    assert!(failure.cause.is_empty(), "{:?}", failure.cause);
}

/// A Server removed after its new copy started is gone from routing when the deploy
/// brings that copy In. The deploy names the removed Server there too (#3151).
#[tokio::test]
async fn a_server_removed_before_its_copy_goes_in_is_named() {
    let removed = machine('2');
    let new = container('a');
    let plan = crate::deploy::DeployPlan::for_execution_test(
        vec![run(&removed, spec(None, None, None), true)],
        test_namespace(),
    );
    let client = Scripted {
        unrouted_in: BTreeSet::from([new]),
        ..Scripted::new(vec![
            created(Call::Run(removed, ContainerKind::ServiceContainer), &new),
            Step(
                Call::Discard(removed, new),
                Reply::Error(no_server_named(&removed)),
            ),
        ])
    };

    let outcome = super::super::execute_operation_sequence(
        &plan,
        &run_id(),
        &client,
        &CancellationToken::new(),
        None,
    )
    .await;

    let DeployOutcome::Failed {
        failed: FailedOperation::Operation { operation, error },
        ..
    } = &outcome
    else {
        panic!("bringing the copy In should fail: {outcome:?}");
    };
    assert_eq!(
        ployz_store::Failure::on(error, &named_rows(&plan), Some(operation.machine_id())).reason,
        "Server machine-2 was removed while the deploy ran"
    );
}

/// A listing the entry Machine fans out can fail on another Server. That failure says
/// nothing of the operation's own Server, so it stands even when that Server was removed.
#[tokio::test]
async fn another_servers_not_found_is_kept_on_a_removed_servers_turn() {
    let removed = machine('2');
    let other = machine('3');
    let plan = crate::deploy::DeployPlan::for_execution_test(
        vec![run(&removed, spec(None, None, None), true)],
        test_namespace(),
    );
    let client = Scripted::new(vec![
        Step(
            Call::Run(removed, ContainerKind::ServiceContainer),
            Reply::Error(no_server_named(&other)),
        ),
        ok(Call::DiscardSlot(removed, ContainerKind::ServiceContainer)),
    ]);

    let outcome = super::super::execute_operation_sequence(
        &plan,
        &run_id(),
        &client,
        &CancellationToken::new(),
        None,
    )
    .await;

    let DeployOutcome::Failed {
        failed: FailedOperation::Operation { operation, error },
        ..
    } = &outcome
    else {
        panic!("the listing should fail the start: {outcome:?}");
    };
    assert_eq!(
        ployz_store::Failure::on(error, &named_rows(&plan), Some(operation.machine_id())).cause,
        [format!("No Server named {:?}", other.to_string())]
    );
    client.assert_done();
}

/// A Server the Cluster still lists answered not-found itself, without routing's tag,
/// so its answer stands.
#[tokio::test]
async fn a_member_servers_own_not_found_is_kept() {
    let member = machine('2');
    let answer =
        RpcError::not_found("No such image: example/web:1").with_causes(vec!["docker".into()]);

    let failure = failed_start_on(member, answer).await;

    assert_eq!(failure.reason, "create Container failed");
    assert_eq!(failure.cause, ["No such image: example/web:1", "docker"]);
}

#[tokio::test]
async fn a_slot_held_by_another_spec_is_not_removed() {
    let machine = machine('1');
    let mut occupied = error("slot holds another spec");
    occupied.code = RpcErrorCode::Conflict;
    let client = Scripted::new(vec![Step(
        Call::Run(machine, ContainerKind::ServiceContainer),
        Reply::Error(occupied),
    )]);
    let outcome = execute_with(
        &[run(&machine, spec(None, None, None), false)],
        &client,
        &CancellationToken::new(),
    )
    .await;
    assert!(matches!(outcome, DeployOutcome::Failed { .. }));
    client.assert_done();
}

#[tokio::test]
async fn standalone_stop_and_remove_tolerate_missing_targets() {
    let machine = machine('1');
    let stopped = container('9');
    let removed = container('a');
    let suffix = container('b');
    let volume = DockerVolumeId {
        machine_id: machine,
        name: DockerVolumeName::parse("data").unwrap(),
    };
    let mut missing = error("not found");
    missing.code = RpcErrorCode::NotFound;
    let plan = vec![
        DeployOperation::StopContainer {
            machine_id: machine,
            container_id: stopped,
            purpose: ployz_core::StopContainerPurpose::Lifecycle,
        },
        DeployOperation::RemoveContainer {
            machine_id: machine,
            container_id: removed,
            purpose: ployz_core::RemoveContainerPurpose::Rollout,
            anonymous_volumes: ployz_core::AnonymousVolumes::keep(),
        },
        DeployOperation::RemoveVolume {
            id: volume.clone().into(),
        },
        stop(&machine, &suffix),
    ];
    let client = Scripted::new(vec![
        Step(
            Call::Inspect(machine, stopped),
            Reply::Error(missing.clone()),
        ),
        observed(Call::Inspect(machine, removed), running()),
        ok(Call::Remove(machine, removed)),
        Step(Call::RemoveVolume(volume), Reply::Error(missing)),
        observed(Call::Inspect(machine, suffix), running()),
        ok(Call::Stop(machine, suffix)),
    ]);

    let outcome = execute_with(&plan, &client, &CancellationToken::new()).await;

    assert!(matches!(outcome, DeployOutcome::Success { .. }));
    client.assert_done();
}

#[tokio::test]
async fn global_start_failure_leaves_nothing_of_the_keyed_container() {
    let machine = machine('1');
    let mut service = spec(None, None, None);
    service.mode = ployz_core::ServiceMode::Global;
    let client = Scripted::new(vec![
        failed(
            Call::Run(machine, ContainerKind::ServiceContainer),
            "start failed",
        ),
        ok(Call::DiscardSlot(machine, ContainerKind::ServiceContainer)),
    ]);
    let outcome = execute_with(
        &[run(&machine, service, false)],
        &client,
        &CancellationToken::new(),
    )
    .await;
    assert!(matches!(outcome, DeployOutcome::Failed { .. }));
    client.assert_done();
}

#[tokio::test]
async fn a_private_image_is_pulled_with_its_services_credentials_only() {
    use ployz_core::{OpaquePayload, PullImageRequest, RpcRequestBody};
    use std::sync::Arc;
    use tonic::{Request, Response};

    let captured = Arc::new(Mutex::new(Vec::<PullImageRequest>::new()));
    let requests = captured.clone();
    // Only a Server the client enters over SSH is asked to pull with a login.
    let (mut client, server) = crate::connect::test_support::rpc_client_over(
        crate::context::Connection::ssh(
            crate::context::SshDestination::parse("root@203.0.113.7").unwrap(),
        ),
        move |rpc: Request<OpaquePayload>| {
            let requests = requests.clone();
            async move {
                let RpcRequestBody::PullImage(request) =
                    rpc.into_inner().decode_request().unwrap().body
                else {
                    panic!("only pull is expected");
                };
                requests.lock().unwrap().push(request);
                Ok(Response::new(
                    ployz_core::RpcResponse::from(ployz_core::ImagePulled::default())
                        .encode()
                        .unwrap(),
                ))
            }
        },
    )
    .await;
    client.enter_at(machine('1'));
    let mut private = spec(None, None, None);
    private.container.pull_policy = ployz_core::PullPolicy::Always;
    private.container.image = "registry.example/private:1".into();
    let mut public = private.clone();
    public.name = ployz_core::ServiceName::parse("other").unwrap();
    public.container.image = "docker.io/library/public:1".into();
    let auth = ployz_core::SealedLogin {
        host: "registry.example".into(),
        sealed: ployz_core::Ciphertext::from_bytes(vec![7; 48]),
    };
    let operations = [
        run(&machine('1'), private.clone(), false),
        run(&machine('1'), public.clone(), false),
    ];
    let logins = std::collections::BTreeMap::from([(private.name.clone(), auth.clone())]);
    for pull in super::pulls(&operations, &[]) {
        pull.run(
            &client,
            &super::Progress::new(Vec::new(), None),
            &logins,
            &crate::image::ImageHolders::default(),
        )
        .await
        .unwrap();
    }
    server.abort();
    let sent = captured
        .lock()
        .unwrap()
        .iter()
        .map(|request| (request.image.clone(), request.registry_login.clone()))
        .collect::<std::collections::BTreeMap<_, _>>();
    assert_eq!(
        sent,
        std::collections::BTreeMap::from([
            (private.container.image, Some(auth)),
            (public.container.image, None),
        ])
    );
}

#[tokio::test(start_paused = true)]
async fn a_pull_shows_only_on_the_rows_that_run_its_image_on_its_server_while_it_waits_or_pulls() {
    use ployz_core::{OpaquePayload, ProgressFrame, ServerPhase, ServerWork};
    use std::sync::Arc;
    use tonic::{Request, Response};

    let release = Arc::new(tokio::sync::Notify::new());
    let next_after = Arc::clone(&release);
    let (mut client, server) =
        crate::connect::test_support::rpc_stream_client(move |_: Request<OpaquePayload>| {
            let next_after = Arc::clone(&next_after);
            async move {
                let (sender, receiver) = tokio::sync::mpsc::channel(4);
                let work = |phase| {
                    ProgressFrame::Progress(ServerWork {
                        phase,
                        busy_ms: None,
                    })
                    .encode()
                    .unwrap()
                };
                let frames = [
                    work(ServerPhase::Admitting),
                    work(ServerPhase::Queued { ahead: None }),
                    work(ServerPhase::Admitting),
                    work(ServerPhase::Pulling {
                        layers_done: 0,
                        layers: 2,
                    }),
                    ployz_core::RpcResponse::from(ployz_core::ImagePulled::default())
                        .encode()
                        .unwrap(),
                ];
                tokio::spawn(async move {
                    for (at, frame) in frames.into_iter().enumerate() {
                        if at > 1 {
                            next_after.notified().await;
                        }
                        let _ = sender.send(Ok(frame)).await;
                    }
                });
                Ok::<_, tonic::Status>(Response::new(tokio_stream::wrappers::ReceiverStream::new(
                    receiver,
                )))
            }
        })
        .await;
    client.enter_at(machine('1'));
    let mut web = spec(None, None, None);
    web.container.pull_policy = ployz_core::PullPolicy::Always;
    let plan = vec![
        run(&machine('1'), web.clone(), false),
        DeployOperation::StopContainer {
            machine_id: machine('2'),
            container_id: container('a'),
            purpose: ployz_core::StopContainerPurpose::FreeHostPorts,
        },
    ];
    let groups = vec![crate::deploy::schedule::ServiceGroup {
        role: GroupRole::Service {
            service: web.name.clone(),
            dependencies: Vec::new(),
            drained: Vec::new(),
            publish: true,
        },
        steps: vec![Stage::Serial(1), Stage::Serial(0)],
    }];
    let rows = plan
        .iter()
        .enumerate()
        .map(|(index, operation)| OperationRow {
            index: u32::try_from(index).unwrap(),
            machine_id: operation.machine_id(),
            machine_name: None,
            operation: operation.clone(),
            display_name: None,
            service_name: None,
            status: OperationStatus::Pending,
        })
        .collect();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let progress = super::Progress::new(rows, Some(tx));
    let pulls = super::pulls(&plan, &groups);
    let [pull] = pulls.as_slice() else {
        panic!("one pull: {}", pulls.len());
    };
    let (mut run_rows, mut stop_rows) = (Vec::new(), Vec::new());
    let mut record = |event| {
        if let DeployEvent::Progress { rows, .. } = event
            && let [run, stop] = rows.as_slice()
        {
            run_rows.push(run.status.clone());
            stop_rows.push(stop.status.clone());
            if let OperationStatus::Running { phase, .. } = &run.status {
                return Some(Some(phase.clone()));
            }
            return Some(None);
        }
        None
    };
    let watching = async {
        let mut shown = None;
        while let Some(event) = rx.recv().await {
            if let Some(phase) = record(event)
                && phase != shown
            {
                shown.clone_from(&phase);
                release.notify_one();
                if phase == Some(OperationPhase::PullingImage) {
                    return;
                }
            }
        }
    };
    let (logins, holders) = (
        std::collections::BTreeMap::new(),
        crate::image::ImageHolders::default(),
    );
    let pulling = pull.run(&client, &progress, &logins, &holders);
    let (pulled, ()) = tokio::time::timeout(Duration::from_secs(60), async {
        tokio::join!(pulling, watching)
    })
    .await
    .expect("the pull showed on its row");
    pulled.unwrap();
    server.abort();
    while let Ok(event) = rx.try_recv() {
        record(event);
    }
    run_rows.dedup();
    let [
        OperationStatus::Running {
            phase: OperationPhase::Starting,
            work: Some(queued),
        },
        OperationStatus::Pending,
        OperationStatus::Running {
            phase: OperationPhase::PullingImage,
            work: Some(pulling),
        },
        OperationStatus::Pending,
    ] = run_rows.as_slice()
    else {
        panic!("{run_rows:?}");
    };
    assert_eq!(queued.phase, ServerPhase::Queued { ahead: None });
    assert_eq!(
        pulling.phase,
        ServerPhase::Pulling {
            layers_done: 0,
            layers: 2
        }
    );
    assert!(
        stop_rows
            .iter()
            .all(|status| *status == OperationStatus::Pending),
        "{stop_rows:?}"
    );
}

/// What the Machine is asked to want for a Container a plan removes, asking `anonymous_volumes`.
async fn removal_sent(anonymous_volumes: ployz_core::AnonymousVolumes) -> Vec<ContainerWant> {
    use ployz_core::{EnsureContainerRequest, EnsuredContainer, OpaquePayload, RpcRequestBody};
    use std::sync::Arc;
    use tonic::{Request, Response};

    let captured = Arc::new(Mutex::new(Vec::<EnsureContainerRequest>::new()));
    let requests = captured.clone();
    let (mut client, server) =
        crate::connect::test_support::rpc_client(move |rpc: Request<OpaquePayload>| {
            let requests = requests.clone();
            async move {
                let response = match rpc.into_inner().decode_request().unwrap().body {
                    RpcRequestBody::InspectContainer(_) => {
                        ployz_core::RpcResponse::from(ContainerDetails {
                            container: observation(&machine('1'), &container('a'), running()),
                            environment: None,
                            image_id: None,
                            last_check: None,
                            run: None,
                            last_exit_code: None,
                            leaving: false,
                        })
                    }
                    RpcRequestBody::EnsureContainer(request)
                    | RpcRequestBody::EnsurePinnedContainer(request) => {
                        requests.lock().unwrap().push(request);
                        ployz_core::RpcResponse::from(EnsuredContainer::Ensured {
                            health: None,
                            now: ContainerNow::Absent {
                                of: ContainerLocator::Id(container('a')),
                            },
                            verified: None,
                            rotation_written: false,
                        })
                    }
                    other @ (RpcRequestBody::DescribeContract(_)
                    | RpcRequestBody::CheckContainer(_)
                    | RpcRequestBody::UpdateContainerLimits(_)
                    | RpcRequestBody::UpdateContainerPlacement(_)
                    | RpcRequestBody::Inspect(_)
                    | RpcRequestBody::Enroll(_)
                    | RpcRequestBody::Register(_)
                    | RpcRequestBody::SetManagementClient(_)
                    | RpcRequestBody::SetDevice(_)
                    | RpcRequestBody::SetKey(_)
                    | RpcRequestBody::ConfirmJoin(_)
                    | RpcRequestBody::SetPushTarget(_)
                    | RpcRequestBody::PendingJoins(_)
                    | RpcRequestBody::ApproveJoin(_)
                    | RpcRequestBody::KeyStep(_)
                    | RpcRequestBody::ForgetVersions(_)
                    | RpcRequestBody::SelectEndpoint(_)
                    | RpcRequestBody::ListMachines(_)
                    | RpcRequestBody::UpdateMachine(_)
                    | RpcRequestBody::RequestMachineUpgrade(_)
                    | RpcRequestBody::GenerateSealingKey(_)
                    | RpcRequestBody::ShareSealingKey(_)
                    | RpcRequestBody::InstallSealingKey(_)
                    | RpcRequestBody::EnrollForRecovery(_)
                    | RpcRequestBody::WrapSealingKey(_)
                    | RpcRequestBody::RecoverSealingKey(_)
                    | RpcRequestBody::WrapRecoveryCopy(_)
                    | RpcRequestBody::RecoverWithCopy(_)
                    | RpcRequestBody::Leave(_)
                    | RpcRequestBody::Forget(_)
                    | RpcRequestBody::EndSession(_)
                    | RpcRequestBody::AdmittedVersions(_)
                    | RpcRequestBody::WitnessSession(_)
                    | RpcRequestBody::ListContainers(_)
                    | RpcRequestBody::InspectStorage(_)
                    | RpcRequestBody::PrepareVolumes(_)
                    | RpcRequestBody::ListVolumes(_)
                    | RpcRequestBody::RemoveVolume(_)
                    | RpcRequestBody::RemoveVolumeExact(_)
                    | RpcRequestBody::ListKeptVolumes(_)
                    | RpcRequestBody::RemoveKeptVolumes(_)
                    | RpcRequestBody::InspectVolumeCopy(_)
                    | RpcRequestBody::SeedVolume(_)
                    | RpcRequestBody::SeedCopy(_)
                    | RpcRequestBody::SetVolumeCopy(_)
                    | RpcRequestBody::SetVolumeSize(_)
                    | RpcRequestBody::ListTrash(_)
                    | RpcRequestBody::RestoreTrash(_)
                    | RpcRequestBody::RestoreTrashInto(_)
                    | RpcRequestBody::ClosePreview(_)
                    | RpcRequestBody::ListPreviews(_)
                    | RpcRequestBody::EmptyTrash(_)
                    | RpcRequestBody::BatonStatus(_)
                    | RpcRequestBody::SnapshotVolume(_)
                    | RpcRequestBody::ListSnapshots(_)
                    | RpcRequestBody::MirrorVolume(_)
                    | RpcRequestBody::BatonHand(_)
                    | RpcRequestBody::ListImages(_)
                    | RpcRequestBody::PruneImages(_)
                    | RpcRequestBody::EnsureImageIngest(_)
                    | RpcRequestBody::PullImage(_)
                    | RpcRequestBody::PullImageFromMachine(_)
                    | RpcRequestBody::RestoreHandoff(_)
                    | RpcRequestBody::AwaitPeerPullSent(_)
                    | RpcRequestBody::MintBuildGrant(_)
                    | RpcRequestBody::InspectBuildGrant(_)
                    | RpcRequestBody::PublishCertificateMaterial(_)
                    | RpcRequestBody::ReadLiveRoutes(_)
                    | RpcRequestBody::ReadRoutedAddresses(_)
                    | RpcRequestBody::ReadRoutedCopies(_)
                    | RpcRequestBody::SetIngressDoors(_)
                    | RpcRequestBody::SetPrivateAccess(_)
                    | RpcRequestBody::SetBackupBucket(_)
                    | RpcRequestBody::BackupNow(_)
                    | RpcRequestBody::KeepKeyCopy(_)
                    | RpcRequestBody::ReadBucketKeyCopy(_)
                    | RpcRequestBody::ReadBucketRecord(_)
                    | RpcRequestBody::ListBucketBackups(_)
                    | RpcRequestBody::ReadClusterName(_)
                    | RpcRequestBody::SetClusterName(_)
                    | RpcRequestBody::SetClusterDoors(_)
                    | RpcRequestBody::MetricsLive(_)
                    | RpcRequestBody::TailLogs(_)
                    | RpcRequestBody::RuntimeChanges(_)) => {
                        panic!("only inspect and ensure are expected: {other:?}")
                    }
                };
                Ok(Response::new(response.encode().unwrap()))
            }
        })
        .await;
    client.enter_at(machine('1'));
    execute_with(
        &[DeployOperation::RemoveContainer {
            machine_id: machine('1'),
            container_id: container('a'),
            purpose: ployz_core::RemoveContainerPurpose::Rollout,
            anonymous_volumes,
        }],
        &client,
        &CancellationToken::new(),
    )
    .await;
    server.abort();
    captured
        .lock()
        .unwrap()
        .iter()
        .map(|request| request.want.clone())
        .collect()
}

/// The Gone carries what the plan asked of the copy's anonymous Volumes: keep them, or
/// remove them for the copy it names as having taken this one's place.
#[tokio::test]
async fn a_removal_sends_what_its_plan_asked_of_the_anonymous_volumes() {
    let named: ployz_core::AnonymousVolumes = serde_json::from_value(serde_json::json!({
        "anonymous_volumes": "remove",
        "replaced_by": container('b'),
    }))
    .unwrap();
    for asked in [ployz_core::AnonymousVolumes::keep(), named] {
        let wants = removal_sent(asked).await;
        assert!(
            matches!(
                wants.as_slice(),
                [ContainerWant::Gone { anonymous_volumes, .. }] if *anonymous_volumes == asked
            ),
            "{wants:?}"
        );
    }
}

#[test]
fn global_containers_keep_their_revision_keys_and_the_rest_key_by_run_and_operation() {
    use ployz_core::ServiceMode;

    let namespace = test_namespace();
    let mut service = spec(None, None, None);
    service.mode = ServiceMode::Global;
    let mut revision = service.clone();
    revision.container.image = "alpine:new".into();
    let mut other_inputs = service.clone();
    other_inputs.update.monitor_millis = Some(500);
    let mut replica = service.clone();
    replica.mode = ServiceMode::Replicated {
        replicas: std::num::NonZeroU32::new(1).unwrap(),
    };
    let operations = [run(&machine('1'), replica.clone(), true)];
    let first_run = ployz_core::DeploymentLogId::parse("run").unwrap();
    let slots = Slots::new(&first_run, &namespace, &operations);
    let key = |kind, spec: &ResolvedServiceSpec, index, replacing| {
        slots
            .slot(kind, spec, index, replacing)
            .creation_key
            .as_str()
            .to_owned()
    };
    let service_key =
        |spec: &ResolvedServiceSpec| key(ContainerKind::ServiceContainer, spec, 0, None);

    let first = service_key(&service);
    assert_eq!(first, crate::cluster::global_creation_key(&service));
    assert_eq!(
        first,
        key(ContainerKind::ServiceContainer, &service, 3, None)
    );
    assert_ne!(
        first,
        service_key(&revision),
        "explicit revisions can coexist"
    );
    assert_eq!(
        first,
        service_key(&other_inputs),
        "changed non-revision inputs reach keyed conflict validation"
    );
    let replacement = key(
        ContainerKind::ServiceContainer,
        &service,
        0,
        Some(container('f')),
    );
    assert_eq!(replacement, format!("{first}:replace:{}", container('f')));

    let hook = key(ContainerKind::PreDeployHook, &service, 0, None);
    let replicated = service_key(&replica);
    assert!(hook.starts_with("run:"));
    assert_eq!(hook, replicated, "kind already separates a hook's slot");
    assert_ne!(
        replicated,
        key(ContainerKind::ServiceContainer, &replica, 1, None),
        "each operation has its own slot"
    );
    let resent = Slots::new(&first_run, &namespace, &operations);
    assert_eq!(
        replicated,
        resent
            .slot(ContainerKind::ServiceContainer, &replica, 0, None)
            .creation_key
            .as_str(),
        "a resent operation of the same run reaches the same slot"
    );
    let other = ployz_core::DeploymentLogId::parse("other").unwrap();
    let another_run = Slots::new(&other, &namespace, &operations);
    assert_ne!(
        replicated,
        another_run
            .slot(ContainerKind::ServiceContainer, &replica, 0, None)
            .creation_key
            .as_str()
    );
    let another_plan = Slots::new(
        &first_run,
        &namespace,
        &[run(&machine('2'), replica.clone(), true)],
    );
    assert_ne!(
        replicated,
        another_plan
            .slot(ContainerKind::ServiceContainer, &replica, 0, None)
            .creation_key
            .as_str()
    );
}

#[tokio::test]
async fn global_replacement_scopes_creation_to_the_old_container_and_retires_it_explicitly() {
    let machine = machine('1');
    let old = container('a');
    let new = container('b');
    let mut service = spec(None, None, None);
    service.mode = ployz_core::ServiceMode::Global;
    let client = Scripted {
        observations: Some(vec![serving(&machine, &old, None)]),
        ..Scripted::new(vec![
            created(Call::Run(machine, ContainerKind::ServiceContainer), &new),
            observed(Call::Inspect(machine, old), running()),
            ok(Call::Remove(machine, old)),
        ])
    };
    let operation = DeployOperation::ReplaceContainer(ReplacementOperation {
        machine_id: machine,
        old_container_id: old,
        spec: service,
        skip_health_monitor: true,
        hand_over: None,
    });
    assert!(matches!(
        execute_with(&[operation], &client, &CancellationToken::new()).await,
        DeployOutcome::Success { .. }
    ));
    assert_eq!(client.rotation(&new), Some(CopyRotation::In));
    assert_eq!(
        client.rotation(&old),
        None,
        "the old copy is retired explicitly"
    );
    let slots = client.slots.lock().unwrap();
    let [slot] = slots.as_slice() else {
        panic!("expected one new Container");
    };
    assert!(
        slot.creation_key
            .as_str()
            .ends_with(&format!(":replace:{old}"))
    );
    client.assert_done();
}

#[tokio::test]
async fn global_stop_first_retry_replays_retained_candidate_with_no_free_endpoints() {
    use crate::deploy::{DeployIntent, DeploySnapshot, PlanOptions, plan_deploy};
    use ployz_core::{
        BridgeEndpointCapacity, ContainerDetails, ContainerList, EnsuredContainer, Machine,
        MachineList, MachineName, MachineObservation, MembershipObservation, OpaquePayload,
        RequestedServiceSpec, RpcRequestBody, RpcResponse, ServiceMode, WireGuardPublicKey,
    };
    use std::{collections::BTreeMap, sync::Arc};
    use tonic::{Request, Response};

    let target = Machine {
        id: machine('1'),
        name: MachineName::parse("one").unwrap(),
        subnet: "10.210.1.0/24".parse().unwrap(),
        public_key: WireGuardPublicKey([1; 32]),
        waypost_key: ployz_core::WaypostPublicKey([8; 32]),
        public_ip: None,
        labels: Default::default(),
        accepts_builds: true,
        accepts_services: true,
        accepts_ingress: true,
        advertised_endpoints: Vec::new(),
        runtime: Default::default(),
        join_approval: None,
        build_concurrency: None,
    };
    let mut desired = spec(None, None, None);
    desired.mode = ServiceMode::Global;
    desired.update.order = UpdateOrder::StopFirst;
    desired.container.pull_policy = ployz_core::PullPolicy::Always;
    let requested: RequestedServiceSpec =
        serde_json::from_value(serde_json::to_value(&desired).unwrap()).unwrap();
    let old_id = container('a');
    let new_id = container('b');
    let mut old = observation(
        &target.id,
        &old_id,
        ContainerRuntimeObservation::Running {
            health: HealthObservation::Healthy,
        },
    );
    old.try_update(|parts| {
        parts.resolved_spec = desired.clone();
        parts.resolved_spec.container.image = "alpine:old".into();
    })
    .unwrap();
    let state = Arc::new(Mutex::new(vec![old]));
    let remote = state.clone();
    let keys = Arc::new(Mutex::new(Vec::new()));
    let captured = keys.clone();
    let listed_target = target.clone();
    let (mut client, server) =
        crate::connect::test_support::rpc_client(move |rpc: Request<OpaquePayload>| {
            let remote = remote.clone();
            let captured = captured.clone();
            let fake_target = listed_target.clone();
            async move {
                let mut remote = remote.lock().unwrap();
                #[expect(
                    clippy::wildcard_enum_match_arm,
                    reason = "fixture exercises only replacement failure and retry primitives"
                )]
                let response = match rpc.into_inner().decode_request().unwrap().body {
                    RpcRequestBody::InspectContainer(inspect) => {
                        RpcResponse::from(ContainerDetails {
                            image_id: None,
                            last_check: None,
                            run: None,
                            container: remote
                                .iter()
                                .find(|c| c.container_id == inspect.container_id)
                                .unwrap()
                                .clone(),
                            environment: None,
                            last_exit_code: None,
                            leaving: false,
                        })
                    }
                    RpcRequestBody::ListMachines(_) => RpcResponse::from(MachineList {
                        enrollment: None,
                        machines: vec![MachineObservation::new(
                            fake_target.clone(),
                            MembershipObservation::Up,
                        )],
                    }),
                    RpcRequestBody::ReadLiveRoutes(read) => {
                        RpcResponse::from(ployz_testkit::fake_machine::live_routes(
                            &read.questions,
                            true,
                            Default::default(),
                            |_| Default::default(),
                        ))
                    }
                    RpcRequestBody::PullImage(_) => {
                        RpcResponse::from(ployz_core::ImagePulled::default())
                    }
                    RpcRequestBody::CheckContainer(_) => {
                        RpcResponse::from(ployz_core::ContainerAdmitted {})
                    }
                    RpcRequestBody::ListContainers(_) => RpcResponse::from(ContainerList {
                        containers: remote.clone(),
                    }),
                    RpcRequestBody::EnsureContainer(ensure) => match ensure.want {
                        ContainerWant::Stopped {
                            container: ContainerLocator::Id(id),
                            ..
                        } => {
                            let stopped = remote.iter_mut().find(|c| c.container_id == id).unwrap();
                            stopped
                                .try_update(|parts| {
                                    parts.runtime = ContainerRuntimeObservation::Exited { code: 0 }
                                })
                                .unwrap();
                            RpcResponse::from(EnsuredContainer::Ensured {
                                health: None,
                                now: ContainerNow::Present(stopped.clone()),
                                verified: None,
                                rotation_written: false,
                            })
                        }
                        // Restoring v1 fails too, so the retry replans the candidate as a run.
                        ContainerWant::Running {
                            container: RunTarget::Existing(_),
                            ..
                        } => RpcResponse::from(error("start failed")),
                        ContainerWant::Running {
                            container: RunTarget::New(new),
                            ..
                        } => {
                            let key = new.slot.creation_key.as_str().to_owned();
                            captured.lock().unwrap().push(key.clone());
                            if let Some(existing) = remote
                                .iter_mut()
                                .find(|c| c.labels.get(CREATION_KEY) == Some(&key))
                            {
                                assert_eq!(existing.resolved_spec, new.resolved_spec);
                                existing
                                    .try_update(|parts| {
                                        parts.runtime = ContainerRuntimeObservation::Running {
                                            health: HealthObservation::Healthy,
                                        }
                                    })
                                    .unwrap();
                                RpcResponse::from(EnsuredContainer::Ensured {
                                    health: None,
                                    now: ContainerNow::Present(existing.clone()),
                                    verified: None,
                                    rotation_written: false,
                                })
                            } else {
                                let mut candidate = observation(
                                    &machine('1'),
                                    &new_id,
                                    ContainerRuntimeObservation::Created,
                                );
                                candidate
                                    .try_update(|parts| {
                                        parts.resolved_spec = new.resolved_spec;
                                        parts.created_at_unix_nanos = 1;
                                        parts.labels.insert(CREATION_KEY.into(), key);
                                    })
                                    .unwrap();
                                remote.push(candidate);
                                RpcResponse::from(error("start failed"))
                            }
                        }
                        other => panic!("unexpected want: {other:?}"),
                    },
                    other => panic!("unexpected mutation: {other:?}"),
                };
                Ok(Response::new(response.encode().unwrap()))
            }
        })
        .await;
    client.enter_at(machine('1'));
    let snapshot = |used| DeploySnapshot {
        machines: vec![MachineObservation::new(
            target.clone(),
            MembershipObservation::Up,
        )],
        containers: state.lock().unwrap().clone(),
        capacity: Some(BTreeMap::from([(
            target.id,
            BridgeEndpointCapacity::new(2, used),
        )])),
        ..Default::default()
    };
    let intent = DeployIntent::apply_one(
        test_namespace(),
        requested,
        PlanOptions {
            skip_health_monitor: true,
            ..Default::default()
        },
    );
    let first = plan_deploy(&intent, &snapshot(1)).unwrap();
    assert!(matches!(
        execute_operation_sequence(&first, &run_id(), &client, &CancellationToken::new(), None)
            .await,
        DeployOutcome::Failed { .. }
    ));
    assert_eq!(
        state.lock().unwrap().len(),
        2,
        "failed start retains v2 beside stopped v1"
    );
    let retry =
        plan_deploy(&intent, &snapshot(2)).expect("retained candidate needs no new endpoint");
    let DeployOperation::RunContainer {
        machine_id, spec, ..
    } = retry.operations().first().unwrap()
    else {
        panic!("inactive replacement replans as a run");
    };
    let replay = CopyLifecycle::ensure_container(
        &client,
        machine_id,
        ContainerWant::Running {
            container: RunTarget::New(NewContainer {
                r#gen: ployz_core::Gen::FIRST,
                slot: slot_key(
                    &test_namespace(),
                    &spec.name,
                    ContainerKind::ServiceContainer,
                    crate::cluster::global_creation_key(spec),
                ),
                resolved_spec: spec.clone(),
                deployment_id: None,
                registry_auth: None,
                registry_login: None,
                image_prepared: true,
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
    .unwrap();
    assert_eq!(replay.0.present().map(|c| c.container_id), Some(new_id));
    let captured = keys.lock().unwrap();
    let [first_key, retry_key] = captured.as_slice() else {
        panic!("expected create and replay");
    };
    assert_eq!(first_key, retry_key);
    assert_eq!(
        state.lock().unwrap().len(),
        2,
        "replay must not allocate a second v2"
    );
    server.abort();
}

#[tokio::test]
async fn proxy_copies_never_routed_always_removable() {
    let (first, second) = (machine('1'), machine('2'));
    let (old, new_first, new_second) = (container('a'), container('b'), container('c'));
    let mut proxy = spec(None, None, None);
    proxy.name = ServiceName::parse("ingress").unwrap();
    let plan = vec![
        DeployOperation::ReplaceContainer(ReplacementOperation {
            machine_id: first,
            old_container_id: old,
            spec: proxy.clone(),
            skip_health_monitor: true,
            hand_over: None,
        }),
        run(&second, proxy, true),
    ];
    let client = Scripted::new(vec![
        created(
            Call::Run(first, ContainerKind::ServiceContainer),
            &new_first,
        ),
        created(
            Call::Run(second, ContainerKind::ServiceContainer),
            &new_second,
        ),
        observed_ingress(Call::Inspect(first, old), running()),
        ok(Call::Remove(first, old)),
    ]);

    let outcome = super::super::execute_operation_sequence(
        &crate::deploy::DeployPlan::for_execution_test(plan, Namespace::system()),
        &run_id(),
        &client,
        &CancellationToken::new(),
        None,
    )
    .await;

    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    for new in [new_first, new_second] {
        assert_eq!(
            client.rotation(&new),
            Some(CopyRotation::Pending),
            "a proxy copy stays Pending for life"
        );
    }
    assert_eq!(
        client.moves(),
        [Move::Gone(old)],
        "a proxy copy is never brought In or sent Out, and leaves by Gone"
    );
    client.assert_done();
}

/// An ingress Server the entry Machine no longer lists left the Cluster after the
/// snapshot's membership read, and its ingress role with it, so the check has nothing
/// there to leave unchecked. One whose listing failed any other way still is (#3151).
#[test]
fn an_ingress_server_the_entry_no_longer_lists_is_not_left_unchecked() {
    use crate::deploy::planning::ingress_repairs::{ingress_on, servers};
    use crate::deploy::{SlotAction, plan_ingress_repairs};

    let serving = crate::global_fixtures::machine('1', "edge-1");
    let removed = crate::global_fixtures::machine('2', "edge-2");
    let silent = crate::global_fixtures::machine('3', "edge-3");
    let mut snapshot = servers(
        &[serving.clone(), removed.clone(), silent.clone()],
        vec![ingress_on('a', &serving)],
    );
    snapshot.container_failures = vec![
        ployz_core::MachineFailure {
            machine_id: removed.id,
            error: no_server_named(&removed.id),
        },
        ployz_core::MachineFailure {
            machine_id: silent.id,
            error: error("Docker is down"),
        },
    ];

    let unchecked: Vec<_> = plan_ingress_repairs(&snapshot)
        .into_iter()
        .filter_map(|repair| match repair.action {
            SlotAction::Unchecked(cause) => Some((repair.machine_id, cause)),
            SlotAction::Create | SlotAction::Start(_) | SlotAction::Restarting(_) => None,
        })
        .collect();

    assert_eq!(unchecked, [(silent.id, "Docker is down".to_owned())]);
}

/// An ingress Server whose own daemon says it is leaving is on its way out with its
/// ingress role, so the plan puts no Ingress Proxy there, and the check doesn't call it
/// unchecked when its listing times out during the removal (#3277), whether or not its
/// row names a daemon version. A Server that is silent without saying so stays
/// unchecked, and an empty one that answered gets its proxy.
#[test]
fn an_ingress_server_that_is_leaving_is_neither_filled_nor_left_unchecked() {
    use std::collections::BTreeMap;

    use crate::deploy::planning::ingress_repairs::{ingress_on, servers};
    use crate::deploy::{SlotAction, plan_ingress_repairs};

    let leaving = |hex, name| {
        let mut machine = crate::global_fixtures::machine(hex, name);
        machine.runtime.leaving = true;
        machine
    };
    let leaving_versioned = |hex, name| {
        let mut machine = leaving(hex, name);
        machine.runtime.daemon_version = "0.3.17".into();
        machine
    };
    let serving = crate::global_fixtures::machine('1', "edge-1");
    let leaving_answered = leaving('2', "edge-2");
    let leaving_silent = leaving('3', "edge-3");
    let silent = crate::global_fixtures::machine('4', "edge-4");
    let empty = crate::global_fixtures::machine('5', "edge-5");
    let versioned_answered = leaving_versioned('6', "edge-6");
    let versioned_silent = leaving_versioned('7', "edge-7");
    let mut snapshot = servers(
        &[
            serving.clone(),
            leaving_answered,
            leaving_silent.clone(),
            silent.clone(),
            empty.clone(),
            versioned_answered,
            versioned_silent.clone(),
        ],
        vec![ingress_on('a', &serving)],
    );
    let timed_out = |machine: &ployz_core::Machine| ployz_core::MachineFailure {
        machine_id: machine.id,
        error: error("target Machine RPC timed out"),
    };
    snapshot.container_failures = vec![
        timed_out(&leaving_silent),
        timed_out(&silent),
        timed_out(&versioned_silent),
    ];

    let repairs: BTreeMap<_, _> = plan_ingress_repairs(&snapshot)
        .into_iter()
        .map(|repair| {
            let action = match repair.action {
                SlotAction::Create => "create".to_owned(),
                SlotAction::Unchecked(cause) => format!("unchecked: {cause}"),
                action @ (SlotAction::Start(_) | SlotAction::Restarting(_)) => panic!("{action:?}"),
            };
            (repair.machine_id, action)
        })
        .collect();

    assert_eq!(
        repairs,
        BTreeMap::from([
            (
                silent.id,
                "unchecked: target Machine RPC timed out".to_owned()
            ),
            (empty.id, "create".to_owned()),
        ])
    );
}

/// A plan can read membership just before a Leave marks the Server, then time out
/// on it as it goes. Read again, a Server now marked leaving, whether or not its row
/// names a daemon version, or no longer listed left with its ingress role, so it owes
/// no check; one still listed and not leaving stays unchecked, and a re-read that
/// failed changes nothing (#3288).
#[test]
fn an_unchecked_server_that_left_since_the_plan_read_is_dropped() {
    use crate::deploy::planning::ingress_repairs::{ingress_on, servers};
    use crate::deploy::{SlotAction, plan_ingress_repairs, without_departed};

    let serving = crate::global_fixtures::machine('1', "edge-1");
    let marked = crate::global_fixtures::machine('2', "edge-2");
    let gone = crate::global_fixtures::machine('3', "edge-3");
    let silent = crate::global_fixtures::machine('4', "edge-4");
    let marked_versioned = crate::global_fixtures::machine('5', "edge-5");
    let mut snapshot = servers(
        &[
            serving.clone(),
            marked.clone(),
            gone.clone(),
            silent.clone(),
            marked_versioned.clone(),
        ],
        vec![ingress_on('a', &serving)],
    );
    let timed_out = |machine: &ployz_core::Machine| ployz_core::MachineFailure {
        machine_id: machine.id,
        error: error("target Machine RPC timed out"),
    };
    snapshot.container_failures = vec![
        timed_out(&marked),
        timed_out(&gone),
        timed_out(&silent),
        timed_out(&marked_versioned),
    ];
    let planned = plan_ingress_repairs(&snapshot);
    let unchecked = |repairs: &[crate::deploy::SlotRepair]| {
        repairs
            .iter()
            .filter(|repair| matches!(repair.action, SlotAction::Unchecked(_)))
            .map(|repair| repair.machine_id)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        unchecked(&planned),
        [marked.id, gone.id, silent.id, marked_versioned.id]
    );

    let mut now_leaving = marked.clone();
    now_leaving.runtime.leaving = true;
    let mut now_leaving_versioned = marked_versioned.clone();
    now_leaving_versioned.runtime.daemon_version = "0.3.17".into();
    now_leaving_versioned.runtime.leaving = true;
    let reread: Vec<_> = [serving, now_leaving, silent.clone(), now_leaving_versioned]
        .into_iter()
        .map(|machine| {
            ployz_core::MachineObservation::new(machine, ployz_core::MembershipObservation::Up)
        })
        .collect();
    assert_eq!(
        unchecked(&without_departed(planned.clone(), Some(&reread))),
        [silent.id]
    );
    assert_eq!(
        unchecked(&without_departed(planned, None)),
        [marked.id, gone.id, silent.id, marked_versioned.id]
    );
}

/// Only work that starts a Container reads as starting. A removal's row says
/// what it does from its first frame, for every reader of the stored phase.
#[tokio::test]
async fn stop_and_remove_rows_never_read_as_starting() {
    let machine = machine('1');
    let (stopped, removed, hook) = (container('9'), container('a'), container('b'));
    let volume = DockerVolumeId {
        machine_id: machine,
        name: DockerVolumeName::parse("data").unwrap(),
    };
    let plan = vec![
        stop(&machine, &stopped),
        DeployOperation::RemoveContainer {
            machine_id: machine,
            container_id: removed,
            purpose: ployz_core::RemoveContainerPurpose::Retire,
            anonymous_volumes: ployz_core::AnonymousVolumes::keep(),
        },
        DeployOperation::StopHook {
            machine_id: machine,
            container_id: hook,
        },
        DeployOperation::RemoveVolume {
            id: volume.clone().into(),
        },
    ];
    let client = Scripted::new(vec![
        observed(Call::Inspect(machine, stopped), running()),
        ok(Call::Stop(machine, stopped)),
        observed(Call::Inspect(machine, removed), running()),
        ok(Call::Remove(machine, removed)),
        ok(Call::StopNow(machine, hook)),
        ok(Call::RemoveVolume(volume)),
    ])
    .with_copy(&machine, &removed, CopyRotation::In);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();

    let outcome = super::super::execute_operation_sequence(
        &crate::deploy::DeployPlan::for_execution_test(plan, test_namespace()),
        &run_id(),
        &client,
        &CancellationToken::new(),
        Some(tx),
    )
    .await;

    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    let mut statuses = vec![Vec::new(); 4];
    while let Ok(event) = rx.try_recv() {
        if let DeployEvent::Progress { rows, .. } = event {
            for row in rows {
                let seen: &mut Vec<_> = statuses.get_mut(row.index as usize).unwrap();
                if seen.last() != Some(&row.status) {
                    seen.push(row.status);
                }
            }
        }
    }
    let ran = |phase| {
        vec![
            OperationStatus::Pending,
            OperationStatus::Running { phase, work: None },
            OperationStatus::Completed,
        ]
    };
    assert_eq!(
        statuses,
        [
            ran(OperationPhase::StoppingContainer),
            ran(OperationPhase::RemovingContainer),
            ran(OperationPhase::StoppingContainer),
            ran(OperationPhase::RemovingVolume),
        ]
    );
    client.assert_done();
}
