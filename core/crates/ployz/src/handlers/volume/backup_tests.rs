use super::*;

fn pin() -> Pinned {
    Pinned {
        id: "a".repeat(32),
        made_at: Timestamp::from_millis(1_765_000_000_000).unwrap(),
        nonce: BirthNonce::from_bytes([3; 16]),
        machine: Some(server('1')),
    }
}

fn server(letter: char) -> MachineId {
    MachineId::parse(letter.to_string().repeat(32)).unwrap()
}

#[test]
fn a_restore_signs_only_the_volume_and_birth_this_computer_minted() {
    let namespace = ployz_core::Namespace::parse("lab-production").unwrap();
    let name = ployz_store::VolumeName::parse("db-data").unwrap();
    let origin = VolumeOrigin::parse(&"01".repeat(32)).unwrap();
    let pin = pin();
    let into = namespace.volume_name(&DockerVolumeName::for_resource(&pin.id).unwrap());
    let source =
        namespace.volume_name(&DockerVolumeName::for_resource(&origin.to_string()).unwrap());
    let birth = VolumeBirth {
        namespace: namespace.clone(),
        name: "db-data".to_owned(),
        made_at: pin.made_at,
        nonce: pin.nonce,
        adopts: None,
        first_on: Some(server('1')),
        restored: true,
    };
    let other = VolumeBirth {
        nonce: BirthNonce::from_bytes([4; 16]),
        ..birth.clone()
    };
    let starts_nowhere = VolumeBirth {
        first_on: None,
        ..birth.clone()
    };
    let not_restored = VolumeBirth {
        restored: false,
        ..birth.clone()
    };
    let starts_elsewhere = VolumeBirth {
        first_on: Some(server('2')),
        ..birth.clone()
    };
    let staged = |into, birth| Staged {
        namespace: &namespace,
        into,
        source: &source,
        birth,
    };
    assert_eq!(
        minted(staged(&into, &birth), (&pin, server('1')), &name, origin).unwrap(),
        (into.clone(), source.clone(), birth.clone())
    );
    let live = namespace.volume_name(&DockerVolumeName::for_resource(&"b".repeat(32)).unwrap());
    assert!(minted(staged(&live, &birth), (&pin, server('1')), &name, origin).is_err());
    assert!(minted(staged(&into, &other), (&pin, server('1')), &name, origin).is_err());
    assert!(
        minted(
            staged(&into, &starts_nowhere),
            (&pin, server('1')),
            &name,
            origin
        )
        .is_err(),
        "a restored birth no Server may start is never signed"
    );
    assert!(
        minted(
            staged(&into, &not_restored),
            (&pin, server('1')),
            &name,
            origin
        )
        .is_err(),
        "a birth that may start on empty data is never signed for a restore"
    );
    assert!(
        minted(
            staged(&into, &starts_elsewhere),
            (&pin, server('1')),
            &name,
            origin
        )
        .is_err()
    );
}

#[test]
fn a_retry_seeds_on_the_server_its_pin_named_whichever_server_it_reaches() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("pin.json");
    let (first, on) = pinned(&path, server('1')).unwrap();
    assert_eq!(on, server('1'));
    assert_eq!(
        pinned(&path, server('2')).unwrap(),
        (first.clone(), server('1'))
    );

    let legacy = serde_json::json!({
        "id": first.id, "made_at": first.made_at, "nonce": first.nonce,
    });
    std::fs::write(&path, legacy.to_string()).unwrap();
    let (adopted, on) = pinned(&path, server('2')).unwrap();
    assert_eq!(
        (adopted.id, adopted.nonce, on),
        (first.id, first.nonce, server('2'))
    );
    assert_eq!(pinned(&path, server('3')).unwrap().1, server('2'));
}
