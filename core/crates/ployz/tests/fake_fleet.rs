//! The fake fleet as the eval sees it: through the SDK's unix `Connection` seam.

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
