use ployz_core::{
    DockerVolumeName, MachineId, MachineRow, MembershipObservation, PoolBy, PoolRead, Row, RowOp,
    RpcErrorCode, RuntimeChange, RuntimeRows, RuntimeView, SlotId, SlotRole, TrashEntry, TrashId,
    TrashPlace, VolumeCopy,
};

use super::{empty_request, empty_retry, named, proven, restore_into_next, restore_trash_bound};
use crate::global_fixtures::machine;
use crate::handlers::volume::restore::{Seen, Unseen};

fn name() -> DockerVolumeName {
    DockerVolumeName::parse("app-production_vol-1").unwrap()
}

fn id(hex: char) -> MachineId {
    MachineId::parse(hex.to_string().repeat(32)).unwrap()
}

/// The entry being restored on web-1.
fn entry() -> TrashId {
    TrashId::parse("aeaqcaibaeaqcaibaeaqcaibae").unwrap()
}

/// `web-N` answers as Machine `N`, as [`view`] lists it, from its healthy file Pool with
/// nothing pinned.
fn seen(name: &str, copy: Result<Option<VolumeCopy>, Unseen>) -> Seen {
    Seen {
        id: id(name.chars().last().unwrap()),
        name: name.to_owned(),
        copy,
        read: Some(PoolRead::Pool {
            name: "ployz".to_owned(),
            health: "ONLINE".to_owned(),
            by: PoolBy::File,
        }),
        pinned: Some(Vec::new()),
    }
}

/// web-1 and web-2.
fn view() -> RuntimeView {
    let ops = [('1', "web-1"), ('2', "web-2")]
        .into_iter()
        .map(|(hex, name)| {
            RowOp::Put(Row::Machine(MachineRow {
                machine: machine(hex, name),
                membership: MembershipObservation::Up,
                membership_evidence: None,
                heard: None,
                joined_at: None,
            }))
        })
        .collect();
    let mut rows = RuntimeRows::new();
    for change in [
        RuntimeChange::Snapshot { entry: id('1') },
        RuntimeChange::Rows {
            ops,
            at: String::new(),
        },
        RuntimeChange::Ready,
    ] {
        rows.apply(change).unwrap();
    }
    rows.view().clone()
}

fn old_copy() -> VolumeCopy {
    VolumeCopy::Slot {
        slot: SlotId::new(7),
        readonly: true,
        newest: None,
        resume_token: None,
        pull: None,
        role: Some(SlotRole::Mirror),
        pull_state: None,
        origin: None,
        written_here: false,
    }
}

fn refused(seen: &[Seen]) -> RpcErrorCode {
    proven(&name(), entry(), id('1'), false, &view(), seen)
        .unwrap_err()
        .report()
        .code
}

/// web-1 pinned the entry; web-2 answers `other`.
fn with(other: Seen) -> [Seen; 2] {
    let here = Seen {
        pinned: Some(vec![entry()]),
        ..seen("web-1", Ok(None))
    };
    [here, other]
}

#[test]
fn a_deleted_volume_comes_back_only_when_every_server_of_the_view_answers_with_no_copy() {
    proven(
        &name(),
        entry(),
        id('1'),
        false,
        &view(),
        &with(seen("web-2", Ok(None))),
    )
    .unwrap();

    let silent = seen("web-2", Err(Unseen::Silent("did not answer".into())));
    assert_eq!(refused(&with(silent)), RpcErrorCode::Unavailable);
    let held = seen("web-2", Ok(Some(old_copy())));
    assert_eq!(refused(&with(held)), RpcErrorCode::Conflict);
    // A member with no answer, or a view that doesn't list this Server, leaves a copy unknown.
    let [here, _] = with(seen("web-2", Ok(None)));
    assert_eq!(refused(&[here]), RpcErrorCode::Unavailable);
    let quiet = with(seen("web-2", Ok(None)));
    assert_eq!(
        proven(&name(), entry(), id('3'), false, &view(), &quiet)
            .unwrap_err()
            .report()
            .code,
        RpcErrorCode::Unavailable
    );
}

#[test]
fn a_replace_takes_the_place_of_a_copy_here_only() {
    let mut here = seen("web-1", Ok(Some(old_copy())));
    here.pinned = Some(vec![entry()]);
    let quiet = seen("web-2", Ok(None));
    let both = [here, quiet];
    assert_eq!(refused(&both), RpcErrorCode::Conflict);
    proven(&name(), entry(), id('1'), true, &view(), &both).unwrap();

    let held = with(seen("web-2", Ok(Some(old_copy()))));
    assert_eq!(
        proven(&name(), entry(), id('1'), true, &view(), &held)
            .unwrap_err()
            .report()
            .code,
        RpcErrorCode::Conflict
    );
}

/// Two restores of one Volume on two Servers each pin first, so each one's proof sees the
/// other's pin, and neither becomes a second writer.
#[test]
fn a_restore_refuses_while_another_server_restores_the_same_volume() {
    let other = TrashId::parse("aiaqcaibaeaqcaibaeaqcaibae").unwrap();
    let restoring = Seen {
        pinned: Some(vec![other]),
        ..seen("web-2", Ok(None))
    };
    assert_eq!(refused(&with(restoring)), RpcErrorCode::Conflict);
    // A second pinned entry here is another restore too.
    let [mut here, quiet] = with(seen("web-2", Ok(None)));
    here.pinned = Some(vec![entry(), other]);
    assert_eq!(refused(&[here, quiet]), RpcErrorCode::Conflict);
}

/// "No copy" counts only from a Server that read the Pool it knows is its own, healthy, and
/// listed what a restore pinned there. An older Ployz answers without either.
#[test]
fn a_restore_refuses_an_answer_that_proves_nothing() {
    let older = Seen {
        read: None,
        pinned: None,
        ..seen("web-2", Ok(None))
    };
    assert_eq!(refused(&with(older)), RpcErrorCode::Unavailable);
    let unknown = Seen {
        read: Some(PoolRead::Unknown),
        ..seen("web-2", Ok(None))
    };
    assert_eq!(refused(&with(unknown)), RpcErrorCode::Unavailable);
    let no_pins = Seen {
        pinned: None,
        ..seen("web-2", Ok(None))
    };
    assert_eq!(refused(&with(no_pins)), RpcErrorCode::Unavailable);
    let unproven = Seen {
        read: Some(PoolRead::Unproven {
            why: "it has Pools attached that it doesn't record as its own".to_owned(),
        }),
        ..seen("web-2", Ok(None))
    };
    assert_eq!(refused(&with(unproven)), RpcErrorCode::Unavailable);
    let faulted = Seen {
        read: Some(PoolRead::Pool {
            name: "ployz-device".to_owned(),
            health: "FAULTED".to_owned(),
            by: PoolBy::Device,
        }),
        ..seen("web-2", Ok(None))
    };
    assert_eq!(refused(&with(faulted)), RpcErrorCode::Unavailable);
    let degraded = Seen {
        read: Some(PoolRead::Pool {
            name: "ployz-device".to_owned(),
            health: "DEGRADED".to_owned(),
            by: PoolBy::Device,
        }),
        ..seen("web-2", Ok(None))
    };
    proven(&name(), entry(), id('1'), false, &view(), &with(degraded)).unwrap();
    let unheld = Seen {
        read: Some(PoolRead::Unheld),
        ..seen("web-2", Ok(None))
    };
    proven(&name(), entry(), id('1'), false, &view(), &with(unheld)).unwrap();
}

/// The Server that took the pin must still show it, alone, in the Pool it proves from. An
/// answer from no Pool, or one that lists no pin, comes from somewhere other than where the
/// promote lands: a Pool swapped out and back between pin, proof and promote.
#[test]
fn a_restore_refuses_when_its_own_server_no_longer_shows_the_pin() {
    let quiet = || seen("web-2", Ok(None));
    let unheld = Seen {
        read: Some(PoolRead::Unheld),
        pinned: Some(vec![entry()]),
        ..seen("web-1", Ok(None))
    };
    assert_eq!(refused(&[unheld, quiet()]), RpcErrorCode::Unavailable);
    let unpinned = seen("web-1", Ok(None));
    assert_eq!(refused(&[unpinned, quiet()]), RpcErrorCode::Unavailable);
}

/// The retry a refused `trash empty` prints names the entries it would delete, and still
/// keeps any a restore pins before the retry runs, however the refused command was typed.
#[test]
fn the_retry_of_a_refused_empty_still_keeps_entries_being_restored() {
    let ids = [
        ployz_core::TrashId::parse("aeaqcaibaeaqcaibaeaqcaibae").unwrap(),
        ployz_core::TrashId::parse("aiaqcaibaeaqcaibaeaqcaibae").unwrap(),
    ];
    let parse = |argv: Vec<String>| crate::cli::command().try_get_matches_from(argv).unwrap();
    for typed in [
        "ployz volume trash empty",
        "ployz volume trash empty --keep-restoring",
        "ployz volume trash empty --",
        "ployz --connect tcp://127.0.0.1:7000 volume trash empty",
    ] {
        let refused = parse(shell_words::split(typed).unwrap());
        let retry = parse(shell_words::split(&empty_retry(&refused, &ids).line()).unwrap());

        assert_eq!(
            empty_request(&retry, named(&retry)),
            ployz_core::EmptyTrashRequest {
                ids: ids.to_vec(),
                bulk: true,
                approval: None,
            },
            "the retry of `{typed}` must still keep pinned entries"
        );
        assert_eq!(
            crate::cli::connection(crate::cli::leaf_matches(&retry)),
            crate::cli::connection(crate::cli::leaf_matches(&refused)),
        );
    }
}

#[test]
fn restore_into_parses_scope_and_conflicts_with_replace() {
    let parse =
        |argv: &str| crate::cli::command().try_get_matches_from(shell_words::split(argv).unwrap());
    let parsed = parse(
        "ployz volume trash restore aeaqcaibaeaqcaibaeaqcaibae --server web-1 --into data-restored --project my-app --env production",
    )
    .unwrap();
    let leaf = crate::cli::leaf_matches(&parsed);
    assert_eq!(
        leaf.get_one::<String>("into").map(String::as_str),
        Some("data-restored")
    );
    assert_eq!(
        leaf.get_one::<String>("server").map(String::as_str),
        Some("web-1")
    );
    assert_eq!(
        leaf.get_one::<String>("project").map(String::as_str),
        Some("my-app")
    );
    assert_eq!(
        leaf.get_one::<String>("env").map(String::as_str),
        Some("production")
    );

    assert!(
        parse(
            "ployz volume trash restore aeaqcaibaeaqcaibaeaqcaibae --server web-1 --into data-restored --replace",
        )
        .is_err()
    );
    assert!(
        parse(
            "ployz volume trash restore aeaqcaibaeaqcaibaeaqcaibae --server web-1 --into data-restored --even-with-data",
        )
        .is_err()
    );
}

#[test]
fn restore_trash_bound_prefers_recorded_bound_with_safe_floor() {
    let entry_with = |bound_bytes: Option<u64>, used_bytes: u64| TrashEntry {
        id: entry(),
        place: TrashPlace::Root,
        name: name(),
        origin: None,
        trashed_at: 1_700_000_000,
        expires_at: 1_700_604_800,
        used_bytes,
        bound_bytes,
        restoring: false,
    };
    assert_eq!(
        restore_trash_bound(&entry_with(Some(10_000_000_000), 2_000_000_000))
            .unwrap()
            .get(),
        10_000_000_000
    );
    assert_eq!(
        restore_trash_bound(&entry_with(Some(500_000), 200_000))
            .unwrap()
            .get(),
        1_000_000
    );
    assert_eq!(
        restore_trash_bound(&entry_with(Some(2_000_000_000), 3_000_000_000))
            .unwrap()
            .get(),
        3_000_000_000
    );
    assert_eq!(
        restore_trash_bound(&entry_with(None, 2_000_000_000))
            .unwrap()
            .get(),
        5_000_000_000
    );
    assert_eq!(
        restore_trash_bound(&entry_with(None, 8_000_000_000))
            .unwrap()
            .get(),
        8_000_000_000
    );
}

#[test]
fn restore_into_next_names_mount_and_deploy_in_target_environment() {
    let project = ployz_store::ProjectName::parse("my-app").unwrap();
    let environment = ployz_store::EnvironmentName::parse("production").unwrap();
    let volume = ployz_store::VolumeName::parse("data-restored").unwrap();
    assert_eq!(
        restore_into_next(&project, &environment, &volume),
        vec![
            "ployz set SERVICE.mounts.data-restored=/path --project my-app --env production",
            "ployz deploy --project my-app --env production",
        ]
    );
}
