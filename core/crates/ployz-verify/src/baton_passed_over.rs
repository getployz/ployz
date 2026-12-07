//! A Server a Data Loss Confirmation went past, learning so and deploying again: the
//! supervisor's ask and the mark it writes, a deploy's gate and its admit, and the way back
//! from a failover that never started, on Servers X, Y and Z.

use std::fmt::Write as _;

use ployz_core::baton::{
    Confirmation, Held, Ids, Kind, Number, Pass, Proof, Record, Skipped, Started, To, past_closed,
};
use ployz_decide::baton::{
    AfterRemoval, Begin, MarkAnswer, PassedOverMark, PeersSay, Start, Starter, Steps, Take,
    admit_start, after_removal, begin_pass, end_pass, listing_line, mark_answer, mark_holds,
    never_started, take,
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
enum Over {}

impl Ids for Over {
    type Machine = Server;
    type Volume = ();
    type Point = ();
    type Container = Container;
    type Run = Run;
    type Branch = u8;
    type Service = Svc;
}

type Mark = PassedOverMark<Over>;

const MAX_PASSES: u8 = 3;
const MAX_CONFIRMATIONS: u8 = 2;
const MAX_AWAY: u8 = 2;
const MAX_REBOOTS: u8 = 1;
const MAX_CRASHES: u8 = 1;
const MAX_FORGETS: u8 = 1;

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct Gated {
    cleared: Vec<Mark>,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct Host {
    record: Option<Record<Over>>,
    running: Option<Container>,
    kept: Option<Container>,
    away: bool,
    restart_pending: bool,
    asked: bool,
    hold: Option<(Option<u8>, Number)>,
    asking: Option<(Vec<Mark>, Vec<u8>)>,
    marks: Vec<Mark>,
    gate: Option<Gated>,
    starting: Option<(Run, bool)>,
    removed: bool,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Report {
    holder: Server,
    line: u8,
    number: Number,
    writer_retired: bool,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Event {
    DeployRefusedListed,
    DeployRefusedUnheard,
    MarkMoved,
    MarkMovedPastForgotten,
    ForgottenHolderCleared,
    RecheckCleared,
    MarkLanded,
    DeployedPastMark,
    Dropped,
    DropRefused,
    KeptOld,
    KeptOldPastDrop,
    RetireRefusedUnstarted,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct State {
    hosts: [Host; 3],
    learned: Vec<(Server, u8)>,
    started_lines: Vec<Option<u8>>,
    sidelined: Vec<u8>,
    lost_writes: bool,
    dropped_past_retired: bool,
    report: Option<Report>,
    deployed_listed: bool,
    refused_cleared: bool,
    passes: u8,
    confirmations: u8,
    aways: u8,
    reboots: u8,
    crashes: u8,
    forgets: u8,
    event: Option<Event>,
}

impl State {
    fn host(&self, server: Server) -> &Host {
        self.hosts.get(server as usize).expect("a Server")
    }

    fn host_mut(&mut self, server: Server) -> &mut Host {
        self.hosts.get_mut(server as usize).expect("a Server")
    }

    fn record(&self, server: Server) -> Option<&Record<Over>> {
        let host = self.host(server);
        if host.removed {
            return None;
        }
        host.record.as_ref()
    }

    fn living_others(&self, server: Server, holder: Server) -> impl Iterator<Item = Server> + '_ {
        SERVERS
            .into_iter()
            .filter(move |other| *other != server && *other != holder && !self.host(*other).removed)
    }

    fn after_removal(&self, server: Server, holder: Server) -> AfterRemoval<Over> {
        after_removal(
            &server,
            self.record(server),
            self.living_others(server, holder)
                .map(|other| (other, (!self.host(other).away).then(|| self.record(other)))),
        )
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

    fn newest_line(&self) -> Option<u8> {
        SERVERS
            .into_iter()
            .filter_map(|server| self.record(server)?.branch().copied())
            .max()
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

    fn line_lists(&self, line: u8, server: Server) -> bool {
        let own = self.record(server);
        SERVERS.into_iter().any(|holder| {
            let held = match self.record(holder) {
                Some(Record::Held(held)) => held,
                Some(Record::Passing(passing)) => &passing.held,
                _ => return false,
            };
            held.branch == Some(line)
                && held.skipped.iter().any(|listed| {
                    listed.machine == server && !past_closed(own, &server, listed.number)
                })
        })
    }

    fn listing_ended(&self, mark: &Mark, server: Server) -> bool {
        if self.host(mark.holder).removed {
            return self.after_removal(server, mark.holder) == AfterRemoval::Ended;
        }
        if self.host(mark.holder).away {
            return false;
        }
        match self.record(mark.holder) {
            Some(Record::Passed(passed)) => {
                passed.branch == Some(mark.line) && passed.successor.is_none()
            }
            Some(record) => {
                record.branch() == Some(&mark.line) && !self.line_lists(mark.line, server)
            }
            None => false,
        }
    }

    fn untouched(&self, model: BatonPassedOver, server: Server) -> bool {
        let Some(record @ Record::Held(held)) = self.record(server) else {
            return false;
        };
        let Some(line) = held.branch else {
            return false;
        };
        if model.has(Change::UnstartedFromFields) {
            held.started.is_empty() && !held.served
        } else if model.has(Change::OwnerIsTheTake) {
            held.owner == Run::Confirm(line) && held.started.is_empty() && !held.served
        } else {
            never_started(record)
        }
    }

    fn listers(&self, server: Server) -> Vec<Server> {
        let own = self.record(server);
        SERVERS
            .into_iter()
            .filter(|holder| {
                *holder != server
                    && !self.host(*holder).away
                    && matches!(self.record(*holder), Some(record @ Record::Held(_)) if listing_line(record, &server, own).is_some())
            })
            .collect()
    }

    fn report_of(&self, model: BatonPassedOver) -> Option<Report> {
        SERVERS.into_iter().find_map(|holder| {
            if self.host(holder).away || !self.untouched(model, holder) {
                return None;
            }
            let Some(Record::Held(held)) = self.record(holder) else {
                return None;
            };
            let line = held.branch?;
            held.skipped.iter().find_map(|listed| {
                let writer = listed.machine;
                if writer == holder || self.host(writer).away {
                    return None;
                }
                let retired = match self.record(writer)? {
                    Record::Passed(passed) if passed.successor.is_none() => true,
                    Record::Held(old)
                        if (old.served || !old.started.is_empty())
                            && !past_closed(self.record(writer), &writer, listed.number) =>
                    {
                        false
                    }
                    Record::Held(_) | Record::Passing(_) | Record::Passed(_) => return None,
                };
                if retired && model.has(Change::RetiredWriterHidesFailover) {
                    return None;
                }
                Some(Report {
                    holder,
                    line,
                    number: held.number,
                    writer_retired: retired,
                })
            })
        })
    }
}

fn skipped(record: &Record<Over>) -> &[Skipped<Over>] {
    match record {
        Record::Held(held) => &held.skipped,
        Record::Passing(passing) => &passing.held.skipped,
        Record::Passed(passed) => &passed.skipped,
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Change {
    ClearOnAnyAnswer,
    AdmitSkipsReread,
    UnstartedFromFields,
    KeepOldOnUnstartedAnswer,
    GateIgnoresMark,
    RebootClearsMark,
    MarkNeverClears,
    OneMark,
    FirstListing,
    OwnerIsTheTake,
    RetiredWriterHidesFailover,
    DropAfterStart,
    ForgottenStaysUnheard,
    ForgottenClears,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Action {
    Away(Server),
    Back(Server),
    Reboot(Server),
    Crash(Server),
    Restart(Server),
    Commit(Server),
    Gate(Server),
    Admit(Server),
    StartCopy(Server),
    Failover(Server),
    FailoverUnstarted(Server),
    HandOverCut(Server),
    Report,
    Drop(Server),
    KeepOld(Server),
    Retire(Server),
    Forget(Server),
    Recheck(Server),
}

#[derive(Clone, Copy, Debug, Default)]
struct BatonPassedOver {
    variant: Variant<Change>,
}

impl BatonPassedOver {
    fn has(self, change: Change) -> bool {
        self.variant.proposal() == Some(change)
    }

    fn peers_say(state: &State, server: Server) -> PeersSay<Over> {
        let own = state.record(server);
        let mut heard = false;
        let mut listings = Vec::new();
        for peer in SERVERS {
            if peer == server || state.host(peer).away {
                continue;
            }
            heard = true;
            if let Some(line) = state
                .record(peer)
                .and_then(|record| listing_line(record, &server, own))
            {
                listings.push((peer, *line));
            }
        }
        if !listings.is_empty() {
            PeersSay::Skipped(listings)
        } else if heard {
            PeersSay::NotListed
        } else {
            PeersSay::NoAnswer
        }
    }

    fn answer(self, state: &State, server: Server, mark: &Mark) -> MarkAnswer<Over> {
        if self.has(Change::ClearOnAnyAnswer) {
            return match Self::peers_say(state, server) {
                PeersSay::Skipped(_) => MarkAnswer::Listed,
                PeersSay::NotListed => MarkAnswer::Cleared,
                PeersSay::NoAnswer => MarkAnswer::Unknown,
            };
        }
        let holder = (!state.host(mark.holder).away)
            .then(|| state.record(mark.holder))
            .flatten();
        mark_answer(mark, &server, state.record(server), holder)
    }

    fn past_removed(
        self,
        state: &State,
        server: Server,
        mark: &Mark,
    ) -> Option<AfterRemoval<Over>> {
        if !state.host(mark.holder).removed || self.has(Change::ForgottenStaysUnheard) {
            return None;
        }
        if self.has(Change::ForgottenClears) {
            return Some(AfterRemoval::Ended);
        }
        Some(state.after_removal(server, mark.holder))
    }

    fn move_marks(state: &mut State, server: Server, mark: &Mark, to: &[(Server, u8)]) {
        let marks = &mut state.host_mut(server).marks;
        marks.retain(|kept| kept != mark);
        for (holder, line) in to {
            let moved = PassedOverMark {
                holder: *holder,
                line: *line,
                ..*mark
            };
            marks.retain(|kept| kept.line != moved.line);
            marks.push(moved);
        }
        marks.sort_by_key(|mark| (mark.line, mark.holder));
    }

    fn recheck(self, state: &mut State, server: Server) -> Option<()> {
        let host = state.host(server);
        let holding: Vec<Mark> = host
            .marks
            .iter()
            .filter(|mark| mark_holds(Some(mark), host.record.as_ref()))
            .cloned()
            .collect();
        let mut changed = false;
        for mark in holding {
            match self.past_removed(state, server, &mark) {
                Some(AfterRemoval::Ended) => {}
                Some(AfterRemoval::Listed(to)) => {
                    Self::move_marks(state, server, &mark, &to);
                    changed = true;
                    continue;
                }
                Some(AfterRemoval::Silent(_)) => continue,
                None => match self.answer(state, server, &mark) {
                    MarkAnswer::Cleared => {}
                    MarkAnswer::Moved(to) => {
                        Self::move_marks(state, server, &mark, &[(to, mark.line)]);
                        changed = true;
                        continue;
                    }
                    MarkAnswer::Listed | MarkAnswer::Unknown => continue,
                },
            }
            state.host_mut(server).marks.retain(|kept| *kept != mark);
            state.event = Some(Event::RecheckCleared);
            changed = true;
        }
        changed.then_some(())
    }

    fn gate(self, state: &mut State, server: Server) -> Option<()> {
        let host = state.host(server);
        let holding: Vec<Mark> = host
            .marks
            .iter()
            .filter(|mark| {
                !self.has(Change::GateIgnoresMark) && mark_holds(Some(mark), host.record.as_ref())
            })
            .cloned()
            .collect();
        let mut cleared = Vec::new();
        let mut past_forgotten = false;
        for mark in holding {
            let ended = state.listing_ended(&mark, server);
            let refusal = match self.past_removed(state, server, &mark) {
                Some(AfterRemoval::Ended) => {
                    cleared.push(mark);
                    past_forgotten = true;
                    continue;
                }
                Some(AfterRemoval::Listed(to)) => {
                    Self::move_marks(state, server, &mark, &to);
                    Event::MarkMovedPastForgotten
                }
                Some(AfterRemoval::Silent(_)) => Event::DeployRefusedUnheard,
                None => match self.answer(state, server, &mark) {
                    MarkAnswer::Cleared if !self.has(Change::MarkNeverClears) => {
                        cleared.push(mark);
                        continue;
                    }
                    MarkAnswer::Cleared | MarkAnswer::Listed => Event::DeployRefusedListed,
                    MarkAnswer::Unknown => Event::DeployRefusedUnheard,
                    MarkAnswer::Moved(to) => {
                        Self::move_marks(state, server, &mark, &[(to, mark.line)]);
                        Event::MarkMoved
                    }
                },
            };
            state.refused_cleared |= ended;
            state.event = Some(refusal);
            return Some(());
        }
        if past_forgotten {
            state.event = Some(Event::ForgottenHolderCleared);
        }
        state.host_mut(server).gate = Some(Gated { cleared });
        Some(())
    }

    fn admit(self, state: &mut State, server: Server) -> Option<()> {
        let gated = state.host_mut(server).gate.take()?;
        state
            .host_mut(server)
            .marks
            .retain(|mark| !gated.cleared.contains(mark));
        let host = state.host(server);
        if !self.has(Change::AdmitSkipsReread)
            && !self.has(Change::GateIgnoresMark)
            && host
                .marks
                .iter()
                .any(|mark| mark_holds(Some(mark), host.record.as_ref()))
        {
            state.event = Some(Event::MarkLanded);
            return Some(());
        }
        let run = Run::Deploy(state.passes);
        let Record::Held(held) = Self::pass(state, server, To::Itself, run)? else {
            return None;
        };
        state.passes += 1;
        let host = state.host_mut(server);
        host.record = Some(Record::Held(held));
        host.running = None;
        host.starting = Some((run, !gated.cleared.is_empty()));
        Some(())
    }

    fn start_copy(state: &mut State, server: Server) -> Option<()> {
        let (run, cleared) = state.host_mut(server).starting.take()?;
        let record = state.record(server)?.clone();
        let number = record.number();
        let container = Container {
            server,
            number,
            branch: record.branch().copied(),
        };
        if admit_start(
            Some(&record),
            &start(Starter::Run { number, run }, container),
        )
        .is_err()
        {
            return Some(());
        }
        state.deployed_listed |= state.learned.iter().any(|(learner, line)| {
            *learner == server
                && Some(*line) > container.branch
                && listed_at(state, *line, container, &record)
        });
        if cleared {
            state.event = Some(Event::DeployedPastMark);
        }
        first_start(state, server, record, Starter::Run { number, run });
        Some(())
    }

    fn confirm(state: &mut State, confirmation: Confirmation<Over>, starts: bool) -> Option<()> {
        let target = confirmation.target;
        let own = state.record(target).cloned();
        let open = std::iter::once(&confirmation.skipped)
            .chain(&confirmation.before)
            .filter(|holder| holder.machine == target)
            .all(|holder| past_closed(own.as_ref(), &target, holder.number));
        if !open {
            return None;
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
        state.confirmations += 1;
        if starts {
            first_start(
                state,
                target,
                Record::Held(held),
                Starter::Run { number, run },
            );
        } else {
            state.host_mut(target).record = Some(Record::Held(held));
        }
        Some(())
    }

    fn keep_old(self, state: &mut State, target: Server) -> Option<()> {
        let line = state.newest_line()?;
        let (holder, number, before) = if self.has(Change::KeepOldOnUnstartedAnswer) {
            let (holder, number) = state.newest_holder()?;
            if state.host(holder).away || !state.untouched(self, holder) {
                return None;
            }
            (holder, number, skipped(state.record(holder)?).to_vec())
        } else {
            let holder = SERVERS.into_iter().find(|server| {
                matches!(state.record(*server), Some(Record::Passed(passed)) if passed.branch == Some(line) && passed.successor.is_none() && passed.never_started)
            })?;
            if state.host(holder).away {
                return None;
            }
            let Some(Record::Passed(passed)) = state.record(holder) else {
                return None;
            };
            (holder, passed.number, passed.skipped.clone())
        };
        if holder == target {
            return None;
        }
        let confirmation = Confirmation {
            branch: state.confirmations + 1,
            target,
            skipped: Skipped {
                machine: holder,
                number,
            },
            before,
            handing_to: None,
            volumes: Vec::new(),
        };
        Self::confirm(state, confirmation, true)?;
        state.sidelined.push(line);
        state.event = Some(if state.dropped_past_retired {
            Event::KeptOldPastDrop
        } else {
            Event::KeptOld
        });
        Some(())
    }

    fn restart(state: &mut State, server: Server, first_only: bool) -> Option<()> {
        let host = state.host(server).clone();
        let container = host.kept?;
        if host.hold.is_some_and(|(branch, number)| {
            host.record.as_ref().is_some_and(|record| {
                record.branch().copied() == branch && record.number() == number
            })
        }) {
            return None;
        }
        if !host.asked {
            let said = Self::peers_say(state, server);
            let host = state.host_mut(server);
            host.asked = true;
            if let PeersSay::Skipped(listings) = said {
                let branch = host
                    .record
                    .as_ref()
                    .and_then(|record| record.branch().copied());
                host.hold = host
                    .record
                    .as_ref()
                    .map(|record| (record.branch().copied(), record.number()));
                let heard = listings.iter().map(|(_, line)| *line).collect();
                let kept = listings.len().min(if first_only { 1 } else { usize::MAX });
                let marks = listings
                    .into_iter()
                    .take(kept)
                    .map(|(holder, line)| PassedOverMark {
                        branch,
                        holder,
                        line,
                    })
                    .collect();
                host.asking = Some((marks, heard));
                return Some(());
            }
        }
        let host = state.host_mut(server);
        host.restart_pending = false;
        if let Ok(held) = admit_start(host.record.as_ref(), &start(Starter::Supervisor, container))
        {
            host.record = Some(Record::Held(held));
            host.running = Some(container);
        }
        Some(())
    }

    fn pass(state: &State, server: Server, to: To<Over>, run: Run) -> Option<Record<Over>> {
        let number = state.record(server)?.number();
        Self::pass_at(state, server, number, to, run)
    }

    fn pass_at(
        state: &State,
        server: Server,
        number: Number,
        to: To<Over>,
        run: Run,
    ) -> Option<Record<Over>> {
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

fn listed_at(state: &State, line: u8, container: Container, own: &Record<Over>) -> bool {
    SERVERS.into_iter().any(|holder| {
        let held = match state.record(holder) {
            Some(Record::Held(held)) => held,
            Some(Record::Passing(passing)) => &passing.held,
            _ => return false,
        };
        held.branch == Some(line)
            && held.skipped.iter().any(|listed| {
                listed.machine == container.server
                    && listed.number <= container.number
                    && !past_closed(Some(own), &container.server, listed.number)
            })
    })
}

fn start(by: Starter<Over>, container: Container) -> Start<Over> {
    Start {
        by,
        service: Svc,
        container,
        kind: Kind::Service,
        volumes: Vec::new(),
        beside: None,
    }
}

fn first_start(state: &mut State, server: Server, record: Record<Over>, by: Starter<Over>) {
    let container = Container {
        server,
        number: record.number(),
        branch: record.branch().copied(),
    };
    let admitted = admit_start(Some(&record), &start(by, container))
        .expect("a run starts the number it just took");
    if !state.started_lines.contains(&container.branch) {
        state.started_lines.push(container.branch);
        state.started_lines.sort_unstable();
    }
    let host = state.host_mut(server);
    host.record = Some(Record::Held(admitted));
    host.running = Some(container);
    host.kept = Some(container);
    host.restart_pending = false;
}

impl Model for BatonPassedOver {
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
            asking: None,
            marks: Vec::new(),
            gate: None,
            starting: None,
            removed: false,
        };
        let x = Host {
            record: Some(Record::Held(Held {
                never_started: false,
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
            learned: Vec::new(),
            started_lines: vec![None],
            sidelined: Vec::new(),
            lost_writes: false,
            dropped_past_retired: false,
            report: None,
            deployed_listed: false,
            refused_cleared: false,
            passes: 0,
            confirmations: 0,
            aways: 0,
            reboots: 0,
            crashes: 0,
            forgets: 0,
            event: None,
        }]
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        let holder = state.newest_holder();
        if let Some(report) = state.report_of(*self)
            && state.report != Some(report)
        {
            actions.push(Action::Report);
        }
        for server in SERVERS {
            let host = state.host(server);
            if host.removed {
                continue;
            }
            if host.away && state.forgets < MAX_FORGETS {
                actions.push(Action::Forget(server));
            }
            if host.away {
                actions.push(Action::Back(server));
            } else if state.aways < MAX_AWAY {
                actions.push(Action::Away(server));
            }
            if state.reboots < MAX_REBOOTS && (host.kept.is_some() || host.starting.is_some()) {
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
            if host.asking.is_some() && host.starting.is_none() {
                actions.push(Action::Commit(server));
            }
            if host.starting.is_some() {
                actions.push(Action::StartCopy(server));
            }
            if !host.marks.is_empty() {
                actions.push(Action::Recheck(server));
            }
            if host.gate.is_some() && state.passes < MAX_PASSES {
                actions.push(Action::Admit(server));
            }
            if let Some((past, _)) = holder
                && state.host(past).away
                && past != server
                && state.confirmations < MAX_CONFIRMATIONS
            {
                actions.push(Action::Failover(server));
                actions.push(Action::FailoverUnstarted(server));
            }
            if state.confirmations <= MAX_CONFIRMATIONS
                && matches!(state.record(server), Some(Record::Passed(passed)) if passed.successor.is_none())
            {
                actions.push(Action::KeepOld(server));
            }
            if state.passes >= MAX_PASSES {
                continue;
            }
            if state.report.is_some_and(|report| report.holder == server) {
                actions.push(Action::Drop(server));
            }
            if holder.is_some_and(|(from, _)| from != server && !state.host(from).away) {
                actions.push(Action::HandOverCut(server));
            }
            if let Some(Record::Held(held)) = state.record(server)
                && host.starting.is_none()
            {
                if host.gate.is_none() {
                    actions.push(Action::Gate(server));
                }
                if state.gone_past(Container {
                    server,
                    number: held.number,
                    branch: held.branch,
                }) {
                    actions.push(Action::Retire(server));
                }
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
            Action::Forget(server) => {
                state.forgets += 1;
                let host = state.host_mut(server);
                host.removed = true;
                host.running = None;
                host.kept = None;
                host.restart_pending = false;
                host.asking = None;
                host.gate = None;
                host.starting = None;
            }
            Action::Recheck(server) => self.recheck(&mut state, server)?,
            Action::Reboot(server) => {
                state.reboots += 1;
                let host = state.host_mut(server);
                host.away = false;
                host.running = None;
                host.restart_pending = true;
                host.asked = false;
                host.hold = None;
                host.asking = None;
                host.gate = None;
                host.starting = None;
                if self.has(Change::RebootClearsMark) {
                    host.marks.clear();
                }
            }
            Action::Crash(server) => {
                state.crashes += 1;
                let host = state.host_mut(server);
                host.running = None;
                host.restart_pending = true;
            }
            Action::Restart(server) => {
                Self::restart(&mut state, server, self.has(Change::FirstListing))?;
            }
            Action::Commit(server) => {
                let (asked, heard) = state.host_mut(server).asking.take()?;
                for line in heard {
                    if !state.learned.contains(&(server, line)) {
                        state.learned.push((server, line));
                    }
                }
                state.learned.sort_unstable();
                let marks = &mut state.host_mut(server).marks;
                if self.has(Change::OneMark) {
                    marks.clear();
                }
                for mark in asked {
                    marks.retain(|kept| kept.line != mark.line);
                    marks.push(mark);
                }
                marks.sort_by_key(|mark| (mark.line, mark.holder));
            }
            Action::Gate(server) => self.gate(&mut state, server)?,
            Action::Admit(server) => self.admit(&mut state, server)?,
            Action::StartCopy(server) => Self::start_copy(&mut state, server)?,
            Action::Failover(target) | Action::FailoverUnstarted(target) => {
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
                Self::confirm(&mut state, confirmation, action == Action::Failover(target))?;
            }
            Action::HandOverCut(to) => {
                let (from, _) = state.newest_holder()?;
                let run = Run::Deploy(state.passes);
                let passed = Self::pass(&state, from, To::Machine(to), run)?;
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
                let giver = state.host_mut(from);
                giver.record = Some(passed);
                giver.running = None;
                state.host_mut(to).record = Some(Record::Held(held));
            }
            Action::Report => state.report = Some(state.report_of(*self)?),
            Action::Drop(server) => {
                let report = state.report.take()?;
                state.dropped_past_retired = report.writer_retired;
                let run = Run::Retire(report.number);
                let unstarted = self.has(Change::DropAfterStart) || state.untouched(*self, server);
                let Some(record) = Self::pass_at(&state, server, report.number, To::Nobody, run)
                    .filter(|_| unstarted)
                else {
                    state.event = Some(Event::DropRefused);
                    return Some(state);
                };
                state.passes += 1;
                let host = state.host_mut(server);
                host.record = Some(record);
                host.running = None;
                state.sidelined.push(report.line);
                state.event = Some(Event::Dropped);
            }
            Action::KeepOld(target) => self.keep_old(&mut state, target)?,
            Action::Retire(server) => {
                let listers = state.listers(server);
                if listers.is_empty() {
                    return None;
                }
                if listers.iter().any(|lister| state.untouched(*self, *lister)) {
                    state.event = Some(Event::RetireRefusedUnstarted);
                    return Some(state);
                }
                let own = state.record(server)?;
                let line = own.branch().copied();
                let past = SERVERS
                    .into_iter()
                    .filter_map(|holder| {
                        let record = state.record(holder)?;
                        (record.branch().copied() > line
                            && skipped(record)
                                .iter()
                                .any(|listed| listed.machine == server))
                        .then(|| record.branch().copied())
                    })
                    .collect::<Vec<_>>();
                state.lost_writes |= state.started_lines.contains(&line)
                    && !past.iter().any(|line| state.started_lines.contains(line));
                let number = state.record(server)?.number();
                let record = Self::pass(&state, server, To::Nobody, Run::Retire(number))?;
                state.passes += 1;
                let host = state.host_mut(server);
                host.record = Some(record);
                host.running = None;
            }
        }
        Some(state)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        let mut properties = vec![
            Property::always(ONE_LIVE, |_, state: &State| one_live(state)),
            Property::always(MARKED_NEVER_DEPLOYS_LISTED, |_, state: &State| {
                !state.deployed_listed
            }),
            Property::always(
                MARK_REFUSES_ONLY_WHILE_LISTING_MAY_STAND,
                |_, state: &State| !state.refused_cleared,
            ),
            Property::always(NEVER_SIDELINES_A_STARTED_LINE, |_, state: &State| {
                !state.lost_writes
                    && state
                        .sidelined
                        .iter()
                        .all(|line| !state.started_lines.contains(&Some(*line)))
            }),
        ];
        properties.extend(crate::harness::sometimes(COVERAGE, self));
        properties
    }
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
const MARKED_NEVER_DEPLOYS_LISTED: &str = "once a Server learned a line lists it, a deploy there never admits a copy that line still lists, wherever the line is held and whether or not its holder answers";
const MARK_REFUSES_ONLY_WHILE_LISTING_MAY_STAND: &str = "a deploy on a Server gone past is refused only while the marked holder doesn't answer, or answers holding the line and listing it, or passed the line on, or, once that holder was removed, while a Server left doesn't answer or lists it";
const NEVER_SIDELINES_A_STARTED_LINE: &str = "dropping a failover, starting anyway past it, or retiring the copy it went past never sidelines a line that admitted a start in favour of lines that never did";

fn shipped_or(model: &BatonPassedOver) -> bool {
    model.variant.is_shipped()
}

const COVERAGE: &[Coverage<BatonPassedOver, Change>] = &[
    Coverage {
        name: "a drop clears the mark on a Server the line listed while its holder answers",
        on: shipped_or,
        omit: None,
        reached: |_, state| state.event == Some(Event::RecheckCleared),
    },
    Coverage {
        name: "a deploy past a forgotten holder goes ahead once every Server left answers and none lists it",
        on: shipped_or,
        omit: Some(Change::ForgottenStaysUnheard),
        reached: |_, state| state.event == Some(Event::ForgottenHolderCleared),
    },
    Coverage {
        name: "a deploy past a forgotten holder that handed the line on stays refused, the mark moving to the Server holding it",
        on: shipped_or,
        omit: Some(Change::ForgottenStaysUnheard),
        reached: |_, state| state.event == Some(Event::MarkMovedPastForgotten),
    },
    Coverage {
        name: "a deploy on a Server gone past is refused while the holder that listed it still does",
        on: shipped_or,
        omit: Some(Change::GateIgnoresMark),
        reached: |_, state| state.event == Some(Event::DeployRefusedListed),
    },
    Coverage {
        name: "a deploy on a Server gone past is refused while the holder that listed it is away",
        on: shipped_or,
        omit: Some(Change::GateIgnoresMark),
        reached: |_, state| state.event == Some(Event::DeployRefusedUnheard),
    },
    Coverage {
        name: "the mark follows the line to the Server it was passed to",
        on: shipped_or,
        omit: Some(Change::GateIgnoresMark),
        reached: |_, state| state.event == Some(Event::MarkMoved),
    },
    Coverage {
        name: "a Server gone past deploys again once the line that listed it is dropped",
        on: shipped_or,
        omit: Some(Change::MarkNeverClears),
        reached: |_, state| state.event == Some(Event::DeployedPastMark),
    },
    Coverage {
        name: "a deploy is refused when the mark lands between its gate and its admit",
        on: shipped_or,
        omit: Some(Change::AdmitSkipsReread),
        reached: |_, state| state.event == Some(Event::MarkLanded),
    },
    Coverage {
        name: "a failover that never started is dropped",
        on: shipped_or,
        omit: None,
        reached: |_, state| state.event == Some(Event::Dropped),
    },
    Coverage {
        name: "dropping a failover is refused once it started",
        on: shipped_or,
        omit: None,
        reached: |_, state| state.event == Some(Event::DropRefused),
    },
    Coverage {
        name: "a retired Server starts anyway once the failover that never started is retired",
        on: shipped_or,
        omit: None,
        reached: |_, state| matches!(state.event, Some(Event::KeptOld | Event::KeptOldPastDrop)),
    },
    Coverage {
        name: "a retired Server starts again after the failover that never started is dropped: retire, drop, start anyway",
        on: shipped_or,
        omit: Some(Change::RetiredWriterHidesFailover),
        reached: |_, state| state.event == Some(Event::KeptOldPastDrop),
    },
    Coverage {
        name: "a Retire of the old copy is refused while the failover never started",
        on: shipped_or,
        omit: None,
        reached: |_, state| state.event == Some(Event::RetireRefusedUnstarted),
    },
];

fn story(path: &[(State, Option<Action>)]) -> String {
    let mut story = String::new();
    let mut led_by = None;
    for (n, (state, action)) in path.iter().enumerate() {
        let what = led_by.map_or_else(|| "start".to_owned(), |action| format!("{action:?}"));
        led_by = *action;
        let _ = writeln!(
            story,
            "{n:2}. {what} {:?} learned={:?} started={:?} sidelined={:?} report={:?}",
            state.event, state.learned, state.started_lines, state.sidelined, state.report
        );
        for server in SERVERS {
            let host = state.host(server);
            let record = match &host.record {
                None => "-".to_owned(),
                Some(Record::Held(held)) => format!(
                    "Held {} {:?} owner {:?} started {} skipped {:?}",
                    held.number.0,
                    held.branch,
                    held.owner,
                    held.started.len(),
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
                "    {server:?}: {record}; running={:?}{}{}{}{}",
                host.running.map(|c| (c.number.0, c.branch)),
                if host.away { " away" } else { "" },
                host.asking
                    .as_ref()
                    .map_or_else(String::new, |mark| format!(" asking {mark:?}")),
                if host.marks.is_empty() {
                    String::new()
                } else {
                    format!(" marked {:?}", host.marks)
                },
                host.gate
                    .as_ref()
                    .map_or_else(String::new, |gate| format!(" past gate {gate:?}")),
            );
        }
    }
    story
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::{Narrated, assert_omissions, breaks, check};
    use stateright::Checker;

    impl Narrated for BatonPassedOver {
        fn story(&self, path: &[(State, Option<Action>)]) -> String {
            story(path)
        }
    }

    fn changed(change: Change) -> BatonPassedOver {
        BatonPassedOver {
            variant: Variant::Proposed(change),
        }
    }

    #[test]
    fn a_server_gone_past_deploys_again_only_once_the_line_that_listed_it_ended() {
        let model = BatonPassedOver::default();
        let checker = check(model);
        println!("{} states", checker.unique_state_count());
        checker.assert_properties();
        for cut in assert_omissions(COVERAGE, &model, |_, change| changed(change)) {
            println!("{cut}");
        }
    }

    #[test]
    fn the_mark_clears_only_on_the_listing_holders_answer() {
        breaks(
            changed(Change::ClearOnAnyAnswer),
            MARKED_NEVER_DEPLOYS_LISTED,
        );
    }

    #[test]
    fn the_admit_rereads_the_mark_under_the_records_lock() {
        breaks(
            changed(Change::AdmitSkipsReread),
            MARKED_NEVER_DEPLOYS_LISTED,
        );
    }

    #[test]
    fn a_deploy_on_a_server_gone_past_asks_the_marked_holder_first() {
        breaks(
            changed(Change::GateIgnoresMark),
            MARKED_NEVER_DEPLOYS_LISTED,
        );
    }

    #[test]
    fn a_server_keeps_a_mark_for_each_line_that_listed_it() {
        breaks(changed(Change::OneMark), MARKED_NEVER_DEPLOYS_LISTED);
    }

    #[test]
    fn the_restart_ask_marks_every_line_that_lists_it() {
        breaks(changed(Change::FirstListing), MARKED_NEVER_DEPLOYS_LISTED);
    }

    #[test]
    fn never_started_is_a_fact_of_the_line_not_its_owner() {
        breaks(
            changed(Change::OwnerIsTheTake),
            NEVER_SIDELINES_A_STARTED_LINE,
        );
    }

    #[test]
    fn dropping_a_failover_needs_it_still_never_started() {
        breaks(
            changed(Change::DropAfterStart),
            NEVER_SIDELINES_A_STARTED_LINE,
        );
    }

    #[test]
    fn a_forgotten_holder_ends_the_mark_once_every_server_left_answers() {
        breaks(
            changed(Change::ForgottenStaysUnheard),
            MARK_REFUSES_ONLY_WHILE_LISTING_MAY_STAND,
        );
    }

    #[test]
    fn forgetting_the_holder_alone_never_ends_the_mark() {
        breaks(
            changed(Change::ForgottenClears),
            MARKED_NEVER_DEPLOYS_LISTED,
        );
    }

    #[test]
    fn the_mark_survives_a_reboot() {
        breaks(
            changed(Change::RebootClearsMark),
            MARKED_NEVER_DEPLOYS_LISTED,
        );
    }

    #[test]
    fn the_mark_ends_once_the_listing_ended() {
        breaks(
            changed(Change::MarkNeverClears),
            MARK_REFUSES_ONLY_WHILE_LISTING_MAY_STAND,
        );
    }

    #[test]
    fn only_the_takes_own_record_counts_as_never_started() {
        breaks(
            changed(Change::UnstartedFromFields),
            NEVER_SIDELINES_A_STARTED_LINE,
        );
    }

    #[test]
    fn starting_anyway_past_a_failover_needs_its_line_retired() {
        breaks(
            changed(Change::KeepOldOnUnstartedAnswer),
            NEVER_SIDELINES_A_STARTED_LINE,
        );
    }
}
