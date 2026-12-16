//! One exclusive birth signed for A. Every Create carries the same approval, even
//! when replayed at D. A hasn't learned of D. D can lose contact with A and then
//! remove it without stopping A. Each local ledger turn is atomic here.
//! Signature verification, disk rollback and subsequent handoffs are outside this model.

use super::{TWO_WRITERS, machine_id};
use crate::harness::{Narrated, breaks, check};
use ployz_decide::volume_admit::{Create, End, Entry, InitialRoot, Tag, create, first_writer};
use stateright::{Checker, Model, Property};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum Disk {
    Fresh,
    Adopted,
    Forgotten,
    Trashed,
    Unsigned,
    ReplyLost,
    Restarted,
    Reused,
    Replaced,
}

impl Disk {
    fn writer(self) -> bool {
        matches!(
            self,
            Self::Unsigned | Self::ReplyLost | Self::Restarted | Self::Reused | Self::Replaced
        )
    }

    fn entry(self) -> Option<Entry<()>> {
        match self {
            Self::Fresh | Self::Adopted | Self::Forgotten => None,
            Self::Trashed => Some(Entry::Ended(End::Trashed)),
            Self::Unsigned | Self::ReplyLost | Self::Restarted | Self::Reused | Self::Replaced => {
                Some(Entry::Ready)
            }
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
}

const PREPARE: &str = "Prepare never creates a Writer";
const TARGET: &str = "only A creates a Writer";
const FRESH: &str = "no replacement or second creation";
const RETRY: &str = "A reuses its Writer after losing the reply and restarting";
const SILENT: &str = "D refuses to replace silent A";
const REMOVED: &str = "D refuses to replace removed A";

impl Model for Genesis {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        [Disk::Fresh, Disk::Adopted, Disk::Forgotten, Disk::Trashed]
            .into_iter()
            .filter(|a| match self {
                Self::Signed | Self::AdoptOnA => true,
                Self::AdoptAnywhere => *a == Disk::Adopted,
                Self::CensusOnly | Self::UnsignedPrepare | Self::IgnoreTarget => *a == Disk::Fresh,
            })
            .map(|a| State {
                a,
                d: if matches!(self, Self::AdoptOnA | Self::AdoptAnywhere) {
                    Disk::Adopted
                } else {
                    Disk::Fresh
                },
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
                let adopting = matches!(self, Self::AdoptOnA | Self::AdoptAnywhere);
                let root = match *disk {
                    Disk::Adopted => InitialRoot::Unstamped,
                    Disk::Fresh => InitialRoot::Missing,
                    Disk::Forgotten
                    | Disk::Trashed
                    | Disk::Unsigned
                    | Disk::ReplyLost
                    | Disk::Restarted
                    | Disk::Reused
                    | Disk::Replaced => InitialRoot::Matching,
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
                    _ => first_writer(
                        (!adopting).then(|| machine_id(0)),
                        adopting.then(|| machine_id(0)),
                        here,
                        root,
                        *disk == Disk::Forgotten,
                    ),
                };
                if allowed {
                    match create(disk.entry().as_ref(), Tag::New) {
                        Ok(Create::Make) if matches!(action, Action::Prepare(_)) => {
                            *disk = Disk::Unsigned
                        }
                        Ok(Create::Make)
                            if (adopting && *disk == Disk::Adopted)
                                || (!adopting && *disk == Disk::Fresh) =>
                        {
                            *disk = Disk::ReplyLost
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
    assert!(!first_writer(
        None,
        None,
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
}
