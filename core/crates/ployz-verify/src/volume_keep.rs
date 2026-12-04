//! What a Server lets into and out of its Volumes: a Restore that fills a new Volume and
//! lands it, a person's cancel and delete, the Trash sweep, a Mirror slot started, pulled
//! and stopped by its slot id with the holds its home keeps, and resizes by revision. A
//! crash may land between any intent and its effect.
//!
//! Each check calls `ployz_decide::volume_admit` (`admit_restore`, `land`, `cancel`,
//! `create`, `delete`, `sweeps`, `mirror_start`, `mirror_pulls`, `mirror_stop`,
//! `slot_holds`, `prune`, `resize`, `kept_bound`). The daemon steps around them are the
//! order the daemon must keep when it enforces these checks: the ledger's intent before
//! each ZFS effect. Three scenarios check three slices, which share no state:
//!
//! - `Restore`: one restored birth R and the signed Restore step that fills it. The step
//!   is admitted (its ledger intent, then the slot: the effect), its receive fills the slot
//!   with a partial then a whole point, and the slot lands under the birth's lock (the
//!   rename, then Ready in the ledger). A person cancels at any moment (the ledger ends
//!   the birth, then the receive stops and the slot goes to Trash if it holds a whole
//!   point, else is destroyed) or deletes the landed Volume (the ledger, then the rename to
//!   Trash). The step arrives again late, and a late Create of R arrives. Another Volume is
//!   restored as new by cloning a Trash entry, and the sweep destroys entries. A crash
//!   loses every effect in flight; daemon start finishes each from the ledger and the
//!   datasets it finds.
//! - `Mirror`: a home Machine whose Volume takes snapshots for pulls and prunes them, and
//!   a target that starts a slot for a person's request, pulls into it (the home holds the
//!   point it sends from the send's start, and moves its hold when the target names the
//!   new base), loses a send halfway, and stops the slot by its id. The same start arrives
//!   late after the stop, a second request adds the Mirror again, and the first stop
//!   arrives late after that. The home asks the target about the slots it holds for.
//! - `Resize`: a person grows the Volume, then shrinks it naming the revision the grow
//!   left. Each resize is resent and lands in any order; the Store keeps what each applied
//!   resize read back, in any order.
//!
//! Out of scope: ZFS (a dataset is a value), real Pool room and the 85% and 95% rules,
//! more than one birth or step, more than one live slot at a time, backups, and preview
//! Close.

use std::fmt::Write as _;

use ployz_decide::volume_admit::{
    self, Cancel, Create, End, Entry, Kind, MirrorStart, MirrorStop, Revision, Sent, Slot, Tag,
};
use stateright::{Model, Property};

use crate::harness::Variant;

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Scenario {
    Restore,
    Mirror,
    Resize,
}

/// The one Restore step.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Step;

/// The point the step names.
const NAMED: u8 = 1;

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Fill {
    Empty,
    Partial,
    Whole,
}

/// An effect whose intent is in the ledger, under the birth's lock.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Effect {
    MakeSlot,
    /// The slot is renamed in; Ready is written next.
    Rename,
    Ready,
    StopSlot,
    TrashRoot,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct TrashEntry {
    /// A restored Volume was cloned from it.
    cloned: bool,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct Restore {
    ledger: Option<Entry<Step>>,
    slot: Option<Fill>,
    receiving: bool,
    root: bool,
    trash: Vec<TrashEntry>,
    pending: Option<Effect>,
    arrivals: u8,
    crashed: bool,
    cancelled: bool,
    deleted: bool,
    created: bool,
    cloned: bool,
    /// Ghost: a person's cancel or delete was answered done.
    ended: bool,
    /// Ghost: a root of R was made after its birth ended or a cancel or delete of it was
    /// answered done.
    reached: bool,
    /// Ghost: a Trash entry a Volume was cloned from was destroyed.
    destroyed_wrong: bool,
    landed: bool,
    swept: bool,
}

/// A home snapshot taken for a pull.
type Point = u8;

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, PartialOrd, Ord)]
enum Request {
    First,
    Second,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct Mirror {
    /// The home's snapshots, oldest first.
    snapshots: Vec<Point>,
    next_point: Point,
    /// The points the home holds, per slot id.
    holds: Vec<(u8, Vec<Point>)>,
    /// The target's slots.
    slots: Vec<Slot<Request, u8>>,
    /// Each slot's base and the point in flight into it.
    bases: Vec<(u8, Option<Point>, Option<Point>)>,
    starts: u8,
    stops: u8,
    pulls: u8,
    /// The person's stop of each request was answered.
    stopped: Vec<Request>,
    /// Ghost: a stopped request's slot is live again.
    remade: bool,
    /// Ghost: a pruned point was a slot's base or in flight, or the newest.
    pruned_wrong: bool,
    pruned: bool,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Resize {
    Grow,
    Shrink,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct Sizes {
    home: (u8, Revision),
    store: (u8, Revision),
    /// Resizes on the wire: which, and the revision it names.
    wire: Vec<(Resize, Revision)>,
    /// What applied resizes read back, still to reach the Store.
    readback: Vec<(u8, Revision)>,
    sent: u8,
    /// Ghost: the Store's bound went back to an older revision.
    went_back: bool,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
enum State {
    Restore(Restore),
    Mirror(Mirror),
    Resize(Sizes),
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Action {
    Arrive,
    Effect,
    Fill,
    Land,
    Cancel,
    Delete,
    LateCreate,
    CloneTrash,
    Sweep,
    Crash,
    Start(Request),
    PullBegin(u8),
    PullDone(u8),
    PullFails(u8),
    Confirm(u8),
    Prune,
    Stop(u8),
    Ask(u8),
    Send(Resize),
    Apply(usize),
    Read(usize),
}

/// One change to the rules, each a guard this model shows is needed.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Mutation {
    /// A cancel that arrives before its step answers done without ending the birth.
    CancelBeforeLedger,
    /// A start answers only live slots, so a late start makes a stopped one again.
    StartRemakes,
    /// The home moves its hold to the new point when the send begins.
    HoldMovedEarly,
    /// The home applies any resize, and the Store keeps what it read last.
    NoRevision,
}

const GROW: u8 = 3;
const SHRINK: u8 = 2;
const MAX_ARRIVALS: u8 = 2;
const MAX_STARTS: u8 = 3;
const MAX_PULLS: u8 = 3;
const MAX_SENDS: u8 = 3;

#[derive(Clone, Copy, Debug)]
struct VolumeKeep {
    scenario: Scenario,
    variant: Variant<Mutation>,
}

impl VolumeKeep {
    fn has(self, mutation: Mutation) -> bool {
        self.variant.proposal() == Some(mutation)
    }

    fn restore_actions(r: &Restore, actions: &mut Vec<Action>) {
        if r.pending.is_some() {
            actions.push(Action::Effect);
        } else {
            if r.arrivals < MAX_ARRIVALS {
                actions.push(Action::Arrive);
            }
            if r.slot == Some(Fill::Whole) {
                actions.push(Action::Land);
            }
            if !r.cancelled {
                actions.push(Action::Cancel);
            }
            if r.root && !r.deleted {
                actions.push(Action::Delete);
            }
            if !r.created {
                actions.push(Action::LateCreate);
            }
            if !r.trash.is_empty() {
                actions.push(Action::Sweep);
                if !r.cloned {
                    actions.push(Action::CloneTrash);
                }
            }
        }
        if r.receiving && matches!(r.slot, Some(Fill::Empty | Fill::Partial)) {
            actions.push(Action::Fill);
        }
        if !r.crashed {
            actions.push(Action::Crash);
        }
    }

    fn restore_next(self, r: &mut Restore, action: Action) {
        let ended = |r: &Restore| matches!(r.ledger, Some(Entry::Ended(_)));
        match action {
            Action::Arrive => {
                r.arrivals += 1;
                if volume_admit::admit_restore(r.ledger.as_ref(), Tag::Restored, &Step).is_ok() {
                    r.ledger = Some(Entry::Restoring(Step));
                    r.pending = Some(Effect::MakeSlot);
                }
            }
            Action::Effect => match r.pending.take() {
                Some(Effect::MakeSlot) => {
                    if r.slot.is_none() && !r.root {
                        r.slot = Some(Fill::Empty);
                    }
                    r.receiving = r.slot.is_some_and(|fill| fill != Fill::Whole);
                }
                Some(Effect::Rename) => {
                    if ended(r) || r.ended {
                        r.reached = true;
                    }
                    r.slot = None;
                    r.root = true;
                    r.landed = true;
                    r.pending = Some(Effect::Ready);
                }
                Some(Effect::Ready) => r.ledger = Some(Entry::Ready),
                Some(Effect::StopSlot) => {
                    r.receiving = false;
                    if r.slot.take() == Some(Fill::Whole) {
                        r.trash.push(TrashEntry { cloned: false });
                    }
                }
                Some(Effect::TrashRoot) => {
                    r.root = false;
                    r.trash.push(TrashEntry { cloned: false });
                }
                None => {}
            },
            Action::Fill => {
                r.slot = match r.slot {
                    Some(Fill::Empty) => Some(Fill::Partial),
                    Some(Fill::Partial | Fill::Whole) => Some(Fill::Whole),
                    None => None,
                };
                r.receiving = r.slot != Some(Fill::Whole);
            }
            Action::Land => {
                if volume_admit::land(r.ledger.as_ref(), &Step, (&NAMED, &NAMED)).is_ok() {
                    r.receiving = false;
                    r.pending = Some(Effect::Rename);
                }
            }
            Action::Cancel => {
                r.cancelled = true;
                match volume_admit::cancel(r.ledger.as_ref(), &Step) {
                    Cancel::End if r.ledger.is_none() && self.has(Mutation::CancelBeforeLedger) => {
                        r.ended = true;
                    }
                    Cancel::End => {
                        r.ledger = Some(Entry::Ended(End::Cancelled));
                        r.ended = true;
                        r.pending = Some(Effect::StopSlot);
                    }
                    Cancel::Ended => r.ended = true,
                    Cancel::Landed | Cancel::OtherStep => {}
                }
            }
            Action::Delete => {
                r.deleted = true;
                if volume_admit::delete(r.ledger.as_ref(), false).is_ok() {
                    r.ledger = Some(Entry::Ended(End::Trashed));
                    r.ended = true;
                    r.pending = Some(Effect::TrashRoot);
                }
            }
            Action::LateCreate => {
                r.created = true;
                if volume_admit::create(r.ledger.as_ref(), Tag::Restored) == Ok(Create::Make) {
                    r.root = true;
                    if ended(r) || r.ended {
                        r.reached = true;
                    }
                }
            }
            Action::CloneTrash => {
                r.cloned = true;
                if let Some(entry) = r.trash.first_mut() {
                    entry.cloned = true;
                }
            }
            Action::Sweep => {
                r.swept = true;
                let destroyed = |entry: &TrashEntry| volume_admit::sweeps(false, entry.cloned);
                r.destroyed_wrong |= r.trash.iter().any(|entry| destroyed(entry) && entry.cloned);
                r.trash.retain(|entry| !destroyed(entry));
            }
            Action::Crash => {
                r.crashed = true;
                r.receiving = false;
                let pending = r.pending.take();
                // Daemon start: each intent in the ledger is finished from what it finds.
                match r.ledger {
                    Some(Entry::Restoring(_)) if pending == Some(Effect::Ready) || r.root => {
                        r.ledger = Some(Entry::Ready);
                    }
                    Some(Entry::Restoring(_)) => {
                        if r.slot.is_none() {
                            r.slot = Some(Fill::Empty);
                        }
                        r.receiving = r.slot != Some(Fill::Whole);
                    }
                    Some(Entry::Ended(End::Cancelled)) => {
                        if r.slot.take() == Some(Fill::Whole) {
                            r.trash.push(TrashEntry { cloned: false });
                        }
                    }
                    Some(Entry::Ended(End::Trashed)) if r.root => {
                        r.root = false;
                        r.trash.push(TrashEntry { cloned: false });
                    }
                    Some(Entry::Ready | Entry::Failed(_) | Entry::Ended(_)) | None => {}
                }
            }
            Action::Start(_)
            | Action::PullBegin(_)
            | Action::PullDone(_)
            | Action::PullFails(_)
            | Action::Confirm(_)
            | Action::Prune
            | Action::Stop(_)
            | Action::Ask(_)
            | Action::Send(_)
            | Action::Apply(_)
            | Action::Read(_) => {}
        }
    }

    fn mirror_actions(m: &Mirror, actions: &mut Vec<Action>) {
        if m.starts < MAX_STARTS {
            actions.push(Action::Start(Request::First));
            if m.stopped.contains(&Request::First) {
                actions.push(Action::Start(Request::Second));
            }
        }
        for slot in &m.slots {
            let id = slot.id;
            let (_, base, inflight) = m.base(id);
            if !slot.stopped && inflight.is_none() && m.pulls < MAX_PULLS {
                actions.push(Action::PullBegin(id));
            }
            if inflight.is_some() {
                actions.push(Action::PullDone(id));
                actions.push(Action::PullFails(id));
            }
            if base.is_some_and(|base| m.held(id) != [base]) {
                actions.push(Action::Confirm(id));
            }
            if m.stops < 2 {
                actions.push(Action::Stop(id));
            }
            if slot.stopped && m.holds.iter().any(|(held, _)| *held == id) {
                actions.push(Action::Ask(id));
            }
        }
        if !m.pruned_all() {
            actions.push(Action::Prune);
        }
    }

    fn mirror_next(self, m: &mut Mirror, action: Action) {
        match action {
            Action::Start(request) => {
                m.starts += 1;
                let slots: Vec<Slot<Request, u8>> = if self.has(Mutation::StartRemakes) {
                    m.slots
                        .iter()
                        .filter(|slot| !slot.stopped)
                        .cloned()
                        .collect()
                } else {
                    m.slots.clone()
                };
                if volume_admit::mirror_start(&slots, &request) == MirrorStart::Make {
                    let id = u8::try_from(m.slots.len()).expect("a few slots") + 1;
                    if m.stopped.contains(&request) {
                        m.remade = true;
                    }
                    m.slots.push(Slot {
                        request,
                        id,
                        stopped: false,
                    });
                    m.bases.push((id, None, None));
                }
            }
            Action::PullBegin(id) => {
                if !volume_admit::mirror_pulls(&m.slots, &id) {
                    return;
                }
                m.pulls += 1;
                let point = m.next_point;
                m.next_point += 1;
                m.snapshots.push(point);
                let held = m.held(id);
                let holds = if self.has(Mutation::HoldMovedEarly) {
                    vec![point]
                } else {
                    volume_admit::slot_holds(&held, &Sent::Begins(point))
                };
                m.set_held(id, holds);
                m.base_mut(id).2 = Some(point);
            }
            Action::PullDone(id) => {
                let base = m.base_mut(id);
                base.1 = base.2.take().or(base.1);
            }
            Action::PullFails(id) => m.base_mut(id).2 = None,
            Action::Confirm(id) => {
                if let (_, Some(base), _) = m.base(id) {
                    let holds = volume_admit::slot_holds(&m.held(id), &Sent::Confirmed(base));
                    m.set_held(id, holds);
                }
            }
            Action::Prune => {
                m.pruned = true;
                let snapshots: Vec<volume_admit::Snapshot<Point>> = m
                    .snapshots
                    .iter()
                    .map(|point| volume_admit::Snapshot {
                        point: *point,
                        kind: Kind::Sent,
                        held: m.holds.iter().any(|(_, held)| held.contains(point)),
                    })
                    .collect();
                let pruned = volume_admit::prune(&snapshots);
                for point in &pruned {
                    let needed = m.slots.iter().any(|slot| {
                        let (_, base, inflight) = m.base(slot.id);
                        !slot.stopped && (base == Some(*point) || inflight == Some(*point))
                    });
                    if needed || m.snapshots.last() == Some(point) {
                        m.pruned_wrong = true;
                    }
                }
                m.snapshots.retain(|point| !pruned.contains(point));
            }
            Action::Stop(id) => {
                m.stops += 1;
                match volume_admit::mirror_stop(&m.slots, &id, false) {
                    MirrorStop::Stop => {
                        let slot = m
                            .slots
                            .iter_mut()
                            .find(|slot| slot.id == id)
                            .expect("the slot the stop found");
                        slot.stopped = true;
                        let request = slot.request;
                        m.base_mut(id).2 = None;
                        if !m.stopped.contains(&request) {
                            m.stopped.push(request);
                        }
                    }
                    MirrorStop::Nothing | MirrorStop::Landing => {}
                }
            }
            Action::Ask(id) => {
                let gone = m.slots.iter().any(|slot| slot.id == id && slot.stopped);
                if gone {
                    let holds = volume_admit::slot_holds(&m.held(id), &Sent::NoSuchSlot);
                    m.set_held(id, holds);
                }
            }
            Action::Arrive
            | Action::Effect
            | Action::Fill
            | Action::Land
            | Action::Cancel
            | Action::Delete
            | Action::LateCreate
            | Action::CloneTrash
            | Action::Sweep
            | Action::Crash
            | Action::Send(_)
            | Action::Apply(_)
            | Action::Read(_) => {}
        }
    }

    fn resize_actions(s: &Sizes, actions: &mut Vec<Action>) {
        if s.sent < MAX_SENDS {
            actions.push(Action::Send(Resize::Grow));
            if s.home.1 > Revision(0) {
                actions.push(Action::Send(Resize::Shrink));
            }
        }
        for at in 0..s.wire.len() {
            actions.push(Action::Apply(at));
        }
        for at in 0..s.readback.len() {
            actions.push(Action::Read(at));
        }
    }

    fn resize_next(self, s: &mut Sizes, action: Action) {
        match action {
            Action::Send(resize) => {
                s.sent += 1;
                // The person names the revision they read: before the grow, or after it.
                let asked = match resize {
                    Resize::Grow => Revision(0),
                    Resize::Shrink => Revision(1),
                };
                s.wire.push((resize, asked));
            }
            Action::Apply(at) => {
                if at >= s.wire.len() {
                    return;
                }
                let (resize, asked) = s.wire.remove(at);
                let applied = if self.has(Mutation::NoRevision) {
                    Ok(Revision(s.home.1.0 + 1))
                } else {
                    volume_admit::resize(s.home.1, asked)
                };
                if let Ok(revision) = applied {
                    let bound = match resize {
                        Resize::Grow => GROW,
                        Resize::Shrink => SHRINK,
                    };
                    s.home = (bound, revision);
                    s.readback.push(s.home);
                }
            }
            Action::Read(at) => {
                if at >= s.readback.len() {
                    return;
                }
                let read = s.readback.remove(at);
                let kept = s.store.1;
                s.store = if self.has(Mutation::NoRevision) {
                    read
                } else {
                    volume_admit::kept_bound(s.store, read)
                };
                if s.store.1 < kept {
                    s.went_back = true;
                }
            }
            Action::Arrive
            | Action::Effect
            | Action::Fill
            | Action::Land
            | Action::Cancel
            | Action::Delete
            | Action::LateCreate
            | Action::CloneTrash
            | Action::Sweep
            | Action::Crash
            | Action::Start(_)
            | Action::PullBegin(_)
            | Action::PullDone(_)
            | Action::PullFails(_)
            | Action::Confirm(_)
            | Action::Prune
            | Action::Stop(_)
            | Action::Ask(_) => {}
        }
    }

    fn at_rest(self, state: &State) -> bool {
        let mut actions = Vec::new();
        self.actions(state, &mut actions);
        actions.into_iter().all(|action| {
            self.next_state(state, action)
                .is_none_or(|next| next == *state)
        })
    }
}

impl Mirror {
    fn held(&self, id: u8) -> Vec<Point> {
        self.holds
            .iter()
            .find(|(held, _)| *held == id)
            .map(|(_, points)| points.clone())
            .unwrap_or_default()
    }

    fn set_held(&mut self, id: u8, points: Vec<Point>) {
        self.holds.retain(|(held, _)| *held != id);
        if !points.is_empty() {
            self.holds.push((id, points));
            self.holds.sort();
        }
    }

    fn base(&self, id: u8) -> (u8, Option<Point>, Option<Point>) {
        self.bases
            .iter()
            .find(|(slot, _, _)| *slot == id)
            .copied()
            .unwrap_or((id, None, None))
    }

    fn base_mut(&mut self, id: u8) -> &mut (u8, Option<Point>, Option<Point>) {
        self.bases
            .iter_mut()
            .find(|(slot, _, _)| *slot == id)
            .expect("a slot's base")
    }

    /// Retention has nothing left to prune.
    fn pruned_all(&self) -> bool {
        let snapshots: Vec<volume_admit::Snapshot<Point>> = self
            .snapshots
            .iter()
            .map(|point| volume_admit::Snapshot {
                point: *point,
                kind: Kind::Sent,
                held: self.holds.iter().any(|(_, held)| held.contains(point)),
            })
            .collect();
        volume_admit::prune(&snapshots).is_empty()
    }

    /// K3: every live slot's base and in-flight point is held and still on the home.
    fn held_whole(&self) -> bool {
        self.slots.iter().filter(|slot| !slot.stopped).all(|slot| {
            let (_, base, inflight) = self.base(slot.id);
            let held = self.held(slot.id);
            [base, inflight]
                .into_iter()
                .flatten()
                .all(|point| held.contains(&point) && self.snapshots.contains(&point))
        })
    }
}

impl Model for VolumeKeep {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        vec![match self.scenario {
            Scenario::Restore => State::Restore(Restore {
                ledger: None,
                slot: None,
                receiving: false,
                root: false,
                trash: Vec::new(),
                pending: None,
                arrivals: 0,
                crashed: false,
                cancelled: false,
                deleted: false,
                created: false,
                cloned: false,
                ended: false,
                reached: false,
                destroyed_wrong: false,
                landed: false,
                swept: false,
            }),
            Scenario::Mirror => State::Mirror(Mirror {
                snapshots: vec![0],
                next_point: 1,
                holds: Vec::new(),
                slots: Vec::new(),
                bases: Vec::new(),
                starts: 0,
                stops: 0,
                pulls: 0,
                stopped: Vec::new(),
                remade: false,
                pruned_wrong: false,
                pruned: false,
            }),
            Scenario::Resize => State::Resize(Sizes {
                home: (1, Revision(0)),
                store: (1, Revision(0)),
                wire: Vec::new(),
                readback: Vec::new(),
                sent: 0,
                went_back: false,
            }),
        }]
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        match state {
            State::Restore(r) => Self::restore_actions(r, actions),
            State::Mirror(m) => Self::mirror_actions(m, actions),
            State::Resize(s) => Self::resize_actions(s, actions),
        }
    }

    fn next_state(&self, last: &State, action: Action) -> Option<State> {
        let mut state = last.clone();
        match &mut state {
            State::Restore(r) => self.restore_next(r, action),
            State::Mirror(m) => self.mirror_next(m, action),
            State::Resize(s) => self.resize_next(s, action),
        }
        Some(state)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        let mut properties = vec![
            Property::always(K1, |_, state: &State| match state {
                State::Restore(r) => !r.reached,
                State::Mirror(_) | State::Resize(_) => true,
            }),
            Property::always(K2, |_, state: &State| match state {
                State::Restore(r) => !r.destroyed_wrong,
                State::Mirror(m) => !m.pruned_wrong,
                State::Resize(_) => true,
            }),
            Property::always(K3, |_, state: &State| match state {
                State::Mirror(m) => m.held_whole(),
                State::Restore(_) | State::Resize(_) => true,
            }),
            Property::always(K4, |_, state: &State| match state {
                State::Mirror(m) => !m.remade,
                State::Restore(_) | State::Resize(_) => true,
            }),
            Property::always(K5, |_, state: &State| match state {
                State::Resize(s) => !s.went_back,
                State::Restore(_) | State::Mirror(_) => true,
            }),
            Property::always(SETTLES, |model: &Self, state: &State| match state {
                State::Restore(r) => {
                    !matches!(r.ledger, Some(Entry::Restoring(_))) || !model.at_rest(state)
                }
                State::Mirror(_) | State::Resize(_) => true,
            }),
        ];
        match self.scenario {
            Scenario::Restore => properties.extend([
                Property::sometimes("a restore lands", |_, state: &State| {
                    matches!(state, State::Restore(r) if r.landed)
                }),
                Property::sometimes(
                    "a cancel ends a restore whose slot held a whole point, to Trash",
                    |_, state: &State| {
                        matches!(state, State::Restore(r) if !r.landed && !r.trash.is_empty())
                    },
                ),
                Property::sometimes(
                    "the sweep keeps an entry a restored Volume was cloned from",
                    |_, state: &State| {
                        matches!(state, State::Restore(r) if r.swept && r.trash.iter().any(|e| e.cloned))
                    },
                ),
            ]),
            Scenario::Mirror => properties.extend([
                Property::sometimes("a slot is pulled twice", |_, state: &State| {
                    matches!(state, State::Mirror(m) if m.pulls >= 2 && m.held_whole())
                }),
                Property::sometimes(
                    "a Mirror is added again after a stop",
                    |_, state: &State| {
                        matches!(state, State::Mirror(m) if m.slots.iter().any(|s| s.request == Request::Second))
                    },
                ),
                Property::sometimes("retention prunes a base nobody holds", |_, state: &State| {
                    matches!(state, State::Mirror(m) if m.pruned && !m.snapshots.contains(&0))
                }),
            ]),
            Scenario::Resize => properties.push(Property::sometimes(
                "the Store keeps the shrink",
                |_, state: &State| {
                    matches!(state, State::Resize(s) if s.store.0 == SHRINK)
                },
            )),
        }
        properties
    }
}

const K1: &str = "K1: no root of a birth is made once it ended or a person was told so";
const K2: &str =
    "K2: nothing is destroyed that a clone, a live slot or the newest snapshot stands on";
const K3: &str = "K3: a Mirror's base and in-flight point are held at every step";
const K4: &str =
    "K4: a slot goes only by its own stop, and a stopped request's slot never comes back";
const K5: &str = "K5: the Store's bound never goes back to an older revision";
const SETTLES: &str = "every admitted restore lands, fails or is cancelled";

fn story(path: &[(State, Option<Action>)]) -> String {
    let mut story = String::new();
    let mut led_by: Option<Action> = None;
    for (n, (state, action)) in path.iter().enumerate() {
        let what = led_by.map_or_else(|| "start".to_owned(), |action| format!("{action:?}"));
        led_by = *action;
        let _ = writeln!(story, "{n:2}. {what}\n    {state:?}");
    }
    story
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::{Narrated, breaks, check};
    use stateright::Checker;

    impl Narrated for VolumeKeep {
        fn story(&self, path: &[(State, Option<Action>)]) -> String {
            story(path)
        }
    }

    fn model(scenario: Scenario, variant: Variant<Mutation>) -> VolumeKeep {
        VolumeKeep { scenario, variant }
    }

    /// Every scenario keeps K1 to K5 and settles every restore, and reaches every
    /// `sometimes`.
    #[test]
    fn a_server_keeps_its_volumes() {
        for scenario in [Scenario::Restore, Scenario::Mirror, Scenario::Resize] {
            let checker = check(model(scenario, Variant::Shipped));
            println!("{scenario:?}: {} states", checker.unique_state_count());
            checker.assert_properties();
        }
    }

    /// A cancel that arrives before its step and records nothing lets the late step land.
    #[test]
    fn a_cancel_ends_the_birth_before_its_step_arrives() {
        breaks(
            model(
                Scenario::Restore,
                Variant::Proposed(Mutation::CancelBeforeLedger),
            ),
            K1,
        );
    }

    #[test]
    fn a_late_start_answers_the_stopped_slot() {
        breaks(
            model(Scenario::Mirror, Variant::Proposed(Mutation::StartRemakes)),
            K4,
        );
    }

    /// A hold moved when the send begins leaves the base unheld while the target still
    /// stands on it.
    #[test]
    fn the_home_moves_its_hold_only_when_the_target_names_the_new_base() {
        breaks(
            model(
                Scenario::Mirror,
                Variant::Proposed(Mutation::HoldMovedEarly),
            ),
            K3,
        );
    }

    #[test]
    fn a_resize_names_the_revision_it_read() {
        breaks(
            model(Scenario::Resize, Variant::Proposed(Mutation::NoRevision)),
            K5,
        );
    }
}
