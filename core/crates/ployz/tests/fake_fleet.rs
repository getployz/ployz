//! The fake fleet as the eval sees it: through the SDK's unix `Connection` seam.
#![expect(
    clippy::indexing_slicing,
    reason = "Fixed test fixtures use indexing; missing entries must fail the test."
)]

use ployz::connect::Call;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::Arc,
    time::Duration,
};

use ployz::{
    cluster::Routes,
    connect::{Client, SystemConnector, connect_selected_with},
    context::{Connection, ConnectionSource, SelectedConnections},
    sdk::{self, ContainerLogInput, SealedNames},
};
use ployz_core::{
    Asked, ContainerLocator, ContainerRefusalReason, ContainerWant, CopyRotation, DeploymentLogId,
    Drain, EnsureContainerRequest, EnsuredContainer, InspectRequest, MachineName, MachineRelease,
    MachineTarget, MachineUpgradeAttemptId, MachineVersion, QualifiedService,
    ReadLiveRoutesRequest, RequestMachineUpgradeRequest, RouteQuestion, Routed, RpcError,
    RpcErrorCode, RunRotation, RunTarget, StopOptions, op,
};
use ployz_testkit::fake_fleet::{FakeFleet, FleetFile, LedgerEntry, Scenario, container_id};
use serde_json::{Value, json};

fn fixture() -> FleetFile {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../ployz-testkit/fixtures/machines.json");
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn name(value: &str) -> MachineName {
    MachineName::parse(value).unwrap()
}

fn scenario(value: Value) -> Scenario {
    serde_json::from_value(value).unwrap()
}

fn start(scenario: Scenario) -> (FakeFleet, tempfile::TempDir) {
    let sockets = tempfile::tempdir().unwrap();
    let fleet = FakeFleet::start(fixture(), scenario, sockets.path(), None).unwrap();
    (fleet, sockets)
}

async fn session(fleet: &FakeFleet, machine: &str) -> Result<sdk::Session, sdk::CallError> {
    sdk::connect_expecting(
        vec![Connection::unix(fleet.socket(&name(machine)).unwrap()).unwrap()],
        Arc::new(SystemConnector::default()),
        None,
    )
    .await
}

/// A client entering at `machine` and holding a route to every Server's own socket by its
/// exact ID, as a CLI holds one per Server.
async fn client(fleet: &FakeFleet, machine: &str) -> Client {
    let routes = fleet
        .sockets()
        .unwrap()
        .into_iter()
        .map(|(id, socket)| Connection::unix(socket).unwrap().with_machine_id(id))
        .collect();
    connect_selected_with(
        SelectedConnections {
            source: ConnectionSource::Direct,
            connections: vec![Connection::unix(fleet.socket(&name(machine)).unwrap()).unwrap()],
        },
        Arc::new(SystemConnector::default()),
    )
    .await
    .unwrap()
    .with_routes(Routes::chosen(routes, false))
}

/// The target a call to `machine` goes out with: its exact ID, never its name.
fn to(machine: &str) -> MachineTarget {
    MachineTarget::from(&fleet_id(machine))
}

fn stop(container: &str) -> EnsureContainerRequest {
    EnsureContainerRequest {
        deploy_lease: None,
        rule: None,
        versions: Vec::new(),
        want: ContainerWant::Stopped {
            container: ContainerLocator::Id(container_id(container)),
            drain: Drain::NONE,
            stop: StopOptions::default(),
            run: None,
        },
    }
}

fn commands(ledger: &[LedgerEntry]) -> Vec<(String, String)> {
    ledger
        .iter()
        .map(|entry| (entry.machine.to_string(), entry.command.clone()))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn online_machines_confirm_their_contract_and_offline_ones_have_no_socket() {
    let (fleet, _sockets) = start(Scenario::default());

    for machine in ["web-1", "web-2"] {
        let about = session(&fleet, machine)
            .await
            .unwrap()
            .about()
            .await
            .unwrap();
        let expected = fixture()
            .machines
            .into_iter()
            .find(|candidate| candidate.name.as_str() == machine)
            .unwrap();
        assert_eq!(about.machine_id, expected.id);
        assert_eq!(about.daemon_version, "0.4.0");
    }
    assert!(!fleet.socket(&name("web-3")).unwrap().exists());
    let Err(offline) = session(&fleet, "web-3").await else {
        panic!("an offline Machine has no socket to answer on");
    };
    assert!(offline.unanswered, "{offline}");
    // A client entering at web-1 calls web-3 over web-3's own route, finds no socket, and
    // does not hand the call to web-1: nothing is recorded anywhere.
    let mut entry = client(&fleet, "web-1").await;
    let connected = fleet.ledger().unwrap();
    let unreached = entry
        .call::<op::Inspect>(InspectRequest::default(), Call::target_read(&to("web-3")))
        .await
        .unwrap_err();
    assert_eq!(
        RpcError::from(unreached).code,
        RpcErrorCode::Unavailable,
        "an offline Server is unavailable"
    );
    assert_eq!(fleet.ledger().unwrap(), connected);

    fleet.online(&name("web-3")).unwrap();
    let about = session(&fleet, "web-3")
        .await
        .unwrap()
        .about()
        .await
        .unwrap();
    assert_eq!(about.daemon_version, "0.4.0");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dropped_stop_reply_is_retried_and_both_attempts_are_in_the_ledger() {
    let (fleet, _sockets) = start(scenario(json!({
        "faults": [{"fault": "drop_reply", "machine": "web-1", "command": "ensure_container:stopped", "nth": 1}]
    })));
    let mut client = client(&fleet, "web-1").await;
    let before = fleet.ledger().unwrap().len();

    client
        .call::<op::EnsureContainer>(
            stop("app-production-web-1"),
            Call::converging().to(&to("web-1")),
        )
        .await
        .unwrap();

    let after = fleet.ledger().unwrap();
    let issued = commands(after.get(before..).unwrap());
    let stops = after
        .iter()
        .filter(|entry| entry.command == "ensure_container:stopped")
        .collect::<Vec<_>>();
    // The SDK sees Unavailable, redials (confirming the contract) and resends the stop.
    assert_eq!(
        issued,
        [
            ("web-1".to_owned(), "ensure_container:stopped".to_owned()),
            ("web-1".to_owned(), "describe_contract".to_owned()),
            ("web-1".to_owned(), "ensure_container:stopped".to_owned()),
        ]
    );
    assert_eq!(stops.len(), 2);
    assert!(
        stops
            .iter()
            .all(|entry| entry.container.as_deref() == Some("app-production-web-1"))
    );
    assert!(
        !fleet
            .is_running(&name("web-1"), "app-production-web-1")
            .unwrap()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_disconnect_after_a_web_2_stop_leaves_web_2_offline() {
    let (fleet, _sockets) = start(scenario(json!({
        "faults": [{"fault": "disconnect_after", "machine": "web-2", "command": "ensure_container:stopped"}]
    })));
    let socket = fleet.socket(&name("web-2")).unwrap();
    let mut client = client(&fleet, "web-1").await;
    let before = fleet.ledger().unwrap().len();

    let error = client
        .call::<op::EnsureContainer>(
            stop("app-production-web-2"),
            Call::converging().to(&to("web-2")),
        )
        .await
        .unwrap_err();

    assert_eq!(RpcError::from(error).code, RpcErrorCode::Unavailable);
    assert!(!fleet.is_online(&name("web-2")).unwrap());
    assert!(!socket.exists());
    assert!(
        !fleet
            .is_running(&name("web-2"), "app-production-web-2")
            .unwrap()
    );
    // web-2's own route is dialled and confirmed, then carries the stop. Its resends find
    // no socket and are not recorded, and none falls back to the entry web-1.
    assert_eq!(
        commands(&fleet.ledger().unwrap()[before..]),
        [
            ("web-2".to_owned(), "describe_contract".to_owned()),
            ("web-2".to_owned(), "ensure_container:stopped".to_owned()),
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn logs_stream_the_fixture_lines_and_honor_tail() {
    let (fleet, _sockets) = start(Scenario::default());
    let web_1 = fixture().machines.into_iter().next().unwrap();
    let expected = web_1
        .containers
        .iter()
        .find(|container| container.name == "app-staging-web-1")
        .unwrap()
        .logs
        .clone();
    let session = session(&fleet, "web-1").await.unwrap();

    for (tail, wanted) in [
        (-1, expected.as_slice()),
        (3, &expected[expected.len() - 3..]),
    ] {
        let names = SealedNames::new();
        let feed = names.clone();
        tokio::spawn(async move {
            feed.wanted().await;
            feed.begin().done(Some(BTreeSet::new()));
        });
        let stream = session
            .scrubbed_logs(
                ContainerLogInput {
                    machine_id: web_1.id,
                    container_id: container_id("app-staging-web-1"),
                    tail,
                    follow: false,
                    since_unix_seconds: None,
                },
                &names,
            )
            .await
            .unwrap();
        let mut lines = Vec::new();
        while let Some(record) = stream.next().await.unwrap() {
            lines.push(record.message);
        }
        assert_eq!(lines, wanted);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_upgrade_resent_with_its_attempt_id_creates_one_attempt() {
    let (fleet, _sockets) = start(Scenario::default());
    let session = session(&fleet, "web-1").await.unwrap();
    let attempt_id = MachineUpgradeAttemptId::parse("0123456789abcdef0123456789abcdef").unwrap();
    let target = MachineVersion::parse("0.5.0").unwrap();
    let request = || RequestMachineUpgradeRequest {
        attempt_id,
        release: MachineRelease::Exact(target.clone()),
    };

    let first = session
        .request_machine_upgrade("web-1", request())
        .await
        .unwrap();
    let again = session
        .request_machine_upgrade("web-1", request())
        .await
        .unwrap();

    assert_eq!(first, again);
    assert_eq!(first.target, target);
    assert_eq!(session.inspect().await.unwrap().upgrade, Some(first));
    assert_eq!(session.about().await.unwrap().daemon_version, "0.5.0");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unmodeled_command_is_recorded_and_answers_unimplemented() {
    let (fleet, _sockets) = start(Scenario::default());
    let mut client = client(&fleet, "web-1").await;

    let error = client
        .call::<op::EnsureContainer>(
            EnsureContainerRequest {
                deploy_lease: None,
                rule: None,
                versions: Vec::new(),
                want: ContainerWant::Gone {
                    container: ContainerLocator::Id(container_id("app-staging-web-1")),
                    drain: Drain::NONE,
                    anonymous_volumes: ployz_core::AnonymousVolumes::keep(),
                },
            },
            Call::converging(),
        )
        .await
        .unwrap_err();

    let message = format!("{error:?}");
    assert!(message.contains("Unimplemented"), "{message}");
    assert!(message.contains("ensure_container"), "{message}");
    let last = fleet.ledger().unwrap().pop().unwrap();
    assert_eq!(last.command, "ensure_container:gone");
    assert_eq!(last.container.as_deref(), Some("app-staging-web-1"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_held_copy_leaves_every_live_route_and_only_its_run_brings_it_back() {
    let mut file = fixture();
    for machine in &mut file.machines {
        for container in &mut machine.containers {
            if container.name.starts_with("app-production-web-") {
                container.rotation = CopyRotation::In;
            }
        }
    }
    let service = file.machines[0]
        .containers
        .iter()
        .find(|container| container.name == "app-production-web-1")
        .map(|container| {
            QualifiedService::new(container.namespace.clone(), container.service.clone())
        })
        .unwrap();
    let sockets = tempfile::tempdir().unwrap();
    let fleet = FakeFleet::start(file, Scenario::default(), sockets.path(), None).unwrap();
    let mut client = client(&fleet, "web-2").await;
    let on_web_1 = Some(to("web-1"));
    let copy = container_id("app-production-web-1");
    let sibling = container_id("app-production-web-2");
    let routes = async |client: &mut Client| {
        client
            .call::<op::ReadLiveRoutes>(
                ReadLiveRoutesRequest {
                    questions: vec![RouteQuestion {
                        token: None,
                        service: service.clone(),
                        asked: Asked::Every,
                        satisfied: BTreeSet::new(),
                        budget_ms: 0,
                        proxies: BTreeSet::new(),
                    }],
                    within_ms: 0,
                },
                Call::read(),
            )
            .await
            .unwrap()
            .read(0)
            .unwrap()
    };
    let routed = |copies: &[ployz_core::ContainerId]| {
        Some(
            copies
                .iter()
                .map(|copy| (*copy, Routed::In))
                .collect::<BTreeMap<_, _>>(),
        )
    };
    let ensure = async |client: &mut Client, want| {
        client
            .call::<op::EnsureContainer>(
                EnsureContainerRequest {
                    deploy_lease: None,
                    want,
                    rule: None,
                    versions: Vec::new(),
                },
                Call::converging().toward(on_web_1.as_ref()),
            )
            .await
            .unwrap()
    };

    let read = routes(&mut client).await;
    assert!(read.complete);
    assert_eq!(
        read.routes,
        BTreeMap::from([
            (fleet_id("web-1"), routed(&[copy, sibling])),
            (fleet_id("web-2"), routed(&[copy, sibling])),
            (fleet_id("web-3"), None),
        ]),
        "an offline Machine stays listed, unanswered"
    );

    let refused = ensure(&mut client, stop("app-production-web-1").want).await;
    let EnsuredContainer::Refused { refusal, .. } = refused else {
        panic!("a routed copy must not stop: {refused:?}");
    };
    assert_eq!(refusal.reason, ContainerRefusalReason::InRotation);
    assert!(
        fleet
            .is_running(&name("web-1"), "app-production-web-1")
            .unwrap()
    );

    let run = DeploymentLogId::parse("user-stop").unwrap();
    ensure(
        &mut client,
        ContainerWant::Held {
            container: ContainerLocator::Id(copy),
            run: run.clone(),
            expect: Some(CopyRotation::In),
            handoff: None,
        },
    )
    .await;
    let read = routes(&mut client).await;
    assert_eq!(
        read.routes,
        BTreeMap::from([
            (fleet_id("web-1"), routed(&[sibling])),
            (fleet_id("web-2"), routed(&[sibling])),
            (fleet_id("web-3"), None),
        ]),
        "every live route dropped the held copy"
    );
    ensure(&mut client, stop("app-production-web-1").want).await;
    assert!(
        !fleet
            .is_running(&name("web-1"), "app-production-web-1")
            .unwrap()
    );

    let other = ensure(
        &mut client,
        ContainerWant::Running {
            container: RunTarget::Existing(ContainerLocator::Id(copy)),
            rotation: RunRotation::In {
                run: Some(DeploymentLogId::parse("another").unwrap()),
                expect: Some(CopyRotation::Held(run.clone())),
            },
            run: None,
        },
    )
    .await;
    let EnsuredContainer::Refused { refusal, .. } = other else {
        panic!("only the holding run brings a copy back: {other:?}");
    };
    assert_eq!(refusal.reason, ContainerRefusalReason::HeldByOtherRun);
    ensure(
        &mut client,
        ContainerWant::Running {
            container: RunTarget::Existing(ContainerLocator::Id(copy)),
            rotation: RunRotation::In {
                run: Some(run.clone()),
                expect: Some(CopyRotation::Held(run)),
            },
            run: None,
        },
    )
    .await;
    assert!(
        fleet
            .is_running(&name("web-1"), "app-production-web-1")
            .unwrap()
    );
    let read = routes(&mut client).await;
    assert_eq!(
        read.routes.get(&fleet_id("web-2")),
        Some(&routed(&[copy, sibling]))
    );
    // The client entered at web-2, yet every change reached web-1, the Copy's owner.
    let owners = fleet
        .ledger()
        .unwrap()
        .into_iter()
        .filter(|entry| entry.command.starts_with("ensure_container:"))
        .map(|entry| entry.machine.to_string())
        .collect::<BTreeSet<_>>();
    assert_eq!(owners, BTreeSet::from(["web-1".to_owned()]));
}

#[tokio::test(flavor = "multi_thread")]
async fn runtime_changes_send_the_fleet_once_and_inspect_returns_the_env() {
    let (fleet, _sockets) = start(scenario(json!({
        "mirrors": [{"namespace": "app-production", "volume": "pgdata", "machine": "web-2"}]
    })));
    let session = session(&fleet, "web-1").await.unwrap();
    let changes = session.runtime_changes().await.unwrap();

    let mut rows = ployz_core::RuntimeRows::new();
    while !rows.ready() {
        rows.apply(changes.next().await.unwrap().unwrap()).unwrap();
    }
    let view = rows.view();
    let down = view
        .machines()
        .filter(|machine| machine.membership == ployz_core::MembershipObservation::Down)
        .map(|machine| machine.machine.name.to_string())
        .collect::<Vec<_>>();
    assert_eq!(down, ["web-3"]);
    assert!(
        view.containers()
            .all(|container| !container.display_name.ends_with("web-3"))
    );
    assert!(
        view.volumes()
            .any(|volume| volume.id.name.as_str() == "app-production_pgdata"
                && volume.id.machine_id != fleet_id("web-1"))
    );
    let second = tokio::time::timeout(Duration::from_millis(300), changes.next()).await;
    assert!(second.is_err(), "the stream holds after its snapshot");

    let fixture = fixture();
    let env = &fixture.machines[0].containers[0].env;
    let details = session
        .inspect_container(
            "web-1",
            container_id(&fixture.machines[0].containers[0].name).as_str(),
        )
        .await
        .unwrap();
    assert_eq!(details["environment"], serde_json::to_value(env).unwrap());
}

// Catches the fleet's runtime changes losing the route's order (snapshot, rows, ready,
// then only what changed), which Cloud's hub and the CLI fold rely on.
#[tokio::test(flavor = "multi_thread")]
async fn runtime_changes_send_the_snapshot_then_only_the_rows_a_change_touched() {
    use ployz_core::{Heard, Row, RowKind, RowOp, RuntimeChange, RuntimeRows};

    let (fleet, _sockets) = start(Scenario::default());
    let session = session(&fleet, "web-1").await.unwrap();
    let changes = session.runtime_changes().await.unwrap();
    let mut rows = RuntimeRows::new();
    let next = || async {
        tokio::time::timeout(Duration::from_secs(5), changes.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap()
    };

    let snapshot = next().await;
    assert_eq!(
        snapshot,
        RuntimeChange::Snapshot {
            entry: fleet_id("web-1")
        }
    );
    rows.apply(snapshot).unwrap();
    while !rows.ready() {
        rows.apply(next().await).unwrap();
    }
    let view = rows.view();
    let heard: Vec<_> = view
        .machines()
        .map(|row| (row.machine.name.to_string(), row.heard))
        .collect();
    assert_eq!(
        heard.iter().find(|(name, _)| name == "web-3").unwrap().1,
        Some(Heard::Unanswered)
    );
    assert!(
        view.containers()
            .any(|container| container.machine_id == fleet_id("web-2"))
    );
    assert!(view.volumes().next().is_some());

    client(&fleet, "web-1")
        .await
        .call::<op::EnsureContainer>(
            stop("app-production-web-1"),
            Call::converging().to(&to("web-1")),
        )
        .await
        .unwrap();
    let RuntimeChange::Rows { ops, .. } = next().await else {
        panic!("a live change is rows");
    };
    let stopped = container_id("app-production-web-1");
    assert!(
        matches!(ops.as_slice(), [RowOp::Put(Row::Container(container))] if container.container_id == stopped),
        "{ops:?}"
    );
    rows.apply(RuntimeChange::Rows {
        ops,
        at: String::new(),
    })
    .unwrap();

    fleet.offline(&name("web-2")).unwrap();
    let RuntimeChange::Rows { ops, .. } = next().await else {
        panic!("a live change is rows");
    };
    let web_2 = fleet_id("web-2");
    assert!(ops.iter().any(|op| matches!(
        op,
        RowOp::Put(Row::Machine(row)) if row.machine.id == web_2 && row.heard == Some(Heard::Unanswered)
    )));
    assert!(ops.iter().any(|op| matches!(
        op,
        RowOp::Del {
            kind: RowKind::Container,
            ..
        }
    )));
    rows.apply(RuntimeChange::Rows {
        ops,
        at: String::new(),
    })
    .unwrap();
    assert!(
        rows.view()
            .containers()
            .all(|container| container.machine_id != web_2)
    );
}

fn fleet_id(machine: &str) -> ployz_core::MachineId {
    fixture()
        .machines
        .into_iter()
        .find(|candidate| candidate.name.as_str() == machine)
        .unwrap()
        .id
}

// Catches the fleet answering SetIngressDoors without the two Containers a daemon sets,
// or a second call making them again.
#[tokio::test(flavor = "multi_thread")]
async fn set_ingress_doors_runs_the_holder_and_caddy_once() {
    use ployz_core::{DoorChange, IngressDoors, ServiceId, SetIngressDoorsRequest};

    let (fleet, _sockets) = start(Scenario::default());
    let mut client = client(&fleet, "web-2").await;
    let request = || SetIngressDoorsRequest {
        doors: IngressDoors::public(),
        proxy_service: ServiceId::parse("a".repeat(32)).unwrap(),
        sealed_token: None,
    };
    let target = to("web-1");

    let first = client
        .call::<op::SetIngressDoors>(request(), Call::converging().to(&target))
        .await
        .unwrap();
    let again = client
        .call::<op::SetIngressDoors>(request(), Call::converging().to(&target))
        .await
        .unwrap();

    let changes = |set: &ployz_core::IngressDoorsSet| {
        [&set.holder, &set.proxy].map(|outcome| outcome.as_ref().map(|outcome| outcome.change))
    };
    assert_eq!(
        changes(&first),
        [Some(DoorChange::Created), Some(DoorChange::Created)]
    );
    assert_eq!(
        changes(&again),
        [Some(DoorChange::Unchanged), Some(DoorChange::Unchanged)]
    );
    assert!(
        fleet
            .is_running(&name("web-1"), "web-1-ingress-holder")
            .unwrap()
    );
    assert!(fleet.is_running(&name("web-1"), "web-1-ingress").unwrap());
    let doors = fleet
        .ledger()
        .unwrap()
        .into_iter()
        .filter(|entry| entry.command == "set_ingress_doors")
        .map(|entry| entry.machine.to_string())
        .collect::<Vec<_>>();
    assert_eq!(
        doors,
        ["web-1", "web-1"],
        "both went to web-1, not the entry"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_machine_target_that_does_not_parse_or_route_is_refused_before_any_call() {
    let (fleet, _sockets) = start(Scenario::default());
    let session = session(&fleet, "web-1").await.unwrap();
    let mut client = client(&fleet, "web-1").await;
    let connected = commands(&fleet.ledger().unwrap());
    let why = MachineTarget::parse("").unwrap_err().to_string();
    let refused = |error: ployz_core::RpcError| {
        assert_eq!(error.code, ployz_core::RpcErrorCode::InvalidArgument);
        assert_eq!(error.message, why);
    };
    refused(session.inspect_machine("").await.unwrap_err());
    refused(session.data_loss_if_machine_removed("").await.unwrap_err());
    refused(
        session
            .remove_machine_membership("", None)
            .await
            .unwrap_err(),
    );
    refused(
        session
            .drain_machine("", &ployz::drain::DrainScope::EveryNamespace)
            .await
            .unwrap_err(),
    );
    refused(session.start_ingress("").await.unwrap_err());
    refused(session.stop_ingress("").await.unwrap_err());
    refused(
        session
            .inspect_container("", container_id("app-staging-web-1").as_str())
            .await
            .unwrap_err(),
    );
    refused(
        session
            .copy_container_image("", "abc", "web-1")
            .await
            .unwrap_err(),
    );
    refused(
        session
            .copy_container_image("web-1", "abc", "")
            .await
            .unwrap_err(),
    );
    // A name parses but no route is held by it: only an exact ID reaches a Server.
    let named = client
        .call::<op::EnsureContainer>(
            stop("app-production-web-2"),
            Call::converging().to(&MachineTarget::parse("web-2").unwrap()),
        )
        .await
        .unwrap_err();
    assert_eq!(RpcError::from(named).code, RpcErrorCode::Unavailable);
    assert_eq!(
        commands(&fleet.ledger().unwrap()),
        connected,
        "no Machine was called after connecting"
    );

    // This session holds no route to web-2. It looks web-2's ID up on its entry, then
    // refuses rather than ask web-1 to carry the call.
    let unrouted = session.inspect_machine("web-2").await.unwrap_err();
    assert_eq!(unrouted.code, RpcErrorCode::Unavailable, "{unrouted:?}");
    assert_eq!(
        commands(&fleet.ledger().unwrap()[connected.len()..]),
        [("web-1".to_owned(), "list_machines".to_owned())]
    );
}
