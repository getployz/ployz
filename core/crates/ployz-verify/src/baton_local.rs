//! One Server's Baton for one stateful Service on one governed Volume: the start gate, the
//! pass, the supervisor and the daemon-start reconcile, against Docker's own starts, a
//! crash or a reboot between any two steps, and two runs, one of them stale.
//!
//! Each gate decision calls `ployz_decide::baton` (`admit_start`, `begin_pass`, `end_pass`,
//! `leaving`, `fixes_point`, `strays`, `docker_restarts`). The steps around them are the
//! order `ployzd` must keep when it enforces the gate (`holder::start_inspected` for the
//! gate, the pass in the Machine store, the supervisor):
//!
//! - A run's start of a Container under the number it names: the gate under the
//!   Service's exclusive claim, then the record naming the Container, then Docker's start.
//!   The Containers: C1, the Service Container started at the Service's genesis; C2, a new
//!   one; and a pre-deploy hook.
//! - A run's pass of a number, to itself or to Server B naming B's Volume W. Under the
//!   claim: write Passing, stop every Container with `keep_down`, list until none runs,
//!   set the Volume read-only if it leaves, fix the point as a snapshot, write the end.
//!   The stop is bounded: a Container that won't stop ends the pass Held with "a copy may
//!   still run".
//! - Docker: a Container exits once stopped, dies (a crash or an OOM), and, only while its
//!   restart policy is on, starts again by itself.
//! - The supervisor, which restarts a Container that died through the gate.
//! - A crash of `ployzd`, or a reboot of the host, once. Daemon start finishes a Passing
//!   as failed, stops each running Container no Held record names, and starts the named
//!   Service Container.
//! - Writes: any running Container writes the Volume while it is writable.
//!
//! The runs send any number and any Container, so a late or stale request is any request.
//!
//! Out of scope: other Servers (`baton_mesh` checks them), Shared Writes, a second Volume,
//! Docker's real timing, ZFS (a point is the count of writes it holds).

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

/// The governed Volume here, V, and the one a pass to B names there, W.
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
}

const CONTAINERS: [Container; 3] = [Container::C1, Container::C2, Container::Hook];

impl Container {
    const fn kind(self) -> Kind {
        match self {
            Self::C1 | Self::C2 => Kind::Service,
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

/// A point is the count of writes the Volume held when it was fixed.
type Point = u8;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
enum Local {}

impl Ids for Local {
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
    /// Asked to stop, still running.
    Stopping,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Box {
    docker: Docker,
    /// Docker restarts it by itself: after it dies, and at Docker's own start.
    policy: bool,
    /// It died, and neither Docker nor the supervisor started it since.
    died: bool,
}

impl Box {
    const fn runs(self) -> bool {
        matches!(self.docker, Docker::Running | Docker::Stopping)
    }
}

/// How far a pass got, in daemon memory.
#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
struct Progress {
    stopped: bool,
    listed: bool,
    fixed: bool,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct State {
    /// Persisted in the Machine store.
    record: Record<Local>,
    pass: Option<Progress>,
    boxes: [Box; 3],
    data: u8,
    newest: Option<Point>,
    readonly: bool,
    passes: u8,
    starts: u8,
    died: bool,
    crashed: bool,
    /// Ghost: Docker started a Container while no Held record named it.
    started_unnamed: bool,
    /// Ghost: a run's start passed the gate under a number another run owns.
    stale_started: bool,
    /// Ghost: which refusals and outcomes were reached.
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
    may_run: bool,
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

    /// A Container other than `me` that runs on the Volume.
    fn beside(&self, me: Container) -> Option<Container> {
        CONTAINERS
            .into_iter()
            .find(|other| *other != me && self.b(*other).runs())
    }

    fn named(&self, container: Container) -> bool {
        self.record
            .held()
            .is_some_and(|held| held.names(&container))
    }

    /// Docker starts `container`, by the gate or on its own.
    fn docker_start(&mut self, container: Container) {
        if !self.named(container) {
            self.started_unnamed = true;
        }
        let b = self.b_mut(container);
        b.docker = Docker::Running;
        b.died = false;
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Action {
    Pass {
        run: Run,
        number: u64,
        to_b: bool,
    },
    /// The pass stops every Container with `keep_down`.
    Stop,
    /// The pass lists until none runs.
    List,
    /// The pass sets a leaving Volume read-only and fixes its point.
    Fix,
    End,
    /// The bounded stop runs out.
    StopTimeout,
    Start {
        run: Run,
        number: u64,
        container: Container,
    },
    Write,
    Exit(Container),
    Die(Container),
    HookDone,
    DockerRestart(Container),
    Supervise(Container),
    Crash {
        reboot: bool,
    },
}

/// One change to the rules, each a guard this model shows is needed.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Mutation {
    /// The supervisor restarts any Service Container that died, without the gate.
    SupervisorAny,
    /// The gate calls Docker's start before it writes the record.
    RecordAfterStart,
    /// The pass fixes its point before the list shows none running.
    PointBeforeList,
    /// A pass to another Server reuses the point though something started since.
    ReuseAfterStart,
    /// The pass waits on its stops with no bound.
    NoStopBound,
    /// Governed Containers keep Docker's restart policy.
    PolicyOn,
    /// The gate checks the number but not the run that owns it.
    OwnerUnchecked,
    /// The gate starts a Container beside one that still runs on the Volume.
    NoBeside,
}

#[derive(Clone, Copy, Debug)]
struct BatonLocal {
    variant: Variant<Mutation>,
    /// C1 never stops once asked: a busy host reader, a Container in D state.
    stuck: bool,
}

impl BatonLocal {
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
            container,
            kind: container.kind(),
            volumes: vec![(Vol::V, state.newest)],
            beside: state
                .beside(container)
                .filter(|_| !self.has(Mutation::NoBeside)),
        }
    }

    /// Admit `start`, write the record and call Docker, in the gate's order.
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
    }

    fn supervise(self, state: &mut State, container: Container) {
        state.b_mut(container).died = false;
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
        };
        vec![State {
            record: Record::Held(Held {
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
            }),
            pass: None,
            boxes: [
                boxed(Docker::Running),
                boxed(Docker::Exited),
                boxed(Docker::Exited),
            ],
            data: 0,
            newest: None,
            readonly: false,
            passes: 0,
            starts: 0,
            died: false,
            crashed: false,
            started_unnamed: false,
            stale_started: false,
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
                            if state.b(container).docker == Docker::Exited {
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
                if state.b(container).died {
                    actions.push(Action::Supervise(container));
                }
            }
        }
        if state.data < MAX_WRITES && !state.readonly && state.running() > 0 {
            actions.push(Action::Write);
        }
        for container in CONTAINERS {
            let b = state.b(container);
            if b.docker == Docker::Stopping && !(self.stuck && container == Container::C1) {
                actions.push(Action::Exit(container));
            }
            if b.docker == Docker::Running && container.kind() == Kind::Service && !state.died {
                actions.push(Action::Die(container));
            }
            if b.docker == Docker::Exited && b.died && b.policy {
                actions.push(Action::DockerRestart(container));
            }
        }
        if state.b(Container::Hook).docker == Docker::Running {
            actions.push(Action::HookDone);
        }
        if !state.crashed {
            actions.push(Action::Crash { reboot: false });
            actions.push(Action::Crash { reboot: true });
        }
    }

    fn next_state(&self, last: &State, action: Action) -> Option<State> {
        let mut state = last.clone();
        match action {
            Action::Pass { run, number, to_b } => {
                state.passes += 1;
                let pass = Pass {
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
                if baton::fixes_point(&passing) {
                    state.newest = Some(state.data);
                }
                state.pass.as_mut()?.fixed = true;
            }
            Action::End => {
                let newest = state
                    .newest
                    .map(|point| (Vol::V, point))
                    .into_iter()
                    .collect();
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
                        self.start(&mut state, admitted, container);
                    }
                    Err(StartRefused::Owner { .. } | StartRefused::Number { .. }) => {
                        state.seen.stale_refused = true;
                    }
                    Err(_) => {}
                }
            }
            Action::Write => state.data += 1,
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
            Action::Crash { reboot } => {
                state.crashed = true;
                state.pass = None;
                if reboot {
                    for b in &mut state.boxes {
                        b.docker = Docker::Exited;
                        b.died = false;
                    }
                    for container in CONTAINERS {
                        if state.b(container).policy {
                            state.docker_start(container);
                        }
                    }
                }
                if Self::passing(&state).is_some() {
                    let stopped = state.running() == 0;
                    Self::end(&mut state, &Steps::Failed { stopped });
                    state.seen.finished_at_start = true;
                }
                let held: Vec<Held<Local>> = state.record.held().cloned().into_iter().collect();
                let running: Vec<(Container, Vec<Vol>)> = CONTAINERS
                    .into_iter()
                    .filter(|c| state.b(*c).runs())
                    .map(|c| (c, vec![Vol::V]))
                    .collect();
                for stray in baton::strays(&held, &running) {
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
                {
                    self.supervise(&mut state, named);
                }
            }
        }
        Some(state)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::always(ONE_RUNS, |_, state: &State| state.running() <= 1),
            Property::always(NAMED_FIRST, |_, state: &State| !state.started_unnamed),
            Property::always(POINT_HOLDS, |_, state: &State| point_holds(state)),
            Property::always(PASSING_ENDS, |model: &Self, state: &State| {
                !matches!(state.record, Record::Passing(_)) || !model.at_rest(state)
            }),
            Property::always(STALE_STARTS_NOTHING, |_, state: &State| {
                !state.stale_started
            }),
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
        ]
    }
}

/// While nothing started under a number, the Volume holds exactly the point the record
/// names: no write before the stop is missing from it, and none landed after.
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
const STALE_STARTS_NOTHING: &str = "L5: a stale run starts no copy another run owns";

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

    /// Every interleaving keeps L1 to L5, with C1 stopping and with C1 stuck, and every
    /// `sometimes` is reached in the first.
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
        ] {
            assert!(
                stuck.discovery(property).is_none(),
                "{property} breaks with C1 stuck"
            );
        }
    }

    /// A supervisor that restarts whatever died starts the old copy after a pass to itself.
    #[test]
    fn the_supervisor_restarts_only_the_named_container() {
        breaks(mutated(Mutation::SupervisorAny, false), NAMED_FIRST);
    }

    #[test]
    fn the_gate_names_the_container_before_docker_starts_it() {
        breaks(mutated(Mutation::RecordAfterStart, false), NAMED_FIRST);
    }

    /// A point fixed while a stopping Container still writes misses its last writes.
    #[test]
    fn the_pass_fixes_its_point_after_the_list() {
        breaks(mutated(Mutation::PointBeforeList, false), POINT_HOLDS);
    }

    /// A pass to B that reuses the point after a start hands B a point without the
    /// writes made since.
    #[test]
    fn a_pass_to_another_server_reuses_a_point_only_if_nothing_started() {
        breaks(mutated(Mutation::ReuseAfterStart, false), POINT_HOLDS);
    }

    #[test]
    fn the_pass_bounds_its_stops() {
        breaks(mutated(Mutation::NoStopBound, true), PASSING_ENDS);
    }

    /// With Docker's restart policy on, Docker starts a Container the record doesn't name.
    #[test]
    fn docker_starts_no_governed_container() {
        breaks(mutated(Mutation::PolicyOn, false), NAMED_FIRST);
    }

    /// Without the check beside, the owner starts a hook or a new copy while C1 runs.
    #[test]
    fn the_gate_starts_nothing_beside_a_running_container() {
        breaks(mutated(Mutation::NoBeside, false), ONE_RUNS);
    }

    #[test]
    fn the_gate_checks_the_run_that_owns_the_number() {
        breaks(
            mutated(Mutation::OwnerUnchecked, false),
            STALE_STARTS_NOTHING,
        );
    }
}
