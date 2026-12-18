use ployz_core::{
    DockerVolumeName, ExpectedCopy, MachineId, MachineName, SlotId, SlotRole, Snapshot,
    SnapshotGuid, VolumeCopy, WantedCopy, WriterEpoch,
};
use ployz_store::VolumeName;

use super::{Planned, Seen, Unseen, plan};

fn volume() -> VolumeName {
    VolumeName::parse("data").unwrap()
}

fn docker() -> DockerVolumeName {
    DockerVolumeName::parse("app-production_vol-1").unwrap()
}

fn server(name: &str) -> MachineName {
    MachineName::parse(name).unwrap()
}

fn seen(name: &str, copy: Option<VolumeCopy>) -> Seen {
    Seen {
        id: MachineId::parse(name[name.len() - 1..].repeat(32)).unwrap(),
        name: name.to_owned(),
        copy: Ok(copy),
        read: None,
        pinned: None,
    }
}

fn snapshot(name: &str, guid: u64, created: i64) -> Snapshot {
    Snapshot {
        name: name.parse().unwrap(),
        guid: SnapshotGuid::new(guid),
        created_unix_seconds: created,
    }
}

fn old_copy(newest: Option<Snapshot>) -> VolumeCopy {
    VolumeCopy::Slot {
        slot: SlotId::new(7),
        readonly: true,
        newest,
        resume_token: None,
        pull: None,
        role: Some(SlotRole::OldCopy),
        pull_state: None,
        origin: None,
        written_here: true,
    }
}

fn root(readonly: bool, epoch: u32) -> VolumeCopy {
    VolumeCopy::Root {
        readonly,
        newest: Some(snapshot("w-3-1", 41, 1_700_000_000)),
        epoch: WriterEpoch::new(epoch),
        seed: false,
        mark: None,
        origin: None,
        placed: None,
    }
}

fn planned(seen: &[Seen], from: &str) -> Planned {
    plan(&volume(), &docker(), &server(from), seen).unwrap()
}

fn refused(seen: &[Seen], from: &str) -> String {
    match plan(&volume(), &docker(), &server(from), seen) {
        Ok(planned) => panic!("expected a refusal, planned {planned:?}"),
        Err(error) => error.to_string(),
    }
}

#[test]
fn a_removed_servers_old_copy_becomes_the_writer_in_a_newer_epoch() {
    let newest = snapshot("w-4-2", 99, 1_790_000_000);
    let Planned::Restore {
        machine,
        request,
        lost_after,
    } = planned(
        &[
            seen("web-1", Some(old_copy(Some(newest.clone())))),
            seen("web-2", None),
        ],
        "web-1",
    )
    else {
        panic!("expected a restore");
    };

    assert_eq!(machine, seen("web-1", None).id);
    assert_eq!(request.name, docker());
    assert_eq!(
        request.expect,
        ExpectedCopy::Mirror {
            newest: SnapshotGuid::new(99),
            slot: SlotId::new(7),
            role: None,
            written_here: None,
        }
    );
    assert_eq!(
        request.want,
        WantedCopy::Writer {
            at: SnapshotGuid::new(99),
            epoch: WriterEpoch::new(5),
            start: None,
        }
    );
    assert_eq!(lost_after, Some(newest));
}

#[test]
fn a_read_only_root_keeps_its_epoch_and_loses_no_writes() {
    let Planned::Restore {
        request,
        lost_after,
        ..
    } = planned(&[seen("web-1", Some(root(true, 3)))], "web-1")
    else {
        panic!("expected a restore");
    };

    assert_eq!(
        request.expect,
        ExpectedCopy::Writer {
            epoch: WriterEpoch::new(3)
        }
    );
    assert_eq!(
        request.want,
        WantedCopy::Writer {
            at: SnapshotGuid::new(41),
            epoch: WriterEpoch::new(3),
            start: None,
        }
    );
    assert_eq!(lost_after, None);
}

#[test]
fn a_copy_that_is_already_the_writer_needs_nothing() {
    assert!(matches!(
        planned(
            &[seen("web-1", Some(root(false, 5))), seen("web-2", None)],
            "web-1"
        ),
        Planned::AlreadyWriter
    ));
}

#[test]
fn restore_refuses_a_server_with_no_copy_or_no_snapshot() {
    assert_eq!(
        refused(&[seen("web-1", None)], "web-1"),
        "web-1 holds no copy of data"
    );
    assert_eq!(
        refused(&[seen("web-1", Some(old_copy(None)))], "web-1"),
        "web-1's copy of data holds no snapshot to restore"
    );
}

#[test]
fn restore_refuses_a_server_outside_the_cluster_or_a_name_two_servers_share() {
    assert_eq!(
        refused(&[seen("web-1", None)], "web-9"),
        "web-9 is not a Server of this Cluster"
    );
    let twin = Seen {
        id: MachineId::parse("2".repeat(32)).unwrap(),
        ..seen("web-1", Some(root(false, 1)))
    };
    assert_eq!(
        refused(&[seen("web-1", Some(old_copy(None))), twin], "web-1"),
        format!(
            "Several Servers are named web-1. Name one by its Machine ID: {}, {}.",
            "1".repeat(32),
            "2".repeat(32)
        )
    );
}

#[test]
fn restore_refuses_while_a_server_is_still_arriving_or_cant_fence_it() {
    let arriving = Seen {
        copy: Err(Unseen::Silent(
            "is still arriving at the Server this connects through".to_owned(),
        )),
        ..seen("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", None)
    };
    assert_eq!(
        refused(
            &[
                seen("web-1", Some(old_copy(Some(snapshot("f-2", 9, 1))))),
                arriving
            ],
            "web-1"
        ),
        "Restore needs every Server to answer, since a copy on one that didn't would become a second writer. bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb is still arriving at the Server this connects through"
    );
    let unfenced = Seen {
        copy: Err(Unseen::Unfenced),
        ..seen("web-1", None)
    };
    assert_eq!(
        refused(&[unfenced], "web-1"),
        "web-1 holds a copy of data but runs a Ployz too old for Restore; upgrade Ployz there first"
    );
}

#[test]
fn restore_beside_another_copy_keeps_every_copy_and_names_a_way_back() {
    let slot = || old_copy(Some(snapshot("w-4-2", 99, 1_790_000_000)));
    for (case, seen, others) in [
        (
            "a writable root beside another root",
            vec![
                seen("web-1", Some(root(false, 5))),
                seen("web-2", Some(root(false, 7))),
            ],
            &["web-2"][..],
        ),
        (
            "a slot beside a slot",
            vec![seen("web-1", Some(slot())), seen("web-2", Some(slot()))],
            &["web-2"][..],
        ),
        (
            "a slot beside two slots",
            vec![
                seen("web-1", Some(slot())),
                seen("web-2", Some(slot())),
                seen("web-3", Some(slot())),
            ],
            &["web-2", "web-3"][..],
        ),
    ] {
        let refusal = refused(&seen, "web-1");
        for other in others {
            assert!(refusal.contains(other), "{case}: {refusal}");
        }
        for deletes in [
            "server rm",
            "mirror rm",
            "volume rm",
            "leftovers rm",
            "delete",
        ] {
            assert!(!refusal.contains(deletes), "{case}: {refusal}");
        }
        assert!(
            refusal.contains("ployz volume restore --backup <digest> --into <new name>"),
            "{case}: {refusal}"
        );
    }
}

#[test]
fn a_snapshot_named_by_a_run_without_a_round_still_counts_its_epoch() {
    let Planned::Restore { request, .. } = planned(
        &[seen("web-1", Some(old_copy(Some(snapshot("f-9", 3, 1)))))],
        "web-1",
    ) else {
        panic!("expected a restore");
    };
    assert!(matches!(
        request.want,
        WantedCopy::Writer { epoch, .. } if epoch == WriterEpoch::new(10)
    ));
}
