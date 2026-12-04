use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    net::Ipv4Addr,
    sync::OnceLock,
};

use ployz_core::{
    ContainerAddress, ContainerId, ContainerKind, ContainerObservation, ContainerObservationParts,
    ContainerRuntimeObservation, CopyRotation, HealthObservation, MachineId, Namespace,
    ProxyRoutes, QualifiedService, ResolvedServiceSpec, Routed, RoutesRead, ServiceContainer,
    carried_in_view, is_route_acked, proxy_routes, routes_all, routes_none, serving_containers,
};
use stateright::{Model, Property};

use crate::harness::Variant;

const COPIES: usize = 2;
const PROXIES: usize = 2;
const REPLICAS: usize = 3;
const OLD: CopyAt = CopyAt::Old;
const NEW: CopyAt = CopyAt::New;
const ENTRY: Replica = Replica::Entry;
const DEPENDENT_TARGET: Replica = Replica::P1;

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum CopyAt {
    Old,
    New,
}

impl CopyAt {
    const ALL: [Self; COPIES] = [Self::Old, Self::New];

    const fn index(self) -> usize {
        match self {
            Self::Old => 0,
            Self::New => 1,
        }
    }

    const fn owner(self) -> ProxyAt {
        match self {
            Self::Old => ProxyAt::P1,
            Self::New => ProxyAt::P2,
        }
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum ProxyAt {
    P1,
    P2,
}

impl ProxyAt {
    const ALL: [Self; PROXIES] = [Self::P1, Self::P2];

    const fn index(self) -> usize {
        match self {
            Self::P1 => 0,
            Self::P2 => 1,
        }
    }

    const fn replica(self) -> Replica {
        match self {
            Self::P1 => Replica::P1,
            Self::P2 => Replica::P2,
        }
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Replica {
    P1,
    P2,
    Entry,
}

impl Replica {
    const ALL: [Self; REPLICAS] = [Self::P1, Self::P2, Self::Entry];

    const fn index(self) -> usize {
        match self {
            Self::P1 => 0,
            Self::P2 => 1,
            Self::Entry => 2,
        }
    }

    fn machine(self) -> MachineId {
        MachineId::parse(format!("{:032x}", self.index() + 1)).expect("a Machine id")
    }
}

pub(crate) const G2_PUBLIC: &str =
    "when the run stops the old copy, no proxy's Caddy dials it on a public listener";
pub(crate) const G3_PUBLIC: &str =
    "when the run treats a new publishing copy as routed, every proxy's Caddy dials it";
pub(crate) const WAITS_FINISH: &str =
    "once replication settles and every proxy has passed, no wait of the run is left waiting";
pub(crate) const NO_SPURIOUS_LAST_IN: &str =
    "the owner refuses the run's Out only when no other copy is In and serving";
pub(crate) const RESTART_OUT_ROUTED: &str = "the restart Out rule sets a publishing copy Out only once every proxy dials its newest publishing sibling";
pub(crate) const DEPENDENT_SEES_NEW: &str =
    "a dependent starts only once its target's view lists the new copy In";
pub(crate) const NO_STALE_ROWS: &str =
    "once replication settles, no proxy keeps an ack row for a Service its view does not ack";

const REMOVAL_FINISHES: &str = "a Deploy that removes the hostname finishes";
const ADD_FINISHES: &str = "a Deploy that adds the hostname finishes";
const UNPUBLISHED_FINISHES_UNACKED: &str =
    "a Deploy of an unpublished Service finishes with no ack row in the store";
const UNPUBLISHED_SKIPS: &str = "a wait whose copies publish nothing finishes without reading";
const BOOT_SETS_OUT: &str = "the restart Out rule sets the old copy Out";
const RESTART_DELETES: &str = "a restarted proxy deletes a row it wrote before it restarted";
const DEPENDENT_STARTS: &str = "a dependent of an unpublished Service starts";
const LAGGING_ENTRY_FINISHES: &str = "a hostname removal finishes from an entry that started with neither the old copy's row nor any ack";

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Mutation {
    WriterJudgesRoute,
    JudgesByView,
    ReaderAlwaysAcks,
    OutAskedOnce,
    NoRestartCleanup,
    DependencyReadAtEntry,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) struct PublishedAcks {
    pub(crate) variant: Variant<Mutation>,
    pub(crate) restarts: u8,
}

#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
pub(crate) struct Copies(u8);

impl Copies {
    const fn of(copy: CopyAt) -> Self {
        Self(1 << copy.index())
    }

    const fn has(self, copy: CopyAt) -> bool {
        self.0 & (1 << copy.index()) != 0
    }

    const fn with(self, copy: CopyAt) -> Self {
        Self(self.0 | (1 << copy.index()))
    }

    fn each(self) -> impl Iterator<Item = CopyAt> {
        CopyAt::ALL.into_iter().filter(move |copy| self.has(*copy))
    }

    fn ids(self) -> BTreeSet<ContainerId> {
        self.each().map(container_id).collect()
    }

    fn of_ids<'a>(ids: impl IntoIterator<Item = &'a ContainerId>) -> Self {
        ids.into_iter()
            .fold(Self::default(), |copies, id| copies.with(copy_of(id)))
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Rotation {
    Pending,
    In,
    Out,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Row {
    Absent,
    Live { rotation: Rotation, running: bool },
    Deleted,
}

impl Row {
    const fn is_in(self) -> bool {
        matches!(
            self,
            Self::Live {
                rotation: Rotation::In,
                ..
            }
        )
    }

    const fn serves(self) -> bool {
        matches!(
            self,
            Self::Live {
                rotation: Rotation::In,
                running: true
            }
        )
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) struct View {
    copies: [Row; COPIES],
    acks: [Option<Copies>; PROXIES],
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Memory {
    Absent,
    Unknown,
    Wrote(Copies),
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) struct Proxy {
    route: Option<Copies>,
    memory: Memory,
    dials: Copies,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Run {
    Start,
    Created,
    BroughtIn,
    RoutedNew,
    OwnerListed,
    Refused,
    SentOut,
    Unlisted,
    Stopped,
    Removed,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Boot {
    NotRestarted,
    Due,
    Ran,
}

#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
pub(crate) struct Broke {
    g2: bool,
    g3: bool,
    spurious_last_in: bool,
    restart_out: bool,
    dependent_early: bool,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) struct State {
    publishes: [bool; COPIES],
    copies: [Row; COPIES],
    acks: [Option<Copies>; PROXIES],
    views: [View; REPLICAS],
    proxies: [Proxy; PROXIES],
    run: Run,
    boot: Boot,
    restarts: u8,
    broke: Broke,
    skipped: bool,
    entry_lagged: bool,
    restart_deleted: bool,
    depended: bool,
    dependent_started: bool,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Synced {
    Copy(CopyAt),
    Ack(ProxyAt),
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Action {
    Create,
    BringIn,
    RouteNew,
    OwnerListed,
    SendOut,
    Unlisted,
    Stop,
    Remove,
    Pass(ProxyAt),
    Sync { replica: Replica, row: Synced },
    Restart(ProxyAt),
    BootPass,
    StartDependent,
}

fn container_id(copy: CopyAt) -> ContainerId {
    ContainerId::parse(format!("{:064x}", copy.index() + 1)).expect("a Container id")
}

fn copy_of(id: &ContainerId) -> CopyAt {
    CopyAt::ALL
        .into_iter()
        .find(|copy| container_id(*copy) == *id)
        .expect("a modelled copy")
}

fn service() -> QualifiedService {
    QualifiedService::new(
        Namespace::parse("app").expect("a Namespace"),
        spec(false).name.clone(),
    )
}

fn spec(publishes: bool) -> &'static ResolvedServiceSpec {
    static SPECS: OnceLock<[ResolvedServiceSpec; 2]> = OnceLock::new();
    let specs = SPECS.get_or_init(|| {
        let spec = |ports: serde_json::Value| {
            serde_json::from_value(serde_json::json!({
                "service_id": format!("{:032x}", 0xa),
                "name": "api",
                "mode": { "mode": "replicated", "replicas": 1 },
                "container": { "image": "api", "pull_policy": "missing" },
                "ports": ports,
            }))
            .expect("a resolved spec")
        };
        [
            spec(serde_json::json!([])),
            spec(serde_json::json!([{
                "mode": "ingress", "hostname": "api.example.com", "load_balancer_port": 443,
                "container_port": 80, "http_protocol": "http"
            }])),
        ]
    });
    specs.get(usize::from(publishes)).expect("a spec")
}

fn observation(
    copy: CopyAt,
    rotation: Rotation,
    running: bool,
    publishes: bool,
) -> ContainerObservation {
    ContainerObservation::try_from(ContainerObservationParts {
        rotation: Some(match rotation {
            Rotation::Pending => CopyRotation::Pending,
            Rotation::In => CopyRotation::In,
            Rotation::Out => CopyRotation::Out,
        }),
        r#gen: None,
        container_id: container_id(copy),
        display_name: format!("api-{}", copy.index()),
        created_at_unix_nanos: 0,
        machine_id: copy.owner().replica().machine(),
        namespace: Namespace::parse("app").expect("a Namespace"),
        kind: ContainerKind::ServiceContainer,
        runtime: if running {
            ContainerRuntimeObservation::Running {
                health: HealthObservation::Healthy,
            }
        } else {
            ContainerRuntimeObservation::Exited { code: 0 }
        },
        effective_healthcheck: None,
        resolved_spec: spec(publishes).clone(),
        address: Some(ContainerAddress(Ipv4Addr::new(
            10,
            0,
            0,
            2 + u8::try_from(copy.index()).expect("a copy"),
        ))),
        labels: BTreeMap::new(),
        stopped: false,
        run: None,
        log_driver: None,
        admission: None,
        replaced_by: None,
    })
    .expect("a Container observation")
}

impl View {
    fn copy(&self, copy: CopyAt) -> Row {
        *self.copies.get(copy.index()).expect("a copy")
    }

    fn copy_mut(&mut self, copy: CopyAt) -> &mut Row {
        self.copies.get_mut(copy.index()).expect("a copy")
    }

    fn ack(&self, proxy: ProxyAt) -> Option<Copies> {
        *self.acks.get(proxy.index()).expect("a proxy")
    }

    fn ack_mut(&mut self, proxy: ProxyAt) -> &mut Option<Copies> {
        self.acks.get_mut(proxy.index()).expect("a proxy")
    }
}

impl State {
    fn view(&self, replica: Replica) -> &View {
        self.views.get(replica.index()).expect("a replica")
    }

    fn view_mut(&mut self, replica: Replica) -> &mut View {
        self.views.get_mut(replica.index()).expect("a replica")
    }

    fn proxy(&self, proxy: ProxyAt) -> &Proxy {
        self.proxies.get(proxy.index()).expect("a proxy")
    }

    fn proxy_mut(&mut self, proxy: ProxyAt) -> &mut Proxy {
        self.proxies.get_mut(proxy.index()).expect("a proxy")
    }

    fn ack(&self, proxy: ProxyAt) -> Option<Copies> {
        *self.acks.get(proxy.index()).expect("a proxy")
    }

    fn copy(&self, copy: CopyAt) -> Row {
        *self.copies.get(copy.index()).expect("a copy")
    }

    fn publishes(&self, copy: CopyAt) -> bool {
        *self.publishes.get(copy.index()).expect("a copy")
    }

    fn write_copy(&mut self, copy: CopyAt, row: Row) {
        *self.copies.get_mut(copy.index()).expect("a copy") = row;
        *self.view_mut(copy.owner().replica()).copy_mut(copy) = row;
    }

    fn write_ack(&mut self, proxy: ProxyAt, ack: Option<Copies>) {
        *self.acks.get_mut(proxy.index()).expect("a proxy") = ack;
        *self.view_mut(proxy.replica()).ack_mut(proxy) = ack;
    }

    fn observed(&self, replica: Replica) -> Vec<ContainerObservation> {
        let view = self.view(replica);
        CopyAt::ALL
            .into_iter()
            .filter_map(|copy| match view.copy(copy) {
                Row::Live { rotation, running } => {
                    Some(observation(copy, rotation, running, self.publishes(copy)))
                }
                Row::Absent | Row::Deleted => None,
            })
            .collect()
    }

    fn acked_in(&self, replica: Replica) -> bool {
        is_route_acked(&self.observed(replica), &service())
    }

    fn synced(&self) -> bool {
        Replica::ALL.into_iter().all(|replica| {
            let view = self.view(replica);
            view.copies == self.copies
                && ProxyAt::ALL
                    .into_iter()
                    .all(|proxy| proxy.replica() == replica || view.ack(proxy) == self.ack(proxy))
        })
    }
}

impl PublishedAcks {
    fn mutated(self, mutation: Mutation) -> bool {
        self.variant.proposal() == Some(mutation)
    }

    fn reads_rows(self, state: &State, replica: Replica, judged: Copies) -> bool {
        if self.mutated(Mutation::ReaderAlwaysAcks) {
            return true;
        }
        if self.mutated(Mutation::JudgesByView) {
            return state.acked_in(replica);
        }
        judged.each().any(|copy| state.publishes(copy))
    }

    fn read(self, state: &State, replica: Replica) -> RoutesRead {
        let view = state.view(replica);
        let routes = ProxyAt::ALL
            .into_iter()
            .map(|proxy| {
                let routed = view.ack(proxy).map(|copies| {
                    copies
                        .ids()
                        .into_iter()
                        .map(|copy| (copy, Routed::In))
                        .collect()
                });
                (proxy.replica().machine(), routed)
            })
            .collect();
        RoutesRead {
            routes,
            complete: true,
            ..RoutesRead::default()
        }
    }

    fn waited(
        self,
        state: &State,
        replica: Replica,
        judged: Copies,
        satisfied: impl Fn(&BTreeMap<ContainerId, Routed>) -> bool,
    ) -> bool {
        if !self.reads_rows(state, replica, judged) {
            return true;
        }
        let read = self.read(state, replica);
        read.complete && read.unacked(satisfied).next().is_none()
    }

    fn listed(self, state: &State, replica: Replica, judged: Copies) -> bool {
        let new = Copies::of(NEW).ids();
        self.waited(state, replica, judged, |routed| routes_all(routed, &new))
    }

    fn entry_listed(self, state: &State) -> bool {
        self.listed(state, ENTRY, Copies::of(NEW))
    }

    fn owner_listed(self, state: &State) -> bool {
        self.listed(state, OLD.owner().replica(), Copies::of(OLD))
    }

    fn none_listed(self, state: &State) -> bool {
        let old = Copies::of(OLD).ids();
        self.waited(state, ENTRY, Copies::of(OLD), |routed| {
            routes_none(routed, &old)
        })
    }

    fn dependency_routed(self, state: &State) -> bool {
        if !state.depended || state.publishes(NEW) {
            return true;
        }
        let at = if self.mutated(Mutation::DependencyReadAtEntry) {
            ENTRY
        } else {
            DEPENDENT_TARGET
        };
        state.view(at).copy(NEW).is_in()
    }

    fn guard_needs_acks(self, state: &State, replica: Replica, copy: CopyAt) -> bool {
        if self.mutated(Mutation::JudgesByView) {
            state.acked_in(replica)
        } else {
            state.publishes(copy)
        }
    }

    fn pass(self, state: &State, at: ProxyAt) -> (Proxy, Option<Copies>) {
        let proxy = *state.proxy(at);
        let observed = state.observed(at.replica());
        let containers: Vec<ServiceContainer> = observed
            .iter()
            .cloned()
            .map(|observation| {
                ServiceContainer::try_from(observation).expect("a Service Container")
            })
            .collect();
        let current: ProxyRoutes = proxy
            .route
            .map(|route| {
                let carried: Vec<ServiceContainer> = route
                    .each()
                    .map(|copy| {
                        ServiceContainer::try_from(observation(
                            copy,
                            Rotation::In,
                            true,
                            state.publishes(copy),
                        ))
                        .expect("a Service Container")
                    })
                    .collect();
                (service(), serving_containers(&carried))
            })
            .into_iter()
            .collect();
        let carried = carried_in_view(&current, &containers, &BTreeSet::new());
        let routes = proxy_routes(&containers, |_: &MachineId| false, &carried);
        let route = routes.get(&service()).map(|route| {
            Copies::of_ids(
                route
                    .iter()
                    .map(|serving| &serving.as_observation().container_id),
            )
        });
        let view = state.view(at.replica());
        let runs = |copy: CopyAt| matches!(view.copy(copy), Row::Live { running: true, .. });
        let routed = route.unwrap_or_default();
        let dials = routed
            .each()
            .filter(|copy| state.publishes(*copy) && runs(*copy))
            .fold(Copies::default(), Copies::with);
        let ack = routed
            .each()
            .filter(|copy| !state.publishes(*copy) || runs(*copy))
            .fold(Copies::default(), Copies::with);
        let published = if self.mutated(Mutation::WriterJudgesRoute) {
            routed.each().any(|copy| state.publishes(copy))
        } else {
            state.acked_in(at.replica())
        };
        let wanted = route.is_some() && published;
        let row = state.ack(at);
        let (memory, row) = match (wanted, proxy.memory) {
            (true, Memory::Wrote(wrote)) if wrote == ack => (proxy.memory, row),
            (true, _) => (Memory::Wrote(ack), Some(ack)),
            (false, Memory::Absent) => (Memory::Absent, row),
            (false, Memory::Unknown | Memory::Wrote(_)) => (Memory::Absent, None),
        };
        (
            Proxy {
                route,
                memory,
                dials,
            },
            row,
        )
    }

    fn passes(self, state: &State, at: ProxyAt) -> bool {
        self.pass(state, at) != (*state.proxy(at), state.ack(at))
    }

    fn last_in_allows(self, state: &State) -> bool {
        let owner = OLD.owner().replica();
        let view = state.view(owner);
        let new = view.copy(NEW);
        let owner_says_in = state.copy(NEW).is_in();
        if !new.is_in() || !owner_says_in {
            return false;
        }
        if self.guard_needs_acks(state, owner, OLD) {
            ProxyAt::ALL
                .into_iter()
                .all(|proxy| view.ack(proxy).is_some_and(|ack| ack.has(NEW)))
        } else {
            new.serves() && state.copy(NEW).serves()
        }
    }

    fn boot_sets_out(self, state: &State) -> bool {
        let restarted = OLD.owner();
        let view = state.view(restarted.replica());
        let new = view.copy(NEW);
        if !state.copy(OLD).is_in() || !new.is_in() {
            return false;
        }
        if !self.guard_needs_acks(state, restarted.replica(), OLD) {
            return new.serves() && state.copy(NEW).serves();
        }
        let own = match state.proxy(restarted).memory {
            Memory::Wrote(wrote) => wrote,
            Memory::Absent | Memory::Unknown => Copies::default(),
        };
        own.has(NEW)
            && ProxyAt::ALL
                .into_iter()
                .filter(|proxy| *proxy != restarted)
                .all(|proxy| view.ack(proxy).is_some_and(|ack| ack.has(NEW)))
    }

    fn quiescent(self, state: &State) -> bool {
        state.synced()
            && state.boot != Boot::Due
            && ProxyAt::ALL
                .into_iter()
                .all(|proxy| !self.passes(state, proxy))
    }

    fn waiting(self, state: &State) -> bool {
        match state.run {
            Run::BroughtIn => !self.entry_listed(state) || !self.dependency_routed(state),
            Run::RoutedNew => !self.owner_listed(state),
            Run::OwnerListed => state.copy(OLD).is_in() && !self.last_in_allows(state),
            Run::SentOut => !self.none_listed(state),
            Run::Start
            | Run::Created
            | Run::Refused
            | Run::Unlisted
            | Run::Stopped
            | Run::Removed => false,
        }
    }

    fn every_proxy_dials(state: &State, copy: CopyAt) -> bool {
        state.proxies.iter().all(|proxy| proxy.dials.has(copy))
    }

    fn skips(self, state: &State, replica: Replica, judged: Copies) -> bool {
        self.variant.is_shipped() && !self.reads_rows(state, replica, judged)
    }
}

impl Model for PublishedAcks {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        [(false, false), (false, true), (true, false), (true, true)]
            .into_iter()
            .flat_map(|publishes| {
                let lags = publishes == (true, false);
                [(publishes, false)]
                    .into_iter()
                    .chain(lags.then_some((publishes, true)))
            })
            .map(|((old, new), entry_lags)| {
                let routed = Copies::of(OLD);
                let ack = old.then_some(routed);
                let view = View {
                    copies: [
                        Row::Live {
                            rotation: Rotation::In,
                            running: true,
                        },
                        Row::Absent,
                    ],
                    acks: [ack; PROXIES],
                };
                let entry = if entry_lags {
                    View {
                        copies: [Row::Absent; COPIES],
                        acks: [None; PROXIES],
                    }
                } else {
                    view
                };
                let proxy = Proxy {
                    route: Some(routed),
                    memory: if old {
                        Memory::Wrote(routed)
                    } else {
                        Memory::Absent
                    },
                    dials: if old { routed } else { Copies::default() },
                };
                State {
                    publishes: [old, new],
                    copies: view.copies,
                    acks: view.acks,
                    views: [view, view, entry],
                    proxies: [proxy; PROXIES],
                    run: Run::Start,
                    boot: Boot::NotRestarted,
                    restarts: self.restarts,
                    broke: Broke::default(),
                    skipped: false,
                    entry_lagged: entry_lags,
                    restart_deleted: false,
                    depended: false,
                    dependent_started: false,
                }
            })
            .flat_map(|state| {
                let depended = (!state.publishes(NEW)).then_some(State {
                    depended: true,
                    ..state
                });
                std::iter::once(state).chain(depended)
            })
            .collect()
    }

    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        match state.run {
            Run::Start => actions.push(Action::Create),
            Run::Created => actions.push(Action::BringIn),
            Run::BroughtIn if self.entry_listed(state) && self.dependency_routed(state) => {
                actions.push(Action::RouteNew);
            }
            Run::RoutedNew if self.owner_listed(state) => {
                actions.push(Action::OwnerListed);
            }
            Run::OwnerListed => actions.push(Action::SendOut),
            Run::SentOut if self.none_listed(state) => actions.push(Action::Unlisted),
            Run::Unlisted => actions.push(Action::Stop),
            Run::Stopped => actions.push(Action::Remove),
            Run::BroughtIn | Run::RoutedNew | Run::SentOut | Run::Refused | Run::Removed => {}
        }
        if state.depended
            && !state.dependent_started
            && !matches!(state.run, Run::Start | Run::Created | Run::BroughtIn)
        {
            actions.push(Action::StartDependent);
        }
        for proxy in ProxyAt::ALL {
            if self.passes(state, proxy) {
                actions.push(Action::Pass(proxy));
            }
            if state.restarts > 0 {
                actions.push(Action::Restart(proxy));
            }
        }
        for replica in Replica::ALL {
            let view = state.view(replica);
            for copy in CopyAt::ALL {
                if copy.owner().replica() != replica && view.copy(copy) != state.copy(copy) {
                    actions.push(Action::Sync {
                        replica,
                        row: Synced::Copy(copy),
                    });
                }
            }
            for proxy in ProxyAt::ALL {
                if proxy.replica() != replica && view.ack(proxy) != state.ack(proxy) {
                    actions.push(Action::Sync {
                        replica,
                        row: Synced::Ack(proxy),
                    });
                }
            }
        }
        if state.boot == Boot::Due {
            actions.push(Action::BootPass);
        }
    }

    fn next_state(&self, last: &State, action: Action) -> Option<State> {
        let mut state = *last;
        match action {
            Action::Create => {
                state.write_copy(
                    NEW,
                    Row::Live {
                        rotation: Rotation::Pending,
                        running: true,
                    },
                );
                state.run = Run::Created;
            }
            Action::BringIn => {
                state.write_copy(
                    NEW,
                    Row::Live {
                        rotation: Rotation::In,
                        running: true,
                    },
                );
                state.run = Run::BroughtIn;
            }
            Action::RouteNew => {
                if state.publishes(NEW) && !Self::every_proxy_dials(&state, NEW) {
                    state.broke.g3 = true;
                }
                state.skipped |= self.skips(&state, ENTRY, Copies::of(NEW));
                state.run = Run::RoutedNew;
            }
            Action::OwnerListed => {
                if state.publishes(NEW) && !Self::every_proxy_dials(&state, NEW) {
                    state.broke.g3 = true;
                }
                state.run = Run::OwnerListed;
            }
            Action::SendOut => {
                if !state.copy(OLD).is_in() {
                    state.run = Run::SentOut;
                } else if self.last_in_allows(&state) {
                    state.write_copy(
                        OLD,
                        Row::Live {
                            rotation: Rotation::Out,
                            running: true,
                        },
                    );
                    state.run = Run::SentOut;
                } else if self.mutated(Mutation::OutAskedOnce) {
                    if state.copy(NEW).serves() {
                        state.broke.spurious_last_in = true;
                    }
                    state.run = Run::Refused;
                } else {
                    return None;
                }
            }
            Action::Unlisted => {
                state.skipped |= self.skips(&state, ENTRY, Copies::of(OLD));
                state.run = Run::Unlisted;
            }
            Action::Stop => {
                if state.publishes(OLD) && state.proxies.iter().any(|proxy| proxy.dials.has(OLD)) {
                    state.broke.g2 = true;
                }
                let Row::Live { rotation, .. } = state.copy(OLD) else {
                    return None;
                };
                state.write_copy(
                    OLD,
                    Row::Live {
                        rotation,
                        running: false,
                    },
                );
                state.run = Run::Stopped;
            }
            Action::Remove => {
                state.write_copy(OLD, Row::Deleted);
                state.run = Run::Removed;
            }
            Action::Pass(at) => {
                let wrote_before_restart = state.proxy(at).memory == Memory::Unknown;
                let (proxy, row) = self.pass(&state, at);
                if wrote_before_restart && row.is_none() && state.ack(at).is_some() {
                    state.restart_deleted = true;
                }
                *state.proxy_mut(at) = proxy;
                state.write_ack(at, row);
            }
            Action::Sync { replica, row } => {
                let view = state.view_mut(replica);
                match row {
                    Synced::Copy(copy) => *view.copy_mut(copy) = last.copy(copy),
                    Synced::Ack(proxy) => *view.ack_mut(proxy) = last.ack(proxy),
                }
            }
            Action::Restart(at) => {
                state.restarts -= 1;
                let row = state.ack(at);
                let proxy = state.proxy_mut(at);
                proxy.route = None;
                proxy.memory = if row.is_some() && !self.mutated(Mutation::NoRestartCleanup) {
                    Memory::Unknown
                } else {
                    Memory::Absent
                };
                if at == OLD.owner() && state.boot == Boot::NotRestarted {
                    state.boot = Boot::Due;
                }
            }
            Action::StartDependent => {
                if !state.view(DEPENDENT_TARGET).copy(NEW).is_in() {
                    state.broke.dependent_early = true;
                }
                state.dependent_started = true;
            }
            Action::BootPass => {
                if self.boot_sets_out(&state) {
                    if state.publishes(OLD)
                        && state.publishes(NEW)
                        && !Self::every_proxy_dials(&state, NEW)
                    {
                        state.broke.restart_out = true;
                    }
                    state.write_copy(
                        OLD,
                        Row::Live {
                            rotation: Rotation::Out,
                            running: true,
                        },
                    );
                }
                state.boot = Boot::Ran;
            }
        }
        Some(state)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        vec![
            Property::always(G2_PUBLIC, |_, state: &State| !state.broke.g2),
            Property::always(G3_PUBLIC, |_, state: &State| !state.broke.g3),
            Property::always(WAITS_FINISH, |model: &Self, state: &State| {
                !model.quiescent(state) || !model.waiting(state)
            }),
            Property::always(NO_SPURIOUS_LAST_IN, |_, state: &State| {
                !state.broke.spurious_last_in
            }),
            Property::always(RESTART_OUT_ROUTED, |_, state: &State| {
                !state.broke.restart_out
            }),
            Property::always(DEPENDENT_SEES_NEW, |_, state: &State| {
                !state.broke.dependent_early
            }),
            Property::always(NO_STALE_ROWS, |model: &Self, state: &State| {
                !model.quiescent(state)
                    || ProxyAt::ALL
                        .into_iter()
                        .all(|proxy| state.ack(proxy).is_none() || state.acked_in(proxy.replica()))
            }),
            Property::sometimes(REMOVAL_FINISHES, |_, state: &State| {
                state.publishes == [true, false] && state.run == Run::Removed
            }),
            Property::sometimes(ADD_FINISHES, |_, state: &State| {
                state.publishes == [false, true] && state.run == Run::Removed
            }),
            Property::sometimes(UNPUBLISHED_FINISHES_UNACKED, |_, state: &State| {
                state.publishes == [false, false]
                    && state.run == Run::Removed
                    && state.acks.iter().all(Option::is_none)
            }),
            Property::sometimes(UNPUBLISHED_SKIPS, |_, state: &State| state.skipped),
            Property::sometimes(BOOT_SETS_OUT, |_, state: &State| {
                matches!(
                    state.run,
                    Run::BroughtIn | Run::RoutedNew | Run::OwnerListed
                ) && !state.copy(OLD).is_in()
            }),
            Property::sometimes(RESTART_DELETES, |_, state: &State| state.restart_deleted),
            Property::sometimes(DEPENDENT_STARTS, |_, state: &State| {
                !state.publishes(NEW) && state.dependent_started
            }),
            Property::sometimes(LAGGING_ENTRY_FINISHES, |_, state: &State| {
                state.publishes == [true, false] && state.entry_lagged && state.run == Run::Removed
            }),
        ]
    }
}

fn copies(set: Copies) -> String {
    let named: Vec<String> = set
        .each()
        .map(|copy| format!("C{}", copy.index()))
        .collect();
    format!("{{{}}}", named.join(", "))
}

fn ack(row: Option<Copies>) -> String {
    row.map_or_else(|| "no row".to_owned(), copies)
}

fn name(replica: Replica) -> &'static str {
    match replica {
        Replica::P1 => "P1",
        Replica::P2 => "P2",
        Replica::Entry => "E",
    }
}

fn row(row: Row) -> String {
    match row {
        Row::Absent => "absent".to_owned(),
        Row::Deleted => "deleted".to_owned(),
        Row::Live { rotation, running } => {
            format!("{rotation:?}{}", if running { "" } else { ", stopped" })
        }
    }
}

fn story(path: &[(State, Option<Action>)]) -> String {
    let mut story = String::new();
    if let Some((first, _)) = path.first() {
        let publishes = |copy: CopyAt| {
            if first.publishes(copy) {
                "publishes an Ingress Hostname"
            } else {
                "publishes none"
            }
        };
        let _ = writeln!(story, "  C0 {}, C1 {}", publishes(OLD), publishes(NEW));
        if first.depended {
            let _ = writeln!(story, "  a Service deployed on P1 depends on it");
        }
    }
    for window in path.windows(2) {
        let [(before, Some(action)), (after, _)] = window else {
            continue;
        };
        let line = match *action {
            Action::Create => "the run creates C1 Pending on P2".to_owned(),
            Action::BringIn => "the run brings C1 In".to_owned(),
            Action::RouteNew => "the run reads C1 listed at E".to_owned(),
            Action::OwnerListed => "the run reads C1 listed at P1".to_owned(),
            Action::SendOut => match after.run {
                Run::Refused => "P1 refuses C0's Out: LastIn".to_owned(),
                Run::Start
                | Run::Created
                | Run::BroughtIn
                | Run::RoutedNew
                | Run::OwnerListed
                | Run::SentOut
                | Run::Unlisted
                | Run::Stopped
                | Run::Removed => "the run sends C0 Out".to_owned(),
            },
            Action::Unlisted => "the run reads C0 listed nowhere at E".to_owned(),
            Action::Stop => "the run stops C0".to_owned(),
            Action::Remove => "the run removes C0's row".to_owned(),
            Action::Pass(at) => {
                let proxy = after.proxy(at);
                format!(
                    "{} passes: routes {}, Caddy dials {}, ack {}",
                    name(at.replica()),
                    proxy.route.map_or_else(|| "nothing".to_owned(), copies),
                    copies(proxy.dials),
                    ack(after.ack(at)),
                )
            }
            Action::Sync {
                replica,
                row: Synced::Copy(copy),
            } => format!(
                "{} syncs C{}'s row: {}",
                name(replica),
                copy.index(),
                row(before.copy(copy))
            ),
            Action::Sync {
                replica,
                row: Synced::Ack(proxy),
            } => format!(
                "{} syncs {}'s ack: {}",
                name(replica),
                name(proxy.replica()),
                ack(before.ack(proxy))
            ),
            Action::Restart(at) => format!("{}'s daemon restarts", name(at.replica())),
            Action::StartDependent => "a dependent starts on P1".to_owned(),
            Action::BootPass => {
                if after.copy(OLD) == before.copy(OLD) {
                    "P1's boot pass keeps C0 In".to_owned()
                } else {
                    "P1's boot pass sets C0 Out".to_owned()
                }
            }
        };
        let _ = writeln!(story, "  {line}");
    }
    story
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::{Narrated, breaks, check};
    use stateright::Checker;

    impl Narrated for PublishedAcks {
        fn story(&self, path: &[(State, Option<Action>)]) -> String {
            story(path)
        }
    }

    const SHIPPED: PublishedAcks = PublishedAcks {
        variant: Variant::Shipped,
        restarts: 1,
    };

    fn mutated(mutation: Mutation) -> PublishedAcks {
        PublishedAcks {
            variant: Variant::Proposed(mutation),
            ..SHIPPED
        }
    }

    #[test]
    fn published_acks_keep_every_property() {
        let checker = check(SHIPPED);
        println!("as shipped: {} states", checker.unique_state_count());
        checker.assert_properties();
    }

    #[test]
    fn the_writer_judges_its_view() {
        breaks(mutated(Mutation::WriterJudgesRoute), WAITS_FINISH);
    }

    #[test]
    fn a_wait_judges_its_copies_not_the_view() {
        breaks(mutated(Mutation::JudgesByView), G2_PUBLIC);
    }

    #[test]
    fn the_reader_skips_unpublished_services() {
        breaks(mutated(Mutation::ReaderAlwaysAcks), WAITS_FINISH);
    }

    #[test]
    fn the_run_asks_a_refused_out_again() {
        breaks(mutated(Mutation::OutAskedOnce), NO_SPURIOUS_LAST_IN);
    }

    #[test]
    fn a_dependency_gate_reads_the_targets_view() {
        breaks(mutated(Mutation::DependencyReadAtEntry), DEPENDENT_SEES_NEW);
    }

    #[test]
    fn a_restarted_proxy_reads_its_rows_back() {
        breaks(mutated(Mutation::NoRestartCleanup), NO_STALE_ROWS);
    }
}
