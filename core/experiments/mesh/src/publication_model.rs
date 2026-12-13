//! A single database commits a new head and the owner's changed entries.
//! An interrupted transaction exposes its previous state or its new state.
//! Model a partial restore of either table as a fault. Restoring the entire
//! database needs a supervised change of identity.
use stateright::{Checker, HasDiscoveries, Model, Property};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Default, Debug, Hash, PartialEq, Eq)]
struct Catalog {
    edits: u8,
    advertised: Option<u8>,
}

#[derive(Clone, Copy, Default, Debug, Hash, PartialEq, Eq)]
struct Packet {
    seq: u8,
    contents: Option<u8>,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Backup {
    Store(Packet),
    Catalog(Catalog),
    Restored,
}

#[derive(Clone, Copy, Default, Debug, Hash, PartialEq, Eq)]
struct State {
    catalog: Catalog,
    store: Packet,
    peer: Packet,
    edits: u8,
    backup: Option<Backup>,
    contradicted: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Edit,
    Publish,
    SaveStore,
    SaveCatalog,
    Restore,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Publisher {
    Atomic,
    CounterOnly,
    CrashBetweenCommits,
}

const SAME: &str = "the same sequence never carries different data or a forked edit history";
impl Model for Publisher {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        vec![State::default()]
    }

    fn actions(&self, _: &State, out: &mut Vec<Action>) {
        use Action::*;
        out.extend([Edit, Publish, SaveStore, SaveCatalog, Restore]);
    }

    fn next_state(&self, s: &State, action: Action) -> Option<State> {
        use Action::*;
        let mut next = *s;
        let Catalog { edits, advertised } = s.catalog;
        let valid = advertised == s.store.contents
            || (*self == Self::CounterOnly
                && s.store.contents.unwrap_or(0).count_ones() < edits.count_ones());
        match action {
            Edit if s.edits < 4 => {
                next.catalog.edits |= 1 << s.edits;
                next.edits += 1;
            }
            SaveStore if s.backup.is_none() => next.backup = Some(Backup::Store(s.store)),
            SaveCatalog if s.backup.is_none() => next.backup = Some(Backup::Catalog(s.catalog)),
            Restore => {
                match s.backup? {
                    Backup::Store(packet) => next.store = packet,
                    Backup::Catalog(copy) => next.catalog = copy,
                    Backup::Restored => return None,
                }
                next.backup = Some(Backup::Restored);
            }
            Publish if valid && s.store.contents != Some(edits) => {
                next.store = Packet {
                    seq: s.store.seq + 1,
                    contents: Some(edits),
                };
                if *self != Self::CrashBetweenCommits {
                    next.catalog.advertised = Some(edits);
                }
                if next.store != s.peer
                    && (next.store.seq <= s.peer.seq
                        || s.peer.contents.is_some_and(|old| old & edits != old))
                {
                    next.contradicted = true;
                }
                next.peer = next.store;
            }
            _ => return None,
        }
        Some(next)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::always(SAME, |_, s: &State| !s.contradicted),
            Property::sometimes("restore and advance", |_, s: &State| {
                s.backup == Some(Backup::Restored)
                    && s.peer.seq >= 2
                    && s.catalog.advertised == Some(s.catalog.edits)
            }),
        ]
    }
}

#[test]
fn edits_and_single_table_recovery_preserve_each_issued_sequence() {
    let explore = |policy: Publisher| {
        policy
            .checker()
            .finish_when(HasDiscoveries::AnyOf(BTreeSet::new()))
            .spawn_bfs()
            .join()
    };
    let checker = explore(Publisher::Atomic);
    println!("{} distinct restart states", checker.unique_state_count());
    checker.assert_properties();
    for broken in [Publisher::CounterOnly, Publisher::CrashBetweenCommits] {
        assert!(explore(broken).discovery(SAME).is_some());
    }
}
