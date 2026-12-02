use std::{
    collections::BTreeSet,
    future::Future,
    path::PathBuf,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll},
    time::Duration,
};

use futures_util::{
    FutureExt as _, Stream,
    future::{BoxFuture, Shared, WeakShared},
};
use ployz_core::{OpaquePayload, ServerPhase, ServerWork};
use tokio::{
    sync::{mpsc, watch},
    time::Instant,
};
use tonic::{Response, Status};

const FRAME_EVERY: Duration = Duration::from_secs(1);
const PROBE_AFTER: Duration = Duration::from_secs(2);

tokio::task_local! {
    static WORK: Option<Work>;
}

fn current() -> Option<Work> {
    WORK.try_with(Option::clone).ok().flatten()
}

#[derive(Clone)]
pub(crate) struct Work {
    state: Arc<watch::Sender<State>>,
    pulse: Pulse,
}

struct State {
    phase: ServerPhase,
    moved: u64,
    busy: Option<(u32, Instant)>,
    remote: u32,
    claiming: u32,
    waiting: Option<(Arc<Line>, u64)>,
}

impl State {
    fn probed_busy(&self) -> Option<Instant> {
        self.busy
            .filter(|_| self.remote == 0 && self.claiming == 0)
            .map(|(_, since)| since)
    }
}

#[derive(Clone)]
pub(crate) struct Pulse(Arc<watch::Sender<u64>>);

impl Default for Pulse {
    fn default() -> Self {
        Self(Arc::new(watch::channel(0).0))
    }
}

impl Pulse {
    fn tick(&self) {
        self.0.send_modify(|ticks| *ticks = ticks.wrapping_add(1));
    }
}

#[derive(Default)]
pub(crate) struct Line(Mutex<(u64, BTreeSet<u64>)>);

impl Line {
    fn join(&self) -> u64 {
        let mut line = self.0.lock().expect("a claim's line is never poisoned");
        let place = line.0;
        line.0 += 1;
        line.1.insert(place);
        place
    }

    fn leave(&self, place: u64) {
        self.0
            .lock()
            .expect("a claim's line is never poisoned")
            .1
            .remove(&place);
    }

    fn ahead(&self, place: u64) -> u32 {
        let line = self.0.lock().expect("a claim's line is never poisoned");
        u32::try_from(line.1.range(..place).count())
            .unwrap_or(u32::MAX)
            .saturating_add(1)
    }
}

fn with(report: impl FnOnce(&Work)) {
    if let Some(work) = current() {
        report(&work);
    }
}

pub(crate) fn phase(phase: ServerPhase) {
    with(|work| {
        work.state.send_modify(|state| {
            state.phase = phase;
            state.moved += 1;
        });
        work.pulse.tick();
    });
}

pub(crate) fn moved() {
    with(|work| {
        work.state.send_modify(|state| state.moved += 1);
        work.pulse.tick();
    });
}

pub(crate) async fn busy<T>(step: impl Future<Output = T>) -> T {
    struct Open {
        work: Option<Work>,
        returned: bool,
    }
    impl Drop for Open {
        fn drop(&mut self) {
            if let Some(work) = &self.work {
                let returned = self.returned;
                work.state.send_modify(|state| {
                    state.busy = match state.busy {
                        Some((depth, since)) if depth > 1 => Some((depth - 1, since)),
                        _ => None,
                    };
                    if returned {
                        state.moved += 1;
                    }
                });
                if returned {
                    work.pulse.tick();
                }
            }
        }
    }
    let work = current();
    if let Some(work) = &work {
        work.state.send_modify(|state| {
            state.busy = Some(match state.busy {
                Some((depth, since)) => (depth + 1, since),
                None => (1, Instant::now()),
            });
        });
    }
    let mut open = Open {
        work,
        returned: false,
    };
    let output = step.await;
    open.returned = true;
    output
}

pub(crate) struct Away {
    work: Option<Work>,
    away: bool,
}

impl Away {
    pub(crate) fn begin() -> Self {
        let mut away = Self {
            work: current(),
            away: false,
        };
        away.left();
        away
    }

    pub(crate) fn left(&mut self) {
        if !self.away {
            self.away = true;
            if let Some(work) = &self.work {
                work.state.send_modify(|state| state.remote += 1);
            }
        }
    }

    pub(crate) fn arrived(&mut self) {
        if self.away {
            self.away = false;
            if let Some(work) = &self.work {
                work.state
                    .send_modify(|state| state.remote = state.remote.saturating_sub(1));
            }
        }
    }
}

impl Drop for Away {
    fn drop(&mut self) {
        self.arrived();
    }
}

pub(crate) async fn remote<T>(step: impl Future<Output = T>) -> T {
    let away = Away::begin();
    let output = step.await;
    drop(away);
    moved();
    output
}

pub(crate) async fn queued<T>(line: Option<&Arc<Line>>, claim: impl Future<Output = T>) -> T {
    struct Waiting {
        work: Work,
        before: Option<ServerPhase>,
        line: Option<(Arc<Line>, u64)>,
        acquired: bool,
    }
    impl Drop for Waiting {
        fn drop(&mut self) {
            let counted = self.line.take().is_some_and(|(line, place)| {
                line.leave(place);
                true
            });
            let before = self.before.take();
            let acquired = self.acquired;
            self.work.state.send_modify(|state| {
                state.claiming = state.claiming.saturating_sub(1);
                if counted {
                    state.waiting = None;
                }
                if let Some(before) = before {
                    state.phase = before;
                }
                if acquired {
                    state.moved += 1;
                }
            });
            if acquired {
                self.work.pulse.tick();
            }
        }
    }
    let Some(work) = current() else {
        return claim.await;
    };
    let line = line.map(|line| (Arc::clone(line), line.join()));
    let mut before = None;
    work.state.send_modify(|state| {
        if !matches!(state.phase, ServerPhase::Queued { .. }) {
            before = Some(std::mem::replace(
                &mut state.phase,
                ServerPhase::Queued { ahead: None },
            ));
        }
        state.claiming += 1;
        if line.is_some() {
            state.waiting.clone_from(&line);
        }
    });
    let mut waiting = Waiting {
        work,
        before,
        line,
        acquired: false,
    };
    let held = claim.await;
    waiting.acquired = true;
    held
}

pub(crate) fn carried<F: Future>(work: F) -> impl Future<Output = F::Output> {
    WORK.scope(current(), Box::pin(work))
}

pub(crate) type Probe = Arc<dyn Fn() -> BoxFuture<'static, Probed> + Send + Sync>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Probed {
    Silent,
    Answered { slow_disk: bool },
}

#[derive(Default)]
pub(crate) struct Liveness {
    running: Mutex<Option<WeakShared<BoxFuture<'static, Probed>>>>,
    writing: Arc<Mutex<Option<Write>>>,
}

struct Write {
    task: tokio::task::AbortHandle,
    written: Shared<BoxFuture<'static, Option<Duration>>>,
}

impl Liveness {
    pub(crate) fn check(
        &self,
        start: impl FnOnce() -> BoxFuture<'static, Probed>,
    ) -> Shared<BoxFuture<'static, Probed>> {
        let mut running = self
            .running
            .lock()
            .expect("the liveness check is never poisoned");
        match running.as_ref().and_then(WeakShared::upgrade) {
            Some(check) if check.peek().is_none() => check,
            _ => {
                let check = start().shared();
                *running = check.downgrade();
                check
            }
        }
    }

    pub(crate) fn synced_write(
        &self,
        path: PathBuf,
    ) -> impl Future<Output = Option<Duration>> + use<> {
        self.write(move || crate::host_facts::time_one_sync(&path).ok())
    }

    fn write<W>(&self, write: W) -> impl Future<Output = Option<Duration>> + use<W>
    where
        W: FnOnce() -> Option<Duration> + Send + 'static,
    {
        let writing = Arc::clone(&self.writing);
        async move {
            let write = {
                let mut writing = writing.lock().expect("the synced write is never poisoned");
                match writing.as_ref() {
                    Some(write) if !write.task.is_finished() => write.written.clone(),
                    _ => {
                        let task = tokio::task::spawn_blocking(write);
                        let started = task.abort_handle();
                        let written = task.map(|written| written.ok().flatten()).boxed().shared();
                        *writing = Some(Write {
                            task: started,
                            written: written.clone(),
                        });
                        written
                    }
                }
            };
            write.await
        }
    }
}

const SLOW_WRITE_FLOOR_MICROS: u32 = 10_000;
const SLOW_NEXT_TO_PING_FACTOR: u32 = 10;

const fn slow_disk(write_micros: u32, ping_micros: u32) -> bool {
    write_micros > SLOW_WRITE_FLOOR_MICROS
        && write_micros > ping_micros.saturating_mul(SLOW_NEXT_TO_PING_FACTOR)
}

pub(crate) async fn answers(
    ping: impl Future<Output = bool>,
    sync: impl Future<Output = Option<Duration>>,
) -> Probed {
    let micros = |took: Duration| u32::try_from(took.as_micros()).unwrap_or(u32::MAX);
    let started = Instant::now();
    let pinged = async { ping.await.then(|| started.elapsed()) };
    match tokio::join!(pinged, sync) {
        (Some(ping), Some(write)) => Probed::Answered {
            slow_disk: slow_disk(micros(write), micros(ping)),
        },
        _ => Probed::Silent,
    }
}

pub struct ProgressStream {
    frames: mpsc::UnboundedReceiver<Result<OpaquePayload, Status>>,
    driver: Option<Pin<Box<dyn Future<Output = ()> + Send>>>,
}

impl Stream for ProgressStream {
    type Item = Result<OpaquePayload, Status>;

    fn poll_next(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        loop {
            if let Poll::Ready(frame) = self.frames.poll_recv(context) {
                return Poll::Ready(frame);
            }
            let Some(driver) = self.driver.as_mut() else {
                return Poll::Pending;
            };
            if driver.as_mut().poll(context).is_pending() {
                return Poll::Pending;
            }
            self.driver = None;
        }
    }
}

pub(crate) fn serve<F>(
    pulse: Pulse,
    probe: Probe,
    report: bool,
    work: F,
) -> Response<ProgressStream>
where
    F: Future<Output = Result<Response<OpaquePayload>, Status>> + Send + 'static,
{
    let (sender, frames) = mpsc::unbounded_channel();
    let handle = Work {
        state: Arc::new(
            watch::channel(State {
                phase: ServerPhase::Admitting,
                moved: 0,
                busy: None,
                remote: 0,
                claiming: 0,
                waiting: None,
            })
            .0,
        ),
        pulse,
    };
    let driver = drive(
        handle.clone(),
        probe,
        report,
        WORK.scope(Some(handle), work),
        sender,
    );
    Response::new(ProgressStream {
        frames,
        driver: Some(Box::pin(driver)),
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Due {
    Nothing,
    Moved,
    MachineAnswered { slow_disk: bool },
}

struct Cadence {
    quiet_since: Instant,
    next_frame_at: Instant,
    due: Due,
}

impl Cadence {
    fn new() -> Self {
        let now = Instant::now();
        Self {
            quiet_since: now,
            next_frame_at: now,
            due: Due::Nothing,
        }
    }

    fn is_due(&self) -> bool {
        self.due != Due::Nothing
    }

    fn probe_at(&self, busy_since: Instant) -> Instant {
        self.quiet_since.max(busy_since) + PROBE_AFTER
    }

    fn own_work_moved(&mut self) {
        self.due = Due::Moved;
    }

    fn machine_moved(&mut self) {
        if self.due == Due::Nothing {
            self.due = Due::Moved;
        }
    }

    fn machine_answered(&mut self, slow_disk: bool) {
        self.due = Due::MachineAnswered { slow_disk };
    }

    fn probe_failed(&mut self) {
        self.quiet_since = Instant::now();
    }

    fn frame_sent(&mut self) {
        self.quiet_since = Instant::now();
        self.next_frame_at = self.quiet_since + FRAME_EVERY;
        self.due = Due::Nothing;
    }
}

async fn drive(
    handle: Work,
    probe: Probe,
    report: bool,
    work: impl Future<Output = Result<Response<OpaquePayload>, Status>>,
    sender: mpsc::UnboundedSender<Result<OpaquePayload, Status>>,
) {
    let mut work = std::pin::pin!(work);
    let mut states = handle.state.subscribe();
    let mut pulses = handle.pulse.0.subscribe();
    let mut seen = 0;
    let mut cadence = Cadence::new();
    let mut probing: Option<BoxFuture<'static, Probed>> = None;
    loop {
        let (busy_since, claiming) = {
            let state = states.borrow();
            (state.probed_busy(), state.claiming > 0)
        };
        let probe_at = busy_since
            .filter(|_| !cadence.is_due() && probing.is_none())
            .map(|since| cadence.probe_at(since));
        tokio::select! {
            biased;
            answer = &mut work => {
                let _ = sender.send(answer.map(Response::into_inner));
                return;
            }
            Ok(()) = states.changed() => {
                let moved = states.borrow_and_update().moved;
                if moved != seen {
                    seen = moved;
                    cadence.own_work_moved();
                }
            }
            Ok(()) = pulses.changed(), if claiming => {
                pulses.borrow_and_update();
                cadence.machine_moved();
            }
            live = async { probing.as_mut().expect("probing").await }, if probing.is_some() => {
                probing = None;
                if let Probed::Answered { slow_disk } = live
                    && states.borrow().probed_busy().is_some()
                {
                    cadence.machine_answered(slow_disk);
                    handle.pulse.tick();
                } else {
                    cadence.probe_failed();
                }
            }
            () = tokio::time::sleep_until(cadence.next_frame_at), if cadence.is_due() => {
                if !report {
                    cadence.frame_sent();
                    continue;
                }
                let frame = {
                    let state = states.borrow();
                    let phase = match (&state.phase, &state.waiting) {
                        (ServerPhase::Queued { .. }, Some((line, place))) => ServerPhase::Queued {
                            ahead: Some(line.ahead(*place)),
                        },
                        (phase, _) => phase.clone(),
                    };
                    ServerWork {
                        phase,
                        busy_ms: state
                            .busy
                            .filter(|_| matches!(cadence.due, Due::MachineAnswered { .. }))
                            .map(|(_, since)| u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX)),
                        slow_disk: cadence.due == Due::MachineAnswered { slow_disk: true },
                    }
                };
                let encoded = ployz_core::ProgressFrame::Progress(frame)
                    .encode()
                    .map_err(|error| ployz_core::rpc::caused_status(tonic::Code::Internal, &error));
                if sender.send(encoded).is_err() {
                    return;
                }
                cadence.frame_sent();
            }
            () = tokio::time::sleep_until(probe_at.unwrap_or(cadence.quiet_since)), if probe_at.is_some() => {
                probing = Some(probe());
            }
        }
    }
}

#[cfg(test)]
pub(crate) trait Answered:
    Future<Output = Result<Response<ProgressStream>, Status>> + Sized
{
    async fn answered(self) -> Result<Response<OpaquePayload>, Status> {
        answer_of(self.await).await
    }
}

#[cfg(test)]
impl<F: Future<Output = Result<Response<ProgressStream>, Status>>> Answered for F {}

#[cfg(test)]
async fn answer_of(
    response: Result<Response<ProgressStream>, Status>,
) -> Result<Response<OpaquePayload>, Status> {
    use futures_util::StreamExt as _;
    let mut stream = response?.into_inner();
    let mut last = None;
    while let Some(frame) = stream.next().await {
        let frame = frame?;
        if !matches!(
            ployz_core::ProgressFrame::decode(&frame),
            Ok(ployz_core::ProgressFrame::Progress(_))
        ) {
            last = Some(frame);
        }
    }
    last.map(Response::new)
        .ok_or_else(|| Status::internal("the progress stream ended without an answer"))
}

#[cfg(test)]
#[path = "progress_tests.rs"]
pub(crate) mod tests;
