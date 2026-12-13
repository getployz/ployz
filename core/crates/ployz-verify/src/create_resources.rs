//! Three creates share one config and two bridge slots. Docker can list a
//! pinned address before it answers. A successful answer precedes the spec
//! write. Each request resolves and a rollback removes any orphan it made.
use crate::harness;
use stateright::{Checker, Model, Property};

#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
enum Create {
    #[default]
    Idle,
    Materialized,
    Submitted,
    Listed,
    Answered,
    Recorded,
}

#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
struct State {
    creates: [Create; 3],
    file: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Policy {
    ActivePathsAndUnlisted,
    DockerOnly,
    CountListedTwice,
    SpecsOnly,
    ReleaseAfterGc,
}

use Create::{Answered, Idle, Listed, Materialized, Recorded, Submitted};

impl Policy {
    fn room(self, state: &State) -> bool {
        let mut used = 0;
        for create in state.creates {
            used += usize::from(matches!(create, Listed | Answered | Recorded));
            used += usize::from(match self {
                Self::DockerOnly => false,
                Self::CountListedTwice => matches!(create, Submitted | Listed),
                Self::ActivePathsAndUnlisted | Self::SpecsOnly | Self::ReleaseAfterGc => {
                    create == Submitted
                }
            });
        }
        used < 2
    }
}

const CAPACITY: &str = "the last slot admits just one create and is available until then";
const CONFIG: &str = "the config lasts through every create and is reclaimed after the last";

impl Model for Policy {
    type State = State;
    type Action = (usize, Create);

    fn init_states(&self) -> Vec<State> {
        vec![State::default()]
    }

    fn actions(&self, s: &State, out: &mut Vec<Self::Action>) {
        for (i, create) in s.creates.into_iter().enumerate() {
            if create != Idle {
                out.push((i, Idle));
            }
            let next = match create {
                Idle => Materialized,
                Materialized if self.room(s) => Submitted,
                Submitted => Listed,
                Listed => Answered,
                Answered => Recorded,
                Materialized | Recorded => continue,
            };
            out.push((i, next));
        }
    }

    fn next_state(&self, s: &State, (i, stage): Self::Action) -> Option<State> {
        let mut next = *s;
        let previous = std::mem::replace(next.creates.get_mut(i)?, stage);
        match stage {
            Materialized => next.file = true,
            Idle => {
                let held = match self {
                    Self::SpecsOnly => next.creates.contains(&Recorded),
                    Self::ReleaseAfterGc if previous != Recorded => true,
                    Self::ActivePathsAndUnlisted
                    | Self::DockerOnly
                    | Self::CountListedTwice
                    | Self::ReleaseAfterGc => next.creates.iter().any(|create| *create != Idle),
                };
                next.file &= held;
            }
            Submitted | Listed | Answered | Recorded => {}
        }
        Some(next)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::always(CAPACITY, |policy, s: &State| {
                let admitted = s
                    .creates
                    .iter()
                    .filter(|create| !matches!(create, Idle | Materialized))
                    .count();
                admitted <= 2 && policy.room(s) == (admitted < 2)
            }),
            Property::always(CONFIG, |_, s: &State| s.file == (s.creates != [Idle; 3])),
            Property::sometimes("one create listed, another pending", |_, s: &State| {
                s.creates == [Listed, Submitted, Materialized]
            }),
        ]
    }
}

#[test]
fn config_and_capacity_survive_overlapping_creates_and_failures() {
    let checked = harness::check(Policy::ActivePathsAndUnlisted);
    checked.assert_properties();
    println!("{} create states", checked.unique_state_count());
    for (broken, property) in [
        (Policy::DockerOnly, CAPACITY),
        (Policy::CountListedTwice, CAPACITY),
        (Policy::SpecsOnly, CONFIG),
        (Policy::ReleaseAfterGc, CONFIG),
    ] {
        assert!(harness::check(broken).discovery(property).is_some());
    }
}
