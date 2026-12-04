//! Live route reads: each Ingress Proxy's own answer for the copies a reader names, from
//! what its daemon applied, carried over one lane per proxy.
//!
//! A lane has at most one read in flight and sends only while some reader is interested:
//! no sooner than [`POLL`] after its last read while a reader still waits on the proxy, and
//! every [`REFRESH`] once each reader has what it needs from it, since a proxy can stop
//! routing a copy it confirmed. A read is bounded by [`READ_BOUND`], clamped to the latest
//! deadline among its readers. A read that never reached the proxy is sent once more
//! through another proxy this Machine reached directly, within the same bound, and goes no
//! further. Lanes dial through their own [`Pool`], which sends no keepalive pings, asks for
//! no compression, and closes a connection left idle for [`IDLE`].
//!
//! A reader counts only the newest read its lane finished, and only when that read was sent
//! at or after the reader's floor and asked at least the reader's question: an answer
//! leaves out each asked copy no config routes, so a read that never asked about a copy
//! says nothing about it. A later failure, an unknown answer or an answer from another
//! Machine replaces an earlier answer.

#![cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the route waits read through these lanes from the next stage"
    )
)]

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    future::Future,
    net::SocketAddr,
    pin::Pin,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use ployz_core::{
    ContainerId, MachineId, MachineRpcClient, MachineTarget, QualifiedService,
    ReadRoutedCopiesRequest, Routed, RoutedCopies, apply_one_target, op,
};
use tokio::{
    sync::{Notify, watch},
    time::Instant,
};
use tokio_util::sync::CancellationToken;
use tonic::transport::{Channel, Endpoint};

use crate::ingress::PublishedRoutes;

/// Longest one read may take, dial, answer and relay together.
pub(crate) const READ_BOUND: Duration = Duration::from_secs(5);
/// Longest a dial may take, so a read that can't reach its proxy has bound left to relay.
const DIAL_BOUND: Duration = Duration::from_secs(2);
const POLL: Duration = Duration::from_millis(200);
const REFRESH: Duration = Duration::from_secs(1);
const IDLE: Duration = Duration::from_secs(30);

pub(crate) type Question = BTreeMap<QualifiedService, BTreeSet<ContainerId>>;
pub(crate) type Answer = BTreeMap<QualifiedService, BTreeMap<ContainerId, Routed>>;

/// A proxy to read and where its Machine API listens.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Proxy {
    pub(crate) id: MachineId,
    pub(crate) address: SocketAddr,
}

/// What a reader has heard from one proxy.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Heard {
    /// The proxy answered a read that counts for this reader. `None` is unknown.
    Answered(Option<Answer>),
    /// No read that counts has finished.
    Waiting,
    /// The newest read since the reader's floor got no answer: the proxy wasn't reached,
    /// didn't answer within the bound, refused, or another Machine answered.
    Failed,
}

/// How a bounded wait on a [`Watch`] ended, with what was heard by then.
#[derive(Debug, Eq, PartialEq)]
pub(crate) enum Ended {
    Done(BTreeMap<MachineId, Heard>),
    TimedOut(BTreeMap<MachineId, Heard>),
    Cancelled,
}

/// A read the transport couldn't answer.
#[derive(Debug)]
pub(crate) enum AskError {
    /// The read never reached its target, or its connection broke: worth a relay.
    Unreached,
    /// The target refused, or answered something undecodable.
    Unanswered,
}

pub(crate) type Asked = Pin<Box<dyn Future<Output = Result<RoutedCopies, AskError>> + Send>>;

/// How a read reaches a Machine API: directly at `address`, or through the Machine at
/// `address` to `via`. The lane bounds each read and drops it at its bound.
pub(crate) trait Transport: Send + Sync + 'static {
    fn ask(&self, address: SocketAddr, via: Option<MachineId>, question: Question) -> Asked;
}

/// This Machine's lanes, one per proxy any reader is waiting on.
#[derive(Clone)]
pub(crate) struct LiveRoutes {
    shared: Arc<Shared>,
}

struct Shared {
    local: MachineId,
    published: watch::Receiver<PublishedRoutes>,
    transport: Arc<dyn Transport>,
    lanes: Mutex<HashMap<MachineId, Arc<Lane>>>,
    readers: AtomicU64,
    relays: AtomicU64,
}

struct Lane {
    proxy: MachineId,
    state: Mutex<LaneState>,
    /// Wakes the lane's driver when its readers change.
    wake: Notify,
}

struct LaneState {
    address: SocketAddr,
    readers: BTreeMap<u64, Reader>,
    driving: bool,
    sent: Option<Instant>,
    newest: Option<Read>,
    /// The newest read reached the proxy directly, so it can relay for others.
    reached: bool,
}

struct Reader {
    floor: Instant,
    question: Question,
    deadline: Instant,
    satisfied: bool,
    heard: Arc<Notify>,
}

struct Read {
    sent: Instant,
    asked: Question,
    answer: Option<Option<Answer>>,
}

impl LiveRoutes {
    pub(crate) fn new(
        local: MachineId,
        published: watch::Receiver<PublishedRoutes>,
        transport: Arc<dyn Transport>,
    ) -> Self {
        Self {
            shared: Arc::new(Shared {
                local,
                published,
                transport,
                lanes: Mutex::default(),
                readers: AtomicU64::new(0),
                relays: AtomicU64::new(0),
            }),
        }
    }

    /// Start asking each of `proxies` about `question`, counting only reads sent from now,
    /// until the returned [`Watch`] drops or `deadline` passes. This Machine's own proxy
    /// answers in process.
    pub(crate) fn watch(
        &self,
        proxies: impl IntoIterator<Item = Proxy>,
        question: Question,
        deadline: Instant,
    ) -> Watch {
        let id = self.shared.readers.fetch_add(1, Ordering::Relaxed);
        let heard = Arc::new(Notify::new());
        let floor = Instant::now();
        let mut lanes = BTreeMap::new();
        let mut local = false;
        let mut all = lock(&self.shared.lanes);
        for proxy in proxies {
            if proxy.id == self.shared.local {
                local = true;
                continue;
            }
            let lane = all
                .entry(proxy.id)
                .or_insert_with(|| {
                    Arc::new(Lane {
                        proxy: proxy.id,
                        state: Mutex::new(LaneState {
                            address: proxy.address,
                            readers: BTreeMap::new(),
                            driving: false,
                            sent: None,
                            newest: None,
                            reached: false,
                        }),
                        wake: Notify::new(),
                    })
                })
                .clone();
            let mut state = lock(&lane.state);
            if state.address != proxy.address {
                state.address = proxy.address;
                state.newest = None;
                state.reached = false;
            }
            state.readers.insert(
                id,
                Reader {
                    floor,
                    question: question.clone(),
                    deadline,
                    satisfied: false,
                    heard: Arc::clone(&heard),
                },
            );
            if !state.driving {
                state.driving = true;
                tokio::spawn(drive(Arc::clone(&self.shared), Arc::clone(&lane)));
            }
            drop(state);
            lane.wake.notify_one();
            lanes.insert(proxy.id, lane);
        }
        Watch {
            shared: Arc::clone(&self.shared),
            id,
            question,
            deadline,
            heard,
            lanes,
            local,
        }
    }
}

/// One reader's interest in a set of proxies. Dropping it stops its lanes' reads once no
/// other reader needs them.
pub(crate) struct Watch {
    shared: Arc<Shared>,
    id: u64,
    question: Question,
    deadline: Instant,
    heard: Arc<Notify>,
    lanes: BTreeMap<MachineId, Arc<Lane>>,
    local: bool,
}

impl Watch {
    /// What each proxy has said so far, without waiting.
    pub(crate) fn heard(&self) -> BTreeMap<MachineId, Heard> {
        let mut heard: BTreeMap<_, _> = self
            .lanes
            .iter()
            .map(|(proxy, lane)| (*proxy, lane.heard(self.id)))
            .collect();
        if self.local {
            let answer = self
                .shared
                .published
                .borrow()
                .evidence
                .answer(&self.question);
            heard.insert(self.shared.local, Heard::Answered(answer));
        }
        heard
    }

    /// Whether this reader has what it needs from `proxy` for now. A satisfied proxy is
    /// still read every [`REFRESH`], since it can stop routing a copy it confirmed.
    pub(crate) fn satisfied(&self, proxy: &MachineId, satisfied: bool) {
        let Some(lane) = self.lanes.get(proxy) else {
            return;
        };
        if let Some(reader) = lock(&lane.state).readers.get_mut(&self.id) {
            reader.satisfied = satisfied;
        }
        lane.wake.notify_one();
    }

    /// Count from `proxy` only reads sent from now: it came back Up or rejoined.
    pub(crate) fn rejoined(&self, proxy: &MachineId) {
        let Some(lane) = self.lanes.get(proxy) else {
            return;
        };
        if let Some(reader) = lock(&lane.state).readers.get_mut(&self.id) {
            reader.floor = reader.floor.max(Instant::now());
            reader.satisfied = false;
        }
        lane.wake.notify_one();
    }

    /// Wait until `done` holds for what was heard, the watch's deadline passes, or
    /// `cancel` fires, whichever comes first.
    pub(crate) async fn until(
        &self,
        mut done: impl FnMut(&BTreeMap<MachineId, Heard>) -> bool,
        cancel: &CancellationToken,
    ) -> Ended {
        loop {
            let changed = self.heard.notified();
            let heard = self.heard();
            if done(&heard) {
                return Ended::Done(heard);
            }
            tokio::select! {
                biased;
                () = cancel.cancelled() => return Ended::Cancelled,
                () = tokio::time::sleep_until(self.deadline) => {
                    return Ended::TimedOut(self.heard());
                }
                () = changed => {}
            }
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        for lane in self.lanes.values() {
            lock(&lane.state).readers.remove(&self.id);
            lane.wake.notify_one();
        }
    }
}

impl Lane {
    fn heard(&self, reader: u64) -> Heard {
        let state = lock(&self.state);
        let (Some(reader), Some(read)) = (state.readers.get(&reader), &state.newest) else {
            return Heard::Waiting;
        };
        if read.sent < reader.floor {
            return Heard::Waiting;
        }
        match &read.answer {
            None => Heard::Failed,
            Some(answer) if covers(&read.asked, &reader.question) => {
                Heard::Answered(answer.clone())
            }
            Some(_) => Heard::Waiting,
        }
    }
}

fn covers(asked: &Question, question: &Question) -> bool {
    question.iter().all(|(service, copies)| {
        asked
            .get(service)
            .is_some_and(|asked| asked.is_superset(copies))
    })
}

/// What the lane sends next, once its readers' needs say when.
struct Next {
    at: Instant,
    deadline: Instant,
    address: SocketAddr,
    question: Question,
}

async fn drive(shared: Arc<Shared>, lane: Arc<Lane>) {
    loop {
        let wake = lane.wake.notified();
        let Some(next) = next_read(&shared, &lane) else {
            return;
        };
        let now = Instant::now();
        let bound = READ_BOUND.min(next.deadline.saturating_duration_since(now.max(next.at)));
        if next.at > now || bound.is_zero() {
            tokio::select! {
                () = tokio::time::sleep_until(next.at), if !bound.is_zero() => {}
                () = wake => {}
            }
            continue;
        }
        lock(&lane.state).sent = Some(now);
        let finished = {
            let read = read(
                &shared,
                lane.proxy,
                next.address,
                &next.question,
                now + bound,
            );
            let mut read = std::pin::pin!(read);
            loop {
                let wake = lane.wake.notified();
                tokio::select! {
                    finished = &mut read => break Some(finished),
                    () = wake => {
                        if lock(&lane.state).readers.is_empty() {
                            break None;
                        }
                    }
                }
            }
        };
        let Some((answer, reached)) = finished else {
            continue;
        };
        let mut state = lock(&lane.state);
        if state.address != next.address {
            continue;
        }
        state.newest = Some(Read {
            sent: now,
            asked: next.question,
            answer,
        });
        state.reached = reached;
        for reader in state.readers.values() {
            reader.heard.notify_one();
        }
    }
}

/// The lane's next read, or `None` once no reader is left, which ends its driver.
fn next_read(shared: &Shared, lane: &Arc<Lane>) -> Option<Next> {
    let mut lanes = lock(&shared.lanes);
    let mut state = lock(&lane.state);
    if state.readers.is_empty() {
        state.driving = false;
        lanes.remove(&lane.proxy);
        return None;
    }
    let period = if state.readers.values().all(|reader| reader.satisfied) {
        REFRESH
    } else {
        POLL
    };
    let mut question = Question::new();
    for reader in state.readers.values() {
        for (service, copies) in &reader.question {
            question
                .entry(service.clone())
                .or_default()
                .extend(copies.iter().copied());
        }
    }
    Some(Next {
        at: state.sent.map_or_else(Instant::now, |sent| sent + period),
        deadline: state.readers.values().map(|reader| reader.deadline).max()?,
        address: state.address,
        question,
    })
}

/// One read of `proxy`: its answer (`None` when it gave none), and whether it reached the
/// proxy directly.
async fn read(
    shared: &Shared,
    proxy: MachineId,
    address: SocketAddr,
    question: &Question,
    deadline: Instant,
) -> (Option<Option<Answer>>, bool) {
    let direct = shared.transport.ask(address, None, question.clone());
    let relayed = match tokio::time::timeout_at(deadline, direct).await {
        Ok(Ok(answer)) => return (identified(proxy, answer), true),
        Ok(Err(AskError::Unanswered)) | Err(_) => return (None, false),
        Ok(Err(AskError::Unreached)) => match relay(shared, proxy) {
            None => return (None, false),
            Some(relay) => {
                let relayed = shared.transport.ask(relay, Some(proxy), question.clone());
                tokio::time::timeout_at(deadline, relayed).await
            }
        },
    };
    let answer = relayed.ok().and_then(Result::ok);
    (answer.and_then(|answer| identified(proxy, answer)), false)
}

fn identified(proxy: MachineId, answer: RoutedCopies) -> Option<Option<Answer>> {
    (answer.machine == proxy).then_some(answer.routes)
}

/// Another proxy whose newest read reached it directly, taken in turn across reads.
fn relay(shared: &Shared, proxy: MachineId) -> Option<SocketAddr> {
    let lanes = lock(&shared.lanes);
    let mut reached: Vec<_> = lanes
        .values()
        .filter(|lane| lane.proxy != proxy)
        .filter_map(|lane| {
            let state = lock(&lane.state);
            state.reached.then_some((lane.proxy, state.address))
        })
        .collect();
    reached.sort_unstable_by_key(|(id, _)| *id);
    let turn = shared.relays.fetch_add(1, Ordering::Relaxed);
    let index = usize::try_from(turn).unwrap_or_default() % reached.len().max(1);
    reached.get(index).map(|(_, address)| *address)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The lanes' own connections to Machine APIs, apart from the router's, which ping while
/// idle and never close.
#[derive(Clone, Default)]
pub(crate) struct Pool {
    inner: Arc<Mutex<PoolState>>,
}

#[derive(Default)]
struct PoolState {
    channels: HashMap<SocketAddr, Pooled>,
    sweeping: bool,
    dialed: u64,
}

struct Pooled {
    channel: Channel,
    /// Tells a lease of an evicted connection from one of the connection that replaced it.
    dial: u64,
    leases: usize,
    idle_since: Instant,
}

/// A channel out of the pool; the connection counts as idle only once no lease holds it.
struct Lease {
    pool: Pool,
    address: SocketAddr,
    dial: u64,
    channel: Channel,
}

impl Pool {
    fn lease(&self, address: SocketAddr) -> Result<Lease, tonic::transport::Error> {
        let mut state = lock(&self.inner);
        let dial = state.dialed;
        let pooled = match state.channels.entry(address) {
            std::collections::hash_map::Entry::Occupied(pooled) => pooled.into_mut(),
            std::collections::hash_map::Entry::Vacant(vacant) => {
                let channel = Endpoint::from_shared(format!("http://{address}"))?
                    .connect_timeout(DIAL_BOUND)
                    .connect_lazy();
                vacant.insert(Pooled {
                    channel,
                    dial,
                    leases: 0,
                    idle_since: Instant::now(),
                })
            }
        };
        pooled.leases += 1;
        let (channel, dial) = (pooled.channel.clone(), pooled.dial);
        state.dialed += 1;
        if !state.sweeping {
            state.sweeping = true;
            tokio::spawn(self.clone().sweep());
        }
        Ok(Lease {
            pool: self.clone(),
            address,
            dial,
            channel,
        })
    }

    /// Drop the connection to `address`, so the next read dials again.
    fn evict(&self, address: SocketAddr) {
        lock(&self.inner).channels.remove(&address);
    }

    /// Close each connection idle for [`IDLE`], and end once the pool is empty.
    async fn sweep(self) {
        loop {
            let next = {
                let mut state = lock(&self.inner);
                let now = Instant::now();
                state
                    .channels
                    .retain(|_, pooled| pooled.leases > 0 || now < pooled.idle_since + IDLE);
                if state.channels.is_empty() {
                    state.sweeping = false;
                    return;
                }
                state
                    .channels
                    .values()
                    .filter(|pooled| pooled.leases == 0)
                    .map(|pooled| pooled.idle_since + IDLE)
                    .min()
                    .unwrap_or(now + IDLE)
            };
            tokio::time::sleep_until(next).await;
        }
    }

    #[cfg(test)]
    fn open(&self) -> usize {
        lock(&self.inner).channels.len()
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        if let Some(pooled) = lock(&self.pool.inner).channels.get_mut(&self.address)
            && pooled.dial == self.dial
        {
            pooled.leases = pooled.leases.saturating_sub(1);
            pooled.idle_since = Instant::now();
        }
    }
}

/// Evicts its connection unless the read finished: a read dropped at its bound may sit on
/// a connection that died silently, which nothing else would notice without pings.
struct Unfinished<'pool> {
    pool: &'pool Pool,
    address: SocketAddr,
    finished: bool,
}

impl Drop for Unfinished<'_> {
    fn drop(&mut self) {
        if !self.finished {
            self.pool.evict(self.address);
        }
    }
}

impl Transport for Pool {
    fn ask(&self, address: SocketAddr, via: Option<MachineId>, question: Question) -> Asked {
        let pool = self.clone();
        Box::pin(async move {
            let lease = pool.lease(address).map_err(|_| AskError::Unreached)?;
            let mut unfinished = Unfinished {
                pool: &pool,
                address,
                finished: false,
            };
            let payload =
                op::ReadRoutedCopies::into_request(ReadRoutedCopiesRequest { asked: question })
                    .encode()
                    .map_err(|_| AskError::Unanswered)?;
            let mut request = tonic::Request::new(payload);
            if let Some(via) = via {
                apply_one_target(request.metadata_mut(), &MachineTarget::from(&via));
            }
            let mut client = MachineRpcClient::new(lease.channel.clone());
            let answered = client.read_routed_copies(request).await;
            // A status with a source broke here, in the transport; the target sent the rest.
            let broke = answered
                .as_ref()
                .is_err_and(|status| std::error::Error::source(status).is_some());
            unfinished.finished = !broke;
            drop(unfinished);
            let response = match answered {
                Ok(response) => response,
                Err(_) if broke => return Err(AskError::Unreached),
                Err(_) => return Err(AskError::Unanswered),
            };
            response
                .into_inner()
                .decode_response()
                .and_then(|response| response.decode::<op::ReadRoutedCopies>())
                .map_err(|_| AskError::Unanswered)
        })
    }
}

#[cfg(test)]
#[path = "live_routes_tests.rs"]
mod tests;
