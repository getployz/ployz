use std::fmt::Write as _;

use ployz_core::authority::{Timestamp, validity};
use ployz_decide::join_consumption::{Confirmation, confirm};
use stateright::{Model, Property};

use crate::harness::{self, Variant};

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
enum Draft {
    None,
    Unapproved,
    Approved(Approval),
}

/// X's row in the entry's record: absent, published by this entry, or published by
/// another entry that admitted X under its own approval for the same allocation.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Row {
    Absent,
    Ours,
    Theirs,
}

/// The members turn the entry holds. Approve, Register and the confirmation each run
/// inside one, so none starts while another holds it; a crash ends it.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Turn {
    Idle,
    Admitted { approval: Approval, key: ClusterKey },
    Recorded(Approval),
    Replied(Approval),
    Publishing { late: bool },
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct State {
    clock: usize,
    rolled_back: bool,
    floor: Option<usize>,
    join: Option<Approval>,
    draft: Draft,
    row: Row,
    settled: bool,
    turn: Turn,
    crashed: bool,
    confirmed: Option<Approval>,
    restricted: bool,
    late: bool,
    unsealed: bool,
    minted: Vec<Approval>,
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

    fn mint(&mut self, approval: Approval) {
        if self
            .minted
            .iter()
            .any(|earlier| !self.released.contains(earlier))
        {
            self.minted_over = true;
        }
        let minted = self.minted.iter().filter(|&&a| a == approval).count();
        let released = self.released.iter().filter(|&&a| a == approval).count();
        if minted > released {
            self.answered_twice = true;
        }
        self.minted.push(approval);
    }

    /// `keep_keyed_draft_unapproved`: X waits for a key, so its draft stays and loses
    /// its approval.
    fn unapprove_draft(&mut self) {
        if self.draft != Draft::None {
            self.draft = Draft::Unapproved;
        }
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum ClusterKey {
    Held,
    Missing,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Action {
    Approve(Approval),
    Register(ClusterKey),
    Consume,
    SecondWrite,
    Confirm(bool),
    Publish,
    Resume,
    RowArrives,
    Tick,
    RollBack,
    Crash,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Change {
    ForgetSettlement,
    TwoFiles,
    ReplyBeforeRecord,
    NoFloorOnRefusal,
    RestrictBeforePublish,
    NoGiveWay,
    ReplayRechecksWindow,
    NoResume,
    KeyReadAfterConsume,
}

const ONE_ANSWER: &str = "an approval answers once until a fresh one releases it";
const ONE_LIVE: &str = "no answer is minted while another stands";
const DURABLE: &str = "every answer handed out is on record or released";
const CONFIRMED_KEPT: &str = "a confirmed answer survives a crash and is never released";
const NO_REOPEN: &str = "no approval passes after its window was seen closed";
const DRAFT_AGREES: &str = "no answer sits beside a draft still approved with it";
const RESTRICTED_PUBLISHED: &str =
    "X takes its restrictions only for a settled join whose row is out";
const SEALED: &str = "every answer on record carries the Cluster's Sealing Key";

#[derive(Clone, Copy, Debug)]
struct JoinConsumption {
    variant: Variant<Change>,
}

impl JoinConsumption {
    fn has(self, change: Change) -> bool {
        self.variant.proposal() == Some(change)
    }

    fn keeps(self) -> bool {
        !self.has(Change::NoFloorOnRefusal)
    }

    /// `ConsumptionLog::consume_join`: refuse a stored answer, keep the floored clock,
    /// check the window there, then write the answer and unapprove the draft.
    fn consume(self, state: &mut State, approval: Approval, key: ClusterKey) -> bool {
        if state.join.is_some() {
            return false;
        }
        let at = state.floored();
        state.keep_floor(at);
        if !state.check(approval, self.keeps()) {
            return false;
        }
        state.join = Some(approval);
        state.unsealed |= key == ClusterKey::Missing;
        if !self.has(Change::TwoFiles) {
            state.unapprove_draft();
        }
        true
    }

    /// `give_way_to_a_fresh_approval`, then `release_join`. `None` when the turn fails.
    fn give_way(self, state: &mut State) -> Option<()> {
        let (Draft::Approved(fresh), Some(stored)) = (state.draft, state.join) else {
            return Some(());
        };
        if state.settled || self.has(Change::NoGiveWay) || !state.check(fresh, self.keeps()) {
            return Some(());
        }
        // `require_replaceable`: only an unconfirmed answer under another key gives way,
        // and only to an approval under the waited key.
        if stored != Approval::OtherKey || fresh != Approval::WaitedKey {
            return None;
        }
        state.keep_floor(state.floored());
        state.join = None;
        state.released.push(stored);
        Some(())
    }

    /// `publish_assignment` up to the consume, with the members turn held. A fresh join
    /// reads the Cluster's Sealing Key once before `require_unused` and `admit_join`, and
    /// refuses with `JoinNeedsClusterKey` when the entry holds none.
    fn register(self, state: &mut State, key: ClusterKey) {
        let confirmed = state.row != Row::Absent;
        if !confirmed && self.give_way(state).is_none() {
            return;
        }
        match state.join {
            Some(stored) => {
                state.replayed = true;
                // `redraft_refused_join`: offer the join for the waited key again.
                if !confirmed
                    && !state.settled
                    && stored == Approval::OtherKey
                    && state.draft != Draft::Unapproved
                {
                    state.draft = Draft::Unapproved;
                }
            }
            None if key == ClusterKey::Missing && !self.has(Change::KeyReadAfterConsume) => {}
            // `require_unused`: X's own id is already in the record.
            None if confirmed => {}
            None => match state.draft {
                Draft::Approved(approval) => {
                    if state.check(approval, self.keeps()) {
                        state.turn = Turn::Admitted { approval, key };
                    }
                }
                Draft::None | Draft::Unapproved => state.draft = Draft::Unapproved,
            },
        }
    }

    /// `replay_join` with a confirmation: `confirm_registration`, then `publish_member`,
    /// then the restrictions the Sealing Key MACs.
    fn confirm(self, state: &mut State, valid: bool) -> Option<()> {
        let approval = state.join?;
        let late = match confirm(state.settled, valid) {
            Confirmation::Refuse => return None,
            Confirmation::Settle => {
                if !state.check(approval, self.keeps()) {
                    return Some(());
                }
                state.confirmed = Some(approval);
                state.keep_floor(state.floored());
                state.draft = Draft::None;
                state.settled = true;
                false
            }
            Confirmation::Replay => {
                if self.has(Change::ReplayRechecksWindow) && !state.check(approval, self.keeps()) {
                    return Some(());
                }
                !approval.open_at(state.floored())
            }
        };
        if self.has(Change::RestrictBeforePublish) {
            state.restricted = true;
            state.late |= late;
        }
        state.turn = Turn::Publishing { late };
        Some(())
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
            row: Row::Absent,
            settled: false,
            turn: Turn::Idle,
            crashed: false,
            confirmed: None,
            restricted: false,
            late: false,
            unsealed: false,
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
        match state.turn {
            Turn::Idle => {
                for approval in [Approval::OtherKey, Approval::WaitedKey] {
                    if state.draft != Draft::None && state.draft != Draft::Approved(approval) {
                        actions.push(Action::Approve(approval));
                    }
                }
                actions.push(Action::Register(ClusterKey::Held));
                actions.push(Action::Register(ClusterKey::Missing));
                if state.join.is_some() {
                    actions.push(Action::Confirm(true));
                    actions.push(Action::Confirm(false));
                }
                if state.crashed
                    && state.settled
                    && state.row == Row::Absent
                    && !self.has(Change::NoResume)
                {
                    actions.push(Action::Resume);
                }
            }
            Turn::Admitted { .. } => actions.push(Action::Consume),
            Turn::Recorded(_) | Turn::Replied(_) => actions.push(Action::SecondWrite),
            Turn::Publishing { .. } => actions.push(Action::Publish),
        }
        if state.row == Row::Absent {
            actions.push(Action::RowArrives);
        }
        if state.clock + 1 < MINUTES.len() {
            actions.push(Action::Tick);
        }
        if !state.rolled_back && state.clock > 0 {
            actions.push(Action::RollBack);
        }
        if !state.crashed && state.turn != Turn::Idle {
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
                // `require_replaceable`, then `active_member`.
                if let Some(stored) = state.join
                    && !(stored == Approval::OtherKey
                        && approval == Approval::WaitedKey
                        && !state.settled
                        && state.row == Row::Absent)
                {
                    return Some(state);
                }
                state.keep_floor(state.floored());
                state.draft = Draft::Approved(approval);
            }
            Action::Register(key) => self.register(&mut state, key),
            Action::Consume => {
                let Turn::Admitted { approval, key } = state.turn else {
                    return None;
                };
                state.turn = if self.has(Change::ReplyBeforeRecord) {
                    state.mint(approval);
                    Turn::Replied(approval)
                } else if !self.consume(&mut state, approval, key) {
                    Turn::Idle
                } else if self.has(Change::TwoFiles) {
                    Turn::Recorded(approval)
                } else {
                    state.mint(approval);
                    Turn::Idle
                };
            }
            Action::SecondWrite => match std::mem::replace(&mut state.turn, Turn::Idle) {
                Turn::Recorded(approval) => {
                    state.unapprove_draft();
                    state.mint(approval);
                }
                Turn::Replied(approval) => {
                    self.consume(&mut state, approval, ClusterKey::Held);
                }
                Turn::Idle | Turn::Admitted { .. } | Turn::Publishing { .. } => return None,
            },
            Action::Confirm(valid) => self.confirm(&mut state, valid)?,
            Action::Publish => {
                let Turn::Publishing { late } = state.turn else {
                    return None;
                };
                if state.row == Row::Absent {
                    state.row = Row::Ours;
                }
                state.restricted = true;
                state.late |= late;
                state.turn = Turn::Idle;
            }
            Action::Resume => state.row = Row::Ours,
            Action::RowArrives => state.row = Row::Theirs,
            Action::Tick => state.clock += 1,
            Action::RollBack => {
                state.clock = 0;
                state.rolled_back = true;
            }
            Action::Crash => {
                if matches!(state.turn, Turn::Publishing { .. })
                    && self.has(Change::ForgetSettlement)
                {
                    state.settled = false;
                }
                state.turn = Turn::Idle;
                state.crashed = true;
            }
        }
        Some(state)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        let mut properties = vec![
            Property::always(ONE_ANSWER, |_, state: &State| !state.answered_twice),
            Property::always(ONE_LIVE, |_, state: &State| !state.minted_over),
            Property::always(DURABLE, |_, state: &State| {
                state.minted.iter().all(|approval| {
                    state.join == Some(*approval) || state.released.contains(approval)
                })
            }),
            Property::always(CONFIRMED_KEPT, |_, state: &State| {
                state
                    .confirmed
                    .is_none_or(|confirmed| state.join == Some(confirmed) && state.settled)
            }),
            Property::always(NO_REOPEN, |_, state: &State| !state.reopened),
            Property::always(DRAFT_AGREES, |_, state: &State| {
                state
                    .join
                    .is_none_or(|approval| state.draft != Draft::Approved(approval))
            }),
            Property::always(RESTRICTED_PUBLISHED, |_, state: &State| {
                !state.restricted || (state.settled && state.row != Row::Absent)
            }),
            Property::always(SEALED, |_, state: &State| !state.unsealed),
        ];
        properties.extend(harness::sometimes(COVERAGE, self));
        properties
    }
}

type Coverage = harness::Coverage<JoinConsumption, Change>;

const COVERAGE: &[Coverage] = &[
    Coverage {
        name: "an answer under another key gives way to the waited key's and X confirms it",
        on: harness::everywhere,
        omit: Some(Change::NoGiveWay),
        reached: |_, state| {
            state.confirmed == Some(Approval::WaitedKey)
                && state.minted.contains(&Approval::OtherKey)
        },
    },
    Coverage {
        name: "after a crash, a resent confirmation gets its restrictions once the window closed",
        on: harness::everywhere,
        omit: Some(Change::ReplayRechecksWindow),
        reached: |_, state| state.crashed && state.late,
    },
    Coverage {
        name: "a restart publishes a settled join with no confirmation resent",
        on: harness::everywhere,
        omit: Some(Change::NoResume),
        reached: |_, state| state.crashed && state.row == Row::Ours && !state.restricted,
    },
    Coverage {
        name: "a resend is answered from the record",
        on: harness::everywhere,
        omit: None,
        reached: |_, state| state.replayed,
    },
    Coverage {
        name: "a check refuses after the clock was turned back",
        on: harness::everywhere,
        omit: None,
        reached: |_, state| {
            state.rolled_back && state.clock == 0 && state.seen_closed.contains(&true)
        },
    },
];

fn story(path: &[(State, Option<Action>)]) -> String {
    let mut story = String::new();
    let mut led_by: Option<Action> = None;
    for (n, (state, action)) in path.iter().enumerate() {
        let what = led_by.map_or_else(|| "start".to_owned(), reads_as);
        led_by = *action;
        let _ = writeln!(
            story,
            "{n:2}. {what}\n    minute={} floor={:?} join={:?} draft={:?} row={:?} settled={} turn={:?} restricted={} minted={:?} released={:?}",
            MINUTES.get(state.clock).expect("a minute"),
            state.floor.map(|at| MINUTES.get(at).expect("a minute")),
            state.join,
            state.draft,
            state.row,
            state.settled,
            state.turn,
            state.restricted,
            state.minted,
            state.released,
        );
    }
    story
}

fn reads_as(action: Action) -> String {
    match action {
        Action::Approve(approval) => format!("approve_join with {approval:?}"),
        Action::Register(ClusterKey::Held) => {
            "Register: give way, enter, then replay, admit or draft".to_owned()
        }
        Action::Register(ClusterKey::Missing) => {
            "Register with no Cluster key: give way, enter, then replay or refuse".to_owned()
        }
        Action::Consume => "Register: consume_join, then the reply".to_owned(),
        Action::SecondWrite => "Register: the second write".to_owned(),
        Action::Confirm(false) => "the confirmation MAC is wrong".to_owned(),
        Action::Confirm(true) => "X confirms: settle_join, or replay a settled join".to_owned(),
        Action::Publish => "publish_member, then the restrictions go to X".to_owned(),
        Action::Resume => "resume_membership publishes the settled join".to_owned(),
        Action::RowArrives => "X's row arrives from another entry".to_owned(),
        Action::Tick => "the clock moves on".to_owned(),
        Action::RollBack => "the clock is turned back to 0".to_owned(),
        Action::Crash => "the entry crashes; the members turn is lost".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::{Narrated, assert_omissions, breaks, check};
    use stateright::Checker;

    impl Narrated for JoinConsumption {
        fn story(&self, path: &[(State, Option<Action>)]) -> String {
            story(path)
        }
    }

    fn changed(change: Change) -> JoinConsumption {
        JoinConsumption {
            variant: Variant::Proposed(change),
        }
    }

    #[test]
    fn each_approval_answers_once_across_crashes_and_a_clock_turned_back() {
        let model = JoinConsumption {
            variant: Variant::Shipped,
        };
        let checker = check(model);
        println!(
            "as shipped: {} states, depth {}",
            checker.unique_state_count(),
            checker.max_depth()
        );
        checker.assert_properties();
        for cut in assert_omissions(COVERAGE, &model, |_, change| changed(change)) {
            println!("{cut}");
        }
    }

    #[test]
    fn settlement_survives_a_crash_before_publication() {
        breaks(changed(Change::ForgetSettlement), CONFIRMED_KEPT);
    }

    #[test]
    fn the_answer_and_the_draft_are_one_write() {
        breaks(changed(Change::TwoFiles), DRAFT_AGREES);
    }

    #[test]
    fn two_files_still_answer_once() {
        let checker = check(changed(Change::TwoFiles));
        for property in [ONE_ANSWER, ONE_LIVE, DURABLE, CONFIRMED_KEPT, NO_REOPEN] {
            assert!(
                checker.discovery(property).is_none(),
                "{property} breaks under two files"
            );
        }
    }

    #[test]
    fn the_answer_is_recorded_before_it_goes_out() {
        breaks(changed(Change::ReplyBeforeRecord), DURABLE);
    }

    #[test]
    fn a_refusal_keeps_the_floor() {
        breaks(changed(Change::NoFloorOnRefusal), NO_REOPEN);
    }

    #[test]
    fn restrictions_follow_settlement_and_publication() {
        breaks(changed(Change::RestrictBeforePublish), RESTRICTED_PUBLISHED);
    }

    #[test]
    fn the_key_is_read_before_the_join_is_consumed() {
        breaks(changed(Change::KeyReadAfterConsume), SEALED);
    }
}
