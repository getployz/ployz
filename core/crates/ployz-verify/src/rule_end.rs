//! One Machine's mark of automatic deploy rule R (`ConsumptionLog::mark_rule`,
//! `consume_rule_proof` and the kept admission's recheck in admission.rs), as the bodies of
//! R reach it in any order, each up to twice, as a replay resends one:
//!
//! - L2, a refresh at generation 2, which a Container is admitted under.
//! - E2, the Revoke, also signed as generation 2, beside the refresh.
//! - L3, Approve again after the Revoke.
//!
//! Each arrival and recheck calls `ployz_decide::rule_mark`. Under Broken the mark keeps only
//! the generation, as before an end beat a live body at its own generation.
//!
//! Out of scope: the signature checks before the mark, and other Machines, each of which
//! decides alone.

use ployz_decide::rule_mark::Mark;
use stateright::{Model, Property};

use crate::harness::Narrated;

const BODIES: [Mark; 3] = [
    Mark {
        generation: 2,
        ended: false,
    },
    Mark {
        generation: 2,
        ended: true,
    },
    Mark {
        generation: 3,
        ended: false,
    },
];
const NAMES: [&str; 3] = ["L2", "E2", "L3"];
const SENDS: u8 = 2;

#[derive(Clone, Copy, Debug, Default)]
struct RuleEnd {
    broken: bool,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct State {
    mark: Option<Mark>,
    sent: [u8; 3],
    ended: bool,
    /// A Container admitted under L2 that still runs.
    kept: bool,
    live_after_end: bool,
    stood_after_end: bool,
    approved_again: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Arrive(usize),
    Recheck,
}

impl RuleEnd {
    fn supersedes(self, mark: Mark, proposed: Mark) -> bool {
        if self.broken {
            proposed.generation < mark.generation
        } else {
            mark.supersedes(proposed)
        }
    }

    fn rises_to(self, mark: Mark, proposed: Mark) -> bool {
        if self.broken {
            proposed.generation > mark.generation
        } else {
            mark.rises_to(proposed)
        }
    }

    fn admits(self, mark: Mark, generation: u64) -> bool {
        if self.broken {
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
        vec![State {
            mark: None,
            sent: [0; 3],
            ended: false,
            kept: false,
            live_after_end: false,
            stood_after_end: false,
            approved_again: false,
        }]
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        for (body, sent) in state.sent.iter().enumerate() {
            if *sent < SENDS {
                actions.push(Action::Arrive(body));
            }
        }
        if state.kept {
            actions.push(Action::Recheck);
        }
    }

    fn next_state(&self, state: &State, action: Action) -> Option<State> {
        let mut next = state.clone();
        match action {
            Action::Arrive(body) => {
                *next.sent.get_mut(body)? += 1;
                let proposed = *BODIES.get(body)?;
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
                if proposed.ended {
                    next.ended = true;
                } else if proposed.generation == 2 {
                    next.kept = true;
                    next.live_after_end |= state.ended;
                } else {
                    next.approved_again |= state.ended;
                }
            }
            Action::Recheck => {
                let stands = state.mark.is_some_and(|mark| self.admits(mark, 2));
                next.kept = stands;
                next.stood_after_end |= stands && state.ended;
            }
        }
        Some(next)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::always("no refresh deploys after the revoke", |_, state: &State| {
                !state.live_after_end
            }),
            Property::always(
                "no Container under the refresh stands after the revoke",
                |_, state: &State| !state.stood_after_end,
            ),
            Property::sometimes(
                "the refresh deploys before the revoke",
                |_, state: &State| state.kept && !state.ended,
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
                    Action::Arrive(body) => {
                        format!(
                            "{} arrives at mark {:?}",
                            NAMES.get(body).unwrap_or(&"?"),
                            state.mark
                        )
                    }
                    Action::Recheck => {
                        format!("recheck the Container under L2 at mark {:?}", state.mark)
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
        let checker = check(RuleEnd::default());
        checker.assert_properties();
    }

    #[test]
    fn a_mark_of_generations_alone_lets_a_replayed_refresh_undo_the_revoke() {
        let broken = RuleEnd { broken: true };
        breaks(broken, "no refresh deploys after the revoke");
        breaks(
            broken,
            "no Container under the refresh stands after the revoke",
        );
    }
}
