use ployz_core::{MachineName, SealingPublicKey};
use ployz_testkit::fake_fleet::{FakeFleet, Scenario};

use super::{Roster, Survey};
use crate::context::ConnectionSource;

fn key(byte: u8) -> SealingPublicKey {
    SealingPublicKey::from_bytes([byte; 32])
}

fn fleet(sockets: &std::path::Path, web_predates_key_steps: bool) -> FakeFleet {
    let file = serde_json::from_value(serde_json::json!({"machines": [
        {"name": "edge", "id": "1".repeat(32), "version": "0.4.0", "online": true,
         "sealing": key(1).to_string()},
        {"name": "web", "id": "2".repeat(32), "version": "0.4.0", "online": true,
         "sealing": key(1).to_string(), "predates_key_steps": web_predates_key_steps},
    ]}))
    .unwrap();
    FakeFleet::start(file, Scenario::default(), sockets, None).unwrap()
}

/// A client entering at `edge` and holding a route to every Server's own socket, as a CLI
/// holds one per Server.
async fn client(fleet: &FakeFleet) -> crate::connect::Client {
    let socket = fleet.socket(&MachineName::parse("edge").unwrap()).unwrap();
    let routes = fleet
        .sockets()
        .unwrap()
        .into_iter()
        .map(|(id, socket)| {
            crate::context::Connection::unix(socket)
                .unwrap()
                .with_machine_id(id)
        })
        .collect();
    crate::connect::connect_selected_with(
        crate::context::SelectedConnections {
            source: ConnectionSource::Direct,
            connections: vec![crate::context::Connection::unix(socket).unwrap()],
        },
        std::sync::Arc::new(crate::connect::SystemConnector::default()),
    )
    .await
    .unwrap()
    .with_routes(crate::cluster::Routes::chosen(routes, false))
}

#[tokio::test]
async fn every_member_names_the_cluster_key_it_holds() {
    let sockets = tempfile::tempdir().unwrap();
    let fleet = fleet(sockets.path(), false);
    let mut client = client(&fleet).await;

    let roster = Roster::read(&mut client).await.unwrap();

    assert_eq!(roster.members.len(), 2);
    assert!(roster.gaps.is_complete());
    assert_eq!(roster.cluster().unwrap(), key(1));
}

#[tokio::test]
async fn a_member_from_before_scoped_keys_is_named_for_upgrade() {
    let sockets = tempfile::tempdir().unwrap();
    let fleet = fleet(sockets.path(), true);
    let mut client = client(&fleet).await;

    let Survey::Outdated(outdated) = Roster::survey(&mut client).await.unwrap() else {
        panic!("web predates scoped keys");
    };

    let matches = crate::cli::command()
        .try_get_matches_from(["ployz", "login", "--connect", "ssh://root@edge"])
        .unwrap();
    assert_eq!(
        outdated.upgrade(&matches),
        "ployz --connect '<CONNECT>' server upgrade stable web"
    );
}
