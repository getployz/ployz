use super::*;

fn new_gen(client: &Scripted, container_id: &ContainerId) -> Gen {
    client
        .copies
        .lock()
        .unwrap()
        .get(container_id)
        .unwrap()
        .r#gen
}

fn at_gen(copy: ContainerObservation, r#gen: Gen) -> ContainerObservation {
    let mut parts = copy.into_parts();
    parts.r#gen = Some(r#gen);
    parts.rotation = Some(CopyRotation::In);
    ContainerObservation::try_from(parts).unwrap()
}

async fn execute_seeing(
    operations: Vec<DeployOperation>,
    newest: ContainerObservation,
    client: &Scripted,
) -> DeployOutcome<ExecutionError> {
    super::execute_operation_sequence(
        &crate::deploy::DeployPlan::for_execution_test(operations, test_namespace())
            .with_newest_copy(newest),
        &run_id(),
        client,
        &CancellationToken::new(),
        None,
    )
    .await
}

#[tokio::test]
async fn a_run_behind_the_clock_numbers_every_service_above_the_newest_copy_its_plan_saw() {
    let (live, gone) = (machine('1'), machine('3'));
    let (offline, api_copy, worker_copy) = (container('a'), container('b'), container('c'));
    let mut worker = spec(None, None, None);
    worker.name = ServiceName::parse("worker").unwrap();
    let plan = vec![
        run(&live, spec(None, None, None), true),
        run(&live, worker, true),
    ];
    let client = Scripted::new(vec![
        created(Call::Run(live, ContainerKind::ServiceContainer), &api_copy),
        created(
            Call::Run(live, ContainerKind::ServiceContainer),
            &worker_copy,
        ),
    ]);

    let outcome = execute_seeing(
        plan,
        at_gen(observation(&gone, &offline, running()), Gen::new(7)),
        &client,
    )
    .await;

    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    assert_eq!(new_gen(&client, &api_copy), Gen::new(8));
    assert_eq!(new_gen(&client, &worker_copy), Gen::new(8));
    client.assert_done();
}

#[tokio::test]
async fn a_newest_copy_at_the_ceiling_starts_nothing_and_names_the_copy() {
    let (live, gone) = (machine('1'), machine('3'));
    let poisoned = container('a');
    let client = Scripted::new(Vec::new());

    let outcome = execute_seeing(
        vec![run(&live, spec(None, None, None), true)],
        at_gen(
            observation(&gone, &poisoned, running()),
            Gen::new(ployz_decide::copy_gen::CEILING),
        ),
        &client,
    )
    .await;

    let DeployOutcome::Failed {
        failed:
            FailedOperation::Operation {
                error: ExecutionError::Machine { error, .. },
                ..
            },
        ..
    } = &outcome
    else {
        panic!("{outcome:?}");
    };
    assert!(
        error.message.contains(&poisoned.to_string()),
        "{}",
        error.message
    );
    client.assert_done();
}
