use std::sync::Arc;

use chrono::Utc;
use ployz_core::{
    BirthNonce, DeviceKey, DockerVolumeName, Hint, MachineId, MachineName, MirrorVolumeRequest,
    Namespace, RpcErrorCode, SealingPublicKey, SlotId, Snapshot, SnapshotGuid, VolumeCopy,
    authority::{
        MirrorEnd, MirrorStopFacts, Signer, SkippedHolder, Timestamp, TrustedKeys, mirror_stop,
    },
    baton::{ServiceBirth, VolumeMirror},
};
use ployz_testkit::fake_fleet::{FakeFleet, FleetFile, Scenario};

use super::super::restore::Seen;
use super::{Kind, Places, add_on, check_pull, hands_to, pull_now, remove_signed, sort, state_at};
use crate::connect::{SystemConnector, connect_selected_with};
use crate::context::{Connection, ConnectionSource, SelectedConnections};
use crate::failover::FailoverChoice;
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
fn refreshing_a_lagging_mirror_distinguishes_a_retry_from_a_failed_pull() {
    let mut seen = pulled_at(1_800_000_000, Some("out of space"));
    assert_eq!(check_pull(&seen).unwrap_err().code, RpcErrorCode::Conflict);
    seen.pulling = Some("w-3-2".parse().unwrap());
    check_pull(&seen).unwrap();
    seen.silent = Some("timed out".to_owned());
    assert_eq!(
        check_pull(&seen).unwrap_err().code,
        RpcErrorCode::Unavailable
    );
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
fn a_root_this_server_handed_on_names_the_server_it_went_to() {
    use ployz_core::{
        DeploymentLogId, VolumeOrigin,
        baton::{MachineIds, Mount, Number, Passed, Record},
    };
    let me = MachineId::parse("a".repeat(32)).unwrap();
    let to = MachineId::parse("b".repeat(32)).unwrap();
    let mine = VolumeOrigin::parse(&"c".repeat(64)).unwrap();
    let theirs = VolumeOrigin::parse(&"d".repeat(64)).unwrap();
    let passed = |successor| {
        Record::<MachineIds>::Passed(Passed {
            never_started: false,
            number: Number(3),
            branch: None,
            run: DeploymentLogId::parse("r3").unwrap(),
            successor,
            volumes: vec![Mount {
                volume: theirs,
                point: Some(SnapshotGuid::new(9)),
            }],
            skipped: Vec::new(),
            gave: vec![mine],
            service: None,
            signed: true,
        })
    };
    assert_eq!(hands_to(&passed(Some(to)), mine, me), Some(to));
    assert_eq!(hands_to(&passed(Some(to)), theirs, me), None);
    assert_eq!(hands_to(&passed(None), mine, me), None);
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
            role: None,
            pull_state: None,
            origin: None,
            written_here: false,
        })),
        read: None,
        pinned: None,
    };
    let replaced = [VolumeMirror {
        slot: SlotId::new(8),
        ..mirror.clone()
    }];
    let tracked = [mirror];
    let unfollowed = "web-2: not a Mirror its writer follows; a move can't land on it";
    for (listed, mirrors, not_in_use) in [
        (Some(&tracked[..]), vec!["data-web-2"], vec![]),
        (None, vec!["data-web-2"], vec![]),
        (Some(&[][..]), vec![], vec![unfollowed]),
        (Some(&replaced[..]), vec![], vec![unfollowed]),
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

#[test]
fn a_mirror_reads_live_only_while_failover_would_take_over_from_it() {
    let volume = ployz_store::VolumeName::parse("data").unwrap();
    let now = Utc::now().timestamp();
    let mirror = pulled_at(now - 2 * 60, None);
    let held = Seen {
        id: mirror.to,
        name: "web-2".to_owned(),
        copy: Ok(Some(VolumeCopy::Slot {
            slot: mirror.slot,
            readonly: true,
            newest: mirror.newest.clone(),
            resume_token: None,
            pull: None,
            role: None,
            pull_state: None,
            origin: None,
            written_here: false,
        })),
        read: None,
        pinned: None,
    };
    let offer = |slot: SlotId, blocked: Option<&str>| FailoverChoice {
        server: mirror.to,
        server_name: "web-2".to_owned(),
        volume: DockerVolumeName::parse("app_data").unwrap(),
        slot,
        point: SnapshotGuid::new(1),
        taken_at: Timestamp::from_millis(1).unwrap(),
        birth: ServiceBirth {
            namespace: Namespace::parse("app").unwrap(),
            made_at: Timestamp::from_millis(1).unwrap(),
            nonce: BirthNonce::from_bytes([4; 16]),
        },
        skipped: SkippedHolder {
            machine: MachineId::parse("a".repeat(32)).unwrap(),
            number: 7,
        },
        before: Vec::new(),
        blocked: blocked.map(str::to_owned),
    };
    let tracked = [mirror.clone()];
    for (offered, shown) in [
        (
            vec![offer(mirror.slot, None)],
            ("Live · 2 min old", Kind::Live),
        ),
        (vec![], ("Not ready to take over", Kind::NotReady)),
        (
            vec![offer(SlotId::new(8), None)],
            ("Not ready to take over", Kind::NotReady),
        ),
        (
            vec![offer(mirror.slot, Some("an earlier start went past web-2"))],
            ("Not ready to take over", Kind::NotReady),
        ),
    ] {
        for listed in [Some(&tracked[..]), None] {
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
            places.demote_unoffered(&offered);
            let placed: Vec<(&str, Kind)> = places
                .mirrors
                .iter()
                .map(|placed| (placed.state.as_str(), placed.kind))
                .collect();
            assert_eq!(placed, [shown], "{offered:?} {listed:?}");
            assert_eq!(places.protection().0, shown.0, "{offered:?} {listed:?}");
        }
    }
}

#[test]
fn the_pull_hint_parses_for_a_volume_named_like_a_mirror_subcommand() {
    let mirror = pulled_at(Utc::now().timestamp() - 2 * 60, None);
    let held = Seen {
        id: mirror.to,
        name: "web-2".to_owned(),
        copy: Ok(None),
        read: None,
        pinned: None,
    };
    let root = crate::cli::command()
        .try_get_matches_from([
            "ployz", "volume", "mirror", "ls", "data", "--env", "staging",
        ])
        .unwrap();
    for name in ["data", "ls", "rm"] {
        let volume = ployz_store::VolumeName::parse(name).unwrap();
        let mut places = Places {
            server: Some("web-1".to_owned()),
            machine: None,
            in_use: Some("postgres".to_owned()),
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
            Some(std::slice::from_ref(&mirror)),
            &[],
        );
        places.demote_unoffered(&[]);
        let hints = pull_now(&places, &root, &volume);
        let [Hint::Next(line)] = hints.as_slice() else {
            panic!("{name}: one hint");
        };
        let parsed = crate::cli::command()
            .try_get_matches_from(shell_words::split(line).unwrap())
            .unwrap_or_else(|error| panic!("{line}: {error}"));
        let (_, volumes) = parsed.subcommand().unwrap();
        let (sub, leaf) = volumes.subcommand().unwrap();
        assert_eq!(sub, "mirror", "{line}");
        assert!(leaf.subcommand().is_none(), "{line}");
        assert_eq!(
            leaf.get_one::<String>("volume").map(String::as_str),
            Some(name),
            "{line}"
        );
        assert_eq!(
            leaf.get_one::<String>("to").map(String::as_str),
            Some("web-2"),
            "{line}"
        );
        assert_eq!(
            leaf.get_one::<String>("env").map(String::as_str),
            Some("staging"),
            "{line}"
        );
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
    let fleet = FakeFleet::start(machines, scenario, sockets.path(), None).unwrap();
    let client = connect_selected_with(
        SelectedConnections {
            source: ConnectionSource::Direct,
            connections: vec![Connection::unix(fleet.socket(&web("web-1")).unwrap()).unwrap()],
        },
        Arc::new(SystemConnector::default()),
    )
    .await
    .unwrap();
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
