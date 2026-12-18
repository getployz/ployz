use std::{
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::Arc,
    time::Duration,
};

use ployz::{
    connect::{BoxProxyStream, ConnectError, Connector},
    context::Connection,
    sdk,
};
use ployz_core::{
    FORBIDDEN_CODE, ManagementCapability, ManagementClientLabel, ManagementIdentity, RpcErrorCode,
    SetManagementClientRequest, SetManagementClientResponse,
};
use serde_json::{Value, json};
use tokio::{sync::Notify, time::timeout};
use tonic::{Status, transport::Channel};

use super::sdk::advertised_description;
use super::support::DiscoveryService;
use super::unix_session::{self, UnixSession};

struct FailingConnector<F>(F);

#[tonic::async_trait]
impl<F> Connector for FailingConnector<F>
where
    F: Fn() -> ConnectError + Send + Sync + 'static,
{
    async fn connect(&self, _connection: &Connection) -> Result<Channel, ConnectError> {
        Err((self.0)())
    }

    async fn dial_proxy(
        &self,
        _connection: &Connection,
        _network: &str,
        _address: &str,
    ) -> Result<BoxProxyStream, ConnectError> {
        Err(ConnectError::Attempt("unused".into()))
    }
}

fn dummy_connection() -> Connection {
    Connection::tcp(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 1))
}

fn test_capability() -> ManagementCapability {
    ManagementCapability::new(ManagementIdentity::from_bytes([7; 32]), [9; 32])
}

#[tokio::test]
async fn connect_expecting_preserves_daemon_identity_refusals_vs_unanswered_transport_failures() {
    let refused = match sdk::connect_expecting(
        vec![dummy_connection()],
        Arc::new(FailingConnector(|| ConnectError::ClientRefused)),
        None,
    )
    .await
    {
        Ok(_) => panic!("refused capability must fail"),
        Err(error) => error,
    };
    assert!(!refused.unanswered, "{refused:?}");
    assert_eq!(refused.error.code, RpcErrorCode::Unauthenticated);
    assert_eq!(refused.error.details, Value::Null);

    let cleared = match sdk::connect_expecting(
        vec![dummy_connection()],
        Arc::new(FailingConnector(|| ConnectError::ClientCleared)),
        None,
    )
    .await
    {
        Ok(_) => panic!("cleared capability must fail"),
        Err(error) => error,
    };
    assert!(!cleared.unanswered, "{cleared:?}");
    assert_eq!(cleared.error.code, RpcErrorCode::Unauthenticated);
    assert_eq!(
        cleared.error.details,
        json!({ "management_client": "cleared" })
    );

    let unreachable = match sdk::connect_expecting(
        vec![dummy_connection()],
        Arc::new(FailingConnector(|| {
            ConnectError::Io(io::Error::new(
                io::ErrorKind::ConnectionRefused,
                "connection refused",
            ))
        })),
        None,
    )
    .await
    {
        Ok(_) => panic!("unreachable transport must fail"),
        Err(error) => error,
    };
    assert!(unreachable.unanswered, "{unreachable:?}");
    assert_eq!(unreachable.error.code, RpcErrorCode::Internal);

    let not_ready = match sdk::connect_expecting(
        vec![dummy_connection()],
        Arc::new(FailingConnector(|| ConnectError::EntryNotReady)),
        None,
    )
    .await
    {
        Ok(_) => panic!("unanswered entry must fail"),
        Err(error) => error,
    };
    assert!(not_ready.unanswered, "{not_ready:?}");
    assert_eq!(not_ready.error.code, RpcErrorCode::Internal);

    let empty = match sdk::connect_expecting(
        Vec::new(),
        Arc::new(FailingConnector(|| ConnectError::EntryNotReady)),
        None,
    )
    .await
    {
        Ok(_) => panic!("empty connections must fail"),
        Err(error) => error,
    };
    assert!(!empty.unanswered, "{empty:?}");
    assert_eq!(empty.error.code, RpcErrorCode::InvalidArgument);
}

#[tokio::test]
async fn set_management_client_returns_capability_and_preserves_refusals() {
    let description = advertised_description();
    let sessions = UnixSession::start().await;
    let service = DiscoveryService::new(description.clone());
    let outcome = service.management_client_outcome.clone();
    let requests = service.management_client_requests.clone();
    let _machine = sessions
        .spawn_machine(description.machine_id, service)
        .await;
    let session = unix_session::connect(&sessions.directory, description.machine_id.as_str())
        .await
        .unwrap();

    let expected = test_capability();
    *outcome.lock().unwrap() = Some(Ok(SetManagementClientResponse {
        capability: Some(expected.clone()),
    }));
    let label = ManagementClientLabel::parse("cli-device").unwrap();
    let got = session.set_management_client(label.clone()).await.unwrap();
    assert_eq!(got, expected);
    assert_eq!(
        *requests.lock().unwrap(),
        vec![SetManagementClientRequest::Set {
            label: label.clone()
        }]
    );

    *outcome.lock().unwrap() = Some(Err(Status::permission_denied("only Cloud manages slots")));
    let refusal = session
        .set_management_client(ManagementClientLabel::parse("cloud").unwrap())
        .await
        .expect_err("daemon refusal must propagate");
    assert!(!refusal.unanswered, "{refusal:?}");
    assert_eq!(refusal.error.code, RpcErrorCode::from(FORBIDDEN_CODE));
    assert!(
        refusal
            .error
            .to_string()
            .contains("only Cloud manages slots"),
        "{refusal:?}"
    );
    assert!(
        refusal.error.details.get("reply_lost").is_none(),
        "{refusal:?}"
    );

    session.close().await;
    let closed = session
        .set_management_client(label)
        .await
        .expect_err("closed session must fail before sending");
    assert!(!closed.unanswered, "{closed:?}");
    assert_eq!(closed.error.code, RpcErrorCode::Unavailable);
}

#[tokio::test]
async fn set_management_client_marks_in_flight_session_close_as_unanswered() {
    let description = advertised_description();
    let sessions = UnixSession::start().await;
    let received = Arc::new(Notify::new());
    let mut service = DiscoveryService::new(description.clone());
    service.mutation_blocked = Some(received.clone());
    let _machine = sessions
        .spawn_machine(description.machine_id, service)
        .await;
    let session = unix_session::connect(&sessions.directory, description.machine_id.as_str())
        .await
        .unwrap();

    let label = ManagementClientLabel::parse("cloud").unwrap();
    let pending = {
        let session = session.clone();
        tokio::spawn(async move { session.set_management_client(label).await })
    };
    timeout(Duration::from_secs(5), received.notified())
        .await
        .expect("entry took SetManagementClient");
    session.close().await;

    let failure = timeout(Duration::from_secs(5), pending)
        .await
        .expect("closing session must end the wait")
        .unwrap()
        .expect_err("closed in-flight call must fail");
    assert!(failure.unanswered, "{failure:?}");
    assert_eq!(failure.error.code, RpcErrorCode::Unavailable);
}

#[tokio::test]
async fn clear_management_client_succeeds_preserves_refusals_and_handles_session_close() {
    let description = advertised_description();
    let sessions = UnixSession::start().await;
    let service = DiscoveryService::new(description.clone());
    let outcome = service.management_client_outcome.clone();
    let requests = service.management_client_requests.clone();
    let _machine = sessions
        .spawn_machine(description.machine_id, service)
        .await;
    let session = unix_session::connect(&sessions.directory, description.machine_id.as_str())
        .await
        .unwrap();

    let label = ManagementClientLabel::parse("cli-device").unwrap();
    *outcome.lock().unwrap() = Some(Ok(SetManagementClientResponse { capability: None }));
    session
        .clear_management_client(label.clone())
        .await
        .unwrap();
    assert_eq!(
        *requests.lock().unwrap(),
        vec![SetManagementClientRequest::Clear {
            label: label.clone()
        }]
    );

    *outcome.lock().unwrap() = Some(Err(Status::permission_denied("only Cloud manages slots")));
    let refusal = session
        .clear_management_client(label.clone())
        .await
        .expect_err("daemon refusal must propagate");
    assert_eq!(refusal.code, RpcErrorCode::from(FORBIDDEN_CODE));
    assert!(
        refusal.to_string().contains("only Cloud manages slots"),
        "{refusal:?}"
    );
    assert!(refusal.details.get("reply_lost").is_none(), "{refusal:?}");

    session.close().await;
    let closed = session
        .clear_management_client(label)
        .await
        .expect_err("closed session must fail");
    assert_eq!(closed.code, RpcErrorCode::Unavailable);
}

#[tokio::test]
async fn clear_management_client_ends_when_session_closes_in_flight() {
    let description = advertised_description();
    let sessions = UnixSession::start().await;
    let received = Arc::new(Notify::new());
    let mut service = DiscoveryService::new(description.clone());
    service.mutation_blocked = Some(received.clone());
    let _machine = sessions
        .spawn_machine(description.machine_id, service)
        .await;
    let session = unix_session::connect(&sessions.directory, description.machine_id.as_str())
        .await
        .unwrap();

    let label = ManagementClientLabel::parse("cloud").unwrap();
    let pending = {
        let session = session.clone();
        tokio::spawn(async move { session.clear_management_client(label).await })
    };
    timeout(Duration::from_secs(5), received.notified())
        .await
        .expect("entry took Clear");
    session.close().await;

    let error = timeout(Duration::from_secs(5), pending)
        .await
        .expect("closing session must end the wait")
        .unwrap()
        .expect_err("closed in-flight call must fail");
    assert_eq!(error.code, RpcErrorCode::Unavailable);
}
