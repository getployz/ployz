//! One joiner X and the entry Machine that admits it, and the record the entry keeps of
//! the one answer each join approval gives.
//!
//! The entry's record is `consumption.db` (`ConsumptionLog`, local_machine/consumption.rs):
//! the clock floor, the stored answer to X's join and X's draft, each step one SQLite
//! transaction that a crash keeps whole or not at all. Requests in flight are lost in a
//! crash. X waits for key K: approval A is signed by another key, so X refuses A's answer
//! and a person may approve again with B, signed by K. A's window closes before B's.
//!
//! The actors, each step one transaction or one read of the code it copies:
//!
//! - Approve (`LocalMachine::approve_join`, join_approval.rs): `verify_join` on the floored
//!   clock, `require_replaceable` when an answer is stored, then
//!   `ConsumptionLog::approve_join`, which keeps the approval and the floor.
//! - Register, in two steps (`publish_assignment`, register.rs). Admit:
//!   `give_way_to_a_fresh_approval` (`release_join` drops an answer under another approval
//!   than the one the draft holds), then `enter_join`, which replays a stored answer
//!   (`redraft_refused_join` offers X's join again when it was answered under A), or
//!   `admit_join`, which verifies the draft's approval or drafts the join. Consume:
//!   `ConsumptionLog::consume_join`, which refuses a stored answer, keeps the floor, checks
//!   the window and records the answer and the draft's update together; then the reply.
//! - Share with an approval, in the same two steps (`share_sealing_key`, sealing.rs), which
//!   asks for X's row, so it runs only once that row is out.
//! - Confirm (`replay_join` with a confirmation): X confirms only an answer under B; the
//!   row goes out and `settle_join` drops the draft.
//! - X's row arriving from another entry that admitted it without a Sealing Key, so X asks
//!   this one to share it.
//! - The clock moving on, turned back once, and a crash.
//!
//! Every window decision calls `ployz_core::authority::validity::verify`. A check that
//! refuses keeps the floor; a check that passes leaves it to the step that uses it.
//!
//! The properties: an approval answers once, and again only once a fresh approval released
//! its answer (a resend of a released approval may answer X again, which gives X nothing
//! it didn't hold); no answer is minted while another one stands
//! unreleased; every answer handed out is on record or was released for a fresh approval;
//! a confirmed answer is never released; no approval passes after the floored clock saw
//! its window close; and the record never holds an answer beside a draft still approved
//! with it.
//!
//! Out of scope: a second entry Machine (each keeps its own record), the signature and
//! bootstrap checks (the authority tests cover them), and Members removed.

use std::fmt::Write as _;

use ployz_core::authority::{Timestamp, validity};
use stateright::{Model, Property};

use crate::harness::Variant;

/// The wall clock's minutes, as indices: 0 opens both windows, 9 closes A's and 14 B's,
/// each past the two minutes of skew `validity::verify` allows.
const MINUTES: [u64; 3] = [0, 9, 14];

fn time(minute: u64) -> Timestamp {
    Timestamp::from_millis(1_800_000_000_000 + minute * 60_000).expect("a safe time")
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, PartialOrd, Ord)]
enum Approval {
    /// Signed by a key X doesn't wait for.
    A,
    /// Signed by K.
    B,
}

impl Approval {
    const fn expires(self) -> u64 {
        match self {
            Self::A => 5,
            Self::B => 10,
        }
    }

    /// `validity::verify` at clock index `at`.
    fn open_at(self, at: usize) -> bool {
        let now = *MINUTES.get(at).expect("a minute");
        validity::verify(time(0), time(self.expires()), time(now)).is_ok()
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Answer {
    Register,
    Share,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Draft {
    None,
    Unapproved,
    Approved(Approval),
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Flight {
    Idle,
    /// Entered fresh and verified; the consume is next.
    Admitted(Approval),
    /// [`Mutation::TwoFiles`]: the answer is recorded, the draft's update is next.
    Recorded(Approval),
    /// [`Mutation::ReplyBeforeRecord`]: the answer went out, the record is next.
    Replied(Approval),
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct State {
    clock: usize,
    rolled_back: bool,
    /// Persisted: the highest clock index the record kept.
    floor: Option<usize>,
    /// Persisted: the stored answer.
    join: Option<(Approval, Answer)>,
    /// Persisted: X's draft, which waits for K.
    draft: Draft,
    /// X's row is out.
    confirmed: bool,
    /// Ghost: the answer X confirmed here.
    confirmed_answer: Option<(Approval, Answer)>,
    register: Flight,
    share: Flight,
    crashed: bool,
    /// Ghost: every fresh answer handed out, in order.
    minted: Vec<(Approval, Answer)>,
    /// Ghost: approvals whose answer `release_join` dropped.
    released: Vec<Approval>,
    /// Ghost: a check refused each approval's window on the floored clock.
    seen_closed: [bool; 2],
    /// Ghost: an approval passed a check after one saw its window closed.
    reopened: bool,
    /// Ghost: an answer was minted while an earlier one stood unreleased.
    minted_over: bool,
    /// Ghost: an approval answered again with no release of its answer between.
    answered_twice: bool,
    /// Ghost: a resend was answered from the record.
    replayed: bool,
}

impl State {
    fn floored(&self) -> usize {
        self.floor.map_or(self.clock, |floor| floor.max(self.clock))
    }

    fn keep_floor(&mut self, at: usize) {
        self.floor = Some(self.floor.map_or(at, |floor| floor.max(at)));
    }

    /// A window check on the floored clock: a refusal keeps the floor unless `keeps` is
    /// false.
    fn check(&mut self, approval: Approval, keeps: bool) -> bool {
        let at = self.floored();
        if approval.open_at(at) {
            if *self.seen_closed.get(approval as usize).expect("a slot") {
                self.reopened = true;
            }
            return true;
        }
        *self.seen_closed.get_mut(approval as usize).expect("a slot") = true;
        if keeps {
            self.keep_floor(at);
        }
        false
    }

    fn mint(&mut self, approval: Approval, answer: Answer) {
        if self
            .minted
            .iter()
            .any(|(earlier, _)| !self.released.contains(earlier))
        {
            self.minted_over = true;
        }
        let minted = self
            .minted
            .iter()
            .filter(|(earlier, _)| *earlier == approval)
            .count();
        let released = self
            .released
            .iter()
            .filter(|earlier| **earlier == approval)
            .count();
        if minted > released {
            self.answered_twice = true;
        }
        self.minted.push((approval, answer));
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Action {
    Approve(Approval),
    RegisterAdmit,
    RegisterConsume,
    /// The second step of [`Mutation::TwoFiles`] or [`Mutation::ReplyBeforeRecord`].
    RegisterFinish,
    ShareAdmit(Approval),
    ShareConsume,
    ShareFinish,
    Confirm,
    RowArrives,
    Tick,
    RollBack,
    Crash,
}

/// One change to the code as it ships, each a guard this model shows is needed.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Mutation {
    /// The answer and the draft live in two files: the answer is written, then the draft.
    TwoFiles,
    /// The answer goes out before it is recorded.
    ReplyBeforeRecord,
    /// A check that refuses doesn't keep the floor.
    NoFloorOnRefusal,
    /// `consume_join` writes over a stored answer instead of refusing.
    ConsumeOverwrites,
}

const ONE_ANSWER: &str = "an approval answers once until a fresh one releases it";
const ONE_LIVE: &str = "no answer is minted while another stands";
const DURABLE: &str = "every answer handed out is on record or released";
const CONFIRMED_KEPT: &str = "a confirmed answer is never released";
const NO_REOPEN: &str = "no approval passes after its window was seen closed";
const DRAFT_AGREES: &str = "no answer sits beside a draft still approved with it";

#[derive(Clone, Copy, Debug)]
struct JoinConsumption {
    variant: Variant<Mutation>,
}

impl JoinConsumption {
    fn has(self, mutation: Mutation) -> bool {
        self.variant.proposal() == Some(mutation)
    }

    fn keeps(self) -> bool {
        !self.has(Mutation::NoFloorOnRefusal)
    }

    /// `consume_join` for `approval`: whether it recorded the answer.
    fn consume(self, state: &mut State, approval: Approval, answer: Answer) -> bool {
        if state.join.is_some() && !self.has(Mutation::ConsumeOverwrites) {
            return false;
        }
        let at = state.floored();
        state.keep_floor(at);
        if !state.check(approval, self.keeps()) {
            return false;
        }
        state.join = Some((approval, answer));
        if !self.has(Mutation::TwoFiles) {
            update_draft(state);
        }
        true
    }

    /// The first step of a Register or a Share whose consume passed.
    fn consumed(self, state: &mut State, approval: Approval, answer: Answer) -> Flight {
        if self.has(Mutation::ReplyBeforeRecord) {
            state.mint(approval, answer);
            return Flight::Replied(approval);
        }
        if !self.consume(state, approval, answer) {
            return Flight::Idle;
        }
        if self.has(Mutation::TwoFiles) {
            return Flight::Recorded(approval);
        }
        state.mint(approval, answer);
        Flight::Idle
    }

    fn finish(self, state: &mut State, flight: Flight, answer: Answer) {
        match flight {
            Flight::Recorded(approval) => {
                update_draft(state);
                state.mint(approval, answer);
            }
            Flight::Replied(approval) => {
                self.consume(state, approval, answer);
            }
            Flight::Idle | Flight::Admitted(_) => {}
        }
    }
}

/// X named the key it waits for, so it keeps its draft, unapproved, until it confirms.
fn update_draft(state: &mut State) {
    if state.draft != Draft::None {
        state.draft = Draft::Unapproved;
    }
}

impl Model for JoinConsumption {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        vec![State {
            clock: 0,
            rolled_back: false,
            floor: None,
            join: None,
            draft: Draft::None,
            confirmed: false,
            confirmed_answer: None,
            register: Flight::Idle,
            share: Flight::Idle,
            crashed: false,
            minted: Vec::new(),
            released: Vec::new(),
            seen_closed: [false; 2],
            reopened: false,
            minted_over: false,
            answered_twice: false,
            replayed: false,
        }]
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        if state.minted.len() > 2 {
            return;
        }
        for approval in [Approval::A, Approval::B] {
            if state.draft != Draft::None && state.draft != Draft::Approved(approval) {
                actions.push(Action::Approve(approval));
            }
            if state.share == Flight::Idle && state.confirmed {
                actions.push(Action::ShareAdmit(approval));
            }
        }
        match state.register {
            Flight::Idle => actions.push(Action::RegisterAdmit),
            Flight::Admitted(_) => actions.push(Action::RegisterConsume),
            Flight::Recorded(_) | Flight::Replied(_) => actions.push(Action::RegisterFinish),
        }
        match state.share {
            Flight::Idle => {}
            Flight::Admitted(_) => actions.push(Action::ShareConsume),
            Flight::Recorded(_) | Flight::Replied(_) => actions.push(Action::ShareFinish),
        }
        if state.join == Some((Approval::B, Answer::Register)) && !state.confirmed {
            actions.push(Action::Confirm);
        }
        if !state.confirmed && state.join.is_none() {
            actions.push(Action::RowArrives);
        }
        if state.clock + 1 < MINUTES.len() {
            actions.push(Action::Tick);
        }
        if !state.rolled_back && state.clock > 0 {
            actions.push(Action::RollBack);
        }
        if !state.crashed && (state.register != Flight::Idle || state.share != Flight::Idle) {
            actions.push(Action::Crash);
        }
    }

    fn next_state(&self, last: &State, action: Action) -> Option<State> {
        let mut state = last.clone();
        let keeps = self.keeps();
        match action {
            Action::Approve(approval) => {
                if !state.check(approval, keeps) {
                    return Some(state);
                }
                if let Some((stored, _)) = state.join
                    && !(stored == Approval::A && !state.confirmed && approval == Approval::B)
                {
                    return Some(state);
                }
                state.keep_floor(state.floored());
                state.draft = Draft::Approved(approval);
            }
            Action::RegisterAdmit => {
                if !state.confirmed
                    && let Draft::Approved(fresh) = state.draft
                    && state.check(fresh, keeps)
                    && let Some((stored, _)) = state.join
                    && stored != fresh
                {
                    state.join = None;
                    state.released.push(stored);
                }
                match state.join {
                    Some((stored, Answer::Register)) => {
                        state.replayed = true;
                        if !state.confirmed
                            && stored == Approval::A
                            && state.draft != Draft::Unapproved
                        {
                            state.draft = Draft::Unapproved;
                        }
                    }
                    Some((_, Answer::Share)) => {}
                    None => match state.draft {
                        Draft::Approved(approval) => {
                            if state.check(approval, keeps) {
                                state.register = Flight::Admitted(approval);
                            }
                        }
                        Draft::None | Draft::Unapproved => state.draft = Draft::Unapproved,
                    },
                }
            }
            Action::RegisterConsume => {
                let Flight::Admitted(approval) = state.register else {
                    return None;
                };
                state.register = self.consumed(&mut state, approval, Answer::Register);
            }
            Action::RegisterFinish => {
                let flight = std::mem::replace(&mut state.register, Flight::Idle);
                self.finish(&mut state, flight, Answer::Register);
            }
            Action::ShareAdmit(approval) => match state.join {
                Some(stored) if stored == (approval, Answer::Share) => state.replayed = true,
                Some(_) => {}
                None => {
                    if state.check(approval, keeps) {
                        state.share = Flight::Admitted(approval);
                    }
                }
            },
            Action::ShareConsume => {
                let Flight::Admitted(approval) = state.share else {
                    return None;
                };
                state.share = self.consumed(&mut state, approval, Answer::Share);
            }
            Action::ShareFinish => {
                let flight = std::mem::replace(&mut state.share, Flight::Idle);
                self.finish(&mut state, flight, Answer::Share);
            }
            Action::Confirm => {
                if !state.check(Approval::B, keeps) {
                    return Some(state);
                }
                state.confirmed = true;
                state.confirmed_answer = state.join;
                state.keep_floor(state.floored());
                state.draft = Draft::None;
            }
            Action::RowArrives => state.confirmed = true,
            Action::Tick => state.clock += 1,
            Action::RollBack => {
                state.clock = 0;
                state.rolled_back = true;
            }
            Action::Crash => {
                state.register = Flight::Idle;
                state.share = Flight::Idle;
                state.crashed = true;
            }
        }
        Some(state)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::always(ONE_ANSWER, |_, state: &State| !state.answered_twice),
            Property::always(ONE_LIVE, |_, state: &State| !state.minted_over),
            Property::always(DURABLE, |_, state: &State| {
                state.minted.iter().all(|(approval, answer)| {
                    state.join == Some((*approval, *answer)) || state.released.contains(approval)
                })
            }),
            Property::always(CONFIRMED_KEPT, |_, state: &State| {
                state
                    .confirmed_answer
                    .is_none_or(|confirmed| state.join == Some(confirmed))
            }),
            Property::always(NO_REOPEN, |_, state: &State| !state.reopened),
            Property::always(DRAFT_AGREES, |_, state: &State| {
                state
                    .join
                    .is_none_or(|(approval, _)| state.draft != Draft::Approved(approval))
            }),
            Property::sometimes(
                "an answer under A gives way to B and X confirms it",
                |_, state: &State| {
                    state.confirmed_answer.is_some() && state.released.contains(&Approval::A)
                },
            ),
            Property::sometimes(
                "a resend is answered from the record",
                |_, state: &State| state.replayed,
            ),
            Property::sometimes("a Share answers the join", |_, state: &State| {
                state
                    .minted
                    .iter()
                    .any(|(_, answer)| *answer == Answer::Share)
            }),
            Property::sometimes(
                "a check refuses after the clock was turned back",
                |_, state: &State| {
                    state.rolled_back && state.clock == 0 && state.seen_closed.contains(&true)
                },
            ),
        ]
    }
}

fn story(path: &[(State, Option<Action>)]) -> String {
    let mut story = String::new();
    let mut led_by: Option<Action> = None;
    for (n, (state, action)) in path.iter().enumerate() {
        let what = led_by.map_or_else(|| "start".to_owned(), reads_as);
        led_by = *action;
        let _ = writeln!(
            story,
            "{n:2}. {what}\n    minute={} floor={:?} join={:?} draft={:?} confirmed={} register={:?} share={:?} minted={:?} released={:?}",
            MINUTES.get(state.clock).expect("a minute"),
            state.floor.map(|at| MINUTES.get(at).expect("a minute")),
            state.join,
            state.draft,
            state.confirmed,
            state.register,
            state.share,
            state.minted,
            state.released,
        );
    }
    story
}

fn reads_as(action: Action) -> String {
    match action {
        Action::Approve(approval) => format!("approve_join with {approval:?}"),
        Action::RegisterAdmit => "Register: give way, enter, admit or draft".to_owned(),
        Action::RegisterConsume => "Register: consume_join, then the reply".to_owned(),
        Action::RegisterFinish => "Register: the second write".to_owned(),
        Action::ShareAdmit(approval) => format!("Share with {approval:?}: enter and verify"),
        Action::ShareConsume => "Share: consume_join, then the reply".to_owned(),
        Action::ShareFinish => "Share: the second write".to_owned(),
        Action::Confirm => {
            "X confirms; its row goes out and settle_join drops the draft".to_owned()
        }
        Action::RowArrives => "X's row arrives from another entry".to_owned(),
        Action::Tick => "the clock moves on".to_owned(),
        Action::RollBack => "the clock is turned back to 0".to_owned(),
        Action::Crash => "the entry crashes; requests in flight are lost".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::{Narrated, breaks, check};
    use stateright::Checker;

    impl Narrated for JoinConsumption {
        fn story(&self, path: &[(State, Option<Action>)]) -> String {
            story(path)
        }
    }

    fn mutated(mutation: Mutation) -> JoinConsumption {
        JoinConsumption {
            variant: Variant::Proposed(mutation),
        }
    }

    /// Every interleaving of approvals, Registers, Shares, a confirmation, the clock turned
    /// back and a crash keeps every property, and every `sometimes` is reached.
    #[test]
    fn each_approval_answers_once_across_crashes_and_a_clock_turned_back() {
        let checker = check(JoinConsumption {
            variant: Variant::Shipped,
        });
        println!("as shipped: {} states", checker.unique_state_count());
        checker.assert_properties();
    }

    /// With the answer and the draft in two files, a crash between the writes leaves the
    /// draft approved beside the answer.
    #[test]
    fn the_answer_and_the_draft_are_one_write() {
        breaks(mutated(Mutation::TwoFiles), DRAFT_AGREES);
    }

    /// That state is harmless: the next Register replays the stored answer, so no approval
    /// answers twice. One transaction removes the state; `enter_join` is what made it safe.
    #[test]
    fn two_files_still_answer_once() {
        let checker = check(mutated(Mutation::TwoFiles));
        for property in [ONE_ANSWER, ONE_LIVE, DURABLE, CONFIRMED_KEPT, NO_REOPEN] {
            assert!(
                checker.discovery(property).is_none(),
                "{property} breaks under two files"
            );
        }
    }

    /// An answer sent before its record is lost in a crash, and a resend mints another.
    #[test]
    fn the_answer_is_recorded_before_it_goes_out() {
        breaks(mutated(Mutation::ReplyBeforeRecord), DURABLE);
    }

    /// A refusal that doesn't keep the floor lets a clock turned back reopen the window.
    #[test]
    fn a_refusal_keeps_the_floor() {
        breaks(mutated(Mutation::NoFloorOnRefusal), NO_REOPEN);
    }

    /// A Register and a Share that both entered fresh would both answer.
    #[test]
    fn a_consume_refuses_a_stored_answer() {
        breaks(mutated(Mutation::ConsumeOverwrites), ONE_LIVE);
    }
}
