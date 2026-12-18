//! The `ployz:*` dataset properties over fake ZFS: the exact ordered `zfs` argv each
//! transition runs against them. The names and the order of every set and inherit are on
//! disk on live Machines, so a change to either fails here before it ships.

use super::copy_tests::{
    SLOT, SLOT_FS, Source, granting, poll, pull, pulled_from_here, puller, set_snapshots,
};
use super::inspect_tests::{set_property, start};
use super::*;

const ROOT: &str = "tank/ployz/data";

/// The one `zfs get` List reads every root's marks with.
const MARK_READ: &str = "get -H -r -t filesystem -o name,property,value,source guid,ployz:promote,ployz:restored,ployz:generation tank/ployz";

/// Resends the Pull until it answers no pull in flight, which it does once the slot holds
/// the target and the pull's own mark is cleared.
async fn finished(socket: &Path, target: &str) -> Value {
    poll(async || {
        let reply = post(socket, "/Volume.Copy.Pull", pull(target)).await;
        (reply.pointer("/Ok/pull") == Some(&Value::Null)).then_some(reply)
    })
    .await
    .unwrap_or_else(|| panic!("the pull of {target} never finished"))
}

/// The part of `trace` that moved `dataset` to the Trash, which begins with its first
/// trash mark: the marks set on the live copy, the rename, then the tombstone read on the
/// entry. `None` when it never moved.
fn trash_move<'trace>(trace: &'trace [String], dataset: &str) -> Option<&'trace [String]> {
    let first = trace
        .iter()
        .position(|line| line.starts_with("zfs get -H -s local -o value ployz:trash-hours"))?;
    let tail = trace.get(first..)?;
    let rename = tail
        .iter()
        .position(|line| line.starts_with(&format!("zfs rename {dataset} tank/ployz-trash/")))?;
    let (before, after) = tail.split_at(rename);
    let (moved, after) = after.split_first()?;
    let entry = moved.rsplit(' ').next()?;
    let marked = [
        "trash-name",
        "trash-place",
        "trash-was",
        "trashed-hour",
        "trashed-at",
    ]
    .iter()
    .all(|mark| {
        before.iter().any(|line| {
            line.starts_with(&format!("zfs set ployz:{mark}=")) && line.ends_with(dataset)
        })
    });
    let buried_after = after
        .iter()
        .any(|line| *line == format!("zfs get -r -H -s local -o value ployz:copy-step {entry}"));
    (marked && buried_after).then_some(tail)
}

/// Every `zfs` call that reads or writes a mark, and the steps whose position among them
/// matters, in the order the plugin ran them.
fn trace(log: &str) -> Vec<String> {
    // Origin reads change nothing a crash could leave half done, so no order pins them.
    let origin_read = |line: &str| {
        line.starts_with("zfs get ")
            && ["ployz:origin ", "ployz:pull-origin "]
                .iter()
                .any(|mark| line.contains(mark))
    };
    log.lines()
        .filter(|line| {
            line.starts_with("zfs ")
                && !origin_read(line)
                && ["ployz:", "receive_resume_token", "receive -A", "rename "]
                    .iter()
                    .any(|needle| line.contains(needle))
        })
        .map(str::to_owned)
        .collect()
}

/// Marks a test planted as inherited from a parent: effective reads see them, `-s local`
/// reads do not.
fn inherit_property(test: &TestDir, dataset: &str, property: &str, value: &str) {
    let directory = test.0.join("props/inherited").join(dataset);
    fs::create_dir_all(&directory).unwrap();
    fs::write(directory.join(property), format!("{value}\n")).unwrap();
}

fn writer_root(
    test: &TestDir,
    snapshots: &[(&str, u64)],
) -> (PathBuf, tokio::task::JoinHandle<io::Result<()>>) {
    let started = start(test, USABLE_POOL, &["root", "volume", "mounted"]);
    set_snapshots(test, ROOT, snapshots);
    started
}

fn slot_copy(
    test: &TestDir,
    snapshots: &[(&str, u64)],
) -> (PathBuf, tokio::task::JoinHandle<io::Result<()>>) {
    let started = puller(test, &["root", "mirror", "mirror-fs"], granting());
    set_snapshots(test, SLOT_FS, snapshots);
    pulled_from_here(test);
    started
}

/// The reads the promote's handoff gate decides on before it writes. They change nothing
/// and neither depends on the other, so `trace` without them is checked in order, and each
/// only has to come before the first mark the promote writes.
const GATE_READS: [&str; 2] = [
    "zfs get -H -s local -o value ployz:handed tank/ployz-mirror/data/fs",
    "zfs get -H -s local -o value ployz:pulled-from tank/ployz-mirror/data/fs",
];

fn without_gate_reads(trace: Vec<String>) -> Vec<String> {
    let first_write = trace
        .iter()
        .position(|line| line.starts_with("zfs set ") || line.starts_with("zfs inherit "))
        .unwrap_or(trace.len());
    for read in GATE_READS {
        let at = trace.iter().position(|line| line == read);
        assert!(
            at.is_some_and(|at| at < first_write),
            "{read} in {trace:#?}"
        );
    }
    trace
        .into_iter()
        .filter(|line| !GATE_READS.contains(&line.as_str()))
        .collect()
}

#[tokio::test]
async fn copy_writer_promotes_a_pulled_slot_in_this_order() {
    let test = test_dir();
    let (socket, server) = slot_copy(&test, &[("f-1", 13)]);
    set_property(&test, SLOT_FS, "receive_resume_token", "token-1");
    set_property(&test, SLOT_FS, "ployz:pulled", "13");
    set_property(&test, SLOT_FS, "ployz:seed", "11");

    let reply = post(
        &socket,
        "/Volume.Copy.Writer",
        json!({"name": "data", "at": "13", "epoch": 2}),
    )
    .await;
    assert_eq!(reply.pointer("/Ok/kind"), Some(&json!("root")), "{reply}");
    assert_eq!(
        without_gate_reads(trace(&commands(&test))),
        [
            "zfs get -H -s local -o value ployz:backup-restore tank/ployz-mirror/data",
            "zfs get -H -s local -o value ployz:mirror-home tank/ployz-mirror/data",
            "zfs get -H -o value receive_resume_token tank/ployz-mirror/data/fs",
            "zfs receive -A tank/ployz-mirror/data/fs",
            "zfs get -H -s local -o value ployz:pulled tank/ployz-mirror/data/fs",
            "zfs get -H -s local -o value ployz:departed tank/ployz-mirror/data/fs",
            "zfs get -H -s local -o value ployz:generation tank/ployz-mirror/data/fs",
            "zfs inherit ployz:pulled tank/ployz-mirror/data/fs",
            "zfs set ployz:generation=1 tank/ployz-mirror/data/fs",
            "zfs set ployz:arrived=on tank/ployz-mirror/data/fs",
            "zfs get -H -o value ployz:seed tank/ployz-mirror/data/fs",
            "zfs inherit ployz:seed tank/ployz-mirror/data/fs",
            "zfs get -H -o value ployz:image tank/ployz-mirror/data/fs",
            "zfs set ployz:epoch=2 tank/ployz-mirror/data/fs",
            "zfs get -H -o value ployz:cut tank/ployz-mirror/data/fs",
            "zfs set ployz:promote=on tank/ployz-mirror/data/fs",
            "zfs rename tank/ployz-mirror/data/fs tank/ployz/data",
            "zfs get -H -s local -o value ployz:copy-step tank/ployz-mirror/data",
            "zfs get -H -s local -o value ployz:departed tank/ployz/data",
            "zfs get -H -s local -o value ployz:handed tank/ployz/data",
            "zfs get -H -s local -o value ployz:frozen tank/ployz/data",
            "zfs get -H -o value ployz:cut tank/ployz/data",
            "zfs get -H -o value ployz:promote tank/ployz/data",
            "zfs get -H -o value ployz:seed tank/ployz/data",
            "zfs get -H -o value ployz:epoch tank/ployz/data",
            "zfs get -H -o value ployz:image tank/ployz/data",
        ]
    );
    server.abort();
}

#[tokio::test]
async fn copy_writer_leaves_a_cut_slot_registered_and_drops_the_cut_after_the_rename() {
    let test = test_dir();
    let (socket, server) = slot_copy(&test, &[("f-1", 13)]);
    set_property(&test, SLOT_FS, "ployz:cut", "13");

    let reply = post(
        &socket,
        "/Volume.Copy.Writer",
        json!({"name": "data", "at": "13", "epoch": 0}),
    )
    .await;
    assert_eq!(reply.pointer("/Ok/kind"), Some(&json!("root")), "{reply}");
    assert_eq!(
        without_gate_reads(trace(&commands(&test))),
        [
            "zfs get -H -s local -o value ployz:backup-restore tank/ployz-mirror/data",
            "zfs get -H -s local -o value ployz:mirror-home tank/ployz-mirror/data",
            "zfs get -H -o value receive_resume_token tank/ployz-mirror/data/fs",
            "zfs get -H -s local -o value ployz:pulled tank/ployz-mirror/data/fs",
            "zfs get -H -o value ployz:pull tank/ployz-mirror/data",
            "zfs get -H -s local -o value ployz:cut tank/ployz-mirror/data/fs",
            "zfs get -H -s local -o value ployz:departed tank/ployz-mirror/data/fs",
            "zfs get -H -s local -o value ployz:generation tank/ployz-mirror/data/fs",
            "zfs inherit ployz:pulled tank/ployz-mirror/data/fs",
            "zfs set ployz:generation=1 tank/ployz-mirror/data/fs",
            "zfs set ployz:arrived=on tank/ployz-mirror/data/fs",
            "zfs get -H -o value ployz:seed tank/ployz-mirror/data/fs",
            "zfs get -H -o value ployz:image tank/ployz-mirror/data/fs",
            "zfs set ployz:epoch=0 tank/ployz-mirror/data/fs",
            "zfs get -H -o value ployz:cut tank/ployz-mirror/data/fs",
            "zfs rename tank/ployz-mirror/data/fs tank/ployz/data",
            "zfs get -H -s local -o value ployz:copy-step tank/ployz-mirror/data",
            "zfs get -H -s local -o value ployz:departed tank/ployz/data",
            "zfs get -H -s local -o value ployz:handed tank/ployz/data",
            "zfs get -H -s local -o value ployz:frozen tank/ployz/data",
            "zfs get -H -o value ployz:cut tank/ployz/data",
            "zfs inherit ployz:cut tank/ployz/data",
            "zfs get -H -o value ployz:promote tank/ployz/data",
            "zfs get -H -o value ployz:epoch tank/ployz/data",
            "zfs get -H -o value ployz:image tank/ployz/data",
        ]
    );
    server.abort();
}

#[tokio::test]
async fn copy_writer_raises_a_roots_epoch_before_it_reopens_it() {
    let test = test_dir();
    let (socket, server) = writer_root(&test, &[("f-1", 13)]);
    set_property(&test, ROOT, "ployz:epoch", "1");
    set_property(&test, ROOT, "ployz:cut", "on");
    fs::write(test.0.join("readonly-volume"), "").unwrap();

    let reply = post(
        &socket,
        "/Volume.Copy.Writer",
        json!({"name": "data", "at": "13", "epoch": 2}),
    )
    .await;
    assert_eq!(
        reply.pointer("/Ok/readonly"),
        Some(&json!(false)),
        "{reply}"
    );
    assert_eq!(
        trace(&commands(&test)),
        [
            "zfs get -H -o value ployz:epoch tank/ployz/data",
            "zfs get -H -o value ployz:image tank/ployz/data",
            "zfs set ployz:epoch=2 tank/ployz/data",
            "zfs get -H -s local -o value ployz:departed tank/ployz/data",
            "zfs get -H -s local -o value ployz:handed tank/ployz/data",
            "zfs get -H -s local -o value ployz:frozen tank/ployz/data",
            "zfs get -H -o value ployz:cut tank/ployz/data",
            "zfs inherit ployz:cut tank/ployz/data",
            "zfs get -H -o value ployz:promote tank/ployz/data",
            "zfs get -H -o value ployz:epoch tank/ployz/data",
            "zfs get -H -o value ployz:image tank/ployz/data",
        ]
    );
    server.abort();
}

#[tokio::test]
async fn copy_cut_marks_the_root_cut_before_it_parks_it_as_an_old_copy() {
    let test = test_dir();
    let (socket, server) = writer_root(&test, &[("w-1-2", 12), ("w-1-1", 11)]);

    let reply = post(
        &socket,
        "/Volume.Copy.Cut",
        json!({"name": "data", "target": "f-1"}),
    )
    .await;
    assert_eq!(reply.pointer("/Ok/kind"), Some(&json!("slot")), "{reply}");
    assert_eq!(
        trace(&commands(&test)),
        [
            "zfs set ployz:cut=on tank/ployz/data",
            "zfs get -H -s local -o value ployz:cut tank/ployz/data",
            "zfs set ployz:cut=1002 tank/ployz/data",
            "zfs get -H -s local -o value ployz:handed tank/ployz/data",
            "zfs set ployz:role=old_copy tank/ployz-mirror/data",
            "zfs rename tank/ployz/data tank/ployz-mirror/data/fs",
            "zfs get -H -o value receive_resume_token tank/ployz-mirror/data/fs",
            "zfs get -H -o value ployz:seed tank/ployz-mirror/data/fs",
            "zfs get -H -o value ployz:promote tank/ployz-mirror/data/fs",
            "zfs get -H -o value ployz:cut tank/ployz-mirror/data/fs",
            "zfs get -H -o value ployz:pull tank/ployz-mirror/data",
            "zfs get -H -o value ployz:role tank/ployz-mirror/data",
        ],
    );
    server.abort();
}

/// A pull that lands a snapshot the slot did not hold clears every mark of the slot's own
/// past, records the guid it received, and only then makes the slot the mirror. Stopped at
/// any of those writes, the slot keeps the copy it received and never reads as the mirror
/// while it may hold writes no other Machine has, and a resend finishes it as the mirror.
#[tokio::test]
async fn a_landed_pull_stopped_at_any_mark_keeps_its_copy_and_a_resend_finishes_it() {
    for stop in [
        "inherit ployz:cut tank/ployz-mirror/data/fs",
        "inherit ployz:epoch tank/ployz-mirror/data/fs",
        "inherit ployz:promote tank/ployz-mirror/data/fs",
        "inherit ployz:seed tank/ployz-mirror/data/fs",
        "set ployz:pulled=12 tank/ployz-mirror/data/fs",
        "set ployz:role=mirror tank/ployz-mirror/data",
        "inherit ployz:pull tank/ployz-mirror/data",
    ] {
        let source = Source::start(Some(1_073_741_824), "snapshot w-1-2 12\n").await;
        let test = test_dir();
        let (socket, server) = puller(&test, &["root", "mirror", "mirror-fs"], source.port);
        set_snapshots(&test, SLOT_FS, &[("w-1-1", 11)]);
        for (mark, value) in [
            ("ployz:cut", "on"),
            ("ployz:epoch", "3"),
            ("ployz:promote", "on"),
            ("ployz:seed", "11"),
        ] {
            set_property(&test, SLOT_FS, mark, value);
        }
        set_property(&test, SLOT, "ployz:role", "old_copy");
        fs::write(test.0.join("props/fail-command"), stop).unwrap();

        post(&socket, "/Volume.Copy.Pull", pull("w-1-2")).await;
        let stopped = poll(async || {
            let copy = post(&socket, "/Volume.Copy.Inspect", json!({"name": "data"})).await;
            let ended = ["failed", "landed"]
                .map(|kind| json!(kind))
                .contains(copy.pointer("/Ok/pull_state/kind")?);
            ended.then_some(copy)
        })
        .await
        .unwrap_or_else(|| panic!("the pull stopped at {stop} never ended"));
        assert_eq!(
            stopped.pointer("/Ok/newest/guid"),
            Some(&json!("12")),
            "{stop}: {stopped}"
        );
        assert!(
            stopped.pointer("/Ok/role") != Some(&json!("mirror"))
                || stopped.pointer("/Ok/written_here").is_none(),
            "{stop}: {stopped}"
        );

        let finished = finished(&socket, "w-1-2").await;
        assert_eq!(
            finished.pointer("/Ok/role"),
            Some(&json!("mirror")),
            "{stop}: {finished}"
        );
        assert_eq!(
            finished.pointer("/Ok/written_here"),
            None,
            "{stop}: {finished}"
        );
        assert_eq!(snapshot_names(&test, SLOT_FS), ["w-1-2"], "{stop}");
        server.abort();
    }
}

/// A cut slot a released version's same-newest resend left naming its pull: the writer
/// sends that newest as the slot's guid, so the slot is marked pulled like any receive.
#[tokio::test]
async fn a_resent_pull_of_the_slots_own_newest_its_writer_proves_marks_it_pulled() {
    let source = Source::start(Some(1_073_741_824), "snapshot w-1-1 11\n").await;
    let test = test_dir();
    let (socket, server) = puller(&test, &["root", "mirror", "mirror-fs"], source.port);
    set_snapshots(&test, SLOT_FS, &[("w-1-1", 11)]);
    set_property(&test, SLOT_FS, "ployz:cut", "on");
    set_property(&test, SLOT, "ployz:role", "old_copy");
    set_property(&test, SLOT, "ployz:pull", "w-1-1");

    finished(&socket, "w-1-1").await;

    let writes: Vec<String> = trace(&commands(&test))
        .into_iter()
        .filter(|line| line.starts_with("zfs set ") || line.starts_with("zfs inherit "))
        .collect();
    assert_eq!(
        writes,
        [
            "zfs inherit ployz:cut tank/ployz-mirror/data/fs",
            "zfs inherit ployz:epoch tank/ployz-mirror/data/fs",
            "zfs inherit ployz:promote tank/ployz-mirror/data/fs",
            "zfs inherit ployz:seed tank/ployz-mirror/data/fs",
            "zfs inherit ployz:handed tank/ployz-mirror/data/fs",
            "zfs set ployz:pulled-from=::1 tank/ployz-mirror/data/fs",
            "zfs set ployz:pulled=11 tank/ployz-mirror/data/fs",
            "zfs set ployz:role=mirror tank/ployz-mirror/data",
            "zfs inherit ployz:pull tank/ployz-mirror/data",
        ]
    );
    server.abort();
}

fn volume_names(reply: &Value) -> Vec<&str> {
    reply
        .pointer("/Volumes")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .map(|volume| volume.pointer("/Name").and_then(Value::as_str).unwrap())
        .collect()
}

const SEED_POINT: &str = "tank/ployz/data@w-1-1\t77\t1700000000";

fn seed_request() -> Value {
    json!({"name": "data", "into": "seed", "guid": "77"})
}

/// A completed copy in the slot lands as the root: its pulled mark goes, its seed and
/// promote marks are set, and only then does the rename make it the root.
#[tokio::test]
async fn a_landing_seed_marks_the_slot_before_it_renames_it_the_root() {
    let test = test_dir();
    let (socket, server) = start(
        &test,
        USABLE_POOL,
        &["root", "volume", "seed-slot", "seed-fs"],
    );
    set_property(&test, ROOT, "snapshots", SEED_POINT);
    set_property(
        &test,
        "tank/ployz-mirror/seed/fs",
        "snapshots",
        "tank/ployz-mirror/seed/fs@w-1-1\t77\t1700000000",
    );
    set_property(&test, "tank/ployz-mirror/seed/fs", "ployz:pulled", "77");

    let reply = post(&socket, "/Volume.Seed", seed_request()).await;
    assert_eq!(
        reply.pointer("/Ok/copy/kind"),
        Some(&json!("root")),
        "{reply}"
    );
    assert_eq!(
        trace(&commands(&test)).get(..9).unwrap(),
        [
            "zfs get -H -s local -o value ployz:backup-restore tank/ployz-mirror/seed",
            "zfs get -H -o value ployz:pull tank/ployz-mirror/seed",
            "zfs get -H -s local -o value ployz:generation tank/ployz-mirror/seed/fs",
            "zfs inherit ployz:pulled tank/ployz-mirror/seed/fs",
            "zfs set ployz:seed=77 tank/ployz-mirror/seed/fs",
            "zfs set ployz:promote=on tank/ployz-mirror/seed/fs",
            "zfs set ployz:generation=1 tank/ployz-mirror/seed/fs",
            "zfs rename tank/ployz-mirror/seed/fs tank/ployz/seed",
            "zfs get -H -s local -o value ployz:copy-step tank/ployz-mirror/seed",
        ],
    );
    server.abort();
}

/// What a departure reads before it destroys or keeps a slot's copy: the four marks one
/// at a time, stopping at the first set, then `ployz:pulled` set on the copy itself.
async fn departure_trace(setup: impl FnOnce(&TestDir)) -> (Vec<String>, String) {
    let test = test_dir();
    set_property(
        &test,
        SLOT_FS,
        "snapshots",
        "tank/ployz-mirror/data/fs@w-3-1\t901\t1690000001",
    );
    setup(&test);
    let (socket, server) = start(&test, USABLE_POOL, &["root", "mirror", "mirror-fs"]);
    let reply = post(&socket, "/Storage.Demote", json!(null)).await;
    server.abort();
    (trace(&commands(&test)), reply.to_string())
}

const KEPT: &str = r#"{"Ok":{"demoted":[],"failed":[],"stuck":[]}}"#;
const DESTROYED: &str = r#"{"Ok":{"demoted":["data"],"failed":[],"stuck":[]}}"#;

#[tokio::test]
async fn a_departure_reads_the_four_marks_in_order_then_pulled_locally() {
    let (trace, reply) = departure_trace(|test| {
        set_property(test, SLOT_FS, "ployz:pulled", "901");
    })
    .await;
    assert_eq!(reply, DESTROYED);
    assert_eq!(
        trace.iter().take(5).collect::<Vec<_>>(),
        [
            "zfs get -H -o value ployz:seed tank/ployz-mirror/data/fs",
            "zfs get -H -o value ployz:promote tank/ployz-mirror/data/fs",
            "zfs get -H -o value ployz:cut tank/ployz-mirror/data/fs",
            "zfs get -H -o value ployz:epoch tank/ployz-mirror/data/fs",
            "zfs get -H -s local -o value ployz:pulled tank/ployz-mirror/data/fs",
        ]
    );
    assert_eq!(
        trash_move(&trace, "tank/ployz-mirror/data").map(<[String]>::as_ptr),
        trace.get(5..).map(<[String]>::as_ptr),
        "{trace:#?}"
    );
}

#[tokio::test]
async fn a_departure_stops_reading_marks_at_the_first_one_set() {
    for (mark, reads) in [
        ("ployz:seed", 1),
        ("ployz:promote", 2),
        ("ployz:cut", 3),
        ("ployz:epoch", 4),
    ] {
        let (trace, reply) = departure_trace(|test| {
            set_property(test, SLOT_FS, mark, "1");
            set_property(test, SLOT_FS, "ployz:pulled", "901");
        })
        .await;
        assert_eq!(reply, KEPT, "{mark}");
        let wanted = ["ployz:seed", "ployz:promote", "ployz:cut", "ployz:epoch"];
        assert_eq!(
            trace,
            wanted
                .get(..reads)
                .unwrap()
                .iter()
                .map(|name| format!("zfs get -H -o value {name} tank/ployz-mirror/data/fs"))
                .collect::<Vec<_>>(),
            "{mark}"
        );
    }
}

/// A mark a slot inherits counts as set: the four are read as effective values.
#[tokio::test]
async fn a_departure_reads_an_inherited_mark_as_set() {
    let (trace, reply) = departure_trace(|test| {
        inherit_property(test, SLOT_FS, "ployz:epoch", "3");
        set_property(test, SLOT_FS, "ployz:pulled", "901");
    })
    .await;
    assert_eq!(reply, KEPT);
    assert_eq!(trace.len(), 4, "{trace:?}");
}

/// `ployz:pulled` is read where set on the copy itself, so one inherited from a parent
/// never tells a departure the copy was received from a writer elsewhere.
#[tokio::test]
async fn an_inherited_pulled_mark_is_not_read_as_written_here() {
    let (trace, reply) = departure_trace(|test| {
        inherit_property(test, SLOT_FS, "ployz:pulled", "901");
    })
    .await;
    assert_eq!(
        reply, KEPT,
        "an inherited pulled mark let the departure destroy the slot"
    );
    assert_eq!(
        trace.last().map(String::as_str),
        Some("zfs get -H -s local -o value ployz:pulled tank/ployz-mirror/data/fs"),
    );
    assert!(
        trace
            .iter()
            .all(|line| !line.contains("get -H -o value ployz:pulled")),
        "{trace:?}"
    );
}

#[tokio::test]
async fn a_departure_that_parks_a_root_sets_its_role_before_the_rename() {
    let test = test_dir();
    let (socket, server) = writer_root(&test, &[("w-3-1", 901)]);

    let reply = post(&socket, "/Storage.Demote", json!(null)).await;
    assert_eq!(reply.to_string(), DESTROYED);
    assert_eq!(
        trace(&commands(&test)),
        [
            "zfs set ployz:frozen=1001 tank/ployz/data",
            "zfs get -H -s local -o value ployz:arrived tank/ployz/data",
            "zfs set ployz:departed=1001 tank/ployz/data",
            "zfs set ployz:role=old_copy tank/ployz-mirror/data",
            "zfs rename tank/ployz/data tank/ployz-mirror/data/fs",
        ]
    );
    server.abort();
}

#[tokio::test]
async fn remove_reads_promote_as_an_effective_value() {
    for inherited in [false, true] {
        let test = test_dir();
        let (socket, server) = writer_root(&test, &[]);
        if inherited {
            inherit_property(&test, ROOT, "ployz:promote", "on");
        }

        let reply = post(&socket, "/VolumeDriver.Remove", json!({"Name": "data"})).await;
        let trace = trace(&commands(&test));
        let read = ["zfs get -H -o value ployz:promote tank/ployz/data"];
        assert_eq!(
            trace.iter().take(read.len()).collect::<Vec<_>>(),
            read,
            "{inherited}"
        );
        let moved = trash_move(&trace, ROOT);
        assert_eq!(moved.is_some(), !inherited, "{reply}");
        assert_eq!(trace.len(), read.len() + moved.map_or(0, <[String]>::len));
        server.abort();
    }
}

#[tokio::test]
async fn create_of_an_existing_unregistered_root_clears_its_promote() {
    let test = test_dir();
    let (socket, server) = writer_root(&test, &[]);
    set_property(&test, ROOT, "ployz:promote", "on");

    let reply = post(
        &socket,
        "/VolumeDriver.Create",
        json!({"Name": "data", "Opts": {"size": "1g"}}),
    )
    .await;
    assert_eq!(reply, json!({"Err": ""}));
    assert_eq!(
        trace(&commands(&test)),
        [
            "zfs get -H -o value ployz:restored tank/ployz/data",
            "zfs get -H -o value ployz:promote tank/ployz/data",
            "zfs inherit ployz:promote tank/ployz/data",
        ]
    );
    assert_eq!(property(&test, ROOT, "ployz:promote"), None);
    server.abort();
}

#[tokio::test]
async fn get_hides_a_root_whose_promote_is_set_here_or_inherited() {
    for inherited in [false, true] {
        let test = test_dir();
        let (socket, server) = writer_root(&test, &[]);
        if inherited {
            inherit_property(&test, ROOT, "ployz:promote", "on");
        } else {
            set_property(&test, ROOT, "ployz:promote", "on");
        }

        let reply = post(&socket, "/VolumeDriver.Get", json!({"Name": "data"})).await;
        assert!(reply.get("Volume").is_none(), "{inherited}: {reply}");
        assert_eq!(
            trace(&commands(&test)),
            ["zfs get -H -o value ployz:promote tank/ployz/data"],
            "{inherited}"
        );
        server.abort();
    }
}

#[tokio::test]
async fn get_of_a_cut_volume_reads_cut_on_the_slot_copy() {
    let test = test_dir();
    let (socket, server) = slot_copy(&test, &[("f-1", 13)]);
    set_property(&test, SLOT_FS, "ployz:cut", "on");

    let reply = post(&socket, "/VolumeDriver.Get", json!({"Name": "data"})).await;
    assert!(reply.get("Volume").is_some(), "{reply}");
    assert_eq!(
        trace(&commands(&test)),
        [
            "zfs get -H -o value ployz:cut tank/ployz-mirror/data/fs",
            "zfs get -H -s local -o value ployz:generation tank/ployz-mirror/data/fs"
        ]
    );
    server.abort();
}

#[tokio::test]
async fn list_reads_every_volumes_marks_in_one_get_and_hides_a_promoted_one() {
    let test = test_dir();
    let (socket, server) = start(&test, USABLE_POOL, &["root", "volume", "sibling"]);
    set_property(&test, "tank/ployz/sibling", "ployz:promote", "on");

    let reply = post(&socket, "/VolumeDriver.List", json!({})).await;
    assert_eq!(volume_names(&reply), ["data"], "{reply}");
    assert_eq!(trace(&commands(&test)), [format!("zfs {MARK_READ}")]);
    server.abort();
}

#[tokio::test]
async fn list_hides_a_volume_whose_promote_is_inherited() {
    let test = test_dir();
    let (socket, server) = start(&test, USABLE_POOL, &["root", "volume", "sibling"]);
    inherit_property(&test, "tank/ployz/sibling", "ployz:promote", "on");

    let reply = post(&socket, "/VolumeDriver.List", json!({})).await;
    assert_eq!(volume_names(&reply), ["data"], "{reply}");
    server.abort();
}

/// A zfs error on the mark read fails the whole List, and a Volume that vanished between
/// the listing and the read does the same, as the read then prints no row for it. The
/// answer is a List error and no Volumes.
#[tokio::test]
async fn list_fails_whole_when_a_volumes_mark_read_fails() {
    let test = test_dir();
    let (socket, server) = start(&test, USABLE_POOL, &["root", "volume", "sibling"]);
    fs::create_dir_all(test.0.join("props")).unwrap();
    fs::write(test.0.join("props/fail-command"), MARK_READ).unwrap();

    let reply = post(&socket, "/VolumeDriver.List", json!({})).await;
    assert_eq!(reply.pointer("/Volumes"), Some(&json!([])), "{reply}");
    assert!(
        reply
            .pointer("/Err")
            .and_then(Value::as_str)
            .unwrap()
            .contains(&format!("{MARK_READ} failed")),
        "{reply}"
    );
    server.abort();
}

#[tokio::test]
async fn list_fails_whole_when_a_volume_vanishes_after_the_listing() {
    let test = test_dir();
    let (socket, server) = start(&test, USABLE_POOL, &["root", "volume", "sibling"]);
    fs::create_dir_all(test.0.join("props")).unwrap();
    fs::write(test.0.join("props/stall-command"), MARK_READ).unwrap();

    let list = tokio::spawn({
        let socket = socket.clone();
        async move { post(&socket, "/VolumeDriver.List", json!({})).await }
    });
    poll(async || test.0.join("props/stalled").exists().then_some(()))
        .await
        .expect("the mark read never began");
    fs::remove_file(test.0.join("sibling")).unwrap();
    fs::remove_file(test.0.join("props/stall-command")).unwrap();

    let reply = list.await.unwrap();
    assert_eq!(reply.pointer("/Volumes"), Some(&json!([])), "{reply}");
    assert!(
        reply
            .pointer("/Err")
            .and_then(Value::as_str)
            .unwrap()
            .contains("printed no row for tank/ployz/sibling"),
        "{reply}"
    );
    server.abort();
}

#[tokio::test]
async fn inspect_reads_the_marks_of_a_read_only_root_in_order() {
    let test = test_dir();
    let (socket, server) = writer_root(&test, &[("f-1", 13)]);
    fs::write(test.0.join("readonly-volume"), "").unwrap();
    for (mark, value) in [
        ("ployz:promote", "on"),
        ("ployz:seed", "77"),
        ("ployz:cut", "on"),
    ] {
        set_property(&test, ROOT, mark, value);
    }

    let reply = post(&socket, "/Volume.Inspect", json!({"name": "data"})).await;
    assert_eq!(
        reply.pointer("/Ok/copy/mark"),
        Some(&json!("cut")),
        "{reply}"
    );
    assert_eq!(
        trace(&commands(&test)),
        [
            "zfs get -H -o value ployz:promote tank/ployz/data",
            "zfs get -H -o value ployz:seed tank/ployz/data",
            "zfs get -H -o value ployz:cut tank/ployz/data",
            "zfs get -H -o value ployz:epoch tank/ployz/data",
            "zfs get -H -o value ployz:image tank/ployz/data",
        ]
    );
    server.abort();
}

#[tokio::test]
async fn a_stale_seed_slot_reads_the_four_marks_before_it_clears() {
    let test = test_dir();
    let (socket, server) = start(
        &test,
        USABLE_POOL,
        &["root", "volume", "seed-slot", "seed-fs"],
    );
    set_property(&test, ROOT, "snapshots", SEED_POINT);
    set_property(
        &test,
        "tank/ployz-mirror/seed/fs",
        "snapshots",
        "tank/ployz-mirror/seed/fs@w-0-0\t55\t1690000000",
    );
    set_property(&test, "tank/ployz-mirror/seed/fs", "ployz:pulled", "55");
    inherit_property(&test, "tank/ployz-mirror/seed/fs", "ployz:epoch", "3");

    let reply = post(&socket, "/Volume.Seed", seed_request()).await;
    assert!(reply.get("Err").is_some(), "{reply}");
    let trace = trace(&commands(&test));
    assert_eq!(
        trace.get(..6).unwrap(),
        [
            "zfs get -H -s local -o value ployz:backup-restore tank/ployz-mirror/seed",
            "zfs get -H -o value ployz:pull tank/ployz-mirror/seed",
            "zfs get -H -o value ployz:seed tank/ployz-mirror/seed/fs",
            "zfs get -H -o value ployz:promote tank/ployz-mirror/seed/fs",
            "zfs get -H -o value ployz:cut tank/ployz-mirror/seed/fs",
            "zfs get -H -o value ployz:epoch tank/ployz-mirror/seed/fs",
        ],
        "{trace:?}"
    );
    server.abort();
}

#[test]
fn root_reads_parse_zfs_get_rows_as_get_reads_each_mark() {
    let reads = super::super::marks::RootRead::parse(concat!(
        "tank/ployz\tguid\t11\t-\n",
        "tank/ployz\tployz:promote\t-\t-\n",
        "tank/ployz\tployz:restored\t-\t-\n",
        "tank/ployz\tployz:generation\t3\tlocal\n",
        "tank/ployz/data\tguid\t7\t-\n",
        "tank/ployz/data\tployz:promote\t-\t-\n",
        "tank/ployz/data\tployz:restored\t-\t-\n",
        "tank/ployz/data\tployz:generation\t3\tinherited from tank/ployz\n",
        "tank/ployz/new\tguid\t8\t-\n",
        "tank/ployz/new\tployz:promote\ton\tlocal\n",
        "tank/ployz/new\tployz:restored\t-\t-\n",
        "tank/ployz/new\tployz:generation\t2\tlocal\n",
    ))
    .unwrap();

    let data = reads.get("tank/ployz/data").unwrap();
    assert!(!data.hidden());
    assert_eq!(
        data.incarnation("tank/ployz/data").unwrap().to_string(),
        "zfs:7:0"
    );
    let new = reads.get("tank/ployz/new").unwrap();
    assert!(new.hidden());
    assert_eq!(
        new.incarnation("tank/ployz/new").unwrap().to_string(),
        "zfs:8:2"
    );
    assert!(
        super::super::marks::RootRead::parse("tank/ployz/data\tguid\t7\n").is_err(),
        "a row cut short reads as nothing"
    );
    assert!(
        super::super::marks::RootRead::parse(concat!(
            "tank/ployz/new\tguid\t8\t-\n",
            "tank/ployz/new\tployz:generation\t2\tlocal\n",
        ))
        .is_err(),
        "a root whose hide marks went unprinted is never read as shown"
    );
}
