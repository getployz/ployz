use ployz_core::authority::{
    Cap, CapSet, Grant, GrantKind, GrantVolume, KeyChange, KeyMember, KeyPlaces, KeyScope, NewKey,
    PasskeyApprover, Prior, Signer, Timestamp, TrustedGrant, TrustedKeys,
};
use ployz_core::{
    DockerVolumeName, MachineId, ServiceName, VolumeBirth, VolumeOrigin, WireGuardPublicKey,
};

use super::super::members::Member;
use super::{Replaced, Swap, lineage, repoints, swaps};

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
        from: vec![from],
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
    let older = volume("app_vol-older", 'f');
    let missed = grant(1, vec![older.clone()]);
    let members = [
        member(1, vec![wider.clone()]),
        member(2, vec![narrower.clone()]),
        member(3, Vec::new()),
        member(4, vec![lacking]),
        member(5, vec![missed.clone()]),
    ];
    let replaced = [Replaced {
        from: vec![old.clone(), older],
        ..moved(old, new.clone())
    }];

    let repoints = repoints(&members, &replaced);

    assert_eq!(repoints.len(), 1);
    let repoint = repoints.get(&wider.key.code()).unwrap();
    assert_eq!(repoint.replaced, [&replaced[0]]);
    assert_eq!(
        repoint.changes,
        [
            swapped(&members[0], &wider, vec![new.clone(), db]),
            swapped(&members[1], &narrower, vec![new.clone(), cache]),
            swapped(&members[4], &missed, vec![new]),
        ]
    );
}

fn listing(
    name: &str,
    mounted: bool,
    restore: Option<ployz_store::RestoreListing>,
) -> ployz_store::VolumeListing {
    ployz_store::VolumeListing {
        volume: ployz_store::VolumeSummary {
            id: ployz_store::VolumeId::parse(uuid::Uuid::new_v4().to_string()).unwrap(),
            name: ployz_store::VolumeName::parse(name).unwrap(),
            storage: ployz_core::config::VolumeKind::provisioned_default(),
            shared_writes: false,
        },
        mounts: mounted
            .then(|| ployz_store::Mount {
                service: ServiceName::parse("files").unwrap(),
                path: "/data".to_owned(),
            })
            .into_iter()
            .collect(),
        deployed: true,
        storage_locked: true,
        born: true,
        recorded_storage: None,
        change: None,
        restore,
    }
}

fn made(
    (into, from, source): (&str, Option<&str>, &str),
    source_birth: Option<VolumeBirth>,
) -> Option<ployz_store::RestoreListing> {
    Some(ployz_store::RestoreListing {
        from: from.map(|from| ployz_store::VolumeName::parse(from).unwrap()),
        at: 1,
        moved: true,
        state: ployz_store::RestoreState::Ready,
        source: Some(DockerVolumeName::parse(source).unwrap()),
        source_birth,
        into: Some(DockerVolumeName::parse(into).unwrap()),
        birth: None,
    })
}

fn unborn(name: &str) -> GrantVolume {
    let name = DockerVolumeName::parse(name).unwrap();
    GrantVolume {
        origin: VolumeOrigin::legacy(&name),
        name,
    }
}

#[test]
fn a_replaced_volume_reaches_back_only_through_volumes_it_replaced() {
    let newest = volume("app_vol-3", 'c');
    let chain = [
        listing("data", false, None),
        listing(
            "data-2",
            false,
            made(("app_vol-2", Some("data"), "app_vol-1"), None),
        ),
        listing(
            "data-3",
            true,
            made(("app_vol-3", Some("data-2"), "app_vol-2"), None),
        ),
    ];
    assert_eq!(
        lineage(&chain, newest.clone()),
        [newest.clone(), unborn("app_vol-2"), unborn("app_vol-1")]
    );

    let kept_beside = [
        listing("data", true, None),
        listing(
            "data-copy",
            false,
            made(("app_vol-3", Some("data"), "app_vol-1"), None),
        ),
    ];
    assert_eq!(lineage(&kept_beside, newest.clone()), vec![newest.clone()]);

    let source_gone = [listing(
        "data-3",
        true,
        made(("app_vol-3", None, "app_vol-2"), None),
    )];
    assert_eq!(lineage(&source_gone, newest.clone()), [newest]);

    let looped = [
        listing(
            "data",
            false,
            made(("app_vol-1", Some("data-2"), "app_vol-2"), None),
        ),
        listing(
            "data-2",
            false,
            made(("app_vol-2", Some("data"), "app_vol-1"), None),
        ),
    ];
    assert_eq!(
        lineage(&looped, unborn("app_vol-1")),
        [unborn("app_vol-1"), unborn("app_vol-2")]
    );
}

#[test]
fn a_volume_adopted_from_before_births_also_matches_its_old_origin() {
    let adopted = VolumeBirth {
        namespace: ployz_core::Namespace::parse("app").unwrap(),
        name: "data".to_owned(),
        made_at: Timestamp::from_millis(0).unwrap(),
        nonce: ployz_core::BirthNonce::from_bytes([1; 16]),
        adopts: Some(MachineId::parse("6".repeat(32)).unwrap()),
    };
    let born = |adopts| VolumeBirth {
        adopts,
        ..adopted.clone()
    };
    let moved = volume("app_vol-2", 'c');
    for (case, birth, alias) in [
        ("adopted", born(adopted.adopts), true),
        ("born new", born(None), false),
    ] {
        let listed = [
            listing("data", false, None),
            listing(
                "data-2",
                true,
                made(
                    ("app_vol-2", Some("data"), "app_vol-1"),
                    Some(birth.clone()),
                ),
            ),
        ];
        let source = DockerVolumeName::parse("app_vol-1").unwrap();
        let mut expected = vec![
            moved.clone(),
            GrantVolume {
                origin: VolumeOrigin::of(&birth).unwrap(),
                name: source,
            },
        ];
        if alias {
            expected.push(unborn("app_vol-1"));
        }
        assert_eq!(lineage(&listed, moved.clone()), expected, "{case}");
    }
}
