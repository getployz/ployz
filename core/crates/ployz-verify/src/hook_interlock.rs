//! How two Deploy runs of Service `app/api` hand over its pre-deploy hook, so a rollout's
//! command runs once however the runs interleave.
//!
//! Machine P holds the Service's hooks: H0, the last one, at the start, and each run's own
//! once it starts. Two operators, D1 and D2, each run one Deploy. Each step is one call:
//!
//! - Plan (`seal_plan`'s `Facts::ended_hooks` in ployz's deploy/planning.rs): the run reads
//!   P's hooks live, and P's row claims `ployz.container.hook.take.v1` when P serves it, or
//!   lacks it on a P that went back to a release without it, or claims nothing on an older
//!   P. The run picks how it clears the hooks with the real
//!   `ployz_decide::hook_take::clear`.
//! - Clear (`clear_hooks` in ployz's deploy/exec/hooks.rs): a run that removes removes each
//!   hook it saw, an absent one counting as removed, and starts its hook. A run that takes
//!   sends `TakeHook` naming the hook it saw, and may resend it once its answer is lost.
//! - P's take (`take_hook` in ployzd's local_machine/hook_take.rs): under the Service's
//!   claim, one take at a time, the real `ployz_decide::hook_take::decide`, then the record
//!   of the take in the ConsumptionLog, then the removal of the hook, then the answer. P
//!   answers a take as an unknown route once it went back to an older release.
//! - Answer: `Taken` starts the run's hook. `Superseded` refuses it. An unknown route goes
//!   through the real `ployz_decide::hook_take::unsupported`: remove and start, or refuse.
//! - End: a run's operator dies. Its sent take still lands, as a dead run's late step does.
//! - Restart: P restarts once, losing a take between its record and its removal.
//! - Remove: an Operator removes the last hook by hand, once.
//! - Downgrade: in the second configuration P goes back to an older release once.
//!
//! Out of scope: a plan that never read P (a Server its entry doesn't list yet), which
//! removes nothing and runs its hook as before; a running hook, which a plan stops and
//! removes as before; more than one hook left by runs before the take, likewise.

use std::{collections::BTreeSet, fmt::Write as _};

use ployz_core::{Claim, ContainerId, DeploymentLogId, HookTaken};
use ployz_decide::hook_take::{self, Clear, Recorded, Take, Unsupported};
use stateright::{Model, Property};

use crate::harness::{Coverage, Variant, everywhere, sometimes};

const RUNS: usize = 2;

/// The hook P holds at the start. Run `r`'s own hook is `r + 1`.
const LAST: u8 = 0;

/// Which release P runs.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Holder {
    /// Serves the take throughout.
    Serves,
    /// Serves the take, then may go back to a release without it.
    Downgrades,
    /// An older release whose row claims nothing.
    Older,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
enum Phase {
    Idle,
    Planned {
        seen: BTreeSet<u8>,
        claim: Claim,
        clear: Clear,
    },
    Asked {
        head: u8,
        claim: Claim,
        resent: bool,
    },
    Started,
    Refused,
    Dead,
}

/// What P answered a run.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Answer {
    Taken,
    Superseded { by: Option<usize> },
    Unknown,
}

/// A take P is part way through, under the Service's claim.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Taking {
    run: usize,
    hook: u8,
    /// The take still has to be recorded, after the removal, as `RemoveFirst` has it.
    record_after: bool,
    removed: bool,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct Start {
    run: usize,
    /// The hook the run's plan saw last, when it saw exactly one.
    head: Option<u8>,
    /// The plan read P's row advertising the take.
    advertised: bool,
    /// P answered the run `Taken` for its head.
    after_taken: bool,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub(crate) struct State {
    holder: Holder,
    serves: bool,
    hooks: BTreeSet<u8>,
    recorded: Option<(u8, usize)>,
    runs: [Phase; RUNS],
    /// The hook each run's take names, sent and not yet received by P.
    sent: [Option<u8>; RUNS],
    /// P's answers on their way back, by run.
    answers: [Option<Answer>; RUNS],
    taking: Option<Taking>,
    restarted: bool,
    removed_by_hand: bool,
    /// Ghost: each hook start.
    starts: Vec<Start>,
    /// Ghost: the takes P answered `Taken`, as (run, hook).
    taken: BTreeSet<(usize, u8)>,
    /// Ghost: the takes P removed the hook for, as (run, hook).
    removed_for: BTreeSet<(usize, u8)>,
    /// Ghost: P answered `Superseded` to a run it removed that hook for.
    superseded_taker: bool,
    /// Ghost: the refusals runs took, with whom P named.
    refusals: BTreeSet<(usize, Refusal)>,
    /// Ghost: P recorded a take over another run's unfinished one.
    taken_over: bool,
    /// Ghost: a resent take was answered `Taken`.
    resend_taken: bool,
    /// Ghost: a run removed the hook as before after an older P answered the take unknown.
    older_removed: bool,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, PartialOrd, Ord)]
enum Refusal {
    Superseded(Option<usize>),
    Unconfirmed,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Action {
    Plan(usize),
    Clear(usize),
    Resend(usize),
    End(usize),
    Receive(usize),
    Remove,
    Record,
    Restart,
    Lose(usize),
    Deliver(usize),
    RemoveByHand,
    Downgrade,
}

/// One change to the shipped code.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Mutation {
    /// The code before the take: every run removes the hooks it saw, an absent one
    /// counting as removed, and starts its own.
    RemoveConverges,
    /// P keeps no record of the run that took a hook.
    NoRecord,
    /// P removes the hook before it records the take.
    RemoveFirst,
    /// A run treats every unknown take as an older P and removes the hook as before.
    UnknownIsOlder,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct HookInterlock {
    variant: Variant<Mutation>,
}

fn hook_id(hook: u8) -> ContainerId {
    ContainerId::parse(format!("{:064x}", u64::from(hook) + 1)).expect("a Container id")
}

fn run_id(run: usize) -> DeploymentLogId {
    DeploymentLogId::parse(format!("deploy-{run}")).expect("a run ID")
}

impl HookInterlock {
    fn has(self, mutation: Mutation) -> bool {
        self.variant.proposal() == Some(mutation)
    }

    fn claim(state: &State) -> Claim {
        match (state.holder, state.serves) {
            (_, true) => Claim::Advertises,
            (Holder::Older, false) => Claim::Unclaimed,
            (Holder::Serves | Holder::Downgrades, false) => Claim::Lacks,
        }
    }

    fn start(state: &mut State, run: usize, head: Option<u8>, advertised: bool) {
        let after_taken = head.is_some_and(|head| state.taken.contains(&(run, head)));
        state.starts.push(Start {
            run,
            head,
            advertised,
            after_taken,
        });
        state
            .hooks
            .insert(u8::try_from(run).expect("a small run index") + 1);
        *state.phase_mut(run) = Phase::Started;
    }

    fn remove_and_start(state: &mut State, run: usize, seen: &BTreeSet<u8>, advertised: bool) {
        for hook in seen {
            state.hooks.remove(hook);
        }
        let head = (seen.len() == 1).then(|| seen.first().copied()).flatten();
        Self::start(state, run, head, advertised);
    }

    fn answer(state: &mut State, run: usize, hook: u8, answer: Answer) {
        if matches!(answer, Answer::Taken) {
            state.taken.insert((run, hook));
        }
        if matches!(answer, Answer::Superseded { .. }) && state.removed_for.contains(&(run, hook)) {
            state.superseded_taker = true;
        }
        *state.answer_mut(run) = Some(answer);
    }
}

impl Model for HookInterlock {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        [Holder::Serves, Holder::Downgrades, Holder::Older]
            .into_iter()
            .map(|holder| State {
                holder,
                serves: holder != Holder::Older,
                hooks: BTreeSet::from([LAST]),
                recorded: None,
                runs: [Phase::Idle, Phase::Idle],
                sent: [None; RUNS],
                answers: [None; RUNS],
                taking: None,
                restarted: false,
                removed_by_hand: false,
                starts: Vec::new(),
                taken: BTreeSet::new(),
                removed_for: BTreeSet::new(),
                superseded_taker: false,
                refusals: BTreeSet::new(),
                taken_over: false,
                resend_taken: false,
                older_removed: false,
            })
            .collect()
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        for (run, phase) in state.runs.iter().enumerate() {
            match phase {
                Phase::Idle => actions.push(Action::Plan(run)),
                Phase::Planned { .. } => {
                    actions.push(Action::Clear(run));
                    actions.push(Action::End(run));
                }
                Phase::Asked { resent, .. } => {
                    actions.push(Action::End(run));
                    let waiting = state.sent(run).is_some()
                        || state.answer(run).is_some()
                        || state.taking.is_some_and(|taking| taking.run == run);
                    if !waiting && !resent {
                        actions.push(Action::Resend(run));
                    }
                    if state.answer(run).is_some() {
                        actions.push(Action::Deliver(run));
                    }
                }
                Phase::Started | Phase::Refused | Phase::Dead => {}
            }
            if state.sent(run).is_some() && state.taking.is_none() {
                actions.push(Action::Receive(run));
            }
            let resent = matches!(phase, Phase::Asked { resent: true, .. });
            if state.answer(run).is_some() && !resent && matches!(phase, Phase::Asked { .. }) {
                actions.push(Action::Lose(run));
            }
        }
        if let Some(taking) = state.taking {
            if taking.removed {
                actions.push(Action::Record);
            } else {
                actions.push(Action::Remove);
            }
            if !state.restarted {
                actions.push(Action::Restart);
            }
        }
        if !state.removed_by_hand && state.hooks.contains(&LAST) {
            actions.push(Action::RemoveByHand);
        }
        if state.holder == Holder::Downgrades && state.serves {
            actions.push(Action::Downgrade);
        }
    }

    fn next_state(&self, last: &State, action: Action) -> Option<State> {
        let mut state = last.clone();
        match action {
            Action::Plan(run) => {
                let seen = state.hooks.clone();
                let claim = Self::claim(&state);
                let clear = if self.has(Mutation::RemoveConverges) {
                    Clear::Remove
                } else {
                    hook_take::clear(seen.len() == 1, claim)
                };
                *state.phase_mut(run) = Phase::Planned { seen, claim, clear };
            }
            Action::Clear(run) => {
                let Phase::Planned { seen, claim, clear } = state.phase(run).clone() else {
                    return None;
                };
                match (clear, seen.first().copied()) {
                    (Clear::Take, Some(head)) => {
                        *state.sent_mut(run) = Some(head);
                        *state.phase_mut(run) = Phase::Asked {
                            head,
                            claim,
                            resent: false,
                        };
                    }
                    (Clear::Take, None) | (Clear::Remove, _) => {
                        Self::remove_and_start(&mut state, run, &seen, claim == Claim::Advertises);
                    }
                }
            }
            Action::Resend(run) => {
                let Phase::Asked { head, claim, .. } = state.phase(run).clone() else {
                    return None;
                };
                *state.sent_mut(run) = Some(head);
                *state.phase_mut(run) = Phase::Asked {
                    head,
                    claim,
                    resent: true,
                };
            }
            Action::End(run) => *state.phase_mut(run) = Phase::Dead,
            Action::Receive(run) => {
                let hook = state.sent_mut(run).take()?;
                if !state.serves {
                    Self::answer(&mut state, run, hook, Answer::Unknown);
                    return Some(state);
                }
                let recorded = if self.has(Mutation::NoRecord) {
                    None
                } else {
                    state.recorded.map(|(hook, run)| Recorded {
                        hook: hook_id(hook),
                        run: run_id(run),
                    })
                };
                let present = state.hooks.contains(&hook);
                match hook_take::decide(&hook_id(hook), &run_id(run), present, recorded.as_ref()) {
                    Take::Answer(HookTaken::Taken) => {
                        Self::answer(&mut state, run, hook, Answer::Taken);
                    }
                    Take::Answer(HookTaken::Superseded { by }) => {
                        let by = by.map(|by| {
                            (0..RUNS)
                                .find(|run| run_id(*run) == by)
                                .expect("a run of the model")
                        });
                        Self::answer(&mut state, run, hook, Answer::Superseded { by });
                    }
                    Take::Record => {
                        if state
                            .recorded
                            .is_some_and(|(taken, other)| taken == hook && other != run)
                        {
                            state.taken_over = true;
                        }
                        let record_after = self.has(Mutation::RemoveFirst);
                        if !record_after && !self.has(Mutation::NoRecord) {
                            state.recorded = Some((hook, run));
                        }
                        state.taking = Some(Taking {
                            run,
                            hook,
                            record_after,
                            removed: false,
                        });
                    }
                    Take::Finish => {
                        state.taking = Some(Taking {
                            run,
                            hook,
                            record_after: false,
                            removed: false,
                        });
                    }
                }
            }
            Action::Remove => {
                let mut taking = state.taking?;
                state.hooks.remove(&taking.hook);
                state.removed_for.insert((taking.run, taking.hook));
                if taking.record_after {
                    taking.removed = true;
                    state.taking = Some(taking);
                } else {
                    state.taking = None;
                    Self::answer(&mut state, taking.run, taking.hook, Answer::Taken);
                }
            }
            Action::Record => {
                let taking = state.taking.take()?;
                state.recorded = Some((taking.hook, taking.run));
                Self::answer(&mut state, taking.run, taking.hook, Answer::Taken);
            }
            Action::Restart => {
                state.taking = None;
                state.restarted = true;
            }
            Action::Lose(run) => *state.answer_mut(run) = None,
            Action::Deliver(run) => {
                let answer = state.answer_mut(run).take()?;
                let Phase::Asked {
                    head,
                    claim,
                    resent,
                } = state.phase(run).clone()
                else {
                    return None;
                };
                let unknown = if self.has(Mutation::UnknownIsOlder) {
                    Unsupported::Remove
                } else {
                    hook_take::unsupported(claim)
                };
                match answer {
                    Answer::Taken => {
                        state.resend_taken |= resent;
                        Self::start(&mut state, run, Some(head), claim == Claim::Advertises);
                    }
                    Answer::Superseded { by } => {
                        state.refusals.insert((run, Refusal::Superseded(by)));
                        *state.phase_mut(run) = Phase::Refused;
                    }
                    Answer::Unknown => match unknown {
                        Unsupported::Remove => {
                            state.older_removed |= claim == Claim::Unclaimed;
                            Self::remove_and_start(
                                &mut state,
                                run,
                                &BTreeSet::from([head]),
                                claim == Claim::Advertises,
                            );
                        }
                        Unsupported::Refuse => {
                            state.refusals.insert((run, Refusal::Unconfirmed));
                            *state.phase_mut(run) = Phase::Refused;
                        }
                    },
                }
            }
            Action::RemoveByHand => {
                state.hooks.remove(&LAST);
                state.removed_by_hand = true;
            }
            Action::Downgrade => state.serves = false,
        }
        Some(state)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        let mut properties = vec![
            Property::always(ONCE_PER_HEAD, |_, state: &State| {
                state.starts.iter().enumerate().all(|(index, start)| {
                    state.starts.iter().skip(index + 1).all(|other| {
                        start.head.is_none()
                            || start.head != other.head
                            || !(start.advertised && other.advertised)
                    })
                })
            }),
            Property::always(STARTS_AFTER_TAKEN, |_, state: &State| {
                state
                    .starts
                    .iter()
                    .all(|start| !start.advertised || start.head.is_none() || start.after_taken)
            }),
            Property::always(ONE_TAKER, |_, state: &State| {
                state.taken.iter().all(|(run, hook)| {
                    state
                        .taken
                        .iter()
                        .all(|(other, other_hook)| other_hook != hook || other == run)
                })
            }),
            Property::always(TAKER_NEVER_SUPERSEDED, |_, state: &State| {
                !state.superseded_taker
            }),
        ];
        properties.extend(sometimes(COVERAGE, self));
        properties
    }
}

impl State {
    fn phase(&self, run: usize) -> &Phase {
        self.runs.get(run).expect("a run")
    }

    fn phase_mut(&mut self, run: usize) -> &mut Phase {
        self.runs.get_mut(run).expect("a run")
    }

    fn sent(&self, run: usize) -> Option<u8> {
        *self.sent.get(run).expect("a run")
    }

    fn sent_mut(&mut self, run: usize) -> &mut Option<u8> {
        self.sent.get_mut(run).expect("a run")
    }

    fn answer(&self, run: usize) -> Option<Answer> {
        *self.answers.get(run).expect("a run")
    }

    fn answer_mut(&mut self, run: usize) -> &mut Option<Answer> {
        self.answers.get_mut(run).expect("a run")
    }
}

const ONCE_PER_HEAD: &str =
    "no two hooks start from one last hook their plans saw on a Server advertising the take";
const STARTS_AFTER_TAKEN: &str = "a run whose plan saw one ended hook on a Server advertising the take starts its own only after that Server answered Taken";
const ONE_TAKER: &str = "no two runs are answered Taken for one hook";
const TAKER_NEVER_SUPERSEDED: &str =
    "the Server never answers Superseded to the run it removed the hook for";

const COVERAGE: &[Coverage<HookInterlock>] = &[
    Coverage {
        name: "the second of two runs that saw one hook is refused, naming the first",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            state
                .refusals
                .iter()
                .any(|(run, refusal)| *refusal == Refusal::Superseded(Some(1 - run)))
        },
    },
    Coverage {
        name: "a hook removed by hand refuses the take, naming no run",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            state
                .refusals
                .iter()
                .any(|(_, refusal)| *refusal == Refusal::Superseded(None))
        },
    },
    Coverage {
        name: "a take resent after its answer was lost is answered Taken",
        on: everywhere,
        omit: None,
        reached: |_, state| state.resend_taken,
    },
    Coverage {
        name: "a take recorded but never removed by a restart goes to the other run",
        on: everywhere,
        omit: None,
        reached: |_, state| state.taken_over,
    },
    Coverage {
        name: "a Server that went back to an older release refuses the hook",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            state
                .refusals
                .iter()
                .any(|(_, refusal)| *refusal == Refusal::Unconfirmed)
        },
    },
    Coverage {
        name: "an older Server's row claims nothing, and the run removes the hook as before",
        on: everywhere,
        omit: None,
        reached: |_, state| state.older_removed,
    },
    Coverage {
        name: "a hook starts after its last one was handed over",
        on: everywhere,
        omit: None,
        reached: |_, state| state.starts.iter().any(|start| start.after_taken),
    },
];

fn story(path: &[(State, Option<Action>)]) -> String {
    let mut story = String::new();
    let mut led_by: Option<Action> = None;
    for (n, (state, action)) in path.iter().enumerate() {
        let what = led_by.map_or_else(|| format!("start, P {:?}", state.holder), reads_as);
        led_by = *action;
        let runs: Vec<String> = state
            .runs
            .iter()
            .enumerate()
            .map(|(run, phase)| format!("D{}[{phase:?}]", run + 1))
            .collect();
        let _ = writeln!(
            story,
            "{n:2}. {what}\n    {} P{{hooks={:?} recorded={:?} serves={}}} answers={:?} starts={:?}",
            runs.join(" "),
            state.hooks,
            state.recorded,
            state.serves,
            state.answers,
            state.starts,
        );
    }
    story
}

fn reads_as(action: Action) -> String {
    match action {
        Action::Plan(run) => format!("D{}: plans, reading P's hooks and row", run + 1),
        Action::Clear(run) => format!("D{}: clears the hooks it saw", run + 1),
        Action::Resend(run) => format!("D{}: resends its take", run + 1),
        Action::End(run) => format!("D{} ends; its sent take may still land", run + 1),
        Action::Receive(run) => format!("P: takes D{}'s request under the claim", run + 1),
        Action::Remove => "P: removes the hook".to_owned(),
        Action::Record => "P: records the take".to_owned(),
        Action::Restart => "P restarts, losing the take under way".to_owned(),
        Action::Lose(run) => format!("P's answer to D{} is lost", run + 1),
        Action::Deliver(run) => format!("D{}: reads P's answer", run + 1),
        Action::RemoveByHand => "an Operator removes H0 by hand".to_owned(),
        Action::Downgrade => "P goes back to a release without the take".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::{Narrated, assert_reached, breaks, check};
    use stateright::Checker;

    impl Narrated for HookInterlock {
        fn story(&self, path: &[(State, Option<Action>)]) -> String {
            story(path)
        }
    }

    fn mutated(mutation: Mutation) -> HookInterlock {
        HookInterlock {
            variant: Variant::Proposed(mutation),
        }
    }

    /// Every interleaving of two runs, lost answers and resends, a dead run's late take, a
    /// restart of P mid-take, a hook removed by hand and a P that goes back to an older
    /// release keeps every property, and every `sometimes` is reached.
    #[test]
    fn a_rollout_s_hook_runs_once() {
        let model = HookInterlock {
            variant: Variant::Shipped,
        };
        let checker = check(model);
        println!("as shipped: {} states", checker.unique_state_count());
        checker.assert_properties();
        assert_reached(COVERAGE, &model, &checker);
    }

    /// Without the take, two runs that planned from the same hook both start theirs: the
    /// second operator's confirm runs the command again.
    #[test]
    fn removing_an_absent_hook_runs_the_rollout_twice() {
        breaks(mutated(Mutation::RemoveConverges), ONCE_PER_HEAD);
    }

    /// With no record of who took the hook, a run whose answer was lost is refused on its
    /// resend.
    #[test]
    fn the_take_is_recorded_for_its_run() {
        breaks(mutated(Mutation::NoRecord), TAKER_NEVER_SUPERSEDED);
    }

    /// Removed before it is recorded, a restart in between refuses the run that took it.
    #[test]
    fn the_take_is_recorded_before_the_removal() {
        breaks(mutated(Mutation::RemoveFirst), TAKER_NEVER_SUPERSEDED);
    }

    /// Read as an older Server, a P that went back to one since the plan lets a run start
    /// its hook after another run took the same last hook.
    #[test]
    fn an_unknown_take_after_an_advertised_plan_refuses() {
        breaks(mutated(Mutation::UnknownIsOlder), STARTS_AFTER_TAKEN);
    }
}
