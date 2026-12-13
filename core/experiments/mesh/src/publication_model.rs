//! One bit per daemon edit. A later snapshot must include the same history
//! prefix, even if a restored catalog has caught up to a higher counter.
use super::consistent;
use stateright::{Checker, HasDiscoveries, Model, Property};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Default, Debug, Hash, PartialEq, Eq)]
struct Catalog {
    edits: u8,
    last: Option<u8>,
    reserved: Option<u8>,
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
    replayed: bool,
    contradicted: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Edit,
    Reserve,
    Publish,
    Acknowledge,
    SaveStore,
    SaveCatalog,
    Restore,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Publisher {
    Exact,
    CounterOnly,
    RebuildAfterLoss,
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
        out.extend([
            Edit,
            Reserve,
            Publish,
            Acknowledge,
            SaveStore,
            SaveCatalog,
            Restore,
        ]);
    }

    fn next_state(&self, s: &State, action: Action) -> Option<State> {
        use Action::*;
        let mut next = *s;
        let Catalog {
            edits,
            last,
            reserved,
        } = s.catalog;
        let latest = s.store.contents.unwrap_or(0).count_ones();
        let valid = consistent(last, reserved, s.store.contents)
            || (*self == Self::CounterOnly
                && latest < edits.count_ones()
                && latest >= last.unwrap_or(0).count_ones());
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
            Reserve if valid && reserved.is_none() && last != Some(edits) => {
                next.catalog.reserved = Some(edits);
            }
            Publish if valid => {
                let mut payload = reserved?;
                if s.store.contents == reserved {
                    return None;
                }
                if *self == Self::RebuildAfterLoss && s.backup == Some(Backup::Restored) {
                    payload = edits;
                }
                next.store = Packet {
                    seq: s.store.seq + 1,
                    contents: Some(payload),
                };
                if next.store.seq == s.peer.seq && next.store == s.peer {
                    next.replayed = true;
                } else if next.store.seq <= s.peer.seq
                    || s.peer.contents.is_some_and(|old| old & payload != old)
                {
                    next.contradicted = true;
                } else {
                    next.peer = next.store;
                }
            }
            Acknowledge if reserved.is_some() && s.store.contents == reserved => {
                next.catalog.last = reserved;
                next.catalog.reserved = None;
            }
            _ => return None,
        }
        Some(next)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::always(SAME, |_, s: &State| !s.contradicted),
            Property::sometimes("replay and advance", |_, s: &State| {
                s.replayed
                    && s.peer.seq >= 2
                    && s.catalog.reserved.is_none()
                    && s.catalog.last == Some(s.catalog.edits)
            }),
        ]
    }
}

#[test]
fn edits_and_single_store_recovery_preserve_each_issued_sequence() {
    let explore = |policy: Publisher| {
        policy
            .checker()
            .finish_when(HasDiscoveries::AnyOf(BTreeSet::new()))
            .spawn_bfs()
            .join()
    };
    let checker = explore(Publisher::Exact);
    println!("{} distinct restart states", checker.unique_state_count());
    checker.assert_properties();
    for broken in [Publisher::CounterOnly, Publisher::RebuildAfterLoss] {
        assert!(explore(broken).discovery(SAME).is_some());
    }
}
