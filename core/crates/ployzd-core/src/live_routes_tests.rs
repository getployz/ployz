#![expect(
    clippy::indexing_slicing,
    reason = "assertions on what each proxy was heard to say and sent"
)]

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    net::{Ipv6Addr, SocketAddr},
    sync::{Arc, Mutex},
    time::Duration,
};

use ployz_core::{
    Asked, ContainerId, MachineId, QualifiedService, RouteQuestion, Routed, RoutedCopies,
};
use ployz_decide::caddy_load::RouteEvidence;
use tokio::{
    sync::{Semaphore, watch},
    time::Instant,
};
use tokio_util::sync::CancellationToken;

use super::{
    Answer, AskError, Heard, LiveRoutes, POLL, Pool, Proxy, Question, READ_BOUND, READER_TTL,
    REFRESH, Reading, Transport, WaitForChange, Waits, Watch,
};
use crate::ingress::PublishedRoutes;

fn polling(mut watch: Watch) -> Watch {
    watch.polled(true);
    watch
}

#[derive(Debug, Eq, PartialEq)]
enum Ended {
    Done(BTreeMap<MachineId, Heard>),
    TimedOut(BTreeMap<MachineId, Heard>),
    Cancelled,
}

impl Watch {
    async fn until(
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

#[derive(Clone)]
enum Mode {
    Answers,
    Unreached,
    Hangs,
    Gated(Arc<Semaphore>),
    UnreachedAfter(Arc<Semaphore>),
}

#[derive(Clone)]
struct FakeProxy {
    answers_as: MachineId,
    routes: Option<Answer>,
    revision: Option<u64>,
    mode: Mode,
}

#[derive(Clone, Debug)]
struct Sent {
    address: SocketAddr,
    via: Option<MachineId>,
    question: Question,
    wait: Option<WaitForChange>,
    at: Instant,
}

#[derive(Default)]
struct FakeState {
    proxies: HashMap<SocketAddr, FakeProxy>,
    addresses: HashMap<MachineId, SocketAddr>,
    sent: Vec<Sent>,
    in_flight: HashMap<SocketAddr, usize>,
    most_in_flight: usize,
    dropped: Vec<Instant>,
}

#[derive(Clone)]
struct Fake {
    state: Arc<Mutex<FakeState>>,
    asks: watch::Sender<usize>,
}

impl Fake {
    fn new() -> Self {
        Self {
            state: Arc::default(),
            asks: watch::channel(0).0,
        }
    }

    fn add(&self, id: MachineId, port: u16, routes: Option<Answer>, mode: Mode) -> Proxy {
        let address = SocketAddr::new(Ipv6Addr::LOCALHOST.into(), port);
        let mut state = self.state.lock().unwrap();
        state.proxies.insert(
            address,
            FakeProxy {
                answers_as: id,
                routes,
                revision: None,
                mode,
            },
        );
        state.addresses.insert(id, address);
        Proxy { id, address }
    }

    fn set(&self, proxy: &Proxy, change: impl FnOnce(&mut FakeProxy)) {
        change(
            self.state
                .lock()
                .unwrap()
                .proxies
                .get_mut(&proxy.address)
                .unwrap(),
        );
    }

    fn sent(&self) -> Vec<Sent> {
        self.state.lock().unwrap().sent.clone()
    }

    async fn asked(&self, count: usize) {
        self.asks
            .subscribe()
            .wait_for(|asked| *asked >= count)
            .await
            .unwrap();
    }
}

struct InFlight {
    state: Arc<Mutex<FakeState>>,
    address: SocketAddr,
    finished: bool,
}

impl Drop for InFlight {
    fn drop(&mut self) {
        let mut state = self.state.lock().unwrap();
        *state.in_flight.get_mut(&self.address).unwrap() -= 1;
        if !self.finished {
            state.dropped.push(Instant::now());
        }
    }
}

impl Transport for Fake {
    fn ask(
        &self,
        address: SocketAddr,
        via: Option<MachineId>,
        question: Question,
        wait: Option<WaitForChange>,
    ) -> Reading {
        let fake = self.clone();
        Box::pin(async move {
            let proxy = {
                let mut state = fake.state.lock().unwrap();
                state.sent.push(Sent {
                    address,
                    via,
                    question: question.clone(),
                    wait,
                    at: Instant::now(),
                });
                let in_flight = state.in_flight.entry(address).or_default();
                *in_flight += 1;
                let in_flight = *in_flight;
                state.most_in_flight = state.most_in_flight.max(in_flight);
                let target = via.map_or(address, |via| state.addresses[&via]);
                state.proxies[&target].clone()
            };
            fake.asks.send_modify(|asks| *asks += 1);
            let mut guard = InFlight {
                state: Arc::clone(&fake.state),
                address,
                finished: false,
            };
            match proxy.mode {
                Mode::Unreached if via.is_none() => {
                    guard.finished = true;
                    return Err(AskError::Unreached);
                }
                Mode::UnreachedAfter(gate) if via.is_none() => {
                    gate.acquire().await.unwrap().forget();
                    guard.finished = true;
                    return Err(AskError::Unreached);
                }
                Mode::Hangs => std::future::pending().await,
                Mode::Gated(gate) => gate.acquire().await.unwrap().forget(),
                Mode::Answers | Mode::Unreached | Mode::UnreachedAfter(_) => {}
            }
            guard.finished = true;
            Ok(RoutedCopies {
                machine: proxy.answers_as,
                routes: proxy.routes.map(|routes| answered(&routes, &question)),
                revision: proxy.revision,
            })
        })
    }
}

fn answered(routes: &Answer, question: &Question) -> Answer {
    question
        .iter()
        .filter_map(|(service, asked)| {
            let routed = routes.get(service)?;
            let answer: BTreeMap<_, _> = routed
                .iter()
                .filter(|(copy, _)| asked.names(copy))
                .map(|(copy, routed)| (*copy, *routed))
                .collect();
            (!answer.is_empty()).then(|| (service.clone(), answer))
        })
        .collect()
}

fn api() -> QualifiedService {
    QualifiedService::parse("app/api").unwrap()
}

fn copy(n: u8) -> ContainerId {
    ContainerId::parse(format!("{n:02x}").repeat(32)).unwrap()
}

fn question(copies: &[u8]) -> Question {
    BTreeMap::from([(
        api(),
        Asked::Copies(copies.iter().map(|n| copy(*n)).collect()),
    )])
}

fn another_service() -> Question {
    BTreeMap::from([(QualifiedService::parse("app/web").unwrap(), Asked::Every)])
}

fn routes(copies: &[u8]) -> Answer {
    BTreeMap::from([(
        api(),
        copies.iter().map(|n| (copy(*n), Routed::In)).collect(),
    )])
}

fn lanes(fake: &Fake) -> (LiveRoutes, MachineId, watch::Sender<PublishedRoutes>) {
    let local = MachineId::random();
    let (published, receiver) = watch::channel(PublishedRoutes::default());
    let live = LiveRoutes::new(local, receiver, Arc::new(fake.clone()));
    (live, local, published)
}

fn answered_in(heard: &Heard, copies: &[u8]) -> bool {
    let Heard::Answered(answer) = heard else {
        return false;
    };
    copies
        .iter()
        .all(|n| answer.get(&api()).and_then(|copies| copies.get(&copy(*n))) == Some(&Routed::In))
}

#[tokio::test(start_paused = true)]
async fn a_silent_proxy_holds_up_no_other_and_never_counts() {
    let fake = Fake::new();
    let (live, local, published) = lanes(&fake);
    published.send_modify(|published| {
        published.evidence =
            RouteEvidence::settled(&BTreeMap::from([(api(), BTreeSet::from([copy(1)]))]));
    });
    let healthy = fake.add(MachineId::random(), 1, Some(routes(&[1])), Mode::Answers);
    let silent = fake.add(MachineId::random(), 2, Some(routes(&[1])), Mode::Hangs);
    let start = Instant::now();
    let local_proxy = Proxy {
        id: local,
        address: SocketAddr::new(Ipv6Addr::LOCALHOST.into(), 3),
    };
    let watch = polling(live.watch(
        [healthy, silent, local_proxy],
        question(&[1]),
        start + Duration::from_secs(30),
    ));
    let cancel = CancellationToken::new();

    let Ended::Done(heard) = watch
        .until(
            |heard| answered_in(&heard[&healthy.id], &[1]) && answered_in(&heard[&local], &[1]),
            &cancel,
        )
        .await
    else {
        panic!("the healthy proxy and this Machine's own answer arrive");
    };
    assert!(Instant::now() - start < Duration::from_millis(1));
    assert_eq!(heard[&silent.id], Heard::Waiting);

    tokio::time::sleep(READ_BOUND + Duration::from_millis(1)).await;
    assert_eq!(
        watch.heard()[&silent.id],
        Heard::Failed,
        "a read past its bound is a gap, never a confirmation"
    );
    assert!(answered_in(&watch.heard()[&healthy.id], &[1]));
    assert_eq!(fake.state.lock().unwrap().most_in_flight, 1);
}

#[tokio::test(start_paused = true)]
async fn a_read_counts_only_from_its_readers_floor_and_question() {
    let fake = Fake::new();
    let (live, _, _published) = lanes(&fake);
    let gate = Arc::new(Semaphore::new(0));
    let proxy = fake.add(
        MachineId::random(),
        1,
        Some(routes(&[1, 2])),
        Mode::Gated(Arc::clone(&gate)),
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    let first = polling(live.watch([proxy], question(&[1]), deadline));
    fake.asked(1).await;
    let wider = polling(live.watch([proxy], question(&[2]), deadline));
    tokio::time::sleep(Duration::from_millis(50)).await;
    let mut later = polling(live.watch([proxy], question(&[1]), deadline));
    gate.add_permits(1);
    let cancel = CancellationToken::new();
    first
        .until(|heard| answered_in(&heard[&proxy.id], &[1]), &cancel)
        .await;
    assert_eq!(
        wider.heard()[&proxy.id],
        Heard::Waiting,
        "a read that never asked about copy 2 says nothing of it"
    );
    assert_eq!(
        later.heard()[&proxy.id],
        Heard::Waiting,
        "a read sent before the reader's floor never counts"
    );

    gate.add_permits(1);
    let Ended::Done(_) = later
        .until(|heard| answered_in(&heard[&proxy.id], &[1]), &cancel)
        .await
    else {
        panic!("the next read counts");
    };
    assert!(answered_in(&wider.heard()[&proxy.id], &[2]));
    tokio::time::sleep(Duration::from_millis(1)).await;
    later.proxies([]);
    later.proxies([proxy]);
    assert_eq!(
        later.heard()[&proxy.id],
        Heard::Waiting,
        "a proxy back from Down counts only reads sent since"
    );
    gate.add_permits(1);
    later
        .until(|heard| answered_in(&heard[&proxy.id], &[1]), &cancel)
        .await;
    let sent = fake.sent();
    assert_eq!(sent[1].question, question(&[1, 2]));
    assert!(sent[1].at - sent[0].at >= POLL);
    assert_eq!(fake.state.lock().unwrap().most_in_flight, 1);
}

#[tokio::test(start_paused = true)]
async fn a_wait_s_token_counts_a_read_slower_than_one_question() {
    let fake = Fake::new();
    let (live, _, _published) = lanes(&fake);
    let gate = Arc::new(Semaphore::new(0));
    let proxy = fake.add(
        MachineId::random(),
        1,
        Some(routes(&[1])),
        Mode::Gated(Arc::clone(&gate)),
    );
    let waits = Waits::new(live);
    let asking = |token| RouteQuestion {
        token,
        service: api(),
        asked: Asked::Copies(BTreeSet::from([copy(1)])),
        satisfied: BTreeSet::new(),
        budget_ms: 5_000,
        proxies: BTreeSet::new(),
    };
    let within = Duration::from_millis(200);

    let [(token, heard)] = waits
        .read(vec![asking(None)], &[proxy], within)
        .await
        .try_into()
        .unwrap();
    assert_eq!(heard[&proxy.id], Heard::Waiting);
    gate.add_permits(1);
    let [(again, heard)] = waits
        .read(vec![asking(Some(token))], &[proxy], within)
        .await
        .try_into()
        .unwrap();

    assert_eq!(again, token);
    assert!(
        answered_in(&heard[&proxy.id], &[1]),
        "the read the wait's first question sent counts for its next: {heard:?}"
    );
    let [(fresh, heard)] = waits
        .read(vec![asking(None)], &[proxy], Duration::ZERO)
        .await
        .try_into()
        .unwrap();
    assert_ne!(fresh, token);
    assert_eq!(
        heard[&proxy.id],
        Heard::Waiting,
        "a wait without its token counts only reads sent from its question"
    );
}

#[tokio::test(start_paused = true)]
async fn a_wait_reads_only_while_one_of_its_polls_is_out() {
    let fake = Fake::new();
    let (live, _, _published) = lanes(&fake);
    let proxy = fake.add(MachineId::random(), 1, Some(routes(&[1])), Mode::Answers);
    let waits = Waits::new(live);
    let asking = |token| RouteQuestion {
        token,
        service: api(),
        asked: Asked::Copies(BTreeSet::from([copy(1)])),
        satisfied: BTreeSet::new(),
        budget_ms: 60_000,
        proxies: BTreeSet::new(),
    };

    let [(token, heard)] = waits
        .read(vec![asking(None)], &[proxy], Duration::from_secs(1))
        .await
        .try_into()
        .unwrap();
    assert!(answered_in(&heard[&proxy.id], &[1]), "{heard:?}");
    let read = fake.sent().len();
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(fake.sent().len(), read, "no read goes out between polls");

    waits
        .read(vec![asking(Some(token))], &[proxy], Duration::from_secs(1))
        .await;
    assert!(fake.sent().len() > read, "the next poll reads again");
}

#[tokio::test(start_paused = true)]
async fn each_out_judges_only_reads_sent_after_it_was_asked() {
    let fake = Fake::new();
    let (live, _, _published) = lanes(&fake);
    let proxy = fake.add(MachineId::random(), 1, Some(routes(&[1])), Mode::Answers);
    let waits = Waits::new(live);
    let proxies = [proxy];
    let out = || {
        waits.read_out(
            api(),
            Asked::Every,
            &proxies,
            |heard| heard.routes_in(&api(), &copy(1)),
            |heard| heard.values().all(Heard::answered),
        )
    };

    let heard = out().await;
    assert!(answered_in(&heard[&proxy.id], &[1]), "{heard:?}");
    fake.set(&proxy, |proxy| proxy.mode = Mode::Hangs);
    tokio::time::sleep(Duration::from_millis(1)).await;
    let start = Instant::now();
    let heard = out().await;

    assert!(
        !heard[&proxy.id].answered(),
        "the earlier Out's answer is not this one's: {heard:?}"
    );
    let counted = fake
        .sent()
        .into_iter()
        .find(|sent| sent.at >= start)
        .unwrap()
        .at;
    assert_eq!(Instant::now(), counted + READ_BOUND);
}

#[tokio::test(start_paused = true)]
async fn a_wait_idle_past_its_lifetime_starts_over() {
    let fake = Fake::new();
    let (live, _, _published) = lanes(&fake);
    let proxy = fake.add(MachineId::random(), 1, Some(routes(&[1])), Mode::Answers);
    let waits = Waits::new(live);
    let asking = |token| RouteQuestion {
        token,
        service: api(),
        asked: Asked::Copies(BTreeSet::from([copy(1)])),
        satisfied: BTreeSet::new(),
        budget_ms: 60_000,
        proxies: BTreeSet::new(),
    };

    let [(token, _)] = waits
        .read(vec![asking(None)], &[proxy], Duration::from_secs(1))
        .await
        .try_into()
        .unwrap();
    tokio::time::sleep(READER_TTL + Duration::from_millis(1)).await;
    let [(again, _)] = waits
        .read(vec![asking(Some(token))], &[proxy], Duration::from_secs(1))
        .await
        .try_into()
        .unwrap();

    assert_ne!(
        again, token,
        "an idle wait ends {READER_TTL:?} after its last poll"
    );
}

#[tokio::test(start_paused = true)]
async fn a_poll_dropped_before_it_returns_ends_its_wait_and_its_read() {
    let fake = Fake::new();
    let (live, _, _published) = lanes(&fake);
    let proxy = fake.add(MachineId::random(), 1, Some(routes(&[1])), Mode::Hangs);
    let waits = Waits::new(live.clone());
    let question = RouteQuestion {
        token: None,
        service: api(),
        asked: Asked::Copies(BTreeSet::from([copy(1)])),
        satisfied: BTreeSet::new(),
        budget_ms: 60_000,
        proxies: BTreeSet::new(),
    };

    let proxies = [proxy];
    tokio::select! {
        _ = waits.read(vec![question], &proxies, READ_BOUND) => panic!("the proxy hangs"),
        () = fake.asked(1) => {}
    }
    tokio::task::yield_now().await;

    assert_eq!(fake.state.lock().unwrap().dropped, [Instant::now()]);
    assert!(live.shared.lanes.lock().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn proxies_answering_different_copies_are_read_again_while_the_wait_lasts() {
    let fake = Fake::new();
    let (live, _, _published) = lanes(&fake);
    let first = fake.add(MachineId::random(), 1, Some(routes(&[1])), Mode::Answers);
    let second = fake.add(MachineId::random(), 2, Some(routes(&[2])), Mode::Answers);
    let waits = Waits::new(live);
    let mut question = RouteQuestion {
        token: None,
        service: api(),
        asked: Asked::Copies(BTreeSet::from([copy(1), copy(2)])),
        satisfied: BTreeSet::new(),
        budget_ms: 60_000,
        proxies: BTreeSet::new(),
    };
    let [(token, _)] = waits
        .read(
            vec![question.clone()],
            &[first, second],
            Duration::from_secs(1),
        )
        .await
        .try_into()
        .unwrap();
    question.token = Some(token);
    question.satisfied = BTreeSet::from([first.id, second.id]);
    fake.set(&second, |proxy| proxy.routes = Some(routes(&[1, 2])));

    let start = Instant::now();
    loop {
        let [(_, heard)] = waits
            .read(
                vec![question.clone()],
                &[first, second],
                Duration::from_secs(1),
            )
            .await
            .try_into()
            .unwrap();
        if answered_in(&heard[&second.id], &[1]) {
            break;
        }
        assert!(
            Instant::now() - start < Duration::from_secs(2),
            "a satisfied proxy is still refreshed: {heard:?}"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_question_s_budget_bounds_its_reads() {
    let fake = Fake::new();
    let (live, _, _published) = lanes(&fake);
    let proxy = fake.add(MachineId::random(), 1, Some(routes(&[1])), Mode::Hangs);
    let waits = Waits::new(live);
    let start = Instant::now();
    let question = RouteQuestion {
        token: None,
        service: api(),
        asked: Asked::Copies(BTreeSet::from([copy(1)])),
        satisfied: BTreeSet::new(),
        budget_ms: 300,
        proxies: BTreeSet::new(),
    };

    let [(_, heard)] = waits
        .read(vec![question], &[proxy], READ_BOUND)
        .await
        .try_into()
        .unwrap();

    assert_eq!(Instant::now(), start + Duration::from_millis(300));
    assert!(!heard[&proxy.id].answered());
    tokio::task::yield_now().await;
    assert_eq!(
        fake.state.lock().unwrap().dropped,
        [start + Duration::from_millis(300)],
        "the read ends with the question's budget"
    );
}

#[tokio::test(start_paused = true)]
async fn a_later_failure_or_another_machine_s_answer_replaces_an_answer() {
    let fake = Fake::new();
    let (live, _, _published) = lanes(&fake);
    let proxy = fake.add(MachineId::random(), 1, Some(routes(&[1])), Mode::Answers);
    let watch = polling(live.watch(
        [proxy],
        question(&[1]),
        Instant::now() + Duration::from_secs(30),
    ));
    let cancel = CancellationToken::new();
    watch
        .until(|heard| answered_in(&heard[&proxy.id], &[1]), &cancel)
        .await;

    fake.set(&proxy, |proxy| proxy.mode = Mode::Unreached);
    watch
        .until(|heard| heard[&proxy.id] == Heard::Failed, &cancel)
        .await;

    fake.set(&proxy, |fake| {
        fake.mode = Mode::Answers;
        fake.answers_as = MachineId::random();
    });
    let reads = fake.sent().len();
    fake.asked(reads + 1).await;
    tokio::time::sleep(Duration::from_millis(1)).await;
    assert_eq!(watch.heard()[&proxy.id], Heard::Failed);

    fake.set(&proxy, |fake| {
        fake.answers_as = proxy.id;
        fake.routes = None;
    });
    let Ended::Done(heard) = watch
        .until(|heard| heard[&proxy.id] == Heard::Unknown, &cancel)
        .await
    else {
        panic!("an unknown answer replaces the confirmation");
    };
    assert!(!answered_in(&heard[&proxy.id], &[1]));
}

#[tokio::test(start_paused = true)]
async fn an_unreached_proxy_is_read_once_through_a_proxy_this_machine_reached() {
    let fake = Fake::new();
    let (live, _, _published) = lanes(&fake);
    let reached = fake.add(MachineId::random(), 1, Some(routes(&[1])), Mode::Answers);
    let cut_off = fake.add(MachineId::random(), 2, Some(routes(&[1])), Mode::Unreached);
    let watch = polling(live.watch(
        [reached, cut_off],
        question(&[1]),
        Instant::now() + Duration::from_secs(30),
    ));
    let cancel = CancellationToken::new();
    let Ended::Done(_) = watch
        .until(|heard| answered_in(&heard[&cut_off.id], &[1]), &cancel)
        .await
    else {
        panic!("the relay reaches the cut-off proxy");
    };
    let relayed: Vec<_> = fake
        .sent()
        .into_iter()
        .filter(|sent| sent.via.is_some())
        .collect();
    assert_eq!(relayed.len(), 1);
    assert_eq!(relayed[0].address, reached.address);
    assert_eq!(relayed[0].via, Some(cut_off.id));
}

#[tokio::test(start_paused = true)]
async fn a_satisfied_reader_slows_its_lane_to_the_refresh_cadence() {
    let fake = Fake::new();
    let (live, _, _published) = lanes(&fake);
    let proxy = fake.add(MachineId::random(), 1, Some(routes(&[1])), Mode::Answers);
    let watch = polling(live.watch(
        [proxy],
        question(&[1]),
        Instant::now() + Duration::from_secs(60),
    ));
    tokio::time::sleep(POLL * 10 - Duration::from_millis(1)).await;
    let polled = fake.sent().len();
    assert_eq!(polled, 10, "a waiting reader reads every {POLL:?}");

    watch.satisfied(&proxy.id, true);
    tokio::time::sleep(REFRESH * 3).await;
    assert_eq!(
        fake.sent().len() - polled,
        3,
        "a satisfied one every {REFRESH:?}"
    );

    watch.satisfied(&proxy.id, false);
    tokio::time::sleep(POLL * 5).await;
    assert!(fake.sent().len() - polled >= 7);
}

#[tokio::test(start_paused = true)]
async fn reads_end_with_their_readers_and_never_outlive_the_deadline() {
    let fake = Fake::new();
    let (live, _, _published) = lanes(&fake);
    let proxy = fake.add(MachineId::random(), 1, Some(routes(&[1])), Mode::Hangs);
    let start = Instant::now();
    let deadline = start + Duration::from_secs(1);
    let watch = polling(live.watch([proxy], question(&[1]), deadline));
    let cancel = CancellationToken::new();
    let Ended::TimedOut(heard) = watch
        .until(|heard| answered_in(&heard[&proxy.id], &[1]), &cancel)
        .await
    else {
        panic!("a silent proxy can't hold the wait past its deadline");
    };
    assert_eq!(Instant::now(), deadline);
    assert!(!matches!(heard[&proxy.id], Heard::Answered(_)));
    tokio::task::yield_now().await;
    assert_eq!(
        fake.state.lock().unwrap().dropped,
        [deadline],
        "the read's bound is clamped to the deadline"
    );
    drop(watch);

    let watch = polling(live.watch(
        [proxy],
        question(&[1]),
        Instant::now() + Duration::from_secs(30),
    ));
    fake.asked(2).await;
    cancel.cancel();
    assert_eq!(watch.until(|_| false, &cancel).await, Ended::Cancelled);
    drop(watch);
    tokio::time::sleep(Duration::from_millis(1)).await;
    assert_eq!(
        fake.state.lock().unwrap().dropped.len(),
        2,
        "the last reader's leaving cancels its read"
    );
    assert!(live.shared.lanes.lock().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn the_pool_closes_a_connection_idle_for_thirty_seconds() {
    let pool = Pool::default();
    let address = SocketAddr::new(Ipv6Addr::LOCALHOST.into(), 1);
    pool.lease(address).unwrap().reusable = true;
    tokio::time::sleep(Duration::from_secs(29)).await;
    assert_eq!(pool.open(), 1);
    let mut held = pool.lease(address).unwrap();
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(pool.open(), 1, "a leased connection stays open");
    held.reusable = true;
    drop(held);
    tokio::time::sleep(Duration::from_secs(32)).await;
    assert_eq!(pool.open(), 0);
    assert!(!pool.inner.lock().unwrap().sweeping);
}

#[tokio::test(start_paused = true)]
async fn an_idle_reader_of_another_service_does_not_keep_a_cancelled_read() {
    let fake = Fake::new();
    let (live, _, _published) = lanes(&fake);
    let proxy = fake.add(MachineId::random(), 1, Some(routes(&[1])), Mode::Hangs);
    let deadline = Instant::now() + Duration::from_secs(30);
    let idle = live.watch([proxy], another_service(), deadline);
    let cancelled = polling(live.watch([proxy], question(&[1]), deadline));
    fake.asked(1).await;

    drop(cancelled);
    tokio::task::yield_now().await;

    assert_eq!(
        fake.state.lock().unwrap().dropped,
        [Instant::now()],
        "no reader left can count the read"
    );
    drop(idle);
}

#[tokio::test(start_paused = true)]
async fn a_poll_that_cannot_count_a_read_does_not_relay_it() {
    let fake = Fake::new();
    let (live, _, _published) = lanes(&fake);
    let reached = fake.add(MachineId::random(), 1, Some(routes(&[1])), Mode::Answers);
    let gate = Arc::new(Semaphore::new(0));
    let cut_off = fake.add(
        MachineId::random(),
        2,
        Some(routes(&[1])),
        Mode::UnreachedAfter(Arc::clone(&gate)),
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut asked = polling(live.watch([reached, cut_off], question(&[1]), deadline));
    fake.asked(2).await;
    asked.polled(false);
    let unrelated = polling(live.watch([reached, cut_off], another_service(), deadline));

    gate.add_permits(1);
    tokio::time::sleep(Duration::from_millis(10)).await;

    assert!(
        fake.sent().iter().all(|sent| sent.via.is_none()),
        "{:?}",
        fake.sent()
    );
    drop((asked, unrelated));
}

#[tokio::test(start_paused = true)]
async fn a_reused_token_keeps_its_earlier_expiry() {
    let fake = Fake::new();
    let (live, _, _published) = lanes(&fake);
    let proxy = fake.add(MachineId::random(), 1, Some(routes(&[1])), Mode::Answers);
    let waits = Waits::new(live);
    let asking = |token, budget_ms| RouteQuestion {
        token,
        service: api(),
        asked: Asked::Copies(BTreeSet::from([copy(1)])),
        satisfied: BTreeSet::new(),
        budget_ms,
        proxies: BTreeSet::new(),
    };
    let start = Instant::now();

    let [(token, _)] = waits
        .read(vec![asking(None, 10_000)], &[proxy], Duration::from_secs(1))
        .await
        .try_into()
        .unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    let [(again, _)] = waits
        .read(
            vec![asking(Some(token), 60_000)],
            &[proxy],
            Duration::from_secs(1),
        )
        .await
        .try_into()
        .unwrap();

    assert_eq!(again, token);
    // Keep polling inside the idle limit with a longer budget. The original
    // expiry still ends the wait, so a later poll must start a fresh read.
    for second in [4, 8, 10] {
        tokio::time::sleep_until(start + Duration::from_secs(second)).await;
        let [(next, _)] = waits
            .read(
                vec![asking(Some(token), 60_000)],
                &[proxy],
                Duration::from_secs(1),
            )
            .await
            .try_into()
            .unwrap();
        assert_eq!(next == token, second < 10);
    }
}

#[tokio::test(start_paused = true)]
async fn an_out_behind_a_read_it_cannot_count_still_hears_a_slow_proxy() {
    let fake = Fake::new();
    let (live, _, _published) = lanes(&fake);
    let gate = Arc::new(Semaphore::new(0));
    let proxy = fake.add(
        MachineId::random(),
        1,
        Some(routes(&[1])),
        Mode::Gated(Arc::clone(&gate)),
    );
    let waits = Waits::new(live.clone());
    let deploy = polling(live.watch(
        [proxy],
        question(&[1]),
        Instant::now() + Duration::from_secs(60),
    ));
    fake.asked(1).await;
    let sent = Instant::now();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let slow = Duration::from_secs(3);
    let proxy_answers = async {
        tokio::time::sleep_until(sent + slow).await;
        gate.add_permits(1);
        fake.asked(2).await;
        tokio::time::sleep(slow).await;
        gate.add_permits(1);
    };

    let proxies = [proxy];
    let (heard, ()) = tokio::join!(
        waits.read_out(
            api(),
            Asked::Copies(BTreeSet::from([copy(1)])),
            &proxies,
            |heard| heard.routes_in(&api(), &copy(1)),
            |heard| heard.values().all(Heard::answered),
        ),
        proxy_answers,
    );

    assert!(answered_in(&heard[&proxy.id], &[1]), "{heard:?}");
    drop(deploy);
}

#[tokio::test(start_paused = true)]
async fn an_out_right_after_a_quick_poll_hears_a_reply_just_inside_one_read_bound() {
    let fake = Fake::new();
    let (live, _, _published) = lanes(&fake);
    let gate = Arc::new(Semaphore::new(0));
    let proxy = fake.add(
        MachineId::random(),
        1,
        Some(routes(&[1])),
        Mode::Gated(Arc::clone(&gate)),
    );
    let waits = Waits::new(live.clone());
    let deploy = polling(live.watch(
        [proxy],
        question(&[1]),
        Instant::now() + Duration::from_secs(60),
    ));
    fake.asked(1).await;
    gate.add_permits(1);
    tokio::time::sleep(Duration::from_millis(1)).await;
    let proxies = [proxy];
    let proxy_answers = async {
        fake.asked(2).await;
        tokio::time::sleep(Duration::from_millis(4900)).await;
        gate.add_permits(1);
    };

    let (heard, ()) = tokio::join!(
        waits.read_out(
            api(),
            Asked::Copies(BTreeSet::from([copy(1)])),
            &proxies,
            |heard| heard.routes_in(&api(), &copy(1)),
            |heard| heard.values().all(Heard::answered),
        ),
        proxy_answers,
    );

    assert!(answered_in(&heard[&proxy.id], &[1]), "{heard:?}");
    drop(deploy);
}

#[tokio::test(start_paused = true)]
async fn an_unsatisfied_reader_long_polls_after_its_first_revision() {
    let fake = Fake::new();
    let (live, _, _published) = lanes(&fake);
    let gate = Arc::new(Semaphore::new(0));
    let proxy = fake.add(
        MachineId::random(),
        1,
        Some(routes(&[])),
        Mode::Gated(Arc::clone(&gate)),
    );
    fake.set(&proxy, |proxy| proxy.revision = Some(7));
    let watch = polling(live.watch(
        [proxy],
        question(&[1]),
        Instant::now() + Duration::from_secs(30),
    ));
    let cancel = CancellationToken::new();

    fake.asked(1).await;
    assert_eq!(
        fake.sent()[0].wait,
        None,
        "the first read never waits for a change"
    );
    gate.add_permits(1);
    let Ended::Done(_) = watch
        .until(|heard| heard[&proxy.id].answered(), &cancel)
        .await
    else {
        panic!("the first read answers");
    };

    fake.set(&proxy, |proxy| {
        proxy.routes = Some(routes(&[1]));
        proxy.revision = Some(8);
    });
    fake.asked(2).await;
    assert_eq!(
        fake.sent()[1].wait,
        Some(WaitForChange {
            wait_ms: 1000,
            after_revision: Some(7),
        }),
        "an unsatisfied reader with a revision long-polls for the next change"
    );

    gate.add_permits(1);
    let Ended::Done(heard) = watch
        .until(|heard| answered_in(&heard[&proxy.id], &[1]), &cancel)
        .await
    else {
        panic!("the long-poll wakes with the new routes");
    };
    assert!(answered_in(&heard[&proxy.id], &[1]));

    watch.satisfied(&proxy.id, true);
    gate.add_permits(1);
    fake.asked(3).await;
    assert_eq!(
        fake.sent()[2].wait,
        None,
        "a satisfied lane refreshes without long-polling"
    );
    drop(watch);
}

#[tokio::test]
async fn cancelling_an_old_read_keeps_the_replacement_connection() {
    let listener = tokio::net::TcpListener::bind((Ipv6Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let address = listener.local_addr().unwrap();
    let pool = Pool::default();
    let start = || pool.ask(address, None, question(&[1]), None);
    let mut first = start();
    let mut old = start();
    assert!(futures_util::poll!(&mut first).is_pending());
    assert!(futures_util::poll!(&mut old).is_pending());
    let _original = tokio::time::timeout(READ_BOUND, listener.accept())
        .await
        .unwrap()
        .unwrap();
    drop(first);
    assert_eq!(pool.open(), 0);

    let mut current = start();
    assert!(futures_util::poll!(&mut current).is_pending());
    let _replacement = tokio::time::timeout(READ_BOUND, listener.accept())
        .await
        .unwrap()
        .unwrap();
    drop(old);
    assert_eq!(
        pool.open(),
        1,
        "an older call evicted a different connection"
    );
    drop(current);
    assert_eq!(pool.open(), 0);
}
