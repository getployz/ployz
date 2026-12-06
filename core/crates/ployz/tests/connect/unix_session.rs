use super::support::DiscoveryService;
use ployz::{connect::SystemConnector, context::Connection, sdk};
use ployz_core::{MachineId, MachineRpcServer, RpcError};
use ployz_testkit::fake_machine::Fake;
use std::{
    io,
    path::PathBuf,
    process::{Command, Output, Stdio},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{io::AsyncReadExt, time::timeout};
use tonic::codec::CompressionEncoding;

async fn sdk_script_output(
    command: &mut tokio::process::Command,
    deadline: Duration,
) -> io::Result<Output> {
    let temp = std::env::temp_dir().join(format!("ployz-sdk-run-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&temp)?;
    let result = async {
        let mut child = command
            .env("TMPDIR", &temp)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let mut stdout = child.stdout.take().expect("stdout is piped");
        let mut stderr = child.stderr.take().expect("stderr is piped");
        let mut out = Vec::new();
        let mut err = Vec::new();
        let (status, read_out, read_err) = tokio::join!(
            async {
                match timeout(deadline, child.wait()).await {
                    Ok(status) => status,
                    Err(_) => {
                        // Reap Node before removing files it could still be creating.
                        child.kill().await?;
                        Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            "SDK script timed out",
                        ))
                    }
                }
            },
            stdout.read_to_end(&mut out),
            stderr.read_to_end(&mut err),
        );
        read_out?;
        read_err?;
        Ok(Output {
            status: status?,
            stdout: out,
            stderr: err,
        })
    }
    .await;
    // Cleanup precedes error propagation, including spawn failures and timeouts.
    std::fs::remove_dir_all(temp)?;
    result
}

pub(super) struct UnixSession {
    pub(super) directory: String,
    _temp: tempfile::TempDir,
}

pub(super) async fn connect(directory: &str, machine_id: &str) -> Result<sdk::Session, RpcError> {
    sdk::connect_connections(
        vec![Connection::unix(format!("{directory}/{machine_id}.sock")).unwrap()],
        Arc::new(SystemConnector::default()),
    )
    .await
}

impl UnixSession {
    pub(super) async fn assert_sdk_script(
        &self,
        script: &str,
        machine_id: MachineId,
        environment: &[(&str, &str)],
    ) {
        let package = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../ployz-sdk");
        let output = sdk_script_output(
            tokio::process::Command::new("node")
                .arg(package.join("tests").join(script))
                .env("PLOYZ_SDK_ADDON", native_addon())
                .env("PLOYZ_SDK_PACKAGE", package)
                .env("PLOYZ_SOCKET_DIRECTORY", &self.directory)
                .env("PLOYZ_MACHINE_ID", machine_id.as_str())
                .envs(environment.iter().copied()),
            Duration::from_secs(20),
        )
        .await
        .unwrap_or_else(|error| panic!("{script} could not complete: {error}"));
        assert!(
            output.status.success(),
            "{script} failed\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
    }

    pub(super) async fn start() -> Self {
        let temp = tempfile::tempdir().unwrap();
        Self {
            directory: temp.path().to_str().unwrap().to_owned(),
            _temp: temp,
        }
    }

    pub(super) async fn spawn_machine(
        &self,
        machine_id: MachineId,
        service: DiscoveryService,
    ) -> FakeMachine {
        let listener =
            tokio::net::UnixListener::bind(format!("{}/{machine_id}.sock", self.directory))
                .unwrap();
        let sockets = Arc::new(Mutex::new(Vec::new()));
        let accepted = Arc::clone(&sockets);
        let accept = tokio::spawn(async move {
            let mut connections = tokio::task::JoinSet::new();
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                let socket = stream.into_std().unwrap();
                accepted.lock().unwrap().push(socket.try_clone().unwrap());
                let stream = tokio::net::UnixStream::from_std(socket).unwrap();
                let service = service.clone();
                connections.spawn(async move {
                    let _ = tonic::transport::Server::builder()
                        .add_service(
                            MachineRpcServer::new(Fake(service))
                                .send_compressed(CompressionEncoding::Gzip),
                        )
                        .serve_with_incoming(tokio_stream::once(Ok::<_, io::Error>(stream)))
                        .await;
                });
            }
        });
        FakeMachine { accept, sockets }
    }
}

pub(super) struct FakeMachine {
    accept: tokio::task::JoinHandle<()>,
    sockets: Arc<Mutex<Vec<std::os::unix::net::UnixStream>>>,
}
impl FakeMachine {
    pub(super) fn disconnect(&self) {
        self.accept.abort();
        // Tonic owns each accepted connection after the server future is dropped.
        for socket in self.sockets.lock().unwrap().drain(..) {
            let _ = socket.shutdown(std::net::Shutdown::Both);
        }
    }
}
impl Drop for FakeMachine {
    fn drop(&mut self) {
        self.disconnect();
    }
}

fn native_addon() -> PathBuf {
    // CI names the addon its `--all-features` workspace build made. Building `-p ployz-sdk`
    // alone resolves other features, so it would compile the SDK's dependencies again.
    if let Some(addon) = std::env::var_os("PLOYZ_SDK_ADDON") {
        return PathBuf::from(addon);
    }
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let workspace = manifest.join("../..");
    let target = option_env!("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| workspace.join("target"));
    let profile = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    let names = ["libployz_sdk.so", "libployz_sdk.dylib", "ployz_sdk.dll"];
    // Always build: these scripts dial unix sockets, which only the `eval` addon accepts,
    // and a stale default build would refuse them. Fresh, this is a no-op.
    let mut build = Command::new("cargo");
    build.args(["build", "-p", "ployz-sdk", "--locked", "--features", "eval"]);
    if profile == "release" {
        build.arg("--release");
    }
    let status = build
        .current_dir(&workspace)
        .status()
        .expect("cargo build -p ployz-sdk");
    assert!(status.success(), "cargo build -p ployz-sdk failed");
    for name in names {
        let path = target.join(profile).join(name);
        if path.is_file() {
            return path;
        }
    }
    panic!(
        "ployz-sdk cdylib was not produced under {}",
        target.join(profile).display()
    );
}
