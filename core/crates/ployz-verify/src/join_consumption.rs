use std::fmt::Write as _;

use ployz_core::authority::{Timestamp, validity};
use ployz_decide::join_consumption::{Confirmation, confirm};
use stateright::{Model, Property};

use crate::harness::Variant;

const OPENS_BOTH: u64 = 0;
const CLOSES_OTHER_KEYS: u64 = 9;
const CLOSES_BOTH: u64 = 14;
const MINUTES: [u64; 3] = [OPENS_BOTH, CLOSES_OTHER_KEYS, CLOSES_BOTH];
const OTHER_KEYS_EXPIRY: u64 = 5;
const WAITED_KEYS_EXPIRY: u64 = 10;

fn time(minute: u64) -> Timestamp {
    Timestamp::from_millis(1_800_000_000_000 + minute * 60_000).expect("a safe time")
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, PartialOrd, Ord)]
enum Approval {
    OtherKey,
    WaitedKey,
}

impl Approval {
    const fn expires(self) -> u64 {
        match self {
            Self::OtherKey => OTHER_KEYS_EXPIRY,
            Self::WaitedKey => WAITED_KEYS_EXPIRY,
        }
    }

    fn open_at(self, at: usize) -> bool {
        let now = *MINUTES.get(at).expect("a minute");
        validity::verify(time(OPENS_BOTH), time(self.expires()), time(now)).is_ok()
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
    Admitted(Approval),
    Recorded(Approval),
    Replied(Approval),
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct State {
    clock: usize,
    rolled_back: bool,
    floor: Option<usize>,
    join: Option<(Approval, Answer)>,
    draft: Draft,
    published: bool,
    settled: bool,
    publishing: bool,
    recovered: bool,
    confirmed_answer: Option<(Approval, Answer)>,
    register: Flight,
    share: Flight,
    crashed: bool,
    minted: Vec<(Approval, Answer)>,
    released: Vec<Approval>,
    seen_closed: [bool; 2],
    reopened: bool,
    minted_over: bool,
    answered_twice: bool,
    replayed: bool,
}

impl State {
    fn floored(&self) -> usize {
        self.floor.map_or(self.clock, |floor| floor.max(self.clock))
    }

    fn keep_floor(&mut self, at: usize) {
        self.floor = Some(self.floor.map_or(at, |floor| floor.max(at)));
    }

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
    RegisterFinish,
    ShareAdmit(Approval),
    ShareConsume,
    ShareFinish,
    Confirm(bool),
    Publish,
    RowArrives,
    Tick,
    RollBack,
    Crash,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Mutation {
    ForgetSettlement,
    TwoFiles,
    ReplyBeforeRecord,
    NoFloorOnRefusal,
}

const ONE_ANSWER: &str = "an approval answers once until a fresh one releases it";
const ONE_LIVE: &str = "no answer is minted while another stands";
const DURABLE: &str = "every answer handed out is on record or released";
const CONFIRMED_KEPT: &str = "a confirmed answer survives a crash and is never released";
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

    fn consume(self, state: &mut State, approval: Approval, answer: Answer) -> bool {
        if state.join.is_some() {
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
            published: false,
            settled: false,
            publishing: false,
            recovered: false,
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
        if state.publishing {
            actions.push(Action::Publish);
            if !state.crashed {
                actions.push(Action::Crash);
            }
            return;
        }
        for approval in [Approval::OtherKey, Approval::WaitedKey] {
            if state.draft != Draft::None && state.draft != Draft::Approved(approval) {
                actions.push(Action::Approve(approval));
            }
            if state.share == Flight::Idle && state.register == Flight::Idle && state.published {
                actions.push(Action::ShareAdmit(approval));
            }
        }
        match state.register {
            Flight::Idle if state.share == Flight::Idle => actions.push(Action::RegisterAdmit),
            Flight::Idle => {}
            Flight::Admitted(_) => actions.push(Action::RegisterConsume),
            Flight::Recorded(_) | Flight::Replied(_) => actions.push(Action::RegisterFinish),
        }
        match state.share {
            Flight::Idle => {}
            Flight::Admitted(_) => actions.push(Action::ShareConsume),
            Flight::Recorded(_) | Flight::Replied(_) => actions.push(Action::ShareFinish),
        }
        if matches!(state.join, Some((_, Answer::Register))) {
            actions.push(Action::Confirm(true));
            actions.push(Action::Confirm(false));
        }
        if !state.published && state.join.is_none() {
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
                    && !(stored == Approval::OtherKey
                        && !state.published
                        && !state.settled
                        && approval == Approval::WaitedKey)
                {
                    return Some(state);
                }
                state.keep_floor(state.floored());
                state.draft = Draft::Approved(approval);
            }
            Action::RegisterAdmit => {
                if !state.published
                    && !state.settled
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
                        if !state.published
                            && !state.settled
                            && stored == Approval::OtherKey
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
            Action::Confirm(valid) => {
                let (approval, _) = state.join?;
                let decision = confirm(state.settled, valid);
                if decision == Confirmation::Refuse {
                    return None;
                }
                assert!(valid, "even an exact retry requires the MAC");
                if decision == Confirmation::Settle {
                    if !state.check(approval, keeps) {
                        return Some(state);
                    }
                    state.confirmed_answer = state.join;
                    state.keep_floor(state.floored());
                    state.draft = Draft::None;
                    state.settled = true;
                } else if state.crashed && !state.published && !approval.open_at(state.floored()) {
                    state.recovered = true;
                }
                state.publishing = true;
            }
            Action::Publish => {
                state.publishing = false;
                state.published = true;
            }
            Action::RowArrives => state.published = true,
            Action::Tick => state.clock += 1,
            Action::RollBack => {
                state.clock = 0;
                state.rolled_back = true;
            }
            Action::Crash => {
                state.register = Flight::Idle;
                state.share = Flight::Idle;
                if state.publishing && self.has(Mutation::ForgetSettlement) {
                    state.settled = false;
                }
                state.publishing = false;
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
                    .is_none_or(|confirmed| state.join == Some(confirmed) && state.settled)
            }),
            Property::sometimes(
                "a retry after a crash publishes a settled, expired approval",
                |_, state: &State| state.recovered && state.published,
            ),
            Property::always(NO_REOPEN, |_, state: &State| !state.reopened),
            Property::always(DRAFT_AGREES, |_, state: &State| {
                state
                    .join
                    .is_none_or(|(approval, _)| state.draft != Draft::Approved(approval))
            }),
            Property::sometimes(
                "an answer under another key gives way to the waited key's and X confirms it",
                |_, state: &State| {
                    state.confirmed_answer.is_some() && state.released.contains(&Approval::OtherKey)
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
            "{n:2}. {what}\n    minute={} floor={:?} join={:?} draft={:?} published={} settled={} register={:?} share={:?} minted={:?} released={:?}",
            MINUTES.get(state.clock).expect("a minute"),
            state.floor.map(|at| MINUTES.get(at).expect("a minute")),
            state.join,
            state.draft,
            state.published,
            state.settled,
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
        Action::Confirm(false) => "the confirmation MAC is wrong".to_owned(),
        Action::Confirm(true) => "X confirms and settle_join drops the draft".to_owned(),
        Action::Publish => "publish the settled join".to_owned(),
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

    #[test]
    fn each_approval_answers_once_across_crashes_and_a_clock_turned_back() {
        let checker = check(JoinConsumption {
            variant: Variant::Shipped,
        });
        println!(
            "as shipped: {} states, depth {}",
            checker.unique_state_count(),
            checker.max_depth()
        );
        checker.assert_properties();
    }

    #[test]
    fn settlement_survives_a_crash_before_publication() {
        breaks(mutated(Mutation::ForgetSettlement), CONFIRMED_KEPT);
    }

    #[test]
    fn the_answer_and_the_draft_are_one_write() {
        breaks(mutated(Mutation::TwoFiles), DRAFT_AGREES);
    }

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

    #[test]
    fn the_answer_is_recorded_before_it_goes_out() {
        breaks(mutated(Mutation::ReplyBeforeRecord), DURABLE);
    }

    #[test]
    fn a_refusal_keeps_the_floor() {
        breaks(mutated(Mutation::NoFloorOnRefusal), NO_REOPEN);
    }
}
