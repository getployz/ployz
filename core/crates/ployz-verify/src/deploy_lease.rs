//! Two drivers take turns on each Machine of one Environment under per-Machine Deploy
//! leases, with no Cluster-wide lock.
//!
//! Models `DeployLeases` (`acquire`, `renew`, `release`, `break_lease`, `admit`) in
//! ployzd-core's `local_machine/deploy_lease.rs`, the fence `LocalMachine::deploy_fence`
//! puts on every request that changes an Environment's Containers or Volumes, and on the
//! copy listing, and the driver in ployz-client's `deploy/lease.rs` (`Leases::acquire`,
//! `Leases::first_copy`, `Leases::release`):
//!
//! - A Machine grants one lease per Environment. A grant has a fresh `lease_id` no grant on
//!   any Machine had before, which alone fences: the Machine admits a step only when the
//!   step's lease is its current live grant. A grant's TTL lapses on the Machine's clock
//!   only while its holder is silent (stalled or dead); a lapsed grant admits nothing and
//!   frees the Environment for the next `Acquire`. A restart drops every grant, and an
//!   operator's break ends one.
//! - A driver acquires the Machines it touches in `MachineId` order, waits while another
//!   run holds one, and skips one it can't reach. It then sends its steps, each carrying
//!   the lease of the Machine it goes to, and releases each lease. It reports a Machine done
//!   only when every step there landed and `ReleaseDeployLease` answered
//!   `held_throughout: true`.
//! - A Create names the copy it replaces (`replaces`), and the Machine refuses it unless
//!   that copy still runs there, or answers a resend from the slot it already filled.
//! - A run that makes a Managed Volume's first copy lists every candidate Server under its
//!   lease first, and refuses the Volume unless it leased every candidate and every
//!   listing answered.
//! - A person signs a whole spec: the settings they read, with their own added. Before its
//!   first step the driver lands that one change again on what it read under its leases, and
//!   refuses unless that makes the signed spec (`drive::still_lands`, and the Patch's re-plan
//!   in ployz-client's `patch::run`).
//!
//! Around the drivers: a driver stalls and so stops renewing, then resumes; dies and runs
//! again as a new run; loses a step's reply and sends it again. A Machine crashes and boots,
//! and an operator breaks a lease. In a split, each driver reaches one Machine only.
//!
//! The properties:
//!
//! - **No stale step.** Every step a Machine takes comes under its sender's current live
//!   grant there.
//! - **No false success.** A driver never reports a Machine done when another driver's
//!   step landed there after its own first step.
//! - **No dual first copy.** At most one Server holds a first copy of the Managed Volume.
//! - **No setting taken back.** No copy a driver creates lacks a setting of the copy it
//!   replaces.
//! - **No deadlock.** Two live drivers never each wait on a lease the other holds.
//!
//! Each [`Gap`] takes out one rule of the contract, and the checker finds the shortest run
//! that breaks a property through it.
//!
//! Bounds: two drivers, three Servers, one Environment, one Service, one Managed Volume;
//! one stall, one death and rerun and one lost reply per driver, one Machine crash, and one
//! break per Machine. Each world turns on only some of these, to keep its space small.
//!
//! Out of scope: renewal timing (a live driver renews in time, and a late renewal is a
//! stall), what a step does beyond the Service's copy and the Volume's first copy, and a
//! Managed Volume's move, which takes its own fence (`volume_fence`).

use stateright::{Model, Property};

/// Servers in `MachineId` order.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, PartialOrd, Ord)]
enum Server {
    A,
    B,
    C,
}

impl Server {
    const ALL: [Self; 3] = [Self::A, Self::B, Self::C];
}

#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
struct PerServer<T> {
    a: T,
    b: T,
    c: T,
}

impl<T: Copy> PerServer<T> {
    const fn get(&self, server: Server) -> T {
        match server {
            Server::A => self.a,
            Server::B => self.b,
            Server::C => self.c,
        }
    }

    fn get_mut(&mut self, server: Server) -> &mut T {
        match server {
            Server::A => &mut self.a,
            Server::B => &mut self.b,
            Server::C => &mut self.c,
        }
    }

    fn set(&mut self, server: Server, value: T) {
        *self.get_mut(server) = value;
    }

    fn any(&self, holds: impl Fn(T) -> bool) -> bool {
        Server::ALL
            .into_iter()
            .any(|server| holds(self.get(server)))
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Driver {
    One,
    Two,
}

impl Driver {
    const ALL: [Self; 2] = [Self::One, Self::Two];

    const fn other(self) -> Self {
        match self {
            Self::One => Self::Two,
            Self::Two => Self::One,
        }
    }
}

/// Which drivers' settings a spec holds.
#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
struct Settings {
    one: bool,
    two: bool,
}

impl Settings {
    const BOTH: Self = Self {
        one: true,
        two: true,
    };

    const fn with(self, driver: Driver) -> Self {
        match driver {
            Driver::One => Self { one: true, ..self },
            Driver::Two => Self { two: true, ..self },
        }
    }

    const fn lacks_one_of(self, other: Self) -> bool {
        (other.one && !self.one) || (other.two && !self.two)
    }
}

/// A driver's run: its first, or the one it starts after it died.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Holder {
    driver: Driver,
    rerun: bool,
}

/// One rule of the contract taken out.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Gap {
    /// The Machine admits a step whatever lease it carries.
    NoFence,
    /// `ReleaseDeployLease` answers a release of any lease as a success.
    NoHeldThroughout,
    /// Each driver acquires in its own plan's order, not `MachineId` order.
    Unordered,
    /// A first copy needs leases only on the candidates the driver reaches.
    ReachableOnly,
    /// A driver rolls out what was signed whatever runs by then.
    SignedAsIs,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Work {
    /// Both drivers deploy the Service to A and B; driver Two's plan visits B first.
    Deploys,
    /// Driver One deploys to A and B; driver Two drains A onto C.
    DeployAndDrain,
    /// Each driver deploys a new Service whose Managed Volume has no copy yet, with A and B
    /// as its candidates. Driver One makes it on A, driver Two on B.
    FirstCopy,
    /// [`Self::Deploys`], each driver with a spec a person signed for one setting of theirs.
    Settings,
}

#[derive(Clone, Copy, Debug)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each switch is one independent actor of the world"
)]
struct World {
    work: Work,
    /// Driver One reaches only A, driver Two only B.
    split: bool,
    stalls: bool,
    /// A driver dies and runs again; one Machine crashes and boots.
    crashes: bool,
    lost_replies: bool,
    breaks: bool,
}

impl World {
    const fn quiet(work: Work) -> Self {
        Self {
            work,
            split: false,
            stalls: false,
            crashes: false,
            lost_replies: false,
            breaks: false,
        }
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Op {
    /// The copy-listing read that feeds a first-copy decision.
    List,
    /// Make the Volume's first copy here unless a listing saw one.
    Birth,
    /// Create the Service's copy, replacing the one the driver read.
    Create,
    Stop,
}

type Step = (Server, Op);

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Grant {
    id: u8,
    holder: Holder,
    /// Its TTL has not lapsed.
    live: bool,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct Node {
    up: bool,
    grant: Option<Grant>,
    /// Whose version of the Service runs here.
    copy: Option<Driver>,
    /// The settings that copy runs with.
    settings: Settings,
    /// Who made the Volume's first copy here.
    volume: Option<Driver>,
    broken: bool,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Phase {
    Acquiring(u8),
    Stepping(u8),
    Releasing(u8),
    Done,
    /// The run refused before any step: a first copy's candidate was out of reach, or what
    /// was signed isn't its change on what runs.
    Refused,
    Dead,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag is one fact the properties read"
)]
struct Run {
    phase: Phase,
    stalled: bool,
    stalled_once: bool,
    rerun: bool,
    resent: bool,
    leases: PerServer<Option<u8>>,
    /// The copy the driver read on each Server as it took the lease.
    read: PerServer<Option<Driver>>,
    /// The settings that copy ran with.
    read_settings: PerServer<Settings>,
    /// The spec a person signed for this driver, which a rerun carries too.
    signed: Option<Settings>,
    skipped: PerServer<bool>,
    /// A step there was refused or went unanswered.
    lost: PerServer<bool>,
    /// The driver's own step landed there.
    begun: PerServer<bool>,
    /// Another driver's step landed there after the driver's first.
    foreign: PerServer<bool>,
    done: PerServer<bool>,
    seen_volume: bool,
    /// A step of this run was refused for a lease that was no longer the grant.
    fenced: bool,
    /// A resend was answered from the slot its first send filled.
    resend_answered: bool,
    /// The driver waited on another run's lease.
    waited: bool,
}

impl Run {
    fn start() -> Self {
        Self {
            phase: Phase::Acquiring(0),
            stalled: false,
            stalled_once: false,
            rerun: false,
            resent: false,
            leases: PerServer::default(),
            read: PerServer::default(),
            read_settings: PerServer::default(),
            signed: None,
            skipped: PerServer::default(),
            lost: PerServer::default(),
            begun: PerServer::default(),
            foreign: PerServer::default(),
            done: PerServer::default(),
            seen_volume: false,
            fenced: false,
            resend_answered: false,
            waited: false,
        }
    }

    const fn active(&self) -> bool {
        matches!(
            self.phase,
            Phase::Acquiring(_) | Phase::Stepping(_) | Phase::Releasing(_)
        )
    }

    /// Whether the run's driver says nothing that renews `holder`'s leases.
    const fn silent_for(&self, holder: Holder) -> bool {
        self.stalled || !self.active() || self.rerun != holder.rerun
    }
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct State {
    nodes: PerServer<Node>,
    one: Run,
    two: Run,
    next_id: u8,
    stale_step: bool,
    false_success: bool,
    taken_back: bool,
    crashed: bool,
}

impl State {
    const fn run(&self, driver: Driver) -> &Run {
        match driver {
            Driver::One => &self.one,
            Driver::Two => &self.two,
        }
    }

    fn run_mut(&mut self, driver: Driver) -> &mut Run {
        match driver {
            Driver::One => &mut self.one,
            Driver::Two => &mut self.two,
        }
    }

    const fn holder(&self, driver: Driver) -> Holder {
        Holder {
            driver,
            rerun: self.run(driver).rerun,
        }
    }

    fn dual_first_copy(&self) -> bool {
        Server::ALL
            .into_iter()
            .filter(|server| self.nodes.get(*server).volume.is_some())
            .count()
            > 1
    }

    /// Whether another run holds `server`'s live grant, so `driver` waits there.
    fn waits(&self, driver: Driver, server: Server) -> bool {
        let holder = self.holder(driver);
        self.nodes
            .get(server)
            .grant
            .is_some_and(|grant| grant.live && grant.holder != holder)
    }

    /// Both drivers are live and each waits on a Server whose live grant the other's run
    /// holds.
    fn deadlocked(&self, model: &DeployLease) -> bool {
        Driver::ALL.into_iter().all(|driver| {
            let run = self.run(driver);
            let other = self.holder(driver.other());
            let Phase::Acquiring(at) = run.phase else {
                return false;
            };
            !run.stalled
                && model
                    .order(driver)
                    .get(usize::from(at))
                    .is_some_and(|&server| {
                        self.nodes
                            .get(server)
                            .grant
                            .is_some_and(|grant| grant.live && grant.holder == other)
                    })
        })
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Action {
    /// A person signs the driver's setting on top of what the Servers run now.
    Sign(Driver),
    Acquire(Driver),
    Step(Driver),
    /// The step lands but its reply is lost, so the driver sends it again.
    StepReplyLost(Driver),
    Release(Driver),
    Stall(Driver),
    Resume(Driver),
    Die(Driver),
    Rerun(Driver),
    /// The grant's TTL lapses on the Machine's clock while its holder is silent.
    Lapse(Server),
    Crash(Server),
    Boot(Server),
    /// An operator's signed `BreakDeployLease`.
    Break(Server),
}

#[derive(Clone, Copy, Debug)]
struct DeployLease {
    world: World,
    gap: Option<Gap>,
}

impl DeployLease {
    const fn plan(&self, driver: Driver) -> &'static [Step] {
        match (self.world.work, driver) {
            (Work::Deploys | Work::Settings | Work::DeployAndDrain, Driver::One) => {
                &[(Server::A, Op::Create), (Server::B, Op::Create)]
            }
            (Work::Deploys | Work::Settings, Driver::Two) => {
                &[(Server::B, Op::Create), (Server::A, Op::Create)]
            }
            (Work::DeployAndDrain, Driver::Two) => {
                &[(Server::C, Op::Create), (Server::A, Op::Stop)]
            }
            (Work::FirstCopy, Driver::One) => &[
                (Server::A, Op::List),
                (Server::B, Op::List),
                (Server::A, Op::Birth),
                (Server::A, Op::Create),
            ],
            (Work::FirstCopy, Driver::Two) => &[
                (Server::A, Op::List),
                (Server::B, Op::List),
                (Server::B, Op::Birth),
                (Server::B, Op::Create),
            ],
        }
    }

    /// The Servers a driver acquires, in the order it acquires them.
    fn order(&self, driver: Driver) -> Vec<Server> {
        let mut order = Vec::new();
        for (server, _) in self.plan(driver) {
            if !order.contains(server) {
                order.push(*server);
            }
        }
        if self.gap != Some(Gap::Unordered) {
            order.sort();
        }
        order
    }

    fn births(&self, driver: Driver) -> bool {
        self.plan(driver).iter().any(|(_, op)| *op == Op::Birth)
    }

    /// `driver`'s change landed on each of `running`, or `None` where that makes two specs.
    fn landed(driver: Driver, running: impl IntoIterator<Item = Settings>) -> Option<Settings> {
        let mut landed = running.into_iter().map(|settings| settings.with(driver));
        let first = landed.next()?;
        landed.all(|settings| settings == first).then_some(first)
    }

    /// What a person signs for `driver` when they read the Servers now.
    fn signs(&self, state: &State, driver: Driver) -> Option<Settings> {
        let up = (self.order(driver).into_iter()).map(|server| state.nodes.get(server));
        Self::landed(driver, up.filter(|node| node.up).map(|node| node.settings))
    }

    /// Whether the signed spec is still the driver's change on what it read under its leases.
    fn still_lands(&self, run: &Run, driver: Driver) -> bool {
        let leased = (self.order(driver).into_iter()).filter(|server| !run.skipped.get(*server));
        let read = leased.map(|server| run.read_settings.get(server));
        run.signed.is_some() && Self::landed(driver, read) == run.signed
    }

    fn reaches(&self, state: &State, driver: Driver, server: Server) -> bool {
        state.nodes.get(server).up
            && (!self.world.split
                || match driver {
                    Driver::One => server == Server::A,
                    Driver::Two => server == Server::B,
                })
    }

    fn acquire(&self, next: &mut State, driver: Driver) {
        let Phase::Acquiring(at) = next.run(driver).phase else {
            return;
        };
        let Some(&server) = self.order(driver).get(usize::from(at)) else {
            let refuses = self.births(driver)
                && self.gap != Some(Gap::ReachableOnly)
                && next.run(driver).skipped.any(|skipped| skipped);
            let stale = self.world.work == Work::Settings
                && self.gap != Some(Gap::SignedAsIs)
                && !self.still_lands(next.run(driver), driver);
            next.run_mut(driver).phase = if refuses || stale {
                Phase::Refused
            } else {
                Phase::Stepping(0)
            };
            return;
        };
        if self.reaches(next, driver, server) {
            let id = next.next_id;
            next.next_id += 1;
            let holder = next.holder(driver);
            let node = next.nodes.get_mut(server);
            let (read, read_settings) = (node.copy, node.settings);
            node.grant = Some(Grant {
                id,
                holder,
                live: true,
            });
            let run = next.run_mut(driver);
            run.leases.set(server, Some(id));
            run.read.set(server, read);
            run.read_settings.set(server, read_settings);
        } else {
            next.run_mut(driver).skipped.set(server, true);
        }
        next.run_mut(driver).phase = Phase::Acquiring(at + 1);
    }

    fn step(&self, next: &mut State, driver: Driver, answered: bool) {
        let Phase::Stepping(at) = next.run(driver).phase else {
            return;
        };
        let Some(&(server, op)) = self.plan(driver).get(usize::from(at)) else {
            next.run_mut(driver).phase = Phase::Releasing(0);
            return;
        };
        if answered {
            next.run_mut(driver).phase = Phase::Stepping(at + 1);
        } else {
            next.run_mut(driver).resent = true;
        }
        let run = next.run(driver);
        let resend = run.resent && answered;
        if run.skipped.get(server) {
            return;
        }
        if !self.reaches(next, driver, server) {
            next.run_mut(driver).lost.set(server, true);
            return;
        }
        let held = run.leases.get(server);
        let admitted = next
            .nodes
            .get(server)
            .grant
            .is_some_and(|grant| grant.live && Some(grant.id) == held);
        if !admitted {
            if self.gap != Some(Gap::NoFence) {
                let run = next.run_mut(driver);
                run.lost.set(server, true);
                run.fenced = true;
                return;
            }
            next.stale_step = true;
        }
        if op != Op::List {
            let other = driver.other();
            if next.run(other).begun.get(server) {
                next.run_mut(other).foreign.set(server, true);
            }
            next.run_mut(driver).begun.set(server, true);
        }
        match op {
            Op::List => {
                let seen = next.nodes.get(server).volume.is_some();
                next.run_mut(driver).seen_volume |= seen;
            }
            // A listing refused or unanswered on any candidate leaves no evidence that no
            // copy exists, so the run makes none.
            Op::Birth => {
                let run = next.run(driver);
                let unlisted = self
                    .plan(driver)
                    .iter()
                    .any(|(listed, op)| *op == Op::List && run.lost.get(*listed));
                let seen = run.seen_volume;
                let node = next.nodes.get_mut(server);
                if !seen && !unlisted && node.volume.is_none() {
                    node.volume = Some(driver);
                }
            }
            Op::Create => {
                let read = next.run(driver).read.get(server);
                let signed = next.run(driver).signed.unwrap_or_default();
                let node = next.nodes.get_mut(server);
                if node.copy == Some(driver) && node.copy != read {
                    next.run_mut(driver).resend_answered |= resend;
                } else if node.copy == read {
                    let taken_back = signed.lacks_one_of(node.settings);
                    node.copy = Some(driver);
                    node.settings = signed;
                    next.taken_back |= taken_back;
                } else {
                    // `replaces` names a copy that no longer runs here.
                    next.run_mut(driver).lost.set(server, true);
                }
            }
            Op::Stop => next.nodes.get_mut(server).copy = None,
        }
    }

    fn release(&self, next: &mut State, driver: Driver) {
        let Phase::Releasing(at) = next.run(driver).phase else {
            return;
        };
        let Some(&server) = self.order(driver).get(usize::from(at)) else {
            next.run_mut(driver).phase = Phase::Done;
            return;
        };
        next.run_mut(driver).phase = Phase::Releasing(at + 1);
        let Some(id) = next.run(driver).leases.get(server) else {
            return;
        };
        if !self.reaches(next, driver, server) {
            return;
        }
        let held_throughout = match next.nodes.get(server).grant {
            Some(grant) if grant.id == id => {
                next.nodes.get_mut(server).grant = None;
                grant.live
            }
            // `Lost`: the lease is no longer this Machine's grant.
            Some(_) | None => false,
        } || self.gap == Some(Gap::NoHeldThroughout);
        let run = next.run(driver);
        let done = held_throughout && !run.lost.get(server);
        if done && run.foreign.get(server) {
            next.false_success = true;
        }
        next.run_mut(driver).done.set(server, done);
    }

    fn driver_actions(&self, state: &State, driver: Driver, actions: &mut Vec<Action>) {
        let run = state.run(driver);
        if run.stalled {
            actions.push(Action::Resume(driver));
            return;
        }
        match run.phase {
            Phase::Acquiring(_) if self.world.work == Work::Settings && run.signed.is_none() => {
                if self.signs(state, driver).is_some() {
                    actions.push(Action::Sign(driver));
                }
                return;
            }
            Phase::Acquiring(at) => {
                let waits = self
                    .order(driver)
                    .get(usize::from(at))
                    .is_some_and(|&server| {
                        self.reaches(state, driver, server) && state.waits(driver, server)
                    });
                if !waits {
                    actions.push(Action::Acquire(driver));
                }
            }
            Phase::Stepping(at) => {
                actions.push(Action::Step(driver));
                if self.world.lost_replies
                    && !run.resent
                    && usize::from(at) < self.plan(driver).len()
                {
                    actions.push(Action::StepReplyLost(driver));
                }
            }
            Phase::Releasing(_) => actions.push(Action::Release(driver)),
            Phase::Dead => {
                if !run.rerun {
                    actions.push(Action::Rerun(driver));
                }
                return;
            }
            Phase::Done | Phase::Refused => return,
        }
        if self.world.stalls && !run.stalled_once {
            actions.push(Action::Stall(driver));
        }
        if self.world.crashes && !run.rerun {
            actions.push(Action::Die(driver));
        }
    }

    /// The run of `driver` finished with every Server it acquires done.
    fn all_done(&self, state: &State, driver: Driver) -> bool {
        let run = state.run(driver);
        run.phase == Phase::Done
            && self
                .order(driver)
                .iter()
                .all(|server| run.done.get(*server))
    }
}

impl Model for DeployLease {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        let node = Node {
            up: true,
            grant: None,
            copy: None,
            settings: Settings::default(),
            volume: None,
            broken: false,
        };
        vec![State {
            nodes: PerServer {
                a: node,
                b: node,
                c: node,
            },
            one: Run::start(),
            two: Run::start(),
            next_id: 0,
            stale_step: false,
            false_success: false,
            taken_back: false,
            crashed: false,
        }]
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        if state.stale_step || state.false_success || state.taken_back || state.dual_first_copy() {
            return;
        }
        for driver in Driver::ALL {
            self.driver_actions(state, driver, actions);
        }
        for server in Server::ALL {
            let node = state.nodes.get(server);
            if let Some(grant) = node.grant {
                if grant.live && state.run(grant.holder.driver).silent_for(grant.holder) {
                    actions.push(Action::Lapse(server));
                }
                if self.world.breaks && !node.broken {
                    actions.push(Action::Break(server));
                }
            }
            if self.world.crashes {
                if !node.up {
                    actions.push(Action::Boot(server));
                } else if !state.crashed {
                    actions.push(Action::Crash(server));
                }
            }
        }
    }

    fn next_state(&self, state: &State, action: Action) -> Option<State> {
        let mut next = state.clone();
        match action {
            Action::Sign(driver) => next.run_mut(driver).signed = self.signs(state, driver),
            Action::Acquire(driver) => self.acquire(&mut next, driver),
            Action::Step(driver) => self.step(&mut next, driver, true),
            Action::StepReplyLost(driver) => self.step(&mut next, driver, false),
            Action::Release(driver) => self.release(&mut next, driver),
            Action::Stall(driver) => {
                let run = next.run_mut(driver);
                run.stalled = true;
                run.stalled_once = true;
            }
            Action::Resume(driver) => next.run_mut(driver).stalled = false,
            Action::Die(driver) => next.run_mut(driver).phase = Phase::Dead,
            Action::Rerun(driver) => {
                *next.run_mut(driver) = Run {
                    signed: state.run(driver).signed,
                    rerun: true,
                    stalled_once: true,
                    ..Run::start()
                };
            }
            Action::Lapse(server) => {
                if let Some(grant) = &mut next.nodes.get_mut(server).grant {
                    grant.live = false;
                }
            }
            Action::Crash(server) => {
                next.crashed = true;
                let node = next.nodes.get_mut(server);
                node.up = false;
                // Leases live in memory: a restart drops them.
                node.grant = None;
            }
            Action::Boot(server) => next.nodes.get_mut(server).up = true,
            Action::Break(server) => {
                let node = next.nodes.get_mut(server);
                node.grant = None;
                node.broken = true;
            }
        }
        for driver in Driver::ALL {
            if let Phase::Acquiring(at) = next.run(driver).phase
                && self
                    .order(driver)
                    .get(usize::from(at))
                    .is_some_and(|&server| next.waits(driver, server))
            {
                next.run_mut(driver).waited = true;
            }
        }
        Some(next)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        let world = self.world;
        let mut properties = vec![
            Property::always("no stale step", |_, state: &State| !state.stale_step),
            Property::always("no false success", |_, state: &State| !state.false_success),
            Property::always("no setting taken back", |_, state: &State| {
                !state.taken_back
            }),
            Property::always("no dual first copy", |_, state: &State| {
                !state.dual_first_copy()
            }),
            Property::always("no deadlock", |model: &Self, state: &State| {
                !state.deadlocked(model)
            }),
        ];
        if world.work == Work::Settings {
            properties.push(Property::sometimes(
                "both settings run everywhere",
                |_, state: &State| {
                    [Server::A, Server::B]
                        .into_iter()
                        .all(|server| state.nodes.get(server).settings == Settings::BOTH)
                },
            ));
            properties.push(Property::sometimes(
                "a spec signed before the other's landed is refused",
                |_, state: &State| {
                    state.one.phase == Phase::Refused || state.two.phase == Phase::Refused
                },
            ));
        }
        if !world.split {
            properties.push(Property::sometimes(
                "both drivers finish done everywhere",
                |model: &Self, state: &State| {
                    Driver::ALL
                        .into_iter()
                        .all(|driver| model.all_done(state, driver))
                },
            ));
            properties.push(Property::sometimes(
                "a driver waits for the other's lease, then finishes done",
                |model: &Self, state: &State| {
                    Driver::ALL
                        .into_iter()
                        .any(|driver| state.run(driver).waited && model.all_done(state, driver))
                },
            ));
        }
        if world.stalls && !world.split {
            properties.push(Property::sometimes(
                "a stalled driver's late step is refused",
                |_, state: &State| state.one.fenced || state.two.fenced,
            ));
        }
        if world.crashes && world.work != Work::FirstCopy {
            properties.push(Property::sometimes(
                "a driver skips a down Server and finishes the others done",
                |model: &Self, state: &State| {
                    Driver::ALL.into_iter().any(|driver| {
                        let run = state.run(driver);
                        run.phase == Phase::Done
                            && run.skipped.any(|skipped| skipped)
                            && model
                                .order(driver)
                                .iter()
                                .any(|server| run.done.get(*server))
                    })
                },
            ));
            properties.push(Property::sometimes(
                "a rerun after its driver died finishes done",
                |model: &Self, state: &State| {
                    Driver::ALL
                        .into_iter()
                        .any(|driver| state.run(driver).rerun && model.all_done(state, driver))
                },
            ));
        }
        if world.lost_replies {
            properties.push(Property::sometimes(
                "a resent Create is answered from its slot",
                |_, state: &State| state.one.resend_answered || state.two.resend_answered,
            ));
        }
        if world.work == Work::FirstCopy {
            if world.split || world.crashes {
                properties.push(Property::sometimes(
                    "a first copy is refused for a candidate out of reach",
                    |_, state: &State| {
                        state.one.phase == Phase::Refused || state.two.phase == Phase::Refused
                    },
                ));
            }
            if !world.split {
                properties.push(Property::sometimes(
                    "a first copy is made",
                    |_, state: &State| state.nodes.any(|node| node.volume.is_some()),
                ));
            }
        }
        properties
    }
}

impl crate::harness::Narrated for DeployLease {
    fn story(&self, path: &[(State, Option<Action>)]) -> String {
        path.iter()
            .filter_map(|(_, action)| *action)
            .enumerate()
            .map(|(index, action)| format!("  {}. {action:?}", index + 1))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[cfg(test)]
mod tests {
    use stateright::{Checker as _, Model as _};

    use crate::harness::Narrated as _;

    use super::*;

    fn holds(world: World) {
        let checker = DeployLease { world, gap: None }
            .checker()
            .threads(4)
            .spawn_bfs()
            .join();
        checker.assert_properties();
        println!(
            "deploy_lease: {} unique states in {world:?}, every property holds and every witness is reached",
            checker.unique_state_count()
        );
    }

    /// The shortest run that breaks `property` once `gap` is taken out.
    fn shortest(world: World, gap: Gap, property: &'static str) -> String {
        let model = DeployLease {
            world,
            gap: Some(gap),
        };
        model.story(&crate::harness::breaks(model, property))
    }

    #[test]
    fn deploys_that_stall_lose_replies_and_meet_breaks_hold_every_property() {
        holds(World {
            stalls: true,
            lost_replies: true,
            breaks: true,
            ..World::quiet(Work::Deploys)
        });
    }

    #[test]
    fn deploys_whose_drivers_die_and_machines_crash_hold_every_property() {
        holds(World {
            crashes: true,
            ..World::quiet(Work::Deploys)
        });
    }

    #[test]
    fn a_drain_beside_a_deploy_holds_every_property() {
        holds(World {
            stalls: true,
            crashes: true,
            ..World::quiet(Work::DeployAndDrain)
        });
    }

    #[test]
    fn settings_signed_side_by_side_are_never_taken_back() {
        holds(World {
            stalls: true,
            lost_replies: true,
            ..World::quiet(Work::Settings)
        });
        holds(World {
            crashes: true,
            ..World::quiet(Work::Settings)
        });
    }

    #[test]
    fn first_copies_under_stalls_and_crashes_hold_every_property() {
        holds(World {
            stalls: true,
            crashes: true,
            ..World::quiet(Work::FirstCopy)
        });
    }

    #[test]
    fn first_copies_across_a_split_hold_every_property() {
        holds(World {
            split: true,
            stalls: true,
            ..World::quiet(Work::FirstCopy)
        });
    }

    #[test]
    fn without_the_fence_a_stalled_driver_steps_after_its_lease_lapsed() {
        let steps = shortest(
            World {
                stalls: true,
                ..World::quiet(Work::Deploys)
            },
            Gap::NoFence,
            "no stale step",
        );
        assert!(
            steps.contains("Stall") && steps.contains("Lapse"),
            "{steps}"
        );
    }

    #[test]
    fn without_held_throughout_a_driver_reports_a_server_done_that_another_run_changed() {
        shortest(
            World {
                stalls: true,
                ..World::quiet(Work::Deploys)
            },
            Gap::NoHeldThroughout,
            "no false success",
        );
    }

    #[test]
    fn rolling_out_what_was_signed_as_is_takes_back_the_other_setting() {
        shortest(
            World::quiet(Work::Settings),
            Gap::SignedAsIs,
            "no setting taken back",
        );
    }

    #[test]
    fn acquiring_in_plan_order_deadlocks() {
        shortest(World::quiet(Work::Deploys), Gap::Unordered, "no deadlock");
    }

    #[test]
    fn leasing_only_reachable_candidates_makes_two_first_copies_across_a_split() {
        shortest(
            World {
                split: true,
                ..World::quiet(Work::FirstCopy)
            },
            Gap::ReachableOnly,
            "no dual first copy",
        );
    }
}
