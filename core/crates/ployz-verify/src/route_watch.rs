//! Waiters wait on one of two observers, O1 and O2 (a copy's owner and the entry), for one
//! of two Services.
//!
//! Out of scope: what a read returns (the answer is the read's number) and the `Notify`
//! wiring, which `route_watch_tests.rs` covers with the tokio clock.

use std::{collections::BTreeSet, fmt::Write as _};

use ployz_decide::route_rounds::{Rounds, Step, Ticket};
use stateright::{Model, Property};

use crate::harness::Variant;

const OBSERVERS: u8 = 2;
const SERVICES: u8 = 2;
/// Rounds of one observer go out at least this many ticks apart.
const POLL: u8 = 2;

pub(crate) const ANSWERED_AFTER_ASKING: &str = "every answer was read after its waiter asked";
pub(crate) const ANSWER_NAMES_SERVICE: &str = "every answer's read named the waiter's Service";
pub(crate) const SPACED: &str = "an observer's reads go out at least ACK_POLL apart";
pub(crate) const READ_FOR_A_WAITER: &str = "no read goes out while no waiter waits on it";
pub(crate) const ONE_OUT: &str = "an observer has at most one read out";
pub(crate) const NOBODY_STUCK: &str = "a waiter left waiting always has a step to take";
pub(crate) const LANE_READS_WHILE_POLLED: &str =
    "an observer's lane reads a proxy only while a poll of it is in flight";

const MOVED_ANSWERED: &str = "a waiter whose leader left mid-send takes a later round's answer";
const HANDED_ON: &str = "a waiter leads a round whose first leader left before sending";
const SHARED: &str = "two waiters take one read's answer";
const BOTH_OUT: &str = "both observers have a read out at once";

/// A change to the watcher a mutation test proposes.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Mutation {
    /// The leader sends as soon as it leads, without sleeping until the round's start.
    SendAtOnce,
    /// A dropped waiter leaves nothing, as a future without `Place`'s `Drop` would.
    NoLeave,
    LeadBesideOut,
    /// The observer's lane keeps reading once every poll of it has returned, as a reader
    /// kept alive past its wait would.
    LaneOutlivesItsWait,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub(crate) struct RouteWatch {
    pub(crate) variant: Variant<Mutation>,
    pub(crate) waiters: u8,
    pub(crate) leaves: u8,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Phase {
    Waiting,
    /// Leading: asleep until the start.
    Opening(u8),
    /// Leading: its read is out as this read number.
    Sending(usize),
    Took(usize),
    Left,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) struct Waiter {
    observer: u8,
    service: u8,
    ticket: Ticket,
    phase: Phase,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub(crate) struct Read {
    observer: u8,
    at: u8,
    services: BTreeSet<u8>,
    /// The waiters that had asked when it went out.
    asked: BTreeSet<usize>,
    answered: bool,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub(crate) struct State {
    now: u8,
    rounds: Vec<Rounds<u8, usize, u8>>,
    waiters: Vec<Waiter>,
    reads: Vec<Read>,
    leaves: u8,
    /// A send that broke a safety property, kept for the property to read.
    early: bool,
    unwaited: bool,
    /// A waiter took a round its first leader opened and left before sending.
    handed_on: bool,
    /// Whether each observer's lane has a read of a proxy in flight.
    lanes: Vec<bool>,
    lane_after_wait: bool,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Action {
    Join { observer: u8, service: u8 },
    Step(usize),
    Send(usize),
    Answer(usize),
    Tick,
    Leave(usize),
    LaneRead(u8),
    LaneAnswer(u8),
}

impl Phase {
    const fn live(self) -> bool {
        match self {
            Self::Waiting | Self::Opening(_) | Self::Sending(_) => true,
            Self::Took(_) | Self::Left => false,
        }
    }

    const fn took(self) -> Option<usize> {
        match self {
            Self::Took(read) => Some(read),
            Self::Waiting | Self::Opening(_) | Self::Sending(_) | Self::Left => None,
        }
    }
}

impl State {
    fn waiter(&self, at: usize) -> &Waiter {
        self.waiters.get(at).expect("a waiter")
    }

    fn waiter_mut(&mut self, at: usize) -> &mut Waiter {
        self.waiters.get_mut(at).expect("a waiter")
    }

    fn rounds_mut(&mut self, observer: u8) -> &mut Rounds<u8, usize, u8> {
        self.rounds
            .get_mut(usize::from(observer))
            .expect("an observer")
    }

    fn read(&self, read: usize) -> &Read {
        self.reads.get(read).expect("a read")
    }

    /// Runs `decide` on waiter `at`'s observer's rounds and its ticket.
    fn decide<R>(
        &mut self,
        at: usize,
        decide: impl FnOnce(&mut Rounds<u8, usize, u8>, &mut Ticket) -> R,
    ) -> R {
        let Waiter {
            observer,
            mut ticket,
            ..
        } = *self.waiter(at);
        let decided = decide(self.rounds_mut(observer), &mut ticket);
        self.waiter_mut(at).ticket = ticket;
        decided
    }

    fn polled(&self, observer: u8) -> bool {
        self.reads
            .iter()
            .any(|read| read.observer == observer && !read.answered)
    }

    fn lane(&self, observer: u8) -> bool {
        self.lanes.get(usize::from(observer)) == Some(&true)
    }

    fn sleeping(&self) -> bool {
        self.waiters
            .iter()
            .any(|waiter| matches!(waiter.phase, Phase::Opening(start) if start > self.now))
    }

    /// Every answer taken, with the waiter that took it.
    fn taken(&self) -> impl Iterator<Item = (usize, &Waiter, &Read)> + '_ {
        self.waiters.iter().enumerate().filter_map(|(at, waiter)| {
            waiter
                .phase
                .took()
                .map(|read| (at, waiter, self.read(read)))
        })
    }
}

impl Model for RouteWatch {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        vec![State {
            now: 0,
            rounds: vec![Rounds::default(); usize::from(OBSERVERS)],
            waiters: Vec::new(),
            reads: Vec::new(),
            leaves: self.leaves,
            early: false,
            unwaited: false,
            handed_on: false,
            lanes: vec![false; usize::from(OBSERVERS)],
            lane_after_wait: false,
        }]
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        if state.waiters.len() < usize::from(self.waiters) {
            for observer in 0..OBSERVERS {
                for service in 0..SERVICES {
                    actions.push(Action::Join { observer, service });
                }
            }
        }
        for (at, waiter) in state.waiters.iter().enumerate() {
            match waiter.phase {
                Phase::Waiting => actions.push(Action::Step(at)),
                Phase::Opening(start) => {
                    if start <= state.now || self.variant.proposal() == Some(Mutation::SendAtOnce) {
                        actions.push(Action::Send(at));
                    }
                }
                Phase::Sending(_) => actions.push(Action::Answer(at)),
                Phase::Took(_) | Phase::Left => continue,
            }
            if state.leaves > 0 {
                actions.push(Action::Leave(at));
            }
        }
        if state.sleeping() {
            actions.push(Action::Tick);
        }
        for observer in 0..OBSERVERS {
            if state.lane(observer) {
                actions.push(Action::LaneAnswer(observer));
            } else if state.polled(observer)
                || self.variant.proposal() == Some(Mutation::LaneOutlivesItsWait)
                    && state.reads.iter().any(|read| read.observer == observer)
            {
                actions.push(Action::LaneRead(observer));
            }
        }
    }

    fn next_state(&self, last: &State, action: Action) -> Option<State> {
        let mut state = last.clone();
        match action {
            Action::Join { observer, service } => {
                let ticket = state.rounds_mut(observer).join(service);
                state.waiters.push(Waiter {
                    observer,
                    service,
                    ticket,
                    phase: Phase::Waiting,
                });
            }
            Action::Step(at) => {
                let now = state.now;
                let beside = self.variant.proposal() == Some(Mutation::LeadBesideOut);
                let step = state.decide(at, |rounds, ticket| {
                    if beside {
                        rounds.step_beside_out(ticket, now)
                    } else {
                        rounds.step(ticket, now)
                    }
                });
                match step {
                    Step::Taken(read) => state.waiter_mut(at).phase = Phase::Took(read),
                    Step::Lead(start) => state.waiter_mut(at).phase = Phase::Opening(start),
                    Step::Wait if state == *last => return None,
                    Step::Wait => {}
                }
            }
            Action::Send(at) => {
                let Phase::Opening(start) = state.waiter(at).phase else {
                    return None;
                };
                let observer = state.waiter(at).observer;
                if let Some(previous) = state
                    .reads
                    .iter()
                    .rev()
                    .find(|read| read.observer == observer)
                    && state.now < previous.at + POLL
                {
                    state.early = true;
                }
                let services = state.decide(at, |rounds, ticket| rounds.send(ticket, start + POLL));
                let asked: BTreeSet<usize> = state
                    .waiters
                    .iter()
                    .enumerate()
                    .filter(|(_, other)| other.phase.live() && other.observer == observer)
                    .map(|(other, _)| other)
                    .collect();
                if !asked
                    .iter()
                    .any(|&other| services.contains(&state.waiter(other).service))
                {
                    state.unwaited = true;
                }
                state.waiter_mut(at).phase = Phase::Sending(state.reads.len());
                state.reads.push(Read {
                    observer,
                    at: state.now,
                    services,
                    asked,
                    answered: false,
                });
            }
            Action::Answer(at) => {
                let Phase::Sending(read) = state.waiter(at).phase else {
                    return None;
                };
                state.decide(at, |rounds, ticket| rounds.answer(ticket, read));
                state.waiter_mut(at).phase = Phase::Waiting;
                state.reads.get_mut(read).expect("a read").answered = true;
            }
            Action::Tick => state.now += 1,
            Action::LaneRead(observer) => {
                state.lane_after_wait |= !state.polled(observer);
                *state
                    .lanes
                    .get_mut(usize::from(observer))
                    .expect("an observer") = true;
            }
            Action::LaneAnswer(observer) => {
                *state
                    .lanes
                    .get_mut(usize::from(observer))
                    .expect("an observer") = false;
            }
            Action::Leave(at) => {
                state.leaves -= 1;
                if self.variant.proposal() != Some(Mutation::NoLeave) {
                    state.decide(at, |rounds, ticket| rounds.leave(*ticket));
                }
                if matches!(state.waiter(at).phase, Phase::Opening(_)) {
                    state.handed_on = true;
                }
                state.waiter_mut(at).phase = Phase::Left;
            }
        }
        Some(state)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::always(ANSWERED_AFTER_ASKING, |_, state: &State| {
                state.taken().all(|(at, _, read)| read.asked.contains(&at))
            }),
            Property::always(ANSWER_NAMES_SERVICE, |_, state: &State| {
                state.taken().all(|(_, waiter, read)| {
                    read.observer == waiter.observer && read.services.contains(&waiter.service)
                })
            }),
            Property::always(SPACED, |_, state: &State| !state.early),
            Property::always(READ_FOR_A_WAITER, |_, state: &State| !state.unwaited),
            Property::always(LANE_READS_WHILE_POLLED, |_, state: &State| {
                !state.lane_after_wait
            }),
            Property::always(ONE_OUT, |_, state: &State| {
                (0..OBSERVERS).all(|observer| {
                    state
                        .waiters
                        .iter()
                        .filter(|waiter| {
                            waiter.observer == observer && matches!(waiter.phase, Phase::Sending(_))
                        })
                        .count()
                        <= 1
                })
            }),
            Property::always(NOBODY_STUCK, |model: &Self, state: &State| {
                if !state.waiters.iter().any(|waiter| waiter.phase.live()) {
                    return true;
                }
                let mut actions = Vec::new();
                model.actions(state, &mut actions);
                actions.into_iter().any(|action| {
                    !matches!(
                        action,
                        Action::Join { .. }
                            | Action::Leave(_)
                            | Action::LaneRead(_)
                            | Action::LaneAnswer(_)
                    ) && model.next_state(state, action).is_some()
                })
            }),
            Property::sometimes(MOVED_ANSWERED, |_, state: &State| {
                state.waiters.iter().any(|waiter| {
                    waiter.phase.took().is_some_and(|read| {
                        state
                            .reads
                            .iter()
                            .take(read)
                            .any(|out| !out.answered && out.observer == waiter.observer)
                    })
                })
            }),
            Property::sometimes(HANDED_ON, |_, state: &State| {
                state.handed_on && state.taken().next().is_some()
            }),
            Property::sometimes(SHARED, |_, state: &State| {
                state.taken().any(|(at, _, _)| {
                    state.taken().any(|(other, _, _)| {
                        other != at && state.waiter(other).phase == state.waiter(at).phase
                    })
                })
            }),
            Property::sometimes(BOTH_OUT, |_, state: &State| {
                (0..OBSERVERS).all(|observer| {
                    state.waiters.iter().any(|waiter| {
                        waiter.observer == observer && matches!(waiter.phase, Phase::Sending(_))
                    })
                })
            }),
        ]
    }
}

fn story(path: &[(State, Option<Action>)]) -> String {
    let mut story = String::new();
    for (state, action) in path {
        let Some(action) = action else { continue };
        let line = match *action {
            Action::Join { observer, service } => format!(
                "W{} joins O{} for S{}",
                state.waiters.len() + 1,
                observer + 1,
                service + 1
            ),
            Action::Step(at) => format!("W{} wakes and steps", at + 1),
            Action::Send(at) => format!("W{} sends its round at t={}", at + 1, state.now),
            Action::Answer(at) => format!("W{}'s read returns", at + 1),
            Action::Tick => format!("the clock moves to t={}", state.now + 1),
            Action::Leave(at) => format!("W{} is dropped", at + 1),
            Action::LaneRead(observer) => format!("O{}'s lane reads a proxy", observer + 1),
            Action::LaneAnswer(observer) => format!("O{}'s lane read returns", observer + 1),
        };
        let _ = writeln!(story, "  {line}");
    }
    story
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::{Narrated, breaks, check};
    use stateright::Checker;

    impl Narrated for RouteWatch {
        fn story(&self, path: &[(State, Option<Action>)]) -> String {
            story(path)
        }
    }

    const SHIPPED: RouteWatch = RouteWatch {
        variant: Variant::Shipped,
        waiters: 3,
        leaves: 2,
    };

    fn mutated(mutation: Mutation) -> RouteWatch {
        RouteWatch {
            variant: Variant::Proposed(mutation),
            ..SHIPPED
        }
    }

    /// Three waiters over two observers and two Services, two of them dropped at any point,
    /// keep every property, and every `sometimes` is reached.
    #[test]
    fn waiters_share_fresh_spaced_reads() {
        let checker = check(SHIPPED);
        println!("as shipped: {} states", checker.unique_state_count());
        checker.assert_properties();
    }

    /// A leader that sends without sleeping until its start reads twice within ACK_POLL.
    #[test]
    fn the_leader_waits_for_its_start() {
        breaks(mutated(Mutation::SendAtOnce), SPACED);
    }

    #[test]
    fn a_waiter_leads_only_once_the_read_out_is_answered() {
        breaks(mutated(Mutation::LeadBesideOut), ONE_OUT);
    }

    #[test]
    fn a_lane_stops_reading_once_its_polls_return() {
        breaks(
            mutated(Mutation::LaneOutlivesItsWait),
            LANE_READS_WHILE_POLLED,
        );
    }

    /// A dropped leader that leaves nothing strands the waiters of its round.
    #[test]
    fn a_dropped_waiter_leaves_its_round() {
        breaks(mutated(Mutation::NoLeave), NOBODY_STUCK);
    }
}
