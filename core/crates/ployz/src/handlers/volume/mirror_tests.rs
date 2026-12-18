use std::sync::Arc;

use chrono::Utc;
use ployz_core::{
    DeviceKey, DockerVolumeName, Hint, MachineId, MachineName, MirrorVolumeRequest, Namespace,
    RpcErrorCode, SealingPublicKey, SlotId, Snapshot, SnapshotGuid, VolumeCopy,
    authority::{MirrorEnd, MirrorStopFacts, Signer, Timestamp, TrustedKeys, mirror_stop},
    mirror::VolumeMirror,
};
use ployz_testkit::fake_fleet::{FakeFleet, FleetFile, Scenario};

use super::super::restore::Seen;
use super::{Kind, MirrorName, Places, add_on, pull_now, remove_signed, sort, state_at};
use crate::connect::{SystemConnector, connect_selected_with};
use crate::context::{Connection, ConnectionSource, SelectedConnections};
use crate::ui::Tone;

fn pulled_at(created_unix_seconds: i64, failure: Option<&str>) -> VolumeMirror {
    VolumeMirror {
        to: MachineId::parse("b".repeat(32)).unwrap(),
        slot: SlotId::new(7),
        newest: Some(Snapshot {
            name: "w-3-1".parse().unwrap(),
            guid: SnapshotGuid::new(1),
            created_unix_seconds,
        }),
        copying: None,
        pulling: None,
        failure: failure.map(str::to_owned),
        silent: None,
        size_bytes: None,
    }
}

#[test]
fn a_mirror_whose_newest_point_is_older_than_three_pulls_reads_lagging() {
    let now = 1_800_000_000;
    assert_eq!(
        state_at(&pulled_at(now - 52 * 60, None), "b", now),
        ("Lagging · 52 min old".to_owned(), Tone::Bad, Kind::Lagging)
    );
    assert_eq!(
        state_at(&pulled_at(now - 52 * 60, Some("out of space")), "b", now),
        ("Lagging: no room on b".to_owned(), Tone::Bad, Kind::Lagging)
    );
    assert_eq!(
        state_at(&pulled_at(now - 14 * 60, None), "b", now),
        ("Live · 14 min old".to_owned(), Tone::Good, Kind::Live)
    );
}

#[test]
fn a_slot_is_listed_as_a_mirror_only_when_a_move_could_land_on_it() {
    let volume = ployz_store::VolumeName::parse("data").unwrap();
    let mirror = pulled_at(1_800_000_000, None);
    let held = Seen {
        id: mirror.to,
        name: "web-2".to_owned(),
        copy: Ok(Some(VolumeCopy::Slot {
            slot: mirror.slot,
            readonly: true,
            newest: None,
            resume_token: None,
            pull: None,
            pull_state: None,
            origin: None,
        })),
        read: None,
        pinned: None,
    };
    let tracked = [mirror];
    for (listed, mirrors, not_in_use) in [
        (Some(&tracked[..]), vec!["data-web-2"], vec![]),
        (None, vec!["data-web-2"], vec![]),
        (
            Some(&[][..]),
            vec![],
            vec!["web-2: not a Mirror its writer follows; a move can't land on it"],
        ),
    ] {
        let mut places = Places {
            server: Some("web-1".to_owned()),
            machine: None,
            in_use: None,
            usage: None,
            warning: None,
            mirrors: Vec::new(),
            not_in_use: Vec::new(),
            silent: Vec::new(),
            handed_to: None,
        };
        sort(
            &mut places,
            &volume,
            std::slice::from_ref(&held),
            listed,
            &[],
        );
        let placed: Vec<&str> = places
            .mirrors
            .iter()
            .map(|placed| placed.mirror.as_str())
            .collect();
        let kept: Vec<String> = places
            .not_in_use
            .iter()
            .map(|kept| format!("{}: {}", kept.server, kept.why))
            .collect();
        assert_eq!(placed, mirrors, "{listed:?}");
        assert_eq!(kept, not_in_use, "{listed:?}");
    }
}

const CLUSTER: [u8; 32] = [5; 32];

fn web(name: &str) -> MachineName {
    MachineName::parse(name).unwrap()
}

async fn fleet(
    scenario: serde_json::Value,
) -> (
    FakeFleet,
    tempfile::TempDir,
    crate::connect::Client,
    DockerVolumeName,
) {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../dashboard/evals/agent/machines.json");
    let mut machines: FleetFile =
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    for machine in &mut machines.machines {
        machine.sealing = Some(SealingPublicKey::from_bytes(CLUSTER));
    }
    let scenario: Scenario = serde_json::from_value(scenario).unwrap();
    let sockets = tempfile::tempdir().unwrap();
    let ids: Vec<_> = machines
        .machines
        .iter()
        .map(|machine| (machine.name.clone(), machine.id))
        .collect();
    let fleet = FakeFleet::start(machines, scenario, sockets.path(), None).unwrap();
    // Entered at web-1, with each Server's own socket as the route to it.
    let routes = ids
        .iter()
        .map(|(name, id)| {
            Connection::unix(fleet.socket(name).unwrap())
                .unwrap()
                .with_machine_id(*id)
        })
        .collect();
    let client = connect_selected_with(
        SelectedConnections {
            source: ConnectionSource::Direct,
            connections: vec![Connection::unix(fleet.socket(&web("web-1")).unwrap()).unwrap()],
        },
        Arc::new(SystemConnector::default()),
    )
    .await
    .unwrap()
    .with_routes(crate::cluster::Routes::chosen(routes, false));
    let docker = Namespace::parse("app-production")
        .unwrap()
        .volume_name(&DockerVolumeName::parse("pgdata").unwrap());
    (fleet, sockets, client, docker)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_volume_takes_a_mirror_on_each_server_it_is_asked_for() {
    let (fleet, _sockets, client, docker) = fleet(serde_json::json!({})).await;
    fleet.online(&web("web-3")).unwrap();
    let volume = ployz_store::VolumeName::parse("pgdata").unwrap();

    for server in ["web-2", "web-3"] {
        let target = ployz_core::MachineTarget::parse(server).unwrap();
        add_on(client.clone(), &volume, &docker, &target)
            .await
            .unwrap_or_else(|error| panic!("{server}: {error}"));
    }

    let started: Vec<String> = fleet
        .ledger()
        .unwrap()
        .iter()
        .filter(|entry| {
            entry.command == "mirror_volume"
                && entry.request.pointer("/ask/kind") == Some(&serde_json::json!("start"))
        })
        .map(|entry| entry.machine.to_string())
        .collect();
    assert_eq!(started, ["web-2", "web-3"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mirror_rm_signs_both_ends_with_the_device_key_a_server_off_the_entry_needs() {
    let cluster = SealingPublicKey::from_bytes(CLUSTER);
    let (fleet, _sockets, client, docker) = fleet(serde_json::json!({
        "mirrors": [{"namespace": "app-production", "volume": "pgdata", "machine": "web-2"}]
    }))
    .await;
    let namespace = Namespace::parse("app-production").unwrap();
    let signer = Signer::from_seed(&[7; 32]);

    let released = remove_signed(
        client,
        &ployz_store::VolumeName::parse("pgdata").unwrap(),
        (&namespace, &docker),
        "web-2",
        &signer,
        None,
    )
    .await
    .unwrap();

    assert_eq!(released, Some(true));
    let (home, mirror) = (
        MachineId::parse("0".repeat(31) + "1").unwrap(),
        MachineId::parse("0".repeat(31) + "2").unwrap(),
    );
    let trusted = TrustedKeys::new([DeviceKey::from(signer.public())], [], []);
    let slot = SlotId::new(1);
    let ends = [
        (
            web("web-2"),
            mirror,
            MirrorEnd::Stop {
                volume: &docker,
                slot,
            },
        ),
        (
            web("web-1"),
            home,
            MirrorEnd::Forget {
                volume: &docker,
                to: mirror,
                slot,
            },
        ),
    ];
    let ledger = fleet.ledger().unwrap();
    for (name, machine, end) in ends {
        let asked = ledger
            .iter()
            .find(|entry| entry.command == "mirror_volume" && entry.machine == name)
            .unwrap_or_else(|| panic!("{name} was never asked"));
        let request: MirrorVolumeRequest = serde_json::from_value(asked.request.clone()).unwrap();
        let approval = request
            .approval
            .unwrap_or_else(|| panic!("{name}'s ask carries no approval"));
        let facts = MirrorStopFacts {
            trusted: &trusted,
            cluster: Some(cluster),
            machine,
            now: Timestamp::now(),
        };
        mirror_stop::verify(&approval, end, &facts).unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mirror_rm_with_no_writer_left_stops_the_copy_only_with_the_volume_typed() {
    let (fleet, _sockets, client, docker) = fleet(serde_json::json!({
        "mirrors": [{"namespace": "app-production", "volume": "pgdata", "machine": "web-2"}],
        "drop_volumes": [{"namespace": "app-production", "volume": "pgdata", "machine": "web-1"}]
    }))
    .await;
    let namespace = Namespace::parse("app-production").unwrap();
    let volume = ployz_store::VolumeName::parse("pgdata").unwrap();
    let signer = Signer::from_seed(&[7; 32]);
    let asked = || {
        fleet
            .ledger()
            .unwrap()
            .into_iter()
            .filter(|entry| entry.command == "mirror_volume")
            .map(|entry| entry.machine.to_string())
            .collect::<Vec<_>>()
    };

    let refused = remove_signed(
        client.clone(),
        &volume,
        (&namespace, &docker),
        "web-2",
        &signer,
        None,
    )
    .await
    .unwrap_err()
    .report();
    assert_eq!(
        refused.code,
        RpcErrorCode::ConfirmationRequired,
        "{}",
        refused.message
    );
    assert!(asked().is_empty());

    let released = remove_signed(
        client,
        &volume,
        (&namespace, &docker),
        "web-2",
        &signer,
        Some("pgdata"),
    )
    .await
    .unwrap();
    assert_eq!(released, None);
    assert_eq!(asked(), ["web-2"]);
}

#[test]
fn a_mirror_name_splits_at_the_one_volume_it_starts_with() {
    let names = |names: &[&str]| -> Vec<ployz_store::VolumeName> {
        names
            .iter()
            .map(|name| ployz_store::VolumeName::parse(*name).unwrap())
            .collect()
    };
    let mirror = MirrorName::resolve(&names(&["data", "logs"]), "data-web-2").unwrap();
    assert_eq!(
        (mirror.volume.as_str(), mirror.slot.as_str()),
        ("data", "web-2")
    );
    assert_eq!(mirror.to_string(), "data-web-2");
    let mirror = MirrorName::resolve(&names(&["my-data", "logs"]), "my-data-fsn-2").unwrap();
    assert_eq!(
        (mirror.volume.as_str(), mirror.slot.as_str()),
        ("my-data", "fsn-2")
    );
    assert_eq!(mirror.to_string(), "my-data-fsn-2");

    let error = MirrorName::resolve(&names(&["data", "data-web"]), "data-web-2").unwrap_err();
    assert_eq!(error.report().code, RpcErrorCode::Ambiguous);
    assert_eq!(
        error.report().message,
        "Mirror data-web-2 could belong to more than one Volume here; name it as VOLUME --on SERVER."
    );
    let error = MirrorName::resolve(&names(&["logs"]), "data-web-2").unwrap_err();
    assert_eq!(error.report().code, RpcErrorCode::NotFound);
    assert_eq!(
        error.report().message,
        "No Volume here has Mirror data-web-2; a Mirror is named VOLUME-SERVER, like data-web-2."
    );
    assert_eq!(error.hints(), [Hint::valid(["logs"])]);
    let error = MirrorName::resolve(&names(&["data"]), "data").unwrap_err();
    assert_eq!(error.report().code, RpcErrorCode::NotFound);

    let mirror =
        MirrorName::named(&names(&["data", "data-3"]), "data-3", Some("machine-1")).unwrap();
    assert_eq!(
        (mirror.volume.as_str(), mirror.slot.as_str()),
        ("data-3", "machine-1")
    );
    let error =
        MirrorName::named(&names(&["data", "data-3"]), "data-4", Some("machine-1")).unwrap_err();
    assert_eq!(error.report().code, RpcErrorCode::NotFound);
}
