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
//! a build's copy, or a lost one is made again, with nothing presented
//! (`LocalMachine::repeated`, rule_copy.rs). Once per Service, a person deploys a signed
//! version over it, which asks none of this.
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
    BranchHead, VersionMemory,
    authority::{CommitSha, Timestamp},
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
}

const ONE_SERVICE: Bounds = Bounds {
    services: &[0],
    pushes: 2,
    builds: 3,
    deploys: 2,
    a_server_goes_off: true,
};
const TWO_SERVICES: Bounds = Bounds {
    services: &[0, 1],
    pushes: 1,
    builds: 2,
    deploys: 3,
    a_server_goes_off: false,
};

fn time(hour: Hour) -> Timestamp {
    Timestamp::from_millis(1_800_000_000_000 + u64::from(hour) * 3_600_000).expect("a safe time")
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

/// What a copy runs under: a build of a commit, by the time it became the head and the
/// Service it is for, that Service's one signed version, or nothing this memory names.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Ran {
    Build(CommitSha, Option<Timestamp>, Option<usize>),
    Signed(usize),
    Unnamed(usize),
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
    copies: [Option<Ran>; 2],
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
    signed: [bool; 2],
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
    Rollback {
        service: usize,
        server: usize,
    },
    /// The copy a build runs in moves to `server`, or is made again there.
    Repeat {
        service: usize,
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
    /// A repeated copy is any new one: it says neither which build it runs nor since when.
    RepeatNamesNothing,
    /// A repeated copy names its build, and counts as made now.
    RepeatIsNewer,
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

    /// The build `service` runs, on whichever Server.
    fn serving(&self, service: usize) -> Option<Ran> {
        (self.servers.iter())
            .find_map(|server| *server.copies.get(service)?)
            .filter(|ran| matches!(ran, Ran::Build(..)))
    }

    fn run(&mut self, (service, server): (usize, usize), ran: Ran, went_in: bool) {
        let now = self.clock;
        let rows = &mut self.server_mut(server).rows;
        if let Some(row) = rows
            .iter_mut()
            .find(|row| (row.service, row.ran) == (service, ran))
        {
            row.last_run = now;
            row.in_created_at = if went_in {
                Some(now)
            } else {
                row.in_created_at
            };
        } else {
            rows.push(Row {
                service,
                ran,
                last_run: now,
                in_created_at: went_in.then_some(now),
            });
        }
        if went_in {
            for (at, held) in self.servers.iter_mut().enumerate() {
                *held.copies.get_mut(service).expect("a Service") = (at == server).then_some(ran);
            }
        }
    }
}

impl Newest {
    fn has(self, mutation: Mutation) -> bool {
        self.variant.proposal() == Some(mutation)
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
            held: server.copies.contains(&Some(ran)),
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
        (self.has(Mutation::ReplacedIgnored) || !replaced_version::replaced(memories))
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
                if state.deploys > 0 && state.signed.get(service) == Some(&false) {
                    actions.push(Action::Rollback { service, server });
                }
                if !state.repeated && state.serving(service).is_some() {
                    actions.push(Action::Repeat { service, server });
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
                    apart: last.apart,
                    again: of(&last.ran)?
                        && SERVERS.iter().all(|server| {
                            !matches!(last.server(*server).copies.get(service), Some(Some(Ran::Build(ran, ..))) if *ran == sha(commit))
                        }),
                    back: stretch > 2,
                });
                if let Some((head, ran)) = shipped {
                    state.run((service, server), ran, !fails);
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
            Action::Rollback { service, server } => {
                *state.signed.get_mut(service)? = true;
                *state.rolled_back.get_mut(service)? = *last.ran.get(service)?;
                state.run((service, server), Ran::Signed(service), true);
            }
            Action::Repeat { service, server } => {
                state.repeated = true;
                let serving = last.serving(service)?;
                let since = (last.servers.iter().flat_map(|server| &server.rows))
                    .filter(|row| row.ran == serving)
                    .filter_map(|row| row.in_created_at)
                    .max()?;
                let named = !self.has(Mutation::RepeatNamesNothing);
                let ran = if named {
                    serving
                } else {
                    Ran::Unnamed(service)
                };
                state.run((service, server), ran, true);
                if named && !self.has(Mutation::RepeatIsNewer) {
                    let rows = &mut state.server_mut(server).rows;
                    let row = rows.iter_mut().find(|row| row.ran == ran)?;
                    row.in_created_at = Some(since);
                }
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
                shipped(state).is_none_or(|build| build.off || build.apart || !build.rolled_back)
            }),
            Property::always(NEWEST_SHIPS, |_, state: &State| {
                state.presented.is_none_or(|build| {
                    build.shipped || !build.newest || build.off || build.apart || build.rolled_back
                })
            }),
            Property::sometimes(FAILED_AGAIN, |_, state: &State| {
                shipped(state).is_some_and(|build| build.again)
            }),
            Property::sometimes(PUSH_AFTER_ROLLBACK, |_, state: &State| {
                shipped(state).is_some_and(|build| {
                    state.signed.get(build.service) == Some(&true) && !build.rolled_back
                })
            }),
        ];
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
const ROLLBACK_STANDS: &str = "a build that ran before a rollback never ships again";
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
        for bounds in [ONE_SERVICE, TWO_SERVICES] {
            let checker = check(Newest {
                variant: Variant::Shipped,
                bounds,
            });
            println!(
                "newest commit, {} of the rule's Services: {} states",
                bounds.services.len(),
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
            (ONE_SERVICE, Mutation::RepeatNamesNothing, NEWEST_SHIPS),
            (TWO_SERVICES, Mutation::RepeatIsNewer, NEWEST_SHIPS),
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
