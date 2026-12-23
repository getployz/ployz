//! Which signed versions of `app/api` still make a new copy on each of two Servers.
//!
//! Each Server keeps its own ledger (`version_ledger` in ployzd-core's docker/), written in
//! the transaction that records a create (`put_created`) or a rotation
//! (`set_rotation_from`), so a crash loses neither half and is left out. A check asks both
//! Servers and calls `ployz_decide::replaced_version::standing`, as
//! `LocalMachine::without_replaced` does.
//!
//! One Deploy runs at a time, as its lease holds it. It creates its copy, which goes In or
//! fails. After that the Deploy retires every other copy, dies and leaves both, or turns
//! unhealthy and puts the old copies back: written In again when it stopped them first, or
//! left as they were. A Restore starts a copy and never asks this check. Between Deploys a
//! person removes copies, as a scale down does.
//!
//! A person signs each version once, before the first Deploy of all or right before its own
//! first one. The other Server may be off for a whole Deploy: the check then misses its
//! ledger, and the Deploy leaves its copies as they are.
//!
//! Left out: clocks that differ between Servers and signers, a version that only a Server
//! that is off ran and saw replaced, a Server that is gone or runs an earlier release and so
//! remembers nothing, and copies no version made, which replace a version as another
//! version's copy does.

use std::fmt::Write as _;

use ployz_core::VersionMemory;
use ployz_decide::replaced_version::{self, Standing};
use stateright::{Model, Property};

use super::{Minute, time};
use crate::harness::Variant;

const VERSIONS: [usize; 3] = [0, 1, 2];
const SERVERS: [usize; 2] = [0, 1];
const MAX_DEPLOYS: u8 = 4;

/// One Server's row of one version.
#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
struct Ledger {
    /// When the copy here was created, while there is one.
    copy: Option<Minute>,
    last_run: Option<Minute>,
    in_created_at: Option<Minute>,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Run {
    version: usize,
    server: usize,
    is_in: bool,
    /// The other Server is off.
    alone: bool,
}

#[derive(Clone, Debug, Default, Hash, PartialEq, Eq)]
struct State {
    clock: Minute,
    ledgers: [[Ledger; 3]; 2],
    run: Option<Run>,
    deploys: u8,
    /// The versions are alike, so each has its first Deploy after the one before it.
    signed: [Option<Minute>; 3],
    /// Ghost: the Servers that saw a finished Deploy of another version take it over, having
    /// run it or made the copy that did.
    replaced: [[bool; 2]; 3],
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
    standing: Standing,
    /// A Deploy replaced the version, as a Server asked here saw.
    replay: bool,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Action {
    Deploy {
        version: usize,
        server: usize,
        alone: bool,
        signed: Signed,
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
}

/// When a Deploy's version was signed: `Already` is on any Deploy of it but the first.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Signed {
    Already,
    BeforeEveryDeploy,
    JustNow,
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
    /// A Server that is off counts as one that remembers nothing.
    SilenceIsNothing,
    /// A version waits for a Server that is off whenever it was signed.
    SilenceWaits,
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
        SERVERS
            .iter()
            .any(|server| self.row(*server, version).copy.is_some())
    }

    fn ran(&self, version: usize) -> bool {
        SERVERS
            .iter()
            .any(|server| self.row(*server, version).last_run.is_some())
    }

    /// The copies of other versions than the Deploy's, on the Servers it reaches.
    fn others(&self, run: Run) -> Vec<(usize, usize)> {
        SERVERS
            .into_iter()
            .filter(|server| *server == run.server || !run.alone)
            .flat_map(|server| VERSIONS.map(|version| (server, version)))
            .filter(|(server, version)| {
                *version != run.version && self.row(*server, *version).copy.is_some()
            })
            .collect()
    }
}

impl Replaced {
    fn has(self, mutation: Mutation) -> bool {
        self.variant.proposal() == Some(mutation)
    }

    fn refuses(self, state: &State, version: usize, server: usize) -> bool {
        self.standing(state, version, server, false) != Standing::Stands
    }

    fn standing(self, state: &State, version: usize, server: usize, alone: bool) -> Standing {
        let signed_at = (state.signed.get(version).copied().flatten()).unwrap_or(state.clock + 1);
        let memories = SERVERS
            .into_iter()
            .filter(|asked| *asked == server || !(alone || self.has(Mutation::AsksNoPeer)))
            .map(|asked| {
                let row = state.row(asked, version);
                VersionMemory {
                    last_run: row.last_run.map(time),
                    held: row.copy.is_some() && !self.has(Mutation::HeldIgnored),
                    overtaken: VERSIONS
                        .into_iter()
                        .filter(|other| *other != version)
                        .filter_map(|other| state.row(asked, other).in_created_at)
                        .max()
                        .map(time),
                }
            });
        let all_answered = !alone || self.has(Mutation::SilenceIsNothing);
        match replaced_version::standing(time(signed_at), memories, all_answered) {
            Standing::Stands if alone && self.has(Mutation::SilenceWaits) => Standing::Unknown,
            standing @ (Standing::Stands | Standing::Replaced | Standing::Unknown) => standing,
        }
    }

    fn go_in(self, state: &mut State, server: usize, version: usize, back: bool) {
        let now = state.clock;
        let skips_run = back && self.has(Mutation::RestoreIsNoRun);
        let in_time = self.has(Mutation::InTimeReplaces);
        let row = state.row_mut(server, version);
        if !skips_run {
            row.last_run = Some(now);
        }
        let since = if in_time { Some(now) } else { row.copy };
        row.in_created_at = row.in_created_at.max(since);
        state.serving = Some(version);
    }
}

impl Model for Replaced {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        vec![State::default()]
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        let unsigned = state.signed.iter().position(Option::is_none);
        match state.run {
            None => {
                for server in SERVERS {
                    for version in VERSIONS {
                        if state.row(server, version).copy.is_some() {
                            actions.push(Action::Remove { version, server });
                        } else if state.deploys < MAX_DEPLOYS
                            && unsigned.is_none_or(|next| version <= next)
                        {
                            let signed: &[Signed] = if unsigned == Some(version) {
                                &[Signed::BeforeEveryDeploy, Signed::JustNow]
                            } else {
                                &[Signed::Already]
                            };
                            for alone in [false, true] {
                                actions.extend(signed.iter().map(|signed| Action::Deploy {
                                    version,
                                    server,
                                    alone,
                                    signed: *signed,
                                }));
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
            Action::Deploy {
                version,
                server,
                alone,
                signed,
            } => {
                state.deploys += 1;
                match signed {
                    Signed::Already => {}
                    Signed::BeforeEveryDeploy => *state.signed.get_mut(version)? = Some(0),
                    Signed::JustNow => *state.signed.get_mut(version)? = Some(state.clock),
                }
                let standing = self.standing(&state, version, server, alone);
                let saw = state.replaced.get_mut(version)?;
                state.checked = Some(Checked {
                    version,
                    server,
                    standing,
                    replay: SERVERS
                        .into_iter()
                        .filter(|asked| *asked == server || !alone)
                        .any(|asked| saw.get(asked).copied().unwrap_or(false)),
                });
                if standing == Standing::Stands {
                    *saw = [false; 2];
                    let now = state.clock;
                    let creation_replaces = self.has(Mutation::CreationReplaces);
                    let row = state.row_mut(server, version);
                    row.copy = Some(now);
                    row.last_run = Some(now);
                    if creation_replaces {
                        row.in_created_at = Some(now);
                    }
                    state.failed = None;
                    state.run = Some(Run {
                        version,
                        server,
                        is_in: false,
                        alone,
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
                state.row_mut(run.server, run.version).copy = None;
                let old = state.others(run);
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
                for (server, version) in state.others(run) {
                    state.row_mut(server, version).copy = None;
                }
                for version in VERSIONS {
                    if version != run.version && state.ran(version) && !state.held(version) {
                        for server in SERVERS {
                            if server == run.server || state.row(server, version).last_run.is_some()
                            {
                                *state.replaced.get_mut(version)?.get_mut(server)? = true;
                            }
                        }
                    }
                }
            }
            Action::Die => state.run = None,
            Action::Remove { version, server } => state.row_mut(server, version).copy = None,
        }
        Some(state)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::always(NO_REPLAY, |_, state: &State| {
                state
                    .checked
                    .is_none_or(|checked| checked.standing != Standing::Stands || !checked.replay)
            }),
            Property::always(SIGNED_LAST, |model, state: &State| {
                let unsigned = state.signed.iter().position(Option::is_none);
                unsigned.is_none_or(|version| {
                    SERVERS
                        .iter()
                        .all(|on| model.standing(state, version, *on, true) == Standing::Stands)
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
                    checked.standing == Standing::Replaced
                        && state
                            .row(checked.server, checked.version)
                            .last_run
                            .is_none()
                })
            }),
            Property::sometimes(MOVED, |_, state: &State| {
                state.checked.is_some_and(|checked| {
                    checked.standing == Standing::Stands
                        && SERVERS
                            .iter()
                            .all(|server| state.row(*server, checked.version).last_run.is_some())
                })
            }),
        ]
    }
}

const NO_REPLAY: &str = "no Server makes a copy under a version a Server it reads saw replaced";
const SIGNED_LAST: &str = "a version signed now makes copies while the other Server is off";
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
            (Mutation::SilenceIsNothing, NO_REPLAY),
            (Mutation::SilenceWaits, SIGNED_LAST),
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
