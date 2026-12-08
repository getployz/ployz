use ployz_core::authority::{
    Cap, CapSet, Grant, GrantKind, GrantVolume, KeyPlaces, KeyScope, Signer, Timestamp,
};
use ployz_core::{DockerVolumeName, ServiceName, VolumeOrigin};

use super::{Replaced, Swap, swaps};

fn grant(seed: u8, volumes: Vec<GrantVolume>) -> Grant {
    Grant {
        key: Signer::from_seed(&[seed; 32]).public(),
        kind: GrantKind::Ci,
        scope: KeyScope {
            caps: CapSet::of(&[Cap::Spec]),
            places: KeyPlaces::Only(Vec::new()),
        },
        volumes,
        name: None,
        issued_at: Timestamp::from_millis(100_000).unwrap(),
    }
}

fn volume(name: &str, origin: char) -> GrantVolume {
    GrantVolume {
        origin: VolumeOrigin::parse(&origin.to_string().repeat(64)).unwrap(),
        name: DockerVolumeName::parse(name).unwrap(),
    }
}

fn moved(from: &str, to: GrantVolume) -> Replaced {
    Replaced {
        service: ServiceName::parse("files").unwrap(),
        from: DockerVolumeName::parse(from).unwrap(),
        to,
        from_name: "fdata-3".to_owned(),
        to_name: "fdata-4".to_owned(),
    }
}

#[test]
fn only_the_replaced_entry_moves_and_nothing_else_is_added() {
    let (old, other, new) = (
        volume("app_vol-old", 'a'),
        volume("app_vol-db", 'b'),
        volume("app_vol-new", 'c'),
    );
    let holder = grant(1, vec![old, other.clone()]);
    let bystander = grant(2, vec![other.clone()]);
    let replaced = [moved("app_vol-old", new.clone())];

    assert_eq!(
        swaps(&[&holder, &bystander], &replaced),
        [Swap {
            grant: &holder,
            volumes: vec![new, other],
            replaced: vec![&replaced[0]],
        }]
    );
}

#[test]
fn a_grant_that_never_named_the_replaced_volume_gains_nothing() {
    let unscoped = grant(3, Vec::new());
    let elsewhere = grant(4, vec![volume("app_vol-db", 'b')]);
    let replaced = [moved("app_vol-old", volume("app_vol-new", 'c'))];

    assert!(swaps(&[&unscoped, &elsewhere], &replaced).is_empty());
}
