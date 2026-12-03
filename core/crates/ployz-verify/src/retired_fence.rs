//! The reset fence on removed Containers' bridge addresses: `Retired` in ployzd's
//! network/linux/bridge/retired.rs, which calls `ployz_decide::retired_fence` for every
//! change to the set, and what a stale proxy meets when it dials. The model calls the same
//! functions, and `ployz_core::carried_in_view` and `proxy_routes` for the proxy's
//! carried route.
//!
//! The actors, each step one statement or one event:
//!
//! - The owner daemon. `Lifecycle::retire` arms the Container's address, then Docker
//!   removes it, refuses, or times out and removes it anyway; a remove that answered
//!   `Failed` disarms. `create_container` takes an address under `endpoint_creates` and
//!   hands it out (`Retired::hand_out`) before Docker's create, which lands later. A daemon
//!   restart forgets the set and the allocator's notes, then `Retired::rebuild` reads the
//!   chain back less every address a Container holds, and `apply_firewall_rules` installs.
//!   A reboot also empties the kernel's chain.
//! - The firewall keeper: `Installed::reapply`, which rewrites PLOYZ-RETIRED from the set
//!   and puts the DOCKER-USER hook back first. Outside
//!   Ployz, a flush deletes the chain and the hook (firewalld's reload), or with
//!   `flush_keeps_chain` empties both and leaves the chain declared (`iptables -F`).
//! - A stale proxy: it dials any address, and carries its route across passes from the
//!   rows its replica holds, which appear, go In, lose columns and get deleted with lag.
//!
//! Bounds: two addresses, three Containers in all (one In at the start), one retire and
//! one create in flight at once (two under `creates_at_once`), one daemon restart, one reboot, one external flush and
//! one incomplete row. Out of scope: `How::Departing`, which arms nothing; two retires of
//! one Container; `join_bridge` and the boot's `pin_members`, which hand out through the
//! same `hand_out`; a Docker listing that fails at daemon start, which fences nothing; an
//! external flush while the daemon is down; `signed_view` and `KeptNames` in `Reach::pass`;
//! Down Machines; the iptables writes failing.

use std::{collections::BTreeSet, fmt::Write as _, net::Ipv4Addr, sync::OnceLock};

use ployz_core::{
    ContainerAddress, ContainerId, ContainerKind, ContainerObservation, ContainerObservationParts,
    ContainerRuntimeObservation, CopyRotation, HealthObservation, MachineId, Namespace,
    ProxyRoutes, ResolvedServiceSpec, ServiceContainer, carried_in_view, proxy_routes,
    serving_containers,
};
use ployz_decide::retired_fence::{self, Remove};
use stateright::{Model, Property};

use crate::harness::{self, everywhere};

const ADDRESSES: u8 = 2;
const CONTAINERS: usize = 3;

pub(crate) const NO_LIVE_FENCED: &str =
    "no live Container's address is fenced while the daemon is up, outside its own retire";
pub(crate) const NO_FENCED_BODY: &str = "no create body carries a fenced address";
pub(crate) const STALE_DIAL_RESET: &str = "a stale dial to an address between its retire and its next hand-out gets a reset, unless a reboot or a lost chain intervened";
pub(crate) const DELETED_NEVER_ROUTED: &str = "no pass routes a copy whose row was deleted";

/// A guard the shipped code has, removed.
#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
pub(crate) struct Broken {
    /// `retire` arms after Docker's remove instead of before it.
    pub(crate) arm_after_remove: bool,
    /// A remove that answered `Failed` keeps the fence (`disarms` ignored).
    pub(crate) keeps_failed_fence: bool,
    /// `create_container` releases `endpoint_creates` after `take` and hands the address
    /// out as a later step.
    pub(crate) hand_out_unlocked: bool,
    /// `Installed::reapply` copies the set and drops its lock before `writer()`.
    pub(crate) reapply_snapshot_released: bool,
    /// `install` writes PLOYZ-RETIRED only when the chain is missing.
    pub(crate) reapply_declares_only_when_missing: bool,
    /// `rebuild` keeps every address the chain lists, live Containers' too.
    pub(crate) rebuild_keeps_held: bool,
    /// `Reach::pass` carries the last route whole, without `carried_in_view`.
    pub(crate) carry_keeps_deleted: bool,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) struct RetiredFence {
    pub(crate) broken: Broken,
    /// Docker's remove may time out and remove the Container anyway.
    pub(crate) remove_times_out: bool,
    /// The external flush empties the chain and leaves it declared.
    pub(crate) flush_keeps_chain: bool,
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
    },
    remove_times_out: false,
    flush_keeps_chain: false,
    creates_at_once: 1,
};

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Docker {
    Live,
    Gone,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Rotation {
    Pending,
    In,
}

/// The Container's row in the stale proxy's replica.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Row {
    Unseen,
    Seen { rotation: Rotation, complete: bool },
    Deleted,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) struct Container {
    pub(crate) at: u8,
    pub(crate) docker: Docker,
    pub(crate) row: Row,
}

/// How Docker's remove ends.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Outcome {
    Removed,
    /// The Container stays.
    Refused,
    /// The answer is lost and the Container goes anyway.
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
pub(crate) struct Retiring {
    pub(crate) container: usize,
    pub(crate) armed: bool,
    pub(crate) outcome: Option<Outcome>,
}

/// A create between `take` and Docker's answer, its address noted in `Handed`.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) struct Creating {
    pub(crate) at: u8,
    /// `hand_out` cleared it and the body carries it.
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
    /// The address was between its retire and its next hand-out, with the firewall intact.
    pub(crate) owed: bool,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Flush {
    /// The chain and the hook are deleted.
    Deleted,
    /// Every rule goes and the chain stays declared.
    Emptied,
}

/// A branch a `COVERAGE` row names, set by the step that took it.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Took {
    ClearedForCreate,
    DisarmedLive,
    StartKeptFence,
    StartUnfencedLive,
    ReappliedChain,
    CarriedIncomplete,
    DroppedDeleted,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub(crate) struct State {
    pub(crate) containers: Vec<Container>,
    pub(crate) up: bool,
    /// `Retired`'s set.
    pub(crate) set: BTreeSet<Ipv4Addr>,
    /// PLOYZ-RETIRED's rules, `None` when the chain is not declared.
    pub(crate) chain: Option<BTreeSet<Ipv4Addr>>,
    /// DOCKER-USER jumps to the chain.
    pub(crate) hooked: bool,
    /// An external flush the keeper has not re-applied since.
    pub(crate) flushed: bool,
    pub(crate) retiring: Option<Retiring>,
    pub(crate) creating: Vec<Creating>,
    /// `Handed`'s last address, for the rotation.
    pub(crate) last_handed: Option<u8>,
    /// The re-apply's copy of the set, under `reapply_snapshot_released`.
    pub(crate) snapshot: Option<BTreeSet<Ipv4Addr>>,
    /// Addresses between a retire's first step and their next hand-out.
    pub(crate) owed: BTreeSet<u8>,
    /// The proxy's carried route for the one Service, `None` before any pass routed it.
    pub(crate) routed: Option<BTreeSet<usize>>,
    pub(crate) dialed: Option<Dial>,
    pub(crate) routed_deleted: bool,
    pub(crate) took: Option<Took>,
    pub(crate) restarts: u8,
    pub(crate) reboots: u8,
    pub(crate) flushes: u8,
    pub(crate) splits: u8,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Action {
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
    Split(usize),
    Join(usize),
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

    fn held(&self) -> BTreeSet<Ipv4Addr> {
        self.containers
            .iter()
            .filter(|container| container.docker == Docker::Live)
            .map(|container| ip(container.at))
            .collect()
    }

    /// `Handed::take`: the first free address after the last one handed out, wrapping;
    /// with none handed out, past the highest taken.
    fn take(&self) -> Option<u8> {
        let taken =
            |at: u8| self.live_at(at) || self.creating.iter().any(|creating| creating.at == at);
        let after = self
            .last_handed
            .or_else(|| (0..ADDRESSES).rev().find(|at| taken(*at)));
        let start = after.map_or(0, |after| after + 1);
        (start..start + ADDRESSES)
            .map(|at| at % ADDRESSES)
            .find(|at| !taken(*at))
    }

    fn write(&mut self, fenced: BTreeSet<Ipv4Addr>) {
        self.chain = Some(fenced.clone());
        self.set = fenced;
    }

    /// `Retired::hand_out`.
    fn hand_out(&mut self, at: u8) {
        if let Some(cleared) = retired_fence::clear(&self.set, &one(at)) {
            self.write(cleared);
            self.took = Some(Took::ClearedForCreate);
        }
        self.owed.remove(&at);
    }

    fn create(&mut self, at: u8, model: &RetiredFence) {
        self.last_handed = Some(at);
        if model.broken.hand_out_unlocked {
            self.creating.push(Creating {
                at,
                handed_out: false,
            });
        } else {
            self.hand_out(at);
            self.creating.push(Creating {
                at,
                handed_out: true,
            });
        }
    }

    /// A retire ends once it armed and Docker answered, unless the answer disarms.
    fn settle_retire(&mut self, model: &RetiredFence) {
        let Some(retiring) = self.retiring else {
            return;
        };
        let Some(outcome) = retiring.outcome else {
            return;
        };
        let disarms = retired_fence::disarms(outcome.answer()) && !model.broken.keeps_failed_fence;
        if retiring.armed && !disarms {
            self.retiring = None;
        }
    }

    /// `install`'s PLOYZ-RETIRED document and its hook.
    fn install(&mut self, fenced: BTreeSet<Ipv4Addr>, model: &RetiredFence) {
        if self.chain.is_none() {
            self.took = Some(Took::ReappliedChain);
        }
        if self.chain.is_none() || !model.broken.reapply_declares_only_when_missing {
            self.chain = Some(fenced);
        }
        self.hooked = true;
        self.flushed = false;
    }

    fn crash(&mut self) {
        self.up = false;
        self.set.clear();
        self.retiring = None;
        self.snapshot = None;
        self.last_handed = None;
    }

    fn pass(&self, model: &RetiredFence) -> Option<BTreeSet<usize>> {
        let containers: Vec<ServiceContainer> = self
            .containers
            .iter()
            .enumerate()
            .filter_map(|(id, container)| match container.row {
                Row::Seen {
                    rotation,
                    complete: true,
                } => Some(service_container(id, container.at, rotation)),
                Row::Seen {
                    complete: false, ..
                }
                | Row::Unseen
                | Row::Deleted => None,
            })
            .collect();
        let incomplete: BTreeSet<ContainerId> = self
            .containers
            .iter()
            .enumerate()
            .filter(|(_, container)| {
                matches!(
                    container.row,
                    Row::Seen {
                        complete: false,
                        ..
                    }
                )
            })
            .map(|(id, _)| container_id(id))
            .collect();
        let current: ProxyRoutes = self
            .routed
            .iter()
            .map(|routed| {
                let copies: Vec<ServiceContainer> = routed
                    .iter()
                    .map(|id| service_container(*id, self.container(*id).at, Rotation::In))
                    .collect();
                (
                    service_container(0, 0, Rotation::In)
                        .as_observation()
                        .identity(),
                    serving_containers(&copies),
                )
            })
            .collect();
        let carried = if model.broken.carry_keeps_deleted {
            current
        } else {
            carried_in_view(&current, &containers, &incomplete)
        };
        let routes = proxy_routes(&containers, |_: &MachineId| false, &carried);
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

fn container_id(id: usize) -> ContainerId {
    ContainerId::parse(format!("{:064x}", id + 1)).expect("a Container id")
}

fn copy_of(container: &ContainerId) -> usize {
    (0..CONTAINERS)
        .find(|id| container_id(*id) == *container)
        .expect("a modelled Container")
}

fn service_container(id: usize, at: u8, rotation: Rotation) -> ServiceContainer {
    ServiceContainer::try_from(
        ContainerObservation::try_from(ContainerObservationParts {
            rotation: Some(match rotation {
                Rotation::Pending => CopyRotation::Pending,
                Rotation::In => CopyRotation::In,
            }),
            r#gen: None,
            container_id: container_id(id),
            display_name: format!("api-{id}"),
            created_at_unix_nanos: 0,
            machine_id: MachineId::parse(format!("{:032x}", 1)).expect("a Machine id"),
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
            admission: None,
            replaced_by: None,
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
                row: Row::Seen {
                    rotation: Rotation::In,
                    complete: true,
                },
            }],
            up: true,
            set: BTreeSet::new(),
            chain: Some(BTreeSet::new()),
            hooked: true,
            flushed: false,
            retiring: None,
            creating: Vec::new(),
            last_handed: Some(0),
            snapshot: None,
            owed: BTreeSet::new(),
            routed: Some(BTreeSet::from([0])),
            dialed: None,
            routed_deleted: false,
            took: None,
            restarts: 1,
            reboots: 1,
            flushes: 1,
            splits: 1,
        }]
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        let outcomes = [Outcome::Removed, Outcome::Refused, Outcome::TimedOut]
            .into_iter()
            .filter(|outcome| self.remove_times_out || *outcome != Outcome::TimedOut);
        if state.up {
            match state.retiring {
                None => {
                    for (id, container) in state.containers.iter().enumerate() {
                        if container.docker != Docker::Live {
                            continue;
                        }
                        if self.broken.arm_after_remove {
                            actions.extend(
                                outcomes.clone().map(|outcome| Action::Remove(id, outcome)),
                            );
                        } else {
                            actions.push(Action::Arm(id));
                        }
                    }
                }
                Some(Retiring {
                    container,
                    armed: true,
                    outcome: None,
                }) => actions.extend(outcomes.map(|outcome| Action::Remove(container, outcome))),
                Some(Retiring {
                    container,
                    armed: false,
                    ..
                }) => actions.push(Action::Arm(container)),
                Some(Retiring {
                    armed: true,
                    outcome: Some(_),
                    ..
                }) => actions.push(Action::Disarm),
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
                Row::Seen { rotation, complete } => {
                    if rotation == Rotation::Pending {
                        actions.push(Action::Admit(id));
                    }
                    if !complete {
                        actions.push(Action::Join(id));
                    } else if state.splits > 0 {
                        actions.push(Action::Split(id));
                    }
                    if container.docker == Docker::Gone {
                        actions.push(Action::Delete(id));
                    }
                }
                Row::Deleted => {}
            }
        }
        actions.push(Action::Pass);
        actions.extend((0..ADDRESSES).map(Action::Dial));
    }

    fn next_state(&self, last: &State, action: Action) -> Option<State> {
        let mut state = last.clone();
        state.dialed = None;
        state.took = None;
        match action {
            Action::Arm(id) => {
                let at = state.container(id).at;
                let armed = retired_fence::arm(&state.set, &one(at));
                state.write(armed);
                match &mut state.retiring {
                    Some(retiring) => retiring.armed = true,
                    None => {
                        state.retiring = Some(Retiring {
                            container: id,
                            armed: true,
                            outcome: None,
                        });
                        state.owed.insert(at);
                    }
                }
                state.settle_retire(self);
            }
            Action::Remove(id, outcome) => {
                let at = state.container(id).at;
                if outcome.removes() {
                    state.container_mut(id).docker = Docker::Gone;
                } else {
                    state.owed.remove(&at);
                }
                match &mut state.retiring {
                    Some(retiring) => retiring.outcome = Some(outcome),
                    None => {
                        state.retiring = Some(Retiring {
                            container: id,
                            armed: false,
                            outcome: Some(outcome),
                        });
                        if outcome.removes() {
                            state.owed.insert(at);
                        }
                    }
                }
                state.settle_retire(self);
            }
            Action::Disarm => {
                let retiring = state.retiring.take().expect("a retire");
                let container = *state.container(retiring.container);
                if let Some(cleared) = retired_fence::clear(&state.set, &one(container.at)) {
                    state.write(cleared);
                    if container.docker == Docker::Live {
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
                state.hand_out(at);
                state.creating.get_mut(k).expect("a create").handed_out = true;
            }
            Action::Land(k) => {
                let creating = state.creating.remove(k);
                state.containers.push(Container {
                    at: creating.at,
                    docker: Docker::Live,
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
                state.owed.clear();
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
                    state.owed.clear();
                }
                state.write(fenced);
                state.hooked = true;
                state.flushed = false;
                state.up = true;
                let live: BTreeSet<u8> = state
                    .containers
                    .iter()
                    .filter(|container| container.docker == Docker::Live)
                    .map(|container| container.at)
                    .collect();
                state.owed.retain(|at| !live.contains(at));
            }
            Action::Flush(flush) => {
                state.flushes -= 1;
                state.chain = match flush {
                    Flush::Deleted => None,
                    Flush::Emptied => Some(BTreeSet::new()),
                };
                state.hooked = false;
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
                state.container_mut(id).row = Row::Seen {
                    rotation: Rotation::Pending,
                    complete: true,
                };
            }
            Action::Admit(id) => {
                if let Row::Seen { rotation, .. } = &mut state.container_mut(id).row {
                    *rotation = Rotation::In;
                }
            }
            Action::Split(id) => {
                state.splits -= 1;
                if let Row::Seen { complete, .. } = &mut state.container_mut(id).row {
                    *complete = false;
                }
            }
            Action::Join(id) => {
                if let Row::Seen { complete, .. } = &mut state.container_mut(id).row {
                    *complete = true;
                }
            }
            Action::Delete(id) => state.container_mut(id).row = Row::Deleted,
            Action::Pass => {
                let routed = state.pass(self);
                let row = |id: &usize| state.container(*id).row;
                let carried_incomplete = routed.iter().flatten().any(|id| {
                    matches!(
                        row(id),
                        Row::Seen {
                            complete: false,
                            ..
                        }
                    )
                });
                let dropped_deleted = state.routed.iter().flatten().any(|id| {
                    row(id) == Row::Deleted && !routed.iter().flatten().any(|kept| kept == id)
                }) && state.containers.iter().any(|container| {
                    matches!(
                        container.row,
                        Row::Seen {
                            rotation: Rotation::Pending,
                            complete: true
                        }
                    )
                });
                if routed.iter().flatten().any(|id| row(id) == Row::Deleted) {
                    state.routed_deleted = true;
                }
                if carried_incomplete {
                    state.took = Some(Took::CarriedIncomplete);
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
                    owed: state.owed.contains(&at) && !state.flushed,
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
                        container.docker != Docker::Live
                            || state
                                .retiring
                                .is_some_and(|retiring| retiring.container == id)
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
                    .is_none_or(|dial| !dial.owed || dial.answer == Answer::Reset)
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
                dial.owed && dial.answer == Answer::Reset && !state.live_at(dial.at)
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
        name: "an incomplete row's copy stays in the carried route",
        on: everywhere,
        omit: None,
        reached: |_, state| state.took == Some(Took::CarriedIncomplete),
    },
    Coverage {
        name: "a deleted row's copy leaves the route while another copy is Pending",
        on: everywhere,
        omit: None,
        reached: |_, state| state.took == Some(Took::DroppedDeleted),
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
        Action::Arm(id) => format!("retire: Retired::arm({}) writes the chain", at(id)),
        Action::Remove(id, outcome) => {
            format!("retire: Docker's remove of {} ends {outcome:?}", at(id))
        }
        Action::Disarm => "retire: disarms(Failed), so Retired::disarm".to_owned(),
        Action::Take => "create_container: take under endpoint_creates".to_owned(),
        Action::HandOut(k) => format!("create_container: hand_out for create {k}"),
        Action::Land(k) => format!("create_container: Docker's create {k} lands"),
        Action::Restart => "ployzd restarts; Docker finishes the creates it was sent".to_owned(),
        Action::Reboot => "the Server reboots; the kernel's chain is gone".to_owned(),
        Action::Start => "daemon start: Retired::rebuild, then apply_firewall_rules".to_owned(),
        Action::Flush(flush) => format!("outside Ployz: the chain is flushed ({flush:?})"),
        Action::Reapply => "firewall keeper: Installed::reapply".to_owned(),
        Action::Snapshot => "firewall keeper: reapply copies the set and drops its lock".to_owned(),
        Action::Install => "firewall keeper: reapply installs from its copy".to_owned(),
        Action::See(id) => format!("proxy replica: {}'s row arrives Pending", at(id)),
        Action::Admit(id) => format!("proxy replica: {}'s row goes In", at(id)),
        Action::Split(id) => format!("proxy replica: {}'s row loses a column", at(id)),
        Action::Join(id) => format!("proxy replica: {}'s row is whole again", at(id)),
        Action::Delete(id) => format!("proxy replica: {}'s row is deleted", at(id)),
        Action::Pass => "proxy: Reach::pass".to_owned(),
        Action::Dial(at) => format!("proxy: a stale dial to .{}", ip(at).octets()[3]),
    }
}

/// `path` in the code's words: each step, then the Containers, the set, the kernel's
/// chain, the addresses owed a fence and the proxy's route once it ran.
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
                    "c{id}@.{} {:?} row {:?}",
                    ip(container.at).octets()[3],
                    container.docker,
                    container.row
                )
            })
            .collect();
        let chain = state
            .chain
            .as_ref()
            .map_or_else(|| "missing".to_owned(), addresses);
        let owed: BTreeSet<Ipv4Addr> = state.owed.iter().map(|at| ip(*at)).collect();
        let dialed = state.dialed.map_or_else(String::new, |dial| {
            format!(" | dial .{} -> {:?}", ip(dial.at).octets()[3], dial.answer)
        });
        let _ = writeln!(
            story,
            "{n:2}. {what}\n    {} | daemon {} set {} chain {chain}{}{} | owed {} | routed {:?}{dialed}",
            containers.join(", "),
            if state.up { "up" } else { "down" },
            addresses(&state.set),
            if state.hooked { "" } else { " unhooked" },
            creating(&state.creating),
            addresses(&owed),
            state.routed,
        );
    }
    story
}

#[cfg(test)]
mod tests {
    use stateright::Checker;

    use super::*;
    use crate::harness::{Narrated, breaks, check, last, took_action};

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
        assert!(dial.owed);
        assert_ne!(dial.answer, Answer::Reset);
    }

    fn fences_a_live_container(state: &State) {
        assert!(state.up);
        assert!(state.containers.iter().enumerate().any(|(id, container)| {
            container.docker == Docker::Live
                && state
                    .retiring
                    .is_none_or(|retiring| retiring.container != id)
                && state.fences(container.at)
        }));
    }

    #[test]
    fn as_shipped_keeps_every_property() {
        let checker = check(AS_SHIPPED);
        println!("as shipped: {} states", checker.unique_state_count());
        checker.assert_properties();
    }

    /// `take` notes the address in `Handed` until Docker answers, so no other create can
    /// take it, and nothing re-arms an address no Container holds. With the hand-out
    /// moved outside `endpoint_creates` and two creates in flight, every property holds.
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
            .position(|(_, taken)| matches!(taken, Some(Action::Arm(_))))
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
        assert!(after.containers.iter().any(|container| matches!(
            container.row,
            Row::Seen {
                rotation: Rotation::Pending,
                ..
            }
        )));
        assert!(took_any(&path, |action| matches!(
            action,
            Action::Delete(_)
        )));
    }

    /// A finding: Docker's remove times out and removes the Container anyway. The answer is
    /// `Failed`, so `retire` disarms, and the removed Container's address answers a stale
    /// dial with a timeout until its next hand-out, as with no fence. The other properties
    /// hold.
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
}
