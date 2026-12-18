//! Helpers the plugin's route tests start from: a plugin over fake ZFS, a puller and a
//! writer's send port, and polling.

#![expect(clippy::disallowed_methods, reason = "tests spawn their own fixtures")]

use std::time::Duration;

use axum::Router;
use tokio::{net::TcpListener, process::Command};

use super::super::storage::{HeldMutation, MutationLock};
use super::super::transfer::{Stop, ZfsChild};
use super::*;

pub(super) const SLOT: &str = "tank/ployz-mirror/data";
pub(super) const SLOT_FS: &str = "tank/ployz-mirror/data/fs";
pub(super) const BORN: &str = "81dabf1205b4218f99ea90cd1fef0a73ab0bbe0c0d3cb8e7d6fb5ed8bb0d1e07";

/// Serves the plugin over fake ZFS with the given marker files present.
pub(super) fn start(
    test: &TestDir,
    pools: &str,
    markers: &[&str],
) -> (PathBuf, tokio::task::JoinHandle<io::Result<()>>) {
    for marker in markers {
        fs::write(test.0.join(marker), "").unwrap();
    }
    let (zpool, zfs) = fake_zfs(&test.0, pools);
    let socket = test.0.join("plugin.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let server = tokio::spawn(serve(listener, VolumeStorage::with_programs(zpool, zfs)));
    (socket, server)
}

/// Writes a ZFS user property the fake will answer for `dataset`.
pub(super) fn set_property(test: &TestDir, dataset: &str, property: &str, value: &str) {
    let directory = test.0.join("props").join(dataset);
    fs::create_dir_all(&directory).unwrap();
    fs::write(directory.join(property), format!("{value}\n")).unwrap();
}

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

/// The port of a send server a slot names as where it was pulled from.
pub(super) fn granting() -> u16 {
    let listener = std::net::TcpListener::bind("[::1]:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let router = Router::new();
    tokio::spawn(axum::serve(TcpListener::from_std(listener).unwrap(), router).into_future());
    port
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

/// The target a receive task a test spawns pulls.
pub(super) fn target() -> ployz_core::SnapshotName {
    "w-1-1".parse().unwrap()
}

/// The mutation a receive starts under, for a test that spawns one without a route.
pub(super) async fn mutation() -> HeldMutation {
    MutationLock::default().lock().await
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
