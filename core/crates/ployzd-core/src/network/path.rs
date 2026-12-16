//! Path MTU of each mesh peer (#3406). A path that carries small packets but loses large
//! ones looks healthy to every check that only uses small ones: ping, a TCP connect
//! and WireGuard handshakes all pass, while any RPC with a large reply
//! stalls until its caller gives up. This plane sends each peer's management address an
//! ICMPv6 echo the size of the full WireGuard MTU. When it is lost and a small one
//! crosses, it finds the largest size that crosses and the network plane sets that as
//! the MTU of the peer's routes, so the kernel sends smaller packets and advertises a
//! smaller TCP MSS to that peer. It probes the full size again now and then, to raise the
//! MTU back once the path heals.
//!
//! The peer's kernel answers the echo, not its daemon, so a peer on any release takes
//! part. An echo reply is as large as its request, so one round trip tests both ways
//! until the peer lowers its own route and fragments its replies; from then on each side
//! measures its own direction.
//! No verdict is drawn from silence alone: a peer whose small echo is lost too keeps
//! the MTU it had (bet 8).
//!
//! ListMachines reports a short window of round trips over the mesh (#3502). The
//! first echo after an idle period can take ten times the steady round trip (#3528),
//! so a round that hears the peer times one more small echo.
//!
//! Bound (bet 3): a Machine-local loop acting only on its own routes. Each round, every
//! [`PROBE_EVERY`], sends each peer one echo of its current MTU and one small timed echo,
//! [`IN_FLIGHT`] peers at a time over one socket. A peer new to the mesh gets its round as
//! soon as it joins. Only a lost echo adds more: [`ATTEMPTS`] tries per size, one small echo
//! and a binary search of about five sizes between [`MIN_MTU`] and the MTU. A lowered peer
//! is probed at full size every [`RAISE_EVERY`].
//!
//! [`service_paths`] asks each peer's IPv4 gateway on the mesh interface for a kernel echo.
//! Service traffic is IPv4 while the MTU probes above use the IPv6 management
//! address, so a path that carries IPv6 but drops IPv4 one way passes every check above.

use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    future::Future,
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU16, Ordering},
    },
    time::{Duration, SystemTime},
};

use futures_util::StreamExt;
use ployz_core::{
    LargePackets, MachineId, MachineName, ManagementAddress, PathObservation, RttStatistics,
    WireGuardObservation,
};
use rustix::net::{RecvFlags, SendFlags, sockopt::Ipv6PathMtuDiscovery};
use socket2::{Domain, Protocol, Socket, Type};
use tokio::{
    io::unix::AsyncFd,
    sync::{mpsc, oneshot, watch},
    time::Instant,
};
use tokio_util::sync::CancellationToken;

use super::{PEER_DOWN_INTERVAL, PeerStatus, WIREGUARD_INTERFACE_NAME};

/// How often each peer's path is probed.
pub(super) const PROBE_EVERY: Duration = Duration::from_secs(5 * 60);
/// Peers probed at once in a round.
const IN_FLIGHT: usize = 16;
/// How often a peer whose MTU was lowered is probed at the full MTU again.
pub(super) const RAISE_EVERY: Duration = Duration::from_secs(10 * 60);
/// The smallest MTU IPv6 allows, and so the lowest the management route can take.
pub(super) const MIN_MTU: u32 = 1280;
/// Echoes sent at one size before it counts as lost.
const ATTEMPTS: usize = 3;
/// How long one echo waits for its reply.
const REPLY_WAIT: Duration = Duration::from_secs(1);
/// The search stops once the carried and lost sizes are this close.
const SEARCH_STEP: u32 = 8;
/// An echo small enough to cross any path that carries anything.
const SMALL: u32 = 128;
const IPV6_HEADER: u32 = 40;
const ICMP_HEADER: u32 = 8;
const ECHO_REQUEST: u8 = 128;
const ECHO_REPLY: u8 = 129;
const IPV4_HEADER: u32 = 20;
const ECHO_REQUEST_V4: u8 = 8;
const ECHO_REPLY_V4: u8 = 0;
/// Peers asked at once by a one-shot reachability round.
const ONE_SHOT_IN_FLIGHT: usize = 254;
/// Round trips kept per peer: one per round.
const RTT_SAMPLES: usize = 3;
/// How long a round trip counts. A peer whose echoes stop coming back reads as unmeasured
/// once its last one is this old, rather than keeping an RTT nobody measured lately.
const RTT_FRESH: Duration = Duration::from_secs(PROBE_EVERY.as_secs() * (RTT_SAMPLES as u64 + 1));

/// This Machine's latest path observation of each peer, its recent round trips and its
/// WireGuard view, written by the network plane and read by the Machine API.
#[derive(Clone, Debug, Default)]
pub struct PathBook(Arc<Mutex<BTreeMap<MachineId, PeerPath>>>);

#[derive(Clone, Debug, Default)]
struct PeerPath {
    path: Option<PathObservation>,
    /// Each round trip and when it was taken, newest first, at most [`RTT_SAMPLES`].
    rtts: VecDeque<(std::time::Instant, Duration)>,
    wireguard: Option<Judged>,
}

/// The latest [`PeerStatus`] that wasn't Unknown, the handshake it was judged by, and when
/// the network plane last confirmed it.
#[derive(Clone, Copy, Debug)]
struct Judged {
    down: bool,
    last_handshake: Option<SystemTime>,
    at: SystemTime,
}

/// The network plane polls every five seconds; a judgment it hasn't confirmed for this
/// long, as when the device can't be read, says nothing.
const JUDGMENT_FRESH: Duration = Duration::from_secs(15);

impl PeerPath {
    fn sample(&mut self, rtt: Duration, now: std::time::Instant) {
        self.rtts.push_front((now, rtt));
        self.rtts.truncate(RTT_SAMPLES);
    }

    fn rtt_at(&self, now: std::time::Instant) -> Option<RttStatistics> {
        let samples = self
            .rtts
            .iter()
            .filter(|(taken, _)| now.saturating_duration_since(*taken) < RTT_FRESH)
            .map(|(_, rtt)| rtt.as_secs_f64() * 1000.0)
            .collect::<Vec<_>>();
        ployz_core::rtt_statistics(&samples)
    }
}

impl PathBook {
    #[must_use]
    pub fn get(&self, machine_id: &MachineId) -> Option<PathObservation> {
        self.paths().get(machine_id).and_then(|peer| peer.path)
    }

    /// The round trip to a peer over its recent rounds; none before an echo came back, or
    /// once none has for [`RTT_FRESH`].
    #[must_use]
    pub fn rtt(&self, machine_id: &MachineId) -> Option<RttStatistics> {
        self.rtt_at(machine_id, std::time::Instant::now())
    }

    fn rtt_at(&self, machine_id: &MachineId, now: std::time::Instant) -> Option<RttStatistics> {
        self.paths().get(machine_id)?.rtt_at(now)
    }

    pub(super) fn set(&self, machine_id: MachineId, path: PathObservation, rtt: Option<Duration>) {
        self.set_at(machine_id, path, rtt, std::time::Instant::now());
    }

    fn set_at(
        &self,
        machine_id: MachineId,
        path: PathObservation,
        rtt: Option<Duration>,
        now: std::time::Instant,
    ) {
        let mut paths = self.paths();
        let peer = paths.entry(machine_id).or_default();
        peer.path = Some(path);
        if let Some(rtt) = rtt {
            peer.sample(rtt, now);
        }
    }

    fn sample(&self, machine_id: &MachineId, rtt: Duration) {
        if let Some(peer) = self.paths().get_mut(machine_id)
            && peer.path.is_some()
        {
            peer.sample(rtt, std::time::Instant::now());
        }
    }

    /// Record `status`, judged by `last_handshake` at `now`. An Unknown status, as while a new
    /// endpoint is tried, keeps the previous judgment until another handshake arrives. A Down
    /// that only says a newly chosen endpoint is unproven, while a handshake inside
    /// [`PEER_DOWN_INTERVAL`] keeps the session carrying traffic, reads Up.
    pub(super) fn judge(
        &self,
        machine_id: MachineId,
        status: PeerStatus,
        last_handshake: Option<SystemTime>,
        now: SystemTime,
    ) {
        let recent = last_handshake.is_some_and(|handshake| {
            now.duration_since(handshake).unwrap_or_default() < PEER_DOWN_INTERVAL
        });
        let mut paths = self.paths();
        let peer = paths.entry(machine_id).or_default();
        peer.wireguard = match status {
            PeerStatus::Up | PeerStatus::Down => Some(Judged {
                down: status == PeerStatus::Down && !recent,
                last_handshake,
                at: now,
            }),
            PeerStatus::Unknown => peer
                .wireguard
                .filter(|judged| judged.last_handshake == last_handshake)
                .map(|judged| Judged { at: now, ..judged }),
        };
    }

    /// This Machine's WireGuard view of a peer; none before it could tell.
    #[must_use]
    pub fn wireguard(&self, machine_id: &MachineId) -> Option<WireGuardObservation> {
        self.wireguard_at(machine_id, SystemTime::now())
    }

    pub(super) fn wireguard_at(
        &self,
        machine_id: &MachineId,
        now: SystemTime,
    ) -> Option<WireGuardObservation> {
        let judged = self.paths().get(machine_id)?.wireguard?;
        if now.duration_since(judged.at).unwrap_or_default() > JUDGMENT_FRESH {
            return None;
        }
        Some(if judged.down {
            WireGuardObservation::Down {
                since_handshake_secs: judged
                    .last_handshake
                    .map(|handshake| now.duration_since(handshake).unwrap_or_default().as_secs()),
            }
        } else {
            WireGuardObservation::Up
        })
    }

    /// Forget where the plane placed a peer's path, so the prober offers it again.
    pub(super) fn unplace(&self, machine_id: &MachineId) {
        if let Some(peer) = self.paths().get_mut(machine_id) {
            peer.path = None;
        }
    }

    /// Forget every peer the mesh no longer has.
    pub(super) fn retain(&self, keep: impl Fn(&MachineId) -> bool) {
        self.paths().retain(|machine_id, _| keep(machine_id));
    }

    fn paths(&self) -> std::sync::MutexGuard<'_, BTreeMap<MachineId, PeerPath>> {
        // A panic while holding the map leaves plain data behind; keep serving it.
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// A peer whose path is probed: its management address carries the echoes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct ProbedPeer {
    pub(super) machine_id: MachineId,
    pub(super) name: MachineName,
    pub(super) address: Ipv6Addr,
}

/// One peer's path as of the latest round that proved anything.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct PathReport {
    pub(super) machine_id: MachineId,
    pub(super) path: PathObservation,
    /// The round trip of this round's timed echo; none from a silent round.
    pub(super) rtt: Option<Duration>,
}

/// A round's finding on one path.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Finding {
    /// Packets of this size cross; any larger size probed this round did not.
    Carries(u32),
    /// Small packets cross and even [`MIN_MTU`] is lost.
    Dropped,
    /// Not even a small echo came back, so the round proves nothing.
    Silent,
}

/// One round on one path. `passes(size)` says whether an echo of `size` bytes, IPv6
/// header included, came back. `try_full` probes `full` before `current`.
pub(super) async fn check<P, F>(mut passes: P, full: u32, current: u32, try_full: bool) -> Finding
where
    P: FnMut(u32) -> F,
    F: Future<Output = bool>,
{
    if try_full && passes(full).await {
        return Finding::Carries(full);
    }
    if passes(current).await {
        return Finding::Carries(current);
    }
    if !passes(SMALL).await {
        return Finding::Silent;
    }
    // The path answers, so ask again before blaming the size: one lost round must not lower it.
    if passes(current).await {
        return Finding::Carries(current);
    }
    if current <= MIN_MTU || !passes(MIN_MTU).await {
        return Finding::Dropped;
    }
    let (mut carried, mut lost) = (MIN_MTU, current);
    while lost - carried > SEARCH_STEP {
        let size = carried + (lost - carried) / 2;
        if passes(size).await {
            carried = size;
        } else {
            lost = size;
        }
    }
    Finding::Carries(carried)
}

/// One round on one path, then, once the path has answered and so is awake, the round trip
/// of a small echo. `echo(size)` sends echoes of `size` bytes and returns the round trip of
/// the first to come back.
pub(super) async fn probe<E, F>(
    mut echo: E,
    full: u32,
    current: u32,
    try_full: bool,
) -> (Finding, Option<Duration>)
where
    E: FnMut(u32) -> F,
    F: Future<Output = Option<Duration>>,
{
    let finding = check(
        |size| {
            let reply = echo(size);
            async move { reply.await.is_some() }
        },
        full,
        current,
        try_full,
    )
    .await;
    let rtt = match finding {
        Finding::Silent => None,
        Finding::Carries(_) | Finding::Dropped => echo(SMALL).await,
    };
    (finding, rtt)
}

/// What the prober holds for one peer between rounds.
#[derive(Clone, Copy, Debug)]
struct PeerState {
    path: Option<PathObservation>,
    /// When a lowered path is next probed at the full MTU.
    raise_at: Instant,
}

impl PeerState {
    fn mtu(&self, full: u32) -> u32 {
        self.path.map_or(full, |path| path.mtu)
    }

    /// Whether this round probes the full MTU of a lowered path. Asking schedules the next.
    fn raise_due(&mut self, full: u32, now: Instant) -> bool {
        let due = self.mtu(full) < full && self.raise_at <= now;
        if due {
            self.raise_at = now + RAISE_EVERY;
        }
        due
    }

    /// Take `finding` in. Silence keeps the path the last round proved.
    fn after(&mut self, finding: Finding, full: u32, now: Instant) {
        let next = match finding {
            Finding::Silent => return,
            Finding::Carries(mtu) => PathObservation {
                mtu,
                large_packets: LargePackets::Carried,
                lowered: mtu < full,
            },
            Finding::Dropped => PathObservation {
                mtu: self.mtu(full),
                large_packets: LargePackets::Dropped,
                lowered: self.mtu(full) < full,
            },
        };
        if next.mtu < full && self.mtu(full) == full {
            self.raise_at = now + RAISE_EVERY;
        }
        self.path = Some(next);
    }
}

/// Probe every peer's path each [`PROBE_EVERY`], and a peer new to the mesh at once. A
/// round trip on a path the plane already holds goes straight into `paths`. Any other
/// path goes to `reports` for the plane to place, until `paths` shows it placed, so one
/// it could not place, as during a join, is offered again the next round.
pub(super) async fn probe_paths(
    mut peers: watch::Receiver<Vec<ProbedPeer>>,
    full: u32,
    paths: PathBook,
    reports: mpsc::Sender<PathReport>,
    shutdown: CancellationToken,
) {
    let mut states = BTreeMap::<MachineId, PeerState>::new();
    let mut ticker = tokio::time::interval(PROBE_EVERY);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        let every = tokio::select! {
            biased;
            () = shutdown.cancelled() => return,
            _ = ticker.tick() => true,
            changed = peers.changed() => {
                if changed.is_err() {
                    return;
                }
                false
            }
        };
        let mesh = peers.borrow_and_update().clone();
        states.retain(|machine_id, _| mesh.iter().any(|peer| peer.machine_id == *machine_id));
        let round: Vec<ProbedPeer> = mesh
            .into_iter()
            .filter(|peer| every || !states.contains_key(&peer.machine_id))
            .collect();
        if round.is_empty() {
            continue;
        }
        let prober = match Prober::open() {
            Ok(prober) => prober,
            Err(error) => {
                eprintln!(
                    "path probes could not open their socket: {error}",
                    error = ployz_core::error_chain::inline(&error),
                );
                continue;
            }
        };
        let now = Instant::now();
        let planned: Vec<(ProbedPeer, u32, bool)> = round
            .into_iter()
            .map(|peer| {
                let state = states.entry(peer.machine_id).or_insert(PeerState {
                    path: None,
                    raise_at: now,
                });
                let current = state.mtu(full);
                let try_full = state.raise_due(full, now);
                (peer, current, try_full)
            })
            .collect();
        let prober = &prober;
        let checks = planned
            .into_iter()
            .map(|(peer, current, try_full)| async move {
                let address = peer.address;
                let (finding, rtt) = probe(
                    |size| prober.passes(address.into(), size),
                    full,
                    current,
                    try_full,
                )
                .await;
                (peer, finding, rtt)
            });
        let found = prober
            .while_receiving(
                futures_util::stream::iter(checks)
                    .buffer_unordered(IN_FLIGHT)
                    .collect::<Vec<_>>(),
            )
            .await;
        for (peer, finding, rtt) in found {
            let Some(state) = states.get_mut(&peer.machine_id) else {
                continue;
            };
            state.after(finding, full, now);
            let Some(path) = state.path else {
                continue;
            };
            if paths.get(&peer.machine_id) == Some(path) {
                if let Some(rtt) = rtt {
                    paths.sample(&peer.machine_id, rtt);
                }
                continue;
            }
            let report = PathReport {
                machine_id: peer.machine_id,
                path,
                rtt,
            };
            if reports.send(report).await.is_err() {
                return;
            }
        }
    }
}

/// One raw ICMP socket on the mesh interface shared across a round's echoes.
/// Reopened each round so a recreated WireGuard device is probed.
struct Prober {
    socket: AsyncFd<Socket>,
    family: Family,
    identifier: u16,
    sequence: AtomicU16,
    /// Each echo awaiting its reply, by sequence, with the peer it was sent to.
    waiting: Mutex<Waiting>,
}

type Waiting = HashMap<u16, (IpAddr, oneshot::Sender<std::time::Instant>)>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Family {
    V6,
    V4,
}

impl Family {
    fn request(self, identifier: u16, sequence: u16, size: u32) -> Vec<u8> {
        match self {
            Self::V6 => echo_request(identifier, sequence, size),
            Self::V4 => echo_request_v4(identifier, sequence, size),
        }
    }

    /// A raw IPv4 socket hands over the IP header too; a raw ICMPv6 one doesn't.
    fn reply_sequence(self, packet: &[u8], identifier: u16) -> Option<u16> {
        match self {
            Self::V6 => reply_sequence(packet, identifier),
            Self::V4 => reply_sequence_v4(packet, identifier),
        }
    }
}

pub(crate) async fn private_paths(peers: Vec<(MachineId, ManagementAddress)>) -> Vec<MachineId> {
    if peers.is_empty() {
        return Vec::new();
    }
    let Ok(prober) = Prober::open() else {
        return Vec::new();
    };
    let checks = futures_util::stream::iter(peers)
        .map(|(id, address)| {
            let probe = prober.echo(address.0.into(), SMALL);
            async move { probe.await.ok().flatten().map(|_| id) }
        })
        .buffer_unordered(254)
        .filter_map(std::future::ready)
        .collect();
    prober.while_receiving(checks).await
}

/// Whether one fresh round of kernel echoes to each peer's IPv4 gateway came back over the
/// mesh interface: true once a reply came, false once all [`ATTEMPTS`] were sent and timed
/// out. A peer this Machine could not send to has no row, nor does any peer when the probe
/// socket can't open or stops hearing: a local failure says nothing about the path.
pub(crate) async fn service_paths(peers: Vec<(MachineId, Ipv4Addr)>) -> Vec<(MachineId, bool)> {
    if peers.is_empty() {
        return Vec::new();
    }
    let prober = match Prober::open_v4() {
        Ok(prober) => prober,
        Err(error) => {
            eprintln!(
                "service path probes could not open their socket: {error}",
                error = ployz_core::error_chain::inline(&error),
            );
            return Vec::new();
        }
    };
    let prober = &prober;
    // A socket that stops hearing would time every echo out: that is unknown, not false.
    tokio::select! {
        found = answered(peers, |gateway| prober.echo(gateway.into(), SMALL)) => found,
        error = prober.receive() => {
            eprintln!(
                "service path probes stopped hearing replies: {error}",
                error = ployz_core::error_chain::inline(&error),
            );
            Vec::new()
        }
    }
}

/// One round over `peers`, [`ONE_SHOT_IN_FLIGHT`] at a time: each gets echoes until one
/// comes back or [`ATTEMPTS`] went unanswered. A peer whose echo could not be sent is left
/// out.
async fn answered<A, E, F>(peers: Vec<(MachineId, A)>, echo: E) -> Vec<(MachineId, bool)>
where
    A: Copy + std::fmt::Display,
    E: Fn(A) -> F,
    F: Future<Output = io::Result<Option<Duration>>>,
{
    let echo = &echo;
    futures_util::stream::iter(peers)
        .map(|(id, address)| async move {
            for _ in 0..ATTEMPTS {
                match echo(address).await {
                    Ok(Some(_)) => return Some((id, true)),
                    Ok(None) => {}
                    Err(error) => {
                        eprintln!(
                            "service path probe to {address} could not send: {error}",
                            error = ployz_core::error_chain::inline(&error),
                        );
                        return None;
                    }
                }
            }
            Some((id, false))
        })
        .buffer_unordered(ONE_SHOT_IN_FLIGHT)
        .filter_map(std::future::ready)
        .collect()
        .await
}

impl Prober {
    /// The socket probes past the route MTU this plane may have lowered, and never
    /// fragments, so an echo crosses at exactly its size or not at all.
    fn open() -> io::Result<Self> {
        let socket = Socket::new(Domain::IPV6, Type::RAW, Some(Protocol::ICMPV6))?;
        socket.bind_device(Some(WIREGUARD_INTERFACE_NAME.as_bytes()))?;
        rustix::net::sockopt::set_ipv6_mtu_discover(&socket, Ipv6PathMtuDiscovery::PROBE)?;
        Self::new(socket, Family::V6)
    }

    /// Small echoes only, so no MTU option: the gateway the mesh interface routes to
    /// answers even though the interface holds no IPv4 address of its own.
    fn open_v4() -> io::Result<Self> {
        let socket = Socket::new(Domain::IPV4, Type::RAW, Some(Protocol::ICMPV4))?;
        socket.bind_device(Some(WIREGUARD_INTERFACE_NAME.as_bytes()))?;
        Self::new(socket, Family::V4)
    }

    fn new(socket: Socket, family: Family) -> io::Result<Self> {
        socket.set_nonblocking(true)?;
        Ok(Self {
            socket: AsyncFd::new(socket)?,
            family,
            identifier: fastrand::u16(..),
            sequence: AtomicU16::new(fastrand::u16(..)),
            waiting: Mutex::default(),
        })
    }

    async fn while_receiving<T>(&self, probes: impl Future<Output = T>) -> T {
        tokio::pin!(probes);
        tokio::select! {
            found = &mut probes => found,
            error = self.receive() => {
                eprintln!(
                    "path probes stopped hearing replies: {error}",
                    error = ployz_core::error_chain::inline(&error),
                );
                probes.await
            }
        }
    }

    async fn receive(&self) -> io::Error {
        let mut packet = vec![0_u8; 1 << 16];
        loop {
            let mut ready = match self.socket.readable().await {
                Ok(ready) => ready,
                Err(error) => return error,
            };
            let received = ready.try_io(|socket| {
                rustix::net::recvfrom(socket.get_ref(), &mut packet[..], RecvFlags::empty())
                    .map_err(io::Error::from)
            });
            let at = std::time::Instant::now();
            let (length, from) = match received {
                Ok(Ok((length, _, from))) => (length, from),
                Ok(Err(error)) if error.kind() == io::ErrorKind::Interrupted => continue,
                Ok(Err(error)) => return error,
                Err(_would_block) => continue,
            };
            let from = from
                .and_then(|from| std::net::SocketAddr::try_from(from).ok())
                .map(|from| from.ip());
            let Some(sequence) = packet
                .get(..length)
                .and_then(|packet| self.family.reply_sequence(packet, self.identifier))
            else {
                continue;
            };
            let mut waiting = self.waiting();
            if waiting
                .get(&sequence)
                .is_some_and(|(address, _)| from == Some(*address))
                && let Some((_, replied)) = waiting.remove(&sequence)
            {
                let _ = replied.send(at);
            }
        }
    }

    /// The round trip of the first of [`ATTEMPTS`] echoes of `size` bytes to `address` to
    /// come back, or none if none did.
    async fn passes(&self, address: IpAddr, size: u32) -> Option<Duration> {
        for _ in 0..ATTEMPTS {
            match self.echo(address, size).await {
                Ok(Some(rtt)) => return Some(rtt),
                Ok(None) => {}
                Err(error) => {
                    eprintln!(
                        "path probe to {address} could not send: {error}",
                        error = ployz_core::error_chain::inline(&error),
                    );
                    return None;
                }
            }
        }
        None
    }

    async fn echo(&self, address: IpAddr, size: u32) -> io::Result<Option<Duration>> {
        let sequence = self.sequence.fetch_add(1, Ordering::Relaxed);
        let (replied, reply) = oneshot::channel();
        self.waiting().insert(sequence, (address, replied));
        let request = self.family.request(self.identifier, sequence, size);
        // Before the send: a task descheduled after it would start the clock after the reply.
        let sent = std::time::Instant::now();
        let outcome = match self.send(&request, address).await {
            Ok(()) => Ok(tokio::time::timeout(REPLY_WAIT, reply)
                .await
                .ok()
                .and_then(Result::ok)
                .map(|at| at.saturating_duration_since(sent))),
            Err(error) => Err(error),
        };
        self.waiting().remove(&sequence);
        outcome
    }

    async fn send(&self, request: &[u8], address: IpAddr) -> io::Result<()> {
        let to = SocketAddr::new(address, 0);
        loop {
            let mut ready = self.socket.writable().await?;
            if let Ok(sent) = ready.try_io(|socket| {
                rustix::net::sendto(socket.get_ref(), request, SendFlags::empty(), &to)
                    .map_err(io::Error::from)
            }) {
                return sent.map(drop);
            }
        }
    }

    fn waiting(&self) -> std::sync::MutexGuard<'_, Waiting> {
        self.waiting
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// An echo request whose IPv6 packet is `size` bytes. The kernel fills in the checksum.
fn echo_request(identifier: u16, sequence: u16, size: u32) -> Vec<u8> {
    let payload = size.saturating_sub(IPV6_HEADER + ICMP_HEADER) as usize;
    let mut packet = Vec::with_capacity(ICMP_HEADER as usize + payload);
    packet.extend_from_slice(&[ECHO_REQUEST, 0, 0, 0]);
    packet.extend_from_slice(&identifier.to_be_bytes());
    packet.extend_from_slice(&sequence.to_be_bytes());
    packet.resize(ICMP_HEADER as usize + payload, 0xa5);
    packet
}

fn reply_sequence(packet: &[u8], identifier: u16) -> Option<u16> {
    let [kind, _code, _checksum @ .., i0, i1, s0, s1] = packet.get(..8)? else {
        return None;
    };
    (*kind == ECHO_REPLY && [*i0, *i1] == identifier.to_be_bytes())
        .then_some(u16::from_be_bytes([*s0, *s1]))
}

/// An ICMPv4 echo request whose IPv4 packet is `size` bytes. Unlike ICMPv6, the kernel
/// leaves the checksum to the sender, and a peer drops an echo whose checksum is wrong.
fn echo_request_v4(identifier: u16, sequence: u16, size: u32) -> Vec<u8> {
    let payload = size.saturating_sub(IPV4_HEADER + ICMP_HEADER) as usize;
    let mut packet = Vec::with_capacity(ICMP_HEADER as usize + payload);
    packet.extend_from_slice(&[ECHO_REQUEST_V4, 0, 0, 0]);
    packet.extend_from_slice(&identifier.to_be_bytes());
    packet.extend_from_slice(&sequence.to_be_bytes());
    packet.resize(ICMP_HEADER as usize + payload, 0xa5);
    let checksum = internet_checksum(&packet);
    packet.splice(2..4, checksum.to_be_bytes());
    packet
}

/// The sequence of an ICMPv4 echo reply to `identifier`, past the IPv4 header a raw
/// socket delivers with it.
fn reply_sequence_v4(packet: &[u8], identifier: u16) -> Option<u16> {
    let first = *packet.first()?;
    if first >> 4 != 4 {
        return None;
    }
    let header = usize::from(first & 0x0f) * 4;
    if header < IPV4_HEADER as usize {
        return None;
    }
    let [kind, _code, _checksum @ .., i0, i1, s0, s1] = packet.get(header..header + 8)? else {
        return None;
    };
    (*kind == ECHO_REPLY_V4 && [*i0, *i1] == identifier.to_be_bytes())
        .then_some(u16::from_be_bytes([*s0, *s1]))
}

/// RFC 1071: the one's complement of the one's complement sum of 16-bit words.
fn internet_checksum(bytes: &[u8]) -> u16 {
    let mut sum = bytes
        .chunks(2)
        .map(|word| match word {
            [high, low] => u32::from(u16::from_be_bytes([*high, *low])),
            [high] => u32::from(*high) << 8,
            _ => 0,
        })
        .sum::<u32>();
    while sum > 0xffff {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !u16::try_from(sum).unwrap_or(u16::MAX)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    const FULL: u32 = 1420;

    /// Runs `check` against a path that carries packets up to `limit` bytes, or none.
    fn round(limit: Option<u32>, current: u32, try_full: bool) -> (Finding, Vec<u32>) {
        let sent = RefCell::new(Vec::new());
        let finding = futures_util::FutureExt::now_or_never(check(
            |size| {
                sent.borrow_mut().push(size);
                std::future::ready(limit.is_some_and(|limit| size <= limit))
            },
            FULL,
            current,
            try_full,
        ))
        .expect("the scripted probes are ready at once");
        (finding, sent.into_inner())
    }

    #[test]
    fn a_healthy_path_costs_one_echo() {
        assert_eq!(
            round(Some(FULL), FULL, false),
            (Finding::Carries(FULL), vec![FULL])
        );
    }

    /// The echo that wakes an idle path is not the one timed (#3528).
    #[test]
    fn the_rtt_is_timed_on_a_path_already_awake() {
        let ms = |ms: u64| Duration::from_millis(ms);
        let sent = RefCell::new(Vec::new());
        let (finding, rtt) = futures_util::FutureExt::now_or_never(probe(
            |size| {
                let cold = sent.borrow().is_empty();
                sent.borrow_mut().push(size);
                std::future::ready(Some(if cold { ms(12) } else { ms(1) }))
            },
            FULL,
            FULL,
            false,
        ))
        .expect("the scripted probes are ready at once");
        assert_eq!(
            (finding, rtt, sent.into_inner()),
            (Finding::Carries(FULL), Some(ms(1)), vec![FULL, SMALL])
        );

        let sent = RefCell::new(Vec::new());
        let silent = futures_util::FutureExt::now_or_never(probe(
            |size| {
                sent.borrow_mut().push(size);
                std::future::ready(None)
            },
            FULL,
            FULL,
            false,
        ))
        .expect("the scripted probes are ready at once");
        assert_eq!(silent, (Finding::Silent, None));
        assert_eq!(
            sent.into_inner(),
            vec![FULL, SMALL],
            "a silent round times nothing more"
        );
    }

    #[test]
    fn a_black_hole_finds_the_largest_size_that_crosses() {
        let (finding, sent) = round(Some(1320), FULL, false);
        let Finding::Carries(mtu) = finding else {
            panic!("expected a lowered MTU, got {finding:?}");
        };
        assert!(
            (1320 - SEARCH_STEP..=1320).contains(&mtu),
            "{mtu} is not within one step of 1320"
        );
        assert!(sent.len() <= 10, "the search sent {sent:?}");
    }

    #[test]
    fn one_lost_echo_does_not_lower_a_healthy_path() {
        let sent = RefCell::new(Vec::new());
        let finding = futures_util::FutureExt::now_or_never(check(
            |size| {
                let first = sent.borrow().is_empty();
                sent.borrow_mut().push(size);
                std::future::ready(!first)
            },
            FULL,
            FULL,
            false,
        ))
        .expect("the scripted probes are ready at once");
        assert_eq!(
            (finding, sent.into_inner()),
            (Finding::Carries(FULL), vec![FULL, SMALL, FULL])
        );
    }

    /// The RTT follows the recent echoes: a path that slows reads slow within a few rounds,
    /// and a sub-millisecond one reads its fraction, not 0 (#3502).
    #[test]
    fn the_rtt_follows_the_recent_echoes() {
        let book = PathBook::default();
        let peer = MachineId::parse("a".repeat(32)).unwrap();
        let path = PathObservation {
            mtu: FULL,
            large_packets: LargePackets::Carried,
            lowered: false,
        };
        let ms = |ms: f64| Duration::from_secs_f64(ms / 1000.0);
        let median_ms = |book: &PathBook| {
            book.rtt(&peer)
                .map(|statistics| statistics.median_ns as f64 / 1_000_000.0)
        };

        book.set(peer, path, None);
        assert_eq!(median_ms(&book), None, "no echo has come back yet");
        for _ in 0..RTT_SAMPLES {
            book.set(peer, path, Some(ms(0.4)));
        }
        assert_eq!(median_ms(&book), Some(0.4));
        for _ in 0..RTT_SAMPLES / 2 {
            book.set(peer, path, Some(ms(34.0)));
        }
        assert_eq!(median_ms(&book), Some(0.4), "a short spike moves no median");
        book.set(peer, path, Some(ms(34.0)));
        assert_eq!(median_ms(&book), Some(34.0), "a slowed path reads slow");
        book.set(peer, path, None);
        assert_eq!(
            median_ms(&book),
            Some(34.0),
            "a silent round keeps the samples"
        );
        let later = std::time::Instant::now() + RTT_FRESH;
        assert_eq!(
            book.rtt_at(&peer, later),
            None,
            "a peer whose echoes stopped long ago reads as unmeasured"
        );
        book.set_at(peer, path, Some(ms(2.0)), later);
        assert_eq!(
            book.rtt_at(&peer, later)
                .map(|statistics| statistics.median_ns),
            Some(2_000_000),
            "only the fresh echo counts"
        );
        assert_eq!(book.get(&peer), Some(path));
        book.retain(|_| false);
        assert_eq!(median_ms(&book), None, "a peer that left is forgotten");
    }

    #[test]
    fn silence_draws_no_verdict() {
        assert_eq!(round(None, FULL, false).0, Finding::Silent);
        assert_eq!(round(None, 1320, true).0, Finding::Silent);
    }

    #[test]
    fn a_path_that_loses_even_the_ipv6_minimum_is_dropped() {
        assert_eq!(round(Some(1000), FULL, false).0, Finding::Dropped);
    }

    #[test]
    fn a_healed_path_is_raised_and_a_still_broken_one_kept() {
        assert_eq!(round(Some(FULL), 1320, true).0, Finding::Carries(FULL));
        assert_eq!(
            round(Some(1330), 1320, true),
            (Finding::Carries(1320), vec![FULL, 1320])
        );
    }

    #[test]
    fn a_lowered_path_that_narrows_again_searches_below_its_mtu() {
        let Finding::Carries(mtu) = round(Some(1300), 1320, false).0 else {
            panic!("expected a lower MTU");
        };
        assert!(mtu <= 1300 && mtu > 1300 - SEARCH_STEP, "{mtu}");
    }

    #[test]
    fn state_keeps_the_last_proven_path_and_paces_the_raise() {
        let now = Instant::now();
        let mut state = PeerState {
            path: None,
            raise_at: now,
        };
        let carried = |mtu| PathObservation {
            mtu,
            large_packets: LargePackets::Carried,
            lowered: mtu < FULL,
        };
        assert!(
            !state.raise_due(FULL, now),
            "a full path has nothing to raise"
        );
        state.after(Finding::Silent, FULL, now);
        assert_eq!(state.path, None);
        state.after(Finding::Carries(FULL), FULL, now);
        assert_eq!(state.path, Some(carried(FULL)));
        state.after(Finding::Carries(1320), FULL, now);
        state.after(Finding::Silent, FULL, now);
        assert_eq!(
            state.path,
            Some(carried(1320)),
            "silence keeps what was proven"
        );
        assert!(!state.raise_due(FULL, now + PROBE_EVERY));
        assert!(state.raise_due(FULL, now + RAISE_EVERY));
        assert!(!state.raise_due(FULL, now + RAISE_EVERY + PROBE_EVERY));
        state.after(Finding::Dropped, FULL, now);
        assert_eq!(
            state.path,
            Some(PathObservation {
                mtu: 1320,
                large_packets: LargePackets::Dropped,
                lowered: true,
            })
        );
        state.after(Finding::Carries(FULL), FULL, now);
        assert_eq!(state.path, Some(carried(FULL)));
    }

    #[test]
    fn an_echo_request_is_the_size_asked_for_and_its_reply_is_matched() {
        let request = echo_request(7, 9, 1420);
        assert_eq!(request.len() as u32 + IPV6_HEADER, 1420);
        let mut reply = request.clone();
        if let Some(kind) = reply.first_mut() {
            *kind = ECHO_REPLY;
        }
        assert_eq!(reply_sequence(&reply, 7), Some(9));
        assert_eq!(reply_sequence(&reply, 8), None);
        assert_eq!(reply_sequence(&request, 7), None);
    }

    /// A reply is true, silence after every attempt is false, and a peer this Machine could
    /// not send to is left out rather than called unreachable.
    #[test]
    fn a_service_round_tells_silence_from_a_reply_and_omits_local_errors() {
        let id = |c: char| MachineId::parse(c.to_string().repeat(32)).unwrap();
        let replies = Ipv4Addr::new(10, 0, 0, 1);
        let silent = Ipv4Addr::new(10, 0, 0, 2);
        let wakes = Ipv4Addr::new(10, 0, 0, 3);
        let unsendable = Ipv4Addr::new(10, 0, 0, 4);
        let sent = RefCell::new(Vec::new());
        let mut found = futures_util::FutureExt::now_or_never(answered(
            vec![
                (id('a'), replies),
                (id('b'), silent),
                (id('c'), wakes),
                (id('d'), unsendable),
            ],
            |address| {
                let earlier = sent.borrow().iter().filter(|to| **to == address).count();
                sent.borrow_mut().push(address);
                std::future::ready(match address {
                    _ if address == unsendable => Err(io::Error::other("no route")),
                    _ if address == replies || (address == wakes && earlier > 0) => {
                        Ok(Some(Duration::from_millis(1)))
                    }
                    _ => Ok(None),
                })
            },
        ))
        .expect("the scripted echoes are ready at once");
        found.sort();
        assert_eq!(
            found,
            vec![(id('a'), true), (id('b'), false), (id('c'), true)]
        );
        let sent = sent.into_inner();
        let count = |address| sent.iter().filter(|to| **to == address).count();
        assert_eq!(
            [replies, silent, wakes, unsendable].map(count),
            [1, ATTEMPTS, 2, 1],
            "each peer stops at its first reply or error, and silence is bounded"
        );
    }

    #[test]
    fn an_ipv4_echo_carries_a_valid_checksum_and_its_reply_is_matched_past_the_header() {
        assert_eq!(
            echo_request_v4(1, 1, IPV4_HEADER + ICMP_HEADER),
            vec![8, 0, 0xf7, 0xfd, 0, 1, 0, 1],
            "the checksum of a known echo"
        );
        let request = echo_request_v4(7, 9, SMALL);
        assert_eq!(request.len() as u32 + IPV4_HEADER, SMALL);
        assert_eq!(internet_checksum(&request), 0, "the checksum verifies");
        assert_eq!(
            internet_checksum(&[0x08, 0x00, 0x01]),
            !0x0900,
            "an odd byte is padded with zero"
        );

        let mut echo = request.clone();
        echo.splice(..1, [ECHO_REPLY_V4]);
        let header = |words: u8| {
            let mut header = vec![0x40 | words, 0, 0, 0];
            header.resize(usize::from(words) * 4, 0);
            header
        };
        let reply = [header(5), echo.clone()].concat();
        assert_eq!(reply_sequence_v4(&reply, 7), Some(9));
        assert_eq!(reply_sequence_v4(&reply, 8), None, "another prober's reply");
        let with_options = [header(6), echo.clone()].concat();
        assert_eq!(reply_sequence_v4(&with_options, 7), Some(9));
        assert_eq!(
            reply_sequence_v4(&[header(5), request].concat(), 7),
            None,
            "a request is no reply"
        );
        assert_eq!(reply_sequence_v4(&echo, 7), None, "no IPv4 header");
        assert_eq!(reply_sequence_v4(&[header(4), echo].concat(), 7), None);
        assert_eq!(
            reply_sequence_v4(reply.get(..24).unwrap(), 7),
            None,
            "truncated"
        );
    }
}
