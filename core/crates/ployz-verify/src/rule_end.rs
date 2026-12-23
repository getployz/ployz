//! One Machine's mark of an automatic deploy rule (`ConsumptionLog::mark_rule`,
//! `consume_rule_proof` and the kept admission's recheck in admission.rs), as a refresh and
//! a Revoke signed at one generation, and Approve again after them, reach it in any order,
//! each up to twice. The Revoke and Approve again may also arrive as rules the Machine only
//! holds (`LocalMachine::hold_rule`, or another Server's), which raise no mark and which
//! `LocalMachine::mark_rule` checks before the mark.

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
}

#[derive(Clone, Debug, Default, Hash, PartialEq, Eq)]
struct State {
    mark: Option<Mark>,
    held: Option<Mark>,
    refreshes: u8,
    revokes: u8,
    approvals: u8,
    revoked: bool,
    mark_revoked: bool,
    refresh_container_runs: bool,
    refresh_after_revoke: bool,
    container_stood_after_revoke: bool,
    approved_again: bool,
}

impl State {
    const fn sent(&self, body: Body) -> u8 {
        match body {
            Body::Refresh => self.refreshes,
            Body::Revoke => self.revokes,
            Body::ApproveAgain => self.approvals,
        }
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
    Recheck,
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
        if state.refresh_container_runs {
            actions.push(Action::Recheck);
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
                    Body::Revoke => {
                        next.revoked = true;
                        next.mark_revoked = true;
                    }
                    Body::Refresh => {
                        next.refresh_container_runs = true;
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
            Action::Recheck => {
                let stands = state
                    .mark
                    .is_some_and(|mark| self.admits(mark, Body::Refresh.mark().generation));
                next.refresh_container_runs = stands;
                next.container_stood_after_revoke |= stands && state.mark_revoked;
            }
        }
        Some(next)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::always("no refresh deploys after the revoke", |_, state: &State| {
                !state.refresh_after_revoke
            }),
            Property::always(
                "no Container under the refresh stands after the revoke reaches the mark",
                |_, state: &State| !state.container_stood_after_revoke,
            ),
            Property::sometimes(
                "the refresh deploys before the revoke",
                |_, state: &State| state.refresh_container_runs && !state.revoked,
            ),
            Property::sometimes(
                "a copy made before a held revoke still stands",
                |_, state: &State| {
                    state.refresh_container_runs && state.revoked && !state.mark_revoked
                },
            ),
            Property::sometimes(
                "approve again deploys after the revoke",
                |_, state: &State| state.approved_again,
            ),
        ]
    }
}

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
                    Action::Recheck => {
                        format!("recheck the refresh's Container at mark {:?}", state.mark)
                    }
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
        breaks(
            old,
            "no Container under the refresh stands after the revoke reaches the mark",
        );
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
