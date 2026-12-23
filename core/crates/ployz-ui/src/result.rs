//! Where a command's output goes.
//!
//! stdout carries the result: a list, a record, a done-sentence, streamed
//! lines, or under `--json` exactly one JSON object (one per line for a
//! streaming command, and after the events of a command that follows work, such as a
//! deploy, as the last line). stderr carries everything else: progress, notes,
//! warnings, hints and prompts. `--json` never prompts, and keeps stderr quiet: a note
//! or a warning is part of the JSON, as the result's `notes` and `warnings`, an error's,
//! or a stream's `note` and `warning` events. Only what is said after the result
//! printed still goes to stderr.

use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    fmt::Display,
    io::{self, Write},
};

use ployz_core::{
    ClusterUnproven, Hint, MachineFailure, MachineId, MachineName, MachineObservation,
    MembershipObservation, PartialResult, RpcError,
};
use serde::{Serialize, ser::SerializeStruct};

#[cfg(any(test, feature = "cli"))]
use super::UiErrorJson;
use super::{Fields, Mode, Table, Tone, UiError, escaped_lines};

thread_local! {
    // `EMITTED` is per-execution state. Results are printed on the handler's thread,
    // so thread-local keeps in-process handler tests apart.
    static EMITTED: Cell<bool> = const { Cell::new(false) };
    /// Set while a command runs as a step of another: its JSON result lands here.
    static CAPTURED: RefCell<Option<Option<serde_json::Value>>> = const { RefCell::new(None) };
    /// Warnings said so far; the next JSON result carries them as `warnings`.
    static WARNINGS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static NOTES: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Output {
    Result,
    Events,
    Lines,
    Raw,
}

static KIND: std::sync::Mutex<Output> = std::sync::Mutex::new(Output::Result);

pub(super) fn set_kind(output: Output) {
    *KIND
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = output;
}

fn kind() -> Output {
    *KIND
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

enum Aside {
    Stderr,
    Kept,
    Events,
    Lines,
}

fn aside() -> Aside {
    if !json() || RESULT_PRINTED.load(std::sync::atomic::Ordering::Relaxed) {
        return Aside::Stderr;
    }
    match kind() {
        Output::Events => Aside::Events,
        Output::Lines => Aside::Lines,
        Output::Result | Output::Raw => Aside::Kept,
    }
}

pub(super) fn kept() -> (Vec<String>, Vec<String>) {
    (NOTES.take(), WARNINGS.take())
}

/// Whether this process streamed an [`event`]. Process-wide, since a progress worker streams
/// from its own thread; [`super::init`] clears it.
static STREAMED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

static RESULT_PRINTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(super) fn reset_stream() {
    STREAMED.store(false, std::sync::atomic::Ordering::Relaxed);
    RESULT_PRINTED.store(false, std::sync::atomic::Ordering::Relaxed);
    set_kind(Output::Result);
    EMITTED.set(false);
    NOTES.take();
    WARNINGS.take();
}

#[must_use]
pub fn json() -> bool {
    super::mode() == Mode::Json
}

/// Whether results are laid out for a person: stdout is a terminal.
fn aligned() -> bool {
    super::stdout_is_terminal()
}

pub fn stream(line: impl Display) {
    if json() || super::agent::serving_mcp() {
        note(line);
    } else {
        let _ = writeln!(super::stdout(), "{line}");
    }
}

pub fn note(line: impl Display) {
    match aside() {
        Aside::Stderr => {
            let _ = writeln!(super::stderr(), "{line}");
        }
        Aside::Kept => NOTES.with_borrow_mut(|notes| notes.push(unstyled(line))),
        Aside::Events | Aside::Lines => {
            event("note", serde_json::json!({ "message": unstyled(line) }))
        }
    }
}

fn unstyled(line: impl Display) -> String {
    console::strip_ansi_codes(&line.to_string()).into_owned()
}

/// Text on stderr with no newline, flushed: a prompt, or a line that finishes later.
pub fn note_inline(text: impl Display) {
    if json() {
        return note(text.to_string().trim_end());
    }
    let mut stderr = super::stderr();
    let _ = write!(stderr, "{text}");
    let _ = stderr.flush();
}

/// A hint line on stderr. `--json` carries hints as result keys instead.
pub fn hint(hint: &Hint) {
    if !json() {
        let _ = super::error::write_hint(&mut super::stderr(), hint);
    }
}

/// A command's result and, when there is one, the command to run next. The one string is
/// the JSON result's `next` key and, through [`Next::say`], the human `next:` line.
#[derive(Serialize)]
pub struct Next<'a, T> {
    #[serde(flatten)]
    value: &'a T,
    #[serde(skip_serializing_if = "Option::is_none")]
    next: Option<String>,
}

impl<'a, T> Next<'a, T> {
    #[must_use]
    pub fn new(value: &'a T, next: Option<String>) -> Self {
        Self { value, next }
    }

    /// The `next:` line for a person; `--json` carries the key instead.
    pub fn say(&self) {
        if let Some(next) = &self.next {
            hint(&Hint::Next(next.clone()));
        }
    }
}

pub fn warn(warning: impl Into<String>) {
    let warning = warning.into();
    match aside() {
        Aside::Stderr => {
            let _ = writeln!(
                super::stderr(),
                "{} {}",
                Tone::Change.paint("!"),
                escaped_lines(&warning)
            );
            record_warning(warning);
        }
        Aside::Kept | Aside::Events => record_warning(unstyled(warning)),
        Aside::Lines => event(
            "warning",
            serde_json::json!({ "message": unstyled(warning) }),
        ),
    }
}

/// Retain a warning in the next JSON result when a progress worker owns its display.
pub fn record_warning(warning: String) {
    WARNINGS.with_borrow_mut(|warnings| warnings.push(warning));
}

pub fn warn_cause(what: impl std::fmt::Display, error: &(dyn std::error::Error + 'static)) {
    warn(format!("{what}: {}", ployz_core::error_chain::row(error)));
}

/// Run a command as one step of another: the JSON result it would print is
/// returned instead, so stdout still carries one object. Human text still shows.
pub fn captured<R>(step: impl FnOnce() -> R) -> (R, Option<serde_json::Value>) {
    let emitted = EMITTED.get();
    CAPTURED.set(Some(None));
    let result = step();
    EMITTED.set(emitted);
    (result, CAPTURED.take().flatten())
}

/// Finish with `value`: printed as the JSON result, or rendered by `human`.
///
/// # Errors
///
/// Returns a serialization or stdout write error.
#[cfg(any(test, feature = "cli"))]
pub(super) fn finish<T: Serialize + ?Sized>(
    value: &T,
    human: impl FnOnce(),
) -> Result<(), UiError> {
    if json() {
        emit(value)
    } else {
        human();
        EMITTED.set(true);
        Ok(())
    }
}

/// A list's human form, inside a `finish` that owns the result.
pub fn rows(table: &Table) {
    if table.is_empty() {
        note(table.empty_sentence());
    }
    let _ = table.write(&mut super::stdout(), aligned());
}

/// A record's human form, inside a `finish` that owns the result.
pub fn record(fields: &Fields) {
    let _ = fields.write(&mut super::stdout(), aligned());
}

/// One record on stdout, for a value a person must copy before the command ends.
///
/// # Errors
///
/// Returns the stdout write error.
pub fn write_fields(record: &Fields) -> io::Result<()> {
    record.write(&mut super::stdout(), aligned())
}

/// Print `value` as pretty JSON in both modes, for inspect-style commands.
///
/// # Errors
///
/// Returns a serialization or stdout write error.
#[cfg(any(test, feature = "cli"))]
pub(super) fn show<T: Serialize + ?Sized>(value: &T) -> Result<(), UiError> {
    let warnings = WARNINGS.take();
    let mut value = serde_json::to_value(value)?;
    if let (false, Some(fields)) = (warnings.is_empty(), value.as_object_mut()) {
        fields.insert("warnings".into(), serde_json::json!(warnings));
    }
    let notes = NOTES.take();
    if let (false, Some(fields)) = (notes.is_empty(), value.as_object_mut()) {
        fields.insert("notes".into(), serde_json::json!(notes));
    }
    if CAPTURED.with_borrow(Option::is_some) {
        CAPTURED.set(Some(Some(value)));
        return Ok(());
    }
    // After events, the result is the stream's last line.
    let pretty = !STREAMED.load(std::sync::atomic::Ordering::Relaxed);
    super::Json::stdout().write(&value, pretty)?;
    RESULT_PRINTED.store(true, std::sync::atomic::Ordering::Relaxed);
    EMITTED.set(true);
    Ok(())
}

/// Print `value` as the JSON result; without `--json` the command already said it.
///
/// # Errors
///
/// Returns a serialization or stdout write error.
#[cfg(any(test, feature = "cli"))]
pub(super) fn emit<T: Serialize + ?Sized>(value: &T) -> Result<(), UiError> {
    if json() {
        show(value)
    } else {
        EMITTED.set(true);
        Ok(())
    }
}

/// Print a committed `result`, with `follow_up_error` when a step after the commit
/// failed; that failure then makes the command partial.
///
/// # Errors
///
/// Returns a serialization or stdout write error, or the follow-up failure.
#[cfg(any(test, feature = "cli"))]
pub(super) fn emit_committed<E: UiErrorJson + From<UiError>>(
    mut result: serde_json::Value,
    follow_up: Result<(), E>,
) -> Result<(), E> {
    if let (Err(error), Some(fields)) = (&follow_up, result.as_object_mut()) {
        fields.insert("follow_up_error".into(), error.error_json());
    }
    emit(&result).map_err(E::from)?;
    follow_up
}

/// Print one line of a streamed JSON result; a no-op without `--json`.
///
/// # Errors
///
/// Returns a serialization or stdout write error.
#[cfg(any(test, feature = "cli"))]
pub(super) fn emit_line<T: Serialize + ?Sized>(value: &T) -> Result<(), UiError> {
    if json() {
        super::Json::stdout().write(value, false)?;
    }
    EMITTED.set(true);
    Ok(())
}

/// Under `--json`, one event on its own stdout line as it happens: `{"event": name, "at": now}`
/// with `fields`. The command's result still follows, as the stream's last line. A no-op
/// without `--json`, and from any thread, so a progress worker streams too.
pub(super) fn event(name: &str, fields: serde_json::Value) {
    if !json() {
        return;
    }
    let mut event = serde_json::Map::new();
    event.insert("event".into(), name.into());
    event.insert(
        "at".into(),
        chrono::Utc::now()
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
            .into(),
    );
    if let serde_json::Value::Object(fields) = fields {
        event.extend(fields);
    }
    STREAMED.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = super::Json::stdout().write(&event, false);
}

/// Note that a human stream printed part of the result, so a later failure is partial.
pub fn printed() {
    EMITTED.set(true);
}

/// Whether the command already produced its result, so a later failure is partial.
#[must_use]
pub fn emitted() -> bool {
    EMITTED.get()
}

/// Whether `error` is a Machine's answer that its router isn't serving, not a Machine
/// that failed to answer.
#[must_use]
pub fn router_not_serving(error: &RpcError) -> bool {
    error.details.get("problem").is_some()
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeadLinkNote {
    pub machine: MachineId,
    pub summary: String,
    pub remedy: String,
}

/// Gaps in a fan-out result: Machines whose answer was an error (`failures`) or
/// never came (`omitted`). Any gap makes the command exit [`UiError::Partial`].
#[derive(Debug, Default)]
pub struct Gaps {
    pub failures: Vec<MachineFailure<RpcError>>,
    pub omitted: Vec<MachineId>,
    /// How a warning names each Machine; one missing here is named by id.
    names: BTreeMap<MachineId, MachineName>,
    /// Why a Machine that didn't answer couldn't, as the entry's WireGuard sees it.
    dead_links: Vec<DeadLinkNote>,
    down_remedies: BTreeMap<MachineId, String>,
}

/// Why a Machine is in `omitted`, as JSON gives it.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Omission {
    /// The entry's membership reads it Down, so nothing asked it.
    Down,
    Unanswered,
}

#[derive(Serialize)]
struct Omitted {
    machine_id: MachineId,
    reason: Omission,
}

impl Serialize for Gaps {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let omitted: Vec<Omitted> = self
            .omitted
            .iter()
            .map(|machine_id| Omitted {
                machine_id: *machine_id,
                reason: match self.down_remedies.contains_key(machine_id) {
                    true => Omission::Down,
                    false => Omission::Unanswered,
                },
            })
            .collect();
        let mut gaps = serializer.serialize_struct("Gaps", 2)?;
        gaps.serialize_field("failures", &self.failures)?;
        gaps.serialize_field("omitted", &omitted)?;
        gaps.end()
    }
}

impl Gaps {
    #[must_use]
    pub fn of<T>(result: &PartialResult<T, RpcError>) -> Self {
        Self::from_parts(result.failures.clone(), result.omissions.clone())
    }

    #[must_use]
    pub fn from_parts(failures: Vec<MachineFailure<RpcError>>, omitted: Vec<MachineId>) -> Self {
        Self {
            failures,
            omitted,
            names: BTreeMap::new(),
            dead_links: Vec::new(),
            down_remedies: BTreeMap::new(),
        }
    }

    /// Name the Machines in warnings as the entry's listing does, and tell a Machine its
    /// membership reads Down from one that didn't answer.
    #[must_use]
    pub fn observed(mut self, machines: &[MachineObservation]) -> Self {
        for observed in machines {
            let id = observed.machine.id;
            self.names.insert(id, observed.machine.name.clone());
            if observed.membership != MembershipObservation::Down {
                continue;
            }
            let reported_full = observed
                .machine
                .runtime
                .docker_disk()
                .is_some_and(|disk| disk.nearly_full);
            let remedy = if reported_full {
                REPORTED_FULL_REMEDY.to_owned()
            } else {
                let name = &observed.machine.name;
                let selector = if machines
                    .iter()
                    .any(|other| other.machine.name == *name && other.machine.id != id)
                {
                    id.as_str()
                } else {
                    name.as_str()
                };
                format!(
                    "If it's gone: {}",
                    shell_words::join(["ployz", "server", "forget", selector])
                )
            };
            self.down_remedies.insert(id, remedy);
        }
        self
    }

    #[must_use]
    pub fn down_with_full_disk(mut self, full: &std::collections::BTreeSet<MachineId>) -> Self {
        for id in full {
            if let Some(remedy) = self.down_remedies.get_mut(id) {
                FULL_DISK_REMEDY.clone_into(remedy);
            }
        }
        self
    }

    /// Say why a Machine didn't answer when the entry's WireGuard sees it down.
    #[must_use]
    pub fn explained(
        mut self,
        dead_links: impl IntoIterator<Item = impl Into<DeadLinkNote>>,
    ) -> Self {
        self.dead_links = dead_links.into_iter().map(Into::into).collect();
        self
    }

    /// Name the Machines in warnings by these names.
    #[must_use]
    pub fn named<'a>(
        mut self,
        names: impl IntoIterator<Item = (MachineId, &'a MachineName)>,
    ) -> Self {
        self.names
            .extend(names.into_iter().map(|(id, name)| (id, name.clone())));
        self
    }

    /// Add another fan-out's gaps, keeping each Machine once per list.
    pub fn extend(&mut self, failures: &[MachineFailure<RpcError>], omitted: &[MachineId]) {
        for failure in failures {
            if !self.failures.contains(failure) {
                self.failures.push(failure.clone());
            }
        }
        for machine_id in omitted {
            if !self.omitted.contains(machine_id) {
                self.omitted.push(*machine_id);
            }
        }
    }

    /// Add a Machine that stopped answering partway, warning by name the first time.
    pub fn stopped(&mut self, machine_id: MachineId) {
        if self.omitted.contains(&machine_id) {
            return;
        }
        self.omitted.push(machine_id);
        warn(self.stopped_answering(&machine_id));
    }

    #[must_use]
    pub fn stopped_answering(&self, machine_id: &MachineId) -> String {
        format!(
            "{} stopped answering; its lines are missing from here on.",
            self.name(machine_id)
        )
    }

    #[must_use]
    pub fn is_complete(&self) -> bool {
        self.failures.is_empty() && self.omitted.is_empty()
    }

    /// How a warning names `machine_id`.
    #[must_use]
    pub fn name(&self, machine_id: &MachineId) -> String {
        self.names
            .get(machine_id)
            .map_or_else(|| machine_id.to_string(), ToString::to_string)
    }

    /// Every Machine that didn't answer, refused or wasn't asked, by name.
    #[must_use]
    pub fn listed(&self) -> String {
        (self.failures.iter().map(|failure| &failure.machine_id))
            .chain(&self.omitted)
            .map(|machine| self.name(machine))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// One warning per Machine that didn't answer or refused, by name, with its cause or
    /// next step.
    pub fn warn(&self) {
        self.warn_that(ROWS_MISSING);
    }

    /// [`Gaps::warn`], saying `missing` of each Machine that didn't answer, such as
    /// "its rows are missing".
    pub fn warn_that(&self, missing: &str) {
        for failure in &self.failures {
            let (warning, under) = self.warning(failure, missing);
            warn(warning);
            if let Some(under) = under {
                under.print();
            }
        }
        for machine_id in &self.omitted {
            warn(self.silence(machine_id, missing));
            if let Some(under) = self.dead_link(machine_id) {
                under.print();
            }
        }
    }

    /// The warning for a Machine that left a gap without answering: down, with the command
    /// that forgets it, or silent.
    fn silence(&self, machine_id: &MachineId, missing: &str) -> String {
        let name = self.name(machine_id);
        match self.down_remedies.get(machine_id) {
            Some(remedy) => format!("{name} is down. {remedy}"),
            None => unanswered_that(&name, missing),
        }
    }

    /// The lines under a warning about `machine_id` when the entry's WireGuard sees it down.
    fn dead_link(&self, machine_id: &MachineId) -> Option<Under> {
        self.dead_links
            .iter()
            .find(|link| link.machine == *machine_id)
            .map(|link| Under::DeadLink(link.summary.clone(), link.remedy.clone()))
    }

    /// The first line of each failure's warning, in order, as [`Gaps::warn`] prints them.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn failure_warnings(&self) -> Vec<String> {
        self.failures
            .iter()
            .map(|failure| self.warning(failure, ROWS_MISSING).0)
            .collect()
    }

    /// The warning for `failure`, naming its Machine, and the line under it: the cause when
    /// the warning doesn't say what happened by itself, or a refusal's next step.
    fn warning(
        &self,
        failure: &MachineFailure<RpcError>,
        missing: &str,
    ) -> (String, Option<Under>) {
        let name = self.name(&failure.machine_id);
        if let Some(unproven) = failure.error.marked::<ClusterUnproven>() {
            return if unproven.outdated {
                (
                    format!("{name} runs a Ployz too old to prove it's yours; {missing}."),
                    Some(Under::Next(shell_words::join([
                        "ployz",
                        "server",
                        "upgrade",
                        "stable",
                        name.as_str(),
                    ]))),
                )
            } else {
                (
                    format!("{name} didn't prove it's yours; {missing}."),
                    Some(Under::Cause(failure.error.message.clone())),
                )
            };
        }
        if failure.error.is_docker_down() {
            return (
                format!("Docker isn't running on {name}; {missing}."),
                Some(Under::Next(format!(
                    "start it there with {}",
                    ployz_core::START_DOCKER
                ))),
            );
        }
        if let Some(full) = failure.error.disk_full() {
            return (
                format!("{}; {missing}.", full.on(&name)),
                Some(Under::Next("free space there, then try again".to_owned())),
            );
        }
        if self.down_remedies.contains_key(&failure.machine_id) {
            return (self.silence(&failure.machine_id, missing), None);
        }
        if failure.error.undialed() && self.dead_link(&failure.machine_id).is_none() {
            return (
                format!("{name} is up, but its ployzd isn't answering; {missing}."),
                Some(Under::Next(format!(
                    "if ployzd stopped, start it there with {}",
                    ployz_core::START_PLOYZD
                ))),
            );
        }
        if let Some(refusal) = failure.error.refusal() {
            return (refusal.naming(name).to_string(), None);
        }
        // It answered, refusing the caller's access or a change its state rules out: its
        // reason, never "did not answer".
        if failure.error.code.as_str() == ployz_core::FORBIDDEN_CODE
            || failure.error.code == ployz_core::RpcErrorCode::Conflict
        {
            let next = failure
                .error
                .details
                .get("next")
                .and_then(serde_json::Value::as_str);
            return (
                format!(
                    "{name} refused: {}.",
                    failure.error.message.trim_end_matches('.')
                ),
                next.map(|next| Under::Next(next.to_owned())),
            );
        }
        // It answered that its router isn't serving, which its message says whole.
        if router_not_serving(&failure.error) {
            return (
                failure.error.message.clone(),
                ployz_core::error_chain::causes(&failure.error)
                    .last()
                    .cloned()
                    .map(Under::Cause),
            );
        }
        // The entry Machine stopped listing it between our membership read and this
        // call, as `ployz server rm` does. Its id would only repeat the name.
        if failure.error.server_unlisted(&failure.machine_id) {
            return (
                format!("{name} was removed while this ran; {missing}."),
                None,
            );
        }
        (
            unanswered_that(&name, missing),
            // Only a target that sent nothing is explained by the link; one that answered
            // with an error says why itself.
            failure
                .error
                .target_unanswered()
                .then(|| self.dead_link(&failure.machine_id))
                .flatten()
                .or_else(|| {
                    ployz_core::error_chain::causes(&failure.error)
                        .last()
                        .cloned()
                        .map(Under::Cause)
                }),
        )
    }

    /// `Ok` when every Machine answered; otherwise the partial exit.
    pub fn outcome(&self) -> Result<(), UiError> {
        if self.is_complete() {
            Ok(())
        } else {
            Err(UiError::Partial)
        }
    }
}

/// The lines under a Machine's warning.
#[derive(Debug, Eq, PartialEq)]
enum Under {
    Cause(String),
    Next(String),
    /// The link the entry's WireGuard sees down, and what fixes it.
    DeadLink(String, String),
}

impl Under {
    fn print(&self) {
        let cause = |cause: &str| note(format_args!("  {} {cause}", Tone::Bad.paint("cause:")));
        let next = |next: &str| note(format_args!("  {} {next}", Tone::Label.paint("next:")));
        match self {
            Self::Cause(text) => cause(text),
            Self::Next(text) => next(text),
            Self::DeadLink(link, remedy) => {
                cause(link);
                next(remedy);
            }
        }
    }
}

const ROWS_MISSING: &str = "its rows are missing";

pub const FULL_DISK_REMEDY: &str =
    "Its disk is full. Free space there and it comes back on its own.";

pub const REPORTED_FULL_REMEDY: &str = "Its disk was nearly full when it last reported. If that's why, free space there and it comes back on its own.";

fn unanswered_that(server: &str, missing: &str) -> String {
    format!("{server} did not answer; {missing}.")
}

fn did_not_answer(server: &str) {
    warn(unanswered_that(server, ROWS_MISSING));
}

/// The end of a read Cloud fanned out for us: one warning per Server it names
/// unanswered, as [`Gaps::warn`] gives, then the partial exit if any.
///
/// # Errors
///
/// Returns [`UiError::Partial`] when a Server did not answer.
pub fn unanswered<'a>(servers: impl IntoIterator<Item = &'a MachineName>) -> Result<(), UiError> {
    let mut partial = Ok(());
    for server in servers {
        did_not_answer(server.as_str());
        partial = Err(UiError::Partial);
    }
    partial
}

/// Finish a fan-out: `{key: value, failures, omitted}` or `human`, then in either
/// mode one warning per Machine that didn't answer, then the partial exit if any gap.
///
/// # Errors
///
/// Returns a serialization or stdout write error, or [`UiError::Partial`].
#[cfg(any(test, feature = "cli"))]
pub(super) fn finish_fanout(
    key: &str,
    value: &impl Serialize,
    gaps: &Gaps,
    human: impl FnOnce(),
) -> Result<(), UiError> {
    finish(&Fanout::new(key, value, gaps), human)?;
    gaps.warn();
    gaps.outcome()
}

#[cfg(any(test, feature = "cli"))]
#[derive(Serialize)]
struct Fanout<'a, T> {
    #[serde(flatten)]
    value: BTreeMap<&'a str, &'a T>,
    #[serde(flatten)]
    gaps: &'a Gaps,
}

#[cfg(any(test, feature = "cli"))]
impl<'a, T> Fanout<'a, T> {
    fn new(key: &'a str, value: &'a T, gaps: &'a Gaps) -> Self {
        Self {
            value: BTreeMap::from([(key, value)]),
            gaps,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_result_carries_its_next_command_beside_its_own_keys() {
        let saved = serde_json::json!({ "version": 4 });
        assert_eq!(
            serde_json::to_value(Next::new(&saved, Some("ployz deploy".to_owned()))).unwrap(),
            serde_json::json!({ "version": 4, "next": "ployz deploy" })
        );
        assert_eq!(
            serde_json::to_value(Next::new(&saved, None)).unwrap(),
            serde_json::json!({ "version": 4 })
        );
    }

    #[test]
    fn warnings_land_in_the_next_json_result_once() {
        warn("Docker volume (not recommended)");
        let (_, first) = captured(|| show(&serde_json::json!({ "volume": "data" })));
        let (_, second) = captured(|| show(&serde_json::json!({ "volume": "data" })));
        assert_eq!(
            first.unwrap().get("warnings").cloned(),
            Some(serde_json::json!(["Docker volume (not recommended)"]))
        );
        assert!(second.unwrap().get("warnings").is_none());
    }

    /// A fan-out's gaps keep its failures and omissions in order, and name a Machine by its
    /// id until it is given a name.
    #[test]
    fn gaps_keep_a_fan_outs_failures_and_omissions_in_order() {
        let (a, b, c) = (
            MachineId::parse("a".repeat(32)).unwrap(),
            MachineId::parse("b".repeat(32)).unwrap(),
            MachineId::parse("c".repeat(32)).unwrap(),
        );
        let failure = |machine_id| MachineFailure {
            machine_id,
            error: RpcError::unavailable("no answer".to_owned()),
        };
        let listing: PartialResult<(), RpcError> = PartialResult {
            successes: Vec::new(),
            failures: vec![failure(b), failure(a)],
            omissions: vec![c, a],
        };
        let gaps = Gaps::of(&listing);
        assert_eq!(gaps.failures, vec![failure(b), failure(a)]);
        assert_eq!(gaps.omitted, vec![c, a]);
        assert_eq!(
            serde_json::to_value(&gaps).unwrap(),
            serde_json::json!({
                "failures": [failure(b), failure(a)],
                "omitted": [
                    { "machine_id": c, "reason": "unanswered" },
                    { "machine_id": a, "reason": "unanswered" },
                ],
            })
        );
        assert_eq!(
            serde_json::to_value(Gaps::from_parts(vec![failure(b), failure(a)], vec![c, a]))
                .unwrap(),
            serde_json::to_value(&gaps).unwrap()
        );
        assert!(gaps.stopped_answering(&a).starts_with(&"a".repeat(32)));
        let name = MachineName::parse("machine-a").unwrap();
        assert!(
            gaps.named([(a, &name)])
                .stopped_answering(&a)
                .starts_with("machine-a ")
        );
    }

    /// A Server that didn't prove it's yours is told apart from one that didn't answer, and
    /// one too old to prove it gets the command that fixes that.
    #[test]
    fn an_unproven_server_says_so_and_an_old_one_names_its_upgrade() {
        let gaps = |outdated| {
            Gaps::from_parts(
                vec![MachineFailure {
                    machine_id: test_machine('3', "machine-3").id,
                    error: RpcError::unauthenticated("the answer wasn't signed".to_owned())
                        .unreached()
                        .mark(&ClusterUnproven { outdated }),
                }],
                Vec::new(),
            )
            .named([(
                MachineId::parse("3".repeat(32)).unwrap(),
                &MachineName::parse("machine-3").unwrap(),
            )])
        };
        let warned = |outdated| {
            let gaps = gaps(outdated);
            let (said, under) = gaps.warning(&gaps.failures[0], "it may still run an old copy");
            let under = match under {
                Some(Under::Next(line) | Under::Cause(line)) => line,
                _ => String::new(),
            };
            (said, under)
        };
        assert_eq!(
            warned(true),
            (
                "machine-3 runs a Ployz too old to prove it's yours; it may still run an old copy."
                    .to_owned(),
                "ployz server upgrade stable machine-3".to_owned()
            )
        );
        assert_eq!(
            warned(false),
            (
                "machine-3 didn't prove it's yours; it may still run an old copy.".to_owned(),
                "the answer wasn't signed".to_owned()
            )
        );
    }

    fn test_machine(hex: char, name: &str) -> ployz_core::Machine {
        ployz_core::Machine {
            labels: Default::default(),
            accepts_builds: true,
            accepts_services: true,
            accepts_ingress: false,
            id: MachineId::parse(hex.to_string().repeat(32)).unwrap(),
            name: MachineName::parse(name).unwrap(),
            subnet: "10.210.1.0/24".parse().unwrap(),
            public_key: ployz_core::WireGuardPublicKey([0; 32]),
            waypost_key: ployz_core::WaypostPublicKey([8; 32]),
            public_ip: None,
            advertised_endpoints: Vec::new(),
            runtime: Default::default(),
            join_approval: None,
            build_concurrency: None,
        }
    }

    /// A Server that didn't answer, and that the entry's WireGuard sees down, is told apart
    /// from one silent for no reason the entry saw: the link and its fix replace the raw
    /// timeout under its warning.
    #[test]
    fn a_silent_server_the_entry_sees_down_names_the_link() {
        let silent = test_machine('3', "machine-3");
        let failure = MachineFailure {
            machine_id: silent.id,
            error: RpcError::unanswered_target(
                ployz_core::RpcErrorCode::Unavailable,
                "target Machine RPC timed out".into(),
            )
            .with_causes(vec!["deadline has elapsed".into()]),
        };
        let answered = MachineFailure {
            machine_id: silent.id,
            error: RpcError::internal("storage is busy"),
        };
        let link = DeadLinkNote {
            machine: silent.id,
            summary: "machine-1, the Server this command entered by, has had no WireGuard handshake with machine-3 for 6m".into(),
            remedy: "Check UDP 51820 between them.".into(),
        };
        let gaps_with_link = Gaps::default()
            .named([(silent.id, &silent.name)])
            .explained([link]);
        let (line, under) = gaps_with_link.warning(&failure, ROWS_MISSING);
        assert_eq!(line, "machine-3 did not answer; its rows are missing.");
        let Some(Under::DeadLink(summary, remedy)) = under else {
            panic!("expected the link under the warning: {under:?}");
        };
        assert!(
            summary.contains("no WireGuard handshake with machine-3 for 6m"),
            "{summary}"
        );
        assert!(remedy.contains("UDP 51820"), "{remedy}");
        assert!(
            !matches!(
                gaps_with_link.warning(&answered, ROWS_MISSING).1,
                Some(Under::DeadLink(..))
            ),
            "a Server that answered with an error isn't blamed on the link"
        );
        let gaps_without_link = Gaps::default().named([(silent.id, &silent.name)]);
        assert_eq!(
            gaps_without_link.warning(&failure, ROWS_MISSING).1,
            Some(Under::Cause("deadline has elapsed".to_owned())),
            "no claim about a link when none was given"
        );
    }

    /// A Server the entry Machine stopped listing between our membership read and the
    /// fan-out, as `ployz server rm` does, is named once, without the id its
    /// not-found answer carries (#3277). A Server that didn't answer keeps its cause.
    #[test]
    fn a_server_the_entry_stopped_listing_is_named_without_its_id() {
        let machine_id = MachineId::parse("4".repeat(32)).unwrap();
        let name = MachineName::parse("machine-4").unwrap();
        let unlisted = RpcError::not_found(format!("No Server named {:?}", machine_id.to_string()))
            .with_details(serde_json::json!({
                "inspect": ["ployz server ls"],
                "reason": "no_such_server",
                "targets": [machine_id.to_string()],
            }));
        let silent = RpcError::unavailable(format!(
            "Machine {machine_id} did not answer: target Machine RPC timed out"
        ))
        .with_causes(vec!["deadline has elapsed".into()]);
        let gaps = Gaps::default().named([(machine_id, &name)]);
        let warning =
            |error: RpcError| gaps.warning(&MachineFailure { machine_id, error }, ROWS_MISSING);

        assert_eq!(
            warning(unlisted),
            (
                "machine-4 was removed while this ran; its rows are missing.".to_owned(),
                None
            )
        );
        assert_eq!(
            warning(silent),
            (
                "machine-4 did not answer; its rows are missing.".to_owned(),
                Some(Under::Cause("deadline has elapsed".to_owned()))
            )
        );
    }

    /// A Server that refuses a change its state rules out, such as removing the last key it
    /// trusts, answered: its reason stands, never "did not answer".
    #[test]
    fn a_server_that_refuses_a_change_says_why() {
        let machine_id = MachineId::parse("4".repeat(32)).unwrap();
        let name = MachineName::parse("machine-4").unwrap();
        let error = RpcError::conflict(
            "Key cm475crwnw is the last key this Server trusts. Approve another key first.",
        );
        let gaps = Gaps::default().named([(machine_id, &name)]);

        assert_eq!(
            gaps.warning(&MachineFailure { machine_id, error }, ROWS_MISSING),
            (
                "machine-4 refused: Key cm475crwnw is the last key this Server trusts. Approve another key first.".to_owned(),
                None
            )
        );
    }

    /// A Server whose router isn't serving answered: its message and the router's last
    /// word stand, never "did not answer".
    #[test]
    fn a_server_whose_router_is_not_serving_says_so() {
        let machine_id = MachineId::parse("4".repeat(32)).unwrap();
        let name = MachineName::parse("machine-4").unwrap();
        let error = RpcError::unavailable(String::from(
            "Tailscale refused the auth key on machine-4. It may be revoked or expired.",
        ))
        .with_details(serde_json::json!({ "problem": "key_refused" }))
        .with_causes(vec!["invalid key: unable to validate API key".into()]);
        let gaps = Gaps::default().named([(machine_id, &name)]);

        assert_eq!(
            gaps.warning(&MachineFailure { machine_id, error }, ROWS_MISSING),
            (
                "Tailscale refused the auth key on machine-4. It may be revoked or expired."
                    .to_owned(),
                Some(Under::Cause(
                    "invalid key: unable to validate API key".to_owned()
                ))
            )
        );
    }

    /// A Server that refuses on scope answered: it names its reason and next step, never
    /// "did not answer".
    #[test]
    fn a_refusing_server_says_why_and_what_to_do_next() {
        let machine_id = MachineId::parse("4".repeat(32)).unwrap();
        let name = MachineName::parse("machine-4").unwrap();
        let error = RpcError::new(
            ployz_core::RpcErrorCode::from(ployz_core::FORBIDDEN_CODE),
            "set_device needs Full access",
        )
        .with_details(serde_json::json!({ "capability": "set_device", "next": "ployz login" }));
        let gaps = Gaps::default().named([(machine_id, &name)]);

        assert_eq!(
            gaps.warning(&MachineFailure { machine_id, error }, ROWS_MISSING),
            (
                "machine-4 refused: set_device needs Full access.".to_owned(),
                Some(Under::Next("ployz login".to_owned()))
            )
        );

        // A refusal with no next step, whose message already ends its sentence.
        let error = RpcError::new(
            ployz_core::RpcErrorCode::from(ployz_core::FORBIDDEN_CODE),
            "Only Cloud manages management slots.",
        );
        assert_eq!(
            gaps.warning(&MachineFailure { machine_id, error }, ROWS_MISSING),
            (
                "machine-4 refused: Only Cloud manages management slots.".to_owned(),
                None
            )
        );
    }

    #[test]
    fn a_server_down_on_a_full_disk_says_to_free_space_and_never_forget() {
        let mut machine = test_machine('3', "q3");
        machine.runtime.docker_disk_flags = Some(ployz_core::DockerDiskFlags {
            nearly_full: true,
            under_build_floor: false,
        });
        let down = ployz_core::MachineObservation::new(machine, MembershipObservation::Down);
        let gaps = Gaps::from_parts(Vec::new(), vec![down.machine.id])
            .observed(std::slice::from_ref(&down));

        assert_eq!(
            gaps.silence(&down.machine.id, ROWS_MISSING),
            "q3 is down. Its disk was nearly full when it last reported. If that's why, free space there and it comes back on its own."
        );
        let gaps = gaps.down_with_full_disk(&[down.machine.id].into());
        assert_eq!(
            gaps.silence(&down.machine.id, ROWS_MISSING),
            "q3 is down. Its disk is full. Free space there and it comes back on its own."
        );
        let failed = MachineFailure {
            machine_id: down.machine.id,
            error: RpcError::unavailable("database or disk is full".to_owned()).with_evidence(
                &ployz_core::DiskFull {
                    dir: "/var/lib/ployz".into(),
                    free_bytes: 0,
                },
            ),
        };
        assert_eq!(
            gaps.warning(&failed, ROWS_MISSING),
            (
                "q3's disk is full: 0 MB free under /var/lib/ployz; its rows are missing."
                    .to_owned(),
                Some(Under::Next("free space there, then try again".to_owned()))
            )
        );
    }

    #[test]
    fn a_down_server_reads_down_with_its_forget() {
        let down = MachineObservation::new(test_machine('3', "q3"), MembershipObservation::Down);
        let silent = MachineObservation::new(test_machine('4', "q4"), MembershipObservation::Up);
        let omitted = vec![down.machine.id, silent.machine.id];
        let gaps = Gaps::from_parts(Vec::new(), omitted).observed(&[down.clone(), silent.clone()]);

        assert_eq!(
            gaps.silence(&down.machine.id, ROWS_MISSING),
            "q3 is down. If it's gone: ployz server forget q3"
        );
        assert_eq!(
            gaps.silence(&silent.machine.id, ROWS_MISSING),
            "q4 did not answer; its rows are missing."
        );
        let failed = MachineFailure {
            machine_id: down.machine.id,
            error: RpcError::unavailable("Server q3 did not respond".to_owned()),
        };
        assert_eq!(
            gaps.warning(&failed, ROWS_MISSING).0,
            "q3 is down. If it's gone: ployz server forget q3",
            "a read that counts a down Server as failed, as metrics does, says it's down too"
        );
        assert_eq!(
            serde_json::to_value(&gaps).unwrap().get("omitted"),
            Some(&serde_json::json!([
                { "machine_id": down.machine.id, "reason": "down" },
                { "machine_id": silent.machine.id, "reason": "unanswered" },
            ]))
        );
    }

    #[test]
    fn an_up_server_with_docker_or_ployzd_stopped_names_what_to_start_and_never_forget() {
        let mut machine = test_machine('2', "q2");
        machine.runtime.daemon_version = "0.4.0".into();
        let up = ployz_core::MachineObservation::new(machine, MembershipObservation::Up);
        let gaps = Gaps::from_parts(Vec::new(), Vec::new()).observed(std::slice::from_ref(&up));
        let docker = MachineFailure {
            machine_id: up.machine.id,
            error: RpcError::docker_down(),
        };
        assert_eq!(
            gaps.warning(&docker, ROWS_MISSING),
            (
                "Docker isn't running on q2; its rows are missing.".to_owned(),
                Some(Under::Next(
                    "start it there with sudo systemctl start docker".into()
                )),
            )
        );
        let ployzd = MachineFailure {
            machine_id: up.machine.id,
            error: RpcError::unanswered_target(
                ployz_core::RpcErrorCode::Unavailable,
                "target Machine RPC failed".into(),
            )
            .with_causes(vec!["Connection refused (os error 111)".into()])
            .undialed_target(),
        };
        assert_eq!(
            gaps.warning(&ployzd, ROWS_MISSING),
            (
                "q2 is up, but its ployzd isn't answering; its rows are missing.".to_owned(),
                Some(Under::Next(
                    "if ployzd stopped, start it there with sudo systemctl start ployz.socket ployz"
                        .into()
                )),
            )
        );
    }
}
