use stateright::{Checker, HasDiscoveries, Model, Property};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
enum Local {
    #[default]
    Old,
    Importing,
    Ready,
    Accepted,
    Active,
    Aborted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Outcome {
    Abort,
    Commit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
struct State {
    local: [Local; 2],
    connected: [bool; 2],
    receipts: [bool; 2],
    staging: Option<Outcome>,
    durable: Option<Outcome>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Action {
    Partition(usize),
    Advance(usize),
    Restart(usize),
    Decide(Outcome),
    Save,
    Recover,
}

#[derive(Clone, Copy)]
enum Rule {
    JournalFirst,
    SendEarly,
    PartialReceipts,
    ReceiptBeforeSync,
}

const SAFE: &str = "no old writer can run after a switch";
const FINAL: &str = "a local decision has the same durable customer decision";

impl Model for Rule {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        vec![State::default()]
    }

    fn actions(&self, _: &State, out: &mut Vec<Action>) {
        use Action::*;
        out.extend([
            Decide(Outcome::Abort),
            Decide(Outcome::Commit),
            Save,
            Recover,
        ]);
        for i in 0..2 {
            out.extend([Partition(i), Advance(i), Restart(i)]);
        }
    }

    fn next_state(&self, last: &State, action: Action) -> Option<State> {
        use Action::*;
        use Local::*;
        use Outcome::*;
        let mut next = *last;
        let verdict = last.durable.or(if matches!(self, Self::SendEarly) {
            last.staging
        } else {
            None
        });
        match action {
            Partition(i) => {
                let connected = next.connected.get_mut(i)?;
                *connected = !*connected;
            }
            Restart(i) if last.local.get(i)? == &Importing => *next.local.get_mut(i)? = Old,
            Advance(i) => {
                let local = next.local.get_mut(i)?;
                let received = next.receipts.get_mut(i)?;
                match (verdict, *local) {
                    (_, Accepted) => *local = Active,
                    _ if !*last.connected.get(i)? => return None,
                    (Some(Abort), Old | Importing | Ready) => *local = Aborted,
                    (Some(Commit), Ready) => *local = Accepted,
                    (None, Old) => {
                        *local = Importing;
                        if matches!(self, Self::ReceiptBeforeSync) {
                            *received = true;
                        }
                    }
                    (None, Importing) => *local = Ready,
                    (None, Ready) => *received = true,
                    _ => return None,
                }
            }
            Decide(choice) if last.durable.is_none() && last.staging.is_none() => {
                if choice == Commit
                    && !(last.receipts == [true; 2]
                        || matches!(self, Self::PartialReceipts) && last.receipts.contains(&true))
                {
                    return None;
                }
                next.staging = Some(choice);
            }
            Save => next.durable = Some(next.staging.take()?),
            Recover => next.staging = None,
            Restart(_) | Decide(_) => return None,
        }
        (next != *last).then_some(next)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        use Local::*;
        vec![
            Property::always(SAFE, |_, s: &State| {
                !s.local.contains(&Active)
                    || s.local
                        .iter()
                        .all(|l| matches!(l, Active | Accepted | Ready))
            }),
            Property::always(FINAL, |_, s: &State| {
                s.local.iter().all(|l| match l {
                    Active | Accepted => s.durable == Some(Outcome::Commit),
                    Aborted => s.durable == Some(Outcome::Abort),
                    Old | Importing | Ready => true,
                })
            }),
            Property::sometimes("both continue forward", |_, s: &State| {
                s.local == [Active; 2]
            }),
            Property::sometimes("both remain on old", |_, s: &State| s.local == [Aborted; 2]),
            Property::sometimes("one disconnected after commit", |_, s: &State| {
                s.local == [Active, Ready] && !s.connected[1]
            }),
        ]
    }
}

#[test]
fn an_interrupted_migration_has_one_writable_generation() {
    let verified = Rule::JournalFirst
        .checker()
        .finish_when(HasDiscoveries::AnyOf(BTreeSet::new()))
        .spawn_bfs()
        .join();
    verified.assert_properties();
    println!(
        "{} distinct migration states",
        verified.unique_state_count()
    );
    for (rule, property) in [
        (Rule::SendEarly, FINAL),
        (Rule::PartialReceipts, SAFE),
        (Rule::ReceiptBeforeSync, SAFE),
    ] {
        let broken = rule.checker().spawn_bfs().join();
        assert!(broken.discovery(property).is_some());
    }
}
