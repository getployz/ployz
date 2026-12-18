//! The SetVolumeCopy routes over fake ZFS: each cell's effect, its resend, its refusals,
//! convergence after a failure at every sub-step, and two Machines moving one Volume
//! through the real send server with every request replayed late.

#![expect(clippy::disallowed_methods, reason = "tests spawn their own fixtures")]

use std::{
    sync::{
        Arc, Mutex as StdMutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use axum::{Router, body::Body, extract::Request, http::StatusCode, response::IntoResponse};
use tokio::{net::TcpListener, process::Command, sync::Semaphore};
use tokio_util::sync::CancellationToken;

use super::super::storage::{HeldMutation, MutationLock};
use super::super::transfer::{Busy, Receives, Status, Stop, ZfsChild};

use super::first_pool_tests::fake_first_pool;
use super::inspect_tests::{set_property, start};
use super::*;
use ployz_core::MachineId;

const ROOT: &str = "tank/ployz/data";
pub(super) const SLOT: &str = "tank/ployz-mirror/data";
pub(super) const SLOT_FS: &str = "tank/ployz-mirror/data/fs";
const BOUND: u64 = 1_073_741_824;

type Server = tokio::task::JoinHandle<io::Result<()>>;

pub(super) fn set_snapshots(test: &TestDir, dataset: &str, snapshots: &[(&str, u64)]) {
    let lines: String = snapshots
        .iter()
        .enumerate()
        .map(|(index, (name, guid))| {
            format!(
                "{dataset}@{name}\t{guid}\t{}\n",
                1_700_000_000 - index as u64
            )
        })
        .collect();
    let directory = test.0.join("props").join(dataset);
    fs::create_dir_all(&directory).unwrap();
    fs::write(directory.join("snapshots"), lines).unwrap();
}

/// A writer root, mounted, with `snapshots` newest first.
fn writer(test: &TestDir, snapshots: &[(&str, u64)]) -> (PathBuf, Server) {
    let started = start(test, USABLE_POOL, &["root", "volume", "mounted"]);
    set_snapshots(test, ROOT, snapshots);
    started
}

/// A slot holding a copy with `snapshots` newest first, received from a Server that hands
/// over every point it is asked for.
pub(super) fn slot(test: &TestDir, snapshots: &[(&str, u64)]) -> (PathBuf, Server) {
    let started = puller(test, &["root", "mirror", "mirror-fs"], granting());
    set_snapshots(test, SLOT_FS, snapshots);
    pulled_from_here(test);
    started
}

/// Marks the slot received from `::1`, where [`granting`] answers.
pub(super) fn pulled_from_here(test: &TestDir) {
    set_property(test, SLOT_FS, "ployz:pulled-from", "::1");
}

/// The port of a send server that hands over every point it is asked for, as the Server a
/// copy was pulled from does once its cut parked that point.
pub(super) fn granting() -> u16 {
    let listener = std::net::TcpListener::bind("[::1]:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let router = Router::new().route(
        crate::volume_send::protocol::HANDOFF_PATH,
        axum::routing::post(|ask: axum::Json<Value>| async move { ask }),
    );
    tokio::spawn(axum::serve(TcpListener::from_std(listener).unwrap(), router).into_future());
    port
}

pub(super) fn guid(copy: &Value) -> &str {
    copy.pointer("/Ok/newest/guid")
        .and_then(Value::as_str)
        .unwrap_or_else(|| panic!("{copy}"))
}

pub(super) fn reason(reply: &Value) -> &str {
    reply
        .pointer("/Err/details/reason")
        .and_then(Value::as_str)
        .unwrap_or_else(|| panic!("{reply}"))
}

/// The commands that change ZFS, in order; lists and gets are left out.
fn effects(log: &str) -> Vec<String> {
    log.lines()
        .filter(|line| {
            let args = line.strip_prefix("zfs ").unwrap_or("");
            !args.is_empty() && !args.starts_with("list") && !args.starts_with("get")
        })
        .map(str::to_owned)
        .collect()
}

/// Every marker and property file under the fixture, so two runs can be compared.
fn state(test: &TestDir) -> Vec<(String, String)> {
    fn walk(root: &Path, dir: &Path, into: &mut Vec<(String, String)>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            if path.is_dir() {
                walk(root, &path, into);
            } else if path.is_file()
                && !matches!(
                    name.as_str(),
                    "commands"
                        | "fake-zfs"
                        | "zfs"
                        | "zpool"
                        | "receive-pid"
                        | "receive-ready"
                        | "fail-command"
                        | "next-guid"
                )
            {
                let relative = path.strip_prefix(root).unwrap().display().to_string();
                into.push((relative, fs::read_to_string(&path).unwrap()));
            }
        }
    }
    let mut files = Vec::new();
    walk(&test.0, &test.0, &mut files);
    files.sort();
    files
}

type Files = Vec<(String, String)>;

fn split_generations(state: Files) -> (Files, Vec<(String, u64)>) {
    let (generations, rest): (Vec<_>, Vec<_>) = state
        .into_iter()
        .partition(|(path, _)| path.ends_with("/ployz:generation"));
    let generations = generations
        .into_iter()
        .map(|(path, value)| {
            let value = value.trim().parse().unwrap();
            (path, value)
        })
        .collect();
    (rest, generations)
}

/// Runs `request` clean, then once per effect command with that command failing, and
/// checks the resend ends in the clean run's reply and state.
async fn converges_after_each_failure(
    route: &str,
    request: Value,
    fixture: impl Fn(&TestDir) -> (PathBuf, Server),
) {
    let test = test_dir();
    let (socket, server) = fixture(&test);
    let clean = post(&socket, route, request.clone()).await;
    assert!(clean.get("Ok").is_some(), "{clean}");
    let steps = effects(&commands(&test));
    assert!(!steps.is_empty());
    let end = state(&test);
    server.abort();
    for step in &steps {
        let test = test_dir();
        let (socket, server) = fixture(&test);
        fs::create_dir_all(test.0.join("props")).unwrap();
        fs::write(
            test.0.join("props/fail-command"),
            step.strip_prefix("zfs ").unwrap(),
        )
        .unwrap();
        let failed = post(&socket, route, request.clone()).await;
        assert!(failed.get("Err").is_some(), "{step} failing: {failed}");
        assert!(
            !test.0.join("props/fail-command").exists(),
            "{step} never ran"
        );
        let resent = post(&socket, route, request.clone()).await;
        assert_eq!(resent, clean, "resend after {step} failed");
        let (now, generations) = split_generations(state(&test));
        let (then, clean_generations) = split_generations(end.clone());
        assert_eq!(now, then, "state after {step} failed");
        assert_eq!(
            generations.len(),
            clean_generations.len(),
            "after {step} failed"
        );
        for ((path, raised), (clean_path, once)) in generations.iter().zip(&clean_generations) {
            assert_eq!(path, clean_path, "after {step} failed");
            assert!(
                raised >= once,
                "{path} after {step} failed: {raised} < {once}"
            );
        }
        server.abort();
    }
}

#[tokio::test]
async fn the_cut_parks_the_root_in_the_slot_at_the_target() {
    let test = test_dir();
    let (socket, server) = writer(&test, &[("w-1-2", 12), ("w-1-1", 11)]);

    let request = json!({"name": "data", "target": "f-1"});
    let reply = post(&socket, "/Volume.Copy.Cut", request.clone()).await;
    assert_eq!(reply.pointer("/Ok/kind"), Some(&json!("slot")));
    assert_eq!(reply.pointer("/Ok/readonly"), Some(&json!(true)));
    assert_eq!(reply.pointer("/Ok/newest/name"), Some(&json!("f-1")));
    assert_eq!(reply.pointer("/Ok/pull"), Some(&Value::Null));
    assert_eq!(
        effects(&commands(&test)),
        [
            "zfs set readonly=on tank/ployz/data",
            "zfs set ployz:cut=on tank/ployz/data",
            "zfs snapshot tank/ployz/data@f-1",
            "zfs set ployz:cut=1002 tank/ployz/data",
            "zfs unmount tank/ployz/data",
            "zfs create -o canmount=off -o mountpoint=/var/lib/ployz-mirror -o readonly=on tank/ployz-mirror",
            "zfs create -o canmount=off -o readonly=on -o refquota=1073741824 tank/ployz-mirror/data",
            "zfs set ployz:role=old_copy tank/ployz-mirror/data",
            "zfs rename tank/ployz/data tank/ployz-mirror/data/fs",
        ]
    );
    assert_eq!(
        property(&test, SLOT_FS, "ployz:cut").as_deref(),
        Some("1002")
    );
    assert_eq!(
        property(&test, SLOT, "refquota").as_deref(),
        Some("1073741824")
    );
    assert_eq!(snapshot_names(&test, SLOT_FS), ["f-1", "w-1-2", "w-1-1"]);

    let before = commands(&test);
    assert_eq!(post(&socket, "/Volume.Copy.Cut", request).await, reply);
    assert!(effects(&commands(&test)[before.len()..]).is_empty());
    server.abort();
}

/// What the Machine reports a slot as, to a run and to the Runtime Watch alike.
async fn slot_roles(socket: &Path) -> (Value, Value) {
    let copy = post(socket, "/Volume.Copy.Inspect", json!({"name": "data"})).await;
    let capacity = post(socket, "/Storage.Inspect", json!(null)).await;
    (
        copy.pointer("/Ok/role").cloned().unwrap_or(Value::Null),
        capacity
            .pointer("/Ok/copies/data/slot_role")
            .cloned()
            .unwrap_or(Value::Null),
    )
}

#[tokio::test]
async fn the_cut_leaves_the_root_as_an_old_copy() {
    let test = test_dir();
    let (socket, server) = writer(&test, &[("w-1-1", 11)]);

    let reply = post(
        &socket,
        "/Volume.Copy.Cut",
        json!({"name": "data", "target": "f-1"}),
    )
    .await;
    assert_eq!(
        reply.pointer("/Ok/role"),
        Some(&json!("old_copy")),
        "{reply}"
    );
    assert_eq!(
        slot_roles(&socket).await,
        (json!("old_copy"), json!("old_copy"))
    );
    server.abort();
}

#[tokio::test]
async fn a_pull_into_an_old_copy_makes_it_a_mirror() {
    let source = Source::start(Some(BOUND), "snapshot w-2-1 78\n").await;
    let test = test_dir();
    let (socket, server) = puller(&test, &["root", "volume", "mounted"], source.port);
    set_snapshots(&test, ROOT, &[("w-1-1", 11)]);
    post(
        &socket,
        "/Volume.Copy.Cut",
        json!({"name": "data", "target": "f-1"}),
    )
    .await;
    assert_eq!(
        slot_roles(&socket).await,
        (json!("old_copy"), json!("old_copy"))
    );

    post(&socket, "/Volume.Copy.Pull", pull("w-2-1")).await;
    landed(&socket, "w-2-1").await;
    let reply = finished(&socket, "w-2-1").await;
    assert_eq!(reply.pointer("/Ok/role"), Some(&json!("mirror")), "{reply}");
    assert_eq!(
        slot_roles(&socket).await,
        (json!("mirror"), json!("mirror"))
    );
    server.abort();
}

/// The old primary re-added as the mirror before any further write already holds the
/// target, so the pull sends nothing, and still makes it the mirror.
#[tokio::test]
async fn a_pull_of_the_snapshot_an_old_copy_holds_makes_it_a_mirror() {
    let source = Source::start(Some(BOUND), "").await;
    let test = test_dir();
    let (socket, server) = puller(&test, &["root", "volume", "mounted"], source.port);
    set_snapshots(&test, ROOT, &[("w-1-1", 11)]);
    post(
        &socket,
        "/Volume.Copy.Cut",
        json!({"name": "data", "target": "f-1"}),
    )
    .await;

    let reply = post(&socket, "/Volume.Copy.Pull", pull("f-1")).await;
    assert_eq!(reply.pointer("/Ok/role"), Some(&json!("mirror")), "{reply}");
    assert_eq!(
        slot_roles(&socket).await,
        (json!("mirror"), json!("mirror"))
    );
    server.abort();
}

/// What the daemon does for a `SetVolumeCopy` Forget want against a slot: plan against
/// the inspected copy, and call the Destroy route only on `MirrorToForget`. `ployz volume
/// mirror rm` discards; a full sync's bare Forget keeps a slot written here.
async fn set_forget(socket: &Path, expect: &ployz_core::ExpectedCopy, discard: bool) -> Value {
    let copy = parsed_copy(&post(socket, "/Volume.Copy.Inspect", json!({"name": "data"})).await);
    let plan = ployz_core::plan(
        copy.as_ref(),
        false,
        expect,
        &ployz_core::WantedCopy::Forget { discard },
    );
    if plan != ployz_core::CopyPlan::Transition(ployz_core::CopyTransition::MirrorToForget) {
        return json!({"Planned": format!("{plan:?}")});
    }
    post(socket, "/Volume.Copy.Destroy", json!({"name": "data"})).await
}

/// The daemon planned a confirmed delete of the slot at `w-1-1`. A receive it had started
/// landed `w-1-2` before the destroy reached the plugin, which holds the only lock that
/// receive took. The plugin plans the same Forget again on the copy it holds, so the delete
/// keeps a copy someone never confirmed, and deletes the one they did.
#[tokio::test]
#[expect(clippy::indexing_slicing, reason = "JSON fixture assertions")]
async fn a_destroy_keeps_a_slot_that_changed_after_its_forget_was_planned() {
    let test = test_dir();
    let (socket, server) = slot(&test, &[("w-1-2", 12), ("w-1-1", 11)]);
    let inspect = || post(&socket, "/Volume.Copy.Inspect", json!({"name": "data"}));
    let now = inspect().await;
    assert_eq!(now["Ok"]["written_here"], json!(true), "{now}");
    let planned = |newest: &str, written_here: bool| {
        json!({"name": "data", "discard": true, "expect": {"kind": "mirror",
            "newest": newest, "slot": now["Ok"]["slot"], "written_here": written_here}})
    };

    let landed = post(&socket, "/Volume.Copy.Destroy", planned("11", true)).await;
    assert_eq!(reason(&landed), "mismatch", "{landed}");
    let written = post(&socket, "/Volume.Copy.Destroy", planned("12", false)).await;
    assert_eq!(reason(&written), "mismatch", "{written}");
    assert_eq!(guid(&inspect().await), "12");

    let confirmed = post(&socket, "/Volume.Copy.Destroy", planned("12", true)).await;
    assert_eq!(confirmed, json!({"Ok": null}));
    server.abort();
}

/// Cloud deletes an old copy it saw; a cancelled run's pull that landed after Cloud looked
/// made the slot the mirror at the same snapshot, so the delete names the old copy's role
/// and the Machine refuses it.
#[tokio::test]
#[expect(clippy::indexing_slicing, reason = "JSON fixture assertions")]
async fn a_delete_of_an_old_copy_refuses_the_mirror_a_late_pull_made_of_it() {
    let source = Source::start(Some(BOUND), "").await;
    let test = test_dir();
    let (socket, server) = puller(&test, &["root", "volume", "mounted"], source.port);
    set_snapshots(&test, ROOT, &[("w-1-1", 11)]);
    let seen = post(
        &socket,
        "/Volume.Copy.Cut",
        json!({"name": "data", "target": "f-1"}),
    )
    .await;
    assert_eq!(seen.pointer("/Ok/role"), Some(&json!("old_copy")), "{seen}");
    let delete: ployz_core::ExpectedCopy = serde_json::from_value(json!({
        "kind": "mirror",
        "newest": seen["Ok"]["newest"]["guid"],
        "slot": seen["Ok"]["slot"],
        "role": "old_copy",
    }))
    .unwrap();

    let late = post(&socket, "/Volume.Copy.Pull", pull("f-1")).await;
    assert_eq!(late.pointer("/Ok/role"), Some(&json!("mirror")), "{late}");

    assert_eq!(
        set_forget(&socket, &delete, true).await,
        json!({"Planned": "Refuse(Mismatch)"})
    );
    assert_eq!(
        slot_roles(&socket).await,
        (json!("mirror"), json!("mirror"))
    );
    server.abort();
}

/// Docker drops a Volume's labels and options when Get says it does not exist.
#[tokio::test]
async fn docker_still_gets_a_root_cut_into_its_slot() {
    let test = test_dir();
    let (socket, server) = writer(&test, &[("w-1-1", 11)]);
    let cut = post(
        &socket,
        "/Volume.Copy.Cut",
        json!({"name": "data", "target": "f-1"}),
    )
    .await;
    assert_eq!(cut.pointer("/Ok/kind"), Some(&json!("slot")), "{cut}");

    let got = post(&socket, "/VolumeDriver.Get", json!({"Name": "data"})).await;
    assert_eq!(got.get("Err"), Some(&json!("")), "{got}");
    assert_eq!(got.pointer("/Volume/Name"), Some(&json!("data")), "{got}");
    assert_eq!(got.pointer("/Volume/Mountpoint"), Some(&json!("")), "{got}");

    let listed = post(&socket, "/VolumeDriver.List", json!({})).await;
    assert_eq!(listed, json!({"Volumes": [], "Err": ""}));
    server.abort();
}

#[tokio::test]
async fn the_cut_converges_after_a_failure_at_every_step() {
    converges_after_each_failure(
        "/Volume.Copy.Cut",
        json!({"name": "data", "target": "f-1"}),
        |test| {
            let started = writer(test, &[("w-1-1", 11)]);
            set_property(test, ROOT, "written@f-1", "0");
            started
        },
    )
    .await;
}

#[tokio::test]
async fn the_cut_refuses_a_root_written_after_an_existing_target() {
    let test = test_dir();
    let (socket, server) = writer(&test, &[("f-1", 13), ("w-1-1", 11)]);

    let reply = post(
        &socket,
        "/Volume.Copy.Cut",
        json!({"name": "data", "target": "f-1"}),
    )
    .await;
    assert_eq!(reason(&reply), "written");
    assert_eq!(
        reply.pointer("/Err/details/copy/kind"),
        Some(&json!("root"))
    );
    assert!(effects(&commands(&test)).is_empty(), "{}", commands(&test));
    server.abort();
}

#[tokio::test]
async fn a_pull_refuses_a_mirror_its_writer_follows() {
    let test = test_dir();
    let (socket, server) = slot(&test, &[("w-1-1", 11)]);
    set_property(&test, SLOT, "ployz:mirror-home", "::1");

    let reply = post(&socket, "/Volume.Copy.Pull", pull("w-1-2")).await;
    assert_eq!(reason(&reply), "followed", "{reply}");
    assert_eq!(
        reply.pointer("/Err/details/copy/newest/guid"),
        Some(&json!("11"))
    );
    assert!(effects(&commands(&test)).is_empty(), "{}", commands(&test));
    server.abort();
}

#[tokio::test]
async fn a_pull_from_another_writer_reaches_a_mirror_its_old_writer_started() {
    let test = test_dir();
    let (socket, server) = slot(&test, &[("w-1-1", 11)]);
    set_property(&test, SLOT, "ployz:mirror-home", "fd00::2");

    let reply = post(&socket, "/Volume.Copy.Pull", pull("w-1-2")).await;
    assert_ne!(
        reply.pointer("/Err/details/reason"),
        Some(&json!("followed")),
        "{reply}"
    );
    server.abort();
}

#[tokio::test]
async fn the_cut_refuses_a_machine_holding_a_different_copy() {
    let test = test_dir();
    let (socket, server) = slot(&test, &[("w-1-1", 11)]);

    let reply = post(
        &socket,
        "/Volume.Copy.Cut",
        json!({"name": "data", "target": "f-1"}),
    )
    .await;
    assert_eq!(reason(&reply), "no_transition");
    assert!(effects(&commands(&test)).is_empty());
    server.abort();
}

#[tokio::test]
async fn a_run_snapshot_is_taken_once_and_the_newest_two_kept() {
    let test = test_dir();
    let (socket, server) = writer(&test, &[("w-1-2", 12), ("w-1-1", 11)]);

    let request = json!({"name": "data", "snapshot": "w-1-3"});
    let reply = post(&socket, "/Volume.Copy.Snapshot", request.clone()).await;
    assert_eq!(reply.pointer("/Ok/newest/name"), Some(&json!("w-1-3")));
    assert_eq!(snapshot_names(&test, ROOT), ["w-1-3", "w-1-2"]);

    let before = commands(&test);
    assert_eq!(post(&socket, "/Volume.Copy.Snapshot", request).await, reply);
    assert!(effects(&commands(&test)[before.len()..]).is_empty());
    server.abort();
}

#[tokio::test]
async fn a_run_snapshot_is_skipped_when_nothing_was_written_since_the_newest() {
    let test = test_dir();
    let (socket, server) = writer(&test, &[("w-1-2", 12)]);
    set_property(&test, ROOT, "written@w-1-2", "0");

    let reply = post(
        &socket,
        "/Volume.Copy.Snapshot",
        json!({"name": "data", "snapshot": "w-1-3"}),
    )
    .await;
    assert_eq!(reply.pointer("/Ok/newest/name"), Some(&json!("w-1-2")));
    assert!(effects(&commands(&test)).is_empty());
    server.abort();
}

#[tokio::test]
async fn a_run_snapshot_converges_after_a_failure_at_every_step() {
    converges_after_each_failure(
        "/Volume.Copy.Snapshot",
        json!({"name": "data", "snapshot": "w-1-3"}),
        |test| writer(test, &[("w-1-2", 12), ("w-1-1", 11)]),
    )
    .await;
}

#[tokio::test]
async fn forget_drops_every_run_snapshot() {
    let test = test_dir();
    let (socket, server) = writer(&test, &[("w-1-2", 12), ("w-1-1", 11)]);

    let reply = post(&socket, "/Volume.Copy.Forget", json!({"name": "data"})).await;
    assert_eq!(reply.pointer("/Ok/newest"), Some(&Value::Null));
    assert!(snapshot_names(&test, ROOT).is_empty());
    let before = commands(&test);
    assert_eq!(
        post(&socket, "/Volume.Copy.Forget", json!({"name": "data"})).await,
        reply
    );
    assert!(effects(&commands(&test)[before.len()..]).is_empty());
    server.abort();
}

#[tokio::test]
async fn forget_converges_after_a_failure_at_every_step() {
    converges_after_each_failure("/Volume.Copy.Forget", json!({"name": "data"}), |test| {
        writer(test, &[("w-1-2", 12), ("w-1-1", 11)])
    })
    .await;
}

#[tokio::test]
async fn the_writer_route_promotes_a_pulled_slot() {
    let test = test_dir();
    let (socket, server) = slot(&test, &[("f-1", 13)]);

    let request = json!({"name": "data", "at": "13", "epoch": 2});
    let reply = post(&socket, "/Volume.Copy.Writer", request.clone()).await;
    assert_eq!(reply.pointer("/Ok/kind"), Some(&json!("root")));
    assert_eq!(reply.pointer("/Ok/readonly"), Some(&json!(false)));
    assert_eq!(reply.pointer("/Ok/epoch"), Some(&json!(2)));
    assert_eq!(reply.pointer("/Ok/newest/name"), Some(&json!("f-1")));
    assert_eq!(
        effects(&commands(&test)),
        [
            "zfs inherit ployz:pulled tank/ployz-mirror/data/fs",
            "zfs set ployz:generation=1 tank/ployz-mirror/data/fs",
            "zfs set ployz:arrived=on tank/ployz-mirror/data/fs",
            "zfs set ployz:epoch=2 tank/ployz-mirror/data/fs",
            "zfs set ployz:promote=on tank/ployz-mirror/data/fs",
            "zfs rename tank/ployz-mirror/data/fs tank/ployz/data",
            "zfs destroy tank/ployz-mirror/data",
            "zfs inherit mountpoint tank/ployz/data",
            "zfs set readonly=off tank/ployz/data",
        ]
    );
    assert_eq!(
        property(&test, ROOT, "ployz:promote").as_deref(),
        Some("on")
    );
    assert!(!test.0.join("mirror").exists());

    let before = commands(&test);
    assert_eq!(post(&socket, "/Volume.Copy.Writer", request).await, reply);
    assert!(effects(&commands(&test)[before.len()..]).is_empty());
    server.abort();
}

#[tokio::test]
async fn only_a_root_this_ployz_promoted_from_a_copy_is_arrived() {
    let departed = [("dep-100", 14), ("f-1", 13)];
    for (snapshots, marks, interrupted, at, arrived) in [
        (&[("f-1", 13)][..], &[][..], None, "13", true),
        (
            &departed[..],
            &[("ployz:departed", "14")][..],
            None,
            "14",
            false,
        ),
        (&departed[..], &[][..], None, "14", true),
        (
            &departed[..],
            &[("ployz:pulled", "14")][..],
            Some("inherit-fails"),
            "14",
            true,
        ),
        (
            &departed[..],
            &[("ployz:departed", "14"), ("ployz:arrived", "on")][..],
            Some("inherit-fails"),
            "14",
            false,
        ),
        (
            &departed[..],
            &[("ployz:departed", "14")][..],
            Some("rename-fails"),
            "14",
            false,
        ),
        (
            &[("f-2", 15), ("dep-100", 14), ("f-1", 13)][..],
            &[("ployz:departed", "14")][..],
            None,
            "15",
            true,
        ),
    ] {
        let test = test_dir();
        let (socket, server) = slot(&test, snapshots);
        for (mark, value) in marks {
            set_property(&test, SLOT_FS, mark, value);
        }
        let promote = json!({"name": "data", "at": at, "epoch": 2});
        if let Some(fails) = interrupted {
            fs::write(test.0.join(fails), "").unwrap();
            let failed = post(&socket, "/Volume.Copy.Writer", promote.clone()).await;
            assert!(failed.get("Err").is_some(), "{failed}");
            fs::remove_file(test.0.join(fails)).unwrap();
        }
        let promoted = post(&socket, "/Volume.Copy.Writer", promote).await;
        assert_eq!(
            promoted.pointer("/Ok/kind"),
            Some(&json!("root")),
            "{promoted}"
        );
        assert_eq!(
            post(&socket, "/Ployz.Volume.Arrived", json!({"name": "data"})).await,
            json!({"Ok": arrived}),
            "{snapshots:?} {marks:?}"
        );
        if arrived {
            let settle = json!({"name": "data", "settle": true});
            assert_eq!(
                post(&socket, "/Ployz.Volume.Arrived", settle).await,
                json!({"Ok": false})
            );
            assert_eq!(
                post(&socket, "/Ployz.Volume.Arrived", json!({"name": "data"})).await,
                json!({"Ok": false})
            );
        }
        server.abort();
    }

    let test = test_dir();
    set_property(&test, ROOT, "ployz:generation", "3");
    let (socket, server) = writer(&test, &[("f-1", 13)]);
    assert_eq!(
        post(&socket, "/Ployz.Volume.Arrived", json!({"name": "data"})).await,
        json!({"Ok": false})
    );
    server.abort();
}

/// The promote records the image its start placed just before the epoch, and the copy
/// answers it, so a start resent after the promote reads back the image it chose.
#[tokio::test]
async fn the_writer_route_records_the_start_image_beside_the_epoch() {
    let test = test_dir();
    let (socket, server) = slot(&test, &[("f-1", 13)]);
    let image = json!(format!("2 {} sha256:{}", "b".repeat(64), "a".repeat(64)));

    let request = json!({"name": "data", "at": "13", "epoch": 2, "image": image});
    let reply = post(&socket, "/Volume.Copy.Writer", request.clone()).await;
    assert_eq!(reply.pointer("/Ok/placed"), Some(&image), "{reply}");
    let made = effects(&commands(&test));
    let at = |effect: &str| made.iter().position(|run| run.starts_with(effect));
    assert!(
        at("zfs set ployz:image=").unwrap() < at("zfs set ployz:epoch=2").unwrap(),
        "{made:?}"
    );

    let before = commands(&test);
    assert_eq!(post(&socket, "/Volume.Copy.Writer", request).await, reply);
    assert!(effects(&commands(&test)[before.len()..]).is_empty());
    server.abort();
}

/// A `ployz:image` that doesn't parse, whoever wrote it, reads as no record: the root
/// still answers, and its next promote writes a record that does.
#[tokio::test]
async fn a_malformed_image_record_is_rewritten_by_the_next_promote() {
    for malformed in ["\n\nmove-1", "sha256:aaaa move-1", "2 b sha256:a"] {
        let test = test_dir();
        let (socket, server) = writer(&test, &[("f-1", 13)]);
        set_property(&test, ROOT, "ployz:epoch", "1");
        set_property(&test, ROOT, "ployz:image", malformed);

        let copy = post(&socket, "/Volume.Copy.Inspect", json!({"name": "data"})).await;
        assert_eq!(copy.pointer("/Ok/kind"), Some(&json!("root")), "{copy}");
        assert_eq!(copy.pointer("/Ok/placed"), None, "{copy}");

        let image = format!("2 {} sha256:{}", "b".repeat(64), "a".repeat(64));
        let request = json!({"name": "data", "at": "13", "epoch": 2, "image": image});
        let reply = post(&socket, "/Volume.Copy.Writer", request).await;
        assert_eq!(reply.pointer("/Ok/placed"), Some(&json!(image)), "{reply}");
        assert_eq!(
            property(&test, ROOT, "ployz:image").as_deref(),
            Some(image.as_str())
        );
        server.abort();
    }
}

#[tokio::test]
async fn the_writer_route_promotes_a_pulled_slot_on_a_pool_without_the_managed_parent() {
    let test = test_dir();
    let (socket, server) = puller(&test, &["mirror", "mirror-fs"], granting());
    set_snapshots(&test, SLOT_FS, &[("f-1", 13)]);
    pulled_from_here(&test);

    let reply = post(
        &socket,
        "/Volume.Copy.Writer",
        json!({"name": "data", "at": "13", "epoch": 2}),
    )
    .await;
    assert_eq!(reply.pointer("/Ok/kind"), Some(&json!("root")), "{reply}");
    let effects = effects(&commands(&test));
    let created = effects
        .iter()
        .position(|line| {
            line == "zfs create -o canmount=off -o mountpoint=/var/lib/ployz-volumes tank/ployz"
        })
        .unwrap_or_else(|| panic!("{effects:?}"));
    let renamed = effects
        .iter()
        .position(|line| line == "zfs rename tank/ployz-mirror/data/fs tank/ployz/data")
        .unwrap_or_else(|| panic!("{effects:?}"));
    assert!(created < renamed, "{effects:?}");
    assert!(test.0.join("root").exists());
    server.abort();
}

#[tokio::test]
async fn the_writer_route_aborts_a_partial_receive_before_promoting_the_slot() {
    let test = test_dir();
    let (socket, server) = slot(&test, &[("f-1", 13)]);
    set_property(&test, SLOT_FS, "receive_resume_token", "token-1");

    let reply = post(
        &socket,
        "/Volume.Copy.Writer",
        json!({"name": "data", "at": "13", "epoch": 2}),
    )
    .await;
    assert_eq!(reply.pointer("/Ok/kind"), Some(&json!("root")), "{reply}");
    assert_eq!(reply.pointer("/Ok/newest/name"), Some(&json!("f-1")));
    assert_eq!(
        effects(&commands(&test)).first().map(String::as_str),
        Some("zfs receive -A tank/ployz-mirror/data/fs")
    );
    assert!(property(&test, ROOT, "receive_resume_token").is_none());
    server.abort();
}

/// A slot a backup restore of `step` made, holding what it received so far.
fn restoring(test: &TestDir, step: &str) -> (PathBuf, Server) {
    let started = slot(test, &[("f-1", 13)]);
    set_property(test, SLOT, "ployz:copy-step", step);
    set_property(test, SLOT, "ployz:backup-restore", step);
    set_property(test, SLOT, "ployz:pull", "f-2");
    started
}

fn restore_step() -> String {
    ployz_core::authority::StepDigest::of("restore").to_string()
}

async fn receive_backup(socket: &Path, step: &str, body: &[u8]) -> String {
    let link = json!({"into": "data", "step": step, "guid": "14", "base": null, "snapshot": "f-2"});
    let mut stream = tokio::net::UnixStream::connect(socket).await.unwrap();
    stream
        .write_all(
            format!(
                "POST /Ployz.Backup.Receive HTTP/1.1\r\nHost: localhost\r\nx-ployz-backup-receive: {link}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    stream.write_all(body).await.unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    response
}

#[tokio::test]
async fn a_slot_a_backup_restore_owns_is_refused_to_every_other_copy_route() {
    let test = test_dir();
    let (socket, server) = restoring(&test, &restore_step());

    let writer = post(
        &socket,
        "/Volume.Copy.Writer",
        json!({"name": "data", "at": "13", "epoch": 2}),
    )
    .await;
    assert_eq!(reason(&writer), "no_transition", "{writer}");
    let pulled = post(&socket, "/Volume.Copy.Pull", pull("f-1")).await;
    assert_eq!(reason(&pulled), "no_transition", "{pulled}");
    let seeded = post(
        &socket,
        "/Volume.Seed",
        json!({"name": "sibling", "into": "data", "guid": "13"}),
    )
    .await;
    assert!(seeded.get("Err").is_some(), "{seeded}");
    assert!(effects(&commands(&test)).is_empty());
    server.abort();
}

#[tokio::test]
async fn only_its_restore_finishes_a_landing_a_backup_restore_began() {
    let test = test_dir();
    let (socket, server) = start(&test, USABLE_POOL, &["root", "volume", "mirror"]);
    set_snapshots(&test, ROOT, &[("f-1", 13)]);
    set_property(&test, ROOT, "ployz:seed", "13");
    set_property(&test, SLOT, "ployz:backup-restore", &restore_step());

    let seeded = post(
        &socket,
        "/Volume.Seed",
        json!({"name": "sibling", "into": "data", "guid": "13"}),
    )
    .await;
    assert!(seeded.get("Err").is_some(), "{seeded}");
    assert!(effects(&commands(&test)).is_empty());
    server.abort();
}

#[tokio::test]
async fn a_backup_restore_starting_over_clears_what_it_received_into_its_slot() {
    let test = test_dir();
    let step = restore_step();
    let (socket, server) = restoring(&test, &step);
    set_property(&test, SLOT_FS, "receive_resume_token", "token-1");

    let response = receive_backup(&socket, &step, b"not a send stream").await;
    assert!(response.contains("refused"), "{response}");
    assert_eq!(
        effects(&commands(&test)),
        [
            "zfs receive -A tank/ployz-mirror/data/fs",
            "zfs destroy -r tank/ployz-mirror/data/fs",
        ]
    );
    server.abort();
}

#[tokio::test]
async fn a_backup_restore_leaves_a_slot_that_is_also_a_mirror_untouched() {
    let test = test_dir();
    let step = restore_step();
    let (socket, server) = restoring(&test, &step);
    set_property(&test, SLOT, "ployz:mirror-home", "::1");
    set_property(&test, SLOT_FS, "receive_resume_token", "token-1");

    let response = receive_backup(&socket, &step, b"not a send stream").await;
    assert!(response.contains("Mirror"), "{response}");
    let other = ployz_core::authority::StepDigest::of("other").to_string();
    let response = receive_backup(&socket, &other, b"").await;
    assert!(response.contains("another copy"), "{response}");
    assert!(effects(&commands(&test)).is_empty());
    server.abort();
}

#[tokio::test]
async fn the_writer_route_restores_a_cut_root_without_hiding_it_from_docker() {
    let test = test_dir();
    let (socket, server) = slot(&test, &[("f-1", 13)]);
    set_property(&test, SLOT_FS, "ployz:cut", "on");

    let reply = post(
        &socket,
        "/Volume.Copy.Writer",
        json!({"name": "data", "at": "13", "epoch": 0}),
    )
    .await;
    assert_eq!(reply.pointer("/Ok/readonly"), Some(&json!(false)));
    assert!(property(&test, ROOT, "ployz:promote").is_none());
    assert!(property(&test, ROOT, "ployz:cut").is_none());
    assert!(
        effects(&commands(&test))
            .iter()
            .all(|effect| !effect.contains("ployz:promote"))
    );
    server.abort();
}

#[tokio::test]
async fn a_half_promoted_root_reads_apart_from_an_unfinished_cut() {
    let promoting = test_dir();
    let (socket, server) = slot(&promoting, &[("f-1", 13)]);
    fs::write(
        promoting.0.join("props/fail-command"),
        "set readonly=off tank/ployz/data",
    )
    .unwrap();
    let failed = post(
        &socket,
        "/Volume.Copy.Writer",
        json!({"name": "data", "at": "13", "epoch": 2}),
    )
    .await;
    assert!(failed.get("Err").is_some(), "{failed}");
    assert!(!promoting.0.join("props/fail-command").exists());
    let promoting_copy = post(&socket, "/Volume.Inspect", json!({"name": "data"})).await;
    server.abort();

    let cutting = test_dir();
    let (socket, server) = writer(&cutting, &[("f-1", 13)]);
    set_property(&cutting, ROOT, "ployz:epoch", "2");
    set_property(&cutting, ROOT, "written@f-1", "0");
    fs::write(
        cutting.0.join("props/fail-command"),
        "rename tank/ployz/data tank/ployz-mirror/data/fs",
    )
    .unwrap();
    let failed = post(
        &socket,
        "/Volume.Copy.Cut",
        json!({"name": "data", "target": "f-1"}),
    )
    .await;
    assert!(failed.get("Err").is_some(), "{failed}");
    assert!(!cutting.0.join("props/fail-command").exists());
    let cutting_copy = post(&socket, "/Volume.Inspect", json!({"name": "data"})).await;
    server.abort();

    assert_ne!(
        promoting_copy.pointer("/Ok/copy"),
        cutting_copy.pointer("/Ok/copy"),
        "a half-promoted root and an unfinished cut read the same"
    );
    assert_eq!(
        promoting_copy.pointer("/Ok/copy/mark"),
        Some(&json!("promote"))
    );
    assert_eq!(cutting_copy.pointer("/Ok/copy/mark"), Some(&json!("cut")));
}

#[tokio::test]
async fn the_writer_route_converges_after_a_failure_at_every_step() {
    converges_after_each_failure(
        "/Volume.Copy.Writer",
        json!({"name": "data", "at": "13", "epoch": 2}),
        |test| slot(test, &[("f-1", 13)]),
    )
    .await;
}

#[tokio::test]
async fn the_writer_route_refuses_a_slot_behind_the_wanted_snapshot() {
    let test = test_dir();
    let (socket, server) = slot(&test, &[("w-1-2", 12)]);

    let reply = post(
        &socket,
        "/Volume.Copy.Writer",
        json!({"name": "data", "at": "13", "epoch": 2}),
    )
    .await;
    assert_eq!(reason(&reply), "behind");
    assert_eq!(
        reply.pointer("/Err/details/copy/kind"),
        Some(&json!("slot"))
    );
    assert!(effects(&commands(&test)).is_empty());
    server.abort();
}

#[tokio::test]
async fn the_writer_route_refuses_a_root_of_a_later_epoch() {
    let test = test_dir();
    let (socket, server) = writer(&test, &[("f-1", 13)]);
    set_property(&test, ROOT, "ployz:epoch", "2");
    fs::write(test.0.join("readonly-volume"), "").unwrap();

    let reply = post(
        &socket,
        "/Volume.Copy.Writer",
        json!({"name": "data", "at": "13", "epoch": 1}),
    )
    .await;
    assert_eq!(reason(&reply), "no_transition");
    assert!(effects(&commands(&test)).is_empty());
    server.abort();
}

#[tokio::test]
async fn the_writer_route_raises_the_epoch_of_a_root_at_the_snapshot() {
    let test = test_dir();
    let (socket, server) = writer(&test, &[("f-1", 13)]);
    set_property(&test, ROOT, "ployz:epoch", "1");

    let request = json!({"name": "data", "at": "13", "epoch": 2});
    let reply = post(&socket, "/Volume.Copy.Writer", request.clone()).await;
    assert_eq!(reply.pointer("/Ok/epoch"), Some(&json!(2)), "{reply}");
    assert_eq!(reply.pointer("/Ok/readonly"), Some(&json!(false)));
    assert_eq!(
        effects(&commands(&test)),
        ["zfs set ployz:epoch=2 tank/ployz/data"]
    );

    let before = commands(&test);
    assert_eq!(post(&socket, "/Volume.Copy.Writer", request).await, reply);
    assert!(effects(&commands(&test)[before.len()..]).is_empty());
    server.abort();
}

#[tokio::test]
async fn the_writer_route_refuses_to_raise_the_epoch_of_a_root_behind_the_snapshot() {
    let test = test_dir();
    let (socket, server) = writer(&test, &[("w-1-2", 12)]);
    set_property(&test, ROOT, "ployz:epoch", "1");

    let reply = post(
        &socket,
        "/Volume.Copy.Writer",
        json!({"name": "data", "at": "13", "epoch": 2}),
    )
    .await;
    assert_eq!(reason(&reply), "behind");
    assert!(effects(&commands(&test)).is_empty());
    server.abort();
}

#[tokio::test]
async fn the_writer_route_reopens_a_read_only_root_of_its_own_epoch() {
    let test = test_dir();
    let (socket, server) = writer(&test, &[("f-1", 13)]);
    set_property(&test, ROOT, "ployz:epoch", "1");
    set_property(&test, ROOT, "ployz:cut", "on");
    fs::write(test.0.join("readonly-volume"), "").unwrap();

    let reply = post(
        &socket,
        "/Volume.Copy.Writer",
        json!({"name": "data", "at": "13", "epoch": 1}),
    )
    .await;
    assert_eq!(reply.pointer("/Ok/readonly"), Some(&json!(false)));
    assert_eq!(
        effects(&commands(&test)),
        [
            "zfs set readonly=off tank/ployz/data",
            "zfs inherit ployz:cut tank/ployz/data",
        ]
    );
    server.abort();
}

/// A writer Machine's send port, answering the bound and a stream text per request:
/// the first answer whose key the request URI contains, else the default one. An `OK`
/// answer's text follows a BEGIN record, as a real stream's does. A held
/// answer sends its headers at once and its stream only after `release`; a silent one
/// never answers.
pub(super) struct Source {
    requests: Arc<StdMutex<Vec<String>>>,
    answers: Arc<StdMutex<Vec<Answer>>>,
    /// The origin every stream answer carries, as a born writer's does.
    origin: Arc<StdMutex<Option<String>>>,
    gate: Arc<Semaphore>,
    pub(super) port: u16,
}

#[derive(Clone)]
struct Answer {
    key: String,
    status: StatusCode,
    stream: Vec<u8>,
    mode: Mode,
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Now,
    Held,
    Silent,
}

/// A writer's stream: its BEGIN record names the guid the fake receive makes of `text`'s
/// `snapshot <name> <guid>` line, as a real send's names the snapshot it builds.
fn sent(text: &str) -> Vec<u8> {
    let guid = text
        .lines()
        .find_map(|line| line.strip_prefix("snapshot "))
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|guid| guid.parse().ok())
        .unwrap_or(0);
    begun(guid, text)
}

impl Source {
    pub(super) async fn start(bound: Option<u64>, stream: &str) -> Self {
        let requests = Arc::new(StdMutex::new(Vec::new()));
        let answers = Arc::new(StdMutex::new(vec![Answer {
            key: String::new(),
            status: StatusCode::OK,
            stream: sent(stream),
            mode: Mode::Now,
        }]));
        let gate = Arc::new(Semaphore::new(0));
        let origin = Arc::new(StdMutex::new(None::<String>));
        let state = (
            Arc::clone(&requests),
            Arc::clone(&answers),
            Arc::clone(&gate),
            Arc::clone(&origin),
        );
        let router = Router::new().fallback(move |request: Request| {
            let (requests, answers, gate, origin) = state.clone();
            async move {
                let uri = request.uri().to_string();
                requests.lock().unwrap().push(uri.clone());
                if uri.starts_with("/volume-bound/") {
                    return match bound {
                        Some(bound) => (StatusCode::OK, bound.to_string()).into_response(),
                        None => (StatusCode::NOT_FOUND, "no writer here").into_response(),
                    };
                }
                let answer = answers
                    .lock()
                    .unwrap()
                    .iter()
                    .rev()
                    .find(|answer| uri.contains(answer.key.as_str()))
                    .cloned()
                    .unwrap();
                let born = origin.lock().unwrap().clone();
                let mut response = match answer.mode {
                    Mode::Now => (answer.status, answer.stream).into_response(),
                    Mode::Silent => std::future::pending().await,
                    Mode::Held => {
                        let body = futures_util::stream::once(async move {
                            let _permit = gate.acquire().await;
                            Ok::<_, std::convert::Infallible>(answer.stream)
                        });
                        (answer.status, Body::from_stream(body)).into_response()
                    }
                };
                if let Some(born) = born.filter(|_| answer.status == StatusCode::OK) {
                    response
                        .headers_mut()
                        .insert(ployz_core::ORIGIN_HEADER, born.parse().unwrap());
                }
                response
            }
        });
        let listener = TcpListener::bind("[::1]:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(axum::serve(listener, router).into_future());
        Self {
            requests,
            answers,
            origin,
            gate,
            port,
        }
    }

    /// Sends `origin` with every stream from now on.
    fn born(&self, origin: &str) {
        *self.origin.lock().unwrap() = Some(origin.to_owned());
    }

    /// Answer requests whose URI contains `key` with `status` and `stream` from now on.
    fn answer(&self, key: &str, status: StatusCode, stream: &str) {
        self.push(key, status, stream, Mode::Now);
    }

    /// Like `answer`, but holding each stream until `release`.
    fn hold(&self, key: &str, stream: &str) {
        self.push(key, StatusCode::OK, stream, Mode::Held);
    }

    /// Never answer requests whose URI contains `key`, not even with headers.
    fn silence(&self, key: &str) {
        self.push(key, StatusCode::OK, "", Mode::Silent);
    }

    fn release(&self) {
        self.gate.add_permits(Semaphore::MAX_PERMITS);
    }

    fn push(&self, key: &str, status: StatusCode, stream: &str, mode: Mode) {
        let stream = if status == StatusCode::OK {
            sent(stream)
        } else {
            stream.as_bytes().to_vec()
        };
        self.answers.lock().unwrap().push(Answer {
            key: key.to_owned(),
            status,
            stream,
            mode,
        });
    }

    fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }
}

pub(super) fn puller(test: &TestDir, markers: &[&str], port: u16) -> (PathBuf, Server) {
    puller_stalling_after(test, markers, port, Duration::from_secs(60))
}

fn puller_stalling_after(
    test: &TestDir,
    markers: &[&str],
    port: u16,
    stall: Duration,
) -> (PathBuf, Server) {
    let (socket, server, _) = puller_with_receives(test, markers, port, stall);
    (socket, server)
}

fn puller_with_receives(
    test: &TestDir,
    markers: &[&str],
    port: u16,
    stall: Duration,
) -> (PathBuf, Server, Receives) {
    for marker in markers {
        fs::write(test.0.join(marker), "").unwrap();
    }
    let (zpool, zfs) = fake_zfs(&test.0, USABLE_POOL);
    let socket = test.0.join("plugin.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let mut storage = VolumeStorage::with_programs(zpool, zfs);
    storage.send_port = port;
    storage.receive_stall = stall;
    let receives = storage.receives.clone();
    (socket, tokio::spawn(serve(listener, storage)), receives)
}

pub(super) fn pull(target: &str) -> Value {
    json!({"name": "data", "from": "::1", "target": target})
}

/// Polls the copy until the pull landed `target` read-only or stopped with a failure.
/// The receive shows `target` before the pull checks the copy's properties.
pub(super) async fn landed(socket: &Path, target: &str) -> Value {
    poll(async || {
        let copy = post(socket, "/Volume.Copy.Inspect", json!({"name": "data"})).await;
        ((copy.pointer("/Ok/newest/name") == Some(&json!(target))
            && copy.pointer("/Ok/readonly") == Some(&json!(true)))
            || copy
                .pointer("/Ok/pull/failure")
                .is_some_and(|failure| !failure.is_null()))
        .then_some(copy)
    })
    .await
    .expect("the pull never settled")
}

/// Polls the copy until the pull stopped with a failure. A copy the receive leaves writable
/// still shows the target read-only for a moment before the pull checks its properties.
async fn failed(socket: &Path) -> String {
    poll(async || {
        let copy = post(socket, "/Volume.Copy.Inspect", json!({"name": "data"})).await;
        copy.pointer("/Ok/pull/failure")
            .and_then(Value::as_str)
            .map(str::to_owned)
    })
    .await
    .expect("the pull never failed")
}

/// Resends the Pull until it finishes the landed receive. Inspect shows the target a
/// moment before the receive task records its outcome, and a resend in that window
/// still finds the receive running.
async fn finished(socket: &Path, target: &str) -> Value {
    poll(async || {
        let reply = post(socket, "/Volume.Copy.Pull", pull(target)).await;
        (reply.pointer("/Ok/pull") == Some(&Value::Null)).then_some(reply)
    })
    .await
    .unwrap_or_else(|| panic!("the pull of {target} never finished"))
}

#[tokio::test]
async fn a_pull_into_no_slot_sizes_the_slot_from_the_writer_and_lands_the_target() {
    let source = Source::start(Some(BOUND), "").await;
    source.hold("target=", "snapshot w-1-1 77\n");
    let test = test_dir();
    let (socket, server) = puller(&test, &["root"], source.port);

    let reply = post(&socket, "/Volume.Copy.Pull", pull("w-1-1")).await;
    assert_eq!(reply.pointer("/Ok/kind"), Some(&json!("slot")));
    assert_eq!(reply.pointer("/Ok/newest"), Some(&Value::Null));
    assert_eq!(reply.pointer("/Ok/pull/target"), Some(&json!("w-1-1")));
    assert_eq!(
        source.requests().first().map(String::as_str),
        Some("/volume-bound/data"),
        "{:?}",
        source.requests()
    );
    source.release();
    let copy = landed(&socket, "w-1-1").await;
    assert_eq!(copy.pointer("/Ok/newest/guid"), Some(&json!("77")));
    assert_eq!(copy.pointer("/Ok/pull/target"), Some(&json!("w-1-1")));
    assert_eq!(
        property(&test, SLOT, "refquota").as_deref(),
        Some("1073741824")
    );
    assert_eq!(property(&test, SLOT_FS, "readonly").as_deref(), Some("on"));

    let reply = finished(&socket, "w-1-1").await;
    assert_eq!(reply.pointer("/Ok/newest/name"), Some(&json!("w-1-1")));
    assert!(property(&test, SLOT, "ployz:pull").is_none());
    assert_eq!(
        source.requests(),
        ["/volume-bound/data", "/volume-send/data?target=w-1-1"]
    );
    server.abort();
}

#[tokio::test]
async fn a_pull_that_leaves_the_copy_writable_fails() {
    let source = Source::start(Some(BOUND), "snapshot w-1-1 77\n").await;
    let test = test_dir();
    let (socket, server) = puller(&test, &["root", "readonly-lost"], source.port);

    post(&socket, "/Volume.Copy.Pull", pull("w-1-1")).await;
    let failure = failed(&socket).await;
    assert!(failure.contains("readonly=off"), "{failure}");
    server.abort();
}

#[tokio::test]
async fn a_stalled_receive_process_fails_the_pull_and_dies() {
    for marker in ["stall-read", "stall-exit"] {
        let source = Source::start(Some(BOUND), &"x".repeat(2 * 1024 * 1024)).await;
        let test = test_dir();
        fs::create_dir_all(test.0.join("props")).unwrap();
        fs::write(test.0.join("props").join(marker), "").unwrap();
        let (socket, server) =
            puller_stalling_after(&test, &["root"], source.port, Duration::from_millis(200));

        post(&socket, "/Volume.Copy.Pull", pull("w-1-1")).await;
        let copy = landed(&socket, "w-1-1").await;
        let failure = copy.pointer("/Ok/pull/failure").unwrap().as_str().unwrap();
        assert!(failure.contains("stalled"), "{marker}: {failure}");
        let pid = fs::read_to_string(test.0.join("props/receive-pid")).unwrap();
        let proc = format!("/proc/{}", pid.trim());
        eventually(&format!("{marker}: the receive child's exit"), || {
            !Path::new(&proc).exists()
        })
        .await;
        let reply = post(&socket, "/Volume.Copy.Destroy", json!({"name": "data"})).await;
        assert!(reply.get("Ok").is_some(), "{marker}: {reply}");
        server.abort();
    }
}

#[tokio::test]
async fn a_pull_resumes_an_interrupted_receive_then_prunes_to_the_target() {
    let source = Source::start(Some(BOUND), "break\n").await;
    let test = test_dir();
    let (socket, server) = puller(&test, &["root", "mirror", "mirror-fs"], source.port);
    set_snapshots(&test, SLOT_FS, &[("w-1-1", 11)]);

    post(&socket, "/Volume.Copy.Pull", pull("w-1-2")).await;
    let copy = landed(&socket, "w-1-2").await;
    assert!(
        copy.pointer("/Ok/pull/failure")
            .unwrap()
            .as_str()
            .unwrap()
            .contains("connection reset")
    );
    assert_eq!(copy.pointer("/Ok/resume_token"), Some(&json!("token-1")));

    source.answer("token=", StatusCode::OK, "snapshot w-1-2 12\n");
    // The first resend answers the failure; the second resumes.
    post(&socket, "/Volume.Copy.Pull", pull("w-1-2")).await;
    post(&socket, "/Volume.Copy.Pull", pull("w-1-2")).await;
    let copy = landed(&socket, "w-1-2").await;
    assert_eq!(copy.pointer("/Ok/newest/guid"), Some(&json!("12")));
    finished(&socket, "w-1-2").await;
    assert_eq!(snapshot_names(&test, SLOT_FS), ["w-1-2"]);
    assert_eq!(
        source.requests(),
        [
            "/volume-bound/data",
            "/volume-send/data?target=w-1-2&base=11",
            "/volume-bound/data",
            "/volume-send/data?target=w-1-2&token=token-1",
        ]
    );
    server.abort();
}

#[tokio::test]
async fn a_pull_resent_after_its_receive_failed_answers_the_failure_once_then_retries() {
    let source = Source::start(Some(BOUND), "break\n").await;
    let test = test_dir();
    let (socket, server) = puller(&test, &["root", "mirror", "mirror-fs"], source.port);
    set_snapshots(&test, SLOT_FS, &[("w-1-1", 11)]);

    post(&socket, "/Volume.Copy.Pull", pull("w-1-2")).await;
    landed(&socket, "w-1-2").await;
    let sent = source.requests().len();

    source.answer("token=", StatusCode::OK, "snapshot w-1-2 12\n");
    let reply = post(&socket, "/Volume.Copy.Pull", pull("w-1-2")).await;
    assert!(
        reply
            .pointer("/Ok/pull/failure")
            .and_then(Value::as_str)
            .is_some_and(|failure| failure.contains("connection reset")),
        "{reply}"
    );
    assert_eq!(source.requests().len(), sent);

    post(&socket, "/Volume.Copy.Pull", pull("w-1-2")).await;
    let copy = landed(&socket, "w-1-2").await;
    assert_eq!(
        copy.pointer("/Ok/newest/guid"),
        Some(&json!("12")),
        "{copy}"
    );
    server.abort();
}

#[tokio::test]
async fn removing_only_the_writer_stops_a_held_pull_and_keeps_its_resume_token() {
    let writer = std::net::Ipv6Addr::LOCALHOST;
    for (route, removed) in [
        ("/Volume.Copy.Pull", writer),
        ("/Ployz.Mirror.Pull", writer),
        ("/Volume.Copy.Pull", "::2".parse().unwrap()),
    ] {
        let source = Source::start(Some(BOUND), "").await;
        source.hold("token=", "snapshot w-1-2 12\n");
        let test = test_dir();
        for marker in ["root", "mirror", "mirror-fs"] {
            fs::write(test.0.join(marker), "").unwrap();
        }
        let (zpool, zfs) = fake_zfs(&test.0, USABLE_POOL);
        let mut storage = VolumeStorage::with_programs(zpool, zfs);
        storage.send_port = source.port;
        let denial = CancellationToken::new();
        let signal = denial.clone();
        storage.disconnected = Arc::new(move |from| {
            let signal = signal.clone();
            Box::pin(async move {
                if from.0 != removed {
                    std::future::pending::<()>().await;
                }
                signal.cancelled().await;
                io::ErrorKind::PermissionDenied
            })
        });
        let socket = test.0.join("plugin.sock");
        let server = tokio::spawn(serve(UnixListener::bind(&socket).unwrap(), storage));
        set_snapshots(&test, SLOT_FS, &[("w-1-1", 11)]);
        set_property(&test, SLOT, "ployz:pull", "w-1-2");
        set_property(&test, SLOT_FS, "receive_resume_token", "token-1");

        let request = if route == "/Ployz.Mirror.Pull" {
            set_property(&test, SLOT, "ployz:mirror-home", "::1");
            let copy = post(&socket, "/Volume.Copy.Inspect", json!({"name": "data"})).await;
            json!({"name":"data","slot":copy.pointer("/Ok/slot").unwrap(),"from":"::1","upto":"w-1-2"})
        } else {
            pull("w-1-2")
        };
        let started = post(&socket, route, request.clone()).await;
        assert!(started.get("Ok").is_some(), "{started}");
        let pid = receive_ready(&test).await;
        denial.cancel();
        if removed == writer {
            let copy = poll(async || {
                let copy = post(&socket, "/Volume.Copy.Inspect", json!({"name": "data"})).await;
                (copy.pointer("/Ok/pull_state/kind") == Some(&json!("unattended"))).then_some(copy)
            })
            .await
            .expect("the removed writer's pull never stopped");
            assert!(!Path::new(&format!("/proc/{pid}")).exists());
            let before = source.requests();
            let reply = post(&socket, route, request).await;
            if route == "/Ployz.Mirror.Pull" {
                assert!(
                    reply.pointer("/Ok/failure").is_some_and(Value::is_string),
                    "{reply}"
                );
            } else {
                assert!(reply.get("Err").is_some(), "{reply}");
            }
            assert_eq!(source.requests(), before);
            assert_eq!(
                copy.pointer("/Ok/newest/guid"),
                Some(&json!("11")),
                "{copy}"
            );
            assert_eq!(
                copy.pointer("/Ok/resume_token"),
                Some(&json!("token-1")),
                "{copy}"
            );
        } else {
            source.release();
            let copy = landed(&socket, "w-1-2").await;
            assert_eq!(
                copy.pointer("/Ok/newest/guid"),
                Some(&json!("12")),
                "{copy}"
            );
        }
        server.abort();
    }
}

#[tokio::test]
async fn a_pull_resent_after_a_restart_resumes_the_stopped_receive_by_its_token() {
    let source = Source::start(Some(BOUND), "snapshot w-1-2 12\n").await;
    let test = test_dir();
    let (socket, server) = puller(&test, &["root", "mirror", "mirror-fs"], source.port);
    set_snapshots(&test, SLOT_FS, &[("w-1-1", 11)]);
    set_property(&test, SLOT, "ployz:pull", "w-1-2");
    set_property(&test, SLOT_FS, "receive_resume_token", "token-1");

    let reply = post(&socket, "/Volume.Copy.Pull", pull("w-1-2")).await;
    assert_eq!(
        reply.pointer("/Ok/pull/target"),
        Some(&json!("w-1-2")),
        "{reply}"
    );
    let copy = landed(&socket, "w-1-2").await;
    assert_eq!(
        copy.pointer("/Ok/newest/guid"),
        Some(&json!("12")),
        "{copy}"
    );
    finished(&socket, "w-1-2").await;
    assert_eq!(
        source.requests(),
        [
            "/volume-bound/data",
            "/volume-send/data?target=w-1-2&token=token-1",
        ]
    );
    server.abort();
}

#[tokio::test]
async fn a_pull_for_another_target_that_fails_before_its_receive_keeps_the_failure_on_its_own_target()
 {
    let source = Source::start(Some(BOUND), "break\n").await;
    let test = test_dir();
    let (socket, server) = puller(&test, &["root", "mirror", "mirror-fs"], source.port);
    set_snapshots(&test, SLOT_FS, &[("w-1-1", 11)]);
    post(&socket, "/Volume.Copy.Pull", pull("w-1-2")).await;
    let failure = failed(&socket).await;
    assert!(failure.contains("connection reset"), "{failure}");

    let token_read = test.0.join("props/fail-command");
    fs::write(
        &token_read,
        format!("get -H -o value receive_resume_token {SLOT_FS}"),
    )
    .unwrap();
    let reply = post(&socket, "/Volume.Copy.Pull", pull("w-1-3")).await;
    assert!(reply.get("Err").is_some(), "{reply}");
    assert!(!token_read.exists(), "the token read never ran");

    let copy = post(&socket, "/Volume.Copy.Inspect", json!({"name": "data"})).await;
    assert_ne!(
        copy.pointer("/Ok/pull"),
        Some(&json!({"target": "w-1-3", "failure": failure})),
        "w-1-3 carries the failure of w-1-2"
    );
    assert_eq!(
        copy.pointer("/Ok/pull"),
        Some(&json!({"target": "w-1-2", "failure": failure})),
        "{copy}"
    );

    source.answer("token=", StatusCode::OK, "snapshot w-1-3 13\n");
    let sent = source.requests().len();
    let reply = post(&socket, "/Volume.Copy.Pull", pull("w-1-3")).await;
    assert_eq!(
        reply.pointer("/Ok/pull"),
        Some(&json!({"target": "w-1-3", "failure": null})),
        "{reply}"
    );
    assert_eq!(
        source.requests().into_iter().skip(sent).collect::<Vec<_>>(),
        [
            "/volume-bound/data",
            "/volume-send/data?target=w-1-3&token=token-1"
        ]
    );
    server.abort();
}

#[tokio::test]
async fn a_pull_no_receive_attends_reads_unattended_and_resumable_by_its_token() {
    let test = test_dir();
    let (socket, server) = slot(&test, &[("w-1-1", 11)]);
    set_property(&test, SLOT, "ployz:pull", "w-1-2");
    set_property(&test, SLOT_FS, "receive_resume_token", "token-1");

    let copy = post(&socket, "/Volume.Copy.Inspect", json!({"name": "data"})).await;
    assert_eq!(
        copy.pointer("/Ok/pull_state"),
        Some(&json!({"kind": "unattended", "target": "w-1-2", "resumable": true})),
        "{copy}"
    );
    assert_eq!(
        copy.pointer("/Ok/pull"),
        Some(&json!({"target": "w-1-2", "failure": null}))
    );
    server.abort();
}

/// Polls Inspect until the pull's state is of `kind`.
async fn pull_state(socket: &Path, kind: &str) -> Value {
    poll(async || {
        let copy = post(socket, "/Volume.Copy.Inspect", json!({"name": "data"})).await;
        let state = copy.pointer("/Ok/pull_state")?.clone();
        (state.get("kind") == Some(&json!(kind))).then_some(state)
    })
    .await
    .unwrap_or_else(|| panic!("the pull never read {kind}"))
}

#[tokio::test]
async fn a_pull_reads_receiving_failed_answered_then_landed() {
    let source = Source::start(Some(BOUND), "break\n").await;
    source.hold("target=w-1-2", "break\n");
    let test = test_dir();
    let (socket, server) = puller(&test, &["root", "mirror", "mirror-fs"], source.port);
    set_snapshots(&test, SLOT_FS, &[("w-1-1", 11)]);

    let reply = post(&socket, "/Volume.Copy.Pull", pull("w-1-2")).await;
    assert_eq!(
        reply.pointer("/Ok/pull_state"),
        Some(&json!({"kind": "receiving", "target": "w-1-2"})),
        "{reply}"
    );
    source.release();
    let failure = failed(&socket).await;
    assert_eq!(
        pull_state(&socket, "failed").await,
        json!({"kind": "failed", "target": "w-1-2", "failure": failure})
    );

    source.answer("token=", StatusCode::OK, "snapshot w-1-2 12\n");
    let reply = post(&socket, "/Volume.Copy.Pull", pull("w-1-2")).await;
    assert_eq!(
        reply.pointer("/Ok/pull_state"),
        Some(&json!({"kind": "failed", "target": "w-1-2", "failure": failure})),
        "the answer carries the failure in both fields: {reply}"
    );
    let copy = post(&socket, "/Volume.Copy.Inspect", json!({"name": "data"})).await;
    assert_eq!(
        copy.pointer("/Ok/pull_state"),
        Some(&json!({"kind": "unattended", "target": "w-1-2", "resumable": true})),
        "{copy}"
    );

    post(&socket, "/Volume.Copy.Pull", pull("w-1-2")).await;
    assert_eq!(
        pull_state(&socket, "landed").await,
        json!({"kind": "landed", "target": "w-1-2"})
    );
    let reply = finished(&socket, "w-1-2").await;
    assert_eq!(reply.pointer("/Ok/pull_state"), None, "{reply}");
    server.abort();
}

/// A plugin process that restarted holds no receive, so the slot's newest tells a pull
/// that landed from one nothing attends.
#[tokio::test]
async fn a_pull_with_no_receive_reads_landed_once_the_slot_holds_its_target() {
    let test = test_dir();
    let (socket, server) = slot(&test, &[("w-1-2", 12), ("w-1-1", 11)]);
    set_property(&test, SLOT, "ployz:pull", "w-1-2");
    let copy = post(&socket, "/Volume.Copy.Inspect", json!({"name": "data"})).await;
    assert_eq!(
        copy.pointer("/Ok/pull_state"),
        Some(&json!({"kind": "landed", "target": "w-1-2"})),
        "{copy}"
    );

    set_property(&test, SLOT, "ployz:pull", "w-1-3");
    let copy = post(&socket, "/Volume.Copy.Inspect", json!({"name": "data"})).await;
    assert_eq!(
        copy.pointer("/Ok/pull_state"),
        Some(&json!({"kind": "unattended", "target": "w-1-3", "resumable": false})),
        "{copy}"
    );
    server.abort();
}

#[tokio::test]
async fn a_pull_a_seal_stopped_reads_unattended() {
    let source = Source::start(Some(BOUND), "snapshot w-1-1 77\n").await;
    let test = test_dir();
    let (socket, server) = puller(&test, &["root"], source.port);
    fs::create_dir_all(test.0.join("props")).unwrap();
    fs::write(test.0.join("props/stall-read"), "").unwrap();
    post(&socket, "/Volume.Copy.Pull", pull("w-1-1")).await;
    receive_ready(&test).await;

    post(&socket, "/Storage.Seal", json!(null)).await;
    let copy = post(&socket, "/Volume.Copy.Inspect", json!({"name": "data"})).await;
    assert_eq!(
        copy.pointer("/Ok/pull_state/kind"),
        Some(&json!("unattended")),
        "{copy}"
    );
    server.abort();
}

/// A receive's failure is its own target's: a pull of another target neither reads nor
/// takes it.
#[tokio::test]
async fn a_failure_is_read_and_taken_only_for_its_own_target() {
    let receives = Receives::default();
    let name: VolumeName = "data".parse().unwrap();
    let other: ployz_core::SnapshotName = "w-1-2".parse().unwrap();
    receives
        .spawn(&mutation().await, &name, &target(), |_stop| async {
            Err("the stream broke".to_owned())
        })
        .unwrap();
    assert!(receives.stop_all(Duration::from_secs(5)).await.is_empty());
    let failed = Status::Failed {
        failure: "the stream broke".to_owned(),
        settled: true,
    };
    assert_eq!(receives.status(&name), failed);
    assert_eq!(receives.status_of(&name, &other), Status::Idle);
    assert_eq!(receives.status_of(&name, &target()), failed);

    assert_eq!(receives.take_failure(&name, Some(&other)).unwrap(), None);
    assert_eq!(receives.take_failure(&name, None).unwrap(), None);
    assert_eq!(
        receives
            .take_failure(&name, Some(&target()))
            .unwrap()
            .as_deref(),
        Some("the stream broke")
    );
}

#[tokio::test]
async fn a_pull_whose_base_the_writer_lost_starts_over_from_a_full_send() {
    let source = Source::start(Some(BOUND), "snapshot w-1-2 12\n").await;
    source.answer(
        "base=",
        StatusCode::NOT_FOUND,
        "snapshot 11 is not on tank/ployz/data",
    );
    let test = test_dir();
    let (socket, server) = puller(&test, &["root", "mirror", "mirror-fs"], source.port);
    set_snapshots(&test, SLOT_FS, &[("w-1-1", 11)]);
    set_property(&test, SLOT_FS, "ployz:pulled", "11");

    post(&socket, "/Volume.Copy.Pull", pull("w-1-2")).await;
    let copy = landed(&socket, "w-1-2").await;
    assert_eq!(
        copy.pointer("/Ok/newest/guid"),
        Some(&json!("12")),
        "{copy}"
    );
    let old = trashed_one(&test, "copy");
    assert_eq!(snapshot_names(&test, &old), ["w-1-1"]);
    assert_eq!(
        source.requests(),
        [
            "/volume-bound/data",
            "/volume-send/data?target=w-1-2&base=11",
            "/volume-send/data?target=w-1-2",
        ]
    );
    server.abort();
}

/// The old copy's bytes stay on the Pool in the Trash, so a full send that would leave no
/// room for them keeps the old copy, and the refusal says what the Trash holds.
#[tokio::test]
async fn a_full_send_the_pool_cannot_hold_beside_the_old_copy_keeps_it() {
    let source = Source::start(Some(BOUND), "snapshot w-1-2 12\n").await;
    source.answer(
        "base=",
        StatusCode::NOT_FOUND,
        "snapshot 11 is not on tank/ployz/data",
    );
    let test = test_dir();
    let (socket, server) = puller(&test, &["root", "mirror", "mirror-fs"], source.port);
    set_snapshots(&test, SLOT_FS, &[("w-1-1", 11)]);
    set_property(&test, SLOT_FS, "ployz:pulled", "11");
    set_property(&test, SLOT_FS, "used", &(2u64 << 30).to_string());
    set_property(&test, SLOT_FS, "usedbydataset", &(2u64 << 30).to_string());
    let held = plant_trash(&test, &trash_id(1), "logs", "root", 0, false);
    set_property(&test, &held, "used", "500000000");

    post(&socket, "/Volume.Copy.Pull", pull("w-1-2")).await;
    let copy = landed(&socket, "w-1-2").await;

    let failure = copy
        .pointer("/Ok/pull/failure")
        .and_then(Value::as_str)
        .unwrap_or_default();
    assert!(
        failure.contains("0.5 GB is in this Server's Trash until")
            && failure.contains("sudo ployz volume trash empty"),
        "{copy}"
    );
    assert_eq!(snapshot_names(&test, SLOT_FS), ["w-1-1"]);
    assert_eq!(trashed(&test), [held]);
    assert!(!commands(&test).contains("zfs rename tank/ployz-mirror/data/fs"));
    server.abort();
}

/// The old copy's snapshots already count as the Pool's own bytes, so moving it to the
/// Trash adds only its own: a full send that fits beside it goes ahead.
#[tokio::test]
async fn a_full_send_that_fits_beside_the_old_copy_moves_it_to_the_trash() {
    let source = Source::start(Some(BOUND), "snapshot w-1-2 12\n").await;
    source.answer(
        "base=",
        StatusCode::NOT_FOUND,
        "snapshot 11 is not on tank/ployz/data",
    );
    let test = test_dir();
    let (socket, server) = puller(&test, &["root", "mirror", "mirror-fs"], source.port);
    set_snapshots(&test, SLOT_FS, &[("w-1-1", 11)]);
    set_property(&test, SLOT_FS, "ployz:pulled", "11");
    set_property(
        &test,
        "tank/ployz-mirror/data",
        "refquota",
        &(1u64 << 30).to_string(),
    );
    set_property(&test, SLOT_FS, "used", &(3u64 << 29).to_string());
    set_property(&test, SLOT_FS, "usedbydataset", &(1u64 << 29).to_string());
    super::trash_tests::pool_using(&test, 3 << 29);

    post(&socket, "/Volume.Copy.Pull", pull("w-1-2")).await;
    let copy = landed(&socket, "w-1-2").await;

    assert_eq!(
        copy.pointer("/Ok/newest/guid"),
        Some(&json!("12")),
        "{copy}"
    );
    let old = trashed_one(&test, "copy");
    assert_eq!(snapshot_names(&test, &old), ["w-1-1"]);
    server.abort();
}

/// A departure parked this Machine's root here, with writes no other Machine has. A Move
/// back from the Writer a Restore made elsewhere pulls onto it, and that Writer never
/// held the departure snapshot, so the incremental finds no base.
#[tokio::test]
async fn a_pull_keeps_an_old_copy_written_here_that_the_writer_cannot_send_onto() {
    let source = Source::start(Some(BOUND), "snapshot w-6-1 12\n").await;
    source.answer(
        "base=",
        StatusCode::NOT_FOUND,
        "snapshot 11 is not on tank/ployz/data",
    );
    let test = test_dir();
    let (socket, server) = puller(&test, &["root", "mirror", "mirror-fs"], source.port);
    set_snapshots(&test, SLOT_FS, &[("dep-1700000000", 11)]);
    set_property(&test, SLOT, "ployz:role", "old_copy");

    post(&socket, "/Volume.Copy.Pull", pull("w-6-1")).await;
    let copy = landed(&socket, "w-6-1").await;
    assert!(
        copy.pointer("/Ok/pull/failure")
            .is_some_and(|failure| !failure.is_null()),
        "{copy}"
    );
    assert_eq!(snapshot_names(&test, SLOT_FS), ["dep-1700000000"]);
    assert!(
        !commands(&test).contains("destroy -r"),
        "{}",
        commands(&test)
    );
    assert_eq!(
        source.requests(),
        [
            "/volume-bound/data",
            "/volume-send/data?target=w-6-1&base=11",
        ]
    );
    assert_eq!(
        slot_roles(&socket).await,
        (json!("old_copy"), json!("old_copy")),
        "the refused pull left the parked copy a mirror, which mirror rm --if-old-copy refuses and the mirror sync refreshes"
    );
    assert_eq!(
        copy.pointer("/Ok/written_here"),
        Some(&json!(true)),
        "{copy}"
    );

    // A `ployz volume sync --full` forgets the mirror first; the parked copy refuses it.
    let full = mirror_expect(&copy);
    assert_eq!(
        set_forget(&socket, &full, false).await,
        json!({"Planned": "Refuse(WrittenHere)"})
    );
    assert_eq!(snapshot_names(&test, SLOT_FS), ["dep-1700000000"]);
    assert!(
        set_forget(&socket, &full, true).await.get("Ok").is_some(),
        "mirror rm deletes it"
    );
    assert!(!test.0.join("mirror-fs").exists());
    server.abort();
}

/// A daemon that stopped between landing a pull and marking it leaves the target its slot's
/// newest snapshot, unmarked. The resend proves the writer sends that snapshot as the slot's
/// guid and marks it, so a later pull whose base the writer pruned starts over from a full
/// send instead of keeping the slot forever.
#[tokio::test]
async fn a_resend_marks_a_landed_pull_its_writer_proves() {
    let source = Source::start(Some(BOUND), "snapshot w-1-2 12\n").await;
    let test = test_dir();
    let (socket, server) = puller(&test, &["root", "mirror", "mirror-fs"], source.port);
    set_snapshots(&test, SLOT_FS, &[("w-1-2", 12), ("w-1-1", 11)]);
    set_property(&test, SLOT_FS, "ployz:pulled", "11");
    set_property(&test, SLOT, "ployz:pull", "w-1-2");

    post(&socket, "/Volume.Copy.Pull", pull("w-1-2")).await;
    source.answer("target=w-1-3", StatusCode::OK, "snapshot w-1-3 13\n");
    source.answer(
        "base=",
        StatusCode::NOT_FOUND,
        "snapshot 12 is not on tank/ployz/data",
    );
    let copy = finished(&socket, "w-1-3").await;
    assert_eq!(
        copy.pointer("/Ok/newest/guid"),
        Some(&json!("13")),
        "{copy}"
    );
    assert_eq!(copy.pointer("/Ok/written_here"), None, "{copy}");
    server.abort();
}

/// The same resend from a writer that sends the target as another snapshot proves
/// nothing, so the slot stays unmarked and a departure keeps it.
#[tokio::test]
async fn a_resend_leaves_a_landed_pull_unmarked_when_its_writer_sends_another_snapshot() {
    let source = Source::start(Some(BOUND), "snapshot w-1-2 99\n").await;
    let test = test_dir();
    let (socket, server) = puller(&test, &["root", "mirror", "mirror-fs"], source.port);
    set_snapshots(&test, SLOT_FS, &[("w-1-2", 12), ("w-1-1", 11)]);
    set_property(&test, SLOT_FS, "ployz:pulled", "11");
    set_property(&test, SLOT, "ployz:pull", "w-1-2");

    let reply = post(&socket, "/Volume.Copy.Pull", pull("w-1-2")).await;
    assert_eq!(
        reply.pointer("/Ok/written_here"),
        Some(&json!(true)),
        "{reply}"
    );
    assert_eq!(
        property(&test, SLOT_FS, "ployz:pulled").as_deref(),
        Some("11")
    );
    let reply = post(&socket, "/Storage.Demote", json!(null)).await;
    assert_eq!(
        reply,
        json!({"Ok": {"demoted": [], "stuck": [], "failed": []}})
    );
    assert!(test.0.join("mirror-fs").exists());
    server.abort();
}

/// The same resend while the writer can't answer proves nothing and refutes nothing, so
/// it answers the pull failed and keeps `ployz:pull`, and a later resend marks the slot.
#[tokio::test]
async fn a_resend_whose_writer_does_not_answer_keeps_its_landed_pull_to_prove_later() {
    let source = Source::start(Some(BOUND), "snapshot w-1-2 12\n").await;
    source.answer(
        "target=w-1-2",
        StatusCode::SERVICE_UNAVAILABLE,
        "the writer is not reachable",
    );
    let test = test_dir();
    let (socket, server) = puller(&test, &["root", "mirror", "mirror-fs"], source.port);
    set_snapshots(&test, SLOT_FS, &[("w-1-2", 12), ("w-1-1", 11)]);
    set_property(&test, SLOT_FS, "ployz:pulled", "11");
    set_property(&test, SLOT, "ployz:pull", "w-1-2");

    let reply = post(&socket, "/Volume.Copy.Pull", pull("w-1-2")).await;
    assert!(
        reply
            .pointer("/Ok/pull/failure")
            .is_some_and(|failure| !failure.is_null()),
        "{reply}"
    );
    assert_eq!(
        property(&test, SLOT, "ployz:pull").as_deref(),
        Some("w-1-2")
    );

    source.answer("target=w-1-2", StatusCode::OK, "snapshot w-1-2 12\n");
    let reply = post(&socket, "/Volume.Copy.Pull", pull("w-1-2")).await;
    assert_eq!(reply.pointer("/Ok/pull"), Some(&json!(null)), "{reply}");
    assert_eq!(reply.pointer("/Ok/written_here"), None, "{reply}");
    server.abort();
}

#[tokio::test]
async fn a_pull_whose_token_the_writer_cannot_send_starts_over_from_a_full_send() {
    let source = Source::start(Some(BOUND), "snapshot w-1-2 12\n").await;
    source.answer(
        "token=",
        StatusCode::NOT_FOUND,
        "resume token cannot be sent from tank/ployz/data: incremental source no longer exists",
    );
    let test = test_dir();
    let (socket, server) = puller(&test, &["root", "mirror", "mirror-fs"], source.port);
    set_snapshots(&test, SLOT_FS, &[("w-1-1", 11)]);
    set_property(&test, SLOT_FS, "ployz:pulled", "11");
    set_property(&test, SLOT_FS, "receive_resume_token", "token-1");

    post(&socket, "/Volume.Copy.Pull", pull("w-1-2")).await;
    let copy = landed(&socket, "w-1-2").await;
    assert_eq!(
        copy.pointer("/Ok/newest/guid"),
        Some(&json!("12")),
        "{copy}"
    );
    let commands = commands(&test);
    assert!(commands.contains("zfs receive -A tank/ployz-mirror/data/fs"));
    let old = trashed_one(&test, "copy");
    assert_eq!(snapshot_names(&test, &old), ["w-1-1"]);
    assert_eq!(
        source.requests(),
        [
            "/volume-bound/data",
            "/volume-send/data?target=w-1-2&token=token-1",
            "/volume-send/data?target=w-1-2",
        ]
    );
    server.abort();
}

#[tokio::test]
async fn a_pull_resent_with_its_first_expect_continues_a_full_send_that_emptied_the_slot() {
    let source = Source::start(Some(BOUND), "").await;
    source.hold("target=w-1-2", "snapshot w-1-2 12\n");
    source.answer(
        "base=",
        StatusCode::NOT_FOUND,
        "snapshot 11 is not on tank/ployz/data",
    );
    let test = test_dir();
    let (socket, server) = puller(&test, &["root", "mirror", "mirror-fs"], source.port);
    set_snapshots(&test, SLOT_FS, &[("w-1-1", 11)]);
    set_property(&test, SLOT_FS, "ployz:pulled", "11");
    let machine = Machine { test, socket };
    let expect = mirror_expect(&machine.copy().await);

    machine.call("/Volume.Copy.Pull", pull("w-1-2")).await;
    // The fake logs a command before it runs it, so wait on the entry itself.
    eventually("the old copy's move to the Trash", || {
        !trashed(&machine.test).is_empty()
    })
    .await;
    let copy = machine.copy().await;
    assert_eq!(copy.pointer("/Ok/newest"), Some(&Value::Null), "{copy}");

    let reply = set_mirror(&machine, &expect, "w-1-2").await;
    assert_eq!(
        reply.pointer("/Ok/pull/target"),
        Some(&json!("w-1-2")),
        "{reply}"
    );
    source.release();
    let copy = landed(&machine.socket, "w-1-2").await;
    assert_eq!(
        copy.pointer("/Ok/newest/guid"),
        Some(&json!("12")),
        "{copy}"
    );
    finished(&machine.socket, "w-1-2").await;
    server.abort();
}

#[tokio::test]
async fn a_pull_whose_target_the_writer_lacks_keeps_the_slot_copy() {
    let source = Source::start(Some(BOUND), "").await;
    source.answer(
        "",
        StatusCode::NOT_FOUND,
        "no snapshot w-1-2 on tank/ployz/data",
    );
    let test = test_dir();
    let (socket, server) = puller(&test, &["root", "mirror", "mirror-fs"], source.port);
    set_snapshots(&test, SLOT_FS, &[("w-1-1", 11)]);

    post(&socket, "/Volume.Copy.Pull", pull("w-1-2")).await;
    let copy = landed(&socket, "w-1-2").await;
    assert!(
        copy.pointer("/Ok/pull/failure")
            .is_some_and(|failure| !failure.is_null()),
        "{copy}"
    );
    assert_eq!(
        copy.pointer("/Ok/newest/guid"),
        Some(&json!("11")),
        "{copy}"
    );
    assert_eq!(snapshot_names(&test, SLOT_FS), ["w-1-1"]);
    assert!(
        !commands(&test).contains("destroy -r"),
        "{}",
        commands(&test)
    );
    server.abort();
}

#[tokio::test]
async fn a_pull_whose_token_the_writer_lost_after_a_first_receive_broke_lands_in_one_pull() {
    let source = Source::start(Some(BOUND), "break\n").await;
    let test = test_dir();
    let (socket, server) = puller(&test, &["root"], source.port);

    post(&socket, "/Volume.Copy.Pull", pull("w-1-1")).await;
    let copy = landed(&socket, "w-1-1").await;
    assert_eq!(
        copy.pointer("/Ok/resume_token"),
        Some(&json!("token-1")),
        "{copy}"
    );

    source.answer("target=w-1-1", StatusCode::OK, "snapshot w-1-1 77\n");
    source.answer("token=", StatusCode::NOT_FOUND, "token-1 is not resumable");
    post(&socket, "/Volume.Copy.Pull", pull("w-1-1")).await;
    post(&socket, "/Volume.Copy.Pull", pull("w-1-1")).await;
    let copy = landed(&socket, "w-1-1").await;
    assert_eq!(
        copy.pointer("/Ok/newest/guid"),
        Some(&json!("77")),
        "{copy}"
    );
    assert_eq!(
        source.requests().get(3..),
        Some(
            &[
                "/volume-send/data?target=w-1-1&token=token-1".to_owned(),
                "/volume-send/data?target=w-1-1".to_owned(),
            ][..]
        )
    );
    server.abort();
}

#[tokio::test]
async fn a_resume_the_writer_fails_never_prints_its_token() {
    let source = Source::start(Some(BOUND), "break\n").await;
    let test = test_dir();
    let (socket, server) = puller(&test, &["root"], source.port);

    post(&socket, "/Volume.Copy.Pull", pull("w-1-1")).await;
    let copy = landed(&socket, "w-1-1").await;
    assert_eq!(copy.pointer("/Ok/resume_token"), Some(&json!("token-1")));
    let broke = failed(&socket).await;
    assert!(broke.contains("zfs send -t …"), "{broke}");
    assert!(!broke.contains("token-1"), "{broke}");

    source.answer("token=", StatusCode::INTERNAL_SERVER_ERROR, "boom");
    post(&socket, "/Volume.Copy.Pull", pull("w-1-1")).await;
    post(&socket, "/Volume.Copy.Pull", pull("w-1-1")).await;
    let failure = poll(async || {
        let failure = failed(&socket).await;
        failure.contains("500").then_some(failure)
    })
    .await
    .expect("the resume never failed on the writer's 500");
    assert!(!failure.contains("token-1"), "{failure}");
    assert!(failure.contains("target=w-1-1&token=…"), "{failure}");
    server.abort();
}

#[tokio::test]
async fn a_pull_for_another_target_while_a_receive_runs_refuses_busy_and_keeps_the_label() {
    let source = Source::start(Some(BOUND), "snapshot w-1-1 77\n").await;
    let test = test_dir();
    let (socket, server) = puller(&test, &["root"], source.port);
    fs::create_dir_all(test.0.join("props")).unwrap();
    fs::write(test.0.join("props/stall-read"), "").unwrap();

    let reply = post(&socket, "/Volume.Copy.Pull", pull("w-1-1")).await;
    assert_eq!(
        reply.pointer("/Ok/pull/target"),
        Some(&json!("w-1-1")),
        "{reply}"
    );
    receive_ready(&test).await;
    let before = commands(&test);

    let reply = post(&socket, "/Volume.Copy.Pull", pull("w-1-2")).await;
    assert_eq!(reason(&reply), "busy", "{reply}");
    assert_eq!(
        property(&test, SLOT, "ployz:pull").as_deref(),
        Some("w-1-1")
    );
    assert!(effects(&commands(&test)[before.len()..]).is_empty());

    let reply = post(&socket, "/Volume.Copy.Pull", pull("w-1-1")).await;
    assert_eq!(
        reply.pointer("/Ok/pull/target"),
        Some(&json!("w-1-1")),
        "{reply}"
    );
    server.abort();
}

#[tokio::test]
async fn departure_during_a_receive_stops_it_and_destroys_the_mirror() {
    let source = Source::start(Some(BOUND), "snapshot w-1-1 77\n").await;
    let test = test_dir();
    let (socket, server) = puller(&test, &["root"], source.port);
    fs::create_dir_all(test.0.join("props")).unwrap();
    fs::write(test.0.join("props/stall-read"), "").unwrap();
    post(&socket, "/Volume.Copy.Pull", pull("w-1-1")).await;
    let pid = receive_ready(&test).await;

    let reply = post(&socket, "/Storage.Demote", json!(null)).await;
    assert_eq!(
        reply,
        json!({"Ok": {"demoted": ["data"], "stuck": [], "failed": []}})
    );
    assert!(!Path::new(&format!("/proc/{pid}")).exists());
    let copy = post(&socket, "/Volume.Copy.Inspect", json!({"name": "data"})).await;
    assert_eq!(copy, json!({"Ok": null}));
    assert!(!test.0.join("mirror").exists());
    server.abort();
}

#[tokio::test]
async fn a_seal_during_a_receive_keeps_the_mirror_without_reporting_a_failure() {
    let source = Source::start(Some(BOUND), "snapshot w-1-1 77\n").await;
    let test = test_dir();
    let (socket, server) = puller(&test, &["root"], source.port);
    fs::create_dir_all(test.0.join("props")).unwrap();
    fs::write(test.0.join("props/stall-read"), "").unwrap();
    post(&socket, "/Volume.Copy.Pull", pull("w-1-1")).await;
    receive_ready(&test).await;

    let reply = post(&socket, "/Storage.Seal", json!(null)).await;
    assert_eq!(
        reply,
        json!({"Ok": {"demoted": [], "stuck": [], "failed": []}})
    );
    let copy = post(&socket, "/Volume.Copy.Inspect", json!({"name": "data"})).await;
    assert_eq!(
        copy.pointer("/Ok/pull/target"),
        Some(&json!("w-1-1")),
        "{copy}"
    );
    assert_eq!(
        copy.pointer("/Ok/pull/failure"),
        Some(&json!(null)),
        "{copy}"
    );
    server.abort();
}

/// A same-target pull resent after a Seal stopped its receive resumes it, with no stop
/// to answer first.
#[tokio::test]
async fn a_pull_resent_after_a_seal_stopped_its_receive_resumes_it() {
    let source = Source::start(Some(BOUND), "snapshot w-1-1 77\n").await;
    let test = test_dir();
    let (socket, server) = puller(&test, &["root"], source.port);
    fs::create_dir_all(test.0.join("props")).unwrap();
    fs::write(test.0.join("props/stall-read"), "").unwrap();
    post(&socket, "/Volume.Copy.Pull", pull("w-1-1")).await;
    receive_ready(&test).await;
    let seal = post(&socket, "/Storage.Seal", json!(null)).await;
    assert_eq!(
        seal,
        json!({"Ok": {"demoted": [], "stuck": [], "failed": []}})
    );

    fs::remove_file(test.0.join("props/stall-read")).unwrap();
    let reply = post(&socket, "/Volume.Copy.Pull", pull("w-1-1")).await;
    assert_eq!(
        reply.pointer("/Ok/pull/failure"),
        Some(&json!(null)),
        "{reply}"
    );
    let copy = landed(&socket, "w-1-1").await;
    assert_eq!(
        copy.pointer("/Ok/newest/name"),
        Some(&json!("w-1-1")),
        "{copy}"
    );
    server.abort();
}

/// A Demote that cannot destroy a mirror leaves its stopped receive registered on a
/// Machine whose Leave then fails, and Inspect there reports no failure for it.
#[tokio::test]
async fn a_demote_that_cannot_destroy_a_mirror_reports_no_failure_for_its_stopped_receive() {
    let source = Source::start(Some(BOUND), "snapshot w-1-1 77\n").await;
    let test = test_dir();
    let (socket, server) = puller(&test, &["root"], source.port);
    fs::create_dir_all(test.0.join("props")).unwrap();
    fs::write(test.0.join("props/stall-read"), "").unwrap();
    post(&socket, "/Volume.Copy.Pull", pull("w-1-1")).await;
    receive_ready(&test).await;
    fs::write(
        test.0.join("props/fail-command"),
        format!("destroy -r {SLOT}"),
    )
    .unwrap();

    let reply = post(&socket, "/Storage.Demote", json!(null)).await;
    assert_eq!(reply.pointer("/Ok/demoted"), Some(&json!([])), "{reply}");
    assert_eq!(
        reply.pointer("/Ok/failed/0/name"),
        Some(&json!("data")),
        "{reply}"
    );
    let copy = post(&socket, "/Volume.Copy.Inspect", json!({"name": "data"})).await;
    assert_eq!(
        copy.pointer("/Ok/pull/target"),
        Some(&json!("w-1-1")),
        "{copy}"
    );
    assert_eq!(
        copy.pointer("/Ok/pull/failure"),
        Some(&json!(null)),
        "{copy}"
    );
    server.abort();
}

pub(super) async fn poll<T>(mut probe: impl AsyncFnMut() -> Option<T>) -> Option<T> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        match tokio::time::timeout_at(deadline, probe()).await {
            Ok(Some(value)) => return Some(value),
            Err(_) => return None,
            Ok(None) if tokio::time::Instant::now() >= deadline => return None,
            Ok(None) => {}
        }
        // real-wait: fake ZFS runs as real child processes behind the plugin's unix socket,
        // and neither signals when the state a test waits on lands.
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

pub(super) async fn eventually(what: &str, mut done: impl FnMut() -> bool) {
    if poll(async || done().then_some(())).await.is_none() {
        panic!("{what} never happened");
    }
}

pub(super) async fn let_requests_act(long: Duration) {
    // real-wait: a request's progress through the plugin and fake ZFS emits no event.
    tokio::time::sleep(long).await;
}

/// Waits until the fake receive has made its dataset and set its properties, as a
/// receive does before it reads any data, and answers its pid.
pub(super) async fn receive_ready(test: &TestDir) -> String {
    let ready = test.0.join("props/receive-ready");
    eventually("the receive's dataset", || ready.exists()).await;
    pid_in(&ready)
}

/// Waits for the fake receive to start, and answers its pid.
async fn receive_pid(test: &TestDir) -> String {
    let pid = test.0.join("props/receive-pid");
    eventually("the receive's start", || pid.exists()).await;
    pid_in(&pid)
}

/// The pid the fake receive wrote to `file`, which it writes in one rename. An empty
/// one would name `/proc/` itself, which always exists.
fn pid_in(file: &Path) -> String {
    let pid = fs::read_to_string(file).unwrap().trim().to_owned();
    assert!(
        pid.parse::<u32>().is_ok(),
        "{} holds no pid: {pid:?}",
        file.display()
    );
    pid
}

#[tokio::test]
async fn departure_stops_a_pull_into_a_slot_it_keeps() {
    for (mark, value) in [("ployz:cut", "on"), ("ployz:epoch", "3")] {
        let source = Source::start(Some(BOUND), "snapshot w-1-2 12\n").await;
        let test = test_dir();
        let (socket, server, receives) = puller_with_receives(
            &test,
            &["root", "mirror", "mirror-fs"],
            source.port,
            Duration::from_secs(60),
        );
        set_snapshots(&test, SLOT_FS, &[("w-1-1", 11)]);
        set_property(&test, SLOT_FS, mark, value);
        fs::write(test.0.join("props/stall-read"), "").unwrap();
        post(&socket, "/Volume.Copy.Pull", pull("w-1-2")).await;
        receive_pid(&test).await;
        let scan = "list -Hp -o name,refquota,used,usedbydataset,referenced,mountpoint,mounted,readonly -r tank";
        // The pull ran this scan before it answered, so only a stall proves the departure's.
        let stalled = test.0.join("props/stalled");
        let _ = fs::remove_file(&stalled);
        fs::write(test.0.join("props/stall-command"), scan).unwrap();

        let departure = tokio::spawn({
            let socket = socket.clone();
            async move { post(&socket, "/Storage.Demote", json!(null)).await }
        });
        eventually(&format!("{mark}: the departure's scan"), || {
            fs::read_to_string(&stalled).is_ok_and(|line| line.trim() == scan)
        })
        .await;
        // A receive still running at the scan lands now, and its task marks the pull
        // before the departure goes on, so stopping it can no longer beat that mark.
        fs::remove_file(test.0.join("props/stall-read")).unwrap();
        let name: VolumeName = "data".parse().unwrap();
        eventually(&format!("{mark}: the receive task's finish"), || {
            !receives.status(&name).busy()
        })
        .await;
        fs::remove_file(test.0.join("props/stall-command")).unwrap();
        let reply = departure.await.unwrap();
        assert_eq!(
            reply,
            json!({"Ok": {"demoted": [], "stuck": [], "failed": []}}),
            "{mark}"
        );
        assert!(test.0.join("mirror-fs").exists(), "{mark}");
        assert_eq!(property(&test, SLOT_FS, mark).as_deref(), Some(value));
        server.abort();
    }
}

#[tokio::test]
async fn a_landed_pull_drops_the_writer_marks_so_the_departure_destroys_the_mirror() {
    for (mark, value) in [
        ("ployz:cut", "on"),
        ("ployz:epoch", "3"),
        ("ployz:promote", "on"),
        ("ployz:seed", "11"),
    ] {
        let source = Source::start(Some(BOUND), "snapshot w-1-2 12\n").await;
        let test = test_dir();
        let (socket, server) = puller(&test, &["root", "mirror", "mirror-fs"], source.port);
        set_snapshots(&test, SLOT_FS, &[("w-1-1", 11)]);
        set_property(&test, SLOT_FS, mark, value);

        post(&socket, "/Volume.Copy.Pull", pull("w-1-2")).await;
        finished(&socket, "w-1-2").await;
        assert_eq!(property(&test, SLOT_FS, mark), None, "{mark}");
        assert_eq!(
            property(&test, SLOT_FS, "ployz:pulled").as_deref(),
            Some("12"),
            "{mark}"
        );

        let reply = post(&socket, "/Storage.Demote", json!(null)).await;
        assert_eq!(
            reply,
            json!({"Ok": {"demoted": ["data"], "stuck": [], "failed": []}}),
            "{mark}"
        );
        assert!(!test.0.join("mirror").exists(), "{mark}");
        server.abort();
    }
}

#[tokio::test]
async fn a_pull_of_the_slots_newest_keeps_its_cut() {
    let source = Source::start(Some(BOUND), "snapshot w-1-1 11\n").await;
    let test = test_dir();
    let (socket, server) = puller(&test, &["root", "mirror", "mirror-fs"], source.port);
    set_snapshots(&test, SLOT_FS, &[("w-1-1", 11)]);
    set_property(&test, SLOT_FS, "ployz:cut", "on");

    finished(&socket, "w-1-1").await;
    assert_eq!(
        property(&test, SLOT_FS, "ployz:cut").as_deref(),
        Some("on"),
        "nothing newer landed, so the cut may still be the only copy"
    );
    let reply = post(&socket, "/Storage.Demote", json!(null)).await;
    assert_eq!(
        reply,
        json!({"Ok": {"demoted": [], "stuck": [], "failed": []}})
    );
    assert!(test.0.join("mirror-fs").exists());
    server.abort();
}

/// The state a pull leaves when the daemon stops between landing the target and the
/// resend that settles it, on a slot whose own past left a mark: the slot's parent still
/// names the pull. A release before the pulled mark leaves a slot its newest point never
/// marked, which a cut's same-newest resend leaves too.
fn landed_before_a_restart(test: &TestDir, mark: &str, value: &str) {
    set_snapshots(test, SLOT_FS, &[("w-1-2", 12)]);
    set_property(test, SLOT, "ployz:pull", "w-1-2");
    set_property(test, SLOT_FS, mark, value);
}

/// The resend's writer can't be reached, so nothing proves the slot's newest arrived from
/// it: the slot keeps its marks and its pull, unmarked, and a departure keeps it.
#[tokio::test]
async fn a_resend_of_the_slots_newest_its_writer_cannot_answer_keeps_its_marks() {
    for (mark, value) in [("ployz:cut", "on"), ("ployz:epoch", "3")] {
        let test = test_dir();
        let (socket, server) = puller(&test, &["root", "mirror", "mirror-fs"], 1);
        landed_before_a_restart(&test, mark, value);

        let reply = post(&socket, "/Volume.Copy.Pull", pull("w-1-2")).await;
        assert_eq!(
            reply.pointer("/Ok/pull/target"),
            Some(&json!("w-1-2")),
            "{reply}"
        );
        assert_eq!(property(&test, SLOT_FS, mark).as_deref(), Some(value));
        assert_eq!(property(&test, SLOT_FS, "ployz:pulled"), None, "{mark}");
        let reply = post(&socket, "/Storage.Demote", json!(null)).await;
        assert_eq!(
            reply,
            json!({"Ok": {"demoted": [], "stuck": [], "failed": []}}),
            "{mark}"
        );
        assert!(test.0.join("mirror-fs").exists(), "{mark}");
        server.abort();
    }
}

#[tokio::test]
async fn a_pull_stopped_over_a_marked_slot_leaves_it_kept() {
    for (mark, value) in [("ployz:cut", "on"), ("ployz:epoch", "3")] {
        let source = Source::start(Some(BOUND), "snapshot w-1-3 13\n").await;
        let test = test_dir();
        let (socket, server) = puller(&test, &["root", "mirror", "mirror-fs"], source.port);
        landed_before_a_restart(&test, mark, value);
        fs::write(test.0.join("props/stall-read"), "").unwrap();
        post(&socket, "/Volume.Copy.Pull", pull("w-1-3")).await;
        let pid = receive_pid(&test).await;

        let reply = post(&socket, "/Storage.Demote", json!(null)).await;
        assert_eq!(
            reply,
            json!({"Ok": {"demoted": [], "stuck": [], "failed": []}}),
            "{mark}"
        );
        assert!(
            !Path::new(&format!("/proc/{pid}")).exists(),
            "{mark}: the receive still runs"
        );
        assert!(test.0.join("mirror-fs").exists(), "{mark}");
        assert_eq!(property(&test, SLOT_FS, "ployz:pulled"), None, "{mark}");
        server.abort();
    }
}

#[tokio::test]
async fn a_pull_whose_mark_cleanup_fails_leaves_a_slot_the_departure_keeps() {
    for (mark, value) in [("ployz:cut", "on"), ("ployz:epoch", "3")] {
        let source = Source::start(Some(BOUND), "snapshot w-1-2 12\n").await;
        let test = test_dir();
        let (socket, server) = puller(&test, &["root", "mirror", "mirror-fs"], source.port);
        set_snapshots(&test, SLOT_FS, &[("w-1-1", 11)]);
        set_property(&test, SLOT_FS, mark, value);
        fs::write(test.0.join("inherit-fails"), "").unwrap();

        post(&socket, "/Volume.Copy.Pull", pull("w-1-2")).await;
        let copy = landed(&socket, "w-1-2").await;
        assert_eq!(
            copy.pointer("/Ok/newest/name"),
            Some(&json!("w-1-2")),
            "{copy}"
        );
        post(&socket, "/Volume.Copy.Pull", pull("w-1-2")).await;
        assert_eq!(property(&test, SLOT_FS, "ployz:pulled"), None, "{mark}");

        let reply = post(&socket, "/Storage.Demote", json!(null)).await;
        assert_eq!(
            reply,
            json!({"Ok": {"demoted": [], "stuck": [], "failed": []}}),
            "{mark}"
        );
        assert!(test.0.join("mirror-fs").exists(), "{mark}");
        server.abort();
    }
}

/// The epoch a promote sets describes the slot's newest point, so a promote stopped before
/// its rename leaves a slot the departure keeps, pulled or not.
#[tokio::test]
async fn departure_keeps_a_pulled_slot_whose_promote_stopped_before_the_rename() {
    let test = test_dir();
    let (socket, server) = puller(&test, &["root", "mirror", "mirror-fs"], granting());
    set_snapshots(&test, SLOT_FS, &[("w-1-2", 12)]);
    set_property(&test, SLOT, "ployz:pull", "w-1-2");
    set_property(&test, SLOT_FS, "ployz:pulled", "12");
    pulled_from_here(&test);
    fs::write(
        test.0.join("props/fail-command"),
        "rename tank/ployz-mirror/data/fs tank/ployz/data",
    )
    .unwrap();

    let reply = post(
        &socket,
        "/Volume.Copy.Writer",
        json!({"name": "data", "at": "12", "epoch": 4}),
    )
    .await;
    assert!(reply.get("Err").is_some(), "{reply}");
    assert_eq!(property(&test, SLOT_FS, "ployz:pulled"), None);
    assert_eq!(
        property(&test, SLOT_FS, "ployz:epoch").as_deref(),
        Some("4")
    );
    let reply = post(&socket, "/Storage.Demote", json!(null)).await;
    assert_eq!(
        reply,
        json!({"Ok": {"demoted": [], "stuck": [], "failed": []}})
    );
    assert!(test.0.join("mirror-fs").exists());
    server.abort();
}

/// A pull of the point a cut slot already holds lands nothing, so the slot never records
/// a pull: a daemon stopped partway through must not leave the cut looking pulled.
#[tokio::test]
#[expect(clippy::indexing_slicing, reason = "JSON fixture assertions")]
async fn a_pull_of_a_cut_slots_own_newest_never_records_a_pull() {
    let test = test_dir();
    let (socket, server) = puller(&test, &["root", "mirror", "mirror-fs"], 1);
    set_snapshots(&test, SLOT_FS, &[("w-1-1", 11)]);
    set_property(&test, SLOT_FS, "ployz:cut", "on");
    fs::write(
        test.0.join("props/fail-command"),
        "inherit ployz:pull tank/ployz-mirror/data",
    )
    .unwrap();

    post(&socket, "/Volume.Copy.Pull", pull("w-1-1")).await;
    assert_eq!(property(&test, SLOT, "ployz:pull"), None);
    assert_eq!(
        post(&socket, "/VolumeDriver.Get", json!({"Name": "data"})).await["Err"],
        json!(""),
        "Docker keeps its record for a cut Volume"
    );
    let reply = post(&socket, "/Storage.Demote", json!(null)).await;
    assert_eq!(
        reply,
        json!({"Ok": {"demoted": [], "stuck": [], "failed": []}})
    );
    assert!(test.0.join("mirror-fs").exists());
    server.abort();
}

/// A receive that fails on its own deadline has reaped its child by the time it answers:
/// a `zfs receive` still exiting holds the slot busy for the departure's destroy.
#[tokio::test]
async fn a_receive_that_stalls_answers_only_once_its_child_is_gone() {
    for (marker, stream) in [
        ("stall-exit", "snapshot w-1-1 77\n".to_owned()),
        ("stall-read", "x".repeat(1 << 20)),
    ] {
        // On a loaded host the request itself can stall before any receive starts; that
        // attempt shows nothing about reaping, so it runs again.
        let mut reached = false;
        for _ in 0..5 {
            let source = Source::start(Some(BOUND), &stream).await;
            let test = test_dir();
            fs::write(test.0.join("root"), "").unwrap();
            fs::write(test.0.join("mirror"), "").unwrap();
            fs::create_dir_all(test.0.join("props")).unwrap();
            fs::write(test.0.join("props").join(marker), "").unwrap();
            let (zpool, zfs) = fake_zfs(&test.0, USABLE_POOL);
            // A name no other test's child runs as. A receive killed before it writes its
            // pid never reached `exec sleep`, so it is still found among this process's
            // children by that name.
            let program = format!("zfsstall{}", std::process::id());
            let zfs_named = test.0.join(&program);
            std::os::unix::fs::symlink(&zfs, &zfs_named).unwrap();
            let mut storage = VolumeStorage::with_programs(zpool, zfs_named);
            storage.send_port = source.port;
            storage.receive_stall = Duration::from_millis(200);
            let stream = ployz_core::SendStream {
                name: "data".parse().unwrap(),
                source: ployz_core::SendSource::Full {
                    target: "w-1-1".parse().unwrap(),
                },
            };

            let received = storage
                .receive(
                    ployz_core::ManagementAddress("::1".parse().unwrap()),
                    &stream,
                    ("tank/ployz-mirror/data", SLOT_FS),
                    BOUND,
                    ployz_core::VolumeGen::default(),
                    &Stop::unowned(),
                )
                .await;
            // No await between the answer and the check: a child only killed on drop is
            // still a zombie here, and so still listed in /proc. The pid file may be
            // missing or empty when the stall killed the shell before it wrote it.
            let mut left = children_named(&program);
            left.extend(
                fs::read_to_string(test.0.join("props/receive-pid"))
                    .ok()
                    .and_then(|pid| pid.trim().parse().ok())
                    .filter(|pid| alive(*pid)),
            );
            let Err(failure) = received else {
                panic!("{marker}: a stalled receive succeeded")
            };
            assert!(
                left.is_empty(),
                "{marker}: the receive answered before its child {left:?} was reaped"
            );
            // Only the pump names `zfs receive into`, after the child was spawned.
            if failure.to_string().contains("zfs receive into") {
                reached = true;
                break;
            }
        }
        assert!(
            reached,
            "{marker}: no attempt got as far as starting the receive"
        );
    }
}

/// A child the kill leaves running past its owner, as a `zfs` blocked in the kernel is.
fn slow_child(stop: &Stop) -> (ZfsChild, u32) {
    let mut child = ZfsChild::spawn(Command::new("sleep").arg("1.5"), stop).unwrap();
    child.spare_from_kill();
    let pid = child.id().unwrap();
    (child, pid)
}

/// This process's children, zombies included, whose command is `name`.
fn children_named(name: &str) -> Vec<u32> {
    let parent = std::process::id();
    fs::read_dir("/proc")
        .unwrap()
        .filter_map(|entry| {
            let pid: u32 = entry.ok()?.file_name().to_str()?.parse().ok()?;
            // `pid (comm) state ppid …`, where comm may hold spaces and parentheses.
            let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
            let (head, rest) = stat.rsplit_once(") ")?;
            let ppid: u32 = rest.split_whitespace().nth(1)?.parse().ok()?;
            (head.split_once(" (")?.1 == name && ppid == parent).then_some(pid)
        })
        .collect()
}

fn alive(pid: u32) -> bool {
    Path::new(&format!("/proc/{pid}")).exists()
}

/// The target a receive task a test spawns pulls.
pub(super) fn target() -> ployz_core::SnapshotName {
    "w-1-1".parse().unwrap()
}

/// The mutation a receive starts under, for a test that spawns one without a route.
pub(super) async fn mutation() -> HeldMutation {
    MutationLock::default().lock().await
}

/// Stops every task in `receives` and answers whether `pid` had exited by then.
async fn stopped_after(receives: &Receives, pid: u32) -> bool {
    let stuck = receives.stop_all(Duration::from_secs(5)).await;
    assert!(stuck.is_empty(), "{stuck:?}");
    !alive(pid)
}

#[tokio::test]
async fn a_zfs_child_dropped_without_a_reap_is_killed() {
    let receives = Receives::default();
    let name: VolumeName = "data".parse().unwrap();
    let mut pid = 0;
    receives
        .spawn(&mutation().await, &name, &target(), |stop| {
            let child = ZfsChild::spawn(Command::new("sleep").arg("30"), &stop).unwrap();
            pid = child.id().unwrap();
            async move {
                drop(child);
                Ok(())
            }
        })
        .unwrap();
    assert!(stopped_after(&receives, pid).await);
}

#[tokio::test]
async fn a_receive_task_finishes_only_once_a_dropped_child_exits() {
    let receives = Receives::default();
    let name: VolumeName = "data".parse().unwrap();
    let mut pid = 0;
    receives
        .spawn(&mutation().await, &name, &target(), |stop| {
            let (child, spawned) = slow_child(&stop);
            pid = spawned;
            async move {
                drop(child);
                Ok(())
            }
        })
        .unwrap();
    assert!(
        stopped_after(&receives, pid).await,
        "the task finished before its child exited"
    );
}

/// The shape of the seed's copy (seed.rs `copy_snapshot`): its send is running when the
/// receive fails to spawn.
#[tokio::test]
async fn a_receive_task_whose_second_spawn_fails_finishes_once_the_first_child_exits() {
    let receives = Receives::default();
    let name: VolumeName = "data".parse().unwrap();
    let mut pid = 0;
    receives
        .spawn(&mutation().await, &name, &target(), |stop| {
            let (send, spawned) = slow_child(&stop);
            pid = spawned;
            async move {
                let _send = send;
                let _receive = ZfsChild::spawn(&mut Command::new("/nonexistent/zfs"), &stop)
                    .map_err(|error| format!("could not run zfs receive: {error}"))?;
                Ok(())
            }
        })
        .unwrap();
    assert!(
        stopped_after(&receives, pid).await,
        "the task finished before its send exited"
    );
    assert!(receives.status(&name).failure().is_some());
}

#[tokio::test]
async fn a_receive_task_that_panics_with_a_live_child_finishes_once_it_exits() {
    let receives = Receives::default();
    let name: VolumeName = "data".parse().unwrap();
    let mut pid = 0;
    receives
        .spawn(&mutation().await, &name, &target(), |stop| {
            let (child, spawned) = slow_child(&stop);
            pid = spawned;
            async move {
                let _child = child;
                panic!("the receive task broke");
            }
        })
        .unwrap();
    assert!(
        stopped_after(&receives, pid).await,
        "the task finished before its child exited"
    );
    assert!(
        !receives.status(&name).busy(),
        "a panicked task reads as running"
    );
    assert!(receives.status(&name).failure().is_some());
}

/// A child the kill leaves running until the test removes `gate`, as a `zfs` blocked in
/// the kernel is until the kernel lets it go.
pub(super) fn held_child(stop: &Stop, gate: &Path) -> ZfsChild {
    let mut child = gated_child(stop, gate);
    child.spare_from_kill();
    child
}

/// A child that runs until the test removes `gate` or a kill ends it.
fn gated_child(stop: &Stop, gate: &Path) -> ZfsChild {
    fs::write(gate, "").unwrap();
    ZfsChild::spawn(
        Command::new("sh").args([
            "-c",
            &format!("while [ -e '{}' ]; do sleep 0.01; done", gate.display()),
        ]),
        stop,
    )
    .unwrap()
}

/// A kill the kernel refuses leaves the child running, so the reap must still wait for it:
/// otherwise the task finishes early and the departure judges a slot the child still holds.
#[tokio::test]
async fn a_reap_whose_kill_fails_holds_its_task_until_the_child_exits() {
    let test = test_dir();
    let gate = test.0.join("gate");
    let receives = Receives::default();
    let name: VolumeName = "data".parse().unwrap();
    receives
        .spawn(&mutation().await, &name, &target(), |stop| {
            let mut child = held_child(&stop, &gate);
            child.fail_kill();
            async move {
                child.reap().await;
                Ok(())
            }
        })
        .unwrap();
    assert_eq!(
        receives.stop_all(Duration::from_millis(200)).await,
        ["data"],
        "the departure lost a child whose kill failed"
    );
    fs::remove_file(&gate).unwrap();
    assert!(receives.stop_all(Duration::from_secs(5)).await.is_empty());
    assert!(!receives.status(&name).busy());
}

/// A wait that errors proves no exit, so neither the reap nor the drop may release the
/// task's finish on it: the departure would judge a slot the child may still hold.
#[tokio::test]
async fn a_reap_whose_wait_fails_holds_its_task_until_the_child_exits() {
    let test = test_dir();
    let gate = test.0.join("gate");
    let receives = Receives::default();
    let name: VolumeName = "data".parse().unwrap();
    receives
        .spawn(&mutation().await, &name, &target(), |stop| {
            let mut child = held_child(&stop, &gate);
            child.fail_kill();
            child.fail_wait();
            async move {
                child.reap().await;
                Ok(())
            }
        })
        .unwrap();
    assert_eq!(
        receives.stop_all(Duration::from_millis(200)).await,
        ["data"],
        "the departure lost a child whose wait failed"
    );
    fs::remove_file(&gate).unwrap();
    assert!(receives.stop_all(Duration::from_secs(5)).await.is_empty());
    assert!(!receives.status(&name).busy());
}

#[tokio::test]
async fn a_dropped_child_whose_wait_fails_holds_its_task_until_it_exits() {
    let test = test_dir();
    let gate = test.0.join("gate");
    let receives = Receives::default();
    let name: VolumeName = "data".parse().unwrap();
    receives
        .spawn(&mutation().await, &name, &target(), |stop| {
            let mut child = held_child(&stop, &gate);
            child.fail_wait();
            async move {
                let _child = child;
                Err("the receive task returned early".to_owned())
            }
        })
        .unwrap();
    assert_eq!(
        receives.stop_all(Duration::from_millis(200)).await,
        ["data"],
        "the departure lost a dropped child whose wait failed"
    );
    fs::remove_file(&gate).unwrap();
    assert!(receives.stop_all(Duration::from_secs(5)).await.is_empty());
    assert!(!receives.status(&name).busy());
}

/// A drop kills through the same kill as a reap, so a refused kill is logged and the
/// task's finish waits for the child's own exit.
#[tokio::test]
async fn a_dropped_child_whose_kill_fails_holds_its_task_until_it_exits() {
    let test = test_dir();
    let gate = test.0.join("gate");
    let receives = Receives::default();
    let name: VolumeName = "data".parse().unwrap();
    let capture = Capture::default();
    let _logs = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_writer(capture.clone())
            .with_ansi(false)
            .finish(),
    );
    receives
        .spawn(&mutation().await, &name, &target(), |stop| {
            let mut child = gated_child(&stop, &gate);
            child.fail_kill();
            async move {
                let _child = child;
                Err("the receive task returned early".to_owned())
            }
        })
        .unwrap();
    assert_eq!(
        receives.stop_all(Duration::from_millis(200)).await,
        ["data"],
        "the departure lost a dropped child whose kill failed"
    );
    let journal = String::from_utf8(capture.0.lock().unwrap().clone()).unwrap();
    assert!(
        journal.contains("could not kill a zfs process"),
        "the refused kill went unlogged: {journal}"
    );
    fs::remove_file(&gate).unwrap();
    assert!(receives.stop_all(Duration::from_secs(5)).await.is_empty());
    assert!(!receives.status(&name).busy());
}

#[derive(Clone, Default)]
struct Capture(Arc<StdMutex<Vec<u8>>>);

impl std::io::Write for Capture {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Capture {
    type Writer = Self;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

/// A task of `name` that panics while `gate` holds its child, answered once it panicked
/// and the child is still alive. The test's runtime runs one task at a time, so the panic
/// is recorded by then.
async fn panicked_with_a_held_child(receives: &Receives, name: &VolumeName, gate: &Path) {
    let panicked = Arc::new(AtomicBool::new(false));
    receives
        .spawn(&mutation().await, name, &target(), |stop| {
            let child = held_child(&stop, gate);
            let panicked = Arc::clone(&panicked);
            async move {
                let _child = child;
                panicked.store(true, Ordering::SeqCst);
                panic!("the receive task broke");
            }
        })
        .unwrap();
    for _ in 0..100 {
        if panicked.load(Ordering::SeqCst) {
            assert!(
                receives.status(name).failure().is_none(),
                "a failure was answered while its task's child is alive"
            );
            return;
        }
        tokio::task::yield_now().await;
    }
    panic!("the task never panicked");
}

/// A same-target retry (copy.rs `copy_pull`) answers and forgets a failure only once the
/// Volume reads as not running, so the failed task must read as running until its child
/// has exited.
#[tokio::test]
async fn a_panicked_task_reads_as_running_until_its_child_exits() {
    let test = test_dir();
    let gate = test.0.join("gate");
    let receives = Receives::default();
    let name: VolumeName = "data".parse().unwrap();
    panicked_with_a_held_child(&receives, &name, &gate).await;
    assert!(
        receives.status(&name).busy(),
        "a retry would forget a task whose child is alive"
    );
    fs::remove_file(&gate).unwrap();
    assert!(receives.stop_all(Duration::from_secs(5)).await.is_empty());
    assert!(!receives.status(&name).busy());
    assert!(receives.status(&name).failure().is_some());
}

/// A failure whose task's child is alive is neither answered nor forgotten: the departure
/// must still name that child, and the failure must outlive it.
#[tokio::test]
async fn a_failure_whose_child_is_alive_is_neither_taken_nor_forgotten() {
    let test = test_dir();
    let gate = test.0.join("gate");
    let receives = Receives::default();
    let name: VolumeName = "data".parse().unwrap();
    panicked_with_a_held_child(&receives, &name, &gate).await;
    assert!(matches!(
        receives.take_failure(&name, Some(&target())),
        Err(Busy)
    ));
    receives.forget(&name);
    assert_eq!(
        receives.stop_all(Duration::from_millis(200)).await,
        ["data"],
        "the departure lost a child that still holds the slot"
    );
    fs::remove_file(&gate).unwrap();
    assert!(receives.stop_all(Duration::from_secs(5)).await.is_empty());
    assert_eq!(
        receives
            .take_failure(&name, Some(&target()))
            .unwrap()
            .as_deref(),
        Some("the receive task panicked")
    );
    assert_eq!(receives.status(&name), Status::Idle);
}

/// A receive whose task's child is alive is not replaced, so no second task runs over a
/// slot that child still holds.
#[tokio::test]
async fn a_spawn_over_a_task_whose_child_is_alive_answers_busy() {
    let test = test_dir();
    let gate = test.0.join("gate");
    let receives = Receives::default();
    let name: VolumeName = "data".parse().unwrap();
    panicked_with_a_held_child(&receives, &name, &gate).await;
    let ran = Arc::new(AtomicBool::new(false));
    let spawned = receives.spawn(&mutation().await, &name, &target(), |_stop| {
        ran.store(true, Ordering::SeqCst);
        async { Ok(()) }
    });
    assert!(matches!(spawned, Err(Busy)));
    assert!(!ran.load(Ordering::SeqCst), "a refused spawn ran its work");
    fs::remove_file(&gate).unwrap();
    assert!(receives.stop_all(Duration::from_secs(5)).await.is_empty());
    receives
        .spawn(&mutation().await, &name, &target(), |_stop| async {
            Ok(())
        })
        .unwrap();
    assert!(receives.stop_all(Duration::from_secs(5)).await.is_empty());
    assert_eq!(receives.status(&name), Status::Idle);
}

#[tokio::test]
async fn departure_stops_a_pull_whose_writer_never_answers() {
    let source = Source::start(Some(BOUND), "").await;
    source.silence("/volume-send/");
    let test = test_dir();
    let (socket, server) = puller(&test, &["root"], source.port);
    let reply = post(&socket, "/Volume.Copy.Pull", pull("w-1-1")).await;
    assert_eq!(reply.pointer("/Ok/kind"), Some(&json!("slot")), "{reply}");
    eventually("the writer's send request", || {
        source
            .requests()
            .iter()
            .any(|uri| uri.starts_with("/volume-send/"))
    })
    .await;

    let reply = tokio::time::timeout(
        Duration::from_secs(5),
        post(&socket, "/Storage.Demote", json!(null)),
    )
    .await
    .expect("the departure waits on a writer that never answers");
    assert_eq!(
        reply,
        json!({"Ok": {"demoted": ["data"], "stuck": [], "failed": []}})
    );
    assert!(!test.0.join("mirror").exists());
    server.abort();
}

#[tokio::test]
async fn a_pull_into_a_slot_smaller_than_the_writer_raises_the_slot_to_the_writer_bound() {
    let source = Source::start(Some(2 * BOUND), "snapshot w-1-2 12\n").await;
    let test = test_dir();
    let (socket, server) = puller(&test, &["root", "mirror", "mirror-fs"], source.port);
    set_snapshots(&test, SLOT_FS, &[("w-1-1", 11)]);
    set_property(&test, SLOT, "refquota", &BOUND.to_string());

    post(&socket, "/Volume.Copy.Pull", pull("w-1-2")).await;
    let copy = landed(&socket, "w-1-2").await;
    assert_eq!(
        copy.pointer("/Ok/newest/guid"),
        Some(&json!("12")),
        "{copy}"
    );
    assert_eq!(
        property(&test, SLOT, "refquota").as_deref(),
        Some("2147483648")
    );
    assert!(
        commands(&test).contains("refquota=2147483648 tank/ployz-mirror/data/fs"),
        "{}",
        commands(&test)
    );
    server.abort();
}

#[tokio::test]
async fn a_pull_refuses_a_writer_that_has_no_copy_to_send() {
    let source = Source::start(None, "").await;
    let test = test_dir();
    let (socket, server) = puller(&test, &["root"], source.port);

    let reply = post(&socket, "/Volume.Copy.Pull", pull("w-1-1")).await;
    assert_eq!(reason(&reply), "no_source");
    assert!(effects(&commands(&test)).is_empty());
    server.abort();
}

#[tokio::test]
async fn a_pull_converges_after_a_failure_before_the_receive_starts() {
    let source = Source::start(Some(BOUND), "snapshot w-1-1 77\n").await;
    for step in [
        "create -o canmount=off -o mountpoint=/var/lib/ployz-mirror -o readonly=on tank/ployz-mirror",
        "create -o canmount=off -o readonly=on -o refquota=1073741824 tank/ployz-mirror/data",
        "set ployz:pull=w-1-1 tank/ployz-mirror/data",
    ] {
        let test = test_dir();
        let (socket, server) = puller(&test, &["root"], source.port);
        fs::create_dir_all(test.0.join("props")).unwrap();
        fs::write(test.0.join("props/fail-command"), step).unwrap();
        let failed = post(&socket, "/Volume.Copy.Pull", pull("w-1-1")).await;
        assert!(failed.get("Err").is_some(), "{step}: {failed}");
        assert!(
            !test.0.join("props/fail-command").exists(),
            "{step} never ran"
        );
        let reply = post(&socket, "/Volume.Copy.Pull", pull("w-1-1")).await;
        assert!(reply.get("Ok").is_some(), "{step}: {reply}");
        landed(&socket, "w-1-1").await;
        finished(&socket, "w-1-1").await;
        assert_eq!(
            property(&test, SLOT, "refquota").as_deref(),
            Some("1073741824")
        );
        server.abort();
    }
}

fn poolless(test: &TestDir, port: u16) -> (PathBuf, Server) {
    let socket = test.0.join("plugin.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let mut storage = fake_first_pool(&test.0, 4096);
    storage.send_port = port;
    (socket, tokio::spawn(serve(listener, storage)))
}

#[tokio::test]
async fn a_pull_onto_a_machine_without_a_pool_creates_the_pool_sized_for_the_writer() {
    let source = Source::start(Some(BOUND), "").await;
    source.hold("/volume-send/", "");
    let test = test_dir();
    let (socket, server) = poolless(&test, source.port);

    let reply = post(&socket, "/Volume.Copy.Pull", pull("w-1-1")).await;
    assert_eq!(reply.pointer("/Ok/kind"), Some(&json!("slot")), "{reply}");
    assert_eq!(reply.pointer("/Ok/pull/target"), Some(&json!("w-1-1")));
    let log = commands(&test);
    assert_eq!(log.matches("zpool create").count(), 1, "{log}");
    assert!(log.contains("fallocate -l 1744830464 "), "{log}");
    assert_eq!(
        fs::read_to_string(test.0.join("slot")).unwrap(),
        format!("{BOUND}\n")
    );

    assert_eq!(
        post(&socket, "/Volume.Copy.Pull", pull("w-1-1")).await,
        reply
    );
    assert_eq!(commands(&test).matches("zpool create").count(), 1);
    source.release();
    server.abort();
}

#[tokio::test]
async fn a_pull_that_fails_after_creating_the_first_pool_converges_on_resend() {
    let source = Source::start(Some(BOUND), "").await;
    source.hold("/volume-send/", "");
    let test = test_dir();
    fs::write(test.0.join("fail-slot-once"), "").unwrap();
    let (socket, server) = poolless(&test, source.port);

    let failed = post(&socket, "/Volume.Copy.Pull", pull("w-1-1")).await;
    assert!(failed.get("Err").is_some(), "{failed}");
    assert!(test.0.join("pool").exists());

    let reply = post(&socket, "/Volume.Copy.Pull", pull("w-1-1")).await;
    assert_eq!(reply.pointer("/Ok/kind"), Some(&json!("slot")), "{reply}");
    assert_eq!(commands(&test).matches("zpool create").count(), 1);
    assert!(test.0.join("slot").exists());
    source.release();
    server.abort();
}

#[tokio::test]
async fn a_machine_without_a_pool_has_no_copy_to_inspect_forget_or_destroy() {
    let test = test_dir();
    let (socket, server) = poolless(&test, ployz_core::VOLUME_SEND_PORT);

    for route in [
        "/Volume.Copy.Inspect",
        "/Volume.Copy.Forget",
        "/Volume.Copy.Destroy",
    ] {
        assert_eq!(
            post(&socket, route, json!({"name": "data"})).await,
            json!({"Ok": null}),
            "{route}"
        );
    }
    let writer = json!({"name": "data", "at": "13", "epoch": 2});
    let reply = post(&socket, "/Volume.Copy.Writer", writer).await;
    assert!(reply.get("Err").is_some(), "{reply}");
    let log = commands(&test);
    assert!(!log.contains("zpool create"), "{log}");
    assert!(!log.contains("fallocate"), "{log}");
    server.abort();
}

#[tokio::test]
async fn destroy_drops_the_slot_and_leaves_a_root_alone() {
    let test = test_dir();
    let (socket, server) = slot(&test, &[("w-1-1", 11)]);

    let reply = post(&socket, "/Volume.Copy.Destroy", json!({"name": "data"})).await;
    assert_eq!(reply, json!({"Ok": null}));
    assert!(!test.0.join("mirror").exists());
    assert_eq!(
        post(&socket, "/Volume.Copy.Destroy", json!({"name": "data"})).await,
        reply
    );
    assert!(!commands(&test).contains("zfs destroy"));
    let old = trashed_one(&test, "slot");
    assert_eq!(snapshot_names(&test, &format!("{old}/fs")), ["w-1-1"]);
    server.abort();

    let test = test_dir();
    let (socket, server) = writer(&test, &[]);
    let reply = post(&socket, "/Volume.Copy.Destroy", json!({"name": "data"})).await;
    assert_eq!(reason(&reply), "no_transition");
    assert!(effects(&commands(&test)).is_empty());
    server.abort();
}

#[tokio::test]
async fn destroy_refuses_a_root_without_both_seed_markers() {
    for markers in [&[("ployz:promote", "on")][..], &[("ployz:seed", "77")][..]] {
        let test = test_dir();
        let (socket, server) = writer(&test, &[("w-1-1", 11)]);
        for (property, value) in markers {
            set_property(&test, ROOT, property, value);
        }
        let reply = post(&socket, "/Volume.Copy.Destroy", json!({"name": "data"})).await;
        assert_eq!(reason(&reply), "no_transition", "{markers:?}");
        assert_eq!(
            reply.pointer("/Err/details/copy/seed"),
            Some(&json!(false)),
            "{markers:?}"
        );
        assert!(effects(&commands(&test)).is_empty(), "{markers:?}");
        assert!(test.0.join("volume").exists(), "{markers:?}");
        server.abort();
    }
}

#[tokio::test]
#[expect(clippy::indexing_slicing, reason = "JSON fixture assertions")]
async fn docker_sees_a_cut_root_through_its_slot_until_the_root_is_back() {
    let test = test_dir();
    let (socket, server) = writer(&test, &[("w-1-1", 11)]);
    post(
        &socket,
        "/Volume.Copy.Cut",
        json!({"name": "data", "target": "f-1"}),
    )
    .await;

    assert_eq!(
        post(&socket, "/VolumeDriver.Get", json!({"Name": "data"})).await,
        json!({"Volume": {"Name": "data", "Mountpoint": "", "Status": {"bound_bytes": 1073741824, "used_bytes": 0, "incarnation": "zfs:1:0"}}, "Err": ""})
    );
    let mount = post(
        &socket,
        "/VolumeDriver.Mount",
        json!({"Name": "data", "ID": "c"}),
    )
    .await;
    assert!(
        mount["Err"].as_str().unwrap().contains("Volume data"),
        "{mount}"
    );
    assert_eq!(
        post(&socket, "/VolumeDriver.Remove", json!({"Name": "data"})).await,
        json!({"Err": ""})
    );
    assert!(test.0.join("mirror-fs").exists());
    server.abort();

    let test = test_dir();
    let (socket, server) = slot(&test, &[("w-1-1", 11)]);
    let get = post(&socket, "/VolumeDriver.Get", json!({"Name": "data"})).await;
    assert!(
        get["Err"].as_str().unwrap().contains("does not exist"),
        "{get}"
    );
    server.abort();
}

/// One Machine: its plugin socket and its send server over the same fake ZFS.
pub(super) struct Machine {
    pub(super) test: TestDir,
    pub(super) socket: PathBuf,
}

impl Machine {
    pub(super) async fn call(&self, route: &str, request: Value) -> Value {
        post(&self.socket, route, request).await
    }

    pub(super) async fn copy(&self) -> Value {
        self.call("/Volume.Copy.Inspect", json!({"name": "data"}))
            .await
    }
}

pub(super) fn machine_a() -> MachineId {
    MachineId::parse("a".repeat(32)).unwrap()
}

pub(super) fn machine_b() -> MachineId {
    MachineId::parse("b".repeat(32)).unwrap()
}

/// Two Machines, each pulling from the other's real send server.
pub(super) async fn pair(a_markers: &[&str], b_markers: &[&str]) -> (Machine, Machine) {
    let (a, b, _) = pair_via(a_markers, b_markers, None).await;
    (a, b)
}

/// Two Machines, B asking A on `b_asks` when given, and A's send port.
pub(super) async fn pair_via(
    a_markers: &[&str],
    b_markers: &[&str],
    b_asks: Option<u16>,
) -> (Machine, Machine, u16) {
    let a_listener = TcpListener::bind("[::1]:0").await.unwrap();
    let b_listener = TcpListener::bind("[::1]:0").await.unwrap();
    let a_port = a_listener.local_addr().unwrap().port();
    let b_port = b_listener.local_addr().unwrap().port();
    let mut machines = Vec::new();
    for (markers, listener, peer, asker) in [
        (a_markers, a_listener, b_port, machine_b()),
        (b_markers, b_listener, b_asks.unwrap_or(a_port), machine_a()),
    ] {
        let test = test_dir();
        for marker in markers {
            fs::write(test.0.join(marker), "").unwrap();
        }
        let (zpool, zfs) = fake_zfs(&test.0, USABLE_POOL);
        let socket = test.0.join("plugin.sock");
        let unix = UnixListener::bind(&socket).unwrap();
        let mut storage = VolumeStorage::with_programs(zpool.clone(), zfs.clone());
        storage.send_port = peer;
        storage.receive_stall = Duration::from_secs(60);
        tokio::spawn(serve(unix, storage));
        tokio::spawn(crate::volume_send::serve(
            listener,
            (zfs, zpool),
            socket.clone(),
            SendsToAll(asker),
            CancellationToken::new(),
        ));
        machines.push(Machine { test, socket });
    }
    let b = machines.pop().unwrap();
    let a = machines.pop().unwrap();
    (a, b, a_port)
}

/// One request of the move, addressed to one of the two Machines.
#[derive(Clone, Copy, Debug)]
enum Side {
    A,
    B,
}

async fn send(a: &Machine, b: &Machine, (side, route, request): &(Side, &str, Value)) -> Value {
    let machine = match side {
        Side::A => a,
        Side::B => b,
    };
    machine.call(route, request.clone()).await
}

pub(super) async fn writable_roots(a: &Machine, b: &Machine) -> usize {
    let mut count = 0;
    for machine in [a, b] {
        let copy = machine.copy().await;
        assert!(copy.get("Ok").is_some(), "{copy}");
        if copy.pointer("/Ok/kind") == Some(&json!("root"))
            && copy.pointer("/Ok/readonly") == Some(&json!(false))
        {
            count += 1;
        }
    }
    count
}

pub(super) async fn pull_until_pruned(machine: &Machine, target: &str) {
    let reply = machine.call("/Volume.Copy.Pull", pull(target)).await;
    assert!(reply.get("Ok").is_some(), "{reply}");
    let copy = landed(&machine.socket, target).await;
    assert_eq!(
        copy.pointer("/Ok/newest/name"),
        Some(&json!(target)),
        "{copy}"
    );
    finished(&machine.socket, target).await;
}

#[tokio::test]
async fn a_move_between_two_machines_survives_every_request_arriving_late() {
    let (a, b) = pair(&["root", "volume", "mounted"], &["root"]).await;

    let snapshot = |name: &str| json!({"name": "data", "snapshot": name});
    assert!(
        a.call("/Volume.Copy.Snapshot", snapshot("w-1-1"))
            .await
            .get("Ok")
            .is_some()
    );
    pull_until_pruned(&b, "w-1-1").await;
    assert!(
        a.call("/Volume.Copy.Snapshot", snapshot("w-1-2"))
            .await
            .get("Ok")
            .is_some()
    );
    pull_until_pruned(&b, "w-1-2").await;
    assert_eq!(snapshot_names(&a.test, ROOT), ["w-1-2", "w-1-1"]);
    let cut = a
        .call("/Volume.Copy.Cut", json!({"name": "data", "target": "f-1"}))
        .await;
    assert_eq!(cut.pointer("/Ok/kind"), Some(&json!("slot")), "{cut}");
    pull_until_pruned(&b, "f-1").await;
    let at = guid(&b.copy().await).to_owned();
    let writer = b
        .call(
            "/Volume.Copy.Writer",
            json!({"name": "data", "at": at, "epoch": 1}),
        )
        .await;
    assert_eq!(
        writer.pointer("/Ok/readonly"),
        Some(&json!(false)),
        "{writer}"
    );
    assert_eq!(writer.pointer("/Ok/epoch"), Some(&json!(1)));
    assert_eq!(
        a.call("/Volume.Copy.Destroy", json!({"name": "data"}))
            .await,
        json!({"Ok": null})
    );
    assert_eq!(writable_roots(&a, &b).await, 1);
    assert!(
        commands(&b.test).contains(
            "zfs receive -u -s -o readonly=on -o refquota=1073741824 tank/ployz-mirror/data/fs"
        ),
        "{}",
        commands(&b.test)
    );

    let requests = [
        (Side::A, "/Volume.Copy.Snapshot", snapshot("w-1-1")),
        (Side::B, "/Volume.Copy.Pull", pull("w-1-1")),
        (Side::A, "/Volume.Copy.Snapshot", snapshot("w-1-2")),
        (Side::B, "/Volume.Copy.Pull", pull("w-1-2")),
        (
            Side::A,
            "/Volume.Copy.Cut",
            json!({"name": "data", "target": "f-1"}),
        ),
        (Side::B, "/Volume.Copy.Pull", pull("f-1")),
        (
            Side::B,
            "/Volume.Copy.Writer",
            json!({"name": "data", "at": at, "epoch": 1}),
        ),
        (Side::A, "/Volume.Copy.Destroy", json!({"name": "data"})),
    ];
    let end = (state(&a.test), state(&b.test));
    for request in requests.iter().chain(requests.iter().rev()) {
        let reply = send(&a, &b, request).await;
        assert!(
            reply.get("Ok").is_some() || reply.pointer("/Err/details/reason").is_some(),
            "{} {:?}: {reply}",
            request.1,
            request.2
        );
        assert_eq!(
            writable_roots(&a, &b).await,
            1,
            "after {} {:?}",
            request.1,
            request.2
        );
        assert_eq!(
            (state(&a.test), state(&b.test)),
            end,
            "after {} {:?}",
            request.1,
            request.2
        );
    }
}

#[tokio::test]
#[expect(clippy::indexing_slicing, reason = "JSON fixture assertions")]
async fn an_undone_cut_restores_the_writer_and_refuses_to_cut_at_a_stale_target() {
    let (a, b) = pair(&["root", "volume", "mounted"], &["root"]).await;

    assert!(
        a.call(
            "/Volume.Copy.Snapshot",
            json!({"name": "data", "snapshot": "w-1-1"})
        )
        .await
        .get("Ok")
        .is_some()
    );
    pull_until_pruned(&b, "w-1-1").await;
    let cut = a
        .call("/Volume.Copy.Cut", json!({"name": "data", "target": "f-1"}))
        .await;
    let at = guid(&cut).to_owned();
    let forget = json!({"name": "data"});
    assert_eq!(
        b.call("/Volume.Copy.Destroy", forget.clone()).await,
        json!({"Ok": null})
    );
    let undo = json!({"name": "data", "at": at, "epoch": 1});
    let restored = a.call("/Volume.Copy.Writer", undo.clone()).await;
    assert_eq!(
        restored.pointer("/Ok/kind"),
        Some(&json!("root")),
        "{restored}"
    );
    assert_eq!(restored.pointer("/Ok/readonly"), Some(&json!(false)));
    assert_eq!(restored.pointer("/Ok/epoch"), Some(&json!(1)));
    assert!(property(&a.test, ROOT, "ployz:promote").is_none());
    assert_eq!(
        a.call("/VolumeDriver.Get", json!({"Name": "data"})).await["Err"],
        json!("")
    );
    assert_eq!(writable_roots(&a, &b).await, 1);

    let end = (state(&a.test), state(&b.test));
    let requests = [
        (
            Side::A,
            "/Volume.Copy.Cut",
            json!({"name": "data", "target": "f-1"}),
        ),
        (Side::B, "/Volume.Copy.Destroy", forget),
        (Side::A, "/Volume.Copy.Writer", undo),
    ];
    for request in requests.iter().chain(requests.iter().rev()) {
        let reply = send(&a, &b, request).await;
        if request.1 == "/Volume.Copy.Cut" {
            assert_eq!(reason(&reply), "written", "{reply}");
        } else {
            assert!(reply.get("Ok").is_some(), "{reply}");
        }
        assert_eq!(writable_roots(&a, &b).await, 1);
        assert_eq!(
            (state(&a.test), state(&b.test)),
            end,
            "after {} {:?}",
            request.1,
            request.2
        );
    }
}

/// What the daemon does for a `SetVolumeCopy` Writer want against a slot: plan against
/// the inspected copy, and call the Writer route only on `MirrorToWriter`.
async fn set_writer(machine: &Machine, expect: ployz_core::ExpectedCopy, at: &str) -> Value {
    let copy = parsed_copy(&machine.copy().await);
    let want = ployz_core::WantedCopy::Writer {
        at: ployz_core::SnapshotGuid::new(at.parse().unwrap()),
        epoch: ployz_core::WriterEpoch::new(1),
        start: None,
    };
    let plan = ployz_core::plan(copy.as_ref(), false, &expect, &want);
    if plan != ployz_core::CopyPlan::Transition(ployz_core::CopyTransition::MirrorToWriter) {
        return json!({"Planned": format!("{plan:?}")});
    }
    machine
        .call(
            "/Volume.Copy.Writer",
            json!({"name": "data", "at": at, "epoch": 1}),
        )
        .await
}

fn parsed_copy(reply: &Value) -> Option<ployz_core::VolumeCopy> {
    serde_json::from_value(reply.get("Ok").cloned().unwrap()).unwrap()
}

fn mirror_expect(copy: &Value) -> ployz_core::ExpectedCopy {
    let Some(ployz_core::VolumeCopy::Slot {
        slot,
        newest: Some(newest),
        ..
    }) = parsed_copy(copy)
    else {
        panic!("not a slot with a snapshot: {copy}");
    };
    ployz_core::ExpectedCopy::Mirror {
        newest: newest.guid,
        slot,
        role: None,
        written_here: None,
    }
}

#[tokio::test]
#[expect(clippy::indexing_slicing, reason = "JSON fixture assertions")]
async fn a_writer_planned_against_a_forgotten_slot_refuses_the_slot_pulled_again() {
    let (a, b) = pair(&["root", "volume", "mounted"], &["root"]).await;
    assert!(
        a.call(
            "/Volume.Copy.Snapshot",
            json!({"name": "data", "snapshot": "w-1-1"})
        )
        .await
        .get("Ok")
        .is_some()
    );
    pull_until_pruned(&b, "w-1-1").await;
    let first = b.copy().await;
    assert_eq!(
        b.call("/Volume.Copy.Destroy", json!({"name": "data"}))
            .await,
        json!({"Ok": null})
    );
    pull_until_pruned(&b, "w-1-1").await;
    let again = b.copy().await;
    let at = guid(&again).to_owned();
    assert_eq!(guid(&first), at);
    assert_ne!(first["Ok"]["slot"], again["Ok"]["slot"]);

    let stale = set_writer(&b, mirror_expect(&first), &at).await;
    assert_eq!(stale, json!({"Planned": "Refuse(Mismatch)"}));
    assert_eq!(b.copy().await, again);
    assert_eq!(writable_roots(&a, &b).await, 1);

    // The pulled slot becomes the writer only once A's cut hands it over.
    let refused = set_writer(&b, mirror_expect(&again), &at).await;
    assert_eq!(reason(&refused), "no_transition", "{refused}");
    assert_eq!(b.copy().await, again);
    let cut = json!({"name": "data", "target": "f-1"});
    let cut = a.call("/Volume.Copy.Cut", cut).await;
    assert!(cut.get("Ok").is_some(), "{cut}");
    pull_until_pruned(&b, "f-1").await;
    let last = b.copy().await;
    let promoted = set_writer(&b, mirror_expect(&last), guid(&last)).await;
    assert_eq!(
        promoted.pointer("/Ok/kind"),
        Some(&json!("root")),
        "{promoted}"
    );
    assert_eq!(promoted.pointer("/Ok/readonly"), Some(&json!(false)));
    assert_eq!(writable_roots(&a, &b).await, 1);
}

/// What the daemon does for a `SetVolumeCopy` Mirror want: plan against the inspected
/// copy, call the Pull route on a pull transition, and answer the copy when at the want.
async fn set_mirror(machine: &Machine, expect: &ployz_core::ExpectedCopy, target: &str) -> Value {
    let copy = parsed_copy(&machine.copy().await);
    let want = ployz_core::WantedCopy::Mirror {
        from: Some(ployz_core::ManagementAddress("::1".parse().unwrap())),
        target: target.parse().unwrap(),
        drain: ployz_core::Drain::NONE,
        holder: None,
        running: false,
    };
    match ployz_core::plan(copy.as_ref(), false, expect, &want) {
        ployz_core::CopyPlan::AtWant => json!({"AtWant": copy}),
        ployz_core::CopyPlan::Transition(
            ployz_core::CopyTransition::MirrorToMirror | ployz_core::CopyTransition::NoneToMirror,
        ) => machine.call("/Volume.Copy.Pull", pull(target)).await,
        plan @ (ployz_core::CopyPlan::Refuse(_) | ployz_core::CopyPlan::Transition(_)) => {
            json!({"Planned": format!("{plan:?}")})
        }
    }
}

#[tokio::test]
async fn a_pull_resent_after_it_landed_finishes_it_whatever_the_expect_says() {
    let (a, b) = pair(&["root", "volume", "mounted"], &["root"]).await;
    let snapshot = |name: &str| json!({"name": "data", "snapshot": name});
    assert!(
        a.call("/Volume.Copy.Snapshot", snapshot("w-1-1"))
            .await
            .get("Ok")
            .is_some()
    );
    pull_until_pruned(&b, "w-1-1").await;
    assert!(
        a.call("/Volume.Copy.Snapshot", snapshot("w-1-2"))
            .await
            .get("Ok")
            .is_some()
    );
    let expect = mirror_expect(&b.copy().await);

    let started = set_mirror(&b, &expect, "w-1-2").await;
    assert_eq!(
        started.pointer("/Ok/pull/target"),
        Some(&json!("w-1-2")),
        "{started}"
    );
    landed(&b.socket, "w-1-2").await;
    // Inspect shows the target before the receive task records its outcome.
    let finished = poll(async || {
        let reply = set_mirror(&b, &expect, "w-1-2").await;
        (reply.pointer("/Ok/pull") == Some(&Value::Null)).then_some(reply)
    })
    .await
    .expect("the pull of w-1-2 never finished");
    assert_eq!(
        finished.pointer("/Ok/pull"),
        Some(&Value::Null),
        "{finished}"
    );
    assert_eq!(finished.pointer("/Ok/newest/name"), Some(&json!("w-1-2")));
    assert_eq!(snapshot_names(&b.test, SLOT_FS), ["w-1-2"]);
    assert!(property(&b.test, SLOT, "ployz:pull").is_none());

    let again = set_mirror(&b, &expect, "w-1-2").await;
    assert_eq!(again.pointer("/AtWant/pull"), Some(&Value::Null), "{again}");
    assert_eq!(again.pointer("/AtWant/newest/name"), Some(&json!("w-1-2")));
}

/// The Container half the daemon runs beside the plugin on one Machine: the Containers
/// Docker has, by id or creation key, and the ones running.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Docker {
    known: Vec<&'static str>,
    running: Vec<&'static str>,
}

/// A Writer's start as Cloud sends it.
#[derive(Clone, Copy, Debug)]
enum Run {
    Kept(&'static str),
    Create(&'static str),
}

/// One `SetVolumeCopy` as Cloud sends it to one Machine.
#[derive(Clone, Debug)]
struct Set {
    side: Side,
    expect: ployz_core::ExpectedCopy,
    want: ployz_core::WantedCopy,
    run: Option<Run>,
}

/// What `set_copy_admitted` does for `set`: the start's state from Docker, the plan, then
/// the plugin route and the Container half of the transition. A Writer start counts as
/// running when any holder runs, and a Kept Container Docker lost refuses NoTransition.
async fn set_copy(machine: &Machine, docker: &mut Docker, set: &Set) -> Value {
    use ployz_core::{CopyPlan, CopyTransition, WantedCopy};
    let copy = parsed_copy(&machine.copy().await);
    let (start_running, gone) = match set.run {
        Some(Run::Kept(id)) => (!docker.running.is_empty(), !docker.known.contains(&id)),
        Some(Run::Create(_)) => (!docker.running.is_empty(), false),
        None => (false, false),
    };
    let transition = match ployz_core::plan(copy.as_ref(), start_running, &set.expect, &set.want) {
        CopyPlan::AtWant => return json!({"Ok": copy}),
        CopyPlan::Refuse(reason) => return json!({"Refused": format!("{reason:?}")}),
        CopyPlan::Transition(_) if gone => return json!({"Refused": "NoTransition"}),
        CopyPlan::Transition(transition) => transition,
    };
    match (transition, &set.want) {
        (
            CopyTransition::WriterToWriter | CopyTransition::MirrorToWriter,
            WantedCopy::Writer { at, epoch, .. },
        ) => {
            let promote = match &copy {
                Some(ployz_core::VolumeCopy::Root {
                    readonly,
                    epoch: held,
                    ..
                }) => *readonly || held != epoch,
                _ => true,
            };
            let reply = if promote {
                machine
                    .call(
                        "/Volume.Copy.Writer",
                        json!({"name": "data", "at": at, "epoch": epoch}),
                    )
                    .await
            } else {
                json!({"Ok": copy})
            };
            if reply.get("Ok").is_some()
                && let Some(Run::Kept(id) | Run::Create(id)) = set.run
            {
                if !docker.known.contains(&id) {
                    docker.known.push(id);
                }
                if !docker.running.contains(&id) {
                    docker.running.push(id);
                }
            }
            reply
        }
        (CopyTransition::WriterToMirror, WantedCopy::Mirror { target, .. }) => {
            docker.running.clear();
            machine
                .call(
                    "/Volume.Copy.Cut",
                    json!({"name": "data", "target": target}),
                )
                .await
        }
        (CopyTransition::WriterToSnapshot, WantedCopy::Snapshot { name }) => {
            machine
                .call(
                    "/Volume.Copy.Snapshot",
                    json!({"name": "data", "snapshot": name}),
                )
                .await
        }
        (CopyTransition::WriterToForget, WantedCopy::Forget { .. }) => {
            machine
                .call("/Volume.Copy.Forget", json!({"name": "data"}))
                .await
        }
        (
            CopyTransition::MirrorToMirror | CopyTransition::NoneToMirror,
            WantedCopy::Mirror { target, .. },
        ) => {
            machine
                .call("/Volume.Copy.Pull", pull(&target.to_string()))
                .await
        }
        (
            CopyTransition::MirrorToForget | CopyTransition::SeedToForget,
            WantedCopy::Forget { .. },
        ) => {
            machine
                .call("/Volume.Copy.Destroy", json!({"name": "data"}))
                .await
        }
        (transition, want) => panic!("the planner paired {transition:?} with {want:?}"),
    }
}

/// Cloud's side of one move: two Machines, the Containers on each, and every
/// `SetVolumeCopy` sent so far, to replay late.
struct Cloud {
    a: Machine,
    b: Machine,
    docker: [Docker; 2],
    sent: Vec<Set>,
}

impl Cloud {
    async fn start() -> Self {
        let (a, b) = pair(&["root", "volume", "mounted"], &["root"]).await;
        let docker = [
            Docker {
                known: vec!["a1"],
                running: vec!["a1"],
            },
            Docker::default(),
        ];
        Self {
            a,
            b,
            docker,
            sent: Vec::new(),
        }
    }

    fn machine(&self, side: Side) -> &Machine {
        match side {
            Side::A => &self.a,
            Side::B => &self.b,
        }
    }

    async fn replay(&mut self, set: &Set) -> Value {
        let [a, b] = &mut self.docker;
        let (machine, docker) = match set.side {
            Side::A => (&self.a, a),
            Side::B => (&self.b, b),
        };
        set_copy(machine, docker, set).await
    }

    async fn send(&mut self, set: Set) -> Value {
        let reply = self.replay(&set).await;
        assert!(reply.get("Ok").is_some(), "{set:?}: {reply}");
        self.sent.push(set);
        reply
    }

    /// Resend one Mirror want, expect unchanged, until its pull landed and finished.
    async fn mirror(&mut self, side: Side, expect: ployz_core::ExpectedCopy, target: &str) {
        let set = Set {
            side,
            expect,
            want: mirror_want(Some(target)),
            run: None,
        };
        let finished = poll(async || {
            let reply = self.replay(&set).await;
            assert!(reply.get("Ok").is_some(), "{set:?}: {reply}");
            (reply.pointer("/Ok/pull") == Some(&Value::Null)
                && reply.pointer("/Ok/newest/name") == Some(&json!(target)))
            .then_some(())
        })
        .await;
        assert!(finished.is_some(), "the pull of {target} never finished");
        self.sent.push(set);
    }

    fn running(&self, side: Side) -> &[&'static str] {
        let [a, b] = &self.docker;
        match side {
            Side::A => &a.running,
            Side::B => &b.running,
        }
    }

    async fn copy(&self, side: Side) -> Value {
        self.machine(side).copy().await
    }

    /// At most one writable root, at most one running holder, and a holder only on it.
    async fn assert_one_writer(&self, after: &Set) {
        let mut writers = 0;
        let mut holders = 0;
        let [a, b] = &self.docker;
        for (side, docker) in [(Side::A, a), (Side::B, b)] {
            let copy = self.copy(side).await;
            let writable = copy.pointer("/Ok/kind") == Some(&json!("root"))
                && copy.pointer("/Ok/readonly") == Some(&json!(false));
            writers += usize::from(writable);
            holders += docker.running.len();
            assert!(
                docker.running.is_empty() || writable,
                "a holder runs on {side:?} without a writable root after {after:?}: {copy}"
            );
        }
        assert!(writers <= 1, "{writers} writable roots after {after:?}");
        assert!(holders <= 1, "{holders} running holders after {after:?}");
    }

    /// Every request sent so far, again, in order and then in reverse.
    async fn replay_late(&mut self) {
        let sent = self.sent.clone();
        for set in sent.iter().chain(sent.iter().rev()) {
            let reply = self.replay(set).await;
            assert!(
                reply.get("Ok").is_some() || reply.get("Refused").is_some(),
                "{set:?}: {reply}"
            );
            self.assert_one_writer(set).await;
        }
    }
}

fn writer_expect(epoch: u32) -> ployz_core::ExpectedCopy {
    ployz_core::ExpectedCopy::Writer {
        epoch: ployz_core::WriterEpoch::new(epoch),
    }
}

fn mirror_want(from: Option<&str>) -> ployz_core::WantedCopy {
    ployz_core::WantedCopy::Mirror {
        from: from.map(|_| ployz_core::ManagementAddress("::1".parse().unwrap())),
        target: from.unwrap_or("f-1").parse().unwrap(),
        drain: ployz_core::Drain::NONE,
        holder: None,
        running: false,
    }
}

fn snapshot_want(name: &str) -> ployz_core::WantedCopy {
    ployz_core::WantedCopy::Snapshot {
        name: name.parse().unwrap(),
    }
}

fn writer_want(at: &str, epoch: u32) -> ployz_core::WantedCopy {
    ployz_core::WantedCopy::Writer {
        at: ployz_core::SnapshotGuid::new(at.parse().unwrap()),
        epoch: ployz_core::WriterEpoch::new(epoch),
        start: Some(ployz_core::Start::Kept {
            container_id: ployz_core::ContainerId::parse("a".repeat(64)).unwrap(),
        }),
    }
}

/// Two rounds: A takes a run snapshot, B pulls it.
async fn rounds(cloud: &mut Cloud) {
    for (round, expect_b) in [("w-1-1", None), ("w-1-2", Some(()))] {
        cloud
            .send(Set {
                side: Side::A,
                expect: writer_expect(0),
                want: snapshot_want(round),
                run: None,
            })
            .await;
        let expect = match expect_b {
            None => ployz_core::ExpectedCopy::None,
            Some(()) => mirror_expect(&cloud.copy(Side::B).await),
        };
        cloud.mirror(Side::B, expect, round).await;
    }
}

/// The cut on A at f-1, then B's pull of it.
async fn cut(cloud: &mut Cloud) {
    cloud
        .send(Set {
            side: Side::A,
            expect: writer_expect(0),
            want: mirror_want(None),
            run: None,
        })
        .await;
    let expect = mirror_expect(&cloud.copy(Side::B).await);
    cloud.mirror(Side::B, expect, "f-1").await;
}

#[tokio::test]
async fn every_request_of_a_move_replayed_late_through_the_planner_keeps_one_writer() {
    // The move: rounds, the cut, B's pull, step 5 on B, step 6 on A.
    let mut cloud = Cloud::start().await;
    rounds(&mut cloud).await;
    cut(&mut cloud).await;
    let b = cloud.copy(Side::B).await;
    cloud
        .send(Set {
            side: Side::B,
            expect: mirror_expect(&b),
            want: writer_want(guid(&b), 1),
            run: Some(Run::Create("k1")),
        })
        .await;
    let a = cloud.copy(Side::A).await;
    cloud
        .send(Set {
            side: Side::A,
            expect: mirror_expect(&a),
            want: ployz_core::WantedCopy::Forget { discard: true },
            run: None,
        })
        .await;
    assert_eq!(cloud.copy(Side::A).await, json!({"Ok": null}));
    let end = (
        state(&cloud.a.test),
        state(&cloud.b.test),
        cloud.docker.clone(),
    );
    assert_eq!(cloud.running(Side::B), ["k1"]);
    cloud.replay_late().await;
    assert_eq!(
        (
            state(&cloud.a.test),
            state(&cloud.b.test),
            cloud.docker.clone()
        ),
        end
    );

    // Undo before the cut: A raises its epoch over its own snapshot, B forgets its slot.
    let mut cloud = Cloud::start().await;
    rounds(&mut cloud).await;
    let a = cloud.copy(Side::A).await;
    let b = cloud.copy(Side::B).await;
    cloud
        .send(Set {
            side: Side::A,
            expect: writer_expect(0),
            want: writer_want(guid(&a), 1),
            run: Some(Run::Kept("a1")),
        })
        .await;
    cloud
        .send(Set {
            side: Side::B,
            expect: mirror_expect(&b),
            want: ployz_core::WantedCopy::Forget { discard: true },
            run: None,
        })
        .await;
    cloud.sent.push(Set {
        side: Side::A,
        expect: writer_expect(0),
        want: mirror_want(None),
        run: None,
    });
    cloud.replay_late().await;
    assert_eq!(cloud.running(Side::A), ["a1"]);

    // Undo after the cut: B forgets its slot first, then A takes the writer back at
    // the cut's snapshot one epoch up. Step 5, planned before the undo, arrives late.
    let mut cloud = Cloud::start().await;
    rounds(&mut cloud).await;
    cut(&mut cloud).await;
    let a = cloud.copy(Side::A).await;
    let b = cloud.copy(Side::B).await;
    cloud
        .send(Set {
            side: Side::B,
            expect: mirror_expect(&b),
            want: ployz_core::WantedCopy::Forget { discard: true },
            run: None,
        })
        .await;
    cloud
        .send(Set {
            side: Side::A,
            expect: mirror_expect(&a),
            want: writer_want(guid(&a), 1),
            run: Some(Run::Kept("a1")),
        })
        .await;
    assert_eq!(cloud.running(Side::A), ["a1"]);
    cloud.sent.push(Set {
        side: Side::B,
        expect: mirror_expect(&b),
        want: writer_want(guid(&b), 1),
        run: Some(Run::Create("k1")),
    });
    cloud.replay_late().await;
    assert_eq!(cloud.running(Side::A), ["a1"]);
    assert!(cloud.running(Side::B).is_empty());
}

#[tokio::test]
async fn a_snapshot_resent_at_its_want_prunes_past_the_newest_two() {
    let (a, _b) = pair(&["root", "volume", "mounted"], &["root"]).await;
    set_snapshots(&a.test, ROOT, &[("w-1-3", 3), ("w-1-2", 2), ("w-1-1", 1)]);
    let set = Set {
        side: Side::A,
        expect: writer_expect(0),
        want: snapshot_want("w-1-3"),
        run: None,
    };

    let reply = set_copy(&a, &mut Docker::default(), &set).await;

    assert_eq!(
        reply.pointer("/Ok/newest/name"),
        Some(&json!("w-1-3")),
        "{reply}"
    );
    assert_eq!(snapshot_names(&a.test, ROOT), ["w-1-3", "w-1-2"]);
}

/// Each kill aborts the plugin, so each parent re-runs this binary with one ignored child
/// armed through its own fault file and reads the child's line from its stderr.
#[cfg(feature = "verify-faults")]
mod fault_lines {
    use std::os::unix::process::ExitStatusExt;

    use super::*;

    const SIGABRT: i32 = 6;

    fn laned(mut request: Value) -> Value {
        request
            .as_object_mut()
            .unwrap()
            .insert("gen".into(), json!(9));
        request
    }

    /// The `fault:` lines the ignored test `child` logged before `kill-daemon:<verb>`
    /// aborted it.
    fn killed(child: &str, verb: &str) -> Vec<String> {
        let child = format!("volume_plugin::tests::copy_tests::fault_lines::{child}");
        let armed = tempfile::tempdir().unwrap();
        let fault = armed.path().join("fault");
        fs::write(&fault, format!("kill-daemon:{verb}")).unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &child, "--ignored", "--nocapture"])
            .env(crate::faults::PATH_ENV, &fault)
            .env_remove(crate::test_diag::ENV)
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(
            output.status.signal(),
            Some(SIGABRT),
            "{child} was not aborted:\n{}\n{stderr}",
            String::from_utf8_lossy(&output.stdout)
        );
        stderr
            .lines()
            .filter(|line| line.contains("fault:"))
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn a_cut_kill_line_names_the_volume_and_the_target() {
        assert_eq!(
            killed("a_cut_under_a_kill", "SetVolumeCopy.WriterToMirror"),
            [
                r#" WARN fault: killing daemon inside the effect verb="SetVolumeCopy.WriterToMirror" volume=data target=f-1 gen=9"#
            ]
        );
    }

    #[tokio::test]
    #[ignore = "a child of a_cut_kill_line_names_the_volume_and_the_target"]
    async fn a_cut_under_a_kill() {
        crate::test_diag::init_journal();
        let test = test_dir();
        let (socket, _server) = writer(&test, &[("w-1-1", 11)]);
        let request = json!({"name": "data", "target": "f-1", "gen": 9});
        let answered = post(&socket, "/Volume.Copy.Cut", request).await;
        panic!("the cut outlived its kill: {answered}");
    }

    #[test]
    fn a_snapshot_kill_line_names_the_volume_and_the_snapshot() {
        assert_eq!(
            killed("a_snapshot_under_a_kill", "SetVolumeCopy.WriterToSnapshot"),
            [
                r#" WARN fault: killing daemon inside the effect verb="SetVolumeCopy.WriterToSnapshot" volume=data snapshot=w-1-3 gen=9"#
            ]
        );
    }

    #[tokio::test]
    #[ignore = "a child of a_snapshot_kill_line_names_the_volume_and_the_snapshot"]
    async fn a_snapshot_under_a_kill() {
        crate::test_diag::init_journal();
        let test = test_dir();
        let (socket, _server) = writer(&test, &[("w-1-2", 12), ("w-1-1", 11)]);
        let request = json!({"name": "data", "snapshot": "w-1-3", "gen": 9});
        let answered = post(&socket, "/Volume.Copy.Snapshot", request).await;
        panic!("the snapshot outlived its kill: {answered}");
    }

    #[test]
    fn a_forget_kill_line_names_the_volume() {
        assert_eq!(
            killed("a_forget_under_a_kill", "SetVolumeCopy.WriterToForget"),
            [
                r#" WARN fault: killing daemon inside the effect verb="SetVolumeCopy.WriterToForget" volume=data gen=9"#
            ]
        );
    }

    #[tokio::test]
    #[ignore = "a child of a_forget_kill_line_names_the_volume"]
    async fn a_forget_under_a_kill() {
        crate::test_diag::init_journal();
        let test = test_dir();
        let (socket, _server) = writer(&test, &[("w-1-2", 12), ("w-1-1", 11)]);
        let answered = post(
            &socket,
            "/Volume.Copy.Forget",
            json!({"name": "data", "gen": 9}),
        )
        .await;
        panic!("the forget outlived its kill: {answered}");
    }

    #[test]
    fn a_first_pull_kill_line_names_the_volume_and_the_target() {
        assert_eq!(
            killed("a_first_pull_under_a_kill", "SetVolumeCopy.NoneToMirror"),
            [
                r#" WARN fault: killing daemon inside the effect verb="SetVolumeCopy.NoneToMirror" volume=data target=w-1-1 gen=9"#
            ]
        );
    }

    #[tokio::test]
    #[ignore = "a child of a_first_pull_kill_line_names_the_volume_and_the_target"]
    async fn a_first_pull_under_a_kill() {
        crate::test_diag::init_journal();
        let source = Source::start(Some(BOUND), "snapshot w-1-1 77\n").await;
        let test = test_dir();
        let (socket, _server) = puller(&test, &["root"], source.port);
        let answered = post(&socket, "/Volume.Copy.Pull", laned(pull("w-1-1"))).await;
        panic!("the first pull outlived its kill: {answered}");
    }

    #[test]
    fn a_receive_kill_line_names_the_volume_and_the_target() {
        assert_eq!(
            killed("a_receive_under_a_kill", "SetVolumeCopy.MirrorToMirror"),
            [
                r#" WARN fault: killing daemon inside the effect verb="SetVolumeCopy.MirrorToMirror" volume=data target=w-1-1 gen=9"#
            ]
        );
    }

    #[tokio::test]
    #[ignore = "a child of a_receive_kill_line_names_the_volume_and_the_target"]
    async fn a_receive_under_a_kill() {
        crate::test_diag::init_journal();
        let stream = format!("snapshot w-1-1 77\n{}", "x".repeat(2 << 20));
        let source = Source::start(Some(BOUND), &stream).await;
        let test = test_dir();
        fs::create_dir_all(test.0.join("props")).unwrap();
        fs::write(test.0.join("props").join("receive-fails"), "").unwrap();
        let (socket, _server) = puller(&test, &["root"], source.port);
        post(&socket, "/Volume.Copy.Pull", laned(pull("w-1-1"))).await;
        let settled = landed(&socket, "w-1-1").await;
        panic!("the receive outlived its kill: {settled}");
    }

    #[test]
    fn a_slot_destroy_kill_line_names_the_volume() {
        assert_eq!(
            killed(
                "a_slot_destroy_under_a_kill",
                "SetVolumeCopy.MirrorToForget"
            ),
            [
                r#" WARN fault: killing daemon inside the effect verb="SetVolumeCopy.MirrorToForget" volume=data gen=9"#
            ]
        );
    }

    #[tokio::test]
    #[ignore = "a child of a_slot_destroy_kill_line_names_the_volume"]
    async fn a_slot_destroy_under_a_kill() {
        crate::test_diag::init_journal();
        let test = test_dir();
        let (socket, _server) = slot(&test, &[("w-1-1", 11)]);
        let answered = post(
            &socket,
            "/Volume.Copy.Destroy",
            json!({"name": "data", "gen": 9}),
        )
        .await;
        panic!("the slot destroy outlived its kill: {answered}");
    }
}

/// A head writer path the crash table stops after each of its effects.
#[derive(Clone, Copy, Debug)]
enum Writing {
    Cut,
    Restore,
    PromoteAPulledSlot,
    Seed,
    LandAPulledSeed,
    FirstPull,
    IncrementalPull,
    Resend,
    SameNewestPull,
}

impl Writing {
    /// The Volume the path writes, with its route, request and the reply that ends it.
    fn drive(self) -> (&'static str, &'static str, Value) {
        match self {
            Self::Cut => (
                "data",
                "/Volume.Copy.Cut",
                json!({"name": "data", "target": "f-1"}),
            ),
            Self::Restore => (
                "data",
                "/Volume.Copy.Writer",
                json!({"name": "data", "at": "13", "epoch": 0}),
            ),
            Self::PromoteAPulledSlot => (
                "data",
                "/Volume.Copy.Writer",
                json!({"name": "data", "at": "13", "epoch": 2}),
            ),
            Self::Seed | Self::LandAPulledSeed => (
                "seed",
                "/Volume.Seed",
                json!({"name": "data", "into": "seed", "guid": "77"}),
            ),
            Self::FirstPull | Self::IncrementalPull | Self::Resend => {
                ("data", "/Volume.Copy.Pull", pull("w-1-2"))
            }
            Self::SameNewestPull => ("data", "/Volume.Copy.Pull", pull("w-1-1")),
        }
    }

    fn ended(self, reply: &Value) -> bool {
        match self {
            Self::Cut => reply.pointer("/Ok/kind") == Some(&json!("slot")),
            Self::Restore | Self::PromoteAPulledSlot => {
                reply.pointer("/Ok/kind") == Some(&json!("root"))
            }
            Self::Seed | Self::LandAPulledSeed => {
                reply.pointer("/Ok/copy/kind") == Some(&json!("root"))
            }
            Self::FirstPull | Self::IncrementalPull | Self::Resend | Self::SameNewestPull => {
                reply.pointer("/Ok/pull") == Some(&Value::Null)
            }
        }
    }

    fn fixture(self, test: &TestDir, port: u16) -> (PathBuf, Server) {
        match self {
            Self::Cut => {
                let started = writer(test, &[("w-1-1", 11)]);
                set_property(test, ROOT, "written@f-1", "0");
                started
            }
            Self::Restore => {
                let started = slot(test, &[("f-1", 13)]);
                set_property(test, SLOT_FS, "ployz:cut", "on");
                started
            }
            Self::PromoteAPulledSlot => {
                let started = slot(test, &[("f-1", 13)]);
                set_property(test, SLOT_FS, "ployz:pulled", "13");
                started
            }
            Self::Seed => {
                let started = start(test, USABLE_POOL, &["root", "volume"]);
                set_property(
                    test,
                    ROOT,
                    "snapshots",
                    "tank/ployz/data@w-1-1\t77\t1700000000",
                );
                started
            }
            // A mirror of a Volume whose writer elsewhere was seeded from this point holds
            // its guid, so a seed of that point lands the mirror in place.
            Self::LandAPulledSeed => {
                let started = Self::Seed.fixture(test, port);
                fs::write(test.0.join("seed-slot"), "").unwrap();
                fs::write(test.0.join("seed-fs"), "").unwrap();
                set_property(
                    test,
                    "tank/ployz-mirror/seed/fs",
                    "snapshots",
                    "tank/ployz-mirror/seed/fs@w-1-1\t77\t1700000000",
                );
                set_property(test, "tank/ployz-mirror/seed/fs", "ployz:pulled", "77");
                started
            }
            Self::FirstPull => puller(test, &["root"], port),
            Self::IncrementalPull => {
                let started = puller(test, &["root", "mirror", "mirror-fs"], port);
                set_snapshots(test, SLOT_FS, &[("w-1-1", 11)]);
                for (mark, value) in [
                    ("ployz:cut", "on"),
                    ("ployz:epoch", "3"),
                    ("ployz:promote", "on"),
                    ("ployz:seed", "11"),
                ] {
                    set_property(test, SLOT_FS, mark, value);
                }
                started
            }
            Self::Resend => {
                let started = puller(test, &["root", "mirror", "mirror-fs"], port);
                landed_before_a_restart(test, "ployz:cut", "on");
                started
            }
            Self::SameNewestPull => {
                let started = puller(test, &["root", "mirror", "mirror-fs"], port);
                set_snapshots(test, SLOT_FS, &[("w-1-1", 11)]);
                set_property(test, SLOT_FS, "ployz:cut", "on");
                started
            }
        }
    }

    /// Whether the finished path leaves a slot a writer elsewhere holds the point of. A
    /// resend receives nothing: its writer proves it sends the slot's newest guid.
    fn received(self) -> bool {
        matches!(self, Self::FirstPull | Self::IncrementalPull | Self::Resend)
    }

    /// Whether the fixture is such a slot before the path changes anything.
    fn starts_received(self) -> bool {
        matches!(self, Self::PromoteAPulledSlot | Self::LandAPulledSeed)
    }
}

/// Drives `writing` until it ends or, once `stop` has failed after its given number of
/// earlier runs, until its request stops changing anything: the failed effect stands for
/// the daemon stopping there.
async fn drive(writing: Writing, test: &TestDir, socket: &Path, stop: Option<(&str, usize)>) {
    let (_, route, request) = writing.drive();
    let fail = test.0.join("props/fail-command");
    if let Some((stop, earlier)) = stop {
        fs::create_dir_all(test.0.join("props")).unwrap();
        fs::write(test.0.join("props/fail-skip"), earlier.to_string()).unwrap();
        fs::write(&fail, stop.strip_prefix("zfs ").unwrap()).unwrap();
    }
    let ended = poll(async || {
        if stop.is_some() && !fail.exists() {
            return Some(());
        }
        let reply = post(socket, route, request.clone()).await;
        if reply.get("Err").is_some() || writing.ended(&reply) {
            assert!(stop.is_some() || reply.get("Ok").is_some(), "{reply}");
            return Some(());
        }
        None
    })
    .await;
    assert!(ended.is_some(), "{writing:?} never ended");
}

/// The departure's verdict on the copy `name` held: whether it moved a slot that held a
/// snapshot to the Trash.
async fn departure_drops_a_point(test: &TestDir, socket: &Path, name: &str) -> bool {
    let fs = format!("tank/ployz-mirror/{name}/fs");
    let held = test
        .0
        .join(format!(
            "{}-fs",
            if name == "data" { "mirror" } else { "seed" }
        ))
        .exists()
        && !snapshot_names(test, &fs).is_empty();
    let before = commands(test);
    let reply = post(socket, "/Storage.Demote", json!(null)).await;
    assert!(reply.get("Ok").is_some(), "{reply}");
    let trash = format!("zfs rename tank/ployz-mirror/{name} tank/ployz-trash/");
    held && commands(test)[before.len()..].contains(&trash)
}

/// Stops each head writer path at each effect it has, and asks the departure. Only a
/// mirror pull that has marked the snapshot it received leaves a slot the departure
/// drops into the Trash; every earlier stop, and every other path once it changed anything, leaves a
/// slot it keeps.
#[tokio::test]
async fn every_stop_of_a_writer_path_leaves_a_slot_the_departure_keeps_until_a_pull_marked_it() {
    for writing in [
        Writing::Cut,
        Writing::Restore,
        Writing::PromoteAPulledSlot,
        Writing::Seed,
        Writing::LandAPulledSeed,
        Writing::FirstPull,
        Writing::IncrementalPull,
        Writing::Resend,
        Writing::SameNewestPull,
    ] {
        let (name, _, _) = writing.drive();
        let source = Source::start(Some(BOUND), "snapshot w-1-2 12\n").await;
        let test = test_dir();
        let (socket, server) = writing.fixture(&test, source.port);
        drive(writing, &test, &socket, None).await;
        let steps = effects(&commands(&test));
        assert!(!steps.is_empty(), "{writing:?}");
        let marked = steps
            .iter()
            .position(|step| step.starts_with("zfs set ployz:pulled="));
        assert_eq!(
            marked.is_some(),
            writing.received(),
            "{writing:?}: {steps:?}"
        );
        if let Some(marked) = marked {
            let received = steps
                .iter()
                .position(|step| step.starts_with("zfs receive"));
            assert_eq!(
                received.is_some(),
                !matches!(writing, Writing::Resend),
                "{writing:?}: {steps:?}"
            );
            let received = received.unwrap_or(0);
            assert!(received < marked, "{writing:?}: {steps:?}");
            for mark in ["ployz:cut", "ployz:epoch", "ployz:promote", "ployz:seed"] {
                let inherit = format!("zfs inherit {mark} {SLOT_FS}");
                let dropped = steps.iter().position(|step| *step == inherit);
                assert!(
                    dropped.is_some_and(|dropped| received <= dropped && dropped < marked),
                    "{writing:?}: {mark} is not dropped between the receive and the mark: {steps:?}"
                );
            }
        }
        assert_eq!(
            departure_drops_a_point(&test, &socket, name).await,
            writing.received(),
            "{writing:?} finished"
        );
        server.abort();

        for (index, step) in steps.iter().enumerate() {
            let source = Source::start(Some(BOUND), "snapshot w-1-2 12\n").await;
            let test = test_dir();
            let (socket, server) = writing.fixture(&test, source.port);
            let earlier = steps
                .iter()
                .take(index)
                .filter(|done| *done == step)
                .count();
            drive(writing, &test, &socket, Some((step, earlier))).await;
            assert!(
                !test.0.join("props/fail-command").exists(),
                "{writing:?}: {step} never ran"
            );
            let received = if index == 0 {
                writing.starts_received()
            } else {
                marked.is_some_and(|marked| index > marked)
            };
            assert_eq!(
                departure_drops_a_point(&test, &socket, name).await,
                received,
                "{writing:?} stopped at {step}"
            );
            server.abort();
        }
    }
}

/// A send stream that serves every peer, as a Machine that doesn't enforce does.
#[derive(Clone)]
struct SendsToAll(MachineId);

impl crate::volume_send::Recipients for SendsToAll {
    type Error = std::convert::Infallible;

    async fn admission(
        &self,
        _: std::net::IpAddr,
    ) -> std::result::Result<Option<(MachineId, crate::volume_send::Removal)>, Self::Error> {
        Ok(Some((self.0, Box::pin(std::future::pending()))))
    }

    fn made_stamp(&self, _: &ployz_core::baton::StampedBaton) -> bool {
        true
    }
}

/// A born Volume's origin, as a writer's send names it.
pub(super) const BORN: &str = "81dabf1205b4218f99ea90cd1fef0a73ab0bbe0c0d3cb8e7d6fb5ed8bb0d1e07";

/// A writer whose data began as another Volume never replaces a Mirror's copy, even one
/// it could resume: the slot keeps its bytes, its origin and its resume token.
#[tokio::test]
async fn a_pull_of_another_origin_keeps_the_slots_copy_origin_and_token() {
    let source = Source::start(Some(BOUND), "snapshot w-1-2 12\n").await;
    source.born(BORN);
    let test = test_dir();
    let (socket, server) = puller(&test, &["root", "mirror", "mirror-fs"], source.port);
    set_snapshots(&test, SLOT_FS, &[("w-1-1", 11)]);
    set_property(&test, SLOT_FS, "receive_resume_token", "token-1");

    post(&socket, "/Volume.Copy.Pull", pull("w-1-2")).await;
    let failure = failed(&socket).await;
    assert!(failure.contains("holds origin Legacy"), "{failure}");
    assert_eq!(snapshot_names(&test, SLOT_FS), ["w-1-1"]);
    assert_eq!(
        property(&test, SLOT_FS, "receive_resume_token").as_deref(),
        Some("token-1")
    );
    assert_eq!(property(&test, SLOT, "ployz:pull-origin"), None);
    assert_eq!(property(&test, SLOT_FS, "ployz:origin"), None);
    let log = commands(&test);
    assert!(
        !log.contains("zfs receive"),
        "no byte was piped and no -A ran: {log}"
    );
    assert!(!log.contains("zfs destroy"), "{log}");
    server.abort();
}

/// A born pull stamps its origin on the copy it lands and retires the record, so the copy
/// reads as that Volume after the plugin restarts.
#[tokio::test]
async fn a_born_pull_lands_a_copy_stamped_with_its_origin() {
    let source = Source::start(Some(BOUND), "snapshot w-1-2 12\n").await;
    source.born(BORN);
    let test = test_dir();
    let (socket, server) = puller(&test, &["root"], source.port);

    post(&socket, "/Volume.Copy.Pull", pull("w-1-2")).await;
    let copy = landed(&socket, "w-1-2").await;
    assert_eq!(copy.pointer("/Ok/origin"), Some(&json!(BORN)), "{copy}");
    eventually("the record retired", || {
        property(&test, SLOT, "ployz:pull-origin").is_none()
    })
    .await;
    assert_eq!(
        property(&test, SLOT_FS, "ployz:origin").as_deref(),
        Some(BORN)
    );
    server.abort();
}

/// A slot still marked mid-pull may hold another stream's bytes under the target's name,
/// so its point is never sent until the landed retry clears the mark. A parked writer's
/// slot carries no such mark and sends with its own origin.
#[tokio::test]
async fn send_point_refuses_a_slot_still_marked_mid_pull() {
    let test = test_dir();
    let (socket, server) = start(&test, USABLE_POOL, &["root", "mirror", "mirror-fs"]);
    set_snapshots(&test, SLOT_FS, &[("w-1-2", 12)]);
    let point = json!({"name": "data", "target": "w-1-2"});
    for mark in ["ployz:pull", "ployz:pull-origin"] {
        let value = if mark == "ployz:pull" { "w-1-2" } else { BORN };
        set_property(&test, SLOT, mark, value);
        let reply = post(&socket, "/Volume.SendPoint", point.clone()).await;
        assert_eq!(
            reply.pointer("/Err/code"),
            Some(&json!("conflict")),
            "{mark}: {reply}"
        );
        fs::remove_file(test.0.join("props").join(SLOT).join(mark)).unwrap();
    }
    set_property(&test, SLOT_FS, "ployz:origin", BORN);
    let reply = post(&socket, "/Volume.SendPoint", point).await;
    assert_eq!(
        reply,
        json!({"Ok": {"dataset": SLOT_FS, "guid": "12", "origin": BORN}})
    );
    server.abort();
}

/// A listing ZFS cut short never reads as an empty slot: the occupied Legacy Mirror keeps
/// its bytes and origin, and no record names the born stream.
#[tokio::test]
async fn a_cut_listing_never_lets_a_born_pull_stamp_an_occupied_mirror() {
    let source = Source::start(Some(BOUND), "snapshot w-1-2 12\n").await;
    source.born(BORN);
    let test = test_dir();
    let (socket, server) = puller(&test, &["root", "mirror", "mirror-fs"], source.port);
    set_snapshots(&test, SLOT_FS, &[("w-1-1", 11)]);
    fs::write(test.0.join("props/list-cut"), "").unwrap();

    post(&socket, "/Volume.Copy.Pull", pull("w-1-2")).await;
    let failure = failed(&socket).await;
    assert!(failure.contains("cannot iterate"), "{failure}");
    assert_eq!(property(&test, SLOT, "ployz:pull-origin"), None);
    assert_eq!(property(&test, SLOT_FS, "ployz:origin"), None);
    assert_eq!(snapshot_names(&test, SLOT_FS), ["w-1-1"]);
    server.abort();
}

/// A snapshot listing ZFS cut short never names a newest point: Inspect and a pull both
/// fail, and the born Mirror keeps its bytes, its origin and its resume token.
#[tokio::test]
async fn a_cut_snapshot_listing_names_no_newest_point() {
    let source = Source::start(Some(BOUND), "snapshot w-1-2 12\n").await;
    source.born(BORN);
    let test = test_dir();
    let (socket, server) = puller(&test, &["root", "mirror", "mirror-fs"], source.port);
    set_snapshots(&test, SLOT_FS, &[("w-1-1", 11)]);
    set_property(&test, SLOT_FS, "ployz:origin", BORN);
    set_property(&test, SLOT_FS, "receive_resume_token", "token-1");
    let cut = test.0.join("props").join(SLOT_FS).join("snapshots-cut");
    fs::write(&cut, "").unwrap();

    for (route, request) in [
        ("/Volume.Copy.Inspect", json!({"name": "data"})),
        ("/Volume.Copy.Pull", pull("w-1-2")),
    ] {
        let reply = post(&socket, route, request).await;
        assert!(
            reply.get("Err").is_some() && reply.to_string().contains("cannot iterate"),
            "{route}: {reply}"
        );
    }
    fs::remove_file(&cut).unwrap();
    assert_eq!(snapshot_names(&test, SLOT_FS), ["w-1-1"]);
    assert_eq!(
        property(&test, SLOT_FS, "ployz:origin").as_deref(),
        Some(BORN)
    );
    assert_eq!(
        property(&test, SLOT_FS, "receive_resume_token").as_deref(),
        Some("token-1")
    );
    assert_eq!(property(&test, SLOT, "ployz:pull-origin"), None);
    assert!(!commands(&test).contains("zfs receive"));
    server.abort();
}

/// What SendPoint answers 404 for is an absence a finished listing showed, and a parent
/// still marked mid-pull holds back whatever sits beside it, a root included.
#[tokio::test]
async fn send_point_answers_a_cut_listing_or_a_marked_parent_as_no_absence() {
    let point = json!({"name": "data", "target": "w-1-2"});
    let test = test_dir();
    let (socket, server) = start(&test, USABLE_POOL, &["root", "volume", "mirror"]);
    set_snapshots(&test, ROOT, &[("w-1-2", 12)]);
    set_property(&test, SLOT, "ployz:pull", "w-1-2");
    let reply = post(&socket, "/Volume.SendPoint", point.clone()).await;
    assert_eq!(
        reply.pointer("/Err/code"),
        Some(&json!("conflict")),
        "{reply}"
    );
    fs::remove_file(test.0.join("props").join(SLOT).join("ployz:pull")).unwrap();
    fs::write(test.0.join("props/datasets-cut"), "").unwrap();
    let reply = post(&socket, "/Volume.SendPoint", point).await;
    let code = reply.pointer("/Err/code");
    assert!(
        code.is_some() && code != Some(&json!("not_found")),
        "{reply}"
    );
    server.abort();
}

/// A restore asks every Server for its copy, so a listing ZFS cut short answers an error,
/// never "no copy": a degraded Pool's listing can stop early and still exit 0.
#[tokio::test]
async fn inspect_answers_a_cut_listing_as_an_error_not_no_copy() {
    let test = test_dir();
    let (socket, server) = start(&test, USABLE_POOL, &["root", "volume"]);
    let inspect = || post(&socket, "/Volume.Inspect", json!({"name": "data"}));
    let whole = inspect().await;
    assert!(
        whole
            .pointer("/Ok/copy")
            .is_some_and(|copy| !copy.is_null()),
        "{whole}"
    );
    fs::create_dir_all(test.0.join("props")).unwrap();
    fs::write(test.0.join("props/datasets-cut"), "").unwrap();
    let cut = inspect().await;
    assert!(cut.pointer("/Err/code").is_some(), "{cut}");
    server.abort();
}

#[tokio::test]
async fn mirror_holds_answers_each_mirrors_held_snapshots_across_roots() {
    let test = test_dir();
    let (socket, server) = start(&test, USABLE_POOL, &["root", "volume", "sibling"]);
    set_snapshots(&test, ROOT, &[("w-1-3", 3), ("w-1-2", 2), ("b-1", 1)]);
    set_snapshots(&test, "tank/ployz/sibling", &[("w-1-1", 9)]);
    fs::write(
        test.0.join("props").join(ROOT).join("holds"),
        format!(
            "{ROOT}@w-1-3\tployz-mirror:a\n{ROOT}@w-1-2\tployz-mirror:a\n{ROOT}@w-1-2\tployz-mirror:b\n{ROOT}@b-1\tployz-backup\n"
        ),
    )
    .unwrap();

    let reply = post(&socket, "/Ployz.Mirror.Holds", json!({})).await;

    let held: Vec<(String, String, Vec<String>)> = reply
        .get("Ok")
        .and_then(Value::as_array)
        .unwrap_or_else(|| panic!("holds: {reply}"))
        .iter()
        .map(|hold| {
            (
                hold["name"].as_str().unwrap().to_owned(),
                hold["tag"].as_str().unwrap().to_owned(),
                hold["snapshots"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|snapshot| snapshot["name"].as_str().unwrap().to_owned())
                    .collect(),
            )
        })
        .collect();
    assert_eq!(
        held,
        [
            (
                "data".into(),
                "ployz-mirror:a".into(),
                vec!["w-1-3".into(), "w-1-2".into()]
            ),
            ("data".into(), "ployz-mirror:b".into(), vec!["w-1-2".into()]),
        ]
    );
    server.abort();
}

/// A Baton landing of the slot `1` at `point`, as `hand_take` sends it once a receipt names
/// that point of the Volume born as [`BORN`].
pub(super) fn landing(point: &str) -> Value {
    json!({"source": "data", "slot": "1", "into": "data", "origin": BORN, "point": point})
}

/// A slot holding `w-1-1` (guid 11), started as a Mirror here when `mirror` holds.
fn baton_slot(test: &TestDir, mirror: bool) -> (PathBuf, Server) {
    let started = puller(test, &["root", "mirror", "mirror-fs"], 0);
    set_snapshots(test, SLOT_FS, &[("w-1-1", 11)]);
    if mirror {
        set_property(test, SLOT, "ployz:mirror-request", "request-1");
        set_property(test, SLOT, "ployz:mirror-home", "::1");
    }
    started
}

/// A landing makes the Mirror its start made the writer, and the same landing sent again
/// once it landed only makes that root writable again.
#[tokio::test]
async fn a_baton_landing_makes_its_mirror_the_writer_and_a_resend_lands_nothing_more() {
    let test = test_dir();
    let (socket, server) = baton_slot(&test, true);

    let landed = post(&socket, "/Ployz.Mirror.Land", landing("11")).await;
    assert_eq!(landed, json!({"Ok": null}));
    assert_eq!(property(&test, ROOT, "ployz:origin").as_deref(), Some(BORN));
    assert_eq!(property(&test, ROOT, "readonly").as_deref(), Some("off"));
    assert!(!test.0.join("mirror-fs").exists(), "{}", commands(&test));

    let before = commands(&test);
    let again = post(&socket, "/Ployz.Mirror.Land", landing("11")).await;
    assert_eq!(again, json!({"Ok": null}));
    assert_eq!(
        effects(&commands(&test)[before.len()..]),
        [
            format!("zfs inherit mountpoint {ROOT}"),
            format!("zfs set readonly=off {ROOT}"),
        ]
    );
    server.abort();
}

/// A receipt binds only an origin and a point, so a landing that names an old copy a cut
/// parked here and handed to another Server is refused before it touches anything.
#[tokio::test]
async fn a_baton_landing_refuses_a_handed_old_copy_and_changes_nothing() {
    let test = test_dir();
    let (socket, server) = baton_slot(&test, false);
    set_property(&test, SLOT, "ployz:role", "old_copy");
    set_property(&test, SLOT_FS, "ployz:cut", "11");
    set_property(
        &test,
        SLOT_FS,
        "ployz:handed",
        &format!("11:{}", machine_b()),
    );
    let before = state(&test);

    let reply = post(&socket, "/Ployz.Mirror.Land", landing("11")).await;
    assert_eq!(reason(&reply), "no_transition", "{reply}");
    assert!(effects(&commands(&test)).is_empty(), "{}", commands(&test));
    assert_eq!(state(&test), before);
    server.abort();
}
