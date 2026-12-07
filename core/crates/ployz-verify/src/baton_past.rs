//! A Server an earlier Data Loss Confirmation went past, as a later Confirmation's target and
//! as its own supervisor sees it, on Servers X, Y and Z.

use std::fmt::Write as _;

use ployz_core::baton::{
    Confirmation, Held, Ids, Kind, Number, Pass, Proof, Record, Skipped, Started, To, past_closed,
};
use ployz_decide::baton::{
    Begin, PassedOverMark, PeersSay, Start, Starter, Steps, Take, admit_start, begin_pass,
    end_pass, mark_holds, take,
};
use serde::{Deserialize, Serialize};
use stateright::{Model, Property};

use crate::harness::{Coverage, Variant};

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
enum Server {
    X,
    Y,
    Z,
}

const SERVERS: [Server; 3] = [Server::X, Server::Y, Server::Z];

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
enum Run {
    R0,
    Deploy(u8),
    Confirm(u8),
    Retire(Number),
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
struct Container {
    server: Server,
    number: Number,
    branch: Option<u8>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
struct Svc;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
enum Past {}

impl Ids for Past {
    type Machine = Server;
    type Volume = ();
    type Point = ();
    type Container = Container;
    type Run = Run;
    type Branch = u8;
    type Service = Svc;
}

const MAX_PASSES: u8 = 4;
const MAX_CONFIRMATIONS: u8 = 2;
const MAX_AWAY: u8 = 3;
const MAX_REBOOTS: u8 = 1;
const MAX_CRASHES: u8 = 1;

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct Host {
    record: Option<Record<Past>>,
    running: Option<Container>,
    kept: Option<Container>,
    away: bool,
    restart_pending: bool,
    asked: bool,
    hold: Option<(Option<u8>, Number)>,
    mark: Option<PassedOverMark<Past>>,
    learned: Option<PassedOverMark<Past>>,
    stamp: Number,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Event {
    RetiredTookOver,
    RetakenTookOver,
    RetakenStartedAnyway,
    OpenRefused,
    GateRefusedRetired,
    NewCopyRestartedPastListing,
    NewCopyRestartedPastHold,
    LateRetireRefused,
    DeployRefusedListed,
    DeployRefusedUnheard,
    DeployedAfterDrop,
    Dropped,
    KeptOld,
    RetireRefusedUnstarted,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct State {
    hosts: [Host; 3],
    retired: Vec<Container>,
    ran_listed: bool,
    signed_retire: Option<(Server, Option<u8>, Number)>,
    retired_live: bool,
    deployed_listed: bool,
    refused_unlisted: bool,
    passes: u8,
    confirmations: u8,
    aways: u8,
    reboots: u8,
    crashes: u8,
    event: Option<Event>,
}

impl State {
    fn host(&self, server: Server) -> &Host {
        self.hosts.get(server as usize).expect("a Server")
    }

    fn host_mut(&mut self, server: Server) -> &mut Host {
        self.hosts.get_mut(server as usize).expect("a Server")
    }

    fn record(&self, server: Server) -> Option<&Record<Past>> {
        self.host(server).record.as_ref()
    }

    fn newest_holder(&self) -> Option<(Server, Number)> {
        SERVERS
            .into_iter()
            .filter_map(|server| match self.record(server)? {
                Record::Held(held) => Some((server, held.branch, held.number)),
                Record::Passing(passing) => {
                    Some((server, passing.held.branch, passing.held.number))
                }
                Record::Passed(_) => None,
            })
            .max_by_key(|(_, branch, number)| (*branch, *number))
            .map(|(server, _, number)| (server, number))
    }

    fn gone_past(&self, container: Container) -> bool {
        SERVERS.into_iter().any(|server| {
            self.record(server).is_some_and(|record| {
                record.branch().copied() > container.branch
                    && skipped(record).iter().any(|holder| {
                        holder.machine == container.server && holder.number <= container.number
                    })
            })
        })
    }

    fn listed_by_answering(&self, container: Container) -> bool {
        SERVERS.into_iter().any(|server| {
            !self.host(server).away
                && self
                    .record(server)
                    .and_then(Record::held)
                    .is_some_and(|held| {
                        held.branch > container.branch
                            && held.skipped.iter().any(|holder| {
                                holder.machine == container.server
                                    && holder.number <= container.number
                            })
                    })
        })
    }
}

fn skipped(record: &Record<Past>) -> &[Skipped<Past>] {
    match record {
        Record::Held(held) => &held.skipped,
        Record::Passing(passing) => &passing.held.skipped,
        Record::Passed(passed) => &passed.skipped,
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Change {
    GateOff,
    IgnoreListings,
    ListingIgnoresOwnRecord,
    HoldForBirth,
    HoldIgnoresBranch,
    RetireIgnoresBranch,
    RefuseAnyListedTarget,
    GateIgnoresMark,
    MarkNeverClears,
    RebootClearsMark,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Action {
    Away(Server),
    Back(Server),
    Reboot(Server),
    Crash(Server),
    Restart(Server),
    Failover(Server),
    FailoverUnstarted(Server),
    StaleFailover(Server),
    Drop(Server),
    KeepOld(Server),
    StartAnyway(Server),
    Deploy(Server),
    Retire(Server),
    LateRetire,
    HandOver(Server),
}

#[derive(Clone, Copy, Debug, Default)]
struct BatonPast {
    variant: Variant<Change>,
}

impl BatonPast {
    fn has(self, change: Change) -> bool {
        self.variant.proposal() == Some(change)
    }

    fn peers_list(self, state: &State, server: Server) -> bool {
        if self.has(Change::IgnoreListings) {
            return false;
        }
        let own = state.record(server);
        SERVERS.into_iter().any(|peer| {
            peer != server
                && !state.host(peer).away
                && state
                    .record(peer)
                    .and_then(Record::held)
                    .is_some_and(|held| {
                        held.branch.is_some()
                            && held.skipped.iter().any(|holder| {
                                holder.machine == server
                                    && (self.has(Change::ListingIgnoresOwnRecord)
                                        || !past_closed(own, &server, holder.number))
                            })
                    })
        })
    }

    fn peers_say(self, state: &State, server: Server) -> PeersSay {
        if self.peers_list(state, server) {
            PeersSay::Skipped
        } else if SERVERS
            .into_iter()
            .any(|peer| peer != server && !state.host(peer).away)
        {
            PeersSay::NotListed
        } else {
            PeersSay::NoAnswer
        }
    }

    fn gate(self, state: &mut State, server: Server) -> bool {
        let host = state.host(server);
        let marked = host
            .mark
            .as_ref()
            .filter(|_| !self.has(Change::GateIgnoresMark));
        if !mark_holds(marked, host.record.as_ref()) {
            return true;
        }
        let answer = self.peers_say(state, server);
        let dropped = SERVERS.into_iter().any(|peer| {
            matches!(state.record(peer), Some(Record::Passed(passed)) if passed.successor.is_none() && passed.branch.is_some())
        });
        let refusal = match answer {
            PeersSay::NotListed if !self.has(Change::MarkNeverClears) => {
                state.event = dropped.then_some(Event::DeployedAfterDrop);
                let host = state.host_mut(server);
                host.mark = None;
                host.learned = None;
                return true;
            }
            PeersSay::NotListed => {
                state.refused_unlisted = true;
                None
            }
            PeersSay::Skipped => Some(Event::DeployRefusedListed),
            PeersSay::NoAnswer => Some(Event::DeployRefusedUnheard),
        };
        state.event = refusal;
        false
    }

    fn held_back(self, host: &Host) -> bool {
        match (host.hold, &host.record) {
            (Some(_), _) if self.has(Change::HoldForBirth) => true,
            (Some((_, number)), Some(record)) if self.has(Change::HoldIgnoresBranch) => {
                number == record.number()
            }
            (Some(hold), Some(record)) => hold == (record.branch().copied(), record.number()),
            _ => false,
        }
    }

    fn confirm(
        self,
        state: &mut State,
        confirmation: Confirmation<Past>,
        (anyway, starts): (bool, bool),
    ) -> Option<()> {
        let target = confirmation.target;
        let own = state.record(target).cloned();
        let listings: Vec<Number> = std::iter::once(&confirmation.skipped)
            .chain(&confirmation.before)
            .chain(&confirmation.handing_to)
            .filter(|holder| holder.machine == target)
            .map(|holder| holder.number)
            .collect();
        let closed = listings
            .iter()
            .all(|listed| past_closed(own.as_ref(), &target, *listed));
        let refused = if self.has(Change::RefuseAnyListedTarget) {
            !listings.is_empty()
        } else {
            !closed
        };
        if refused {
            state.event = Some(Event::OpenRefused);
            return Some(());
        }
        let number = confirmation.skipped.number.next();
        let run = Run::Confirm(confirmation.branch);
        let held = take(
            own.as_ref(),
            &Take {
                proof: Proof::Confirmation(confirmation),
                run,
                me: target,
                service: Some(Svc),
            },
        )
        .ok()?;
        state.event = match own {
            _ if listings.is_empty() => None,
            Some(Record::Passed(passed)) if passed.successor.is_none() => {
                Some(Event::RetiredTookOver)
            }
            _ if anyway => Some(Event::RetakenStartedAnyway),
            _ => Some(Event::RetakenTookOver),
        };
        state.confirmations += 1;
        if starts {
            first_start(
                state,
                target,
                Record::Held(held),
                Starter::Run { number, run },
            );
        } else {
            let host = state.host_mut(target);
            host.stamp = held.number;
            host.record = Some(Record::Held(held));
        }
        Some(())
    }
}

fn first_start(state: &mut State, server: Server, record: Record<Past>, by: Starter<Past>) {
    let container = Container {
        server,
        number: record.number(),
        branch: record.branch().copied(),
    };
    let admitted = admit_start(Some(&record), &start(by, container))
        .expect("a run starts the number it just took");
    let host = state.host_mut(server);
    host.record = Some(Record::Held(admitted));
    host.running = Some(container);
    host.kept = Some(container);
    host.restart_pending = false;
    host.stamp = container.number;
}

impl BatonPast {
    fn restart(self, state: &mut State, server: Server) -> Option<()> {
        let host = state.host(server).clone();
        let container = host.kept?;
        if self.held_back(&host) {
            return None;
        }
        let asking = !host.asked;
        if asking {
            let listed = self.peers_say(state, server) == PeersSay::Skipped;
            let host = state.host_mut(server);
            host.asked = true;
            if listed {
                host.hold = host
                    .record
                    .as_ref()
                    .map(|record| (record.branch().copied(), record.number()));
                host.mark = host.record.as_ref().map(|record| PassedOverMark {
                    branch: record.branch().copied(),
                });
                host.learned = host.mark.clone();
                return Some(());
            }
        }
        let admitted = admit_start(host.record.as_ref(), &start(Starter::Supervisor, container));
        let record = match admitted {
            Ok(held) => Record::Held(held),
            Err(_) if self.has(Change::GateOff) => host.record.clone()?,
            Err(_) => {
                state.event = state
                    .retired
                    .contains(&container)
                    .then_some(Event::GateRefusedRetired);
                state.host_mut(server).restart_pending = false;
                return Some(());
            }
        };
        let old = SERVERS.into_iter().any(|peer| {
            peer != server
                && !state.host(peer).away
                && state
                    .record(peer)
                    .and_then(Record::held)
                    .is_some_and(|held| {
                        held.branch.is_some()
                            && held.skipped.iter().any(|holder| {
                                holder.machine == server && holder.number < container.number
                            })
                    })
        });
        state.event = if asking && old {
            Some(Event::NewCopyRestartedPastListing)
        } else if !asking && host.hold.is_some() {
            Some(Event::NewCopyRestartedPastHold)
        } else {
            None
        };
        state.ran_listed |= asking && state.listed_by_answering(container);
        let host = state.host_mut(server);
        host.record = Some(record);
        host.running = Some(container);
        host.restart_pending = false;
        Some(())
    }

    fn pass(state: &State, server: Server, to: To<Past>, run: Run) -> Option<Record<Past>> {
        let number = state.record(server)?.number();
        Self::pass_at(state, server, number, to, run)
    }

    fn pass_at(
        state: &State,
        server: Server,
        number: Number,
        to: To<Past>,
        run: Run,
    ) -> Option<Record<Past>> {
        let record = state.record(server)?;
        let Ok(Begin::Passing(passing)) = begin_pass(
            Some(record),
            &Pass {
                number,
                to,
                run,
                volumes: Vec::new(),
                signed: true,
            },
        ) else {
            return None;
        };
        Some(end_pass(&passing, &Steps::Done { newest: Vec::new() }))
    }
}

fn start(by: Starter<Past>, container: Container) -> Start<Past> {
    Start {
        by,
        service: Svc,
        container,
        kind: Kind::Service,
        volumes: Vec::new(),
        beside: None,
    }
}

impl Model for BatonPast {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        let first = Container {
            server: Server::X,
            number: Number::FIRST,
            branch: None,
        };
        let idle = Host {
            record: None,
            running: None,
            kept: None,
            away: false,
            restart_pending: false,
            asked: false,
            hold: None,
            mark: None,
            learned: None,
            stamp: Number::FIRST,
        };
        let x = Host {
            record: Some(Record::Held(Held {
                number: Number::FIRST,
                branch: None,
                owner: Run::R0,
                volumes: Vec::new(),
                started: vec![Started {
                    container: first,
                    kind: Kind::Service,
                }],
                skipped: Vec::new(),
                fault: None,
                served: true,
                service: Some(Svc),
                moved: false,
            })),
            running: Some(first),
            kept: Some(first),
            ..idle.clone()
        };
        vec![State {
            hosts: [x, idle.clone(), idle],
            retired: Vec::new(),
            ran_listed: false,
            signed_retire: None,
            retired_live: false,
            deployed_listed: false,
            refused_unlisted: false,
            passes: 0,
            confirmations: 0,
            aways: 0,
            reboots: 0,
            crashes: 0,
            event: None,
        }]
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        let holder = state.newest_holder();
        if state
            .signed_retire
            .is_some_and(|(server, _, _)| !state.host(server).away)
        {
            actions.push(Action::LateRetire);
        }
        for server in SERVERS {
            let host = state.host(server);
            if host.away {
                actions.push(Action::Back(server));
            } else if state.aways < MAX_AWAY {
                actions.push(Action::Away(server));
            }
            if state.reboots < MAX_REBOOTS && host.kept.is_some() {
                actions.push(Action::Reboot(server));
            }
            if host.away {
                continue;
            }
            if state.crashes < MAX_CRASHES && host.running.is_some() {
                actions.push(Action::Crash(server));
            }
            if host.restart_pending && host.running.is_none() {
                actions.push(Action::Restart(server));
            }
            if let Some((past, _)) = holder
                && state.host(past).away
                && past != server
                && state.confirmations < MAX_CONFIRMATIONS
            {
                actions.push(Action::Failover(server));
                actions.push(Action::FailoverUnstarted(server));
                actions.push(Action::StartAnyway(server));
                if state.host(past).stamp < state.record(past).map_or(Number::FIRST, Record::number)
                {
                    actions.push(Action::StaleFailover(server));
                }
            }
            if state.passes < MAX_PASSES {
                if let Some(Record::Held(held)) = state.record(server)
                    && state.gone_past(Container {
                        server,
                        number: held.number,
                        branch: held.branch,
                    })
                {
                    actions.push(Action::Retire(server));
                }
                if holder.is_some_and(|(from, _)| from != server && !state.host(from).away) {
                    actions.push(Action::HandOver(server));
                }
                if let Some(Record::Held(held)) = state.record(server) {
                    actions.push(Action::Deploy(server));
                    if holder.is_some_and(|(newest, _)| newest == server)
                        && held.branch.is_some()
                        && held.started.is_empty()
                    {
                        actions.push(Action::Drop(server));
                    }
                }
            }
            if state.confirmations < MAX_CONFIRMATIONS
                && matches!(state.record(server), Some(Record::Passed(passed)) if passed.successor.is_none())
                && holder.is_some_and(|(newest, _)| unstarted(state, newest))
            {
                actions.push(Action::KeepOld(server));
            }
        }
    }

    fn next_state(&self, last: &State, action: Action) -> Option<State> {
        let mut state = last.clone();
        state.event = None;
        match action {
            Action::Away(server) => {
                state.aways += 1;
                state.host_mut(server).away = true;
            }
            Action::Back(server) => state.host_mut(server).away = false,
            Action::Reboot(server) => {
                state.reboots += 1;
                let host = state.host_mut(server);
                host.away = false;
                host.running = None;
                host.restart_pending = true;
                host.asked = false;
                host.hold = None;
                if self.has(Change::RebootClearsMark) {
                    host.mark = None;
                }
            }
            Action::Crash(server) => {
                state.crashes += 1;
                let host = state.host_mut(server);
                host.running = None;
                host.restart_pending = true;
            }
            Action::Restart(server) => self.restart(&mut state, server)?,
            Action::Failover(target)
            | Action::FailoverUnstarted(target)
            | Action::StaleFailover(target) => {
                let (past, number) = state.newest_holder()?;
                let number = if action == Action::StaleFailover(target) {
                    state.host(past).stamp
                } else {
                    number
                };
                let before = skipped(state.record(past)?).to_vec();
                let confirmation = Confirmation {
                    branch: state.confirmations + 1,
                    target,
                    skipped: Skipped {
                        machine: past,
                        number,
                    },
                    before,
                    handing_to: None,
                    volumes: Vec::new(),
                };
                let starts = action != Action::FailoverUnstarted(target);
                self.confirm(&mut state, confirmation, (false, starts))?;
            }
            Action::KeepOld(target) => {
                let (past, number) = state.newest_holder()?;
                let confirmation = Confirmation {
                    branch: state.confirmations + 1,
                    target,
                    skipped: Skipped {
                        machine: past,
                        number,
                    },
                    before: skipped(state.record(past)?).to_vec(),
                    handing_to: None,
                    volumes: Vec::new(),
                };
                self.confirm(&mut state, confirmation, (true, true))?;
                if state.event != Some(Event::OpenRefused) {
                    state.event = Some(Event::KeptOld);
                }
            }
            Action::Drop(server) => {
                let number = state.record(server)?.number();
                let record = BatonPast::pass(&state, server, To::Nobody, Run::Retire(number))?;
                state.passes += 1;
                state.host_mut(server).record = Some(record);
                state.event = Some(Event::Dropped);
            }
            Action::StartAnyway(target) => {
                let (past, number) = state.newest_holder()?;
                let Some(Record::Passed(passed)) = state.record(target) else {
                    return None;
                };
                if passed.successor != Some(past) || passed.number.next() != number {
                    return None;
                }
                let confirmation = Confirmation {
                    branch: state.confirmations + 1,
                    target,
                    skipped: Skipped {
                        machine: past,
                        number,
                    },
                    before: passed.skipped.clone(),
                    handing_to: None,
                    volumes: Vec::new(),
                };
                self.confirm(&mut state, confirmation, (true, true))?;
            }
            Action::Deploy(server) => {
                let run = Run::Deploy(state.passes);
                let Record::Held(held) = BatonPast::pass(&state, server, To::Itself, run)? else {
                    return None;
                };
                if !self.gate(&mut state, server) {
                    return Some(state);
                }
                state.passes += 1;
                let container = Container {
                    server,
                    number: held.number,
                    branch: held.branch,
                };
                state.deployed_listed |= state.host(server).learned
                    == Some(PassedOverMark {
                        branch: held.branch,
                    })
                    && state.listed_by_answering(container);
                let (number, stamp) = (held.number, state.host(server).stamp);
                first_start(
                    &mut state,
                    server,
                    Record::Held(held),
                    Starter::Run { number, run },
                );
                state.host_mut(server).stamp = stamp;
            }
            Action::Retire(server) => {
                if state.newest_holder().is_some_and(|(newest, _)| {
                    newest != server && !state.host(newest).away && unstarted(&state, newest)
                }) {
                    state.event = Some(Event::RetireRefusedUnstarted);
                    return Some(state);
                }
                let old = state.record(server)?;
                let (branch, number) = (old.branch().copied(), old.number());
                let record = BatonPast::pass(&state, server, To::Nobody, Run::Retire(number))?;
                state.passes += 1;
                state.signed_retire = Some((server, branch, number));
                let host = state.host_mut(server);
                host.record = Some(record);
                host.running = None;
                if let Some(kept) = host.kept {
                    state.retired.push(kept);
                }
            }
            Action::LateRetire => {
                let (server, branch, number) = state.signed_retire.take()?;
                let Some(Record::Held(held)) = state.record(server) else {
                    return Some(state);
                };
                if held.branch != branch && !self.has(Change::RetireIgnoresBranch) {
                    state.event = Some(Event::LateRetireRefused);
                    return Some(state);
                }
                let live = !state.gone_past(Container {
                    server,
                    number: held.number,
                    branch: held.branch,
                });
                let Some(record) =
                    BatonPast::pass_at(&state, server, number, To::Nobody, Run::Retire(number))
                else {
                    return Some(state);
                };
                state.retired_live |= live;
                let host = state.host_mut(server);
                host.record = Some(record);
                host.running = None;
                if let Some(kept) = host.kept {
                    state.retired.push(kept);
                }
            }
            Action::HandOver(to) => {
                let (from, _) = state.newest_holder()?;
                let run = Run::Deploy(state.passes);
                let passed = BatonPast::pass(&state, from, To::Machine(to), run)?;
                let Record::Passed(receipt) = &passed else {
                    return None;
                };
                let held = take(
                    state.record(to),
                    &Take {
                        proof: Proof::Receipt(receipt.receipt()?),
                        run,
                        me: to,
                        service: Some(Svc),
                    },
                )
                .ok()?;
                state.passes += 1;
                let number = held.number;
                let giver = state.host_mut(from);
                giver.record = Some(passed);
                giver.running = None;
                first_start(
                    &mut state,
                    to,
                    Record::Held(held),
                    Starter::Run { number, run },
                );
            }
        }
        Some(state)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        let mut properties = vec![
            Property::always(ONE_LIVE, |_, state: &State| one_live(state)),
            Property::always(RETIRED_STAYS_DOWN, |_, state: &State| {
                SERVERS.into_iter().all(|server| {
                    state
                        .host(server)
                        .running
                        .is_none_or(|running| !state.retired.contains(&running))
                })
            }),
            Property::always(LISTED_STAYS_DOWN, |_, state: &State| !state.ran_listed),
            Property::always(RETIRES_ONLY_GONE_PAST, |_, state: &State| {
                !state.retired_live
            }),
            Property::always(MARKED_NEVER_DEPLOYS_LISTED, |_, state: &State| {
                !state.deployed_listed
            }),
            Property::always(MARK_REFUSES_ONLY_LISTED_OR_UNHEARD, |_, state: &State| {
                !state.refused_unlisted
            }),
            Property::always(HOLDS_ONLY_GONE_PAST, |model: &Self, state: &State| {
                SERVERS.into_iter().all(|server| {
                    let host = state.host(server);
                    let Some(Record::Held(held)) = &host.record else {
                        return true;
                    };
                    !model.held_back(host)
                        || state.gone_past(Container {
                            server,
                            number: held.number,
                            branch: held.branch,
                        })
                })
            }),
        ];
        properties.extend(crate::harness::sometimes(COVERAGE, self));
        properties
    }
}

fn unstarted(state: &State, server: Server) -> bool {
    matches!(state.record(server), Some(Record::Held(held)) if held.branch.is_some() && held.started.is_empty() && !held.served)
}

fn one_live(state: &State) -> bool {
    SERVERS
        .into_iter()
        .filter_map(|server| state.host(server).running)
        .filter(|running| !state.gone_past(*running))
        .count()
        <= 1
}

const ONE_LIVE: &str = "two copies run only where a newer branch went past one of them";
const RETIRED_STAYS_DOWN: &str = "a copy Retire stopped never runs again";
const RETIRES_ONLY_GONE_PAST: &str = "a Retire stops only a copy a newer branch went past";
const HOLDS_ONLY_GONE_PAST: &str = "the supervisor holds back only a copy a newer branch went past";
const MARKED_NEVER_DEPLOYS_LISTED: &str = "once a Server learned a newer branch went past it, a deploy never starts a copy there that an answering holder lists";
const MARK_REFUSES_ONLY_LISTED_OR_UNHEARD: &str =
    "a deploy on a Server gone past is refused only while a holder lists it or no peer answers";
const LISTED_STAYS_DOWN: &str = "after a daemon start, the supervisor never restarts a copy an answering holder on a newer branch lists at its number or an older one";

fn shipped_or(model: &BatonPast) -> bool {
    model.variant.is_shipped()
}

const COVERAGE: &[Coverage<BatonPast, Change>] = &[
    Coverage {
        name: "a retired Server takes over from a Mirror of the new line",
        on: shipped_or,
        omit: Some(Change::RefuseAnyListedTarget),
        reached: |_, state| state.event == Some(Event::RetiredTookOver),
    },
    Coverage {
        name: "a Server that took the line again takes over from a Mirror",
        on: shipped_or,
        omit: Some(Change::RefuseAnyListedTarget),
        reached: |_, state| state.event == Some(Event::RetakenTookOver),
    },
    Coverage {
        name: "a Server that took the line again is started anyway",
        on: shipped_or,
        omit: Some(Change::RefuseAnyListedTarget),
        reached: |_, state| state.event == Some(Event::RetakenStartedAnyway),
    },
    Coverage {
        name: "a target still holding the copy it was listed at is refused",
        on: shipped_or,
        omit: None,
        reached: |_, state| state.event == Some(Event::OpenRefused),
    },
    Coverage {
        name: "the start gate refuses a retired copy the peers' answer let through",
        on: shipped_or,
        omit: None,
        reached: |_, state| state.event == Some(Event::GateRefusedRetired),
    },
    Coverage {
        name: "a Retire arriving after this Server took the line back is refused",
        on: shipped_or,
        omit: None,
        reached: |_, state| state.event == Some(Event::LateRetireRefused),
    },
    Coverage {
        name: "a new copy restarts while a holder still lists the old one",
        on: shipped_or,
        omit: Some(Change::ListingIgnoresOwnRecord),
        reached: |_, state| state.event == Some(Event::NewCopyRestartedPastListing),
    },
    Coverage {
        name: "a new copy restarts though the old one was held back",
        on: shipped_or,
        omit: Some(Change::HoldForBirth),
        reached: |_, state| state.event == Some(Event::NewCopyRestartedPastHold),
    },
    Coverage {
        name: "a deploy on a Server gone past is refused while a holder lists it",
        on: shipped_or,
        omit: None,
        reached: |_, state| state.event == Some(Event::DeployRefusedListed),
    },
    Coverage {
        name: "a deploy on a Server gone past is refused while no peer answers",
        on: shipped_or,
        omit: None,
        reached: |_, state| state.event == Some(Event::DeployRefusedUnheard),
    },
    Coverage {
        name: "a failover that never started is dropped",
        on: shipped_or,
        omit: None,
        reached: |_, state| state.event == Some(Event::Dropped),
    },
    Coverage {
        name: "a Server gone past deploys again once the failover is dropped",
        on: shipped_or,
        omit: None,
        reached: |_, state| state.event == Some(Event::DeployedAfterDrop),
    },
    Coverage {
        name: "a Retire of the running copy is refused while the failover never started",
        on: shipped_or,
        omit: None,
        reached: |_, state| state.event == Some(Event::RetireRefusedUnstarted),
    },
    Coverage {
        name: "a retired Server starts anyway past a failover that never started",
        on: shipped_or,
        omit: None,
        reached: |_, state| state.event == Some(Event::KeptOld),
    },
];

fn story(path: &[(State, Option<Action>)]) -> String {
    let mut story = String::new();
    let mut led_by = None;
    for (n, (state, action)) in path.iter().enumerate() {
        let what = led_by.map_or_else(|| "start".to_owned(), |action| format!("{action:?}"));
        led_by = *action;
        let _ = writeln!(story, "{n:2}. {what} {:?}", state.event);
        for server in SERVERS {
            let host = state.host(server);
            let record = match &host.record {
                None => "-".to_owned(),
                Some(Record::Held(held)) => format!(
                    "Held {} {:?} skipped {:?}",
                    held.number.0,
                    held.branch,
                    held.skipped
                        .iter()
                        .map(|s| (s.machine, s.number.0))
                        .collect::<Vec<_>>()
                ),
                Some(Record::Passing(passing)) => format!("Passing {}", passing.held.number.0),
                Some(Record::Passed(passed)) => format!(
                    "Passed {} {:?} to {:?}",
                    passed.number.0, passed.branch, passed.successor
                ),
            };
            let _ = writeln!(
                story,
                "    {server:?}: {record}; running={:?} kept={:?}{}{}{}",
                host.running.map(|c| (c.number.0, c.branch)),
                host.kept.map(|c| (c.number.0, c.branch)),
                if host.away { " away" } else { "" },
                if host.restart_pending {
                    " restart pending"
                } else {
                    ""
                },
                host.hold
                    .map_or_else(String::new, |(branch, number)| format!(
                        " held back at {} {branch:?}",
                        number.0
                    )),
            );
            if let Some(mark) = &host.mark {
                let _ = writeln!(story, "      marked passed over on {:?}", mark.branch);
            }
        }
    }
    story
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::{Narrated, assert_omissions, breaks, check};
    use stateright::Checker;

    impl Narrated for BatonPast {
        fn story(&self, path: &[(State, Option<Action>)]) -> String {
            story(path)
        }
    }

    fn changed(change: Change) -> BatonPast {
        BatonPast {
            variant: Variant::Proposed(change),
        }
    }

    #[test]
    fn a_server_gone_past_takes_over_only_once_its_own_record_closed_that_copy() {
        let model = BatonPast::default();
        let checker = check(model);
        println!("{} states", checker.unique_state_count());
        checker.assert_properties();
        for cut in assert_omissions(COVERAGE, &model, |_, change| changed(change)) {
            println!("{cut}");
        }
    }

    #[test]
    fn the_start_gate_alone_keeps_a_retired_copy_down() {
        breaks(changed(Change::GateOff), RETIRED_STAYS_DOWN);
        let checker = check(changed(Change::IgnoreListings));
        assert!(checker.discovery(RETIRED_STAYS_DOWN).is_none());
        assert!(checker.discovery(ONE_LIVE).is_none());
    }

    #[test]
    fn a_listed_copy_stays_down_while_its_record_leaves_the_listing_open() {
        breaks(changed(Change::IgnoreListings), LISTED_STAYS_DOWN);
    }

    #[test]
    fn a_late_retire_names_the_line_it_was_signed_for() {
        breaks(changed(Change::RetireIgnoresBranch), RETIRES_ONLY_GONE_PAST);
    }

    #[test]
    fn a_deploy_on_a_server_gone_past_asks_its_peers_first() {
        breaks(
            changed(Change::GateIgnoresMark),
            MARKED_NEVER_DEPLOYS_LISTED,
        );
    }

    #[test]
    fn the_passed_over_mark_survives_a_reboot() {
        breaks(
            changed(Change::RebootClearsMark),
            MARKED_NEVER_DEPLOYS_LISTED,
        );
    }

    #[test]
    fn the_passed_over_mark_ends_once_no_answering_holder_lists_it() {
        breaks(
            changed(Change::MarkNeverClears),
            MARK_REFUSES_ONLY_LISTED_OR_UNHEARD,
        );
    }

    #[test]
    fn a_hold_ends_once_a_newer_branch_reaches_the_same_number() {
        breaks(changed(Change::HoldIgnoresBranch), HOLDS_ONLY_GONE_PAST);
    }
}
