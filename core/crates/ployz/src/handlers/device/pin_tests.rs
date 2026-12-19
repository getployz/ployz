use std::sync::Arc;

use ployz_core::{MachineName, SealingPublicKey};
use ployz_testkit::fake_fleet::{FakeFleet, FleetFile, Scenario};
use serde_json::json;

use super::*;
use crate::cloud::login::Secret;
use crate::context::{Connection, ConnectionSource, SelectedConnections};
use std::path::Path;

const ORGANIZATION: &str = "org-1";

fn key(byte: u8) -> SealingPublicKey {
    SealingPublicKey::from_bytes([byte; 32])
}

fn token(cloud: String) -> Credential {
    Credential::Token {
        cloud,
        token: Secret::new("ployz_secret".to_owned()),
        from: crate::cloud::account::TokenFrom::Env,
    }
}

/// A Cloud whose Organization backs up `backed_up` as its Cluster's key.
fn cloud(backed_up: SealingPublicKey) -> Credential {
    token(crate::cloud::account::testing::fake_cloud(
        move |route, _| match route {
            "GET /api/cli/organizations" => (
                200,
                json!({"organizations": [
                    {"id": ORGANIZATION, "slug": "acme", "name": "Acme", "current": true}
                ]}),
            ),
            "POST /api/cli/sealing/recovery" => (
                200,
                json!({"publicKey": backed_up, "backup": null, "digest": null, "generation": 0}),
            ),
            other => panic!("unexpected {other}"),
        },
    ))
}

/// One Server, edge, holding key 1.
fn fleet(sockets: &Path) -> FakeFleet {
    let file: FleetFile = serde_json::from_value(json!({"machines": [
        {"name": "edge", "id": "1".repeat(32), "version": "0.4.0", "online": true,
         "sealing": key(1).to_string()},
    ]}))
    .unwrap();
    FakeFleet::start(file, Scenario::default(), sockets, None).unwrap()
}

async fn client(fleet: &FakeFleet, source: ConnectionSource) -> Client {
    let socket = fleet.socket(&MachineName::parse("edge").unwrap()).unwrap();
    crate::connect::connect_selected_with(
        SelectedConnections {
            source,
            connections: vec![Connection::unix(socket).unwrap()],
        },
        Arc::new(crate::connect::SystemConnector::default()),
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn a_pin_keeps_the_key_the_server_reports_over_its_own_socket() {
    let sockets = tempfile::tempdir().unwrap();
    let fleet = fleet(sockets.path());
    let home = tempfile::tempdir().unwrap();
    let pins = Pins::beside(&home.path().join("config.toml"));
    let mut chosen = client(&fleet, ConnectionSource::LocalSocket).await;

    let (organization, pin, replaced) = pin_through(
        &mut chosen,
        &cloud(key(1)),
        &pins,
        &home.path().join("config.toml"),
    )
    .await
    .unwrap();

    assert_eq!(organization.id, ORGANIZATION);
    assert_eq!(pin.public_key, key(1));
    assert_eq!(pin.server.to_string(), "edge");
    assert_eq!(replaced, None);
    assert_eq!(pins.get(ORGANIZATION).unwrap(), Some(pin));
}

#[tokio::test]
async fn a_pin_refuses_a_route_cloud_chose_or_a_key_cloud_doesnt_back_up() {
    let sockets = tempfile::tempdir().unwrap();
    let fleet = fleet(sockets.path());
    let home = tempfile::tempdir().unwrap();
    let pins = Pins::beside(&home.path().join("config.toml"));

    let mut from_cloud = client(&fleet, ConnectionSource::Cloud).await;
    let refusal = pin_through(
        &mut from_cloud,
        &cloud(key(1)),
        &pins,
        &home.path().join("config.toml"),
    )
    .await
    .unwrap_err();
    assert!(
        refusal
            .report()
            .message
            .contains("SSH or the local socket only"),
        "{}",
        refusal.report().message
    );

    let mut chosen = client(&fleet, ConnectionSource::LocalSocket).await;
    let refusal = pin_through(
        &mut chosen,
        &cloud(key(9)),
        &pins,
        &home.path().join("config.toml"),
    )
    .await
    .unwrap_err();
    assert_eq!(refusal.report().code, ployz_core::RpcErrorCode::Conflict);
    assert!(refusal.report().message.contains("nothing was pinned"));

    assert_eq!(pins.get(ORGANIZATION).unwrap(), None, "a refusal pinned");
}

#[tokio::test]
async fn a_pin_keeps_this_computers_copy_of_the_key_it_pinned() {
    let secret = [6; 32];
    let held = SealingPublicKey::from_bytes(ployz_core::hpke_suite::public_key(&secret));
    let sockets = tempfile::tempdir().unwrap();
    let file: FleetFile = serde_json::from_value(json!({"machines": [
        {"name": "edge", "id": "1".repeat(32), "version": "0.4.0", "online": true,
         "sealing_secret": ployz_core::hex::encode(&secret)},
    ]}))
    .unwrap();
    let fleet = FakeFleet::start(file, Scenario::default(), sockets.path(), None).unwrap();
    let home = tempfile::tempdir().unwrap();
    let config = home.path().join("config.toml");
    let device = [5; 32];
    crate::device::key::store(&crate::device::key::path(&config), &device).unwrap();
    let pins = Pins::beside(&config);
    let mut chosen = client(&fleet, ConnectionSource::LocalSocket).await;

    pin_through(&mut chosen, &cloud(held), &pins, &config)
        .await
        .unwrap();

    let kept: serde_json::Value = serde_json::from_slice(
        &std::fs::read(crate::config_dir::ConfigDir::new(&config).sealing_key_copies()).unwrap(),
    )
    .unwrap();
    let copy: ployz_core::RecoveryCopy = serde_json::from_value(
        kept.get(held.to_string())
            .and_then(|held| held.get("copy"))
            .cloned()
            .unwrap(),
    )
    .unwrap();
    let opened = ployz_core::recovery_copy::DeviceRecipient::derive(&device, "", &held)
        .open(&copy, &held)
        .unwrap();
    assert_eq!(*opened, secret);
}
