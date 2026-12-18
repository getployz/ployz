use ployz_decide::session_version::{self, Window};
use stateright::{Model, Property};

use crate::harness::Narrated;

const MACHINES: u8 = 2;
const VERSIONS: u8 = 2;

#[derive(Clone, Copy, Debug, Default)]
struct SessionVersion {
    any_after_window: bool,
    evidence_before_check: bool,
}

#[derive(Clone, Debug, Default, Hash, PartialEq, Eq)]
struct State {
    over: u8,
    evidence: u8,
    admitted_live: u8,
    replay_admitted: bool,
    placed_after: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Over(u8),
    Admit {
        machine: u8,
        version: u8,
        records: bool,
    },
}

const fn has(set: u8, at: u8) -> bool {
    set & (1 << at) != 0
}

impl SessionVersion {
    fn admits(self, window: Window, evidence: bool) -> bool {
        self.any_after_window || session_version::admits(window, evidence)
    }
}

impl Model for SessionVersion {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        vec![State::default()]
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        for machine in 0..MACHINES {
            if !has(state.over, machine) {
                actions.push(Action::Over(machine));
            }
            for version in 0..VERSIONS {
                for records in [true, false] {
                    actions.push(Action::Admit {
                        machine,
                        version,
                        records,
                    });
                }
            }
        }
    }

    fn next_state(&self, state: &State, action: Action) -> Option<State> {
        let mut next = state.clone();
        match action {
            Action::Over(machine) => next.over |= 1 << machine,
            Action::Admit {
                machine,
                version,
                records,
            } => {
                let window = if has(state.over, machine) {
                    Window::Over
                } else {
                    Window::Live
                };
                if self.evidence_before_check && records {
                    next.evidence |= 1 << version;
                }
                if !self.admits(window, has(state.evidence, version)) {
                    return (next != *state).then_some(next);
                }
                if session_version::leaves_evidence(window, records) {
                    next.evidence |= 1 << version;
                }
                match window {
                    Window::Live => next.admitted_live |= 1 << version,
                    Window::Over if has(state.admitted_live, version) => next.placed_after = true,
                    Window::Over => next.replay_admitted = true,
                }
            }
        }
        (next != *state).then_some(next)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::always(
                "after its window a Machine admits only a version a Member admitted in it",
                |_, state: &State| !state.replay_admitted,
            ),
            Property::sometimes(
                "a version admitted in its window is placed anew after it",
                |_, state: &State| state.placed_after,
            ),
        ]
    }
}

impl Narrated for SessionVersion {
    fn story(&self, path: &[(State, Option<Action>)]) -> String {
        path.iter()
            .filter_map(|(state, action)| {
                action.map(|action| match action {
                    Action::Over(machine) => format!("the session is over on Machine {machine}"),
                    Action::Admit {
                        machine,
                        version,
                        records,
                    } => format!(
                        "Machine {machine} is asked to admit version {version} (records: {records}) \
                         with evidence {:?}",
                        format!("{:02b}", state.evidence)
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
    fn a_replay_after_the_window_needs_a_members_admission_in_it() {
        check(SessionVersion::default()).assert_properties();
    }

    #[test]
    fn admitting_any_version_after_the_window_lets_cloud_replay_one() {
        breaks(
            SessionVersion {
                any_after_window: true,
                ..SessionVersion::default()
            },
            "after its window a Machine admits only a version a Member admitted in it",
        );
    }

    #[test]
    fn evidence_written_before_the_check_lets_cloud_replay_one() {
        breaks(
            SessionVersion {
                evidence_before_check: true,
                ..SessionVersion::default()
            },
            "after its window a Machine admits only a version a Member admitted in it",
        );
    }
}
