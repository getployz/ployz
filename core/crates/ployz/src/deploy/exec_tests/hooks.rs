use super::*;

#[tokio::test]
async fn hook_exit_zero_runs_suffix_nonzero_and_inspect_failure_retain_the_hook() {
    for reply in [
        Reply::Observed(exited(7), None, None),
        Reply::Error(error("inspect")),
    ] {
        let machine = machine('1');
        let hook_id = container('a');
        let suffix = container('b');
        let operations = vec![
            hook(&machine, spec(None, None, Some(5_000))),
            stop(&machine, &suffix),
        ];
        let plan = operations;
        let client = Scripted::new(vec![
            created(Call::Run(machine, ContainerKind::PreDeployHook), &hook_id),
            Step(Call::Inspect(machine, hook_id), reply),
        ]);
        let outcome = execute_with(&plan, &client, &CancellationToken::new()).await;
        assert!(matches!(
            &outcome,
            DeployOutcome::Failed { unexecuted, .. }
                if unexecuted == &vec![stop(&machine, &suffix)]
        ));
        client.assert_done();
    }

    let machine = machine('2');
    let hook_id = container('c');
    let suffix = container('d');
    let plan = vec![
        hook(&machine, spec(None, None, Some(5_000))),
        stop(&machine, &suffix),
    ];
    let client = Scripted::new(vec![
        created(Call::Run(machine, ContainerKind::PreDeployHook), &hook_id),
        observed(Call::Inspect(machine, hook_id), exited(0)),
        observed(Call::Inspect(machine, suffix), running()),
        ok(Call::Stop(machine, suffix)),
    ]);
    assert!(matches!(
        execute_with(&plan, &client, &CancellationToken::new()).await,
        DeployOutcome::Success { .. }
    ));
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn hook_timeout_and_cancellation_attempt_stop_and_retain_the_container() {
    let machine = machine('1');
    let hook_id = container('a');
    let plan = vec![hook(&machine, spec(None, None, Some(10)))];
    let client = Scripted::new(vec![
        created(Call::Run(machine, ContainerKind::PreDeployHook), &hook_id),
        Step(Call::Inspect(machine, hook_id), Reply::Pending),
        ok(Call::Kill(machine, hook_id)),
    ]);
    let outcome = execute_with(&plan, &client, &CancellationToken::new()).await;
    assert!(matches!(
        outcome,
        DeployOutcome::Failed {
            failed: FailedOperation::Operation {
                error: ExecutionError::Hook {
                    failure: HookFailure::TimedOut { stop_error: None },
                    ..
                },
                ..
            },
            ..
        }
    ));
    client.assert_done();

    let cancellation = CancellationToken::new();
    let client = Scripted::new(vec![
        created(Call::Run(machine, ContainerKind::PreDeployHook), &hook_id),
        Step(Call::Inspect(machine, hook_id), Reply::Pending),
        failed(Call::Kill(machine, hook_id), "stop failed"),
    ]);
    let cancel = cancellation.clone();
    tokio::spawn(async move {
        tokio::task::yield_now().await;
        cancel.cancel();
    });
    let outcome = execute_with(&plan, &client, &cancellation).await;
    assert!(matches!(
        outcome,
        DeployOutcome::Failed {
            failed: FailedOperation::Operation {
                error: ExecutionError::Hook {
                    failure: HookFailure::Cancelled {
                        stop_error: Some(_)
                    },
                    ..
                },
                ..
            },
            ..
        }
    ));
    client.assert_done();
}

#[tokio::test]
async fn executing_the_same_plan_twice_runs_a_fresh_hook_each_time() {
    let machine = machine('1');
    let first = container('a');
    let second = container('b');
    let plan = vec![hook(&machine, spec(None, None, Some(5_000)))];
    let client = Scripted::new(vec![
        created(Call::Run(machine, ContainerKind::PreDeployHook), &first),
        observed(Call::Inspect(machine, first), exited(0)),
        created(Call::Run(machine, ContainerKind::PreDeployHook), &second),
        observed(Call::Inspect(machine, second), exited(0)),
    ]);

    assert!(matches!(
        execute_with(&plan, &client, &CancellationToken::new()).await,
        DeployOutcome::Success { .. }
    ));
    assert!(matches!(
        execute_with(&plan, &client, &CancellationToken::new()).await,
        DeployOutcome::Success { .. }
    ));
    client.assert_done();
}

async fn execute_after(
    operations: Vec<DeployOperation>,
    last: ContainerId,
    take: ployz_core::Claim,
    client: &Scripted,
) -> DeployOutcome<ExecutionError> {
    super::execute_operation_sequence(
        &crate::deploy::DeployPlan::for_execution_test(operations, test_namespace())
            .with_ended_hook(
                last,
                crate::deploy::planning::EndedHook {
                    take,
                    holder: ployz_core::MachineName::parse("holder").unwrap(),
                },
            ),
        &run_id(),
        client,
        &CancellationToken::new(),
        None,
    )
    .await
}

fn hook_after(machine_id: &MachineId, last: &ContainerId) -> DeployOperation {
    DeployOperation::RunHook {
        machine_id: *machine_id,
        spec: spec(None, None, Some(5_000)),
        old_hook_containers: vec![(*machine_id, *last)],
    }
}

#[tokio::test]
async fn a_hook_starts_only_after_its_last_run_is_handed_over() {
    let machine = machine('1');
    let (last, next) = (container('a'), container('b'));
    let unsupported = || RpcError::new(ployz_core::RpcErrorCode::Unsupported, "unknown route");
    for (claim, reply, hook_runs, removes) in [
        (
            ployz_core::Claim::Advertises,
            Reply::Took(ployz_core::HookTaken::Taken),
            true,
            false,
        ),
        (
            ployz_core::Claim::Unclaimed,
            Reply::Error(unsupported()),
            true,
            true,
        ),
        (
            ployz_core::Claim::Advertises,
            Reply::Took(ployz_core::HookTaken::Superseded {
                by: Some(DeploymentLogId::parse("other-run").unwrap()),
            }),
            false,
            false,
        ),
        (
            ployz_core::Claim::Advertises,
            Reply::Error(unsupported()),
            false,
            false,
        ),
    ] {
        let mut steps = vec![Step(Call::Take(machine, last), reply)];
        if removes {
            steps.push(ok(Call::Discard(machine, last)));
        }
        if hook_runs {
            steps.push(created(
                Call::Run(machine, ContainerKind::PreDeployHook),
                &next,
            ));
            steps.push(observed(Call::Inspect(machine, next), exited(0)));
        }
        let client = Scripted::new(steps);
        let outcome = execute_after(vec![hook_after(&machine, &last)], last, claim, &client).await;
        if hook_runs {
            assert!(
                matches!(outcome, DeployOutcome::Success { .. }),
                "{outcome:?}"
            );
        } else {
            assert!(
                matches!(
                    outcome,
                    DeployOutcome::Failed {
                        failed: FailedOperation::Operation {
                            error: ExecutionError::HookNotRun { .. },
                            ..
                        },
                        ..
                    }
                ),
                "{outcome:?}"
            );
        }
        client.assert_done();
    }
}

#[tokio::test]
async fn a_last_hook_that_never_started_is_removed_not_taken() {
    let machine = machine('1');
    let (current, last, next) = (container('a'), container('b'), container('c'));
    for (runtime, clear) in [
        (
            exited(0),
            Step(
                Call::Take(machine, last),
                Reply::Took(ployz_core::HookTaken::Taken),
            ),
        ),
        (
            ContainerRuntimeObservation::Created,
            ok(Call::Discard(machine, last)),
        ),
    ] {
        let mut hook = observation(&machine, &last, runtime);
        hook.try_update(|parts| parts.kind = ContainerKind::PreDeployHook)
            .unwrap();
        let snapshot = crate::deploy::DeploySnapshot {
            machines: vec![ployz_core::MachineObservation::new(
                machine_record(machine),
                MembershipObservation::Up,
            )],
            containers: vec![observation(&machine, &current, running()), hook],
            ..Default::default()
        };
        let requested: ployz_core::RequestedServiceSpec =
            serde_json::from_value(serde_json::to_value(spec(None, None, Some(5_000))).unwrap())
                .unwrap();
        let plan = crate::deploy::plan_deploy(
            &crate::deploy::DeployIntent::apply_one(
                test_namespace(),
                requested,
                crate::deploy::PlanOptions::default(),
            ),
            &snapshot,
        )
        .unwrap();
        let client = Scripted::new(vec![
            clear,
            created(Call::Run(machine, ContainerKind::PreDeployHook), &next),
            observed(Call::Inspect(machine, next), exited(1)),
        ]);
        let outcome = super::execute_operation_sequence(
            &plan,
            &run_id(),
            &client,
            &CancellationToken::new(),
            None,
        )
        .await;
        assert!(
            matches!(outcome, DeployOutcome::Failed { .. }),
            "{outcome:?}"
        );
        client.assert_done();
    }
}
