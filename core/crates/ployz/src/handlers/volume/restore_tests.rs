use super::super::switch::tests::{birth, lost as gone};
use super::*;

fn volume() -> VolumeName {
    VolumeName::parse("data").unwrap()
}

fn machine(digit: char) -> MachineId {
    MachineId::parse(digit.to_string().repeat(32)).unwrap()
}

/// 25 December 2026, 22:35:07 UTC.
const TAKEN: u64 = 1_798_238_107;

fn point() -> Point {
    Point {
        machine: machine('1'),
        guid: serde_json::from_value(json!("42")).unwrap(),
        taken_at: at(TAKEN).unwrap(),
        origin: None,
        backup: None,
        size: ProvisionedVolumeMaximumBytes::parse_gb("5GB").unwrap(),
        unproven: false,
    }
}

/// What a run keeps, with no signature on it: only a person makes one.
fn begun() -> Begun {
    let copy = json!({
        "cluster": ployz_core::SealingPublicKey::from_bytes([1; 32]),
        "namespace": "shop--production",
        "proposal": { "operation": "0f8fad5bd9cb469fa16570867728950e", "index": 0 },
        "signer": SignerKey::from(Signer::from_seed(&[7; 32]).public()),
        "machine": machine('1'),
        "source": "shop--production_data",
        "origin": VolumeOrigin::of(&birth("data", 1)).unwrap(),
        "point": "42",
        "taken_at": TAKEN * 1000,
        "into": "shop--production_data-20261225-223507",
        "birth": birth("data-20261225-223507", 9),
    });
    serde_json::from_value(json!({
        "step": { "body": copy.to_string(), "signatures": [] }, "copy": copy,
    }))
    .unwrap()
}

#[test]
fn only_a_person_at_a_terminal_restores() {
    for (unasked, agent) in [
        (Some(ui::Unasked::NoTerminal), false),
        (Some(ui::Unasked::Ci), false),
        (None, true),
    ] {
        let refused = person_only(unasked, agent).unwrap_err();
        assert_eq!(
            refused.report().code,
            RpcErrorCode::from(ployz_core::APPROVAL_REQUIRED_CODE)
        );
    }
    assert!(person_only(None, false).is_ok());
}

#[test]
fn a_restore_run_again_goes_on_with_the_volume_it_began() {
    let home = tempfile::tempdir().unwrap();
    let cluster = ployz_core::SealingPublicKey::from_bytes([1; 32]);
    let source = DockerVolumeName::parse("shop--production_data").unwrap();
    let config = home.path().join("config.toml");
    let kept = |from: &str| Kept::new(&config, &cluster, &source, from);
    let namespace = Namespace::parse("shop--production").unwrap();
    let onto = |digit, begun: Option<&Begun>, held: bool| {
        let point = Point {
            machine: machine(digit),
            ..point()
        };
        // The half-made copy is on its Server under the name the first run chose.
        let held = |name: &DockerVolumeName| held && name.as_str() == "data-20261225-223507";
        new_volume(begun, (&namespace, &volume()), &point, held).unwrap()
    };
    let into = |begun| onto('1', begun, true);

    kept("manual-1").write(&begun()).unwrap();
    let again = kept("manual-1").read().unwrap();
    assert_eq!(again.step, begun().step);
    assert_eq!(into(Some(&again)).1, begun().copy.birth);
    let (elsewhere, fresh) = onto('2', Some(&again), false);
    assert_eq!(
        elsewhere.as_str(),
        "data-20261225-223507-2",
        "the copy begun on Server 1, off now, keeps its name"
    );
    assert!(fresh.restores_onto(machine('2')));
    assert_eq!(
        origin((&volume(), Some(&again)), &[], None),
        Some(VolumeOrigin::of(&birth("data", 1)).unwrap()),
        "nothing else may say whose backup it is"
    );
    assert!(
        kept("manual-2").read().is_none(),
        "another copy is another restore"
    );

    kept("manual-1").forget();
    assert!(kept("manual-1").read().is_none());
    let (name, fresh) = into(None);
    assert_eq!(name.as_str(), "data-20261225-223507-2");
    assert!(fresh.restores_onto(machine('1')));
}

/// The Server knows the copy by its first step, and starts no version that ran before while
/// another Server is silent.
#[test]
fn a_restore_carried_on_keeps_its_copy_step_and_signs_what_runs_again() {
    let namespace = Namespace::parse("shop--production").unwrap();
    let (name, birth) = new_volume(None, (&namespace, &volume()), &point(), |_| false).unwrap();
    let into = namespace.volume_name(&name);
    let spec = serde_json::from_value(json!({
        "name": "db",
        "mode": { "mode": "replicated", "replicas": 1 },
        "container": {
            "image": format!("postgres:18@sha256:{}", "ab".repeat(32)), "pull_policy": "missing",
        },
        "volumes": [{ "reference": "data", "source": {
            "kind": "provisioned", "name": into, "maximum_bytes": 5_000_000_000_u64, "birth": birth,
        }}],
        "mounts": [{ "volume": "data", "target": "/data" }],
    }))
    .unwrap();
    let signer = Signer::from_seed(&[7; 32]);
    let (issued_at, expires_at) = window();
    let mut terms = FillMountTerms {
        copy: CopyTerms {
            cluster: ployz_core::SealingPublicKey::from_bytes([1; 32]),
            namespace: namespace.clone(),
            machine: machine('1'),
            source: namespace.volume_name(&switch::logical(&volume())),
            source_birth: None,
            point: point().guid,
            taken_at: point().taken_at,
            into,
            birth,
            backup: None,
            origin: None,
            operation: OperationId::random(),
            issued_at,
            expires_at,
        },
        specs: vec![spec],
    };
    let first = sign(&terms, &signer, None).unwrap();
    let kept = Begun {
        copy: first.copy.clone(),
        step: first.step.clone(),
    };
    terms.copy.issued_at = issued_at.plus(60_000);
    let again = sign(&terms, &signer, Some(kept)).unwrap();
    assert_eq!(again.step, first.step);
    assert_ne!(again.versions, first.versions);
}

#[test]
fn a_backup_of_another_volume_is_refused_and_the_right_one_keeps_its_size_limit() {
    let digest = "ab".repeat(32);
    let of = |name: &str| VolumeOrigin::of(&birth(name, 1)).unwrap();
    let place = |name: &str| json!({ "endpoint": "https://s3.example.com/", "bucket": name });
    let backups: ClusterBackups = serde_json::from_value(json!({
        "backed_up": [],
        "named": [],
        "generation": 1,
        "buckets": [
            { "place": place("a"), "contents": { "state": "unread", "why": "no answer" } },
            { "place": place("b"), "contents": {
        "state": "read",
        "record": "cd".repeat(32),
        "bucket": { "endpoint": "https://s3.example.com", "bucket": "b", "region": "r", "generation": 1 },
        "volumes": [{ "volume": of("data"), "backups": [{
            "upload": 1, "tier": "daily", "snapped": TAKEN, "guid": "42", "manifest": digest,
            "bound": 20_000_000_000_u64, "kept_until": TAKEN + 1000,
        }]}],
            }},
        ],
    }))
    .unwrap();
    let from = |source: Option<&VolumeOrigin>| {
        backed_up(&backups, &digest, &volume(), machine('2'), source)
    };
    let refused = from(Some(&of("files"))).err().unwrap();
    assert_eq!(refused.report().code, RpcErrorCode::Conflict);
    for source in [Some(&of("data")), None] {
        let point = from(source).unwrap();
        assert_eq!(point.machine, machine('2'));
        assert_eq!(point.size.get(), 20_000_000_000);
        assert!(point.backup.is_some());
        assert_eq!(point.unproven, source.is_none());
    }
}

#[test]
fn the_same_restore_again_finishes_what_the_servers_show_unfinished() {
    use Stand::{Back, Down, Switched, Unreached, Unsettled};
    assert_eq!(next(&[Down], Wrote::Gone), Next::Fresh);
    assert_eq!(next(&[Back], Wrote::Gone), Next::Fresh);
    for (stands, unwritten, written, unread) in [
        (&[Switched][..], Next::Done, Next::Done, Next::Done),
        (&[Back], Next::CarryOn, Next::Fresh, Next::CantTell),
        (&[Unreached], Next::CarryOn, Next::CarryOn, Next::CantTell),
        (&[Unsettled], Next::CarryOn, Next::CarryOn, Next::CantTell),
        (&[Down], Next::CarryOn, Next::CarryOn, Next::CantTell),
        (&[Switched, Switched], Next::Done, Next::Done, Next::Done),
        (&[Back, Back], Next::CarryOn, Next::Fresh, Next::CantTell),
        (
            &[Switched, Back],
            Next::CarryOn,
            Next::CarryOn,
            Next::CantTell,
        ),
        (&[Down, Back], Next::CarryOn, Next::CarryOn, Next::CantTell),
    ] {
        assert_eq!(next(stands, Wrote::No), unwritten, "{stands:?}");
        assert_eq!(next(stands, Wrote::Maybe), written, "{stands:?}");
        assert_eq!(next(stands, Wrote::Unread), unread, "{stands:?}");
    }
}

#[test]
fn a_restore_of_a_long_name_is_found_again_in_either_case() {
    let home = tempfile::tempdir().unwrap();
    let config = home.path().join("config.toml");
    let cluster = ployz_core::SealingPublicKey::from_bytes([1; 32]);
    let long = format!("acme-customer-portal--production_{}", "d".repeat(63));
    let source = DockerVolumeName::parse(&long).unwrap();
    let digest = "ab".repeat(32);
    let kept = |from: &str| Kept::new(&config, &cluster, &source, from);
    kept(&digest).write(&begun()).unwrap();
    assert!(kept(&digest.to_uppercase()).read().is_some());
}

#[test]
fn a_restored_volumes_name_fits_and_takes_the_time_of_the_newest_restore() {
    let long = "d".repeat(63);
    for (volume, expected) in [
        ("data", "data-20261225-223507".to_owned()),
        ("data-20250101-000000", "data-20261225-223507".to_owned()),
        ("data-20250101-000000-2", "data-20261225-223507".to_owned()),
        ("data-2", "data-2-20261225-223507".to_owned()),
        (&long, format!("{}-20261225-223507", "d".repeat(47))),
    ] {
        let volume = VolumeName::parse(volume).unwrap();
        let name = unused(&volume, at(TAKEN).unwrap(), |_| false).unwrap();
        assert_eq!(name.as_str(), expected);
        let next = unused(&volume, at(TAKEN).unwrap(), |held| *held == name).unwrap();
        assert!(next.as_str().ends_with("-223507-2"), "{next}");
    }
}

/// Each is refused before anything changes: a snapshot is on the Server that is gone, and one
/// Volume from a backup would start a Service without the rest of its data.
#[test]
fn a_lost_service_comes_back_only_from_a_backup_of_all_its_data() {
    let backup = "ab".repeat(32);
    let one = gone(&[("data", "/data")], false);
    assert!(returns(&one, &backup).is_ok());
    let refused = |lost: &Lost, from: &str| returns(lost, from).unwrap_err().report().code;
    assert_eq!(refused(&one, "manual-1"), RpcErrorCode::Conflict);
    let two = gone(&[("data", "/data"), ("wal", "/wal")], false);
    assert_eq!(refused(&two, &backup), RpcErrorCode::Conflict);
}

#[test]
fn a_lost_service_starts_on_the_only_server_left_or_the_one_named() {
    let [first, third] = ["machine-1", "machine-3"].map(|name| MachineName::parse(name).unwrap());
    let one = [(&first, machine('1'))];
    let two = [(&first, machine('1')), (&third, machine('3'))];
    assert_eq!(chosen(&one, "db", None).unwrap(), machine('1'));
    assert_eq!(chosen(&two, "db", Some("machine-3")).unwrap(), machine('3'));
    for (answered, typed, code) in [
        (&two[..], None, RpcErrorCode::from(ui::CHOICE_REQUIRED)),
        (&two[..], Some("machine-2"), RpcErrorCode::NotFound),
        (&[][..], None, RpcErrorCode::Unavailable),
    ] {
        let refused = chosen(answered, "db", typed).unwrap_err();
        assert_eq!(refused.report().code, code, "{typed:?}");
    }
}

/// No Server that answers holds the Volume, so the kept spec's birth is what tells its
/// backups from another Volume's.
#[test]
fn a_lost_service_s_own_spec_says_which_backups_are_its() {
    let lost = Switching::lost(&gone(&[("data", "/data")], false), None).unwrap();
    assert_eq!(
        origin((&volume(), None), &[lost], None),
        Some(VolumeOrigin::of(&birth("data", 1)).unwrap())
    );
}

/// A copy stopped partway is in its Server's storage, and no listing has it until a Service
/// ran on it.
#[test]
fn an_abandoned_copy_keeps_its_name_and_tells_whether_a_service_ran_on_it() {
    let docker = DockerVolumeName::parse("shop--production_data-20261225-223507").unwrap();
    let on = |machine: char, value: serde_json::Value| json!({ "machine_id": self::machine(machine), "value": value });
    let listing = |volumes: serde_json::Value| -> PartialResult<VolumeInventory, RpcError> {
        serde_json::from_value(json!({
            "successes": [on('1', json!({ "volumes": volumes }))], "failures": [], "omissions": [],
        }))
        .unwrap()
    };
    let stored: PartialResult<StorageCapacity, RpcError> = serde_json::from_value(json!({
        "successes": [on('1', json!({
            "backing": { "type": "fixed", "pool_size_bytes": 1 },
            "unmanaged_used_bytes": 0,
            "volumes": {},
            "copies": { docker.as_str(): { "role": "slot", "maximum_bytes": 5, "used_bytes": 1 } },
        }))],
        "failures": [], "omissions": [],
    }))
    .unwrap();
    let unlisted = listing(json!([]));
    assert!(taken(&unlisted, &stored, &docker));
    assert!(!taken(
        &unlisted,
        &stored,
        &DockerVolumeName::parse("shop--production_data").unwrap()
    ));

    assert_eq!(wrote(&unlisted, machine('1'), &docker), Wrote::No);
    assert_eq!(wrote(&unlisted, machine('2'), &docker), Wrote::Unread);
    let listed = listing(json!([{
        "id": { "machine_id": machine('1'), "name": docker },
        "storage": { "kind": "plain", "driver": "ployz" },
    }]));
    assert_eq!(wrote(&listed, machine('1'), &docker), Wrote::Maybe);
}

/// Only a Server that stays silent is ever known to be off, so waiting helps no other.
#[test]
fn only_a_silent_server_is_worth_asking_about_again_in_a_few_minutes() {
    let root = crate::cli::command()
        .try_get_matches_from(["ployz", "volume", "restore", "data", "--from", "manual-1"])
        .unwrap();
    for (seen, waits) in [
        (vec![Seen::Silent], true),
        (vec![Seen::Up], false),
        (vec![Seen::OutOfReach], false),
        (vec![Seen::Silent, Seen::Up], false),
    ] {
        let unsure: Vec<_> = (seen.iter())
            .map(|seen| Unsure {
                server: MachineName::parse("machine-2").unwrap(),
                seen: *seen,
            })
            .collect();
        let said = may_still_run(&root, &unsure, &volume())
            .report()
            .message
            .clone();
        assert_eq!(said.contains("5 minutes"), waits, "{seen:?}: {said}");
    }
}
