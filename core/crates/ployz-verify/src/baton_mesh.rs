use std::fmt::Write as _;

use ployz_core::baton::{
    Confirmation, Fresh, Held, Ids, Kind, Mount, Number, Pass, Passed, Proof, Receipt, Record,
    Skipped, Started, To,
};
use ployz_decide::baton::{
    Begin, PassRefused, Start, Starter, Steps, Take, admit_start, begin_pass, end_pass, take,
};
use serde::{Deserialize, Serialize};
use stateright::{Model, Property};

use crate::harness::Variant;

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
enum Server {
    A,
    B,
    C,
}

const SERVERS: [Server; 3] = [Server::A, Server::B, Server::C];

impl Server {
    const fn index(self) -> usize {
        self as usize
    }
}

type Vol = Server;
type Container = Server;

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
enum Run {
    R0,
    R1,
    R2,
    R3,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
struct Point {
    id: u8,
    data: u8,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
struct Dlc;

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
enum Svc {
    S,
    T,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
enum Mesh {}

impl Ids for Mesh {
    type Machine = Server;
    type Volume = Vol;
    type Point = Point;
    type Container = Container;
    type Run = Run;
    type Branch = Dlc;
    type Service = Svc;
}

const MAX_WRITES: u8 = 2;
const WARM: Point = Point { id: 0, data: 1 };
const MAX_PASSES: u8 = 8;

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Stamp {
    number: Number,
    passed_on: bool,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct Host {
    record: Option<Record<Mesh>>,
    data: u8,
    newest: Option<Point>,
    landed: bool,
    slot: Option<Point>,
    stamp: Option<Stamp>,
    arrived: bool,
    running: bool,
    routed: bool,
    served: bool,
    away: bool,
    rebooted: bool,
    boot_passed: bool,
    beside_at_boot: bool,
    held_back: bool,
    interrupted_check: bool,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
enum Request {
    Pass(Pass<Mesh>),
    Take(Proof<Mesh>, Run),
    Pull,
    Land,
    Start(Number, Run),
    In,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Goal {
    To(Server),
    Back,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Runner {
    goal: Goal,
    alive: bool,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct State {
    hosts: [Host; 3],
    r1: Runner,
    r2: Option<Runner>,
    beside: bool,
    late: Option<(Server, Request)>,
    late_kept: bool,
    genesis: u8,
    promoted: u8,
    confirmation: Option<Confirmation<Mesh>>,
    r3: u8,
    replayed: bool,
    went_away: bool,
    health_failed: bool,
    writes: u8,
    passes: u8,
    next_point: u8,
    acked: u8,
    stopped_with: u8,
    waived: bool,
    started_short: bool,
    lost: bool,
    other_ran: bool,
    retired: Option<Server>,
    routed_beside: bool,
    ran_past_peer: bool,
    planned: Option<Server>,
    deployed_past: bool,
}

impl State {
    fn host(&self, server: Server) -> &Host {
        self.hosts.get(server.index()).expect("a Server")
    }

    fn host_mut(&mut self, server: Server) -> &mut Host {
        self.hosts.get_mut(server.index()).expect("a Server")
    }

    fn record(&self, server: Server) -> Option<&Record<Mesh>> {
        self.host(server).record.as_ref()
    }

    fn held(&self, server: Server) -> Option<&Held<Mesh>> {
        self.record(server).and_then(Record::held)
    }

    fn passed(&self, server: Server) -> Option<&Passed<Mesh>> {
        match self.record(server) {
            Some(Record::Passed(passed)) => Some(passed),
            Some(Record::Held(_) | Record::Passing(_)) | None => None,
        }
    }

    fn runner(&self, run: Run) -> Option<Runner> {
        match run {
            Run::R1 => Some(self.r1),
            Run::R2 => self.r2,
            Run::R0 | Run::R3 => None,
        }
    }

    fn runner_mut(&mut self, run: Run) -> Option<&mut Runner> {
        match run {
            Run::R1 => Some(&mut self.r1),
            Run::R2 => self.r2.as_mut(),
            Run::R0 | Run::R3 => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Action {
    Step { run: Run, late: bool },
    Health { run: Run, ok: bool },
    Die,
    StartR2 { goal: Goal, beside: bool },
    LateRequest,
    LateGenesis,
    OldMove,
    Write(Server),
    Away(Server),
    Back(Server),
    Confirm(Server),
    R3,
    Replay,
    OtherStart(Server),
    Retire(Server),
    Restart(Server, bool),
    CancelPeerCheck(Server),
    Reboot(Server),
    BootPass(Server),
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Mutation {
    TakeAnyReceipt,
    ConfirmationAnyTarget,
    SecondSuccessor,
    BackAfterIn,
    ServerBackAfterIn,
    DropSkipped,
    GenesisAgain,
    GenesisOnArrived,
    AnyService,
    RetireStopsOnly,
    ConfirmationKeepsLine,
    ConfirmationAnyService,
    ConfirmationForgetsTheMove,
    RestartBeforeBootPass,
    RestartIgnoresPeers,
    RememberInterruptedCheck,
    StartAnywayUnrecorded,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Scenario {
    Move,
    TwoRunners,
    Away,
    LateGenesis,
}

#[derive(Clone, Copy, Debug)]
struct BatonMesh {
    scenario: Scenario,
    variant: Variant<Mutation>,
}

impl BatonMesh {
    fn has(self, mutation: Mutation) -> bool {
        self.variant.proposal() == Some(mutation)
    }

    fn next(self, state: &State, run: Run, goal: Goal) -> Option<(Server, Request)> {
        let second = run == Run::R2 && state.beside;
        let pass = |server: Server, number, to: To<Mesh>, point| {
            let volume = match to {
                To::Machine(successor) => successor,
                To::Itself | To::Nobody => server,
            };
            Some((
                server,
                Request::Pass(Pass {
                    number,
                    to,
                    run,
                    volumes: vec![Mount { volume, point }],
                    signed: matches!(goal, Goal::To(_)),
                }),
            ))
        };
        let fresh = |held: &Held<Mesh>| {
            held.started.is_empty() && held.volumes.iter().all(|mount| mount.point.is_some())
        };
        let receipt =
            SERVERS.into_iter().find_map(|giver| {
                let passed = state.passed(giver)?;
                let receipt = passed.receipt()?;
                let taken = state.record(receipt.successor).is_some_and(|record| {
                record.held().is_some_and(|held| held.number > receipt.number)
                    || matches!(record, Record::Passed(passed) if passed.number > receipt.number)
            });
                (!taken && receipt.branch.is_none()).then(|| (receipt, passed.run == run))
            });
        let take = |receipt: Receipt<Mesh>| {
            let at = match goal {
                Goal::To(target) if second => target,
                Goal::To(_) | Goal::Back => receipt.successor,
            };
            Some((at, Request::Take(Proof::Receipt(receipt), run)))
        };
        let holder = SERVERS.into_iter().find(|server| {
            state
                .held(*server)
                .is_some_and(|held| held.branch.is_none())
        });
        let Some(holder) = holder else {
            return take(receipt?.0);
        };
        if let Some((receipt, true)) = receipt {
            return take(receipt);
        }
        let held = state.held(holder)?;
        let ended_run = state
            .passed(Server::A)
            .is_some_and(|passed| passed.run != run);
        let target = match goal {
            Goal::To(target) if second => target,
            Goal::To(_) if holder != Server::A && !state.host(holder).served && ended_run => {
                Server::A
            }
            Goal::To(target) if holder != Server::A && holder != target => holder,
            Goal::To(target) if holder == Server::A && state.host(target).landed => Server::A,
            Goal::To(target) => target,
            Goal::Back => Server::A,
        };
        if holder != target && holder != Server::A {
            let serving = state.host(holder).served && !self.has(Mutation::BackAfterIn);
            if second || serving {
                return None;
            }
        }
        if holder == target && state.host(holder).running {
            let host = state.host(holder);
            return (target == Server::A && !host.routed).then_some((holder, Request::In));
        }
        let hands_on = holder != target;
        let back = hands_on && target == Server::A;
        let owned =
            held.owner == run || (second && fresh(held)) || (hands_on && (fresh(held) || back));
        if !owned || (hands_on && !back && !held.started.is_empty()) {
            return pass(holder, held.number, To::Itself, None);
        }
        if holder == target {
            let host = state.host(holder);
            if !host.landed {
                return Some((holder, Request::Land));
            }
            if held.started.is_empty() {
                return Some((holder, Request::Start(held.number, run)));
            }
            return pass(holder, held.number, To::Itself, None);
        }
        if holder != Server::A {
            let point = state
                .passed(Server::A)
                .and_then(|passed| passed.volumes.first())
                .and_then(|mount| mount.point)
                .or(state.host(Server::A).newest);
            return pass(holder, held.number, To::Machine(Server::A), point);
        }
        if state.host(target).slot != held.volumes.first()?.point {
            return Some((target, Request::Pull));
        }
        pass(holder, held.number, To::Machine(target), None)
    }

    fn deliver(self, state: &mut State, server: Server, request: &Request) {
        if state.host(server).away {
            return;
        }
        match request {
            Request::Pass(pass) => self.pass(state, server, pass),
            Request::Take(proof, run) => self.take(state, server, proof, *run),
            Request::Pull => {
                let newest = state.host(Server::A).newest;
                let stamp = match state.record(Server::A) {
                    Some(Record::Held(held)) => Some(Stamp {
                        number: held.number,
                        passed_on: false,
                    }),
                    Some(Record::Passing(passing)) => Some(Stamp {
                        number: passing.held.number,
                        passed_on: false,
                    }),
                    Some(Record::Passed(passed)) => Some(Stamp {
                        number: passed.number,
                        passed_on: true,
                    }),
                    None => None,
                };
                let host = state.host_mut(server);
                if !host.landed {
                    host.slot = newest;
                    host.stamp = stamp;
                }
            }
            Request::Land => {
                let named = state
                    .held(server)
                    .and_then(|held| held.volumes.first())
                    .and_then(|mount| mount.point);
                let host = state.host_mut(server);
                if let Some(point) = host
                    .slot
                    .filter(|slot| Some(*slot) == named && !host.landed)
                {
                    host.data = point.data;
                    host.newest = Some(point);
                    host.landed = true;
                    host.slot = None;
                }
            }
            Request::Start(number, run) => {
                let host = state.host(server);
                let start = Start {
                    service: Svc::S,
                    by: Starter::Run {
                        number: *number,
                        run: *run,
                    },
                    container: server,
                    kind: Kind::Service,
                    volumes: vec![(server, host.newest)],
                    beside: None,
                };
                if host.running || !host.landed {
                    return;
                }
                let Ok(admitted) = admit_start(state.record(server), &start) else {
                    return;
                };
                let first = state
                    .held(server)
                    .is_some_and(|held| held.started.is_empty());
                let data = host.data;
                if admitted.branch.is_none()
                    && !state.waived
                    && first
                    && data & state.stopped_with != state.stopped_with
                {
                    state.started_short = true;
                }
                if state.confirmation.is_none() && data & state.acked != state.acked {
                    state.lost = true;
                }
                let host = state.host_mut(server);
                host.record = Some(Record::Held(admitted));
                host.running = true;
            }
            Request::In => {
                let host = state.host_mut(server);
                if host.running {
                    host.routed = true;
                    host.served = true;
                }
            }
        }
    }

    fn pass(self, state: &mut State, server: Server, pass: &Pass<Mesh>) {
        state.passes += 1;
        let back = server != Server::A && pass.to == To::Machine(Server::A);
        if back
            && state.host(server).served
            && !self.has(Mutation::ServerBackAfterIn)
            && !self.has(Mutation::BackAfterIn)
        {
            return;
        }
        let begun = match begin_pass(state.record(server), pass) {
            Ok(Begin::Passing(passing)) => passing,
            Err(PassRefused::PassedBy { .. }) if self.has(Mutation::SecondSuccessor) => {
                let Some(Record::Passed(passed)) = state.record(server).cloned() else {
                    return;
                };
                let To::Machine(successor) = pass.to else {
                    return;
                };
                state.host_mut(server).record = Some(Record::Passed(Passed {
                    successor: Some(successor),
                    run: pass.run,
                    volumes: vec![Mount {
                        volume: successor,
                        point: passed.volumes.first().and_then(|mount| mount.point),
                    }],
                    ..passed
                }));
                return;
            }
            Ok(Begin::Answer(_)) | Err(_) => return,
        };
        let host = state.host(server);
        let landed = host.landed;
        let on_line = begun.held.branch.is_none();
        if host.running && on_line {
            state.stopped_with = host.data;
            state.waived = false;
        }
        if pass.volumes.iter().any(|mount| mount.point.is_some()) && on_line {
            state.waived = true;
        }
        let point = Point {
            id: state.next_point,
            data: state.host(server).data,
        };
        let fixes = ployz_decide::baton::fixes_point(&begun) && landed;
        if fixes {
            state.next_point += 1;
        }
        let host = state.host_mut(server);
        host.running = false;
        host.routed = false;
        if fixes {
            host.newest = Some(point);
        }
        let mut ended = end_pass(
            &begun,
            &Steps::Done {
                newest: fixes.then_some((server, point)).into_iter().collect(),
            },
        );
        if self.has(Mutation::DropSkipped) {
            match &mut ended {
                Record::Held(held) => held.skipped.clear(),
                Record::Passed(passed) => passed.skipped.clear(),
                Record::Passing(_) => {}
            }
        }
        host.record = Some(ended);
    }

    fn take(self, state: &mut State, server: Server, proof: &Proof<Mesh>, run: Run) {
        let me = match proof {
            Proof::Receipt(receipt) if self.has(Mutation::TakeAnyReceipt) => receipt.successor,
            Proof::Confirmation(confirmation) if self.has(Mutation::ConfirmationAnyTarget) => {
                confirmation.target
            }
            Proof::Genesis(_) | Proof::Receipt(_) | Proof::Confirmation(_) => server,
        };
        if matches!(proof, Proof::Genesis(_))
            && state.host(server).arrived
            && !self.has(Mutation::GenesisOnArrived)
        {
            return;
        }
        let record = if self.has(Mutation::GenesisAgain) && matches!(proof, Proof::Genesis(_)) {
            None
        } else {
            state.record(server).cloned()
        };
        let confirmed = matches!(proof, Proof::Confirmation(_));
        let request = Take {
            proof: proof.clone(),
            run,
            me,
            service: (!confirmed || !self.has(Mutation::ConfirmationAnyService)).then_some(Svc::S),
        };
        if let Ok(mut held) = take(record.as_ref(), &request) {
            if confirmed {
                state.waived = true;
                if self.has(Mutation::ConfirmationKeepsLine) {
                    held.branch = None;
                }
            }
            state.host_mut(server).record = Some(Record::Held(held));
        }
    }

    fn step(self, state: &mut State, run: Run, late: bool) -> Option<()> {
        let runner = state.runner(run)?;
        let (server, request) = self.next(state, run, runner.goal)?;
        if late {
            state.late_kept = true;
            state.late = Some((server, request));
        } else {
            self.deliver(state, server, &request);
        }
        Some(())
    }

    fn checking(self, state: &State, run: Run) -> Option<Server> {
        let runner = state.runner(run)?;
        let Goal::To(target) = runner.goal else {
            return None;
        };
        let host = state.host(target);
        (runner.alive && state.held(target).is_some() && host.running && !host.routed)
            .then_some(target)
    }

    fn r3(self, state: &mut State) {
        let Some(confirmation) = state.confirmation.clone() else {
            return;
        };
        let step = state.r3;
        state.r3 += 1;
        let target = match step {
            0 | 1 => confirmation.target,
            _ => state.planned.unwrap_or(confirmation.target),
        };
        let request = match step {
            0 => Request::Take(Proof::Confirmation(confirmation.clone()), Run::R3),
            1 => Request::Land,
            2 | 5 => match state.held(target) {
                Some(held) => Request::Start(held.number, Run::R3),
                None => return,
            },
            3 => Request::In,
            4 => match state.held(target) {
                Some(held) => Request::Pass(Pass {
                    number: held.number,
                    to: To::Itself,
                    run: Run::R3,
                    volumes: vec![Mount {
                        volume: target,
                        point: None,
                    }],
                    signed: false,
                }),
                None => return,
            },
            _ => return,
        };
        let was_running = state.host(target).running;
        self.deliver(state, target, &request);
        if !was_running
            && state.host(target).running
            && (confirmation.skipped.machine == target
                || confirmation
                    .handing_to
                    .is_some_and(|holder| holder.machine == target))
        {
            state.deployed_past = true;
        }
    }

    fn at_rest(self, state: &State) -> bool {
        let mut actions = Vec::new();
        self.actions(state, &mut actions);
        actions.into_iter().all(|action| {
            self.next_state(state, action)
                .is_none_or(|next| next == *state)
        })
    }
}

impl Model for BatonMesh {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        let host = |server: Server| Host {
            record: (server == Server::A).then(|| {
                Record::Held(Held {
                    never_started: false,
                    number: Number::FIRST,
                    branch: None,
                    owner: Run::R0,
                    volumes: vec![Mount {
                        volume: Server::A,
                        point: None,
                    }],
                    started: vec![Started {
                        container: Server::A,
                        kind: Kind::Service,
                    }],
                    skipped: Vec::new(),
                    fault: None,
                    served: true,
                    service: Some(Svc::S),
                    moved: false,
                })
            }),
            data: if server == Server::A { 1 } else { 0 },
            newest: (server == Server::A).then_some(WARM),
            landed: server == Server::A,
            slot: (server != Server::A).then_some(WARM),
            stamp: (server != Server::A).then_some(Stamp {
                number: Number::FIRST,
                passed_on: false,
            }),
            arrived: false,
            running: server == Server::A,
            routed: server == Server::A,
            served: server == Server::A,
            away: false,
            rebooted: false,
            boot_passed: false,
            beside_at_boot: false,
            held_back: false,
            interrupted_check: false,
        };
        vec![State {
            hosts: SERVERS.map(host),
            r1: Runner {
                goal: Goal::To(Server::B),
                alive: true,
            },
            r2: None,
            beside: false,
            late: None,
            late_kept: false,
            genesis: 2,
            promoted: 3,
            confirmation: None,
            r3: 0,
            replayed: false,
            went_away: false,
            health_failed: false,
            writes: 0,
            passes: 0,
            next_point: 1,
            acked: 1,
            stopped_with: 1,
            waived: false,
            started_short: false,
            lost: false,
            other_ran: false,
            retired: None,
            routed_beside: false,
            ran_past_peer: false,
            planned: None,
            deployed_past: false,
        }]
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        if state.passes >= MAX_PASSES {
            return;
        }
        for run in [Run::R1, Run::R2] {
            let Some(runner) = state.runner(run) else {
                continue;
            };
            if !runner.alive {
                continue;
            }
            actions.push(Action::Step { run, late: false });
            let lates = match self.scenario {
                Scenario::Move => run == Run::R1,
                Scenario::TwoRunners => true,
                Scenario::Away | Scenario::LateGenesis => false,
            };
            if lates && !state.late_kept {
                actions.push(Action::Step { run, late: true });
            }
            if self.checking(state, run).is_some() {
                actions.push(Action::Health { run, ok: true });
            }
            let failing = SERVERS
                .into_iter()
                .find(|server| state.host(*server).running);
            if let (Goal::To(target), Some(running)) = (runner.goal, failing)
                && running == target
                && self.scenario == Scenario::Move
                && !state.health_failed
                && (!state.host(target).served || self.has(Mutation::BackAfterIn))
            {
                actions.push(Action::Health { run, ok: false });
            }
        }
        let scenario = self.scenario;
        if scenario == Scenario::Move {
            if state.r1.alive {
                actions.push(Action::Die);
            } else if state.r2.is_none() {
                for goal in [Goal::To(Server::B), Goal::Back] {
                    actions.push(Action::StartR2 {
                        goal,
                        beside: false,
                    });
                }
            }
        }
        if state.late.is_some() {
            actions.push(Action::LateRequest);
        }
        if scenario == Scenario::TwoRunners && state.r2.is_none() {
            actions.push(Action::StartR2 {
                goal: Goal::To(Server::C),
                beside: true,
            });
        }
        if scenario == Scenario::LateGenesis && state.genesis > 0 {
            actions.push(Action::LateGenesis);
        }
        if scenario == Scenario::LateGenesis && state.promoted > 0 {
            actions.push(Action::OldMove);
        }
        for server in SERVERS {
            let host = state.host(server);
            if scenario == Scenario::Move && host.running && !host.away && state.writes < MAX_WRITES
            {
                actions.push(Action::Write(server));
            }
            if scenario == Scenario::Away {
                if !state.went_away && matches!(server, Server::A | Server::B) {
                    actions.push(Action::Away(server));
                }
                if host.away {
                    actions.push(Action::Back(server));
                    actions.push(Action::Reboot(server));
                }
                if host.rebooted && !host.boot_passed && !host.away {
                    actions.push(Action::BootPass(server));
                }
            }
        }
        if state.confirmation.is_none() && SERVERS.into_iter().any(|s| state.host(s).away) {
            for target in SERVERS {
                actions.push(Action::Confirm(target));
            }
        }
        let others = match scenario {
            Scenario::Move => [Server::B, Server::C].as_slice(),
            Scenario::Away => SERVERS.as_slice(),
            Scenario::TwoRunners | Scenario::LateGenesis => [].as_slice(),
        };
        for server in others.iter().copied() {
            let first_on_branch = state.confirmation.as_ref().is_some_and(|confirmation| {
                state.held(server).is_some_and(|held| {
                    held.branch.is_some() && held.number == confirmation.skipped.number.next()
                })
            });
            if scenario == Scenario::Away && !first_on_branch {
                continue;
            }
            let host = state.host(server);
            if host.landed
                && !host.running
                && !state.other_ran
                && state
                    .held(server)
                    .is_some_and(|held| held.started.is_empty())
            {
                actions.push(Action::OtherStart(server));
            }
        }
        if scenario == Scenario::Away {
            for server in SERVERS {
                let host = state.host(server);
                if host.away {
                    continue;
                }
                let branch = state.held(server).map(|held| held.branch);
                let skipped = SERVERS.into_iter().any(|holder| {
                    state.held(holder).is_some_and(|held| {
                        Some(held.branch) != branch
                            && held.skipped.iter().any(|skipped| {
                                skipped.machine == server
                                    || passed_on(state, skipped.machine, server)
                            })
                    })
                });
                if skipped && state.retired != Some(server) && state.held(server).is_some() {
                    actions.push(Action::Retire(server));
                }
                if !host.running
                    && !host.held_back
                    && state
                        .held(server)
                        .is_some_and(|held| held.service_container() == Some(&server))
                {
                    actions.push(Action::Restart(server, false));
                    if host.rebooted {
                        actions.push(Action::Restart(server, true));
                        if host.boot_passed && !host.interrupted_check {
                            actions.push(Action::CancelPeerCheck(server));
                        }
                    }
                }
            }
        }
        if state.confirmation.is_some() && state.r3 < 6 {
            actions.push(Action::R3);
            if !state.replayed {
                actions.push(Action::Replay);
            }
        }
    }

    fn next_state(&self, last: &State, action: Action) -> Option<State> {
        let mut state = last.clone();
        match action {
            Action::Step { run, late } => self.step(&mut state, run, late)?,
            Action::Health { run, ok } => {
                if ok {
                    let target = self.checking(&state, run)?;
                    self.deliver(&mut state, target, &Request::In);
                } else {
                    state.health_failed = true;
                    state.runner_mut(run)?.goal = Goal::Back;
                }
            }
            Action::Die => state.r1.alive = false,
            Action::StartR2 { goal, beside } => {
                state.r2 = Some(Runner { goal, alive: true });
                state.beside = beside;
            }
            Action::LateRequest => {
                let (server, request) = state.late.take()?;
                self.deliver(&mut state, server, &request);
            }
            Action::LateGenesis => {
                state.genesis -= 1;
                if state.genesis == 1 {
                    let named = state
                        .held(Server::A)
                        .is_some_and(|held| held.volumes.iter().any(|m| m.volume == Server::A));
                    let fresh = if named { Fresh::Taken } else { Fresh::Unnamed };
                    let proof = Proof::Genesis(vec![(Server::A, fresh)]);
                    self.deliver(&mut state, Server::A, &Request::Take(proof, Run::R0));
                } else {
                    self.deliver(
                        &mut state,
                        Server::A,
                        &Request::Start(Number::FIRST, Run::R0),
                    );
                }
            }
            Action::OldMove => {
                state.promoted -= 1;
                match state.promoted {
                    2 => {
                        let host = state.host_mut(Server::C);
                        let point = host.slot.take()?;
                        host.data = point.data;
                        host.newest = Some(point);
                        host.landed = true;
                        host.arrived = true;
                    }
                    1 => {
                        let proof = Proof::Genesis(vec![(Server::C, Fresh::Unnamed)]);
                        self.deliver(&mut state, Server::C, &Request::Take(proof, Run::R0));
                    }
                    _ => self.deliver(
                        &mut state,
                        Server::C,
                        &Request::Start(Number::FIRST, Run::R0),
                    ),
                }
            }
            Action::Write(server) => {
                let bit = 1 << (state.writes + 1);
                state.writes += 1;
                let host = state.host_mut(server);
                host.data |= bit;
                if host.routed {
                    state.acked |= bit;
                }
            }
            Action::Away(server) => {
                state.went_away = true;
                state.host_mut(server).away = true;
            }
            Action::Back(server) => state.host_mut(server).away = false,
            Action::Reboot(server) => {
                let host = state.host_mut(server);
                host.away = false;
                host.running = false;
                host.rebooted = true;
                host.boot_passed = false;
                host.interrupted_check = false;
            }
            Action::BootPass(server) => {
                let newer = SERVERS.into_iter().any(|other| {
                    other != server && state.host(other).running && state.host(other).routed
                });
                let host = state.host_mut(server);
                if newer {
                    host.routed = false;
                }
                host.boot_passed = true;
                host.beside_at_boot = newer;
            }
            Action::Confirm(target) => {
                let skipped = SERVERS.into_iter().find(|s| state.host(*s).away)?;
                if state.host(target).away {
                    return None;
                }
                let holds_beside = SERVERS.into_iter().any(|server| {
                    server != skipped
                        && matches!(
                            state.record(server),
                            Some(Record::Held(_) | Record::Passing(_))
                        )
                });
                if holds_beside {
                    return None;
                }
                let moving = match state.r1.goal {
                    Goal::To(to) if state.r1.alive && skipped == Server::A && to != target => {
                        Some(to)
                    }
                    Goal::To(_) | Goal::Back => None,
                };
                let (number, point) = match (skipped, target) {
                    (Server::B, Server::A) => {
                        let passed = state.passed(Server::A)?;
                        if passed.successor != Some(Server::B) {
                            return None;
                        }
                        (passed.number.next(), state.host(Server::A).newest?)
                    }
                    (Server::A, Server::B | Server::C) => {
                        let host = state.host(target);
                        let Stamp { number, passed_on } = host.stamp?;
                        if passed_on || host.landed {
                            return None;
                        }
                        (number, host.slot?)
                    }
                    _ => return None,
                };
                let start_anyway = skipped == Server::B && target == Server::A;
                state.planned = Some(
                    if start_anyway && self.has(Mutation::StartAnywayUnrecorded) {
                        Server::B
                    } else {
                        target
                    },
                );
                state.confirmation = Some(Confirmation {
                    branch: Dlc,
                    target,
                    skipped: Skipped {
                        machine: skipped,
                        number,
                    },
                    before: Vec::new(),
                    handing_to: moving
                        .filter(|_| !self.has(Mutation::ConfirmationForgetsTheMove))
                        .map(|machine| Skipped {
                            machine,
                            number: number.next(),
                        }),
                    volumes: vec![Mount {
                        volume: target,
                        point: Some(point),
                    }],
                });
            }
            Action::R3 => self.r3(&mut state),
            Action::OtherStart(server) => {
                let held = state.held(server)?;
                let start = Start {
                    service: if self.has(Mutation::AnyService) {
                        Svc::S
                    } else {
                        Svc::T
                    },
                    by: Starter::Run {
                        number: held.number,
                        run: held.owner,
                    },
                    container: server,
                    kind: Kind::Service,
                    volumes: vec![(server, state.host(server).newest)],
                    beside: None,
                };
                admit_start(state.record(server), &start).ok()?;
                state.other_ran = true;
            }
            Action::Retire(server) => {
                let held = state.held(server)?.clone();
                if self.has(Mutation::RetireStopsOnly) {
                    let host = state.host_mut(server);
                    host.running = false;
                    host.routed = false;
                } else {
                    self.deliver(
                        &mut state,
                        server,
                        &Request::Pass(Pass {
                            number: held.number,
                            to: To::Nobody,
                            run: Run::R3,
                            volumes: Vec::new(),
                            signed: false,
                        }),
                    );
                    state.held(server).is_none().then_some(())?;
                }
                state.retired = Some(server);
            }
            Action::CancelPeerCheck(server) => {
                state.host_mut(server).interrupted_check = true;
            }
            Action::Restart(server, reached) => {
                let start = Start {
                    service: Svc::S,
                    by: Starter::Supervisor,
                    container: server,
                    kind: Kind::Service,
                    volumes: vec![(server, state.host(server).newest)],
                    beside: None,
                };
                admit_start(state.record(server), &start).ok()?;
                let host = state.host(server);
                let rebooted = host.rebooted;
                if rebooted && !host.boot_passed && !self.has(Mutation::RestartBeforeBootPass) {
                    return None;
                }
                let branch = state.held(server).map(|held| held.branch);
                let listed = rebooted
                    && SERVERS.into_iter().any(|holder| {
                        holder != server
                            && !state.host(holder).away
                            && state.held(holder).is_some_and(|held| {
                                held.branch.is_some()
                                    && Some(held.branch) != branch
                                    && held.skipped.iter().any(|skipped| skipped.machine == server)
                            })
                    });
                let ignores_holder = self.has(Mutation::RestartIgnoresPeers)
                    || (host.interrupted_check && self.has(Mutation::RememberInterruptedCheck));
                if reached && listed && !ignores_holder {
                    state.host_mut(server).held_back = true;
                    return Some(state);
                }
                let beside = SERVERS.into_iter().any(|other| {
                    other != server
                        && state.host(other).running
                        && state.host(other).routed
                        && state.held(other).map(|held| held.branch) != branch
                });
                let host = state.host(server);
                let known = !host.boot_passed || host.beside_at_boot || reached;
                if rebooted && state.host(server).routed && beside && known {
                    state.routed_beside = true;
                }
                if reached && listed {
                    state.ran_past_peer = true;
                }
                let host = state.host_mut(server);
                host.running = true;
                host.rebooted = false;
            }
            Action::Replay => {
                state.replayed = true;
                let confirmation = state.confirmation.clone()?;
                let elsewhere = SERVERS.into_iter().find(|server| {
                    *server != confirmation.target && *server != confirmation.skipped.machine
                })?;
                self.deliver(
                    &mut state,
                    elsewhere,
                    &Request::Take(Proof::Confirmation(confirmation), Run::R3),
                );
            }
        }
        Some(state)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        let mut properties = vec![
            Property::always(ONE_HOLDER, |_, state: &State| one_holder(state)),
            Property::always(FORKS_SIGNED, |_, state: &State| forks_signed(state)),
            Property::always(POINT_CARRIED, |_, state: &State| !state.started_short),
            Property::always(NOTHING_LOST, |_, state: &State| !state.lost),
            Property::always(ONE_SERVICE, |_, state: &State| !state.other_ran),
            Property::always(RETIRED_STAYS_DOWN, |_, state: &State| {
                state
                    .retired
                    .is_none_or(|server| !state.host(server).running)
            }),
            Property::always(PEERS_HOLD_BACK, |_, state: &State| !state.ran_past_peer),
            Property::always(BOOT_PASS_FIRST, |_, state: &State| !state.routed_beside),
            Property::always(DEPLOYS_WHERE_CONFIRMED, |_, state: &State| {
                !state.deployed_past
            }),
            Property::always(PROGRESS, |model: &Self, state: &State| {
                let quiet = state.confirmation.is_none()
                    && !state.beside
                    && SERVERS.into_iter().all(|s| !state.host(s).away);
                !quiet
                    || !model.at_rest(state)
                    || SERVERS
                        .into_iter()
                        .filter(|s| state.host(*s).running)
                        .count()
                        == 1
            }),
            Property::sometimes("a move lands on B and goes In", |_, state: &State| {
                let b = state.host(Server::B);
                b.running && b.routed && !state.host(Server::A).running
            }),
        ];
        properties.push(match self.scenario {
            Scenario::Move => Property::sometimes(
                "a move that failed its health check is back on A",
                |_, state: &State| {
                    state.health_failed
                        && state.host(Server::A).running
                        && state.held(Server::A).is_some_and(|held| held.number.0 > 3)
                },
            ),
            Scenario::TwoRunners => {
                Property::sometimes("the second runner moves to C", |_, state: &State| {
                    state.host(Server::C).running
                })
            }
            Scenario::Away => Property::sometimes(
                "two copies run on two branches a Confirmation made",
                |_, state: &State| {
                    SERVERS
                        .into_iter()
                        .filter(|s| state.host(*s).running)
                        .count()
                        == 2
                },
            ),
            Scenario::LateGenesis => {
                Property::sometimes("the late genesis is refused", |_, state: &State| {
                    state.genesis == 0
                        && state.promoted == 0
                        && state.host(Server::B).running
                        && !state.host(Server::C).running
                })
            }
        });
        if self.scenario == Scenario::Away {
            properties.push(Property::sometimes(
                "a returning skipped Server is retired while the new branch runs",
                |_, state: &State| {
                    state.retired.is_some()
                        && SERVERS
                            .into_iter()
                            .filter(|s| state.host(*s).running)
                            .count()
                            == 1
                },
            ));
        }
        properties
    }
}

fn passed_on(state: &State, from: Server, to: Server) -> bool {
    let mut at = from;
    for _ in SERVERS {
        match state.passed(at).and_then(|passed| passed.successor) {
            Some(next) if next == to => return true,
            Some(next) => at = next,
            None => return false,
        }
    }
    false
}

fn one_holder(state: &State) -> bool {
    let holding = |server: Server| match state.record(server)? {
        Record::Held(held) => Some((held.branch, held.number)),
        Record::Passing(passing) => Some((passing.held.branch, passing.held.number)),
        Record::Passed(_) => None,
    };
    SERVERS.into_iter().all(|left| {
        SERVERS
            .into_iter()
            .filter(|right| *right > left)
            .all(|right| holding(left).is_none() || holding(left) != holding(right))
    })
}

fn forks_signed(state: &State) -> bool {
    let running: Vec<Server> = SERVERS
        .into_iter()
        .filter(|s| state.host(*s).running)
        .collect();
    let [left, right] = running.as_slice() else {
        return running.len() <= 1;
    };
    let (Some(l), Some(r)) = (state.held(*left), state.held(*right)) else {
        return false;
    };
    let names = |held: &Held<Mesh>, other: Server| {
        held.branch.is_some() && held.skipped.iter().any(|skipped| skipped.machine == other)
    };
    l.branch != r.branch && (names(l, *right) || names(r, *left))
}

const ONE_HOLDER: &str = "M1: each number is Held on at most one Server per branch";
const RETIRED_STAYS_DOWN: &str =
    "M7: a Server a Confirmation skipped runs no copy once Retire reached it";
const ONE_SERVICE: &str =
    "M6: no other Service's Container makes the first start on Volumes a move brought";
const FORKS_SIGNED: &str =
    "M2: two copies run only on two branches a Confirmation made, the holder naming the other";
const POINT_CARRIED: &str = "M3: a number's first start holds every write before the previous stop, unless a signed version or a Confirmation names its data";
const NOTHING_LOST: &str =
    "M4: no start loses a client's acknowledged write, short of a Confirmation";
const PEERS_HOLD_BACK: &str = "M8: a Server back from a reboot that reaches a holder listing it as skipped never runs its copy";
const BOOT_PASS_FIRST: &str = "M9: a Server back from a reboot never restarts a copy that takes traffic beside another branch's copy that took traffic at its boot pass, or whose holder answered";
const DEPLOYS_WHERE_CONFIRMED: &str = "M10: a Deploy after a confirmation never starts the Service on a Server the confirmation went past";
const PROGRESS: &str = "M5: with every Server answering, the runs end with one copy running";

fn story(path: &[(State, Option<Action>)]) -> String {
    let mut story = String::new();
    let mut led_by: Option<Action> = None;
    for (n, (state, action)) in path.iter().enumerate() {
        let what = led_by.map_or_else(|| "start".to_owned(), |action| format!("{action:?}"));
        led_by = *action;
        let _ = writeln!(story, "{n:2}. {what}");
        for server in SERVERS {
            let host = state.host(server);
            let record = match &host.record {
                None => "-".to_owned(),
                Some(Record::Held(held)) => format!(
                    "Held {} {:?} by {:?} at {:?} started {} skipped {:?}",
                    held.number.0,
                    held.branch,
                    held.owner,
                    held.volumes.first().and_then(|m| m.point),
                    held.started.len(),
                    held.skipped.iter().map(|s| s.machine).collect::<Vec<_>>()
                ),
                Some(Record::Passing(passing)) => format!("Passing {}", passing.held.number.0),
                Some(Record::Passed(passed)) => format!(
                    "Passed {} {:?} to {:?}",
                    passed.number.0, passed.branch, passed.successor
                ),
            };
            let _ = writeln!(
                story,
                "    {server:?}: {record}; data={:#b} newest={:?} slot={:?}{}{}{}",
                host.data,
                host.newest,
                host.slot,
                if host.running { " running" } else { "" },
                if host.routed { " In" } else { "" },
                if host.away { " away" } else { "" },
            );
        }
    }
    story
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::{Narrated, breaks, breaks_where, check};
    use stateright::Checker;

    impl Narrated for BatonMesh {
        fn story(&self, path: &[(State, Option<Action>)]) -> String {
            story(path)
        }
    }

    fn mutated(scenario: Scenario, mutation: Mutation) -> BatonMesh {
        BatonMesh {
            scenario,
            variant: Variant::Proposed(mutation),
        }
    }

    #[test]
    fn three_servers_keep_one_holder_per_branch() {
        for scenario in [
            Scenario::Move,
            Scenario::TwoRunners,
            Scenario::Away,
            Scenario::LateGenesis,
        ] {
            let checker = check(BatonMesh {
                scenario,
                variant: Variant::Shipped,
            });
            println!("{scenario:?}: {} states", checker.unique_state_count());
            checker.assert_properties();
        }
    }

    #[test]
    fn a_take_needs_a_receipt_naming_its_server() {
        breaks(
            mutated(Scenario::TwoRunners, Mutation::TakeAnyReceipt),
            ONE_HOLDER,
        );
    }

    #[test]
    fn a_confirmation_binds_its_target() {
        breaks(
            mutated(Scenario::Away, Mutation::ConfirmationAnyTarget),
            ONE_HOLDER,
        );
    }

    #[test]
    fn a_number_has_one_successor() {
        breaks(
            mutated(Scenario::TwoRunners, Mutation::SecondSuccessor),
            ONE_HOLDER,
        );
    }

    #[test]
    fn nothing_goes_back_once_in() {
        breaks(mutated(Scenario::Move, Mutation::BackAfterIn), NOTHING_LOST);
    }

    #[test]
    fn a_server_passes_nothing_back_once_in() {
        breaks(
            mutated(Scenario::Move, Mutation::ServerBackAfterIn),
            NOTHING_LOST,
        );
    }

    #[test]
    fn every_pass_carries_the_skipped_holders() {
        breaks(mutated(Scenario::Away, Mutation::DropSkipped), FORKS_SIGNED);
    }

    #[test]
    fn retire_keeps_a_returning_skipped_server_down() {
        breaks(
            mutated(Scenario::Away, Mutation::RetireStopsOnly),
            RETIRED_STAYS_DOWN,
        );
    }

    #[test]
    fn a_confirmation_begins_its_own_branch_past_a_stale_mirror_number() {
        let path = breaks_where(
            mutated(Scenario::Away, Mutation::ConfirmationKeepsLine),
            ONE_HOLDER,
            |path| {
                path.iter().any(|(state, _)| {
                    let (Some(confirmation), Some(Record::Held(held))) =
                        (&state.confirmation, state.record(Server::A))
                    else {
                        return false;
                    };
                    confirmation.skipped.machine == Server::A
                        && confirmation.skipped.number < held.number
                })
            },
        );
        println!("{}", story(&path));
    }

    #[test]
    fn a_confirmation_starts_only_its_own_service() {
        breaks(
            mutated(Scenario::Away, Mutation::ConfirmationAnyService),
            ONE_SERVICE,
        );
    }

    #[test]
    fn a_confirmation_names_where_a_running_move_was_handing_the_copy() {
        breaks(
            mutated(Scenario::Away, Mutation::ConfirmationForgetsTheMove),
            FORKS_SIGNED,
        );
    }

    #[test]
    fn a_rebooted_server_restarts_only_after_its_boot_pass() {
        breaks(
            mutated(Scenario::Away, Mutation::RestartBeforeBootPass),
            BOOT_PASS_FIRST,
        );
    }

    #[test]
    fn a_rebooted_server_keeps_its_copy_stopped_when_a_holder_lists_it() {
        for mutation in [
            Mutation::RestartIgnoresPeers,
            Mutation::RememberInterruptedCheck,
        ] {
            breaks(mutated(Scenario::Away, mutation), PEERS_HOLD_BACK);
        }
    }

    #[test]
    fn a_deploy_after_start_anyway_starts_the_service_where_it_was_taken_back() {
        let path = breaks_where(
            mutated(Scenario::Away, Mutation::StartAnywayUnrecorded),
            DEPLOYS_WHERE_CONFIRMED,
            |path| {
                path.iter().any(|(state, _)| {
                    state.confirmation.as_ref().is_some_and(|confirmation| {
                        confirmation.target == Server::A
                            && confirmation.skipped.machine == Server::B
                    })
                })
            },
        );
        println!("{}", story(&path));
    }

    #[test]
    fn a_moved_baton_starts_only_its_own_service() {
        breaks(mutated(Scenario::Move, Mutation::AnyService), ONE_SERVICE);
    }

    #[test]
    fn no_genesis_where_the_service_was_held() {
        breaks(
            mutated(Scenario::LateGenesis, Mutation::GenesisAgain),
            FORKS_SIGNED,
        );
    }

    #[test]
    fn no_genesis_on_data_that_arrived_outside_a_hand_over() {
        breaks(
            mutated(Scenario::LateGenesis, Mutation::GenesisOnArrived),
            FORKS_SIGNED,
        );
    }
}
