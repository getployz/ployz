//! The model delivers a snapshot one row at a time so a subscriber can
//! reconnect during any part of a refresh.
//!
//! - [`CONVERGED`]: once the subscription is live with no change waiting and the
//!   reader is connected and ready with nothing waiting, the reader's view equals the
//!   entry's, and the entry's is the table: each decodable row, no absent key, and
//!   each undecodable key marked incomplete, holding the entry's last good row (the
//!   last put the entry took for it since its last snapshot or delete, or none);
//! - [`MIRRORED`]: the mirror equals the reader's view, so the ops `apply` returns are
//!   enough to stay equal;
//! - [`NO_EMPTY_FLASH`]: a ready, non-empty reader view never turns empty unless the
//!   table emptied since the reader last drained holding rows, so a lagging reader
//!   may replay an empty table it missed but no reconnect shows an empty one;
//! - [`NO_WRONG_DELETE`]: no fold returns a delete for a key the table holds and has
//!   never deleted, so an undecodable row is never delivered as a delete;
//! - [`NOT_REFUSED`]: the reader accepts the stream with a `RowsError`;
//! - [`DRAINS`]: a state with nothing left to do is drained.
//!
//! Bounds: one table kind (certificates), `keys` keys, two decodable rows per key, at
//! most `writes` writes, `subscription_drops` drops of the subscription and
//! `reader_drops` of the reader. Out of scope: other row kinds and the Machine view,
//! batching at 1 MiB, more than one subscriber, two entries or an entry restart (a
//! reader switching entries), the `at` timestamps, Corrosion's own matcher, and
//! decoding itself: a row here decodes or it does not.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::{self, Debug, Write as _},
    hash::{Hash, Hasher},
};

use ployz_core::{
    CertificateAvailability, CertificateHost, CertificateObservation, MachineId, Row, RowKind,
    RowOp, RuntimeChange, RuntimeOutbox, RuntimeRows, RuntimeView,
};
use stateright::{Model, Property};

const KIND: RowKind = RowKind::Certificate;
const AT: &str = "2026-11-30T07:00:00Z";

/// A `ployz-core` value held in the state as the code holds it. Stateright tells
/// states apart by their hash, and `RuntimeRows` and `RuntimeOutbox` derive neither
/// `Hash` nor `Eq`. Their `Debug` prints every field, the fold's staging set
/// included, so the model compares and hashes that.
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

/// A decodable certificate row: `Available` or `Pending`.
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

/// One key of the replicated table, or what a change event carries for it.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Cell {
    /// No row; as an event, a delete.
    Absent,
    Row(Value),
    /// The row exists but does not decode (`is_incomplete_document`).
    Undecodable,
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

fn row(key: u8, value: Value) -> Row {
    Row::Certificate(CertificateObservation {
        hostname: CertificateHost::parse(host(key)).expect("a hostname"),
        status: value.status(),
        last_error: None,
        backoff: None,
        via_proxy: false,
    })
}

/// A `RowOp` on this model's keys.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Op {
    Put(u8, Value),
    Del(u8),
    Incomplete(u8),
}

impl Op {
    fn real(self) -> RowOp {
        match self {
            Self::Put(key, value) => RowOp::Put(row(key, value)),
            Self::Del(key) => RowOp::Del {
                kind: KIND,
                key: host(key),
            },
            Self::Incomplete(key) => RowOp::Incomplete {
                kind: KIND,
                key: host(key),
            },
        }
    }

    fn of(op: &RowOp) -> Self {
        match op {
            RowOp::Put(Row::Certificate(certificate)) => Self::Put(
                key_of(&certificate.hostname.to_string()),
                Value::of(&certificate.status),
            ),
            RowOp::Del { key, .. } => Self::Del(key_of(key)),
            RowOp::Incomplete { key, .. } => Self::Incomplete(key_of(key)),
            RowOp::Put(other) => panic!("the model writes no {:?} row", other.kind()),
            RowOp::Unrecognized => panic!("the model writes no op a newer daemon sends"),
        }
    }

    /// What the producer makes of a snapshot row or a change event (`decode_container`
    /// and its siblings): a row that decodes is a put, one that does not is incomplete,
    /// and a delete event is a delete.
    fn decoded(key: u8, cell: Cell) -> Self {
        match cell {
            Cell::Absent => Self::Del(key),
            Cell::Row(value) => Self::Put(key, value),
            Cell::Undecodable => Self::Incomplete(key),
        }
    }
}

/// The subscription on the entry.
#[derive(Clone, Debug, Hash, PartialEq, Eq)]
enum Subscription {
    /// Dropped; the entry subscribes again.
    Down,
    /// Delivering the rows it captured, each key with its cell. `listed` is what the
    /// producer has received of them so far, for the sweep.
    Snapshot {
        rows: Vec<(u8, Cell)>,
        listed: Vec<u8>,
    },
    /// Past end-of-snapshot: change events, in order.
    Live,
}

/// One message of the reader's stream before its outbox: the snapshot the entry
/// handed it at connect.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Message {
    Snapshot,
    Row(Op),
    Ready,
}

/// The reader's connection to the entry.
#[derive(Clone, Debug, Hash, PartialEq, Eq)]
enum Connection {
    Off,
    On {
        /// The snapshot messages it has yet to receive.
        snapshot: Vec<Message>,
        outbox: Real<RuntimeOutbox>,
        /// Ops pushed into the outbox since its last `take`.
        pushed: u8,
    },
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Action {
    /// A write to the table leaves `key` holding `cell`.
    Write(u8, Cell),
    /// The entry subscribes and the subscription captures the table.
    Subscribe,
    /// The subscription drops, before or after end-of-snapshot.
    DropSubscription { mid_snapshot: bool },
    /// The subscription delivers its next snapshot row.
    SnapshotRow(u8, Cell),
    /// End-of-snapshot: `Ready` on the first snapshot, the sweep after a re-snapshot.
    /// `swept` says the sweep deletes a key.
    SnapshotEnd { swept: bool },
    /// The subscription delivers its next change event.
    Change(u8, Cell),
    /// The reader connects: an outbox and a snapshot of the entry's view.
    Connect,
    /// The reader receives its next snapshot message.
    Receive(Message),
    /// The reader receives its outbox, `coalesced` when it holds fewer ops than were
    /// pushed into it.
    TakeOutbox { coalesced: bool },
    /// The reader's stream drops, before or after its `Ready`.
    DropReader { mid_snapshot: bool },
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct State {
    table: Vec<Cell>,
    /// The entry's last good row per key: its last applied put, cleared by a
    /// delete or a new snapshot.
    good: Vec<Option<Value>>,
    /// Each key the table has deleted at least once.
    deleted: Vec<bool>,
    writes: u8,
    subscription: Subscription,
    /// Change events since the subscription's capture, oldest first.
    changes: Vec<(u8, Cell)>,
    subscription_drops: u8,
    entry: Real<RuntimeView>,
    entry_ready: bool,
    connection: Connection,
    reader: Real<RuntimeRows>,
    /// Each key the reader's mirror holds: its row and whether it is incomplete.
    mirror: BTreeMap<u8, (Option<Value>, bool)>,
    reader_drops: u8,
    /// The table emptied since the reader last drained holding rows. A lagging
    /// reader may replay that empty table; a reader in step may not show one.
    emptied: bool,
    /// A ready, non-empty reader view turned empty with the table never emptied.
    flashed: bool,
    /// An update produced a delete for a key the table holds and never deleted.
    wrong_delete: Option<u8>,
    /// The reader refused a message.
    refused: bool,
    last: Option<Action>,
}

/// What a `RuntimeView` holds per key: its row and whether it is incomplete.
type Held = BTreeMap<u8, (Option<Value>, bool)>;

fn held(view: &RuntimeView) -> Held {
    let mut held: Held = view
        .keys(KIND)
        .map(|key| (key_of(key), (None, false)))
        .collect();
    for certificate in view.certificates() {
        held.entry(key_of(&certificate.hostname.to_string()))
            .or_default()
            .0 = Some(Value::of(&certificate.status));
    }
    for key in view.incomplete(KIND) {
        held.entry(key_of(key)).or_default().1 = true;
    }
    held
}

impl State {
    fn drained(&self) -> bool {
        let Connection::On {
            snapshot, outbox, ..
        } = &self.connection
        else {
            return false;
        };
        self.subscription == Subscription::Live
            && self.changes.is_empty()
            && snapshot.is_empty()
            && outbox.0.is_empty()
            && self.reader.0.ready()
    }

    fn publish(&mut self, ops: Vec<RowOp>) {
        self.judge_deletes(&ops);
        if let Connection::On { outbox, pushed, .. } = &mut self.connection {
            *pushed = pushed.saturating_add(u8::try_from(ops.len()).unwrap_or(u8::MAX));
            outbox.0.push(&ops);
        }
    }

    fn judge_deletes(&mut self, ops: &[RowOp]) {
        for op in ops {
            if let Op::Del(key) = Op::of(op) {
                let index = usize::from(key);
                let held = self
                    .table
                    .get(index)
                    .is_some_and(|cell| *cell != Cell::Absent);
                let deleted = self.deleted.get(index).copied().unwrap_or(false);
                if held && !deleted {
                    self.wrong_delete.get_or_insert(key);
                }
            }
        }
    }

    fn update(&mut self, ops: Vec<RowOp>) {
        for op in &ops {
            let (key, good) = match Op::of(op) {
                Op::Put(key, value) => (key, Some(value)),
                Op::Del(key) => (key, None),
                Op::Incomplete(_) => continue,
            };
            if let Some(slot) = self.good.get_mut(usize::from(key)) {
                *slot = good;
            }
        }
        let changed = self.entry.0.update(ops);
        if self.entry_ready {
            self.publish(changed);
        }
    }

    /// The reader's fold takes `change`, and the mirror applies what it returns.
    fn reader_applies(&mut self, change: RuntimeChange) {
        let was_shown = self.reader.0.ready() && self.reader.0.view().keys(KIND).next().is_some();
        match self.reader.0.apply(change) {
            Ok(ops) => {
                self.judge_deletes(&ops);
                for op in &ops {
                    match Op::of(op) {
                        Op::Put(key, value) => {
                            self.mirror.insert(key, (Some(value), false));
                        }
                        Op::Del(key) => {
                            self.mirror.remove(&key);
                        }
                        Op::Incomplete(key) => {
                            self.mirror.entry(key).or_default().1 = true;
                        }
                    }
                }
            }
            Err(_) => self.refused = true,
        }
        self.judge_emptying(was_shown);
    }

    fn judge_emptying(&mut self, was_shown: bool) {
        let empty = self.reader.0.view().keys(KIND).next().is_none();
        if was_shown && empty && !self.emptied {
            self.flashed = true;
        }
    }
}

/// A change to the producer or the reader that the design rules out, to show what
/// each rule keeps.
#[derive(Clone, Copy, Debug, Default)]
struct Broken {
    /// The sweep after a re-snapshot lists only the keys whose rows decoded, so an
    /// undecodable key reads as gone.
    sweep_lists_only_decoded: bool,
    /// The producer skips the sweep after a re-snapshot.
    no_sweep: bool,
    /// The reader starts a fresh `RuntimeRows` and an empty mirror on each connect.
    fresh_fold_on_connect: bool,
}

#[derive(Clone, Copy, Debug)]
struct RuntimeChanges {
    keys: u8,
    writes: u8,
    subscription_drops: u8,
    reader_drops: u8,
    broken: Broken,
}

impl RuntimeChanges {
    /// Two keys, three writes, one drop of the subscription and one of the reader.
    const BOUNDS: Self = Self {
        keys: 2,
        writes: 3,
        subscription_drops: 1,
        reader_drops: 1,
        broken: Broken {
            sweep_lists_only_decoded: false,
            no_sweep: false,
            fresh_fold_on_connect: false,
        },
    };

    fn entry() -> MachineId {
        MachineId::parse(format!("{:032x}", 1)).expect("a Machine id")
    }

    fn at_rest(&self, state: &State) -> bool {
        let mut actions = Vec::new();
        self.actions(state, &mut actions);
        actions.is_empty()
    }

    /// The reader's view is the entry's, and the entry's is the table, with each
    /// undecodable key marked incomplete and holding the entry's last good row.
    fn converged(state: &State) -> bool {
        let entry = held(&state.entry.0);
        held(state.reader.0.view()) == entry
            && state
                .table
                .iter()
                .zip(&state.good)
                .enumerate()
                .all(|(index, (cell, good))| {
                    let key = u8::try_from(index).expect("a model key");
                    let shown = entry.get(&key).copied();
                    match cell {
                        Cell::Absent => shown.is_none(),
                        Cell::Row(value) => shown == Some((Some(*value), false)),
                        Cell::Undecodable => shown == Some((*good, true)),
                    }
                })
    }

    fn step(&self, state: &mut State, action: Action) {
        match action {
            Action::Write(key, cell) => {
                let index = usize::from(key);
                state.writes -= 1;
                if let Some(current) = state.table.get_mut(index) {
                    *current = cell;
                }
                if cell == Cell::Absent
                    && let Some(deleted) = state.deleted.get_mut(index)
                {
                    *deleted = true;
                }
                if state.table.iter().all(|cell| *cell == Cell::Absent) {
                    state.emptied = true;
                }
                if state.subscription != Subscription::Down {
                    state.changes.push((key, cell));
                }
            }
            Action::Subscribe => {
                let rows = state
                    .table
                    .iter()
                    .enumerate()
                    .filter(|(_, cell)| **cell != Cell::Absent)
                    .map(|(key, cell)| (u8::try_from(key).expect("a model key"), *cell))
                    .collect();
                state.subscription = Subscription::Snapshot {
                    rows,
                    listed: Vec::new(),
                };
                state.changes.clear();
                if !state.entry_ready {
                    state.entry.0 = RuntimeView::default();
                    state.good.fill(None);
                }
            }
            Action::DropSubscription { .. } => {
                state.subscription_drops -= 1;
                state.subscription = Subscription::Down;
                state.changes.clear();
            }
            Action::SnapshotRow(key, cell) => {
                let Subscription::Snapshot { rows, listed } = &mut state.subscription else {
                    return;
                };
                rows.remove(0);
                if !(self.broken.sweep_lists_only_decoded && cell == Cell::Undecodable) {
                    listed.push(key);
                }
                state.update(vec![Op::decoded(key, cell).real()]);
            }
            Action::SnapshotEnd { .. } => {
                let Subscription::Snapshot { listed, .. } =
                    std::mem::replace(&mut state.subscription, Subscription::Live)
                else {
                    return;
                };
                if !state.entry_ready {
                    state.entry_ready = true;
                } else if !self.broken.no_sweep {
                    let ops = state.entry.0.unlisted(KIND, &listed_hosts(&listed));
                    state.update(ops);
                }
            }
            Action::Change(key, cell) => {
                state.changes.remove(0);
                state.update(vec![Op::decoded(key, cell).real()]);
            }
            Action::Connect => {
                if self.broken.fresh_fold_on_connect {
                    let was_shown =
                        state.reader.0.ready() && state.reader.0.view().keys(KIND).next().is_some();
                    state.reader = Real(RuntimeRows::new());
                    state.mirror.clear();
                    state.judge_emptying(was_shown);
                }
                let mut snapshot = vec![Message::Snapshot];
                snapshot.extend(
                    state
                        .entry
                        .0
                        .snapshot_ops()
                        .iter()
                        .map(|op| Message::Row(Op::of(op))),
                );
                snapshot.push(Message::Ready);
                state.connection = Connection::On {
                    snapshot,
                    outbox: Real(RuntimeOutbox::default()),
                    pushed: 0,
                };
            }
            Action::Receive(message) => {
                if let Connection::On { snapshot, .. } = &mut state.connection {
                    snapshot.remove(0);
                }
                state.reader_applies(match message {
                    Message::Snapshot => RuntimeChange::Snapshot {
                        entry: Self::entry(),
                    },
                    Message::Row(op) => RuntimeChange::Rows {
                        ops: vec![op.real()],
                        at: AT.to_owned(),
                    },
                    Message::Ready => RuntimeChange::Ready,
                });
            }
            Action::TakeOutbox { .. } => {
                let Connection::On { outbox, pushed, .. } = &mut state.connection else {
                    return;
                };
                *pushed = 0;
                let ops = outbox.0.take(&state.entry.0);
                state.reader_applies(RuntimeChange::Rows {
                    ops,
                    at: AT.to_owned(),
                });
            }
            Action::DropReader { .. } => {
                state.reader_drops -= 1;
                state.connection = Connection::Off;
            }
        }
    }
}

fn listed_hosts(listed: &[u8]) -> BTreeSet<String> {
    listed.iter().map(|key| host(*key)).collect()
}

impl Model for RuntimeChanges {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        let keys = usize::from(self.keys);
        [Cell::Absent, Cell::Undecodable]
            .into_iter()
            .map(|second| {
                let table: Vec<Cell> = [Cell::Row(Value::A), second]
                    .into_iter()
                    .chain(std::iter::repeat(Cell::Absent))
                    .take(keys)
                    .collect();
                State {
                    table,
                    good: vec![None; keys],
                    deleted: vec![false; keys],
                    writes: self.writes,
                    subscription: Subscription::Down,
                    changes: Vec::new(),
                    subscription_drops: self.subscription_drops,
                    entry: Real(RuntimeView::default()),
                    entry_ready: false,
                    connection: Connection::Off,
                    reader: Real(RuntimeRows::new()),
                    mirror: BTreeMap::new(),
                    reader_drops: self.reader_drops,
                    emptied: false,
                    flashed: false,
                    wrong_delete: None,
                    refused: false,
                    last: None,
                }
            })
            .collect()
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        if state.writes > 0 {
            for (index, current) in state.table.iter().enumerate() {
                let key = u8::try_from(index).expect("a model key");
                for cell in [
                    Cell::Row(Value::A),
                    Cell::Row(Value::B),
                    Cell::Undecodable,
                    Cell::Absent,
                ] {
                    if cell != *current {
                        actions.push(Action::Write(key, cell));
                    }
                }
            }
        }
        match &state.subscription {
            Subscription::Down => actions.push(Action::Subscribe),
            Subscription::Snapshot { rows, listed } => {
                match rows.first() {
                    Some((key, cell)) => actions.push(Action::SnapshotRow(*key, *cell)),
                    None => {
                        let swept = state.entry_ready
                            && !self.broken.no_sweep
                            && !state
                                .entry
                                .0
                                .unlisted(KIND, &listed_hosts(listed))
                                .is_empty();
                        actions.push(Action::SnapshotEnd { swept });
                    }
                }
                if state.subscription_drops > 0 {
                    actions.push(Action::DropSubscription { mid_snapshot: true });
                }
            }
            Subscription::Live => {
                if let Some((key, cell)) = state.changes.first() {
                    actions.push(Action::Change(*key, *cell));
                }
                if state.subscription_drops > 0 {
                    actions.push(Action::DropSubscription {
                        mid_snapshot: false,
                    });
                }
            }
        }
        match &state.connection {
            Connection::Off => {
                if state.entry_ready {
                    actions.push(Action::Connect);
                }
            }
            Connection::On {
                snapshot,
                outbox,
                pushed,
            } => {
                match snapshot.first() {
                    Some(message) => actions.push(Action::Receive(*message)),
                    None if !outbox.0.is_empty() => {
                        let waiting = outbox.0.clone().take(&state.entry.0).len();
                        actions.push(Action::TakeOutbox {
                            coalesced: waiting < usize::from(*pushed),
                        });
                    }
                    None => {}
                }
                if state.reader_drops > 0 {
                    actions.push(Action::DropReader {
                        mid_snapshot: !snapshot.is_empty(),
                    });
                }
            }
        }
    }

    fn next_state(&self, last: &State, action: Action) -> Option<State> {
        let mut state = last.clone();
        self.step(&mut state, action);
        if state.drained() && state.reader.0.view().keys(KIND).next().is_some() {
            state.emptied = false;
        }
        state.last = Some(action);
        Some(state)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::always(CONVERGED, |_, state: &State| {
                !state.drained() || Self::converged(state)
            }),
            Property::always(MIRRORED, |_, state: &State| {
                state.mirror == held(state.reader.0.view())
            }),
            Property::always(NO_EMPTY_FLASH, |_, state: &State| !state.flashed),
            Property::always(NO_WRONG_DELETE, |_, state: &State| {
                state.wrong_delete.is_none()
            }),
            Property::always(NOT_REFUSED, |_, state: &State| !state.refused),
            Property::always(DRAINS, |model: &Self, state: &State| {
                !model.at_rest(state) || state.drained()
            }),
            Property::sometimes("the subscription drops mid-snapshot", |_, state: &State| {
                state.last == Some(Action::DropSubscription { mid_snapshot: true })
            }),
            Property::sometimes(
                "a re-snapshot's sweep deletes a key the table lost while the subscription was down",
                |_, state: &State| state.last == Some(Action::SnapshotEnd { swept: true }),
            ),
            Property::sometimes("a change makes a row undecodable", |_, state: &State| {
                matches!(state.last, Some(Action::Change(_, Cell::Undecodable)))
            }),
            Property::sometimes("the reader drops mid-snapshot", |_, state: &State| {
                state.last == Some(Action::DropReader { mid_snapshot: true })
            }),
            Property::sometimes(
                "a reconnecting reader shows its rows while the new snapshot streams",
                |_, state: &State| {
                    matches!(
                        &state.connection,
                        Connection::On { snapshot, .. }
                            if snapshot.first().is_some_and(|next| *next != Message::Snapshot)
                    ) && state.reader.0.ready()
                        && state.reader.0.view().keys(KIND).next().is_some()
                },
            ),
            Property::sometimes(
                "a lagging reader takes a coalesced outbox",
                |_, state: &State| state.last == Some(Action::TakeOutbox { coalesced: true }),
            ),
            Property::sometimes(
                "the reader drains holding an undecodable key's last good row",
                |_, state: &State| {
                    state.drained()
                        && held(state.reader.0.view())
                            .values()
                            .any(|(row, incomplete)| *incomplete && row.is_some())
                },
            ),
            Property::sometimes(
                "the table empties and the reader's view empties with it",
                |_, state: &State| {
                    state.drained()
                        && state.table.iter().all(|cell| *cell == Cell::Absent)
                        && state.mirror.is_empty()
                },
            ),
        ]
    }
}

const CONVERGED: &str = "once everything drains, the reader's view is the table";
const MIRRORED: &str = "the mirror of the returned ops equals the reader's view";
const NO_EMPTY_FLASH: &str = "a ready reader's rows never vanish unless the table emptied";
const NO_WRONG_DELETE: &str = "no fold deletes a key the table holds and never deleted";
const NOT_REFUSED: &str = "the reader accepts the stream";
const DRAINS: &str = "a state with nothing left to do is drained";

fn cells(table: &[Cell]) -> String {
    let mut out = String::new();
    for (key, cell) in table.iter().enumerate() {
        let _ = write!(
            out,
            "{}k{key}={}",
            if key == 0 { "" } else { " " },
            match cell {
                Cell::Absent => "-".to_owned(),
                Cell::Row(value) => format!("{value:?}"),
                Cell::Undecodable => "?".to_owned(),
            }
        );
    }
    out
}

/// A view or mirror as `k0=A k1=A?`: `?` marks an incomplete key, `-` one with no row.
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

/// What one action does, in the producer's and the reader's words.
fn reads_as(action: Action) -> String {
    match action {
        Action::Write(key, Cell::Absent) => format!("table: delete k{key}"),
        Action::Write(key, Cell::Row(value)) => format!("table: k{key} written as {value:?}"),
        Action::Write(key, Cell::Undecodable) => {
            format!("table: k{key} written with a document that does not decode")
        }
        Action::Subscribe => {
            "corrosion: the subscription captures the table".to_owned()
        }
        Action::DropSubscription { mid_snapshot } => format!(
            "corrosion: the subscription drops{}",
            if mid_snapshot { " mid-snapshot" } else { "" }
        ),
        Action::SnapshotRow(key, cell) => format!(
            "producer: snapshot row k{key}={cell:?} -> RuntimeView::update([{:?}])",
            Op::decoded(key, cell)
        ),
        Action::SnapshotEnd { swept } => format!(
            "producer: first snapshot ready, or sweep unlisted keys on refresh{}",
            if swept { ", which deletes a key" } else { "" }
        ),
        Action::Change(key, cell) => format!(
            "producer: change k{key}={cell:?} -> RuntimeView::update([{:?}])",
            Op::decoded(key, cell)
        ),
        Action::Connect => {
            "reader: connects; under the producer's lock an outbox registers and view.snapshot_ops() is read".to_owned()
        }
        Action::Receive(message) => format!("reader: receives {message:?} into its fold"),
        Action::TakeOutbox { coalesced } => format!(
            "reader: receives RuntimeOutbox::take(){}",
            if coalesced { ", coalesced" } else { "" }
        ),
        Action::DropReader { mid_snapshot } => format!(
            "reader: the stream drops{}; the fold stays",
            if mid_snapshot { " mid-snapshot" } else { "" }
        ),
    }
}

/// `path` as a numbered story: each action, then the table, the subscription, the
/// entry's rows, the reader's connection, its rows and its mirror.
fn story(path: &[(State, Option<Action>)]) -> String {
    let mut story = String::new();
    // Stateright pairs each state with the action taken from it; the row lists the
    // action that led to the state instead, so the last row shows the broken state.
    let mut led_by = None;
    for (n, (state, action)) in path.iter().enumerate() {
        let what = led_by.map_or_else(|| "start".to_owned(), reads_as);
        led_by = *action;
        let subscription = match &state.subscription {
            Subscription::Down => "down".to_owned(),
            Subscription::Snapshot { rows, .. } => format!("snapshot ({} rows to go)", rows.len()),
            Subscription::Live => format!("live ({} changes waiting)", state.changes.len()),
        };
        let connection = match &state.connection {
            Connection::Off => "off".to_owned(),
            Connection::On {
                snapshot, outbox, ..
            } => format!(
                "on ({} snapshot messages to go, outbox {:?})",
                snapshot.len(),
                outbox
                    .0
                    .clone()
                    .take(&state.entry.0)
                    .iter()
                    .map(Op::of)
                    .collect::<Vec<_>>()
            ),
        };
        let _ = writeln!(
            story,
            "{n:2}. {what}\n    table {} | subscription {subscription} | entry {}{} | reader {connection} {}{} mirror {}",
            cells(&state.table),
            shown(&held(&state.entry.0)),
            if state.entry_ready {
                ""
            } else {
                " (not ready)"
            },
            shown(&held(state.reader.0.view())),
            if state.reader.0.ready() {
                ""
            } else {
                " (not ready)"
            },
            shown(&state.mirror),
        );
    }
    story
}

#[cfg(test)]
mod tests {
    use stateright::Checker;

    use super::*;
    use crate::harness::{Narrated, breaks, check, last};

    impl Narrated for RuntimeChanges {
        fn story(&self, path: &[(State, Option<Action>)]) -> String {
            story(path)
        }
    }

    /// The design as written holds: every property, with the subscription and the
    /// reader each dropping once at any point, and every `sometimes` is reached.
    #[test]
    fn the_reader_converges_through_resnapshots_and_reconnects() {
        let checker = check(RuntimeChanges::BOUNDS);
        println!("two keys: {} states", checker.unique_state_count());
        checker.assert_properties();
    }

    /// Three keys and two reader drops, so a reader can drop mid-snapshot and again
    /// after it readied, over more keys than one outbox batch coalesces.
    #[test]
    fn the_reader_converges_over_three_keys_and_two_reconnects() {
        let checker = check(RuntimeChanges {
            keys: 3,
            writes: 2,
            reader_drops: 2,
            ..RuntimeChanges::BOUNDS
        });
        println!(
            "three keys, two reader drops: {} states",
            checker.unique_state_count()
        );
        checker.assert_properties();
    }

    /// The sweep must list every key the snapshot listed, decodable or not. Listing
    /// only the decoded ones turns a row that stopped decoding while the subscription
    /// was down into a delete, which the reader then drops.
    #[test]
    fn the_sweep_must_list_undecodable_keys() {
        let path = breaks(
            RuntimeChanges {
                broken: Broken {
                    sweep_lists_only_decoded: true,
                    ..Broken::default()
                },
                ..RuntimeChanges::BOUNDS
            },
            NO_WRONG_DELETE,
        );
        let last = last(&path);
        let key = last.wrong_delete.expect("a wrong delete");
        assert_eq!(last.table.get(usize::from(key)), Some(&Cell::Undecodable));
        assert!(
            path.iter()
                .any(|(_, taken)| matches!(taken, Some(Action::SnapshotEnd { swept: true })))
        );
    }

    /// Without the sweep after a re-snapshot, a key deleted while the subscription was
    /// down stays in the entry's rows and the reader's.
    #[test]
    fn a_resnapshot_needs_its_sweep() {
        let path = breaks(
            RuntimeChanges {
                broken: Broken {
                    no_sweep: true,
                    ..Broken::default()
                },
                ..RuntimeChanges::BOUNDS
            },
            CONVERGED,
        );
        let last = last(&path);
        assert!(last.drained());
        assert!(
            path.iter()
                .any(|(_, taken)| *taken == Some(Action::Subscribe))
        );
    }

    /// A reader that starts a fresh fold on each connect shows an empty view until the
    /// new snapshot's `Ready`, though the table never emptied. Keeping one fold across
    /// reconnects is what keeps the rows visible.
    #[test]
    fn the_reader_keeps_its_fold_across_reconnects() {
        let path = breaks(
            RuntimeChanges {
                broken: Broken {
                    fresh_fold_on_connect: true,
                    ..Broken::default()
                },
                ..RuntimeChanges::BOUNDS
            },
            NO_EMPTY_FLASH,
        );
        let last = last(&path);
        assert!(last.table.iter().any(|cell| *cell != Cell::Absent));
        assert_eq!(last.last, Some(Action::Connect));
    }
}
