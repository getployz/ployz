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
    Asked, ContainerId, MachineId, MachineRpcClient, QualifiedService, ReadRoutedCopiesRequest,
    RouteQuestion, RouteToken, Routed, RoutedCopies, op,
};
use tokio::{sync::Notify, time::Instant};
use tonic::transport::{Channel, Endpoint};

#[cfg(any(test, feature = "test-support"))]
use crate::ingress::PublishedRoutes;
#[cfg(any(test, feature = "test-support"))]
use tokio::sync::watch;

pub(crate) const READ_BOUND: Duration = Duration::from_secs(5);
const DIAL_BOUND: Duration = Duration::from_secs(2);
const POLL: Duration = Duration::from_millis(100);
const REFRESH: Duration = Duration::from_millis(300);
const WAIT_FOR_CHANGE: Duration = Duration::from_millis(1000);
const WAIT_MARGIN: Duration = Duration::from_millis(50);
const LONG_POLL_GAP: Duration = Duration::from_millis(5);
const IDLE: Duration = Duration::from_secs(30);
const READER_TTL: Duration = Duration::from_secs(5);
const BUDGET: Duration = ployz_core::ACK_WAIT;
/// An Out's whole observation: a read already in flight that it can't count, the lane's
/// spacing, then one full read it can.
const OUT_BUDGET: Duration = READ_BOUND.saturating_mul(2).saturating_add(REFRESH);

pub(crate) type Question = BTreeMap<QualifiedService, Asked>;
pub(crate) type Answer = BTreeMap<QualifiedService, BTreeMap<ContainerId, Routed>>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Proxy {
    pub(crate) id: MachineId,
    pub(crate) address: SocketAddr,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Heard {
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
                if answer.get(service).and_then(|copies| copies.get(copy)).is_some_and(Routed::confirmed)
        )
    }
}

/// The proxy gave no answer of its own: unreached, refused or garbled alike.
#[derive(Debug)]
pub struct AskError;

pub(crate) type Reading = Pin<Box<dyn Future<Output = Result<RoutedCopies, AskError>> + Send>>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WaitForChange {
    pub wait_ms: u64,
    pub after_revision: Option<u64>,
}

/// Asks the proxy at `address` itself. No other Machine may answer for it.
pub trait Transport: Send + Sync + 'static {
    fn ask(&self, address: SocketAddr, question: Question, wait: Option<WaitForChange>) -> Reading;
}

#[derive(Clone)]
pub struct LiveRoutes {
    shared: Arc<Shared>,
}

struct Shared {
    local: MachineId,
    published: crate::serving::Routes,
    transport: Arc<dyn Transport>,
    lanes: Mutex<HashMap<MachineId, Arc<Lane>>>,
    readers: AtomicU64,
}

struct Lane {
    proxy: MachineId,
    state: Mutex<LaneState>,
    wake: Notify,
}

struct LaneState {
    address: SocketAddr,
    /// Bumped whenever `address` changes. Only a read sent to the current target counts.
    target: u64,
    readers: BTreeMap<u64, Reader>,
    driving: bool,
    sent: Option<Instant>,
    newest: Option<Read>,
    last_waited_revision: Option<u64>,
}

struct Reader {
    floor: Instant,
    question: Question,
    deadline: Instant,
    satisfied: bool,
    polls: usize,
    delivered: u64,
    first_counted: Option<Instant>,
    heard: Arc<Notify>,
}

struct Read {
    sent: Instant,
    received: Instant,
    asked: Question,
    heard: Heard,
    revision: Option<u64>,
}

impl LiveRoutes {
    pub fn new(
        local: MachineId,
        published: impl Into<crate::serving::Routes>,
        transport: Arc<dyn Transport>,
    ) -> Self {
        Self {
            shared: Arc::new(Shared {
                local,
                published: published.into(),
                transport,
                lanes: Mutex::default(),
                readers: AtomicU64::new(0),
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
            polls: 0,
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
    polls: usize,
}

impl Watch {
    pub(crate) fn proxies(&mut self, proxies: impl IntoIterator<Item = Proxy>) {
        let proxies: BTreeMap<_, _> = proxies
            .into_iter()
            .map(|proxy| (proxy.id, proxy.address))
            .collect();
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
            let lane = all
                .entry(id)
                .or_insert_with(|| {
                    Arc::new(Lane {
                        proxy: id,
                        state: Mutex::new(LaneState {
                            address,
                            target: 0,
                            readers: BTreeMap::new(),
                            driving: false,
                            sent: None,
                            newest: None,
                            last_waited_revision: None,
                        }),
                        wake: Notify::new(),
                    })
                })
                .clone();
            let mut state = lock(&lane.state);
            if state.address != address {
                state.address = address;
                state.target += 1;
                state.newest = None;
                state.last_waited_revision = None;
                for reader in state.readers.values_mut() {
                    reader.first_counted = None;
                }
            }
            state.readers.entry(self.id).or_insert_with(|| Reader {
                floor,
                question: self.question.clone(),
                deadline: self.deadline,
                satisfied: false,
                polls: self.polls,
                delivered: 0,
                first_counted: None,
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

    /// One read bound past the latest of each lane's first read this watch can count, once
    /// every lane has sent one.
    fn counted_until(&self) -> Option<Instant> {
        let mut until = Instant::now();
        for lane in self.lanes.values() {
            let first = lock(&lane.state).readers.get(&self.id)?.first_counted?;
            until = until.max(first + READ_BOUND);
        }
        Some(until)
    }

    fn end_at(&mut self, deadline: Instant) {
        self.deadline = deadline;
        for lane in self.lanes.values() {
            if let Some(reader) = lock(&lane.state).readers.get_mut(&self.id) {
                reader.deadline = deadline;
            }
            lane.wake.notify_one();
        }
    }

    fn polled(&mut self, polling: bool) {
        if polling {
            self.polls += 1;
        } else {
            self.polls = self.polls.saturating_sub(1);
        }
        for lane in self.lanes.values() {
            if let Some(reader) = lock(&lane.state).readers.get_mut(&self.id) {
                reader.polls = self.polls;
            }
            lane.wake.notify_one();
        }
    }

    pub(crate) fn changed(&self) -> impl Future<Output = ()> + Send + 'static {
        let heard = Arc::clone(&self.heard);
        async move { heard.notified().await }
    }

    pub(crate) fn heard(&self) -> BTreeMap<MachineId, Heard> {
        self.lanes
            .iter()
            .map(|(proxy, lane)| (*proxy, lane.heard(self.id)))
            .collect()
    }

    fn delivered(&self) -> BTreeMap<MachineId, u64> {
        self.lanes
            .iter()
            .filter_map(|(proxy, lane)| {
                let state = lock(&lane.state);
                let reader = state.readers.get(&self.id)?;
                Some((*proxy, reader.delivered))
            })
            .collect()
    }

    fn settled(&self, (asked, since): &(Instant, BTreeMap<MachineId, u64>)) -> bool {
        let fresh = self.lanes.iter().all(|(proxy, lane)| {
            let state = lock(&lane.state);
            let refreshed = state
                .newest
                .as_ref()
                .is_some_and(|read| read.sent + REFRESH > *asked);
            state.readers.get(&self.id).is_none_or(|reader| {
                reader.satisfied && refreshed
                    || since.get(proxy).is_none_or(|was| reader.delivered > *was)
            })
        });
        fresh && self.heard().values().all(|heard| *heard != Heard::Waiting)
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

impl Reader {
    fn counts(&self, sent: Instant, asked: &Question, now: Instant) -> bool {
        now < self.deadline && self.floor <= sent && covers(asked, &self.question)
    }
}

impl Lane {
    fn wanted(&self, target: u64, sent: Instant, asked: &Question) -> bool {
        let now = Instant::now();
        let state = lock(&self.state);
        state.target == target
            && state
                .readers
                .values()
                .any(|reader| reader.counts(sent, asked, now))
    }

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
    target: u64,
    question: Question,
    after_revision: Option<u64>,
}

async fn drive(shared: Arc<Shared>, lane: Arc<Lane>) {
    loop {
        let wake = lane.wake.notified();
        let next = match next_read(&shared, &lane) {
            Turn::Gone => return,
            Turn::Idle => {
                wake.await;
                continue;
            }
            Turn::Read(next) => next,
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
        let wait = next.after_revision.and_then(|after_revision| {
            let wait = WAIT_FOR_CHANGE.min(bound.saturating_sub(WAIT_MARGIN));
            let wait_ms = u64::try_from(wait.as_millis()).unwrap_or(u64::MAX);
            (wait_ms > 0).then_some(WaitForChange {
                wait_ms,
                after_revision: Some(after_revision),
            })
        });
        {
            let mut state = lock(&lane.state);
            state.sent = Some(now);
            state.last_waited_revision = wait.and_then(|wait| wait.after_revision);
            for reader in state.readers.values_mut() {
                if reader.first_counted.is_none() && reader.counts(now, &next.question, now) {
                    reader.first_counted = Some(now);
                    reader.heard.notify_one();
                }
            }
        }
        let finished = {
            let read = read(&shared, &lane, &next, wait, now + bound);
            let mut read = std::pin::pin!(read);
            loop {
                let wake = lane.wake.notified();
                tokio::select! {
                    finished = &mut read => break Some(finished),
                    () = wake => {
                        if !lane.wanted(next.target, now, &next.question) {
                            break None;
                        }
                    }
                }
            }
        };
        let Some((heard, revision)) = finished else {
            continue;
        };
        let mut state = lock(&lane.state);
        if state.target != next.target {
            continue;
        }
        state.newest = Some(Read {
            sent: now,
            received: Instant::now(),
            asked: next.question,
            heard,
            revision,
        });
        for reader in state.readers.values_mut() {
            reader.delivered += 1;
            reader.heard.notify_one();
        }
    }
}

enum Turn {
    Gone,
    Idle,
    Read(Next),
}

fn next_read(shared: &Shared, lane: &Arc<Lane>) -> Turn {
    let state = lock(&lane.state);
    if !state.readers.is_empty() {
        return plan_read(&state);
    }
    drop(state);
    let mut lanes = lock(&shared.lanes);
    let mut state = lock(&lane.state);
    if state.readers.is_empty() {
        state.driving = false;
        lanes.remove(&lane.proxy);
        return Turn::Gone;
    }
    plan_read(&state)
}

fn plan_read(state: &LaneState) -> Turn {
    let now = Instant::now();
    let polling: Vec<&Reader> = state
        .readers
        .values()
        .filter(|reader| reader.polls > 0 && now < reader.deadline)
        .collect();
    let Some(deadline) = polling.iter().map(|reader| reader.deadline).max() else {
        return Turn::Idle;
    };
    let all_satisfied = polling.iter().all(|reader| reader.satisfied);
    let period = if all_satisfied { REFRESH } else { POLL };
    let after_revision = (!all_satisfied)
        .then_some(state.newest.as_ref())
        .flatten()
        .filter(|read| {
            read.revision.is_some()
                && polling.iter().all(|reader| {
                    read.sent >= reader.floor && covers(&read.asked, &reader.question)
                })
        })
        .and_then(|read| read.revision);
    let mut question = Question::new();
    for reader in polling {
        for (service, asked) in &reader.question {
            let joined = match question.remove(service) {
                Some(joined) => joined.joined(asked),
                None => asked.clone(),
            };
            question.insert(service.clone(), joined);
        }
    }
    let at = match (after_revision, &state.newest) {
        (Some(revision), Some(newest)) if Some(revision) != state.last_waited_revision => {
            newest.received + LONG_POLL_GAP
        }
        _ => state.sent.map_or(now, |sent| sent + period),
    };
    Turn::Read(Next {
        at,
        deadline,
        address: state.address,
        target: state.target,
        question,
        after_revision,
    })
}

/// One read of the proxy itself. Anything but its own answer, sent to its current
/// address, is a failure.
async fn read(
    shared: &Shared,
    lane: &Lane,
    next: &Next,
    wait: Option<WaitForChange>,
    deadline: Instant,
) -> (Heard, Option<u64>) {
    if lane.proxy == shared.local {
        let checked = shared
            .published
            .read(wait.map(|w| w.wait_ms), wait.and_then(|w| w.after_revision));
        return match tokio::time::timeout_at(deadline, checked).await {
            Ok(routes) => (
                Heard::of(routes.evidence.answer(&next.question)),
                Some(routes.count),
            ),
            Err(_) => (Heard::Failed, None),
        };
    }
    let asked = shared
        .transport
        .ask(next.address, next.question.clone(), wait);
    match tokio::time::timeout_at(deadline, asked).await {
        Ok(Ok(answer)) if answer.machine == lane.proxy => {
            (Heard::of(answer.routes), answer.revision)
        }
        Ok(Ok(_) | Err(_)) | Err(_) => (Heard::Failed, None),
    }
}

#[derive(Clone)]
pub struct Waits {
    live: LiveRoutes,
    observer: u64,
    kept: Arc<Mutex<Kept>>,
}

#[derive(Default)]
struct Kept {
    waits: HashMap<u64, KeptWait>,
    next: u64,
    sweeping: bool,
    swept: Arc<Notify>,
}

struct KeptWait {
    watch: Watch,
    service: QualifiedService,
    asked: Asked,
    until: Instant,
    idle_since: Option<Instant>,
}

impl KeptWait {
    fn ends(&self) -> Instant {
        self.idle_since
            .map_or(self.until, |idle| self.until.min(idle + READER_TTL))
    }
}

/// A poll in flight. A poll that returns leaves its readers idle for the next one;
/// one dropped before it returns, or that ran into its deadline, ends them.
struct Polling {
    kept: Arc<Mutex<Kept>>,
    readers: Vec<u64>,
    returned: bool,
}

impl Drop for Polling {
    fn drop(&mut self) {
        let mut kept = lock(&self.kept);
        let now = Instant::now();
        for reader in &self.readers {
            let ended = match kept.waits.get_mut(reader) {
                Some(wait) if self.returned && now < wait.until => {
                    wait.watch.polled(false);
                    if wait.watch.polls == 0 {
                        wait.idle_since = Some(now);
                    }
                    false
                }
                Some(wait) => {
                    wait.watch.polled(false);
                    wait.watch.polls == 0
                }
                None => false,
            };
            if ended {
                kept.waits.remove(reader);
            }
        }
        kept.swept.notify_one();
    }
}

impl Waits {
    #[must_use]
    pub fn new(live: LiveRoutes) -> Self {
        Self {
            live,
            observer: fastrand::u64(..),
            kept: Arc::default(),
        }
    }

    pub async fn read(
        &self,
        questions: Vec<RouteQuestion>,
        proxies: &[Proxy],
        within: Duration,
    ) -> Vec<(RouteToken, BTreeMap<MachineId, Heard>)> {
        let readers = self.start(questions, proxies);
        let asked = Instant::now();
        let since: Vec<_> = {
            let kept = lock(&self.kept);
            readers
                .iter()
                .map(|reader| {
                    let delivered = kept
                        .waits
                        .get(reader)
                        .map(|wait| wait.watch.delivered())
                        .unwrap_or_default();
                    (asked, delivered)
                })
                .collect()
        };
        let kept = Arc::clone(&self.kept);
        self.read_until(readers, within, move |readers| {
            let kept = lock(&kept);
            readers.iter().zip(&since).all(|(reader, since)| {
                kept.waits
                    .get(reader)
                    .is_none_or(|wait| wait.watch.settled(since))
            })
        })
        .await
    }

    pub(crate) async fn read_out(
        &self,
        service: QualifiedService,
        asked: Asked,
        proxies: &[Proxy],
        confirms: impl Fn(&Heard) -> bool,
        done: impl Fn(&BTreeMap<MachineId, Heard>) -> bool,
    ) -> BTreeMap<MachineId, Heard> {
        let question = RouteQuestion {
            token: None,
            service,
            asked,
            satisfied: BTreeSet::new(),
            budget_ms: millis(OUT_BUDGET),
            proxies: BTreeSet::new(),
        };
        let readers = self.start(vec![question], proxies);
        let _polling = self.polling(&readers);
        let cap = Instant::now() + OUT_BUDGET;
        loop {
            let (heard, changed, end) = {
                let kept = lock(&self.kept);
                let Some(wait) = readers.first().and_then(|reader| kept.waits.get(reader)) else {
                    return BTreeMap::new();
                };
                let changed = wait.watch.changed();
                let heard = wait.watch.heard();
                for (proxy, heard) in &heard {
                    wait.watch.satisfied(proxy, confirms(heard));
                }
                let end = wait.watch.counted_until().map_or(cap, |end| end.min(cap));
                (heard, changed, end)
            };
            if done(&heard) || Instant::now() >= end {
                return heard;
            }
            tokio::select! {
                () = changed => {}
                () = tokio::time::sleep_until(end) => {}
            }
        }
    }

    fn start(&self, questions: Vec<RouteQuestion>, proxies: &[Proxy]) -> Vec<u64> {
        let mut kept = lock(&self.kept);
        let now = Instant::now();
        let readers = questions
            .into_iter()
            .map(|question| self.keep(&mut kept, question, proxies, now))
            .collect();
        if !kept.sweeping {
            kept.sweeping = true;
            tokio::spawn(self.clone().sweep());
        }
        readers
    }

    fn polling(&self, readers: &[u64]) -> Polling {
        let mut kept = lock(&self.kept);
        for reader in readers {
            if let Some(wait) = kept.waits.get_mut(reader) {
                wait.watch.polled(true);
                wait.idle_since = None;
            }
        }
        Polling {
            kept: Arc::clone(&self.kept),
            readers: readers.to_vec(),
            returned: false,
        }
    }

    async fn read_until(
        &self,
        readers: Vec<u64>,
        within: Duration,
        done: impl Fn(&[u64]) -> bool,
    ) -> Vec<(RouteToken, BTreeMap<MachineId, Heard>)> {
        let mut polling = self.polling(&readers);
        let until = {
            let kept = lock(&self.kept);
            readers
                .iter()
                .filter_map(|reader| kept.waits.get(reader).map(|wait| wait.until))
                .max()
        };
        let now = Instant::now();
        let end = until.map_or(now, |until| until.min(now + within.min(READ_BOUND)));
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
            if done(&readers) || Instant::now() >= end {
                polling.returned = true;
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
        roster: &[Proxy],
        now: Instant,
    ) -> u64 {
        let RouteQuestion {
            token,
            service,
            asked,
            satisfied,
            budget_ms,
            proxies: targeted,
        } = question;
        let proxies: Vec<Proxy> = roster
            .iter()
            .filter(|proxy| targeted.is_empty() || targeted.contains(&proxy.id))
            .copied()
            .collect();
        let until = now + Duration::from_millis(u64::from(budget_ms)).min(BUDGET);
        let reused = token
            .filter(|token| token.observer == self.observer)
            .map(|token| token.reader)
            .filter(|reader| {
                kept.waits.get(reader).is_some_and(|wait| {
                    now < wait.ends() && wait.service == service && wait.asked == asked
                })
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
                    idle_since: None,
                },
            );
            reader
        });
        if let Some(wait) = kept.waits.get_mut(&reader) {
            let until = until.min(wait.until);
            wait.watch.proxies(proxies.iter().copied());
            wait.watch.end_at(until);
            wait.until = until;
            for proxy in proxies {
                wait.watch
                    .satisfied(&proxy.id, satisfied.contains(&proxy.id));
            }
        }
        kept.swept.notify_one();
        reader
    }

    async fn sweep(self) {
        loop {
            let swept = Arc::clone(&lock(&self.kept).swept);
            let woken = swept.notified();
            let next = {
                let mut kept = lock(&self.kept);
                let now = Instant::now();
                kept.waits.retain(|_, wait| now < wait.ends());
                if kept.waits.is_empty() {
                    kept.sweeping = false;
                    return;
                }
                kept.waits
                    .values()
                    .map(KeptWait::ends)
                    .min()
                    .unwrap_or(now + READER_TTL)
            };
            tokio::select! {
                () = tokio::time::sleep_until(next) => {}
                () = woken => {}
            }
        }
    }
}

pub(crate) fn millis(duration: Duration) -> u32 {
    u32::try_from(duration.as_millis()).unwrap_or(u32::MAX)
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
    fn ask(&self, address: SocketAddr, question: Question, wait: Option<WaitForChange>) -> Reading {
        let pool = self.clone();
        Box::pin(async move {
            let lease = pool.lease(address).map_err(|_| AskError)?;
            let mut unfinished = EvictUnlessFinished {
                pool: &pool,
                address,
                finished: false,
            };
            let payload = op::ReadRoutedCopies::into_request(ReadRoutedCopiesRequest {
                asked: question,
                wait_for_change_ms: wait.map(|wait| wait.wait_ms),
                after_revision: wait.and_then(|wait| wait.after_revision),
            })
            .encode()
            .map_err(|_| AskError)?;
            #[expect(
                clippy::disallowed_methods,
                reason = "a pooled long poll, whose caller bounds each read"
            )]
            let mut client = MachineRpcClient::new(lease.channel.clone());
            let answered = client
                .read_routed_copies(tonic::Request::new(payload))
                .await;
            // A status with a source broke here, in the transport; the target sent the rest.
            let broke = answered
                .as_ref()
                .is_err_and(|status| std::error::Error::source(status).is_some());
            unfinished.finished = !broke;
            drop(unfinished);
            answered
                .map_err(|_| AskError)?
                .into_inner()
                .decode_response()
                .and_then(|response| response.decode::<op::ReadRoutedCopies>())
                .map_err(|_| AskError)
        })
    }
}

#[cfg(any(test, feature = "test-support"))]
pub struct Published(pub BTreeMap<SocketAddr, (MachineId, watch::Receiver<PublishedRoutes>)>);

#[cfg(any(test, feature = "test-support"))]
impl Transport for Published {
    fn ask(
        &self,
        address: SocketAddr,
        question: Question,
        _wait: Option<WaitForChange>,
    ) -> Reading {
        let answer = self
            .0
            .get(&address)
            .map(|(machine, published)| RoutedCopies {
                machine: *machine,
                routes: published.borrow().evidence.answer(&question),
                revision: None,
            });
        Box::pin(async move { answer.ok_or(AskError) })
    }
}

#[cfg(test)]
#[path = "live_routes_tests.rs"]
mod tests;
