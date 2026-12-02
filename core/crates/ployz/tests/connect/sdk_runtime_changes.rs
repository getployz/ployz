//! Façade tests for Cloud session `runtime.changes`.

use std::time::Duration;

use ployz::sdk;
use ployz_core::{
    CapabilityName, ContractDescription, DESCRIBE_CONTRACT_CAPABILITY, DockerVolume,
    DockerVolumeId, DockerVolumeName, MachineId, MachineRpcClient, PROTOCOL_MAJOR,
    RUNTIME_CHANGES_CAPABILITY, Row, RowKind, RowOp, RpcErrorCode, RuntimeChange,
    RuntimeChangesRequest, RuntimeRows, op,
};
use tokio::time::timeout;
use tonic::{Request, Status, codec::CompressionEncoding};

use super::sdk::advertised_description;
use super::support::{DescribeOutcome, DiscoveryService, serve_discovery};
use super::unix_session::{self, FakeMachine, UnixSession};

const FROZEN_ROWS: &str =
    include_str!("../../../ployz-core/tests/fixtures/runtime_changes_rows.json");
const INCOMPLETE_CONTAINER: &str =
    "2222222222222222222222222222222222222222222222222222222222222222";

#[tokio::test]
async fn missing_capability_is_unsupported_and_never_polls_list_rpcs() {
    let description = advertised_description();
    let session = UnixSession::start().await;
    let service = DiscoveryService::new(description.clone());
    let _machine = session
        .spawn_machine(description.machine_id, service.clone())
        .await;
    let client = connect(&session.directory, description.machine_id.as_str()).await;

    let error = match client.runtime_changes().await {
        Ok(_) => panic!("runtime changes must fail when the capability is absent"),
        Err(error) => error,
    };

    assert_eq!(error.code, RpcErrorCode::Unsupported);
    assert!(error.message.contains(RUNTIME_CHANGES_CAPABILITY));
    assert_eq!(
        error.details,
        serde_json::json!({
            "capability": RUNTIME_CHANGES_CAPABILITY,
            "target": description.machine_id.to_string(),
        })
    );
    assert_eq!(
        service
            .changes_opens
            .load(std::sync::atomic::Ordering::SeqCst),
        0
    );
    assert_no_list_rpc(&service);
    assert!(
        client
            .about()
            .await
            .unwrap()
            .supports(DESCRIBE_CONTRACT_CAPABILITY)
    );
}

#[tokio::test]
async fn the_snapshot_derives_services_and_keeps_incomplete_rows_apart() {
    let (client, service, _session, _machine) = changes_session().await;
    let changes = client.runtime_changes().await.unwrap();

    let rows = snapshot(&changes).await;

    let view = rows.view();
    let services = view.services();
    assert_eq!(services.len(), 1);
    assert_eq!(services.first().unwrap().identity.to_string(), "app/api");
    assert_redacted(&serde_json::to_value(view.snapshot_ops()).unwrap());
    assert!(
        view.volumes().next().is_some(),
        "replicated Docker Volumes belong in the rows"
    );
    assert!(
        view.incomplete(RowKind::Container)
            .any(|key| key == INCOMPLETE_CONTAINER)
    );
    assert!(
        !view
            .containers()
            .any(|container| container.container_id.to_string() == INCOMPLETE_CONTAINER),
        "an incomplete row is not a delete of a present row"
    );
    assert_eq!(
        *service.changes_requests.lock().unwrap(),
        [RuntimeChangesRequest {
            compact_machines: true
        }]
    );
    assert_no_list_rpc(&service);
    assert_eq!(
        service
            .inspect_calls
            .load(std::sync::atomic::Ordering::SeqCst),
        0
    );
}

#[tokio::test]
async fn runtime_changes_negotiate_gzip() {
    let (client, service, _session, _machine) = changes_session().await;
    let _changes = client.runtime_changes().await.unwrap();

    assert!(
        service
            .changes_accept_gzip
            .load(std::sync::atomic::Ordering::SeqCst)
    );
}

#[tokio::test]
async fn the_server_sends_negotiated_gzip() {
    let service = DiscoveryService::new(changes_description());
    service.open_with_rows(frozen_ops());
    let (address, server) = serve_discovery(service).await;
    let mut client = MachineRpcClient::connect(format!("http://{address}"))
        .await
        .unwrap()
        .accept_compressed(CompressionEncoding::Gzip);
    let request = op::RuntimeChanges::into_request(RuntimeChangesRequest::default())
        .encode()
        .unwrap();

    let response = client.runtime_changes(Request::new(request)).await.unwrap();

    assert_eq!(
        response
            .metadata()
            .get("grpc-encoding")
            .and_then(|value| value.to_str().ok()),
        Some("gzip")
    );
    assert!(response.into_inner().message().await.unwrap().is_some());
    server.abort();
}

#[tokio::test]
async fn a_change_after_the_snapshot_carries_only_its_row() {
    let (client, service, _session, _machine) = changes_session().await;
    let changes = client.runtime_changes().await.unwrap();
    let mut rows = snapshot(&changes).await;

    service.push_change(RuntimeChange::Rows {
        ops: vec![RowOp::Put(Row::Volume(extra_volume()))],
        at: "2026-01-01T00:00:01Z".into(),
    });

    let changed = next_change(&changes).await;
    assert!(
        matches!(&changed, RuntimeChange::Rows { ops, .. } if ops.len() == 1),
        "{changed:?}"
    );
    assert_eq!(rows.apply(changed).unwrap().len(), 1);
    assert_eq!(rows.view().volumes().count(), 2);
    assert_no_list_rpc(&service);
}

#[tokio::test]
async fn cancel_ends_only_that_stream_and_leaves_the_client_usable() {
    let (client, service, _session, _machine) = changes_session().await;
    let changes = client.runtime_changes().await.unwrap();
    snapshot(&changes).await;
    let waiting = changes.next();
    tokio::pin!(waiting);
    assert!(
        timeout(Duration::from_millis(50), &mut waiting)
            .await
            .is_err()
    );

    changes.cancel();

    assert_eq!(
        timeout(Duration::from_secs(1), waiting)
            .await
            .expect("cancel must unblock next()")
            .unwrap(),
        None
    );
    wait_changes_rpc_dropped(&service).await;
    assert!(
        client
            .about()
            .await
            .unwrap()
            .supports(DESCRIBE_CONTRACT_CAPABILITY)
    );

    let again = client.runtime_changes().await.unwrap();
    snapshot(&again).await;
    again.cancel();
    wait_changes_rpc_dropped(&service).await;
    assert_eq!(
        service
            .changes_opens
            .load(std::sync::atomic::Ordering::SeqCst),
        2
    );
    assert_no_list_rpc(&service);
}

#[tokio::test]
async fn store_or_rpc_failure_ends_the_stream_with_a_typed_error() {
    let (client, service, _session, _machine) = changes_session().await;
    let changes = client.runtime_changes().await.unwrap();
    snapshot(&changes).await;

    service.fail_changes(Status::unavailable("store closed"));

    let error = timeout(Duration::from_secs(1), changes.next())
        .await
        .expect("failure must end the stream")
        .expect_err("daemon failure is a typed error");
    assert_eq!(error.code, RpcErrorCode::Unavailable);
    assert!(error.message.contains("store closed"));
}

#[tokio::test]
async fn unexpected_stream_end_asks_the_caller_to_reconnect() {
    let (client, service, _session, _machine) = changes_session().await;
    let changes = client.runtime_changes().await.unwrap();
    snapshot(&changes).await;

    service.end_changes();

    let error = timeout(Duration::from_secs(1), changes.next())
        .await
        .expect("ended stream must not hang")
        .expect_err("ended stream must ask the caller to reconnect");
    assert_eq!(error.code, RpcErrorCode::Unavailable);
}

#[tokio::test]
async fn lost_connection_asks_the_caller_to_reconnect() {
    let (client, _service, _session, machine) = changes_session().await;
    let changes = client.runtime_changes().await.unwrap();
    snapshot(&changes).await;

    machine.disconnect();

    let error = timeout(Duration::from_secs(2), changes.next())
        .await
        .expect("lost tunnel must not hang")
        .expect_err("lost tunnel must ask the caller to reconnect");
    assert_eq!(error.code, RpcErrorCode::Unavailable);
}

#[tokio::test]
async fn remote_cancellation_asks_the_caller_to_reconnect() {
    let (client, service, _session, _machine) = changes_session().await;
    let changes = client.runtime_changes().await.unwrap();
    snapshot(&changes).await;

    service.fail_changes(Status::cancelled("daemon cancelled runtime changes"));

    let error = timeout(Duration::from_secs(1), changes.next())
        .await
        .expect("remote cancellation must not hang")
        .expect_err("remote cancellation must ask the caller to reconnect");
    assert_eq!(error.code, RpcErrorCode::Unavailable);
}

#[tokio::test]
async fn a_reconnect_starts_with_a_fresh_snapshot_and_no_cursor() {
    let (client, service, _session, _machine) = changes_session().await;
    let changes = client.runtime_changes().await.unwrap();
    let first = snapshot(&changes).await;
    changes.cancel();
    assert_eq!(
        timeout(Duration::from_secs(1), changes.next())
            .await
            .expect("cancel must end the first stream")
            .unwrap(),
        None
    );
    drop(changes);

    let mut second = frozen_ops();
    second.push(RowOp::Put(Row::Volume(extra_volume())));
    service.open_with_rows(second);
    let changes = client.runtime_changes().await.unwrap();
    let reconnect = snapshot(&changes).await;
    assert_eq!(reconnect.view().volumes().count(), 2);
    assert_ne!(reconnect.view(), first.view());
    assert_eq!(
        *service.changes_requests.lock().unwrap(),
        [
            RuntimeChangesRequest {
                compact_machines: true
            },
            RuntimeChangesRequest {
                compact_machines: true
            }
        ]
    );
    changes.cancel();
}

#[tokio::test]
async fn node_decodes_a_message_above_tonics_default() {
    let description = changes_description();
    let session = UnixSession::start().await;
    let service = DiscoveryService::new(description.clone());
    let mut ops = frozen_ops();
    ops.push(RowOp::Put(Row::Certificate(
        ployz_core::CertificateObservation {
            hostname: ployz_core::CertificateHost::parse("large.example.com").unwrap(),
            status: ployz_core::CertificateAvailability::Failure,
            last_error: Some("x".repeat(4 * 1024 * 1024)),
            backoff: None,
            via_proxy: false,
        },
    )));
    service.open_with_rows(ops);
    let _machine = session
        .spawn_machine(description.machine_id, service.clone())
        .await;
    session
        .assert_sdk_script("node_runtime_changes.js", description.machine_id, &[])
        .await;
    assert_eq!(
        service
            .changes_opens
            .load(std::sync::atomic::Ordering::SeqCst),
        3
    );
    assert_no_list_rpc(&service);
}

#[tokio::test]
async fn about_and_runtime_changes_retry_a_transient_contract_read() {
    let (client, service, _session, _machine) = changes_session().await;
    service
        .describe_outcomes
        .lock()
        .unwrap()
        .push_back(DescribeOutcome::Status(Status::unavailable("lost read")));
    client.about().await.expect("safe read redials");
    service
        .describe_outcomes
        .lock()
        .unwrap()
        .push_back(DescribeOutcome::Status(Status::unavailable(
            "lost runtime changes contract read",
        )));
    let changes = client
        .runtime_changes()
        .await
        .expect("runtime changes use the redialed client");
    changes.cancel();
    client.close().await;
}

async fn changes_session() -> (sdk::Session, DiscoveryService, UnixSession, FakeMachine) {
    let description = changes_description();
    let session = UnixSession::start().await;
    let service = DiscoveryService::new(description.clone());
    service.open_with_rows(frozen_ops());
    let machine = session
        .spawn_machine(description.machine_id, service.clone())
        .await;
    let client = connect(&session.directory, description.machine_id.as_str()).await;
    (client, service, session, machine)
}

async fn connect(url: &str, machine_id: &str) -> sdk::Session {
    timeout(
        Duration::from_secs(5),
        unix_session::connect(url, machine_id),
    )
    .await
    .expect("connect must not hang")
    .unwrap()
}

async fn next_change(changes: &sdk::RuntimeChanges) -> RuntimeChange {
    timeout(Duration::from_secs(2), changes.next())
        .await
        .expect("a runtime change")
        .expect("runtime changes result")
        .expect("runtime changes item")
}

/// The stream's snapshot, folded until `Ready`.
async fn snapshot(changes: &sdk::RuntimeChanges) -> RuntimeRows {
    let mut rows = RuntimeRows::new();
    while !rows.ready() {
        rows.apply(next_change(changes).await).unwrap();
    }
    rows
}

async fn wait_changes_rpc_dropped(service: &DiscoveryService) {
    timeout(Duration::from_secs(2), service.changes_rpcs_dropped())
        .await
        .expect("cancel must drop the runtime changes RPC without another next()");
}

fn changes_description() -> ContractDescription {
    ContractDescription {
        machine_id: MachineId::parse("0123456789abcdef0123456789abcdef").unwrap(),
        protocol_major: PROTOCOL_MAJOR,
        daemon_version: "do-not-branch-on-me".into(),
        capabilities: [
            CapabilityName::parse(DESCRIBE_CONTRACT_CAPABILITY)
                .expect("catalogued capability names are valid"),
            CapabilityName::parse(RUNTIME_CHANGES_CAPABILITY)
                .expect("catalogued capability names are valid"),
        ]
        .into(),
        sealing: None,
        attest: None,
    }
}

fn frozen_ops() -> Vec<RowOp> {
    match serde_json::from_str(FROZEN_ROWS).unwrap() {
        RuntimeChange::Rows { ops, .. } => ops,
        other @ (RuntimeChange::Snapshot { .. }
        | RuntimeChange::Ready
        | RuntimeChange::Unrecognized) => {
            panic!("the frozen fixture is one Rows message: {other:?}")
        }
    }
}

fn extra_volume() -> DockerVolume {
    DockerVolume {
        id: DockerVolumeId {
            machine_id: MachineId::parse("0123456789abcdef0123456789abcdef").unwrap(),
            name: DockerVolumeName::parse("logs").unwrap(),
        },
        options: Default::default(),
        labels: Default::default(),
        storage: ployz_core::DockerVolumeStorageObservation::Plain {
            driver: "local".into(),
        },
    }
}

fn assert_redacted(view: &serde_json::Value) {
    let text = view.to_string();
    for forbidden in [
        "BEGIN CERTIFICATE",
        "BEGIN PRIVATE KEY",
        "private_key",
        "challenge_token",
        "challenge_response",
        "renewal_token",
    ] {
        assert!(
            !text.contains(forbidden),
            "{forbidden} must not appear in the runtime rows"
        );
    }
}

fn assert_no_list_rpc(service: &DiscoveryService) {
    assert_eq!(
        service
            .list_rpc_calls
            .load(std::sync::atomic::Ordering::SeqCst),
        0
    );
}
