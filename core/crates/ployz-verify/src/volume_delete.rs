//! A delete of one Docker Volume on one Machine, planned from an observation and landing
//! any time later, while the name is made again under it.
//!
//! An operator reads which copy the name designates (`VolumeSnapshot::observed` in
//! core/crates/ployz/src/deploy.rs), live or from a replica any number of steps behind, and
//! sends the delete (`Client::remove_volume_on` in core/crates/ployz/src/cluster.rs), which
//! may be resent and land twice. A delete that names its copy goes to
//! `ployz.volume.remove-exact.v1`; one read from a Machine that named no copy goes to
//! `ployz.volume.remove.v1` by name. The Machine serves the exact route by reading the copy
//! the name designates and removing it under the Switch, the create lock and the gate
//! (`LocalMachine::remove_volume_exact` in
//! core/crates/ployzd/src/machine/local_machine/container.rs, `Work::VolumeDelete`), and
//! the model calls the real verdict, `ployz_decide::volume_delete`.
//!
//! Meanwhile the name changes copy: a delete moves the copy to the Trash and a fresh create
//! or a mirror promote makes a new one, a Trash restore brings an older copy back under the
//! name with its own guid, and a Move away and back receives a new one. The Machine's
//! daemon is rolled back and upgraded again, so the route may vanish between the read and
//! the delete.

use std::fmt::Write as _;

use ployz_decide::volume_delete::{VolumeDelete as Verdict, volume_delete};
use stateright::{Model, Property};

use crate::harness::Narrated;

/// The copies a run can mint, so the state space stays finite.
const COPIES: u8 = 3;
/// How often the daemon may be rolled back or upgraded in one run.
const FLIPS: u8 = 2;
/// How many times the operator may send its delete.
const SENDS: u8 = 2;

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Route {
    Exact,
    ByName,
}

/// What the operator learned from one delete it sent.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// It reports the Volume removed: the Machine removed it, or had no Volume by the name.
    Removed,
    /// The Machine kept the Volume because the name designates another copy.
    Refused,
    /// The Machine no longer serves the exact route, so the Volume is kept.
    Kept,
}

/// The Machine's half of an exact delete taken apart by [`Broken::NoSwitch`]: the copy it
/// read, waiting for the removal.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) struct Checked {
    planned: u8,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) struct State {
    /// The copy the name designates now; `None` when no Volume has the name.
    live: Option<u8>,
    /// Copies the name has designated so far, as bits: what a lagging replica can show.
    seen: u8,
    /// Copies in the Machine's Trash, as bits.
    trash: u8,
    minted: u8,
    new_daemon: bool,
    flips: u8,
    /// The operator's read: `Some(None)` read no copy, as from an older Machine.
    planned: Option<Option<u8>>,
    sends: u8,
    in_flight: u8,
    checking: Option<Checked>,
    outcome: Option<Outcome>,
    /// A delete that named its copy removed another one.
    wrong_copy: bool,
    /// A delete that named its copy went to the by-name route.
    by_name_with_copy: bool,
    /// The operator was told `Removed` while its copy still had the name.
    removed_but_live: bool,
    /// The copy the operator planned was removed by its delete.
    planned_removed: bool,
}

impl State {
    const fn bit(copy: u8) -> u8 {
        1 << copy
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Action {
    /// The operator reads the copy: live, or one a replica still shows.
    Read(Option<u8>),
    Send,
    Land,
    /// [`Broken::NoSwitch`]'s removal after its read.
    Remove,
    /// The copy goes to the Trash, as a delete or `docker volume rm` by someone else.
    Discard,
    /// A fresh create, or a mirror promote, mints a new copy under the free name.
    Birth,
    /// A Trash restore brings an older copy back under the free name.
    Restore(u8),
    /// A Move away and back receives a new copy in place of the old one.
    MoveBack,
    Flip,
}

/// A guard taken out, to show it is what holds the properties.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Broken {
    /// The operator deletes by name even when it read the copy: the delete before this
    /// change.
    ByName,
    /// The Machine reads the copy and removes it in two turns, without the Switch, so a
    /// restore or switch step lands between them.
    NoSwitch,
}

#[derive(Clone, Debug)]
pub(crate) struct VolumeDeleteModel {
    broken: Option<Broken>,
}

impl VolumeDeleteModel {
    const fn shipped() -> Self {
        Self { broken: None }
    }

    /// The Machine removes whatever copy has the name, as Docker's remove does, and the
    /// copy goes to the Trash.
    fn remove_live(next: &mut State, planned: Option<u8>) {
        let Some(copy) = next.live.take() else {
            return;
        };
        next.trash |= State::bit(copy);
        match planned {
            Some(planned) if planned == copy => next.planned_removed = true,
            Some(_) => next.wrong_copy = true,
            None => {}
        }
    }

    fn report(next: &mut State, outcome: Outcome) {
        if outcome == Outcome::Removed
            && let Some(Some(planned)) = next.planned
            && next.live == Some(planned)
        {
            next.removed_but_live = true;
        }
        next.outcome = Some(outcome);
    }
}

impl Model for VolumeDeleteModel {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        vec![State {
            live: Some(0),
            seen: State::bit(0),
            trash: 0,
            minted: 1,
            new_daemon: true,
            flips: 0,
            planned: None,
            sends: 0,
            in_flight: 0,
            checking: None,
            outcome: None,
            wrong_copy: false,
            by_name_with_copy: false,
            removed_but_live: false,
            planned_removed: false,
        }]
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        if state.planned.is_none() {
            for copy in 0..COPIES {
                if state.seen & State::bit(copy) != 0 {
                    actions.push(Action::Read(Some(copy)));
                }
            }
            actions.push(Action::Read(None));
        } else if state.sends < SENDS {
            actions.push(Action::Send);
        }
        if state.in_flight > 0 && state.checking.is_none() {
            actions.push(Action::Land);
        }
        if state.checking.is_some() {
            actions.push(Action::Remove);
        }
        match state.live {
            Some(_) => {
                actions.push(Action::Discard);
                if state.minted < COPIES {
                    actions.push(Action::MoveBack);
                }
            }
            None => {
                if state.minted < COPIES {
                    actions.push(Action::Birth);
                }
                for copy in 0..COPIES {
                    if state.trash & State::bit(copy) != 0 {
                        actions.push(Action::Restore(copy));
                    }
                }
            }
        }
        if state.flips < FLIPS {
            actions.push(Action::Flip);
        }
    }

    fn next_state(&self, state: &State, action: Action) -> Option<State> {
        let mut next = *state;
        match action {
            Action::Read(copy) => {
                let copy = if state.new_daemon { copy } else { None };
                next.planned = Some(copy);
            }
            Action::Send => {
                next.sends += 1;
                next.in_flight += 1;
            }
            Action::Land => {
                next.in_flight -= 1;
                let planned = state.planned.flatten();
                let route = match (planned, self.broken) {
                    (Some(_), Some(Broken::ByName)) | (None, _) => Route::ByName,
                    (Some(_), _) => Route::Exact,
                };
                match (route, planned) {
                    (Route::ByName, _) => {
                        if planned.is_some() {
                            next.by_name_with_copy = true;
                        }
                        Self::remove_live(&mut next, planned);
                        Self::report(&mut next, Outcome::Removed);
                    }
                    (Route::Exact, Some(_)) if !state.new_daemon => {
                        Self::report(&mut next, Outcome::Kept);
                    }
                    (Route::Exact, Some(planned)) => {
                        let found = state.live.map(Some);
                        match volume_delete(&planned, found.as_ref().map(|copy| copy.as_ref())) {
                            Verdict::Gone => Self::report(&mut next, Outcome::Removed),
                            Verdict::Changed => Self::report(&mut next, Outcome::Refused),
                            Verdict::Delete if self.broken == Some(Broken::NoSwitch) => {
                                next.checking = Some(Checked { planned });
                            }
                            Verdict::Delete => {
                                Self::remove_live(&mut next, Some(planned));
                                Self::report(&mut next, Outcome::Removed);
                            }
                        }
                    }
                    (Route::Exact, None) => return None,
                }
            }
            Action::Remove => {
                let checked = next.checking.take()?;
                Self::remove_live(&mut next, Some(checked.planned));
                Self::report(&mut next, Outcome::Removed);
            }
            Action::Discard => {
                let copy = next.live.take()?;
                next.trash |= State::bit(copy);
            }
            Action::Birth | Action::MoveBack => {
                let copy = next.minted;
                next.minted += 1;
                next.live = Some(copy);
                next.seen |= State::bit(copy);
            }
            Action::Restore(copy) => {
                next.trash &= !State::bit(copy);
                next.live = Some(copy);
            }
            Action::Flip => {
                next.flips += 1;
                next.new_daemon = !state.new_daemon;
            }
        }
        Some(next)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::always(
                "a delete naming its copy removes only that copy",
                |_, state: &State| !state.wrong_copy,
            ),
            Property::always(
                "a delete naming its copy never goes by name",
                |_, state: &State| !state.by_name_with_copy,
            ),
            Property::always(
                "removed means the planned copy no longer has the name",
                |_, state: &State| !state.removed_but_live,
            ),
            Property::sometimes("the planned copy is removed", |_, state: &State| {
                state.planned_removed
            }),
            Property::sometimes("a re-create is refused", |_, state: &State| {
                state.outcome == Some(Outcome::Refused)
            }),
            Property::sometimes("a rolled-back Machine keeps it", |_, state: &State| {
                state.outcome == Some(Outcome::Kept)
            }),
        ]
    }
}

impl Narrated for VolumeDeleteModel {
    fn story(&self, path: &[(State, Option<Action>)]) -> String {
        let mut story = String::new();
        for (state, action) in path {
            let _ = writeln!(
                story,
                "  live={:?} trash={:#b} new_daemon={} planned={:?} in_flight={} outcome={:?}",
                state.live,
                state.trash,
                state.new_daemon,
                state.planned,
                state.in_flight,
                state.outcome
            );
            if let Some(action) = action {
                let _ = writeln!(story, "{action:?}");
            }
        }
        story
    }
}

#[cfg(test)]
mod tests {
    use super::{Broken, VolumeDeleteModel};
    use crate::harness::{breaks, check};
    use stateright::Checker;

    /// Whatever re-creates the name between the read and a delete that lands, resent and
    /// late, with the daemon rolled back and upgraded around it, a delete that names its
    /// copy removes that copy or nothing, never goes by name, and reports removed only once
    /// the copy no longer has the name.
    #[test]
    fn a_delete_removes_only_the_copy_it_read() {
        check(VolumeDeleteModel::shipped()).assert_properties();
    }

    /// The delete before this change goes by name, so a Volume made again under the name
    /// after the read is the one it removes.
    #[test]
    fn a_delete_by_name_removes_a_copy_made_again() {
        breaks(
            VolumeDeleteModel {
                broken: Some(Broken::ByName),
            },
            "a delete naming its copy removes only that copy",
        );
    }

    /// Without the Switch, a Trash restore or a Move lands between the Machine's read of the
    /// copy and its removal, and the removal takes the copy that landed.
    #[test]
    fn the_read_and_the_removal_hold_the_switch_together() {
        breaks(
            VolumeDeleteModel {
                broken: Some(Broken::NoSwitch),
            },
            "a delete naming its copy removes only that copy",
        );
    }
}
