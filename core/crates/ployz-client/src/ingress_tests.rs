use ployz_core::error_chain;
use ployz_core::{
    ContainerRuntimeObservation, IngressPorts, Machine, MembershipObservation, Placement,
    RpcErrorCode,
};

use super::*;
use crate::global_fixtures::{container_id, global_service, machine, running_on};

fn observed(machine: Machine) -> MachineObservation {
    MachineObservation::new(machine, MembershipObservation::Up)
}

fn door(hex: char, name: &str) -> DoorMachine {
    let machine = machine(hex, name);
    DoorMachine {
        id: machine.id,
        name: machine.name,
        supported: true,
        tunnels: true,
    }
}

fn error(code: RpcErrorCode, message: &str) -> RpcError {
    RpcError::new(code, message)
}

fn outcome(runtime: ContainerRuntimeObservation, change: DoorChange) -> DoorOutcome {
    let mut now = running_on(&machine('a', "one"), 'c');
    now.try_update(|parts| parts.runtime = runtime).unwrap();
    DoorOutcome { now, change }
}

fn running(change: DoorChange) -> DoorOutcome {
    outcome(
        ContainerRuntimeObservation::Running {
            health: ployz_core::HealthObservation::Healthy,
        },
        change,
    )
}

fn both(holder: DoorChange, proxy: DoorChange) -> IngressDoorsSet {
    IngressDoorsSet {
        holder: Some(running(holder)),
        proxy: Some(running(proxy)),
        ..IngressDoorsSet::default()
    }
}

fn answered(set: IngressDoorsSet) -> Answer {
    Answer::Set(Box::new(set))
}

fn stopped_at(stage: IngressStage, error: RpcError) -> IngressDoorsSet {
    IngressDoorsSet {
        holder: (stage == IngressStage::Proxy).then(|| running(DoorChange::Created)),
        failure: Some(IngressDoorsFailure { stage, error }),
        ..IngressDoorsSet::default()
    }
}

const PORT_TAKEN: &str = "failed to bind host port 0.0.0.0:80/tcp: address already in use";

#[test]
fn an_unchecked_ingress_names_the_server_and_why() {
    let silent = Failure::from(ConnectError::Rpc(
        crate::connect::TransportError::budget_expired("no reply"),
    ));
    assert_eq!(
        unchecked(&silent, Some("box-node-09c8".into()), None),
        "Server box-node-09c8 isn't answering (no reply)"
    );
    assert_eq!(unchecked(&silent, None, None), error_chain::row(&silent));

    let answered = Failure::from(ConnectError::Remote(error(
        RpcErrorCode::Internal,
        "Docker is down",
    )));
    assert_eq!(
        unchecked(&answered, Some("box-node-09c8".into()), None),
        "Docker is down (on Server box-node-09c8)"
    );

    let local = Failure::usage("no Cluster selected");
    assert_eq!(
        unchecked(&local, Some("box-node-09c8".into()), None),
        error_chain::row(&local)
    );

    let refused = Failure::from(ConnectError::AllFailed {
        relayed: false,
        selection: crate::context::ConnectionSource::Cloud,
        attempts: 1,
        server: Some("web-2".into()),
        retry: ployz_core::Retry::Never,
        reached: false,
        last: Some(Box::new(ConnectError::Io(std::io::Error::from(
            std::io::ErrorKind::ConnectionRefused,
        )))),
    });
    assert_eq!(
        unchecked(&refused, Some("other".into()), None),
        "Server web-2 isn't answering (connection refused)"
    );

    let machine_id = MachineId::parse("1".repeat(32)).unwrap();
    let raw = Failure::from(ConnectError::AllFailed {
        relayed: false,
        selection: crate::context::ConnectionSource::Cloud,
        attempts: 1,
        server: Some(machine_id.to_string()),
        retry: ployz_core::Retry::Never,
        reached: false,
        last: Some(Box::new(ConnectError::Io(std::io::Error::from(
            std::io::ErrorKind::ConnectionRefused,
        )))),
    });
    let machine_name = MachineName::parse("machine-1").unwrap();
    assert_eq!(
        unchecked(
            &raw,
            Some(machine_id.to_string()),
            Some((&machine_id, &machine_name))
        ),
        "Server machine-1 isn't answering (connection refused)"
    );
    assert_eq!(
        unchecked(&raw, Some(machine_id.to_string()), None),
        format!("Server {machine_id} isn't answering (connection refused)")
    );
    let id_shaped_name = "2".repeat(32);
    let other_name = MachineName::parse("machine-2").unwrap();
    assert_eq!(
        unchecked(
            &silent,
            Some(id_shaped_name.clone()),
            Some((&machine_id, &other_name)),
        ),
        format!("Server {id_shaped_name} isn't answering (no reply)")
    );
}

// Catches the Ingress Proxy being set on a Server without the role, one that is leaving
// or unreachable, or a Server with an older daemon being asked at all.
#[test]
fn only_reachable_staying_ingress_servers_get_doors() {
    let with_role = observed(machine('a', "one"));
    let mut without_role = observed(machine('b', "two"));
    without_role.machine.accepts_ingress = false;
    let mut leaving = observed(machine('c', "three"));
    leaving.machine.runtime.leaving = true;
    let down = MachineObservation::new(machine('d', "four"), MembershipObservation::Down);
    let mut older = observed(machine('e', "five"));
    older.machine.runtime.capabilities = ["ployz.something.else.v1".to_owned()].into();
    let mut newer = observed(machine('f', "six"));
    newer.machine.runtime.capabilities = [SET_INGRESS_DOORS_CAPABILITY.to_owned()].into();

    let doors = door_machines(&[with_role, without_role, leaving, down, older, newer]);

    assert_eq!(
        doors
            .iter()
            .map(|door| (door.name.to_string(), door.supported))
            .collect::<Vec<_>>(),
        [
            ("one".to_owned(), true),
            ("five".to_owned(), false),
            ("six".to_owned(), true),
        ]
    );
}

// Catches a command allocating a new proxy id while one is observed, which would make
// every Server replace its holder.
#[test]
fn the_newest_observed_proxy_is_the_one_every_server_follows() {
    let one = machine('a', "one");
    let ingress = |id, created_at, hex| {
        let mut copy = running_on(&one, hex);
        copy.try_update(|parts| parts.created_at_unix_nanos = created_at)
            .unwrap();
        global_service(
            QualifiedService::system_ingress(),
            id,
            Placement::default(),
            copy,
        )
    };
    let user = global_service(
        crate::global_fixtures::qualified("app", "api"),
        'f',
        Placement::default(),
        running_on(&one, 'e'),
    );

    let services = [ingress('1', 1, 'b'), user, ingress('2', 2, 'c')];

    assert_eq!(
        proxy_service(&services),
        crate::global_fixtures::service_id('2')
    );
    assert_ne!(proxy_service(&[]), proxy_service(&[]));
}

// Catches the newest-copy tie-break drifting: copies created in the same nanosecond are
// told apart by the larger Container ID, however the observations are ordered.
#[test]
fn a_creation_tie_between_proxy_copies_goes_to_the_larger_container_id() {
    let one = machine('a', "one");
    let ingress = |id, hex| {
        global_service(
            QualifiedService::system_ingress(),
            id,
            Placement::default(),
            running_on(&one, hex),
        )
    };

    for services in [
        [ingress('1', 'b'), ingress('2', 'c')],
        [ingress('2', 'c'), ingress('1', 'b')],
    ] {
        assert_eq!(
            proxy_service(&services),
            crate::global_fixtures::service_id('2')
        );
    }
}

// Catches a holder that couldn't bind 80 or 443 reading as anything but a taken port, and
// a Caddy failure reading as one.
#[test]
fn only_the_holder_stage_finds_a_port_taken() {
    let mut held = error(RpcErrorCode::Internal, "Docker operation failed");
    held.cause = vec![PORT_TAKEN.into()];
    let Some(IngressFailure::PortTaken { cause }) =
        failure_of(&stopped_at(IngressStage::Holder, held.clone()))
    else {
        panic!("a holder that can't bind is a taken port");
    };
    assert!(cause.contains("address already in use"), "{cause}");

    assert!(matches!(
        failure_of(&stopped_at(IngressStage::Proxy, held)),
        Some(IngressFailure::Failed { .. })
    ));
    // InvalidArgument covers more than ports, so the code alone says nothing.
    assert!(matches!(
        failure_of(&stopped_at(
            IngressStage::Holder,
            error(RpcErrorCode::InvalidArgument, "invalid mount config")
        )),
        Some(IngressFailure::Failed { .. })
    ));
}

#[test]
fn a_caddy_that_isnt_running_says_how() {
    let restarting = IngressDoorsSet {
        holder: Some(running(DoorChange::Unchanged)),
        proxy: Some(outcome(
            ContainerRuntimeObservation::Restarting,
            DoorChange::Created,
        )),
        ..IngressDoorsSet::default()
    };
    let Some(IngressFailure::Failed { cause }) = failure_of(&restarting) else {
        panic!("a restarting Caddy failed");
    };
    assert!(cause.contains("keeps crashing"), "{cause}");
    assert!(
        cause.contains(&format!("docker logs {}", container_id('c'))),
        "{cause}"
    );

    let exited = IngressDoorsSet {
        holder: Some(running(DoorChange::Unchanged)),
        proxy: Some(outcome(
            ContainerRuntimeObservation::Exited { code: 1 },
            DoorChange::Created,
        )),
        ..IngressDoorsSet::default()
    };
    let Some(IngressFailure::Failed { cause }) = failure_of(&exited) else {
        panic!("an exited Caddy failed");
    };
    assert!(cause.contains("stopped right after starting"), "{cause}");

    let half = IngressDoorsSet {
        holder: Some(running(DoorChange::Created)),
        ..IngressDoorsSet::default()
    };
    assert!(matches!(
        failure_of(&half),
        Some(IngressFailure::Failed { cause }) if cause.contains("no Ingress Proxy Caddy")
    ));
    assert_eq!(
        failure_of(&both(DoorChange::Unchanged, DoorChange::Unchanged)),
        None
    );
}

// Catches a Deploy reporting a repair on a Server whose Ingress Proxy already ran, or
// missing one the daemon made.
#[test]
fn a_deploy_reports_what_each_daemon_did() {
    let one = door('a', "one");
    let repair = |action, failure| {
        Ok(Some(IngressRepair {
            machine: one.id,
            server: "one".into(),
            action,
            failure,
        }))
    };

    assert_eq!(
        checked(
            &one,
            answered(both(DoorChange::Unchanged, DoorChange::Unchanged))
        ),
        Ok(None)
    );
    assert_eq!(
        checked(
            &one,
            answered(both(DoorChange::Unchanged, DoorChange::Rejoined))
        ),
        repair(IngressAction::Start, None)
    );
    assert_eq!(
        checked(
            &one,
            answered(both(DoorChange::Started, DoorChange::Created))
        ),
        repair(IngressAction::Create, None)
    );
    assert!(matches!(
        checked(
            &one,
            answered(stopped_at(
                IngressStage::Holder,
                error(RpcErrorCode::Internal, PORT_TAKEN)
            ))
        ),
        Ok(Some(IngressRepair {
            failure: Some(IngressFailure::PortTaken { .. }),
            ..
        }))
    ));
    assert_eq!(
        checked(
            &one,
            Answer::Refused(error(RpcErrorCode::Internal, "Docker is down"))
        ),
        repair(
            IngressAction::Create,
            Some(IngressFailure::Failed {
                cause: "Docker is down".into()
            })
        )
    );
}

// Catches an older daemon, a silent Server or a cancelled Deploy being reported as a
// failed repair when nothing on that Server is known.
#[test]
fn a_server_nothing_is_known_about_is_unchecked() {
    let one = door('a', "one");

    let Err(older) = checked(
        &one,
        Answer::Refused(unsupported(&one.name, SET_INGRESS_DOORS_CAPABILITY)),
    ) else {
        panic!("an older daemon is unchecked");
    };
    assert_eq!(
        older,
        "Server one needs a newer Ployz. It cannot serve ployz.ingress.doors.v1."
    );

    let silent = RpcError::unanswered_target(RpcErrorCode::Unavailable, "no reply".into());
    let Err(cause) = checked(&one, Answer::Refused(silent)) else {
        panic!("a silent Server is unchecked");
    };
    assert!(cause.starts_with("Server one isn't answering"), "{cause}");

    let Err(cause) = checked(&one, Answer::Cancelled) else {
        panic!("a cancelled Deploy leaves it unchecked");
    };
    assert!(cause.contains("cancelled"), "{cause}");
}

// Catches `server set` taking the role back for a failure that isn't the role's, or
// keeping it when the Server's ports are taken.
#[test]
#[expect(clippy::indexing_slicing, reason = "A fixed fixture.")]
fn a_failed_follow_names_each_server_and_how_its_start_failed() {
    let machines = vec![door('a', "one"), door('b', "two"), door('c', "three")];
    let answers = vec![
        answered(stopped_at(
            IngressStage::Holder,
            error(RpcErrorCode::Internal, PORT_TAKEN),
        )),
        answered(both(DoorChange::Unchanged, DoorChange::Unchanged)),
        answered(stopped_at(
            IngressStage::Holder,
            error(RpcErrorCode::InvalidArgument, "invalid mount config"),
        )),
    ];

    let failure = followed(machines.clone(), answers).unwrap_err();

    let diagnostic = failure
        .failure
        .diagnostic()
        .expect("a failed follow is diagnosed");
    assert_eq!(diagnostic.failed_machine, Some(machines[0].id));
    assert_eq!(diagnostic.start_failure, Some(StartFailure::PortTaken));
    assert_eq!(
        diagnostic
            .failures
            .iter()
            .map(|detail| detail.message.as_str())
            .collect::<Vec<_>>(),
        [
            "The Ingress Proxy on one isn't running.",
            "The Ingress Proxy on three isn't running."
        ]
    );

    let refused = followed(
        vec![machines[2].clone()],
        vec![answered(stopped_at(
            IngressStage::Holder,
            error(RpcErrorCode::InvalidArgument, "invalid mount config"),
        ))],
    )
    .unwrap_err();
    assert_eq!(refused.failure.diagnostic().unwrap().start_failure, None);

    let crashing = followed(
        vec![machines[1].clone()],
        vec![answered(IngressDoorsSet {
            holder: Some(running(DoorChange::Created)),
            proxy: Some(outcome(
                ContainerRuntimeObservation::Restarting,
                DoorChange::Created,
            )),
            ..IngressDoorsSet::default()
        })],
    )
    .unwrap_err();
    assert_eq!(
        crashing.failure.diagnostic().unwrap().start_failure,
        Some(StartFailure::Unhealthy)
    );

    assert!(
        !failure.only_elsewhere(&machines[2].id),
        "a founding Server that failed after another holds publication back"
    );
    assert!(failure.only_elsewhere(&machines[1].id));
    assert!(!NotFollowed::from(Failure::unavailable("unobserved")).only_elsewhere(&machines[1].id));

    let fine = followed(
        vec![machines[1].clone()],
        vec![answered(both(DoorChange::Created, DoorChange::Created))],
    )
    .unwrap();
    assert_eq!(fine.len(), 1);
    assert_eq!(fine[0].server.to_string(), "two");
}

/// A one-Server fleet whose Ingress Proxy holder runs and whose Caddy is in `caddy`.
fn fleet_with_caddy(
    caddy: ployz_testkit::fake_fleet::RunState,
) -> ployz_testkit::fake_fleet::FleetFile {
    serde_json::from_value(serde_json::json!({"machines": [{
        "name": "edge", "id": "1".repeat(32), "version": "0.4.0", "online": true,
        "containers": [
            {"id": "edge-ingress-holder", "namespace": "ployz-system",
             "service": "ingress-holder", "image": "pause", "state": "running"},
            {"id": "edge-ingress", "namespace": "ployz-system", "service": "ingress",
             "image": "caddy", "state": caddy},
        ],
    }]}))
    .unwrap()
}

#[tokio::test]
async fn a_deploy_sets_the_doors_only_where_caddy_is_at_rest() {
    use ployz_testkit::fake_fleet::{FakeFleet, RunState, Scenario};
    for (caddy, sets) in [(RunState::Running, 0), (RunState::Exited, 1)] {
        let sockets = tempfile::tempdir().unwrap();
        let fleet = FakeFleet::start(
            fleet_with_caddy(caddy),
            Scenario::default(),
            sockets.path(),
            None,
        )
        .unwrap();
        let socket = fleet.socket(&MachineName::parse("edge").unwrap()).unwrap();
        let mut client = crate::connect::connect_selected_with(
            crate::context::SelectedConnections {
                source: crate::context::ConnectionSource::Direct,
                connections: vec![crate::context::Connection::unix(socket).unwrap()],
            },
            std::sync::Arc::new(crate::connect::SystemConnector::default()),
        )
        .await
        .unwrap();

        let check = fill_slots(&mut client, &[], &CancellationToken::new())
            .await
            .unwrap();

        let set = fleet
            .ledger()
            .unwrap()
            .into_iter()
            .filter(|entry| entry.command == "set_ingress_doors")
            .count();
        assert_eq!(set, sets, "{caddy:?}: {check:?}");
        assert!(check.unchecked.is_empty(), "{caddy:?}: {check:?}");
        let actions = check
            .repairs
            .iter()
            .map(|repair| (repair.action, repair.failure.is_none()))
            .collect::<Vec<_>>();
        let expected = match caddy {
            RunState::Running => vec![],
            RunState::Exited => vec![(IngressAction::Start, true)],
        };
        assert_eq!(actions, expected, "{caddy:?}: {check:?}");
    }
}

fn ingress_fleet(
    servers: usize,
    caddy: impl Fn(usize) -> ployz_testkit::fake_fleet::RunState,
) -> ployz_testkit::fake_fleet::FleetFile {
    let machines = (0..servers)
        .map(|index| {
            serde_json::json!({
                "name": format!("m{index}"), "id": format!("{:032x}", index + 1),
                "version": "0.4.0", "online": true,
                "containers": [
                    {"id": format!("m{index}-ingress-holder"), "namespace": "ployz-system",
                     "service": "ingress-holder", "image": "pause", "state": "running"},
                    {"id": format!("m{index}-ingress"), "namespace": "ployz-system",
                     "service": "ingress", "image": "caddy", "state": caddy(index)},
                ],
            })
        })
        .collect::<Vec<_>>();
    serde_json::from_value(serde_json::json!({ "machines": machines })).unwrap()
}

#[tokio::test]
async fn the_ingress_check_asks_only_servers_whose_stored_proxy_is_not_running() {
    use ployz_testkit::fake_fleet::{FakeFleet, RunState, Scenario};
    for (servers, at_rest, declared) in
        [(250, None, false), (5, Some(3), false), (5, Some(3), true)]
    {
        let sockets = tempfile::tempdir().unwrap();
        let fleet = FakeFleet::start(
            ingress_fleet(servers, |index| {
                if Some(index) == at_rest {
                    RunState::Exited
                } else {
                    RunState::Running
                }
            }),
            Scenario::default(),
            sockets.path(),
            None,
        )
        .unwrap();
        let socket = fleet.socket(&MachineName::parse("m0").unwrap()).unwrap();
        let mut client = crate::connect::connect_selected_with(
            crate::context::SelectedConnections {
                source: crate::context::ConnectionSource::Direct,
                connections: vec![crate::context::Connection::unix(socket).unwrap()],
            },
            std::sync::Arc::new(crate::connect::SystemConnector::default()),
        )
        .await
        .unwrap();
        if declared {
            declare_founding_closed(&mut client).await.unwrap();
        }
        let before = fleet.ledger().unwrap().len();

        let check = fill_slots(&mut client, &[], &CancellationToken::new())
            .await
            .unwrap();

        let calls = fleet.ledger().unwrap().split_off(before);
        let asked = |command: &str| {
            calls
                .iter()
                .filter(|entry| entry.command == command)
                .map(|entry| entry.machine.to_string())
                .collect::<Vec<_>>()
        };
        assert!(check.unchecked.is_empty(), "{check:?}");
        match at_rest {
            None => {
                assert!(check.repairs.is_empty(), "{check:?}");
                assert!(
                    calls.iter().all(|entry| entry.machine.to_string() == "m0"),
                    "{:?}",
                    calls
                        .iter()
                        .map(|entry| (&entry.machine, &entry.command))
                        .collect::<Vec<_>>()
                );
                assert!(calls.len() <= 4, "{}", calls.len());
            }
            Some(index) => {
                assert_eq!(asked("set_ingress_doors"), vec![format!("m{index}")]);
                if declared {
                    assert_eq!(asked("list_containers"), vec![format!("m{index}")]);
                }
                let actions = check
                    .repairs
                    .iter()
                    .map(|repair| repair.action)
                    .collect::<Vec<_>>();
                assert_eq!(actions, vec![IngressAction::Start], "{check:?}");
            }
        }
    }
}

#[tokio::test]
async fn a_server_asked_for_by_name_is_listed_even_when_its_stored_proxy_runs() {
    use ployz_testkit::fake_fleet::{FakeFleet, RunState, Scenario};
    let sockets = tempfile::tempdir().unwrap();
    let fleet = FakeFleet::start(
        ingress_fleet(3, |_| RunState::Running),
        Scenario::default(),
        sockets.path(),
        None,
    )
    .unwrap();
    let socket = fleet.socket(&MachineName::parse("m0").unwrap()).unwrap();
    let mut client = crate::connect::connect_selected_with(
        crate::context::SelectedConnections {
            source: crate::context::ConnectionSource::Direct,
            connections: vec![crate::context::Connection::unix(socket).unwrap()],
        },
        std::sync::Arc::new(crate::connect::SystemConnector::default()),
    )
    .await
    .unwrap();
    let before = fleet.ledger().unwrap().len();
    let asked = MachineId::parse(format!("{:032x}", 3)).unwrap();

    fill_slots(&mut client, &[asked], &CancellationToken::new())
        .await
        .unwrap();

    let listed = fleet
        .ledger()
        .unwrap()
        .split_off(before)
        .into_iter()
        .filter(|entry| entry.command == "list_containers")
        .map(|entry| entry.machine.to_string())
        .collect::<Vec<_>>();
    assert_eq!(listed, vec!["m2".to_owned()]);
}

async fn entry_of(fleet: &ployz_testkit::fake_fleet::FakeFleet) -> crate::connect::Client {
    let socket = fleet.socket(&MachineName::parse("edge").unwrap()).unwrap();
    crate::connect::connect_selected_with(
        crate::context::SelectedConnections {
            source: crate::context::ConnectionSource::Direct,
            connections: vec![crate::context::Connection::unix(socket).unwrap()],
        },
        std::sync::Arc::new(crate::connect::SystemConnector::default()),
    )
    .await
    .unwrap()
}

fn commands(fleet: &ployz_testkit::fake_fleet::FakeFleet) -> Vec<String> {
    fleet
        .ledger()
        .unwrap()
        .into_iter()
        .map(|entry| entry.command)
        .filter(|command| command.starts_with("set_"))
        .collect()
}

#[tokio::test]
async fn a_switch_declares_the_final_doors_once_before_it_sets_any_server() {
    use ployz_testkit::fake_fleet::{FakeFleet, RunState, Scenario};
    let sockets = tempfile::tempdir().unwrap();
    let fleet = FakeFleet::start(
        fleet_with_caddy(RunState::Running),
        Scenario::default(),
        sockets.path(),
        None,
    )
    .unwrap();
    let mut client = entry_of(&fleet).await;
    let observed = observe_doors(&mut client).await.unwrap();
    assert_eq!(observed.declared, None);
    assert_eq!(observed.declaration, Declaration::Entry);
    let tunnel = ClusterDoors {
        doors: IngressDoors::tunnel(),
        sealed_token: Some(ployz_core::Ciphertext::from_bytes(vec![9; 48])),
    };

    let changed = use_doors(&mut client, observed, tunnel, &CancellationToken::new())
        .await
        .unwrap();

    assert!(changed.failures.is_empty(), "{changed:?}");
    assert_eq!(
        fleet.declared_doors().unwrap(),
        Some(IngressDoors::tunnel())
    );
    let commands = commands(&fleet);
    assert_eq!(
        commands.first().map(String::as_str),
        Some("set_cluster_doors")
    );
    assert_eq!(
        commands
            .iter()
            .filter(|command| *command == "set_cluster_doors")
            .count(),
        1,
        "the interim Doors are never declared: {commands:?}"
    );

    let rerun = observe_doors(&mut client).await.unwrap();
    assert_eq!(rerun.declared, Some(IngressDoors::tunnel()));
    assert_eq!(rerun.cluster.doors, IngressDoors::tunnel());
    let again = ClusterDoors {
        doors: IngressDoors::tunnel(),
        sealed_token: Some(ployz_core::Ciphertext::from_bytes(vec![9; 48])),
    };
    use_doors(&mut client, rerun, again, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        commands_of(&fleet, "set_cluster_doors"),
        2,
        "a rerun declares again, since another operator's declaration may not have reached the entry yet"
    );
    assert_eq!(
        fleet.declared_doors().unwrap(),
        Some(IngressDoors::tunnel())
    );
}

fn commands_of(fleet: &ployz_testkit::fake_fleet::FakeFleet, command: &str) -> usize {
    commands(fleet)
        .iter()
        .filter(|seen| *seen == command)
        .count()
}

#[tokio::test]
async fn a_declaration_whose_reply_is_lost_stops_the_switch_and_stays_declared() {
    use ployz_testkit::fake_fleet::{FakeFleet, Fault, RunState, Scenario};
    let sockets = tempfile::tempdir().unwrap();
    let fleet = FakeFleet::start(
        fleet_with_caddy(RunState::Running),
        Scenario {
            faults: vec![Fault::DropReply {
                machine: MachineName::parse("edge").unwrap(),
                command: "set_cluster_doors".into(),
                nth: std::num::NonZeroU32::MIN,
            }],
            ..Scenario::default()
        },
        sockets.path(),
        None,
    )
    .unwrap();
    let mut client = entry_of(&fleet).await;
    let observed = observe_doors(&mut client).await.unwrap();

    let refused = use_doors(
        &mut client,
        observed,
        ClusterDoors::closed(),
        &CancellationToken::new(),
    )
    .await;

    assert!(refused.is_err());
    assert_eq!(commands_of(&fleet, "set_ingress_doors"), 0);
    // The Machine applied it before the reply was lost, so the Cluster declares it and a rerun converges.
    assert_eq!(
        fleet.declared_doors().unwrap(),
        Some(ClusterDoors::closed().doors)
    );
}

/// How a Server of the upgrading fleet answers SetClusterDoors.
#[derive(Clone, Copy)]
enum Declares {
    Predates,
    Serves,
    Refuses,
    Offline,
}

fn upgrading_fleet(servers: &[(&str, Declares)]) -> ployz_testkit::fake_fleet::FleetFile {
    let machines: Vec<_> = servers
        .iter()
        .enumerate()
        .map(|(index, (name, declares))| {
            serde_json::json!({
                "name": name,
                "id": char::from(b'1' + index as u8).to_string().repeat(32),
                "version": "0.4.0",
                "online": !matches!(declares, Declares::Offline),
                "predates_doors": matches!(declares, Declares::Predates),
                "refuses_doors": matches!(declares, Declares::Refuses),
                "containers": [
                    {"id": format!("{name}-ingress-holder"), "namespace": "ployz-system",
                     "service": "ingress-holder", "image": "pause", "state": "running"},
                    {"id": format!("{name}-ingress"), "namespace": "ployz-system",
                     "service": "ingress", "image": "caddy", "state": "running"},
                ],
            })
        })
        .collect();
    serde_json::from_value(serde_json::json!({ "machines": machines })).unwrap()
}

fn declared_on(fleet: &ployz_testkit::fake_fleet::FakeFleet) -> Vec<String> {
    fleet
        .ledger()
        .unwrap()
        .into_iter()
        .filter(|entry| entry.command == "set_cluster_doors")
        .map(|entry| entry.machine.to_string())
        .collect()
}

#[tokio::test]
async fn an_entry_that_cannot_keep_a_declaration_sets_the_doors_without_one() {
    use ployz_testkit::fake_fleet::{FakeFleet, Scenario};
    let sockets = tempfile::tempdir().unwrap();
    let fleet = FakeFleet::start(
        upgrading_fleet(&[("edge", Declares::Predates), ("old", Declares::Predates)]),
        Scenario::default(),
        sockets.path(),
        None,
    )
    .unwrap();
    let mut client = entry_of(&fleet).await;
    let observed = observe_doors(&mut client).await.unwrap();
    assert_eq!(observed.declaration, Declaration::Unsupported);

    let changed = use_doors(
        &mut client,
        observed,
        ClusterDoors::closed(),
        &CancellationToken::new(),
    )
    .await
    .unwrap();

    assert!(changed.failures.is_empty(), "{changed:?}");
    assert_eq!(commands_of(&fleet, "set_cluster_doors"), 0);
    assert_eq!(commands_of(&fleet, "set_ingress_doors"), 2);
    assert_eq!(fleet.declared_doors().unwrap(), None);
}

#[tokio::test]
async fn an_entry_that_cannot_keep_a_declaration_hands_it_to_a_server_that_can() {
    use ployz_testkit::fake_fleet::{FakeFleet, Scenario};
    let sockets = tempfile::tempdir().unwrap();
    let fleet = FakeFleet::start(
        upgrading_fleet(&[("edge", Declares::Predates), ("upgraded", Declares::Serves)]),
        Scenario::default(),
        sockets.path(),
        None,
    )
    .unwrap();
    let mut client = entry_of(&fleet).await;
    let observed = observe_doors(&mut client).await.unwrap();
    assert!(
        matches!(&observed.declaration, Declaration::Through(through)
            if matches!(through.as_slice(), [only] if only.server.as_str() == "upgraded")),
        "{:?}",
        observed.declaration
    );

    let changed = use_doors(
        &mut client,
        observed,
        ClusterDoors::closed(),
        &CancellationToken::new(),
    )
    .await
    .unwrap();

    assert!(changed.failures.is_empty(), "{changed:?}");
    assert_eq!(declared_on(&fleet), ["upgraded"]);
    assert_eq!(
        fleet.declared_doors().unwrap(),
        Some(ClusterDoors::closed().doors)
    );
    assert!(commands_of(&fleet, "set_ingress_doors") > 0);
}

#[tokio::test]
async fn a_capable_server_that_is_offline_is_no_route_and_no_refusal() {
    use ployz_testkit::fake_fleet::{FakeFleet, Scenario};
    let sockets = tempfile::tempdir().unwrap();
    let fleet = FakeFleet::start(
        upgrading_fleet(&[
            ("edge", Declares::Predates),
            ("upgraded", Declares::Offline),
        ]),
        Scenario::default(),
        sockets.path(),
        None,
    )
    .unwrap();
    let mut client = entry_of(&fleet).await;
    let observed = observe_doors(&mut client).await.unwrap();

    use_doors(
        &mut client,
        observed,
        ClusterDoors::closed(),
        &CancellationToken::new(),
    )
    .await
    .unwrap();

    assert_eq!(declared_on(&fleet), Vec::<String>::new());
    assert_eq!(commands_of(&fleet, "set_ingress_doors"), 1);
}

#[tokio::test]
async fn a_declarer_that_refuses_is_followed_by_the_next_one() {
    use ployz_testkit::fake_fleet::{FakeFleet, Scenario};
    let sockets = tempfile::tempdir().unwrap();
    let fleet = FakeFleet::start(
        upgrading_fleet(&[
            ("edge", Declares::Predates),
            ("first", Declares::Refuses),
            ("second", Declares::Serves),
        ]),
        Scenario::default(),
        sockets.path(),
        None,
    )
    .unwrap();
    let mut client = entry_of(&fleet).await;
    let observed = observe_doors(&mut client).await.unwrap();

    let changed = use_doors(
        &mut client,
        observed,
        ClusterDoors::closed(),
        &CancellationToken::new(),
    )
    .await
    .unwrap();

    assert!(changed.failures.is_empty(), "{changed:?}");
    assert_eq!(declared_on(&fleet), ["first", "second"]);
    assert_eq!(
        fleet.declared_doors().unwrap(),
        Some(ClusterDoors::closed().doors)
    );
}

#[tokio::test]
async fn no_server_is_switched_when_every_declarer_refuses() {
    use ployz_testkit::fake_fleet::{FakeFleet, Scenario};
    let sockets = tempfile::tempdir().unwrap();
    let fleet = FakeFleet::start(
        upgrading_fleet(&[
            ("edge", Declares::Predates),
            ("first", Declares::Refuses),
            ("second", Declares::Refuses),
        ]),
        Scenario::default(),
        sockets.path(),
        None,
    )
    .unwrap();
    let mut client = entry_of(&fleet).await;
    let observed = observe_doors(&mut client).await.unwrap();

    let refused = use_doors(
        &mut client,
        observed,
        ClusterDoors::closed(),
        &CancellationToken::new(),
    )
    .await;

    let error = refused.expect_err("a switch behind an unwritten declaration is refused");
    assert!(
        format!("{error:?}").contains("No Server confirmed the Cluster's Doors"),
        "{error:?}"
    );
    assert_eq!(commands_of(&fleet, "set_ingress_doors"), 0);
    assert_eq!(fleet.declared_doors().unwrap(), None);
}

#[test]
fn only_an_online_server_that_is_not_leaving_is_asked_to_declare() {
    use ployz_core::{MembershipObservation, RowStanding};
    let capable = |hex: char, name: &str| {
        let mut machine = machine(hex, name);
        machine.runtime.capabilities = [SET_CLUSTER_DOORS_CAPABILITY.to_owned()].into();
        machine
    };
    let mut leaving = capable('c', "leaving");
    leaving.runtime.leaving = true;
    assert!(matches!(leaving.standing(), RowStanding::Leaving { .. }));
    let observations = [
        MachineObservation::new(capable('a', "up"), MembershipObservation::Up),
        MachineObservation::new(capable('b', "down"), MembershipObservation::Down),
        MachineObservation::new(leaving, MembershipObservation::Up),
        MachineObservation::new(machine('d', "old"), MembershipObservation::Up),
    ];

    let names: Vec<String> = declarers_of(&observations)
        .into_iter()
        .map(|declarer| declarer.server.to_string())
        .collect();

    assert_eq!(names, ["up"]);
}

#[tokio::test]
async fn a_founding_declares_a_closed_cluster_once_and_keeps_a_later_declaration() {
    use ployz_testkit::fake_fleet::{FakeFleet, RunState, Scenario};
    let sockets = tempfile::tempdir().unwrap();
    let fleet = FakeFleet::start(
        fleet_with_caddy(RunState::Running),
        Scenario::default(),
        sockets.path(),
        None,
    )
    .unwrap();
    let mut client = entry_of(&fleet).await;

    declare_founding_closed(&mut client).await.unwrap();
    assert_eq!(
        fleet.declared_doors().unwrap(),
        Some(IngressDoors::closed())
    );

    let observed = observe_doors(&mut client).await.unwrap();
    use_doors(
        &mut client,
        observed,
        ClusterDoors::public(),
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    declare_founding_closed(&mut client).await.unwrap();
    assert_eq!(
        fleet.declared_doors().unwrap(),
        Some(IngressDoors::public()),
        "a resumed founding follows the declaration and does not redeclare"
    );
}

// Catches a rerun of `ingress use tunnel` reopening ports 80 and 443 and replacing every
// connector, which darkens a one-Server tunnel Cluster.
#[test]
fn only_a_switch_that_closes_an_open_public_door_goes_through_both_doors() {
    let tunnel = || ClusterDoors {
        doors: IngressDoors::tunnel(),
        sealed_token: Some(ployz_core::Ciphertext::from_bytes(vec![7; 48])),
    };
    let open = |doors: &[IngressDoors]| {
        doors
            .iter()
            .zip(['a', 'b'])
            .map(|(doors, hex)| (machine(hex, "one").id, doors.clone()))
            .collect::<BTreeMap<_, _>>()
    };
    let asked = |doors: ClusterDoors, open: &BTreeMap<MachineId, IngressDoors>| {
        switch_steps(doors, open)
            .into_iter()
            .map(|step| step.doors)
            .collect::<Vec<_>>()
    };

    let from_public = open(&[IngressDoors::public(), IngressDoors::public()]);
    assert_eq!(
        asked(tunnel(), &from_public),
        vec![IngressDoors::both(), IngressDoors::tunnel()]
    );
    let one_still_public = open(&[IngressDoors::tunnel(), IngressDoors::public()]);
    assert_eq!(
        asked(tunnel(), &one_still_public),
        vec![IngressDoors::both(), IngressDoors::tunnel()]
    );
    let rerun = open(&[IngressDoors::tunnel(), IngressDoors(Default::default())]);
    assert_eq!(asked(tunnel(), &rerun), vec![IngressDoors::tunnel()]);
    let back = ClusterDoors {
        doors: IngressDoors::public(),
        sealed_token: None,
    };
    assert_eq!(asked(back, &rerun), vec![IngressDoors::public()]);
}

/// web lists first and its row claims `first`, as a row Cloud planted could; edge, the
/// entry, holds `entry`.
fn fleet_claiming(
    first: SealingPublicKey,
    entry: SealingPublicKey,
) -> ployz_testkit::fake_fleet::FleetFile {
    serde_json::from_value(serde_json::json!({"machines": [
        {"name": "web", "id": "2".repeat(32), "version": "0.4.0", "online": true,
         "sealing": first.to_string()},
        {"name": "edge", "id": "1".repeat(32), "version": "0.4.0", "online": true,
         "sealing": entry.to_string()},
    ]}))
    .unwrap()
}

async fn entry_from(
    fleet: &ployz_testkit::fake_fleet::FakeFleet,
    source: crate::context::ConnectionSource,
) -> crate::connect::Client {
    let socket = fleet.socket(&MachineName::parse("edge").unwrap()).unwrap();
    crate::connect::connect_selected_with(
        crate::context::SelectedConnections {
            source,
            connections: vec![crate::context::Connection::unix(socket).unwrap()],
        },
        std::sync::Arc::new(crate::connect::SystemConnector::default()),
    )
    .await
    .unwrap()
}

fn pin_of(key: SealingPublicKey) -> crate::sealing_pin::Pin {
    crate::sealing_pin::Pin {
        public_key: key,
        server: MachineName::parse("edge").unwrap(),
    }
}

fn opened(cluster: &ployz_core::Keypair, doors: &ClusterDoors) -> Option<Vec<u8>> {
    cluster.open_platform(PlatformPurpose::IngressTunnel, doors.sealed_token.as_ref()?)
}

const TUNNEL_TOKEN: &str = "cloudflare-tunnel-token";

#[tokio::test]
async fn a_tunnel_token_is_sealed_only_to_a_key_this_computer_can_vouch_for() {
    use crate::context::ConnectionSource;
    use ployz_testkit::fake_fleet::{FakeFleet, Scenario};

    let cluster = ployz_core::Keypair::generate();
    let planted = ployz_core::Keypair::generate();
    let sockets = tempfile::tempdir().unwrap();
    let fleet = FakeFleet::start(
        fleet_claiming(planted.public(), cluster.public()),
        Scenario::default(),
        sockets.path(),
        None,
    )
    .unwrap();

    let mut through_cloud = entry_from(&fleet, ConnectionSource::Cloud).await;
    let observed = observe_doors(&mut through_cloud).await.unwrap();
    assert_eq!(observed.sealing, Some(planted.public()));
    for (given, why) in [
        (Some(TUNNEL_TOKEN.to_owned()), "a token on stdin"),
        (None, "a token it would ask for"),
    ] {
        let refusal = checked_doors(
            &mut through_cloud,
            &observed,
            IngressDoors::tunnel(),
            given,
            async |_| Ok(SealTo::Pinned(Some(pin_of(cluster.public())))),
            || panic!("the token is asked for only once its key checks out"),
        )
        .await
        .unwrap_err()
        .report();
        assert_eq!(refusal.code, RpcErrorCode::Conflict, "{why}");
        assert!(refusal.message.contains("nothing was sealed"), "{why}");
    }
    let unpinned = checked_doors(
        &mut through_cloud,
        &observed,
        IngressDoors::tunnel(),
        Some(TUNNEL_TOKEN.to_owned()),
        async |_| Ok(SealTo::Pinned(None)),
        || unreachable!(),
    )
    .await
    .unwrap_err();
    assert_eq!(unpinned.report().code, RpcErrorCode::Conflict);

    let public = checked_doors(
        &mut through_cloud,
        &observed,
        IngressDoors::public(),
        Some(TUNNEL_TOKEN.to_owned()),
        async |_| panic!("opening only the Public Door seals nothing"),
        || unreachable!(),
    )
    .await
    .unwrap();
    assert_eq!(public.sealed_token, None);

    let mut chosen = entry_from(&fleet, ConnectionSource::Direct).await;
    let observed = observe_doors(&mut chosen).await.unwrap();
    let doors = checked_doors(
        &mut chosen,
        &observed,
        IngressDoors::tunnel(),
        Some(TUNNEL_TOKEN.to_owned()),
        async |client| SealTo::of(client, async || panic!("a chosen socket reads no pin")).await,
        || unreachable!(),
    )
    .await
    .unwrap();
    assert_eq!(
        opened(&cluster, &doors).as_deref(),
        Some(TUNNEL_TOKEN.as_bytes()),
        "a connection the person chose seals to the entry's own key"
    );
    assert_eq!(opened(&planted, &doors), None);
}

#[tokio::test]
async fn a_pin_seals_the_tunnel_token_once_the_relayed_key_checks_out() {
    use ployz_testkit::fake_fleet::{FakeFleet, Scenario};

    let cluster = ployz_core::Keypair::generate();
    let sockets = tempfile::tempdir().unwrap();
    let fleet = FakeFleet::start(
        fleet_claiming(cluster.public(), cluster.public()),
        Scenario::default(),
        sockets.path(),
        None,
    )
    .unwrap();
    let mut through_cloud = entry_from(&fleet, crate::context::ConnectionSource::Cloud).await;
    let observed = observe_doors(&mut through_cloud).await.unwrap();
    let pin = pin_of(cluster.public());

    let doors = checked_doors(
        &mut through_cloud,
        &observed,
        IngressDoors::tunnel(),
        Some(TUNNEL_TOKEN.to_owned()),
        async |_| Ok(SealTo::Pinned(Some(pin))),
        || unreachable!(),
    )
    .await
    .unwrap();

    assert_eq!(
        opened(&cluster, &doors).as_deref(),
        Some(TUNNEL_TOKEN.as_bytes())
    );

    let planted = ployz_core::Keypair::generate();
    let refusal = checked_doors(
        &mut through_cloud,
        &observed,
        IngressDoors::tunnel(),
        Some(TUNNEL_TOKEN.to_owned()),
        async |_| Ok(SealTo::Pinned(Some(pin_of(planted.public())))),
        || unreachable!(),
    )
    .await
    .unwrap_err()
    .report();
    assert_eq!(
        refusal.code,
        RpcErrorCode::Conflict,
        "nothing is sealed when the relayed key is not the pin"
    );
}

fn door_container(
    identity: QualifiedService,
    spec: ployz_core::RequestedServiceSpec,
    server: &Machine,
    runtime: ContainerRuntimeObservation,
) -> ServiceObservation {
    let mut container = running_on(server, 'c');
    container
        .try_update(|parts| parts.runtime = runtime)
        .unwrap();
    crate::global_fixtures::grouped(
        identity,
        spec.to_resolved(
            crate::global_fixtures::service_id('d'),
            ployz_core::ResolvedUpdateConfig::default(),
        )
        .unwrap(),
        container,
    )
}

fn serving() -> ContainerRuntimeObservation {
    ContainerRuntimeObservation::Running {
        health: ployz_core::HealthObservation::Healthy,
    }
}

#[test]
fn a_server_holds_the_doors_its_running_door_containers_stand_for() {
    let image = "ghcr.io/getployz/caddy:2";
    let token = ployz_core::Ciphertext::from_bytes(vec![7; 48]);
    let public = machine('a', "public");
    let tunnel = machine('b', "tunnel");
    let both = machine('c', "both");
    let closed = machine('d', "closed");
    let stopped = machine('e', "stopped");
    let paused = machine('f', "paused");
    let unhealthy = machine('1', "unhealthy");
    let holder = |server: &Machine, ports, runtime| {
        door_container(
            QualifiedService::system_ingress_holder(),
            ployz_core::holder_service_spec(image, ports),
            server,
            runtime,
        )
    };
    let connector = |server: &Machine, runtime| {
        door_container(
            QualifiedService::system_tunnel(),
            ployz_core::tunnel_service_spec(image, &token),
            server,
            runtime,
        )
    };
    let services = [
        holder(&public, IngressPorts::Public, serving()),
        door_container(
            QualifiedService::system_ingress(),
            ployz_core::caddy_service_spec(image),
            &public,
            serving(),
        ),
        connector(&tunnel, serving()),
        door_container(
            QualifiedService::system_tunnel_origin(),
            ployz_core::tunnel_origin_service_spec(image),
            &tunnel,
            serving(),
        ),
        holder(&tunnel, IngressPorts::Closed, serving()),
        holder(&both, IngressPorts::Public, serving()),
        connector(&both, serving()),
        holder(&closed, IngressPorts::Closed, serving()),
        holder(
            &stopped,
            IngressPorts::Public,
            ContainerRuntimeObservation::Dead,
        ),
        connector(&stopped, ContainerRuntimeObservation::Exited { code: 1 }),
        holder(
            &paused,
            IngressPorts::Public,
            ContainerRuntimeObservation::Paused,
        ),
        holder(
            &unhealthy,
            IngressPorts::Public,
            ContainerRuntimeObservation::Running {
                health: ployz_core::HealthObservation::Failing,
            },
        ),
    ];

    assert_eq!(
        machine_doors(&services),
        BTreeMap::from([
            (public.id, IngressDoors::public()),
            (tunnel.id, IngressDoors::tunnel()),
            (both.id, IngressDoors::both()),
            (unhealthy.id, IngressDoors::public()),
        ])
    );
}

#[test]
fn the_doors_a_set_left_open_are_named_public_then_tunnel() {
    let image = "ghcr.io/getployz/caddy:2";
    let server = machine('a', "one");
    let holder = |ports| {
        let service = door_container(
            QualifiedService::system_ingress_holder(),
            ployz_core::holder_service_spec(image, ports),
            &server,
            serving(),
        );
        DoorOutcome {
            now: service.containers.first().unwrap().as_observation().clone(),
            change: DoorChange::Created,
        }
    };
    let tunnel = || DoorOutcome {
        now: running_on(&server, 'c'),
        change: DoorChange::Created,
    };

    assert_eq!(
        doors_of(&IngressDoorsSet {
            holder: Some(holder(IngressPorts::Public)),
            tunnel: Some(tunnel()),
            ..IngressDoorsSet::default()
        }),
        ["public", "tunnel"]
    );
    assert_eq!(
        doors_of(&IngressDoorsSet {
            holder: Some(holder(IngressPorts::Closed)),
            ..IngressDoorsSet::default()
        }),
        Vec::<String>::new()
    );
    assert_eq!(
        doors_of(&IngressDoorsSet {
            holder: Some(holder(IngressPorts::Closed)),
            tunnel: Some(tunnel()),
            ..IngressDoorsSet::default()
        }),
        ["tunnel"]
    );
    assert_eq!(
        doors_of(&IngressDoorsSet {
            holder: Some(outcome(serving(), DoorChange::Created)),
            ..IngressDoorsSet::default()
        }),
        Vec::<String>::new(),
        "a container that is no canonical holder holds nothing"
    );
}

// Catches a row that claims nothing being refused, or one that claims other capabilities
// being asked: only the first is asked blind.
#[test]
fn a_door_machine_is_asked_unless_its_row_claims_capabilities_without_the_one_needed() {
    let claims = |capabilities: &[&str]| {
        let mut row = machine('a', "one");
        row.runtime.capabilities = capabilities.iter().map(|name| (*name).to_owned()).collect();
        let door = DoorMachine::of(&row);
        (door.supported, door.tunnels)
    };
    assert_eq!(claims(&[]), (true, true), "a row that claims nothing");
    assert_eq!(
        claims(&[SET_INGRESS_DOORS_CAPABILITY, SET_INGRESS_TUNNEL_CAPABILITY]),
        (true, true),
        "both"
    );
    assert_eq!(
        claims(&[SET_INGRESS_DOORS_CAPABILITY]),
        (true, false),
        "doors without the tunnel"
    );
    assert_eq!(
        claims(&[SET_INGRESS_TUNNEL_CAPABILITY]),
        (false, true),
        "the tunnel without doors"
    );
    assert_eq!(
        claims(&["ployz.something.else.v1"]),
        (false, false),
        "others only"
    );
}

#[test]
fn a_server_whose_release_predates_setting_the_doors_keeps_its_proxy_after_a_move() {
    let back = door('a', "back");
    let current = door('b', "current");
    let old_tunnel = door('c', "old-tunnel");
    let (kept, predating) = split_predating(
        vec![back.clone(), current.clone(), old_tunnel.clone()],
        vec![
            Answer::Refused(unsupported(&back.name, SET_INGRESS_DOORS_CAPABILITY)),
            answered(both(DoorChange::Unchanged, DoorChange::Unchanged)),
            Answer::Refused(unsupported(&old_tunnel.name, SET_INGRESS_TUNNEL_CAPABILITY)),
        ],
        &BTreeSet::new(),
    );
    assert_eq!(predating, std::slice::from_ref(&back));
    let (machines, answers): (Vec<_>, Vec<_>) = kept.into_iter().unzip();
    assert_eq!(machines, [current.clone(), old_tunnel.clone()]);
    let failure = followed(machines, answers).unwrap_err();
    assert_eq!(
        failure.failure.diagnostic().unwrap().failed_machine,
        Some(old_tunnel.id)
    );

    let (kept, _) = split_predating(
        vec![back.clone(), current.clone()],
        vec![
            Answer::Refused(unsupported(&back.name, SET_INGRESS_DOORS_CAPABILITY)),
            answered(both(DoorChange::Unchanged, DoorChange::Unchanged)),
        ],
        &BTreeSet::new(),
    );
    let (machines, answers) = kept.into_iter().unzip();
    let moved = followed(machines, answers).unwrap();
    assert_eq!(
        moved
            .iter()
            .map(|moved| moved.server.to_string())
            .collect::<Vec<_>>(),
        ["current"]
    );

    let (kept, predating) = split_predating(
        vec![back.clone(), current],
        vec![
            Answer::Refused(unsupported(&back.name, SET_INGRESS_DOORS_CAPABILITY)),
            answered(both(DoorChange::Unchanged, DoorChange::Unchanged)),
        ],
        &BTreeSet::from([back.id]),
    );
    assert!(predating.is_empty(), "a row from before this run's upgrade");
    let (machines, answers) = kept.into_iter().unzip();
    assert_eq!(
        followed(machines, answers)
            .unwrap_err()
            .failure
            .diagnostic()
            .unwrap()
            .failed_machine,
        Some(back.id)
    );
}
