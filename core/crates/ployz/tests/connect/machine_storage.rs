use std::sync::atomic::Ordering;

use ployz::deploy::{DeployIntent, PlanOptions};
use ployz_core::{
    CapabilityName, ContractDescription, MACHINE_STORAGE_OBSERVATION_CAPABILITY, MachineId,
    Namespace, PROTOCOL_MAJOR, RequestedServiceSpec,
};
use serde_json::Value;

use super::{
    run_ployz,
    support::{DiscoveryService, connected_client, machine, serve_discovery},
};

fn storage_service(advertised: bool) -> DiscoveryService {
    DiscoveryService::new(ContractDescription {
        attest: None,
        machine_id: MachineId::random(),
        protocol_major: PROTOCOL_MAJOR,
        daemon_version: "test".into(),
        capabilities: if advertised {
            [CapabilityName::parse(MACHINE_STORAGE_OBSERVATION_CAPABILITY).unwrap()].into()
        } else {
            Default::default()
        },
        sealing: None,
    })
}

#[tokio::test]
async fn machines_returns_raw_list_machines_observations_without_storage_fanout() {
    let service = storage_service(true);
    let (mut client, server, _) = connected_client(service.clone()).await;

    let observed = client.machines().await.unwrap();

    assert_eq!(observed, vec![machine('a', "one")]);
    assert_eq!(service.inspect_calls.load(Ordering::SeqCst), 0);
    server.abort();
}

#[tokio::test]
async fn machine_ls_observes_storage_only_when_the_target_advertises_it() {
    for advertised in [true, false] {
        let mut service = storage_service(advertised);
        service.storage = ployz_core::MachineStorageObservation::Pool {
            size_bytes: std::num::NonZeroU64::new(4_294_967_296).unwrap(),
            used_bytes: 3_865_470_566,
            free_bytes: 429_496_730,
        };
        let (address, server) = serve_discovery(service).await;

        let output = run_ployz(address, &["server", "ls", "--json"]).await;

        assert!(output.status.success(), "{output:?}");
        let observed: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(
            observed.pointer("/servers/0/storage"),
            Some(&if advertised {
                serde_json::json!({
                    "state": "pool",
                    "size_bytes": 4_294_967_296_u64,
                    "used_bytes": 3_865_470_566_u64,
                    "free_bytes": 429_496_730_u64,
                })
            } else {
                Value::Null
            })
        );
        server.abort();
    }
}

/// A Server's row carries the storage reading it took of itself, so `server ls` shows it,
/// with its time, even when the Server can't be asked for storage now.
#[tokio::test]
async fn machine_ls_shows_the_storage_reading_a_server_published() {
    let mut service = storage_service(false);
    let published = ployz_core::MachineStorageObservation::Pool {
        size_bytes: std::num::NonZeroU64::new(4_294_967_296).unwrap(),
        used_bytes: 3_865_470_566,
        free_bytes: 429_496_730,
    };
    service
        .machines
        .first_mut()
        .unwrap()
        .machine
        .runtime
        .storage = Some(ployz_core::StorageReading {
        storage: Some(published),
        observed_at_unix_seconds: 1_700_000_000,
    });
    let (address, server) = serve_discovery(service).await;

    let output = run_ployz(address, &["server", "ls", "--json"]).await;

    assert!(output.status.success(), "{output:?}");
    let observed: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        observed.pointer("/servers/0/storage"),
        Some(&serde_json::to_value(published).unwrap())
    );
    assert_eq!(
        observed.pointer("/servers/0/machine/runtime/storage/observed_at_unix_seconds"),
        Some(&Value::from(1_700_000_000_u64))
    );
    server.abort();
}

#[tokio::test]
async fn machine_ls_warns_without_failing_when_one_daemon_version_differs() {
    let mut service = storage_service(true);
    service
        .machines
        .first_mut()
        .unwrap()
        .machine
        .runtime
        .daemon_version = "0.0.0-old".into();
    let (address, server) = serve_discovery(service).await;

    let output = run_ployz(address, &["server", "ls"]).await;

    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8(output.stderr).unwrap(),
        format!(
            "! 1 Server runs a daemon version different from CLI {}.\n",
            env!("CARGO_PKG_VERSION")
        )
    );
    server.abort();
}

#[tokio::test]
async fn machine_ls_does_not_warn_when_every_daemon_matches() {
    let mut service = storage_service(true);
    service
        .machines
        .first_mut()
        .unwrap()
        .machine
        .runtime
        .daemon_version = env!("CARGO_PKG_VERSION").into();
    let (address, server) = serve_discovery(service).await;

    let output = run_ployz(address, &["server", "ls"]).await;

    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stderr, b"");
    server.abort();
}

#[tokio::test]
async fn deploy_preview_observes_storage_before_refusing_a_stateless_explicit_target() {
    let mut service = storage_service(true);
    service.storage = ployz_core::MachineStorageObservation::Stateless;
    let (mut client, server, _) = connected_client(service).await;
    let requested: RequestedServiceSpec = serde_json::from_value(serde_json::json!({
        "name": "api",
        "mode": { "mode": "replicated", "replicas": 1 },
        "container": { "image": "busybox", "pull_policy": "always" },
        "placement": { "constraints": ["node.id==aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"] },
        "volumes": [{
            "reference": "data",
            "source": { "kind": "provisioned", "name": "data", "maximum_bytes": 1024 }
        }],
        "mounts": [{ "volume": "data", "target": "/data" }]
    }))
    .unwrap();
    let intent = DeployIntent::apply_one(
        Namespace::parse("app").unwrap(),
        requested,
        PlanOptions::default(),
    );
    let error = client.preview(intent).await.unwrap_err().to_string();

    assert!(error.contains("cannot host Managed volumes"), "{error}");
    assert!(
        error.contains("pick a Server with Managed volumes"),
        "{error}"
    );
    server.abort();
}
