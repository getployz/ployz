//! Which finished builds of an automatic deploy rule still ship on each of two Servers,
//! while its branch moves on and back. The rule covers one Service, or two that share the
//! branch, whose builds are presented one by one.
//!
//! A Server reads the branch's head from GitHub when it builds, and keeps the build. Anyone
//! may present any finished build to either Server, at any time and as often as they like,
//! while the other Server answers or is off. The Server decides as
//! `LocalMachine::newest_commit` does (ployzd-core's newest_commit.rs), with the real
//! `ployz_decide::branch_head` and `ployz_decide::replaced_version`. A copy that ships takes
//! the place of every other one of its Service, or fails and is removed. Once, a drain moves
//! the copy of a build or of a signed version, or a lost one is made again. Once per Service,
//! a person deploys a signed version over a build, which asks none of this: one no push ran,
//! or a rollback to what a push ran, which each Server keeps by its commit. That deploy may
//! stop halfway, with the build still on the other Server, and be sent again. A copy counts
//! as taking over as `LocalMachine::repeats_serving` says (ployzd-core's replaced.rs).
//!
//! Each step but a push takes an hour, so the two hours a read counts while a Server is off
//! are two steps. With two Services both Servers always answer and the branch moves once,
//! since the head belongs to the branch, not to a Service.
//!
//! Left out: a Server from an earlier release, which turns the check off; two heads read in
//! one second, where the commit asked for wins; previews and registry rules; and what a
//! commit read while a Server was off does to a later rollback, since that Server's reads
//! can then name the same build otherwise.

use std::fmt::Write as _;

use ployz_core::{
    BranchHead, ServingCopy, VersionMemory,
    authority::{CommitSha, PayloadDigest, Timestamp},
};
use ployz_decide::{
    branch_head::{self, Place},
    replaced_version,
};
use stateright::{Model, Property};

use crate::harness::Variant;

type Hour = u8;
/// Which stretch of the branch's history, in the order Servers read it.
type Stretch = u8;

const SERVERS: [usize; 2] = [0, 1];
const COMMITS: [usize; 2] = [0, 1];

/// Which Services the rule covers, and how much happens to them.
#[derive(Clone, Copy, Debug)]
struct Bounds {
    services: &'static [usize],
    pushes: u8,
    builds: u8,
    deploys: u8,
    a_server_goes_off: bool,
    /// A copy moves once, and a person's deploy may stop halfway.
    copies_move: bool,
}

const ONE_SERVICE: Bounds = Bounds {
    services: &[0],
    pushes: 2,
    builds: 3,
    deploys: 2,
    a_server_goes_off: true,
    copies_move: true,
};
/// One push fails to start and is sent again.
const PUSH_FAILS: Bounds = Bounds {
    services: &[0],
    pushes: 1,
    builds: 2,
    deploys: 3,
    a_server_goes_off: false,
    copies_move: true,
};
const TWO_SERVICES: Bounds = Bounds {
    services: &[0, 1],
    pushes: 1,
    builds: 2,
    deploys: 3,
    a_server_goes_off: false,
    copies_move: false,
};

fn time(hour: Hour) -> Timestamp {
    Timestamp::from_millis(1_800_000_000_000 + u64::from(hour) * 3_600_000).expect("a safe time")
}

fn hour(at: Timestamp) -> Hour {
    (0..=Hour::MAX)
        .find(|hour| time(*hour) == at)
        .expect("an hour")
}

fn sha(commit: usize) -> CommitSha {
    CommitSha::parse(
        ["a", "b"]
            .get(commit)
            .expect("a commit")
            .repeat(40)
            .as_str(),
    )
    .expect("a commit")
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, PartialOrd, Ord)]
enum RollbackTarget {
    Pushed { commit: usize },
    NeverPushed,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, PartialOrd, Ord)]
enum Ran {
    Build(CommitSha, Option<Timestamp>, Option<usize>),
    Signed {
        service: usize,
        runs: RollbackTarget,
    },
    Unnamed(usize),
}

/// What a copy under `ran` runs. A commit builds the same image each time.
fn digest(ran: Ran) -> PayloadDigest {
    PayloadDigest::from_bytes(match ran {
        Ran::Build(commit, ..) if commit == sha(0) => [0; 32],
        Ran::Signed {
            runs: RollbackTarget::Pushed { commit: 0 },
            ..
        } => [0; 32],
        Ran::Build(..)
        | Ran::Signed {
            runs: RollbackTarget::Pushed { .. },
            ..
        } => [1; 32],
        Ran::Signed {
            runs: RollbackTarget::NeverPushed,
            ..
        } => [2; 32],
        Ran::Unnamed(_) => [3; 32],
    })
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Row {
    service: usize,
    ran: Ran,
    last_run: Hour,
    in_created_at: Option<Hour>,
}

#[derive(Clone, Debug, Default, Hash, PartialEq, Eq)]
struct Server {
    head: Option<BranchHead>,
    rows: Vec<Row>,
    /// What the copy In here of each Service runs under, none when there is no copy.
    copies: [Vec<Ran>; 2],
    /// Ghost: the newest stretch it read or ran a commit of.
    knows: Stretch,
}

#[derive(Clone, Debug, Default, Hash, PartialEq, Eq)]
struct State {
    clock: Hour,
    head: usize,
    pushes: u8,
    builds: u8,
    deploys: u8,
    rollbacks: [RollbackProgress; 2],
    repeated: bool,
    servers: [Server; 2],
    /// Ghost: when each commit was last read as the head, and in which stretch.
    read: [Option<(Hour, Stretch)>; 2],
    /// Ghost: the commit read last.
    newest: Option<usize>,
    /// Ghost: the stretches whose commit each Service ran, and those it had before its
    /// rollback.
    ran: [[bool; 5]; 2],
    rolled_back: [[bool; 5]; 2],
    /// Ghost: a build shipped while a Server was off.
    apart: bool,
    presented: Option<Presented>,
}

#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
enum RollbackProgress {
    #[default]
    Never,
    Halfway {
        target: RollbackTarget,
    },
    Everywhere {
        target: RollbackTarget,
    },
}

impl RollbackProgress {
    const fn target(self) -> Option<RollbackTarget> {
        match self {
            Self::Never => None,
            Self::Halfway { target } | Self::Everywhere { target } => Some(target),
        }
    }
}

/// Ghost: the last build presented, and how it stood when it was.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Presented {
    service: usize,
    shipped: bool,
    off: bool,
    newest: bool,
    /// Hours since a Server read it as the head.
    age: Hour,
    older_than_known: bool,
    rolled_back: bool,
    is_rollback_target: bool,
    apart: bool,
    /// It ran before, and its copy is gone.
    again: bool,
    /// The branch left it and came back.
    back: bool,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Action {
    Push,
    Build {
        server: usize,
    },
    Present {
        service: usize,
        commit: usize,
        server: usize,
        off: bool,
        fails: bool,
    },
    /// `halfway` leaves the other Server's copy.
    Rollback {
        service: usize,
        server: usize,
        target: RollbackTarget,
        halfway: bool,
    },
    /// The copy on `from` moves to `server`, or is made again there.
    Repeat {
        service: usize,
        from: usize,
        server: usize,
    },
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Mutation {
    /// No Server asks whether the commit is the newest, as before this check.
    AnyCommit,
    AsksNoPeer,
    /// Only a build keeps the head it read, not a Server that runs the commit.
    RunKeepsNothing,
    /// A Server that is off never makes a read too old.
    AnyAge,
    /// Nothing asks whether a later copy replaced the build.
    ReplacedIgnored,
    /// A branch that comes back to a commit names the same build.
    SameBuildWhenBack,
    /// Each read of a commit names another build.
    EachReadIsABuild,
    /// Services of one rule name the same build, as before the ID named one.
    ServicesShareABuild,
    PushedCopyOmitsBuild,
    /// A repeated copy is any new one: it says neither which build it runs nor since when.
    RepeatNamesNothing,
    /// A repeated copy of a build names it, and counts as made now.
    RepeatIsNewer,
    /// A repeated copy of a signed version counts as made now.
    SignedRepeatIsNewer,
    /// A copy of what serves takes over from nothing, also while something else serves too.
    RivalIgnored,
}

#[derive(Clone, Copy, Debug)]
struct Newest {
    variant: Variant<Mutation>,
    bounds: Bounds,
}

impl State {
    fn server(&self, server: usize) -> &Server {
        self.servers.get(server).expect("a Server")
    }

    fn server_mut(&mut self, server: usize) -> &mut Server {
        self.servers.get_mut(server).expect("a Server")
    }

    fn stretch(&self) -> Stretch {
        self.newest
            .and_then(|commit| *self.read.get(commit)?)
            .map_or(0, |(_, stretch)| stretch)
    }

    fn copy(&self, service: usize, server: usize) -> &[Ran] {
        (self.server(server).copies.get(service)).expect("a Service")
    }

    /// Record a copy under `versions` on `server`, which took the Service over at `since` if
    /// it went In.
    fn run(&mut self, (service, server): (usize, usize), versions: Vec<Ran>, since: Option<Hour>) {
        let now = self.clock;
        let rows = &mut self.server_mut(server).rows;
        for &ran in &versions {
            if let Some(row) = rows
                .iter_mut()
                .find(|row| (row.service, row.ran) == (service, ran))
            {
                row.last_run = now;
                row.in_created_at = row.in_created_at.max(since);
            } else {
                rows.push(Row {
                    service,
                    ran,
                    last_run: now,
                    in_created_at: since,
                });
            }
        }
        if since.is_some() {
            *self.copy_mut(service, server) = versions;
        }
    }

    fn rollback_targets(&self, service: usize) -> Vec<RollbackTarget> {
        let pushed = COMMITS.into_iter().filter(|commit| {
            self.servers
                .iter()
                .flat_map(|server| &server.rows)
                .any(|row| {
                    row.service == service
                        && matches!(row.ran, Ran::Build(ran, ..) if ran == sha(*commit))
                })
        });
        pushed
            .map(|commit| RollbackTarget::Pushed { commit })
            .chain([RollbackTarget::NeverPushed])
            .collect()
    }

    fn all_serving_copies_match(&self, service: usize, ran: Ran) -> bool {
        let mut copies = (SERVERS.into_iter())
            .filter_map(|server| self.copy(service, server).first())
            .peekable();
        copies.peek().is_some() && copies.all(|copy| digest(*copy) == digest(ran))
    }

    fn copy_mut(&mut self, service: usize, server: usize) -> &mut Vec<Ran> {
        (self.server_mut(server).copies)
            .get_mut(service)
            .expect("a Service")
    }
}

impl Newest {
    fn has(self, mutation: Mutation) -> bool {
        self.variant.proposal() == Some(mutation)
    }

    /// What a copy of `ran` made now runs under, and when it takes `service` over.
    fn made(self, state: &State, service: usize, ran: Ran) -> (Vec<Ran>, Hour) {
        let copies: Vec<_> = SERVERS
            .into_iter()
            .map(|server| (server, state.copy(service, server)))
            .filter_map(|(server, versions)| Some((server, versions, *versions.first()?)))
            .filter(|(.., copy)| !self.has(Mutation::RivalIgnored) || digest(*copy) == digest(ran))
            .collect();
        let serving: Vec<_> = copies
            .iter()
            .filter_map(|(server, _, copy)| {
                let row = (state.server(*server).rows.iter())
                    .find(|row| (row.service, row.ran) == (service, *copy))?;
                Some(ServingCopy {
                    digest: Some(digest(*copy)),
                    since: time(row.in_created_at?),
                    versions: Vec::new(),
                })
            })
            .collect();
        let as_new = match ran {
            Ran::Build(..) => self.has(Mutation::RepeatIsNewer),
            Ran::Signed { .. } => self.has(Mutation::SignedRepeatIsNewer),
            Ran::Unnamed(_) => true,
        };
        let repeated = replaced_version::repeats(digest(ran), &serving);
        let since = repeated.since.filter(|_| !as_new);
        let mut versions = vec![ran];
        for (_, others, copy) in copies {
            for other in others {
                if digest(copy) == digest(ran) && !versions.contains(other) {
                    versions.push(*other);
                }
            }
        }
        versions.sort_unstable();
        (versions, since.map_or(state.clock, hour))
    }

    /// The head `commit` ships as for `service` on `server`, and what its copy runs under.
    fn admits(
        self,
        state: &State,
        (service, commit): (usize, usize),
        server: usize,
        off: bool,
    ) -> Option<(BranchHead, Ran)> {
        let asked = || {
            SERVERS
                .into_iter()
                .filter(move |asked| *asked == server || !off && !self.has(Mutation::AsksNoPeer))
                .map(|asked| state.server(asked))
        };
        let commit = sha(commit);
        let heads: Vec<_> = asked().filter_map(|server| server.head).collect();
        let newest = branch_head::newest(&heads, commit);
        let silent = off && !self.has(Mutation::AnyAge);
        let head = if self.has(Mutation::AnyCommit) {
            branch_head::read(commit, time(0))
        } else if branch_head::place(newest.as_ref(), commit, silent, time(state.clock))
            == Place::Newest
        {
            newest?
        } else {
            return None;
        };
        let ran = Ran::Build(
            commit,
            if self.has(Mutation::SameBuildWhenBack) {
                None
            } else if self.has(Mutation::EachReadIsABuild) {
                Some(head.at)
            } else {
                Some(head.since)
            },
            (!self.has(Mutation::ServicesShareABuild)).then_some(service),
        );
        let memories = asked().map(|server| VersionMemory {
            last_run: (server.rows.iter())
                .filter(|row| row.ran == ran)
                .map(|row| row.last_run)
                .max()
                .map(time),
            held: (server.copies.iter()).any(|copy| copy.contains(&ran)),
            overtaken: (server.rows.iter())
                .filter(|row| {
                    row.ran != ran
                        && (row.service == service
                            || (server.rows.iter())
                                .any(|other| other.ran == ran && other.service == row.service))
                })
                .filter_map(|row| row.in_created_at)
                .max()
                .map(time),
        });
        (self.has(Mutation::ReplacedIgnored)
            || replaced_version::standing((head.since, time(state.clock)), memories, !off)
                != replaced_version::Standing::Replaced)
            .then_some((head, ran))
    }
}

impl Model for Newest {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        vec![State::default()]
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        if state.pushes < self.bounds.pushes {
            actions.push(Action::Push);
        }
        for server in SERVERS {
            if state.builds < self.bounds.builds {
                actions.push(Action::Build { server });
            }
            for &service in self.bounds.services {
                let rollback = state.rollbacks.get(service).copied().unwrap_or_default();
                let targets = match rollback {
                    RollbackProgress::Never => state.rollback_targets(service),
                    RollbackProgress::Halfway { target } => vec![target],
                    RollbackProgress::Everywhere { .. } => Vec::new(),
                };
                if state.deploys > 0 {
                    actions.extend(targets.iter().map(|&target| Action::Rollback {
                        service,
                        server,
                        target,
                        halfway: false,
                    }));
                }
                let elsewhere = |at: usize| {
                    at != server && matches!(state.copy(service, at), [Ran::Build(..), ..])
                };
                if self.bounds.copies_move
                    && rollback == RollbackProgress::Never
                    && SERVERS.into_iter().any(elsewhere)
                {
                    actions.extend(targets.iter().map(|&target| Action::Rollback {
                        service,
                        server,
                        target,
                        halfway: true,
                    }));
                }
                for from in SERVERS {
                    let copy = |at: usize| state.copy(service, at);
                    let taken = !copy(server).is_empty() && copy(server) != copy(from);
                    if self.bounds.copies_move
                        && !state.repeated
                        && !copy(from).is_empty()
                        && !taken
                    {
                        actions.push(Action::Repeat {
                            service,
                            from,
                            server,
                        });
                    }
                }
                if state.deploys == self.bounds.deploys {
                    continue;
                }
                for commit in COMMITS {
                    if state.read.get(commit).is_none_or(Option::is_none) {
                        continue;
                    }
                    for off in [false, true] {
                        if off && !self.bounds.a_server_goes_off {
                            continue;
                        }
                        for fails in [false, true] {
                            actions.push(Action::Present {
                                service,
                                commit,
                                server,
                                off,
                                fails,
                            });
                        }
                    }
                }
            }
        }
    }

    fn next_state(&self, last: &State, action: Action) -> Option<State> {
        let mut state = last.clone();
        state.presented = None;
        if !matches!(action, Action::Push) {
            state.clock += 1;
        }
        match action {
            Action::Push => {
                state.pushes += 1;
                state.head = 1 - state.head;
            }
            Action::Build { server } => {
                state.builds += 1;
                let commit = state.head;
                let moved = last.newest != Some(commit);
                let stretch = last.stretch() + u8::from(moved);
                *state.read.get_mut(commit)? = Some((state.clock, stretch));
                state.newest = Some(commit);
                let read = branch_head::read(sha(commit), time(state.clock));
                let kept = state.server_mut(server);
                let known: Vec<_> = kept.head.into_iter().chain([read]).collect();
                kept.head = branch_head::newest(&known, read.commit);
                kept.knows = stretch;
            }
            Action::Present {
                service,
                commit,
                server,
                off,
                fails,
            } => {
                state.deploys += 1;
                let (at, stretch) = (*last.read.get(commit)?)?;
                let shipped = self.admits(last, (service, commit), server, off);
                if shipped.is_none() && fails {
                    return None;
                }
                let of = |stretches: &[[bool; 5]; 2]| {
                    stretches.get(service)?.get(usize::from(stretch)).copied()
                };
                state.presented = Some(Presented {
                    service,
                    shipped: shipped.is_some(),
                    off,
                    newest: last.newest == Some(commit),
                    age: last.clock - at,
                    older_than_known: stretch < last.server(server).knows,
                    rolled_back: of(&last.rolled_back)?,
                    is_rollback_target: last.rollbacks.get(service)?.target()
 == Some(RollbackTarget::Pushed { commit }),
                    apart: last.apart,
                    again: of(&last.ran)?
                        && SERVERS.iter().all(|server| {
                            !matches!(last.copy(service, *server), [Ran::Build(ran, ..), ..] if *ran == sha(commit))
                        }),
                    back: stretch > 2,
                });
                if let Some((head, ran)) = shipped {
                    let ran = if self.has(Mutation::PushedCopyOmitsBuild) {
                        Ran::Unnamed(service)
                    } else {
                        ran
                    };
                    let (versions, since) = self.made(&state, service, ran);
                    if !fails {
                        for other in SERVERS {
                            state.copy_mut(service, other).clear();
                        }
                    }
                    state.run((service, server), versions, (!fails).then_some(since));
                    state.apart |= off;
                    *state.ran.get_mut(service)?.get_mut(usize::from(stretch))? = true;
                    let kept = state.server_mut(server);
                    kept.knows = kept.knows.max(stretch);
                    if !self.has(Mutation::RunKeepsNothing) && !self.has(Mutation::AnyCommit) {
                        let known: Vec<_> = kept.head.into_iter().chain([head]).collect();
                        kept.head = branch_head::newest(&known, head.commit);
                    }
                }
            }
            Action::Rollback {
                service,
                server,
                target,
                halfway,
            } => {
                let ran = Ran::Signed {
                    service,
                    runs: target,
                };
                let (versions, since) = self.made(&state, service, ran);
                *state.rollbacks.get_mut(service)? = if halfway {
                    RollbackProgress::Halfway { target }
                } else {
                    if !last.all_serving_copies_match(service, ran) {
                        *state.rolled_back.get_mut(service)? = *last.ran.get(service)?;
                    }
                    for other in SERVERS {
                        state.copy_mut(service, other).clear();
                    }
                    RollbackProgress::Everywhere { target }
                };
                state.run((service, server), versions, Some(since));
            }
            Action::Repeat {
                service,
                from,
                server,
            } => {
                state.repeated = true;
                let ran = match *last.copy(service, from).first()? {
                    Ran::Build(..) if self.has(Mutation::RepeatNamesNothing) => {
                        Ran::Unnamed(service)
                    }
                    copy @ (Ran::Build(..) | Ran::Signed { .. } | Ran::Unnamed(_)) => copy,
                };
                let (versions, since) = self.made(&state, service, ran);
                state.copy_mut(service, from).clear();
                state.run((service, server), versions, Some(since));
            }
        }
        Some(state)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        fn shipped(state: &State) -> Option<Presented> {
            state.presented.filter(|presented| presented.shipped)
        }
        let mut properties = vec![
            Property::always(NEWEST_ONLY, |_, state: &State| {
                shipped(state).is_none_or(|build| build.off || build.newest)
            }),
            Property::always(OFF_IS_BOUNDED, |_, state: &State| {
                shipped(state)
                    .is_none_or(|build| !build.off || build.age <= 2 && !build.older_than_known)
            }),
            Property::always(ROLLBACK_STANDS, |_, state: &State| {
                shipped(state).is_none_or(|build| {
                    build.off || build.apart || !build.rolled_back || build.is_rollback_target
                })
            }),
            Property::always(NEWEST_SHIPS, |_, state: &State| {
                state.presented.is_none_or(|build| {
                    let halfway = matches!(
                        state.rollbacks.get(build.service),
                        Some(RollbackProgress::Halfway { .. })
                    );
                    let person_decided = build.rolled_back || halfway;
                    build.shipped || !build.newest || build.off || build.apart || person_decided
                })
            }),
            Property::sometimes(FAILED_AGAIN, |_, state: &State| {
                shipped(state).is_some_and(|build| build.again)
            }),
            Property::sometimes(PUSH_AFTER_ROLLBACK, |_, state: &State| {
                shipped(state).is_some_and(|build| {
                    matches!(
                        state.rollbacks.get(build.service),
                        Some(RollbackProgress::Everywhere { .. })
                    ) && !build.rolled_back
                })
            }),
        ];
        if self.bounds.deploys > 2 {
            properties.push(Property::sometimes(ROLLED_TO_PUSH, |_, state: &State| {
                state.presented.is_some_and(|build| {
                    let rollback = state.rollbacks.get(build.service);
                    matches!(
                        rollback,
                        Some(RollbackProgress::Everywhere {
                            target: RollbackTarget::Pushed { .. }
                        })
                    ) && !build.shipped
                        && build.newest
                        && !build.is_rollback_target
                })
            }));
        }
        if self.bounds.a_server_goes_off {
            properties.extend([
                Property::sometimes(BRANCH_BACK, |_, state: &State| {
                    shipped(state).is_some_and(|build| build.back)
                }),
                Property::sometimes(ONE_OFF, |_, state: &State| {
                    shipped(state).is_some_and(|build| build.off)
                }),
            ]);
        }
        properties
    }
}

const NEWEST_ONLY: &str = "a build ships only while its commit is the last one a Server read";
const OFF_IS_BOUNDED: &str = "with a Server off, a build ships only if its commit was the head within two hours and the other Server knows no newer one";
const ROLLBACK_STANDS: &str = "a build that ran before a rollback never ships again, unless it runs what the person rolled back to";
const ROLLED_TO_PUSH: &str =
    "the newest build stays out after a rollback to what an older push ran";
const NEWEST_SHIPS: &str =
    "the newest commit ships on either Server unless a person rolled it back";
const FAILED_AGAIN: &str = "a build whose copy failed ships again";
const BRANCH_BACK: &str = "a commit the branch came back to ships again";
const ONE_OFF: &str = "a build ships while a Server is off";
const PUSH_AFTER_ROLLBACK: &str = "a push after a rollback ships";

mod tests {
    use super::*;
    use crate::harness::{Narrated, breaks, check};
    use stateright::Checker;

    impl Narrated for Newest {
        fn story(&self, path: &[(State, Option<Action>)]) -> String {
            let mut story = String::new();
            let mut led_by = None;
            for (n, (state, action)) in path.iter().enumerate() {
                let _ = writeln!(
                    story,
                    "{n:2}. {led_by:?}\n    head={} presented={:?} servers={:?}",
                    state.head, state.presented, state.servers
                );
                led_by = *action;
            }
            story
        }
    }

    #[test]
    fn only_the_newest_commit_ships_and_every_honest_push_does() {
        for bounds in [ONE_SERVICE, PUSH_FAILS, TWO_SERVICES] {
            let checker = check(Newest {
                variant: Variant::Shipped,
                bounds,
            });
            println!(
                "newest commit, {bounds:?}: {} states",
                checker.unique_state_count()
            );
            checker.assert_properties();
        }
    }

    #[test]
    fn each_part_of_the_newest_commit_check_is_needed() {
        for (bounds, mutation, broken) in [
            (ONE_SERVICE, Mutation::AnyCommit, NEWEST_ONLY),
            (ONE_SERVICE, Mutation::AsksNoPeer, NEWEST_ONLY),
            (ONE_SERVICE, Mutation::RunKeepsNothing, OFF_IS_BOUNDED),
            (ONE_SERVICE, Mutation::AnyAge, OFF_IS_BOUNDED),
            (ONE_SERVICE, Mutation::ReplacedIgnored, ROLLBACK_STANDS),
            (ONE_SERVICE, Mutation::EachReadIsABuild, ROLLBACK_STANDS),
            (ONE_SERVICE, Mutation::SameBuildWhenBack, NEWEST_SHIPS),
            (ONE_SERVICE, Mutation::PushedCopyOmitsBuild, ROLLBACK_STANDS),
            (ONE_SERVICE, Mutation::RepeatNamesNothing, NEWEST_SHIPS),
            (PUSH_FAILS, Mutation::RepeatIsNewer, NEWEST_SHIPS),
            (PUSH_FAILS, Mutation::SignedRepeatIsNewer, NEWEST_SHIPS),
            (ONE_SERVICE, Mutation::RivalIgnored, ROLLBACK_STANDS),
            (TWO_SERVICES, Mutation::ServicesShareABuild, ROLLBACK_STANDS),
            (TWO_SERVICES, Mutation::ServicesShareABuild, NEWEST_SHIPS),
        ] {
            breaks(
                Newest {
                    variant: Variant::Proposed(mutation),
                    bounds,
                },
                broken,
            );
        }
    }
}
