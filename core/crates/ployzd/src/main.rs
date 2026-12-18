#[cfg(not(target_os = "linux"))]
compile_error!("ployzd supports Linux only");

use std::{
    io,
    net::SocketAddr,
    path::{Path, PathBuf},
    process::ExitCode,
    time::Duration,
};

use clap::{Parser, Subcommand};
use ployz_core::{
    MachineId, MachineLayout, MachineRelease, MachineSubnet, MachineUpgradeAttemptId,
    NETWORK_CONFLICT_EXIT_STATUS, StoragePreparation, startup_refusal::StartupRefusal,
};
use ployzd::{
    daemon::{ContainerMode, Daemon, DaemonConfig, Error},
    diag,
    installer::{InstallMode, InstallRequest, Readiness},
    machine::LocalMachineStore,
    management::{ManagementConfig, Relay},
    runtime_unit::UnitSupervision,
};
use tokio::{
    io::{AsyncRead, AsyncWrite, AsyncWriteExt, copy, stdin, stdout},
    net::UnixStream,
};

const DIAL_STDIO_SOCKET_TIMEOUT: Duration = Duration::from_secs(20);
const STDOUT_FLUSH_BOUND: Duration = Duration::from_secs(2);

#[derive(Parser)]
#[command(about = "Ployz Machine daemon")]
struct Args {
    #[command(subcommand)]
    command: Option<Command>,
    #[arg(short, long, default_value_os_t = MachineLayout::production().data_dir().to_path_buf())]
    data_dir: PathBuf,
    #[arg(long, default_value_os_t = MachineLayout::production().socket())]
    socket: PathBuf,
    #[arg(long, hide = true)]
    machine_api_address: Option<SocketAddr>,
    /// UDP port of the management transport; tests pass 0 to avoid the fixed port.
    #[arg(long, hide = true, default_value_t = ployz_core::MANAGEMENT_PORT)]
    management_port: u16,
    /// Relay of the management transport: its URL, or `none` for direct paths only.
    #[arg(long, hide = true, value_name = "URL|none")]
    relay: Option<Relay>,
    #[arg(long)]
    containerd_socket: Option<PathBuf>,
    #[arg(long, hide = true)]
    volume_plugin_socket: Option<PathBuf>,
    /// Tracing filter. Overrides `PLOYZ_LOG`. Default: info,hickory_server=warn.
    #[arg(long, value_name = "FILTER")]
    log_level: Option<String>,
}

#[derive(Subcommand)]
enum Command {
    /// Print the daemon version.
    Version,
    /// Read-only preflight for the bootstrap and local First Key commands.
    #[command(hide = true)]
    CheckState,
    /// Bridge standard input/output to the local Machine API socket.
    #[command(hide = true)]
    DialStdio,
    /// Serve the Docker Volume plugin on its systemd socket.
    VolumePlugin,
    /// Sample metrics, settle container exits and ship crash reports.
    Observe,
    /// Serve Internal DNS from the daemon's last publication. The daemon writes the unit.
    #[command(hide = true)]
    Dns {
        #[arg(long)]
        machine: MachineId,
        #[arg(long)]
        subnet: MachineSubnet,
        /// Forward other names here instead of to `/etc/resolv.conf`'s nameservers.
        #[arg(long)]
        upstream: Vec<SocketAddr>,
    },
    /// Execute one accepted Machine upgrade from its transient systemd service.
    #[command(hide = true)]
    UpgradeWorker {
        #[arg(long)]
        attempt: MachineUpgradeAttemptId,
    },
    /// Write this release's systemd unit files for an installer running another release.
    ///
    /// Other releases' installers call these flags; renaming one makes them exit 2 and write their own units.
    #[command(hide = true)]
    InstallUnits {
        #[arg(long)]
        bin_dir: PathBuf,
        #[arg(long)]
        run_dir: PathBuf,
        #[arg(long)]
        systemd_dir: PathBuf,
    },
    /// Arm the First Key a Cluster founded through Ployz Cloud trusts, when this disk holds
    /// none. `ployz server add` runs it over SSH with the key of the computer it runs on.
    #[command(hide = true)]
    ArmFirstKey { line: String },
    /// Install or replace this Machine's daemon release.
    Install(InstallArgs),
}

#[derive(clap::Args)]
struct InstallArgs {
    /// Release channel (stable or beta) or exact published version.
    #[arg(long, default_value = "stable")]
    version: MachineRelease,
    /// Prepare ZFS storage, or leave this Machine stateless.
    #[arg(long, default_value = "none")]
    storage: StoragePreparation,
    /// Replace daemon software only; do not install Docker, OS packages, or prepare storage.
    #[arg(long)]
    software_only: bool,
    /// Write files and units but do not contact or start systemd.
    #[arg(long)]
    install_only: bool,
    /// Add this existing operator to the Ployz service group during host preparation.
    #[arg(long, value_name = "USER")]
    group_user: Option<String>,
    /// Replace a Docker Ployz can't use with Docker's own packages, and turn on its containerd
    /// image store. Docker restarts.
    #[arg(long)]
    replace_docker: bool,
    /// Print what this host is and what blocks Ployz on it, without changing anything.
    #[arg(long, requires = "json", conflicts_with_all = ["software_only", "install_only", "group_user", "storage", "version", "replace_docker"])]
    probe: bool,
    /// Print the probe as JSON.
    #[arg(long, requires = "probe")]
    json: bool,
    /// Install Docker and build ZFS ahead of enroll, without starting Ployz or creating a pool.
    #[arg(long, conflicts_with_all = ["software_only", "install_only", "group_user", "storage", "version", "probe"])]
    prepare: bool,
    /// Build no ZFS during `--prepare`.
    #[arg(long, requires = "prepare")]
    skip_zfs: bool,
    /// Remove what `--prepare` built for ZFS.
    #[arg(long, hide = true, conflicts_with_all = ["software_only", "install_only", "group_user", "storage", "version", "probe", "prepare"])]
    discard_zfs_build: bool,
}

/// What `ployzd install` was asked to do.
enum InstallAction {
    Probe,
    Prepare { skip_zfs: bool },
    DiscardZfsBuild,
    Install(InstallRequest),
}

impl InstallArgs {
    fn action(self) -> io::Result<InstallAction> {
        if self.prepare {
            return Ok(InstallAction::Prepare {
                skip_zfs: self.skip_zfs,
            });
        }
        if self.discard_zfs_build {
            return Ok(InstallAction::DiscardZfsBuild);
        }
        if self.probe {
            return Ok(InstallAction::Probe);
        }
        let mode = if self.install_only {
            self.refuse_host_options("--install-only")?;
            InstallMode::InstallationOnly
        } else if self.software_only {
            self.refuse_host_options("--software-only")?;
            InstallMode::SoftwareOnly
        } else {
            InstallMode::PrepareHost {
                storage: self.storage,
                group_user: self.group_user,
                replace_docker: self.replace_docker,
            }
        };
        Ok(InstallAction::Install(InstallRequest {
            release: self.version,
            mode,
        }))
    }

    /// Refuses the host preparation options a mode that skips host preparation takes.
    fn refuse_host_options(&self, flag: &str) -> io::Result<()> {
        let option = if self.storage != StoragePreparation::None {
            "--storage"
        } else if self.group_user.is_some() {
            "--group-user"
        } else if self.replace_docker {
            "--replace-docker"
        } else {
            return Ok(());
        };
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{flag} cannot be combined with {option}"),
        ))
    }
}

fn main() -> ExitCode {
    ployz_core::ensure_tls_provider();
    let args = Args::parse();
    let dial_stdio = matches!(args.command, Some(Command::DialStdio));
    let runtime = match runtime() {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("{error}", error = ployz_core::error_chain::inline(&error),);
            return ExitCode::FAILURE;
        }
    };
    let code = match runtime.block_on(run(args)) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("{error}");
            for cause in ployz_core::error_chain::causes(&error) {
                eprintln!("  cause: {cause}");
            }
            daemon_error_exit_code(&error)
        }
    };
    if dial_stdio {
        // Its stdin read holds a blocking thread until the client closes stdin.
        runtime.shutdown_background();
    } else {
        runtime.shutdown_timeout(Duration::from_secs(5));
    }
    ployzd::trace::flush();
    code
}

/// The usual main-thread stack; tokio's own threads default to 2 MiB. In a debug build a boot
/// pass that sets a replaced copy Out polls about 2.1 MB of frames (#3092).
const THREAD_STACK: usize = 8 * 1024 * 1024;

fn runtime() -> io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_stack_size(THREAD_STACK)
        .build()
}

/// The release `ployz` staged in `directory`, which is always its own and so this daemon's.
/// Any other request downloads its release.
fn staged_release(
    release: &MachineRelease,
    directory: Option<std::ffi::OsString>,
) -> Option<PathBuf> {
    match release {
        MachineRelease::Exact(version) if version.to_string() == env!("CARGO_PKG_VERSION") => {
            directory.map(PathBuf::from)
        }
        MachineRelease::Stable | MachineRelease::Beta | MachineRelease::Exact(_) => None,
    }
}

fn daemon_error_exit_code(error: &Error) -> ExitCode {
    if error.needs_operator() {
        ExitCode::from(NETWORK_CONFLICT_EXIT_STATUS)
    } else {
        ExitCode::FAILURE
    }
}

async fn run(args: Args) -> Result<ExitCode, Error> {
    if matches!(args.command, Some(Command::Version)) {
        println!("{}", env!("CARGO_PKG_VERSION"));
        return Ok(ExitCode::SUCCESS);
    }
    if matches!(args.command, Some(Command::DialStdio)) {
        dial_stdio(&args.socket).await?;
        return Ok(ExitCode::SUCCESS);
    }
    let run_dir = MachineLayout::run_dir_of(&args.socket);
    if let Some(Command::Dns {
        machine,
        subnet,
        upstream,
    }) = &args.command
    {
        let binding = ployzd::dns::Binding {
            machine: *machine,
            subnet: *subnet,
        };
        ployzd::dns::serve(&run_dir, binding, upstream).await?;
        return Ok(ExitCode::SUCCESS);
    }
    if let Some(Command::UpgradeWorker { attempt }) = args.command {
        ployzd::installer::upgrade::run_worker(attempt, &args.data_dir, &run_dir)
            .await
            .map_err(io::Error::other)?;
        return Ok(ExitCode::SUCCESS);
    }
    let system_install = matches!(args.command, Some(Command::Install(_)))
        && args.data_dir == MachineLayout::production().data_dir();
    if !system_install {
        let record = LocalMachineStore::check_data_dir(&args.data_dir)?;
        match args.command {
            Some(Command::CheckState) => {
                println!("{}", record.is_some_and(|record| record.enrolled()));
                return Ok(ExitCode::SUCCESS);
            }
            None => StartupRefusal::beside(&args.socket).clear(),
            _ => {}
        }
    }
    if let Some(Command::InstallUnits {
        bin_dir,
        run_dir,
        systemd_dir,
    }) = &args.command
    {
        let standard = MachineLayout::production();
        if args.data_dir != standard.data_dir() {
            LocalMachineStore::check_data_dir(standard.data_dir())?;
        }
        ployzd::installer::write_units(bin_dir, run_dir, systemd_dir).map_err(io::Error::other)?;
        if let Err(error) = ployzd::installer::update_cli(bin_dir).await {
            eprintln!(
                "{} stays on its release: {error}",
                bin_dir.join("ployz").display(),
                error = ployz_core::error_chain::inline(&error),
            );
        }
        return Ok(ExitCode::SUCCESS);
    }
    if let Some(Command::ArmFirstKey { line }) = &args.command {
        let line = ployz_core::first_key::LineKey::parse(line).map_err(io::Error::other)?;
        // A disk that already holds a key keeps it: only its own terminal replaces one.
        ployz_core::first_key::FirstKeyFile::beside(&args.data_dir)
            .lock()
            .and_then(|held| held.arm(&line))
            .map_err(io::Error::other)?;
        return Ok(ExitCode::SUCCESS);
    }
    if let Some(Command::Install(install)) = args.command {
        let request = match install.action()? {
            InstallAction::Prepare { skip_zfs } => {
                ployzd::installer::prepare(skip_zfs)
                    .await
                    .map_err(io::Error::other)?;
                return Ok(ExitCode::SUCCESS);
            }
            InstallAction::DiscardZfsBuild => {
                ployzd::installer::discard_zfs_build().map_err(io::Error::other)?;
                return Ok(ExitCode::SUCCESS);
            }
            InstallAction::Probe => {
                println!("{}", ployzd::installer::probe().map_err(io::Error::other)?);
                return Ok(ExitCode::SUCCESS);
            }
            InstallAction::Install(request) => request,
        };
        let release_dir = staged_release(
            &request.release,
            std::env::var_os(ployz_core::RELEASE_DIR_ENV),
        );
        let outcome =
            ployzd::installer::install(request, release_dir, &args.data_dir, &args.socket)
                .await
                .map_err(io::Error::other)?;
        match outcome.readiness {
            Readiness::InstallationOnly => {
                println!(
                    "Ployz {} installed; systemd was not started",
                    outcome.target
                );
            }
            Readiness::Running => {
                println!("Ployz {} is running and ready", outcome.target);
            }
        }
        return Ok(ExitCode::SUCCESS);
    }
    let spans = if args.command.is_none() {
        diag::Spans::Traced
    } else {
        diag::Spans::JournalOnly
    };
    diag::init(args.log_level.as_deref(), spans)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    if matches!(args.command, Some(Command::Observe)) {
        ployzd::observe::run(&args.data_dir).await?;
        return Ok(ExitCode::SUCCESS);
    }
    if matches!(args.command, Some(Command::VolumePlugin)) {
        let socket = ployzd_volplugin::listener(Path::new(ployzd::VOLUME_PLUGIN_SOCKET))?;
        let data = args.data_dir.clone();
        ployzd_volplugin::run(socket.listener, &args.data_dir, &run_dir, move |source| {
            Box::pin(LocalMachineStore::volume_source_disconnect(
                data.clone(),
                source,
            ))
        })
        .await?;
        drop(socket.claim);
        return Ok(ExitCode::SUCCESS);
    }
    let daemon = Daemon::start(DaemonConfig {
        data_dir: args.data_dir,
        socket: args.socket,
        units: UnitSupervision::detect(),
        machine_api_address: args.machine_api_address,
        containerd_socket: args.containerd_socket,
        volume_plugin_socket: args.volume_plugin_socket,
        containers: ContainerMode::Auto,
        management: {
            let defaults = ManagementConfig::default();
            ManagementConfig {
                relay: args.relay.unwrap_or(defaults.relay),
                port: args.management_port,
                ..defaults
            }
        },
    })
    .await?;
    daemon.wait().await?;
    Ok(ExitCode::SUCCESS)
}

async fn dial_stdio(path: &Path) -> io::Result<()> {
    let refusal = StartupRefusal::beside(path);
    let stream = refusal.connect(path, DIAL_STDIO_SOCKET_TIMEOUT).await?;
    // A refusing start closes the connection unread, so a request already sent
    // ends it with a reset rather than an empty close.
    match bridge(stdin(), stdout(), stream).await {
        Ok(sent) if sent > 0 => Ok(()),
        ended => match refusal.read() {
            Some(refusal) => Err(io::Error::other(refusal.to_string())),
            None => ended.map(drop),
        },
    }
}

// The daemon's side closing ends the bridge, so a daemon restart closes the
// SSH session and the client's call fails instead of waiting forever. Stdin
// closing first only half-closes: the reply still flows back. Returns how many
// bytes the daemon sent.
async fn bridge(
    mut input: impl AsyncRead + Unpin,
    mut output: impl AsyncWrite + Unpin,
    stream: UnixStream,
) -> io::Result<u64> {
    let (mut socket_read, mut socket_write) = stream.into_split();
    let forward = async {
        copy(&mut input, &mut socket_write).await?;
        socket_write.shutdown().await?;
        std::future::pending().await
    };
    let back = async {
        let sent = copy(&mut socket_read, &mut output).await?;
        output.flush().await.map(|()| sent)
    };
    let result = tokio::select! {
        result = forward => result,
        result = back => result,
    };
    // Deliver what `back` already wrote, bounded so a stalled reader cannot hold
    // the bridge open; the process exits without waiting on stdout.
    let flushed = tokio::time::timeout(STDOUT_FLUSH_BOUND, output.flush())
        .await
        .unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into()));
    result.and_then(|sent| flushed.map(|()| sent))
}

#[cfg(test)]
mod tests {
    use std::{
        pin::Pin,
        sync::{
            Arc, Mutex,
            atomic::{AtomicBool, Ordering},
        },
        task::{Context, Poll},
    };

    use ployzd::network::NetworkError;
    use tokio::{
        io::{AsyncReadExt, ReadBuf, duplex},
        net::UnixListener,
        sync::Notify,
    };

    use super::*;

    /// Uses about `depth` × 32 KiB of stack in a debug build, the array and its copy.
    fn deep(depth: usize) -> usize {
        let frame = std::hint::black_box([1_u8; 16 * 1024]);
        if depth == 0 {
            return usize::from(frame[0]);
        }
        deep(depth - 1) + usize::from(frame[1])
    }

    #[test]
    fn a_daemon_task_has_room_for_a_deep_poll() {
        let runtime = super::runtime().unwrap();
        let task = runtime.spawn(async { deep(128) });
        assert_eq!(runtime.block_on(task).unwrap(), 129);
    }

    fn release(value: &str) -> MachineRelease {
        MachineRelease::parse(value).unwrap()
    }

    #[test]
    fn only_this_daemons_own_release_installs_from_a_stage() {
        let stage = || Some(std::ffi::OsString::from("/tmp/stage"));
        assert_eq!(
            staged_release(&release(env!("CARGO_PKG_VERSION")), stage()),
            Some(PathBuf::from("/tmp/stage"))
        );
        for other in ["stable", "beta", "0.0.1"] {
            assert_eq!(staged_release(&release(other), stage()), None, "{other}");
        }
    }

    async fn bridged(
        input: impl AsyncRead + Unpin,
        daemon: impl AsyncFnOnce(UnixStream),
    ) -> Vec<u8> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ployz.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let (output, mut client_output) = duplex(64);
        let stream = UnixStream::connect(&path).await.unwrap();
        let daemon = async {
            let (socket, _) = listener.accept().await.unwrap();
            daemon(socket).await;
        };
        let bridged = tokio::time::timeout(Duration::from_secs(5), bridge(input, output, stream));
        let ((), bridged) = tokio::join!(daemon, bridged);
        let sent = bridged
            .expect("bridge outlived the daemon's socket")
            .unwrap();
        let mut seen = Vec::new();
        client_output.read_to_end(&mut seen).await.unwrap();
        assert_eq!(sent, seen.len() as u64);
        seen
    }

    #[tokio::test]
    async fn bridge_ends_when_the_daemon_closes_while_stdin_stays_open() {
        let (_client_input, input) = duplex(64);
        let seen = bridged(input, async |mut socket: UnixStream| {
            socket.write_all(b"reply").await.unwrap();
        })
        .await;
        assert_eq!(seen, b"reply");
    }

    /// Holds written bytes until a flush after `open` is set, like tokio's stdout
    /// with a write still on its blocking thread.
    struct HeldOutput {
        open: Arc<AtomicBool>,
        held: Vec<u8>,
        wrote: Arc<Notify>,
        delivered: Arc<Mutex<Vec<u8>>>,
    }

    impl AsyncWrite for HeldOutput {
        fn poll_write(
            mut self: Pin<&mut Self>,
            _: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            self.held.extend_from_slice(buf);
            self.wrote.notify_one();
            Poll::Ready(Ok(buf.len()))
        }

        fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            if !self.open.load(Ordering::SeqCst) {
                cx.waker().wake_by_ref();
                return Poll::Pending;
            }
            let held = std::mem::take(&mut self.held);
            self.delivered.lock().unwrap().extend(held);
            Poll::Ready(Ok(()))
        }

        fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            self.poll_flush(cx)
        }
    }

    /// Stdin that fails once `broken` is set, notifying `failed` when a read fails.
    struct BreakingInput {
        broken: Arc<AtomicBool>,
        failed: Arc<Notify>,
    }

    impl AsyncRead for BreakingInput {
        fn poll_read(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            _: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            if self.broken.load(Ordering::SeqCst) {
                self.failed.notify_one();
                return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
            }
            cx.waker().wake_by_ref();
            Poll::Pending
        }
    }

    #[tokio::test]
    async fn bridge_delivers_a_held_reply_when_stdin_breaks() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ployz.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let broken = Arc::new(AtomicBool::new(false));
        let open = Arc::new(AtomicBool::new(false));
        let delivered = Arc::new(Mutex::new(Vec::new()));
        let wrote = Arc::new(Notify::new());
        let failed = Arc::new(Notify::new());
        let output = HeldOutput {
            open: Arc::clone(&open),
            held: Vec::new(),
            wrote: Arc::clone(&wrote),
            delivered: Arc::clone(&delivered),
        };
        let input = BreakingInput {
            broken: Arc::clone(&broken),
            failed: Arc::clone(&failed),
        };
        let stream = UnixStream::connect(&path).await.unwrap();
        let (mut socket, _) = listener.accept().await.unwrap();
        socket.write_all(b"reply").await.unwrap();
        // The reply is held when stdin breaks, and the output opens only after the bridge
        // has stopped copying, so only its final flush can deliver the reply.
        let trigger = async {
            wrote.notified().await;
            broken.store(true, Ordering::SeqCst);
            failed.notified().await;
            open.store(true, Ordering::SeqCst);
        };
        let ((), bridged) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(trigger, bridge(input, output, stream))
        })
        .await
        .expect("bridge returned");
        let error = bridged.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
        assert_eq!(*delivered.lock().unwrap(), b"reply");
        drop(socket);
    }

    #[tokio::test]
    async fn bridge_returns_the_reply_sent_after_stdin_closes() {
        let (mut client_input, input) = duplex(64);
        client_input.write_all(b"request").await.unwrap();
        drop(client_input);
        let seen = bridged(input, async |mut socket: UnixStream| {
            let mut request = Vec::new();
            socket.read_to_end(&mut request).await.unwrap();
            assert_eq!(request, b"request");
            socket.write_all(b"reply").await.unwrap();
        })
        .await;
        assert_eq!(seen, b"reply");
    }

    #[test]
    fn network_conflicts_use_the_dedicated_exit_status() {
        let conflict = Error::Network(NetworkError::DockerNetworkConflict {
            reason: "ownership is unproven".into(),
            expected: "expected".into(),
            observed: "observed".into(),
            recovery: "recovery",
        });

        assert_eq!(
            daemon_error_exit_code(&conflict),
            ExitCode::from(NETWORK_CONFLICT_EXIT_STATUS)
        );
        let wireguard = Error::Network(NetworkError::WireGuardConflict {
            reason: "the existing device identity differs from the Machine record",
            recovery: "recovery",
        });
        assert_eq!(
            daemon_error_exit_code(&wireguard),
            ExitCode::from(NETWORK_CONFLICT_EXIT_STATUS)
        );
        assert_eq!(
            daemon_error_exit_code(&Error::RecordOwner(ployzd::machine::RecordOwnerStopped)),
            ExitCode::FAILURE
        );
    }

    fn install(
        version: &str,
        storage: StoragePreparation,
        software_only: bool,
        install_only: bool,
        group_user: Option<&str>,
    ) -> io::Result<InstallRequest> {
        let action = InstallArgs {
            version: release(version),
            storage,
            software_only,
            install_only,
            group_user: group_user.map(str::to_owned),
            replace_docker: false,
            probe: false,
            json: false,
            prepare: false,
            skip_zfs: false,
            discard_zfs_build: false,
        }
        .action()?;
        let InstallAction::Install(request) = action else {
            panic!("an install with no other action installs");
        };
        Ok(request)
    }

    #[test]
    fn install_cli_rejects_host_options_for_modes_that_skip_host_preparation() {
        let zfs = || StoragePreparation::Zfs { device: None };
        for (software_only, install_only, flag) in [
            (true, false, "--software-only"),
            (false, true, "--install-only"),
        ] {
            let storage = install("stable", zfs(), software_only, install_only, None).unwrap_err();
            assert_eq!(storage.kind(), io::ErrorKind::InvalidInput);
            assert_eq!(
                storage.to_string(),
                format!("{flag} cannot be combined with --storage")
            );
            let group = install(
                "stable",
                StoragePreparation::None,
                software_only,
                install_only,
                Some("operator"),
            )
            .unwrap_err();
            assert_eq!(group.kind(), io::ErrorKind::InvalidInput);
            assert_eq!(
                group.to_string(),
                format!("{flag} cannot be combined with --group-user")
            );
        }
    }

    #[test]
    fn install_cli_builds_one_explicit_mode() {
        let replacement = install("1.2.3", StoragePreparation::None, true, true, None).unwrap();
        assert!(matches!(replacement.mode, InstallMode::InstallationOnly));

        let host = install(
            "1.2.3",
            StoragePreparation::Zfs { device: None },
            false,
            false,
            Some("operator"),
        )
        .unwrap();
        assert!(matches!(
            host.mode,
            InstallMode::PrepareHost {
                storage: StoragePreparation::Zfs { device: None },
                group_user: Some(_),
                replace_docker: false,
            }
        ));
    }

    #[test]
    fn install_flags_keep_their_spelling() {
        for argv in [
            &["ployzd", "install", "--probe", "--json"][..],
            &["ployzd", "install", "--prepare", "--skip-zfs"],
            &["ployzd", "install", "--discard-zfs-build"],
            &["ployzd", "install", "--software-only", "--version", "beta"],
            &["ployzd", "install", "--install-only"],
            &[
                "ployzd",
                "install",
                "--storage",
                "none",
                "--group-user",
                "me",
            ],
            &["ployzd", "install", "--storage", "zfs", "--replace-docker"],
        ] {
            assert!(Args::try_parse_from(argv).is_ok(), "{argv:?}");
        }
        for argv in [
            &["ployzd", "install", "--probe"][..],
            &["ployzd", "install", "--probe", "--json", "--replace-docker"],
            &["ployzd", "install", "--probe", "--json", "--prepare"],
            &["ployzd", "install", "--skip-zfs"],
            &["ployzd", "install", "--discard-zfs-build", "--prepare"],
        ] {
            assert!(Args::try_parse_from(argv).is_err(), "{argv:?}");
        }
    }
}
