//! Which signed versions of `app/api` still make a new copy on each of two Servers.
//!
//! Each Server keeps its own ledger (`version_ledger` in ployzd-core's docker/), written in
//! the transaction that records a create (`put_created`) or a rotation
//! (`set_rotation_from`), so a crash loses neither half and is left out. A check asks both
//! Servers and calls `ployz_decide::replaced_version::replaced`, as
//! `LocalMachine::without_replaced` does.
//!
//! One Deploy runs at a time, as its lease holds it. It creates its copy, which goes In or
//! fails. After that the Deploy retires every other copy, dies and leaves both, or turns
//! unhealthy and puts the old copies back: written In again when it stopped them first, or
//! left as they were. A Restore starts a copy and never asks this check. Between Deploys a
//! person removes copies, as a scale down does, and a version is applied to a copy that is In
//! without making one (`version_ledger::applied`), as a new limit is. Anyone may apply one
//! again at any time, on either Server. A copy of the one version that serves, as a drain
//! makes, takes over from nothing (`ployz_decide::replaced_version::repeats`).
//!
//! Left out: clocks that differ between Servers, a Server that is gone or runs an earlier
//! release and so remembers nothing, and copies no version made, which replace a version as
//! another version's copy does.

use std::fmt::Write as _;

use ployz_core::{ServingCopy, VersionMemory, authority::PayloadDigest};
use ployz_decide::replaced_version;
use stateright::{Model, Property};

use super::{Minute, time};
use crate::harness::Variant;

const VERSIONS: [usize; 3] = [0, 1, 2];
const SERVERS: [usize; 2] = [0, 1];
/// Deploys that make a copy, and those that only change one.
const MAX_DEPLOYS: u8 = 4;

/// One Server's row of one version.
#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
struct Ledger {
    /// When the copy here was created, or the first of those it repeats, while there is one.
    copy: Option<Minute>,
    /// That copy went In.
    is_in: bool,
    /// The version whose copy here this one changed without making one.
    changed: Option<usize>,
    last_run: Option<Minute>,
    in_created_at: Option<Minute>,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Run {
    version: usize,
    server: usize,
    is_in: bool,
    /// It makes another copy of what already serves alone.
    repeats: bool,
}

#[derive(Clone, Debug, Default, Hash, PartialEq, Eq)]
struct State {
    clock: Minute,
    ledgers: [[Ledger; 3]; 2],
    run: Option<Run>,
    deploys: u8,
    /// Ghost: a Deploy made a copy of it, or it changed one.
    used: [bool; 3],
    /// Ghost: a Deploy of another version finished after it ran.
    replaced: [bool; 3],
    /// Ghost: its last Deploy failed, and nothing was deployed since.
    failed: Option<usize>,
    /// Ghost: the version that went In last.
    serving: Option<usize>,
    /// Ghost: what the last check decided.
    checked: Option<Checked>,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Checked {
    version: usize,
    server: usize,
    admitted: bool,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Action {
    Deploy {
        version: usize,
        server: usize,
    },
    GoIn,
    Fail {
        stopped_first: bool,
    },
    Finish,
    Die,
    Remove {
        version: usize,
        server: usize,
    },
    /// `version` changes the copy `of` made.
    Apply {
        version: usize,
        of: usize,
        server: usize,
    },
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Mutation {
    /// A Server asks only its own ledger.
    AsksNoPeer,
    /// A copy that is still there doesn't keep its version.
    HeldIgnored,
    /// A copy replaces a version as soon as it is created.
    CreationReplaces,
    /// A copy put back In doesn't count as a run of its version.
    RestoreIsNoRun,
    /// A copy replaces what ran before it went In, not what ran before it was created.
    InTimeReplaces,
    /// A version applied without making a copy leaves no record.
    AppliedUnrecorded,
    /// Applying a version a Server remembers counts as another run of it.
    AppliedAgain,
    /// A version applied to a copy isn't held by it.
    AppliedNotHeld,
    /// Another copy of what already serves alone counts as made now.
    RepeatIsNewer,
}

#[derive(Clone, Copy, Debug)]
struct Replaced {
    variant: Variant<Mutation>,
}

impl State {
    fn row(&self, server: usize, version: usize) -> Ledger {
        *self
            .ledgers
            .get(server)
            .and_then(|rows| rows.get(version))
            .expect("a ledger row")
    }

    fn row_mut(&mut self, server: usize, version: usize) -> &mut Ledger {
        self.ledgers
            .get_mut(server)
            .and_then(|rows| rows.get_mut(version))
            .expect("a ledger row")
    }

    fn held(&self, version: usize) -> bool {
        SERVERS.iter().any(|server| {
            let row = self.row(*server, version);
            row.copy.is_some() || row.changed.is_some()
        })
    }

    /// The versions applied to the copy `of` made on `server`.
    fn changing(&self, server: usize, of: usize) -> Vec<usize> {
        VERSIONS
            .into_iter()
            .filter(|version| self.row(server, *version).changed == Some(of))
            .collect()
    }

    fn remove(&mut self, server: usize, version: usize) {
        let row = self.row_mut(server, version);
        (row.copy, row.is_in) = (None, false);
        for change in self.changing(server, version) {
            self.row_mut(server, change).changed = None;
        }
    }

    fn ran(&self, version: usize) -> bool {
        SERVERS
            .iter()
            .any(|server| self.row(*server, version).last_run.is_some())
    }

    fn others(&self, than: usize) -> Vec<(usize, usize)> {
        SERVERS
            .into_iter()
            .flat_map(|server| VERSIONS.map(|version| (server, version)))
            .filter(|(server, version)| {
                *version != than && self.row(*server, *version).copy.is_some()
            })
            .collect()
    }
}

impl Replaced {
    fn has(self, mutation: Mutation) -> bool {
        self.variant.proposal() == Some(mutation)
    }

    fn refuses(self, state: &State, version: usize, server: usize) -> bool {
        let memories = SERVERS
            .into_iter()
            .filter(|asked| *asked == server || !self.has(Mutation::AsksNoPeer))
            .map(|asked| {
                let row = state.row(asked, version);
                VersionMemory {
                    last_run: row.last_run.map(time),
                    held: (row.copy.is_some()
                        || row.changed.is_some() && !self.has(Mutation::AppliedNotHeld))
                        && !self.has(Mutation::HeldIgnored),
                    overtaken: VERSIONS
                        .into_iter()
                        .filter(|other| *other != version)
                        .filter_map(|other| state.row(asked, other).in_created_at)
                        .max()
                        .map(time),
                }
            });
        replaced_version::replaced(memories)
    }

    /// When a copy of `version` made now counts as made.
    fn since(self, state: &State, version: usize) -> Option<Minute> {
        let digest = |version| {
            PayloadDigest::from_bytes([u8::try_from(version).expect("a small number"); 32])
        };
        let serving: Vec<_> = SERVERS
            .into_iter()
            .flat_map(|server| VERSIONS.map(|version| (version, state.row(server, version))))
            .filter(|(_, row)| row.is_in)
            .filter_map(|(version, row)| {
                Some(ServingCopy {
                    digest: Some(digest(version)),
                    since: time(row.copy?),
                    versions: Vec::new(),
                })
            })
            .collect();
        let since = replaced_version::repeats(digest(version), &serving).since?;
        (0..state.clock).find(|minute| time(*minute) == since)
    }

    fn go_in(self, state: &mut State, server: usize, version: usize, back: bool) {
        let now = state.clock;
        let skips_run = back && self.has(Mutation::RestoreIsNoRun);
        let in_time = self.has(Mutation::InTimeReplaces);
        let row = state.row_mut(server, version);
        row.is_in = true;
        if !skips_run {
            row.last_run = Some(now);
        }
        let since = if in_time { Some(now) } else { row.copy };
        row.in_created_at = row.in_created_at.max(since);
        state.serving = Some(version);
        for change in state.changing(server, version) {
            let row = state.row_mut(server, change);
            row.last_run = Some(now);
            row.in_created_at = row.in_created_at.max(since);
            state.serving = Some(change);
        }
    }
}

impl Model for Replaced {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        vec![State::default()]
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        match state.run {
            None => {
                for server in SERVERS {
                    for version in VERSIONS {
                        if state.row(server, version).copy.is_some() {
                            actions.push(Action::Remove { version, server });
                            continue;
                        }
                        if state.deploys == MAX_DEPLOYS {
                            continue;
                        }
                        actions.push(Action::Deploy { version, server });
                        for of in VERSIONS {
                            let made = state.row(server, of);
                            if made.is_in {
                                actions.push(Action::Apply {
                                    version,
                                    of,
                                    server,
                                });
                            }
                        }
                    }
                }
            }
            Some(run) => {
                actions.push(Action::Die);
                actions.push(Action::Fail {
                    stopped_first: true,
                });
                actions.push(Action::Fail {
                    stopped_first: false,
                });
                actions.push(if run.is_in {
                    Action::Finish
                } else {
                    Action::GoIn
                });
            }
        }
    }

    fn next_state(&self, last: &State, action: Action) -> Option<State> {
        let mut state = last.clone();
        state.clock += 1;
        state.checked = None;
        match action {
            Action::Deploy { version, server } => {
                state.deploys += 1;
                let admitted = !self.refuses(last, version, server);
                state.checked = Some(Checked {
                    version,
                    server,
                    admitted,
                });
                if admitted {
                    *state.used.get_mut(version)? = true;
                    let now = state.clock;
                    let since = self.since(last, version);
                    let as_new = self.has(Mutation::RepeatIsNewer);
                    let creation_replaces = self.has(Mutation::CreationReplaces);
                    let row = state.row_mut(server, version);
                    row.copy = Some(if as_new { now } else { since.unwrap_or(now) });
                    row.last_run = Some(now);
                    if creation_replaces {
                        row.in_created_at = Some(now);
                    }
                    if since.is_none() {
                        state.failed = None;
                    }
                    state.run = Some(Run {
                        version,
                        server,
                        is_in: false,
                        repeats: since.is_some(),
                    });
                }
            }
            Action::GoIn => {
                let run = state.run.as_mut()?;
                run.is_in = true;
                let Run {
                    version, server, ..
                } = *run;
                self.go_in(&mut state, server, version, false);
            }
            Action::Fail { stopped_first } => {
                let run = state.run.take()?;
                state.remove(run.server, run.version);
                let old = state.others(run.version);
                if old.is_empty() || (run.is_in && !stopped_first) {
                    return None;
                }
                if stopped_first {
                    for (server, version) in old {
                        self.go_in(&mut state, server, version, true);
                    }
                }
                state.failed = Some(run.version);
            }
            Action::Finish => {
                let run = state.run.take()?;
                for (server, version) in state.others(run.version) {
                    state.remove(server, version);
                }
                for version in VERSIONS {
                    if !run.repeats
                        && version != run.version
                        && *state.used.get(version)?
                        && !state.held(version)
                    {
                        *state.replaced.get_mut(version)? = true;
                    }
                }
            }
            Action::Die => state.run = None,
            Action::Remove { version, server } => state.remove(server, version),
            Action::Apply {
                version,
                of,
                server,
            } => {
                state.deploys += 1;
                if last.ran(version) && !self.has(Mutation::AppliedAgain) {
                    return None;
                }
                *state.used.get_mut(version)? = true;
                if !self.has(Mutation::AppliedUnrecorded) {
                    let now = state.clock;
                    let row = state.row_mut(server, version);
                    row.last_run = Some(now);
                    row.changed = Some(of);
                    state.serving = Some(version);
                }
            }
        }
        Some(state)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::always(NO_REPLAY, |_, state: &State| {
                state.checked.is_none_or(|checked| {
                    !checked.admitted || !state.replaced.get(checked.version).unwrap_or(&false)
                })
            }),
            Property::always(HELD_STAYS, |model, state: &State| {
                VERSIONS.into_iter().all(|version| {
                    !state.held(version)
                        || SERVERS.iter().all(|on| !model.refuses(state, version, *on))
                })
            }),
            Property::always(UNRUN_STAYS, |model, state: &State| {
                VERSIONS.into_iter().all(|version| {
                    state.ran(version)
                        || SERVERS.iter().all(|on| !model.refuses(state, version, *on))
                })
            }),
            Property::always(FAILED_AGAIN, |model, state: &State| {
                state.failed.is_none_or(|version| {
                    SERVERS.iter().all(|on| !model.refuses(state, version, *on))
                })
            }),
            Property::always(SERVING_STAYS, |model, state: &State| {
                state.serving.is_none_or(|version| {
                    SERVERS.iter().all(|on| !model.refuses(state, version, *on))
                })
            }),
            Property::sometimes(REFUSED_ELSEWHERE, |_, state: &State| {
                state.checked.is_some_and(|checked| {
                    !checked.admitted
                        && state
                            .row(checked.server, checked.version)
                            .last_run
                            .is_none()
                })
            }),
            Property::sometimes(MOVED, |_, state: &State| {
                state.checked.is_some_and(|checked| {
                    checked.admitted
                        && SERVERS
                            .iter()
                            .all(|server| state.row(*server, checked.version).last_run.is_some())
                })
            }),
        ]
    }
}

const NO_REPLAY: &str =
    "no Server makes a copy under a version a finished Deploy of another replaced";
const HELD_STAYS: &str = "a version with a copy on any Server still makes copies on both";
const UNRUN_STAYS: &str = "a version that never ran is never refused, whenever it was approved";
const FAILED_AGAIN: &str = "a version whose Deploy failed can be deployed again";
const SERVING_STAYS: &str = "the version that went In last still makes copies, even from none";
const REFUSED_ELSEWHERE: &str = "a Server that never ran a replaced version refuses it";
const MOVED: &str = "a version that ran on one Server makes a copy on the other";

fn story(path: &[(State, Option<Action>)]) -> String {
    let mut story = String::new();
    let mut led_by = None;
    for (n, (state, action)) in path.iter().enumerate() {
        let _ = writeln!(
            story,
            "{n:2}. {led_by:?}\n    run={:?} checked={:?} ledgers={:?}",
            state.run, state.checked, state.ledgers
        );
        led_by = *action;
    }
    story
}

mod tests {
    use super::*;
    use crate::harness::{Narrated, breaks, check};
    use stateright::Checker;

    impl Narrated for Replaced {
        fn story(&self, path: &[(State, Option<Action>)]) -> String {
            story(path)
        }
    }

    #[test]
    fn a_finished_deploy_ends_the_versions_it_replaced_and_no_other() {
        let checker = check(Replaced {
            variant: Variant::Shipped,
        });
        println!("replaced: {} states", checker.unique_state_count());
        checker.assert_properties();
    }

    #[test]
    fn each_part_of_the_decision_is_needed() {
        for (mutation, broken) in [
            (Mutation::AsksNoPeer, NO_REPLAY),
            (Mutation::HeldIgnored, HELD_STAYS),
            (Mutation::CreationReplaces, SERVING_STAYS),
            (Mutation::RestoreIsNoRun, SERVING_STAYS),
            (Mutation::InTimeReplaces, FAILED_AGAIN),
            (Mutation::AppliedUnrecorded, NO_REPLAY),
            (Mutation::AppliedAgain, NO_REPLAY),
            (Mutation::AppliedNotHeld, HELD_STAYS),
            (Mutation::RepeatIsNewer, FAILED_AGAIN),
        ] {
            breaks(
                Replaced {
                    variant: Variant::Proposed(mutation),
                },
                broken,
            );
        }
    }
}
