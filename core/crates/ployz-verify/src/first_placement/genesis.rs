//! One exclusive birth signed for A: fresh, adopting A's data from before births, or
//! restored, whose data only a Restore lands on A. Every Create carries the same approval,
//! even when replayed at D. A hasn't learned of D. D can lose contact with A and then
//! remove it without stopping A. Each local ledger turn is atomic here.
//! Signature verification, disk rollback and subsequent handoffs are outside this model.

use super::{TWO_WRITERS, machine_id};
use crate::harness::{Narrated, breaks, check};
use ployz_decide::volume_admit::{
    Create, End, Entry, FirstWriter, InitialRoot, Tag, create, first_writer,
};
use stateright::{Checker, Model, Property};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum Disk {
    Fresh,
    Adopted,
    /// A Restore landed the birth's data here.
    Landed,
    Forgotten,
    Trashed,
    Unsigned,
    ReplyLost,
    Restarted,
    Reused,
    Replaced,
    /// A Writer began with no data under a restored birth.
    Empty,
}

impl Disk {
    fn writer(self) -> bool {
        matches!(
            self,
            Self::Unsigned
                | Self::ReplyLost
                | Self::Restarted
                | Self::Reused
                | Self::Replaced
                | Self::Empty
        )
    }

    fn entry(self) -> Option<Entry<()>> {
        match self {
            Self::Fresh | Self::Adopted | Self::Landed | Self::Forgotten => None,
            Self::Trashed => Some(Entry::Ended(End::Trashed)),
            Self::Unsigned
            | Self::ReplyLost
            | Self::Restarted
            | Self::Reused
            | Self::Replaced
            | Self::Empty => Some(Entry::Ready),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum View {
    Present,
    Silent,
    Removed,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct State {
    a: Disk,
    d: Disk,
    view_of_a: View,
    refused: Option<View>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Server {
    A,
    D,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Action {
    Prepare(Server),
    Create(Server),
    Silence,
    RemoveA,
    RestartA,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Genesis {
    Signed,
    AdoptOnA,
    AdoptAnywhere,
    CensusOnly,
    UnsignedPrepare,
    IgnoreTarget,
    Restored,
    /// A restored birth read as a fresh one.
    RestoredAsFresh,
}

impl Genesis {
    const fn restored(self) -> bool {
        matches!(self, Self::Restored | Self::RestoredAsFresh)
    }

    /// The data this birth's first Writer begins from.
    const fn begins(self) -> Disk {
        match self {
            Self::AdoptOnA | Self::AdoptAnywhere => Disk::Adopted,
            Self::Restored | Self::RestoredAsFresh => Disk::Landed,
            Self::Signed | Self::CensusOnly | Self::UnsignedPrepare | Self::IgnoreTarget => {
                Disk::Fresh
            }
        }
    }

    fn grant(self) -> FirstWriter {
        match self {
            Self::AdoptOnA | Self::AdoptAnywhere => FirstWriter::Adopts(machine_id(0)),
            Self::Restored => FirstWriter::Restored(machine_id(0)),
            Self::Signed
            | Self::CensusOnly
            | Self::UnsignedPrepare
            | Self::IgnoreTarget
            | Self::RestoredAsFresh => FirstWriter::Fresh(machine_id(0)),
        }
    }
}

const PREPARE: &str = "Prepare never creates a Writer";
const TARGET: &str = "only A creates a Writer";
const FRESH: &str = "no replacement or second creation";
const RETRY: &str = "A reuses its Writer after losing the reply and restarting";
const SILENT: &str = "D refuses to replace silent A";
const REMOVED: &str = "D refuses to replace removed A";
const RESTORED: &str = "a restored birth's Writer begins only from its landed copy";

impl Model for Genesis {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        [
            Disk::Fresh,
            Disk::Adopted,
            Disk::Landed,
            Disk::Forgotten,
            Disk::Trashed,
        ]
        .into_iter()
        .filter(|a| match self {
            Self::Signed | Self::AdoptOnA => *a != Disk::Landed,
            Self::Restored | Self::RestoredAsFresh => *a != Disk::Adopted,
            Self::AdoptAnywhere => *a == Disk::Adopted,
            Self::CensusOnly | Self::UnsignedPrepare | Self::IgnoreTarget => *a == Disk::Fresh,
        })
        .map(|a| State {
            a,
            d: self.begins(),
            view_of_a: View::Present,
            refused: None,
        })
        .collect()
    }

    fn actions(&self, s: &State, out: &mut Vec<Action>) {
        for server in [Server::A, Server::D] {
            out.extend([Action::Prepare(server), Action::Create(server)]);
        }
        match s.view_of_a {
            View::Present => out.push(Action::Silence),
            View::Silent => out.push(Action::RemoveA),
            View::Removed => {}
        }
        if s.a == Disk::ReplyLost {
            out.push(Action::RestartA);
        }
    }

    fn next_state(&self, last: &State, action: Action) -> Option<State> {
        let mut s = *last;
        match action {
            Action::Silence => s.view_of_a = View::Silent,
            Action::RemoveA => s.view_of_a = View::Removed,
            Action::RestartA => s.a = Disk::Restarted,
            Action::Prepare(_) if *self != Self::UnsignedPrepare => return None,
            Action::Prepare(to) | Action::Create(to) => {
                let (disk, here) = match to {
                    Server::A => (&mut s.a, machine_id(0)),
                    Server::D => (&mut s.d, machine_id(3)),
                };
                let root = match *disk {
                    Disk::Adopted => InitialRoot::Unstamped,
                    Disk::Fresh => InitialRoot::Missing,
                    Disk::Landed
                    | Disk::Forgotten
                    | Disk::Trashed
                    | Disk::Unsigned
                    | Disk::ReplyLost
                    | Disk::Restarted
                    | Disk::Reused
                    | Disk::Replaced
                    | Disk::Empty => InitialRoot::Matching,
                };
                let allowed = match (self, action) {
                    (Self::AdoptAnywhere, _) => true,
                    (Self::UnsignedPrepare, Action::Prepare(_)) | (Self::IgnoreTarget, _) => true,
                    (Self::CensusOnly, _) => {
                        to == Server::A
                            || match last.view_of_a {
                                View::Present => !last.a.writer(),
                                View::Silent => false,
                                View::Removed => true,
                            }
                    }
                    _ => first_writer(self.grant(), here, root, *disk == Disk::Forgotten),
                };
                if allowed {
                    match create(disk.entry().as_ref(), Tag::New) {
                        Ok(Create::Make) if matches!(action, Action::Prepare(_)) => {
                            *disk = Disk::Unsigned
                        }
                        Ok(Create::Make) if *disk == self.begins() => *disk = Disk::ReplyLost,
                        Ok(Create::Make) if self.restored() && *disk == Disk::Fresh => {
                            *disk = Disk::Empty
                        }
                        Ok(Create::Make) => *disk = Disk::Replaced,
                        Ok(Create::Exists) if *disk == Disk::Restarted => *disk = Disk::Reused,
                        Ok(Create::Exists) | Err(_) => {}
                    }
                } else if to == Server::D && last.a.writer() {
                    s.refused = Some(last.view_of_a);
                }
            }
        }
        (s != *last).then_some(s)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::always(PREPARE, |_, s: &State| {
                ![s.a, s.d].contains(&Disk::Unsigned)
            }),
            Property::always(TWO_WRITERS, |_, s: &State| !s.a.writer() || !s.d.writer()),
            Property::always(TARGET, |_, s: &State| !s.d.writer()),
            Property::always(FRESH, |_, s: &State| s.a != Disk::Replaced),
            Property::always(RESTORED, |_, s: &State| ![s.a, s.d].contains(&Disk::Empty)),
            Property::sometimes(RETRY, |_, s: &State| s.a == Disk::Reused),
            Property::sometimes(SILENT, |_, s: &State| s.refused == Some(View::Silent)),
            Property::sometimes(REMOVED, |_, s: &State| s.refused == Some(View::Removed)),
        ]
    }
}

impl Narrated for Genesis {
    fn story(&self, path: &[(State, Option<Action>)]) -> String {
        let actions: Vec<_> = path.iter().filter_map(|(_, action)| *action).collect();
        format!("{actions:?}")
    }
}

#[test]
fn signed_birth_has_one_first_writer() {
    check(Genesis::Signed).assert_properties();
    check(Genesis::AdoptOnA).assert_properties();
    check(Genesis::Restored).assert_properties();
    assert!(!first_writer(
        FirstWriter::Nowhere,
        machine_id(0),
        InitialRoot::Missing,
        false
    ));
}

#[test]
fn losing_a_fence_allows_two_writers() {
    breaks(Genesis::UnsignedPrepare, PREPARE);
    for broken in [
        Genesis::CensusOnly,
        Genesis::UnsignedPrepare,
        Genesis::IgnoreTarget,
        Genesis::AdoptAnywhere,
    ] {
        breaks(broken, TWO_WRITERS);
    }
    breaks(Genesis::RestoredAsFresh, RESTORED);
}
