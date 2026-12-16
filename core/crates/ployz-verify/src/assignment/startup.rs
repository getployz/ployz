//! Enrollment writes a signed empty members.json before installing the Machine
//! record. Each atomic history replacement precedes the digest/length edit.
//! One crash per run. Damage replaces a stopped installation's history only.
//! The record itself and signature verification are trusted inputs.

use super::{Checker, Model, Narrated, Property, Variant, harness};

#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
enum History {
    #[default]
    Missing,
    Empty,
    Granted,
    Withdrawn,
    Foreign,
    Divergent,
    Truncated,
}

#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
enum Phase {
    #[default]
    Enrolling,
    Running,
    Checkpointing,
    Down,
    Refused,
}

#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
struct State {
    phase: Phase,
    history: History,
    checkpoint: Option<History>,
    crashed_at: Option<(Phase, History)>,
    damaged: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    WriteEmpty,
    Install,
    Grant,
    Forget,
    Checkpoint,
    Crash,
    Replace(History),
    Restart,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fault {
    InstallBeforeHistory,
    AdmitBeforeInstall,
    ResetMissing,
    IgnoreRollback,
    TrustLength,
    RejectExtension,
    CheckpointFirst,
}

#[derive(Clone, Copy, Debug, Default)]
struct Startup(Variant<Fault>);

const AVAILABLE: &str = "intact installations recover including a signed extension";
const PRESERVED: &str = "restart refuses lost, foreign, truncated or reverted history";
const ORDER: &str = "installation and checkpoints never precede signed evidence";
const ADMISSION: &str = "a grant requires an installed identity";
const RECOVERED: &str = "interrupted fresh enrollment can finish without grants";
const EXTENDED: &str = "restart checkpoints a withdrawal left ahead of the record";

impl Model for Startup {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        vec![State::default()]
    }

    fn actions(&self, s: &State, actions: &mut Vec<Action>) {
        use Action::*;
        use History::*;
        use Phase::*;
        match s.phase {
            Down => {
                actions.push(Restart);
                if let Some(checkpoint) = s.checkpoint
                    && !s.damaged
                {
                    actions.extend([Replace(Missing), Replace(Foreign), Replace(Truncated)]);
                    if checkpoint != Empty {
                        actions.extend([Replace(Empty), Replace(Divergent)]);
                    }
                    if checkpoint == Withdrawn {
                        actions.push(Replace(Granted));
                    }
                }
                return;
            }
            Refused => return,
            Enrolling => {
                if s.history == Missing && self.0.proposal() != Some(Fault::InstallBeforeHistory) {
                    actions.push(WriteEmpty);
                } else {
                    actions.push(Install);
                    if self.0.proposal() == Some(Fault::AdmitBeforeInstall) {
                        actions.push(Grant);
                    }
                }
            }
            Running => match s.history {
                Empty => actions.push(Grant),
                Granted => actions.push(Forget),
                Missing | Withdrawn | Foreign | Divergent | Truncated => {}
            },
            Checkpointing => actions.push(Checkpoint),
        }
        if s.crashed_at.is_none() {
            actions.push(Crash);
        }
    }

    fn next_state(&self, last: &State, action: Action) -> Option<State> {
        use Action::*;
        use Fault::*;
        use History::*;
        use Phase::*;
        let fault = self.0.proposal();
        let mut s = *last;
        match action {
            WriteEmpty => s.history = Empty,
            Install => {
                s.checkpoint = Some(Empty);
                s.phase = Running;
            }
            Grant | Forget => {
                let next = if action == Grant { Granted } else { Withdrawn };
                if fault == Some(CheckpointFirst) {
                    s.checkpoint = Some(next);
                } else {
                    s.history = next;
                }
                s.phase = Checkpointing;
            }
            Checkpoint => {
                s.checkpoint = Some(s.history);
                s.phase = Running;
            }
            Crash => {
                s.crashed_at = Some((s.phase, s.history));
                s.phase = Down;
            }
            Replace(history) => {
                s.history = history;
                s.damaged = true;
            }
            Restart => {
                s.phase = match (s.checkpoint, s.history) {
                    (None, Missing | Empty) => Enrolling,
                    (Some(expected), actual) if expected == actual => Running,
                    (Some(Empty), Granted) | (Some(Granted), Withdrawn)
                        if fault != Some(RejectExtension) =>
                    {
                        Checkpointing
                    }
                    (_, Missing) if fault == Some(ResetMissing) => Enrolling,
                    (_, Empty | Granted) if fault == Some(IgnoreRollback) => Running,
                    (_, Divergent) if fault == Some(TrustLength) => Running,
                    _ => Refused,
                };
            }
        }
        Some(s)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        use History::*;
        use Phase::*;
        vec![
            Property::always(AVAILABLE, |_, s: &State| s.damaged || s.phase != Refused),
            Property::always(PRESERVED, |_, s: &State| {
                !s.damaged || matches!(s.phase, Down | Refused)
            }),
            Property::always(ORDER, |_, s: &State| {
                s.damaged
                    || match s.checkpoint {
                        None => true,
                        Some(Empty) => matches!(s.history, Empty | Granted),
                        Some(Granted) => matches!(s.history, Granted | Withdrawn),
                        Some(Withdrawn) => s.history == Withdrawn,
                        Some(Missing | Foreign | Divergent | Truncated) => false,
                    }
            }),
            Property::always(ADMISSION, |_, s: &State| {
                s.checkpoint.is_some() || matches!(s.history, Missing | Empty)
            }),
            Property::eventually("an intact installation reaches service", |_, s: &State| {
                s.damaged || s.phase == Running
            }),
            Property::sometimes(RECOVERED, |_, s: &State| {
                s.crashed_at == Some((Enrolling, Empty)) && s.phase == Running && s.history == Empty
            }),
            Property::sometimes(EXTENDED, |_, s: &State| {
                s.crashed_at == Some((Checkpointing, Withdrawn))
                    && s.phase == Running
                    && s.checkpoint == Some(Withdrawn)
            }),
        ]
    }
}

impl Narrated for Startup {
    fn story(&self, path: &[(State, Option<Action>)]) -> String {
        path.iter()
            .filter_map(|(_, action)| action.map(|a| format!("{a:?}")))
            .collect::<Vec<_>>()
            .join(" -> ")
    }
}

#[test]
fn first_start_survives_an_interrupted_batch_without_resetting_history() {
    use Fault::*;
    let model = Startup::default();
    let checker = harness::check(model);
    println!(
        "startup: {} states, maximum depth {}",
        checker.unique_state_count(),
        checker.max_depth()
    );
    checker.assert_properties();
    for witness in [RECOVERED, EXTENDED] {
        harness::breaks(model, witness);
    }
    for (fault, property) in [
        (InstallBeforeHistory, ORDER),
        (AdmitBeforeInstall, ADMISSION),
        (ResetMissing, PRESERVED),
        (IgnoreRollback, PRESERVED),
        (TrustLength, PRESERVED),
        (RejectExtension, AVAILABLE),
        (CheckpointFirst, ORDER),
    ] {
        harness::breaks(Startup(Variant::Proposed(fault)), property);
    }
}
