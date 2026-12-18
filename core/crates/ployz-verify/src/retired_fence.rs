use std::{collections::BTreeSet, fmt::Write as _, net::Ipv4Addr, sync::OnceLock};

use ployz_core::{
    Admission, ContainerAddress, ContainerId, ContainerKind, ContainerObservation,
    ContainerObservationParts, ContainerRuntimeObservation, CopyRotation, HealthObservation,
    MachineId, Namespace, ProxyRoutes, ResolvedServiceSpec, ServiceContainer, proxy_routes,
    reach::Reach, serving_containers,
};
use ployz_decide::retired_fence::{self, Remove};
use stateright::{Model, Property};

use crate::harness::{self, everywhere};

const ADDRESSES: u8 = 2;
const CONTAINERS: usize = 3;

pub(crate) const NO_LIVE_FENCED: &str = "no Pending, In or Held Container's address is fenced while the daemon is up, outside its own retire";
pub(crate) const NO_FENCED_BODY: &str = "no create body carries a fenced address";
pub(crate) const STALE_DIAL_RESET: &str = "a stale dial to an address between its arm and its next hand-out gets a reset, unless a reboot, a lost chain or a daemon restart while a Container still held the address intervened";
pub(crate) const DELETED_NEVER_ROUTED: &str = "no pass routes a copy whose row was deleted";

#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
pub(crate) struct Broken {
    pub(crate) arm_after_remove: bool,
    pub(crate) keeps_failed_fence: bool,
    pub(crate) hand_out_unlocked: bool,
    pub(crate) reapply_snapshot_released: bool,
    /// `install` writes PLOYZ-RETIRED only when the chain is missing.
    pub(crate) reapply_declares_only_when_missing: bool,
    pub(crate) rebuild_keeps_held: bool,
    pub(crate) carry_keeps_deleted: bool,
    pub(crate) arms_held_stop: bool,
    pub(crate) arm_at_remove_only: bool,
    /// `write_retired` and `rebuild_retired` leave the keeper's cached listing as it was.
    pub(crate) owned_write_keeps_cache: bool,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) struct RetiredFence {
    pub(crate) broken: Broken,
    pub(crate) remove_times_out: bool,
    pub(crate) flush_keeps_chain: bool,
    /// `iptables -F PLOYZ-RETIRED`: the chain empties and the hook stays, so only the
    /// keeper's cached listing tells the re-apply to write. The cache is tracked only here:
    /// without this flush every re-apply it skips would write what the kernel already holds.
    pub(crate) flush_chain_only: bool,
    pub(crate) creates_at_once: usize,
}

pub(crate) const AS_SHIPPED: RetiredFence = RetiredFence {
    broken: Broken {
        arm_after_remove: false,
        keeps_failed_fence: false,
        hand_out_unlocked: false,
        reapply_snapshot_released: false,
        reapply_declares_only_when_missing: false,
        rebuild_keeps_held: false,
        carry_keeps_deleted: false,
        arms_held_stop: false,
        arm_at_remove_only: false,
        owned_write_keeps_cache: false,
    },
    remove_times_out: false,
    flush_keeps_chain: false,
    flush_chain_only: false,
    creates_at_once: 1,
};

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Docker {
    Live,
    Stopped,
    Gone,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum OwnerRotation {
    Pending,
    In,
    Held,
    Out,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Ends {
    Done,
    Failed,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum RowRotation {
    Pending,
    In,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Row {
    Unseen,
    Seen(RowRotation),
    Deleted,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) struct Container {
    pub(crate) at: u8,
    pub(crate) docker: Docker,
    pub(crate) rotation: OwnerRotation,
    pub(crate) row: Row,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Outcome {
    Removed,
    Refused,
    TimedOut,
}

impl Outcome {
    const fn answer(self) -> Remove {
        match self {
            Self::Removed => Remove::Removed,
            Self::Refused | Self::TimedOut => Remove::Failed,
        }
    }

    const fn removes(self) -> bool {
        !matches!(self, Self::Refused)
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Retiring {
    Draining {
        container: usize,
    },
    Removing {
        container: usize,
        armed: bool,
        outcome: Option<Outcome>,
    },
}

impl Retiring {
    const fn container(self) -> usize {
        match self {
            Self::Draining { container } | Self::Removing { container, .. } => container,
        }
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) struct Creating {
    pub(crate) at: u8,
    pub(crate) handed_out: bool,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Answer {
    Reset,
    Reached,
    TimedOut,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) struct Dial {
    pub(crate) at: u8,
    pub(crate) answer: Answer,
    pub(crate) owed_reset: bool,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Flush {
    Deleted,
    Emptied,
    ChainOnly,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Took {
    ClearedForCreate,
    DisarmedLive,
    StartKeptFence,
    StartUnfencedLive,
    ReappliedChain,
    RefilledFromCache,
    CarriedStale,
    DroppedDeleted,
    ArmFailedKeptRunning,
    StopFailedFenced,
    RestoredUnfenced,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub(crate) struct State {
    pub(crate) containers: Vec<Container>,
    pub(crate) up: bool,
    pub(crate) set: BTreeSet<Ipv4Addr>,
    pub(crate) chain: Option<BTreeSet<Ipv4Addr>>,
    pub(crate) hooked: bool,
    pub(crate) flushed: bool,
    /// `Writer::written`: the chain as the last install left it, `None` once an owned
    /// write cleared it.
    pub(crate) written: Option<BTreeSet<Ipv4Addr>>,
    pub(crate) retiring: Option<Retiring>,
    pub(crate) creating: Vec<Creating>,
    pub(crate) last_handed: Option<u8>,
    pub(crate) snapshot: Option<BTreeSet<Ipv4Addr>>,
    pub(crate) owed_reset: BTreeSet<u8>,
    pub(crate) routed: Option<BTreeSet<usize>>,
    /// The proxy holds no fresh scan of the owner, so `Reach::pass` reads its rows stale.
    pub(crate) stale: bool,
    pub(crate) dialed: Option<Dial>,
    pub(crate) routed_deleted: bool,
    pub(crate) took: Option<Took>,
    pub(crate) restarts: u8,
    pub(crate) reboots: u8,
    pub(crate) flushes: u8,
    pub(crate) stales: u8,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Action {
    Out(usize),
    ArmAtFloor(usize, Ends),
    Stop(usize, Ends),
    Hold(usize),
    Restore(usize),
    Arm(usize),
    Remove(usize, Outcome),
    Disarm,
    Take,
    HandOut(usize),
    Land(usize),
    Restart,
    Reboot,
    Start,
    Flush(Flush),
    Reapply,
    Snapshot,
    Install,
    See(usize),
    Admit(usize),
    Stale,
    Fresh,
    Delete(usize),
    Pass,
    Dial(u8),
}

pub(crate) fn ip(at: u8) -> Ipv4Addr {
    Ipv4Addr::new(10, 210, 3, 10 + at)
}

fn one(at: u8) -> BTreeSet<Ipv4Addr> {
    BTreeSet::from([ip(at)])
}

impl State {
    pub(crate) fn container(&self, at: usize) -> &Container {
        self.containers.get(at).expect("a Container")
    }

    fn container_mut(&mut self, at: usize) -> &mut Container {
        self.containers.get_mut(at).expect("a Container")
    }

    pub(crate) fn fences(&self, at: u8) -> bool {
        self.hooked
            && self
                .chain
                .as_ref()
                .is_some_and(|chain| chain.contains(&ip(at)))
    }

    fn live_at(&self, at: u8) -> bool {
        self.containers
            .iter()
            .any(|container| container.at == at && container.docker == Docker::Live)
    }

    fn holds_at(&self, at: u8) -> bool {
        self.containers
            .iter()
            .any(|container| container.at == at && container.docker != Docker::Gone)
    }

    fn held(&self) -> BTreeSet<Ipv4Addr> {
        self.containers
            .iter()
            .filter(|container| container.docker != Docker::Gone)
            .map(|container| ip(container.at))
            .collect()
    }

    fn take(&self) -> Option<u8> {
        let taken =
            |at: u8| self.holds_at(at) || self.creating.iter().any(|creating| creating.at == at);
        let after = self
            .last_handed
            .or_else(|| (0..ADDRESSES).rev().find(|at| taken(*at)));
        let start = after.map_or(0, |after| after + 1);
        (start..start + ADDRESSES)
            .map(|at| at % ADDRESSES)
            .find(|at| !taken(*at))
    }

    /// `write_retired` or `rebuild_retired`, under `owned_writer`.
    fn write(&mut self, fenced: BTreeSet<Ipv4Addr>, model: &RetiredFence) {
        self.chain = Some(fenced.clone());
        self.set = fenced;
        if !model.broken.owned_write_keeps_cache {
            self.written = None;
        }
    }

    fn arm(&mut self, at: u8, model: &RetiredFence) {
        if let Some(armed) = retired_fence::arm(&self.set, &one(at)) {
            self.write(armed, model);
        }
    }

    fn hand_out(&mut self, at: u8, model: &RetiredFence) {
        if let Some(cleared) = retired_fence::clear(&self.set, &one(at)) {
            self.write(cleared, model);
            self.took = Some(Took::ClearedForCreate);
        }
        self.owed_reset.remove(&at);
    }

    fn create(&mut self, at: u8, model: &RetiredFence) {
        self.last_handed = Some(at);
        if model.broken.hand_out_unlocked {
            self.creating.push(Creating {
                at,
                handed_out: false,
            });
        } else {
            self.hand_out(at, model);
            self.creating.push(Creating {
                at,
                handed_out: true,
            });
        }
    }

    fn settle_retire(&mut self, model: &RetiredFence) {
        let Some(Retiring::Removing {
            armed,
            outcome: Some(outcome),
            ..
        }) = self.retiring
        else {
            return;
        };
        let disarms = retired_fence::disarms(outcome.answer()) && !model.broken.keeps_failed_fence;
        if armed && !disarms {
            self.retiring = None;
        }
    }

    /// `install`'s PLOYZ-RETIRED document and its hook. It writes only when a hook is
    /// displaced or the owned chains no longer list as `written`, and then caches them.
    fn install(&mut self, fenced: BTreeSet<Ipv4Addr>, model: &RetiredFence) {
        self.flushed = false;
        if self.hooked && self.written.is_some() && self.written == self.chain {
            return;
        }
        if self.chain.is_none() {
            self.took = Some(Took::ReappliedChain);
        } else if self.hooked && self.chain != Some(fenced.clone()) {
            self.took = Some(Took::RefilledFromCache);
        }
        if self.chain.is_none() || !model.broken.reapply_declares_only_when_missing {
            self.chain = Some(fenced);
        }
        self.hooked = true;
        if model.flush_chain_only {
            self.written.clone_from(&self.chain);
        }
    }

    fn crash(&mut self) {
        self.up = false;
        self.set.clear();
        self.written = None;
        self.retiring = None;
        self.snapshot = None;
        self.last_handed = None;
    }

    /// The proxy's pass in `Serving::apply` (`core/crates/ployzd-core/src/serving.rs`),
    /// carrying the route its last pass kept and reading the owner's scan stale while it
    /// is: the real `Reach::pass`.
    fn pass(&self, model: &RetiredFence) -> Option<BTreeSet<usize>> {
        let containers: Vec<ServiceContainer> = self
            .containers
            .iter()
            .enumerate()
            .filter_map(|(id, container)| match container.row {
                Row::Seen(rotation) => Some(service_container(id, container.at, rotation)),
                Row::Unseen | Row::Deleted => None,
            })
            .collect();
        let current: ProxyRoutes = self
            .routed
            .iter()
            .map(|routed| {
                let copies: Vec<ServiceContainer> = routed
                    .iter()
                    .map(|id| service_container(*id, self.container(*id).at, RowRotation::In))
                    .collect();
                (
                    service_container(0, 0, RowRotation::In)
                        .as_observation()
                        .identity(),
                    serving_containers(&copies),
                )
            })
            .collect();
        let routes = if model.broken.carry_keeps_deleted {
            proxy_routes(&containers, |_: &MachineId| false, &current)
        } else {
            let mut reach = Reach::new(machine(PROXY));
            reach.keep(current);
            let stale = if self.stale {
                BTreeSet::from([machine(OWNER)])
            } else {
                BTreeSet::new()
            };
            reach.pass(&containers, &BTreeSet::new(), &stale).routes
        };
        routes.into_values().next().map(|route| {
            route
                .iter()
                .map(|serving| copy_of(&serving.as_observation().container_id))
                .collect()
        })
    }
}

fn spec() -> &'static ResolvedServiceSpec {
    static SPEC: OnceLock<ResolvedServiceSpec> = OnceLock::new();
    SPEC.get_or_init(|| {
        serde_json::from_value(serde_json::json!({
            "service_id": format!("{:032x}", 0xa),
            "name": "api",
            "mode": { "mode": "replicated", "replicas": 1 },
            "container": { "image": "api", "pull_policy": "missing" }
        }))
        .expect("a resolved spec")
    })
}

const OWNER: u8 = 1;
const PROXY: u8 = 2;

fn machine(at: u8) -> MachineId {
    MachineId::parse(format!("{at:032x}")).expect("a Machine id")
}

fn container_id(id: usize) -> ContainerId {
    ContainerId::parse(format!("{:064x}", id + 1)).expect("a Container id")
}

fn copy_of(container: &ContainerId) -> usize {
    (0..CONTAINERS)
        .find(|id| container_id(*id) == *container)
        .expect("a modelled Container")
}

fn service_container(id: usize, at: u8, rotation: RowRotation) -> ServiceContainer {
    ServiceContainer::try_from(
        ContainerObservation::try_from(ContainerObservationParts {
            rotation: Some(match rotation {
                RowRotation::Pending => CopyRotation::Pending,
                RowRotation::In => CopyRotation::In,
            }),
            r#gen: None,
            container_id: container_id(id),
            display_name: format!("api-{id}"),
            created_at_unix_nanos: 0,
            machine_id: machine(OWNER),
            namespace: Namespace::parse("app").expect("a Namespace"),
            kind: ContainerKind::ServiceContainer,
            runtime: ContainerRuntimeObservation::Running {
                health: HealthObservation::Healthy,
            },
            effective_healthcheck: None,
            resolved_spec: spec().clone(),
            address: Some(ContainerAddress(ip(at))),
            labels: std::collections::BTreeMap::new(),
            stopped: false,
            run: None,
            log_driver: None,
            admission: Some(Admission::Signed),
            replaced_by: None,
            handed_off: None,
        })
        .expect("a Container observation"),
    )
    .expect("a Service Container")
}

impl Model for RetiredFence {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        vec![State {
            containers: vec![Container {
                at: 0,
                docker: Docker::Live,
                rotation: OwnerRotation::In,
                row: Row::Seen(RowRotation::In),
            }],
            up: true,
            set: BTreeSet::new(),
            chain: Some(BTreeSet::new()),
            hooked: true,
            flushed: false,
            written: None,
            retiring: None,
            creating: Vec::new(),
            last_handed: Some(0),
            snapshot: None,
            owed_reset: BTreeSet::new(),
            routed: Some(BTreeSet::from([0])),
            stale: false,
            dialed: None,
            routed_deleted: false,
            took: None,
            restarts: 1,
            reboots: 1,
            flushes: 1,
            stales: 1,
        }]
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        let outcomes = [Outcome::Removed, Outcome::Refused, Outcome::TimedOut]
            .into_iter()
            .filter(|outcome| self.remove_times_out || *outcome != Outcome::TimedOut);
        let stops = |id: usize| [Ends::Done, Ends::Failed].map(|ends| Action::Stop(id, ends));
        if state.up {
            match state.retiring {
                None => {
                    for (id, container) in state.containers.iter().enumerate() {
                        match (container.docker, container.rotation) {
                            (Docker::Live, OwnerRotation::Out) => {
                                actions.push(Action::ArmAtFloor(id, Ends::Done));
                                if !self.broken.arm_at_remove_only
                                    && !state.set.contains(&ip(container.at))
                                {
                                    actions.push(Action::ArmAtFloor(id, Ends::Failed));
                                }
                            }
                            (Docker::Live, OwnerRotation::Pending) => actions.extend(stops(id)),
                            (Docker::Stopped, OwnerRotation::Pending | OwnerRotation::Out) => {
                                if self.broken.arm_after_remove {
                                    actions.extend(
                                        outcomes.clone().map(|outcome| Action::Remove(id, outcome)),
                                    );
                                } else {
                                    actions.push(Action::Arm(id));
                                }
                            }
                            _ => {}
                        }
                    }
                }
                Some(Retiring::Draining { container }) => actions.extend(stops(container)),
                Some(Retiring::Removing {
                    container,
                    armed: true,
                    outcome: None,
                }) => actions.extend(outcomes.map(|outcome| Action::Remove(container, outcome))),
                Some(Retiring::Removing {
                    container,
                    armed: false,
                    ..
                }) => actions.push(Action::Arm(container)),
                Some(Retiring::Removing {
                    armed: true,
                    outcome: Some(_),
                    ..
                }) => actions.push(Action::Disarm),
            }
            for (id, container) in state.containers.iter().enumerate() {
                match (container.docker, container.rotation) {
                    (Docker::Live, OwnerRotation::In) => {
                        actions.extend([Action::Out(id), Action::Hold(id)]);
                    }
                    (Docker::Stopped, OwnerRotation::Held) => {
                        actions.extend([Action::Out(id), Action::Restore(id)]);
                    }
                    _ => {}
                }
            }
            if state.creating.len() < self.creates_at_once
                && state.containers.len() + state.creating.len() < CONTAINERS
                && state.take().is_some()
            {
                actions.push(Action::Take);
            }
            for (k, creating) in state.creating.iter().enumerate() {
                actions.push(if creating.handed_out {
                    Action::Land(k)
                } else {
                    Action::HandOut(k)
                });
            }
            if state.restarts > 0 {
                actions.push(Action::Restart);
            }
            if state.flushes > 0 && !state.flushed {
                actions.push(Action::Flush(Flush::Deleted));
                if self.flush_keeps_chain {
                    actions.push(Action::Flush(Flush::Emptied));
                }
                if self.flush_chain_only {
                    actions.push(Action::Flush(Flush::ChainOnly));
                }
            }
            if self.broken.reapply_snapshot_released {
                actions.push(if state.snapshot.is_some() {
                    Action::Install
                } else {
                    Action::Snapshot
                });
            } else {
                actions.push(Action::Reapply);
            }
        } else {
            actions.push(Action::Start);
        }
        if state.reboots > 0 {
            actions.push(Action::Reboot);
        }
        for (id, container) in state.containers.iter().enumerate() {
            match container.row {
                Row::Unseen => actions.push(Action::See(id)),
                Row::Seen(rotation) => {
                    if rotation == RowRotation::Pending {
                        actions.push(Action::Admit(id));
                    }
                    if container.docker == Docker::Gone {
                        actions.push(Action::Delete(id));
                    }
                }
                Row::Deleted => {}
            }
        }
        if state.stale {
            actions.push(Action::Fresh);
        } else if state.stales > 0 {
            actions.push(Action::Stale);
        }
        actions.push(Action::Pass);
        actions.extend((0..ADDRESSES).map(Action::Dial));
    }

    fn next_state(&self, last: &State, action: Action) -> Option<State> {
        let mut state = last.clone();
        state.dialed = None;
        state.took = None;
        match action {
            Action::Out(id) => state.container_mut(id).rotation = OwnerRotation::Out,
            Action::ArmAtFloor(_, Ends::Failed) => state.took = Some(Took::ArmFailedKeptRunning),
            Action::ArmAtFloor(id, Ends::Done) => {
                let at = state.container(id).at;
                if !self.broken.arm_at_remove_only {
                    state.arm(at, self);
                }
                state.retiring = Some(Retiring::Draining { container: id });
                state.owed_reset.insert(at);
            }
            Action::Stop(id, ends) => {
                if state
                    .retiring
                    .is_some_and(|retiring| retiring.container() == id)
                {
                    state.retiring = None;
                }
                let at = state.container(id).at;
                match ends {
                    Ends::Done => state.container_mut(id).docker = Docker::Stopped,
                    Ends::Failed if state.fences(at) => state.took = Some(Took::StopFailedFenced),
                    Ends::Failed => {}
                }
            }
            Action::Hold(id) => {
                let container = state.container_mut(id);
                container.rotation = OwnerRotation::Held;
                container.docker = Docker::Stopped;
                let at = container.at;
                if self.broken.arms_held_stop {
                    state.arm(at, self);
                }
            }
            Action::Restore(id) => {
                let container = state.container_mut(id);
                container.rotation = OwnerRotation::In;
                container.docker = Docker::Live;
                let at = container.at;
                if !state.fences(at) {
                    state.took = Some(Took::RestoredUnfenced);
                }
            }
            Action::Arm(id) => {
                let at = state.container(id).at;
                state.arm(at, self);
                match &mut state.retiring {
                    Some(Retiring::Removing { armed, .. }) => *armed = true,
                    Some(Retiring::Draining { .. }) => unreachable!("a draining copy only stops"),
                    None => {
                        state.retiring = Some(Retiring::Removing {
                            container: id,
                            armed: true,
                            outcome: None,
                        });
                        state.owed_reset.insert(at);
                    }
                }
                state.settle_retire(self);
            }
            Action::Remove(id, outcome) => {
                let at = state.container(id).at;
                if outcome.removes() {
                    state.container_mut(id).docker = Docker::Gone;
                } else {
                    state.owed_reset.remove(&at);
                }
                match &mut state.retiring {
                    Some(Retiring::Removing {
                        outcome: removed, ..
                    }) => *removed = Some(outcome),
                    Some(Retiring::Draining { .. }) => unreachable!("a draining copy only stops"),
                    None => {
                        state.retiring = Some(Retiring::Removing {
                            container: id,
                            armed: false,
                            outcome: Some(outcome),
                        });
                        if outcome.removes() {
                            state.owed_reset.insert(at);
                        }
                    }
                }
                state.settle_retire(self);
            }
            Action::Disarm => {
                let retiring = state.retiring.take().expect("a retire");
                let container = *state.container(retiring.container());
                if let Some(cleared) = retired_fence::clear(&state.set, &one(container.at)) {
                    state.write(cleared, self);
                    if container.docker != Docker::Gone {
                        state.took = Some(Took::DisarmedLive);
                    }
                }
            }
            Action::Take => {
                let at = state.take().expect("a free address");
                state.create(at, self);
            }
            Action::HandOut(k) => {
                let at = state.creating.get(k).expect("a create").at;
                state.hand_out(at, self);
                state.creating.get_mut(k).expect("a create").handed_out = true;
            }
            Action::Land(k) => {
                let creating = state.creating.remove(k);
                state.containers.push(Container {
                    at: creating.at,
                    docker: Docker::Live,
                    rotation: OwnerRotation::Pending,
                    row: Row::Unseen,
                });
            }
            Action::Restart => {
                state.restarts -= 1;
                state.crash();
                for creating in std::mem::take(&mut state.creating) {
                    if creating.handed_out {
                        state.containers.push(Container {
                            at: creating.at,
                            docker: Docker::Live,
                            rotation: OwnerRotation::Pending,
                            row: Row::Unseen,
                        });
                    }
                }
            }
            Action::Reboot => {
                state.reboots -= 1;
                state.crash();
                state.creating.clear();
                state.chain = None;
                state.hooked = false;
                state.flushed = false;
                state.owed_reset.clear();
            }
            Action::Start => {
                let held = if self.broken.rebuild_keeps_held {
                    BTreeSet::new()
                } else {
                    state.held()
                };
                let in_kernel = state.chain.clone().unwrap_or_default();
                let fenced = retired_fence::rebuild(&in_kernel, &held);
                if in_kernel
                    .difference(&fenced)
                    .any(|address| state.held().contains(address))
                {
                    state.took = Some(Took::StartUnfencedLive);
                } else if fenced.iter().any(|address| !state.held().contains(address)) {
                    state.took = Some(Took::StartKeptFence);
                }
                if state.chain.is_none() || state.flushed {
                    state.owed_reset.clear();
                }
                state.write(fenced, self);
                state.hooked = true;
                state.flushed = false;
                if self.flush_chain_only {
                    state.written.clone_from(&state.chain);
                }
                state.up = true;
                let held: BTreeSet<u8> = state
                    .containers
                    .iter()
                    .filter(|container| container.docker != Docker::Gone)
                    .map(|container| container.at)
                    .collect();
                state.owed_reset.retain(|at| !held.contains(at));
            }
            Action::Flush(flush) => {
                state.flushes -= 1;
                state.chain = match flush {
                    Flush::Deleted => None,
                    Flush::Emptied | Flush::ChainOnly => Some(BTreeSet::new()),
                };
                state.hooked &= flush == Flush::ChainOnly;
                state.flushed = true;
            }
            Action::Reapply => {
                let fenced = state.set.clone();
                state.install(fenced, self);
            }
            Action::Snapshot => state.snapshot = Some(state.set.clone()),
            Action::Install => {
                let snapshot = state.snapshot.take().expect("a snapshot");
                state.install(snapshot, self);
            }
            Action::See(id) => {
                state.container_mut(id).row = Row::Seen(RowRotation::Pending);
                state.stale = false;
            }
            Action::Admit(id) => {
                state.container_mut(id).row = Row::Seen(RowRotation::In);
                state.stale = false;
            }
            Action::Stale => {
                state.stales -= 1;
                state.stale = true;
            }
            Action::Fresh => state.stale = false,
            Action::Delete(id) => {
                state.container_mut(id).row = Row::Deleted;
                state.stale = false;
            }
            Action::Pass => {
                let routed = state.pass(self);
                let row = |id: &usize| state.container(*id).row;
                let carried_stale = state.stale
                    && routed
                        .iter()
                        .flatten()
                        .any(|id| state.routed.iter().flatten().any(|kept| kept == id));
                let dropped_deleted = state.routed.iter().flatten().any(|id| {
                    row(id) == Row::Deleted && !routed.iter().flatten().any(|kept| kept == id)
                }) && state
                    .containers
                    .iter()
                    .any(|container| container.row == Row::Seen(RowRotation::Pending));
                if routed.iter().flatten().any(|id| row(id) == Row::Deleted) {
                    state.routed_deleted = true;
                }
                if carried_stale {
                    state.took = Some(Took::CarriedStale);
                } else if dropped_deleted {
                    state.took = Some(Took::DroppedDeleted);
                }
                state.routed = routed;
            }
            Action::Dial(at) => {
                let answer = if state.fences(at) {
                    Answer::Reset
                } else if state.live_at(at) {
                    Answer::Reached
                } else {
                    Answer::TimedOut
                };
                state.dialed = Some(Dial {
                    at,
                    answer,
                    owed_reset: state.owed_reset.contains(&at) && !state.flushed,
                });
            }
        }
        (state != *last).then_some(state)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        let mut properties = vec![
            Property::always(NO_LIVE_FENCED, |_, state: &State| {
                !state.up
                    || state.containers.iter().enumerate().all(|(id, container)| {
                        container.docker == Docker::Gone
                            || container.rotation == OwnerRotation::Out
                            || state
                                .retiring
                                .is_some_and(|retiring| retiring.container() == id)
                            || !state.fences(container.at)
                    })
            }),
            Property::always(NO_FENCED_BODY, |_, state: &State| {
                state
                    .creating
                    .iter()
                    .all(|creating| !creating.handed_out || !state.fences(creating.at))
            }),
            Property::always(STALE_DIAL_RESET, |_, state: &State| {
                state
                    .dialed
                    .is_none_or(|dial| !dial.owed_reset || dial.answer == Answer::Reset)
            }),
            Property::always(DELETED_NEVER_ROUTED, |_, state: &State| {
                !state.routed_deleted
            }),
        ];
        properties.extend(harness::sometimes(COVERAGE, self));
        properties
    }
}

type Coverage = harness::Coverage<RetiredFence>;

const COVERAGE: &[Coverage] = &[
    Coverage {
        name: "a stale dial to a removed Container's address gets a reset",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            state.dialed.is_some_and(|dial| {
                dial.owed_reset && dial.answer == Answer::Reset && !state.holds_at(dial.at)
            })
        },
    },
    Coverage {
        name: "a create hands out an address a retire fenced",
        on: everywhere,
        omit: None,
        reached: |_, state| state.took == Some(Took::ClearedForCreate),
    },
    Coverage {
        name: "a refused remove disarms the Container it left",
        on: everywhere,
        omit: None,
        reached: |_, state| state.took == Some(Took::DisarmedLive),
    },
    Coverage {
        name: "a daemon start keeps a removed Container's address fenced",
        on: everywhere,
        omit: None,
        reached: |_, state| state.took == Some(Took::StartKeptFence),
    },
    Coverage {
        name: "a daemon start unfences a Container its retire left armed",
        on: everywhere,
        omit: None,
        reached: |_, state| state.took == Some(Took::StartUnfencedLive),
    },
    Coverage {
        name: "the re-apply declares a chain an external flush deleted",
        on: everywhere,
        omit: None,
        reached: |_, state| state.took == Some(Took::ReappliedChain),
    },
    Coverage {
        name: "a stale scan keeps its copy in the carried route",
        on: everywhere,
        omit: None,
        reached: |_, state| state.took == Some(Took::CarriedStale),
    },
    Coverage {
        name: "the re-apply refills a chain flushed under its hook",
        on: |model| model.flush_chain_only,
        omit: None,
        reached: |_, state| state.took == Some(Took::RefilledFromCache),
    },
    Coverage {
        name: "a deleted row's copy leaves the route while another copy is Pending",
        on: everywhere,
        omit: None,
        reached: |_, state| state.took == Some(Took::DroppedDeleted),
    },
    Coverage {
        name: "a failed arm at the drain's floor stops nothing",
        on: everywhere,
        omit: None,
        reached: |_, state| state.took == Some(Took::ArmFailedKeptRunning),
    },
    Coverage {
        name: "a failed stop leaves a fenced running Out copy",
        on: everywhere,
        omit: None,
        reached: |_, state| state.took == Some(Took::StopFailedFenced),
    },
    Coverage {
        name: "a Held copy restored In is never fenced",
        on: everywhere,
        omit: None,
        reached: |_, state| state.took == Some(Took::RestoredUnfenced),
    },
];

fn addresses(set: &BTreeSet<Ipv4Addr>) -> String {
    let lasts: Vec<String> = set
        .iter()
        .map(|address| format!(".{}", address.octets()[3]))
        .collect();
    format!("{{{}}}", lasts.join(" "))
}

fn creating(creates: &[Creating]) -> String {
    if creates.is_empty() {
        return String::new();
    }
    let creates: Vec<String> = creates
        .iter()
        .map(|creating| {
            format!(
                ".{}{}",
                ip(creating.at).octets()[3],
                if creating.handed_out {
                    " in its body"
                } else {
                    " taken"
                }
            )
        })
        .collect();
    format!(" | creating {}", creates.join(", "))
}

fn reads_as(state: &State, action: Action) -> String {
    let at = |id: usize| format!("c{id}@.{}", ip(state.container(id).at).octets()[3]);
    match action {
        Action::Out(id) => format!("rotation: the owner writes {} Out", at(id)),
        Action::ArmAtFloor(id, ends) => format!(
            "Gone: {}'s drain reaches its floor and the arm ends {ends:?}",
            at(id)
        ),
        Action::Stop(id, ends) => format!("Gone: Docker's stop of {} ends {ends:?}", at(id)),
        Action::Hold(id) => format!("Hold: the owner writes {} Held and stops it", at(id)),
        Action::Restore(id) => format!(
            "restore: the owner writes {} In and Docker starts it",
            at(id)
        ),
        Action::Arm(id) => format!(
            "retire: Retired::arm({}), which writes the chain unless it fences it already",
            at(id)
        ),
        Action::Remove(id, outcome) => {
            format!("retire: Docker's remove of {} ends {outcome:?}", at(id))
        }
        Action::Disarm => "retire: disarms(Failed), so Retired::disarm".to_owned(),
        Action::Take => "create_container: take under handed".to_owned(),
        Action::HandOut(k) => format!("create_container: hand_out for create {k}"),
        Action::Land(k) => format!("create_container: Docker's create {k} lands"),
        Action::Restart => "ployzd restarts; Docker finishes the creates it was sent".to_owned(),
        Action::Reboot => "the Server reboots; the kernel's chain is gone".to_owned(),
        Action::Start => "daemon start: Retired::rebuild, then apply_firewall_rules".to_owned(),
        Action::Flush(flush) => format!("outside Ployz: the chain is flushed ({flush:?})"),
        Action::Reapply => "firewall keeper: Installed::reapply".to_owned(),
        Action::Snapshot => "firewall keeper: reapply copies the set and drops its lock".to_owned(),
        Action::Install => "firewall keeper: reapply installs from its copy".to_owned(),
        Action::See(id) => format!("owner scan: {}'s row arrives Pending", at(id)),
        Action::Admit(id) => format!("owner scan: {}'s row goes In", at(id)),
        Action::Stale => "proxy: the owner's scan goes stale".to_owned(),
        Action::Fresh => "proxy: a fresh scan of the owner arrives".to_owned(),
        Action::Delete(id) => format!("owner scan: {}'s row is gone", at(id)),
        Action::Pass => "proxy: Reach::pass".to_owned(),
        Action::Dial(at) => format!("proxy: a stale dial to .{}", ip(at).octets()[3]),
    }
}

pub(crate) fn story(path: &[(State, Option<Action>)]) -> String {
    let mut story = String::new();
    let mut led_by: Option<(&State, Action)> = None;
    for (n, (state, action)) in path.iter().enumerate() {
        let what = led_by.map_or_else(
            || "start".to_owned(),
            |(before, action)| reads_as(before, action),
        );
        led_by = action.map(|action| (state, action));
        let containers: Vec<String> = state
            .containers
            .iter()
            .enumerate()
            .map(|(id, container)| {
                format!(
                    "c{id}@.{} {:?} {:?} row {:?}",
                    ip(container.at).octets()[3],
                    container.docker,
                    container.rotation,
                    container.row
                )
            })
            .collect();
        let chain = state
            .chain
            .as_ref()
            .map_or_else(|| "missing".to_owned(), addresses);
        let owed: BTreeSet<Ipv4Addr> = state.owed_reset.iter().map(|at| ip(*at)).collect();
        let dialed = state.dialed.map_or_else(String::new, |dial| {
            format!(" | dial .{} -> {:?}", ip(dial.at).octets()[3], dial.answer)
        });
        let _ = writeln!(
            story,
            "{n:2}. {what}\n    {} | daemon {} set {} chain {chain}{}{} | owed {} | routed {:?}{}{dialed}",
            containers.join(", "),
            if state.up { "up" } else { "down" },
            addresses(&state.set),
            if state.hooked { "" } else { " unhooked" },
            creating(&state.creating),
            addresses(&owed),
            state.routed,
            if state.stale { " stale" } else { "" },
        );
    }
    story
}

#[cfg(test)]
mod tests {
    use stateright::Checker;

    use super::*;
    use crate::harness::{Narrated, breaks, breaks_where, check, last, took_action};

    type Path = harness::Path<RetiredFence>;

    impl Narrated for RetiredFence {
        fn story(&self, path: &[(State, Option<Action>)]) -> String {
            story(path)
        }
    }

    const SAFETY: [&str; 4] = [
        NO_LIVE_FENCED,
        NO_FENCED_BODY,
        STALE_DIAL_RESET,
        DELETED_NEVER_ROUTED,
    ];

    fn broken(broken: Broken) -> RetiredFence {
        RetiredFence {
            broken,
            ..AS_SHIPPED
        }
    }

    fn took_any(path: &Path, matches: impl Fn(Action) -> bool) -> bool {
        path.iter().any(|(_, taken)| taken.is_some_and(&matches))
    }

    fn dial_unreset_while_owed(state: &State) {
        let dial = state.dialed.expect("a dial");
        assert!(dial.owed_reset);
        assert_ne!(dial.answer, Answer::Reset);
    }

    fn fences_a_live_container(state: &State) {
        assert!(state.up);
        assert!(state.containers.iter().enumerate().any(|(id, container)| {
            container.docker != Docker::Gone
                && container.rotation != OwnerRotation::Out
                && state
                    .retiring
                    .is_none_or(|retiring| retiring.container() != id)
                && state.fences(container.at)
        }));
    }

    #[test]
    fn as_shipped_keeps_every_property() {
        let checker = check(AS_SHIPPED);
        println!("as shipped: {} states", checker.unique_state_count());
        checker.assert_properties();
    }

    #[test]
    fn hand_out_unlocked_breaks_nothing_while_take_notes_the_address() {
        let model = RetiredFence {
            creates_at_once: 2,
            ..broken(Broken {
                hand_out_unlocked: true,
                ..Broken::default()
            })
        };
        let checker = check(model);
        println!(
            "hand-out outside endpoint_creates: {} states",
            checker.unique_state_count()
        );
        for property in SAFETY {
            assert!(checker.discovery(property).is_none(), "{property} fails");
        }
        assert!(harness::reaches(model, |state| state.creating.len() == 2
            && state.creating.iter().any(|creating| !creating.handed_out)));
    }

    #[test]
    fn arm_after_remove_leaves_a_removed_address_unfenced() {
        let model = broken(Broken {
            arm_after_remove: true,
            ..Broken::default()
        });
        let path = breaks(model, STALE_DIAL_RESET);
        dial_unreset_while_owed(&last(&path));
        assert!(took_any(&path, |action| matches!(
            action,
            Action::Remove(_, Outcome::Removed)
        )));
        assert!(!took_any(&path, |action| matches!(action, Action::Arm(_))));
    }

    #[test]
    fn arm_after_remove_fences_the_next_holder() {
        let model = broken(Broken {
            arm_after_remove: true,
            ..Broken::default()
        });
        let path = breaks(model, NO_LIVE_FENCED);
        fences_a_live_container(&last(&path));
        let taken = path
            .iter()
            .position(|(_, taken)| *taken == Some(Action::Take))
            .expect("a create takes the address");
        let armed = path
            .iter()
            .position(|(_, taken)| matches!(taken, Some(Action::Arm(_))))
            .expect("an arm");
        assert!(taken < armed);
        assert!(matches!(
            path.iter().rev().nth(1).and_then(|(_, taken)| *taken),
            Some(Action::Land(_))
        ));
    }

    #[test]
    fn keeps_failed_fence_leaves_a_refused_container_fenced() {
        let model = broken(Broken {
            keeps_failed_fence: true,
            ..Broken::default()
        });
        let path = breaks(model, NO_LIVE_FENCED);
        fences_a_live_container(&last(&path));
        assert!(took_any(&path, |action| matches!(
            action,
            Action::Remove(_, Outcome::Refused)
        )));
    }

    #[test]
    fn reapply_snapshot_released_puts_back_a_handed_out_address() {
        let model = broken(Broken {
            reapply_snapshot_released: true,
            ..Broken::default()
        });
        let path = breaks(model, NO_FENCED_BODY);
        let after = last(&path);
        assert!(
            after
                .creating
                .iter()
                .any(|creating| after.fences(creating.at))
        );
        for action in [Action::Snapshot, Action::Install] {
            assert!(took_action(&path, action), "{action:?} is taken");
        }
    }

    #[test]
    fn reapply_snapshot_released_drops_a_fresh_arm() {
        let model = broken(Broken {
            reapply_snapshot_released: true,
            ..Broken::default()
        });
        let path = breaks(model, STALE_DIAL_RESET);
        dial_unreset_while_owed(&last(&path));
        let snapshot = path
            .iter()
            .position(|(_, taken)| *taken == Some(Action::Snapshot))
            .expect("a snapshot");
        let armed = path
            .iter()
            .position(|(_, taken)| {
                matches!(
                    taken,
                    Some(Action::Arm(_) | Action::ArmAtFloor(_, Ends::Done))
                )
            })
            .expect("an arm");
        assert!(snapshot < armed);
        assert!(took_action(&path, Action::Install));
    }

    #[test]
    fn rebuild_keeps_held_fences_a_container_whose_remove_never_ran() {
        let model = broken(Broken {
            rebuild_keeps_held: true,
            ..Broken::default()
        });
        let path = breaks(model, NO_LIVE_FENCED);
        fences_a_live_container(&last(&path));
        assert!(took_action(&path, Action::Restart));
        assert_eq!(
            path.iter().rev().nth(1).and_then(|(_, taken)| *taken),
            Some(Action::Start)
        );
    }

    #[test]
    fn carry_keeps_deleted_routes_a_deleted_copy() {
        let model = broken(Broken {
            carry_keeps_deleted: true,
            ..Broken::default()
        });
        let path = breaks(model, DELETED_NEVER_ROUTED);
        let after = last(&path);
        assert!(
            after
                .containers
                .iter()
                .any(|container| matches!(container.row, Row::Seen(RowRotation::Pending)))
        );
        assert!(took_any(&path, |action| matches!(
            action,
            Action::Delete(_)
        )));
    }

    #[test]
    fn arms_held_stop_fences_a_copy_its_restore_puts_back_in() {
        let model = broken(Broken {
            arms_held_stop: true,
            ..Broken::default()
        });
        let path = breaks_where(model, NO_LIVE_FENCED, |path| {
            matches!(
                path.iter().rev().nth(1).and_then(|(_, taken)| *taken),
                Some(Action::Restore(_))
            )
        });
        let after = last(&path);
        fences_a_live_container(&after);
        assert!(after.containers.iter().any(|container| {
            container.rotation == OwnerRotation::In
                && container.docker == Docker::Live
                && after.fences(container.at)
        }));
        assert!(took_any(&path, |action| matches!(action, Action::Hold(_))));
    }

    #[test]
    fn arm_at_remove_only_leaves_a_stopped_copy_unfenced() {
        let model = broken(Broken {
            arm_at_remove_only: true,
            ..Broken::default()
        });
        let path = breaks_where(model, STALE_DIAL_RESET, |path| {
            let after = last(path);
            after.dialed.is_some_and(|dial| {
                after
                    .containers
                    .iter()
                    .any(|container| container.at == dial.at && container.docker == Docker::Stopped)
            })
        });
        let after = last(&path);
        dial_unreset_while_owed(&after);
        let dial = after.dialed.expect("a dial");
        assert_eq!(dial.answer, Answer::TimedOut);
        assert!(after.containers.iter().any(|container| {
            container.at == dial.at
                && container.docker == Docker::Stopped
                && container.rotation == OwnerRotation::Out
        }));
        assert!(took_any(&path, |action| matches!(
            action,
            Action::Stop(_, Ends::Done)
        )));
    }

    #[test]
    fn finding_a_timed_out_remove_unfences_a_removed_container() {
        let model = RetiredFence {
            remove_times_out: true,
            ..AS_SHIPPED
        };
        let path = breaks(model, STALE_DIAL_RESET);
        dial_unreset_while_owed(&last(&path));
        assert!(took_any(&path, |action| matches!(
            action,
            Action::Remove(_, Outcome::TimedOut)
        )));
        assert!(took_action(&path, Action::Disarm));
        let checker = check(model);
        println!("remove timing out: {} states", checker.unique_state_count());
        for property in [NO_LIVE_FENCED, NO_FENCED_BODY, DELETED_NEVER_ROUTED] {
            assert!(checker.discovery(property).is_none(), "{property} fails");
        }
    }

    /// A flush that empties PLOYZ-RETIRED and leaves it declared, as `iptables -F` does:
    /// the re-apply rewrites the chain from the set, so the fence comes back with the hook.
    /// A daemon start before that re-apply rebuilds from the emptied chain, as from a
    /// deleted one, and loses the fence.
    #[test]
    fn a_flush_that_keeps_the_chain_is_refilled() {
        let model = RetiredFence {
            flush_keeps_chain: true,
            ..AS_SHIPPED
        };
        let checker = check(model);
        println!(
            "flush keeping the chain: {} states",
            checker.unique_state_count()
        );
        checker.assert_properties();
    }

    #[test]
    fn reapply_declares_only_when_missing_leaves_an_emptied_chain_empty() {
        let model = RetiredFence {
            flush_keeps_chain: true,
            ..broken(Broken {
                reapply_declares_only_when_missing: true,
                ..Broken::default()
            })
        };
        let path = breaks(model, STALE_DIAL_RESET);
        let after = last(&path);
        dial_unreset_while_owed(&after);
        assert!(!after.flushed);
        assert!(after.hooked);
        assert_eq!(after.chain, Some(BTreeSet::new()));
        assert!(took_action(&path, Action::Flush(Flush::Emptied)));
        assert!(took_action(&path, Action::Reapply));
        let checker = check(model);
        for property in [NO_LIVE_FENCED, NO_FENCED_BODY, DELETED_NEVER_ROUTED] {
            assert!(checker.discovery(property).is_none(), "{property} fails");
        }
    }

    #[test]
    fn a_flush_of_the_chain_alone_is_refilled() {
        let model = RetiredFence {
            flush_chain_only: true,
            ..AS_SHIPPED
        };
        let checker = check(model);
        println!(
            "flush of the chain alone: {} states",
            checker.unique_state_count()
        );
        checker.assert_properties();
    }

    #[test]
    fn owned_write_keeps_cache_leaves_a_flushed_chain_empty() {
        let model = RetiredFence {
            flush_chain_only: true,
            ..broken(Broken {
                owned_write_keeps_cache: true,
                ..Broken::default()
            })
        };
        let path = breaks(model, STALE_DIAL_RESET);
        let after = last(&path);
        dial_unreset_while_owed(&after);
        assert!(after.hooked);
        assert_eq!(after.chain, Some(BTreeSet::new()));
        assert!(!after.set.is_empty());
        assert!(took_action(&path, Action::Flush(Flush::ChainOnly)));
        assert!(took_action(&path, Action::Reapply));
    }
}
