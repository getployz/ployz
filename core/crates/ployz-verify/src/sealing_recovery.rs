//! What a Machine's Sealing Key recovery commits to its key file, its record and its floors.
//!
//! One Machine. Its record names the Cluster key it enrolled under
//! (`LocalMachineRecord::membership_cluster`), or none. Its disk holds `sealing.key`, the
//! floors and removals a Member sealed beside the key, and the record. Two callers run
//! recoveries at once, and each may start again after its first ends, so a replay of the
//! same request and a race of two different ones are both explored. The claims that make
//! these run alone in production (`Work::Whole` for Recover, `Work::Keys` for Install) are
//! left out, so every result here also holds without them.
//!
//! Each action copies this code in `core/crates/ployzd-core/src/machine/local_machine/`:
//!
//! - `Recover`: `recover_admitted` (a backup and its code) or `recover_with_copy_admitted` (a
//!   hand-off) in sealing_recovery.rs, up to `keep_recovered`'s read of the key file and
//!   its [`keep`]. `awaited_key` refuses a record with no Cluster key, and `restore` and
//!   `open_hand_off` refuse a key other than the awaited one before [`keep`] runs.
//! - `RecoverWrite`: `keep_recovered`'s `set_sealing_key` after `Keep::Write`.
//! - `InstallOpen`: `install_admitted` in sealing.rs up to its [`keep`]: no Cluster key is
//!   refused, the sender must be an exact current assignment (`assigned`), and the key it
//!   sealed is kept only as [`keep`] decides. Install has no check of its own against the
//!   Cluster key, so [`keep`] alone refuses another one.
//! - `InstallFloors` and `InstallRemovals`: `ConsumptionLog::install_floors`, then
//!   `take_removals`.
//! - `InstallCheck`: the second `assigned` of the sender, only after `Keep::Write`.
//! - `InstallWrite`: `set_sealing_key`, a separate store mutation, so the sender can be
//!   removed between the check and the write.
//!
//! `InstallNext` takes an Install's next step in that order.
//! - `RemoveSender`: the directory removing the sender's assignment. It is not under any
//!   claim the Install takes, so it lands between any two steps.
//! - `Lose` and `Tear`: the key file deleted, or left at a length other than 32 bytes, at
//!   any moment. ployzd writes the file with `atomic_write`, so it never tears it itself.
//! - `Restart`: ployzd stops, every caller's request in flight is lost, and the disk stays.
//!   It may come back with another key in `sealing.key`, such as one from an old Cluster
//!   on the same disk.
//!
//! `set_sealing_key` binds the record's Cluster key to the written one when the record has
//! none (`LocalMachineStore::set_sealing_key`), and the model copies that.
//!
//! Bounds: two callers, two starts each, one Restart, one loss and one tear of the file,
//! one removal of the sender, and two keys: the Cluster's and one other. The record starts
//! with the Cluster's key or none, and the file starts absent, torn, holding the Cluster's
//! key or holding the other one. Out of scope: the crypto of a backup, a hand-off and a
//! sealed Install (a wrong code or blob is a refusal before any state changes), the
//! Operator, Cloud-routed and passkey checks before a request is admitted, Share on the
//! sending Member, and another program writing `sealing.key` while a recovery runs.

use std::fmt::Write as _;

use ployz_core::SealingPublicKey;
use ployz_decide::sealing_recovery::{Conflict, Keep, KeyFile, keep};
use stateright::{Model, Property};

use crate::harness::Narrated;

const STARTS: u8 = 2;
const CALLERS: usize = 2;

const ONLY_CLUSTER: &str = "only the Cluster's key is ever written";
const NEVER_OVER: &str = "a key file holding another key is never overwritten";
const FLOORS_FIRST: &str =
    "a key Install wrote stands with the floors and removals sealed beside it";
const NO_REMOVED: &str = "no Install keeps a key from a sender removed before its last check";
const FIXED: &str = "the record's Cluster key never changes";

const BACKUP: &str = "a lost key is recovered from a backup";
const HAND_OFF: &str = "a lost key is recovered from a hand-off";
const INSTALLED: &str = "a lost key is installed from a Member";
const TORN: &str = "a torn key file is replaced with the Cluster's key";
const REPLAY: &str = "a replay finds the key already held";
const RACE: &str = "a write lands while another caller's recovery is in flight";
const HELD_ANOTHER: &str = "a file holding another key refuses the Cluster's";
const NOT_CLUSTER: &str = "another key is refused";
const NO_CLUSTER: &str = "a record with no Cluster key refuses recovery";
const CHECK_REFUSES: &str = "a sender removed before the last check gets nothing kept";
const LATE_REMOVAL: &str =
    "a sender removed after the last check still leaves only the Cluster's key";
const RETRY: &str = "an Install cut off after its floors is finished by a retry";

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Key {
    Cluster,
    Other,
}

impl Key {
    fn public(self) -> SealingPublicKey {
        SealingPublicKey::from_bytes(match self {
            Self::Cluster => [1; 32],
            Self::Other => [2; 32],
        })
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum File {
    Absent,
    Torn,
    Held(Key),
}

impl File {
    fn fact(self) -> KeyFile {
        match self {
            Self::Absent => KeyFile::Absent,
            Self::Torn => KeyFile::Unusable,
            Self::Held(key) => KeyFile::Held(key.public()),
        }
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Via {
    Backup,
    HandOff,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Step {
    Floors,
    Removals,
    Check,
    Write,
}

const STEPS: usize = 4;

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Flight {
    Idle,
    /// A recovery that read the key file and decided `Keep::Write`.
    Recovering {
        via: Via,
        key: Key,
    },
    Installing {
        key: Key,
        kept: Keep,
        /// How many of the model's steps this Install took.
        taken: u8,
        checked: bool,
        /// The sender was removed before this Install's last check.
        removed_before_check: bool,
        /// Floors had landed when this Install opened, as after an earlier one cut off.
        resumed: bool,
    },
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Action {
    Recover { caller: usize, via: Via, key: Key },
    RecoverWrite(usize),
    InstallOpen { caller: usize, key: Key },
    InstallNext(usize),
    RemoveSender,
    Lose,
    Tear,
    Restart { plant: bool },
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "the disk, the bounds and what happened"
)]
pub(crate) struct State {
    founded: Option<Key>,
    cluster: Option<Key>,
    file: File,
    floors: bool,
    removals: bool,
    sender_current: bool,
    flights: [Flight; CALLERS],
    starts: [u8; CALLERS],
    restarted: bool,
    lost: bool,
    torn: bool,
    // What happened, for the properties.
    wrote_other: bool,
    overwrote: bool,
    install_wrote: bool,
    kept_from_removed: bool,
    recovered: Option<Via>,
    installed: bool,
    replaced_torn: bool,
    replayed: bool,
    raced: bool,
    refused: Option<Conflict>,
    check_refused: bool,
    late_removal: bool,
    retried: bool,
}

/// A change to the shipped code, each one breaking the property its test names.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Broken {
    /// [`keep`] is asked about the opened key as if it were the Cluster's.
    TrustOpened,
    /// [`keep`] is told the key file is absent.
    IgnoreFile,
    /// Install writes the key before its floors and removals.
    KeyBeforeFloors,
    /// Install skips the second `assigned` of its sender.
    NoRecheck,
}

#[derive(Clone, Debug)]
pub(crate) struct SealingRecovery {
    broken: Option<Broken>,
}

impl SealingRecovery {
    const fn shipped() -> Self {
        Self { broken: None }
    }

    fn keep(&self, state: &State, opened: Key) -> Result<Keep, Conflict> {
        let cluster = match self.broken {
            Some(Broken::TrustOpened) => Some(opened),
            _ => state.cluster,
        };
        let file = match self.broken {
            Some(Broken::IgnoreFile) => File::Absent,
            _ => state.file,
        };
        keep(cluster.map(Key::public), file.fact(), opened.public())
    }

    const fn order(&self) -> [Step; STEPS] {
        match self.broken {
            Some(Broken::KeyBeforeFloors) => {
                [Step::Check, Step::Write, Step::Floors, Step::Removals]
            }
            _ => [Step::Floors, Step::Removals, Step::Check, Step::Write],
        }
    }

    /// `set_sealing_key`: the file takes `key`, and a record with no Cluster key takes it.
    fn write(next: &mut State, key: Key) {
        if key != Key::Cluster {
            next.wrote_other = true;
        }
        if matches!(next.file, File::Held(held) if held != key) {
            next.overwrote = true;
        }
        if next.file == File::Torn {
            next.replaced_torn = true;
        }
        if next.flights.iter().all(|flight| *flight != Flight::Idle) {
            next.raced = true;
        }
        next.file = File::Held(key);
        next.cluster = next.cluster.or(Some(key));
    }

    fn decided(next: &mut State, kept: Result<Keep, Conflict>) -> Option<Keep> {
        match kept {
            Ok(Keep::Held) => {
                next.replayed = true;
                Some(Keep::Held)
            }
            Ok(Keep::Write) => Some(Keep::Write),
            Err(conflict) => {
                next.refused = Some(conflict);
                None
            }
        }
    }

    fn install_next(&self, next: &mut State, caller: usize) -> Option<()> {
        let Flight::Installing {
            key,
            kept,
            taken,
            mut checked,
            removed_before_check,
            resumed,
        } = *next.flights.get(caller)?
        else {
            return None;
        };
        let step = *self.order().get(usize::from(taken))?;
        match (step, kept) {
            (Step::Floors, _) => next.floors = true,
            (Step::Removals, _) => next.removals = true,
            (Step::Check | Step::Write, Keep::Held) => {}
            (Step::Check, Keep::Write) => {
                if self.broken != Some(Broken::NoRecheck) && !next.sender_current {
                    next.check_refused = true;
                    *next.flights.get_mut(caller)? = Flight::Idle;
                    return Some(());
                }
                checked = true;
            }
            (Step::Write, Keep::Write) => {
                next.kept_from_removed |= removed_before_check;
                next.late_removal |= checked && !next.sender_current;
                next.retried |= resumed && next.restarted;
                Self::write(next, key);
                next.install_wrote = true;
                next.installed = true;
            }
        }
        *next.flights.get_mut(caller)? = if usize::from(taken) + 1 == STEPS {
            Flight::Idle
        } else {
            Flight::Installing {
                key,
                kept,
                taken: taken + 1,
                checked,
                removed_before_check,
                resumed,
            }
        };
        Some(())
    }
}

impl Model for SealingRecovery {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        let mut starts = Vec::new();
        for founded in [Some(Key::Cluster), None] {
            for file in [
                File::Absent,
                File::Torn,
                File::Held(Key::Cluster),
                File::Held(Key::Other),
            ] {
                starts.push(State {
                    founded,
                    cluster: founded,
                    file,
                    floors: false,
                    removals: false,
                    sender_current: true,
                    flights: [Flight::Idle; CALLERS],
                    starts: [0; CALLERS],
                    restarted: false,
                    lost: false,
                    torn: false,
                    wrote_other: false,
                    overwrote: false,
                    install_wrote: false,
                    kept_from_removed: false,
                    recovered: None,
                    installed: false,
                    replaced_torn: false,
                    replayed: false,
                    raced: false,
                    refused: None,
                    check_refused: false,
                    late_removal: false,
                    retried: false,
                });
            }
        }
        starts
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        for (caller, flight) in state.flights.iter().enumerate() {
            match flight {
                Flight::Idle if state.starts.get(caller).is_some_and(|n| *n < STARTS) => {
                    for key in [Key::Cluster, Key::Other] {
                        for via in [Via::Backup, Via::HandOff] {
                            actions.push(Action::Recover { caller, via, key });
                        }
                        actions.push(Action::InstallOpen { caller, key });
                    }
                }
                Flight::Idle => {}
                Flight::Recovering { .. } => actions.push(Action::RecoverWrite(caller)),
                Flight::Installing { .. } => actions.push(Action::InstallNext(caller)),
            }
        }
        if state.sender_current {
            actions.push(Action::RemoveSender);
        }
        if !state.lost && state.file != File::Absent {
            actions.push(Action::Lose);
        }
        if !state.torn && state.file != File::Torn {
            actions.push(Action::Tear);
        }
        if !state.restarted {
            actions.push(Action::Restart { plant: false });
            actions.push(Action::Restart { plant: true });
        }
    }

    fn next_state(&self, state: &State, action: Action) -> Option<State> {
        let mut next = *state;
        match action {
            Action::Recover { caller, via, key } => {
                *next.starts.get_mut(caller)? += 1;
                // `awaited_key`, then `restore` or `open_hand_off` against it.
                let Some(cluster) = state.cluster else {
                    next.refused = Some(Conflict::NoCluster);
                    return Some(next);
                };
                if key != cluster {
                    return Some(next);
                }
                if Self::decided(&mut next, self.keep(state, key)) == Some(Keep::Write) {
                    *next.flights.get_mut(caller)? = Flight::Recovering { via, key };
                }
            }
            Action::RecoverWrite(caller) => {
                let Flight::Recovering { via, key } = *state.flights.get(caller)? else {
                    return None;
                };
                Self::write(&mut next, key);
                next.recovered = Some(via);
                *next.flights.get_mut(caller)? = Flight::Idle;
            }
            Action::InstallOpen { caller, key } => {
                *next.starts.get_mut(caller)? += 1;
                if state.cluster.is_none() || !state.sender_current {
                    return Some(next);
                }
                if let Some(kept) = Self::decided(&mut next, self.keep(state, key)) {
                    *next.flights.get_mut(caller)? = Flight::Installing {
                        key,
                        kept,
                        taken: 0,
                        checked: false,
                        removed_before_check: false,
                        resumed: state.floors,
                    };
                }
            }
            Action::InstallNext(caller) => self.install_next(&mut next, caller)?,
            Action::RemoveSender => {
                next.sender_current = false;
                for flight in &mut next.flights {
                    if let Flight::Installing {
                        checked: false,
                        removed_before_check,
                        ..
                    } = flight
                    {
                        *removed_before_check = true;
                    }
                }
            }
            Action::Lose => {
                next.lost = true;
                next.file = File::Absent;
            }
            Action::Tear => {
                next.torn = true;
                next.file = File::Torn;
            }
            Action::Restart { plant } => {
                next.restarted = true;
                next.flights = [Flight::Idle; CALLERS];
                if plant {
                    next.file = File::Held(Key::Other);
                }
            }
        }
        Some(next)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::always(ONLY_CLUSTER, |_, s: &State| !s.wrote_other),
            Property::always(NEVER_OVER, |_, s: &State| !s.overwrote),
            Property::always(FLOORS_FIRST, |_, s: &State| {
                !s.install_wrote || (s.floors && s.removals)
            }),
            Property::always(NO_REMOVED, |_, s: &State| !s.kept_from_removed),
            Property::always(FIXED, |_, s: &State| s.cluster == s.founded),
            Property::sometimes(BACKUP, |_, s: &State| s.recovered == Some(Via::Backup)),
            Property::sometimes(HAND_OFF, |_, s: &State| s.recovered == Some(Via::HandOff)),
            Property::sometimes(INSTALLED, |_, s: &State| s.installed),
            Property::sometimes(TORN, |_, s: &State| {
                s.replaced_torn && s.file == File::Held(Key::Cluster)
            }),
            Property::sometimes(REPLAY, |_, s: &State| s.replayed),
            Property::sometimes(RACE, |_, s: &State| s.raced),
            Property::sometimes(HELD_ANOTHER, |_, s: &State| {
                matches!(s.refused, Some(Conflict::HeldAnother(_)))
            }),
            Property::sometimes(NOT_CLUSTER, |_, s: &State| {
                matches!(s.refused, Some(Conflict::NotCluster(_)))
            }),
            Property::sometimes(NO_CLUSTER, |_, s: &State| {
                s.refused == Some(Conflict::NoCluster)
            }),
            Property::sometimes(CHECK_REFUSES, |_, s: &State| s.check_refused),
            Property::sometimes(LATE_REMOVAL, |_, s: &State| s.late_removal),
            Property::sometimes(RETRY, |_, s: &State| s.retried),
        ]
    }
}

impl Narrated for SealingRecovery {
    fn story(&self, path: &[(State, Option<Action>)]) -> String {
        let mut story = String::new();
        for (state, action) in path {
            let _ = writeln!(
                story,
                "  record={:?} file={:?} floors={} removals={} sender_current={} flights={:?}",
                state.cluster,
                state.file,
                state.floors,
                state.removals,
                state.sender_current,
                state.flights,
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
    use stateright::Checker;

    use super::{
        Action, Broken, FLOORS_FIRST, NEVER_OVER, NO_REMOVED, ONLY_CLUSTER, SealingRecovery,
    };
    use crate::harness::{breaks, breaks_where, check, reaches, took_action};

    fn broken(broken: Broken) -> SealingRecovery {
        SealingRecovery {
            broken: Some(broken),
        }
    }

    #[test]
    fn recovery_keeps_only_the_clusters_key_and_floors_land_first() {
        let checker = check(SealingRecovery::shipped());
        checker.assert_properties();
        println!("{} states", checker.unique_state_count());
    }

    #[test]
    fn a_record_with_no_cluster_key_recovers_nothing() {
        // Only a founding that records the expected key makes recovery possible at all.
        assert!(!reaches(SealingRecovery::shipped(), |state| {
            state.founded.is_none() && (state.recovered.is_some() || state.installed)
        }));
    }

    #[test]
    fn keep_trusting_the_opened_key_writes_another() {
        breaks(broken(Broken::TrustOpened), ONLY_CLUSTER);
    }

    #[test]
    fn keep_ignoring_the_file_overwrites_another_key() {
        breaks(broken(Broken::IgnoreFile), NEVER_OVER);
    }

    #[test]
    fn a_key_written_before_its_floors_stands_without_them_after_a_restart() {
        breaks_where(broken(Broken::KeyBeforeFloors), FLOORS_FIRST, |path| {
            took_action(path, Action::Restart { plant: false })
        });
    }

    #[test]
    fn install_without_its_recheck_keeps_a_removed_senders_key() {
        breaks(broken(Broken::NoRecheck), NO_REMOVED);
    }
}
