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

#[tokio::test(start_paused = true)]
async fn an_old_hook_on_a_server_that_is_off_neither_fails_nor_holds_up_the_deploy() {
    let (here, off) = (machine('1'), machine('2'));
    let old = container('a');
    let new = container('b');
    for silence in [Reply::Pending, Reply::Error(error("off"))] {
        let plan = vec![DeployOperation::RunHook {
            machine_id: here,
            spec: spec(None, None, Some(5_000)),
            old_hook_containers: vec![(off, old)],
        }];
        let client = Scripted::new(vec![
            Step(Call::Discard(off, old), silence),
            created(Call::Run(here, ContainerKind::PreDeployHook), &new),
            observed(Call::Inspect(here, new), exited(0)),
        ]);
        let outcome = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            execute_with(&plan, &client, &CancellationToken::new()),
        )
        .await;
        assert!(matches!(outcome, Ok(DeployOutcome::Success { .. })));
        client.assert_done();
    }
}
