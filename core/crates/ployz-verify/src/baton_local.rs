use std::fmt::Write as _;

use ployz_core::baton::{Held, Ids, Kind, Mount, Number, Pass, Record, Started, To};
use ployz_decide::baton::{
    self, Begin, PassRefused, Start, StartRefused, Starter, Steps, admit_start, begin_pass,
    end_pass,
};
use serde::{Deserialize, Serialize};
use stateright::{Model, Property};

use crate::harness::Variant;

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
enum Machine {
    B,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
enum Vol {
    V,
    W,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
enum Container {
    C1,
    C2,
    Hook,
    Restored,
}

const CONTAINERS: [Container; 4] = [
    Container::C1,
    Container::C2,
    Container::Hook,
    Container::Restored,
];

impl Container {
    const fn kind(self) -> Kind {
        match self {
            Self::C1 | Self::C2 | Self::Restored => Kind::Service,
            Self::Hook => Kind::Hook,
        }
    }

    const fn index(self) -> usize {
        self as usize
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
enum Run {
    R1,
    R2,
}

type Point = u8;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
enum Local {}

impl Ids for Local {
    type Service = ();
    type Machine = Machine;
    type Volume = Vol;
    type Point = Point;
    type Container = Container;
    type Run = Run;
    type Branch = ();
}

const MAX_NUMBER: u64 = 3;
const MAX_PASSES: u8 = 2;
const MAX_STARTS: u8 = 2;
const MAX_WRITES: u8 = 2;

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Docker {
    Exited,
    Running,
    Stopping,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Box {
    docker: Docker,
    policy: bool,
    died: bool,
    refused: bool,
}

impl Box {
    const fn runs(self) -> bool {
        matches!(self.docker, Docker::Running | Docker::Stopping)
    }
}

#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
struct Progress {
    stopped: bool,
    listed: bool,
    fixed: bool,
    kept: bool,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Vols {
    Same,
    Wider,
    Disjoint,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Restore {
    of: Container,
    vols: Vols,
    passed_over: bool,
    adopted: bool,
    unchecked: bool,
    judged: bool,
    deployed: bool,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct Reading {
    record: Record<Local>,
    keeps: bool,
    answered: bool,
    heard: bool,
}

enum Read {
    Skip,
    Keep,
    Ask(Record<Local>, bool),
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct State {
    record: Record<Local>,
    inflight: Option<std::boxed::Box<Reading>>,
    pass: Option<Progress>,
    boxes: [Box; 4],
    restore: Option<Restore>,
    stopped_named_restore: bool,
    misadopted: bool,
    held_back: bool,
    accepted_passed_over: bool,
    kept_mismatched: bool,
    kept_passed_over: bool,
    data: u8,
    newest: Option<Point>,
    readonly: bool,
    passes: u8,
    starts: u8,
    died: bool,
    crashed: bool,
    started_unnamed: bool,
    stale_started: bool,
    stray: bool,
    seen: Seen,
}

#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
struct Seen {
    answered: bool,
    stale_refused: bool,
    started_since_refused: bool,
    supervisor_refused: bool,
    supervisor_started: bool,
    finished_at_start: bool,
    retried: bool,
    may_run: bool,
    stray_stopped: bool,
    kept_unanswered: bool,
    repassed_at_start: bool,
}

impl State {
    fn b(&self, container: Container) -> Box {
        *self.boxes.get(container.index()).expect("a Container slot")
    }

    fn b_mut(&mut self, container: Container) -> &mut Box {
        self.boxes
            .get_mut(container.index())
            .expect("a Container slot")
    }

    fn running(&self) -> usize {
        self.boxes.iter().filter(|b| b.runs()).count()
    }

    fn beside(&self, me: Container) -> Option<Container> {
        CONTAINERS
            .into_iter()
            .find(|other| *other != me && self.b(*other).runs())
    }

    fn volumes(&self, container: Container) -> Vec<Vol> {
        match self.restore {
            Some(restore) if container == Container::Restored => match restore.vols {
                Vols::Same => vec![Vol::V],
                Vols::Wider => vec![Vol::V, Vol::W],
                Vols::Disjoint => vec![Vol::W],
            },
            _ => vec![Vol::V],
        }
    }

    fn present(&self, container: Container) -> bool {
        match self.restore {
            None => container != Container::Restored,
            Some(restore) => container != restore.of,
        }
    }

    fn named(&self, container: Container) -> bool {
        self.record
            .held()
            .is_some_and(|held| held.names(&container))
    }

    fn newest_here(&self) -> Option<Point> {
        self.newest.map(|newest| newest.max(self.data))
    }

    fn docker_start(&mut self, container: Container) {
        if !self.named(container) {
            self.started_unnamed = true;
        }
        let b = self.b_mut(container);
        b.docker = Docker::Running;
        b.died = false;
        b.refused = false;
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Action {
    Pass {
        run: Run,
        number: u64,
        to_b: bool,
    },
    Stop,
    List,
    Fix,
    End,
    StopTimeout,
    Start {
        run: Run,
        number: u64,
        container: Container,
    },
    Write,
    Touch,
    Exit(Container),
    Die(Container),
    HookDone,
    DockerRestart(Container),
    Supervise(Container),
    Retry(Container),
    Crash {
        reboot: bool,
        refused: bool,
        answered: bool,
    },
    Restore {
        of: Container,
        vols: Vols,
        passed_over: bool,
    },
    Adopt,
    StrayCheck {
        answered: bool,
    },
    StrayWrite,
    Reconcile {
        answered: bool,
    },
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Mutation {
    SupervisorAny,
    RecordAfterStart,
    PointBeforeList,
    ReuseAfterStart,
    NoStopBound,
    PolicyOn,
    OwnerUnchecked,
    NoBeside,
    AdoptKeepsRecord,
    StrayBeforeAdopt,
    AdoptAnyCopy,
    BootBeforeAdopt,
    AcceptUnasked,
    AcceptAnyVolumes,
    JudgeByOverlap,
    JudgeLate,
    StopOnRenamed,
    KeepWrittenPoint,
    NoRepassAtStart,
}

#[derive(Clone, Copy, Debug)]
struct BatonLocal {
    variant: Variant<Mutation>,
    stuck: bool,
}

impl BatonLocal {
    fn adopt(self, state: &mut State) {
        let Some(restore) = state.restore.as_mut() else {
            return;
        };
        if !self.has(Mutation::AdoptKeepsRecord) {
            restore.adopted = true;
        }
    }

    fn stray_check(self, state: &mut State, answered: bool) {
        let Some(restore) = state.restore.as_mut() else {
            return;
        };
        restore.unchecked = false;
        let heard = !restore.judged && answered;
        if !self.has(Mutation::StrayBeforeAdopt) {
            self.adopt(state);
        }
        let read = if self.has(Mutation::JudgeLate) {
            Read::Keep
        } else {
            self.judge_read(state)
        };
        if self.has(Mutation::StrayBeforeAdopt) {
            self.adopt(state);
        }
        let verdict = match read {
            Read::Skip => None,
            Read::Keep => Some(true),
            Read::Ask(record, keeps) => {
                state.inflight = Some(std::boxed::Box::new(Reading {
                    record,
                    keeps,
                    answered,
                    heard,
                }));
                return;
            }
        };
        self.stray_finish(state, verdict, heard);
    }

    fn stray_write(self, state: &mut State) {
        let Some(reading) = state.inflight.take() else {
            return;
        };
        let verdict = self.judge_write(state, &reading.record, reading.keeps, reading.answered);
        self.stray_finish(state, Some(verdict), reading.heard);
    }

    fn stray_finish(self, state: &mut State, verdict: Option<bool>, heard: bool) {
        if state.b(Container::Restored).docker == Docker::Running {
            match verdict {
                Some(true) => {}
                Some(false) => self.stop_restored(state, Docker::Stopping, false),
                None => {
                    if Self::strays(state).contains(&Container::Restored) {
                        self.stop_restored(state, Docker::Stopping, true);
                    }
                }
            }
        }
        Self::checked(state, heard);
    }

    fn strays(state: &State) -> Vec<Container> {
        let held: Vec<&Held<Local>> = state.record.held().into_iter().collect();
        CONTAINERS
            .into_iter()
            .filter(|c| state.b(*c).runs())
            .filter(|c| {
                let volumes = state.volumes(*c);
                let naming: Vec<&Held<Local>> = held
                    .iter()
                    .copied()
                    .filter(|held| {
                        held.volumes
                            .iter()
                            .any(|mount| volumes.contains(&mount.volume))
                    })
                    .collect();
                !naming.is_empty() && baton::strays(naming, &[(*c, volumes)]).contains(c)
            })
            .collect()
    }

    fn judge(self, state: &mut State, answered: bool) -> Option<bool> {
        match self.judge_read(state) {
            Read::Skip => None,
            Read::Keep => Some(true),
            Read::Ask(record, keeps) => Some(self.judge_write(state, &record, keeps, answered)),
        }
    }

    fn judge_read(self, state: &mut State) -> Read {
        let Some(restore) = state.restore else {
            return Read::Skip;
        };
        if !restore.adopted || restore.judged {
            return Read::Skip;
        }
        let of = restore.of;
        if state.named(Container::Restored) && !self.has(Mutation::StopOnRenamed) {
            if let Some(restore) = state.restore.as_mut() {
                restore.judged = true;
            }
            return Read::Keep;
        }
        let mounted = state.volumes(Container::Restored);
        let found = if self.has(Mutation::AdoptAnyCopy) {
            state.record.held().is_some()
        } else if self.has(Mutation::JudgeByOverlap) {
            state.record.held().is_some_and(|held| {
                held.volumes
                    .iter()
                    .any(|mount| mounted.contains(&mount.volume))
            })
        } else {
            state.named(of)
        };
        if !found {
            if let Some(restore) = state.restore.as_mut() {
                restore.judged = true;
            }
            return Read::Skip;
        }
        let keeps = baton::keeps_restored(&state.record, &of, &mounted)
            || self.has(Mutation::AcceptAnyVolumes)
            || self.has(Mutation::AdoptAnyCopy);
        Read::Ask(state.record.clone(), keeps)
    }

    fn judge_write(
        self,
        state: &mut State,
        read: &Record<Local>,
        keeps: bool,
        answered: bool,
    ) -> bool {
        let Some(restore) = state.restore.as_mut() else {
            return false;
        };
        restore.judged = true;
        let (of, passed_over) = (restore.of, restore.passed_over);
        if !keeps {
            return false;
        }
        if answered && passed_over && !self.has(Mutation::AcceptUnasked) {
            state.held_back = true;
            return false;
        }
        if state.record != *read {
            return state.named(Container::Restored) && !self.has(Mutation::StopOnRenamed);
        }
        state.accepted_passed_over |= answered && passed_over;
        state.seen.kept_unanswered |= !answered;
        let named_before = state.named(of);
        if self.has(Mutation::AdoptAnyCopy) {
            if let Some(held) = state.record.held().cloned() {
                let mut held = held;
                for started in &mut held.started {
                    if started.kind == Kind::Service {
                        started.container = Container::Restored;
                    }
                }
                state.record = Record::Held(held);
            }
        } else if let Some(record) = baton::restored(&state.record, &of, &Container::Restored) {
            state.record = record;
        }
        state.misadopted |= !named_before && state.named(Container::Restored);
        true
    }

    fn checked(state: &mut State, heard: bool) {
        let Some(restore) = state.restore else {
            return;
        };
        if !restore.deployed
            && state.b(Container::Restored).docker == Docker::Running
            && (state.named(restore.of) || state.named(Container::Restored))
        {
            state.kept_mismatched |= restore.vols != Vols::Same;
            state.kept_passed_over |= heard && restore.passed_over;
        }
    }

    fn stop_restored(self, state: &mut State, to: Docker, as_stray: bool) {
        let restore = state.restore.expect("a restore");
        let named = state.named(restore.of);
        let running = state.b(Container::Restored).docker == Docker::Running;
        let as_stray = as_stray && running;
        state.stopped_named_restore |= (as_stray && named
            || running && state.named(Container::Restored))
            && restore.vols == Vols::Same
            && !restore.passed_over;
        state.seen.stray_stopped |= as_stray && !named && !state.named(Container::Restored);
        let b = state.b_mut(Container::Restored);
        b.policy = false;
        b.docker = to;
    }

    fn reconcile(self, state: &mut State, refused: bool, answered: bool) {
        if Self::passing(state).is_some() {
            let stopped = state.running() == 0;
            let Some(passing) = Self::passing(state).cloned() else {
                return;
            };
            Self::end(state, &baton::failed_steps(&passing, stopped));
            state.seen.finished_at_start = true;
        }
        if !self.has(Mutation::BootBeforeAdopt) {
            self.adopt(state);
        }
        let unjudged = state.restore.is_some_and(|restore| !restore.judged);
        if self.judge(state, answered) == Some(false) && state.b(Container::Restored).runs() {
            self.stop_restored(state, Docker::Exited, false);
        }
        if self.has(Mutation::BootBeforeAdopt) {
            self.adopt(state);
        }
        for stray in Self::strays(state) {
            if stray == Container::Restored {
                self.stop_restored(state, Docker::Exited, true);
                continue;
            }
            let b = state.b_mut(stray);
            b.policy = false;
            if !(self.stuck && stray == Container::C1) {
                b.docker = Docker::Exited;
            }
        }
        if let Some(named) = state
            .record
            .held()
            .and_then(Held::service_container)
            .copied()
            && !state.b(named).runs()
            && state.present(named)
        {
            if refused {
                state.b_mut(named).refused = true;
            } else {
                self.supervise(state, named);
            }
        }
        Self::checked(state, unjudged && answered);
    }

    fn has(self, mutation: Mutation) -> bool {
        self.variant.proposal() == Some(mutation)
    }

    fn policy(self) -> bool {
        baton::docker_restarts(!self.has(Mutation::PolicyOn))
    }

    fn passing(state: &State) -> Option<&ployz_core::baton::Passing<Local>> {
        match &state.record {
            Record::Passing(passing) => Some(passing),
            Record::Held(_) | Record::Passed(_) => None,
        }
    }

    fn gate(self, state: &State, by: Starter<Local>, container: Container) -> Start<Local> {
        Start {
            by,
            service: (),
            container,
            kind: container.kind(),
            volumes: state
                .volumes(container)
                .into_iter()
                .map(|volume| {
                    (
                        volume,
                        (volume == Vol::V).then(|| state.newest_here()).flatten(),
                    )
                })
                .collect(),
            beside: state
                .beside(container)
                .filter(|_| !self.has(Mutation::NoBeside)),
        }
    }

    fn start(self, state: &mut State, admitted: Held<Local>, container: Container) {
        state.readonly = false;
        if self.has(Mutation::RecordAfterStart) {
            state.docker_start(container);
            state.record = Record::Held(admitted);
        } else {
            state.record = Record::Held(admitted);
            state.docker_start(container);
        }
        if self.has(Mutation::PolicyOn) {
            state.b_mut(container).policy = true;
        }
    }

    fn end(state: &mut State, steps: &Steps<Local>) {
        if let Some(passing) = Self::passing(state).cloned() {
            state.record = end_pass(&passing, steps);
        }
        state.pass = None;
        state.stray = false;
    }

    fn repass_written(self, state: &mut State, run: Run, number: Number) -> bool {
        let Some(held) = state.record.held().cloned() else {
            return false;
        };
        let written: Vec<Vol> = held
            .volumes
            .iter()
            .filter(|mount| mount.point.is_some_and(|point| point != state.data))
            .map(|mount| mount.volume)
            .collect();
        if held.owner != run
            || held.number != number
            || !baton::point_written_before_start(&held, &written)
            || state.running() > 0
        {
            return false;
        }
        let pass = Pass {
            signed: false,
            number: held.number,
            to: To::Itself,
            run,
            volumes: held
                .volumes
                .iter()
                .map(|mount| Mount {
                    volume: mount.volume,
                    point: None,
                })
                .collect(),
        };
        let Ok(Begin::Passing(passing)) = begin_pass(Some(&state.record), &pass) else {
            return false;
        };
        state.record = Record::Passing(passing);
        state.newest = Some(state.data);
        Self::end(
            state,
            &Steps::Done {
                newest: vec![(Vol::V, state.data)],
            },
        );
        true
    }

    fn supervise(self, state: &mut State, container: Container) {
        state.b_mut(container).died = false;
        if state.held_back || state.restore.is_some_and(|restore| restore.passed_over) {
            state.seen.supervisor_refused = true;
            return;
        }
        if self.has(Mutation::SupervisorAny) && container.kind() == Kind::Service {
            state.docker_start(container);
            state.seen.supervisor_started = true;
            return;
        }
        let start = self.gate(state, Starter::Supervisor, container);
        match admit_start(Some(&state.record), &start) {
            Ok(admitted) => {
                self.start(state, admitted, container);
                state.seen.supervisor_started = true;
            }
            Err(_) => state.seen.supervisor_refused = true,
        }
    }

    fn at_rest(self, state: &State) -> bool {
        let mut actions = Vec::new();
        self.actions(state, &mut actions);
        actions.is_empty()
    }
}

impl Model for BatonLocal {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        let boxed = |docker| Box {
            docker,
            policy: self.policy(),
            died: false,
            refused: false,
        };
        vec![State {
            record: Record::Held(Held {
                never_started: false,
                number: Number::FIRST,
                branch: None,
                owner: Run::R1,
                volumes: vec![Mount {
                    volume: Vol::V,
                    point: None,
                }],
                started: vec![Started {
                    container: Container::C1,
                    kind: Kind::Service,
                }],
                skipped: Vec::new(),
                fault: None,
                served: true,
                service: Some(()),
                moved: false,
            }),
            pass: None,
            boxes: [
                boxed(Docker::Running),
                boxed(Docker::Exited),
                boxed(Docker::Exited),
                boxed(Docker::Exited),
            ],
            restore: None,
            inflight: None,
            stopped_named_restore: false,
            misadopted: false,
            held_back: false,
            accepted_passed_over: false,
            kept_mismatched: false,
            kept_passed_over: false,
            data: 0,
            newest: None,
            readonly: false,
            passes: 0,
            starts: 0,
            died: false,
            crashed: false,
            started_unnamed: false,
            stale_started: false,
            stray: false,
            seen: Seen::default(),
        }]
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        if let Some(steps) = state.pass {
            if Self::passing(state).is_some() {
                if !steps.stopped {
                    actions.push(Action::Stop);
                } else {
                    if !steps.listed && state.running() == 0 {
                        actions.push(Action::List);
                    }
                    if !steps.fixed && (steps.listed || self.has(Mutation::PointBeforeList)) {
                        actions.push(Action::Fix);
                    }
                    if steps.listed && steps.fixed {
                        actions.push(Action::End);
                    }
                    if !steps.listed && state.running() > 0 && !self.has(Mutation::NoStopBound) {
                        actions.push(Action::StopTimeout);
                    }
                }
            }
        } else if !matches!(state.record, Record::Passing(_)) {
            for run in [Run::R1, Run::R2] {
                for number in 1..=MAX_NUMBER {
                    if state.passes < MAX_PASSES {
                        for to_b in [false, true] {
                            actions.push(Action::Pass { run, number, to_b });
                        }
                    }
                    if state.starts < MAX_STARTS {
                        for container in CONTAINERS {
                            if state.b(container).docker == Docker::Exited
                                && state.present(container)
                            {
                                actions.push(Action::Start {
                                    run,
                                    number,
                                    container,
                                });
                            }
                        }
                    }
                }
            }
            for container in CONTAINERS {
                if state.b(container).died && state.present(container) {
                    actions.push(Action::Supervise(container));
                }
            }
            if state.restore.is_none() {
                for of in [Container::C1, Container::C2] {
                    for vols in [Vols::Same, Vols::Wider, Vols::Disjoint] {
                        for passed_over in [false, true] {
                            actions.push(Action::Restore {
                                of,
                                vols,
                                passed_over,
                            });
                        }
                    }
                }
            }
        }
        if state.data < MAX_WRITES && !state.readonly && state.running() > 0 {
            actions.push(Action::Write);
        }
        if state.data < MAX_WRITES
            && state.crashed
            && !state.stray
            && !state.readonly
            && state.pass.is_none()
            && state.running() == 0
        {
            actions.push(Action::Touch);
        }
        for container in CONTAINERS {
            let b = state.b(container);
            if b.docker == Docker::Stopping && !(self.stuck && container == Container::C1) {
                actions.push(Action::Exit(container));
            }
            if b.docker == Docker::Running && container.kind() == Kind::Service && !state.died {
                actions.push(Action::Die(container));
            }
            if b.docker == Docker::Exited && b.died && b.policy && state.present(container) {
                actions.push(Action::DockerRestart(container));
            }
            if b.refused {
                actions.push(Action::Retry(container));
            }
        }
        if state.b(Container::Hook).docker == Docker::Running {
            actions.push(Action::HookDone);
        }
        if let Some(restore) = state.restore {
            if !restore.adopted {
                actions.push(Action::Adopt);
            }
            if restore.unchecked && state.inflight.is_none() {
                for answered in [false, true] {
                    actions.push(Action::StrayCheck { answered });
                }
            }
            if state.inflight.is_some() {
                actions.push(Action::StrayWrite);
            }
            if state.inflight.is_some() && state.pass.is_none() {
                for answered in [false, true] {
                    actions.push(Action::Reconcile { answered });
                }
            }
        }
        if !state.crashed {
            for reboot in [false, true] {
                for refused in [false, true] {
                    for answered in [true, false] {
                        if answered || state.restore.is_some() {
                            actions.push(Action::Crash {
                                reboot,
                                refused,
                                answered,
                            });
                        }
                    }
                }
            }
        }
    }

    fn next_state(&self, last: &State, action: Action) -> Option<State> {
        let mut state = last.clone();
        match action {
            Action::Pass { run, number, to_b } => {
                state.passes += 1;
                if to_b
                    && state.record.held().is_some_and(|held| {
                        held.volumes
                            .iter()
                            .any(|mount| mount.point.is_some_and(|point| point != state.data))
                    })
                {
                    return Some(state);
                }
                let pass = Pass {
                    signed: to_b,
                    number: Number(number),
                    to: if to_b {
                        To::Machine(Machine::B)
                    } else {
                        To::Itself
                    },
                    run,
                    volumes: vec![Mount {
                        volume: if to_b { Vol::W } else { Vol::V },
                        point: None,
                    }],
                };
                match begin_pass(Some(&state.record), &pass) {
                    Ok(Begin::Passing(passing)) => {
                        state.record = Record::Passing(passing);
                        state.pass = Some(Progress::default());
                    }
                    Err(PassRefused::StartedSince) if self.has(Mutation::ReuseAfterStart) => {
                        let held = state.record.held().cloned()?;
                        state.record = Record::Passing(ployz_core::baton::Passing { held, pass });
                        state.pass = Some(Progress::default());
                    }
                    Ok(Begin::Answer(_)) => state.seen.answered = true,
                    Err(PassRefused::StartedSince) => state.seen.started_since_refused = true,
                    Err(_) => {}
                }
            }
            Action::Stop => {
                state.pass.as_mut()?.stopped = true;
                for b in &mut state.boxes {
                    b.policy = false;
                    if b.docker == Docker::Running {
                        b.docker = Docker::Stopping;
                    }
                }
            }
            Action::List => {
                state.pass.as_mut()?.listed = true;
            }
            Action::Fix => {
                let passing = Self::passing(&state)?.clone();
                if baton::leaving(&passing).contains(&Vol::V) {
                    state.readonly = true;
                }
                let mut written: Vec<Vol> = passing
                    .held
                    .volumes
                    .iter()
                    .filter(|mount| mount.point.is_some_and(|point| point != state.data))
                    .map(|mount| mount.volume)
                    .collect();
                if self.has(Mutation::KeepWrittenPoint) {
                    written.clear();
                }
                let kept = passing
                    .held
                    .volumes
                    .iter()
                    .all(|mount| baton::kept_point(&passing.held, mount, &written).is_some());
                if baton::fixes_point(&passing) && !kept {
                    state.newest = Some(state.data);
                }
                let progress = state.pass.as_mut()?;
                progress.fixed = true;
                progress.kept = kept;
            }
            Action::End => {
                let newest = match (state.pass?.kept, Self::passing(&state)) {
                    (true, Some(passing)) => passing
                        .held
                        .volumes
                        .iter()
                        .filter_map(|mount| mount.point.map(|point| (mount.volume, point)))
                        .collect(),
                    _ => state
                        .newest
                        .map(|point| (Vol::V, point))
                        .into_iter()
                        .collect(),
                };
                Self::end(&mut state, &Steps::Done { newest });
            }
            Action::StopTimeout => {
                Self::end(&mut state, &Steps::Failed { stopped: false });
                state.seen.may_run = true;
            }
            Action::Start {
                run,
                number,
                container,
            } => {
                state.starts += 1;
                let stale = state.record.held().is_some_and(|held| {
                    held.owner == run
                        && held.number == Number(number)
                        && held
                            .volumes
                            .iter()
                            .any(|mount| mount.point.is_some_and(|point| point != state.data))
                        && held.started.is_empty()
                });
                let number = if !self.has(Mutation::NoRepassAtStart)
                    && self.repass_written(&mut state, run, Number(number))
                {
                    state.record.held().map_or(number, |held| held.number.0)
                } else {
                    number
                };
                let owner = state.record.held().map(|held| held.owner);
                let as_run = match owner {
                    Some(owner) if self.has(Mutation::OwnerUnchecked) => owner,
                    Some(_) | None => run,
                };
                let start = self.gate(
                    &state,
                    Starter::Run {
                        number: Number(number),
                        run: as_run,
                    },
                    container,
                );
                match admit_start(Some(&state.record), &start) {
                    Ok(admitted) => {
                        if owner != Some(run) {
                            state.stale_started = true;
                        }
                        state.seen.repassed_at_start |= stale;
                        self.start(&mut state, admitted, container);
                        if let Some(restore) = state.restore.as_mut() {
                            restore.deployed |= container == Container::Restored;
                        }
                    }
                    Err(StartRefused::Owner { .. } | StartRefused::Number { .. }) => {
                        state.seen.stale_refused = true;
                    }
                    Err(_) => {}
                }
            }
            Action::Write => state.data += 1,
            Action::Touch => {
                state.data += 1;
                state.stray = true;
            }
            Action::Exit(container) => state.b_mut(container).docker = Docker::Exited,
            Action::Die(container) => {
                state.died = true;
                let b = state.b_mut(container);
                b.docker = Docker::Exited;
                b.died = true;
            }
            Action::HookDone => state.b_mut(Container::Hook).docker = Docker::Exited,
            Action::DockerRestart(container) => state.docker_start(container),
            Action::Supervise(container) => self.supervise(&mut state, container),
            Action::Retry(container) => {
                state.b_mut(container).refused = false;
                self.supervise(&mut state, container);
                state.seen.retried |= state.b(container).runs();
            }
            Action::Restore {
                of,
                vols,
                passed_over,
            } => {
                let was = state.b(of);
                state.restore = Some(Restore {
                    of,
                    vols,
                    passed_over,
                    adopted: false,
                    unchecked: was.runs(),
                    judged: false,
                    deployed: false,
                });
                *state.b_mut(of) = Box {
                    docker: Docker::Exited,
                    policy: false,
                    died: false,
                    refused: false,
                };
                *state.b_mut(Container::Restored) = Box {
                    docker: if was.runs() {
                        Docker::Running
                    } else {
                        Docker::Exited
                    },
                    died: false,
                    refused: false,
                    ..was
                };
            }
            Action::Adopt => self.adopt(&mut state),
            Action::StrayCheck { answered } => self.stray_check(&mut state, answered),
            Action::StrayWrite => self.stray_write(&mut state),
            Action::Reconcile { answered } => self.reconcile(&mut state, false, answered),
            Action::Crash {
                reboot,
                refused,
                answered,
            } => {
                state.crashed = true;
                state.pass = None;
                state.inflight = None;
                if reboot {
                    for b in &mut state.boxes {
                        b.docker = Docker::Exited;
                        b.died = false;
                    }
                    for container in CONTAINERS {
                        if state.b(container).policy && state.present(container) {
                            state.docker_start(container);
                        }
                    }
                }
                self.reconcile(&mut state, refused, answered);
            }
        }
        Some(state)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::always(ONE_RUNS, |_, state: &State| state.running() <= 1),
            Property::always(NAMED_FIRST, |_, state: &State| !state.started_unnamed),
            Property::always(POINT_HOLDS, |_, state: &State| {
                state.stray || point_holds(state)
            }),
            Property::always(PASSING_ENDS, |model: &Self, state: &State| {
                !matches!(state.record, Record::Passing(_)) || !model.at_rest(state)
            }),
            Property::always(STALE_STARTS_NOTHING, |_, state: &State| {
                !state.stale_started
            }),
            Property::always(RESTORED_KEEPS_RUNNING, |_, state: &State| {
                !state.stopped_named_restore
            }),
            Property::always(RESTORED_ONLY_IN_PLACE, |_, state: &State| !state.misadopted),
            Property::always(RESTORED_ON_ITS_VOLUMES, |_, state: &State| {
                !state.kept_mismatched
                    && !(state.named(Container::Restored)
                        && state
                            .restore
                            .is_some_and(|restore| restore.vols != Vols::Same))
            }),
            Property::always(RESTORED_NOT_PASSED_OVER, |_, state: &State| {
                !state.accepted_passed_over && !state.kept_passed_over
            }),
            Property::sometimes(
                "a restored copy of the named Container runs, named",
                |_, state: &State| {
                    state.named(Container::Restored) && state.b(Container::Restored).runs()
                },
            ),
            Property::sometimes(
                "a restored copy a peer says a newer line went past is held back",
                |_, state: &State| state.held_back,
            ),
            Property::sometimes(
                "a restored copy no peer answered for keeps running, named",
                |_, state: &State| {
                    state.seen.kept_unanswered
                        && state.named(Container::Restored)
                        && state.b(Container::Restored).runs()
                },
            ),
            Property::sometimes(
                "a restored copy on other Volumes than its record's is stopped",
                |_, state: &State| {
                    state.restore.is_some_and(|restore| {
                        restore.vols == Vols::Disjoint
                            && restore.judged
                            && !restore.unchecked
                            && state.named(restore.of)
                    }) && !state.b(Container::Restored).runs()
                },
            ),
            Property::sometimes(
                "a restored copy the record didn't name is stopped",
                |_, state: &State| state.seen.stray_stopped,
            ),
            Property::sometimes(
                "a pass to itself ends Held with its point",
                |_, state: &State| {
                    state.record.held().is_some_and(|held| {
                        held.number > Number::FIRST
                            && held.volumes.iter().all(|mount| mount.point.is_some())
                    })
                },
            ),
            Property::sometimes(
                "a pass to B ends Passed with a receipt",
                |_, state: &State| matches!(&state.record, Record::Passed(passed) if passed.receipt().is_some()),
            ),
            Property::sometimes("a resent pass is answered from disk", |_, state: &State| {
                state.seen.answered
            }),
            Property::sometimes("a stale run's start is refused", |_, state: &State| {
                state.seen.stale_refused
            }),
            Property::sometimes(
                "a pass to B after a start under its number is refused",
                |_, state: &State| state.seen.started_since_refused,
            ),
            Property::sometimes(
                "the supervisor's restart of a Container the record doesn't name is refused",
                |_, state: &State| state.seen.supervisor_refused,
            ),
            Property::sometimes(
                "the supervisor restarts the named Container",
                |_, state: &State| state.seen.supervisor_started,
            ),
            Property::sometimes("daemon start finishes a Passing", |_, state: &State| {
                state.seen.finished_at_start
            }),
            Property::sometimes(
                "the supervisor starts a Container storage refused once storage is back",
                |_, state: &State| state.seen.retried,
            ),
            Property::sometimes(REPASSED, |_, state: &State| state.seen.repassed_at_start),
        ]
    }
}

fn point_holds(state: &State) -> bool {
    match &state.record {
        Record::Held(held) => {
            !held.started.is_empty()
                || held
                    .volumes
                    .iter()
                    .all(|mount| mount.point.is_none_or(|point| point == state.data))
        }
        Record::Passed(passed) => passed
            .volumes
            .iter()
            .all(|mount| mount.point.is_none_or(|point| point == state.data)),
        Record::Passing(_) => true,
    }
}

const ONE_RUNS: &str = "L1: at most one Container of the Service runs on the Volume";
const NAMED_FIRST: &str = "L2: Docker starts no Container a Held record doesn't name first";
const POINT_HOLDS: &str = "L3: every write before a pass's stop is in its point";
const PASSING_ENDS: &str = "L4: Passing always ends";
const REPASSED: &str =
    "the run that holds the number passes again before it starts on data written while nothing ran";
const STALE_STARTS_NOTHING: &str = "L5: a stale run starts no copy another run owns";
const RESTORED_KEEPS_RUNNING: &str = "L6: a restore that brings back the copy the Held record names never has it stopped as a stray or once the record names it";
const RESTORED_ON_ITS_VOLUMES: &str =
    "L8: a restored copy keeps running only on exactly the Volumes its record holds";
const RESTORED_NOT_PASSED_OVER: &str =
    "L9: a restored copy keeps running only while no peer says a newer line went past this Server";
const RESTORED_ONLY_IN_PLACE: &str =
    "L7: a record names a restored copy only in place of the Container it named before the restore";

fn story(path: &[(State, Option<Action>)]) -> String {
    let mut story = String::new();
    let mut led_by: Option<Action> = None;
    for (n, (state, action)) in path.iter().enumerate() {
        let what = led_by.map_or_else(|| "start".to_owned(), |action| format!("{action:?}"));
        led_by = *action;
        let record = match &state.record {
            Record::Held(held) => format!(
                "Held {} by {:?} points {:?} started {:?} fault {:?}",
                held.number.0,
                held.owner,
                held.volumes.iter().map(|m| m.point).collect::<Vec<_>>(),
                held.started.iter().map(|s| s.container).collect::<Vec<_>>(),
                held.fault
            ),
            Record::Passing(passing) => format!(
                "Passing {} to {:?} by {:?}",
                passing.held.number.0, passing.pass.to, passing.pass.run
            ),
            Record::Passed(passed) => format!(
                "Passed {} to {:?} at {:?}",
                passed.number.0,
                passed.successor,
                passed.volumes.iter().map(|m| m.point).collect::<Vec<_>>()
            ),
        };
        let boxes = CONTAINERS
            .iter()
            .map(|c| {
                let b = state.b(*c);
                format!(
                    "{c:?}={:?}{}",
                    b.docker,
                    if b.policy { "+policy" } else { "" }
                )
            })
            .collect::<Vec<_>>()
            .join(" ");
        let _ = writeln!(
            story,
            "{n:2}. {what}\n    {record}\n    {boxes} data={} newest={:?} readonly={}",
            state.data, state.newest, state.readonly
        );
    }
    story
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::{Narrated, breaks, check};
    use stateright::Checker;

    impl Narrated for BatonLocal {
        fn story(&self, path: &[(State, Option<Action>)]) -> String {
            story(path)
        }
    }

    fn shipped(stuck: bool) -> BatonLocal {
        BatonLocal {
            variant: Variant::Shipped,
            stuck,
        }
    }

    fn mutated(mutation: Mutation, stuck: bool) -> BatonLocal {
        BatonLocal {
            variant: Variant::Proposed(mutation),
            stuck,
        }
    }

    #[test]
    fn one_server_keeps_one_copy_and_its_point() {
        let checker = check(shipped(false));
        println!("as shipped: {} states", checker.unique_state_count());
        checker.assert_properties();
        let stuck = check(shipped(true));
        println!("with C1 stuck: {} states", stuck.unique_state_count());
        for property in [
            ONE_RUNS,
            NAMED_FIRST,
            POINT_HOLDS,
            PASSING_ENDS,
            STALE_STARTS_NOTHING,
            RESTORED_KEEPS_RUNNING,
            RESTORED_ONLY_IN_PLACE,
            RESTORED_ON_ITS_VOLUMES,
            RESTORED_NOT_PASSED_OVER,
        ] {
            assert!(
                stuck.discovery(property).is_none(),
                "{property} breaks with C1 stuck"
            );
        }
    }

    #[test]
    fn the_supervisor_restarts_only_the_named_container() {
        breaks(mutated(Mutation::SupervisorAny, false), NAMED_FIRST);
    }

    #[test]
    fn the_gate_names_the_container_before_docker_starts_it() {
        breaks(mutated(Mutation::RecordAfterStart, false), NAMED_FIRST);
    }

    #[test]
    fn the_pass_fixes_its_point_after_the_list() {
        breaks(mutated(Mutation::PointBeforeList, false), POINT_HOLDS);
    }

    #[test]
    fn a_pass_to_another_server_reuses_a_point_only_if_nothing_started() {
        breaks(mutated(Mutation::ReuseAfterStart, false), POINT_HOLDS);
    }

    #[test]
    fn the_pass_bounds_its_stops() {
        breaks(mutated(Mutation::NoStopBound, true), PASSING_ENDS);
    }

    #[test]
    fn docker_starts_no_governed_container() {
        breaks(mutated(Mutation::PolicyOn, false), NAMED_FIRST);
    }

    #[test]
    fn the_gate_starts_nothing_beside_a_running_container() {
        breaks(mutated(Mutation::NoBeside, false), ONE_RUNS);
    }

    #[test]
    fn a_restored_copy_is_judged_against_the_record_naming_the_copy_it_replaced() {
        breaks(
            mutated(Mutation::JudgeByOverlap, false),
            RESTORED_ON_ITS_VOLUMES,
        );
    }

    #[test]
    fn a_restored_copy_is_judged_before_its_start_check_lets_it_run() {
        breaks(
            mutated(Mutation::JudgeLate, false),
            RESTORED_NOT_PASSED_OVER,
        );
    }

    #[test]
    fn a_second_judgment_keeps_a_restored_copy_the_first_named() {
        breaks(
            mutated(Mutation::StopOnRenamed, false),
            RESTORED_KEEPS_RUNNING,
        );
    }

    #[test]
    fn a_restore_carries_the_record_to_the_restored_copy() {
        breaks(
            mutated(Mutation::AdoptKeepsRecord, false),
            RESTORED_KEEPS_RUNNING,
        );
    }

    #[test]
    fn the_stray_check_adopts_a_restored_copy_before_it_judges() {
        breaks(
            mutated(Mutation::StrayBeforeAdopt, false),
            RESTORED_KEEPS_RUNNING,
        );
    }

    #[test]
    fn the_boot_reconcile_adopts_a_restored_copy_before_it_judges() {
        breaks(
            mutated(Mutation::BootBeforeAdopt, false),
            RESTORED_KEEPS_RUNNING,
        );
    }

    #[test]
    fn a_restored_copy_asks_its_peers_before_it_keeps_running() {
        breaks(
            mutated(Mutation::AcceptUnasked, false),
            RESTORED_NOT_PASSED_OVER,
        );
    }

    #[test]
    fn a_restored_copy_keeps_running_only_on_its_records_volumes() {
        breaks(
            mutated(Mutation::AcceptAnyVolumes, false),
            RESTORED_ON_ITS_VOLUMES,
        );
    }

    #[test]
    fn a_restore_names_only_the_copy_the_record_named() {
        breaks(
            mutated(Mutation::AdoptAnyCopy, false),
            RESTORED_ONLY_IN_PLACE,
        );
    }

    #[test]
    fn a_pass_fixes_a_new_point_on_data_written_while_nothing_ran() {
        breaks(mutated(Mutation::KeepWrittenPoint, false), POINT_HOLDS);
    }

    #[test]
    fn the_run_holding_the_number_starts_on_data_written_while_nothing_ran() {
        let checker = check(mutated(Mutation::NoRepassAtStart, false));
        assert!(
            checker.discovery(REPASSED).is_none(),
            "{REPASSED} is reached"
        );
        assert!(check(shipped(false)).discovery(REPASSED).is_some());
    }

    #[test]
    fn the_gate_checks_the_run_that_owns_the_number() {
        breaks(
            mutated(Mutation::OwnerUnchecked, false),
            STALE_STARTS_NOTHING,
        );
    }
}
