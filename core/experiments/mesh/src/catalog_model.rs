//! Any fragments may be delayed or redelivered, including an entire old snapshot
//! after a newer withdrawal. The install step is one SQLite transaction.
use super::{Applied, Entries, Summary, assess, hash};
use stateright::{Checker, HasDiscoveries, Model, Property};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Route {
    Old,
    Signed,
    Gone,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct View {
    route: Route,
    protected: bool,
}

impl View {
    fn at(version: u8) -> Self {
        match version {
            1 => Self {
                route: Route::Old,
                protected: false,
            },
            2 => Self {
                route: Route::Signed,
                protected: true,
            },
            3 => Self {
                route: Route::Gone,
                protected: true,
            },
            _ => unreachable!(),
        }
    }

    fn entries(self) -> Entries {
        let mut rows = Entries::new();
        if self.route != Route::Gone {
            rows.insert("copy".into(), format!("{:?}", self.route));
        }
        if self.protected {
            rows.insert("signed-service".into(), "1".into());
        }
        rows
    }

    fn summary(version: u8) -> Summary {
        let bytes = serde_json::to_vec(&Self::at(version).entries()).unwrap();
        Summary {
            binding: "roster".into(),
            revision: i64::from(version),
            hash: hash(&bytes),
        }
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct State {
    connected: bool,
    header: u8,
    pending: View,
    serving: View,
    installed: u8,
    highest: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Partition,
    Restart,
    Row(Route),
    Guard(bool),
    Header(u8),
    Install,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Policy {
    Verified,
    NoHash,
    LoseFloor,
    LoseProtection,
}

const COMPLETE: &str = "the published route and protection belong to one revision";
const MONOTONE: &str = "a withdrawal cannot be undone by stale delivery";
const RETAINED: &str = "a known protection outlives the owner connection";
impl Model for Policy {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        vec![State {
            connected: true,
            header: 1,
            pending: View::at(1),
            serving: View::at(1),
            installed: 1,
            highest: 1,
        }]
    }

    fn actions(&self, s: &State, out: &mut Vec<Action>) {
        use Action::*;
        out.extend([Partition, Restart, Install]);
        if s.connected {
            out.extend([
                Row(Route::Old),
                Row(Route::Signed),
                Row(Route::Gone),
                Guard(false),
                Guard(true),
                Header(1),
                Header(2),
                Header(3),
            ]);
        }
    }

    fn next_state(&self, s: &State, action: Action) -> Option<State> {
        use Action::*;
        let mut next = *s;
        match action {
            Partition => {
                next.connected = !s.connected;
                if *self == Self::LoseProtection {
                    next.serving.protected = false;
                }
            }
            Restart => {
                next.connected = false;
                next.header = 0;
                next.pending = View {
                    route: Route::Gone,
                    protected: false,
                };
            }
            Row(r) => next.pending.route = r,
            Guard(known) => next.pending.protected = known,
            Header(v) => next.header = v,
            Install if s.header == 0 => return None,
            Install => {
                let mut header = View::summary(s.header);
                let rows = s.pending.entries();
                if *self == Self::NoHash {
                    header.hash = hash(&serde_json::to_vec(&rows).unwrap());
                }
                let installed = View::summary(s.installed);
                let held =
                    (*self != Self::LoseFloor).then_some((installed.revision, installed.hash));
                if assess(&header, held, &rows).ok()? != Applied::Published {
                    return None;
                }
                next.installed = s.header;
                next.highest = s.highest.max(s.header);
                next.serving = s.pending;
            }
        }
        (next != *s).then_some(next)
    }
    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::always(COMPLETE, |_, s: &State| s.serving == View::at(s.installed)),
            Property::always(MONOTONE, |_, s: &State| s.installed == s.highest),
            Property::always(RETAINED, |_, s: &State| {
                s.highest < 2 || s.serving.protected
            }),
            Property::sometimes(
                "serve latest withdrawal while disconnected",
                |_, s: &State| s.installed == 3 && !s.connected,
            ),
        ]
    }
}

#[test]
fn old_or_incomplete_views_cannot_undo_an_installed_withdrawal() {
    let checker = Policy::Verified
        .checker()
        .finish_when(HasDiscoveries::AnyOf(BTreeSet::new()))
        .spawn_bfs()
        .join();
    checker.assert_properties();
    println!(
        "{} distinct publication states",
        checker.unique_state_count()
    );
    for (policy, property) in [
        (Policy::NoHash, COMPLETE),
        (Policy::LoseFloor, MONOTONE),
        (Policy::LoseProtection, RETAINED),
    ] {
        assert!(
            policy
                .checker()
                .finish_when(HasDiscoveries::AnyOf(BTreeSet::new()))
                .spawn_bfs()
                .join()
                .discovery(property)
                .is_some()
        );
    }
}
