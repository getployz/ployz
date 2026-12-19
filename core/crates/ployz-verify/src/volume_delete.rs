use std::fmt::Write as _;

use ployz_decide::volume_delete::{Designated, VolumeDelete as Verdict, volume_delete};
use stateright::{Model, Property};

use crate::harness::Narrated;

const MAX_COPIES: u8 = 3;
const MAX_DAEMON_FLIPS: u8 = 2;
const MAX_SENDS: u8 = 2;
const MAX_RESTORES: u8 = 2;

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Route {
    Exact,
    ByName,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Outcome {
    Removed,
    Refused,
    Unsupported,
}

/// `RootRead::incarnation` in ployzd-volplugin's `volume_plugin/marks.rs` and
/// `VolumeStorage::incarnation` in `volume_plugin/removal.rs`: `zfs:<guid>:0`, the guid alone.
#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
pub(crate) struct Token {
    guid: u8,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Planned {
    Unread,
    ByName,
    Copy { copy: u8, token: Token },
}

#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
pub(crate) struct Copies(u8);

impl Copies {
    const fn of(copy: u8) -> Self {
        Self(1 << copy)
    }

    const fn contains(self, copy: u8) -> bool {
        self.0 & (1 << copy) != 0
    }

    const fn insert(&mut self, copy: u8) {
        self.0 |= 1 << copy;
    }

    const fn remove(&mut self, copy: u8) {
        self.0 &= !(1 << copy);
    }

    fn iter(self) -> impl Iterator<Item = u8> {
        (0..MAX_COPIES).filter(move |copy| self.contains(*copy))
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) struct Checked {
    copy: u8,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) struct State {
    live: Option<u8>,
    seen: Copies,
    trash: Copies,
    minted: u8,
    tokens: [Token; MAX_COPIES as usize],
    restores: u8,
    new_daemon: bool,
    flips: u8,
    planned: Planned,
    sends: u8,
    in_flight: u8,
    checking: Option<Checked>,
    outcome: Option<Outcome>,
    wrong_copy: bool,
    by_name_with_copy: bool,
    removed_but_live: bool,
    planned_removed: bool,
}

impl State {
    fn stored(&self, copy: u8) -> Token {
        self.tokens
            .get(usize::from(copy))
            .copied()
            .unwrap_or_default()
    }

    fn store(&mut self, copy: u8, token: Token) {
        if let Some(slot) = self.tokens.get_mut(usize::from(copy)) {
            *slot = token;
        }
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Action {
    /// `VolumeSnapshot::observed` in ployz-client's `deploy.rs`, from a listing any number of
    /// steps old.
    Read(Option<u8>),
    /// `Client::remove_volume_on` in ployz-connect's `cluster.rs`.
    Send,
    /// `LocalMachine::remove_volume_exact` in ployzd-core's `local_machine/container.rs`, under
    /// `finish_volume_delete`'s claims.
    Land,
    RemoveAfterCheck,
    /// The copy leaves the name for the Trash.
    Discard,
    /// A fresh create, a seed's landing (`volume_plugin/seed.rs`) or a Mirror landing
    /// (`VolumeStorage::mirror_land` in `volume_plugin/mirror.rs`): a new dataset.
    Birth,
    /// A Trash restore (`volume_plugin/trash.rs`): the entry renamed back, its guid unchanged.
    Restore(u8),
    /// A Move away and back: `VolumeStorage::volume_fence` renames the root into
    /// `<pool>/ployz-fenced/`, and the copy comes back through a fresh Mirror slot that
    /// `mirror_land` renames into place.
    MoveBack,
    Flip,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Broken {
    ByName,
    NoSwitch,
    Unfence,
}

#[derive(Clone, Debug)]
pub(crate) struct VolumeDeleteModel {
    broken: Option<Broken>,
}

impl VolumeDeleteModel {
    const fn shipped() -> Self {
        Self { broken: None }
    }

    fn remove_live(next: &mut State, planned: Option<u8>) {
        let Some(copy) = next.live.take() else {
            return;
        };
        next.trash.insert(copy);
        match planned {
            Some(planned) if planned == copy => next.planned_removed = true,
            Some(_) => next.wrong_copy = true,
            None => {}
        }
    }

    fn report(next: &mut State, outcome: Outcome) {
        if outcome == Outcome::Removed
            && let Planned::Copy { copy, .. } = next.planned
            && next.live == Some(copy)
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
            seen: Copies::of(0),
            trash: Copies::default(),
            minted: 1,
            tokens: [Token::default(); MAX_COPIES as usize],
            restores: 0,
            new_daemon: true,
            flips: 0,
            planned: Planned::Unread,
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
        if state.planned == Planned::Unread {
            actions.extend(state.seen.iter().map(|copy| Action::Read(Some(copy))));
            actions.push(Action::Read(None));
        } else if state.sends < MAX_SENDS {
            actions.push(Action::Send);
        }
        if state.in_flight > 0 && state.checking.is_none() {
            actions.push(Action::Land);
        }
        if state.checking.is_some() {
            actions.push(Action::RemoveAfterCheck);
        }
        match state.live {
            Some(_) => {
                actions.push(Action::Discard);
                if state.minted < MAX_COPIES {
                    actions.push(Action::MoveBack);
                }
            }
            None => {
                if state.minted < MAX_COPIES {
                    actions.push(Action::Birth);
                }
                if state.restores < MAX_RESTORES {
                    actions.extend(state.trash.iter().map(Action::Restore));
                }
            }
        }
        if state.flips < MAX_DAEMON_FLIPS {
            actions.push(Action::Flip);
        }
    }

    fn next_state(&self, state: &State, action: Action) -> Option<State> {
        let mut next = *state;
        match action {
            Action::Read(copy) => {
                next.planned = match copy {
                    Some(copy) if state.new_daemon => Planned::Copy {
                        copy,
                        token: state.stored(copy),
                    },
                    Some(_) | None => Planned::ByName,
                };
            }
            Action::Send => {
                next.sends += 1;
                next.in_flight += 1;
            }
            Action::Land => {
                next.in_flight -= 1;
                let (planned, token) = match state.planned {
                    Planned::Copy { copy, token } => (Some(copy), Some(token)),
                    Planned::ByName | Planned::Unread => (None, None),
                };
                let route = match (token, self.broken) {
                    (Some(_), Some(Broken::ByName)) | (None, _) => Route::ByName,
                    (Some(_), _) => Route::Exact,
                };
                match (route, token) {
                    (Route::ByName, _) => {
                        if planned.is_some() {
                            next.by_name_with_copy = true;
                        }
                        Self::remove_live(&mut next, planned);
                        Self::report(&mut next, Outcome::Removed);
                    }
                    (Route::Exact, Some(_)) if !state.new_daemon => {
                        Self::report(&mut next, Outcome::Unsupported);
                    }
                    (Route::Exact, Some(token)) => {
                        let found = state.live.map(|live| state.stored(live));
                        let found = found.as_ref().map_or(Designated::Absent, Designated::Copy);
                        match volume_delete(&token, found) {
                            Verdict::Gone => Self::report(&mut next, Outcome::Removed),
                            Verdict::Changed | Verdict::Unreadable => {
                                Self::report(&mut next, Outcome::Refused);
                            }
                            Verdict::Delete if self.broken == Some(Broken::NoSwitch) => {
                                next.checking = planned.map(|copy| Checked { copy });
                            }
                            Verdict::Delete => {
                                Self::remove_live(&mut next, planned);
                                Self::report(&mut next, Outcome::Removed);
                            }
                        }
                    }
                    (Route::Exact, None) => return None,
                }
            }
            Action::RemoveAfterCheck => {
                let checked = next.checking.take()?;
                Self::remove_live(&mut next, Some(checked.copy));
                Self::report(&mut next, Outcome::Removed);
            }
            Action::Discard => {
                let copy = next.live.take()?;
                next.trash.insert(copy);
            }
            Action::Birth => {
                let copy = next.minted;
                next.minted += 1;
                next.store(copy, Token { guid: copy });
                next.live = Some(copy);
                next.seen.insert(copy);
            }
            Action::MoveBack => {
                let away = state.live?;
                let copy = next.minted;
                next.minted += 1;
                let guid = match self.broken {
                    Some(Broken::Unfence) => state.stored(away).guid,
                    _ => copy,
                };
                next.store(copy, Token { guid });
                next.live = Some(copy);
                next.seen.insert(copy);
            }
            Action::Restore(copy) => {
                next.trash.remove(copy);
                next.restores += 1;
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
                state.outcome == Some(Outcome::Unsupported)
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
                "  live={:?} tokens={:?} trash={:#b} new_daemon={} planned={:?} in_flight={} outcome={:?}",
                state.live,
                state.tokens,
                state.trash.0,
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

    #[test]
    fn a_delete_removes_only_the_copy_it_read() {
        check(VolumeDeleteModel::shipped()).assert_properties();
    }

    #[test]
    fn a_delete_by_name_removes_a_copy_made_again() {
        breaks(
            VolumeDeleteModel {
                broken: Some(Broken::ByName),
            },
            "a delete naming its copy removes only that copy",
        );
    }

    #[test]
    fn the_read_and_the_removal_hold_the_switch_together() {
        breaks(
            VolumeDeleteModel {
                broken: Some(Broken::NoSwitch),
            },
            "a delete naming its copy removes only that copy",
        );
    }

    #[test]
    fn a_move_back_into_the_fenced_dataset_is_taken_for_the_copy_read() {
        breaks(
            VolumeDeleteModel {
                broken: Some(Broken::Unfence),
            },
            "a delete naming its copy removes only that copy",
        );
    }
}
