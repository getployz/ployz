//! Daemon version synchronization before the Cloud enrollment exchange.

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use clap::ArgMatches;
use serde_json::json;

use super::harness::{
    EnrollListen, JoinDaemon, PAIRING, registration, serve_local_machine, serve_machine,
};

#[derive(Clone, Copy)]
enum InstallOutcome {
    UpdateDaemon,
    LeaveStale,
    Fail(&'static str),
}

/// A stand-in installer that counts calls into `calls` instead of provisioning.
fn recording_installer(
    daemon: JoinDaemon,
    outcome: InstallOutcome,
    calls: Arc<AtomicUsize>,
) -> impl Fn(ployz::handlers::Installation) -> std::future::Ready<Result<(), ployz::handlers::Error>>
{
    move |_| {
        calls.fetch_add(1, Ordering::SeqCst);
        std::future::ready(match outcome {
            InstallOutcome::UpdateDaemon => {
                daemon.set_daemon_version(env!("CARGO_PKG_VERSION"));
                Ok(())
            }
            InstallOutcome::LeaveStale => Ok(()),
            InstallOutcome::Fail(message) => Err(ployz::handlers::Error::usage(message)),
        })
    }
}

fn enroll_matches(connect: &str, cloud_url: &str) -> ArgMatches {
    enroll_matches_with_storage(connect, cloud_url, "zfs")
}

fn enroll_matches_with_storage(connect: &str, cloud_url: &str, storage: &str) -> ArgMatches {
    ployz::cli::command()
        .try_get_matches_from([
            "ployz",
            "--connect",
            connect,
            "server",
            "add",
            "--token-file",
            super::harness::token_file(),
            "--cloud-url",
            cloud_url,
            "--name",
            "joiner",
            "--storage",
            storage,
            "--accepts-ingress=false",
            "--yes",
        ])
        .unwrap()
}

#[tokio::test]
async fn cloud_enroll_retains_a_named_device_through_the_legacy_cloud_reply() {
    let mut registration = registration();
    registration.assigned_machine.accepts_ingress = false;
    let enroll = EnrollListen::start(json!({
        "kind": "join", "storage": "zfs", "pairing": { "secret": PAIRING },
        "registration": registration,
    }))
    .await;
    let daemon = JoinDaemon::new(registration);
    let (connect, socket, _) = serve_local_machine(daemon).await;
    let prepared = Arc::new(std::sync::Mutex::new(Vec::new()));
    let observed = Arc::clone(&prepared);
    let result = run_enroll(
        enroll_matches_with_storage(&connect, &enroll.url, "zfs:/dev/vdb"),
        move |installation| {
            observed.lock().unwrap().push(installation);
            std::future::ready(Ok(()))
        },
    )
    .await;
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(
        *prepared.lock().unwrap(),
        [ployz::handlers::Installation::Host(
            ployz_core::StoragePreparation::Zfs {
                device: Some(ployz_core::ZfsDevice::parse("/dev/vdb").unwrap())
            }
        )]
    );
    std::fs::remove_file(socket).unwrap();
}

async fn run_enroll(
    matches: ArgMatches,
    install: impl Fn(
        ployz::handlers::Installation,
    ) -> std::future::Ready<Result<(), ployz::handlers::Error>>
    + Send
    + 'static,
) -> Result<(), ployz::handlers::Error> {
    tokio::task::spawn_blocking(move || {
        ployz::handlers::cloud_enroll_with_installer(&matches, &install)
    })
    .await
    .unwrap()
}

async fn enroll_locally(
    daemon_version: &str,
    outcome: InstallOutcome,
) -> (
    Result<(), ployz::handlers::Error>,
    Arc<AtomicUsize>,
    Arc<AtomicUsize>,
) {
    enroll_locally_with_storage(daemon_version, outcome, "none").await
}

async fn enroll_locally_with_storage(
    daemon_version: &str,
    outcome: InstallOutcome,
    storage: &str,
) -> (
    Result<(), ployz::handlers::Error>,
    Arc<AtomicUsize>,
    Arc<AtomicUsize>,
) {
    let mut registration = registration();
    registration.assigned_machine.accepts_ingress = false;
    let pairing = json!({ "secret": PAIRING });
    let enroll = EnrollListen::start(json!({
        "kind": "join",
        "storage": storage,
        "pairing": pairing,
        "registration": registration,
    }))
    .await;
    let daemon = JoinDaemon::new(registration);
    daemon.set_daemon_version(daemon_version);
    let (connect, socket, connections) = serve_local_machine(daemon.clone()).await;
    let calls = Arc::<AtomicUsize>::default();
    let installer = recording_installer(daemon.clone(), outcome, Arc::clone(&calls));
    let result = run_enroll(enroll_matches(&connect, &enroll.url), installer).await;
    let _ = std::fs::remove_file(socket);
    (result, calls, connections)
}

#[tokio::test]
async fn zfs_preparation_reconnects_after_restarting_a_matching_daemon() {
    let (result, calls, connections) = enroll_locally_with_storage(
        env!("CARGO_PKG_VERSION"),
        InstallOutcome::UpdateDaemon,
        "zfs",
    )
    .await;

    assert!(result.is_ok(), "{result:?}");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(
        connections.load(Ordering::SeqCst) >= 2,
        "enrollment must reconnect after storage preparation restarts the daemon"
    );
}

#[tokio::test]
async fn matching_daemon_installs_nothing() {
    let (result, calls, _) =
        enroll_locally(env!("CARGO_PKG_VERSION"), InstallOutcome::UpdateDaemon).await;

    assert!(result.is_ok(), "{result:?}");
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_daemon_on_another_line_is_left_in_place() {
    for version in ["0.4.0", "2.0.0", ""] {
        let (result, calls, _) = enroll_locally(version, InstallOutcome::UpdateDaemon).await;
        assert_eq!(
            result.unwrap_err().report().code,
            ployz_core::RpcErrorCode::Unsupported
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }
}

#[tokio::test]
async fn mismatched_daemon_is_reinstalled_without_preparing_storage() {
    let (result, calls, connections) =
        enroll_locally("0.5.0-beta.0", InstallOutcome::UpdateDaemon).await;

    assert!(result.is_ok(), "{result:?}");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(
        connections.load(Ordering::SeqCst) >= 2,
        "enrollment must reconnect after the installer restarts the daemon"
    );
}

#[tokio::test]
async fn installer_failure_is_returned_before_enrollment() {
    let (result, calls, _) =
        enroll_locally("0.5.0-beta.0", InstallOutcome::Fail("installer failed")).await;

    assert_eq!(result.unwrap_err().to_string(), "installer failed");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn stale_daemon_after_installation_is_rejected() {
    let (result, _, _) = enroll_locally("0.5.0-beta.0", InstallOutcome::LeaveStale).await;

    assert_eq!(
        result.unwrap_err().to_string(),
        format!(
            "daemon version remained 0.5.0-beta.0 after installing CLI version {}",
            env!("CARGO_PKG_VERSION")
        )
    );
}

#[tokio::test]
async fn remote_mismatch_is_rejected_without_mutating_the_local_machine() {
    let registration = registration();
    let daemon = JoinDaemon::new(registration);
    daemon.set_daemon_version("0.5.0-beta.0");
    let address = serve_machine(daemon.clone()).await;
    let connect = format!("tcp://{address}");
    let calls = Arc::<AtomicUsize>::default();
    let installer = recording_installer(daemon, InstallOutcome::UpdateDaemon, Arc::clone(&calls));
    let result = run_enroll(enroll_matches(&connect, "http://127.0.0.1:9"), installer).await;

    assert_eq!(
        result.unwrap_err().to_string(),
        format!(
            "daemon version synchronization requires running ployz server add on the Server itself; connected through {connect}"
        )
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_missing_explicit_local_socket_installs_the_daemon_before_enrollment() {
    let mut registration = registration();
    registration.assigned_machine.accepts_ingress = false;
    let enroll = EnrollListen::start(json!({
        "kind": "join",
        "storage": "none",
        "pairing": { "secret": PAIRING },
        "registration": registration,
    }))
    .await;
    let daemon = JoinDaemon::new(registration);
    let (_, serving_socket, connections) = serve_local_machine(daemon).await;
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("not-installed.sock");
    let connect = format!("unix://{}", socket.display());
    let calls = Arc::<AtomicUsize>::default();
    let installs = Arc::clone(&calls);
    let installed_socket = serving_socket.clone();
    let installer = move |installation| {
        assert!(matches!(
            installation,
            ployz::handlers::Installation::Host(ployz_core::StoragePreparation::None)
        ));
        installs.fetch_add(1, Ordering::SeqCst);
        std::os::unix::fs::symlink(&installed_socket, &socket).unwrap();
        std::future::ready(Ok(()))
    };

    let result = run_enroll(enroll_matches(&connect, &enroll.url), installer).await;

    assert!(result.is_ok(), "{result:?}");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(connections.load(Ordering::SeqCst) > 0);
    std::fs::remove_file(serving_socket).unwrap();
}
