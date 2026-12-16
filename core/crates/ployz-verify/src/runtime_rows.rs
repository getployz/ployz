//! Model check of `ployz.runtime.changes.v1` as the entry serves it, from the owner's
//! complete snapshots to a reader's fold.
//!
//! - **The owner** holds a cell per key: a row it read, none, or unknown (it could not
//!   read the key), with the last row it read. Each write or roster change publishes a
//!   complete snapshot, and the newest replaces any the stream has not taken. A changed
//!   roster reassigns the last key to a Machine no one has read, so it starts unknown with
//!   no row.
//! - **The stream** takes the newest snapshot and calls the real
//!   `RuntimeRows::publish` on the rows its reader was sent, with one op per page, so a
//!   change to two keys needs two pages. A snapshot over its `RuntimeLimits` is refused
//!   and the stream ends. It sends one message at a time through a one-slot channel, and
//!   before each it fails if the owner's roster changed. It is cut or times out at any
//!   point. A new stream starts from a new fold.
//! - **The reader** keeps one `RuntimeRows` across every stream, as the SDK and Cloud do,
//!   with the same limits, applies each message it receives, and mirrors the ops the fold
//!   returns.
//!
//! The daemon's feed in `ployzd-core/src/runtime_changes.rs` is the stream. Only the
//! one-slot channel, the roster check, the refusal ending the stream and the cut are
//! copied here.

use std::{
    collections::BTreeMap,
    fmt::{self, Debug, Write as _},
    hash::{Hash, Hasher},
};

use ployz_core::{
    CertificateAvailability, CertificateHost, CertificateObservation, MachineId, RUNTIME_LIMITS,
    Row, RowKind, RowOp, RowsError, RuntimeChange, RuntimeChangesRequest, RuntimeLimits,
    RuntimeRows, rows_pages,
};
use stateright::{Model, Property};

const KIND: RowKind = RowKind::Certificate;
const AT: &str = "2026-11-30T07:00:00Z";
/// One op per page: any op is larger than this.
const PAGE_BYTES: usize = 1;

/// A `ployz-core` value held in the state as the code holds it. Stateright tells states
/// apart by their hash, and these types derive neither `Hash` nor `Eq`. Their `Debug`
/// prints every field, the fold's staging set included, so the model compares and hashes
/// that.
#[derive(Clone, Default)]
struct Real<T>(T);

impl<T: Debug> Real<T> {
    fn printed(&self) -> String {
        format!("{:?}", self.0)
    }
}

impl<T: Debug> Debug for Real<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl<T: Debug> PartialEq for Real<T> {
    fn eq(&self, other: &Self) -> bool {
        self.printed() == other.printed()
    }
}

impl<T: Debug> Eq for Real<T> {}

impl<T: Debug> Hash for Real<T> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.printed().hash(state);
    }
}

/// A certificate row: `Available` or `Pending`.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, PartialOrd, Ord)]
enum Value {
    A,
    B,
}

impl Value {
    fn status(self) -> CertificateAvailability {
        match self {
            Self::A => CertificateAvailability::Available,
            Self::B => CertificateAvailability::Pending,
        }
    }

    fn of(status: &CertificateAvailability) -> Self {
        match status {
            CertificateAvailability::Available => Self::A,
            CertificateAvailability::Pending => Self::B,
            other @ (CertificateAvailability::Failure
            | CertificateAvailability::Unknown
            | CertificateAvailability::Unrecognized(_)) => {
                panic!("the model writes no {other:?} certificate")
            }
        }
    }
}

/// What the owner last read of a key.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Cell {
    /// Read, and empty.
    Absent,
    Row(Value),
    /// Not read.
    Unknown,
}

fn host(key: u8) -> String {
    format!("k{key}.example.com")
}

fn key_of(host: &str) -> u8 {
    host.strip_prefix('k')
        .and_then(|rest| rest.strip_suffix(".example.com"))
        .and_then(|key| key.parse().ok())
        .expect("a model key")
}

fn row(key: u8, value: Value) -> RowOp {
    RowOp::Put(Row::Certificate(CertificateObservation {
        hostname: CertificateHost::parse(host(key)).expect("a hostname"),
        status: value.status(),
        last_error: None,
        backoff: None,
        via_proxy: false,
    }))
}

/// What a view holds per key: its row and whether it is incomplete.
type Held = BTreeMap<u8, (Option<Value>, bool)>;

fn held(rows: &RuntimeRows) -> Held {
    let view = rows.view();
    let mut held: Held = view
        .keys(KIND)
        .map(|key| (key_of(key), (None, false)))
        .collect();
    for certificate in view.certificates() {
        held.entry(key_of(certificate.hostname.as_str()))
            .or_default()
            .0 = Some(Value::of(&certificate.status));
    }
    for key in view.incomplete(KIND) {
        held.entry(key_of(key)).or_default().1 = true;
    }
    held
}

fn mirror_apply(mirror: &mut Held, op: &RowOp) {
    match op {
        RowOp::Put(Row::Certificate(certificate)) => {
            mirror.insert(
                key_of(certificate.hostname.as_str()),
                (Some(Value::of(&certificate.status)), false),
            );
        }
        RowOp::Del { key, .. } => {
            mirror.remove(&key_of(key));
        }
        RowOp::Incomplete { key, .. } => {
            mirror.entry(key_of(key)).or_default().1 = true;
        }
        RowOp::Put(_) | RowOp::Unrecognized => panic!("the model sends no {op:?}"),
    }
}

/// One complete owner snapshot.
#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct Snapshot {
    roster: u8,
    /// Per key, what the owner read and the last row it read.
    cells: Vec<(Cell, Option<Value>)>,
}

impl Snapshot {
    fn keyed(&self) -> impl Iterator<Item = (u8, Cell, Option<Value>)> + '_ {
        self.cells
            .iter()
            .enumerate()
            .map(|(key, (cell, good))| (u8::try_from(key).expect("a model key"), *cell, *good))
    }

    /// The rows as the daemon assembles them: a row it read, and for a key it could not
    /// read, the last row it read, then an incomplete mark.
    fn ops(&self) -> Vec<RowOp> {
        let mut ops = Vec::new();
        for (key, cell, good) in self.keyed() {
            match cell {
                Cell::Absent => {}
                Cell::Row(value) => ops.push(row(key, value)),
                Cell::Unknown => {
                    ops.extend(good.map(|value| row(key, value)));
                    ops.push(RowOp::Incomplete {
                        kind: KIND,
                        key: host(key),
                    });
                }
            }
        }
        ops
    }

    fn held(&self) -> Held {
        self.keyed()
            .filter_map(|(key, cell, good)| match cell {
                Cell::Absent => None,
                Cell::Row(value) => Some((key, (Some(value), false))),
                Cell::Unknown => Some((key, (good, true))),
            })
            .collect()
    }

    fn written(&self, key: u8, cell: Cell) -> Self {
        let mut next = self.clone();
        if let Some(slot) = next.cells.get_mut(usize::from(key)) {
            let good = match cell {
                Cell::Absent => None,
                Cell::Row(value) => Some(value),
                Cell::Unknown => slot.1,
            };
            *slot = (cell, good);
        }
        next
    }
}

/// How the stream sends the snapshot it took.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Framing {
    /// A stream's first delivery, as a full replacement.
    First,
    /// One `Rows` of what changed, or none when nothing did.
    Change,
    /// A change over several pages, as a full replacement.
    Replacement,
    /// A snapshot over the limits, refused before any message.
    TooLarge,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct Stream {
    /// The snapshot it last took, by its index in `published`.
    taken: Option<usize>,
    /// Its messages still to send, oldest first.
    outgoing: Real<Vec<RuntimeChange>>,
    /// The one message the channel holds.
    wire: Real<Option<RuntimeChange>>,
    /// The roster changed under a message. The stream ends once the reader has what
    /// the channel holds.
    failed: bool,
}

impl Stream {
    fn replacing(&self) -> bool {
        self.outgoing
            .0
            .iter()
            .any(|message| matches!(message, RuntimeChange::Ready))
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Action {
    Write(u8, Cell),
    /// The owner's roster changes; the last key goes to a Machine no one has read.
    Rehome,
    Connect,
    Take(Framing),
    Send,
    Receive,
    /// The stream is cut or times out, `lost` when messages were still on their way.
    Cut {
        lost: bool,
    },
    /// A failed stream ends.
    End,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct State {
    /// Every snapshot the owner published, the newest last.
    published: Vec<Snapshot>,
    writes: u8,
    rehomes: u8,
    cuts: u8,
    /// The rows the current stream sent its reader.
    sent: Real<RuntimeRows>,
    stream: Option<Stream>,
    reader: Real<RuntimeRows>,
    mirror: Held,
    /// The reader has a snapshot open.
    staging: bool,
    /// The reader has shown a snapshot.
    shown: bool,
    refused: bool,
    /// The stream refused a snapshot over its limits.
    too_large: bool,
    /// The owner published while a replacement was on its way.
    overtaken: bool,
    /// A cut dropped messages before the reader had them.
    lost: bool,
    last: Option<Action>,
}

impl State {
    fn latest(&self) -> &Snapshot {
        self.published.last().expect("the owner's first snapshot")
    }

    fn drained(&self) -> bool {
        self.stream.as_ref().is_some_and(|stream| {
            !stream.failed
                && stream.taken == Some(self.published.len() - 1)
                && stream.outgoing.0.is_empty()
                && stream.wire.0.is_none()
        })
    }

    fn publish(&mut self, next: Snapshot) {
        self.overtaken |= self.stream.as_ref().is_some_and(Stream::replacing);
        self.published.push(next);
    }

    fn reader_applies(&mut self, change: RuntimeChange) {
        match &change {
            RuntimeChange::Snapshot { .. } => self.staging = true,
            RuntimeChange::Ready => self.staging = false,
            RuntimeChange::Rows { .. } | RuntimeChange::Unrecognized => {}
        }
        match self.reader.0.apply(change) {
            Ok(ops) => ops.iter().for_each(|op| mirror_apply(&mut self.mirror, op)),
            Err(_) => self.refused = true,
        }
        self.shown |= self.reader.0.ready();
    }
}

/// A change to the stream or the reader that the design rules out, to show what each
/// rule keeps.
#[derive(Clone, Copy, Debug, Default)]
struct Broken {
    /// A change over several pages goes as several `Rows`, not as a replacement.
    delta_pages: bool,
    /// A cut reader shows the snapshot it was staging.
    commit_partial: bool,
    /// A new stream resumes from the rows the last one sent.
    resume_sent: bool,
    /// The reader starts a new fold on each connect.
    fresh_fold: bool,
    /// The stream folds with no limits; only the reader keeps them.
    unlimited_entry: bool,
}

#[derive(Clone, Copy, Debug)]
struct RuntimeChanges {
    keys: u8,
    writes: u8,
    rehomes: u8,
    cuts: u8,
    limits: RuntimeLimits,
    broken: Broken,
}

impl RuntimeChanges {
    const BOUNDS: Self = Self {
        keys: 2,
        writes: 2,
        rehomes: 1,
        cuts: 1,
        limits: RUNTIME_LIMITS,
        broken: Broken {
            delta_pages: false,
            commit_partial: false,
            resume_sent: false,
            fresh_fold: false,
            unlimited_entry: false,
        },
    };

    /// A budget of one row, so any write that adds a second key outgrows it.
    const ONE_ROW: RuntimeLimits = RuntimeLimits {
        rows: 1,
        bytes: usize::MAX,
    };

    fn sent_fold(&self) -> RuntimeRows {
        RuntimeRows::with_limits(if self.broken.unlimited_entry {
            RuntimeLimits {
                rows: usize::MAX,
                bytes: usize::MAX,
            }
        } else {
            self.limits
        })
    }

    fn entry() -> MachineId {
        MachineId::parse(format!("{:032x}", 1)).expect("a Machine id")
    }

    fn at_rest(&self, state: &State) -> bool {
        let mut actions = Vec::new();
        self.actions(state, &mut actions);
        actions.is_empty()
    }

    /// The stream's messages for `snapshot`, and how it framed them.
    fn frame(
        &self,
        sent: &mut RuntimeRows,
        snapshot: &Snapshot,
    ) -> (Framing, Result<Vec<RuntimeChange>, RowsError>) {
        let first = !sent.ready();
        let frames = if self.broken.delta_pages && !first {
            Self::delta_pages(sent, snapshot)
        } else {
            sent.publish(
                Self::entry(),
                snapshot.ops(),
                AT,
                RuntimeChangesRequest::default(),
                PAGE_BYTES,
            )
        };
        let framing = match &frames {
            Err(RowsError::TooLarge { .. }) => Framing::TooLarge,
            _ if first => Framing::First,
            Ok(frames)
                if frames
                    .first()
                    .is_some_and(|message| matches!(message, RuntimeChange::Snapshot { .. })) =>
            {
                Framing::Replacement
            }
            Ok(_) | Err(_) => Framing::Change,
        };
        (framing, frames)
    }

    fn delta_pages(
        sent: &mut RuntimeRows,
        snapshot: &Snapshot,
    ) -> Result<Vec<RuntimeChange>, RowsError> {
        sent.apply(RuntimeChange::Snapshot {
            entry: Self::entry(),
        })?;
        sent.apply(RuntimeChange::Rows {
            ops: snapshot.ops(),
            at: AT.to_owned(),
        })?;
        Ok(rows_pages(
            sent.apply(RuntimeChange::Ready)?,
            AT,
            PAGE_BYTES,
        ))
    }

    fn step(&self, state: &mut State, action: Action) {
        match action {
            Action::Write(key, cell) => {
                state.writes -= 1;
                let next = state.latest().written(key, cell);
                state.publish(next);
            }
            Action::Rehome => {
                state.rehomes -= 1;
                let mut next = state.latest().clone();
                next.roster ^= 1;
                if let Some(slot) = next.cells.last_mut() {
                    *slot = (Cell::Unknown, None);
                }
                state.publish(next);
            }
            Action::Connect => {
                state.stream = Some(Stream {
                    taken: None,
                    outgoing: Real(Vec::new()),
                    wire: Real(None),
                    failed: false,
                });
                if !self.broken.resume_sent {
                    state.sent = Real(self.sent_fold());
                }
                if self.broken.fresh_fold {
                    state.reader = Real(RuntimeRows::with_limits(self.limits));
                    state.mirror.clear();
                    state.staging = false;
                }
            }
            Action::Take(_) => {
                let index = state.published.len() - 1;
                let snapshot = state.latest().clone();
                let (_, frames) = self.frame(&mut state.sent.0, &snapshot);
                let too_large = matches!(frames, Err(RowsError::TooLarge { .. }));
                state.too_large |= too_large;
                let frames = frames.unwrap_or_else(|_| {
                    state.refused |= !too_large;
                    Vec::new()
                });
                if let Some(stream) = &mut state.stream {
                    stream.taken = Some(index);
                    stream.outgoing = Real(frames);
                    stream.failed |= too_large;
                }
            }
            Action::Send => {
                let roster = state.latest().roster;
                let published = &state.published;
                if let Some(stream) = &mut state.stream {
                    let taken = stream
                        .taken
                        .and_then(|index| published.get(index))
                        .map(|snapshot| snapshot.roster);
                    if taken == Some(roster) {
                        stream.wire = Real(Some(stream.outgoing.0.remove(0)));
                    } else {
                        stream.failed = true;
                    }
                }
            }
            Action::Receive => {
                let message = state
                    .stream
                    .as_mut()
                    .and_then(|stream| stream.wire.0.take());
                if let Some(message) = message {
                    state.reader_applies(message);
                }
            }
            Action::Cut { lost } => {
                state.cuts -= 1;
                state.lost |= lost;
                state.stream = None;
                if self.broken.commit_partial && state.staging {
                    state.reader_applies(RuntimeChange::Ready);
                }
            }
            Action::End => state.stream = None,
        }
    }
}

impl Model for RuntimeChanges {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        let mut cells = vec![(Cell::Absent, None); usize::from(self.keys)];
        if let Some(first) = cells.first_mut() {
            *first = (Cell::Row(Value::A), Some(Value::A));
        }
        vec![State {
            published: vec![Snapshot { roster: 0, cells }],
            writes: self.writes,
            rehomes: self.rehomes,
            cuts: self.cuts,
            sent: Real(self.sent_fold()),
            stream: None,
            reader: Real(RuntimeRows::with_limits(self.limits)),
            mirror: Held::new(),
            staging: false,
            shown: false,
            refused: false,
            too_large: false,
            overtaken: false,
            lost: false,
            last: None,
        }]
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        if state.writes > 0 {
            for (key, current, _) in state.latest().keyed() {
                for cell in [
                    Cell::Absent,
                    Cell::Row(Value::A),
                    Cell::Row(Value::B),
                    Cell::Unknown,
                ] {
                    if cell != current {
                        actions.push(Action::Write(key, cell));
                    }
                }
            }
        }
        if state.rehomes > 0 {
            actions.push(Action::Rehome);
        }
        let Some(stream) = &state.stream else {
            actions.push(Action::Connect);
            return;
        };
        if stream.wire.0.is_some() {
            actions.push(Action::Receive);
        } else if stream.failed {
            actions.push(Action::End);
        } else if !stream.outgoing.0.is_empty() {
            actions.push(Action::Send);
        }
        let newest = state.published.len() - 1;
        if !stream.failed && stream.outgoing.0.is_empty() && stream.taken != Some(newest) {
            let (framing, _) = self.frame(&mut state.sent.0.clone(), state.latest());
            actions.push(Action::Take(framing));
        }
        if state.cuts > 0 && !stream.failed {
            actions.push(Action::Cut {
                lost: stream.wire.0.is_some() || !stream.outgoing.0.is_empty(),
            });
        }
    }

    fn next_state(&self, last: &State, action: Action) -> Option<State> {
        let mut state = last.clone();
        self.step(&mut state, action);
        state.last = Some(action);
        Some(state)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        let mut properties = vec![
            Property::always(WHOLE, |_, state: &State| {
                let shown = held(&state.reader.0);
                !state.shown
                    || state
                        .published
                        .iter()
                        .any(|snapshot| snapshot.held() == shown)
            }),
            Property::always(CONVERGED, |_, state: &State| {
                !state.drained()
                    || (state.reader.0.ready() && held(&state.reader.0) == state.latest().held())
            }),
            Property::always(MIRRORED, |_, state: &State| {
                state.mirror == held(&state.reader.0)
            }),
            Property::always(NOT_REFUSED, |_, state: &State| !state.refused),
            Property::always(BOUNDED, |model: &Self, state: &State| {
                held(&state.reader.0).len() <= model.limits.rows
            }),
            Property::always(DRAINS, |model: &Self, state: &State| {
                !model.at_rest(state) || state.drained()
            }),
            Property::sometimes(
                "a change that fits one page goes as one Rows",
                |_, state: &State| {
                    state.last == Some(Action::Take(Framing::Change))
                        && state
                            .stream
                            .as_ref()
                            .is_some_and(|stream| stream.outgoing.0.len() == 1)
                },
            ),
            Property::sometimes(
                "a change over several pages goes as a full replacement",
                |_, state: &State| state.last == Some(Action::Take(Framing::Replacement)),
            ),
            Property::sometimes(
                "a newer snapshot overtakes a replacement on its way and the reader drains on it",
                |_, state: &State| state.overtaken && state.drained(),
            ),
            Property::sometimes(
                "a cut loses messages and the next stream recovers them",
                |_, state: &State| state.lost && state.drained(),
            ),
            Property::sometimes(
                "a reconnecting reader shows its rows while the next snapshot streams",
                |_, state: &State| {
                    state.staging
                        && state.reader.0.ready()
                        && !held(&state.reader.0).is_empty()
                        && state.stream.is_some()
                },
            ),
            Property::sometimes(
                "the reader drains holding an unknown key's last row",
                |_, state: &State| {
                    state.drained()
                        && held(&state.reader.0)
                            .values()
                            .any(|(row, incomplete)| *incomplete && row.is_some())
                },
            ),
            Property::sometimes(
                "the reader drains holding an unknown key with no row",
                |_, state: &State| {
                    state.drained()
                        && held(&state.reader.0)
                            .values()
                            .any(|(row, incomplete)| *incomplete && row.is_none())
                },
            ),
            Property::sometimes(
                "an empty owner snapshot empties the reader",
                |_, state: &State| state.drained() && state.mirror.is_empty(),
            ),
        ];
        if self.limits.rows < usize::from(self.keys) {
            properties.push(Property::sometimes(
                "a snapshot over the limits ends the stream and the reader keeps its last view",
                |_, state: &State| {
                    state.too_large
                        && state.last == Some(Action::End)
                        && state.reader.0.ready()
                        && !state.staging
                        && !held(&state.reader.0).is_empty()
                },
            ));
        }
        if self.rehomes > 0 {
            properties.extend([
                Property::sometimes(
                    "the owner changes under a message and the stream ends",
                    |_, state: &State| state.last == Some(Action::End),
                ),
                Property::sometimes("the reader drains on the new owner", |_, state: &State| {
                    state.drained() && state.latest().roster != 0
                }),
            ]);
        }
        properties
    }
}

const WHOLE: &str = "a reader that has shown rows shows only a whole owner snapshot";
const CONVERGED: &str = "once everything drains, the reader's view is the owner's newest snapshot";
const MIRRORED: &str = "the mirror of the returned ops equals the reader's view";
const NOT_REFUSED: &str = "no fold refuses its stream";
const BOUNDED: &str = "the reader never holds more rows than its limits";
const DRAINS: &str = "a state with nothing left to do is drained";

/// A view as `{k0=A k1=-?}`: `?` marks an incomplete key, `-` one with no row.
fn shown(held: &Held) -> String {
    let rows: Vec<String> = held
        .iter()
        .map(|(key, (row, incomplete))| {
            format!(
                "k{key}={}{}",
                row.map_or_else(|| "-".to_owned(), |value| format!("{value:?}")),
                if *incomplete { "?" } else { "" }
            )
        })
        .collect();
    format!("{{{}}}", rows.join(" "))
}

fn message(change: &RuntimeChange) -> String {
    match change {
        RuntimeChange::Snapshot { .. } => "Snapshot".to_owned(),
        RuntimeChange::Rows { ops, .. } => {
            let mut held = Held::new();
            let mut deleted = Vec::new();
            for op in ops {
                if let RowOp::Del { key, .. } = op {
                    deleted.push(format!("del k{}", key_of(key)));
                } else {
                    mirror_apply(&mut held, op);
                }
            }
            format!("Rows{}{}", shown(&held), deleted.join(","))
        }
        RuntimeChange::Ready => "Ready".to_owned(),
        RuntimeChange::Unrecognized => "?".to_owned(),
    }
}

/// `path` as a numbered story: each action, then the owner's newest snapshot, the stream
/// and the reader.
fn story(path: &[(State, Option<Action>)]) -> String {
    let mut story = String::new();
    // Stateright pairs each state with the action taken from it; the row lists the
    // action that led to the state instead, so the last row shows the broken state.
    let mut led_by = None;
    for (n, (state, action)) in path.iter().enumerate() {
        let what = led_by.map_or_else(|| "start".to_owned(), |action| format!("{action:?}"));
        led_by = *action;
        let stream = state.stream.as_ref().map_or_else(
            || "off".to_owned(),
            |stream| {
                format!(
                    "took #{} wire [{}] to send [{}]{}",
                    stream
                        .taken
                        .map_or_else(|| "-".to_owned(), |taken| taken.to_string()),
                    stream
                        .wire
                        .0
                        .iter()
                        .map(message)
                        .collect::<Vec<_>>()
                        .join(" "),
                    stream
                        .outgoing
                        .0
                        .iter()
                        .map(message)
                        .collect::<Vec<_>>()
                        .join(" "),
                    if stream.failed { " failed" } else { "" }
                )
            },
        );
        let _ = writeln!(
            story,
            "{n:2}. {what}\n    owner #{} roster {} {} | stream {stream} | reader {}{}{}",
            state.published.len() - 1,
            state.latest().roster,
            shown(&state.latest().held()),
            shown(&held(&state.reader.0)),
            if state.reader.0.ready() {
                ""
            } else {
                " (not ready)"
            },
            if state.staging { " staging" } else { "" },
        );
    }
    story
}

#[cfg(test)]
mod tests {
    use stateright::Checker;

    use super::*;
    use crate::harness::{Narrated, breaks, check, last, took_action};

    impl Narrated for RuntimeChanges {
        fn story(&self, path: &[(State, Option<Action>)]) -> String {
            story(path)
        }
    }

    /// The feed as shipped holds every property, with writes, a roster change and a
    /// cut at any point, and reaches every `sometimes`.
    #[test]
    fn the_reader_shows_whole_owner_snapshots_through_cuts_and_owner_changes() {
        let checker = check(RuntimeChanges::BOUNDS);
        println!("{} states", checker.unique_state_count());
        checker.assert_properties();
    }

    /// Three writes and two cuts, so a reader can lose a stream mid-replacement and the
    /// next one's final change too.
    #[test]
    fn the_reader_recovers_through_two_cuts() {
        let checker = check(RuntimeChanges {
            writes: 3,
            rehomes: 0,
            cuts: 2,
            ..RuntimeChanges::BOUNDS
        });
        println!("{} states", checker.unique_state_count());
        checker.assert_properties();
    }

    /// With a budget of one row, a write that adds a second key is refused at the stream
    /// and ends it. The reader never refuses, never holds two rows, and shows only whole
    /// owner snapshots, keeping the last one it showed.
    #[test]
    fn a_snapshot_over_the_limits_ends_the_stream_and_keeps_the_last_view() {
        let checker = check(RuntimeChanges {
            limits: RuntimeChanges::ONE_ROW,
            ..RuntimeChanges::BOUNDS
        });
        println!("{} states", checker.unique_state_count());
        for property in [WHOLE, MIRRORED, NOT_REFUSED, BOUNDED, CONVERGED] {
            checker.assert_no_discovery(property);
        }
        checker.assert_any_discovery(
            "a snapshot over the limits ends the stream and the reader keeps its last view",
        );
    }

    /// An entry that does not refuse an oversized view sends the new key as a one-page
    /// change, which the reader applies live and never stages, so it holds two rows.
    #[test]
    fn the_entry_must_refuse_an_oversized_view() {
        let path = breaks(
            RuntimeChanges {
                limits: RuntimeChanges::ONE_ROW,
                broken: Broken {
                    unlimited_entry: true,
                    ..Broken::default()
                },
                ..RuntimeChanges::BOUNDS
            },
            BOUNDED,
        );
        assert_eq!(last(&path).last, Some(Action::Receive));
        assert!(!last(&path).staging);
    }

    /// Paging a change into several `Rows` shows the reader the first page alone.
    #[test]
    fn a_change_over_several_pages_must_replace() {
        let path = breaks(
            RuntimeChanges {
                broken: Broken {
                    delta_pages: true,
                    ..Broken::default()
                },
                ..RuntimeChanges::BOUNDS
            },
            WHOLE,
        );
        assert_eq!(last(&path).last, Some(Action::Receive));
        assert!(!last(&path).staging);
    }

    /// A reader that shows what it staged when its stream is cut shows half a snapshot.
    #[test]
    fn a_cut_must_not_commit_a_partial_snapshot() {
        let path = breaks(
            RuntimeChanges {
                broken: Broken {
                    commit_partial: true,
                    ..Broken::default()
                },
                ..RuntimeChanges::BOUNDS
            },
            WHOLE,
        );
        assert!(matches!(last(&path).last, Some(Action::Cut { lost: true })));
    }

    /// A stream that resumes from the rows the last one sent never resends the final
    /// change a cut lost.
    #[test]
    fn a_new_stream_must_start_from_nothing_sent() {
        let path = breaks(
            RuntimeChanges {
                broken: Broken {
                    resume_sent: true,
                    ..Broken::default()
                },
                ..RuntimeChanges::BOUNDS
            },
            CONVERGED,
        );
        assert!(took_action(&path, Action::Cut { lost: true }));
        assert!(last(&path).drained());
    }

    /// A reader that starts a new fold on each connect shows nothing until the next
    /// `Ready`, an empty Cluster the owner never published.
    #[test]
    fn the_reader_keeps_its_fold_across_reconnects() {
        let path = breaks(
            RuntimeChanges {
                broken: Broken {
                    fresh_fold: true,
                    ..Broken::default()
                },
                ..RuntimeChanges::BOUNDS
            },
            WHOLE,
        );
        assert_eq!(last(&path).last, Some(Action::Connect));
    }
}
