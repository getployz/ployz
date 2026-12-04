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
    Asked, ContainerId, MachineId, MachineRpcClient, MachineTarget, QualifiedService,
    ReadRoutedCopiesRequest, RouteQuestion, RouteToken, Routed, RoutedCopies, apply_one_target, op,
};
use tokio::{
    sync::{Notify, watch},
    time::Instant,
};
use tonic::transport::{Channel, Endpoint};

use crate::ingress::PublishedRoutes;

pub(crate) const READ_BOUND: Duration = Duration::from_secs(5);
const DIAL_BOUND: Duration = Duration::from_secs(2);
const POLL: Duration = Duration::from_millis(200);
const REFRESH: Duration = Duration::from_secs(1);
const IDLE: Duration = Duration::from_secs(30);
const READER_TTL: Duration = Duration::from_secs(5);

pub(crate) type Question = BTreeMap<QualifiedService, Asked>;
pub(crate) type Answer = BTreeMap<QualifiedService, BTreeMap<ContainerId, Routed>>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Proxy {
    pub(crate) id: MachineId,
    pub(crate) address: SocketAddr,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Heard {
    Answered(Answer),
    Unknown,
    Waiting,
    Failed,
}

impl Heard {
    pub(crate) fn of(answer: Option<Answer>) -> Self {
        answer.map_or(Self::Unknown, Self::Answered)
    }

    pub(crate) fn answered(&self) -> bool {
        matches!(self, Self::Answered(_))
    }

    pub(crate) fn routes_in(&self, service: &QualifiedService, copy: &ContainerId) -> bool {
        matches!(
            self,
            Self::Answered(answer)
                if answer.get(service).and_then(|copies| copies.get(copy)) == Some(&Routed::In)
        )
    }
}

#[derive(Debug)]
pub(crate) enum AskError {
    Unreached,
    Unanswered,
}

pub(crate) type Reading = Pin<Box<dyn Future<Output = Result<RoutedCopies, AskError>> + Send>>;

pub(crate) trait Transport: Send + Sync + 'static {
    fn ask(&self, address: SocketAddr, via: Option<MachineId>, question: Question) -> Reading;
}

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
    wake: Notify,
}

struct LaneState {
    address: SocketAddr,
    readers: BTreeMap<u64, Reader>,
    driving: bool,
    sent: Option<Instant>,
    newest: Option<Read>,
    reached_directly: bool,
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
    heard: Heard,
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
                            reached_directly: false,
                        }),
                        wake: Notify::new(),
                    })
                })
                .clone();
            let mut state = lock(&lane.state);
            if state.address != address {
                state.address = address;
                state.newest = None;
                state.reached_directly = false;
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

    pub(crate) fn extend(&mut self, deadline: Instant) {
        self.deadline = deadline;
        for lane in self.lanes.values() {
            if let Some(reader) = lock(&lane.state).readers.get_mut(&self.id) {
                reader.deadline = deadline;
            }
            lane.wake.notify_one();
        }
    }

    pub(crate) fn changed(&self) -> impl Future<Output = ()> + Send + 'static {
        let heard = Arc::clone(&self.heard);
        async move { heard.notified().await }
    }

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
            heard.insert(self.shared.local, Heard::of(answer));
        }
        heard
    }

    pub(crate) fn satisfied(&self, proxy: &MachineId, satisfied: bool) {
        let Some(lane) = self.lanes.get(proxy) else {
            return;
        };
        if let Some(reader) = lock(&lane.state).readers.get_mut(&self.id) {
            reader.satisfied = satisfied;
        }
        lane.wake.notify_one();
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
        match &read.heard {
            Heard::Failed => Heard::Failed,
            heard @ (Heard::Answered(_) | Heard::Unknown | Heard::Waiting)
                if covers(&read.asked, &reader.question) =>
            {
                heard.clone()
            }
            Heard::Answered(_) | Heard::Unknown | Heard::Waiting => Heard::Waiting,
        }
    }
}

fn covers(asked: &Question, question: &Question) -> bool {
    question
        .iter()
        .all(|(service, wanted)| asked.get(service).is_some_and(|asked| asked.covers(wanted)))
}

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
        let Some((heard, reached)) = finished else {
            continue;
        };
        let mut state = lock(&lane.state);
        if state.address != next.address {
            continue;
        }
        state.newest = Some(Read {
            sent: now,
            asked: next.question,
            heard,
        });
        state.reached_directly = reached;
        for reader in state.readers.values() {
            reader.heard.notify_one();
        }
    }
}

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

async fn read(
    shared: &Shared,
    proxy: MachineId,
    address: SocketAddr,
    question: &Question,
    deadline: Instant,
) -> (Heard, bool) {
    let direct = shared.transport.ask(address, None, question.clone());
    let relayed = match tokio::time::timeout_at(deadline, direct).await {
        Ok(Ok(answer)) => return (identified(proxy, answer), true),
        Ok(Err(AskError::Unanswered)) | Err(_) => return (Heard::Failed, false),
        Ok(Err(AskError::Unreached)) => match relay(shared, proxy) {
            None => return (Heard::Failed, false),
            Some(relay) => {
                let relayed = shared.transport.ask(relay, Some(proxy), question.clone());
                tokio::time::timeout_at(deadline, relayed).await
            }
        },
    };
    let heard = match relayed {
        Ok(Ok(answer)) => identified(proxy, answer),
        Ok(Err(_)) | Err(_) => Heard::Failed,
    };
    (heard, false)
}

fn identified(proxy: MachineId, answer: RoutedCopies) -> Heard {
    if answer.machine == proxy {
        Heard::of(answer.routes)
    } else {
        Heard::Failed
    }
}

fn relay(shared: &Shared, proxy: MachineId) -> Option<SocketAddr> {
    let lanes = lock(&shared.lanes);
    let mut relays: Vec<_> = lanes
        .values()
        .filter(|lane| lane.proxy != proxy)
        .filter_map(|lane| {
            let state = lock(&lane.state);
            state
                .reached_directly
                .then_some((lane.proxy, state.address))
        })
        .collect();
    relays.sort_unstable_by_key(|(id, _)| *id);
    let turn = shared.relays.fetch_add(1, Ordering::Relaxed);
    let index = usize::try_from(turn).unwrap_or_default() % relays.len().max(1);
    relays.get(index).map(|(_, address)| *address)
}

#[derive(Clone)]
pub(crate) struct Waits {
    live: LiveRoutes,
    observer: u64,
    kept: Arc<Mutex<Kept>>,
}

#[derive(Default)]
struct Kept {
    waits: HashMap<u64, KeptWait>,
    readers_by_out: HashMap<ContainerId, u64>,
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

    pub(crate) async fn read(
        &self,
        questions: Vec<RouteQuestion>,
        proxies: &[Proxy],
        within: Duration,
    ) -> Vec<(RouteToken, BTreeMap<MachineId, Heard>)> {
        self.read_until(questions, proxies, within, |heard| {
            heard
                .iter()
                .all(|heard| heard.values().all(|heard| *heard != Heard::Waiting))
        })
        .await
    }

    pub(crate) async fn read_out(
        &self,
        copy: ContainerId,
        service: QualifiedService,
        asked: Asked,
        proxies: &[Proxy],
        done: impl Fn(&BTreeMap<MachineId, Heard>) -> bool,
    ) -> BTreeMap<MachineId, Heard> {
        let token = {
            let kept = lock(&self.kept);
            kept.readers_by_out.get(&copy).map(|reader| RouteToken {
                observer: self.observer,
                reader: *reader,
            })
        };
        let question = RouteQuestion {
            token,
            service,
            asked,
            satisfied: BTreeSet::new(),
        };
        let Some((token, heard)) = self
            .read_until(vec![question], proxies, READ_BOUND, |heard| {
                heard.iter().all(&done)
            })
            .await
            .pop()
        else {
            return BTreeMap::new();
        };
        lock(&self.kept).readers_by_out.insert(copy, token.reader);
        heard
    }

    async fn read_until(
        &self,
        questions: Vec<RouteQuestion>,
        proxies: &[Proxy],
        within: Duration,
        done: impl Fn(&[BTreeMap<MachineId, Heard>]) -> bool,
    ) -> Vec<(RouteToken, BTreeMap<MachineId, Heard>)> {
        let readers: Vec<u64> = {
            let mut kept = lock(&self.kept);
            let until = Instant::now() + READER_TTL;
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
        let end = Instant::now() + within.min(READ_BOUND);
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
            if done(&heard) || Instant::now() >= end {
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

    async fn sweep(self) {
        loop {
            let next = {
                let mut kept = lock(&self.kept);
                let now = Instant::now();
                kept.waits.retain(|_, wait| now < wait.until);
                let Kept {
                    waits,
                    readers_by_out,
                    ..
                } = &mut *kept;
                readers_by_out.retain(|_, reader| waits.contains_key(reader));
                if kept.waits.is_empty() {
                    kept.sweeping = false;
                    return;
                }
                kept.waits
                    .values()
                    .map(|wait| wait.until)
                    .min()
                    .unwrap_or(now + READER_TTL)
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

#[derive(Clone, Default)]
pub(crate) struct Pool {
    inner: Arc<Mutex<PoolState>>,
}

#[derive(Default)]
struct PoolState {
    channels: HashMap<SocketAddr, Pooled>,
    sweeping: bool,
    next_generation: u64,
}

struct Pooled {
    channel: Channel,
    generation: u64,
    leases: usize,
    idle_since: Instant,
}

struct Lease {
    pool: Pool,
    address: SocketAddr,
    generation: u64,
    channel: Channel,
}

impl Pool {
    fn lease(&self, address: SocketAddr) -> Result<Lease, tonic::transport::Error> {
        let mut state = lock(&self.inner);
        let generation = state.next_generation;
        let pooled = match state.channels.entry(address) {
            std::collections::hash_map::Entry::Occupied(pooled) => pooled.into_mut(),
            std::collections::hash_map::Entry::Vacant(vacant) => {
                let channel = Endpoint::from_shared(format!("http://{address}"))?
                    .connect_timeout(DIAL_BOUND)
                    .connect_lazy();
                vacant.insert(Pooled {
                    channel,
                    generation,
                    leases: 0,
                    idle_since: Instant::now(),
                })
            }
        };
        pooled.leases += 1;
        let (channel, generation) = (pooled.channel.clone(), pooled.generation);
        state.next_generation += 1;
        if !state.sweeping {
            state.sweeping = true;
            tokio::spawn(self.clone().sweep());
        }
        Ok(Lease {
            pool: self.clone(),
            address,
            generation,
            channel,
        })
    }

    fn evict(&self, address: SocketAddr) {
        lock(&self.inner).channels.remove(&address);
    }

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
            && pooled.generation == self.generation
        {
            pooled.leases = pooled.leases.saturating_sub(1);
            pooled.idle_since = Instant::now();
        }
    }
}

struct EvictUnlessFinished<'pool> {
    pool: &'pool Pool,
    address: SocketAddr,
    finished: bool,
}

impl Drop for EvictUnlessFinished<'_> {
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
            let mut unfinished = EvictUnlessFinished {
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
