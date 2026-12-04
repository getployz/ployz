use ployz_core::ByteQuantity;

use super::*;

#[tokio::test(start_paused = true)]
async fn a_settled_start_waits_out_a_slow_pull() {
    let machine = machine('1');
    let plan = vec![run(
        &machine,
        spec(Some(0), Some(healthcheck()), None),
        false,
    )];
    let client = Scripted::new(vec![Step(
        Call::Run(machine, ContainerKind::ServiceContainer),
        Reply::CreatedAfter(container('a'), || {
            tokio::time::sleep(Duration::from_secs(30 * 60))
        }),
    )]);

    let outcome = execute_with(&plan, &client, &CancellationToken::new()).await;

    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn a_machine_that_stops_answering_fails_the_start_and_discards_the_slot() {
    let machine = machine('1');
    let plan = vec![run(
        &machine,
        spec(Some(0), Some(healthcheck()), None),
        false,
    )];
    let lost = || {
        failed_unavailable(
            Call::Run(machine, ContainerKind::ServiceContainer),
            &format!("Machine {machine} did not answer: deadline has elapsed"),
        )
    };
    let attempts =
        usize::try_from(RESTART_WAIT.as_millis() / RESTART_POLL.as_millis()).unwrap() + 1;
    let mut steps: Vec<Step> = std::iter::repeat_with(lost).take(attempts).collect();
    steps.push(ok(Call::DiscardSlot(
        machine,
        ContainerKind::ServiceContainer,
    )));
    let client = Scripted::new(steps);

    let DeployOutcome::Failed {
        failed: FailedOperation::Operation { error, .. },
        ..
    } = execute_with(&plan, &client, &CancellationToken::new()).await
    else {
        panic!("the deploy should fail");
    };

    let ExecutionError::Machine { error, .. } = error else {
        panic!("a silent Machine fails the start as a Machine error, got {error:?}");
    };
    assert_eq!(error.code, RpcErrorCode::Unavailable);
    assert_eq!(
        error.message,
        format!("Machine {machine} did not answer: deadline has elapsed")
    );
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn dependency_gate_waits_for_all_service_containers_before_the_dependent() {
    let dependency = QualifiedService::parse("app/api").unwrap();
    let dependent = QualifiedService::parse("app/web").unwrap();
    let first_id = container('a');
    let second_id = container('b');
    let mut first = routed(&machine('1'), &first_id, healthy());
    first
        .try_update(|parts| parts.resolved_spec.container.healthcheck = Some(healthcheck()))
        .unwrap();
    let mut second = routed(&machine('2'), &second_id, starting());
    second
        .try_update(|parts| parts.resolved_spec.container.healthcheck = Some(healthcheck()))
        .unwrap();
    let mut second_healthy = second.clone();
    second_healthy
        .try_update(|parts| parts.runtime = healthy())
        .unwrap();
    let new = container('c');
    let mut web = spec(Some(0), None, None);
    web.name = ServiceName::parse("web").unwrap();
    let plan = vec![
        DeployOperation::WaitHealthy {
            machine_id: machine('1'),
            dependent,
            dependency: dependency.clone(),
        },
        run(&machine('1'), web, true),
    ];
    let client = Scripted::new(vec![
        listed(&dependency, vec![first.clone(), second]),
        listed(&dependency, vec![first, second_healthy]),
        created(
            Call::Run(machine('1'), ContainerKind::ServiceContainer),
            &new,
        ),
    ]);

    let outcome = execute_with(&plan, &client, &CancellationToken::new()).await;

    assert!(matches!(outcome, DeployOutcome::Success { .. }));
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn dependency_gate_ignores_a_copy_out_of_rotation() {
    let dependency = QualifiedService::parse("app/api").unwrap();
    let dependent = QualifiedService::parse("app/web").unwrap();
    let serving_id = container('a');
    let superseded_id = container('b');
    let mut serving = observation(&machine('1'), &serving_id, healthy());
    serving
        .try_update(|parts| parts.resolved_spec.container.healthcheck = Some(healthcheck()))
        .unwrap();
    let mut superseded = observation(&machine('1'), &superseded_id, exited(1));
    superseded
        .try_update(|parts| parts.resolved_spec.container.healthcheck = Some(healthcheck()))
        .unwrap();
    let mut web = spec(Some(0), None, None);
    web.name = ServiceName::parse("web").unwrap();
    let plan = vec![
        DeployOperation::WaitHealthy {
            machine_id: machine('1'),
            dependent,
            dependency: dependency.clone(),
        },
        run(&machine('1'), web, true),
    ];
    let client = Scripted {
        observations: Some(vec![serving, superseded]),
        ..Scripted::new(vec![created(
            Call::Run(machine('1'), ContainerKind::ServiceContainer),
            &container('c'),
        )])
    }
    .with_copy(&machine('1'), &serving_id, CopyRotation::In)
    .with_copy(&machine('1'), &superseded_id, CopyRotation::Out);

    let outcome = execute_with(&plan, &client, &CancellationToken::new()).await;

    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "an Out copy awaiting removal must not fail the dependent, got {outcome:?}"
    );
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn a_dependency_wait_reports_its_elapsed_and_deadline_clocks() {
    let dependency = QualifiedService::parse("app/api").unwrap();
    let mut observed = routed(&machine('1'), &container('a'), starting());
    observed
        .try_update(|parts| parts.resolved_spec.container.healthcheck = Some(healthcheck()))
        .unwrap();
    let plan = vec![DeployOperation::WaitHealthy {
        machine_id: machine('1'),
        dependent: QualifiedService::parse("app/web").unwrap(),
        dependency,
    }];
    let client = Scripted {
        observations: Some(vec![observed]),
        cancel_on_prepare: None,
        ..Scripted::new(Vec::new())
    };
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();

    super::super::execute_operation_sequence(
        &crate::deploy::DeployPlan::for_execution_test(plan, test_namespace()),
        &run_id(),
        &client,
        &CancellationToken::new(),
        Some(tx),
    )
    .await;

    let mut clocks = Vec::new();
    while let Ok(event) = rx.try_recv() {
        let DeployEvent::Progress { rows, .. } = event else {
            continue;
        };
        clocks.extend(rows.into_iter().filter_map(|row| {
            if let ployz_core::OperationStatus::Running {
                phase:
                    OperationPhase::WaitingForHealth {
                        elapsed_ms,
                        deadline_ms,
                        ..
                    },
                ..
            } = row.status
            {
                Some((elapsed_ms, deadline_ms))
            } else {
                None
            }
        }));
    }
    assert!(clocks.len() > 1, "{clocks:?}");
    assert!(
        clocks.iter().all(|(_, deadline_ms)| *deadline_ms > 0),
        "{clocks:?}"
    );
    assert!(
        clocks
            .windows(2)
            .all(|pair| matches!(pair, [(earlier, _), (later, _)] if earlier < later)),
        "{clocks:?}"
    );
}

#[tokio::test]
async fn dependency_gate_rejects_zero_service_containers_and_hooks() {
    let dependency = QualifiedService::parse("app/api").unwrap();
    for containers in [Vec::new(), {
        let id = container('a');
        let mut hook = observation(&machine('1'), &id, healthy());
        hook.try_update(|parts| parts.kind = ContainerKind::PreDeployHook)
            .unwrap();
        vec![hook]
    }] {
        let plan = vec![DeployOperation::WaitHealthy {
            machine_id: machine('1'),
            dependent: QualifiedService::parse("app/web").unwrap(),
            dependency: dependency.clone(),
        }];
        let client = Scripted::new(vec![listed(&dependency, containers)]);

        let outcome = execute_with(&plan, &client, &CancellationToken::new()).await;

        assert!(matches!(
            outcome,
            DeployOutcome::Failed {
                failed: FailedOperation::Operation {
                    error: ExecutionError::DependencyHealth {
                        failure: DependencyHealthFailure::NoContainers,
                        ..
                    },
                    ..
                },
                ..
            }
        ));
        client.assert_done();
    }
}

#[tokio::test(start_paused = true)]
async fn dependency_gate_accepts_a_container_that_passed_once_and_is_failing_now() {
    let dependency = QualifiedService::parse("app/api").unwrap();
    let id = container('a');
    let mut observed = routed(&machine('1'), &id, failing());
    observed
        .try_update(|parts| parts.resolved_spec.container.healthcheck = Some(healthcheck()))
        .unwrap();
    let plan = vec![DeployOperation::WaitHealthy {
        machine_id: machine('1'),
        dependent: QualifiedService::parse("app/web").unwrap(),
        dependency: dependency.clone(),
    }];
    let client = Scripted::new(vec![listed(&dependency, vec![observed])]);

    let started = tokio::time::Instant::now();
    let outcome = execute_with(&plan, &client, &CancellationToken::new()).await;

    assert!(matches!(outcome, DeployOutcome::Success { .. }));
    assert_eq!(started.elapsed(), std::time::Duration::ZERO);
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn dependency_gate_uses_short_unhealthy_and_healthcheck_starting_deadlines() {
    let dependency = QualifiedService::parse("app/api").unwrap();
    for (runtime, deadline_millis, seconds, expected) in [
        (unhealthy(), None, 5, "runtime"),
        (starting(), None, 7, "timed_out"),
        (running(), None, 7, "timed_out"),
        (ContainerRuntimeObservation::Restarting, None, 5, "runtime"),
        (starting(), Some(3_000), 3, "timed_out"),
    ] {
        let id = container('a');
        let mut observed = routed(&machine('1'), &id, runtime);
        observed
            .try_update(|parts| {
                parts.resolved_spec.container.healthcheck = Some(
                    ployz_core::HealthcheckSpec::Configured(ployz_core::ConfiguredHealthcheck {
                        interval_millis: Some(1_000),
                        timeout_millis: Some(1_000),
                        retries: Some(1),
                        deadline_millis,
                        ..configured_healthcheck()
                    }),
                )
            })
            .unwrap();
        let plan = vec![DeployOperation::WaitHealthy {
            machine_id: machine('1'),
            dependent: QualifiedService::parse("app/web").unwrap(),
            dependency: dependency.clone(),
        }];
        let client = Scripted {
            observations: Some(vec![observed]),
            cancel_on_prepare: None,
            ..Scripted::new(Vec::new())
        };

        let started = tokio::time::Instant::now();
        let outcome = tokio::time::timeout(
            std::time::Duration::from_secs(seconds + 1),
            execute_with(&plan, &client, &CancellationToken::new()),
        )
        .await
        .expect("dependency health must finish by its deadline");
        assert_eq!(started.elapsed(), std::time::Duration::from_secs(seconds));

        let DeployOutcome::Failed {
            failed:
                FailedOperation::Operation {
                    error:
                        ExecutionError::DependencyHealth {
                            failure: DependencyHealthFailure::Container { failure, .. },
                            ..
                        },
                    ..
                },
            ..
        } = outcome
        else {
            panic!("unexpected outcome: {outcome:?}");
        };
        assert_eq!(
            match failure {
                HealthFailure::TimedOut { .. } => "timed_out",
                HealthFailure::Runtime { .. } => "runtime",
                HealthFailure::Cancelled => "cancelled",
            },
            expected
        );
        client.assert_done();
    }
}

#[tokio::test(start_paused = true)]
async fn dependency_gate_deadline_follows_the_healthcheck_kind() {
    let dependency = QualifiedService::parse("app/api").unwrap();
    let http = |timeout_seconds| {
        Some(ployz_core::HealthcheckSpec::Http(
            ployz_core::HttpHealthcheck {
                path: "/".into(),
                port: std::num::NonZeroU16::new(80).unwrap(),
                timeout_seconds,
            },
        ))
    };
    for (spec, runtime, seconds, expected) in [
        (
            http(3),
            ContainerRuntimeObservation::Restarting,
            3,
            "runtime",
        ),
        (http(3), unhealthy(), 3, "timed_out"),
        (None, ContainerRuntimeObservation::Restarting, 5, "runtime"),
        (None, running(), 185, "timed_out"),
        (
            Some(ployz_core::HealthcheckSpec::Disabled),
            running(),
            185,
            "timed_out",
        ),
    ] {
        let mut observed = routed(&machine('1'), &container('a'), runtime);
        observed
            .try_update(|parts| parts.resolved_spec.container.healthcheck = spec)
            .unwrap();
        let plan = vec![DeployOperation::WaitHealthy {
            machine_id: machine('1'),
            dependent: QualifiedService::parse("app/web").unwrap(),
            dependency: dependency.clone(),
        }];
        let client = Scripted {
            observations: Some(vec![observed]),
            cancel_on_prepare: None,
            ..Scripted::new(Vec::new())
        };

        let started = tokio::time::Instant::now();
        let outcome = tokio::time::timeout(
            std::time::Duration::from_secs(seconds + 1),
            execute_with(&plan, &client, &CancellationToken::new()),
        )
        .await
        .expect("dependency health must finish by its deadline");
        assert_eq!(started.elapsed(), std::time::Duration::from_secs(seconds));

        let DeployOutcome::Failed {
            failed:
                FailedOperation::Operation {
                    error:
                        ExecutionError::DependencyHealth {
                            failure: DependencyHealthFailure::Container { failure, .. },
                            ..
                        },
                    ..
                },
            ..
        } = outcome
        else {
            panic!("unexpected outcome: {outcome:?}");
        };
        assert_eq!(
            match failure {
                HealthFailure::TimedOut { .. } => "timed_out",
                HealthFailure::Runtime { .. } => "runtime",
                HealthFailure::Cancelled => "cancelled",
            },
            expected
        );
        client.assert_done();
    }
}

#[tokio::test]
async fn a_failed_verdict_fails_the_start_naming_the_container_without_polling_it() {
    let machine = machine('1');
    let new = container('a');
    let last_check = LastHealthCheck::exited(127, "sh: pg_isready: not found\n");
    let plan = vec![run(
        &machine,
        spec(Some(0), Some(healthcheck()), None),
        false,
    )];
    let client = Scripted::new(vec![
        Step(
            Call::Run(machine, ContainerKind::ServiceContainer),
            Reply::Settled(
                new,
                HealthVerdict::Failed {
                    observation: unhealthy(),
                    last_check: Some(last_check.clone()),
                    oom_killed: false,
                    last_exit_code: None,
                    departing: None,
                },
            ),
        ),
        ok(Call::Discard(machine, new)),
    ]);

    let DeployOutcome::Failed {
        failed: FailedOperation::Operation { error, .. },
        ..
    } = execute_with(&plan, &client, &CancellationToken::new()).await
    else {
        panic!("the deploy should fail");
    };
    assert_eq!(
        error,
        ExecutionError::Health {
            container_id: new,
            failure: HealthFailure::Runtime {
                observation: unhealthy(),
                last_check: Some(last_check),
            },
            out_of_memory: None,
            last_run: None,
            departing: None,
        }
    );
    assert!(
        error.to_string().ends_with(
            "running (health: unhealthy); last check exited 127: sh: pg_isready: not found"
        ),
        "{error}"
    );
    client.assert_done();
}

#[tokio::test]
async fn a_timed_out_verdict_fails_the_start() {
    let machine = machine('1');
    let new = container('a');
    let plan = vec![run(
        &machine,
        spec(Some(0), Some(healthcheck()), None),
        false,
    )];
    let client = Scripted::new(vec![
        Step(
            Call::Run(machine, ContainerKind::ServiceContainer),
            Reply::Settled(
                new,
                HealthVerdict::TimedOut {
                    deadline_millis: None,
                    last_check: None,
                    oom_killed: false,
                    departing: None,
                },
            ),
        ),
        ok(Call::Discard(machine, new)),
    ]);

    let outcome = execute_with(&plan, &client, &CancellationToken::new()).await;

    assert!(matches!(
        outcome,
        DeployOutcome::Failed {
            failed: FailedOperation::Operation {
                error: ExecutionError::Health {
                    container_id,
                    failure: HealthFailure::TimedOut {
                        deadline_millis: None,
                        last_check: None,
                    },
                    out_of_memory: None,
                    last_run: None,
                    departing: None,
                },
                ..
            },
            ..
        } if container_id == new
    ));
    client.assert_done();
}

#[tokio::test]
async fn a_verdict_docker_killed_out_of_memory_fails_with_the_memory_limit() {
    let machine = machine('1');
    let new = container('a');
    let limit = ByteQuantity::try_from(16 * 1024 * 1024).unwrap();
    let last_check = LastHealthCheck::exited(1, "wget: can't connect to remote host");
    for (memory_bytes, oom_killed, out_of_memory) in [
        (
            Some(limit),
            true,
            Some(OutOfMemory {
                memory_bytes: Some(limit),
            }),
        ),
        (None, true, Some(OutOfMemory { memory_bytes: None })),
        (Some(limit), false, None),
    ] {
        let mut spec = spec(Some(0), Some(healthcheck()), None);
        spec.container.resources.memory_bytes = memory_bytes;
        let plan = vec![run(&machine, spec, false)];
        let client = Scripted::new(vec![
            Step(
                Call::Run(machine, ContainerKind::ServiceContainer),
                Reply::Settled(
                    new,
                    HealthVerdict::TimedOut {
                        deadline_millis: Some(30_000),
                        last_check: Some(last_check.clone()),
                        oom_killed,
                        departing: None,
                    },
                ),
            ),
            ok(Call::Discard(machine, new)),
        ]);

        let DeployOutcome::Failed {
            failed: FailedOperation::Operation { error, .. },
            ..
        } = execute_with(&plan, &client, &CancellationToken::new()).await
        else {
            panic!("the deploy should fail");
        };
        assert_eq!(
            error,
            ExecutionError::Health {
                container_id: new,
                failure: HealthFailure::TimedOut {
                    deadline_millis: Some(30_000),
                    last_check: Some(last_check.clone()),
                },
                out_of_memory,
                last_run: None,
                departing: None,
            }
        );
        client.assert_done();
    }
}

#[tokio::test]
async fn skipping_the_health_monitor_answers_once_started() {
    let machine = machine('1');
    let new = container('a');
    let plan = vec![run(
        &machine,
        spec(Some(0), Some(healthcheck()), None),
        true,
    )];
    let client = Scripted::new(vec![created(
        Call::Run(machine, ContainerKind::ServiceContainer),
        &new,
    )]);

    assert!(matches!(
        execute_with(&plan, &client, &CancellationToken::new()).await,
        DeployOutcome::Success { .. }
    ));
    assert!(
        client
            .answers()
            .iter()
            .all(|answer| *answer == AnswerWhen::Started)
    );
    client.assert_done();
}

/// The copy this run starts is labelled by its create, not by the test, so the
/// dependency wait finds it as production does.
#[tokio::test(start_paused = true)]
async fn dependency_prefers_this_runs_copies() {
    let dependency = QualifiedService::parse("app/api").unwrap();
    let other = DeploymentLogId::parse("other").unwrap();
    let copy = |hex: char, deploy: Option<&str>, runtime: ContainerRuntimeObservation| {
        let mut observed = serving(&machine('1'), &container(hex), deploy);
        observed
            .try_update(|parts| {
                parts.runtime = runtime;
                parts.resolved_spec.container.healthcheck = Some(healthcheck());
            })
            .unwrap();
        observed
    };
    let started = container('a');
    let cases = [
        (
            "this run's copy is chosen over another run's In copy",
            Some(started),
            vec![
                (copy('a', None, healthy()), None),
                (copy('b', Some("other"), exited(1)), Some(CopyRotation::In)),
            ],
        ),
        (
            "the In copies are chosen when this run started none",
            None,
            vec![
                (copy('a', Some("other"), healthy()), Some(CopyRotation::In)),
                (
                    copy('b', Some("other"), exited(1)),
                    Some(CopyRotation::Pending),
                ),
                (
                    copy('c', Some("other"), exited(1)),
                    Some(CopyRotation::Held(other.clone())),
                ),
                (copy('d', Some("run"), exited(1)), Some(CopyRotation::Out)),
            ],
        ),
    ];
    for (case, started, copies) in cases {
        let mut web = spec(Some(0), None, None);
        web.name = ServiceName::parse("web").unwrap();
        let mut plan = Vec::new();
        let mut steps = Vec::new();
        if let Some(started) = started {
            plan.push(run(&machine('1'), spec(Some(0), None, None), true));
            steps.push(created(
                Call::Run(machine('1'), ContainerKind::ServiceContainer),
                &started,
            ));
        }
        plan.extend([
            DeployOperation::WaitHealthy {
                machine_id: machine('1'),
                dependent: QualifiedService::parse("app/web").unwrap(),
                dependency: dependency.clone(),
            },
            run(&machine('1'), web, true),
        ]);
        steps.push(created(
            Call::Run(machine('1'), ContainerKind::ServiceContainer),
            &container('e'),
        ));
        let mut client = Scripted {
            observations: Some(
                copies
                    .iter()
                    .map(|(observed, _)| observed.clone())
                    .collect(),
            ),
            ..Scripted::new(steps)
        };
        for (observed, rotation) in copies {
            if let Some(rotation) = rotation {
                client = client.with_copy(&machine('1'), &observed.container_id, rotation);
            }
        }

        let outcome = execute_with(&plan, &client, &CancellationToken::new()).await;

        assert!(
            matches!(outcome, DeployOutcome::Success { .. }),
            "{case}: {outcome:?}"
        );
        client.assert_done();
    }
}

fn no_containers(outcome: &DeployOutcome<ExecutionError>) -> bool {
    matches!(
        outcome,
        DeployOutcome::Failed {
            failed: FailedOperation::Operation {
                error: ExecutionError::DependencyHealth {
                    failure: DependencyHealthFailure::NoContainers,
                    ..
                },
                ..
            },
            ..
        }
    )
}

#[tokio::test(start_paused = true)]
async fn a_started_copy_gone_from_its_server_is_not_stood_in_for_by_an_old_copy() {
    let dependency = QualifiedService::parse("app/api").unwrap();
    let mut old = routed(&machine('1'), &container('b'), healthy());
    old.try_update(|parts| parts.resolved_spec.container.healthcheck = Some(healthcheck()))
        .unwrap();
    let mut web = spec(Some(0), None, None);
    web.name = ServiceName::parse("web").unwrap();
    let plan = vec![
        run(&machine('1'), spec(Some(0), None, None), true),
        DeployOperation::WaitHealthy {
            machine_id: machine('1'),
            dependent: QualifiedService::parse("app/web").unwrap(),
            dependency,
        },
        run(&machine('1'), web, true),
    ];
    let client = Scripted {
        observations: Some(vec![old]),
        ..Scripted::new(vec![created(
            Call::Run(machine('1'), ContainerKind::ServiceContainer),
            &container('a'),
        )])
    }
    .with_copy(&machine('1'), &container('b'), CopyRotation::In);

    let outcome = execute_with(&plan, &client, &CancellationToken::new()).await;

    assert!(no_containers(&outcome), "{outcome:?}");
}

#[tokio::test(start_paused = true)]
async fn a_kept_copy_gone_from_its_server_is_not_stood_in_for_by_another_in_copy() {
    let dependency = QualifiedService::parse("app/api").unwrap();
    let mut other = routed(&machine('1'), &container('c'), healthy());
    other
        .try_update(|parts| parts.resolved_spec.container.healthcheck = Some(healthcheck()))
        .unwrap();
    let plan = crate::deploy::DeployPlan::for_execution_test(
        vec![DeployOperation::WaitHealthy {
            machine_id: machine('1'),
            dependent: QualifiedService::parse("app/web").unwrap(),
            dependency: dependency.clone(),
        }],
        test_namespace(),
    )
    .with_serving(dependency, BTreeMap::from([(container('b'), machine('1'))]));
    let client = Scripted {
        observations: Some(vec![other]),
        ..Scripted::new(Vec::new())
    }
    .with_copy(&machine('1'), &container('c'), CopyRotation::In);

    let outcome = super::super::execute_operation_sequence(
        &plan,
        &run_id(),
        &client,
        &CancellationToken::new(),
        None,
    )
    .await;

    assert!(no_containers(&outcome), "{outcome:?}");
}

async fn wait_on_kept(kept: &[(char, char)], client: &Scripted) -> DeployOutcome<ExecutionError> {
    let dependency = QualifiedService::parse("app/api").unwrap();
    let plan = crate::deploy::DeployPlan::for_execution_test(
        vec![DeployOperation::WaitHealthy {
            machine_id: machine('1'),
            dependent: QualifiedService::parse("app/web").unwrap(),
            dependency: dependency.clone(),
        }],
        test_namespace(),
    )
    .with_serving(
        dependency,
        kept.iter()
            .map(|(copy, on)| (container(*copy), machine(*on)))
            .collect(),
    );
    super::super::execute_operation_sequence(
        &plan,
        &run_id(),
        client,
        &CancellationToken::new(),
        None,
    )
    .await
}

#[tokio::test(start_paused = true)]
async fn a_kept_copy_out_of_rotation_does_not_count_however_healthy() {
    let mut kept = observation(&machine('1'), &container('b'), healthy());
    kept.try_update(|parts| parts.resolved_spec.container.healthcheck = Some(healthcheck()))
        .unwrap();
    let client = Scripted {
        observations: Some(vec![kept]),
        ..Scripted::new(Vec::new())
    }
    .with_copy(&machine('1'), &container('b'), CopyRotation::Out);

    let outcome = wait_on_kept(&[('b', '1')], &client).await;

    assert!(no_containers(&outcome), "{outcome:?}");
}

#[tokio::test(start_paused = true)]
async fn a_kept_copy_on_a_server_gone_down_since_the_plan_is_left_out() {
    let mut kept = routed(&machine('1'), &container('b'), healthy());
    kept.try_update(|parts| parts.resolved_spec.container.healthcheck = Some(healthcheck()))
        .unwrap();
    let client = Scripted {
        observations: Some(vec![kept]),
        down: BTreeSet::from([machine('2')]),
        ..Scripted::new(Vec::new())
    }
    .with_copy(&machine('1'), &container('b'), CopyRotation::In);

    let outcome = wait_on_kept(&[('b', '1'), ('c', '2')], &client).await;

    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
}

/// A stop-first replacement fails to start, and the old copy it restores is OOM-killed.
/// The failure names the old copy's own memory limit, not the replacement's.
async fn restored_oom_limit(replacement_mib: i64) {
    let machine = machine('1');
    let old = container('a');
    let old_limit = ByteQuantity::try_from(16 * 1024 * 1024).unwrap();
    let new_limit = ByteQuantity::try_from(replacement_mib * 1024 * 1024).unwrap();
    let mut old_spec = spec(Some(0), Some(healthcheck()), None);
    old_spec.container.resources.memory_bytes = Some(old_limit);
    let mut operation = replacement(&machine, &old, UpdateOrder::StopFirst);
    let DeployOperation::ReplaceContainer(ref mut replacement) = operation else {
        panic!("expected a replacement");
    };
    replacement.spec.container.resources.memory_bytes = Some(new_limit);
    let verdict = HealthVerdict::Failed {
        observation: unhealthy(),
        last_check: None,
        oom_killed: true,
        last_exit_code: None,
        departing: None,
    };
    let client = Scripted {
        observed_specs: BTreeMap::from([(old, old_spec)]),
        ..Scripted::new(vec![
            observed(Call::Inspect(machine, old), running()),
            ok(Call::Stop(machine, old)),
            failed(
                Call::Run(machine, ContainerKind::ServiceContainer),
                "new image creation failed",
            ),
            ok(Call::DiscardSlot(machine, ContainerKind::ServiceContainer)),
            Step(
                Call::Restart(machine, old),
                Reply::Settled(old, verdict.clone()),
            ),
        ])
    }
    .with_copy(&machine, &old, CopyRotation::In);
    let outcome = execute_with(&[operation], &client, &CancellationToken::new()).await;
    let DeployOutcome::Failed {
        failed:
            FailedOperation::Replacement {
                compensation:
                    ReplacementCompensation::OldStopped {
                        restore_old_container: RestoreAttempt::Failed { error },
                        ..
                    },
                ..
            },
        ..
    } = outcome
    else {
        panic!("expected a failed restore, got {outcome:?}");
    };
    assert_eq!(
        error,
        ExecutionError::Health {
            container_id: old,
            failure: verdict.into_failure().unwrap(),
            out_of_memory: Some(OutOfMemory {
                memory_bytes: Some(old_limit),
            }),
            last_run: None,
            departing: None,
        }
    );
    client.assert_done();
}

#[tokio::test]
async fn a_restored_copy_killed_for_memory_names_its_own_limit() {
    restored_oom_limit(64).await;
}

#[tokio::test]
async fn a_restored_copy_killed_for_memory_under_an_unchanged_limit_names_it() {
    restored_oom_limit(16).await;
}

/// A start that failed while its Server was being removed gets exactly the cleanup
/// any failed start gets: the slot is discarded, so a copy the Leave never took is
/// not left running should the Leave fail. The failure keeps its code and message,
/// and the deploy names the removal (#2924).
#[tokio::test]
async fn a_start_that_failed_while_its_server_left_is_cleaned_up_as_ever() {
    let machine = machine('1');
    let plan = vec![run(
        &machine,
        spec(Some(0), Some(healthcheck()), None),
        false,
    )];
    let client = Scripted::new(vec![
        Step(
            Call::Run(machine, ContainerKind::ServiceContainer),
            Reply::Error(error("detail temporarily unavailable").overlapping_leave(&leaving())),
        ),
        ok(Call::DiscardSlot(machine, ContainerKind::ServiceContainer)),
    ]);

    let DeployOutcome::Failed {
        failed: FailedOperation::Operation { error, .. },
        ..
    } = execute_with(&plan, &client, &CancellationToken::new()).await
    else {
        panic!("the deploy should fail");
    };

    let ExecutionError::Machine {
        action: MachineAction::CreateContainer,
        error: answered,
    } = &error
    else {
        panic!("the start's own failure comes back: {error:?}");
    };
    assert_eq!(answered.code, RpcErrorCode::Internal);
    assert_eq!(answered.message, "detail temporarily unavailable");
    assert_eq!(
        ployz_store::Failure::of(&error, &[]).reason,
        "Server lc-3 was removed while the deploy ran"
    );
    client.assert_done();
}

/// A copy found unhealthy while its Server was being removed is answered by its own
/// verdict, so the deploy removes it as it does any unhealthy copy, keeps the
/// Container in the stored failure, and names the removal, not the exit (#2924).
#[tokio::test]
async fn a_copy_found_unhealthy_while_its_server_left_is_removed_and_the_removal_named() {
    let machine = machine('1');
    let new = container('a');
    let plan = vec![run(
        &machine,
        spec(Some(0), Some(healthcheck()), None),
        false,
    )];
    let client = Scripted::new(vec![
        Step(
            Call::Run(machine, ContainerKind::ServiceContainer),
            Reply::Settled(new, exited_leaving()),
        ),
        ok(Call::Discard(machine, new)),
    ]);

    let DeployOutcome::Failed {
        failed: FailedOperation::Operation { error, .. },
        ..
    } = execute_with(&plan, &client, &CancellationToken::new()).await
    else {
        panic!("the deploy should fail");
    };

    assert_eq!(
        error,
        ExecutionError::Health {
            container_id: new,
            failure: HealthFailure::Runtime {
                observation: exited(0),
                last_check: None,
            },
            out_of_memory: None,
            last_run: None,
            departing: Some(departure()),
        }
    );
    let failure = ployz_store::Failure::of(&error, &[]);
    assert_eq!(
        failure.reason,
        "Server lc-3 was removed while the deploy ran"
    );
    assert!(failure.cause.is_empty(), "{failure:?}");
    client.assert_done();
}

/// `api` with a new image, so its Deploy replaces every copy of the old one.
fn new_api() -> ployz_core::RequestedServiceSpec {
    let mut desired = spec(Some(0), Some(healthcheck()), None);
    desired.container.image = "alpine:new".into();
    serde_json::from_value(serde_json::to_value(&desired).unwrap()).unwrap()
}

/// The options of a runner whose Store claim reports `ended` as the runs that ended.
fn ended_options(ended: &[&str]) -> crate::deploy::PlanOptions {
    crate::deploy::PlanOptions::default().as_runner(ployz_core::RunnerOptions {
        admitted_prune: ployz_core::AdmittedPrune::default(),
        operator: ployz_core::Operator::Cloud,
        ended_runs: ended
            .iter()
            .map(|run| DeploymentLogId::parse(*run).unwrap())
            .collect(),
        recreate: std::collections::BTreeSet::new(),
        signed: std::collections::BTreeSet::new(),
    })
}

/// The Deploy of `api` such a runner plans from what `client` holds.
fn plan_api(client: &Scripted, ended: &[&str]) -> crate::deploy::DeployPlan {
    let intent =
        crate::deploy::DeployIntent::apply_one(test_namespace(), new_api(), ended_options(ended));
    crate::deploy::plan_deploy(&intent, &client.snapshot()).unwrap()
}

/// Run `run`'s Deploy of `api` against what `client` holds, with `ended` as the
/// runs its Store claim reports ended.
async fn deploy_as(client: &Scripted, run: &str, ended: &[&str]) -> DeployOutcome<ExecutionError> {
    let plan = plan_api(client, ended);
    super::super::execute_operation_sequence(
        &plan,
        &DeploymentLogId::parse(run).unwrap(),
        client,
        &CancellationToken::new(),
        None,
    )
    .await
}

fn pending_copies(client: &Scripted) -> Vec<ContainerId> {
    client
        .snapshot()
        .containers
        .iter()
        .filter(|copy| copy.rotation == Some(CopyRotation::Pending))
        .map(|copy| copy.container_id)
        .collect()
}

/// Each run's new copy fails its check and its Machine can't remove it, as when the
/// runner dies or the Server drops off mid-deploy (#2218). Each later run removes
/// what the one before left before it starts its own copy.
#[tokio::test(start_paused = true)]
async fn a_failing_deploy_repeated_leaves_only_its_own_copy() {
    let machine = machine('1');
    let serving = container('b');
    let client = Scripted::new(Vec::new()).with_copy(&machine, &serving, CopyRotation::In);
    let mut ended = Vec::new();
    let mut left = None;
    for (run, new) in [
        ("run-1", container('c')),
        ("run-2", container('d')),
        ("run-3", container('e')),
    ] {
        if let Some(earlier) = left {
            client.add_steps([ok(Call::Discard(machine, earlier))]);
        }
        client.add_steps([
            unhealthy_run(machine, &new),
            failed(Call::Discard(machine, new), "Docker did not answer"),
        ]);

        let outcome = deploy_as(&client, run, &ended).await;

        assert!(
            matches!(outcome, DeployOutcome::Failed { .. }),
            "{outcome:?}"
        );
        client.assert_done();
        ended.push(run);
        left = Some(new);
    }
    assert_eq!(pending_copies(&client), [container('e')]);
    assert_eq!(client.rotation(&serving), Some(CopyRotation::In));
}

/// A Pending copy whose run may still act stays: one by a run the claim did not
/// report ended, and a Replica Move's, whose slot no Deploy names.
#[tokio::test(start_paused = true)]
async fn a_failing_deploy_keeps_the_pending_copies_a_live_run_may_own() {
    let machine = machine('1');
    let serving = container('b');
    let live = container('c');
    let moved = container('d');
    let new = container('e');
    let client = Scripted::new(vec![
        unhealthy_run(machine, &new),
        ok(Call::Discard(machine, new)),
    ])
    .with_copy(&machine, &serving, CopyRotation::In)
    .with_copy(&machine, &live, CopyRotation::Pending)
    .with_deploy(&live, &DeploymentLogId::parse("live").unwrap())
    .with_key(&live, "live:0123456789abcdef:0")
    .with_copy(&machine, &moved, CopyRotation::Pending)
    .with_deploy(&moved, &DeploymentLogId::parse("ended").unwrap())
    .with_key(&moved, &format!("move:{serving}"));

    let outcome = deploy_as(&client, "run-1", &["ended"]).await;

    assert!(
        matches!(outcome, DeployOutcome::Failed { .. }),
        "{outcome:?}"
    );
    client.assert_done();
    assert_eq!(pending_copies(&client), [live, moved]);
}

/// The Deploy of an unchanged `api` beside a new `web` that a runner whose Store
/// claim reports `ended` plans from what `client` holds.
fn plan_web(client: &Scripted, ended: &[&str]) -> crate::deploy::DeployPlan {
    let unchanged: ployz_core::RequestedServiceSpec =
        serde_json::from_value(serde_json::to_value(spec(None, None, None)).unwrap()).unwrap();
    let mut web = unchanged.clone();
    web.name = ServiceName::parse("web").unwrap();
    web.ports.clear();
    let intent = crate::deploy::DeployIntent::apply_all(
        test_namespace(),
        [&unchanged, &web],
        ended_options(ended),
    );
    crate::deploy::plan_deploy(&intent, &client.snapshot()).unwrap()
}

#[tokio::test(start_paused = true)]
async fn a_left_copy_that_came_in_before_its_removal_goes_out_once_the_deploy_serves() {
    let machine = machine('1');
    let serving = container('b');
    let promoted = container('c');
    let new = container('d');
    let client = Scripted::new(vec![
        created(Call::Run(machine, ContainerKind::ServiceContainer), &new),
        ok(Call::Remove(machine, promoted)),
    ])
    .with_copy(&machine, &serving, CopyRotation::In)
    .with_copy(&machine, &promoted, CopyRotation::Pending)
    .with_deploy(&promoted, &DeploymentLogId::parse("superseded").unwrap())
    .with_key(&promoted, "superseded:0123456789abcdef:0");
    let plan = plan_web(&client, &["superseded"]);
    bring_in_after_planned_removal(&client, &promoted);

    let (outcome, warnings) = committed_warnings(&plan, &client).await;

    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    assert!(warnings.is_empty(), "{warnings:?}");
    client.assert_done();
    assert_eq!(client.rotation(&promoted), None);
}

#[tokio::test(start_paused = true)]
async fn a_left_copy_that_came_in_stays_serving_when_the_deploy_fails() {
    let machine = machine('1');
    let serving = container('b');
    let promoted = container('c');
    let client = Scripted::new(vec![
        failed(
            Call::Run(machine, ContainerKind::ServiceContainer),
            "image not found",
        ),
        ok(Call::DiscardSlot(machine, ContainerKind::ServiceContainer)),
    ])
    .with_copy(&machine, &serving, CopyRotation::In)
    .with_copy(&machine, &promoted, CopyRotation::Pending)
    .with_deploy(&promoted, &DeploymentLogId::parse("superseded").unwrap())
    .with_key(&promoted, "superseded:0123456789abcdef:0");
    let plan = plan_web(&client, &["superseded"]);
    bring_in_after_planned_removal(&client, &promoted);

    let (outcome, warnings) =
        super::flip::reported_warnings(&plan, &client, &CancellationToken::new()).await;

    assert!(
        matches!(outcome, DeployOutcome::Failed { .. }),
        "{outcome:?}"
    );
    assert_eq!(
        warnings.iter().map(ToString::to_string).collect::<Vec<_>>(),
        [super::flip::left_running(
            &promoted,
            "machine-1",
            "it came into routing after this deploy planned"
        )]
    );
    client.assert_done();
    assert_eq!(client.rotation(&promoted), Some(CopyRotation::In));
}

async fn committed_warnings(
    plan: &crate::deploy::DeployPlan,
    client: &Scripted,
) -> (DeployOutcome<ExecutionError>, Vec<DeployWarning>) {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let (acknowledge, commit) = tokio::sync::oneshot::channel();
    let mut acknowledge = Some(acknowledge);
    let cancellation = CancellationToken::new();
    let id = run_id();
    let work = super::super::execute_with_switch_commit(
        plan,
        &id,
        client,
        &cancellation,
        Some(tx),
        Some(commit),
        crate::deploy::pipeline::CensusTail::default(),
        super::super::test_start(),
    );
    tokio::pin!(work);
    let mut warnings = Vec::new();
    let outcome = loop {
        tokio::select! {
            biased;
            event = rx.recv() => match event {
                Some(DeployEvent::Progress { live_at: Some(_), .. }) => {
                    if let Some(acknowledge) = acknowledge.take() {
                        let _ = acknowledge.send(crate::deploy::SwitchDecision::Committed);
                    }
                }
                Some(DeployEvent::Warning { warning }) => warnings.push(warning),
                Some(_) => {}
                None => break work.await,
            },
            outcome = &mut work => break outcome,
        }
    };
    while let Ok(event) = rx.try_recv() {
        if let DeployEvent::Warning { warning } = event {
            warnings.push(warning);
        }
    }
    (outcome, warnings)
}

fn bring_in_after_planned_removal(client: &Scripted, copy: &ContainerId) {
    client
        .copies
        .lock()
        .unwrap()
        .get_mut(copy)
        .unwrap()
        .rotation = CopyRotation::In;
}

/// A Deploy cancelled while a Server sits on the removal of a copy an ended run
/// left stops waiting on it and names the copy.
#[tokio::test(start_paused = true)]
async fn a_cancel_during_a_left_copys_removal_names_the_copy_at_once() {
    let machine = machine('1');
    let serving = container('b');
    let left = container('c');
    let client = Scripted::new(vec![Step(Call::Discard(machine, left), Reply::Pending)])
        .with_copy(&machine, &serving, CopyRotation::In)
        .with_copy(&machine, &left, CopyRotation::Pending)
        .with_deploy(&left, &DeploymentLogId::parse("ended").unwrap())
        .with_key(&left, "ended:0123456789abcdef:0");
    let plan = plan_web(&client, &["ended"]);
    let cancellation = CancellationToken::new();
    let cancel = cancellation.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(1)).await;
        cancel.cancel();
    });
    let started = tokio::time::Instant::now();

    let (outcome, warnings) = super::flip::reported_warnings(&plan, &client, &cancellation).await;

    assert!(started.elapsed() < RESTART_WAIT, "{:?}", started.elapsed());
    assert!(
        !matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    assert_eq!(
        warnings.iter().map(ToString::to_string).collect::<Vec<_>>(),
        [super::flip::left_running(&left, "machine-1", "interrupted")]
    );
    client.assert_done();
}

/// Removing a copy an ended run left fails on its Server. The Deploy names the
/// copy and still deploys every Service.
#[tokio::test(start_paused = true)]
async fn a_left_copy_the_deploy_cannot_remove_is_named_and_holds_up_no_service() {
    let machine = machine('1');
    let serving = container('b');
    let left = container('c');
    let new = container('d');
    let client = Scripted::new(vec![
        failed(Call::Discard(machine, left), "Docker did not answer"),
        created(Call::Run(machine, ContainerKind::ServiceContainer), &new),
    ])
    .with_copy(&machine, &serving, CopyRotation::In)
    .with_copy(&machine, &left, CopyRotation::Pending)
    .with_deploy(&left, &DeploymentLogId::parse("ended").unwrap())
    .with_key(&left, "ended:0123456789abcdef:0");
    let plan = plan_web(&client, &["ended"]);

    let (outcome, warnings) =
        super::flip::reported_warnings(&plan, &client, &CancellationToken::new()).await;

    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    assert_eq!(
        outcome.services(),
        [ServiceOutcome {
            service: ServiceName::parse("web").unwrap(),
            result: ServiceResult::New,
        }]
    );
    assert_eq!(
        warnings.iter().map(ToString::to_string).collect::<Vec<_>>(),
        [super::flip::left_running(
            &left,
            "machine-1",
            "Docker did not answer"
        )]
    );
    client.assert_done();
}

/// A new copy that failed its check and that its Machine wouldn't remove is named
/// in the result, not only in a log line.
#[tokio::test]
async fn a_new_copy_the_deploy_could_not_remove_is_named_in_its_result() {
    let machine = machine('1');
    let new = container('a');
    let plan = crate::deploy::DeployPlan::for_execution_test(
        vec![run(
            &machine,
            spec(Some(0), Some(healthcheck()), None),
            false,
        )],
        test_namespace(),
    )
    .with_machine_names(&[machine]);
    let client = Scripted::new(vec![
        unhealthy_run(machine, &new),
        failed(Call::Discard(machine, new), "Docker did not answer"),
    ]);

    let (outcome, warnings) =
        super::flip::reported_warnings(&plan, &client, &CancellationToken::new()).await;

    assert!(
        matches!(outcome, DeployOutcome::Failed { .. }),
        "{outcome:?}"
    );
    assert_eq!(
        warnings.iter().map(ToString::to_string).collect::<Vec<_>>(),
        [super::flip::left_running(
            &new,
            "machine-1",
            "Docker did not answer"
        )]
    );
    client.assert_done();
}

/// A failed start's discard keeps resending while its Machine is away for longer
/// than one RPC's deadline, up to the wait for a restart.
#[tokio::test(start_paused = true)]
async fn a_failed_start_keeps_removing_its_copy_until_the_restart_wait() {
    let machine = machine('1');
    let plan = vec![run(
        &machine,
        spec(Some(0), Some(healthcheck()), None),
        false,
    )];
    let away = TARGET_RPC_TIMEOUT * 2;
    let attempts = usize::try_from(away.as_millis() / RESTART_POLL.as_millis()).unwrap();
    let mut steps = vec![failed(
        Call::Run(machine, ContainerKind::ServiceContainer),
        "start failed",
    )];
    steps.extend(
        std::iter::repeat_with(|| {
            failed_unavailable(
                Call::DiscardSlot(machine, ContainerKind::ServiceContainer),
                "transport error",
            )
        })
        .take(attempts),
    );
    steps.push(ok(Call::DiscardSlot(
        machine,
        ContainerKind::ServiceContainer,
    )));
    let client = Scripted::new(steps);

    let outcome = execute_with(&plan, &client, &CancellationToken::new()).await;

    assert!(
        matches!(outcome, DeployOutcome::Failed { .. }),
        "{outcome:?}"
    );
    client.assert_done();
}
