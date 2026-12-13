use ployz_core::{Rpc, op};
use tonic::{body::Body, codegen::http, transport::Channel};
use tower::ServiceExt as _;

use super::{MachineApi, MachineService, test_socket};
use ployzd_core::machine::{LocalMachineStore, RecordOwner};

async fn refusal(channel: Channel, path: &str) -> Option<tonic::Status> {
    let request = http::Request::builder()
        .method("POST")
        .uri(format!("http://machine.invalid{path}"))
        .header("content-type", "application/grpc")
        .header("te", "trailers")
        .body(Body::empty())
        .unwrap();
    let response = channel.oneshot(request).await.unwrap();
    tonic::Status::from_header_map(response.headers())
        .filter(|status| status.message().contains("your ployz CLI is older"))
}

#[tokio::test]
async fn an_older_cli_is_refused_its_changes_but_not_its_reads_or_upgrade() {
    let data_dir = std::env::temp_dir().join(format!(
        "ployzd-old-cli-{}",
        ployz_core::MachineId::random()
    ));
    std::fs::create_dir_all(&data_dir).unwrap();
    let store = RecordOwner::spawn(LocalMachineStore::open(&data_dir).unwrap()).unwrap();
    let socket = test_socket::socket_in(&data_dir);
    let (_client, server) = test_socket::served(
        MachineApi::from_local(MachineService::with_cluster(store, None)),
        &socket,
    )
    .await;
    let old = || test_socket::older_cli_channel_to(&socket);

    let refused = refusal(old().await, op::EnsureContainer::PATH)
        .await
        .expect("an old CLI's EnsureContainer is refused");
    assert_eq!(refused.code(), tonic::Code::PermissionDenied);
    assert_eq!(
        refused.message(),
        format!(
            "This Server runs Ployz {version}; your ployz CLI is older. Upgrade your CLI: curl -fsSL https://ployz.sh | sh -s -- {version}",
            version = env!("CARGO_PKG_VERSION")
        )
    );
    assert!(!refused.details().is_empty());
    for path in [op::PrepareVolumes::PATH, op::RemoveVolume::PATH] {
        assert!(refusal(old().await, path).await.is_some(), "{path}");
    }

    for path in [
        op::RequestMachineUpgrade::PATH,
        op::Inspect::PATH,
        op::DescribeContract::PATH,
    ] {
        assert!(refusal(old().await, path).await.is_none(), "{path}");
    }
    let current = test_socket::channel_to(&socket).await;
    assert!(refusal(current, op::EnsureContainer::PATH).await.is_none());

    server.abort();
    std::fs::remove_dir_all(data_dir).ok();
}

#[tokio::test]
async fn the_installed_pilot_names_the_disabled_backup_capability() {
    let dir = tempfile::tempdir().unwrap();
    let owner = RecordOwner::spawn(LocalMachineStore::open(dir.path()).unwrap()).unwrap();
    let socket = test_socket::socket_in(dir.path());
    let (mut client, server) =
        test_socket::served(MachineApi::builder(owner).build(), &socket).await;
    let status = client
        .set_backup_bucket(ployz_core::OpaquePayload::default())
        .await
        .unwrap_err();
    server.abort();
    assert_eq!(status.code(), tonic::Code::FailedPrecondition);
    let details = ployz_core::status_details(status.details()).unwrap();
    assert_eq!(
        details
            .get("capability")
            .and_then(serde_json::Value::as_str),
        Some("ployz.backup.bucket.v1")
    );
}
