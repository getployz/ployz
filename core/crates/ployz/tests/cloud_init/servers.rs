//! Network listeners for the fake Machine daemon and Ingress probe.

use std::{
    net::SocketAddr,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use futures_util::StreamExt as _;
use ployz_core::MachineRpcServer;
use ployz_testkit::fake_machine::Fake;
use tokio::net::{TcpListener, UnixListener};
use tokio_stream::wrappers::UnixListenerStream;
use tonic::transport::Server;

use super::JoinDaemon;

pub async fn serve_machine(daemon: JoinDaemon) -> SocketAddr {
    let tcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = tcp.local_addr().unwrap();
    tokio::spawn(
        Server::builder()
            .add_service(MachineRpcServer::new(Fake(daemon)))
            .serve_with_incoming(tokio_stream::wrappers::TcpListenerStream::new(tcp)),
    );
    address
}

/// [`serve_machine`] behind a proxy that closes every open connection each time `daemon`
/// restarts, as a real daemon's restart after its enroll does.
pub async fn serve_restarting_machine(daemon: JoinDaemon) -> SocketAddr {
    let restarts = daemon.restarts();
    let behind = serve_machine(daemon).await;
    let front = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = front.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut inbound, _)) = front.accept().await {
            let mut restarted = restarts.clone();
            restarted.mark_unchanged();
            tokio::spawn(async move {
                let Ok(mut outbound) = tokio::net::TcpStream::connect(behind).await else {
                    return;
                };
                tokio::select! {
                    _ = tokio::io::copy_bidirectional(&mut inbound, &mut outbound) => {}
                    _ = restarted.changed() => {}
                }
            });
        }
    });
    address
}

pub async fn serve_local_machine(daemon: JoinDaemon) -> (String, PathBuf, Arc<AtomicUsize>) {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let socket = std::env::temp_dir().join(format!(
        "ployz-cloud-enroll-{}-{}.sock",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_file(&socket);
    let unix = UnixListener::bind(&socket).unwrap();
    let connections = Arc::new(AtomicUsize::new(0));
    let accepted = Arc::clone(&connections);
    let incoming = UnixListenerStream::new(unix).inspect(move |connection| {
        if connection.is_ok() {
            accepted.fetch_add(1, Ordering::SeqCst);
        }
    });
    tokio::spawn(
        Server::builder()
            .add_service(MachineRpcServer::new(Fake(daemon)))
            .serve_with_incoming(incoming),
    );
    (format!("unix://{}", socket.display()), socket, connections)
}

/// Another Server of the Cluster, served on a socket of its own so it answers only as
/// itself: the connection Cloud's Server Access hands over to it, naming its Machine ID.
pub async fn serve_access(daemon: JoinDaemon) -> serde_json::Value {
    let id = daemon.id();
    let (_, socket, _) = serve_local_machine(daemon).await;
    serde_json::json!({ "machine_id": id, "unix": socket })
}

/// `server add` of the Server at `joiner` with an enrollment token, from a device signed in
/// to `enroll`'s Cloud, whose Server Access hands over `access`: the only way this
/// computer reaches the Cluster's other Servers for Global catch-up.
pub async fn signed_in_join(
    joiner: std::net::SocketAddr,
    enroll: &super::EnrollListen,
    access: Vec<serde_json::Value>,
    extra_args: &[&str],
) -> std::process::Output {
    enroll.reply_cli(
        "/api/cli/server-access",
        [serde_json::json!({ "connections": access, "unreachable": [] })],
    );
    let directory = tempfile::tempdir().unwrap();
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut key = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(directory.path().join("device.key"))
            .unwrap();
        std::io::Write::write_all(&mut key, &DEVICE_SEED).unwrap();
    }
    std::fs::write(
        directory.path().join("cloud.json"),
        serde_json::json!({
            "state": "signed_in",
            "cloud": enroll.url,
            "token": "session-token",
            "account": { "id": "u1", "email": "person@example.com", "name": "Person" },
            "organization": { "id": "o1", "slug": "acme" },
        })
        .to_string(),
    )
    .unwrap();
    let config = directory.path().join("config.yaml");
    cli()
        .args([
            "--ployz-config",
            config.to_str().unwrap(),
            "server",
            "add",
            &format!("ssh://root@{joiner}"),
            "--no-install",
            "--token-file",
            super::token_file(),
            "--cloud-url",
            &enroll.url,
        ])
        .args(extra_args)
        .output()
        .await
        .unwrap()
}

// A fake ssh that pipes `ployzd dial-stdio` to the fake daemon's TCP port, and answers
// the preflight and `ployzd arm-first-key` a Cloud founding runs after the dial.
pub fn cli() -> tokio::process::Command {
    use std::os::unix::fs::PermissionsExt;
    static SSH: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
    let directory = SSH.get_or_init(|| {
        let directory = tempfile::tempdir().unwrap();
        let script = directory.path().join("ssh");
        std::fs::write(
            &script,
            r#"#!/usr/bin/python3
import os, socket, sys, threading
args = sys.argv[1:]
if args[-1] == 'true':
    sys.exit(0)
if args[-1] == 'whoami':
    print('root')
    sys.exit(0)
if args[-1] == 'uname -s; uname -m':
    print('Linux')
    print('x86_64')
    sys.exit(0)
if ' arm-first-key ' in args[-1]:
    sys.exit(0)
assert args[-2:] == ['ployzd', 'dial-stdio'], args
port = int(args[args.index('-p') + 1])
sock = socket.create_connection(('127.0.0.1', port))
def send():
    try:
        while data := os.read(0, 65536):
            sock.sendall(data)
        sock.shutdown(socket.SHUT_WR)
    except OSError:
        pass
threading.Thread(target=send, daemon=True).start()
try:
    while data := sock.recv(65536):
        sys.stdout.buffer.write(data)
        sys.stdout.buffer.flush()
except (OSError, BrokenPipeError):
    pass
"#,
        )
        .unwrap();
        std::fs::set_permissions(script, std::fs::Permissions::from_mode(0o700)).unwrap();
        directory
    });
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_ployz"));
    command.arg("--why=test");
    let paths = std::iter::once(directory.path().to_owned())
        .chain(std::env::split_paths(
            &std::env::var_os("PATH").unwrap_or_default(),
        ))
        .collect::<Vec<_>>();
    command.env("PATH", std::env::join_paths(paths).unwrap());
    // Setup reports are part of what these tests observe.
    command.env_remove("DO_NOT_TRACK");
    command
}

/// [`cli`] as a person's computer that holds a device key, which a join it runs over SSH
/// pins. A computer with no key can't add a Server it reaches over a connection.
pub fn device_cli() -> tokio::process::Command {
    use std::os::unix::fs::OpenOptionsExt;
    static CONFIG: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
    let directory = CONFIG.get_or_init(|| {
        let directory = tempfile::tempdir().unwrap();
        let mut key = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(directory.path().join("device.key"))
            .unwrap();
        std::io::Write::write_all(&mut key, &DEVICE_SEED).unwrap();
        directory
    });
    let mut command = cli();
    command.env("PLOYZ_CONFIG", directory.path().join("config.yaml"));
    command
}

/// The seed of the device key [`device_cli`] holds.
pub const DEVICE_SEED: [u8; 32] = [21; 32];
