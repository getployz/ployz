//! Progress of one call on a progress row: the [`ServerWork`] frames its stream carries
//! before the answer, so a caller can wait as long as the work moves and give up once
//! it stops.
//!
//! The handler serves the call's work through [`serve`], which hands the work a [`Work`]
//! in a task-local, so every step under it reports without carrying a parameter. Work
//! spawned from it takes the handle along through [`carried`]. Outside a served call
//! every report is a no-op, so the boot pass and tests that call [`LocalMachine`]
//! directly are unchanged.
//!
//! Only these count as the work moving, and each sends at most one frame a second:
//! - its own state moved: [`phase`] (admitted, a claim taken, created, started) or
//!   [`moved`] (Docker answered something for it: a pull event, a finished request, a
//!   health inspect);
//! - while a step marked [`busy`] waits on one opaque Docker or disk request, Docker
//!   answered a ping and a synced write finished, both within [`PROBE_WITHIN`];
//! - while it waits for a claim ([`queued`]), other work on this Machine moved.
//!
//! A timer alone is never progress: a hung dockerd fails the ping and a dead disk the
//! write, so the call goes quiet and its caller gives up after one idle window.
//!
//! [`LocalMachine`]: crate::machine::LocalMachine

use std::{
    collections::BTreeSet,
    future::Future,
    path::PathBuf,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll},
    time::Duration,
};

use futures_util::{
    FutureExt as _, Stream,
    future::{BoxFuture, Shared},
};
use ployz_core::{OpaquePayload, ServerPhase, ServerWork};
use tokio::{
    sync::{mpsc, watch},
    time::Instant,
};
use tonic::{Response, Status};

/// The most often one call sends a frame.
const FRAME_EVERY: Duration = Duration::from_secs(1);
/// How long a busy step goes without a frame before it asks whether the Machine still
/// answers.
const PROBE_AFTER: Duration = Duration::from_secs(2);
/// How long Docker's ping and the synced write may take, together, and still count.
pub(crate) const PROBE_WITHIN: Duration = Duration::from_secs(4);

tokio::task_local! {
    static WORK: Option<Work>;
}

/// The served call this task works for, if any.
fn current() -> Option<Work> {
    WORK.try_with(Option::clone).ok().flatten()
}

/// What one served call reports.
#[derive(Clone)]
pub(crate) struct Work {
    state: Arc<watch::Sender<State>>,
    pulse: Pulse,
}

struct State {
    phase: ServerPhase,
    /// Bumped each time the call's own work moves.
    moved: u64,
    /// Busy steps open now, and when the outermost opened.
    busy: Option<(u32, Instant)>,
    /// The line this call waits in for a claim, and its place there.
    waiting: Option<(Arc<Line>, u64)>,
}

/// Ticks each time any served call's work on this Machine moves. A call waiting for a
/// claim passes the ticks on, so a queue whose head stopped goes quiet with it.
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

/// The calls waiting for one claim, in the order they asked. Counts only: the claim
/// itself keeps its own order.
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

    /// How many calls go before `place`: the ones waiting ahead of it and the one that
    /// holds the claim.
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

/// The call's step changed: its own state moved.
pub(crate) fn phase(phase: ServerPhase) {
    with(|work| {
        work.state.send_modify(|state| {
            state.phase = phase;
            state.moved += 1;
        });
        work.pulse.tick();
    });
}

/// Docker answered something for the call.
pub(crate) fn moved() {
    with(|work| {
        work.state.send_modify(|state| state.moved += 1);
        work.pulse.tick();
    });
}

/// `step`, one opaque Docker or disk request, or a wait the user's spec bounds: while it
/// is out the call counts as moving as long as the Machine still answers, and its
/// return is progress.
pub(crate) async fn busy<T>(step: impl Future<Output = T>) -> T {
    struct Open(Option<Work>);
    impl Drop for Open {
        fn drop(&mut self) {
            if let Some(work) = &self.0 {
                work.state.send_modify(|state| {
                    state.busy = match state.busy {
                        Some((depth, since)) if depth > 1 => Some((depth - 1, since)),
                        _ => None,
                    };
                    state.moved += 1;
                });
                work.pulse.tick();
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
    let _open = Open(work);
    step.await
}

/// `claim`, a wait for one of this Machine's claims, in `line` when the call counts its
/// place there. Taking it is progress.
pub(crate) async fn queued<T>(line: Option<&Arc<Line>>, claim: impl Future<Output = T>) -> T {
    struct Waiting {
        work: Work,
        before: Option<ServerPhase>,
        line: Option<(Arc<Line>, u64)>,
    }
    impl Drop for Waiting {
        fn drop(&mut self) {
            if let Some((line, place)) = &self.line {
                line.leave(*place);
            }
            let before = self.before.take();
            self.work.state.send_modify(|state| {
                state.waiting = None;
                if let Some(before) = before {
                    state.phase = before;
                }
                state.moved += 1;
            });
            self.work.pulse.tick();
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
        state.waiting.clone_from(&line);
    });
    let _waiting = Waiting { work, before, line };
    claim.await
}

/// `work`, carrying this call's handle into a task it is spawned on. Boxed, so a debug
/// build's spawn copies a pointer instead of the whole work across its stack.
pub(crate) fn carried<F: Future>(work: F) -> impl Future<Output = F::Output> {
    WORK.scope(current(), Box::pin(work))
}

/// Whether this Machine still answers: Docker answered a ping and a synced write
/// finished, both within [`PROBE_WITHIN`].
pub(crate) type Probe = Arc<dyn Fn() -> BoxFuture<'static, bool> + Send + Sync>;

/// One liveness check at a time on a Machine: a call that asks while one runs shares
/// its answer, and a synced write still blocked counts as the disk not answering, so a
/// stalled disk holds one blocking thread, not one per waiting call.
#[derive(Default)]
pub(crate) struct Liveness {
    running: Mutex<Option<Shared<BoxFuture<'static, bool>>>>,
    syncing: Arc<AtomicBool>,
}

impl Liveness {
    pub(crate) fn check(
        &self,
        start: impl FnOnce() -> BoxFuture<'static, bool>,
    ) -> Shared<BoxFuture<'static, bool>> {
        let mut running = self
            .running
            .lock()
            .expect("the liveness check is never poisoned");
        match running.as_ref() {
            Some(check) if check.peek().is_none() => check.clone(),
            _ => {
                let check = start().shared();
                *running = Some(check.clone());
                check
            }
        }
    }

    /// A synced 4 KiB write to `path`, on a blocking thread. False at once while an earlier
    /// one is still blocked.
    pub(crate) fn synced_write(&self, path: PathBuf) -> impl Future<Output = bool> + use<> {
        let syncing = Arc::clone(&self.syncing);
        async move {
            if syncing.swap(true, Ordering::SeqCst) {
                return false;
            }
            tokio::task::spawn_blocking(move || {
                let written = crate::host_facts::time_one_sync(&path).is_ok();
                syncing.store(false, Ordering::SeqCst);
                written
            })
            .await
            .unwrap_or(false)
        }
    }
}

/// Both of `ping` and `sync` succeeding within [`PROBE_WITHIN`].
pub(crate) async fn answers(
    ping: impl Future<Output = bool>,
    sync: impl Future<Output = bool>,
) -> bool {
    tokio::time::timeout(PROBE_WITHIN, async {
        let (pinged, synced) = tokio::join!(ping, sync);
        pinged && synced
    })
    .await
    .unwrap_or(false)
}

/// The stream a progress row answers with: frames while `work` moves, then its answer.
/// The work runs inside the stream, so a caller that resets the stream drops it, as a
/// unary call's handler is dropped.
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

/// Serve `work` on a progress row, reporting its progress against this Machine's
/// `pulse` and asking `probe` whether the Machine still answers while a busy step waits.
pub(crate) fn serve<F>(pulse: Pulse, probe: Probe, work: F) -> Response<ProgressStream>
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
                waiting: None,
            })
            .0,
        ),
        pulse,
    };
    let driver = drive(
        handle.clone(),
        probe,
        WORK.scope(Some(handle), work),
        sender,
    );
    Response::new(ProgressStream {
        frames,
        driver: Some(Box::pin(driver)),
    })
}

async fn drive(
    handle: Work,
    probe: Probe,
    work: impl Future<Output = Result<Response<OpaquePayload>, Status>>,
    sender: mpsc::UnboundedSender<Result<OpaquePayload, Status>>,
) {
    let mut work = std::pin::pin!(work);
    let mut states = handle.state.subscribe();
    let mut pulses = handle.pulse.0.subscribe();
    let mut seen = 0;
    // The last frame or failed probe: the next probe waits PROBE_AFTER from it.
    let mut quiet_from = Instant::now();
    // The first frame goes as soon as the work first moves.
    let mut next_frame = quiet_from;
    let mut due = false;
    // A frame that says only that the Machine answered while a busy step waits.
    let mut answered = false;
    let mut probing: Option<BoxFuture<'static, bool>> = None;
    loop {
        let (busy_since, waiting) = {
            let state = states.borrow();
            (state.busy.map(|(_, since)| since), state.waiting.is_some())
        };
        let probe_at = (busy_since.is_some() && !waiting && !due && probing.is_none())
            .then(|| quiet_from.max(busy_since.unwrap_or(quiet_from)) + PROBE_AFTER);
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
                    due = true;
                    answered = false;
                }
            }
            Ok(()) = pulses.changed(), if waiting => {
                pulses.borrow_and_update();
                due = true;
            }
            live = async { probing.as_mut().expect("probing").await }, if probing.is_some() => {
                probing = None;
                if live && states.borrow().busy.is_some() {
                    due = true;
                    answered = true;
                    handle.pulse.tick();
                } else {
                    quiet_from = Instant::now();
                }
            }
            () = tokio::time::sleep_until(next_frame), if due => {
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
                            .filter(|_| answered)
                            .map(|(_, since)| u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX)),
                    }
                };
                let encoded = ployz_core::ProgressFrame::Progress(frame)
                    .encode()
                    .map_err(|error| ployz_core::rpc::caused_status(tonic::Code::Internal, &error));
                if sender.send(encoded).is_err() {
                    return;
                }
                quiet_from = Instant::now();
                next_frame = quiet_from + FRAME_EVERY;
                due = false;
                answered = false;
            }
            () = tokio::time::sleep_until(probe_at.unwrap_or(quiet_from)), if probe_at.is_some() => {
                probing = Some(probe());
            }
        }
    }
}

/// A progress row's handler read to its answer the way a unary call's is, for tests that
/// call a handler directly.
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
mod tests;
