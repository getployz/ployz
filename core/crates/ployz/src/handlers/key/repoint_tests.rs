use ployz_core::authority::{
    Cap, CapSet, Grant, GrantKind, GrantVolume, KeyChange, KeyMember, KeyPlaces, KeyScope, NewKey,
    PasskeyApprover, Prior, Signer, Timestamp, TrustedGrant, TrustedKeys,
};
use ployz_core::{DockerVolumeName, MachineId, ServiceName, VolumeOrigin, WireGuardPublicKey};

use super::super::members::Member;
use super::{Replaced, Swap, repoints, swaps};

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

fn moved(from: GrantVolume, to: GrantVolume) -> Replaced {
    Replaced {
        service: ServiceName::parse("files").unwrap(),
        from,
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
    let holder = grant(1, vec![old.clone(), other.clone()]);
    let bystander = grant(2, vec![other.clone()]);
    let replaced = [moved(old, new.clone())];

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
    let replaced = [moved(
        volume("app_vol-old", 'a'),
        volume("app_vol-new", 'c'),
    )];

    assert!(swaps(&[&unscoped, &elsewhere], &replaced).is_empty());
}

#[test]
fn a_volume_of_the_same_name_with_other_data_stays() {
    let lookalike = grant(5, vec![volume("app_vol-old", 'd')]);
    let replaced = [moved(
        volume("app_vol-old", 'a'),
        volume("app_vol-new", 'c'),
    )];

    assert!(swaps(&[&lookalike], &replaced).is_empty());
}

fn member(seed: u8, grants: Vec<Grant>) -> Member {
    Member {
        key: KeyMember {
            id: MachineId::parse(seed.to_string().repeat(32)).unwrap(),
            public_key: WireGuardPublicKey([seed; 32]),
        },
        name: format!("server-{seed}"),
        cluster: None,
        trusted: TrustedKeys::new(
            [],
            [],
            grants.into_iter().map(|grant| TrustedGrant {
                grant,
                approved_by: PasskeyApprover::Unknown,
            }),
        ),
    }
}

fn swapped(member: &Member, held: &Grant, volumes: Vec<GrantVolume>) -> KeyChange {
    KeyChange::Trust {
        key: Box::new(NewKey::Ci {
            key: held.key,
            scope: held.scope.clone(),
            volumes,
            name: None,
        }),
        members: vec![member.key],
        prior: Some(Prior::Edit {
            issued_at: held.issued_at,
        }),
    }
}

#[test]
fn each_server_swaps_only_the_grant_it_holds() {
    let (old, new) = (volume("app_vol-old", 'a'), volume("app_vol-new", 'c'));
    let (db, cache) = (volume("app_vol-db", 'b'), volume("app_vol-cache", 'e'));
    let mut wider = grant(1, vec![old.clone(), db.clone()]);
    wider.issued_at = Timestamp::from_millis(200_000).unwrap();
    let narrower = grant(1, vec![old.clone(), cache.clone()]);
    let lacking = grant(1, vec![db.clone()]);
    let members = [
        member(1, vec![wider.clone()]),
        member(2, vec![narrower.clone()]),
        member(3, Vec::new()),
        member(4, vec![lacking]),
    ];
    let replaced = [moved(old, new.clone())];

    let repoints = repoints(&members, &replaced);

    assert_eq!(repoints.len(), 1);
    let repoint = repoints.get(&wider.key.code()).unwrap();
    assert_eq!(repoint.replaced, [&replaced[0]]);
    assert_eq!(
        repoint.changes,
        [
            swapped(&members[0], &wider, vec![new.clone(), db]),
            swapped(&members[1], &narrower, vec![new, cache]),
        ]
    );
}
