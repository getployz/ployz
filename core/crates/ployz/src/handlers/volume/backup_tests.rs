use super::*;

fn pin() -> Pinned {
    Pinned {
        id: "a".repeat(32),
        made_at: Timestamp::from_millis(1_765_000_000_000).unwrap(),
        nonce: BirthNonce::from_bytes([3; 16]),
    }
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
        first_on: None,
    };
    let other = VolumeBirth {
        nonce: BirthNonce::from_bytes([4; 16]),
        ..birth.clone()
    };
    let staged = |into, birth| Staged {
        namespace: &namespace,
        into,
        source: &source,
        birth,
    };
    assert_eq!(
        minted(staged(&into, &birth), &pin, &name, origin).unwrap(),
        (into.clone(), source.clone(), birth.clone())
    );
    let live = namespace.volume_name(&DockerVolumeName::for_resource(&"b".repeat(32)).unwrap());
    assert!(minted(staged(&live, &birth), &pin, &name, origin).is_err());
    assert!(minted(staged(&into, &other), &pin, &name, origin).is_err());
}
