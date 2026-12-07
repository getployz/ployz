//! A single stderr owner for live Deployment evidence and its settled summary.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use indicatif::{MultiProgress, ProgressBar, ProgressDrawTarget, ProgressStyle};
use ployz_core::{
    ContainerId, DeployWarning, InPlaceChange, MachineId, MachineName, ObservationKind,
    QualifiedService, ServerStep,
};
use ployz_store::{DeploymentId, RowPhase};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use super::{Mode, Tone, escaped_lines};

const HEARTBEAT: Duration = Duration::from_secs(30);
const REDRAW: Duration = Duration::from_millis(100);

mod terminal;

#[derive(Clone, Debug, PartialEq, Eq)]
/// The execution whose rows replace the current frame.
pub(crate) enum Run {
    Stored(DeploymentId),
    CatchUp(MachineId),
}

#[derive(Clone, Debug, PartialEq, Eq)]
/// Identity and display labels for located work or an unlocated aggregate.
pub(crate) enum Subject {
    ServiceOnServer {
        service: QualifiedService,
        machine: MachineId,
        server: String,
    },
    Service(GraphService),
    /// A Service-wide row outside the Deploy graph, such as unchecked ingress.
    Unlocated(QualifiedService),
    Node {
        index: usize,
        name: String,
    },
}

impl Subject {
    fn same_identity(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::ServiceOnServer {
                    service: a,
                    machine: am,
                    ..
                },
                Self::ServiceOnServer {
                    service: b,
                    machine: bm,
                    ..
                },
            ) => a == b && am == bm,
            (Self::Service(a), Self::Service(b)) => a.service == b.service,
            (Self::Unlocated(a), Self::Unlocated(b)) => a == b,
            (Self::Node { index: a, .. }, Self::Node { index: b, .. }) => a == b,
            _ => false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
/// One Service of a Deploy graph: the depth it starts at and its progress per
/// Server. Replicas packed onto one Server count once.
pub(crate) struct GraphService {
    pub service: QualifiedService,
    /// `None` until the Deploy is planned.
    pub depth: Option<u32>,
    /// Servers whose work completed.
    pub ready: usize,
    /// Servers this Deploy works on; 0 before any work is recorded.
    pub total: usize,
    /// Servers among `total` whose copy keeps serving and takes a change in place.
    pub in_place: usize,
    /// Servers among `ready` whose copy took its change in place.
    pub in_place_ready: usize,
    /// What the copies counted in `in_place` take: limits when any of them does.
    pub in_place_change: InPlaceChange,
    /// Servers stopping or removing an old Container.
    pub draining: usize,
    /// Servers that took a copy out and start none, as when the Service leaves a Server.
    pub retired: usize,
    pub work: Work,
    /// Servers the Service runs on once this Deploy completed it, kept copies included;
    /// until then, and for a removal, the Servers the Deploy works on.
    pub machines: BTreeSet<MachineId>,
    pub waiting: Option<(String, ployz_core::deploy_progress::ServerWait)>,
}

/// What a Service row's running work does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Work {
    /// New Containers start.
    Start,
    /// Old Containers go after the new ones serve.
    Retire,
    /// Nothing starts; Containers only stop and go.
    Remove,
}

impl GraphService {
    fn mark(&self, state: &State) -> Option<&'static str> {
        match state {
            State::Cancelled | State::Interrupted | State::NotAttempted => Some("⊘"),
            State::Running(_) if self.ready > 0 && self.ready < self.total => Some("◐"),
            State::Pending
            | State::Running(_)
            | State::Completed
            | State::ObservedRunning
            | State::Unchanged
            | State::Failed
            | State::Warned
            | State::Unknown
            | State::Excluded => None,
        }
    }

    fn word(&self, state: &State) -> String {
        let changed = match self.in_place_change {
            InPlaceChange::Limits => "limits",
            InPlaceChange::Placement => "placement",
        };
        let updating = format!("updating {changed}");
        let word = match state {
            State::Pending if self.work == Work::Remove => "waiting to remove",
            State::Pending => "waiting",
            State::Running(_) if self.work == Work::Remove => state.word(),
            State::Running(_) if self.work == Work::Retire => "switched",
            State::Running(RowPhase::Starting)
                if self.waiting.as_ref().is_some_and(|(_, wait)| {
                    matches!(wait.step, ServerStep::Admitting | ServerStep::Queued)
                }) =>
            {
                "waiting"
            }
            State::Running(phase) => match phase {
                RowPhase::StoppingContainer => "stopping old",
                RowPhase::RemovingContainer => "removing old",
                RowPhase::RemovingVolume => "removing volume",
                RowPhase::UpdatingContainer => &updating,
                RowPhase::WaitingForHealth => "waiting for health",
                RowPhase::Compensating => "rolling back",
                RowPhase::WaitingForSwitch => "switching",
                RowPhase::Unrecognized => "working",
                RowPhase::PullingImage => "pulling",
                RowPhase::Starting
                | RowPhase::CreatingContainer
                | RowPhase::StartingContainer
                | RowPhase::WaitingForHook => "booting",
            },
            State::Completed if self.work == Work::Remove => "removed",
            State::Completed => "switched",
            State::NotAttempted if self.ready == 0 => "not started",
            State::NotAttempted => "stopped",
            State::ObservedRunning
            | State::Unchanged
            | State::Failed
            | State::Cancelled
            | State::Interrupted
            | State::Warned
            | State::Unknown
            | State::Excluded => state.word(),
        };
        // A rollback with no new copy serving restores every old one: 0/N would read as none.
        if self.total == 0
            || (*state == State::NotAttempted && self.ready == 0)
            || (*state == State::Running(RowPhase::Compensating) && self.ready == 0)
        {
            word.to_owned()
        } else if matches!(state, State::Failed | State::Cancelled | State::Interrupted) {
            format!("{word} ({}/{} ready)", self.ready, self.total)
        } else if word == "switched" && self.in_place == self.total {
            format!("updated {changed} {}/{}", self.ready, self.total)
        } else if word == "switched" && self.in_place > 0 {
            // No new copy serves for a Server that updated in place, so say which did what.
            format!(
                "{word} {}/{}, updated {changed} {}/{}",
                self.ready - self.in_place_ready,
                self.total - self.in_place,
                self.in_place_ready,
                self.in_place
            )
        } else if *state == State::Completed && self.retired > 0 {
            let servers = if self.retired == 1 {
                "server"
            } else {
                "servers"
            };
            format!(
                "{word} {}/{}, removed from {} other {servers}",
                self.ready, self.total, self.retired
            )
        } else {
            format!("{word} {}/{}", self.ready, self.total)
        }
    }

    fn draining_line(&self) -> Option<String> {
        match self.draining {
            0 => None,
            1 => Some("draining old".to_owned()),
            n => Some(format!("draining old ({n})")),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
/// Observed work state; catch-up running does not imply health.
pub(crate) enum State {
    Pending,
    Running(RowPhase),
    Completed,
    ObservedRunning,
    Unchanged,
    Failed,
    /// Applied, but left something to look at, such as ingress that didn't start.
    Warned,
    /// The Deployment's cancel stopped it while it ran.
    Cancelled,
    /// The Deployment lost its runner, which stopped it while it ran; or, for a
    /// Service, the Deployment ended before the Service's build reported how it ended.
    Interrupted,
    NotAttempted,
    Unknown,
    Excluded,
}

impl State {
    pub(crate) fn active(&self) -> bool {
        matches!(self, Self::Pending | Self::Running(_))
    }

    pub(crate) fn word(&self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running(phase) => match phase {
                RowPhase::Starting => "starting",
                RowPhase::PullingImage => "pulling",
                RowPhase::CreatingContainer => "creating",
                RowPhase::StartingContainer => "starting",
                RowPhase::WaitingForHealth => "waiting for health",
                RowPhase::WaitingForHook => "waiting for hook",
                RowPhase::WaitingForSwitch => "switching",
                RowPhase::StoppingContainer => "stopping",
                RowPhase::RemovingContainer => "removing",
                RowPhase::RemovingVolume => "removing volume",
                RowPhase::UpdatingContainer => "updating",
                RowPhase::Compensating => "compensating",
                RowPhase::Unrecognized => "working",
            },
            Self::Completed => "completed",
            Self::ObservedRunning => "running",
            Self::Unchanged => "unchanged",
            Self::Failed => "failed",
            Self::Warned => "not running",
            Self::Cancelled => "cancelled",
            Self::Interrupted => "interrupted",
            Self::NotAttempted => "not attempted",
            Self::Unknown => "unknown",
            Self::Excluded => "excluded",
        }
    }

    fn tone(&self) -> Tone {
        match self {
            Self::Completed | Self::ObservedRunning => Tone::Good,
            Self::Failed => Tone::Bad,
            Self::Pending | Self::Running(_) | Self::Unknown | Self::Warned => Tone::Change,
            Self::Unchanged
            | Self::Cancelled
            | Self::Interrupted
            | Self::NotAttempted
            | Self::Excluded => Tone::Muted,
        }
    }
}

impl From<&ployz_store::RowState> for State {
    fn from(state: &ployz_store::RowState) -> Self {
        match state {
            ployz_store::RowState::Pending => Self::Pending,
            ployz_store::RowState::Running { phase, .. } => Self::Running(*phase),
            ployz_store::RowState::Completed => Self::Completed,
            ployz_store::RowState::Failed {
                stopped_by: ployz_store::StoppedBy::Cancel,
                ..
            } => Self::Cancelled,
            ployz_store::RowState::Failed {
                stopped_by: ployz_store::StoppedBy::LostRunner,
                ..
            } => Self::Interrupted,
            ployz_store::RowState::Failed { .. } => Self::Failed,
            ployz_store::RowState::NotAttempted => Self::NotAttempted,
            ployz_store::RowState::Unknown => Self::Unknown,
            ployz_store::RowState::Unrecognized => {
                Self::Running(ployz_store::RowPhase::Unrecognized)
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
/// A known start or elapsed duration, without inventing missing timestamps.
pub(crate) enum Timing {
    Unavailable,
    Started(SystemTime),
    Finished(Duration),
}

#[derive(Clone, Debug, PartialEq, Eq)]
/// One task, its observed state, and optional factual detail.
pub(crate) struct Row {
    pub subject: Subject,
    pub state: State,
    pub detail: Option<String>,
    pub timing: Timing,
}

#[derive(Clone, Debug, PartialEq, Eq)]
/// Replacement evidence for one execution, in stable display order.
pub(crate) struct Frame {
    pub run: Run,
    pub title: String,
    pub rows: Vec<Row>,
    pub notices: Vec<DeployWarning>,
    /// The replicas the Deploy left as they were, over every Service.
    pub held_back: ployz_core::RegionWait,
}

impl Frame {
    fn same_evidence(&self, other: &Self) -> bool {
        self.run == other.run
            && self.title == other.title
            && self.notices == other.notices
            && self.held_back == other.held_back
            && self.rows.len() == other.rows.len()
            && self
                .rows
                .iter()
                .zip(&other.rows)
                .all(|(a, b)| a.subject == b.subject && a.state == b.state && a.detail == b.detail)
    }
}

#[derive(Clone, Copy, Debug)]
/// Why presentation ended, independent of the command's exit policy.
pub(crate) enum Disposition {
    Settled,
    UpToDate,
    CloudContinues,
    LocalInterrupted,
}

/// Ordered updates deliberately trade memory for keeping every observed transition.
/// A slow stderr never holds the producer; finish and drop wait for it to drain.
pub(crate) struct Progress {
    sender: Sender<Message>,
    worker: Option<JoinHandle<()>>,
    previous: Frame,
}

impl Progress {
    /// Start the sole presentation worker with the caller's resolved output mode.
    pub(crate) fn start(initial: Frame) -> Self {
        let mode = super::mode();
        let color = mode != Mode::Json && super::stream::stderr_colors();
        let (sender, receiver) = mpsc::channel();
        let previous = initial.clone();
        let worker = thread::Builder::new()
            .name("ployz-progress".into())
            .spawn(move || {
                let backend = Backend::new(mode, terminal::draw_target(), terminal_size);
                let mut writer: Box<dyn Write> = if mode == Mode::Json {
                    Box::new(Noted(Vec::new()))
                } else {
                    Box::new(super::stream::stderr_painted(color))
                };
                drive(
                    Channel {
                        receiver,
                        start: Instant::now(),
                    },
                    initial,
                    backend,
                    &mut writer,
                    color,
                );
            })
            .ok();
        Self {
            sender,
            worker,
            previous,
        }
    }

    /// Queue changed evidence without waiting for stderr. Time-only changes are silent.
    pub(crate) fn update(&mut self, frame: Frame) {
        if !self.previous.same_evidence(&frame) {
            let _ = self.sender.send(Message::Update(frame.clone()));
            self.previous = frame;
        }
    }

    pub(crate) fn announce(&mut self, line: String, frame: Frame) {
        let _ = self.sender.send(Message::Announce(line, frame.clone()));
        self.previous = frame;
    }

    /// Retain final evidence and join the worker before the caller emits its result.
    pub(crate) fn finish(mut self, frame: Frame, disposition: Disposition) {
        let _ = self.sender.send(Message::Finish(frame, disposition));
        self.join();
    }

    fn join(&mut self) {
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for Progress {
    fn drop(&mut self) {
        if self.worker.is_some() {
            let _ = self.sender.send(Message::Abandon);
            self.join();
        }
    }
}

enum Message {
    Update(Frame),
    Announce(String, Frame),
    Finish(Frame, Disposition),
    Abandon,
}

#[derive(Default)]
struct NoticeHistory {
    raw: Vec<DeployWarning>,
    causes: BTreeSet<(MachineId, String)>,
    named: BTreeSet<MachineId>,
}

trait Inbox {
    fn now(&self) -> Duration;
    fn receive(&mut self, timeout: Duration) -> Result<Message, RecvTimeoutError>;
    fn ready(&mut self) -> Option<Message>;
}

struct Channel {
    receiver: Receiver<Message>,
    start: Instant,
}
impl Inbox for Channel {
    fn now(&self) -> Duration {
        self.start.elapsed()
    }
    fn receive(&mut self, timeout: Duration) -> Result<Message, RecvTimeoutError> {
        self.receiver.recv_timeout(timeout)
    }
    fn ready(&mut self) -> Option<Message> {
        self.receiver.try_recv().ok()
    }
}

struct Live {
    multi: MultiProgress,
    bar: ProgressBar,
    size: fn() -> (usize, usize),
}

enum Backend {
    Interactive(Live),
    Plain,
}

struct Noted(Vec<u8>);

impl Write for Noted {
    fn write(&mut self, text: &[u8]) -> io::Result<usize> {
        self.0.extend_from_slice(text);
        while let Some(end) = self.0.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = self.0.drain(..=end).collect();
            let line = String::from_utf8_lossy(&line);
            if line.chars().any(char::is_alphanumeric) {
                super::note(line.trim_end());
            }
        }
        Ok(text.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
impl Backend {
    fn new(mode: Mode, target: ProgressDrawTarget, size: fn() -> (usize, usize)) -> Self {
        match mode {
            Mode::Interactive => {
                let multi = MultiProgress::with_draw_target(target);
                let bar = multi.add(ProgressBar::new_spinner());
                bar.set_style(
                    ProgressStyle::with_template("{msg}").expect("fixed progress template"),
                );
                Self::Interactive(Live { multi, bar, size })
            }
            Mode::Plain | Mode::Json => Self::Plain,
        }
    }

    fn clear(&self) {
        if let Self::Interactive(live) = self {
            let _ = live.multi.clear();
        }
    }

    fn draw(&self, frame: &Frame, tick: usize, color: bool) {
        if let Self::Interactive(live) = self {
            let (width, height) = (live.size)();
            live.bar
                .set_message(live_lines(frame, tick, width, height, color).join("\n"));
        }
    }
}

impl Drop for Backend {
    fn drop(&mut self) {
        self.clear();
    }
}

fn drive(
    mut inbox: impl Inbox,
    mut frame: Frame,
    backend: Backend,
    writer: &mut impl Write,
    color: bool,
) {
    let mut tick = 0;
    let interactive = matches!(backend, Backend::Interactive(_));
    let interval = if interactive { REDRAW } else { HEARTBEAT };
    let mut deadline = inbox.now() + interval;
    let mut notices_printed = NoticeHistory::default();
    stream_phases(None, &frame);
    if !interactive && changes(writer, None, &frame, color, false, &notices_printed).is_ok() {
        record_named_details(&frame, &mut notices_printed);
    }
    backend.draw(&frame, tick, color);
    let mut pending = None;
    loop {
        let received = pending
            .take()
            .map_or_else(|| inbox.receive(deadline.saturating_sub(inbox.now())), Ok);
        let received = match received {
            Err(RecvTimeoutError::Timeout) => inbox.ready().ok_or(RecvTimeoutError::Timeout),
            other => other,
        };
        match received {
            Ok(Message::Update(next)) => {
                let changed = !frame.same_evidence(&next);
                if changed {
                    let same_run = frame.run == next.run;
                    if !interactive {
                        let _ = flush_deferred(
                            writer,
                            &frame,
                            same_run.then_some(&next),
                            color,
                            &mut notices_printed,
                        );
                        if !same_run {
                            notices_printed = NoticeHistory::default();
                        }
                        if changes(writer, Some(&frame), &next, color, false, &notices_printed)
                            .is_ok()
                        {
                            record_named_details(&next, &mut notices_printed);
                        }
                    }
                    stream_phases(Some(&frame), &next);
                    if !same_run {
                        backend.clear();
                    }
                    frame = next;
                    deadline = inbox.now() + interval;
                    backend.draw(&frame, tick, color);
                }
            }
            Ok(Message::Announce(line, next)) => {
                backend.clear();
                let _ = writeln!(writer, "{line}");
                let _ = writer.flush();
                pending = Some(Message::Update(next));
                continue;
            }
            Ok(Message::Finish(final_frame, disposition)) => {
                let terminal_width = match &backend {
                    Backend::Interactive(live) => Some((live.size)().0),
                    Backend::Plain => None,
                };
                drop(backend);
                stream_phases(Some(&frame), &final_frame);
                let same_run = frame.run == final_frame.run;
                let _ = flush_deferred(
                    writer,
                    &frame,
                    same_run.then_some(&final_frame),
                    color,
                    &mut notices_printed,
                );
                if !same_run {
                    notices_printed = NoticeHistory::default();
                }
                let _ = finish(
                    writer,
                    &frame,
                    &final_frame,
                    disposition,
                    terminal_width,
                    color,
                    &notices_printed,
                );
                let _ = writer.flush();
                return;
            }
            Ok(Message::Abandon) | Err(RecvTimeoutError::Disconnected) => {
                drop(backend);
                if interactive {
                    for notice in notices(&frame, true, &notices_printed) {
                        let _ = writeln!(writer, "! {notice}");
                    }
                    let _ = writer.flush();
                } else {
                    let _ = flush_deferred(writer, &frame, None, color, &mut notices_printed);
                }
                return;
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
        if inbox.now() >= deadline {
            if let Some(message) = inbox.ready() {
                pending = Some(message);
                continue;
            }
            if interactive {
                tick = tick.wrapping_add(1);
                backend.draw(&frame, tick, color);
            } else {
                let _ = flush_deferred(writer, &frame, None, color, &mut notices_printed);
                if frame.rows.iter().any(|row| row.state.active()) {
                    let waiting = frame
                        .rows
                        .iter()
                        .filter(|row| row.state.active())
                        .map(|row| match &row.detail {
                            Some(detail) => format!(
                                "{} ({}, {detail})",
                                label(&row.subject, &frame),
                                word(row, &frame)
                            ),
                            None => {
                                format!("{} ({})", label(&row.subject, &frame), word(row, &frame))
                            }
                        })
                        .collect::<Vec<_>>()
                        .join(", ");
                    let _ = writeln!(writer, "  still waiting: {waiting}");
                    let _ = writer.flush();
                }
            }
            deadline = inbox.now() + interval;
        }
    }
}

fn terminal_size() -> (usize, usize) {
    window(crossterm::terminal::size())
}

/// A pseudo-terminal nobody sized reports 0x0, which is no size at all.
fn window(size: io::Result<(u16, u16)>) -> (usize, usize) {
    match size {
        Ok((w, h)) if w > 0 && h > 0 => (usize::from(w), usize::from(h)),
        Ok(_) | Err(_) => (80, 24),
    }
}

fn label(subject: &Subject, frame: &Frame) -> String {
    match subject {
        Subject::ServiceOnServer {
            service,
            machine,
            server,
        } => {
            let ambiguous = frame.rows.iter().any(|row| matches!(&row.subject, Subject::ServiceOnServer { machine: other, server: name, .. } if name == server && other != machine));
            if ambiguous {
                format!(
                    "{} on {server} ({})",
                    service_label(service, frame),
                    super::short_id(&machine.to_string())
                )
            } else {
                format!("{} on {server}", service_label(service, frame))
            }
        }
        Subject::Service(graph) => service_label(&graph.service, frame),
        Subject::Unlocated(service) => service_label(service, frame),
        Subject::Node { name, .. } => name.clone(),
    }
}

fn service_label(service: &QualifiedService, frame: &Frame) -> String {
    let ambiguous = frame
        .rows
        .iter()
        .filter_map(|row| match &row.subject {
            Subject::ServiceOnServer { service, .. } | Subject::Unlocated(service) => Some(service),
            Subject::Service(graph) => Some(&graph.service),
            Subject::Node { .. } => None,
        })
        .any(|other| other.name == service.name && other != service);
    if ambiguous {
        service.to_string()
    } else {
        service.name.to_string()
    }
}

fn paint(text: &str, tone: Tone, color: bool) -> String {
    if color {
        tone.paint(text).to_string()
    } else {
        text.into()
    }
}

fn word(row: &Row, frame: &Frame) -> String {
    let phase = phase(row, frame);
    match waiting(row) {
        Some((server, wait)) if wait.step == ServerStep::Queued => {
            format!("{phase} · queued on {server}")
        }
        Some((server, wait)) => {
            format!("{phase} · waiting on {server} · {}", wait.step.doing())
        }
        None => phase,
    }
}

fn waiting(row: &Row) -> Option<&(String, ployz_core::deploy_progress::ServerWait)> {
    match (&row.subject, &row.state) {
        (Subject::Service(graph), State::Running(_)) => graph.waiting.as_ref(),
        _ => None,
    }
}

fn phase(row: &Row, frame: &Frame) -> String {
    match &row.subject {
        Subject::Service(graph) => {
            let word = service_word(row, frame, graph);
            match moved_off(graph, frame) {
                Some((skipped, started_on)) if row.state == State::Completed => format!(
                    "{word}; {skipped} skipped, copies started on {started_on}, any copy on {skipped} still answers"
                ),
                _ => word,
            }
        }
        Subject::ServiceOnServer { .. } | Subject::Unlocated(_) | Subject::Node { .. } => {
            row.state.word().to_owned()
        }
    }
}

/// The Servers a Service's copies moved off because this Deploy skipped them, and the
/// Servers its new copies started on instead, each joined for a row.
fn moved_off(graph: &GraphService, frame: &Frame) -> Option<(String, String)> {
    let mut skipped = BTreeSet::new();
    let mut started = BTreeSet::new();
    for warning in &frame.notices {
        if let DeployWarning::MovedOff {
            service,
            machine,
            started_on,
        } = warning
            && *service == graph.service
        {
            skipped.insert(machine.as_str());
            started.extend(started_on.iter().map(MachineName::as_str));
        }
    }
    let join = |names: BTreeSet<&str>| names.into_iter().collect::<Vec<_>>().join(", ");
    (!skipped.is_empty()).then(|| (join(skipped), join(started)))
}

fn service_word(row: &Row, frame: &Frame, graph: &GraphService) -> String {
    let left = left_running(row, frame);
    let unchecked = unchecked(row, frame, &left);
    if left.is_empty() && unchecked.is_empty() {
        graph.word(&row.state)
    } else if graph.work == Work::Remove {
        // A removal counts the copies it could not reach among the Service's,
        // and says why each stays, once per reason. A Server it could not
        // check at all may hold a copy it never saw.
        let mut why: BTreeSet<String> = left.values().map(ToString::to_string).collect();
        why.extend(unchecked.into_iter().map(|machine| {
            format!("couldn't check {machine}, the next full deploy removes any copy there")
        }));
        format!(
            "removed {}/{}; {}",
            graph.ready,
            graph.total + left.len(),
            why.into_iter().collect::<Vec<_>>().join("; ")
        )
    } else {
        format!("{}, {} left running", graph.word(&row.state), left.len())
    }
}

/// Copies a completed Service's cleanup left running, with why: a switch whose
/// Deploy did not finish, or a removal that could not reach a Server.
fn left_running<'a>(row: &Row, frame: &'a Frame) -> BTreeMap<&'a ContainerId, &'a str> {
    let Subject::Service(graph) = &row.subject else {
        return BTreeMap::new();
    };
    if row.state != State::Completed {
        return BTreeMap::new();
    }
    frame
        .notices
        .iter()
        .filter_map(DeployWarning::left_running)
        .filter(|(service, ..)| **service == graph.service)
        .map(|(_, container_id, _, reason)| (container_id, reason))
        .collect()
}

/// Servers a completed removal could not check for a copy of its Service, by name,
/// less those a copy left running already names.
fn unchecked(row: &Row, frame: &Frame, left: &BTreeMap<&ContainerId, &str>) -> BTreeSet<String> {
    let Subject::Service(graph) = &row.subject else {
        return BTreeSet::new();
    };
    if graph.work != Work::Remove || row.state != State::Completed {
        return BTreeSet::new();
    }
    let named: BTreeSet<&str> = frame
        .notices
        .iter()
        .filter_map(DeployWarning::left_running)
        .filter(|(_, container_id, ..)| left.contains_key(container_id))
        .map(|(_, _, machine, _)| machine)
        .collect();
    frame
        .notices
        .iter()
        .filter_map(|warning| match warning {
            DeployWarning::ObservationFailed {
                kind: ObservationKind::Container,
                gap: Some(gap),
                ..
            }
            | DeployWarning::ObservationOmitted {
                kind: ObservationKind::Container,
                gap: Some(gap),
                ..
            } => Some(gap.machine_name.to_string()),
            DeployWarning::ObservationFailed { .. }
            | DeployWarning::ObservationOmitted { .. }
            | DeployWarning::LeftRunning { .. }
            | DeployWarning::StorageHeadroom { .. }
            | DeployWarning::RetiredDiskDisclaimer
            | DeployWarning::StorageObservationUnknown { .. }
            | DeployWarning::IngressHostname { .. }
            | DeployWarning::ObserverRelativeHostnameConflict
            | DeployWarning::SkippedDependencyHealth { .. }
            | DeployWarning::ImagePortMismatch { .. }
            | DeployWarning::CleanupUnconfirmed { .. }
            | DeployWarning::MixedAfterReturn { .. }
            | DeployWarning::RouteReadUnanswered { .. }
            | DeployWarning::MovedOff { .. }
            | DeployWarning::CopiesShare { .. }
            | DeployWarning::NotInStore { .. }
            | DeployWarning::SnapshotMissed { .. }
            | DeployWarning::Moved { .. }
            | DeployWarning::WentBack { .. }
            | DeployWarning::OldCopy { .. }
            | DeployWarning::Unrecognized => None,
        })
        .filter(|machine| !named.contains(machine.as_str()))
        .collect()
}

/// A completed Service that left a copy running, or whose copies moved off a skipped
/// Server, where an old copy may still answer: it ends with `!`, not a check mark.
fn left_a_copy(row: &Row, frame: &Frame) -> bool {
    let moved =
        matches!(&row.subject, Subject::Service(graph) if moved_off(graph, frame).is_some());
    !left_running(row, frame).is_empty() || (moved && row.state == State::Completed)
}

fn tone(row: &Row, frame: &Frame) -> Tone {
    if left_a_copy(row, frame) {
        Tone::Change
    } else {
        row.state.tone()
    }
}

fn row_text(row: &Row, frame: &Frame, tick: usize, width: usize) -> String {
    let mark = match &row.subject {
        Subject::Service(graph) => graph.mark(&row.state),
        Subject::ServiceOnServer { .. } | Subject::Unlocated(_) | Subject::Node { .. } => None,
    }
    .unwrap_or_else(|| {
        if left_a_copy(row, frame) {
            "!"
        } else {
            mark(&row.state, tick)
        }
    });
    let elapsed = match row.timing {
        Timing::Unavailable => String::new(),
        Timing::Started(at) => format!("  {:.1}s", at.elapsed().unwrap_or_default().as_secs_f64()),
        Timing::Finished(elapsed) => format!("  {:.1}s", elapsed.as_secs_f64()),
    };
    let detail = row
        .detail
        .as_deref()
        .map(|detail| format!(" ({detail})"))
        .unwrap_or_default();
    let rest = format!("  {}{detail}{elapsed}", word(row, frame));
    let room = width.saturating_sub(mark.width() + 1 + rest.width()).max(1);
    format!("{mark} {}{rest}", clip(&label(&row.subject, frame), room))
}

fn body<'a>(
    frame: &'a Frame,
    others: impl IntoIterator<Item = &'a Row>,
    shown: impl Fn(&Row) -> bool,
    tick: usize,
    width: usize,
) -> Vec<(String, Tone)> {
    let mut lines: Vec<_> = others
        .into_iter()
        .map(|row| (row_text(row, frame, tick, width), tone(row, frame)))
        .collect();
    let mut graph: Vec<_> = frame
        .rows
        .iter()
        .filter_map(|row| match &row.subject {
            Subject::Service(graph) if shown(row) => Some((graph, row)),
            Subject::Service(_)
            | Subject::ServiceOnServer { .. }
            | Subject::Unlocated(_)
            | Subject::Node { .. } => None,
        })
        .collect();
    graph.sort_by_key(|(graph, _)| graph.depth);
    let mut depth = None;
    for (graph, row) in graph {
        if depth != Some(graph.depth) {
            depth = Some(graph.depth);
            if let Some(at) = graph.depth {
                lines.push((format!("depth {at}"), Tone::Muted));
            }
        }
        lines.push((
            format!("  {}", row_text(row, frame, tick, width.saturating_sub(2))),
            tone(row, frame),
        ));
        if let Some(draining) = graph.draining_line() {
            lines.push((format!("    {draining}"), Tone::Change));
        }
    }
    lines
}

fn ungraphed(row: &&Row) -> bool {
    !matches!(row.subject, Subject::Service(_))
}

fn mark(state: &State, tick: usize) -> &'static str {
    const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
    match state {
        State::Running(_) => SPINNER.get(tick % SPINNER.len()).copied().unwrap_or("~"),
        State::Completed | State::ObservedRunning | State::Unchanged => "✔",
        State::Failed => "✘",
        State::Pending
        | State::Cancelled
        | State::Interrupted
        | State::NotAttempted
        | State::Excluded => "·",
        State::Unknown | State::Warned => "!",
    }
}

/// `text` on one line within `width` columns. Masked before the cut, since a cut that
/// drops a URL's `@` leaves nothing to mask by.
fn clip(text: &str, width: usize) -> String {
    let text = super::mask(text).replace(['\n', '\r', '\t'], " ");
    if text.width() <= width {
        return text;
    }
    if width == 0 {
        return String::new();
    }
    let mut result = String::new();
    let mut used = 0;
    for grapheme in text.graphemes(true) {
        let size = grapheme.width();
        if used + size > width - 1 {
            break;
        }
        result.push_str(grapheme);
        used += size;
    }
    result.push('…');
    result
}

pub(crate) fn live_lines(
    frame: &Frame,
    tick: usize,
    width: usize,
    height: usize,
    color: bool,
) -> Vec<String> {
    let notes = notices(frame, true, &NoticeHistory::default());
    // Notices give way to the rows on a terminal too short for both.
    if notes.is_empty() || height < notes.len() + 3 {
        return row_lines(frame, tick, width, height, color);
    }
    let mut lines = row_lines(frame, tick, width, height - notes.len(), color);
    let width = width.saturating_sub(1 + usize::from(terminal::ECHO_ROOM));
    lines.extend(
        notes
            .iter()
            .map(|notice| paint(&clip(&format!("! {notice}"), width), Tone::Change, color)),
    );
    lines
}

fn row_lines(frame: &Frame, tick: usize, width: usize, height: usize, color: bool) -> Vec<String> {
    let width = width.saturating_sub(1 + usize::from(terminal::ECHO_ROOM));
    let height = height.saturating_sub(1).max(1);
    let mut rows: Vec<_> = frame.rows.iter().collect();
    rows.sort_by_key(|row| {
        if row.state == State::Failed {
            0
        } else if row.state.active() {
            1
        } else {
            2
        }
    });
    if height == 1 {
        return rows.first().map_or_else(
            || vec![clip(&frame.title, width)],
            |row| {
                vec![paint(
                    &clip(&row_text(row, frame, tick, width), width),
                    row.state.tone(),
                    color,
                )]
            },
        );
    }
    let others: Vec<_> = rows.into_iter().filter(ungraphed).collect();
    let mut body = body(frame, others.iter().copied(), |_| true, tick, width);
    let mut dropped = 0;
    if body.len() + 1 > height {
        let settled = |row: &Row| row.state != State::Failed && !row.state.active();
        dropped = frame
            .rows
            .iter()
            .filter(|row| !ungraphed(row) && settled(row))
            .count();
        let (finished, urgent): (Vec<_>, Vec<_>) = others.into_iter().partition(|row| settled(row));
        body = self::body(frame, urgent, |row| !settled(row), tick, width);
        body.extend(
            finished
                .into_iter()
                .map(|row| (row_text(row, frame, tick, width), row.state.tone())),
        );
    }
    let overflow = dropped > 0 || body.len() + 1 > height;
    let available = height.saturating_sub(if overflow && height > 2 { 2 } else { 1 });
    let mut lines = vec![clip(
        &format!(
            "{}  {}/{}",
            frame.title,
            frame.rows.iter().filter(|row| !row.state.active()).count(),
            frame.rows.len()
        ),
        width,
    )];
    let hidden = dropped + body.len().saturating_sub(available);
    lines.extend(
        body.into_iter()
            .take(available)
            .map(|(text, tone)| paint(&clip(&text, width), tone, color)),
    );
    if overflow && height > 2 {
        lines.push(clip(&format!("  … {hidden} more rows"), width));
    }
    lines
}

fn changes(
    writer: &mut impl Write,
    previous: Option<&Frame>,
    frame: &Frame,
    color: bool,
    settled: bool,
    printed: &NoticeHistory,
) -> io::Result<()> {
    let previous = previous.filter(|previous| previous.run == frame.run);
    if previous.is_none_or(|previous| previous.title != frame.title) {
        writeln!(writer, "{}", frame.title)?;
    }
    for row in &frame.rows {
        let old = previous.and_then(|previous| {
            previous
                .rows
                .iter()
                .find(|old| old.subject.same_identity(&row.subject))
                .map(|old| (old, previous))
        });
        let line = |row: &Row, frame: &Frame, color: bool| {
            let detail = row
                .detail
                .as_deref()
                .map(|detail| format!(" ({detail})"))
                .unwrap_or_default();
            let depth = match &row.subject {
                Subject::Service(graph) => graph
                    .depth
                    .map(|depth| format!(" (depth {depth})"))
                    .unwrap_or_default(),
                Subject::ServiceOnServer { .. } | Subject::Unlocated(_) | Subject::Node { .. } => {
                    String::new()
                }
            };
            format!(
                "  {}{depth}: {}{detail}",
                label(&row.subject, frame),
                paint(&word(row, frame), tone(row, frame), color)
            )
        };
        if old.is_none_or(|(old, previous)| line(old, previous, false) != line(row, frame, false)) {
            writeln!(writer, "{}", line(row, frame, color))?;
        }
        let draining = |row: &Row| match &row.subject {
            Subject::Service(graph) => graph.draining_line(),
            Subject::ServiceOnServer { .. } | Subject::Unlocated(_) | Subject::Node { .. } => None,
        };
        if let Some(text) = draining(row)
            && old.is_none_or(|(old, _)| draining(old).as_ref() != Some(&text))
        {
            writeln!(writer, "  {}: {text}", label(&row.subject, frame))?;
        }
    }
    let previous_notices = previous
        .map(|frame| notices(frame, false, printed))
        .unwrap_or_default();
    for notice in notices(frame, settled, printed) {
        if !previous_notices.contains(&notice) {
            writeln!(
                writer,
                "{}",
                paint(&format!("! {notice}"), Tone::Change, color)
            )?;
        }
    }
    writer.flush()
}

/// The `--json` events for each row whose phase or detail changed since `previous`, in the
/// words the line-by-line progress uses: a `service` event for a Service, on a Server when
/// the row is one, and a `node` event for a Volume or Config.
fn phases(previous: Option<&Frame>, frame: &Frame) -> Vec<(&'static str, serde_json::Value)> {
    let previous = previous.filter(|previous| previous.run == frame.run);
    let deployment = match &frame.run {
        Run::Stored(id) => Some(id),
        Run::CatchUp(_) => None,
    };
    let mut events = Vec::new();
    for row in &frame.rows {
        let now = phase(row, frame);
        let wait = waiting(row);
        let unchanged = previous.is_some_and(|previous| {
            previous.rows.iter().any(|old| {
                old.subject.same_identity(&row.subject)
                    && old.detail == row.detail
                    && phase(old, previous) == now
                    && waiting(old) == wait
            })
        });
        if unchanged {
            continue;
        }
        let mut fields = serde_json::Map::new();
        let name = match &row.subject {
            Subject::ServiceOnServer {
                service, server, ..
            } => {
                fields.insert("service".into(), service_label(service, frame).into());
                fields.insert("server".into(), server.as_str().into());
                "service"
            }
            Subject::Service(graph) => {
                fields.insert(
                    "service".into(),
                    service_label(&graph.service, frame).into(),
                );
                "service"
            }
            Subject::Unlocated(service) => {
                fields.insert("service".into(), service_label(service, frame).into());
                "service"
            }
            Subject::Node { name, .. } => {
                fields.insert("node".into(), name.as_str().into());
                "node"
            }
        };
        fields.insert("phase".into(), now.into());
        if let Some((server, wait)) = wait
            && let Ok(serde_json::Value::Object(mut wait)) = serde_json::to_value(wait)
        {
            wait.insert("server".into(), server.as_str().into());
            fields.insert("wait".into(), wait.into());
        }
        if let Some(detail) = &row.detail {
            fields.insert("detail".into(), detail.as_str().into());
        }
        if let Some(deployment) = deployment {
            fields.insert("deployment".into(), deployment.to_string().into());
        }
        events.push((name, serde_json::Value::Object(fields)));
    }
    events
}

fn stream_phases(previous: Option<&Frame>, frame: &Frame) {
    if super::json() {
        for (name, fields) in phases(previous, frame) {
            super::event(name, fields);
        }
    }
}

fn unqualified_machine(warning: &DeployWarning) -> Option<MachineId> {
    if let DeployWarning::ObservationFailed {
        machine_id,
        gap: None,
        ..
    }
    | DeployWarning::ObservationOmitted {
        machine_id,
        gap: None,
        ..
    } = warning
    {
        Some(*machine_id)
    } else {
        None
    }
}

fn observation_detail(warning: &DeployWarning) -> Option<(MachineId, String)> {
    if let DeployWarning::ObservationFailed {
        machine_id,
        kind,
        message,
        ..
    } = warning
    {
        Some((*machine_id, format!("{kind}s: {message}")))
    } else if let DeployWarning::ObservationOmitted {
        machine_id,
        gap: Some(gap),
        ..
    } = warning
    {
        let detail = match gap.reason {
            ployz_core::ObservationGapReason::DiskFull => {
                "down because its disk is full. Free space there and it comes back on its own"
            }
            ployz_core::ObservationGapReason::Failed
            | ployz_core::ObservationGapReason::Down
            | ployz_core::ObservationGapReason::Unrecognized => "observed Down by this Entry",
        };
        Some((*machine_id, detail.into()))
    } else {
        None
    }
}

fn has_named_gap(frame: &Frame, id: MachineId) -> bool {
    frame
        .notices
        .iter()
        .filter_map(DeployWarning::observation_gap)
        .any(|(machine, _)| machine == id)
}

fn record_named_details(frame: &Frame, printed: &mut NoticeHistory) {
    printed.named.extend(
        frame
            .notices
            .iter()
            .filter_map(DeployWarning::observation_gap)
            .map(|(id, _)| id),
    );
    for warning in &frame.notices {
        if let Some((id, detail)) = observation_detail(warning)
            && has_named_gap(frame, id)
        {
            printed.causes.insert((id, detail));
        }
    }
}

fn already_printed(warning: &DeployWarning, printed: &NoticeHistory) -> bool {
    printed.raw.contains(warning)
        || observation_detail(warning).is_some_and(|detail| printed.causes.contains(&detail))
        || matches!(warning, DeployWarning::ObservationOmitted { machine_id, gap: None, .. } if printed.named.contains(machine_id))
}

fn flush_deferred(
    writer: &mut impl Write,
    frame: &Frame,
    next: Option<&Frame>,
    color: bool,
    printed: &mut NoticeHistory,
) -> io::Result<()> {
    for warning in &frame.notices {
        let Some(id) = unqualified_machine(warning) else {
            continue;
        };
        if already_printed(warning, printed)
            || has_named_gap(frame, id)
            || next.is_some_and(|next| has_named_gap(next, id) && next.notices.contains(warning))
        {
            continue;
        }
        writeln!(
            writer,
            "{}",
            paint(
                &format!("! {}", escaped_lines(&warning.to_string())),
                Tone::Change,
                color
            )
        )?;
        printed.raw.push(warning.clone());
        if let Some(cause) = observation_detail(warning) {
            printed.causes.insert(cause);
        }
    }
    writer.flush()
}

fn notices(frame: &Frame, settled: bool, printed: &NoticeHistory) -> Vec<String> {
    let mut seen = BTreeSet::new();
    frame
        .notices
        .iter()
        .filter_map(|warning| {
            let observation = warning.observation_gap().or_else(|| {
                let (DeployWarning::ObservationFailed { machine_id, .. }
                | DeployWarning::ObservationOmitted { machine_id, .. }) = warning
                else {
                    return None;
                };
                frame
                    .notices
                    .iter()
                    .filter_map(DeployWarning::observation_gap)
                    .find(|(id, _)| id == machine_id)
            });
            let Some((id, gap)) = observation else {
                // Its Service's row says it.
                if matches!(warning, DeployWarning::MovedOff { .. }) {
                    return None;
                }
                return (!already_printed(warning, printed)
                    && (settled
                        || !matches!(
                            warning,
                            DeployWarning::ObservationFailed { .. }
                                | DeployWarning::ObservationOmitted { .. }
                        )))
                .then(|| warning.to_string());
            };
            if !seen.insert(id) {
                return None;
            }
            let ambiguous = frame
                .notices
                .iter()
                .filter_map(DeployWarning::observation_gap)
                .any(|(other, fact)| other != id && fact.machine_name == gap.machine_name);
            let label = if ambiguous {
                format!("{} ({id})", gap.machine_name)
            } else {
                gap.machine_name.to_string()
            };
            let details = frame
                .notices
                .iter()
                .filter(|warning| {
                    matches!(warning,
                        DeployWarning::ObservationFailed { machine_id, .. }
                        | DeployWarning::ObservationOmitted { machine_id, .. }
                        if *machine_id == id)
                })
                .filter_map(|warning| match warning {
                    DeployWarning::ObservationFailed { .. }
                    | DeployWarning::ObservationOmitted { gap: Some(_), .. } => {
                        observation_detail(warning).and_then(|detail| {
                            (!printed.causes.contains(&detail)).then_some(detail.1)
                        })
                    }
                    DeployWarning::ObservationOmitted { gap: None, .. }
                    | DeployWarning::StorageHeadroom { .. }
                    | DeployWarning::RetiredDiskDisclaimer
                    | DeployWarning::StorageObservationUnknown { .. }
                    | DeployWarning::IngressHostname { .. }
                    | DeployWarning::ObserverRelativeHostnameConflict
                    | DeployWarning::SkippedDependencyHealth { .. }
                    | DeployWarning::ImagePortMismatch { .. }
                    | DeployWarning::LeftRunning { .. }
                    | DeployWarning::CleanupUnconfirmed { .. }
                    | DeployWarning::MixedAfterReturn { .. }
                    | DeployWarning::RouteReadUnanswered { .. }
                    | DeployWarning::MovedOff { .. }
                    | DeployWarning::CopiesShare { .. }
                    | DeployWarning::NotInStore { .. }
                    | DeployWarning::SnapshotMissed { .. }
                    | DeployWarning::Moved { .. }
                    | DeployWarning::WentBack { .. }
                    | DeployWarning::OldCopy { .. }
                    | DeployWarning::Unrecognized => None,
                })
                .collect::<BTreeSet<_>>();
            let details = details.into_iter().collect::<Vec<_>>().join("; ");
            Some(if details.is_empty() {
                format!("Server {label}: deployment observations are incomplete")
            } else {
                format!("Server {label}: deployment observations are incomplete ({details})")
            })
        })
        .map(|notice| escaped_lines(&notice))
        .collect()
}

/// The footer word a settled row counts under.
fn outcome(row: &Row) -> Option<&'static str> {
    match row.state {
        State::Completed => Some(
            if matches!(&row.subject, Subject::Service(graph) if graph.work == Work::Remove) {
                "removed"
            } else {
                "deployed"
            },
        ),
        State::ObservedRunning => Some("running"),
        State::Unchanged => Some("unchanged"),
        State::Failed => Some("failed"),
        State::Warned => Some("warning"),
        State::Cancelled => Some("cancelled"),
        State::Interrupted => Some("interrupted"),
        State::NotAttempted => Some("not attempted"),
        State::Unknown => Some("unknown"),
        State::Excluded => Some("excluded"),
        State::Pending | State::Running(_) => None,
    }
}

fn finish(
    writer: &mut impl Write,
    previous: &Frame,
    frame: &Frame,
    disposition: Disposition,
    terminal_width: Option<usize>,
    color: bool,
    printed: &NoticeHistory,
) -> io::Result<()> {
    if matches!(disposition, Disposition::UpToDate) {
        return Ok(());
    }
    if let Some(width) = terminal_width {
        writeln!(writer, "{}", frame.title)?;
        let width = width.saturating_sub(1);
        for (text, tone) in body(
            frame,
            frame.rows.iter().filter(ungraphed),
            |_| true,
            0,
            width,
        ) {
            writeln!(writer, "{}", paint(&text, tone, color))?;
        }
        for notice in notices(frame, true, printed) {
            writeln!(writer, "! {notice}")?;
        }
    } else {
        changes(writer, Some(previous), frame, color, true, printed)?;
    }
    let mut counts = Vec::new();
    let gaps = frame
        .notices
        .iter()
        .filter_map(|warning| warning.observation_gap().map(|(id, _)| id))
        .collect::<BTreeSet<_>>()
        .len();
    if gaps > 0 {
        counts.push(format!(
            "{gaps} Server observation {}",
            if gaps == 1 { "gap" } else { "gaps" }
        ));
    }
    for word in [
        "deployed",
        "removed",
        "running",
        "unchanged",
        "failed",
        "cancelled",
        "interrupted",
        "warning",
        "not attempted",
        "unknown",
        "excluded",
    ] {
        let count = frame
            .rows
            .iter()
            .filter(|row| outcome(row) == Some(word))
            .count();
        if count > 0 {
            counts.push(format!("{count} {word}"));
        }
        if word == "deployed" {
            let left: usize = frame
                .rows
                .iter()
                .map(|row| left_running(row, frame).len())
                .sum();
            match left {
                0 => {}
                1 => counts.push("1 copy left running".into()),
                left => counts.push(format!("{left} copies left running")),
            }
        }
    }
    for (count, state) in [
        (frame.held_back.waiting, "waiting"),
        (frame.held_back.outdated, "on the old version"),
    ] {
        match count {
            0 => {}
            1 => counts.push(format!("1 replica {state}")),
            count => counts.push(format!("{count} replicas {state}")),
        }
    }
    let servers: BTreeSet<_> = frame
        .rows
        .iter()
        .flat_map(|row| match &row.subject {
            Subject::ServiceOnServer { machine, .. } => vec![machine],
            Subject::Service(graph) => graph.machines.iter().collect(),
            Subject::Unlocated(_) | Subject::Node { .. } => Vec::new(),
        })
        .collect();
    if !servers.is_empty() {
        counts.push(format!(
            "across {} {}",
            servers.len(),
            if servers.len() == 1 {
                "server"
            } else {
                "servers"
            }
        ));
    }
    if !counts.is_empty() {
        let summary = counts.join(" · ");
        writeln!(writer, "{}\n{summary}", "─".repeat(summary.width()))?;
    }
    match disposition {
        Disposition::CloudContinues => {
            writeln!(writer, "Stopped following. The Cloud Deployment continues.")
        }
        Disposition::LocalInterrupted => {
            writeln!(
                writer,
                "Interrupted after the steps under way reported their outcome."
            )
        }
        Disposition::Settled | Disposition::UpToDate => Ok(()),
    }
}

#[cfg(test)]
mod tests;

/// What plain output prints for a run that settles on `frame`, its summary included.
#[cfg(test)]
pub(crate) fn settled_text(frame: &Frame) -> String {
    let mut output = Vec::new();
    let printed = NoticeHistory::default();
    changes(&mut output, None, frame, false, false, &printed).unwrap();
    finish(
        &mut output,
        frame,
        frame,
        Disposition::Settled,
        None,
        false,
        &printed,
    )
    .unwrap();
    String::from_utf8(output).unwrap()
}
