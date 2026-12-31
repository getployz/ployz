mod build_grant;
pub mod diagnostics;
mod management;
mod rule_runner;
mod ssh_sessions;

pub use build_grant::{GrantRegistry, open_grant_registry};
pub use management::{ManagementRelay, management_proof};
use management::{connect_management, dial_tunnel};
use ployz_core::{
    error_chain,
    startup_refusal::{Refusal, StartupRefusal},
};
pub use rule_runner::ask_rule_runner;

use std::{
    borrow::Cow,
    fmt,
    future::Future,
    io,
    path::{Path, PathBuf},
    pin::Pin,
    process::Stdio,
    task::{Context as TaskContext, Poll},
    time::Duration,
};

use hyper_util::rt::TokioIo;
use ployz_core::{CodecError, MachineId, MachineTarget, Retry, RpcError, RpcErrorCode};
use serde_json::{Value, json};
use thiserror::Error;
use tokio::{
    io::{AsyncRead, AsyncReadExt as _, AsyncWrite, ReadBuf},
    net::{TcpStream, UnixStream},
    process::{Child, ChildStderr, ChildStdin, ChildStdout, Command},
    sync::oneshot,
};
use tonic::transport::{Channel, Endpoint};

use crate::coded::Coded;
use crate::context::{
    Config, ConfigError, Connection, ConnectionError, ConnectionSource, ContextError,
    SelectedConnections, Transport, expand_home, select_connections,
};

pub const UNARY_RETRY_DELAYS: [Duration; 3] = [
    Duration::from_millis(500),
    Duration::from_millis(1500),
    Duration::from_secs(4),
];

/// How long a dial to a Server only an entry's listing named may take.
pub(crate) const LISTED_DIAL_CAP: Duration = Duration::from_secs(3);

pub const TARGET_RPC_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a listing of the buckets may take: the Server reads a manifest per backup.
pub const BACKUP_LISTING_TIMEOUT: Duration = Duration::from_secs(120);
pub const PROGRESS_IDLE_WINDOW: Duration = Duration::from_secs(10);

/// How long a targeted read waits before the target counts as silent.
#[must_use]
pub fn target_read_timeout() -> Duration {
    crate::env::seconds(crate::env::TARGET_READ_TIMEOUT_SECONDS).unwrap_or(TARGET_RPC_TIMEOUT)
}

/// [`target_read_timeout`] for a read that only shows what runs, such as `ps`: a Server
/// that just died holds the answer this long, not 10 s. Deploys, drains and removals act
/// on what they read, so they keep the longer wait.
#[must_use]
pub fn observe_read_timeout() -> Duration {
    crate::env::seconds(crate::env::TARGET_READ_TIMEOUT_SECONDS).unwrap_or(OBSERVE_READ_TIMEOUT)
}

const OBSERVE_READ_TIMEOUT: Duration = Duration::from_secs(3);

/// While a call is open, the client pings the entry daemon after this long without a
/// read, and fails an open call within interval + timeout of its last read: an entry
/// that lost power or its network ends a Deploy instead of hanging it.
const KEEP_ALIVE_INTERVAL: Duration = Duration::from_secs(10);
/// A ping or its answer queues behind up to [`ployz_core::RPC_STREAM_WINDOW_BYTES`] of
/// unread data per call, so this also sets the slowest link a call survives: about
/// 17 KB/s.
const KEEP_ALIVE_TIMEOUT: Duration = Duration::from_secs(60);

/// Bounds how long a connect waits for the entry daemon to confirm itself.
///
/// A socket-activated daemon accepts connects before it serves; this bound is
/// what keeps a starting daemon from hanging the CLI.
pub const CONNECT_CONFIRM_TIMEOUT: Duration = Duration::from_secs(5);

/// How long a Management dial or tunnel open through the relay may take.
const MANAGEMENT_DIAL_TIMEOUT: Duration = Duration::from_secs(15);

/// The SSH setup budget when the caller sets none, and `--ssh-timeout`'s default.
pub const DEFAULT_SSH_TIMEOUT: Duration = Duration::from_secs(20);

pub trait ProxyStream: AsyncRead + AsyncWrite + Send + Unpin {}

impl<T: AsyncRead + AsyncWrite + Send + Unpin> ProxyStream for T {}

pub type BoxProxyStream = Box<dyn ProxyStream>;

// Object-safe for `Arc<dyn Connector>` in Client; native async fn is not dyn-safe.
#[tonic::async_trait]
pub trait Connector: Send + Sync {
    async fn connect(&self, connection: &Connection) -> Result<Channel, ConnectError>;

    /// [`Self::connect`] for a dial started beside another still in flight. Either
    /// may lose and be dropped, so this one must leave nothing behind when it is.
    async fn connect_beside(&self, connection: &Connection) -> Result<Channel, ConnectError> {
        self.connect(connection).await
    }

    async fn dial_proxy(
        &self,
        connection: &Connection,
        network: &str,
        address: &str,
    ) -> Result<BoxProxyStream, ConnectError>;
}

#[derive(Clone, Debug)]
pub struct SystemConnector {
    ssh_program: PathBuf,
    ssh_timeout: Duration,
    relay: ManagementRelay,
}

impl Default for SystemConnector {
    fn default() -> Self {
        Self::new("ssh")
    }
}

impl SystemConnector {
    pub fn new(ssh_program: impl Into<PathBuf>) -> Self {
        Self {
            ssh_program: ssh_program.into(),
            ssh_timeout: DEFAULT_SSH_TIMEOUT,
            relay: ManagementRelay::default(),
        }
    }

    /// Dial the management transport through `relay` instead of the compiled default.
    #[must_use]
    pub fn with_management_relay(mut self, relay: ManagementRelay) -> Self {
        self.relay = relay;
        self
    }

    /// Set the budget for SSH connection establishment, including the probe.
    #[must_use]
    pub fn with_ssh_timeout(mut self, timeout: Duration) -> Self {
        self.ssh_timeout = timeout;
        self
    }

    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn ssh_args_for_test(&self, destination: &crate::context::SshDestination) -> Vec<String> {
        ssh_args(destination, None, None, SshMaster::Share, self.ssh_timeout)
    }
}

impl SystemConnector {
    async fn dial(
        &self,
        connection: &Connection,
        master: SshMaster,
    ) -> Result<Channel, ConnectError> {
        match connection.transport() {
            Transport::Management(capability) => tokio::time::timeout(
                MANAGEMENT_DIAL_TIMEOUT,
                connect_management(capability, connection.address_hints(), &self.relay),
            )
            .await
            .map_err(|_| {
                io::Error::new(io::ErrorKind::TimedOut, "management connection timed out")
            })?,
            Transport::Tcp(address) => connect_endpoint(format!("http://{address}")).await,
            Transport::Unix(path) => connect_local(path).await,
            Transport::Ssh {
                destination,
                key_file,
            } => {
                let locks = control_path()
                    .and_then(|path| ssh_sessions::SessionLocks::beside(&path, destination));
                let session = match &locks {
                    Some(locks) => Some(locks.session().await?),
                    None => None,
                };
                tokio::time::timeout(
                    self.ssh_timeout,
                    connect_ssh(
                        destination,
                        key_file.as_deref(),
                        &self.ssh_program,
                        self.ssh_timeout,
                        master,
                        locks.as_ref(),
                        session,
                    ),
                )
                .await
                .map_err(|_| {
                    io::Error::new(
                        io::ErrorKind::TimedOut,
                        format!(
                            "SSH connection to {} timed out after {} seconds; a slow or distant Server may need --ssh-timeout 60",
                            destination.target(),
                            self.ssh_timeout.as_secs()
                        ),
                    )
                })?
            }
        }
    }
}

#[tonic::async_trait]
impl Connector for SystemConnector {
    async fn connect(&self, connection: &Connection) -> Result<Channel, ConnectError> {
        self.dial(connection, SshMaster::Share).await
    }

    async fn connect_beside(&self, connection: &Connection) -> Result<Channel, ConnectError> {
        self.dial(connection, SshMaster::ReuseOnly).await
    }

    async fn dial_proxy(
        &self,
        connection: &Connection,
        network: &str,
        address: &str,
    ) -> Result<BoxProxyStream, ConnectError> {
        if network != "tcp" {
            return Err(ConnectError::UnsupportedNetwork(network.into()));
        }
        match connection.transport() {
            Transport::Management(capability) => tokio::time::timeout(
                MANAGEMENT_DIAL_TIMEOUT,
                dial_tunnel(capability, connection.address_hints(), &self.relay, address),
            )
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "tunnel open timed out"))?,
            Transport::Tcp(_) => Err(ConnectError::ProxyUnsupported(connection.shown())),
            Transport::Unix(_) => TcpStream::connect(address)
                .await
                .map(|stream| Box::new(stream) as BoxProxyStream)
                .map_err(ConnectError::from),
            Transport::Ssh {
                destination,
                key_file,
            } => {
                let mut args = ssh_base_args(
                    destination,
                    key_file.as_deref(),
                    control_path().as_deref(),
                    SshMaster::Share,
                    self.ssh_timeout,
                );
                args.extend(["-W".into(), address.into(), destination.target().into()]);
                spawn_child(&self.ssh_program, &args)
                    .map(|stream| Box::new(stream) as BoxProxyStream)
                    .map_err(ConnectError::from_ssh_spawn)
            }
        }
    }
}

/// The one stream a [`connect_stream`] channel runs on has closed, so no call on
/// that channel reaches a daemon again; only a redial does.
#[derive(Debug, Error)]
#[error("connection to the daemon closed")]
struct SessionClosed;

const SESSION_CLOSED_REASON: &str = "session_closed";
const INTERRUPTED_CALL: &str = "interrupted_call";

/// A local transport failure ended an in-flight call with no retryable status.
/// Its public code is Unavailable, but only the operation can decide to resend it.
#[must_use]
pub fn interrupted_call(error: &RpcError) -> bool {
    error.details.get("reason").and_then(Value::as_str) == Some(INTERRUPTED_CALL)
}

/// No connection in this client's route set names the target. Restarting a Server
/// cannot give the client a route it never held.
#[must_use]
pub fn missing_route(error: &RpcError) -> bool {
    error.never_reached() && error.details.get("route").and_then(Value::as_str) == Some("none")
}

/// The call failed on a channel whose one stream had closed: resending it on
/// that channel can never reach a daemon.
pub fn on_closed_session(error: &RpcError) -> bool {
    error.details.get("reason").and_then(Value::as_str) == Some(SESSION_CLOSED_REASON)
}

#[cfg(any(test, feature = "test-support"))]
#[must_use]
pub fn closed_session_error() -> RpcError {
    TransportError {
        origin: Origin::SessionClosed,
        ..TransportError::from(tonic::Status::unavailable("transport error"))
    }
    .to_rpc_error()
}

fn configure_endpoint(endpoint: Endpoint, timeout: Duration) -> Result<Endpoint, ConnectError> {
    Ok(endpoint
        .user_agent(ployz_core::CLIENT_USER_AGENT)?
        .connect_timeout(timeout)
        .http2_keep_alive_interval(KEEP_ALIVE_INTERVAL)
        .keep_alive_timeout(KEEP_ALIVE_TIMEOUT)
        .initial_stream_window_size(ployz_core::RPC_STREAM_WINDOW_BYTES)
        .initial_connection_window_size(ployz_core::RPC_CONNECTION_WINDOW_BYTES))
}

pub(crate) async fn connect_stream(
    stream: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
    timeout: Duration,
) -> Result<Channel, ConnectError> {
    let mut stream = Some(stream);
    configure_endpoint(Endpoint::from_static("http://[::]:50051"), timeout)?
        .connect_with_connector(tower::service_fn(move |_| {
            // A redial must pass shared Machine confirmation before another RPC.
            // Let Client decide whether the failed operation may be retried.
            std::future::ready(
                stream
                    .take()
                    .map(TokioIo::new)
                    .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, SessionClosed)),
            )
        }))
        .await
        .map_err(ConnectError::from)
}

async fn connect_endpoint(target: String) -> Result<Channel, ConnectError> {
    configure_endpoint(Endpoint::from_shared(target)?, Duration::from_secs(5))?
        .tcp_nodelay(true)
        .connect()
        .await
        .map_err(ConnectError::from)
}

async fn connect_local(path: &Path) -> Result<Channel, ConnectError> {
    let path = path.to_owned();
    configure_endpoint(
        Endpoint::from_static("http://[::]:50051"),
        Duration::from_secs(5),
    )?
    .connect_with_connector(tower::service_fn(move |_| {
        let path = path.clone();
        async move {
            let refusal = path.parent().map(StartupRefusal::new);
            match UnixStream::connect(&path).await {
                Ok(stream) => Ok(TokioIo::new(LocalDaemon { stream, refusal })),
                Err(error) => Err(match &refusal {
                    Some(refusal) => refusal.naming(error),
                    None => error,
                }),
            }
        }
    }))
    .await
    .map_err(ConnectError::from)
}

/// A local daemon's socket. A start that refuses closes the connection that
/// started it unanswered, so the stream's end names the refusal it left.
struct LocalDaemon {
    stream: UnixStream,
    refusal: Option<StartupRefusal>,
}

impl LocalDaemon {
    fn ended<T>(&self, ended: io::Result<T>) -> io::Result<T> {
        match self.refusal.as_ref().and_then(StartupRefusal::read) {
            Some(refusal) => Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                refusal.to_string(),
            )),
            None => ended,
        }
    }
}

impl AsyncRead for LocalDaemon {
    fn poll_read(
        mut self: Pin<&mut Self>,
        context: &mut TaskContext<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buffer.filled().len();
        match std::task::ready!(Pin::new(&mut self.stream).poll_read(context, buffer)) {
            Ok(()) if buffer.filled().len() == before && buffer.remaining() > 0 => {
                Poll::Ready(self.ended(Ok(())))
            }
            Err(error) => Poll::Ready(self.ended(Err(error))),
            read => Poll::Ready(read),
        }
    }
}

impl AsyncWrite for LocalDaemon {
    fn poll_write(
        mut self: Pin<&mut Self>,
        context: &mut TaskContext<'_>,
        buffer: &[u8],
    ) -> Poll<io::Result<usize>> {
        match std::task::ready!(Pin::new(&mut self.stream).poll_write(context, buffer)) {
            Err(error) => Poll::Ready(self.ended(Err(error))),
            written => Poll::Ready(written),
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, context: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(context)
    }

    fn poll_shutdown(
        mut self: Pin<&mut Self>,
        context: &mut TaskContext<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(context)
    }
}

async fn connect_ssh(
    destination: &crate::context::SshDestination,
    key_file: Option<&Path>,
    program: &Path,
    timeout: Duration,
    master: SshMaster,
    locks: Option<&ssh_sessions::SessionLocks>,
    session: Option<ssh_sessions::SessionSlot>,
) -> Result<Channel, ConnectError> {
    let control_path = control_path();
    let starting = match (locks, master) {
        (Some(locks), SshMaster::Share) => Some(locks.shared_connection_turn().await?),
        _ => None,
    };
    let mut probe_args = ssh_base_args(
        destination,
        key_file,
        control_path.as_deref(),
        master,
        timeout,
    );
    probe_args.extend([destination.target().into(), "true".into()]);
    let output = Command::new(program)
        .args(&probe_args)
        .stdin(Stdio::null())
        .process_group(0)
        .kill_on_drop(true)
        .output()
        .await
        .map_err(ConnectError::from_ssh_spawn)?;
    drop(starting);
    if !output.status.success() {
        // Only what the text says went wrong goes on: ssh repeats the destination as typed,
        // and its user may be a session token.
        return Err(ConnectError::SshProbe {
            target: crate::context::redacted(destination.target()),
            status: output.status,
            failure: SshFailure::of(&String::from_utf8_lossy(&output.stderr)),
        });
    }
    let args = ssh_args(
        destination,
        key_file,
        control_path.as_deref(),
        master,
        timeout,
    );
    connect_stream(spawn_session(program, &args, session)?, timeout).await
}

fn ssh_args(
    destination: &crate::context::SshDestination,
    key_file: Option<&Path>,
    control_path: Option<&Path>,
    master: SshMaster,
    timeout: Duration,
) -> Vec<String> {
    let mut args = ssh_base_args(destination, key_file, control_path, master, timeout);
    args.extend([
        destination.target().into(),
        "ployzd".into(),
        "dial-stdio".into(),
    ]);
    args
}

#[must_use]
pub fn ssh_base_args(
    destination: &crate::context::SshDestination,
    key_file: Option<&Path>,
    control_path: Option<&Path>,
    master: SshMaster,
    timeout: Duration,
) -> Vec<String> {
    let mut args = ssh_control_args(control_path, master);
    args.extend([
        "-o".into(),
        format!("ConnectTimeout={}", timeout.as_secs().max(1)),
        "-o".into(),
        "BatchMode=yes".into(),
        "-o".into(),
        "StrictHostKeyChecking=accept-new".into(),
        "-T".into(),
    ]);
    if let Some(port) = destination.port() {
        args.extend(["-p".into(), port.to_string()]);
    }
    if let Some(path) = key_file {
        args.extend(["-i".into(), expand_home(path).display().to_string()]);
    }
    args
}

/// How an SSH dial uses the master at its control path.
#[derive(Clone, Copy, Debug)]
pub enum SshMaster {
    /// Reuse a running master, or start one that serves later commands for 10 minutes.
    Share,
    /// Reuse a running master but start none. A master forks away from the dial, so
    /// one started by a dial that is then dropped would outlive it.
    ReuseOnly,
}

/// OpenSSH multiplexing options shared by provisioning and management connections.
#[must_use]
pub fn ssh_control_args(control_path: Option<&Path>, master: SshMaster) -> Vec<String> {
    let Some(path) = control_path else {
        return Vec::new();
    };
    let control_path = format!("ControlPath={}", path.display());
    match master {
        SshMaster::Share => vec![
            "-o".into(),
            "ControlMaster=auto".into(),
            "-o".into(),
            control_path,
            "-o".into(),
            "ControlPersist=10m".into(),
        ],
        SshMaster::ReuseOnly => vec![
            "-o".into(),
            "ControlMaster=no".into(),
            "-o".into(),
            control_path,
        ],
    }
}

/// Select the existing runtime or SSH directory for shared control sockets.
pub fn control_path() -> Option<PathBuf> {
    if let Some(directory) = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from)
        && directory.is_dir()
    {
        return Some(directory.join("ployz_ssh_%C.sock"));
    }
    let directory = std::env::var_os("HOME").map(PathBuf::from)?.join(".ssh");
    directory
        .is_dir()
        .then(|| directory.join("ployz_ssh_%C.sock"))
}

/// A child stream whose end passes straight through, as an `ssh -W` forward's
/// must: that ssh lives on after the target closes, until our side closes.
fn spawn_child(program: &Path, args: &[String]) -> io::Result<ChildIo> {
    let (reader, writer, child) = spawn_piped(program, args, Stdio::null())?;
    Ok(ChildIo {
        reader,
        writer: Some(writer),
        exit: Some(ChildExit::Ended { child, said: None }),
        _session: None,
    })
}

/// A child stream that ends, when the child exits unsuccessfully, with the
/// last line it wrote to stderr: a remote `ployzd dial-stdio` says there why.
fn spawn_session(
    program: &Path,
    args: &[String],
    session: Option<ssh_sessions::SessionSlot>,
) -> io::Result<ChildIo> {
    let (reader, writer, mut child) = spawn_piped(program, args, Stdio::piped())?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| io::Error::other("child stderr was not piped"))?;
    Ok(ChildIo {
        reader,
        writer: Some(writer),
        exit: Some(ChildExit::Running {
            child,
            stderr: drain_stderr(stderr),
        }),
        _session: session,
    })
}

fn spawn_piped(
    program: &Path,
    args: &[String],
    stderr: Stdio,
) -> io::Result<(ChildStdout, ChildStdin, Child)> {
    // A terminal Ctrl-C signals the whole foreground process group. The transport
    // stays out of it so a cancelled command can still clean up over it.
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(stderr)
        .process_group(0)
        .kill_on_drop(true)
        .spawn()?;
    let reader = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("child stdout was not piped"))?;
    let writer = child
        .stdin
        .take()
        .ok_or_else(|| io::Error::other("child stdin was not piped"))?;
    Ok((reader, writer, child))
}

/// How long a stream that ended waits for its child to exit and say why.
const CHILD_EXIT_GRACE: Duration = Duration::from_secs(1);
const CHILD_STDERR_KEPT: usize = 4096;

/// Reads `stderr` to its end, so the child never blocks on a full pipe, and
/// sends the last [`CHILD_STDERR_KEPT`] bytes.
fn drain_stderr(mut stderr: ChildStderr) -> oneshot::Receiver<Vec<u8>> {
    let (sender, receiver) = oneshot::channel();
    tokio::spawn(async move {
        let (mut kept, mut chunk) = (Vec::new(), [0; 1024]);
        while let Ok(read @ 1..) = stderr.read(&mut chunk).await {
            kept.extend(chunk.iter().take(read));
            kept.drain(..kept.len().saturating_sub(CHILD_STDERR_KEPT));
        }
        let _ = sender.send(kept);
    });
    receiver
}

type Ending = Pin<Box<dyn Future<Output = (Child, Option<String>)> + Send>>;

/// The SSH child behind a [`ChildIo`], and once its stream ended, why. A remote
/// `ployzd dial-stdio` that fails, as when the daemon refused to start, says
/// why on stderr and exits non-zero.
enum ChildExit {
    Running {
        child: Child,
        stderr: oneshot::Receiver<Vec<u8>>,
    },
    Ending(Ending),
    Ended {
        child: Child,
        said: Option<String>,
    },
}

/// The last line `child` wrote to stderr, when it exits unsuccessfully within
/// [`CHILD_EXIT_GRACE`]. A clean exit's stderr holds only SSH's own notes.
async fn last_words(
    mut child: Child,
    stderr: oneshot::Receiver<Vec<u8>>,
) -> (Child, Option<String>) {
    let failed = matches!(
        tokio::time::timeout(CHILD_EXIT_GRACE, child.wait()).await,
        Ok(Ok(status)) if !status.success()
    );
    let said = match failed {
        true => tokio::time::timeout(CHILD_EXIT_GRACE, stderr)
            .await
            .ok()
            .and_then(Result::ok)
            .and_then(|kept| {
                String::from_utf8_lossy(&kept)
                    .lines()
                    .map(str::trim)
                    .rfind(|line| !line.is_empty())
                    .map(str::to_owned)
            }),
        false => None,
    };
    (child, said)
}

struct ChildIo {
    reader: ChildStdout,
    writer: Option<ChildStdin>,
    exit: Option<ChildExit>,
    _session: Option<ssh_sessions::SessionSlot>,
}

impl ChildIo {
    /// `ended`, or once the child exits, the error it gave for ending the stream.
    fn poll_ended<T>(
        &mut self,
        context: &mut TaskContext<'_>,
        ended: io::Result<T>,
    ) -> Poll<io::Result<T>> {
        loop {
            match self.exit.take() {
                Some(ChildExit::Running { child, stderr }) => {
                    self.exit = Some(ChildExit::Ending(Box::pin(last_words(child, stderr))));
                }
                Some(ChildExit::Ending(mut ending)) => match ending.as_mut().poll(context) {
                    Poll::Ready((child, said)) => {
                        self.exit = Some(ChildExit::Ended { child, said })
                    }
                    Poll::Pending => {
                        self.exit = Some(ChildExit::Ending(ending));
                        return Poll::Pending;
                    }
                },
                Some(ChildExit::Ended { child, said }) => {
                    let error = said
                        .as_ref()
                        .map(|said| io::Error::new(io::ErrorKind::BrokenPipe, said.clone()));
                    self.exit = Some(ChildExit::Ended { child, said });
                    return Poll::Ready(error.map_or(ended, Err));
                }
                None => return Poll::Ready(ended),
            }
        }
    }

    #[cfg(test)]
    fn child(&mut self) -> &mut Child {
        match self.exit.as_mut() {
            Some(ChildExit::Running { child, .. } | ChildExit::Ended { child, .. }) => child,
            _ => panic!("the child is held while the stream ends"),
        }
    }
}

impl AsyncRead for ChildIo {
    fn poll_read(
        mut self: Pin<&mut Self>,
        context: &mut TaskContext<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buffer.filled().len();
        match std::task::ready!(Pin::new(&mut self.reader).poll_read(context, buffer)) {
            Ok(()) if buffer.filled().len() == before && buffer.remaining() > 0 => {
                self.poll_ended(context, Ok(()))
            }
            Err(error) => self.poll_ended(context, Err(error)),
            read => Poll::Ready(read),
        }
    }
}

impl AsyncWrite for ChildIo {
    fn poll_write(
        mut self: Pin<&mut Self>,
        context: &mut TaskContext<'_>,
        buffer: &[u8],
    ) -> Poll<io::Result<usize>> {
        let written = match self.writer.as_mut() {
            Some(writer) => std::task::ready!(Pin::new(writer).poll_write(context, buffer)),
            None => return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into())),
        };
        match written {
            Err(error) => self.poll_ended(context, Err(error)),
            written => Poll::Ready(written),
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, context: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        match self.writer.as_mut() {
            Some(writer) => Pin::new(writer).poll_flush(context),
            None => Poll::Ready(Ok(())),
        }
    }

    fn poll_shutdown(
        mut self: Pin<&mut Self>,
        context: &mut TaskContext<'_>,
    ) -> Poll<io::Result<()>> {
        if let Some(writer) = self.writer.as_mut() {
            std::task::ready!(Pin::new(writer).poll_shutdown(context))?;
        }
        // Pipe shutdown alone does not deliver EOF; close the owned write descriptor.
        self.writer.take();
        Poll::Ready(Ok(()))
    }
}

/// Name the capability and target on a bare `Unsupported` for a catalogued route.
#[must_use]
pub fn name_refusal(mut error: RpcError, path: &str, target: &MachineTarget) -> RpcError {
    if error.code == RpcErrorCode::Unsupported
        && error.details.is_null()
        && let Some(details) = refusal_details(path, target)
    {
        error.details = details;
    }
    error
}

fn refusal_details(path: &str, target: &MachineTarget) -> Option<Value> {
    ployz_core::capability_of(path)
        .map(|capability| json!({ "capability": capability, "target": target.as_str() }))
}

#[must_use]
pub fn rpc_error(error: ConnectError) -> RpcError {
    match error {
        ConnectError::AllFailed {
            attempts: 1,
            last: Some(error),
            ..
        } if matches!(
            *error,
            ConnectError::ClientRefused | ConnectError::ClientCleared | ConnectError::OlderMachine
        ) =>
        {
            rpc_error(*error)
        }
        ConnectError::ClientCleared => {
            RpcError::unauthenticated("Machine confirmed this Management Client was cleared")
                .with_details(json!({ "management_client": "cleared" }))
        }
        ConnectError::Remote(error) => error,
        ConnectError::Rpc(error) => error.to_rpc_error(),
        error @ ConnectError::OlderMachine => RpcError::unsupported(error.to_string())
            .with_details(json!({ "management_protocol": "older" })),
        // A refused entry: the call never went out, whatever answered the dial.
        error @ (ConnectError::IdentityMismatch { .. } | ConnectError::ClusterMismatch { .. }) => {
            RpcError::unauthenticated(error.to_string()).unreached()
        }
        ConnectError::ClusterUnproven { .. } => RpcError::unauthenticated(error.to_string())
            .unreached()
            .mark(&ployz_core::ClusterUnproven {
                outdated: error.needs_upgrade(),
            }),
        ConnectError::NoRoute { ref target } => RpcError::unavailable(error.to_string())
            .with_details(json!({ "target": target, "route": "none" }))
            .unreached(),
        error @ (ConnectError::ClusterUnverified { .. }
        | ConnectError::PredatesSealing { .. }
        | ConnectError::ClientRefused
        | ConnectError::TunnelNeedsFull) => RpcError::unauthenticated(error.to_string()),
        error @ ConnectError::Codec(CodecError::DecodeJson(_)) => {
            error_chain::rpc_error(RpcErrorCode::Internal, &error)
                .with_details(json!({ "answer": UNREADABLE_ANSWER }))
        }
        error @ ConnectError::ListedUnanswered => {
            let failure = error_chain::rpc_error(RpcErrorCode::Unavailable, &error);
            RpcError::unanswered_target(failure.code, failure.message)
                .with_causes(failure.cause)
                .unreached()
        }
        error @ (ConnectError::EntryNotReady
        | ConnectError::SshSessionsInUse
        | ConnectError::Io(_)
        | ConnectError::Dial(_)) => {
            let failure = error_chain::rpc_error(RpcErrorCode::Unavailable, &error);
            RpcError::unanswered_target(failure.code, failure.message)
                .with_causes(failure.cause)
                .undialed_target()
                .unreached()
        }
        // No reply, but the call may have gone out: a setup wait can run out after an
        // earlier attempt sent, and a redial can fail after it.
        error @ (ConnectError::Attempt(_) | ConnectError::Exhausted(_)) => {
            let failure = error_chain::rpc_error(RpcErrorCode::Unavailable, &error);
            match last_reply(error) {
                Some(last) => rpc_error(last)
                    .with_message(failure.message)
                    .with_causes(failure.cause),
                None => RpcError::unanswered_target(failure.code, failure.message)
                    .with_causes(failure.cause),
            }
        }
        error @ (ConnectError::MissingMachineDetails
        | ConnectError::SshClientMissing
        | ConnectError::SshProbe { .. }
        | ConnectError::Join(_)
        | ConnectError::ProxyUnsupported(_)
        | ConnectError::UnsupportedNetwork(_)
        | ConnectError::Config(_)
        | ConnectError::Connection(_)
        | ConnectError::Context(_)
        | ConnectError::Path { .. }
        | ConnectError::AllFailed { .. }
        | ConnectError::Codec(_)
        | ConnectError::Value(_)) => error_chain::rpc_error(RpcErrorCode::Internal, &error),
    }
}

/// The reply that ended a setup wait, when nothing was still in flight: the target
/// answered, so its answer stands.
fn last_reply(error: ConnectError) -> Option<ConnectError> {
    let ConnectError::Exhausted(exhausted) = error else {
        return None;
    };
    match *exhausted
        .downcast::<crate::setup_retry::Error<ConnectError>>()
        .ok()?
    {
        crate::setup_retry::Error::Exhausted {
            last: Some(last),
            in_flight: false,
            ..
        } if last.target_replied() || matches!(last, ConnectError::Remote(_)) => Some(last),
        crate::setup_retry::Error::Exhausted { .. } | crate::setup_retry::Error::Permanent(_) => {
            None
        }
    }
}

pub struct WaitNotices;

impl crate::setup_retry::Observer for WaitNotices {
    fn waiting(&self, notice: &crate::setup_retry::Notice<'_>) {
        #[cfg(feature = "ui")]
        match *notice {
            crate::setup_retry::Notice::Expected(crate::setup_retry::Expected(text)) => {
                ployz_ui::note(text);
            }
            crate::setup_retry::Notice::Retrying {
                operation,
                error,
                seconds_left,
            } => ployz_ui::note(retrying_line(operation, error, seconds_left)),
        }
        #[cfg(not(feature = "ui"))]
        let _ = notice;
    }
}

#[cfg(feature = "ui")]
fn retrying_line(
    operation: &str,
    error: &(dyn std::error::Error + 'static),
    seconds: u64,
) -> String {
    if (error.downcast_ref::<ConnectError>()).is_some_and(ConnectError::target_unreached) {
        return format!(
            "{operation}: its ployzd isn't answering; retrying for up to {seconds}s. If ployzd stopped, start it there with {}.",
            ployz_core::START_PLOYZD
        );
    }
    format!(
        "{operation}: {}; retrying for up to {seconds}s. Check outbound firewall access if this connection is blocked.",
        ployz_core::error_chain::row(error)
    )
}

const UNREADABLE_ANSWER: &str = "unreadable";

/// A daemon answered in a form this ployz can't decode, as a newer release's
/// answer can be: updating ployz here fixes it, not the network.
pub fn unreadable_answer(error: &RpcError) -> bool {
    error.details.get("answer").and_then(Value::as_str) == Some(UNREADABLE_ANSWER)
}

impl From<ConnectError> for RpcError {
    fn from(error: ConnectError) -> Self {
        rpc_error(error)
    }
}

pub async fn apply_timeout<T>(
    timeout: Option<Duration>,
    future: impl Future<Output = Result<T, ConnectError>>,
) -> Result<T, ConnectError> {
    match timeout {
        Some(timeout) => tokio::time::timeout(timeout, future)
            .await
            .unwrap_or_else(|_| {
                Err(ConnectError::Rpc(TransportError::budget_expired(
                    "target Machine RPC timed out",
                )))
            }),
        None => future.await,
    }
}

/// How long a dial over `transport` may go unconfirmed before the next connection
/// is dialled beside it. A down Server holds its dial for the whole connect bound,
/// [`MANAGEMENT_DIAL_TIMEOUT`] through Cloud and the SSH timeout over SSH. A daemon that answers confirms
/// well inside 1 s, but a cold SSH dial may take seconds while healthy, and racing
/// it costs a second login.
#[must_use]
pub fn entry_stagger(transport: &Transport) -> Duration {
    match transport {
        Transport::Ssh { .. } => Duration::from_secs(5),
        Transport::Management(_) | Transport::Tcp(_) | Transport::Unix(_) => Duration::from_secs(1),
    }
}

/// The Cluster a dial must reach, told by the Sealing public key its Machines hold.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ClusterExpectation {
    pub sealing_public_key: ployz_core::SealingPublicKey,
    /// Accept an entry that holds no Sealing Key, which can't show its Cluster either way.
    pub allow_unverified: bool,
}

impl ClusterExpectation {
    /// Whether Machine `machine_id`, holding `sealing`, is in this Cluster. `predates` is
    /// the release of an entry whose daemon reported no key because it predates the key.
    pub fn check(
        &self,
        machine_id: MachineId,
        sealing: Option<ployz_core::Sealing>,
        predates: Option<ployz_core::MachineVersion>,
    ) -> Result<ClusterCheck, ConnectError> {
        match (sealing.and_then(ployz_core::Sealing::public_key), sealing) {
            (Some(public_key), _) if public_key == self.sealing_public_key => Ok(ClusterCheck {
                verified: true,
                foreign: Vec::new(),
            }),
            (Some(_), _) => Err(ConnectError::ClusterMismatch { machine_id }),
            (None, _) if self.allow_unverified => Ok(ClusterCheck::default()),
            (None, Some(_)) => Err(ConnectError::ClusterUnverified { machine_id }),
            (None, None) => Err(match predates {
                Some(version) => ConnectError::PredatesSealing {
                    machine_id,
                    version,
                },
                None => ConnectError::ClusterUnverified { machine_id },
            }),
        }
    }
}

/// What a dial asks of an entry before anything it says is used.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClusterDemand {
    /// It reports the expected Sealing Key.
    Reports(ClusterExpectation),
    /// It opens a nonce sealed to the Cluster's Sealing Key for this connection's own client
    /// key. The key is public, so reporting it proves nothing over a route Cloud picked. The
    /// client key must be one Cloud doesn't hold, or Cloud could have a real Server open the
    /// nonce. `Some` is the key this computer pinned. With `None` the entry proves the key it
    /// reports: what this computer then signs names that key, and no other Cluster takes it.
    Proves(Option<ployz_core::SealingPublicKey>),
}

impl ClusterDemand {
    /// Whether an entry a redial reached, now naming `key`, is still in the Cluster the first
    /// dial found. A redial reaches the Management Identity that already gave its proof.
    pub(crate) fn still_met(
        &self,
        machine_id: MachineId,
        key: ployz_core::Sealing,
    ) -> Result<(), ConnectError> {
        match self {
            Self::Reports(expect) => expect.check(machine_id, Some(key), None).map(|_| ()),
            Self::Proves(proven) if *proven == key.public_key() => Ok(()),
            Self::Proves(_) => Err(ConnectError::ClusterMismatch { machine_id }),
        }
    }
}

/// Why an entry didn't meet [`ClusterDemand::Proves`].
#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
pub enum Unproven {
    #[error("it reports another Sealing Key than the one this computer pinned")]
    OtherKey,
    #[error("it holds no Sealing Key")]
    NoKey,
    #[error("its Ployz release can't prove it. Upgrade it")]
    TooOld,
    #[error("it couldn't open what this computer sealed to that key")]
    Unopened,
    #[error(
        "it proved one Sealing Key, then named another. Pin yours with ployz device pin, which reads it over SSH"
    )]
    NamedAnother,
    /// Only a Management connection has a client key to seal the nonce for.
    #[error("Ployz Cloud named a connection that can't carry the proof")]
    Transport,
}

/// The first release whose daemon holds a Sealing Key and reports it in Inspect.
const SEALING_SINCE: &str = "0.3.3";

/// The release of an entry whose daemon predates the Sealing Key, read from the Machine
/// record it reported; None when it is newer or doesn't say.
#[must_use]
pub fn predates_sealing(
    details: &ployz_core::MachineDetails,
) -> Option<ployz_core::MachineVersion> {
    let version =
        ployz_core::MachineVersion::parse(&details.machine.as_ref()?.runtime.daemon_version)
            .ok()?;
    let since = ployz_core::MachineVersion::parse(SEALING_SINCE).ok()?;
    (version < since).then_some(version)
}

/// What a dial with a [`ClusterDemand`] confirmed about the entry's Cluster.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize)]
pub struct ClusterCheck {
    /// The entry holds the demanded Sealing Key; false for an accepted entry holding none.
    pub verified: bool,
    /// Machines this dial reached and left because they hold another Cluster's key.
    pub foreign: Vec<MachineId>,
}

/// What a client's dial demanded of its Cluster, kept so every redial and every other Server
/// it dials meets it too, with what the first dial confirmed.
#[derive(Clone, Debug)]
pub struct ExpectedCluster {
    pub demand: ClusterDemand,
    pub check: ClusterCheck,
}

/// A refusing start can stop a local socket while the first call is still being
/// written. h2 then fails the call with its own broken pipe, dropping the words
/// [`LocalDaemon`] attached, so read the refusal here as well (#3715).
pub fn naming_local_refusal(connection: &Connection, error: ConnectError) -> ConnectError {
    let Transport::Unix(path) = connection.transport() else {
        return error;
    };
    if error.startup_refused() {
        return error;
    }
    let ConnectError::Rpc(transport) = error else {
        return error;
    };
    if !transport.is_local() {
        return ConnectError::Rpc(transport);
    }
    match path
        .parent()
        .map(StartupRefusal::new)
        .and_then(|refusal| refusal.read())
    {
        Some(refusal) => ConnectError::Rpc(transport.caused_by(refusal.to_string())),
        None => ConnectError::Rpc(transport),
    }
}

pub fn resolve_connections(
    config_path: &Path,
    direct: Option<&str>,
    context_override: Option<&str>,
    local_socket: &Path,
) -> Result<SelectedConnections, ConnectError> {
    if let Some(direct) = direct {
        return select_connections(
            Some(direct.parse()?),
            None,
            context_override,
            false,
            local_socket,
        )
        .map_err(ConnectError::Context);
    }
    match Config::load(config_path) {
        Ok(config) => {
            return select_connections(None, Some(&config), context_override, false, local_socket)
                .map_err(ConnectError::Context);
        }
        Err(ConfigError::Read { source, .. }) if source.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(ConnectError::Config(error)),
    }
    if let Some(name) = context_override {
        return Err(ConnectError::Context(ContextError::ContextNotFound {
            name: crate::context::shown_context(name),
            path: config_path.to_owned(),
        }));
    }
    // A socket this user can't even see is not one it can use: fall through
    // to Cloud, whose sign-in hint is the useful one.
    let socket_available = match local_socket.try_exists() {
        Ok(exists) => exists,
        Err(source) if source.kind() == io::ErrorKind::PermissionDenied => false,
        Err(source) => {
            return Err(ConnectError::Path {
                path: local_socket.to_owned(),
                source,
            });
        }
    };
    select_connections(None, None, context_override, socket_available, local_socket)
        .map_err(ConnectError::Context)
}

#[derive(Debug, Error)]
pub enum ConnectError {
    #[error("entry Machine identity mismatch: expected {expected}, received {actual}")]
    IdentityMismatch {
        expected: MachineId,
        actual: MachineId,
    },
    /// The entry holds another Cluster's Sealing Key than the one this dial expects.
    #[error("Machine {machine_id} belongs to another Cluster")]
    ClusterMismatch { machine_id: MachineId },
    /// The entry holds no Sealing Key to tell its Cluster by, and this dial needs one.
    #[error("Machine {machine_id} can't show which Cluster it belongs to")]
    ClusterUnverified { machine_id: MachineId },
    /// The entry holds no Sealing Key because its daemon predates the key (#3763).
    #[error(
        "Machine {machine_id} runs Ployz {version}, which can't show which Cluster it belongs to. \
         Upgrade it to {SEALING_SINCE} or later over SSH: ployz server upgrade stable SERVER --connect ssh://USER@HOST"
    )]
    PredatesSealing {
        machine_id: MachineId,
        version: ployz_core::MachineVersion,
    },
    /// Nothing the Server said is used: Cloud picks the route, and could have made it up.
    #[error("Server {machine_id} didn't prove it holds your Cluster's Sealing Key: {why}")]
    ClusterUnproven {
        machine_id: MachineId,
        why: Unproven,
    },
    #[error("connection attempt failed: {0}")]
    Attempt(Cow<'static, str>),
    #[error(transparent)]
    Exhausted(Box<dyn std::error::Error + Send + Sync>),
    /// Not retried: a starting daemon costs one confirm timeout, not one per retry.
    #[error(
        "the Server's daemon accepted the connection but didn't answer within {:?}; it may still be starting",
        CONNECT_CONFIRM_TIMEOUT
    )]
    EntryNotReady,
    /// Not retried at once: a Server only an entry's listing named costs one cap per miss
    /// window, not one per retry.
    #[error(
        "the Server didn't connect within {:?} on the route its entry listed",
        LISTED_DIAL_CAP
    )]
    ListedUnanswered,
    #[error("Couldn't open a connection to the Server.")]
    Io(#[from] io::Error),
    #[error(
        "All {} SSH sessions this computer keeps to the Server are in use.",
        ssh_sessions::SESSIONS
    )]
    SshSessionsInUse,
    #[error("Couldn't open a connection to the Server.")]
    Dial(#[from] tonic::transport::Error),
    #[error("connection attempt failed: inspect response omitted Machine details")]
    MissingMachineDetails,
    #[error("Machine refused this Management Capability")]
    ClientRefused,
    #[error("Machine confirmed this Management Client was cleared")]
    ClientCleared,
    #[error("tunnels need Full access")]
    TunnelNeedsFull,
    /// The Machine speaks the management protocol of Ployz 0.2 or 0.3.0-beta.6 and earlier, which
    /// this release does not; only its own upgrade reaches it, over SSH.
    #[error(
        "This Server runs Ployz 0.2 or a 0.3.0 beta up to beta.6, which this release can't reach through the relay. \
         Upgrade it over SSH: ployz server upgrade stable SERVER --connect ssh://USER@HOST. \
         Docs: ployz docs servers/upgrade-servers.md"
    )]
    OlderMachine,
    #[error("local ssh client not found; install an ssh client")]
    SshClientMissing,
    #[error("connection attempt failed: SSH probe to {target} exited with {status}: {failure}")]
    SshProbe {
        target: crate::shown::Shown,
        status: std::process::ExitStatus,
        failure: SshFailure,
    },
    #[error("The connection task failed.")]
    Join(#[from] tokio::task::JoinError),
    #[error("proxy dialing is unsupported over {0}")]
    ProxyUnsupported(crate::shown::Shown),
    #[error("proxy dialing does not support network {0}")]
    UnsupportedNetwork(String),
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error(transparent)]
    Connection(#[from] ConnectionError),
    #[error(transparent)]
    Context(#[from] ContextError),
    #[error("Could not inspect {path}.")]
    Path { path: PathBuf, source: io::Error },
    #[error("{}", all_failed(*attempts, selection, *reached, server.as_deref(), *relayed, last.as_deref()))]
    AllFailed {
        selection: ConnectionSource,
        attempts: usize,
        /// The Server `last`'s connection enters, by name or else Machine ID.
        server: Option<String>,
        /// `last`'s connection went through Ployz Cloud's relay.
        relayed: bool,
        /// [`Retry::AfterRestart`] when any connection may still come up.
        retry: Retry,
        /// A daemon answered at least one connection, even if `last` did not reach one.
        reached: bool,
        /// The last connection's failure, or the last one that needs an upgrade when one does.
        #[source]
        last: Option<Box<ConnectError>>,
    },
    #[error("Ployz's call to your Server's daemon failed.")]
    Rpc(#[source] TransportError),
    #[error("Machine RPC payload failed.")]
    Codec(#[from] CodecError),
    /// The daemon's own error, kept as the source so the causes it sent stay in the chain.
    #[error("{0}")]
    Remote(#[source] RpcError),
    #[error("Machine RPC identity failed.")]
    Value(#[from] ployz_core::ValueError),
    /// No connection of this client's own reaches the target by its exact Machine ID. The call
    /// went nowhere: no Server, the entry included, is asked to carry it. `target` is the
    /// Machine ID asked for, or None when the target was not a Machine ID.
    #[error(
        "Ployz holds no connection to {}, so it sent nothing there. Name the Server by its Machine ID and give a connection to it.",
        target.as_ref().map_or_else(|| "that Server".to_owned(), |id| format!("Server {id}"))
    )]
    NoRoute { target: Option<MachineId> },
}

impl Coded for ConnectError {
    fn code(&self) -> RpcErrorCode {
        match self {
            ConnectError::Remote(error) => error.code.clone(),
            ConnectError::Rpc(error) => error.to_rpc_error().code,
            ConnectError::ClientRefused
            | ConnectError::ClientCleared
            | ConnectError::TunnelNeedsFull => RpcErrorCode::Unauthenticated,
            ConnectError::OlderMachine => RpcErrorCode::Unsupported,
            ConnectError::ProxyUnsupported(_) | ConnectError::UnsupportedNetwork(_) => {
                RpcErrorCode::Unsupported
            }
            ConnectError::Context(error) => error.code(),
            ConnectError::Config(error) => error.code(),
            ConnectError::Connection(_) | ConnectError::Value(_) => RpcErrorCode::InvalidArgument,
            ConnectError::Codec(error) => error.code(),
            // Every connection failed: `last` says why, a Server that needs an upgrade first.
            ConnectError::AllFailed {
                last: Some(last), ..
            } => last.code(),
            ConnectError::Join(_) => RpcErrorCode::Internal,
            ConnectError::IdentityMismatch { .. }
            | ConnectError::ClusterMismatch { .. }
            | ConnectError::ClusterUnverified { .. }
            | ConnectError::ClusterUnproven { .. }
            | ConnectError::PredatesSealing { .. } => RpcErrorCode::Unauthenticated,
            ConnectError::Attempt(_)
            | ConnectError::Exhausted(_)
            | ConnectError::EntryNotReady
            | ConnectError::ListedUnanswered
            | ConnectError::SshSessionsInUse
            | ConnectError::Io(_)
            | ConnectError::Dial(_)
            | ConnectError::MissingMachineDetails
            | ConnectError::SshClientMissing
            | ConnectError::SshProbe { .. }
            | ConnectError::Path { .. }
            | ConnectError::NoRoute { .. }
            | ConnectError::AllFailed { last: None, .. } => RpcErrorCode::Unavailable,
        }
    }

    fn evidence(&self) -> Option<Value> {
        if let Self::Remote(error) = self {
            return Some(error.details.clone());
        }
        if let Self::Rpc(error) = self {
            return Some(error.to_rpc_error().details);
        }
        None
    }
}

/// That a Server gave no answer, and what to check. Through Ployz Cloud's relay, the
/// Server's network is as likely the cause as its daemon.
fn isnt_answering(relayed: bool) -> &'static str {
    if relayed {
        "isn't answering through Ployz Cloud. Check that it is online, its Ployz daemon is \
         running, and its outgoing https isn't filtered, then retry."
    } else {
        "isn't answering. Check that its Ployz daemon is running, then retry."
    }
}

/// `server`, by name or Machine ID, gave no answer to a connection this process made.
#[must_use]
pub fn not_answering(server: &str, relayed: bool) -> String {
    format!("Server {server} {}", isnt_answering(relayed))
}

/// Say a daemon answered when one did: a refusal is not an unreachable Server. Name the
/// Server tried last where the connection says which it is, and how `last` failed there.
fn all_failed(
    attempts: usize,
    selection: &ConnectionSource,
    reached: bool,
    server: Option<&str>,
    relayed: bool,
    last: Option<&ConnectError>,
) -> String {
    match (attempts, reached, server) {
        (1, false, Some(server)) => not_answering(server, relayed),
        (1, false, None) => "Ployz couldn't reach your Server's daemon.".into(),
        (1, true, Some(server)) => {
            format!("Server {server}'s daemon answered, but the connection was refused.")
        }
        (1, true, None) => "Your Server's daemon answered, but the connection was refused.".into(),
        (_, false, Some(server)) => format!(
            "Ployz couldn't reach a Server's daemon through any of the {attempts} connections from {selection}. \
             Server {server}, tried last, {}",
            isnt_answering(relayed)
        ),
        (_, false, None) => format!(
            "Ployz couldn't reach a Server's daemon through any of the {attempts} connections from {selection}."
        ),
        (_, true, Some(server)) if last.is_some_and(ConnectError::needs_upgrade) => format!(
            "A Server's daemon answered, but the {attempts} connections from {selection} all failed. \
             Server {server} needs an upgrade."
        ),
        (_, true, Some(server)) => {
            let how = if last.is_some_and(|last| !last.unreached()) {
                "refused the connection."
            } else {
                isnt_answering(relayed)
            };
            format!(
                "A Server's daemon answered, but the {attempts} connections from {selection} all failed. \
                 Server {server}, tried last, {how}"
            )
        }
        (_, true, None) => format!(
            "A Server's daemon answered, but the {attempts} connections from {selection} all failed."
        ),
    }
}

impl From<tonic::Status> for ConnectError {
    fn from(status: tonic::Status) -> Self {
        Self::Rpc(TransportError::from(status))
    }
}

/// What a [`ConnectError`] says about a call: whether to repeat it, and what is known of
/// the target.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Facts {
    pub retry: Retry,
    pub unreachable: bool,
    pub unreached: bool,
    pub target_unanswered: bool,
    pub target_replied: bool,
    pub unreplied: bool,
    pub target_unreached: bool,
}

impl ConnectError {
    fn from_ssh_spawn(error: io::Error) -> Self {
        if error.kind() == io::ErrorKind::NotFound {
            Self::SshClientMissing
        } else {
            Self::Io(error)
        }
    }

    /// Every answer a [`ConnectError`] gives about the call, in one table.
    #[must_use]
    pub fn facts(&self) -> Facts {
        let none = Facts {
            retry: Retry::Never,
            unreachable: false,
            unreached: false,
            target_unanswered: false,
            target_replied: false,
            unreplied: false,
            target_unreached: false,
        };
        match self {
            Self::Attempt(_) | Self::Exhausted(_) => Facts {
                retry: Retry::Now,
                unreachable: true,
                unreached: true,
                ..none
            },
            Self::Dial(_) => Facts {
                retry: Retry::Now,
                unreachable: true,
                unreached: true,
                target_unreached: true,
                ..none
            },
            Self::Join(_) => Facts {
                retry: Retry::Now,
                ..none
            },
            Self::Io(error) => Facts {
                retry: if transient_io(error) {
                    Retry::Now
                } else {
                    Retry::Never
                },
                unreachable: true,
                unreached: true,
                target_unreached: true,
                ..none
            },
            Self::SshProbe { failure, .. } => Facts {
                retry: if *failure == SshFailure::Network {
                    Retry::Now
                } else {
                    Retry::Never
                },
                unreached: true,
                ..none
            },
            Self::Rpc(error) => error.facts(),
            // A socket-activated daemon accepts before it serves.
            Self::SshSessionsInUse => Facts {
                retry: Retry::Now,
                unreachable: true,
                unreached: true,
                target_unreached: true,
                ..none
            },
            Self::EntryNotReady | Self::ListedUnanswered => Facts {
                retry: Retry::AfterRestart,
                unreachable: true,
                unreached: true,
                target_unreached: true,
                ..none
            },
            Self::AllFailed { retry, reached, .. } => Facts {
                retry: *retry,
                unreachable: true,
                unreached: !reached,
                ..none
            },
            Self::SshClientMissing
            | Self::ProxyUnsupported(_)
            | Self::UnsupportedNetwork(_)
            | Self::Config(_)
            | Self::Connection(_)
            | Self::Context(_)
            | Self::Path { .. }
            | Self::NoRoute { .. } => Facts {
                unreached: true,
                ..none
            },
            Self::IdentityMismatch { .. }
            | Self::ClusterMismatch { .. }
            | Self::ClusterUnverified { .. }
            | Self::ClusterUnproven { .. }
            | Self::PredatesSealing { .. }
            | Self::MissingMachineDetails
            | Self::ClientRefused
            | Self::OlderMachine
            | Self::ClientCleared
            | Self::TunnelNeedsFull
            | Self::Codec(_)
            | Self::Remote(_)
            | Self::Value(_) => none,
        }
    }

    #[must_use]
    pub fn retry(&self) -> Retry {
        self.facts().retry
    }

    /// Repeatable reads retry until the daemon answers; an answer is final.
    /// They must not spend a minute retrying missing credentials or keys.
    #[must_use]
    pub fn is_setup_retryable(&self) -> bool {
        self.retry() != Retry::Never
    }

    /// [`Self::is_setup_retryable`] for a wait on one Server's daemon to start: its
    /// startup refusal ends the wait, since only an operator's safe recovery clears
    /// it (#3703). Not part of [`Self::retry`], because an upgrade's compensation
    /// restores the previous release and clears a refusal on its own.
    #[must_use]
    pub fn is_start_retryable(&self) -> bool {
        self.is_setup_retryable() && !self.startup_refused()
    }

    fn startup_refused(&self) -> bool {
        if let Self::AllFailed { attempts, last, .. } = self {
            // Another connection may still come up.
            return *attempts == 1 && last.as_deref().is_some_and(Self::startup_refused);
        }
        std::iter::once(self.to_string())
            .chain(ployz_core::error_chain::causes(self))
            .any(|line| Refusal::is_named_in(&line))
    }

    /// The daemon answered but is too old for this dial; only its upgrade lets it be used.
    #[must_use]
    pub fn needs_upgrade(&self) -> bool {
        matches!(
            self,
            Self::OlderMachine
                | Self::PredatesSealing { .. }
                | Self::ClusterUnproven {
                    why: Unproven::TooOld,
                    ..
                }
        )
    }

    #[must_use]
    pub fn is_unreachable(&self) -> bool {
        self.facts().unreachable
    }

    /// No daemon answered: selection, dialing or the transport failed first. A daemon's
    /// own refusal, identity or protocol is an answer, and so is anything unclassified.
    #[must_use]
    pub fn unreached(&self) -> bool {
        self.facts().unreached
    }

    /// The read's whole budget ran out without a reply. A status a daemon sent, or a
    /// failed dial, says nothing about whether the target lives.
    #[must_use]
    pub fn target_unanswered(&self) -> bool {
        self.facts().target_unanswered
    }

    #[must_use]
    pub fn timed_out(&self) -> bool {
        matches!(self, Self::Rpc(error) if error.budget_expired)
    }

    #[must_use]
    pub fn stalled(&self) -> Option<ployz_core::Stalled> {
        if let Self::Rpc(error) = self {
            error.stalled
        } else {
            None
        }
    }

    /// A daemon sent this status itself, so the target was not silent. A call on
    /// a closed session never left this client, so nothing replied to it.
    #[must_use]
    pub fn target_replied(&self) -> bool {
        self.facts().target_replied
    }

    /// The call went out and no status came back: the client's connection dropped or its
    /// deadline elapsed. Whether the target acted on it is unknown.
    #[must_use]
    pub fn unreplied(&self) -> bool {
        self.facts().unreplied
    }

    /// This client's dial to the target failed before the call went out, so the target never
    /// got it. A connection attempt or setup wait that ran out is not one: either may
    /// follow an earlier send.
    #[must_use]
    pub fn target_unreached(&self) -> bool {
        self.facts().target_unreached
    }
}

/// A call that went out and lost its answer may have been done, and a later attempt that
/// never reached the target says nothing about it, so the earlier loss stands. A target
/// that stayed silent is stronger news than an earlier drop, and a failure that no retry
/// fixes, such as a refused SSH key, is what the user has to act on. Its twin in
/// `wait_out_restart` agrees on every attempt but a refused redial, which it reports still
/// saying the earlier send may have been done.
#[must_use]
pub fn keep_lost_call(lost: Option<ConnectError>, error: ConnectError) -> ConnectError {
    match lost {
        Some(lost)
            if error.unreached()
                && !error.target_unanswered()
                && error.retry() != ployz_core::Retry::Never =>
        {
            lost
        }
        _ => error,
    }
}

/// Where a [`TransportError`] was made.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Origin {
    /// A status that crossed the wire.
    Remote,
    /// The client's connection or stream failed: no status crossed the wire.
    Local,
    /// The channel's one stream closed: resending on it can never succeed, so
    /// [`TransportError::to_rpc_error`] marks it for [`on_closed_session`]. It never left
    /// this client, so it is a local failure too.
    SessionClosed,
    RouteClosed,
}

/// A gRPC transport failure. Display is the status message, not Status Debug.
#[derive(Clone, Debug, Eq, Error, PartialEq)]
#[error("{message}")]
pub struct TransportError {
    code: tonic::Code,
    message: String,
    details: Value,
    /// Worth retrying as a silence: the client produced this status, or it is Cancelled.
    unanswered: bool,
    origin: Origin,
    /// The client's own deadline for the whole call elapsed.
    budget_expired: bool,
    stalled: Option<ployz_core::Stalled>,
    answered_earlier: bool,
    /// The status carried details, which ployzd attaches and tonic or a proxy never does.
    detailed: bool,
    /// Why the client's connection or stream failed, below tonic's own words.
    #[source]
    cause: Option<ployz_core::error_chain::JoinedChain>,
}

impl Coded for TransportError {
    fn code(&self) -> RpcErrorCode {
        self.to_rpc_error().code
    }

    fn evidence(&self) -> Option<Value> {
        Some(self.to_rpc_error().details)
    }
}

impl TransportError {
    /// The target's daemon sent this status itself, with its own message and the details
    /// ployzd attaches. A status tonic or a proxy made up carries no details.
    #[must_use]
    pub fn answered(&self) -> bool {
        !(self.unanswered
            || self.origin != Origin::Remote
            || self.budget_expired
            || self.message.is_empty()
            || !self.detailed)
    }

    /// The call's path to its target went away: the client's connection or stream broke, the
    /// call was cancelled, or its session closed. A status tonic or the daemon made, such as
    /// a decode failure, is not one.
    #[must_use]
    pub fn connection_lost(&self) -> bool {
        self.unanswered || self.closed()
    }

    fn closed(&self) -> bool {
        matches!(self.origin, Origin::SessionClosed | Origin::RouteClosed)
    }

    pub(crate) fn failed_route(&mut self) -> bool {
        if self.origin == Origin::SessionClosed {
            self.origin = Origin::RouteClosed;
        }
        self.is_local()
    }

    fn is_local(&self) -> bool {
        self.origin != Origin::Remote
    }

    fn facts(&self) -> Facts {
        let unreplied = self.unanswered || self.budget_expired;
        Facts {
            retry: match rpc_error_code(self.code).retry() {
                // A restarting daemon drops the connection without answering.
                Retry::Never if self.unanswered => Retry::AfterRestart,
                retry @ (Retry::Now | Retry::AfterRestart | Retry::Never) => retry,
            },
            unreachable: self.is_unavailable(),
            unreached: self.is_local() || self.budget_expired,
            target_unanswered: self.budget_expired && !self.answered_earlier,
            target_replied: !self.closed() && !unreplied,
            unreplied,
            target_unreached: false,
        }
    }

    /// `error`, which ended the client before the stream opened, as [`rpc_error`] gives it:
    /// a missing route or failed dial stays `Unavailable` with its marks, and anything
    /// else, such as a refused client, is `Unauthenticated`.
    #[must_use]
    pub fn client_ended(error: ConnectError) -> Self {
        let message = error.to_string();
        let error = rpc_error(error);
        let status = if error.code == RpcErrorCode::Unavailable {
            tonic::Status::unavailable(message)
        } else {
            tonic::Status::unauthenticated(message)
        };
        Self {
            details: error.details,
            ..Self::from(status)
        }
    }

    #[must_use]
    pub fn budget_expired(message: &str) -> Self {
        Self {
            budget_expired: true,
            ..Self::from(tonic::Status::deadline_exceeded(message))
        }
    }

    #[must_use]
    pub fn stalled(step: Option<ployz_core::ServerStep>) -> Self {
        let stalled = ployz_core::Stalled(step);
        Self {
            stalled: Some(stalled),
            ..Self::budget_expired(&format!("target Machine {}", stalled.words()))
        }
    }

    #[must_use]
    pub fn after_a_reply(self) -> Self {
        Self {
            answered_earlier: true,
            ..self
        }
    }

    pub fn cut_off(status: tonic::Status) -> Self {
        let mut error = Self::from(status);
        if !error.answered() {
            error.unanswered = true;
            if error.code != tonic::Code::Cancelled {
                error.code = tonic::Code::Unavailable;
            }
        }
        error
    }

    pub fn from_stream_status(status: tonic::Status) -> Self {
        let mut error = Self::from(status);
        if error.unanswered {
            error.code = tonic::Code::Unavailable;
        }
        error
    }

    #[must_use]
    pub fn name_refusal(mut self, path: &str, target: &MachineTarget) -> Self {
        if self.code == tonic::Code::Unimplemented
            && self.details.is_null()
            && let Some(details) = refusal_details(path, target)
        {
            self.details = details;
        }
        self
    }

    /// This error with `line` as its deepest cause.
    fn caused_by(mut self, line: String) -> Self {
        let mut lines: Vec<String> = self
            .cause
            .as_ref()
            .map(|cause| {
                std::iter::once(cause.to_string())
                    .chain(ployz_core::error_chain::causes(cause))
                    .collect()
            })
            .unwrap_or_default();
        lines.push(line);
        self.cause = ployz_core::error_chain::JoinedChain::of(lines);
        self
    }

    #[must_use]
    pub fn addressed_as(mut self, target: &str) -> Self {
        if let Some(details) = self
            .details
            .as_object_mut()
            .filter(|details| details.contains_key("capability"))
        {
            details.insert("target".into(), target.into());
        }
        self
    }

    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }

    #[must_use]
    pub fn is_unavailable(&self) -> bool {
        self.code == tonic::Code::Unavailable
    }

    #[must_use]
    pub fn is_not_found(&self) -> bool {
        self.code == tonic::Code::NotFound
    }

    #[must_use]
    pub fn to_rpc_error(&self) -> RpcError {
        let code = match self.origin {
            Origin::Local | Origin::RouteClosed => RpcErrorCode::Unavailable,
            Origin::Remote | Origin::SessionClosed => rpc_error_code(self.code),
        };
        let error = RpcError::new(code, self.message.clone())
            .with_details(match self.origin {
                Origin::SessionClosed => json!({ "reason": SESSION_CLOSED_REASON }),
                Origin::Local if rpc_error_code(self.code).retry() == Retry::Never => {
                    json!({ "reason": INTERRUPTED_CALL })
                }
                Origin::Local | Origin::Remote | Origin::RouteClosed => self.details.clone(),
            })
            .with_causes(ployz_core::error_chain::causes(self));
        if self.origin == Origin::RouteClosed {
            return error.unreached();
        }
        match (self.stalled, self.budget_expired) {
            (Some(ployz_core::Stalled(step)), _) => error.stalled_call(step),
            (None, true) => error.timed_out_call(),
            (None, false) => error,
        }
    }
}

impl From<tonic::Status> for TransportError {
    fn from(status: tonic::Status) -> Self {
        // Remote statuses cross the wire without a source. Tonic attaches one
        // only when the client connection or stream itself fails.
        let source = std::error::Error::source(&status);
        let local = source.is_some();
        let session_closed = std::iter::successors(source, |error| error.source()).any(|error| {
            error
                .downcast_ref::<io::Error>()
                .and_then(io::Error::get_ref)
                .is_some_and(|inner| inner.is::<SessionClosed>())
        });
        // A call on a closed session never left this client.
        let unanswered = (status.code() == tonic::Code::Cancelled || local) && !session_closed;
        let sent = ployz_core::status_causes(status.details());
        let cause = match source {
            Some(source) => {
                let mut lines: Vec<String> = std::iter::once(source.to_string())
                    .chain(error_chain::causes(source))
                    .skip_while(|line| line == status.message())
                    .collect();
                lines.dedup();
                ployz_core::error_chain::JoinedChain::of(lines)
            }
            None => sent.and_then(ployz_core::error_chain::JoinedChain::of),
        };
        Self {
            unanswered,
            origin: if session_closed {
                Origin::SessionClosed
            } else if local {
                Origin::Local
            } else {
                Origin::Remote
            },
            budget_expired: false,
            stalled: None,
            answered_earlier: false,
            detailed: !status.details().is_empty(),
            cause,
            code: status.code(),
            message: status.message().to_owned(),
            details: if status.details().is_empty() {
                Value::Null
            } else {
                ployz_core::status_details(status.details()).unwrap_or_else(
                    || json!({ "grpc_details": String::from_utf8_lossy(status.details()) }),
                )
            },
        }
    }
}

fn transient_io(error: &io::Error) -> bool {
    crate::dns::temporary_dns(error)
        || matches!(
            error.kind(),
            io::ErrorKind::ConnectionRefused
                | io::ErrorKind::ConnectionReset
                | io::ErrorKind::ConnectionAborted
                | io::ErrorKind::BrokenPipe
                | io::ErrorKind::NotFound
                | io::ErrorKind::TimedOut
                | io::ErrorKind::NotConnected
                | io::ErrorKind::UnexpectedEof
                | io::ErrorKind::NetworkUnreachable
                | io::ErrorKind::HostUnreachable
                | io::ErrorKind::WouldBlock
                | io::ErrorKind::Interrupted
        )
}

/// What an SSH probe's stderr says went wrong. Exit status 255 covers every
/// ssh failure, so its text is the only channel. The text itself is never shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SshFailure {
    /// No answer on SSH: refused, timed out, reset, unreachable, or no DNS for now.
    Network,
    /// Its host name doesn't resolve.
    Unresolved,
    Auth,
    /// Its host key doesn't match the one known for it, or none is known.
    HostKey,
    Other,
}

impl SshFailure {
    fn of(detail: &str) -> Self {
        const NETWORK: [&str; 8] = [
            "Connection timed out",
            "Operation timed out",
            "Connection refused",
            "No route to host",
            "Network is unreachable",
            "Connection reset",
            "Connection closed",
            "Temporary failure in name resolution",
        ];
        if detail.contains("Permission denied") {
            Self::Auth
        } else if detail.contains("Host key verification failed")
            || detail.contains("REMOTE HOST IDENTIFICATION HAS CHANGED")
        {
            Self::HostKey
        } else if NETWORK.iter().any(|message| detail.contains(message)) {
            Self::Network
        } else if detail.contains("Could not resolve hostname") {
            Self::Unresolved
        } else {
            Self::Other
        }
    }
}

impl fmt::Display for SshFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Network => "the Server didn't answer on SSH",
            Self::Unresolved => "its host name doesn't resolve",
            Self::Auth => {
                "SSH authentication failed; it is noninteractive: unlock your key with ssh-add or configure credentials that do not require a prompt"
            }
            Self::HostKey => {
                "its host key doesn't match the one in known_hosts, or none is known; run ssh to it once to check and accept the key"
            }
            Self::Other => {
                "ssh failed for a reason Ployz doesn't repeat, since its words can include the user; run ssh to it yourself to see why"
            }
        })
    }
}

/// Whether a Machine refused `capability` because Device enforcement is on, as it
/// refuses an Operator's `Build` and `MintBuildGrant`.
#[must_use]
pub fn refused_by_enforcement(error: &RpcError, capability: &str) -> bool {
    error
        .enforcement()
        .is_some_and(|gate| gate.capability == capability)
}

fn rpc_error_code(code: tonic::Code) -> RpcErrorCode {
    match code {
        tonic::Code::InvalidArgument => RpcErrorCode::InvalidArgument,
        tonic::Code::NotFound => RpcErrorCode::NotFound,
        tonic::Code::AlreadyExists | tonic::Code::Aborted => RpcErrorCode::Conflict,
        tonic::Code::Unavailable | tonic::Code::DeadlineExceeded => RpcErrorCode::Unavailable,
        tonic::Code::Unimplemented => RpcErrorCode::Unsupported,
        tonic::Code::Unauthenticated => RpcErrorCode::Unauthenticated,
        // The spelling Cloud's refusals already use; a reader that doesn't know it keeps it.
        tonic::Code::PermissionDenied => RpcErrorCode::from(ployz_core::FORBIDDEN_CODE),
        tonic::Code::Ok
        | tonic::Code::Cancelled
        | tonic::Code::Unknown
        | tonic::Code::ResourceExhausted
        | tonic::Code::FailedPrecondition
        | tonic::Code::OutOfRange
        | tonic::Code::Internal
        | tonic::Code::DataLoss => RpcErrorCode::Internal,
    }
}

#[cfg(test)]
#[path = "connect/tests.rs"]
mod tests;
