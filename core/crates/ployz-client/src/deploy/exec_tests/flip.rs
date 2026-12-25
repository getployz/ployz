use super::*;

fn web_run(machine_id: &MachineId) -> DeployOperation {
    let mut web = spec(None, None, None);
    web.name = ServiceName::parse("web").unwrap();
    run(machine_id, web, true)
}

#[tokio::test]
async fn a_pull_failure_fails_the_deploy_with_nothing_touched() {
    let first = machine('1');
    let second = machine('2');
    let plan = vec![
        run(&first, spec(None, None, None), true),
        run(&second, spec(None, None, None), true),
    ];
    let client = Scripted {
        pull_error: Some(error("manifest unknown")),
        ..Scripted::new(Vec::new())
    };

    let outcome = execute_with(&plan, &client, &CancellationToken::new()).await;

    assert!(
        matches!(
            &outcome,
            DeployOutcome::Failed {
                completed,
                failed: FailedOperation::Operation {
                    error: ExecutionError::Machine {
                        action: MachineAction::PullImage,
                        error,
                    },
                    ..
                },
                unexecuted,
                ..
            } if completed.is_empty() && unexecuted.len() == 1 && error.message == "manifest unknown"
        ),
        "{outcome:?}"
    );
    assert_eq!(
        client
            .pulled
            .lock()
            .unwrap()
            .iter()
            .copied()
            .collect::<Vec<_>>(),
        vec![first, second]
    );
    assert!(client.brought_in().is_empty());
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn a_slow_pull_holds_up_only_the_services_that_run_its_image() {
    let slow = machine('1');
    let fast = machine('2');
    let mut big = spec(None, None, None);
    big.name = ServiceName::parse("big").unwrap();
    big.container.image = "registry.example/big:1".into();
    let mut web = spec(None, None, None);
    web.name = ServiceName::parse("web").unwrap();
    let plan = vec![run(&slow, big.clone(), true), run(&fast, web.clone(), true)];
    let groups = [big.name, web.name]
        .into_iter()
        .enumerate()
        .map(|(index, service)| crate::deploy::schedule::ServiceGroup {
            role: GroupRole::Service {
                service,
                dependencies: Vec::new(),
                drained: Vec::new(),
                publish: true,
            },
            steps: vec![Stage::Serial(index)],
        })
        .collect();
    let client = Scripted {
        pull_delays: BTreeMap::from([(
            slow,
            (|| tokio::time::sleep(Duration::from_secs(60 * 60))) as fn() -> tokio::time::Sleep,
        )]),
        ..Scripted::new(vec![
            created(
                Call::Run(fast, ContainerKind::ServiceContainer),
                &container('b'),
            ),
            created(
                Call::Run(slow, ContainerKind::ServiceContainer),
                &container('a'),
            ),
        ])
    };

    let outcome = execute_groups(&plan, groups, &client).await;

    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    client.assert_done();
}

#[tokio::test]
async fn a_failed_pull_stops_nothing_its_service_would_have_stopped() {
    let machine = machine('1');
    let old = container('a');
    let plan = vec![
        DeployOperation::StopContainer {
            machine_id: machine,
            container_id: old,
            purpose: ployz_core::StopContainerPurpose::FreeHostPorts,
        },
        replacement(&machine, &old, UpdateOrder::StartFirst),
    ];
    let groups = vec![crate::deploy::schedule::ServiceGroup {
        role: GroupRole::Service {
            service: ServiceName::parse("api").unwrap(),
            dependencies: Vec::new(),
            drained: Vec::new(),
            publish: true,
        },
        steps: vec![Stage::Serial(0), Stage::Serial(1)],
    }];
    let client = Scripted {
        pull_error: Some(error("manifest unknown")),
        ..Scripted::new(Vec::new())
    }
    .with_copy(&machine, &old, CopyRotation::In);

    let outcome = execute_groups(&plan, groups, &client).await;

    assert!(
        matches!(
            &outcome,
            DeployOutcome::Failed {
                completed,
                failed: FailedOperation::Operation {
                    error: ExecutionError::Machine {
                        action: MachineAction::PullImage,
                        ..
                    },
                    ..
                },
                ..
            } if completed.is_empty()
        ),
        "{outcome:?}"
    );
    assert_eq!(client.rotation(&old), Some(CopyRotation::In));
    client.assert_done();
}

#[tokio::test]
async fn a_failed_start_removes_every_new_container_of_its_service_and_brings_none_in() {
    let first = machine('1');
    let second = machine('2');
    let started = container('a');
    let plan = vec![
        run(&first, spec(None, None, None), true),
        run(&second, spec(None, None, None), true),
    ];
    let client = Scripted::new(vec![
        created(Call::Run(first, ContainerKind::ServiceContainer), &started),
        failed(
            Call::Run(second, ContainerKind::ServiceContainer),
            "start failed",
        ),
        ok(Call::DiscardSlot(second, ContainerKind::ServiceContainer)),
        ok(Call::Discard(first, started)),
    ]);

    let outcome = execute_with(&plan, &client, &CancellationToken::new()).await;

    assert!(
        matches!(
            &outcome,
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
        ),
        "{outcome:?}"
    );
    assert!(client.brought_in().is_empty());
    client.assert_done();
}

#[tokio::test]
async fn each_ready_start_waits_for_the_switch_before_it_completes() {
    let first = machine('1');
    let second = machine('2');
    let (one, two) = (container('a'), container('b'));
    let plan = vec![
        run(&first, spec(None, None, None), true),
        run(&second, spec(None, None, None), true),
    ];
    let client = Scripted::new(vec![
        created(Call::Run(first, ContainerKind::ServiceContainer), &one),
        created(Call::Run(second, ContainerKind::ServiceContainer), &two),
    ]);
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
    let mut frames = Vec::new();
    while let Ok(event) = rx.try_recv() {
        if let DeployEvent::Progress { rows, .. } = event {
            frames.push(
                rows.iter()
                    .map(|row| row.status.clone())
                    .collect::<Vec<_>>(),
            );
        }
    }
    let switch = frames
        .iter()
        .position(|statuses| statuses.contains(&ployz_core::OperationStatus::Completed))
        .unwrap();
    let waiting = |container_id| ployz_core::OperationStatus::Running {
        phase: ployz_core::OperationPhase::WaitingForSwitch { container_id },
        work: None,
    };
    assert_eq!(
        frames.get(switch - 1).map(Vec::as_slice),
        Some([waiting(one), waiting(two)].as_slice()),
        "{frames:?}"
    );
    assert_eq!(
        frames.last().unwrap(),
        &[
            ployz_core::OperationStatus::Completed,
            ployz_core::OperationStatus::Completed
        ]
    );
    client.assert_done();
}

#[tokio::test]
async fn a_newer_in_copy_fails_the_deploy_naming_its_service_and_removes_the_new_copies() {
    let machine = machine('1');
    let plan = vec![run(&machine, spec(None, None, None), true)];
    let (newer, new) = (container('a'), container('b'));
    let client = Scripted::new(vec![
        created(Call::Run(machine, ContainerKind::ServiceContainer), &new),
        ok(Call::Discard(machine, new)),
    ])
    .with_copy_at(&api(), &machine, &newer, CopyRotation::In, Gen::new(100));

    let outcome = execute_with(&plan, &client, &CancellationToken::new()).await;

    assert_eq!(
        outcome,
        DeployOutcome::Failed {
            completed: Vec::new(),
            failed: FailedOperation::Operation {
                operation: plan.first().cloned().unwrap(),
                error: ExecutionError::NewerServing { service: api() },
            },
            unexecuted: Vec::new(),
            services: ended(&[("api", ServiceResult::Newer)]),
        }
    );
    assert!(client.brought_in().is_empty());
    assert_eq!(client.rotation(&newer), Some(CopyRotation::In));
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn a_newer_in_copy_removes_the_stop_first_copy_it_keeps_from_coming_back() {
    let machine = machine('1');
    let (old, newer, new) = (container('a'), container('c'), container('d'));
    let plan = vec![global_replacement(&machine, &old, UpdateOrder::StopFirst)];
    let client = Scripted::new(vec![
        observed(Call::Inspect(machine, old), running()),
        ok(Call::Stop(machine, old)),
        created(Call::Run(machine, ContainerKind::ServiceContainer), &new),
        ok(Call::Discard(machine, new)),
        ok(Call::Remove(machine, old)),
    ])
    .with_copy(&machine, &old, CopyRotation::In)
    .with_copy_at(&api(), &machine, &newer, CopyRotation::In, Gen::new(100));

    let (outcome, warnings) =
        execute_reported(&plan, &[machine], &client, &CancellationToken::new()).await;

    assert!(
        matches!(
            &outcome,
            DeployOutcome::Failed {
                failed: FailedOperation::Operation {
                    error: ExecutionError::NewerServing { .. },
                    ..
                },
                ..
            }
        ),
        "{outcome:?}"
    );
    assert_eq!(outcome.services(), ended(&[("api", ServiceResult::Newer)]));
    for said in &warnings {
        assert!(!said.contains("start"), "{said}");
    }
    assert_eq!(
        client.rotation(&old),
        None,
        "the old copy can never serve again"
    );
    assert_eq!(client.rotation(&newer), Some(CopyRotation::In));
    client.assert_done();
}

/// The newer copy that keeps a stop-first copy from coming back may serve from another
/// Server, so nothing is known to take the old copy's slot, and its anonymous Volume stays.
#[tokio::test(start_paused = true)]
async fn a_stop_first_copy_a_newer_copy_elsewhere_retires_keeps_its_anonymous_volumes() {
    let (here, there) = (machine('1'), machine('2'));
    let (old, newer, new) = (container('a'), container('c'), container('d'));
    let plan = vec![global_replacement(&here, &old, UpdateOrder::StopFirst)];
    let client = Scripted::new(vec![
        observed(Call::Inspect(here, old), running()),
        ok(Call::Stop(here, old)),
        created(Call::Run(here, ContainerKind::ServiceContainer), &new),
        ok(Call::Discard(here, new)),
        ok(Call::Remove(here, old)),
    ])
    .with_copy(&here, &old, CopyRotation::In)
    .with_copy_at(&api(), &there, &newer, CopyRotation::In, Gen::new(100));

    let (outcome, _) = execute_reported(&plan, &[here], &client, &CancellationToken::new()).await;

    assert_eq!(outcome.services(), ended(&[("api", ServiceResult::Newer)]));
    assert_eq!(client.rotation(&old), None);
    assert_eq!(
        *client.deleted_volumes.lock().unwrap(),
        [(new, false), (old, false)],
        "neither removal names a copy that took its place"
    );
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn an_old_copy_a_newer_copy_refuses_that_will_not_go_is_left_saying_why() {
    let machine = machine('1');
    let (old, newer, new) = (container('a'), container('c'), container('d'));
    let plan = vec![global_replacement(&machine, &old, UpdateOrder::StopFirst)];
    let client = Scripted::new(vec![
        observed(Call::Inspect(machine, old), running()),
        ok(Call::Stop(machine, old)),
        created(Call::Run(machine, ContainerKind::ServiceContainer), &new),
        ok(Call::Discard(machine, new)),
        failed(Call::Remove(machine, old), "the disk is busy"),
    ])
    .with_copy(&machine, &old, CopyRotation::In)
    .with_copy_at(&api(), &machine, &newer, CopyRotation::In, Gen::new(100));

    let (_, warnings) =
        execute_reported(&plan, &[machine], &client, &CancellationToken::new()).await;

    assert_eq!(
        warnings,
        [left_running(
            &old,
            "machine-1",
            "a newer deploy is already serving app/api, and removing it failed: the disk is busy"
        )]
    );
    assert_eq!(client.rotation(&old), Some(CopyRotation::Out));
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn a_rolling_copy_a_newer_deploy_refuses_fails_its_own_step_and_the_next_never_runs() {
    let (first, second) = (machine('1'), machine('2'));
    let (old_first, old_second, newer, new) = (
        container('a'),
        container('b'),
        container('c'),
        container('d'),
    );
    let plan = vec![
        global_replacement(&first, &old_first, UpdateOrder::Rolling),
        global_replacement(&second, &old_second, UpdateOrder::Rolling),
    ];
    let client = Scripted::new(vec![
        observed(Call::Inspect(first, old_first), running()),
        ok(Call::Stop(first, old_first)),
        created(Call::Run(first, ContainerKind::ServiceContainer), &new),
        ok(Call::Discard(first, new)),
        ok(Call::Remove(first, old_first)),
    ])
    .with_copy(&first, &old_first, CopyRotation::In)
    .with_copy(&second, &old_second, CopyRotation::In)
    .with_copy_at(&api(), &first, &newer, CopyRotation::In, Gen::new(100));

    let outcome = execute_with(&plan, &client, &CancellationToken::new()).await;

    assert_eq!(
        outcome,
        DeployOutcome::Failed {
            completed: Vec::new(),
            failed: FailedOperation::Operation {
                operation: plan.first().cloned().unwrap(),
                error: ExecutionError::NewerServing { service: api() },
            },
            unexecuted: plan.get(1..).unwrap().to_vec(),
            services: ended(&[("api", ServiceResult::Newer)]),
        }
    );
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn a_rolling_copy_that_fails_health_fails_its_own_step_and_the_next_never_runs() {
    let (first, second) = (machine('1'), machine('2'));
    let (old_first, old_second, new) = (container('a'), container('b'), container('d'));
    let plan = vec![
        global_replacement(&first, &old_first, UpdateOrder::Rolling),
        global_replacement(&second, &old_second, UpdateOrder::Rolling),
    ];
    let client = Scripted {
        unhealthy_in: BTreeMap::from([(
            new,
            HealthVerdict::Failed {
                observation: unhealthy(),
                last_check: None,
                oom_killed: false,
                last_exit_code: None,
                departing: None,
            },
        )]),
        ..Scripted::new(vec![
            observed(Call::Inspect(first, old_first), running()),
            ok(Call::Stop(first, old_first)),
            created(Call::Run(first, ContainerKind::ServiceContainer), &new),
            ok(Call::Discard(first, new)),
            ok(Call::Restart(first, old_first)),
        ])
    }
    .with_copy(&first, &old_first, CopyRotation::In)
    .with_copy(&second, &old_second, CopyRotation::In);

    let outcome = execute_with(&plan, &client, &CancellationToken::new()).await;

    assert!(
        matches!(
            &outcome,
            DeployOutcome::Failed {
                failed: FailedOperation::Operation {
                    operation,
                    error: ExecutionError::Health { container_id, .. },
                },
                unexecuted,
                ..
            } if Some(operation) == plan.first()
                && *container_id == new
                && unexecuted.as_slice() == plan.get(1..).unwrap()
        ),
        "{outcome:?}"
    );
    client.assert_done();
}

#[tokio::test]
async fn a_flip_retires_the_replaced_copy_and_removes_a_draining_one_after_the_switch() {
    let machine = machine('1');
    let kept = container('a');
    let replaced = container('b');
    let draining = container('c');
    let new = container('d');
    let mut service = spec(None, None, None);
    service.mode = ployz_core::ServiceMode::Global;
    let plan = vec![
        DeployOperation::ReplaceContainer(ReplacementOperation {
            machine_id: machine,
            old_container_id: replaced,
            spec: service,
            skip_health_monitor: true,
            hand_over: None,
        }),
        DeployOperation::RemoveContainer {
            machine_id: machine,
            container_id: draining,
            purpose: ployz_core::RemoveContainerPurpose::Rollout,
            anonymous_volumes: ployz_core::AnonymousVolumes::keep(),
        },
    ];
    let client = Scripted::new(vec![
        created(Call::Run(machine, ContainerKind::ServiceContainer), &new),
        observed(Call::Inspect(machine, replaced), running()),
        observed(Call::Inspect(machine, draining), running()),
        ok(Call::Remove(machine, draining)),
        ok(Call::Remove(machine, replaced)),
    ])
    .with_copy(&machine, &kept, CopyRotation::In)
    .with_copy(&machine, &replaced, CopyRotation::In)
    .with_copy(&machine, &draining, CopyRotation::Out);
    let groups = crate::deploy::planning::test_groups(&plan);

    let outcome = super::super::execute_operation_sequence(
        &crate::deploy::DeployPlan::for_execution_test_with_groups(
            plan.clone(),
            test_namespace(),
            groups,
        ),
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
    assert_eq!(
        client.moves(),
        [
            Move::To(new, CopyRotation::In),
            Move::To(replaced, CopyRotation::Out),
            Move::Gone(draining),
            Move::Gone(replaced),
        ],
        "the draining copy is removed only after the new copy is In"
    );
    assert_eq!(client.rotation(&kept), Some(CopyRotation::In));
    client.assert_done();
}

#[tokio::test]
async fn a_flip_keeps_a_retiring_copy_its_plan_never_saw() {
    let machine = machine('1');
    let kept = container('a');
    let replaced = container('b');
    let pending = container('c');
    let new = container('d');
    let plan = vec![global_replacement(
        &machine,
        &replaced,
        UpdateOrder::StartFirst,
    )];
    let client = Scripted::new(vec![
        created(Call::Run(machine, ContainerKind::ServiceContainer), &new),
        observed(Call::Inspect(machine, replaced), running()),
        ok(Call::Remove(machine, replaced)),
    ])
    .with_copy(&machine, &kept, CopyRotation::In)
    .with_copy(&machine, &replaced, CopyRotation::In)
    .with_copy(&machine, &pending, CopyRotation::Out);
    let groups = crate::deploy::planning::test_groups(&plan);

    let outcome = execute_groups(&plan, groups, &client).await;

    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    assert_eq!(
        client.rotation(&pending),
        Some(CopyRotation::Out),
        "a copy the plan never names is left as it is"
    );
    assert_eq!(client.rotation(&kept), Some(CopyRotation::In));
    assert_eq!(client.rotation(&replaced), None);
    client.assert_done();
}

#[tokio::test]
async fn a_scale_down_retires_the_copy_it_removes_before_removing_it() {
    let machine = machine('1');
    let kept = container('a');
    let removed = container('b');
    let plan = vec![DeployOperation::RemoveContainer {
        machine_id: machine,
        container_id: removed,
        purpose: ployz_core::RemoveContainerPurpose::Rollout,
        anonymous_volumes: ployz_core::AnonymousVolumes::keep(),
    }];
    let client = Scripted::new(vec![
        observed(Call::Inspect(machine, removed), running()),
        ok(Call::Remove(machine, removed)),
    ])
    .with_copy(&machine, &kept, CopyRotation::In)
    .with_copy(&machine, &removed, CopyRotation::In);

    let plan = crate::deploy::DeployPlan::for_execution_test_with_groups(
        plan,
        test_namespace(),
        scale_down_groups(),
    );
    let (tx, mut events) = tokio::sync::mpsc::unbounded_channel();
    let outcome = super::super::execute_operation_sequence(
        &plan,
        &run_id(),
        &client,
        &CancellationToken::new(),
        Some(tx),
    )
    .await;
    let events: Vec<_> = std::iter::from_fn(|| events.try_recv().ok()).collect();
    let removal_finished = events.iter().position(|event| {
        matches!(
            event,
            DeployEvent::Progress {
                completed: 1,
                live_at: None,
                ..
            }
        )
    });
    let live = events.iter().position(|event| {
        matches!(
            event,
            DeployEvent::Progress {
                live_at: Some(_),
                ..
            }
        )
    });
    assert!(
        removal_finished
            .zip(live)
            .is_some_and(|(removed, live)| removed < live)
    );
    assert!(matches!(
        events.last(),
        Some(DeployEvent::Outcome {
            live_at: Some(_),
            ..
        })
    ));

    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    assert_eq!(
        client.moves(),
        [Move::To(removed, CopyRotation::Out), Move::Gone(removed)]
    );
    assert_eq!(client.rotation(&kept), Some(CopyRotation::In));
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn a_removal_whose_out_no_proxy_confirms_fails_the_deploy() {
    let machine = machine('1');
    let kept = container('a');
    let removed = container('b');
    let plan = vec![DeployOperation::RemoveContainer {
        machine_id: machine,
        container_id: removed,
        purpose: ployz_core::RemoveContainerPurpose::Rollout,
        anonymous_volumes: ployz_core::AnonymousVolumes::keep(),
    }];
    let client = Scripted {
        withheld: BTreeMap::from([(api(), usize::MAX)]),
        ..Scripted::new(vec![observed(Call::Inspect(machine, removed), running())])
    }
    .with_copy(&machine, &kept, CopyRotation::In)
    .with_copy(&machine, &removed, CopyRotation::In);

    let (outcome, warnings) =
        execute_groups_reported(&plan, scale_down_groups(), &[machine], &client).await;

    assert!(
        !matches!(outcome, DeployOutcome::Success { .. }),
        "the next rotation change waits on this Out: {outcome:?}"
    );
    assert_eq!(client.moves(), [Move::To(removed, CopyRotation::Out)]);
    assert_eq!(
        warnings,
        [left_running(
            &removed,
            "machine-1",
            "proxy on machine-1 did not confirm"
        )]
    );
    client.assert_done();
}

/// Every proxy routes both copies of a Service whose copies all exited. Each
/// Out waits on the route that a sibling still In keeps, so the removal sets
/// every copy Out before it waits on any.
#[tokio::test(start_paused = true)]
async fn removing_a_service_sets_every_copy_out_before_waiting_on_any() {
    let machine = machine('1');
    let first = container('a');
    let second = container('b');
    let client = Scripted::new(vec![
        observed(Call::Inspect(machine, first), exited(1)),
        observed(Call::Inspect(machine, second), exited(1)),
        ok(Call::Remove(machine, first)),
        ok(Call::Remove(machine, second)),
    ])
    .with_copy(&machine, &first, CopyRotation::In)
    .with_copy(&machine, &second, CopyRotation::In);
    client.routes(&api(), false);
    for id in [first, second] {
        client.record(id, |copy| copy.stopped = true);
    }

    let outcome = remove_everything(&client).await;

    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    let moves = client.moves();
    let last_out = moves
        .iter()
        .rposition(|applied| matches!(applied, Move::To(_, CopyRotation::Out)))
        .unwrap();
    let first_gone = moves
        .iter()
        .position(|applied| matches!(applied, Move::Gone(_)))
        .unwrap();
    assert!(last_out < first_gone, "{moves:?}");
    client.assert_done();
}

/// A Pending copy keeps every proxy on the last routed copy, so its removal
/// runs to the end before any sibling goes Out, however long it takes. No
/// sibling's wait runs out on its account.
#[tokio::test(start_paused = true)]
async fn a_slow_pending_removal_completes_before_any_sibling_goes_out() {
    let machine = machine('1');
    let pending = container('a');
    let routed = container('b');
    let client = Scripted::new(vec![
        observed(Call::Inspect(machine, pending), running()),
        Step(
            Call::Remove(machine, pending),
            Reply::OkAfter(|| tokio::time::sleep(2 * crate::deploy::cleanup::ACK_WAIT)),
        ),
        observed(Call::Inspect(machine, routed), running()),
        ok(Call::Remove(machine, routed)),
    ])
    .with_copy(&machine, &pending, CopyRotation::Pending)
    .with_copy(&machine, &routed, CopyRotation::In);
    client.routes(&api(), false);

    let outcome = remove_everything(&client).await;

    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    let moves = client.moves();
    assert_eq!(moves.first(), Some(&Move::Gone(pending)), "{moves:?}");
    client.assert_done();
}

#[tokio::test]
async fn a_removal_of_the_last_in_copy_is_refused() {
    let machine = machine('1');
    let kept = container('a');
    let removed = container('b');
    let plan = vec![DeployOperation::RemoveContainer {
        machine_id: machine,
        container_id: removed,
        purpose: ployz_core::RemoveContainerPurpose::Rollout,
        anonymous_volumes: ployz_core::AnonymousVolumes::keep(),
    }];
    let client = Scripted::new(vec![observed(Call::Inspect(machine, removed), running())])
        .with_copy(&machine, &kept, CopyRotation::Pending)
        .with_copy(&machine, &removed, CopyRotation::In);
    let mut groups = scale_down_groups();
    if let crate::deploy::GroupRole::Service { publish, .. } = &mut groups.first_mut().unwrap().role
    {
        *publish = false;
    }

    let outcome = execute_groups(&plan, groups, &client).await;

    assert!(
        matches!(
            &outcome,
            DeployOutcome::Failed {
                failed: FailedOperation::Operation {
                    error: ExecutionError::Machine {
                        action: MachineAction::RemoveContainer,
                        error,
                    },
                    ..
                },
                ..
            } if error.code == RpcErrorCode::Conflict
        ),
        "{outcome:?}"
    );
    assert_eq!(client.rotation(&removed), Some(CopyRotation::In));
    client.assert_done();
}

fn scale_down_groups() -> Vec<crate::deploy::schedule::ServiceGroup> {
    let service = ServiceName::parse("api").unwrap();
    vec![
        crate::deploy::schedule::ServiceGroup {
            role: crate::deploy::GroupRole::Service {
                service: service.clone(),
                dependencies: Vec::new(),
                drained: Vec::new(),
                publish: true,
            },
            steps: Vec::new(),
        },
        crate::deploy::schedule::ServiceGroup {
            role: crate::deploy::GroupRole::Removals(service),
            steps: vec![crate::deploy::schedule::Stage::Serial(0)],
        },
    ]
}

#[tokio::test(start_paused = true)]
async fn a_rollout_removal_waits_until_every_machine_lists_the_new_copy() {
    let lagging = machine('2');
    let machine = machine('1');
    let replaced = container('b');
    let draining = container('c');
    let new = container('d');
    let plan = vec![
        DeployOperation::ReplaceContainer(ReplacementOperation {
            machine_id: machine,
            old_container_id: replaced,
            spec: spec(None, None, None),
            skip_health_monitor: true,
            hand_over: None,
        }),
        DeployOperation::RemoveContainer {
            machine_id: machine,
            container_id: draining,
            purpose: ployz_core::RemoveContainerPurpose::Rollout,
            anonymous_volumes: ployz_core::AnonymousVolumes::keep(),
        },
    ];
    let client = Scripted {
        acks: BTreeMap::from([(machine, Ack::Never), (lagging, Ack::Never)]),
        ..Scripted::new(vec![created(
            Call::Run(machine, ContainerKind::ServiceContainer),
            &new,
        )])
    }
    .with_copy(&machine, &replaced, CopyRotation::In)
    .with_copy(&machine, &draining, CopyRotation::Out);

    let outcome = execute_groups(&plan, crate::deploy::planning::test_groups(&plan), &client).await;

    assert!(
        matches!(
            &outcome,
            DeployOutcome::Failed {
                failed: FailedOperation::Operation {
                    error: ExecutionError::Machine {
                        action: MachineAction::ReadRoutes,
                        error,
                    },
                    ..
                },
                ..
            } if error.code == RpcErrorCode::Unavailable
        ),
        "{outcome:?}"
    );
    assert_eq!(
        serde_json::to_value(outcome.services()).unwrap(),
        serde_json::json!([{"service": "api", "result": "unconfirmed"}])
    );
    assert_eq!(client.brought_in(), [new]);
    assert_eq!(client.rotation(&replaced), Some(CopyRotation::In));
    assert_eq!(client.rotation(&draining), Some(CopyRotation::Out));
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn a_dependent_starts_once_its_machine_acks_the_dependency() {
    let machine = machine('1');
    let plan = vec![
        run(&machine, spec(None, None, None), true),
        web_run(&machine),
    ];
    let (first, second) = (container('a'), container('b'));
    let client = Scripted {
        acks: BTreeMap::from([(machine, Ack::After(3))]),
        ..Scripted::new(vec![
            created(Call::Run(machine, ContainerKind::ServiceContainer), &first),
            created(Call::Run(machine, ContainerKind::ServiceContainer), &second),
        ])
    };

    let outcome = execute_with(&plan, &client, &CancellationToken::new()).await;

    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    assert_eq!(client.brought_in(), [first, second]);
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn a_dependent_never_starts_when_its_machine_never_lists_the_dependency() {
    let machine = machine('1');
    let plan = vec![
        run(&machine, spec(None, None, None), true),
        web_run(&machine),
    ];
    let client = Scripted {
        acks: BTreeMap::from([(machine, Ack::Never)]),
        ..Scripted::new(vec![created(
            Call::Run(machine, ContainerKind::ServiceContainer),
            &container('a'),
        )])
    };

    let outcome = execute_with(&plan, &client, &CancellationToken::new()).await;

    assert!(
        matches!(
            &outcome,
            DeployOutcome::Failed {
                failed: FailedOperation::Operation {
                    error: ExecutionError::Machine {
                        action: MachineAction::ReadRoutes,
                        error,
                    },
                    ..
                },
                ..
            } if error.code == RpcErrorCode::Unavailable
        ),
        "{outcome:?}"
    );
    assert_eq!(
        serde_json::to_value(outcome.services()).unwrap(),
        serde_json::json!([{"service": "api", "result": "unconfirmed"}, {"service": "web", "result": "not_started"}])
    );
    assert_eq!(client.brought_in(), [container('a')]);
    client.assert_done();
}

#[tokio::test]
async fn a_failed_chain_reports_each_service_as_new_old_or_not_started() {
    let machine = machine('1');
    let mut db = spec(None, None, None);
    db.name = ServiceName::parse("db").unwrap();
    let plan = vec![
        run(&machine, spec(None, None, None), true),
        web_run(&machine),
        run(&machine, db, true),
    ];
    let client = Scripted::new(vec![
        created(
            Call::Run(machine, ContainerKind::ServiceContainer),
            &container('a'),
        ),
        failed(
            Call::Run(machine, ContainerKind::ServiceContainer),
            "start failed",
        ),
        ok(Call::DiscardSlot(machine, ContainerKind::ServiceContainer)),
    ]);

    let outcome = execute_with(&plan, &client, &CancellationToken::new()).await;

    assert_eq!(
        outcome.services(),
        ended(&[
            ("api", ServiceResult::New),
            ("web", ServiceResult::Old),
            ("db", ServiceResult::NotStarted),
        ])
    );
    client.assert_done();
}

#[tokio::test]
async fn a_failed_deploy_keeps_the_services_it_removes() {
    use crate::deploy::{GroupRole, ServiceGroup, Stage};

    let machine = machine('1');
    let removed = container('a');
    let volume = DockerVolumeId {
        machine_id: machine,
        name: DockerVolumeName::parse("data").unwrap(),
    };
    let operations = vec![
        run(&machine, spec(None, None, None), true),
        DeployOperation::RemoveContainer {
            machine_id: machine,
            container_id: removed,
            purpose: ployz_core::RemoveContainerPurpose::Retire,
            anonymous_volumes: ployz_core::AnonymousVolumes::keep(),
        },
        DeployOperation::RemoveVolume { id: volume.into() },
    ];
    let api = ServiceName::parse("api").unwrap();
    let groups = vec![
        ServiceGroup {
            role: GroupRole::Service {
                service: api.clone(),
                dependencies: Vec::new(),
                drained: Vec::new(),
                publish: true,
            },
            steps: vec![Stage::Parallel(vec![0])],
        },
        ServiceGroup {
            role: GroupRole::Removals(api),
            steps: vec![Stage::Serial(1), Stage::Serial(2)],
        },
    ];
    let plan = crate::deploy::DeployPlan::for_execution_test_with_groups(
        operations,
        test_namespace(),
        groups,
    );
    let client = Scripted::new(vec![
        failed(
            Call::Run(machine, ContainerKind::ServiceContainer),
            "start failed",
        ),
        ok(Call::DiscardSlot(machine, ContainerKind::ServiceContainer)),
    ]);

    let outcome = super::super::execute_operation_sequence(
        &plan,
        &run_id(),
        &client,
        &CancellationToken::new(),
        None,
    )
    .await;

    assert!(
        matches!(&outcome, DeployOutcome::Failed { unexecuted, .. } if unexecuted.len() == 2),
        "{outcome:?}"
    );
    assert_eq!(outcome.services(), ended(&[("api", ServiceResult::Old)]));
    client.assert_done();
}

/// Runs the Deploy that removes every Service `client` holds copies of, with
/// the steps the planner gives it.
async fn remove_everything(client: &Scripted) -> DeployOutcome<ExecutionError> {
    let intent = crate::deploy::DeployIntent::apply_all(
        test_namespace(),
        [],
        crate::deploy::PlanOptions::default(),
    );
    let plan = crate::deploy::plan_deploy(&intent, &client.snapshot()).unwrap();
    super::super::execute_operation_sequence(
        &plan,
        &run_id(),
        client,
        &CancellationToken::new(),
        None,
    )
    .await
}

/// Runs the Deploy of `requested` the planner makes from what `client` holds, whose
/// copies were started for two replicas.
async fn deploy_planned(
    client: &Scripted,
    requested: ployz_core::RequestedServiceSpec,
) -> DeployOutcome<ExecutionError> {
    let mut snapshot = client.snapshot();
    for copy in &mut snapshot.containers {
        copy.try_update(|parts| {
            parts.resolved_spec.mode = ployz_core::ServiceMode::Replicated {
                replicas: std::num::NonZeroU32::new(2).unwrap(),
            };
        })
        .unwrap();
    }
    let intent = crate::deploy::DeployIntent::apply_one(
        test_namespace(),
        requested,
        crate::deploy::PlanOptions::default(),
    );
    let plan = crate::deploy::plan_deploy(&intent, &snapshot).unwrap();
    super::super::execute_operation_sequence(
        &plan,
        &run_id(),
        client,
        &CancellationToken::new(),
        None,
    )
    .await
}

fn unchanged_api() -> ployz_core::RequestedServiceSpec {
    serde_json::from_value(serde_json::to_value(spec(None, None, None)).unwrap()).unwrap()
}

/// Scaling `api` from two copies to one takes a copy off its Server with nothing in
/// its slot after it. A Service run without a Volume, such as postgres, keeps its data
/// in the anonymous Volume its image declares, so that Volume stays.
#[tokio::test(start_paused = true)]
async fn a_scale_down_keeps_the_removed_copys_anonymous_volumes() {
    let (first, second) = (machine('1'), machine('2'));
    let (kept, removed) = (container('a'), container('b'));
    let client = Scripted::new(vec![
        observed(Call::Inspect(first, removed), running()),
        ok(Call::RemoveFenced(first, removed)),
    ])
    .with_copy(&first, &removed, CopyRotation::In)
    .with_copy(&second, &kept, CopyRotation::In);

    let outcome = deploy_planned(&client, unchanged_api()).await;

    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    assert_eq!(client.rotation(&kept), Some(CopyRotation::In));
    assert_eq!(*client.deleted_volumes.lock().unwrap(), [(removed, false)]);
    client.assert_done();
}

/// A Deploy whose placement no longer allows a copy's Server starts a copy elsewhere
/// and removes the old one. Nothing takes the old copy's slot on its Server, so its
/// anonymous Volume stays.
#[tokio::test(start_paused = true)]
async fn a_deploy_that_excludes_a_server_keeps_its_copys_anonymous_volumes() {
    let (first, second) = (machine('1'), machine('2'));
    let (replaced, removed, new) = (container('a'), container('b'), container('c'));
    let client = Scripted::new(vec![
        created(Call::Run(first, ContainerKind::ServiceContainer), &new),
        observed(Call::Inspect(first, replaced), running()),
        observed(Call::Inspect(second, removed), running()),
        ok(Call::RemoveFenced(second, removed)),
        ok(Call::RemoveFenced(first, replaced)),
    ])
    .with_copy(&first, &replaced, CopyRotation::In)
    .with_copy(&second, &removed, CopyRotation::In);
    let mut requested = unchanged_api();
    requested.placement.constraints =
        [ployz_core::PlacementConstraint::parse(format!("node.id != {second}")).unwrap()].into();

    let outcome = deploy_planned(&client, requested).await;

    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    assert_eq!(
        *client.deleted_volumes.lock().unwrap(),
        [(removed, false), (replaced, true)]
    );
    client.assert_done();
}

fn execute_groups<C: MachineOperations>(
    plan: &[DeployOperation],
    groups: Vec<crate::deploy::schedule::ServiceGroup>,
    client: &C,
) -> impl std::future::Future<Output = DeployOutcome<ExecutionError>> {
    let plan = crate::deploy::DeployPlan::for_execution_test_with_groups(
        plan.to_vec(),
        test_namespace(),
        groups,
    );
    async move {
        super::super::execute_operation_sequence(
            &plan,
            &run_id(),
            client,
            &CancellationToken::new(),
            None,
        )
        .await
    }
}

fn global_replacement(
    machine_id: &MachineId,
    old: &ContainerId,
    order: UpdateOrder,
) -> DeployOperation {
    let mut service = spec(None, None, None);
    service.mode = ployz_core::ServiceMode::Global;
    service.update.order = order;
    DeployOperation::ReplaceContainer(ReplacementOperation {
        machine_id: *machine_id,
        old_container_id: *old,
        spec: service,
        skip_health_monitor: true,
        hand_over: None,
    })
}

#[tokio::test]
async fn an_unanswered_in_ask_that_landed_brings_the_copy_in() {
    let machine = machine('1');
    let new = container('a');
    let plan = vec![run(&machine, spec(None, None, None), true)];
    let client = Scripted {
        unanswered_in: BTreeSet::from([new]),
        ..Scripted::new(vec![created(
            Call::Run(machine, ContainerKind::ServiceContainer),
            &new,
        )])
    };

    let outcome = execute_with(&plan, &client, &CancellationToken::new()).await;

    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    assert_eq!(client.rotation(&new), Some(CopyRotation::In));
    assert_eq!(
        client.brought_in(),
        [new],
        "the retried ask finds the copy In"
    );
    client.assert_done();
}

#[tokio::test]
async fn a_cancel_before_the_stop_ends_the_service_old() {
    let machine = machine('1');
    let old = container('a');
    let plan = vec![stop(&machine, &old)];
    let cancellation = CancellationToken::new();
    let client = Scripted {
        acks: BTreeMap::from([(machine, Ack::Never)]),
        cancel_on_move: Some((
            Move::To(old, CopyRotation::Held(run_id())),
            cancellation.clone(),
        )),
        ..Scripted::new(vec![observed(Call::Inspect(machine, old), running())])
    }
    .with_copy(&machine, &old, CopyRotation::In);
    let mut groups = scale_down_groups();
    groups.truncate(1);
    groups.first_mut().unwrap().steps = vec![crate::deploy::schedule::Stage::Serial(0)];
    let plan =
        crate::deploy::DeployPlan::for_execution_test_with_groups(plan, test_namespace(), groups);

    let outcome =
        super::super::execute_operation_sequence(&plan, &run_id(), &client, &cancellation, None)
            .await;

    assert!(
        matches!(outcome, DeployOutcome::Failed { .. }),
        "{outcome:?}"
    );
    assert_eq!(
        serde_json::to_value(outcome.services()).unwrap(),
        serde_json::json!([{"service": "api", "result": "old"}])
    );
    assert_eq!(
        client.rotation(&old),
        Some(CopyRotation::In),
        "the copy this run held serves again"
    );
    client.assert_done();
}

#[tokio::test]
async fn a_first_flip_keeps_the_replicas_the_plan_left_running() {
    let machine = machine('1');
    let kept = container('a');
    let new = container('b');
    let plan = vec![run(&machine, spec(None, None, None), true)];
    let client = Scripted {
        observations: Some(vec![serving(&machine, &kept, None)]),
        ..Scripted::new(vec![created(
            Call::Run(machine, ContainerKind::ServiceContainer),
            &new,
        )])
    }
    .with_copy(&machine, &kept, CopyRotation::In);
    let groups = crate::deploy::planning::test_groups(&plan);

    let outcome = execute_groups(&plan, groups, &client).await;

    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    assert_eq!(client.brought_in(), [new]);
    assert_eq!(client.rotation(&kept), Some(CopyRotation::In));
    client.assert_done();
}

#[tokio::test]
async fn a_stop_first_replacement_publishes_its_new_container() {
    let machine = machine('1');
    let old = container('a');
    let new = container('b');
    let plan = vec![global_replacement(&machine, &old, UpdateOrder::StopFirst)];
    let client = Scripted::new(vec![
        observed(Call::Inspect(machine, old), running()),
        ok(Call::Stop(machine, old)),
        created(Call::Run(machine, ContainerKind::ServiceContainer), &new),
        observed(Call::Inspect(machine, old), running()),
        ok(Call::Remove(machine, old)),
    ])
    .with_copy(&machine, &old, CopyRotation::In);

    let outcome = execute_with(&plan, &client, &CancellationToken::new()).await;

    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    assert_eq!(client.brought_in(), [new]);
    assert_eq!(client.rotation(&old), None);
    client.assert_done();
}

#[tokio::test]
async fn an_acknowledged_stop_first_switch_wins_over_ready_cancellation() {
    stop_first_switch_and_cancel(false).await;
}

#[tokio::test]
async fn a_refused_stop_first_switch_rolls_back() {
    stop_first_switch_and_cancel(true).await;
}

async fn stop_first_switch_and_cancel(cancel_first: bool) {
    use crate::deploy::SwitchDecision;

    let machine = machine('1');
    let (old, new) = (container('a'), container('b'));
    let plan = crate::deploy::DeployPlan::for_execution_test(
        vec![global_replacement(&machine, &old, UpdateOrder::StopFirst)],
        test_namespace(),
    );
    let mut calls = vec![
        observed(Call::Inspect(machine, old), running()),
        ok(Call::Stop(machine, old)),
        created(Call::Run(machine, ContainerKind::ServiceContainer), &new),
    ];
    if cancel_first {
        calls.extend([
            ok(Call::Stop(machine, new)),
            ok(Call::Restart(machine, old)),
            ok(Call::Remove(machine, new)),
        ]);
    } else {
        calls.push(observed(Call::Inspect(machine, old), exited(0)));
    }
    let client = Scripted::new(calls).with_copy(&machine, &old, CopyRotation::In);
    let cancel = CancellationToken::new();
    let (events, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let (ack, commit) = tokio::sync::oneshot::channel();
    let run = run_id();
    let execute = super::super::execute_with_switch_commit(
        &plan,
        &run,
        &client,
        &cancel,
        Some(events),
        Some(commit),
        crate::deploy::pipeline::CensusTail::default(),
        super::super::test_start(),
    );
    let decide = async {
        while let Some(event) = rx.recv().await {
            if let DeployEvent::Progress {
                live_at: Some(_), ..
            } = event
            {
                let decision = match cancel_first {
                    true => SwitchDecision::Refused,
                    false => SwitchDecision::Committed,
                };
                cancel.cancel();
                ack.send(decision)
                    .expect("the executor waits for the switch decision");
                return;
            }
        }
        panic!("the executor never requested the traffic switch");
    };
    let (outcome, ()) = tokio::join!(execute, decide);
    if cancel_first {
        assert_eq!(client.rotation(&new), None);
        assert_eq!(client.rotation(&old), Some(CopyRotation::In));
        assert_eq!(outcome.services(), ended(&[("api", ServiceResult::Old)]));
    } else {
        assert_eq!(client.rotation(&new), Some(CopyRotation::In));
        assert_ne!(client.rotation(&old), Some(CopyRotation::In));
        assert_eq!(outcome.services(), ended(&[("api", ServiceResult::New)]));
    }
    client.assert_done();
}

fn withdrawn_by_restore() -> HealthVerdict {
    HealthVerdict::Failed {
        observation: ContainerRuntimeObservation::Running {
            health: HealthObservation::Stopping,
        },
        last_check: Some(LastHealthCheck::exited(1, "")),
        oom_killed: false,
        last_exit_code: None,
        departing: None,
    }
}

#[tokio::test]
async fn a_deploy_whose_old_version_was_brought_back_while_it_ran_says_so() {
    let machine = machine('1');
    let (old, new) = (container('a'), container('b'));
    let client = Scripted::new(vec![
        observed(Call::Inspect(machine, old), running()),
        ok(Call::Stop(machine, old)),
        Step(
            Call::Run(machine, ContainerKind::ServiceContainer),
            Reply::Settled(new, withdrawn_by_restore()),
        ),
        ok(Call::Discard(machine, new)),
        Step(
            Call::Restart(machine, old),
            Reply::Refused(ContainerRefusalReason::RunRestored, None),
        ),
    ])
    .with_copy(&machine, &old, CopyRotation::In);

    let outcome = execute_with(
        &[replacement(&machine, &old, UpdateOrder::StopFirst)],
        &client,
        &CancellationToken::new(),
    )
    .await;

    assert_taken_back(&outcome, "Stopped the new Container.");
    client.assert_done();
}

#[tokio::test]
async fn a_rollback_that_finds_its_old_copy_already_back_says_the_old_version_came_back() {
    let machine = machine('1');
    let (old, new) = (container('a'), container('b'));
    let client = Scripted {
        restored_after_create: Some(LateRestore {
            old,
            new_removed: false,
        }),
        ..Scripted::new(vec![
            observed(Call::Inspect(machine, old), running()),
            ok(Call::Stop(machine, old)),
            Step(
                Call::Run(machine, ContainerKind::ServiceContainer),
                Reply::Settled(new, withdrawn_by_restore()),
            ),
            ok(Call::Discard(machine, new)),
        ])
    }
    .with_copy(&machine, &old, CopyRotation::In);

    let outcome = execute_with(
        &[replacement(&machine, &old, UpdateOrder::StopFirst)],
        &client,
        &CancellationToken::new(),
    )
    .await;

    assert_taken_back(&outcome, "Stopped the new Container.");
    assert_eq!(client.rotation(&old), Some(CopyRotation::In));
    client.assert_done();
}

fn assert_taken_back(outcome: &DeployOutcome<ExecutionError>, cleanup: &str) -> ExecutionError {
    let DeployOutcome::Failed {
        failed:
            FailedOperation::Replacement {
                error,
                compensation,
                ..
            },
        ..
    } = outcome
    else {
        panic!("{outcome:?}");
    };
    let ExecutionError::TakenBack { cause, .. } = error else {
        panic!("{error:?}");
    };
    assert_eq!(
        error.to_string(),
        "`ployz service start` took api back while this deploy ran. This deploy stopped."
    );
    assert_eq!(
        compensation.lines(),
        [cleanup, "Left the old Container to `ployz service start`."]
    );
    (**cause).clone()
}

#[tokio::test]
async fn a_taken_back_deploy_keeps_its_own_failure_and_a_failed_cleanup() {
    let machine = machine('1');
    let (old, new) = (container('a'), container('b'));
    let killed = HealthVerdict::Failed {
        observation: unhealthy(),
        last_check: None,
        oom_killed: true,
        last_exit_code: None,
        departing: None,
    };
    let client = Scripted::new(vec![
        observed(Call::Inspect(machine, old), running()),
        ok(Call::Stop(machine, old)),
        Step(
            Call::Run(machine, ContainerKind::ServiceContainer),
            Reply::Settled(new, killed),
        ),
        failed(Call::Discard(machine, new), "Docker could not remove it"),
        Step(
            Call::Restart(machine, old),
            Reply::Refused(ContainerRefusalReason::RunRestored, None),
        ),
    ])
    .with_copy(&machine, &old, CopyRotation::In);

    let outcome = execute_with(
        &[replacement(&machine, &old, UpdateOrder::StopFirst)],
        &client,
        &CancellationToken::new(),
    )
    .await;

    let cause = assert_taken_back(&outcome, "Could not stop the new Container.");
    assert!(
        matches!(
            cause,
            ExecutionError::Health {
                out_of_memory: Some(_),
                ..
            }
        ),
        "{cause:?}"
    );
    client.assert_done();
}

#[tokio::test]
async fn a_publish_whose_new_copy_a_restore_removed_says_the_run_was_taken_back() {
    let machine = machine('1');
    let (old, new) = (container('a'), container('b'));
    let client = Scripted {
        restored_after_create: Some(LateRestore {
            old,
            new_removed: true,
        }),
        ..Scripted::new(vec![
            observed(Call::Inspect(machine, old), running()),
            ok(Call::Stop(machine, old)),
            created(Call::Run(machine, ContainerKind::ServiceContainer), &new),
        ])
    }
    .with_copy(&machine, &old, CopyRotation::In);

    let outcome = execute_with(
        &[replacement(&machine, &old, UpdateOrder::StopFirst)],
        &client,
        &CancellationToken::new(),
    )
    .await;

    let DeployOutcome::Failed {
        failed:
            FailedOperation::Operation {
                error: ExecutionError::TakenBack { cause, .. },
                ..
            },
        ..
    } = &outcome
    else {
        panic!("{outcome:?}");
    };
    assert!(
        matches!(**cause, ExecutionError::Machine { .. }),
        "{cause:?}"
    );
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn a_restore_that_takes_one_server_back_leaves_the_others_new_copy_to_come_back() {
    let (first, second) = (machine('1'), machine('2'));
    let (one, two) = (container('a'), container('b'));
    let (new_one, new_two) = (container('c'), container('d'));
    let plan = vec![
        global_replacement(&first, &one, UpdateOrder::StopFirst),
        global_replacement(&second, &two, UpdateOrder::StopFirst),
    ];
    let cancellation = CancellationToken::new();
    let client = Scripted {
        cancel_on_move: Some((Move::To(new_two, CopyRotation::In), cancellation.clone())),
        ..Scripted::new(vec![
            observed(Call::Inspect(first, one), running()),
            observed(Call::Inspect(second, two), running()),
            ok(Call::Stop(first, one)),
            created(Call::Run(first, ContainerKind::ServiceContainer), &new_one),
            ok(Call::Stop(second, two)),
            created(Call::Run(second, ContainerKind::ServiceContainer), &new_two),
            ok(Call::Stop(first, new_one)),
            ok(Call::Stop(second, new_two)),
            Step(
                Call::Restart(first, one),
                Reply::Refused(ContainerRefusalReason::RunRestored, None),
            ),
            Step(
                Call::Restart(second, two),
                Reply::Refused(ContainerRefusalReason::RotationMismatch, None),
            ),
            ok(Call::Restart(second, new_two)),
        ])
    }
    .with_copy(&first, &one, CopyRotation::In)
    .with_copy(&second, &two, CopyRotation::In);

    let (outcome, _) = execute_reported(&plan, &[first, second], &client, &cancellation).await;

    assert_eq!(
        client.rotation(&new_two),
        Some(CopyRotation::In),
        "{outcome:?}"
    );
    assert_eq!(
        client.rotation(&new_one),
        Some(CopyRotation::Held(run_id()))
    );
    client.assert_done();
}

#[tokio::test]
async fn a_stop_first_replacement_that_cannot_inspect_its_old_copy_leaves_it_in() {
    let machine = machine('1');
    let old = container('a');
    let plan = vec![global_replacement(&machine, &old, UpdateOrder::StopFirst)];
    let client = Scripted::new(vec![failed(
        Call::Inspect(machine, old),
        "the machine is away",
    )])
    .with_copy(&machine, &old, CopyRotation::In);

    let outcome = execute_with(&plan, &client, &CancellationToken::new()).await;

    assert!(
        matches!(
            &outcome,
            DeployOutcome::Failed {
                failed: FailedOperation::Operation {
                    error: ExecutionError::Machine {
                        action: MachineAction::InspectContainer,
                        error,
                    },
                    ..
                },
                ..
            } if error.message == "the machine is away"
        ),
        "{outcome:?}"
    );
    assert!(
        client.moves().is_empty(),
        "the old copy is not held before the stop can run"
    );
    assert_eq!(client.rotation(&old), Some(CopyRotation::In));
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn a_stop_first_replacement_waits_for_its_dependency_like_any_start() {
    let machine = machine('1');
    let old = container('a');
    let mut plan = vec![run(&machine, spec(None, None, None), true)];
    let DeployOperation::ReplaceContainer(mut web) =
        global_replacement(&machine, &old, UpdateOrder::StopFirst)
    else {
        unreachable!()
    };
    web.spec.name = ServiceName::parse("web").unwrap();
    plan.push(DeployOperation::ReplaceContainer(web));
    let client = Scripted {
        acks: BTreeMap::from([(machine, Ack::Never)]),
        ..Scripted::new(vec![created(
            Call::Run(machine, ContainerKind::ServiceContainer),
            &container('b'),
        )])
    }
    .with_copy_at(
        &QualifiedService::new(test_namespace(), ServiceName::parse("web").unwrap()),
        &machine,
        &old,
        CopyRotation::In,
        Gen::FIRST,
    );

    let outcome = execute_with(&plan, &client, &CancellationToken::new()).await;

    assert!(
        matches!(
            &outcome,
            DeployOutcome::Failed {
                failed: FailedOperation::Operation {
                    error: ExecutionError::Machine {
                        action: MachineAction::ReadRoutes,
                        error,
                    },
                    ..
                },
                ..
            } if error.code == RpcErrorCode::Unavailable
        ),
        "{outcome:?}"
    );
    assert_eq!(
        serde_json::to_value(outcome.services()).unwrap(),
        serde_json::json!([{"service": "api", "result": "unconfirmed"}, {"service": "web", "result": "not_started"}])
    );
    assert_eq!(
        client.rotation(&old),
        Some(CopyRotation::In),
        "web's old copy is untouched"
    );
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn a_hook_does_not_run_until_its_changed_dependency_is_routed() {
    let machine = machine('1');
    let mut migration = spec(None, None, Some(5_000));
    migration.name = ServiceName::parse("web").unwrap();
    let plan = vec![
        run(&machine, spec(None, None, None), true),
        hook(&machine, migration),
        web_run(&machine),
    ];
    let client = Scripted {
        acks: BTreeMap::from([(machine, Ack::Never)]),
        ..Scripted::new(vec![created(
            Call::Run(machine, ContainerKind::ServiceContainer),
            &container('a'),
        )])
    };

    let outcome = execute_with(&plan, &client, &CancellationToken::new()).await;

    assert!(
        matches!(
            &outcome,
            DeployOutcome::Failed {
                failed: FailedOperation::Operation {
                    error: ExecutionError::Machine {
                        action: MachineAction::ReadRoutes,
                        error,
                    },
                    ..
                },
                ..
            } if error.code == RpcErrorCode::Unavailable
        ),
        "{outcome:?}"
    );
    assert_eq!(
        serde_json::to_value(outcome.services()).unwrap(),
        serde_json::json!([{"service": "api", "result": "unconfirmed"}, {"service": "web", "result": "not_started"}])
    );
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn a_dependency_one_machine_never_lists_starts_none_of_its_dependents() {
    let first = machine('1');
    let second = machine('2');
    let plan = vec![
        run(&first, spec(None, None, None), true),
        web_run(&first),
        web_run(&second),
    ];
    let client = Scripted {
        acks: BTreeMap::from([(first, Ack::Missing), (second, Ack::Missing)]),
        ..Scripted::new(vec![created(
            Call::Run(first, ContainerKind::ServiceContainer),
            &container('a'),
        )])
    };

    let outcome = execute_with(&plan, &client, &CancellationToken::new()).await;

    assert!(
        matches!(
            &outcome,
            DeployOutcome::Failed {
                failed: FailedOperation::Operation {
                    error: ExecutionError::Machine {
                        action: MachineAction::ReadRoutes,
                        error,
                    },
                    ..
                },
                ..
            } if error.code == RpcErrorCode::Unavailable
        ),
        "{outcome:?}"
    );
    assert_eq!(
        serde_json::to_value(outcome.services()).unwrap(),
        serde_json::json!([{"service": "api", "result": "unconfirmed"}, {"service": "web", "result": "not_started"}])
    );
    assert_eq!(client.brought_in(), [container('a')]);
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn a_service_flips_as_soon_as_its_own_replicas_are_up() {
    let machine = machine('1');
    let plan = vec![
        run(&machine, spec(None, None, None), true),
        web_run(&machine),
    ];
    let client = Scripted::new(vec![
        Step(
            Call::Run(machine, ContainerKind::ServiceContainer),
            Reply::CreatedAfter(container('a'), || {
                tokio::time::sleep(std::time::Duration::from_secs(30))
            }),
        ),
        created(
            Call::Run(machine, ContainerKind::ServiceContainer),
            &container('b'),
        ),
    ]);
    let mut groups = crate::deploy::planning::test_groups(&plan);
    if let crate::deploy::GroupRole::Service { dependencies, .. } =
        &mut groups.get_mut(1).unwrap().role
    {
        dependencies.clear();
    }

    let outcome = execute_groups(&plan, groups, &client).await;

    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    assert_eq!(
        client.brought_in(),
        [container('b'), container('a')],
        "web does not wait for api's slow start"
    );
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn a_failed_group_removes_a_container_a_sibling_starts_afterwards() {
    let machine = machine('1');
    let stopped = container('0');
    let late = container('b');
    let plan = vec![
        stop(&machine, &stopped),
        run(&machine, spec(None, None, None), true),
    ];
    let client = Scripted::new(vec![
        observed(Call::Inspect(machine, stopped), running()),
        failed(Call::Stop(machine, stopped), "stop failed"),
        Step(
            Call::Run(machine, ContainerKind::ServiceContainer),
            Reply::CreatedAfter(late, || {
                tokio::time::sleep(std::time::Duration::from_millis(5))
            }),
        ),
        ok(Call::Discard(machine, late)),
    ]);
    let groups = vec![crate::deploy::schedule::ServiceGroup {
        role: crate::deploy::GroupRole::Service {
            service: ServiceName::parse("api").unwrap(),
            dependencies: Vec::new(),
            drained: Vec::new(),
            publish: true,
        },
        steps: vec![crate::deploy::schedule::Stage::Parallel(vec![0, 1])],
    }];

    let outcome = execute_groups(&plan, groups, &client).await;

    assert!(
        matches!(outcome, DeployOutcome::Failed { .. }),
        "{outcome:?}"
    );
    assert!(client.brought_in().is_empty());
    client.assert_done();
}

#[tokio::test]
async fn a_hook_that_ran_stays_completed_when_its_service_fails_to_flip() {
    let machine = machine('1');
    let ran = container('f');
    let migration = hook(&machine, spec(None, None, Some(5_000)));
    let plan = vec![
        migration.clone(),
        run(&machine, spec(None, None, None), true),
    ];
    let client = Scripted::new(vec![
        created(Call::Run(machine, ContainerKind::PreDeployHook), &ran),
        observed(Call::Inspect(machine, ran), exited(0)),
        failed(
            Call::Run(machine, ContainerKind::ServiceContainer),
            "run failed",
        ),
        ok(Call::DiscardSlot(machine, ContainerKind::ServiceContainer)),
    ]);

    let outcome = execute_with(&plan, &client, &CancellationToken::new()).await;

    assert!(
        matches!(
            &outcome,
            DeployOutcome::Failed { completed, unexecuted, .. }
                if *completed == [migration.clone()] && unexecuted.is_empty()
        ),
        "{outcome:?}"
    );
    assert!(client.brought_in().is_empty());
    client.assert_done();
}

#[tokio::test]
async fn a_failed_pull_names_the_service_whose_policy_pulled() {
    let machine = machine('1');
    let mut cached = spec(None, None, None);
    cached.container.pull_policy = ployz_core::PullPolicy::Missing;
    let mut fresh = cached.clone();
    fresh.name = ServiceName::parse("other").unwrap();
    fresh.container.pull_policy = ployz_core::PullPolicy::Always;
    let pulling = run(&machine, fresh, true);
    let plan = vec![run(&machine, cached, true), pulling.clone()];
    let client = Scripted {
        pull_error: Some(error("manifest unknown")),
        ..Scripted::new(Vec::new())
    };

    let outcome = execute_with(&plan, &client, &CancellationToken::new()).await;

    assert!(
        matches!(
            &outcome,
            DeployOutcome::Failed {
                failed: FailedOperation::Operation { operation, .. },
                ..
            } if *operation == pulling
        ),
        "{outcome:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_join_starts_once_every_dependency_it_needs_is_routed() {
    let machine = machine('1');
    let named = |service: &str| {
        let mut named = spec(None, None, None);
        named.name = ServiceName::parse(service).unwrap();
        run(&machine, named, true)
    };
    let plan = vec![named("db"), named("cache"), named("app")];
    let client = Scripted::new(
        ['a', 'b', 'c']
            .map(|id| {
                created(
                    Call::Run(machine, ContainerKind::ServiceContainer),
                    &container(id),
                )
            })
            .into(),
    );
    let group =
        |service: &str, dependencies: &[&str], task| crate::deploy::schedule::ServiceGroup {
            role: crate::deploy::GroupRole::Service {
                service: ServiceName::parse(service).unwrap(),
                dependencies: dependencies
                    .iter()
                    .map(|dependency| ServiceName::parse(*dependency).unwrap())
                    .collect(),
                drained: Vec::new(),
                publish: true,
            },
            steps: vec![crate::deploy::schedule::Stage::Parallel(vec![task])],
        };
    let groups = vec![
        group("db", &[], 0),
        group("cache", &[], 1),
        group("app", &["db", "cache"], 2),
    ];

    let outcome = execute_groups(&plan, groups, &client).await;

    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    assert_eq!(
        client.brought_in(),
        [container('a'), container('b'), container('c')]
    );
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn a_deploy_with_an_unchanged_service_records_its_outcome() {
    use crate::deploy::{GroupRole, ServiceGroup, Stage};

    let machine = machine('1');
    let operations = vec![run(&machine, spec(None, None, None), true)];
    let groups = vec![
        ServiceGroup {
            role: GroupRole::Service {
                service: ServiceName::parse("db").unwrap(),
                dependencies: Vec::new(),
                drained: Vec::new(),
                publish: false,
            },
            steps: Vec::new(),
        },
        ServiceGroup {
            role: GroupRole::Service {
                service: ServiceName::parse("api").unwrap(),
                dependencies: vec![ServiceName::parse("db").unwrap()],
                drained: Vec::new(),
                publish: true,
            },
            steps: vec![Stage::Parallel(vec![0])],
        },
    ];
    let plan = crate::deploy::DeployPlan::for_execution_test_with_groups(
        operations,
        test_namespace(),
        groups,
    );
    let client = Scripted::new(vec![created(
        Call::Run(machine, ContainerKind::ServiceContainer),
        &container('a'),
    )]);

    let outcome = super::super::execute_operation_sequence(
        &plan,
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
    assert_eq!(outcome.services(), ended(&[("api", ServiceResult::New)]));
    let recorded = ployz_core::config::project_runtime_outcome(
        plan.preview(),
        serde_json::json!({ "version": 1, "outcome": outcome }),
    );
    assert!(recorded.is_ok(), "{recorded:?}");
    client.assert_done();
}

pub(super) async fn execute_reported<C: MachineOperations>(
    plan: &[DeployOperation],
    named: &[MachineId],
    client: &C,
    cancellation: &CancellationToken,
) -> (DeployOutcome<ExecutionError>, Vec<String>) {
    let plan = crate::deploy::DeployPlan::for_execution_test(plan.to_vec(), test_namespace())
        .with_machine_names(named);
    reported(&plan, client, cancellation).await
}

async fn execute_groups_reported<C: MachineOperations>(
    plan: &[DeployOperation],
    groups: Vec<crate::deploy::schedule::ServiceGroup>,
    named: &[MachineId],
    client: &C,
) -> (DeployOutcome<ExecutionError>, Vec<String>) {
    let plan = crate::deploy::DeployPlan::for_execution_test_with_groups(
        plan.to_vec(),
        test_namespace(),
        groups,
    )
    .with_machine_names(named);
    reported(&plan, client, &CancellationToken::new()).await
}

/// A plan whose listing left `gaps` unanswered while they read Up, so their proxies
/// ack nothing.
fn gapped(
    plan: &[DeployOperation],
    groups: Vec<crate::deploy::schedule::ServiceGroup>,
    named: &[MachineId],
    gaps: &[MachineId],
) -> crate::deploy::DeployPlan {
    crate::deploy::DeployPlan::for_execution_test_with_groups(
        plan.to_vec(),
        test_namespace(),
        groups,
    )
    .with_machine_names(named)
    .with_acks_unwritten(gaps)
}

async fn reported<C: MachineOperations>(
    plan: &crate::deploy::DeployPlan,
    client: &C,
    cancellation: &CancellationToken,
) -> (DeployOutcome<ExecutionError>, Vec<String>) {
    let (outcome, warnings) = reported_warnings(plan, client, cancellation).await;
    let warnings = warnings.iter().map(ToString::to_string).collect();
    (outcome, warnings)
}

pub(super) async fn reported_warnings<C: MachineOperations>(
    plan: &crate::deploy::DeployPlan,
    client: &C,
    cancellation: &CancellationToken,
) -> (DeployOutcome<ExecutionError>, Vec<DeployWarning>) {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let outcome =
        super::super::execute_operation_sequence(plan, &run_id(), client, cancellation, Some(tx))
            .await;
    let mut warnings = Vec::new();
    while let Ok(event) = rx.try_recv() {
        if let DeployEvent::Warning { warning } = event {
            warnings.push(warning);
        }
    }
    (outcome, warnings)
}

pub(super) fn left_running(copy: &ContainerId, machine: &str, reason: &str) -> String {
    format!(
        "{} copy {} left running on {machine} and may still get requests ({reason}). The next deploy cleans it up.",
        api(),
        &copy.as_str()[..12]
    )
}

#[test]
fn an_old_copy_a_move_handed_on_that_cant_come_back_names_the_server_to_wait_for() {
    use super::super::report::{Left, Report};
    let (from, to) = (machine('1'), machine('2'));
    let names = BTreeMap::from([
        (from, ployz_core::MachineName::parse("machine-1").unwrap()),
        (to, ployz_core::MachineName::parse("machine-2").unwrap()),
    ]);
    let dropped = BTreeSet::new();
    let report = Report::new(&names, &dropped);
    let old = container('a');
    let copy = cleanup::Copy {
        machine_id: from,
        service: api(),
        container_id: old,
        rotation: CopyRotation::Held(run_id()),
        publishes_hostname: false,
    };
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let progress = Progress::new(Vec::new(), Some(tx));
    let refused = "this Server doesn't hold the data Volumes of app/api right now";
    let leave = || {
        report.leave_running(
            &progress,
            &copy,
            Left::NotRestored(Box::new(Left::DeployFailed), refused.to_owned()),
        );
    };

    leave();
    report.moved((from, api()), to);
    leave();

    let mut warnings = Vec::new();
    while let Ok(event) = rx.try_recv() {
        if let DeployEvent::Warning { warning } = event {
            warnings.push(warning.to_string());
        }
    }
    assert_eq!(
        warnings,
        [
            left_running(
                &old,
                "machine-1",
                &format!("the Deploy failed, and it could not go back In: {refused}"),
            ),
            left_running(
                &old,
                "machine-1",
                &format!(
                    "the Deploy failed, and it could not go back In: {refused}. Deploy again once machine-2 answers"
                ),
            ),
        ]
    );
}

pub(super) fn left_unrouted(copy: &ContainerId, machine: &str, reason: &str) -> String {
    format!(
        "{} copy {} left running on {machine}, no longer serving ({reason}). The next deploy removes it.",
        api(),
        &copy.as_str()[..12]
    )
}

fn unanswered_read(machine: Option<&str>) -> String {
    format!(
        "{} didn't answer a route check in time, so the deploy checked again.",
        machine.unwrap_or("The Machine this Deploy connects to")
    )
}

fn mixed_after_return(machine: &str) -> String {
    format!(
        "If {machine} restarts and confirms the new copies within a few minutes of starting, it takes its replaced copies out of traffic. Otherwise they keep answering beside the new copies. Either way they keep running, and a left worker still takes jobs, until the next deploy."
    )
}

#[tokio::test(start_paused = true)]
async fn a_new_copy_no_proxy_confirms_names_the_machines_that_did_not_confirm() {
    let (machine, lagging) = (machine('1'), machine('2'));
    let new = container('a');
    let plan = vec![run(&machine, spec(None, None, None), true)];
    let unconfirmed = "proxy on machine-1, machine-2 did not confirm";
    let held_up = format!("{unconfirmed}: Ployz isn't answering on machine-2");
    for (held_up_by, message) in [(vec![], unconfirmed), (vec![lagging], held_up.as_str())] {
        let client = Scripted {
            acks: BTreeMap::from([(machine, Ack::Never), (lagging, Ack::Never)]),
            held_up_by,
            ..Scripted::new(vec![created(
                Call::Run(machine, ContainerKind::ServiceContainer),
                &new,
            )])
        };

        let (outcome, _) = execute_reported(
            &plan,
            &[machine, lagging],
            &client,
            &CancellationToken::new(),
        )
        .await;

        assert!(
            matches!(
                &outcome,
                DeployOutcome::Failed {
                    failed: FailedOperation::Operation {
                        error: ExecutionError::Machine {
                            action: MachineAction::ReadRoutes,
                            error,
                        },
                        ..
                    },
                    ..
                } if error.message == message
            ),
            "{outcome:?}"
        );
        client.assert_done();
    }
}

/// An Up Server the entry couldn't dial, such as one whose daemon is stopped, keeps
/// its proxy serving its last routes, and nothing there writes its ack (#3663).
#[tokio::test(start_paused = true)]
async fn an_undialed_servers_proxy_does_not_hold_the_switch_and_keeps_the_old_copy_running() {
    let (machine, undialed) = (machine('1'), machine('2'));
    let (old, new) = (container('a'), container('b'));
    let plan = vec![global_replacement(&machine, &old, UpdateOrder::StartFirst)];
    let client = Scripted {
        acks: BTreeMap::from([(undialed, Ack::Never)]),
        undialed: BTreeMap::from([(undialed, "machine-2")]),
        ..Scripted::new(vec![
            created(Call::Run(machine, ContainerKind::ServiceContainer), &new),
            observed(Call::Inspect(machine, old), running()),
        ])
    }
    .with_copy(&machine, &old, CopyRotation::In);
    let began = tokio::time::Instant::now();

    let (outcome, warnings) = reported(
        &gapped(
            &plan,
            crate::deploy::planning::test_groups(&plan),
            &[machine, undialed],
            &[undialed],
        ),
        &client,
        &CancellationToken::new(),
    )
    .await;

    assert!(
        began.elapsed() < cleanup::ACK_WAIT,
        "the switch ends once every other proxy confirms"
    );
    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    assert_eq!(
        outcome.services(),
        ended(&[("api", ServiceResult::Unconfirmed)])
    );
    assert_eq!(
        client.moves(),
        [
            Move::To(new, CopyRotation::In),
            Move::To(old, CopyRotation::Out)
        ],
        "the old copy keeps running for machine-2's proxy, and the others drop it"
    );
    assert_eq!(
        warnings,
        [
            left_unrouted(&old, "machine-1", "proxy on machine-2 did not confirm"),
            mixed_after_return("machine-2"),
        ]
    );
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn a_census_call_that_times_out_makes_its_server_a_gap() {
    let (outcome, warnings, took) = census_missed(
        Err(RpcError::unanswered_target(
            RpcErrorCode::Unavailable,
            "it didn't answer".into(),
        )),
        Ack::Never,
    )
    .await;

    assert!(took < cleanup::STRAGGLER_WAIT, "{took:?}");
    assert_eq!(
        outcome.services(),
        ended(&[("api", ServiceResult::Unconfirmed)])
    );
    assert!(
        warnings.contains(&left_unrouted(
            &container('a'),
            "machine-1",
            "proxy on machine-2 did not confirm"
        )),
        "{warnings:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_census_call_answered_late_leaves_its_server_waited_on() {
    let (_, _, took) = census_missed(Ok(()), Ack::Never).await;

    assert!(took >= cleanup::STRAGGLER_WAIT, "{took:?}");
}

#[tokio::test(start_paused = true)]
async fn a_census_call_still_out_holds_no_switch_its_proxy_confirmed() {
    let (outcome, warnings, took) = census_missed(Ok(()), Ack::Prompt).await;

    assert!(took < crate::connect::TARGET_RPC_TIMEOUT, "{took:?}");
    assert_eq!(outcome.services(), ended(&[("api", ServiceResult::New)]));
    assert!(warnings.is_empty(), "{warnings:?}");
}

async fn census_missed(
    end: Result<(), RpcError>,
    ack: Ack,
) -> (
    DeployOutcome<ExecutionError>,
    Vec<String>,
    std::time::Duration,
) {
    let (machine, missed) = (machine('1'), machine('2'));
    let (old, new) = (container('a'), container('b'));
    let plan = vec![global_replacement(&machine, &old, UpdateOrder::StartFirst)];
    let mut steps = vec![
        created(Call::Run(machine, ContainerKind::ServiceContainer), &new),
        observed(Call::Inspect(machine, old), running()),
    ];
    if matches!(ack, Ack::Prompt) {
        steps.push(ok(Call::Remove(machine, old)));
    }
    let client = Scripted {
        acks: BTreeMap::from([(missed, ack)]),
        undialed: BTreeMap::from([(missed, "machine-2")]),
        ..Scripted::new(steps)
    }
    .with_copy(&machine, &old, CopyRotation::In);
    let (tail, ending) =
        crate::deploy::pipeline::CensusTail::ending(ployz_core::MachineObservation::new(
            super::silent::holder('2'),
            ployz_core::MembershipObservation::Up,
        ));
    let plan = crate::deploy::DeployPlan::for_execution_test_with_groups(
        plan.clone(),
        test_namespace(),
        crate::deploy::planning::test_groups(&plan),
    )
    .with_machine_names(&[machine, missed]);
    tokio::spawn(async move {
        tokio::time::sleep(crate::connect::TARGET_RPC_TIMEOUT).await;
        ending.send_replace(Some(end.map(|()| Vec::new())));
    });
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let began = tokio::time::Instant::now();

    let outcome = super::super::execute_with_switch_commit(
        &plan,
        &run_id(),
        &client,
        &CancellationToken::new(),
        Some(tx),
        None,
        tail,
        super::super::test_start(),
    )
    .await;

    let took = began.elapsed();
    let mut warnings = Vec::new();
    while let Ok(event) = rx.try_recv() {
        if let DeployEvent::Warning { warning } = event {
            warnings.push(warning.to_string());
        }
    }
    (outcome, warnings, took)
}

/// A scale-down's surplus copy is one the undialed Server's proxy may still route.
#[tokio::test(start_paused = true)]
async fn an_undialed_servers_proxy_keeps_a_surplus_copy_the_rollout_would_remove() {
    let (machine, undialed) = (machine('1'), machine('2'));
    let (replaced, surplus, new) = (container('a'), container('b'), container('c'));
    let plan = vec![
        global_replacement(&machine, &replaced, UpdateOrder::StartFirst),
        DeployOperation::RemoveContainer {
            machine_id: machine,
            container_id: surplus,
            purpose: ployz_core::RemoveContainerPurpose::Rollout,
            anonymous_volumes: ployz_core::AnonymousVolumes::keep(),
        },
    ];
    let client = Scripted {
        acks: BTreeMap::from([(undialed, Ack::Never)]),
        undialed: BTreeMap::from([(undialed, "machine-2")]),
        ..Scripted::new(vec![
            created(Call::Run(machine, ContainerKind::ServiceContainer), &new),
            observed(Call::Inspect(machine, replaced), running()),
            observed(Call::Inspect(machine, surplus), running()),
        ])
    }
    .with_copy(&machine, &replaced, CopyRotation::In)
    .with_copy(&machine, &surplus, CopyRotation::In);
    let groups = crate::deploy::planning::test_groups(&plan);
    let began = tokio::time::Instant::now();

    let (outcome, warnings) = reported(
        &gapped(&plan, groups, &[machine, undialed], &[undialed]),
        &client,
        &CancellationToken::new(),
    )
    .await;

    assert!(began.elapsed() < cleanup::ACK_WAIT);
    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    assert_eq!(
        client.moves(),
        [
            Move::To(new, CopyRotation::In),
            Move::To(replaced, CopyRotation::Out),
            Move::To(surplus, CopyRotation::Out),
        ]
    );
    assert_eq!(
        warnings
            .iter()
            .filter(|warning| warning.contains("left running on machine-1"))
            .count(),
        2,
        "{warnings:?}"
    );
    client.assert_done();
}

/// A copy an earlier deploy sent Out may still be on the undialed Server's stale
/// proxy, which never drops it.
#[tokio::test(start_paused = true)]
async fn an_undialed_servers_proxy_keeps_a_surplus_copy_already_out() {
    let (machine, undialed) = (machine('1'), machine('2'));
    let (replaced, surplus, new) = (container('a'), container('b'), container('c'));
    let plan = vec![
        global_replacement(&machine, &replaced, UpdateOrder::StartFirst),
        DeployOperation::RemoveContainer {
            machine_id: machine,
            container_id: surplus,
            purpose: ployz_core::RemoveContainerPurpose::Rollout,
            anonymous_volumes: ployz_core::AnonymousVolumes::keep(),
        },
    ];
    let client = Scripted {
        acks: BTreeMap::from([(undialed, Ack::Never)]),
        undialed: BTreeMap::from([(undialed, "machine-2")]),
        ..Scripted::new(vec![
            created(Call::Run(machine, ContainerKind::ServiceContainer), &new),
            observed(Call::Inspect(machine, replaced), running()),
            observed(Call::Inspect(machine, surplus), running()),
        ])
    }
    .with_copy(&machine, &replaced, CopyRotation::In)
    .with_copy(&machine, &surplus, CopyRotation::Out);
    // machine-2's proxy last routed it before it went Out.
    client.record(surplus, |copy| copy.in_before = true);
    let groups = crate::deploy::planning::test_groups(&plan);
    let began = tokio::time::Instant::now();

    let (outcome, _) = reported(
        &gapped(&plan, groups, &[machine, undialed], &[undialed]),
        &client,
        &CancellationToken::new(),
    )
    .await;

    assert!(began.elapsed() < cleanup::ACK_WAIT);
    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    assert_eq!(
        client.moves(),
        [
            Move::To(new, CopyRotation::In),
            Move::To(replaced, CopyRotation::Out)
        ]
    );
    client.assert_done();
}

/// The copy an earlier gapped deploy left beside its newer one (#3676). This deploy
/// keeps the Service as it is and only removes the surplus, which the undialed
/// Server's proxy still routes in place of the newer copy it never acked.
fn left_by_a_gapped_deploy(gap: Scripted, machine: &MachineId) -> Scripted {
    let (left, newer) = (container('a'), container('b'));
    let client = gap
        .with_copy(machine, &left, CopyRotation::In)
        .with_copy_at(&api(), machine, &newer, CopyRotation::In, Gen::new(2));
    client.record(newer, |copy| copy.in_before = false);
    client
}

fn the_left_copys_removal(machine: &MachineId) -> Vec<DeployOperation> {
    vec![DeployOperation::RemoveContainer {
        machine_id: *machine,
        container_id: container('a'),
        purpose: ployz_core::RemoveContainerPurpose::Rollout,
        anonymous_volumes: ployz_core::AnonymousVolumes::keep(),
    }]
}

#[tokio::test(start_paused = true)]
async fn an_undialed_servers_proxy_keeps_a_copy_an_earlier_gapped_deploy_left() {
    let (machine, undialed) = (machine('1'), machine('2'));
    let plan = the_left_copys_removal(&machine);
    let client = left_by_a_gapped_deploy(
        Scripted {
            acks: BTreeMap::from([(undialed, Ack::Never)]),
            undialed: BTreeMap::from([(undialed, "machine-2")]),
            ..Scripted::new(vec![observed(
                Call::Inspect(machine, container('a')),
                running(),
            )])
        },
        &machine,
    );
    let began = tokio::time::Instant::now();

    let (outcome, warnings) = reported(
        &gapped(
            &plan,
            scale_down_groups(),
            &[machine, undialed],
            &[undialed],
        ),
        &client,
        &CancellationToken::new(),
    )
    .await;

    assert!(began.elapsed() < cleanup::ACK_WAIT);
    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    assert_eq!(
        client.moves(),
        [Move::To(container('a'), CopyRotation::Out)],
        "the copy machine-2's proxy routes keeps running"
    );
    assert_eq!(
        warnings,
        [
            left_unrouted(
                &container('a'),
                "machine-1",
                "proxy on machine-2 did not confirm"
            ),
            mixed_after_return("machine-2"),
        ]
    );
    client.assert_done();
}

/// A Server that has been off for a while is one the plan already counts away, so its proxy
/// is waited for once, and both copies left for it stay without failing the Deploy.
#[tokio::test(start_paused = true)]
async fn a_silent_proxy_the_plan_did_not_name_keeps_every_leftover_out() {
    let (machine, away) = (machine('1'), machine('2'));
    let (first, second, newer) = (container('a'), container('c'), container('b'));
    let plan: Vec<_> = [first, second]
        .map(|container_id| DeployOperation::RemoveContainer {
            machine_id: machine,
            container_id,
            purpose: ployz_core::RemoveContainerPurpose::Rollout,
            anonymous_volumes: ployz_core::AnonymousVolumes::keep(),
        })
        .into();
    let client = Scripted {
        acks: BTreeMap::from([(away, Ack::Never)]),
        undialed: BTreeMap::from([(away, "machine-2")]),
        ..Scripted::new(vec![
            observed(Call::Inspect(machine, first), running()),
            observed(Call::Inspect(machine, second), running()),
        ])
    }
    .with_copy(&machine, &first, CopyRotation::Out)
    .with_copy(&machine, &second, CopyRotation::Out)
    .with_copy_at(&api(), &machine, &newer, CopyRotation::In, Gen::new(2));
    for left in [first, second] {
        client.record(left, |copy| copy.in_before = true);
    }
    client.record(newer, |copy| copy.in_before = false);
    let groups = crate::deploy::planning::test_groups(&plan);
    let began = tokio::time::Instant::now();

    let (outcome, warnings) = reported(
        &gapped(&plan, groups, &[machine, away], &[]),
        &client,
        &CancellationToken::new(),
    )
    .await;

    assert!(began.elapsed() < cleanup::STRAGGLER_WAIT * 2);
    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    let why = "proxy on machine-2 did not confirm";
    assert_eq!(
        warnings,
        [
            left_unrouted(&first, "machine-1", why),
            mixed_after_return("machine-2"),
            left_unrouted(&second, "machine-1", why),
            mixed_after_return("machine-2"),
        ]
    );
    client.assert_done();
}

/// A second gapped deploy replaces the copies the first one started, which the
/// undialed Server's proxy never routed, and drains them as usual. Only the copy
/// that proxy still routes is left, so old copies don't pile up (#3683), and the
/// report names that copy alone, not one the Server removes after the deploy (#3704).
#[tokio::test(start_paused = true)]
async fn an_undialed_servers_proxy_lets_the_copies_it_never_routed_go_at_the_switch() {
    let (machine, other, undialed) = (machine('1'), machine('3'), machine('2'));
    let (left, newer, newer_other) = (container('a'), container('b'), container('d'));
    let (new, new_other) = (container('c'), container('e'));
    let plan = vec![
        global_replacement(&machine, &newer, UpdateOrder::StartFirst),
        global_replacement(&other, &newer_other, UpdateOrder::StartFirst),
        DeployOperation::RemoveContainer {
            machine_id: machine,
            container_id: left,
            purpose: ployz_core::RemoveContainerPurpose::Rollout,
            anonymous_volumes: ployz_core::AnonymousVolumes::keep(),
        },
    ];
    let client = Scripted {
        acks: BTreeMap::from([(undialed, Ack::Never)]),
        undialed: BTreeMap::from([(undialed, "machine-2")]),
        ..Scripted::new(vec![
            created(Call::Run(machine, ContainerKind::ServiceContainer), &new),
            created(
                Call::Run(other, ContainerKind::ServiceContainer),
                &new_other,
            ),
            observed(Call::Inspect(machine, newer), running()),
            observed(Call::Inspect(other, newer_other), running()),
            observed(Call::Inspect(machine, left), running()),
            ok(Call::Remove(machine, newer)),
            ok(Call::Remove(other, newer_other)),
        ])
    }
    .with_copy(&machine, &left, CopyRotation::In)
    .with_copy(&machine, &newer, CopyRotation::In)
    .with_copy(&other, &newer_other, CopyRotation::In);
    client.record(newer, |copy| copy.in_before = false);
    client.record(newer_other, |copy| copy.in_before = false);
    let groups = crate::deploy::planning::test_groups(&plan);
    let began = tokio::time::Instant::now();

    let (outcome, warnings) = reported(
        &gapped(&plan, groups, &[machine, other, undialed], &[undialed]),
        &client,
        &CancellationToken::new(),
    )
    .await;

    assert!(began.elapsed() < cleanup::ACK_WAIT);
    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    assert_eq!(
        outcome.services(),
        ended(&[("api", ServiceResult::Unconfirmed)])
    );
    assert_eq!(
        client.moves(),
        [
            Move::To(new, CopyRotation::In),
            Move::To(new_other, CopyRotation::In),
            Move::To(newer, CopyRotation::Out),
            Move::To(newer_other, CopyRotation::Out),
            Move::To(left, CopyRotation::Out),
            Move::Gone(newer),
            Move::Gone(newer_other),
        ],
        "only the copy machine-2's proxy routes keeps running"
    );
    assert_eq!(client.rotation(&left), Some(CopyRotation::Out));
    assert_eq!(
        warnings
            .iter()
            .filter(|warning| warning.contains(" left running on "))
            .cloned()
            .collect::<Vec<_>>(),
        [left_unrouted(
            &left,
            "machine-1",
            "proxy on machine-2 did not confirm"
        )]
    );
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn a_gapped_publish_removes_the_surplus_though_its_owner_restarts_through_the_read() {
    let (machine, undialed) = (machine('1'), machine('2'));
    let (replaced, surplus, new) = (container('a'), container('b'), container('c'));
    let plan = vec![
        global_replacement(&machine, &replaced, UpdateOrder::StartFirst),
        DeployOperation::RemoveContainer {
            machine_id: machine,
            container_id: surplus,
            purpose: ployz_core::RemoveContainerPurpose::Rollout,
            anonymous_volumes: ployz_core::AnonymousVolumes::keep(),
        },
    ];
    let client = Scripted {
        unavailable_owner_reads: Mutex::new(2),
        acks: BTreeMap::from([(undialed, Ack::Never)]),
        undialed: BTreeMap::from([(undialed, "machine-2")]),
        ..Scripted::new(vec![
            created(Call::Run(machine, ContainerKind::ServiceContainer), &new),
            observed(Call::Inspect(machine, replaced), running()),
            observed(Call::Inspect(machine, surplus), running()),
            ok(Call::Remove(machine, surplus)),
        ])
    }
    .with_copy(&machine, &replaced, CopyRotation::In)
    .with_copy(&machine, &surplus, CopyRotation::In);
    client.record(surplus, |copy| copy.in_before = false);
    let groups = crate::deploy::planning::test_groups(&plan);
    let began = tokio::time::Instant::now();

    let (outcome, _) = reported(
        &gapped(&plan, groups, &[machine, undialed], &[undialed]),
        &client,
        &CancellationToken::new(),
    )
    .await;

    assert!(began.elapsed() < cleanup::ACK_WAIT);
    assert_eq!(
        outcome.services(),
        ended(&[("api", ServiceResult::Unconfirmed)])
    );
    assert_eq!(
        client.moves(),
        [
            Move::To(new, CopyRotation::In),
            Move::To(replaced, CopyRotation::Out),
            Move::To(surplus, CopyRotation::Out),
            Move::Gone(surplus)
        ]
    );
    assert_eq!(client.rotation(&replaced), Some(CopyRotation::Out));
    client.assert_done();
}

/// While the owner still hears the proxy the entry couldn't dial, and it routes no In copy,
/// the owner refuses every Out (LastIn). The gapped run leaves those copies In for the next
/// deploy instead of failing.
#[tokio::test(start_paused = true)]
async fn a_gapped_publish_leaves_a_surplus_the_owner_refuses_to_take_out() {
    let (machine, undialed) = (machine('1'), machine('2'));
    let (routed, replaced, surplus, new) = (
        container('a'),
        container('b'),
        container('d'),
        container('c'),
    );
    let plan = vec![
        global_replacement(&machine, &replaced, UpdateOrder::StartFirst),
        DeployOperation::RemoveContainer {
            machine_id: machine,
            container_id: surplus,
            purpose: ployz_core::RemoveContainerPurpose::Rollout,
            anonymous_volumes: ployz_core::AnonymousVolumes::keep(),
        },
    ];
    let client = Scripted {
        acks: BTreeMap::from([(undialed, Ack::Never)]),
        ..Scripted::new(vec![
            created(Call::Run(machine, ContainerKind::ServiceContainer), &new),
            observed(Call::Inspect(machine, replaced), running()),
            observed(Call::Inspect(machine, surplus), running()),
        ])
    }
    .with_copy(&machine, &routed, CopyRotation::Out)
    .with_copy(&machine, &replaced, CopyRotation::In)
    .with_copy(&machine, &surplus, CopyRotation::In);
    client.record(routed, |copy| copy.in_before = true);
    client.record(replaced, |copy| copy.in_before = false);
    client.record(surplus, |copy| copy.in_before = false);
    let groups = crate::deploy::planning::test_groups(&plan);

    let (outcome, warnings) = reported(
        &gapped(&plan, groups, &[machine, undialed], &[undialed]),
        &client,
        &CancellationToken::new(),
    )
    .await;

    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    assert_eq!(
        outcome.services(),
        ended(&[("api", ServiceResult::Unconfirmed)])
    );
    assert_eq!(client.moves(), [Move::To(new, CopyRotation::In)]);
    assert_eq!(
        warnings
            .iter()
            .filter(|warning| warning.contains(" left running on "))
            .count(),
        2,
        "{warnings:?}"
    );
    client.assert_done();
}

/// A copy every proxy already dropped, the undialed Server's included, is removed.
#[tokio::test(start_paused = true)]
async fn an_undialed_servers_proxy_that_already_dropped_a_copy_lets_it_go() {
    let (machine, undialed) = (machine('1'), machine('2'));
    let (kept, dropped) = (container('a'), container('b'));
    let plan = vec![DeployOperation::RemoveContainer {
        machine_id: machine,
        container_id: dropped,
        purpose: ployz_core::RemoveContainerPurpose::Rollout,
        anonymous_volumes: ployz_core::AnonymousVolumes::keep(),
    }];
    let client = Scripted {
        acks: BTreeMap::from([(undialed, Ack::Never)]),
        undialed: BTreeMap::from([(undialed, "machine-2")]),
        ..Scripted::new(vec![
            observed(Call::Inspect(machine, dropped), running()),
            ok(Call::Remove(machine, dropped)),
        ])
    }
    .with_copy(&machine, &kept, CopyRotation::In)
    .with_copy(&machine, &dropped, CopyRotation::Out);

    let (outcome, _) =
        execute_groups_reported(&plan, scale_down_groups(), &[machine, undialed], &client).await;

    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    assert_eq!(client.moves(), [Move::Gone(dropped)]);
    client.assert_done();
}

/// The owner's route read reports the undialed Server Down, so its proxy no longer
/// counts and the left copy goes.
#[tokio::test(start_paused = true)]
async fn an_undialed_server_the_owner_reads_down_does_not_keep_a_left_copy() {
    let (machine, undialed) = (machine('1'), machine('2'));
    let plan = the_left_copys_removal(&machine);
    let client = left_by_a_gapped_deploy(
        Scripted {
            undialed: BTreeMap::from([(undialed, "machine-2")]),
            down: BTreeSet::from([undialed]),
            ..Scripted::new(vec![
                observed(Call::Inspect(machine, container('a')), running()),
                ok(Call::Remove(machine, container('a'))),
            ])
        },
        &machine,
    );

    let (outcome, _) =
        execute_groups_reported(&plan, scale_down_groups(), &[machine, undialed], &client).await;

    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    assert_eq!(
        client.moves(),
        [
            Move::To(container('a'), CopyRotation::Out),
            Move::Gone(container('a'))
        ]
    );
    client.assert_done();
}

/// A Suspect Server's proxy still turns Down or acks, so the removal goes on as before.
#[tokio::test(start_paused = true)]
async fn a_suspect_servers_proxy_still_refuses_a_copy_an_earlier_deploy_left() {
    let (machine, suspect) = (machine('1'), machine('2'));
    let plan = the_left_copys_removal(&machine);
    let client = left_by_a_gapped_deploy(
        Scripted {
            acks: BTreeMap::from([(suspect, Ack::Never)]),
            suspect: BTreeMap::from([(suspect, "machine-2")]),
            ..Scripted::new(vec![observed(
                Call::Inspect(machine, container('a')),
                running(),
            )])
        },
        &machine,
    );

    let (outcome, _) =
        execute_groups_reported(&plan, scale_down_groups(), &[machine, suspect], &client).await;

    assert!(
        matches!(outcome, DeployOutcome::Failed { .. }),
        "{outcome:?}"
    );
    assert_eq!(client.rotation(&container('a')), Some(CopyRotation::In));
    client.assert_done();
}

/// A Suspect Server's proxy may still turn Down or ack, but once every other proxy has
/// confirmed, its silence past the straggler bound makes it a gap like any other.
#[tokio::test(start_paused = true)]
async fn a_suspect_servers_silent_proxy_becomes_a_gap_that_keeps_the_old_copy() {
    let (machine, suspect) = (machine('1'), machine('2'));
    let (old, new) = (container('a'), container('b'));
    let plan = vec![global_replacement(&machine, &old, UpdateOrder::StartFirst)];
    let client = Scripted {
        acks: BTreeMap::from([(suspect, Ack::Never)]),
        suspect: BTreeMap::from([(suspect, "machine-2")]),
        ..Scripted::new(vec![
            created(Call::Run(machine, ContainerKind::ServiceContainer), &new),
            observed(Call::Inspect(machine, old), running()),
        ])
    }
    .with_copy(&machine, &old, CopyRotation::In);

    let (outcome, warnings) = execute_reported(
        &plan,
        &[machine, suspect],
        &client,
        &CancellationToken::new(),
    )
    .await;

    assert_eq!(
        outcome.services(),
        ended(&[("api", ServiceResult::Unconfirmed)]),
        "{outcome:?}"
    );
    assert_eq!(
        client.moves(),
        [Move::To(new, CopyRotation::In)],
        "the old copy machine-2's proxy may still route stays In"
    );
    assert!(
        warnings.iter().any(|warning| warning.contains("machine-2")),
        "{warnings:?}"
    );
    client.assert_done();
}

/// One stopped or wedged proxy no longer holds a Deploy for the whole ack wait: once the
/// others confirm, it gets the straggler bound and its Server becomes a gap.
#[tokio::test(start_paused = true)]
async fn a_proxy_silent_after_the_others_confirm_becomes_a_gap_within_its_bound() {
    let (machine, silent) = (machine('1'), machine('2'));
    let (old, new) = (container('a'), container('b'));
    let plan = vec![global_replacement(&machine, &old, UpdateOrder::StartFirst)];
    let client = Scripted {
        acks: BTreeMap::from([(silent, Ack::Never)]),
        ..Scripted::new(vec![
            created(Call::Run(machine, ContainerKind::ServiceContainer), &new),
            observed(Call::Inspect(machine, old), running()),
        ])
    }
    .with_copy(&machine, &old, CopyRotation::In);
    let began = tokio::time::Instant::now();

    let (outcome, warnings) = execute_reported(
        &plan,
        &[machine, silent],
        &client,
        &CancellationToken::new(),
    )
    .await;

    let took = began.elapsed();
    assert!(
        took >= cleanup::STRAGGLER_WAIT && took < cleanup::ACK_WAIT,
        "the switch waits out the straggler bound, not the ack wait: {took:?}"
    );
    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    assert_eq!(
        outcome.services(),
        ended(&[("api", ServiceResult::Unconfirmed)])
    );
    assert_eq!(
        client.moves(),
        [Move::To(new, CopyRotation::In)],
        "the old copy machine-2's proxy may still route stays In"
    );
    assert_eq!(
        warnings,
        [
            left_running(&old, "machine-1", "proxy on machine-2 did not confirm"),
            mixed_after_return("machine-2"),
        ]
    );
    client.assert_done();
}

/// A Down proxy is no confirmation, so it never starts the straggler bound for the
/// others.
#[tokio::test(start_paused = true)]
async fn a_down_proxy_does_not_start_the_straggler_bound() {
    let (machine, down) = (machine('1'), machine('2'));
    let (old, new) = (container('a'), container('b'));
    let plan = vec![global_replacement(&machine, &old, UpdateOrder::StartFirst)];
    let client = Scripted {
        acks: BTreeMap::from([(machine, Ack::Never), (down, Ack::Prompt)]),
        down: BTreeSet::from([down]),
        ..Scripted::new(vec![
            created(Call::Run(machine, ContainerKind::ServiceContainer), &new),
            observed(Call::Inspect(machine, old), running()),
        ])
    }
    .with_copy(&machine, &old, CopyRotation::In);
    let began = tokio::time::Instant::now();

    let (outcome, _) =
        execute_reported(&plan, &[machine, down], &client, &CancellationToken::new()).await;

    let took = began.elapsed();
    assert!(
        took >= cleanup::ACK_WAIT,
        "only a proxy that routes the new copy starts the straggler bound: {took:?}"
    );
    assert_eq!(
        outcome.services(),
        ended(&[("api", ServiceResult::Unconfirmed)])
    );
}

#[tokio::test(start_paused = true)]
async fn an_undialed_server_whose_proxy_confirms_with_the_others_retires_the_old_copy() {
    let (machine, undialed) = (machine('1'), machine('2'));
    let (old, new) = (container('a'), container('b'));
    let plan = vec![global_replacement(&machine, &old, UpdateOrder::StartFirst)];
    let client = Scripted {
        acks: BTreeMap::from([(machine, Ack::After(3)), (undialed, Ack::After(1))]),
        undialed: BTreeMap::from([(undialed, "machine-2")]),
        ..Scripted::new(vec![
            created(Call::Run(machine, ContainerKind::ServiceContainer), &new),
            observed(Call::Inspect(machine, old), running()),
            ok(Call::Remove(machine, old)),
        ])
    }
    .with_copy(&machine, &old, CopyRotation::In);

    let (outcome, _) = execute_reported(
        &plan,
        &[machine, undialed],
        &client,
        &CancellationToken::new(),
    )
    .await;

    assert_eq!(outcome.services(), ended(&[("api", ServiceResult::New)]));
    assert_eq!(
        client.moves(),
        [
            Move::To(new, CopyRotation::In),
            Move::To(old, CopyRotation::Out),
            Move::Gone(old)
        ]
    );
    client.assert_done();
}

/// A proxy the plan's listing found behind a path dropping large packets is named with
/// that cause when it never confirms (#3521).
#[tokio::test(start_paused = true)]
async fn a_proxy_that_never_confirms_over_a_dropping_path_is_named_with_the_cause() {
    let (machine, dropping) = (machine('1'), machine('2'));
    let new = container('a');
    let plan = vec![run(&machine, spec(None, None, None), true)];
    let client = Scripted {
        acks: BTreeMap::from([(machine, Ack::Never), (dropping, Ack::Never)]),
        ..Scripted::new(vec![created(
            Call::Run(machine, ContainerKind::ServiceContainer),
            &new,
        )])
    };
    let plan = crate::deploy::DeployPlan::for_execution_test(plan, test_namespace())
        .with_machine_names(&[machine, dropping])
        .with_dropped_large_packets(&[dropping]);

    let (outcome, _) = reported(&plan, &client, &CancellationToken::new()).await;

    assert!(
        matches!(
            &outcome,
            DeployOutcome::Failed {
                failed: FailedOperation::Operation {
                    error: ExecutionError::Machine {
                        action: MachineAction::ReadRoutes,
                        error,
                    },
                    ..
                },
                ..
            } if error.message == "proxy on machine-1, machine-2 did not confirm; large packets to machine-2 \
                are dropped on its mesh path from the Server this command entered by"
        ),
        "{outcome:?}"
    );
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn a_new_copy_an_incomplete_route_set_never_confirms_says_the_set_was_incomplete() {
    let machine = machine('1');
    let new = container('a');
    let plan = vec![run(&machine, spec(None, None, None), true)];
    let client = Scripted {
        incomplete: true,
        ..Scripted::new(vec![created(
            Call::Run(machine, ContainerKind::ServiceContainer),
            &new,
        )])
    };

    let (outcome, _) =
        execute_reported(&plan, &[machine], &client, &CancellationToken::new()).await;

    assert!(
        matches!(
            &outcome,
            DeployOutcome::Failed {
                failed: FailedOperation::Operation {
                    error: ExecutionError::Machine {
                        action: MachineAction::ReadRoutes,
                        error,
                    },
                    ..
                },
                ..
            } if error.message == "the route set did not name every live Machine"
        ),
        "{outcome:?}"
    );
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn a_retirement_no_proxy_confirms_leaves_the_old_copy_running() {
    let machine = machine('1');
    let (old, new) = (container('a'), container('b'));
    let plan = vec![global_replacement(&machine, &old, UpdateOrder::StartFirst)];
    let client = Scripted {
        withheld: BTreeMap::from([(api(), usize::MAX)]),
        ..Scripted::new(vec![
            created(Call::Run(machine, ContainerKind::ServiceContainer), &new),
            observed(Call::Inspect(machine, old), running()),
        ])
    }
    .with_copy(&machine, &old, CopyRotation::In);

    let (outcome, warnings) =
        execute_reported(&plan, &[machine], &client, &CancellationToken::new()).await;

    assert!(
        !matches!(outcome, DeployOutcome::Success { .. }),
        "an unconfirmed Out is no success: {outcome:?}"
    );
    assert_eq!(
        client.moves(),
        [
            Move::To(new, CopyRotation::In),
            Move::To(old, CopyRotation::Out)
        ],
        "a copy a proxy still lists is never removed"
    );
    assert_eq!(
        warnings,
        [left_running(
            &old,
            "machine-1",
            "proxy on machine-1 did not confirm"
        )]
    );
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn only_a_machine_whose_proxy_row_never_arrived_is_named_as_serving_on_return() {
    let (owner, away) = (machine('1'), machine('2'));
    let old = container('a');
    let plan = vec![DeployOperation::RemoveContainer {
        machine_id: owner,
        container_id: old,
        purpose: ployz_core::RemoveContainerPurpose::Retire,
        anonymous_volumes: ployz_core::AnonymousVolumes::keep(),
    }];
    let client = Scripted {
        acks: BTreeMap::from([(owner, Ack::Never), (away, Ack::Missing)]),
        ..Scripted::new(vec![observed(Call::Inspect(owner, old), running())])
    }
    .with_copy(&owner, &old, CopyRotation::In);

    let (_, warnings) =
        execute_reported(&plan, &[owner, away], &client, &CancellationToken::new()).await;

    assert_eq!(
        warnings,
        [
            left_running(
                &old,
                "machine-1",
                "proxy on machine-1, machine-2 did not confirm"
            ),
            mixed_after_return("machine-2"),
        ],
        "machine-1's proxy answered, so it is not away"
    );
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn an_owner_powered_off_during_cleanup_is_named_with_the_copy_left_on_it() {
    let machine = machine('1');
    let (old, new) = (container('a'), container('b'));
    let plan = vec![global_replacement(&machine, &old, UpdateOrder::StartFirst)];
    let mut steps = vec![created(
        Call::Run(machine, ContainerKind::ServiceContainer),
        &new,
    )];
    steps.extend(
        std::iter::repeat_with(|| {
            failed_unanswered(Call::Inspect(machine, old), "no route to the machine")
        })
        .take(1000),
    );
    let client = Scripted::new(steps).with_copy(&machine, &old, CopyRotation::In);

    let (outcome, warnings) =
        execute_reported(&plan, &[machine], &client, &CancellationToken::new()).await;

    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    assert_eq!(client.rotation(&old), Some(CopyRotation::In));
    assert_eq!(client.moves(), [Move::To(new, CopyRotation::In)]);
    assert_eq!(
        warnings,
        [
            left_running(&old, "machine-1", "machine-1 did not answer"),
            mixed_after_return("machine-1"),
        ]
    );
}

#[tokio::test]
async fn a_retirement_out_refused_for_a_moved_copy_leaves_it_where_it_moved() {
    let machine = machine('1');
    let (old, new) = (container('a'), container('b'));
    let rival = DeploymentLogId::parse("rival").unwrap();
    let plan = vec![global_replacement(&machine, &old, UpdateOrder::StartFirst)];
    let client = Scripted {
        moved: Mutex::new(BTreeMap::from([(
            (old, Ask::Out),
            CopyRotation::Held(rival.clone()),
        )])),
        ..Scripted::new(vec![
            created(Call::Run(machine, ContainerKind::ServiceContainer), &new),
            observed(Call::Inspect(machine, old), running()),
        ])
    }
    .with_copy(&machine, &old, CopyRotation::In);

    let (outcome, warnings) =
        execute_reported(&plan, &[machine], &client, &CancellationToken::new()).await;

    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    assert_eq!(client.rotation(&old), Some(CopyRotation::Held(rival)));
    assert_eq!(client.moves(), [Move::To(new, CopyRotation::In)]);
    assert_eq!(
        warnings,
        [left_running(
            &old,
            "machine-1",
            "the copy is held by rival, not in as expected"
        )],
        "a RotationMismatch is no Machine being away"
    );
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn a_cancel_mid_cleanup_reports_each_copy_left_running() {
    let (first, second) = (machine('1'), machine('2'));
    let (one, two) = (container('a'), container('b'));
    let (new_one, new_two) = (container('c'), container('d'));
    let plan = vec![
        global_replacement(&first, &one, UpdateOrder::StartFirst),
        global_replacement(&second, &two, UpdateOrder::StartFirst),
    ];
    let cancellation = CancellationToken::new();
    let client = Scripted {
        withheld: BTreeMap::from([(api(), usize::MAX)]),
        cancel_on_move: Some((Move::To(one, CopyRotation::Out), cancellation.clone())),
        ..Scripted::new(vec![
            created(Call::Run(first, ContainerKind::ServiceContainer), &new_one),
            created(Call::Run(second, ContainerKind::ServiceContainer), &new_two),
            observed(Call::Inspect(first, one), running()),
            observed(Call::Inspect(second, two), running()),
        ])
    }
    .with_copy(&first, &one, CopyRotation::In)
    .with_copy(&second, &two, CopyRotation::In);

    let (outcome, warnings) =
        execute_reported(&plan, &[first, second], &client, &cancellation).await;

    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "the new copies serve; the cut-short cleanup is reported per copy: {outcome:?}"
    );
    assert_eq!(
        warnings,
        [
            left_running(&one, "machine-1", "interrupted"),
            left_running(&two, "machine-2", "interrupted"),
        ]
    );
    assert_eq!(client.rotation(&one), Some(CopyRotation::Out));
    assert_eq!(client.rotation(&two), Some(CopyRotation::Out));
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn a_cancel_during_a_stop_first_hold_brings_the_old_copy_back_in() {
    let machine = machine('1');
    let old = container('a');
    let plan = vec![global_replacement(&machine, &old, UpdateOrder::StopFirst)];
    let cancellation = CancellationToken::new();
    let client = Scripted {
        withheld: BTreeMap::from([(api(), usize::MAX)]),
        cancel_on_move: Some((
            Move::To(old, CopyRotation::Held(run_id())),
            cancellation.clone(),
        )),
        ..Scripted::new(vec![observed(Call::Inspect(machine, old), running())])
    }
    .with_copy(&machine, &old, CopyRotation::In);

    let (outcome, warnings) = execute_reported(&plan, &[machine], &client, &cancellation).await;

    assert_eq!(
        serde_json::to_value(outcome.services()).unwrap(),
        serde_json::json!([{"service": "api", "result": "old"}])
    );
    assert_eq!(
        client.rotation(&old),
        Some(CopyRotation::In),
        "the copy this run held serves again"
    );
    assert_eq!(
        client.moves(),
        [
            Move::To(old, CopyRotation::Held(run_id())),
            Move::To(old, CopyRotation::In),
        ]
    );
    assert_eq!(warnings, [left_running(&old, "machine-1", "interrupted")]);
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn an_unconfirmed_stop_first_hold_brings_the_old_copy_back_in() {
    let machine = machine('1');
    let old = container('a');
    let plan = vec![global_replacement(&machine, &old, UpdateOrder::StopFirst)];
    let client = Scripted {
        withheld: BTreeMap::from([(api(), usize::MAX)]),
        ..Scripted::new(vec![observed(Call::Inspect(machine, old), running())])
    }
    .with_copy(&machine, &old, CopyRotation::In);

    let (outcome, warnings) =
        execute_reported(&plan, &[machine], &client, &CancellationToken::new()).await;

    assert_eq!(
        serde_json::to_value(outcome.services()).unwrap(),
        serde_json::json!([{"service": "api", "result": "old"}])
    );
    assert_eq!(client.rotation(&old), Some(CopyRotation::In));
    assert_eq!(
        warnings,
        [left_running(
            &old,
            "machine-1",
            "proxy on machine-1 did not confirm"
        )]
    );
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn a_refused_restore_after_an_interrupted_hold_is_reported() {
    let machine = machine('1');
    let old = container('a');
    let plan = vec![global_replacement(&machine, &old, UpdateOrder::StopFirst)];
    let cancellation = CancellationToken::new();
    let client = Scripted {
        withheld: BTreeMap::from([(api(), usize::MAX)]),
        cancel_on_move: Some((
            Move::To(old, CopyRotation::Held(run_id())),
            cancellation.clone(),
        )),
        moved: Mutex::new(BTreeMap::from([((old, Ask::In), CopyRotation::Out)])),
        ..Scripted::new(vec![observed(Call::Inspect(machine, old), running())])
    }
    .with_copy(&machine, &old, CopyRotation::In);

    let (_, warnings) = execute_reported(&plan, &[machine], &client, &cancellation).await;

    assert_eq!(client.rotation(&old), Some(CopyRotation::Out));
    assert_eq!(
        warnings,
        [left_running(
            &old,
            "machine-1",
            "interrupted, and it could not go back In: the copy is out, not held by run as expected"
        )]
    );
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn a_groups_outs_go_together_and_its_gones_follow_one_unlisting() {
    let (first, second, proxy) = (machine('1'), machine('2'), machine('3'));
    let (one, two) = (container('a'), container('b'));
    let (new_one, new_two) = (container('c'), container('d'));
    let plan = vec![
        global_replacement(&first, &one, UpdateOrder::StartFirst),
        global_replacement(&second, &two, UpdateOrder::StartFirst),
    ];
    let client = Scripted {
        acks: BTreeMap::from([(proxy, Ack::After(2))]),
        withheld: BTreeMap::from([(api(), 2)]),
        ..Scripted::new(vec![
            created(Call::Run(first, ContainerKind::ServiceContainer), &new_one),
            created(Call::Run(second, ContainerKind::ServiceContainer), &new_two),
            observed(Call::Inspect(first, one), running()),
            observed(Call::Inspect(second, two), running()),
            ok(Call::Remove(first, one)),
            ok(Call::Remove(second, two)),
        ])
    }
    .with_copy(&first, &one, CopyRotation::In)
    .with_copy(&second, &two, CopyRotation::In);

    let outcome = execute_with(&plan, &client, &CancellationToken::new()).await;

    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    assert_eq!(
        client.moves(),
        [
            Move::To(new_one, CopyRotation::In),
            Move::To(new_two, CopyRotation::In),
            Move::To(one, CopyRotation::Out),
            Move::To(two, CopyRotation::Out),
            Move::Gone(one),
            Move::Gone(two),
        ]
    );
    let every = |applied, listed: &dyn Fn(&BTreeSet<ContainerId>) -> bool| {
        client
            .routes_at(&applied)
            .values()
            .all(|route| route.as_ref().is_some_and(listed))
    };
    assert!(
        every(Move::To(one, CopyRotation::Out), &|route| route
            .contains(&new_one)
            && route.contains(&new_two)),
        "old copies retire only once every proxy lists every new copy"
    );
    assert!(
        every(Move::Gone(one), &|route| !route.contains(&one)
            && !route.contains(&two)),
        "the group's copies are removed only once no proxy lists any of them"
    );
    client.assert_done();
}

/// The Out to the first Server's old copy goes unanswered. The failure names that
/// Server's operation, not the Service's last one on another Server.
#[tokio::test(start_paused = true)]
async fn an_unanswered_out_fails_the_operation_on_the_server_it_went_to() {
    let (first, second) = (machine('1'), machine('2'));
    let (one, two) = (container('a'), container('b'));
    let (new_one, new_two) = (container('c'), container('d'));
    let plan = vec![
        global_replacement(&first, &one, UpdateOrder::StartFirst),
        global_replacement(&second, &two, UpdateOrder::StartFirst),
    ];
    let client = Scripted {
        unanswered_out: BTreeSet::from([one]),
        ..Scripted::new(vec![
            created(Call::Run(first, ContainerKind::ServiceContainer), &new_one),
            created(Call::Run(second, ContainerKind::ServiceContainer), &new_two),
            observed(Call::Inspect(first, one), running()),
            observed(Call::Inspect(second, two), running()),
            ok(Call::Remove(second, two)),
        ])
    }
    .with_copy(&first, &one, CopyRotation::In)
    .with_copy(&second, &two, CopyRotation::In);

    let outcome = execute_with(&plan, &client, &CancellationToken::new()).await;

    let DeployOutcome::Failed {
        failed:
            FailedOperation::Operation {
                operation,
                error:
                    ExecutionError::Machine {
                        action: MachineAction::StopContainer,
                        ..
                    },
            },
        ..
    } = &outcome
    else {
        panic!("an unanswered Out fails its stop: {outcome:?}");
    };
    assert_eq!(operation.machine_id(), first, "{outcome:?}");
}

#[tokio::test(start_paused = true)]
async fn a_slow_retirement_does_not_hold_up_another_services_flip() {
    let machine = machine('1');
    let (old, new, other) = (container('a'), container('b'), container('c'));
    let plan = vec![
        global_replacement(&machine, &old, UpdateOrder::StartFirst),
        web_run(&machine),
    ];
    let client = Scripted {
        withheld: BTreeMap::from([(api(), usize::MAX)]),
        ..Scripted::new(vec![
            created(Call::Run(machine, ContainerKind::ServiceContainer), &new),
            created(Call::Run(machine, ContainerKind::ServiceContainer), &other),
            observed(Call::Inspect(machine, old), running()),
        ])
    }
    .with_copy(&machine, &old, CopyRotation::In);
    let group = |service: &str, task| crate::deploy::schedule::ServiceGroup {
        role: crate::deploy::GroupRole::Service {
            service: ServiceName::parse(service).unwrap(),
            dependencies: Vec::new(),
            drained: Vec::new(),
            publish: true,
        },
        steps: vec![crate::deploy::schedule::Stage::Serial(task)],
    };
    let started = tokio::time::Instant::now();
    let web_in = async {
        while client.rotation(&other) != Some(CopyRotation::In) {
            tokio::time::sleep(ACK_POLL).await;
        }
        started.elapsed()
    };

    let (outcome, web_in) = tokio::join!(
        execute_groups(&plan, vec![group("api", 0), group("web", 1)], &client),
        web_in
    );

    assert_eq!(
        outcome.services(),
        ended(&[
            ("api", ServiceResult::Unconfirmed),
            ("web", ServiceResult::New)
        ]),
        "api's Out was never seen through"
    );
    assert!(
        web_in < ACK_WAIT && started.elapsed() >= ACK_WAIT,
        "web went In at {web_in:?}, while api's retirement waited {:?}",
        started.elapsed()
    );
    assert_eq!(client.rotation(&old), Some(CopyRotation::Out));
    client.assert_done();
}

#[tokio::test]
async fn global_with_no_matching_machine_keeps_last_copy_serving() {
    let machine = machine('1');
    let last = container('a');
    let plan = vec![DeployOperation::RemoveContainer {
        machine_id: machine,
        container_id: last,
        purpose: ployz_core::RemoveContainerPurpose::Rollout,
        anonymous_volumes: ployz_core::AnonymousVolumes::keep(),
    }];
    let client = Scripted::new(vec![observed(Call::Inspect(machine, last), running())]).with_copy(
        &machine,
        &last,
        CopyRotation::In,
    );

    let (outcome, warnings) =
        execute_reported(&plan, &[machine], &client, &CancellationToken::new()).await;

    assert!(
        matches!(
            &outcome,
            DeployOutcome::Failed {
                failed: FailedOperation::Operation {
                    error: ExecutionError::Machine {
                        action: MachineAction::RemoveContainer,
                        error,
                    },
                    ..
                },
                ..
            } if error.code == RpcErrorCode::Conflict
        ),
        "{outcome:?}"
    );
    assert!(client.moves().is_empty(), "{:?}", client.moves());
    assert_eq!(client.rotation(&last), Some(CopyRotation::In));
    assert_eq!(
        warnings,
        [left_running(
            &last,
            "machine-1",
            "no other In copy is routed by every live proxy"
        )]
    );
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn a_cancelled_stop_first_stops_the_new_copy_before_the_old_copy_returns() {
    let machine = machine('1');
    let (old, new) = (container('a'), container('b'));
    let plan = vec![global_replacement(&machine, &old, UpdateOrder::StopFirst)];
    let cancellation = CancellationToken::new();
    let client = Scripted {
        read_latency: true,
        cancel_on_move: Some((Move::To(new, CopyRotation::In), cancellation.clone())),
        ..Scripted::new(vec![
            observed(Call::Inspect(machine, old), running()),
            ok(Call::Stop(machine, old)),
            created(Call::Run(machine, ContainerKind::ServiceContainer), &new),
            ok(Call::Stop(machine, new)),
            ok(Call::Restart(machine, old)),
            ok(Call::Remove(machine, new)),
        ])
    }
    .with_copy(&machine, &old, CopyRotation::In);

    let (outcome, _) = execute_reported(&plan, &[machine], &client, &cancellation).await;

    assert!(
        matches!(outcome, DeployOutcome::Failed { .. }),
        "{outcome:?}"
    );
    assert_eq!(
        client.moves(),
        [
            Move::To(old, CopyRotation::Held(run_id())),
            Move::To(new, CopyRotation::In),
            Move::To(new, CopyRotation::Held(run_id())),
            Move::To(old, CopyRotation::In),
            Move::To(new, CopyRotation::Out),
            Move::Gone(new),
        ],
        "the new copy stops before the old copy runs again, so one copy writes the Volume"
    );
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn a_stop_first_hold_hands_the_old_copy_to_the_new_slot_and_its_stops_name_the_run() {
    let machine = machine('1');
    let (old, new) = (container('a'), container('b'));
    let plan = vec![global_replacement(&machine, &old, UpdateOrder::StopFirst)];
    let cancellation = CancellationToken::new();
    let client = Scripted {
        read_latency: true,
        cancel_on_move: Some((Move::To(new, CopyRotation::In), cancellation.clone())),
        ..Scripted::new(vec![
            observed(Call::Inspect(machine, old), running()),
            ok(Call::Stop(machine, old)),
            created(Call::Run(machine, ContainerKind::ServiceContainer), &new),
            ok(Call::Stop(machine, new)),
            ok(Call::Restart(machine, old)),
            ok(Call::Remove(machine, new)),
        ])
    }
    .with_copy(&machine, &old, CopyRotation::In);

    execute_reported(&plan, &[machine], &client, &cancellation).await;

    let slot = client.slots.lock().unwrap().first().cloned();
    assert!(slot.is_some(), "the new copy was made in a slot");
    assert_eq!(
        *client.hand_offs.lock().unwrap(),
        [(old, slot), (new, None)]
    );
    assert_eq!(
        *client.stop_runs.lock().unwrap(),
        [(old, Some(run_id())), (new, Some(run_id()))]
    );
    client.assert_done();
}

fn stopped_partway(dead: &DeploymentLogId, steps: Vec<Step>) -> Scripted {
    let machine = machine('1');
    let (old, unrouted) = (container('a'), container('c'));
    let client = Scripted::new(steps)
        .with_copy(&machine, &old, CopyRotation::Held(dead.clone()))
        .with_copy(&machine, &unrouted, CopyRotation::Pending)
        .with_deploy(&unrouted, dead)
        .with_handoff(&old, dead);
    client.record(old, |copy| copy.stopped = true);
    client
}

fn new_image_plan(client: &Scripted) -> crate::deploy::DeployPlan {
    let mut requested = spec(None, None, None);
    requested.container.image = "alpine:new".into();
    let intent = crate::deploy::DeployIntent::apply_one(
        test_namespace(),
        serde_json::from_value(serde_json::to_value(&requested).unwrap()).unwrap(),
        crate::deploy::PlanOptions::default(),
    );
    crate::deploy::plan_deploy(&intent, &client.snapshot()).unwrap()
}

async fn deploy_new_image(client: &Scripted) -> DeployOutcome<ExecutionError> {
    super::super::execute_operation_sequence(
        &new_image_plan(client),
        &run_id(),
        client,
        &CancellationToken::new(),
        None,
    )
    .await
}

fn stopped_with(outcome: &DeployOutcome<ExecutionError>) -> String {
    let DeployOutcome::Failed {
        completed,
        failed: FailedOperation::Operation { error, .. },
        ..
    } = outcome
    else {
        panic!("{outcome:?}");
    };
    assert!(completed.is_empty(), "{outcome:?}");
    error.to_string()
}

#[tokio::test]
async fn a_deploy_brings_back_what_a_stopped_deploy_left_and_stops_before_any_step() {
    let dead = DeploymentLogId::parse("dead-run").unwrap();
    let client = stopped_partway(&dead, vec![ok(Call::Restore(machine('1'), dead.clone()))]);

    let outcome = deploy_new_image(&client).await;

    assert_eq!(
        stopped_with(&outcome),
        "api's last deploy stopped partway. Its old version is back. Deploy again."
    );
    assert_eq!(
        outcome.services(),
        ended(&[("api", ServiceResult::NotStarted)])
    );
    assert_eq!(client.rotation(&container('a')), Some(CopyRotation::In));
    client.assert_done();
}

#[tokio::test]
async fn deploying_again_replaces_the_old_version_the_last_deploy_brought_back() {
    let dead = DeploymentLogId::parse("dead-run").unwrap();
    let machine = machine('1');
    let (old, new) = (container('a'), container('b'));
    let client = stopped_partway(&dead, vec![ok(Call::Restore(machine, dead.clone()))]);
    deploy_new_image(&client).await;
    *client.steps.lock().unwrap() = vec![
        created(Call::Run(machine, ContainerKind::ServiceContainer), &new),
        observed(Call::Inspect(machine, old), running()),
        ok(Call::RemoveFenced(machine, old)),
    ]
    .into();

    let outcome = deploy_new_image(&client).await;

    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    assert_eq!(client.rotation(&new), Some(CopyRotation::In));
    client.assert_done();
}

#[tokio::test]
async fn a_deploy_names_the_server_where_it_could_not_bring_back_what_a_stopped_deploy_left() {
    let dead = DeploymentLogId::parse("dead-run").unwrap();
    let client = stopped_partway(
        &dead,
        vec![failed(
            Call::Restore(machine('1'), dead.clone()),
            "the Server restarted",
        )],
    );

    let outcome = deploy_new_image(&client).await;

    assert_eq!(
        stopped_with(&outcome),
        "api's last deploy stopped partway, and its old version couldn't be brought back on machine-1 (the Server restarted). Deploy again."
    );
    client.assert_done();
}

#[tokio::test]
async fn removing_a_service_first_brings_back_what_its_stopped_deploy_left() {
    let dead = DeploymentLogId::parse("dead-run").unwrap();
    let client = stopped_partway(&dead, vec![ok(Call::Restore(machine('1'), dead.clone()))]);

    let outcome = remove_everything(&client).await;

    assert_eq!(
        stopped_with(&outcome),
        "api's last deploy stopped partway. Its old version is back. Deploy again."
    );
    client.assert_done();
}

#[tokio::test]
async fn a_deploy_cancelled_before_it_runs_restores_nothing() {
    let dead = DeploymentLogId::parse("dead-run").unwrap();
    let client = stopped_partway(&dead, Vec::new());
    let cancelled = CancellationToken::new();
    cancelled.cancel();

    let outcome = super::super::execute_operation_sequence(
        &new_image_plan(&client),
        &run_id(),
        &client,
        &cancelled,
        None,
    )
    .await;

    assert_eq!(
        stopped_with(&outcome),
        ExecutionError::Cancelled.to_string()
    );
    assert_eq!(
        client.rotation(&container('a')),
        Some(CopyRotation::Held(dead))
    );
    client.assert_done();
}

#[tokio::test]
async fn a_deploy_stopped_for_several_services_names_each() {
    let dead = DeploymentLogId::parse("dead-run").unwrap();
    let web = QualifiedService::new(test_namespace(), ServiceName::parse("web").unwrap());
    let (machine, old_web) = (machine('1'), container('d'));
    let client = stopped_partway(
        &dead,
        vec![
            ok(Call::Restore(machine, dead.clone())),
            ok(Call::Restore(machine, dead.clone())),
        ],
    )
    .with_copy_at(
        &web,
        &machine,
        &old_web,
        CopyRotation::Held(dead.clone()),
        Gen::FIRST,
    )
    .with_handoff(&old_web, &dead);
    client.record(old_web, |copy| copy.stopped = true);

    let outcome = remove_everything(&client).await;

    assert_eq!(
        stopped_with(&outcome),
        "api's last deploy stopped partway. Its old version is back. web's last deploy stopped partway. Its old version is back. Deploy again."
    );
    client.assert_done();
}

#[tokio::test]
async fn a_deploy_after_the_last_one_switched_to_its_new_copy_restores_nothing() {
    let dead = DeploymentLogId::parse("dead-run").unwrap();
    let machine = machine('1');
    let (old, made, new) = (container('a'), container('c'), container('b'));
    let client = Scripted::new(vec![
        created(Call::Run(machine, ContainerKind::ServiceContainer), &new),
        observed(Call::Inspect(machine, made), running()),
        observed(Call::Inspect(machine, old), exited(0)),
        ok(Call::Remove(machine, old)),
        ok(Call::RemoveFenced(machine, made)),
    ])
    .with_copy(&machine, &old, CopyRotation::Held(dead.clone()))
    .with_copy(&machine, &made, CopyRotation::In)
    .with_deploy(&made, &dead)
    .with_handoff(&old, &dead);
    client.record(old, |copy| {
        copy.stopped = true;
        copy.replaced_by = Some(made);
    });

    let outcome = deploy_new_image(&client).await;

    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    client.assert_done();
}

#[tokio::test]
async fn a_deploy_with_no_copy_a_stopped_deploy_left_restores_nothing() {
    let machine = machine('1');
    let (old, new) = (container('a'), container('b'));
    let client = Scripted::new(vec![
        created(Call::Run(machine, ContainerKind::ServiceContainer), &new),
        observed(Call::Inspect(machine, old), running()),
        ok(Call::RemoveFenced(machine, old)),
    ])
    .with_copy(&machine, &old, CopyRotation::In);

    let outcome = deploy_new_image(&client).await;

    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn a_restored_old_copy_whose_listing_is_unconfirmed_keeps_the_new_copy_stopped() {
    let machine = machine('1');
    let (old, new) = (container('a'), container('b'));
    let plan = vec![global_replacement(&machine, &old, UpdateOrder::StopFirst)];
    let cancellation = CancellationToken::new();
    let client = Scripted {
        read_latency: true,
        cancel_on_move: Some((Move::To(new, CopyRotation::In), cancellation.clone())),
        reads_fail_after: Some(Move::To(old, CopyRotation::In)),
        ..Scripted::new(vec![
            observed(Call::Inspect(machine, old), running()),
            ok(Call::Stop(machine, old)),
            created(Call::Run(machine, ContainerKind::ServiceContainer), &new),
            ok(Call::Stop(machine, new)),
            ok(Call::Restart(machine, old)),
        ])
    }
    .with_copy(&machine, &old, CopyRotation::In);

    let (outcome, warnings) = execute_reported(&plan, &[machine], &client, &cancellation).await;

    assert!(
        matches!(outcome, DeployOutcome::Failed { .. }),
        "{outcome:?}"
    );
    assert_eq!(
        client.moves(),
        [
            Move::To(old, CopyRotation::Held(run_id())),
            Move::To(new, CopyRotation::In),
            Move::To(new, CopyRotation::Held(run_id())),
            Move::To(old, CopyRotation::In),
        ],
        "the old copy may be writing the Volume, so the new copy never starts again"
    );
    assert_eq!(client.rotation(&new), Some(CopyRotation::Held(run_id())));
    assert_eq!(
        warnings,
        [
            unanswered_read(Some("machine-1")),
            left_running(
                &old,
                "machine-1",
                "the Deploy failed, and it could not go back In: read routes failed: the route read failed"
            ),
            left_running(
                &new,
                "machine-1",
                "the Deploy failed, and it could not go back In: its old copy may be serving"
            ),
        ]
    );
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn an_unconfirmed_stop_first_publish_keeps_the_old_copy_stopped() {
    let (machine, lagging) = (machine('1'), machine('2'));
    let (old, new) = (container('a'), container('b'));
    let plan = vec![global_replacement(&machine, &old, UpdateOrder::StopFirst)];
    let client = Scripted {
        acks: BTreeMap::from([(machine, Ack::Never), (lagging, Ack::Never)]),
        ..Scripted::new(vec![
            observed(Call::Inspect(machine, old), running()),
            ok(Call::Stop(machine, old)),
            created(Call::Run(machine, ContainerKind::ServiceContainer), &new),
        ])
    }
    .with_copy(&machine, &old, CopyRotation::In);
    // The lagging proxy never listed the old copy either, so only the new
    // copy's listing waits on it.
    client.record(old, |copy| copy.in_before = false);

    let (outcome, warnings) =
        execute_reported(&plan, &[machine], &client, &CancellationToken::new()).await;

    assert_eq!(
        serde_json::to_value(outcome.services()).unwrap(),
        serde_json::json!([{"service": "api", "result": "unconfirmed"}])
    );
    assert_eq!(client.rotation(&new), Some(CopyRotation::In));
    assert_eq!(
        client.rotation(&old),
        Some(CopyRotation::Held(run_id())),
        "the new copy may serve, so the old copy must not run beside it"
    );
    assert_eq!(
        warnings,
        [left_running(
            &old,
            "machine-1",
            "the Deploy failed, and it could not go back In: its new copy may be serving"
        )]
    );
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn a_stop_failure_after_held_brings_the_old_copy_back_in() {
    let machine = machine('1');
    let old = container('a');
    let plan = vec![global_replacement(&machine, &old, UpdateOrder::StopFirst)];
    let client = Scripted::new(vec![
        observed(Call::Inspect(machine, old), running()),
        failed(Call::Stop(machine, old), "the docker daemon timed out"),
    ])
    .with_copy(&machine, &old, CopyRotation::In);

    let (outcome, warnings) =
        execute_reported(&plan, &[machine], &client, &CancellationToken::new()).await;

    assert!(
        matches!(outcome, DeployOutcome::Failed { .. }),
        "{outcome:?}"
    );
    assert_eq!(client.rotation(&old), Some(CopyRotation::In));
    assert_eq!(
        client.moves(),
        [
            Move::To(old, CopyRotation::Held(run_id())),
            Move::To(old, CopyRotation::In),
        ]
    );
    assert_eq!(
        warnings,
        [left_running(
            &old,
            "machine-1",
            "the docker daemon timed out"
        )]
    );
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn an_unanswered_held_ask_that_landed_goes_on_with_the_stop() {
    let machine = machine('1');
    let (old, new) = (container('a'), container('b'));
    let plan = vec![global_replacement(&machine, &old, UpdateOrder::StopFirst)];
    let client = Scripted {
        unanswered_held: BTreeSet::from([old]),
        ..Scripted::new(vec![
            observed(Call::Inspect(machine, old), running()),
            observed(Call::Inspect(machine, old), running()),
            ok(Call::Stop(machine, old)),
            created(Call::Run(machine, ContainerKind::ServiceContainer), &new),
            observed(Call::Inspect(machine, old), exited(0)),
            ok(Call::Remove(machine, old)),
        ])
    }
    .with_copy(&machine, &old, CopyRotation::In);

    let outcome = execute_with(&plan, &client, &CancellationToken::new()).await;

    assert_eq!(outcome.services(), ended(&[("api", ServiceResult::New)]));
    assert_eq!(client.rotation(&new), Some(CopyRotation::In));
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn a_route_read_error_after_held_brings_the_old_copy_back_in() {
    let machine = machine('1');
    let old = container('a');
    let plan = vec![global_replacement(&machine, &old, UpdateOrder::StopFirst)];
    let client = Scripted {
        failed_route_reads: Mutex::new(1),
        ..Scripted::new(vec![observed(Call::Inspect(machine, old), running())])
    }
    .with_copy(&machine, &old, CopyRotation::In);

    let (outcome, warnings) =
        execute_reported(&plan, &[machine], &client, &CancellationToken::new()).await;

    assert!(
        matches!(outcome, DeployOutcome::Failed { .. }),
        "{outcome:?}"
    );
    assert_eq!(client.rotation(&old), Some(CopyRotation::In));
    assert_eq!(
        warnings,
        [left_running(&old, "machine-1", "the route query failed")]
    );
    client.assert_done();
}

#[tokio::test]
async fn a_failed_restore_after_publication_is_reported() {
    let machine = machine('1');
    let (old, new) = (container('a'), container('b'));
    let plan = vec![global_replacement(&machine, &old, UpdateOrder::StopFirst)];
    let client = Scripted {
        unhealthy_in: BTreeMap::from([(
            new,
            HealthVerdict::Failed {
                observation: unhealthy(),
                last_check: None,
                oom_killed: false,
                last_exit_code: None,
                departing: None,
            },
        )]),
        ..Scripted::new(vec![
            observed(Call::Inspect(machine, old), running()),
            ok(Call::Stop(machine, old)),
            created(Call::Run(machine, ContainerKind::ServiceContainer), &new),
            ok(Call::Discard(machine, new)),
            failed(
                Call::Restart(machine, old),
                "the old copy could not be restored",
            ),
        ])
    }
    .with_copy(&machine, &old, CopyRotation::In);

    let (_, warnings) =
        execute_reported(&plan, &[machine], &client, &CancellationToken::new()).await;

    assert_eq!(client.rotation(&old), Some(CopyRotation::Held(run_id())));
    assert_eq!(client.rotation(&new), None);
    let [warning] = warnings.as_slice() else {
        panic!("one warning: {warnings:?}");
    };
    assert!(
        warning.contains("could not go back In")
            && warning.contains("the old copy could not be restored"),
        "{warning}"
    );
    client.assert_done();
}

#[tokio::test]
async fn a_failed_group_restores_a_copy_held_to_free_host_ports() {
    let machine = machine('1');
    let (old, sibling, new) = (container('a'), container('e'), container('b'));
    let plan = vec![
        global_replacement(&machine, &old, UpdateOrder::StartFirst),
        DeployOperation::StopContainer {
            machine_id: machine,
            container_id: sibling,
            purpose: ployz_core::StopContainerPurpose::FreeHostPorts,
        },
    ];
    let client = Scripted {
        unhealthy_in: BTreeMap::from([(
            new,
            HealthVerdict::Failed {
                observation: unhealthy(),
                last_check: None,
                oom_killed: false,
                last_exit_code: None,
                departing: None,
            },
        )]),
        ..Scripted::new(vec![
            created(Call::Run(machine, ContainerKind::ServiceContainer), &new),
            observed(Call::Inspect(machine, sibling), running()),
            ok(Call::Stop(machine, sibling)),
            ok(Call::Discard(machine, new)),
            ok(Call::Restart(machine, sibling)),
        ])
    }
    .with_copy(&machine, &old, CopyRotation::In)
    .with_copy(&machine, &sibling, CopyRotation::In);

    let outcome = execute_groups(&plan, crate::deploy::planning::test_groups(&plan), &client).await;

    assert!(
        matches!(outcome, DeployOutcome::Failed { .. }),
        "{outcome:?}"
    );
    assert_eq!(client.rotation(&sibling), Some(CopyRotation::In));
    client.assert_done();
}

#[tokio::test]
async fn new_copies_carry_the_run_label_the_dependency_wait_selects_by() {
    let machine = machine('1');
    let new = container('a');
    let plan = vec![run(&machine, spec(None, None, None), true)];
    let client = Scripted::new(vec![created(
        Call::Run(machine, ContainerKind::ServiceContainer),
        &new,
    )]);
    execute_with(&plan, &client, &CancellationToken::new()).await;
    client.assert_done();
    assert_eq!(*client.deploys.lock().unwrap(), vec![Some(run_id())]);
}

#[tokio::test(start_paused = true)]
async fn an_unconfirmed_unlisting_leaves_every_old_copy_of_the_group_running() {
    let (first, second) = (machine('1'), machine('2'));
    let (one, two) = (container('a'), container('b'));
    let (new_one, new_two) = (container('c'), container('d'));
    let plan = vec![
        global_replacement(&first, &one, UpdateOrder::StartFirst),
        global_replacement(&second, &two, UpdateOrder::StartFirst),
    ];
    let client = Scripted {
        withheld: BTreeMap::from([(api(), usize::MAX)]),
        ..Scripted::new(vec![
            created(Call::Run(first, ContainerKind::ServiceContainer), &new_one),
            created(Call::Run(second, ContainerKind::ServiceContainer), &new_two),
            observed(Call::Inspect(first, one), running()),
            observed(Call::Inspect(second, two), running()),
        ])
    }
    .with_copy(&first, &one, CopyRotation::In)
    .with_copy(&second, &two, CopyRotation::In);

    let plan = crate::deploy::DeployPlan::for_execution_test(plan, test_namespace())
        .with_machine_names(&[first, second]);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let cancel = CancellationToken::new();
    let id = run_id();
    let (acknowledge, commit) = tokio::sync::oneshot::channel();
    let mut acknowledge = Some(acknowledge);
    let work = super::super::execute_with_switch_commit(
        &plan,
        &id,
        &client,
        &cancel,
        Some(tx),
        Some(commit),
        crate::deploy::pipeline::CensusTail::default(),
        super::super::test_start(),
    );
    tokio::pin!(work);
    let unlisting_deadline = tokio::time::Instant::now() + crate::deploy::cleanup::ACK_WAIT;
    let mut switched = false;
    let mut warnings = Vec::new();
    let mut observe = |event| match event {
        DeployEvent::Progress {
            live_at: Some(_), ..
        } => {
            assert!(tokio::time::Instant::now() < unlisting_deadline);
            assert_eq!(client.rotation(&new_one), Some(CopyRotation::In));
            assert_eq!(client.rotation(&new_two), Some(CopyRotation::In));
            assert_eq!(client.rotation(&one), Some(CopyRotation::In));
            assert_eq!(client.rotation(&two), Some(CopyRotation::In));
            acknowledge
                .take()
                .unwrap()
                .send(crate::deploy::SwitchDecision::Committed)
                .unwrap();
            switched = true;
        }
        DeployEvent::Warning { warning } => warnings.push(warning.to_string()),
        DeployEvent::Outcome { .. } => {
            assert!(switched, "unlisting must not gate the switch event");
        }
        DeployEvent::Progress { live_at: None, .. }
        | DeployEvent::Retired { .. }
        | DeployEvent::ImagesPruned { .. }
        | DeployEvent::Step { .. } => {}
    };
    let outcome = loop {
        tokio::select! {
            biased;
            event = rx.recv() => match event {
                Some(event) => observe(event),
                None => break work.await,
            },
            outcome = &mut work => {
                while let Ok(event) = rx.try_recv() {
                    observe(event);
                }
                break outcome;
            }
        }
    };
    assert!(switched, "unlisting must not gate the switch event");

    assert!(
        !matches!(outcome, DeployOutcome::Success { .. }),
        "an unconfirmed Out is no success: {outcome:?}"
    );
    assert_eq!(client.rotation(&one), Some(CopyRotation::Out));
    assert_eq!(
        client.rotation(&two),
        Some(CopyRotation::Out),
        "the group's Outs go together"
    );
    assert_eq!(
        warnings,
        [
            left_running(
                &one,
                "machine-1",
                "proxy on machine-1, machine-2 did not confirm"
            ),
            left_running(
                &two,
                "machine-2",
                "proxy on machine-1, machine-2 did not confirm"
            ),
        ]
    );
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn a_failed_route_read_after_the_outs_leaves_every_old_copy_of_the_group_running() {
    let (first, second) = (machine('1'), machine('2'));
    let (one, two) = (container('a'), container('b'));
    let (new_one, new_two) = (container('c'), container('d'));
    let plan = vec![
        global_replacement(&first, &one, UpdateOrder::StartFirst),
        global_replacement(&second, &two, UpdateOrder::StartFirst),
    ];
    let client = Scripted {
        reads_fail_after: Some(Move::To(one, CopyRotation::Out)),
        ..Scripted::new(vec![
            created(Call::Run(first, ContainerKind::ServiceContainer), &new_one),
            created(Call::Run(second, ContainerKind::ServiceContainer), &new_two),
            observed(Call::Inspect(first, one), running()),
            observed(Call::Inspect(second, two), running()),
        ])
    }
    .with_copy(&first, &one, CopyRotation::In)
    .with_copy(&second, &two, CopyRotation::In);

    let (outcome, warnings) =
        execute_reported(&plan, &[first, second], &client, &CancellationToken::new()).await;

    assert!(
        !matches!(outcome, DeployOutcome::Success { .. }),
        "an unconfirmed Out is no success: {outcome:?}"
    );
    assert_eq!(client.rotation(&one), Some(CopyRotation::Out));
    assert_eq!(
        client.rotation(&two),
        Some(CopyRotation::Out),
        "no copy is removed while its unlisting could not be read"
    );
    assert_eq!(
        warnings,
        [
            unanswered_read(None),
            left_running(
                &one,
                "machine-1",
                "the routes could not be read through the Machine this Deploy connects to: the route read failed",
            ),
            left_running(
                &two,
                "machine-2",
                "the routes could not be read through the Machine this Deploy connects to: the route read failed",
            ),
        ]
    );
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn a_cut_off_owner_leaves_only_its_own_old_copy_of_the_group_running() {
    let (first, second) = (machine('1'), machine('2'));
    let (one, two) = (container('a'), container('b'));
    let (new_one, new_two) = (container('c'), container('d'));
    let plan = vec![
        global_replacement(&first, &one, UpdateOrder::StartFirst),
        global_replacement(&second, &two, UpdateOrder::StartFirst),
    ];
    let client = Scripted {
        cut_off_after: Some((Move::To(one, CopyRotation::Out), first)),
        ..Scripted::new(vec![
            created(Call::Run(first, ContainerKind::ServiceContainer), &new_one),
            created(Call::Run(second, ContainerKind::ServiceContainer), &new_two),
            observed(Call::Inspect(first, one), running()),
            observed(Call::Inspect(second, two), running()),
            Step(
                Call::Remove(first, one),
                Reply::Error(RpcError::unanswered_target(
                    RpcErrorCode::Internal,
                    "target Machine RPC timed out".into(),
                )),
            ),
            ok(Call::Remove(second, two)),
        ])
    }
    .with_copy(&first, &one, CopyRotation::In)
    .with_copy(&second, &two, CopyRotation::In);

    let (outcome, warnings) =
        execute_reported(&plan, &[first, second], &client, &CancellationToken::new()).await;

    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "the new copies serve; the cut-off owner keeps its old copy out of traffic: {outcome:?}"
    );
    assert_eq!(
        client.rotation(&two),
        None,
        "the reachable owner's old copy is retired"
    );
    assert_eq!(
        warnings,
        [left_unrouted(&one, "machine-1", "machine-1 did not answer")]
    );
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn a_proxy_that_went_down_mid_replacement_still_has_to_confirm() {
    let (first, second) = (machine('1'), machine('2'));
    let (one, two) = (container('a'), container('b'));
    let (new_one, new_two) = (container('c'), container('d'));
    let plan = vec![
        global_replacement(&first, &one, UpdateOrder::StartFirst),
        global_replacement(&second, &two, UpdateOrder::StartFirst),
    ];
    let client = Scripted {
        down_after: Some((Move::To(one, CopyRotation::Out), first)),
        ..Scripted::new(vec![
            created(Call::Run(first, ContainerKind::ServiceContainer), &new_one),
            created(Call::Run(second, ContainerKind::ServiceContainer), &new_two),
            observed(Call::Inspect(first, one), running()),
            observed(Call::Inspect(second, two), running()),
        ])
    }
    .with_copy(&first, &one, CopyRotation::In)
    .with_copy(&second, &two, CopyRotation::In);

    let (outcome, _) =
        execute_reported(&plan, &[first, second], &client, &CancellationToken::new()).await;

    let DeployOutcome::Failed {
        failed, unexecuted, ..
    } = &outcome
    else {
        panic!("{outcome:?}");
    };
    assert!(
        format!("{failed:?}").contains("proxy on machine-1 did not confirm"),
        "{failed:?}"
    );
    assert_eq!(unexecuted.len(), 1, "{unexecuted:?}");
    assert_eq!(
        client.moves(),
        [
            Move::To(new_one, CopyRotation::In),
            Move::To(new_two, CopyRotation::In),
            Move::To(one, CopyRotation::Out),
            Move::To(two, CopyRotation::Out),
        ],
        "no old copy goes while machine-1's proxy has not confirmed"
    );
    client.assert_done();
}

#[test]
fn an_unavailable_answer_is_a_reply_and_only_an_unanswered_target_is_not() {
    use super::super::report::{Left, removal_unanswered};
    let answered = RpcError::unavailable("Docker is not available");
    let silent = RpcError::unanswered_target(
        RpcErrorCode::Unavailable,
        "target Machine RPC timed out".into(),
    );
    assert!(!removal_unanswered(&Left::Failed(answered.clone())));
    assert!(removal_unanswered(&Left::Failed(silent.clone())));
    assert!(removal_unanswered(&Left::NotRestored(
        Box::new(Left::Failed(silent)),
        "refused".into()
    )));
    assert!(!removal_unanswered(&Left::OlderNotRemoved(Box::new(
        Left::Failed(answered)
    ))));
}

#[tokio::test(start_paused = true)]
async fn a_removal_error_the_owner_answered_is_not_named_unanswered() {
    let (first, second) = (machine('1'), machine('2'));
    let (one, two) = (container('a'), container('b'));
    let (new_one, new_two) = (container('c'), container('d'));
    let plan = crate::deploy::DeployPlan::for_execution_test(
        vec![
            global_replacement(&first, &one, UpdateOrder::StartFirst),
            global_replacement(&second, &two, UpdateOrder::StartFirst),
        ],
        test_namespace(),
    )
    .with_machine_names(&[first, second]);
    let client = Scripted::new(vec![
        created(Call::Run(first, ContainerKind::ServiceContainer), &new_one),
        created(Call::Run(second, ContainerKind::ServiceContainer), &new_two),
        observed(Call::Inspect(first, one), running()),
        observed(Call::Inspect(second, two), running()),
        Step(
            Call::Remove(first, one),
            Reply::Error(RpcError::internal("docker is busy")),
        ),
        Step(
            Call::Remove(second, two),
            Reply::Error(RpcError::unanswered_target(
                RpcErrorCode::Internal,
                "target Machine RPC timed out".into(),
            )),
        ),
    ])
    .with_copy(&first, &one, CopyRotation::In)
    .with_copy(&second, &two, CopyRotation::In);

    let (_, warnings) = reported_warnings(&plan, &client, &CancellationToken::new()).await;

    let unanswered: BTreeMap<ContainerId, bool> = warnings
        .iter()
        .filter_map(|warning| {
            let DeployWarning::LeftRunning {
                container_id,
                unanswered,
                ..
            } = warning
            else {
                return None;
            };
            Some((*container_id, *unanswered))
        })
        .collect();
    assert_eq!(
        unanswered,
        BTreeMap::from([(one, false), (two, true)]),
        "{warnings:?}"
    );
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn a_brief_unanswered_route_read_does_not_end_the_group_wait() {
    let (first, second) = (machine('1'), machine('2'));
    let (one, two) = (container('a'), container('b'));
    let (new_one, new_two) = (container('c'), container('d'));
    let plan = vec![
        global_replacement(&first, &one, UpdateOrder::StartFirst),
        global_replacement(&second, &two, UpdateOrder::StartFirst),
    ];
    let client = Scripted {
        blipped_entry_reads: Mutex::new(3),
        ..Scripted::new(vec![
            created(Call::Run(first, ContainerKind::ServiceContainer), &new_one),
            created(Call::Run(second, ContainerKind::ServiceContainer), &new_two),
            observed(Call::Inspect(first, one), running()),
            observed(Call::Inspect(second, two), running()),
            ok(Call::Remove(first, one)),
            ok(Call::Remove(second, two)),
        ])
    }
    .with_copy(&first, &one, CopyRotation::In)
    .with_copy(&second, &two, CopyRotation::In);

    let (outcome, warnings) =
        execute_reported(&plan, &[first, second], &client, &CancellationToken::new()).await;

    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    assert_eq!(client.rotation(&one), None);
    assert_eq!(client.rotation(&two), None);
    assert_eq!(warnings, [unanswered_read(None)]);
    client.assert_done();
}

fn three_new_services(
    machine: &MachineId,
) -> (
    Vec<DeployOperation>,
    Vec<crate::deploy::schedule::ServiceGroup>,
    Vec<Step>,
) {
    let names = ["api", "web", "db"];
    let plan = names
        .iter()
        .map(|name| {
            let mut named = spec(None, None, None);
            named.name = ServiceName::parse(*name).unwrap();
            run(machine, named, true)
        })
        .collect();
    let groups = names
        .iter()
        .enumerate()
        .map(|(task, name)| crate::deploy::schedule::ServiceGroup {
            role: crate::deploy::GroupRole::Service {
                service: ServiceName::parse(*name).unwrap(),
                dependencies: Vec::new(),
                drained: Vec::new(),
                publish: true,
            },
            steps: vec![crate::deploy::schedule::Stage::Parallel(vec![task])],
        })
        .collect();
    let steps = ['a', 'b', 'c']
        .map(|id| {
            created(
                Call::Run(*machine, ContainerKind::ServiceContainer),
                &container(id),
            )
        })
        .into();
    (plan, groups, steps)
}

#[tokio::test(start_paused = true)]
async fn an_entry_read_that_times_out_once_costs_its_waiters_a_round_not_their_services() {
    let machine = machine('1');
    let (plan, groups, steps) = three_new_services(&machine);
    let client = Scripted {
        timed_out_entry_reads: Mutex::new(1),
        entry: Some(machine),
        ..Scripted::new(steps)
    };

    let (outcome, warnings) = execute_groups_reported(&plan, groups, &[machine], &client).await;

    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    assert_eq!(
        outcome.services(),
        ended(&[
            ("api", ServiceResult::New),
            ("web", ServiceResult::New),
            ("db", ServiceResult::New),
        ])
    );
    assert_eq!(warnings, [unanswered_read(Some("machine-1"))]);
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn an_entry_that_restarts_through_one_route_read_warns_once_and_the_deploy_succeeds() {
    let machine = machine('1');
    let (plan, groups, steps) = three_new_services(&machine);
    let client = Scripted {
        unavailable_entry_reads: Mutex::new(1),
        entry: Some(machine),
        ..Scripted::new(steps)
    };

    let (outcome, warnings) = execute_groups_reported(&plan, groups, &[machine], &client).await;

    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    assert_eq!(warnings, [unanswered_read(Some("machine-1"))]);
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn a_rename_removes_the_last_copy_left_under_the_old_name() {
    use crate::deploy::{GroupRole, ServiceGroup, Stage};

    let machine = machine('1');
    let (old, new) = (container('a'), container('b'));
    // The old copy runs under the spec's default name; the rollout renamed the Service.
    let renamed = ServiceName::parse("renamed").unwrap();
    let mut renamed_spec = spec(None, None, None);
    renamed_spec.name = renamed.clone();
    let plan = vec![
        run(&machine, renamed_spec, true),
        DeployOperation::RemoveContainer {
            machine_id: machine,
            container_id: old,
            purpose: ployz_core::RemoveContainerPurpose::Rollout,
            anonymous_volumes: ployz_core::AnonymousVolumes::keep(),
        },
    ];
    let groups = vec![
        ServiceGroup {
            role: GroupRole::Service {
                service: renamed.clone(),
                dependencies: Vec::new(),
                drained: Vec::new(),
                publish: true,
            },
            steps: vec![Stage::Parallel(vec![0])],
        },
        ServiceGroup {
            role: GroupRole::Removals(renamed),
            steps: vec![Stage::Serial(1)],
        },
    ];
    let client = Scripted::new(vec![
        created(Call::Run(machine, ContainerKind::ServiceContainer), &new),
        observed(Call::Inspect(machine, old), running()),
        ok(Call::Remove(machine, old)),
    ])
    .with_copy(&machine, &old, CopyRotation::In);

    let (outcome, _) = execute_groups_reported(&plan, groups, &[machine], &client).await;

    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn an_entry_restart_warns_once_though_the_entry_reads_for_itself_and_as_an_owner() {
    use crate::deploy::{GroupRole, ServiceGroup, Stage};

    let machine = machine('1');
    let (old, new) = (container('a'), container('b'));
    let web = ServiceName::parse("web").unwrap();
    let mut web_spec = spec(None, None, None);
    web_spec.name = web.clone();
    let plan = vec![
        run(&machine, web_spec, true),
        DeployOperation::RemoveContainer {
            machine_id: machine,
            container_id: old,
            purpose: ployz_core::RemoveContainerPurpose::Retire,
            anonymous_volumes: ployz_core::AnonymousVolumes::keep(),
        },
    ];
    let groups = vec![
        ServiceGroup {
            role: GroupRole::Service {
                service: web,
                dependencies: Vec::new(),
                drained: Vec::new(),
                publish: true,
            },
            steps: vec![Stage::Parallel(vec![0])],
        },
        ServiceGroup {
            role: GroupRole::Removals(ServiceName::parse("api").unwrap()),
            steps: vec![Stage::Serial(1)],
        },
    ];
    let client = Scripted {
        unavailable_entry_reads: Mutex::new(2),
        entry: Some(machine),
        ..Scripted::new(vec![
            observed(Call::Inspect(machine, old), running()),
            created(Call::Run(machine, ContainerKind::ServiceContainer), &new),
            ok(Call::Remove(machine, old)),
        ])
    }
    .with_copy(&machine, &old, CopyRotation::In);

    let (outcome, warnings) = execute_groups_reported(&plan, groups, &[machine], &client).await;

    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    assert_eq!(warnings, [unanswered_read(Some("machine-1"))]);
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn an_entry_that_stays_unavailable_fails_the_route_wait_after_the_unanswered_window() {
    let machine = machine('1');
    let plan = vec![run(&machine, spec(None, None, None), true)];
    let client = Scripted {
        unavailable_entry_reads: Mutex::new(usize::MAX),
        ..Scripted::new(vec![
            created(
                Call::Run(machine, ContainerKind::ServiceContainer),
                &container('a'),
            ),
            ok(Call::Remove(machine, container('a'))),
        ])
    };
    let started = tokio::time::Instant::now();

    let (outcome, warnings) =
        execute_reported(&plan, &[machine], &client, &CancellationToken::new()).await;

    let DeployOutcome::Failed {
        failed:
            FailedOperation::Operation {
                error: ExecutionError::Machine { action, error },
                ..
            },
        ..
    } = &outcome
    else {
        panic!("{outcome:?}");
    };
    assert_eq!(*action, MachineAction::ReadRoutes);
    assert_eq!(error.message, "the entry Machine is restarting");
    let window = crate::deploy::cleanup::UNANSWERED_READS_FOR;
    let elapsed = started.elapsed();
    assert!(
        window <= elapsed && elapsed <= window + crate::deploy::cleanup::ACK_POLL,
        "{elapsed:?}"
    );
    assert_eq!(warnings, [unanswered_read(None)]);
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn entry_reads_that_keep_timing_out_fail_the_wait_with_the_read_error() {
    let machine = machine('1');
    let plan = vec![run(&machine, spec(None, None, None), true)];
    let client = Scripted {
        timed_out_entry_reads: Mutex::new(usize::MAX),
        ..Scripted::new(vec![
            created(
                Call::Run(machine, ContainerKind::ServiceContainer),
                &container('a'),
            ),
            ok(Call::Remove(machine, container('a'))),
        ])
    };
    let started = tokio::time::Instant::now();

    let (outcome, warnings) =
        execute_reported(&plan, &[machine], &client, &CancellationToken::new()).await;

    let DeployOutcome::Failed {
        failed:
            FailedOperation::Operation {
                error: ExecutionError::Machine { action, error },
                ..
            },
        ..
    } = &outcome
    else {
        panic!("{outcome:?}");
    };
    assert_eq!(*action, MachineAction::ReadRoutes);
    assert_eq!(error.message, "target Machine RPC timed out");
    assert!(
        started.elapsed() >= crate::deploy::cleanup::UNANSWERED_READS_FOR,
        "{:?}",
        started.elapsed()
    );
    assert_eq!(warnings, [unanswered_read(None)]);
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn an_add_only_repair_on_one_machine_keeps_every_other_copy_where_it_was() {
    let (repaired, other) = (machine('1'), machine('2'));
    let (out, serving, new) = (container('a'), container('b'), container('c'));
    let mut service = spec(None, None, None);
    service.mode = ployz_core::ServiceMode::Global;
    let plan = vec![run(&repaired, service, true)];
    let client = Scripted::new(vec![created(
        Call::Run(repaired, ContainerKind::ServiceContainer),
        &new,
    )])
    .with_copy(&repaired, &out, CopyRotation::Out)
    .with_copy(&other, &serving, CopyRotation::In)
    .routing(&api());

    let outcome = execute_with(&plan, &client, &CancellationToken::new()).await;

    assert_eq!(outcome.services(), ended(&[("api", ServiceResult::New)]));
    assert_eq!(
        client.brought_in(),
        [new],
        "the repair sends In for its own copy only"
    );
    assert_eq!(client.rotation(&out), Some(CopyRotation::Out));
    assert_eq!(client.rotation(&serving), Some(CopyRotation::In));
    let listed = client.listed.lock().unwrap().clone();
    assert!(!listed.is_empty());
    assert!(
        listed
            .iter()
            .flat_map(BTreeMap::values)
            .flatten()
            .all(|route| !route.contains(&out) && route.contains(&serving)),
        "no proxy routes the Out copy or drops the other Machine's copy: {listed:?}"
    );
    for (proxy, route) in client.routes(&api(), false) {
        assert_eq!(route, Some(BTreeSet::from([serving, new])), "{proxy}");
    }
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn only_the_machine_that_did_not_answer_is_named_away() {
    let [first, second, third] = [machine('1'), machine('2'), machine('3')];
    let olds = [container('a'), container('b'), container('e')];
    let news = [container('c'), container('d'), container('f')];
    let [one, two, three] = olds;
    let plan = [first, second, third]
        .iter()
        .zip(&olds)
        .map(|(owner, old)| global_replacement(owner, old, UpdateOrder::StartFirst))
        .collect::<Vec<_>>();
    let mut steps = [first, second, third]
        .iter()
        .zip(&news)
        .map(|(owner, new)| created(Call::Run(*owner, ContainerKind::ServiceContainer), new))
        .collect::<Vec<_>>();
    steps.extend([
        observed(Call::Inspect(first, one), running()),
        observed(Call::Inspect(second, two), running()),
    ]);
    // Machine-3 is cut off, so every inspect of its copy goes unanswered.
    steps.extend(
        std::iter::repeat_with(|| {
            failed_unanswered(Call::Inspect(third, three), "no route to machine-3")
        })
        .take(1000),
    );
    let client = Scripted {
        reads_fail_after: Some(Move::To(one, CopyRotation::Out)),
        ..Scripted::new(steps)
    }
    .with_copy(&first, &one, CopyRotation::In)
    .with_copy(&second, &two, CopyRotation::In)
    .with_copy(&third, &three, CopyRotation::In);

    let (_, warnings) = execute_reported(
        &plan,
        &[first, second, third],
        &client,
        &CancellationToken::new(),
    )
    .await;

    assert_eq!(
        warnings,
        [
            left_running(&olds[2], "machine-3", "machine-3 did not answer"),
            mixed_after_return("machine-3"),
            unanswered_read(None),
            left_running(
                &olds[0],
                "machine-1",
                "the routes could not be read through the Machine this Deploy connects to: the route read failed",
            ),
            left_running(
                &olds[1],
                "machine-2",
                "the routes could not be read through the Machine this Deploy connects to: the route read failed",
            ),
        ],
        "the route read failed on no Machine the run can name"
    );
}

#[tokio::test(start_paused = true)]
async fn an_old_copys_owner_sees_the_new_copies_listed_before_its_out() {
    let (first, second) = (machine('1'), machine('2'));
    let (one, two) = (container('a'), container('b'));
    let (new_one, new_two) = (container('c'), container('d'));
    let plan = vec![
        global_replacement(&first, &one, UpdateOrder::StartFirst),
        global_replacement(&second, &two, UpdateOrder::StartFirst),
    ];
    let client = Scripted {
        lagging: Mutex::new(BTreeMap::from([(second, 3)])),
        ..Scripted::new(vec![
            created(Call::Run(first, ContainerKind::ServiceContainer), &new_one),
            created(Call::Run(second, ContainerKind::ServiceContainer), &new_two),
            observed(Call::Inspect(first, one), running()),
            observed(Call::Inspect(second, two), running()),
            ok(Call::Remove(first, one)),
            ok(Call::Remove(second, two)),
        ])
    }
    .with_copy(&first, &one, CopyRotation::In)
    .with_copy(&second, &two, CopyRotation::In);

    let (outcome, warnings) =
        execute_reported(&plan, &[first, second], &client, &CancellationToken::new()).await;

    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(client.rotation(&two), None, "the old copy retired");
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn a_moved_copys_owner_sees_the_new_copies_listed_before_its_out() {
    let (first, second, third) = (machine('1'), machine('2'), machine('3'));
    let (one, two) = (container('a'), container('b'));
    let (new_one, new_two) = (container('c'), container('d'));
    let run = DeployOperation::RunContainer {
        machine_id: third,
        spec: spec(None, None, None),
        skip_health_monitor: true,
    };
    let removal = |machine_id, container_id| DeployOperation::RemoveContainer {
        machine_id,
        container_id,
        purpose: ployz_core::RemoveContainerPurpose::Rollout,
        anonymous_volumes: ployz_core::AnonymousVolumes::keep(),
    };
    let plan = vec![run.clone(), run, removal(first, one), removal(second, two)];
    // The second owner still lists the first old copy after it is gone.
    let client = Scripted {
        lagging: Mutex::new(BTreeMap::from([(second, 10)])),
        ..Scripted::new(vec![
            created(Call::Run(third, ContainerKind::ServiceContainer), &new_one),
            created(Call::Run(third, ContainerKind::ServiceContainer), &new_two),
            observed(Call::Inspect(first, one), running()),
            ok(Call::Remove(first, one)),
            observed(Call::Inspect(second, two), running()),
            ok(Call::Remove(second, two)),
        ])
    }
    .with_copy(&first, &one, CopyRotation::In)
    .with_copy(&second, &two, CopyRotation::In);

    let (outcome, warnings) = execute_reported(
        &plan,
        &[first, second, third],
        &client,
        &CancellationToken::new(),
    )
    .await;

    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(client.rotation(&two), None, "the old copies retired");
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn a_moved_copys_owner_waits_for_the_new_copys_row_before_its_out() {
    let (first, second) = (machine('1'), machine('2'));
    let (old, new) = (container('a'), container('b'));
    let plan = vec![
        DeployOperation::RunContainer {
            machine_id: second,
            spec: spec(None, None, None),
            skip_health_monitor: true,
        },
        DeployOperation::RemoveContainer {
            machine_id: first,
            container_id: old,
            purpose: ployz_core::RemoveContainerPurpose::Rollout,
            anonymous_volumes: ployz_core::AnonymousVolumes::keep(),
        },
    ];
    let client = Scripted {
        rowless: Mutex::new(BTreeMap::from([(first, 3)])),
        ..Scripted::new(vec![
            created(Call::Run(second, ContainerKind::ServiceContainer), &new),
            observed(Call::Inspect(first, old), running()),
            ok(Call::Remove(first, old)),
        ])
    }
    .with_copy(&first, &old, CopyRotation::In);

    let (outcome, warnings) =
        execute_reported(&plan, &[first, second], &client, &CancellationToken::new()).await;

    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(client.rotation(&old), None, "the old copy retired");
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn a_moved_copys_out_resent_for_rows_ends_within_the_owner_waits_bound() {
    let (first, second) = (machine('1'), machine('2'));
    let (old, new) = (container('a'), container('b'));
    let plan = vec![
        DeployOperation::RunContainer {
            machine_id: second,
            spec: spec(None, None, None),
            skip_health_monitor: true,
        },
        DeployOperation::RemoveContainer {
            machine_id: first,
            container_id: old,
            purpose: ployz_core::RemoveContainerPurpose::Rollout,
            anonymous_volumes: ployz_core::AnonymousVolumes::keep(),
        },
    ];
    // The owner's reads list the new copy only near the end of the wait, and its In
    // row never lands, so every Out after that is refused.
    let reads = (cleanup::ACK_WAIT - std::time::Duration::from_secs(10)).as_millis()
        / cleanup::ACK_POLL.as_millis();
    let client = Scripted {
        lagging: Mutex::new(BTreeMap::from([(first, usize::try_from(reads).unwrap())])),
        rowless: Mutex::new(BTreeMap::from([(first, usize::MAX)])),
        ..Scripted::new(vec![
            created(Call::Run(second, ContainerKind::ServiceContainer), &new),
            observed(Call::Inspect(first, old), running()),
        ])
    }
    .with_copy(&first, &old, CopyRotation::In);
    let started = tokio::time::Instant::now();

    let (outcome, _) =
        execute_reported(&plan, &[first, second], &client, &CancellationToken::new()).await;

    assert!(
        !matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    assert_eq!(
        client.rotation(&old),
        Some(CopyRotation::In),
        "the old copy stays In"
    );
    assert!(
        started.elapsed() < cleanup::ACK_WAIT + std::time::Duration::from_secs(5),
        "the resend ends by the owner wait's deadline: {:?}",
        started.elapsed()
    );
}

#[tokio::test(start_paused = true)]
async fn old_copies_on_lagging_servers_wait_for_their_listing_side_by_side() {
    let (first, second, third) = (machine('1'), machine('2'), machine('3'));
    let (one, two, three) = (container('a'), container('b'), container('c'));
    let (new_one, new_two, new_three) = (container('d'), container('e'), container('f'));
    let plan = vec![
        global_replacement(&first, &one, UpdateOrder::StartFirst),
        global_replacement(&second, &two, UpdateOrder::StartFirst),
        global_replacement(&third, &three, UpdateOrder::StartFirst),
    ];
    // Each lagging view takes about 100 s of 200 ms reads to list the new copies.
    let client = Scripted {
        lagging: Mutex::new(BTreeMap::from([(second, 500), (third, 500)])),
        ..Scripted::new(vec![
            created(Call::Run(first, ContainerKind::ServiceContainer), &new_one),
            created(Call::Run(second, ContainerKind::ServiceContainer), &new_two),
            created(
                Call::Run(third, ContainerKind::ServiceContainer),
                &new_three,
            ),
            observed(Call::Inspect(first, one), running()),
            observed(Call::Inspect(second, two), running()),
            observed(Call::Inspect(third, three), running()),
            ok(Call::Remove(first, one)),
            ok(Call::Remove(second, two)),
            ok(Call::Remove(third, three)),
        ])
    }
    .with_copy(&first, &one, CopyRotation::In)
    .with_copy(&second, &two, CopyRotation::In)
    .with_copy(&third, &three, CopyRotation::In);
    let started = tokio::time::Instant::now();

    let (outcome, warnings) = execute_reported(
        &plan,
        &[first, second, third],
        &client,
        &CancellationToken::new(),
    )
    .await;

    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    assert!(warnings.is_empty(), "{warnings:?}");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(200),
        "two lagging Servers wait at once: {:?}",
        started.elapsed()
    );
    client.assert_done();
}

/// The old copy's restore lands and it runs In, but the Machine answers with an
/// error. It may be writing the Volume, so the new copy must stay stopped.
#[tokio::test(start_paused = true)]
async fn an_answered_error_after_the_old_copy_returns_keeps_the_new_copy_stopped() {
    let machine = machine('1');
    let (old, new) = (container('a'), container('b'));
    let plan = vec![global_replacement(&machine, &old, UpdateOrder::StopFirst)];
    let cancellation = CancellationToken::new();
    let client = Scripted {
        read_latency: true,
        cancel_on_move: Some((Move::To(new, CopyRotation::In), cancellation.clone())),
        answered_error_after_in: BTreeSet::from([old]),
        ..Scripted::new(vec![
            observed(Call::Inspect(machine, old), running()),
            ok(Call::Stop(machine, old)),
            created(Call::Run(machine, ContainerKind::ServiceContainer), &new),
            ok(Call::Stop(machine, new)),
            ok(Call::Restart(machine, old)),
        ])
    }
    .with_copy(&machine, &old, CopyRotation::In);

    let (_, warnings) = execute_reported(&plan, &[machine], &client, &cancellation).await;

    let copies = client.copies.lock().unwrap();
    let (old_copy, new_copy) = (copies.get(&old).unwrap(), copies.get(&new).unwrap());
    assert!(!old_copy.stopped, "the old copy runs again");
    assert!(new_copy.stopped, "the new copy stays stopped: {warnings:?}");
    assert!(
        warnings
            .iter()
            .any(|line| line.contains("its old copy may be serving")),
        "{warnings:?}"
    );
}

/// Machine-3 is cut off, and this client's own deadline ends each call to it: the
/// error is unavailable but carries no unanswered mark from a router. Machine-3 is
/// still the copy's owner that did not answer, so it alone is named away.
#[tokio::test(start_paused = true)]
async fn an_owner_whose_calls_time_out_on_this_client_is_named_away() {
    let [first, second, third] = [machine('1'), machine('2'), machine('3')];
    let olds = [container('a'), container('b'), container('e')];
    let news = [container('c'), container('d'), container('f')];
    let [one, two, three] = olds;
    let plan = [first, second, third]
        .iter()
        .zip(&olds)
        .map(|(owner, old)| global_replacement(owner, old, UpdateOrder::StartFirst))
        .collect::<Vec<_>>();
    let mut steps = [first, second, third]
        .iter()
        .zip(&news)
        .map(|(owner, new)| created(Call::Run(*owner, ContainerKind::ServiceContainer), new))
        .collect::<Vec<_>>();
    steps.extend([
        observed(Call::Inspect(first, one), running()),
        observed(Call::Inspect(second, two), running()),
    ]);
    steps.extend(
        std::iter::repeat_with(|| {
            failed_unavailable(Call::Inspect(third, three), "target Machine RPC timed out")
        })
        .take(1000),
    );
    let client = Scripted {
        reads_fail_after: Some(Move::To(one, CopyRotation::Out)),
        ..Scripted::new(steps)
    }
    .with_copy(&first, &one, CopyRotation::In)
    .with_copy(&second, &two, CopyRotation::In)
    .with_copy(&third, &three, CopyRotation::In);

    let (outcome, warnings) = execute_reported(
        &plan,
        &[first, second, third],
        &client,
        &CancellationToken::new(),
    )
    .await;

    assert_eq!(
        warnings,
        [
            left_running(&olds[2], "machine-3", "machine-3 did not answer"),
            mixed_after_return("machine-3"),
            unanswered_read(None),
            left_running(
                &olds[0],
                "machine-1",
                "the routes could not be read through the Machine this Deploy connects to: the route read failed",
            ),
            left_running(
                &olds[1],
                "machine-2",
                "the routes could not be read through the Machine this Deploy connects to: the route read failed",
            ),
        ]
    );
    assert!(
        !matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
}

/// The old copy's owner is cut off after the switch and its calls time out on this
/// client, while the other Machine's proxy reads its routes. The Deploy applies, and
/// names the copy left running and its Machine away.
#[tokio::test(start_paused = true)]
async fn an_applied_deploy_names_the_copy_its_cut_off_owner_kept() {
    let [owner, other] = [machine('1'), machine('2')];
    let (old, new) = (container('a'), container('b'));
    let plan = vec![global_replacement(&owner, &old, UpdateOrder::StartFirst)];
    let mut steps = vec![created(
        Call::Run(owner, ContainerKind::ServiceContainer),
        &new,
    )];
    steps.extend(
        std::iter::repeat_with(|| {
            failed_unavailable(Call::Inspect(owner, old), "target Machine RPC timed out")
        })
        .take(1000),
    );
    let client = Scripted::new(steps).with_copy(&owner, &old, CopyRotation::In);

    let (outcome, warnings) =
        execute_reported(&plan, &[owner, other], &client, &CancellationToken::new()).await;

    assert!(
        matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    assert_eq!(client.moves(), [Move::To(new, CopyRotation::In)]);
    assert_eq!(
        warnings,
        [
            left_running(&old, "machine-1", "machine-1 did not answer"),
            mixed_after_return("machine-1"),
        ]
    );
}

/// A planned removal whose owner was cut off after the switch: the copy may still
/// be In, so it is named left running and its Machine away, and the Deploy fails.
#[tokio::test(start_paused = true)]
async fn a_removal_whose_owner_does_not_answer_names_the_copy_left_running() {
    let machine = machine('1');
    let kept = container('a');
    let removed = container('b');
    let plan = vec![DeployOperation::RemoveContainer {
        machine_id: machine,
        container_id: removed,
        purpose: ployz_core::RemoveContainerPurpose::Rollout,
        anonymous_volumes: ployz_core::AnonymousVolumes::keep(),
    }];
    let client = Scripted::new(
        std::iter::repeat_with(|| {
            failed_unavailable(
                Call::Inspect(machine, removed),
                "target Machine RPC timed out",
            )
        })
        .take(1000)
        .collect(),
    )
    .with_copy(&machine, &kept, CopyRotation::In)
    .with_copy(&machine, &removed, CopyRotation::In);

    let (outcome, warnings) =
        execute_groups_reported(&plan, scale_down_groups(), &[machine], &client).await;

    assert!(
        !matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    assert_eq!(
        warnings,
        [
            left_running(&removed, "machine-1", "machine-1 did not answer"),
            mixed_after_return("machine-1"),
        ]
    );
    assert!(client.moves().is_empty(), "{:?}", client.moves());
}

/// A sibling's failure aborts the run after `api` switched. `api` still reads as
/// switched, not as not started (#3684), and its old copy is still removed.
#[tokio::test(start_paused = true)]
async fn a_service_that_switched_before_a_sibling_failed_reads_switched() {
    let machine = machine('1');
    let plan = vec![
        run(&machine, spec(None, None, None), true),
        web_run(&machine),
        DeployOperation::RemoveContainer {
            machine_id: machine,
            container_id: container('e'),
            purpose: ployz_core::RemoveContainerPurpose::Rollout,
            anonymous_volumes: ployz_core::AnonymousVolumes::keep(),
        },
    ];
    let client = Scripted::new(vec![
        Step(
            Call::Run(machine, ContainerKind::ServiceContainer),
            Reply::CreatedAfter(container('a'), || {
                tokio::time::sleep(std::time::Duration::from_secs(1))
            }),
        ),
        failed(
            Call::Run(machine, ContainerKind::ServiceContainer),
            "start failed",
        ),
        ok(Call::DiscardSlot(machine, ContainerKind::ServiceContainer)),
        observed(Call::Inspect(machine, container('e')), running()),
        ok(Call::Remove(machine, container('e'))),
    ])
    .with_copy(&machine, &container('e'), CopyRotation::In);
    let api = ServiceName::parse("api").unwrap();
    let web = ServiceName::parse("web").unwrap();
    let groups = vec![
        crate::deploy::schedule::ServiceGroup {
            role: crate::deploy::GroupRole::Service {
                service: api.clone(),
                dependencies: Vec::new(),
                drained: Vec::new(),
                publish: true,
            },
            steps: vec![crate::deploy::schedule::Stage::Parallel(vec![0])],
        },
        crate::deploy::schedule::ServiceGroup {
            role: crate::deploy::GroupRole::Service {
                service: web.clone(),
                dependencies: Vec::new(),
                drained: Vec::new(),
                publish: true,
            },
            steps: vec![crate::deploy::schedule::Stage::Parallel(vec![1])],
        },
        crate::deploy::schedule::ServiceGroup {
            role: crate::deploy::GroupRole::Removals(api.clone()),
            steps: vec![crate::deploy::schedule::Stage::Serial(2)],
        },
    ];
    let plan =
        crate::deploy::DeployPlan::for_execution_test_with_groups(plan, test_namespace(), groups)
            .with_snapshot(&client.snapshot());
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();

    let outcome = super::super::execute_operation_sequence(
        &plan,
        &run_id(),
        &client,
        &CancellationToken::new(),
        Some(tx),
    )
    .await;

    assert_eq!(
        outcome.services(),
        ended(&[("api", ServiceResult::New), ("web", ServiceResult::Old)])
    );
    let mut rows = Vec::new();
    while let Ok(event) = rx.try_recv() {
        if let DeployEvent::Progress { rows: latest, .. } = event {
            rows = latest;
        }
    }
    assert_eq!(
        rows.last().map(|row| &row.status),
        Some(&ployz_core::OperationStatus::Completed),
        "api serves its new copy, so web's failure still removes api's old one"
    );
    let recorded = ployz_core::config::project_runtime_outcome(
        plan.preview(),
        serde_json::json!({ "version": 1, "outcome": outcome }),
    )
    .unwrap();
    assert_eq!(
        (recorded.confirmed_services, recorded.failed_services),
        (
            vec![ServiceName::parse("api").unwrap()],
            vec![ServiceName::parse("web").unwrap()]
        )
    );
    client.assert_done();
}

/// A gap proxy that still routes one old copy holds the whole group in its switch: the
/// other old copy goes, but the Service's stopping_old stays open while a copy is routed.
#[tokio::test(start_paused = true)]
async fn a_copy_a_gap_proxy_still_routes_keeps_its_group_switching() {
    let (first, second, gap) = (machine('1'), machine('3'), machine('2'));
    let (old_first, old_second) = (container('a'), container('b'));
    let (new_first, new_second) = (container('c'), container('d'));
    let plan = vec![
        global_replacement(&first, &old_first, UpdateOrder::StartFirst),
        global_replacement(&second, &old_second, UpdateOrder::StartFirst),
    ];
    let client = Scripted {
        acks: BTreeMap::from([(gap, Ack::Never)]),
        undialed: BTreeMap::from([(gap, "machine-2")]),
        ..Scripted::new(vec![
            created(
                Call::Run(first, ContainerKind::ServiceContainer),
                &new_first,
            ),
            created(
                Call::Run(second, ContainerKind::ServiceContainer),
                &new_second,
            ),
            observed(Call::Inspect(first, old_first), running()),
            observed(Call::Inspect(second, old_second), running()),
            ok(Call::Remove(second, old_second)),
        ])
    }
    .with_copy(&first, &old_first, CopyRotation::In)
    .with_copy(&second, &old_second, CopyRotation::In);
    client.record(old_second, |copy| copy.in_before = false);
    let groups = crate::deploy::planning::test_groups(&plan);
    let plan =
        crate::deploy::DeployPlan::for_execution_test_with_groups(plan, test_namespace(), groups)
            .with_machine_names(&[first, second, gap])
            .with_acks_unwritten(&[gap]);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();

    let outcome = super::super::execute_operation_sequence(
        &plan,
        &run_id(),
        &client,
        &CancellationToken::new(),
        Some(tx),
    )
    .await;

    assert_eq!(
        outcome.services(),
        ended(&[("api", ServiceResult::Unconfirmed)])
    );
    assert_eq!(client.rotation(&old_first), Some(CopyRotation::Out));
    assert_eq!(client.rotation(&old_second), None);
    client.assert_done();
    let mut steps = recorded(&mut rx);
    let steps = steps.take_changed();
    let names: Vec<_> = steps.iter().map(|step| step.name).collect();
    assert!(
        names.contains(&ployz_core::deploy_steps::StepName::WaitingForOldRoutes),
        "{names:?}"
    );
    assert!(
        steps
            .iter()
            .filter(|step| step.name == ployz_core::deploy_steps::StepName::StoppingOld)
            .all(|step| step.ended_at.is_none()),
        "the gap proxy still routes {old_first:?}, yet the group finished stopping_old: {steps:?}"
    );
}

/// An owner that lost its record of an old copy answers not found while a gap proxy
/// still routes the copy, and that copy holds the group in its switch too.
#[tokio::test(start_paused = true)]
async fn a_copy_its_owner_lost_that_a_gap_proxy_still_routes_keeps_its_group_switching() {
    let (first, second, gap) = (machine('1'), machine('3'), machine('2'));
    let (old_first, old_second) = (container('a'), container('b'));
    let (new_first, new_second) = (container('c'), container('d'));
    let mut missing = error("not found");
    missing.code = RpcErrorCode::NotFound;
    let plan = vec![
        global_replacement(&first, &old_first, UpdateOrder::StartFirst),
        global_replacement(&second, &old_second, UpdateOrder::StartFirst),
    ];
    let client = Scripted {
        acks: BTreeMap::from([(gap, Ack::Never)]),
        undialed: BTreeMap::from([(gap, "machine-2")]),
        ..Scripted::new(vec![
            created(
                Call::Run(first, ContainerKind::ServiceContainer),
                &new_first,
            ),
            created(
                Call::Run(second, ContainerKind::ServiceContainer),
                &new_second,
            ),
            Step(Call::Inspect(first, old_first), Reply::Error(missing)),
            observed(Call::Inspect(second, old_second), running()),
            ok(Call::Remove(second, old_second)),
        ])
    }
    .with_copy(&first, &old_first, CopyRotation::In)
    .with_copy(&second, &old_second, CopyRotation::In);
    client.record(old_second, |copy| copy.in_before = false);
    let groups = crate::deploy::planning::test_groups(&plan);
    let plan =
        crate::deploy::DeployPlan::for_execution_test_with_groups(plan, test_namespace(), groups)
            .with_machine_names(&[first, second, gap])
            .with_acks_unwritten(&[gap]);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();

    let outcome = super::super::execute_operation_sequence(
        &plan,
        &run_id(),
        &client,
        &CancellationToken::new(),
        Some(tx),
    )
    .await;

    assert_eq!(
        outcome.services(),
        ended(&[("api", ServiceResult::Unconfirmed)])
    );
    assert_eq!(client.rotation(&old_first), Some(CopyRotation::In));
    assert_eq!(client.rotation(&old_second), None);
    client.assert_done();
    let mut steps = recorded(&mut rx);
    let steps = steps.take_changed();
    let names: Vec<_> = steps.iter().map(|step| step.name).collect();
    assert!(
        names.contains(&ployz_core::deploy_steps::StepName::WaitingForOldRoutes),
        "{names:?}"
    );
    assert!(
        steps
            .iter()
            .filter(|step| step.name == ployz_core::deploy_steps::StepName::StoppingOld)
            .all(|step| step.ended_at.is_none()),
        "the gap proxy still routes {old_first:?}, yet the group finished stopping_old: {steps:?}"
    );
}

/// A copy its owner lost that no proxy routes is already gone, so the group retires.
#[tokio::test(start_paused = true)]
async fn a_copy_its_owner_lost_that_no_proxy_routes_lets_its_group_retire() {
    let (first, second) = (machine('1'), machine('3'));
    let (old_first, old_second) = (container('a'), container('b'));
    let (new_first, new_second) = (container('c'), container('d'));
    let mut missing = error("not found");
    missing.code = RpcErrorCode::NotFound;
    let plan = vec![
        global_replacement(&first, &old_first, UpdateOrder::StartFirst),
        global_replacement(&second, &old_second, UpdateOrder::StartFirst),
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
        Step(Call::Inspect(first, old_first), Reply::Error(missing)),
        observed(Call::Inspect(second, old_second), running()),
        ok(Call::Remove(second, old_second)),
    ])
    .with_copy(&second, &old_second, CopyRotation::In);
    let groups = crate::deploy::planning::test_groups(&plan);
    let plan =
        crate::deploy::DeployPlan::for_execution_test_with_groups(plan, test_namespace(), groups)
            .with_machine_names(&[first, second]);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();

    let outcome = super::super::execute_operation_sequence(
        &plan,
        &run_id(),
        &client,
        &CancellationToken::new(),
        Some(tx),
    )
    .await;

    assert_eq!(outcome.services(), ended(&[("api", ServiceResult::New)]));
    assert_eq!(client.rotation(&old_second), None);
    client.assert_done();
    let mut steps = recorded(&mut rx);
    let names: Vec<_> = steps
        .take_changed()
        .into_iter()
        .map(|step| step.name)
        .collect();
    assert!(
        names.contains(&ployz_core::deploy_steps::StepName::SwitchingTraffic),
        "{names:?}"
    );
    assert!(
        names.contains(&ployz_core::deploy_steps::StepName::StoppingOld),
        "no proxy routes {old_first:?}, yet the group never moved on to stopping_old: {names:?}"
    );
}

#[tokio::test]
async fn a_scale_down_does_not_hide_a_siblings_live_switch() {
    use crate::deploy::{GroupRole, ServiceGroup, Stage};

    let machine = machine('1');
    let kept = container('a');
    let removed = container('b');
    let started = container('c');
    let web = ServiceName::parse("web").unwrap();
    let mut groups = scale_down_groups();
    let GroupRole::Service { dependencies, .. } = &mut groups.first_mut().unwrap().role else {
        panic!("expected the scaled Service group");
    };
    dependencies.push(web.clone());
    groups.insert(
        0,
        ServiceGroup {
            role: GroupRole::Service {
                service: web,
                dependencies: Vec::new(),
                drained: Vec::new(),
                publish: true,
            },
            steps: vec![Stage::Parallel(vec![1])],
        },
    );
    let plan = crate::deploy::DeployPlan::for_execution_test_with_groups(
        vec![
            DeployOperation::RemoveContainer {
                machine_id: machine,
                container_id: removed,
                purpose: ployz_core::RemoveContainerPurpose::Rollout,
                anonymous_volumes: ployz_core::AnonymousVolumes::keep(),
            },
            web_run(&machine),
        ],
        test_namespace(),
        groups,
    );
    let client = Scripted::new(vec![
        created(
            Call::Run(machine, ContainerKind::ServiceContainer),
            &started,
        ),
        observed(Call::Inspect(machine, removed), running()),
        ok(Call::Remove(machine, removed)),
    ])
    .with_copy(&machine, &kept, CopyRotation::In)
    .with_copy(&machine, &removed, CopyRotation::In);
    let (tx, mut events) = tokio::sync::mpsc::unbounded_channel();

    let outcome = super::super::execute_operation_sequence(
        &plan,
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
    assert_eq!(client.rotation(&kept), Some(CopyRotation::In));
    assert_eq!(client.rotation(&started), Some(CopyRotation::In));
    assert_eq!(client.rotation(&removed), None);
    client.assert_done();
    let events: Vec<_> = std::iter::from_fn(|| events.try_recv().ok()).collect();
    let switch = events.iter().position(|event| {
        matches!(event, DeployEvent::Progress { .. })
            && serde_json::to_value(event)
                .unwrap()
                .get("live_at")
                .is_some()
    });
    let removed = events
        .iter()
        .position(|event| matches!(event, DeployEvent::Progress { completed: 2, .. }));
    assert!(
        switch
            .zip(removed)
            .is_some_and(|(switch, removed)| switch < removed),
        "the executor must emit the switch before the old copy is removed"
    );
    let recorded = events
        .into_iter()
        .find_map(|event| {
            if let DeployEvent::Outcome { live_at, .. } = event {
                Some(live_at)
            } else {
                None
            }
        })
        .unwrap();
    assert!(
        recorded.is_some(),
        "web entered rotation and the api scale-down completed, but Outcome live_at was {recorded:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_listed_dependency_keeps_its_old_copy_until_the_whole_switch_is_acknowledged() {
    use crate::deploy::{GroupRole, ServiceGroup, Stage};

    let first = machine('1');
    let second = machine('2');
    let old = container('a');
    let new = container('b');
    let web_copy = container('c');
    let groups = [("api", vec![]), ("web", vec![api().name])]
        .into_iter()
        .enumerate()
        .map(|(task, (service, dependencies))| ServiceGroup {
            role: GroupRole::Service {
                service: ServiceName::parse(service).unwrap(),
                dependencies,
                drained: vec![],
                publish: true,
            },
            steps: vec![Stage::Parallel(vec![task])],
        })
        .collect();
    let plan = crate::deploy::DeployPlan::for_execution_test_with_groups(
        vec![
            global_replacement(&first, &old, UpdateOrder::StartFirst),
            web_run(&second),
        ],
        test_namespace(),
        groups,
    )
    .with_machine_names(&[first, second]);
    let client = Scripted {
        withheld: BTreeMap::from([(api(), usize::MAX)]),
        ..Scripted::new(vec![
            created(Call::Run(first, ContainerKind::ServiceContainer), &new),
            created(
                Call::Run(second, ContainerKind::ServiceContainer),
                &web_copy,
            ),
            observed(Call::Inspect(first, old), running()),
        ])
    }
    .with_copy(&first, &old, CopyRotation::In);
    let (tx, mut events) = tokio::sync::mpsc::unbounded_channel();
    let (acknowledge, commit) = tokio::sync::oneshot::channel();
    let cancel = CancellationToken::new();
    let run = run_id();
    let work = super::super::execute_with_switch_commit(
        &plan,
        &run,
        &client,
        &cancel,
        Some(tx),
        Some(commit),
        crate::deploy::pipeline::CensusTail::default(),
        super::super::test_start(),
    );
    let store = async {
        assert!(matches!(
            events.recv().await,
            Some(DeployEvent::Progress { live_at: None, .. })
        ));
        // The runner holds the earlier frame while the Machines finish listing.
        tokio::time::sleep(Duration::from_millis(1)).await;
        assert_eq!(client.rotation(&new), Some(CopyRotation::In));
        assert_eq!(client.rotation(&web_copy), Some(CopyRotation::In));
        assert_eq!(client.rotation(&old), Some(CopyRotation::In));
        while let Some(event) = events.recv().await {
            if matches!(
                event,
                DeployEvent::Progress {
                    live_at: Some(_),
                    ..
                }
            ) {
                acknowledge
                    .send(crate::deploy::SwitchDecision::Committed)
                    .unwrap();
                return;
            }
            assert!(!matches!(event, DeployEvent::Outcome { .. }));
        }
        panic!("the executor never reported the switch");
    };

    let (outcome, ()) = tokio::time::timeout(crate::deploy::cleanup::ACK_WAIT * 2, async {
        tokio::join!(work, store)
    })
    .await
    .expect("the Store acknowledgement and retirement both completed");
    assert!(matches!(outcome, DeployOutcome::Failed { .. }));
    assert_eq!(client.rotation(&old), Some(CopyRotation::Out));
    client.assert_done();
}

/// The steps a runner records from the Deploy's step events.
fn recorded(
    events: &mut tokio::sync::mpsc::UnboundedReceiver<DeployEvent>,
) -> ployz_core::deploy_steps::Steps {
    let mut steps = ployz_core::deploy_steps::Steps::default();
    while let Ok(event) = events.try_recv() {
        if let DeployEvent::Step {
            name,
            service,
            at,
            ended,
        } = event
        {
            if ended {
                steps.end(name, service.as_ref(), at);
            } else {
                steps.start(name, service.as_ref(), at);
            }
        }
    }
    steps
}

fn scaled_to_one(client: &Scripted, container_ports: &[u16]) -> crate::deploy::DeployPlan {
    let mut snapshot = client.snapshot();
    let copies = u32::try_from(snapshot.containers.len()).unwrap();
    let ports: Vec<ployz_core::PortPublication> = container_ports
        .iter()
        .map(|port| {
            serde_json::from_value(serde_json::json!({
                "mode": "ingress",
                "hostname": "api.example.test",
                "load_balancer_port": 443,
                "container_port": port,
                "http_protocol": "http",
            }))
            .unwrap()
        })
        .collect();
    for copy in &mut snapshot.containers {
        copy.try_update(|parts| {
            parts.resolved_spec.mode = ployz_core::ServiceMode::Replicated {
                replicas: std::num::NonZeroU32::new(copies).unwrap(),
            };
            parts.resolved_spec.ports.clone_from(&ports);
        })
        .unwrap();
    }
    let mut api = unchanged_api();
    api.ports = ports;
    let intent = crate::deploy::DeployIntent::apply_one(
        test_namespace(),
        api,
        crate::deploy::PlanOptions::default(),
    );
    crate::deploy::plan_deploy(&intent, &snapshot).unwrap()
}

#[test]
fn only_a_service_retiring_at_most_four_copies_on_one_port_skips_the_wait() {
    let cases: [(u32, &[u16], bool); 4] = [
        (5, &[], true),
        (6, &[], false),
        (5, &[8080], true),
        (5, &[8080, 9090], false),
    ];
    for (copies, targets, skips_wait) in cases {
        let mut client = Scripted::new(Vec::new());
        for index in 1..=copies {
            let hex = char::from_digit(index, 16).unwrap();
            client = client.with_copy(&machine(hex), &container(hex), CopyRotation::In);
        }
        let plan = scaled_to_one(&client, targets);
        let removals = plan
            .operations()
            .iter()
            .filter(|operation| matches!(operation, DeployOperation::RemoveContainer { .. }))
            .count();
        assert_eq!(removals, copies as usize - 1, "{copies} copies");
        assert_eq!(
            plan.facts().skips_proxy_wait.contains_key(&api()),
            skips_wait,
            "{copies} copies, targets {targets:?}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_fenced_replace_removes_an_old_copy_a_proxy_still_lists() {
    let machine = machine('1');
    let (old, new) = (container('a'), container('b'));
    let plan = vec![global_replacement(&machine, &old, UpdateOrder::StartFirst)];
    let client = Scripted {
        withheld: BTreeMap::from([(api(), usize::MAX)]),
        ..Scripted::new(vec![
            created(Call::Run(machine, ContainerKind::ServiceContainer), &new),
            observed(Call::Inspect(machine, old), running()),
            ok(Call::RemoveFenced(machine, old)),
        ])
    }
    .with_copy(&machine, &old, CopyRotation::In);
    let plan = crate::deploy::DeployPlan::for_execution_test(plan, test_namespace())
        .with_machine_names(&[machine])
        .with_skips_proxy_wait(&[api()]);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();

    let outcome = super::super::execute_operation_sequence(
        &plan,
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
    assert_eq!(
        client.moves(),
        [
            Move::To(new, CopyRotation::In),
            Move::To(old, CopyRotation::Out),
            Move::Gone(old),
        ]
    );
    client.assert_done();
    let mut steps = recorded(&mut rx);
    let names: Vec<_> = steps.take_changed().iter().map(|step| step.name).collect();
    assert!(
        !names.contains(&ployz_core::deploy_steps::StepName::WaitingForOldRoutes),
        "{names:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_copy_a_rename_left_waits_to_be_unlisted_under_its_own_name() {
    let machine = machine('1');
    let (old, new) = (container('a'), container('b'));
    let renamed = QualifiedService::new(test_namespace(), ServiceName::parse("renamed").unwrap());
    let mut replacement = global_replacement(&machine, &old, UpdateOrder::StartFirst);
    if let DeployOperation::ReplaceContainer(replacement) = &mut replacement {
        replacement.spec.name = renamed.name.clone();
    }
    // Proxies still list the old copy under api, the name it routes under.
    let client = Scripted {
        withheld: BTreeMap::from([(api(), usize::MAX)]),
        ..Scripted::new(vec![
            created(Call::Run(machine, ContainerKind::ServiceContainer), &new),
            observed(Call::Inspect(machine, old), running()),
        ])
    }
    .with_copy(&machine, &old, CopyRotation::In);
    let plan = crate::deploy::DeployPlan::for_execution_test(vec![replacement], test_namespace())
        .with_machine_names(&[machine])
        .with_skips_proxy_wait(&[renamed]);

    super::super::execute_operation_sequence(
        &plan,
        &run_id(),
        &client,
        &CancellationToken::new(),
        None,
    )
    .await;

    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn a_scale_down_retiring_one_copy_skips_the_wait() {
    let (first_server, second) = (machine('1'), machine('2'));
    let (kept, removed) = (container('a'), container('b'));
    let client = Scripted {
        withheld: BTreeMap::from([(api(), usize::MAX)]),
        ..Scripted::new(vec![
            observed(Call::Inspect(first_server, removed), running()),
            ok(Call::RemoveFenced(first_server, removed)),
        ])
    }
    .with_copy(&first_server, &removed, CopyRotation::In)
    .with_copy(&second, &kept, CopyRotation::In);
    let plan = scaled_to_one(&client, &[]);

    let outcome = super::super::execute_operation_sequence(
        &plan,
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
    assert_eq!(client.rotation(&removed), None);
    assert_eq!(client.rotation(&kept), Some(CopyRotation::In));
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn a_fenced_replace_waits_when_another_writer_took_the_old_copy_out_first() {
    let machine = machine('1');
    let (old, new) = (container('a'), container('b'));
    let plan = vec![global_replacement(&machine, &old, UpdateOrder::StartFirst)];
    let client = Scripted {
        moved: Mutex::new(BTreeMap::from([((old, Ask::Out), CopyRotation::Out)])),
        ..Scripted::new(vec![
            created(Call::Run(machine, ContainerKind::ServiceContainer), &new),
            observed(Call::Inspect(machine, old), running()),
            ok(Call::Remove(machine, old)),
        ])
    }
    .with_copy(&machine, &old, CopyRotation::In);
    let plan = crate::deploy::DeployPlan::for_execution_test(plan, test_namespace())
        .with_machine_names(&[machine])
        .with_skips_proxy_wait(&[api()]);

    let outcome = super::super::execute_operation_sequence(
        &plan,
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
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn a_scale_down_waits_while_a_proxy_lists_a_copy_the_plan_never_saw() {
    let (first_server, second) = (machine('1'), machine('2'));
    let (kept, removed, gone) = (container('a'), container('b'), container('c'));
    let mut client = Scripted {
        withheld: BTreeMap::from([(api(), usize::MAX)]),
        ..Scripted::new(vec![observed(
            Call::Inspect(first_server, removed),
            running(),
        )])
    }
    .with_copy(&first_server, &removed, CopyRotation::In)
    .with_copy(&second, &kept, CopyRotation::In)
    .with_copy(&first_server, &gone, CopyRotation::Out);
    client
        .copies
        .get_mut()
        .unwrap()
        .get_mut(&gone)
        .unwrap()
        .present = false;
    client.lingering.get_mut().unwrap().insert(gone, usize::MAX);
    let plan = scaled_to_one(&client, &[]);
    assert!(plan.facts().skips_proxy_wait.contains_key(&api()));

    let outcome = super::super::execute_operation_sequence(
        &plan,
        &run_id(),
        &client,
        &CancellationToken::new(),
        None,
    )
    .await;

    assert!(
        !matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    assert_eq!(client.rotation(&removed), Some(CopyRotation::Out));
    assert_eq!(client.rotation(&kept), Some(CopyRotation::In));
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn a_fenced_replace_waits_on_an_old_copy_it_found_out() {
    let machine = machine('1');
    let (old, new) = (container('a'), container('b'));
    let plan = vec![global_replacement(&machine, &old, UpdateOrder::StartFirst)];
    let client = Scripted::new(vec![
        created(Call::Run(machine, ContainerKind::ServiceContainer), &new),
        observed(Call::Inspect(machine, old), running()),
    ])
    .with_copy(&machine, &old, CopyRotation::Out);
    client.lingering.lock().unwrap().insert(old, usize::MAX);
    let plan = crate::deploy::DeployPlan::for_execution_test(plan, test_namespace())
        .with_machine_names(&[machine])
        .with_skips_proxy_wait(&[api()]);

    let (outcome, warnings) = reported(&plan, &client, &CancellationToken::new()).await;

    assert!(
        !matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    assert_eq!(client.rotation(&old), Some(CopyRotation::Out));
    assert_eq!(
        warnings,
        [left_running(
            &old,
            "machine-1",
            "proxy on machine-1 did not confirm"
        )]
    );
    client.assert_done();
}

#[test]
fn a_proxy_that_may_still_route_a_copy_keeps_the_proxy_wait() {
    let (machine, copy) = (machine('1'), container('a'));
    let planned = cleanup::PlannedCopies {
        planned_in: BTreeSet::from([copy]),
        retiring: BTreeSet::new(),
        in_snapshot: BTreeSet::from([copy]),
    };
    let read = |routed| ployz_core::RoutesRead {
        routes: BTreeMap::from([(machine, Some(BTreeMap::from([(copy, routed)])))]),
        complete: true,
        ..ployz_core::RoutesRead::default()
    };

    assert!(cleanup::fenced_retry_has_nothing_stale(
        &read(ployz_core::Routed::In),
        &planned,
        &BTreeSet::new()
    ));
    assert!(
        !cleanup::fenced_retry_has_nothing_stale(
            &read(ployz_core::Routed::PossiblyIn),
            &planned,
            &BTreeSet::new()
        ),
        "a load in doubt may route a copy the plan never saw"
    );
}

#[test]
fn a_listed_proxy_that_did_not_answer_keeps_the_proxy_wait() {
    let (machine, silent, copy) = (machine('1'), machine('2'), container('a'));
    let planned = cleanup::PlannedCopies {
        planned_in: BTreeSet::from([copy]),
        retiring: BTreeSet::new(),
        in_snapshot: BTreeSet::from([copy]),
    };
    let read = ployz_core::RoutesRead {
        routes: BTreeMap::from([
            (
                machine,
                Some(BTreeMap::from([(copy, ployz_core::Routed::In)])),
            ),
            (silent, None),
        ]),
        complete: true,
        ..ployz_core::RoutesRead::default()
    };

    assert!(
        !cleanup::fenced_retry_has_nothing_stale(&read, &planned, &BTreeSet::new()),
        "a listed proxy acknowledges for itself, Down or not"
    );
}

#[tokio::test(start_paused = true)]
async fn a_fenced_service_removal_still_waits_for_proxies() {
    let machine = machine('1');
    let old = container('a');
    let plan = vec![DeployOperation::RemoveContainer {
        machine_id: machine,
        container_id: old,
        purpose: ployz_core::RemoveContainerPurpose::Retire,
        anonymous_volumes: ployz_core::AnonymousVolumes::keep(),
    }];
    let client = Scripted {
        withheld: BTreeMap::from([(api(), usize::MAX)]),
        ..Scripted::new(vec![observed(Call::Inspect(machine, old), running())])
    }
    .with_copy(&machine, &old, CopyRotation::In);
    let plan = crate::deploy::DeployPlan::for_execution_test(plan, test_namespace())
        .with_machine_names(&[machine])
        .with_skips_proxy_wait(&[api()]);

    let (outcome, _) = reported(&plan, &client, &CancellationToken::new()).await;

    assert!(
        !matches!(outcome, DeployOutcome::Success { .. }),
        "{outcome:?}"
    );
    assert_eq!(client.rotation(&old), Some(CopyRotation::Out));
    client.assert_done();
}

#[tokio::test(start_paused = true)]
async fn a_gap_servers_proxy_never_keeps_a_copy_without_a_hostname() {
    let (machine, gap) = (machine('1'), machine('2'));
    let client = Scripted {
        failed_route_reads: Mutex::new(usize::MAX),
        ..Scripted::new(Vec::new())
    };
    let copy = |publishes_hostname| cleanup::Copy {
        machine_id: machine,
        service: api(),
        container_id: container('a'),
        rotation: CopyRotation::In,
        publishes_hostname,
    };

    let internal = super::publish::gaps_still_routing(&client, &copy(false), [gap]).await;
    let public = super::publish::gaps_still_routing(&client, &copy(true), [gap]).await;

    assert_eq!(internal, None);
    assert_eq!(public.map(|routing| routing.machines), Some(vec![gap]));
}

#[tokio::test(start_paused = true)]
async fn a_down_gap_still_counts_as_routing() {
    let (owner, listed, omitted) = (machine('1'), machine('2'), machine('3'));
    let old = container('a');
    let client = Scripted {
        down: BTreeSet::from([listed, omitted]),
        ..Scripted::new(Vec::new())
    }
    .with_copy(&owner, &old, CopyRotation::In)
    .with_copy(&listed, &container('b'), CopyRotation::In);
    let copy = cleanup::Copy {
        machine_id: owner,
        service: api(),
        container_id: old,
        rotation: CopyRotation::In,
        publishes_hostname: true,
    };

    let routing = super::publish::gaps_still_routing(&client, &copy, [listed, omitted]).await;

    assert_eq!(
        routing.map(|routing| routing.machines),
        Some(vec![listed, omitted])
    );
}

#[tokio::test(start_paused = true)]
async fn a_down_proxy_that_did_not_answer_never_shows_a_copy_unrouted() {
    let (owner, proxy) = (machine('1'), machine('2'));
    let client = Scripted {
        down: BTreeSet::from([proxy]),
        ..Scripted::new(Vec::new())
    }
    .with_copy(&owner, &container('b'), CopyRotation::In)
    .with_copy(&proxy, &container('c'), CopyRotation::In);

    assert!(
        !super::publish::owner_sees_no_proxy_routing(&client, &owner, &api(), &container('a'))
            .await
    );
}
