use ployz_core::{
    HookContainer, MachineFailure, MachineId, PartialResult, RpcError, ServiceContainer, ServiceId,
    ServiceName, derive_live_services,
};
use serde_json::json;

use super::*;

#[test]
fn process_sort_orders_match_the_cli_contract() {
    let beta = observation(
        'b',
        'b',
        "beta",
        ContainerRuntimeObservation::Running {
            health: HealthObservation::Healthy,
        },
    );
    let alpha = observation(
        'a',
        'c',
        "alpha",
        ContainerRuntimeObservation::Running {
            health: HealthObservation::Unhealthy,
        },
    );
    let gamma = observation('c', 'a', "gamma", ContainerRuntimeObservation::Created);
    let hook = hook_observation(
        'd',
        'd',
        "delta",
        ContainerRuntimeObservation::Exited { code: 0 },
    );

    let beta = ServiceContainer::try_from(beta).unwrap();
    let alpha = ServiceContainer::try_from(alpha).unwrap();
    let gamma = ServiceContainer::try_from(gamma).unwrap();
    let hook = HookContainer::try_from(hook).unwrap();
    let mut containers = vec![
        ContainerRef::Service(&beta),
        ContainerRef::Service(&alpha),
        ContainerRef::Service(&gamma),
        ContainerRef::Hook(&hook),
    ];
    sort_processes(&mut containers, ProcessOrder::Service);
    assert_eq!(names(&containers), ["alpha", "beta", "delta", "gamma"]);
    sort_processes(&mut containers, ProcessOrder::Machine);
    assert_eq!(names(&containers), ["gamma", "beta", "alpha", "delta"]);
    sort_processes(&mut containers, ProcessOrder::Health);
    assert_eq!(names(&containers), ["alpha", "gamma", "beta", "delta"]);
}

#[test]
fn stop_options_are_only_read_for_stop_actions() {
    let matches = crate::cli::command()
        .try_get_matches_from(["ployz", "service", "start", "api"])
        .unwrap();
    assert_eq!(
        stop_options(leaf_matches(&matches), Lifecycle::Start).unwrap(),
        (None, None)
    );

    for (command, action) in [("stop", Lifecycle::Stop), ("restart", Lifecycle::Restart)] {
        let matches = crate::cli::command()
            .try_get_matches_from(["ployz", "service", command, "api"])
            .unwrap();
        // Unset, each container stops as its Service's stopSignal and stopGracePeriod say.
        assert_eq!(
            stop_options(leaf_matches(&matches), action).unwrap(),
            (None, None)
        );
    }
}

#[test]
fn ps_names_servers_and_shows_container_ids_on_every_row_once_two_rows_read_the_same() {
    let running = || ContainerRuntimeObservation::Running {
        health: HealthObservation::NotConfigured,
    };
    let first = ServiceContainer::try_from(observation('a', 'b', "web", running())).unwrap();
    let second = ServiceContainer::try_from(observation('c', 'b', "web", running())).unwrap();
    let api = ServiceContainer::try_from(observation('d', 'e', "api", running())).unwrap();
    let containers = [
        ContainerRef::Service(&first),
        ContainerRef::Service(&second),
        ContainerRef::Service(&api),
    ];
    let name = MachineName::parse("machine-1").unwrap();
    let names = HashMap::from([(MachineId::parse("b".repeat(32)).unwrap(), &name)]);
    let mut out = Vec::new();
    process_table(
        &containers,
        &[],
        Some(&scoped(&[])),
        &names,
        &HashSet::new(),
        chrono::Utc::now(),
    )
    .write(&mut out, false)
    .unwrap();
    assert_eq!(
        String::from_utf8(out).unwrap(),
        format!(
            "SERVICE\tSERVER\tSTATE\tRESTARTS\tUP\tCONTAINER\n\
             web\tmachine-1\trunning\t-\t-\taaaaaaaaaaaa\n\
             web\tmachine-1\trunning\t-\t-\tcccccccccccc\n\
             api\t{}\trunning\t-\t-\tdddddddddddd\n",
            "e".repeat(12)
        )
    );

    let mut out = Vec::new();
    process_table(
        &containers[1..],
        &[],
        Some(&scoped(&[])),
        &names,
        &HashSet::new(),
        chrono::Utc::now(),
    )
    .write(&mut out, false)
    .unwrap();
    assert_eq!(
        String::from_utf8(out).unwrap(),
        format!(
            "SERVICE\tSERVER\tSTATE\tRESTARTS\tUP\n\
             web\tmachine-1\trunning\t-\t-\n\
             api\t{}\trunning\t-\t-\n",
            "e".repeat(12)
        )
    );
}

#[test]
fn ps_reads_a_run_its_machine_stopped_as_stopped_and_any_other_exit_by_its_code() {
    let exited = || ContainerRuntimeObservation::Exited { code: 1 };
    let mut parts = observation('a', 'b', "web", exited()).into_parts();
    parts.stopped = true;
    let stopped =
        ServiceContainer::try_from(ployz_core::ContainerObservation::try_from(parts).unwrap())
            .unwrap();
    let crashed = ServiceContainer::try_from(observation('c', 'b', "api", exited())).unwrap();
    let containers = [
        ContainerRef::Service(&stopped),
        ContainerRef::Service(&crashed),
    ];
    let name = MachineName::parse("machine-1").unwrap();
    let names = HashMap::from([(MachineId::parse("b".repeat(32)).unwrap(), &name)]);
    let mut out = Vec::new();
    process_table(
        &containers,
        &[],
        Some(&scoped(&[])),
        &names,
        &HashSet::new(),
        chrono::Utc::now(),
    )
    .write(&mut out, false)
    .unwrap();
    assert_eq!(
        String::from_utf8(out).unwrap(),
        "SERVICE\tSERVER\tSTATE\tRESTARTS\tUP\n\
         web\tmachine-1\tstopped\t-\t-\n\
         api\tmachine-1\texited with code 1\t-\t-\n"
    );
}

#[test]
fn ps_shows_a_crash_loop_as_restarts_and_a_short_uptime() {
    let now = chrono::DateTime::from_timestamp(1_800_000_000, 0).unwrap();
    let mut parts = observation(
        'a',
        'b',
        "db",
        ContainerRuntimeObservation::Running {
            health: HealthObservation::NotConfigured,
        },
    )
    .into_parts();
    parts.run = Some(ployz_core::ContainerRun {
        restart_count: 5,
        started_at_unix_nanos: (now.timestamp() - 180) * 1_000_000_000,
    });
    let looping =
        ServiceContainer::try_from(ployz_core::ContainerObservation::try_from(parts).unwrap())
            .unwrap();
    let name = MachineName::parse("machine-1").unwrap();
    let names = HashMap::from([(MachineId::parse("b".repeat(32)).unwrap(), &name)]);
    let mut out = Vec::new();
    process_table(
        &[ContainerRef::Service(&looping)],
        &[],
        Some(&scoped(&[])),
        &names,
        &HashSet::new(),
        now,
    )
    .write(&mut out, false)
    .unwrap();
    assert_eq!(
        String::from_utf8(out).unwrap(),
        "SERVICE\tSERVER\tSTATE\tRESTARTS\tUP\n\
         db\tmachine-1\trunning\t5\t3m\n"
    );
}

#[test]
fn ps_names_a_renamed_service_by_its_name_now_not_its_private_name() {
    let running = || ContainerRuntimeObservation::Running {
        health: HealthObservation::NotConfigured,
    };
    let box_ = ServiceContainer::try_from(observation('a', 'b', "box", running())).unwrap();
    let web = ServiceContainer::try_from(observation('c', 'b', "web", running())).unwrap();
    let containers = [ContainerRef::Service(&box_), ContainerRef::Service(&web)];
    let name = MachineName::parse("machine-1").unwrap();
    let names = HashMap::from([(MachineId::parse("b".repeat(32)).unwrap(), &name)]);
    let mut out = Vec::new();
    process_table(
        &containers,
        &[],
        Some(&scoped(&[("box2", "box"), ("web", "web")])),
        &names,
        &HashSet::new(),
        chrono::Utc::now(),
    )
    .write(&mut out, false)
    .unwrap();
    assert_eq!(
        String::from_utf8(out).unwrap(),
        "SERVICE\tSERVER\tSTATE\tRESTARTS\tUP\n\
         box2\tmachine-1\trunning\t-\t-\n\
         web\tmachine-1\trunning\t-\t-\n"
    );
}

#[test]
fn ps_folds_a_services_superseded_containers_into_one_draining_row() {
    let running = || ContainerRuntimeObservation::Running {
        health: HealthObservation::NotConfigured,
    };
    let web = ['a', 'b', 'c', 'd']
        .map(|id| ServiceContainer::try_from(observation(id, 'f', "web", running())).unwrap());
    let stopped = ServiceContainer::try_from(observation(
        'e',
        'f',
        "web",
        ContainerRuntimeObservation::Exited { code: 0 },
    ))
    .unwrap();
    let mut containers = web.iter().map(ContainerRef::Service).collect::<Vec<_>>();
    containers.push(ContainerRef::Service(&stopped));
    let name = MachineName::parse("machine-1").unwrap();
    let names = HashMap::from([(MachineId::parse("f".repeat(32)).unwrap(), &name)]);
    let superseded = |ids: &[char]| {
        ids.iter()
            .map(|id| ContainerId::parse(id.to_string().repeat(64)).unwrap())
            .collect::<HashSet<_>>()
    };
    let render = |retiring: &HashSet<ContainerId>| {
        let mut out = Vec::new();
        process_table(
            &containers,
            &[],
            Some(&scoped(&[])),
            &names,
            retiring,
            chrono::Utc::now(),
        )
        .write(&mut out, false)
        .unwrap();
        let json = serde_json::to_value(process_rows(&containers, retiring)).unwrap();
        let draining = json
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| {
                assert!(entry.get("container_id").is_some());
                entry.get("draining").cloned()
            })
            .collect::<Vec<_>>();
        (String::from_utf8(out).unwrap(), draining)
    };
    let yes = Some(json!(true));

    assert_eq!(
        render(&superseded(&[])),
        (
            "SERVICE\tSERVER\tSTATE\tRESTARTS\tUP\tCONTAINER\n\
             web\tmachine-1\trunning\t-\t-\taaaaaaaaaaaa\n\
             web\tmachine-1\trunning\t-\t-\tbbbbbbbbbbbb\n\
             web\tmachine-1\trunning\t-\t-\tcccccccccccc\n\
             web\tmachine-1\trunning\t-\t-\tdddddddddddd\n\
             web\tmachine-1\texited with code 0\t-\t-\teeeeeeeeeeee\n"
                .into(),
            vec![None; 5]
        )
    );
    assert_eq!(
        render(&superseded(&['b', 'e'])),
        (
            "SERVICE\tSERVER\tSTATE\tRESTARTS\tUP\tCONTAINER\n\
             web\tmachine-1\trunning\t-\t-\taaaaaaaaaaaa\n\
             web\tmachine-1\tdraining 1\t-\t-\t-\n\
             web\tmachine-1\trunning\t-\t-\tcccccccccccc\n\
             web\tmachine-1\trunning\t-\t-\tdddddddddddd\n\
             web\tmachine-1\texited with code 0\t-\t-\teeeeeeeeeeee\n"
                .into(),
            vec![None, yes.clone(), None, None, None]
        )
    );
    assert_eq!(
        render(&superseded(&['a', 'b', 'c'])),
        (
            "SERVICE\tSERVER\tSTATE\tRESTARTS\tUP\tCONTAINER\n\
             web\tmachine-1\tdraining 3\t-\t-\t-\n\
             web\tmachine-1\trunning\t-\t-\tdddddddddddd\n\
             web\tmachine-1\texited with code 0\t-\t-\teeeeeeeeeeee\n"
                .into(),
            vec![yes.clone(), yes.clone(), yes, None, None]
        )
    );
}

#[test]
fn ps_lists_each_service_of_a_server_that_did_not_answer_as_unknown() {
    let running = || ContainerRuntimeObservation::Running {
        health: HealthObservation::NotConfigured,
    };
    let stored = [
        observation('a', 'b', "db", running()),
        observation('c', 'b', "db", running()),
        hook_observation(
            'e',
            'b',
            "db",
            ContainerRuntimeObservation::Exited { code: 0 },
        ),
        observation('1', 'd', "worker", running()),
        observation('2', 'f', "web", running()),
    ];
    let observed = |hex: char, name: &str, membership| {
        MachineObservation::new(crate::global_fixtures::machine(hex, name), membership)
    };
    let machines = [
        observed('b', "machine-1", MembershipObservation::Down),
        observed('d', "machine-2", MembershipObservation::Up),
        observed('f', "machine-3", MembershipObservation::Up),
    ];
    let gaps = Gaps::from_parts(
        vec![
            MachineFailure {
                machine_id: machines[1].machine.id,
                error: RpcError::unanswered_target(
                    ployz_core::RpcErrorCode::Unavailable,
                    "Server machine-2 did not respond".to_owned(),
                ),
            },
            MachineFailure {
                machine_id: machines[2].machine.id,
                error: RpcError::docker_down(),
            },
        ],
        vec![machines[0].machine.id],
    );
    let unheard = silent_services(&stored, &gaps, &machines)
        .into_iter()
        .collect::<Vec<_>>();
    let names = machines
        .iter()
        .map(|observed| (observed.machine.id, &observed.machine.name))
        .collect();
    let mut out = Vec::new();
    process_table(
        &[],
        &unheard,
        Some(&scoped(&[])),
        &names,
        &HashSet::new(),
        chrono::Utc::now(),
    )
    .write(&mut out, false)
    .unwrap();
    assert_eq!(
        String::from_utf8(out).unwrap(),
        "SERVICE\tSERVER\tSTATE\tRESTARTS\tUP\n\
         db\tmachine-1\tunknown (machine-1 down)\t-\t-\n\
         web\tmachine-3\tunknown (Docker stopped on machine-3)\t-\t-\n\
         worker\tmachine-2\tunknown (machine-2 not answering)\t-\t-\n"
    );
    assert_eq!(
        serde_json::to_value(unheard.iter().map(Listed::Unheard).collect::<Vec<_>>()).unwrap(),
        json!([
            { "service": "app/db", "machine_id": "b".repeat(32), "server": "down" },
            { "service": "app/web", "machine_id": "f".repeat(32), "server": "docker_stopped" },
            { "service": "app/worker", "machine_id": "d".repeat(32), "server": "not_answering" },
        ])
    );
}

#[test]
fn lifecycle_selectors_deduplicate_names_and_ids() {
    let container = observation('a', 'a', "api", ContainerRuntimeObservation::Created);
    let service_id = container.service_id();
    let services = vec![ployz_core::ServiceObservation {
        identity: container.identity(),
        service_id,
        containers: vec![ServiceContainer::try_from(container).unwrap()],
        hook_containers: Vec::new(),
    }];
    let selectors = vec![
        ServiceSelector::parse("api").unwrap(),
        ServiceSelector::from(&service_id),
    ];

    assert_eq!(select_services(&services, &selectors).unwrap().len(), 1);
}

fn names<'a>(containers: &'a [ContainerRef<'a>]) -> Vec<&'a str> {
    containers
        .iter()
        .map(|container| container.as_observation().resolved_spec.name.as_str())
        .collect()
}

fn hook_observation(
    id: char,
    machine: char,
    name: &str,
    runtime: ContainerRuntimeObservation,
) -> ployz_core::ContainerObservation {
    let mut observation = observation(id, machine, name, runtime);
    observation
        .try_update(|parts| parts.kind = ployz_core::ContainerKind::PreDeployHook)
        .unwrap();
    observation
}

/// The `app` Namespace, with each Service's name now and its runtime name.
fn scoped(services: &[(&str, &str)]) -> crate::handlers::operator::Scoped {
    crate::handlers::operator::Scoped {
        project: ployz_store::ProjectName::parse("shop").unwrap(),
        environment: ployz_store::EnvironmentName::parse("production").unwrap(),
        namespace: ployz_core::Namespace::parse("app").unwrap(),
        services: services
            .iter()
            .map(|(name, runtime)| (name.parse().unwrap(), runtime.parse().unwrap()))
            .collect(),
        authored: None,
    }
}

fn observation(
    id: char,
    machine: char,
    name: &str,
    runtime: ContainerRuntimeObservation,
) -> ployz_core::ContainerObservation {
    let service_id = ServiceId::parse(id.to_string().repeat(32)).unwrap();
    let service_name = ServiceName::parse(name).unwrap();
    ployz_core::ContainerObservation::try_from(ployz_core::ContainerObservationParts {
        rotation: None,
        r#gen: None,
        container_id: ployz_core::ContainerId::parse(id.to_string().repeat(64)).unwrap(),
        display_name: name.into(),
        created_at_unix_nanos: 0,
        machine_id: MachineId::parse(machine.to_string().repeat(32)).unwrap(),
        namespace: ployz_core::Namespace::parse("app").unwrap(),
        kind: ployz_core::ContainerKind::ServiceContainer,
        runtime,
        effective_healthcheck: None,
        resolved_spec: serde_json::from_value(json!({
            "service_id": service_id,
            "name": service_name,
            "mode": { "mode": "replicated", "replicas": 1 },
            "container": { "image": "alpine:3.23.3", "pull_policy": "missing" }
        }))
        .unwrap(),
        address: None,
        labels: Default::default(),
        stopped: false,
        run: None,
        log_driver: None,
        admission: None,
        replaced_by: None,
        handed_off: None,
    })
    .unwrap()
}

#[test]
fn action_result_keeps_machine_failures_apart_from_container_failures() {
    let failed_id = MachineId::parse("2".repeat(32)).unwrap();
    let error = RpcError::unavailable("offline");
    let live = derive_live_services(PartialResult::<Vec<ployz_core::ContainerObservation>, _> {
        successes: Vec::new(),
        failures: vec![MachineFailure {
            machine_id: failed_id,
            error: error.clone(),
        }],
        omissions: Vec::new(),
    });
    let container_id = ContainerId::parse("c".repeat(64)).unwrap();
    let outcome = ServiceActionOutcome {
        containers: Vec::new(),
        container_failures: vec![ContainerFailure {
            machine_id: failed_id,
            container_id,
            error: error.clone(),
        }],
        partial: true,
        interrupted: false,
        untouched: 0,
    };
    assert_eq!(
        serde_json::to_value(outcome.result(&live)).unwrap(),
        json!({
            "containers": [],
            "container_failures": [{
                "machine_id": failed_id,
                "container_id": container_id,
                "error": error,
            }],
            "untouched": [],
            "failures": [{ "machine_id": failed_id, "error": error }],
            "omitted": [],
        })
    );
}

#[test]
fn out_running_copy_is_draining() {
    let running = || ContainerRuntimeObservation::Running {
        health: HealthObservation::Healthy,
    };
    let copy = |id, rotation, runtime| {
        let mut copy = observation(id, 'f', "api", runtime);
        copy.try_update(|parts| parts.rotation = rotation).unwrap();
        ServiceContainer::try_from(copy).unwrap()
    };
    let copies = [
        copy('a', Some(CopyRotation::In), running()),
        copy('b', Some(CopyRotation::Out), running()),
        copy(
            'c',
            Some(CopyRotation::Out),
            ContainerRuntimeObservation::Exited { code: 0 },
        ),
        copy('d', None, running()),
    ];
    let live = derive_live_services(PartialResult::<_, RpcError> {
        successes: vec![ployz_core::MachineSuccess {
            machine_id: MachineId::parse("f".repeat(32)).unwrap(),
            value: copies
                .iter()
                .map(ServiceContainer::as_observation)
                .cloned()
                .collect(),
        }],
        failures: Vec::new(),
        omissions: Vec::new(),
    });
    let services = live.services();
    let services = services.iter().collect::<Vec<_>>();
    let retiring = retiring(&services);
    let out = |id: char| ContainerId::parse(id.to_string().repeat(64)).unwrap();
    assert_eq!(retiring, HashSet::from([out('b'), out('c')]));
    let containers = copies.iter().map(ContainerRef::Service).collect::<Vec<_>>();
    let draining = process_rows(&containers, &retiring)
        .iter()
        .filter(|row| row.draining)
        .map(|row| row.container.container_id)
        .collect::<Vec<_>>();
    assert_eq!(
        draining,
        [out('b')],
        "only an Out copy that still runs drains"
    );
}

fn changed(partial: bool) -> ServiceActionOutcome {
    ServiceActionOutcome {
        containers: Vec::new(),
        container_failures: Vec::new(),
        partial,
        interrupted: false,
        untouched: 0,
    }
}

#[tokio::test]
async fn a_lifecycle_cancelled_before_its_first_step_exits_cancelled() {
    let cancellation = CancellationToken::new();
    cancellation.cancel();
    let outcome = run_batches(&[()], &cancellation, |()| async { Ok(changed(false)) })
        .await
        .unwrap();
    assert!(outcome.partial);
    assert_eq!(cancelled_exit(&outcome), 130);
}

#[tokio::test]
async fn a_lifecycle_cancelled_between_batches_exits_cancelled() {
    let cancellation = CancellationToken::new();
    let mut steps = 0;
    let outcome = run_batches(&[(), ()], &cancellation, |()| {
        steps += 1;
        cancellation.cancel();
        async { Ok(changed(false)) }
    })
    .await
    .unwrap();
    assert_eq!(steps, 1);
    assert!(outcome.partial);
    assert_eq!(cancelled_exit(&outcome), 130);
}

/// Ctrl-C during the last step ends no later step, but it still ends the command as cancelled.
#[tokio::test]
async fn a_lifecycle_cancelled_during_its_last_step_exits_cancelled() {
    let cancellation = CancellationToken::new();
    let outcome = run_batches(&[()], &cancellation, |()| {
        cancellation.cancel();
        async { Ok(changed(true)) }
    })
    .await
    .unwrap();
    assert_eq!(cancelled_exit(&outcome), 130);
}

fn cancelled_exit(outcome: &ServiceActionOutcome) -> u8 {
    crate::ui::after_result(&outcome.finish().unwrap_err())
}

/// Restart three copies where the copy at `failing` does not come back: the copies
/// after it are never restarted and count as untouched, and the command exits partial.
async fn restart_failing_copy(failing: usize) {
    let failed = || ServiceActionOutcome {
        container_failures: vec![ContainerFailure {
            machine_id: MachineId::parse("a".repeat(32)).unwrap(),
            container_id: ContainerId::parse("c".repeat(64)).unwrap(),
            error: RpcError::unavailable("The Container's healthcheck did not pass."),
        }],
        ..changed(true)
    };
    let mut restarted = Vec::new();
    let outcome = run_batches(&[0, 1, 2], &CancellationToken::new(), |copy| {
        restarted.push(*copy);
        let step = if *copy == failing {
            failed()
        } else {
            changed(false)
        };
        async { Ok(step) }
    })
    .await
    .unwrap();
    assert_eq!(restarted, (0..=failing).collect::<Vec<_>>());
    assert_eq!(outcome.untouched, 2 - failing);
    assert_eq!(outcome.container_failures.len(), 1);
    let error = outcome.finish().unwrap_err();
    assert_eq!(error.printed_exit(), Some(crate::ui::PARTIAL_EXIT));
}

#[tokio::test]
async fn a_restart_stops_at_a_middle_copy_that_does_not_come_back() {
    restart_failing_copy(1).await;
}

#[test]
fn a_stop_signal_docker_would_refuse_is_refused_before_any_server() {
    for command in ["stop", "restart"] {
        let signal = |signal: &str| {
            crate::cli::command()
                .try_get_matches_from(["ployz", "service", command, "api", "--signal", signal])
        };
        for refused in [
            "NOPE",
            "SIGNOPE",
            "SIGSIGTERM",
            "0",
            "65",
            "TERM9",
            "RTMAX-15",
            "RTMIN+16",
            "RTMIN+0",
            "RTMIN+01",
            "RTMIN++1",
        ] {
            let error = signal(refused).unwrap_err();
            assert_eq!(
                error.kind(),
                clap::error::ErrorKind::ValueValidation,
                "{refused}"
            );
            assert!(
                error
                    .to_string()
                    .contains("a signal name like SIGTERM or SIGINT, or a number"),
                "{error}"
            );
        }
        for taken in [
            "SIGTERM",
            "SIGINT",
            "term",
            "KILL",
            "sigusr1",
            "9",
            "15",
            "SIGRTMIN+3",
            "RTMAX-1",
        ] {
            let matches = signal(taken).unwrap();
            assert_eq!(
                leaf_matches(&matches)
                    .get_one::<String>("signal")
                    .map(String::as_str),
                Some(taken),
                "{taken} reaches Docker as typed"
            );
        }
    }
}

#[test]
fn a_volume_refusal_names_a_volume_move_that_runs_as_printed() {
    for (scope, printed, mirror) in [
        (
            vec![],
            "ployz volume move data --to s2",
            "ployz volume mirror --to s2 --wait data",
        ),
        (
            vec!["--project", "shop", "--env", "production"],
            "ployz volume move data --to s2 --project shop --env production",
            "ployz volume mirror --to s2 --wait --project shop --env production data",
        ),
    ] {
        let mut argv = vec!["ployz", "service", "move", "db", "--to", "s2"];
        argv.extend(&scope);
        let matches = crate::cli::command().try_get_matches_from(argv).unwrap();

        let line = move_copy::volume_move_line(
            leaf_matches(&matches),
            &ployz_store::VolumeName::parse("data").unwrap(),
            &ployz_core::MachineName::parse("s2").unwrap(),
        );

        assert_eq!(line, printed);
        crate::cli::command()
            .try_get_matches_from(line.split(' '))
            .unwrap();

        let line = move_copy::mirror_line(
            leaf_matches(&matches),
            &ployz_store::VolumeName::parse("data").unwrap(),
            &ployz_core::MachineName::parse("s2").unwrap(),
        );

        assert_eq!(line, mirror);
        crate::cli::command()
            .try_get_matches_from(line.split(' '))
            .unwrap();
    }

    let matches = crate::cli::command()
        .try_get_matches_from(["ployz", "service", "move", "db", "--to", "s2"])
        .unwrap();
    let line = move_copy::mirror_line(
        leaf_matches(&matches),
        &ployz_store::VolumeName::parse("rm").unwrap(),
        &ployz_core::MachineName::parse("s2").unwrap(),
    );
    let parsed = crate::cli::command()
        .try_get_matches_from(line.split(' '))
        .unwrap();
    assert_eq!(
        leaf_matches(&parsed)
            .get_one::<String>("volume")
            .map(String::as_str),
        Some("rm")
    );
}

#[test]
fn a_volume_hint_names_the_mounted_volume_only_when_its_name_picks_it() {
    let volume = |id: &str, name: &str| ployz_store::VolumeSummary {
        id: ployz_store::VolumeId::parse(id).unwrap(),
        name: ployz_store::VolumeName::parse(name).unwrap(),
        storage: ployz_core::config::VolumeKind::Docker {},
        shared_writes: false,
    };
    let mounted = volume("b847e3a9-0000-4000-8000-000000000001", "data");
    let reference =
        ployz_core::ServiceVolumeReference::parse("vol-b847e3a9-0000-4000-8000-000000000001")
            .unwrap();
    let volumes = [
        volume(
            "0c1d2e3f-0000-4000-8000-000000000002",
            "vol-b847e3a9-0000-4000-8000-000000000001",
        ),
        mounted.clone(),
    ];

    assert_eq!(
        move_copy::movable_name(&volumes, &reference, |_| Some(mounted.id.clone())),
        Some(mounted.name)
    );
    assert_eq!(
        move_copy::movable_name(&volumes, &reference, |_| {
            Some(ployz_store::VolumeId::parse("5a6b7c8d-0000-4000-8000-000000000003").unwrap())
        }),
        None,
        "a replacement under the same name"
    );
}
