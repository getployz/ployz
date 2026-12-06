use ployz_core::{MachineId, SlotId, Snapshot, SnapshotGuid, baton::VolumeMirror};

use super::{Kind, hands_to, state_at};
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
