//! `ployzd dns`: serve the last admitted publication on the Machine gateway, with
//! or without a running daemon.

use std::{
    io,
    net::{SocketAddr, SocketAddrV4},
    path::Path,
    time::Duration,
};

use hickory_server::Server;
use sd_notify::NotifyState;
use socket2::{Domain, SockAddr, Socket, Type};
use tokio::signal::unix::{SignalKind, signal};

use super::{
    forward::{FileStamp, Handler, Upstreams},
    projection::Answers,
    publication::{Admission, Binding, PublicationFile},
};

/// How soon a new publication, a withdrawal included, is served.
const POLL: Duration = Duration::from_millis(500);
const BIND_RETRY: Duration = Duration::from_secs(1);
const TCP_BACKLOG: i32 = 1024;
const TCP_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const TCP_RESPONSE_BUFFER: usize = 32;

/// Serve Internal DNS for `binding` from `{run_dir}/dns.json` until SIGTERM or SIGINT.
///
/// Before any publication for `binding` loads, internal names answer SERVFAIL and
/// other names still forward. An absent or unreadable file keeps the answers served.
///
/// # Errors
///
/// Returns an error when the sockets cannot be bound for a reason other than the
/// address being in use, or when the DNS server fails; the unit restarts it.
pub async fn serve(run_dir: &Path, binding: Binding, upstreams: &[SocketAddr]) -> io::Result<()> {
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    let answers = Answers::unloaded(binding.subnet.into());
    let mut follower = Follower::new(run_dir, binding, &answers);
    follower.check(&answers);
    let listen = binding.listen();
    let (udp, tcp) = loop {
        match bind(listen) {
            Ok(bound) => break bound,
            Err(error) if error.kind() == io::ErrorKind::AddrInUse => {
                status(&format!("waiting for {listen}"));
            }
            Err(error) => return Err(error),
        }
        tokio::select! {
            () = tokio::time::sleep(BIND_RETRY) => {}
            _ = interrupt.recv() => return Ok(()),
            _ = terminate.recv() => return Ok(()),
        }
    };
    let upstreams = Upstreams::of(upstreams, Path::new("/etc/resolv.conf"), *listen.ip());
    let mut server = serve_on(udp, tcp, answers.clone(), upstreams.clone())?;
    if let Err(error) = sd_notify::notify(&[NotifyState::Ready]) {
        eprintln!("Internal DNS could not notify systemd: {error}");
    }
    let stop = server.shutdown_token().clone();
    let mut poll = tokio::time::interval(POLL);
    let follow = async {
        loop {
            tokio::select! {
                _ = poll.tick() => {}
                _ = interrupt.recv() => break,
                _ = terminate.recv() => break,
            }
            follower.check(&answers);
            upstreams.reload_if_changed();
        }
        stop.cancel();
    };
    tokio::select! {
        served = server.block_until_done() => return served.map_err(io::Error::other),
        () = follow => {}
    }
    server.block_until_done().await.map_err(io::Error::other)
}

/// A server answering from `answers` on already bound sockets.
pub(super) fn serve_on(
    udp: std::net::UdpSocket,
    tcp: std::net::TcpListener,
    answers: Answers,
    upstreams: Upstreams,
) -> io::Result<Server<Handler>> {
    let mut server = Server::new(Handler::new(answers, upstreams));
    server.register_socket(tokio::net::UdpSocket::from_std(udp)?);
    server.register_listener(
        tokio::net::TcpListener::from_std(tcp)?,
        TCP_REQUEST_TIMEOUT,
        TCP_RESPONSE_BUFFER,
    );
    Ok(server)
}

/// Bind `listen` for UDP and TCP with `IP_FREEBIND`, so the bind succeeds before
/// the bridge that owns the gateway address exists. Neither socket uses
/// `SO_REUSEPORT`, so a second helper fails with `EADDRINUSE`.
pub(super) fn bind(
    listen: SocketAddrV4,
) -> io::Result<(std::net::UdpSocket, std::net::TcpListener)> {
    let udp = Socket::new(Domain::IPV4, Type::DGRAM, None)?;
    udp.set_freebind_v4(true)?;
    udp.set_nonblocking(true)?;
    udp.bind(&SockAddr::from(listen))?;
    let listen = udp
        .local_addr()?
        .as_socket_ipv4()
        .ok_or_else(|| io::Error::other("DNS socket is not bound to an IPv4 address"))?;
    let tcp = Socket::new(Domain::IPV4, Type::STREAM, None)?;
    tcp.set_freebind_v4(true)?;
    tcp.set_reuse_address(true)?;
    tcp.set_nonblocking(true)?;
    tcp.bind(&SockAddr::from(listen))?;
    tcp.listen(TCP_BACKLOG)?;
    Ok((udp.into(), tcp.into()))
}

/// Loads each new publication for one binding into the answers.
pub(super) struct Follower {
    file: PublicationFile,
    kept: PublicationFile,
    binding: Binding,
    seen: Option<FileStamp>,
}

impl Follower {
    /// A follower serving what an earlier helper for `binding` kept, so an input
    /// older than that generation is refused. Another installation's copy goes.
    pub(super) fn new(run_dir: &Path, binding: Binding, answers: &Answers) -> Self {
        let follower = Self {
            file: PublicationFile::in_run_dir(run_dir),
            kept: PublicationFile::kept_in(run_dir),
            binding,
            seen: None,
        };
        match follower.kept.read() {
            Ok(Some(kept)) if kept.binding == binding => match answers.install(&kept) {
                Ok(()) => status(&format!("serving kept generation {}", kept.generation)),
                Err(error) => eprintln!("Internal DNS did not load its kept answers: {error}"),
            },
            Ok(Some(_)) => {
                if let Err(error) = follower.kept.remove() {
                    eprintln!(
                        "Internal DNS could not discard another installation's answers: {error}"
                    );
                }
            }
            Ok(None) => {}
            Err(error) => eprintln!("Internal DNS ignores its unreadable kept answers: {error}"),
        }
        follower
    }

    /// Read the file when it changed and serve it when it is admitted. Nothing
    /// here clears the answers: only a newer publication for this binding
    /// replaces them.
    pub(super) fn check(&mut self, answers: &Answers) {
        let stamp = self.file.stamp();
        if stamp.is_none() || stamp == self.seen {
            return;
        }
        self.seen = stamp;
        let publication = match self.file.read() {
            Ok(Some(publication)) => publication,
            Ok(None) => return,
            Err(error) => {
                eprintln!("Internal DNS keeps its answers; the publication is unreadable: {error}");
                return;
            }
        };
        let served = answers.served().map(|(_, generation)| generation);
        match publication.admission(self.binding, served) {
            Admission::Current => {}
            Admission::Refused(refused) => {
                eprintln!("Internal DNS refused a publication: {refused}");
            }
            Admission::Load => {
                // Kept before served, so a generation the daemon saw confirmed
                // outlives a restart beside a stale input.
                let loaded = self
                    .kept
                    .write(&publication)
                    .and_then(|()| answers.install(&publication));
                match loaded {
                    Ok(()) => status(&format!("serving generation {}", publication.generation)),
                    Err(error) => {
                        self.seen = None;
                        eprintln!("Internal DNS did not load a publication: {error}");
                    }
                }
            }
        }
    }
}

fn status(text: &str) {
    if let Err(error) = sd_notify::notify(&[NotifyState::Status(text)]) {
        eprintln!("Internal DNS could not report its status: {error}");
    }
}
