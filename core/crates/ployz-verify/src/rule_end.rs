//! One Machine's mark of an automatic deploy rule (`ConsumptionLog::mark_rule` and
//! `consume_rule_proof`), as a refresh and a Revoke signed at one generation, and Approve
//! again after them, reach it in any order, each up to twice. The Revoke and Approve again
//! may also arrive as rules the Machine only holds (`LocalMachine::hold_rule`, or another
//! Server's), which raise no mark and which `LocalMachine::mark_rule` checks before the mark.
//!
//! A refresh let through leaves one copy: admitted while its image pulls, then created
//! (`AdmittedSpec::still_holds`), then started (`LocalMachine::operator_start_refusal`), then
//! started again whenever it stops. `Standing::rule_live` decides the first two; a copy that
//! ran asks nothing of its rule. A run may hold that copy out of rotation, and it may stop
//! In or Held. Cloud asks for another of it with nothing signed, which
//! `LocalMachine::find_rule_copy` answers. That other copy is created whatever became of the
//! rule since, and first starts under a live rule or while the first still serves
//! (`LocalMachine::first_run_refusal`).

use ployz_decide::rule_mark::Mark;
use stateright::{Model, Property};

use crate::harness::Narrated;

const SENDS: u8 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Body {
    Refresh,
    Revoke,
    ApproveAgain,
}

impl Body {
    const ALL: [Self; 3] = [Self::Refresh, Self::Revoke, Self::ApproveAgain];

    const fn mark(self) -> Mark {
        match self {
            Self::Refresh => Mark {
                generation: 2,
                ended: false,
            },
            Self::Revoke => Mark {
                generation: 2,
                ended: true,
            },
            Self::ApproveAgain => Mark {
                generation: 3,
                ended: false,
            },
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct RuleEnd {
    generations_only: bool,
    held_unchecked: bool,
    first_start_unchecked: bool,
    restart_reads_mark: bool,
    repeats_held: bool,
    repeats_stopped: bool,
    repeat_waits_on_rule: bool,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Copy {
    Pulling,
    Created,
    Ran { held: bool, running: bool },
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum UnsignedRepeat {
    Created,
    Ran,
}

#[derive(Clone, Debug, Default, Hash, PartialEq, Eq)]
struct State {
    mark: Option<Mark>,
    held: Option<Mark>,
    refreshes: u8,
    revokes: u8,
    approvals: u8,
    revoked: bool,
    copy: Option<Copy>,
    repeat: Option<UnsignedRepeat>,
    refresh_after_revoke: bool,
    first_ran_superseded: bool,
    restart_refused: bool,
    restarted_after_revoke: bool,
    approved_again: bool,
    repeated_unserved: bool,
    repeated_after_revoke: bool,
    repeat_refused: bool,
    repeat_ran_after_revoke: bool,
}

impl State {
    const fn sent(&self, body: Body) -> u8 {
        match body {
            Body::Refresh => self.refreshes,
            Body::Revoke => self.revokes,
            Body::ApproveAgain => self.approvals,
        }
    }

    /// Whether a person's newer answer reached this Machine, marked or only held.
    fn superseded(&self) -> bool {
        self.revoked || self.approvals > 0
    }

    const fn serves(&self) -> bool {
        matches!(
            self.copy,
            Some(Copy::Ran {
                held: false,
                running: true,
            })
        )
    }

    fn send(&mut self, body: Body) -> &mut u8 {
        match body {
            Body::Refresh => &mut self.refreshes,
            Body::Revoke => &mut self.revokes,
            Body::ApproveAgain => &mut self.approvals,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Arrive(Body),
    Hold(Body),
    Create,
    Start,
    Restart,
    Stop,
    HoldCopy,
    Route,
    Repeat,
    StartRepeat,
}

impl RuleEnd {
    fn supersedes(self, mark: Mark, proposed: Mark) -> bool {
        if self.generations_only {
            proposed.generation < mark.generation
        } else {
            mark.supersedes(proposed)
        }
    }

    fn rises_to(self, mark: Mark, proposed: Mark) -> bool {
        if self.generations_only {
            proposed.generation > mark.generation
        } else {
            mark.rises_to(proposed)
        }
    }

    fn admits(self, mark: Mark, generation: u64) -> bool {
        if self.generations_only {
            mark.generation == generation
        } else {
            mark.admits(generation)
        }
    }

    /// `LocalMachine::find_rule_copy`.
    fn finds_rule_copy(self, state: &State) -> bool {
        matches!(state.copy, Some(Copy::Ran { held, running })
            if (self.repeats_held || !held) && (self.repeats_stopped || running))
    }

    /// `Standing::rule_live` for the refresh's generation.
    fn live(self, state: &State) -> bool {
        let refresh = Body::Refresh.mark();
        (self.held_unchecked || state.held.is_none_or(|held| !held.supersedes(refresh)))
            && state
                .mark
                .is_some_and(|mark| self.admits(mark, refresh.generation))
    }
}

impl Model for RuleEnd {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        vec![State::default()]
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        for body in Body::ALL {
            if state.sent(body) < SENDS {
                actions.push(Action::Arrive(body));
                if body != Body::Refresh {
                    actions.push(Action::Hold(body));
                }
            }
        }
        if state.repeat == Some(UnsignedRepeat::Created) {
            actions.push(Action::StartRepeat);
        }
        match state.copy {
            None => {}
            Some(Copy::Pulling) => actions.push(Action::Create),
            Some(Copy::Created) => actions.push(Action::Start),
            Some(Copy::Ran { held, running }) => {
                actions.push(Action::Repeat);
                actions.push(if running {
                    Action::Stop
                } else {
                    Action::Restart
                });
                if !held {
                    actions.push(Action::HoldCopy);
                } else if running {
                    actions.push(Action::Route);
                }
            }
        }
    }

    fn next_state(&self, state: &State, action: Action) -> Option<State> {
        let mut next = state.clone();
        match action {
            Action::Arrive(body) => {
                *next.send(body) += 1;
                let proposed = body.mark();
                if !self.held_unchecked && state.held.is_some_and(|held| held.supersedes(proposed))
                {
                    return Some(next);
                }
                if let Some(mark) = state.mark {
                    if self.supersedes(mark, proposed) {
                        return Some(next);
                    }
                    if self.rises_to(mark, proposed) {
                        next.mark = Some(proposed);
                    }
                } else {
                    next.mark = Some(proposed);
                }
                match body {
                    Body::Revoke => next.revoked = true,
                    Body::Refresh => {
                        next.copy = next.copy.or(Some(Copy::Pulling));
                        next.refresh_after_revoke |= state.revoked;
                    }
                    Body::ApproveAgain => next.approved_again |= state.revoked,
                }
            }
            Action::Hold(body) => {
                *next.send(body) += 1;
                let proposed = body.mark();
                if state
                    .held
                    .is_none_or(|held| held.generation < proposed.generation)
                {
                    next.held = Some(proposed);
                    next.revoked |= body == Body::Revoke;
                }
            }
            Action::Create => next.copy = self.live(state).then_some(Copy::Created),
            Action::Start => {
                if self.first_start_unchecked || self.live(state) {
                    next.copy = Some(Copy::Ran {
                        held: false,
                        running: true,
                    });
                    next.first_ran_superseded |= state.superseded();
                }
            }
            Action::Restart => {
                if self.restart_reads_mark && !self.live(state) {
                    next.restart_refused = true;
                } else {
                    if let Some(Copy::Ran { running, .. }) = &mut next.copy {
                        *running = true;
                    }
                    next.restarted_after_revoke |= state.mark.is_some_and(|mark| mark.ended);
                }
            }
            Action::Stop => {
                if let Some(Copy::Ran { running, .. }) = &mut next.copy {
                    *running = false;
                }
            }
            Action::HoldCopy | Action::Route => {
                if let Some(Copy::Ran { held, .. }) = &mut next.copy {
                    *held = action == Action::HoldCopy;
                }
            }
            Action::Repeat => {
                if self.finds_rule_copy(state) {
                    next.repeat = next.repeat.or(Some(UnsignedRepeat::Created));
                    next.repeated_unserved |= !state.serves();
                    next.repeated_after_revoke |= state.revoked;
                }
            }
            Action::StartRepeat => {
                let repeats = self.finds_rule_copy(state) && !self.repeat_waits_on_rule;
                if self.first_start_unchecked || self.live(state) || repeats {
                    next.repeat = Some(UnsignedRepeat::Ran);
                    next.first_ran_superseded |= state.superseded() && !state.serves();
                    next.repeat_ran_after_revoke |= state.revoked;
                } else {
                    next.repeat_refused |= state.serves();
                }
            }
        }
        Some(next)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::always("no refresh deploys after the revoke", |_, state: &State| {
                !state.refresh_after_revoke
            }),
            Property::always(FIRST_RUN_IS_LIVE, |_, state: &State| {
                !state.first_ran_superseded
            }),
            Property::always(RAN_KEEPS_STARTING, |_, state: &State| {
                !state.restart_refused
            }),
            Property::always(ONLY_SERVED_REPEATS, |_, state: &State| {
                !state.repeated_unserved
            }),
            Property::always(SERVED_MOVES, |_, state: &State| !state.repeat_refused),
            Property::sometimes(
                "another copy of what serves first runs after the revoke",
                |_, state: &State| state.repeat_ran_after_revoke,
            ),
            Property::sometimes(
                "the refresh deploys before the revoke",
                |_, state: &State| matches!(state.copy, Some(Copy::Ran { .. })) && !state.revoked,
            ),
            Property::sometimes(
                "a copy that serves gets another after the revoke",
                |_, state: &State| state.repeated_after_revoke,
            ),
            Property::sometimes(
                "a copy that ran starts again after the revoke reached the mark",
                |_, state: &State| state.restarted_after_revoke,
            ),
            Property::sometimes(
                "approve again deploys after the revoke",
                |_, state: &State| state.approved_again,
            ),
        ]
    }
}

const FIRST_RUN_IS_LIVE: &str = "no copy runs for the first time once a revoke or a newer approval is here, unless one like it serves";
const RAN_KEEPS_STARTING: &str = "a copy that ran starts again whatever became of its rule";
const ONLY_SERVED_REPEATS: &str =
    "with nothing signed, only a copy running in rotation gets another";
const SERVED_MOVES: &str = "another copy of what serves first starts whatever became of its rule";

impl Narrated for RuleEnd {
    fn story(&self, path: &[(State, Option<Action>)]) -> String {
        path.iter()
            .filter_map(|(state, action)| {
                action.map(|action| match action {
                    Action::Arrive(body) => format!(
                        "{body:?} arrives at mark {:?}, holding {:?}",
                        state.mark, state.held
                    ),
                    Action::Hold(body) => {
                        format!("{body:?} is held at mark {:?}", state.mark)
                    }
                    Action::Create => format!(
                        "create the refresh's copy at mark {:?}, holding {:?}",
                        state.mark, state.held
                    ),
                    Action::Start => format!(
                        "start it for the first time at mark {:?}, holding {:?}",
                        state.mark, state.held
                    ),
                    Action::Restart => format!("start it again at mark {:?}", state.mark),
                    Action::Stop => "it stops".to_owned(),
                    Action::HoldCopy => "a run holds it".to_owned(),
                    Action::Route => "its run puts it back In".to_owned(),
                    Action::Repeat => {
                        format!("Cloud asks for another of {:?}, nothing signed", state.copy)
                    }
                    Action::StartRepeat => format!(
                        "start the other for the first time at mark {:?}, holding {:?}, beside {:?}",
                        state.mark, state.held, state.copy
                    ),
                })
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[cfg(test)]
mod tests {
    use stateright::Checker;

    use super::*;
    use crate::harness::{breaks, check};

    #[test]
    fn an_end_holds_against_a_refresh_at_its_generation() {
        check(RuleEnd::default()).assert_properties();
    }

    #[test]
    fn a_mark_of_generations_alone_lets_a_replayed_refresh_undo_the_revoke() {
        let old = RuleEnd {
            generations_only: true,
            ..RuleEnd::default()
        };
        breaks(old, "no refresh deploys after the revoke");
        breaks(old, FIRST_RUN_IS_LIVE);
    }

    #[test]
    fn a_copy_that_never_ran_waits_on_its_rule() {
        breaks(
            RuleEnd {
                first_start_unchecked: true,
                ..RuleEnd::default()
            },
            FIRST_RUN_IS_LIVE,
        );
    }

    #[test]
    fn a_restart_that_reads_the_mark_loses_a_copy_that_ran() {
        breaks(
            RuleEnd {
                restart_reads_mark: true,
                ..RuleEnd::default()
            },
            RAN_KEEPS_STARTING,
        );
    }

    #[test]
    fn another_copy_that_waits_on_its_rule_never_replaces_the_one_that_serves() {
        breaks(
            RuleEnd {
                repeat_waits_on_rule: true,
                ..RuleEnd::default()
            },
            SERVED_MOVES,
        );
    }

    #[test]
    fn a_copy_held_or_stopped_makes_no_other() {
        for broken in [
            RuleEnd {
                repeats_held: true,
                ..RuleEnd::default()
            },
            RuleEnd {
                repeats_stopped: true,
                ..RuleEnd::default()
            },
        ] {
            breaks(broken, ONLY_SERVED_REPEATS);
            breaks(broken, FIRST_RUN_IS_LIVE);
        }
    }

    #[test]
    fn a_held_revoke_nothing_checks_lets_a_replayed_refresh_deploy() {
        breaks(
            RuleEnd {
                held_unchecked: true,
                ..RuleEnd::default()
            },
            "no refresh deploys after the revoke",
        );
    }
}
