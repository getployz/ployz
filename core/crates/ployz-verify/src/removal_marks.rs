//! The removal mark's lifecycle on the Config Store: one Environment that `remove()`
//! marked `removing`, its removal Deployment ending on the Servers, the sweep that
//! finishes the mark and purges the Environment, the cancel that leaves it a
//! tombstone, and a pull-request close, interleaved one statement at a time as
//! Postgres runs them at READ COMMITTED.
//!
//! The property: a cancel that returned success keeps its Environment. Once
//! `cancel_removal` commits, the mark stays `cancelled` (never `removed`, never back
//! in Trash) and the Environment row is never purged. Nothing in the model marks it
//! again, so no later `remove()` can excuse either.
//!
//! With Trash (`Trusted.trash`, so the mark has a `deletes_at`), the Environment is
//! purged only once its time in Trash is up or Delete now set that time to now, and
//! a restore (the same `cancel_removal`) returns success only while that time isn't
//! up. A clock action moves time past the mark's deadline once.
//!
//! Each actor is one write transaction (`Storage::write`, storage/mod.rs), and each
//! of its steps is one statement, or one row lock, of the function it copies:
//!
//! - the sweep: `removal::sweep` (removal/due.rs) reading every `removing` or
//!   `trashed` mark with `mark::unfinished`, here before any lock, the stalest copy
//!   the code could hold, then `settle` locking the member and `finish` checking the
//!   Servers, then, while its copy says Trash keeps the target, moving the mark to
//!   `trashed` only from `removing`, and otherwise moving it to `removed` only from
//!   `removing` or `trashed` and once its time is up, purging only when it moved;
//! - the cancel: `cancel_removal` (removal/mod.rs) locking the Project and the
//!   Environment, reading the mark under them, refusing once its time in Trash is
//!   up, and `stop` cancelling the removal Deployment and saving `cancelled`;
//! - a close: `removal::close` (removal/due.rs) locking the Environment, reading the
//!   mark under the lock, returning on any mark but `removing`, and settling as the
//!   sweep does;
//! - Delete now: `delete_now` (removal/mod.rs) locking the Project and the
//!   Environment, reading the mark under them, refusing all but `trashed`,
//!   `mark::expire` setting its `deletes_at` to now, then `go_on` and `finish` as the
//!   sweep does;
//! - the runner: `deployment::record` (deployment/record.rs) ending the removal
//!   Deployment under the Project lock, as one step, since it takes that lock before
//!   anything else and the cancel takes it first too. A running removal ends
//!   `Applied`; a cancelling one ends `Applied` when its run succeeded, or
//!   `Cancelled` when it failed (`end`).
//!
//! READ COMMITTED (`ployz_store::storage::pg::begin`): a statement reads the rows committed when
//! it runs, a row update waits for the transaction holding the row and then applies
//! to what it committed, and a copy a transaction read earlier stays as it was.
//! SQLite (storage/sqlite.rs `transaction`) takes the write lock at BEGIN, so there
//! each transaction runs whole.
//!
//! Out of scope: a Project-target mark and its members, a Deployment cancel that
//! stops a `removing` mark (`removal::cancel`), a second sweep running
//! beside the first, Cloud admitting what the sweep lists as due, a `remove()` run
//! again, a queued removal Deployment, the `lock_timeout` that fails a wait past ten
//! seconds, the runner's own row lock on the Deployment, and the evidence and
//! consent columns `mark::save`'s upsert overwrites.

use std::fmt::Write as _;

use stateright::{Checker, Model, Property};

/// `mark::State` (removal/mark.rs).
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum MarkState {
    Removing,
    Trashed,
    Cancelled,
    Removed,
}

impl MarkState {
    /// `mark::UNFINISHED`: `state IN ('removing', 'trashed')`.
    fn unfinished(self) -> bool {
        matches!(self, Self::Removing | Self::Trashed)
    }
}

/// The mark's `deletes_at`.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Deadline {
    /// `remove()`'s `Mark::kept_for`: the removal's time plus Cloud's Trash seconds.
    Kept,
    /// `mark::expire` in `delete_now`: the time it ran.
    Now,
}

/// Whether Trash still keeps a target whose mark reads `deadline` while the clock
/// reads `late`: `deletes_at > now` in `finish` (removal/due.rs). A mark with no
/// `deletes_at` is kept by nothing.
fn kept(deadline: Option<Deadline>, late: bool) -> bool {
    deadline == Some(Deadline::Kept) && !late
}

/// The removal Deployment `remove()` admitted, as `on_servers` (deployment/history.rs)
/// reads it: in flight, or the last that ran. Only an applied removal takes the
/// Environment off the Servers; a cancelled one leaves the Deploy before it there.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Removal {
    Running,
    Cancelling,
    Applied,
    Cancelled,
}

impl Removal {
    /// `on_servers(..).is_none()`: `ran` filters out only a removal that applied.
    fn off_the_servers(self) -> bool {
        self == Self::Applied
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Actor {
    Sweep,
    Close,
    Cancel,
    DeleteNow,
}

impl Actor {
    const ALL: [Self; 4] = [Self::Sweep, Self::Close, Self::Cancel, Self::DeleteNow];
}

/// One statement of a transaction, or one row lock it takes.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Step {
    /// `mark::unfinished` (removal/mark.rs): every `removing` or `trashed` mark, read
    /// under no lock.
    ReadLive,
    /// `ployz_store::scope::lock_project`: `UPDATE config_project SET name = name`.
    LockProject,
    /// `ployz_store::scope::lock_all`: `UPDATE config_environment SET working_revision
    /// = working_revision WHERE id = ?`, which waits for whoever holds the row.
    LockEnvironment,
    /// `scope::owned` or `scope::load` after the lock: fails once the row is gone.
    LoadEnvironment,
    /// `mark::of` (removal/mark.rs), read under the locks taken before it.
    ReadMark,
    /// `on_servers` in `finish` (removal/due.rs): nothing to delete while any
    /// Deployment of the Environment may still run.
    CheckServers,
    /// `if mark.deletes_at > now` in `finish` (removal/due.rs), on the copy the
    /// transaction read: while Trash keeps the target, a `removing` copy goes on to
    /// `mark::trash` and any other returns.
    Decide,
    /// `mark::trash` or `mark::finish` in `finish` (removal/due.rs), as `Decide`
    /// chose: `UPDATE config_removal_mark SET state = 'trashed' WHERE id = ? AND state
    /// = 'removing'`, or `SET state = 'removed' WHERE id = ? AND state IN ('removing',
    /// 'trashed') AND (deletes_at IS NULL OR deletes_at <= now)`.
    SaveRemoved,
    /// `purge` in `finish` (removal/due.rs): `DELETE FROM config_environment`, only
    /// when `mark::finish` moved the mark.
    Purge,
    /// `stop` (removal/mod.rs): `in_flight`, then `deployment::cancel` on a removal
    /// Deployment still in flight.
    CancelRemoval,
    /// `mark::save` with `state = Cancelled` in `stop` (removal/mod.rs).
    SaveCancelled,
    /// `deletes_at <= now` in `cancel_removal` (removal/mod.rs), on the mark it read:
    /// the target was deleted for good.
    CheckDeadline,
    /// `mark::expire` in `delete_now` (removal/mod.rs): `UPDATE config_removal_mark SET
    /// deletes_at = now WHERE id = ? AND state IN ('removing', 'trashed')`.
    SaveExpired,
    Commit,
}

/// `removal::sweep` for one mark: `mark::live`, then `settle` and `finish`.
const SWEEP: &[Step] = &[
    Step::ReadLive,
    Step::LockEnvironment,
    Step::LoadEnvironment,
    Step::CheckServers,
    Step::Decide,
    Step::SaveRemoved,
    Step::Purge,
    Step::Commit,
];

/// `removal::close`: the mark read under the member lock, then `settle` and `finish`.
const CLOSE: &[Step] = &[
    Step::LockEnvironment,
    Step::LoadEnvironment,
    Step::ReadMark,
    Step::CheckServers,
    Step::Decide,
    Step::SaveRemoved,
    Step::Purge,
    Step::Commit,
];

/// `cancel_removal` for an Environment target, then `stop`.
const CANCEL: &[Step] = &[
    Step::LockProject,
    Step::LockEnvironment,
    Step::LoadEnvironment,
    Step::ReadMark,
    Step::CheckDeadline,
    Step::CancelRemoval,
    Step::SaveCancelled,
    Step::Commit,
];

/// `cancel_removal` with `Broken::cancel_locks_no_environment`: `scope::environment`
/// loads the Environment without locking it, and `stop` locks no member.
const CANCEL_UNLOCKED: &[Step] = &[
    Step::LockProject,
    Step::LoadEnvironment,
    Step::ReadMark,
    Step::CheckDeadline,
    Step::CancelRemoval,
    Step::SaveCancelled,
    Step::Commit,
];

/// `delete_now` for an Environment target, then `go_on` and its `finish`.
const DELETE_NOW: &[Step] = &[
    Step::LockProject,
    Step::LockEnvironment,
    Step::LoadEnvironment,
    Step::ReadMark,
    Step::SaveExpired,
    Step::CheckServers,
    Step::Decide,
    Step::SaveRemoved,
    Step::Purge,
    Step::Commit,
];

/// How a transaction ended.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Outcome {
    /// Committed what it wrote.
    Committed,
    /// Committed having written nothing: no live mark, a tombstone, the Servers still
    /// busy, or a save that moved no row.
    Empty,
    /// Returned an error, which `Storage::write` rolls back.
    Failed,
}

/// One transaction's progress, and what it wrote but has not committed.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Tx {
    /// Its next step, an index into its program.
    next: usize,
    outcome: Option<Outcome>,
    mark: Option<MarkState>,
    purge: bool,
    removal: Option<Removal>,
    deadline: Option<Deadline>,
    /// The mark as it read it: its state and `deletes_at`.
    copy: Option<(MarkState, Option<Deadline>)>,
    /// `Decide` chose `mark::trash`.
    trashing: bool,
    /// Its `mark::finish` or `mark::trash` moved no row.
    moved_nothing: bool,
    /// Its deadline check ran after the time in Trash was up.
    late: bool,
}

impl Tx {
    const START: Self = Self {
        next: 0,
        outcome: None,
        mark: None,
        purge: false,
        removal: None,
        deadline: None,
        copy: None,
        trashing: false,
        moved_nothing: false,
        late: false,
    };

    fn over(self) -> bool {
        self.outcome.is_some()
    }

    fn committed(self) -> bool {
        self.outcome == Some(Outcome::Committed)
    }
}

/// Who holds each row a transaction updates, from the update to its end.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, Default)]
struct Held {
    project: Option<Actor>,
    environment: Option<Actor>,
    mark: Option<Actor>,
}

impl Held {
    fn release(&mut self, actor: Actor) {
        for holder in [&mut self.project, &mut self.environment, &mut self.mark] {
            if *holder == Some(actor) {
                *holder = None;
            }
        }
    }
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct State {
    /// The committed mark row.
    mark: MarkState,
    /// The committed `config_environment` row exists.
    environment: bool,
    /// The committed removal Deployment.
    removal: Removal,
    held: Held,
    /// The committed mark's `deletes_at`; none without Trash.
    deadline: Option<Deadline>,
    /// The clock is past the mark's `Kept` deadline.
    late: bool,
    sweep: Tx,
    close: Tx,
    cancel: Tx,
    delete_now: Tx,
    /// The removal Deployment's status when the runner recorded how it ended.
    recorded: Option<Removal>,
    /// `cancel_removal` returned success to its caller.
    cancelled: bool,
    /// It returned success for a mark it read `trashed`: a restore from Trash.
    restored: bool,
    /// It returned success having checked the deadline after the time was up.
    restored_late: bool,
    /// `delete_now` committed the purge.
    deleted_now: bool,
}

impl State {
    fn tx(&self, actor: Actor) -> Tx {
        match actor {
            Actor::Sweep => self.sweep,
            Actor::Close => self.close,
            Actor::Cancel => self.cancel,
            Actor::DeleteNow => self.delete_now,
        }
    }

    fn tx_mut(&mut self, actor: Actor) -> &mut Tx {
        match actor {
            Actor::Sweep => &mut self.sweep,
            Actor::Close => &mut self.close,
            Actor::Cancel => &mut self.cancel,
            Actor::DeleteNow => &mut self.delete_now,
        }
    }

    fn holder(&self, step: Step) -> Option<Option<Actor>> {
        match step {
            Step::LockProject => Some(self.held.project),
            Step::LockEnvironment => Some(self.held.environment),
            Step::SaveRemoved | Step::SaveCancelled | Step::SaveExpired => Some(self.held.mark),
            Step::ReadLive
            | Step::LoadEnvironment
            | Step::ReadMark
            | Step::CheckDeadline
            | Step::Decide
            | Step::CheckServers
            | Step::Purge
            | Step::CancelRemoval
            | Step::Commit => None,
        }
    }

    /// Whether `actor` can run `step` now: a row lock waits while another holds it.
    fn admits(&self, actor: Actor, step: Step) -> bool {
        self.holder(step)
            .is_none_or(|holder| holder.is_none_or(|holder| holder == actor))
    }

    fn end(&mut self, actor: Actor, outcome: Outcome) {
        self.held.release(actor);
        let tx = self.tx_mut(actor);
        tx.outcome = Some(outcome);
        tx.mark = None;
        tx.purge = false;
        tx.removal = None;
        tx.deadline = None;
    }
}

/// Which Store adapter runs the transactions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Backend {
    /// Statements interleave; row locks wait (`ployz_store::storage::pg`).
    Postgres,
    /// Each write transaction runs whole (storage/sqlite.rs).
    Sqlite,
}

/// Who may finish the mark beside the cancel and the runner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Finishers {
    Sweep,
    Close,
    Both,
}

impl Finishers {
    fn runs(self, actor: Actor) -> bool {
        match (self, actor) {
            (_, Actor::Cancel | Actor::DeleteNow)
            | (Self::Both, _)
            | (Self::Sweep, Actor::Sweep)
            | (Self::Close, Actor::Close) => true,
            (Self::Sweep, Actor::Close) | (Self::Close, Actor::Sweep) => false,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct Broken {
    /// `finish` saves `removed` as `mark::save`'s upsert does, `INSERT ... ON
    /// CONFLICT (id) DO UPDATE SET state = excluded.state` whatever state the row
    /// holds, and purges, as it did before `mark::finish`.
    finish_saves_unconditionally: bool,
    /// `close()` goes on past a `Cancelled` mark (removal/due.rs) as if it were live.
    close_ignores_tombstone: bool,
    /// `cancel_removal` loads the Environment with `scope::environment` instead of
    /// `scope::lock`, and `stop` skips `scope::lock_id` on each member.
    cancel_locks_no_environment: bool,
    /// `finish` deletes the target once it is off the Servers, as before Trash: no
    /// `deletes_at > now` check, and `mark::finish` without its deadline condition.
    finish_ignores_deadline: bool,
    /// `mark::trash` saves `trashed` whatever state the row holds.
    trash_saves_unconditionally: bool,
    /// `cancel_removal` restores without its `deletes_at <= now` refusal.
    restore_ignores_deadline: bool,
}

#[derive(Clone, Copy, Debug)]
struct RemovalMarks {
    backend: Backend,
    finishers: Finishers,
    /// The removal keeps its target in Trash: Cloud sent `Trusted.trash`, so the mark
    /// has a `deletes_at`, and Delete now runs beside the others.
    trash: bool,
    broken: Broken,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Action {
    /// `Actor` runs its next statement, `Step`.
    Step(Actor, Step),
    /// The runner records the removal Deployment's end with this status.
    Record(Removal),
    /// The clock moves past the mark's `Kept` deadline.
    Expire,
    /// On SQLite, `Actor`'s transaction runs whole.
    Whole(Actor),
}

impl RemovalMarks {
    fn program(&self, actor: Actor) -> &'static [Step] {
        match actor {
            Actor::Sweep => SWEEP,
            Actor::Close => CLOSE,
            Actor::Cancel if self.broken.cancel_locks_no_environment => CANCEL_UNLOCKED,
            Actor::Cancel => CANCEL,
            Actor::DeleteNow => DELETE_NOW,
        }
    }

    fn runs(&self, actor: Actor) -> bool {
        self.finishers.runs(actor) && (actor != Actor::DeleteNow || self.trash)
    }

    fn next_step(&self, state: &State, actor: Actor) -> Option<Step> {
        let tx = state.tx(actor);
        if tx.over() {
            return None;
        }
        self.program(actor).get(tx.next).copied()
    }

    /// The statuses `deployment::record` may end the removal with now. It takes the
    /// Project lock first, then the Deployment, which only a removal still running
    /// or cancelling has to record. `record` picks `Applied` when the run succeeded,
    /// or went live and its cancel stopped it cleanly, and `Failed` otherwise, and `end` turns only `(Cancelling, Failed)` into
    /// `Cancelled`, when the run never went live (deployment/record.rs). One that went
    /// live ends `Failed`, which leaves the Environment on the Servers just as
    /// `Cancelled` does, so the model folds it into `Cancelled`. A running removal
    /// that fails is out of bounds: it leaves the Environment on the Servers, and no
    /// finisher gets past `CheckServers`.
    fn records(state: &State) -> &'static [Removal] {
        if state.recorded.is_some() || !state.environment || state.held.project.is_some() {
            return &[];
        }
        match state.removal {
            Removal::Running => &[Removal::Applied],
            Removal::Cancelling => &[Removal::Applied, Removal::Cancelled],
            Removal::Applied | Removal::Cancelled => &[],
        }
    }

    fn record(state: &mut State, ended: Removal) {
        state.recorded = Some(state.removal);
        state.removal = ended;
    }

    /// `actor` runs the step at its program counter, which `admits` already allowed.
    fn step(&self, state: &mut State, actor: Actor) {
        let Some(step) = self.next_step(state, actor) else {
            return;
        };
        let advance = |state: &mut State| state.tx_mut(actor).next += 1;
        match step {
            Step::ReadLive => {
                if state.mark.unfinished() {
                    state.tx_mut(actor).copy = Some((state.mark, state.deadline));
                    advance(state);
                } else {
                    state.end(actor, Outcome::Empty);
                }
            }
            Step::LockProject => {
                state.held.project = Some(actor);
                advance(state);
            }
            Step::LockEnvironment => {
                state.held.environment = Some(actor);
                advance(state);
            }
            Step::LoadEnvironment => {
                if state.environment {
                    advance(state);
                } else {
                    state.end(actor, Outcome::Failed);
                }
            }
            Step::ReadMark => {
                let goes_on = match (actor, state.mark) {
                    (Actor::Close, MarkState::Removing)
                    | (Actor::Cancel, MarkState::Removing | MarkState::Trashed)
                    | (Actor::DeleteNow, MarkState::Trashed) => true,
                    (Actor::Close, MarkState::Cancelled) => self.broken.close_ignores_tombstone,
                    (Actor::Sweep, _)
                    | (Actor::Close, MarkState::Trashed | MarkState::Removed)
                    | (Actor::Cancel, MarkState::Cancelled | MarkState::Removed)
                    | (
                        Actor::DeleteNow,
                        MarkState::Removing | MarkState::Cancelled | MarkState::Removed,
                    ) => false,
                };
                if goes_on {
                    state.tx_mut(actor).copy = Some((state.mark, state.deadline));
                    advance(state);
                } else {
                    // `close` returns Ok; `cancel_removal` answers "isn't being removed",
                    // and `delete_now` "isn't in Trash" or "still coming off your servers".
                    let outcome = if actor == Actor::Close {
                        Outcome::Empty
                    } else {
                        Outcome::Failed
                    };
                    state.end(actor, outcome);
                }
            }
            Step::CheckDeadline => {
                let deadline = state.tx(actor).copy.and_then(|(_, deadline)| deadline);
                let up = deadline.is_some() && !kept(deadline, state.late);
                if up && !self.broken.restore_ignores_deadline {
                    state.end(actor, Outcome::Failed);
                } else {
                    state.tx_mut(actor).late = up;
                    advance(state);
                }
            }
            Step::SaveExpired => {
                state.held.mark = Some(actor);
                let moved = state.mark.unfinished();
                let tx = state.tx_mut(actor);
                if moved {
                    tx.deadline = Some(Deadline::Now);
                }
                tx.copy = tx.copy.map(|(mark, _)| (mark, Some(Deadline::Now)));
                advance(state);
            }
            Step::Decide => {
                let late = state.late;
                let ignores = self.broken.finish_ignores_deadline;
                let tx = state.tx_mut(actor);
                let (mark, deadline) = tx.copy.unwrap_or((MarkState::Removing, None));
                if ignores || !kept(deadline, late) {
                    advance(state);
                } else if mark == MarkState::Removing {
                    tx.trashing = true;
                    advance(state);
                } else {
                    state.end(actor, Outcome::Empty);
                }
            }
            Step::CheckServers => {
                if state.removal.off_the_servers() {
                    advance(state);
                } else {
                    state.end(actor, Outcome::Empty);
                }
            }
            Step::SaveRemoved => {
                state.held.mark = Some(actor);
                let broken = self.broken;
                let tx = state.tx(actor);
                let mark = tx.mark.unwrap_or(state.mark);
                let deadline = tx.deadline.or(state.deadline);
                let (moves, to) = if tx.trashing {
                    let moves = mark == MarkState::Removing || broken.trash_saves_unconditionally;
                    (moves, MarkState::Trashed)
                } else {
                    let due = broken.finish_ignores_deadline || !kept(deadline, state.late);
                    let moves = (mark.unfinished() && due) || broken.finish_saves_unconditionally;
                    (moves, MarkState::Removed)
                };
                let tx = state.tx_mut(actor);
                if moves {
                    tx.mark = Some(to);
                } else {
                    tx.moved_nothing = true;
                }
                advance(state);
            }
            Step::Purge => {
                let unconditional = self.broken.finish_saves_unconditionally;
                let tx = state.tx_mut(actor);
                tx.purge = !tx.trashing && (unconditional || tx.mark == Some(MarkState::Removed));
                advance(state);
            }
            Step::CancelRemoval => {
                let cancelling = match state.removal {
                    Removal::Running => Some(Removal::Cancelling),
                    Removal::Cancelling | Removal::Applied | Removal::Cancelled => None,
                };
                state.tx_mut(actor).removal = cancelling;
                advance(state);
            }
            Step::SaveCancelled => {
                state.held.mark = Some(actor);
                state.tx_mut(actor).mark = Some(MarkState::Cancelled);
                advance(state);
            }
            Step::Commit => {
                let tx = state.tx(actor);
                if let Some(mark) = tx.mark {
                    state.mark = mark;
                }
                if tx.purge {
                    state.environment = false;
                }
                if let Some(removal) = tx.removal {
                    state.removal = removal;
                }
                if let Some(deadline) = tx.deadline {
                    state.deadline = Some(deadline);
                }
                let wrote =
                    tx.mark.is_some() || tx.purge || tx.removal.is_some() || tx.deadline.is_some();
                let outcome = if wrote {
                    Outcome::Committed
                } else {
                    Outcome::Empty
                };
                state.end(actor, outcome);
                if actor == Actor::Cancel && tx.mark == Some(MarkState::Cancelled) {
                    state.cancelled = true;
                    state.restored = tx.copy.is_some_and(|(mark, _)| mark == MarkState::Trashed);
                    state.restored_late = tx.late;
                }
                if actor == Actor::DeleteNow && tx.purge {
                    state.deleted_now = true;
                }
            }
        }
    }

    fn at_rest(&self, state: &State) -> bool {
        let mut actions = Vec::new();
        self.actions(state, &mut actions);
        actions.is_empty()
    }
}

impl Model for RemovalMarks {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        let mut starts = vec![
            (MarkState::Removing, Removal::Running),
            (MarkState::Removing, Removal::Applied),
        ];
        if self.trash {
            starts.push((MarkState::Trashed, Removal::Applied));
        }
        starts
            .into_iter()
            .map(|(mark, removal)| State {
                mark,
                environment: true,
                removal,
                deadline: self.trash.then_some(Deadline::Kept),
                late: false,
                held: Held::default(),
                sweep: Tx::START,
                close: Tx::START,
                cancel: Tx::START,
                delete_now: Tx::START,
                recorded: None,
                cancelled: false,
                restored: false,
                restored_late: false,
                deleted_now: false,
            })
            .collect()
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        for ended in Self::records(state) {
            actions.push(Action::Record(*ended));
        }
        if self.trash && !state.late {
            actions.push(Action::Expire);
        }
        for actor in Actor::ALL.into_iter().filter(|actor| self.runs(*actor)) {
            let Some(step) = self.next_step(state, actor) else {
                continue;
            };
            match self.backend {
                Backend::Postgres if state.admits(actor, step) => {
                    actions.push(Action::Step(actor, step));
                }
                Backend::Postgres => {}
                Backend::Sqlite if state.tx(actor).next == 0 => {
                    actions.push(Action::Whole(actor));
                }
                Backend::Sqlite => {}
            }
        }
    }

    fn next_state(&self, last: &State, action: Action) -> Option<State> {
        let mut state = last.clone();
        match action {
            Action::Step(actor, _) => self.step(&mut state, actor),
            Action::Record(ended) => Self::record(&mut state, ended),
            Action::Expire => state.late = true,
            Action::Whole(actor) => {
                while !state.tx(actor).over() {
                    self.step(&mut state, actor);
                }
            }
        }
        Some(state)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        let mut properties = vec![
            Property::always(CANCEL_KEPT, |_, state: &State| {
                !state.cancelled || (state.mark == MarkState::Cancelled && state.environment)
            }),
            Property::always(TRASH_KEEPS, |_, state: &State| {
                state.environment || !kept(state.deadline, state.late)
            }),
            Property::always(RESTORE_IN_TIME, |_, state: &State| !state.restored_late),
            Property::always(EVERY_TX_ENDS, |model: &Self, state: &State| {
                !model.at_rest(state)
                    || Actor::ALL
                        .into_iter()
                        .filter(|actor| model.runs(*actor))
                        .all(|actor| state.tx(actor).over())
            }),
            Property::sometimes("a cancel returns success", |_, state: &State| {
                state.cancelled
            }),
            Property::sometimes(
                "a cancel stops the removal Deployment still running",
                |_, state: &State| {
                    state.cancelled
                        && matches!(state.removal, Removal::Cancelling | Removal::Cancelled)
                },
            ),
            Property::sometimes(
                "a cancel returns success while the removal applied on the Servers",
                |_, state: &State| {
                    state.cancelled
                        && state.recorded == Some(Removal::Cancelling)
                        && state.removal == Removal::Applied
                },
            ),
            Property::sometimes(
                "a cancel fails because the Environment is already purged",
                |_, state: &State| {
                    state.cancel.outcome == Some(Outcome::Failed) && !state.environment
                },
            ),
        ];
        if self.finishers.runs(Actor::Sweep) {
            properties.extend([
                Property::sometimes(
                    "the sweep finishes the removal and purges its Environment",
                    |_, state: &State| state.sweep.committed() && !state.environment,
                ),
                Property::sometimes(
                    "the sweep finds no live mark after a cancel committed",
                    |_, state: &State| {
                        state.cancelled
                            && state.sweep.outcome == Some(Outcome::Empty)
                            && state.mark == MarkState::Cancelled
                    },
                ),
            ]);
        }
        if self.finishers.runs(Actor::Close) {
            properties.push(Property::sometimes(
                "a close finishes the removal and purges its Environment",
                |_, state: &State| state.close.committed() && !state.environment,
            ));
            if !self.broken.close_ignores_tombstone {
                properties.push(Property::sometimes(
                    "a close returns on the tombstone",
                    |_, state: &State| {
                        state.close.outcome == Some(Outcome::Empty)
                            && state.mark == MarkState::Cancelled
                    },
                ));
            }
        }
        if self.backend == Backend::Postgres
            && !self.broken.finish_saves_unconditionally
            && self.finishers.runs(Actor::Sweep)
        {
            properties.push(Property::sometimes(
                "the sweep's save finds the mark no longer removing and purges nothing",
                |_, state: &State| state.sweep.moved_nothing && state.environment,
            ));
        }
        if self.trash {
            properties.extend([
                Property::sometimes(
                    "a removal goes to Trash once off the Servers",
                    |_, state: &State| state.mark == MarkState::Trashed && state.environment,
                ),
                Property::sometimes("a restore brings it back from Trash", |_, state: &State| {
                    state.restored
                }),
                Property::sometimes(
                    "a restore is refused once its time in Trash is up",
                    |_, state: &State| {
                        state.cancel.outcome == Some(Outcome::Failed)
                            && state.environment
                            && state.late
                            && state.mark == MarkState::Trashed
                    },
                ),
                Property::sometimes(
                    "Delete now deletes it from Trash for good",
                    |_, state: &State| state.deleted_now && !state.environment,
                ),
                Property::sometimes(
                    "Delete now is refused after a restore",
                    |_, state: &State| {
                        state.restored && state.delete_now.outcome == Some(Outcome::Failed)
                    },
                ),
            ]);
            if self.finishers.runs(Actor::Sweep) {
                properties.extend([
                    Property::sometimes(
                        "the sweep keeps a target whose time in Trash isn't up",
                        |_, state: &State| {
                            state.sweep.over()
                                && state.mark == MarkState::Trashed
                                && state.environment
                                && !state.late
                        },
                    ),
                    Property::sometimes(
                        "the sweep purges a target once its time in Trash is up",
                        |_, state: &State| {
                            state.sweep.committed()
                                && !state.environment
                                && state.deadline == Some(Deadline::Kept)
                        },
                    ),
                ]);
            }
        }
        properties
    }
}

const CANCEL_KEPT: &str = "a cancel that returned success keeps its Environment";
const TRASH_KEEPS: &str = "Trash keeps its target until its time is up or Delete now";
const RESTORE_IN_TIME: &str = "a restore returns success only while its time in Trash isn't up";
const EVERY_TX_ENDS: &str = "every transaction ends";

/// `path` under `model` in the code's words: each statement, and the committed rows
/// and held locks once it ran.
fn story(model: &RemovalMarks, path: stateright::Path<State, Action>) -> String {
    let mut story = String::new();
    // Stateright pairs each state with the action taken from it; the row lists the
    // action that led to the state instead, so the last row shows the broken state.
    let mut led_by = None;
    // The committed removal Deployment before the step that led here.
    let mut before = None;
    for (n, (state, action)) in path.into_vec().into_iter().enumerate() {
        let what = match led_by {
            None => "start".to_owned(),
            Some(Action::Record(ended)) => format!(
                "runner: deployment::record ends the removal Deployment {ended:?} under the Project lock"
            ),
            Some(Action::Expire) => "clock: the time in Trash runs out".to_owned(),
            Some(Action::Whole(actor)) => format!("{actor:?}: the whole transaction, serialized"),
            Some(Action::Step(actor, step)) => {
                let trashing = state.tx(actor).trashing;
                format!(
                    "{actor:?}: {}",
                    reads_as(model, (actor, step), before, trashing)
                )
            }
        };
        led_by = action;
        before = Some(state.removal);
        let held =
            |holder: Option<Actor>| holder.map_or_else(|| "free".to_owned(), |h| format!("{h:?}"));
        let _ = writeln!(
            story,
            "{n:2}. {what}\n    mark={:?} deletes_at={:?} late={} environment={} removal={:?} held: project={} environment={} mark={} cancelled={}",
            state.mark,
            state.deadline,
            state.late,
            if state.environment {
                "present"
            } else {
                "purged"
            },
            state.removal,
            held(state.held.project),
            held(state.held.environment),
            held(state.held.mark),
            state.cancelled,
        );
    }
    story
}

/// `step` as `actor` runs it under `model`, with `removal` the committed removal
/// Deployment it saw.
fn reads_as(
    model: &RemovalMarks,
    (actor, step): (Actor, Step),
    removal: Option<Removal>,
    trashing: bool,
) -> &'static str {
    let broken = model.broken;
    match step {
        Step::ReadLive => {
            "mark::unfinished reads every `removing` or `trashed` mark, under no lock (removal/due.rs sweep)"
        }
        Step::LockProject => {
            "scope::lock_project updates the Project row (removal::cancel_removal, removal::delete_now)"
        }
        Step::LockEnvironment => {
            "scope::lock_all updates the Environment row, waiting for its holder"
        }
        Step::LoadEnvironment => match actor {
            Actor::Sweep | Actor::Close => {
                "scope::lock_id loads the Environment with owned after the lock, or the write fails"
            }
            Actor::Cancel if broken.cancel_locks_no_environment => {
                "scope::environment loads the Environment, unlocked, or the write fails"
            }
            Actor::Cancel | Actor::DeleteNow => {
                "scope::lock loads the Environment with load after the lock, or the write fails"
            }
        },
        Step::CheckDeadline if broken.restore_ignores_deadline => {
            "cancel_removal restores whatever its deletes_at reads (removal/mod.rs, under Broken)"
        }
        Step::CheckDeadline => {
            "cancel_removal refuses once the mark's deletes_at <= now: deleted for good (removal/mod.rs)"
        }
        Step::SaveExpired => {
            "mark::expire sets deletes_at = now on an unfinished mark (removal/mod.rs delete_now)"
        }
        Step::Decide if broken.finish_ignores_deadline => {
            "finish goes on to delete whatever deletes_at reads (removal/due.rs, under Broken)"
        }
        Step::Decide => {
            "finish compares its copy's deletes_at with now: kept, a `removing` copy goes to mark::trash and any other returns (removal/due.rs)"
        }
        Step::ReadMark => "mark::of reads the mark under the locks (removal/mark.rs)",
        Step::CheckServers => {
            "finish asks on_servers whether anything of the Environment may still run (removal/due.rs)"
        }
        Step::SaveRemoved if trashing && broken.trash_saves_unconditionally => {
            "mark::trash saves `trashed` whatever the row now holds (removal/mark.rs, under Broken)"
        }
        Step::SaveRemoved if trashing => {
            "mark::trash moves the mark to `trashed` only from `removing` (removal/mark.rs)"
        }
        Step::SaveRemoved if broken.finish_saves_unconditionally => {
            "finish saves the mark it read as `removed`, whatever the row now holds (removal/due.rs, mark::save's upsert, under Broken)"
        }
        Step::SaveRemoved => {
            "finish moves the mark to `removed` only from `removing` or `trashed` and once deletes_at <= now (removal/due.rs, mark::finish's conditional UPDATE)"
        }
        Step::Purge if trashing => {
            "finish returns after mark::trash, purging nothing (removal/due.rs)"
        }
        Step::Purge if broken.finish_saves_unconditionally => {
            "finish purges the Environment (removal/due.rs, scope::purge, under Broken)"
        }
        Step::Purge => {
            "finish purges the Environment if its UPDATE moved the mark (removal/due.rs, scope::purge)"
        }
        Step::CancelRemoval => match removal {
            Some(Removal::Running) => {
                "stop finds the removal Deployment in flight and cancels it (removal/mod.rs)"
            }
            _ => "stop finds no removal Deployment it can cancel (removal/mod.rs)",
        },
        Step::SaveCancelled => "stop saves the mark as `cancelled` (removal/mod.rs, mark::save)",
        Step::Commit => "COMMIT: every row it updated is released",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::{check, discoveries};

    fn as_is(finishers: Finishers) -> RemovalMarks {
        RemovalMarks {
            backend: Backend::Postgres,
            finishers,
            trash: false,
            broken: Broken::default(),
        }
    }

    fn trashing(finishers: Finishers) -> RemovalMarks {
        RemovalMarks {
            trash: true,
            ..as_is(finishers)
        }
    }

    /// A path on which `property` fails under `model`, printed as a story.
    fn breaks(model: RemovalMarks, property: &'static str) -> State {
        let checker = discoveries(model, &[property]);
        let path = checker.assert_any_discovery(property);
        let last = path.last_state().clone();
        println!("{property} fails under {model:?}:\n{}", story(&model, path));
        last
    }

    /// The finding, now kept out. With `finish` saving `removed` whatever the row
    /// holds, as it did before `mark::finish`, the sweep reads the mark before the
    /// cancel commits and takes the member lock after it, then saves its stale copy as
    /// `removed` and purges the Environment the cancel just kept.
    #[test]
    fn finish_needs_its_conditional_save() {
        let last = breaks(
            RemovalMarks {
                broken: Broken {
                    finish_saves_unconditionally: true,
                    ..Broken::default()
                },
                ..as_is(Finishers::Sweep)
            },
            CANCEL_KEPT,
        );
        assert!(last.cancelled, "the cancel returned success");
        assert_eq!(last.mark, MarkState::Removed);
        assert!(!last.environment, "the Environment is purged");
    }

    /// `close` reads the mark under the member lock, after any cancel that holds it
    /// committed, so a close alone never undoes a cancel.
    #[test]
    fn a_close_reads_the_mark_under_the_member_lock_and_keeps_a_cancel() {
        let checker = check(as_is(Finishers::Close));
        println!("close, as is: {} states", checker.unique_state_count());
        checker.assert_properties();
    }

    /// SQLite runs each write transaction whole, so the sweep sees the cancel or the
    /// cancel sees the purge; the code as it is holds there.
    #[test]
    fn sqlite_runs_each_transaction_whole_and_keeps_a_cancel() {
        let checker = check(RemovalMarks {
            backend: Backend::Sqlite,
            ..as_is(Finishers::Both)
        });
        println!("sqlite, as is: {} states", checker.unique_state_count());
        checker.assert_properties();
    }

    /// `finish` moves the row to `removed` only from `removing`, and purges only
    /// when a row moved. Every property holds with the sweep, a close, the cancel
    /// and the runner interleaved, and every `sometimes` is reached: a cancel
    /// commits, a removal finishes and purges, and the sweep and the cancel land in
    /// both orders.
    #[test]
    fn a_conditional_save_in_finish_keeps_a_committed_cancel() {
        let checker = check(as_is(Finishers::Both));
        println!("postgres, as is: {} states", checker.unique_state_count());
        checker.assert_properties();
    }

    /// Without the `Cancelled` early return in `close()`, a pull-request close after
    /// a cancel settles the tombstone as if it were live. `mark::finish` then moves
    /// nothing, so the check shows its worth for this property only with `finish`
    /// saving unconditionally too: the close then purges the Environment. With the
    /// check in place, that save alone keeps every property, so the pair is what
    /// breaks it.
    #[test]
    fn close_needs_its_tombstone_check() {
        let unconditional = Broken {
            finish_saves_unconditionally: true,
            ..Broken::default()
        };
        let checker = check(RemovalMarks {
            broken: unconditional,
            ..as_is(Finishers::Close)
        });
        println!(
            "close, unconditional save: {} states",
            checker.unique_state_count()
        );
        checker.assert_properties();

        let last = breaks(
            RemovalMarks {
                broken: Broken {
                    close_ignores_tombstone: true,
                    ..unconditional
                },
                ..as_is(Finishers::Close)
            },
            CANCEL_KEPT,
        );
        assert!(last.cancelled);
        assert!(!last.environment);
    }

    /// Without the Environment lock in `cancel_removal` and `stop`, the cancel reads
    /// a live mark while the sweep is purging, waits for the sweep at the mark row,
    /// and commits `cancelled` over an Environment that is already gone. The fix to
    /// `finish` does not cover this: the guard is the lock.
    #[test]
    fn cancel_needs_the_environment_lock() {
        let last = breaks(
            RemovalMarks {
                broken: Broken {
                    cancel_locks_no_environment: true,
                    ..Broken::default()
                },
                ..as_is(Finishers::Sweep)
            },
            CANCEL_KEPT,
        );
        assert!(last.cancelled);
        assert!(!last.environment);
    }

    /// With Trash, the sweep, a close, a restore, Delete now, the runner and the
    /// clock interleaved: a removal goes to Trash once off the Servers, stays there
    /// until its time is up or Delete now, a restore that returned success keeps it,
    /// and every `sometimes` is reached, the sweep keeping and purging included.
    #[test]
    fn trash_keeps_its_target_until_its_time_is_up_and_a_restore_keeps_it() {
        let checker = check(trashing(Finishers::Both));
        println!("postgres, trash: {} states", checker.unique_state_count());
        checker.assert_properties();
    }

    #[test]
    fn sqlite_runs_each_transaction_whole_and_keeps_trash() {
        let checker = check(RemovalMarks {
            backend: Backend::Sqlite,
            ..trashing(Finishers::Both)
        });
        println!("sqlite, trash: {} states", checker.unique_state_count());
        checker.assert_properties();
    }

    /// Without the deadline in `finish`, the sweep deletes a target off the Servers
    /// while Trash should still keep it.
    #[test]
    fn finish_needs_its_deadline() {
        let last = breaks(
            RemovalMarks {
                broken: Broken {
                    finish_ignores_deadline: true,
                    ..Broken::default()
                },
                ..trashing(Finishers::Sweep)
            },
            TRASH_KEEPS,
        );
        assert!(!last.environment);
        assert!(!last.late);
    }

    /// Without `WHERE state = 'removing'` in `mark::trash`, a sweep that read the mark
    /// before a cancel committed saves its stale copy as `trashed` over the tombstone,
    /// and the Environment the person kept goes back to Trash.
    #[test]
    fn trash_needs_its_conditional_save() {
        let last = breaks(
            RemovalMarks {
                broken: Broken {
                    trash_saves_unconditionally: true,
                    ..Broken::default()
                },
                ..trashing(Finishers::Sweep)
            },
            CANCEL_KEPT,
        );
        assert!(last.cancelled);
        assert_eq!(last.mark, MarkState::Trashed);
    }

    /// Without its deadline check, a restore reports a target back that the next
    /// sweep was entitled to have deleted for good.
    #[test]
    fn restore_needs_its_deadline_check() {
        let last = breaks(
            RemovalMarks {
                broken: Broken {
                    restore_ignores_deadline: true,
                    ..Broken::default()
                },
                ..trashing(Finishers::Sweep)
            },
            RESTORE_IN_TIME,
        );
        assert!(last.restored_late);
    }
}
