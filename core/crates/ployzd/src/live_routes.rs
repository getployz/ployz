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

use std::{
    collections::{BTreeMap, HashMap},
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
    Asked, ContainerId, MachineId, MachineRpcClient, MachineTarget, QualifiedService,
    ReadRoutedCopiesRequest, RouteQuestion, RouteToken, Routed, RoutedCopies, apply_one_target, op,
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
/// How long an observer keeps a wait's reader after the wait's last question.
const KEEP: Duration = Duration::from_secs(5);
/// The longest an observer waits for answers it hasn't heard before answering a question.
pub(crate) const WITHIN: Duration = READ_BOUND;

pub(crate) type Question = BTreeMap<QualifiedService, Asked>;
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
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the LastIn guard waits through these from the next stage"
    )
)]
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

pub(crate) type Reading = Pin<Box<dyn Future<Output = Result<RoutedCopies, AskError>> + Send>>;

/// How a read reaches a Machine API: directly at `address`, or through the Machine at
/// `address` to `via`. The lane bounds each read and drops it at its bound.
pub(crate) trait Transport: Send + Sync + 'static {
    fn ask(&self, address: SocketAddr, via: Option<MachineId>, question: Question) -> Reading;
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
        let mut watch = Watch {
            shared: Arc::clone(&self.shared),
            id: self.shared.readers.fetch_add(1, Ordering::Relaxed),
            question,
            deadline,
            heard: Arc::new(Notify::new()),
            lanes: BTreeMap::new(),
            local: false,
        };
        watch.proxies(proxies);
        watch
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
    /// Read exactly `proxies` from now on: a proxy new to this watch counts only reads sent
    /// from now, and one left out is no longer read for it.
    pub(crate) fn proxies(&mut self, proxies: impl IntoIterator<Item = Proxy>) {
        let proxies: BTreeMap<_, _> = proxies
            .into_iter()
            .map(|proxy| (proxy.id, proxy.address))
            .collect();
        self.local = proxies.contains_key(&self.shared.local);
        let left: Vec<_> = self
            .lanes
            .keys()
            .filter(|proxy| !proxies.contains_key(proxy))
            .copied()
            .collect();
        for proxy in left {
            if let Some(lane) = self.lanes.remove(&proxy) {
                lock(&lane.state).readers.remove(&self.id);
                lane.wake.notify_one();
            }
        }
        let floor = Instant::now();
        let mut all = lock(&self.shared.lanes);
        for (id, address) in proxies {
            if id == self.shared.local {
                continue;
            }
            let lane = all
                .entry(id)
                .or_insert_with(|| {
                    Arc::new(Lane {
                        proxy: id,
                        state: Mutex::new(LaneState {
                            address,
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
            if state.address != address {
                state.address = address;
                state.newest = None;
                state.reached = false;
            }
            state.readers.entry(self.id).or_insert_with(|| Reader {
                floor,
                question: self.question.clone(),
                deadline: self.deadline,
                satisfied: false,
                heard: Arc::clone(&self.heard),
            });
            if !state.driving {
                state.driving = true;
                tokio::spawn(drive(Arc::clone(&self.shared), Arc::clone(&lane)));
            }
            drop(state);
            lane.wake.notify_one();
            self.lanes.insert(id, lane);
        }
    }

    /// Keep reading until `deadline` rather than the watch's earlier one.
    pub(crate) fn extend(&mut self, deadline: Instant) {
        self.deadline = deadline;
        for lane in self.lanes.values() {
            if let Some(reader) = lock(&lane.state).readers.get_mut(&self.id) {
                reader.deadline = deadline;
            }
            lane.wake.notify_one();
        }
    }

    /// Resolves once some proxy may have said something new.
    pub(crate) fn changed(&self) -> impl Future<Output = ()> + Send + 'static {
        let heard = Arc::clone(&self.heard);
        async move { heard.notified().await }
    }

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
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "the LastIn guard waits through these from the next stage"
        )
    )]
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
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "the LastIn guard waits through these from the next stage"
        )
    )]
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
    question
        .iter()
        .all(|(service, wanted)| asked.get(service).is_some_and(|asked| asked.covers(wanted)))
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
        for (service, asked) in &reader.question {
            let joined = match question.remove(service) {
                Some(joined) => joined.joined(asked),
                None => asked.clone(),
            };
            question.insert(service.clone(), joined);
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

/// The readers an observer keeps for the waits it answers, one per wait token, each
/// dropped [`KEEP`] after its wait's last question. A wait's reader keeps the floor of the
/// wait's first question, so a proxy slower than one question's window still counts later.
#[derive(Clone)]
pub(crate) struct Waits {
    live: LiveRoutes,
    observer: u64,
    kept: Arc<Mutex<Kept>>,
}

#[derive(Default)]
struct Kept {
    waits: HashMap<u64, KeptWait>,
    next: u64,
    sweeping: bool,
}

struct KeptWait {
    watch: Watch,
    service: QualifiedService,
    asked: Asked,
    until: Instant,
}

impl Waits {
    pub(crate) fn new(live: LiveRoutes) -> Self {
        Self {
            live,
            observer: fastrand::u64(..),
            kept: Arc::default(),
        }
    }

    /// What each of `proxies` has said about each question, waiting up to `within` for
    /// any that hasn't said anything yet, with the token each wait sends next.
    pub(crate) async fn read(
        &self,
        questions: Vec<RouteQuestion>,
        proxies: &[Proxy],
        within: Duration,
    ) -> Vec<(RouteToken, BTreeMap<MachineId, Heard>)> {
        let readers: Vec<u64> = {
            let mut kept = lock(&self.kept);
            let until = Instant::now() + KEEP;
            let readers = questions
                .into_iter()
                .map(|question| self.keep(&mut kept, question, proxies, until))
                .collect();
            if !kept.sweeping {
                kept.sweeping = true;
                tokio::spawn(self.clone().sweep());
            }
            readers
        };
        let end = Instant::now() + within.min(WITHIN);
        loop {
            let (heard, changed): (Vec<_>, Vec<_>) = {
                let kept = lock(&self.kept);
                readers
                    .iter()
                    .map(|reader| {
                        kept.waits.get(reader).map_or_else(
                            || (BTreeMap::new(), None),
                            |wait| (wait.watch.heard(), Some(Box::pin(wait.watch.changed()))),
                        )
                    })
                    .unzip()
            };
            let waiting = heard
                .iter()
                .any(|heard| heard.values().any(|heard| *heard == Heard::Waiting));
            if !waiting || Instant::now() >= end {
                return readers
                    .iter()
                    .zip(heard)
                    .map(|(reader, heard)| {
                        let token = RouteToken {
                            observer: self.observer,
                            reader: *reader,
                        };
                        (token, heard)
                    })
                    .collect();
            }
            let changed: Vec<_> = changed.into_iter().flatten().collect();
            if changed.is_empty() {
                tokio::time::sleep_until(end).await;
                continue;
            }
            tokio::select! {
                _ = futures_util::future::select_all(changed) => {}
                () = tokio::time::sleep_until(end) => {}
            }
        }
    }

    /// The reader `question` asks through, kept or made, reading `proxies` until `until`.
    fn keep(
        &self,
        kept: &mut Kept,
        question: RouteQuestion,
        proxies: &[Proxy],
        until: Instant,
    ) -> u64 {
        let RouteQuestion {
            token,
            service,
            asked,
            satisfied,
        } = question;
        let reused = token
            .filter(|token| token.observer == self.observer)
            .map(|token| token.reader)
            .filter(|reader| {
                kept.waits
                    .get(reader)
                    .is_some_and(|wait| wait.service == service && wait.asked == asked)
            });
        let reader = reused.unwrap_or_else(|| {
            let reader = kept.next;
            kept.next += 1;
            let watch = self.live.watch(
                proxies.iter().copied(),
                BTreeMap::from([(service.clone(), asked.clone())]),
                until,
            );
            kept.waits.insert(
                reader,
                KeptWait {
                    watch,
                    service,
                    asked,
                    until,
                },
            );
            reader
        });
        if let Some(wait) = kept.waits.get_mut(&reader) {
            wait.watch.proxies(proxies.iter().copied());
            wait.watch.extend(until);
            wait.until = until;
            for proxy in proxies {
                wait.watch
                    .satisfied(&proxy.id, satisfied.contains(&proxy.id));
            }
        }
        reader
    }

    /// Drop each reader its wait stopped asking through, and end once none is kept.
    async fn sweep(self) {
        loop {
            let next = {
                let mut kept = lock(&self.kept);
                let now = Instant::now();
                kept.waits.retain(|_, wait| now < wait.until);
                if kept.waits.is_empty() {
                    kept.sweeping = false;
                    return;
                }
                kept.waits
                    .values()
                    .map(|wait| wait.until)
                    .min()
                    .unwrap_or(now + KEEP)
            };
            tokio::time::sleep_until(next).await;
        }
    }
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
    fn ask(&self, address: SocketAddr, via: Option<MachineId>, question: Question) -> Reading {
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

/// Proxies a test answers by address, each from the routes it published. Any other
/// address goes unanswered.
#[cfg(test)]
pub(crate) struct Published(
    pub(crate) BTreeMap<SocketAddr, (MachineId, watch::Receiver<PublishedRoutes>)>,
);

#[cfg(test)]
impl Transport for Published {
    fn ask(&self, address: SocketAddr, _via: Option<MachineId>, question: Question) -> Reading {
        let answer = self
            .0
            .get(&address)
            .map(|(machine, published)| RoutedCopies {
                machine: *machine,
                routes: published.borrow().evidence.answer(&question),
            });
        Box::pin(async move { answer.ok_or(AskError::Unanswered) })
    }
}

#[cfg(test)]
#[path = "live_routes_tests.rs"]
mod tests;
