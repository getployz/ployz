//! Every guarantee here holds at the reader's judgment, for every proxy its Machine list
//! names. A list that is incomplete or unread names no proxy it can skip: a wait, LastIn and
//! the boot pass each go on only on a complete list, read fresh.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    net::Ipv4Addr,
    sync::OnceLock,
};

use ployz_core::{
    Asked, ContainerAddress, ContainerId, ContainerKind, ContainerObservation,
    ContainerObservationParts, ContainerRuntimeObservation, CopyRotation, HealthObservation,
    MachineId, MachineName, Namespace, ProxyRoutes, QualifiedService, ResolvedServiceSpec, Routed,
    RoutesRead, ServiceContainer, Unacked, carried_in_view, proxy_routes,
    publishes_hostname_anywhere, routes_all, routes_none, serving_containers,
};
use ployz_decide::{
    caddy_load::RouteEvidence,
    fenced_skip::{PlannedCopies, fenced_retry_has_nothing_stale},
    route_acks::Ackers,
};
use stateright::{Model, Property};

use crate::harness::Variant;

const COPIES: usize = 3;
const PROXIES: usize = 2;
const REPLICAS: usize = 3;
const LANES: usize = 3;
const OLD: CopyAt = CopyAt::Old;
const NEW: CopyAt = CopyAt::New;
const STRAY: CopyAt = CopyAt::Stray;
const ENTRY: Replica = Replica::Entry;
const OWNER: Replica = Replica::P1;
const DEPENDENT_TARGET: Replica = Replica::P1;

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum CopyAt {
    Old,
    New,
    Stray,
}

impl CopyAt {
    const ALL: [Self; COPIES] = [Self::Old, Self::New, Self::Stray];

    const fn index(self) -> usize {
        match self {
            Self::Old => 0,
            Self::New => 1,
            Self::Stray => 2,
        }
    }

    /// `new_on` is where the run put the new copy.
    const fn owner(self, new_on: Replica) -> Replica {
        match self {
            Self::Old | Self::Stray => OWNER,
            Self::New => new_on,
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

    fn of(machine: MachineId) -> Self {
        Self::ALL
            .into_iter()
            .find(|proxy| proxy.replica().machine() == machine)
            .expect("a modelled proxy")
    }

    fn name(self) -> MachineName {
        MachineName::parse(name(self.replica()).to_lowercase()).expect("a Machine name")
    }
}

/// What one Machine's list of proxies holds when a reader there reads it.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Listed {
    Complete,
    Missing(ProxyAt),
    Unread,
}

impl Listed {
    const PARTIAL: [Self; 3] = [
        Self::Missing(ProxyAt::P1),
        Self::Missing(ProxyAt::P2),
        Self::Unread,
    ];

    fn ackers(self) -> Ackers {
        let named = |proxies: &mut dyn Iterator<Item = ProxyAt>| {
            proxies
                .map(|proxy| (proxy.replica().machine(), proxy.name()))
                .collect()
        };
        match self {
            Self::Complete => Ackers::Known(named(&mut ProxyAt::ALL.into_iter())),
            Self::Missing(missing) => Ackers::Incomplete {
                named: named(&mut ProxyAt::ALL.into_iter().filter(|proxy| *proxy != missing)),
                unnamed: vec![missing.replica().machine()],
            },
            Self::Unread => Ackers::Unread,
        }
    }

    /// A reader dials only the proxies its list names with an address.
    fn names(self, proxy: ProxyAt) -> bool {
        match self {
            Self::Complete => true,
            Self::Missing(missing) => proxy != missing,
            Self::Unread => false,
        }
    }
}

const OBSERVERS: [Replica; 2] = [ENTRY, OWNER];

const fn observer_index(observer: Replica) -> usize {
    match observer {
        Replica::Entry => 0,
        Replica::P1 | Replica::P2 => 1,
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

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Reader {
    Entry,
    Owner,
    LastIn,
    Boot,
}

impl Reader {
    const ALL: [Self; 4] = [Self::Entry, Self::Owner, Self::LastIn, Self::Boot];

    const fn bit(self) -> u8 {
        match self {
            Self::Entry => 1,
            Self::Owner => 2,
            Self::LastIn => 4,
            Self::Boot => 8,
        }
    }

    const fn observer(self) -> Replica {
        match self {
            Self::Entry => ENTRY,
            Self::Owner | Self::LastIn | Self::Boot => OWNER,
        }
    }
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum LaneAt {
    EntryP1,
    EntryP2,
    OwnerP2,
}

impl LaneAt {
    const ALL: [Self; LANES] = [Self::EntryP1, Self::EntryP2, Self::OwnerP2];

    const fn index(self) -> usize {
        match self {
            Self::EntryP1 => 0,
            Self::EntryP2 => 1,
            Self::OwnerP2 => 2,
        }
    }

    const fn observer(self) -> Replica {
        match self {
            Self::EntryP1 | Self::EntryP2 => ENTRY,
            Self::OwnerP2 => OWNER,
        }
    }

    const fn proxy(self) -> ProxyAt {
        match self {
            Self::EntryP1 => ProxyAt::P1,
            Self::EntryP2 | Self::OwnerP2 => ProxyAt::P2,
        }
    }

    fn of(observer: Replica, proxy: ProxyAt) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|lane| lane.observer() == observer && lane.proxy() == proxy)
    }
}

pub(crate) const G2_PUBLIC: &str =
    "when the run stops the old copy after its unlisting, no proxy dials it on a public listener";
pub(crate) const G3_PUBLIC: &str =
    "when a wait of the run reads a new publishing copy routed, every proxy dials it";
pub(crate) const WAITS_FINISH: &str = "once replication settles, every reader's Machine list is complete, every proxy has passed, and every reader has heard each proxy's current answer, no wait of the run is left waiting";
pub(crate) const NO_SPURIOUS_LAST_IN: &str =
    "the run gives up its Out only when no other copy is In and serving";
pub(crate) const RESTART_OUT_ROUTED: &str = "the restart Out rule sets a publishing copy Out only once every proxy dials its newest publishing sibling";
pub(crate) const DEPENDENT_SEES_NEW: &str =
    "a dependent starts only once its target's view lists the new copy In";
pub(crate) const LAST_IN_FRESH: &str =
    "LastIn lets an Out through only on answers read after the Out was asked";
pub(crate) const RETRIES_ON_NEW_EVIDENCE: &str =
    "an Out LastIn refused for its routes is sent again only once LastIn's answers changed";
pub(crate) const GIVES_UP_AFTER_A_CONFIRMATION: &str =
    "the run's wait gives up on silent proxies only once a proxy dials the new copy";
pub(crate) const FENCED_SKIP_KNOWN: &str = "when the run stops the old copy without its unlisting, no proxy routes a copy the plan never saw";

pub(crate) const DOOR_STAYS: &str =
    "every proxy always dials a copy that runs, one on a Server that was cut off included";

const KEPT_FOR_THE_SILENT: &str = "while a Server is cut off the others dial only the new copy, and its own proxy still dials the old one, which runs out of rotation";
const KEPT_THEN_REMOVED: &str =
    "the copy kept running past a gap goes once every proxy has dropped it";
const NOT_BESIDE: &str = "an old copy with no new one beside it stays In while a Server is cut off";
const REMOVAL_FINISHES: &str = "a Deploy that removes the hostname finishes";
const ADD_FINISHES: &str = "a Deploy that adds the hostname finishes";
const GIVES_UP: &str = "the run's wait gives up on a silent proxy once another confirms";
const UNPUBLISHED_SKIPS: &str = "a wait whose copies publish nothing finishes without reading";
const BOOT_SETS_OUT: &str = "the restart Out rule sets the old copy Out";
const DEPENDENT_STARTS: &str = "a dependent of an unpublished Service starts";
const LAGGING_ENTRY_FINISHES: &str =
    "a hostname removal finishes from an entry that started without the old copy's row";
const LATE_READ_SET_ASIDE: &str =
    "a read sent before a reader's floor arrives after it and doesn't count for it";
const FINISHES_PAST_A_PARTIAL_LIST: &str = "a hostname removal finishes once a Machine list that went incomplete or unread while the run waited is read whole again";
const FENCED_SKIPS: &str = "a fenced run stops the old copy without its unlisting";
const STRAY_HOLDS_THE_SKIP: &str =
    "a fenced run that read the stray copy routed finishes through its unlisting";

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Mutation {
    JudgesByView,
    OutAskedOnce,
    DependencyReadAtEntry,
    RestartAnswersEmpty,
    UnsureAsNew,
    CountsAnyRead,
    SkipTrustsUnknownCopies,
    LastInReusesEarlierReads,
    RetriesOnUnchangedEvidence,
    SilenceConfirms,
    TrustsIncomplete,
    UnreadWaivesAcks,
    /// A silent Server's proxy holds back no Out, wherever the new copy runs.
    OutPastSilenceAnywhere,
    /// The run stops the copy it keeps for a silent Server.
    KeptCopyStopped,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) struct PublishedAcks {
    pub(crate) variant: Variant<Mutation>,
    pub(crate) restarts: u8,
    pub(crate) lapses: u8,
    pub(crate) entry_restarts: u8,
    pub(crate) silent: bool,
    pub(crate) doubts: bool,
    pub(crate) fenced: bool,
    /// P2's Server is cut off before the run starts and may heal at any time. It runs no
    /// copy of its own: the new one is on P1's Machine, beside the old, or on E's. Here a
    /// Machine takes another's copies in one scan, as it does (`Request::fetch` in
    /// ployzd-core's owners/refresh.rs). The other runs take them one by one, which is weaker.
    pub(crate) cut: bool,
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
pub(crate) enum Question {
    Copies(Copies),
    Every,
}

impl Question {
    fn asked(self) -> Asked {
        match self {
            Self::Copies(copies) => Asked::Copies(copies.ids()),
            Self::Every => Asked::Every,
        }
    }

    fn of(asked: &Asked) -> Self {
        match asked {
            Asked::Copies(ids) => Self::Copies(Copies::of_ids(ids)),
            Asked::Every => Self::Every,
        }
    }
}

type Known = Option<[Option<Routed>; COPIES]>;

fn decided(known: Known) -> RouteEvidence<QualifiedService, ContainerId> {
    let Some(routed) = known else {
        return RouteEvidence::Unknown;
    };
    RouteEvidence::Bounded(BTreeMap::from([(service(), routed_map(routed))]))
}

fn known(evidence: &RouteEvidence<QualifiedService, ContainerId>) -> Known {
    let RouteEvidence::Bounded(routes) = evidence else {
        return None;
    };
    Some(projected(routes.get(&service())))
}

fn projected(routed: Option<&BTreeMap<ContainerId, Routed>>) -> [Option<Routed>; COPIES] {
    CopyAt::ALL.map(|copy| routed.and_then(|routed| routed.get(&container_id(copy)).copied()))
}

fn routed_map(routed: [Option<Routed>; COPIES]) -> BTreeMap<ContainerId, Routed> {
    CopyAt::ALL
        .into_iter()
        .zip(routed)
        .filter_map(|(copy, routed)| Some((container_id(copy), routed?)))
        .collect()
}

fn settled(acked: Option<Copies>) -> Known {
    let routes: BTreeMap<QualifiedService, BTreeSet<ContainerId>> = acked
        .map(|acked| (service(), acked.ids()))
        .into_iter()
        .collect();
    known(&RouteEvidence::settled(&routes))
}

fn widened(evidence: Known, acked: Option<Copies>) -> Known {
    let next: BTreeMap<QualifiedService, BTreeSet<ContainerId>> = acked
        .map(|acked| (service(), acked.ids()))
        .into_iter()
        .collect();
    known(&decided(evidence).widened(&next))
}

fn answer(evidence: Known, question: Question) -> Known {
    let mut answer = decided(evidence).answer(&BTreeMap::from([(service(), question.asked())]))?;
    Some(projected(answer.remove(&service()).as_ref()))
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Heard {
    Failed,
    Answered(Known),
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) struct Read {
    fresh: u8,
    asked: Question,
    heard: Heard,
}

#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
pub(crate) struct Lane {
    flight: Option<Read>,
    newest: Option<Read>,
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
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) struct Proxy {
    route: Option<Copies>,
    dials: Copies,
    evidence: Known,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Run {
    Start,
    Created,
    BroughtIn,
    RoutedNew,
    OwnerListed,
    Refused,
    Fencing,
    SentOut,
    Unlisted,
    Stopped,
    Removed,
    Gapped,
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
    fenced_unknown: bool,
    last_in_stale: bool,
    blind_retry: bool,
    gave_up_blind: bool,
    door_shut: bool,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) struct State {
    publishes: [bool; COPIES],
    copies: [Row; COPIES],
    views: [View; REPLICAS],
    proxies: [Proxy; PROXIES],
    lanes: [Lane; LANES],
    listed: [Listed; 2],
    snapshot: Copies,
    run: Run,
    boot: Boot,
    restarts: u8,
    lapses: u8,
    entry_restarts: u8,
    broke: Broke,
    fenced: bool,
    skipped: bool,
    skipped_wait: bool,
    entry_lagged: bool,
    depended: bool,
    dependent_started: bool,
    late_set_aside: bool,
    lapsed_waiting: bool,
    refused_on: Option<Evidence>,
    new_on: Replica,
    /// P2's Server hears no other Machine and answers none.
    cut: bool,
    old_left_running_out: bool,
}

/// What LastIn read of each proxy for the new copy: `None` for a proxy its list doesn't
/// name, else its answer, if one counts.
type Evidence = [Option<Option<Option<Routed>>>; PROXIES];

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Outcome {
    Settled,
    Doubt { took: bool },
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum Action {
    Create,
    BringIn,
    RouteNew,
    GiveUp,
    KeepOut,
    Heal,
    OwnerListed,
    SendOut,
    Fence,
    Unlisted,
    Stop,
    Remove,
    Pass(ProxyAt, Outcome),
    Sync { replica: Replica, copy: CopyAt },
    Restart(ProxyAt),
    RestartEntry,
    Lapse(Replica, Listed),
    Relearn(Replica),
    Send(LaneAt),
    Deliver(LaneAt),
    Lose(LaneAt),
    BootPass,
    StartDependent,
}

struct Next {
    route: Option<Copies>,
    dials: Copies,
    acked: Option<Copies>,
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
    (copy, owner): (CopyAt, Replica),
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
        machine_id: owner.machine(),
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
        handed_off: None,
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

    fn lane(&self, lane: LaneAt) -> &Lane {
        self.lanes.get(lane.index()).expect("a lane")
    }

    fn lane_mut(&mut self, lane: LaneAt) -> &mut Lane {
        self.lanes.get_mut(lane.index()).expect("a lane")
    }

    fn listed(&self, observer: Replica) -> Listed {
        *self
            .listed
            .get(observer_index(observer))
            .expect("an observer")
    }

    fn listed_mut(&mut self, observer: Replica) -> &mut Listed {
        self.listed
            .get_mut(observer_index(observer))
            .expect("an observer")
    }

    fn copy(&self, copy: CopyAt) -> Row {
        *self.copies.get(copy.index()).expect("a copy")
    }

    fn publishes(&self, copy: CopyAt) -> bool {
        *self.publishes.get(copy.index()).expect("a copy")
    }

    fn owner(&self, copy: CopyAt) -> Replica {
        copy.owner(self.new_on)
    }

    fn write_copy(&mut self, copy: CopyAt, row: Row) {
        *self.copies.get_mut(copy.index()).expect("a copy") = row;
        *self.view_mut(self.owner(copy)).copy_mut(copy) = row;
    }

    fn cut_off(&self, replica: Replica) -> bool {
        self.cut && replica == Replica::P2
    }

    fn observed(&self, replica: Replica) -> Vec<ContainerObservation> {
        let view = self.view(replica);
        CopyAt::ALL
            .into_iter()
            .filter_map(|copy| match view.copy(copy) {
                Row::Live { rotation, running } => {
                    let at = (copy, self.owner(copy));
                    Some(observation(at, rotation, running, self.publishes(copy)))
                }
                Row::Absent | Row::Deleted => None,
            })
            .collect()
    }

    fn acked_in(&self, replica: Replica) -> bool {
        publishes_hostname_anywhere(&self.observed(replica), &service())
    }

    fn synced(&self) -> bool {
        self.views.iter().all(|view| view.copies == self.copies)
    }

    fn floor(&mut self, reader: Reader) {
        for lane in LaneAt::ALL {
            if lane.observer() != reader.observer() {
                continue;
            }
            let lane = self.lane_mut(lane);
            for read in [&mut lane.flight, &mut lane.newest].into_iter().flatten() {
                read.fresh &= !reader.bit();
            }
        }
    }

    fn forget_stale_reads(&mut self) {
        for lane in &mut self.lanes {
            if lane.newest.is_some_and(|read| read.fresh == 0) {
                lane.newest = None;
            }
            if let Some(read) = &mut lane.flight
                && read.fresh == 0
            {
                read.heard = Heard::Failed;
            }
        }
    }

    fn every_proxy_dials(&self, copy: CopyAt) -> bool {
        ProxyAt::ALL
            .into_iter()
            .all(|proxy| self.proxy(proxy).dials.has(copy))
    }
}

impl PublishedAcks {
    fn mutated(self, mutation: Mutation) -> bool {
        self.variant.proposal() == Some(mutation)
    }

    fn reads(self, state: &State, replica: Replica, judged: CopyAt) -> bool {
        if self.mutated(Mutation::JudgesByView) {
            return state.acked_in(replica);
        }
        state.publishes(judged)
    }

    fn question(self, state: &State, reader: Reader) -> Option<Question> {
        let new = Question::Copies(Copies::of(NEW));
        match reader {
            Reader::Entry => match state.run {
                Run::BroughtIn => self.reads(state, ENTRY, NEW).then_some(new),
                Run::Fencing => Some(Question::Every),
                Run::SentOut => self
                    .reads(state, ENTRY, OLD)
                    .then_some(Question::Copies(Copies::of(OLD))),
                Run::Start
                | Run::Created
                | Run::RoutedNew
                | Run::OwnerListed
                | Run::Refused
                | Run::Unlisted
                | Run::Stopped
                | Run::Removed
                | Run::Gapped => None,
            },
            Reader::Owner => {
                (state.run == Run::RoutedNew && self.reads(state, OWNER, OLD)).then_some(new)
            }
            Reader::LastIn => (matches!(state.run, Run::OwnerListed | Run::Gapped)
                && state.copy(OLD).is_in()
                && self.reads(state, OWNER, OLD))
            .then_some(new),
            Reader::Boot => {
                (state.boot == Boot::Due && self.reads(state, OWNER, OLD)).then_some(new)
            }
        }
    }

    fn questions(self, state: &State) -> [Option<Question>; 4] {
        Reader::ALL.map(|reader| self.question(state, reader))
    }

    fn heard(
        self,
        state: &State,
        reader: Reader,
        proxy: ProxyAt,
    ) -> Option<BTreeMap<ContainerId, Routed>> {
        let question = self.question(state, reader)?;
        let Some(lane) = LaneAt::of(reader.observer(), proxy) else {
            return answer(state.proxy(proxy).evidence, question).map(routed_map);
        };
        let read = state.lane(lane).newest?;
        let reused = reader == Reader::LastIn && self.mutated(Mutation::LastInReusesEarlierReads);
        let counts = self.mutated(Mutation::CountsAnyRead)
            || ((reused || read.fresh & reader.bit() != 0)
                && read.asked.asked().covers(&question.asked()));
        if !counts {
            return None;
        }
        match read.heard {
            Heard::Failed => None,
            Heard::Answered(known) => known.map(routed_map),
        }
    }

    /// As `read_live_routes` builds it: every Machine the reader's list names, heard only
    /// from those with an address, complete only on a whole list.
    fn read(self, state: &State, reader: Reader) -> RoutesRead {
        let listed = state.listed(reader.observer());
        let ackers = listed.ackers();
        RoutesRead {
            routes: ackers
                .listed()
                .map(|machine| {
                    let proxy = ProxyAt::of(machine);
                    let heard = listed
                        .names(proxy)
                        .then(|| self.heard(state, reader, proxy))
                        .flatten();
                    (machine, heard)
                })
                .collect(),
            complete: self.mutated(Mutation::TrustsIncomplete) || ackers.complete(),
            token: None,
            held_up_by: Vec::new(),
        }
    }

    fn waited(
        self,
        state: &State,
        reader: Reader,
        satisfied: impl Fn(&BTreeMap<ContainerId, Routed>) -> bool,
    ) -> bool {
        if self.question(state, reader).is_none() {
            return true;
        }
        let read = self.read(state, reader);
        read.complete && read.unacked(satisfied).next().is_none()
    }

    fn entry_listed(self, state: &State) -> bool {
        let new = Copies::of(NEW).ids();
        self.waited(state, Reader::Entry, |routed| routes_all(routed, &new))
    }

    fn entry_confirmed(self, state: &State) -> bool {
        let new = Copies::of(NEW).ids();
        let read = self.read(state, Reader::Entry);
        if !read.complete {
            return false;
        }
        if self.mutated(Mutation::SilenceConfirms) {
            let stale: BTreeSet<MachineId> = read
                .unacked(|routed| routes_all(routed, &new))
                .filter_map(|unacked| match unacked {
                    Unacked::Stale(machine) => Some(machine),
                    Unacked::Unanswered(_) => None,
                })
                .collect();
            return read.routes.keys().any(|machine| !stale.contains(machine));
        }
        read.acked(|routed| routes_all(routed, &new))
            .next()
            .is_some()
    }

    fn owner_listed(self, state: &State) -> bool {
        let new = Copies::of(NEW).ids();
        self.waited(state, Reader::Owner, |routed| routes_all(routed, &new))
    }

    fn none_listed(self, state: &State) -> bool {
        let old = Copies::of(OLD).ids();
        self.waited(state, Reader::Entry, |routed| routes_none(routed, &old))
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

    /// As LastIn and the boot pass judge it: a whole list, and every proxy it names
    /// confirming the new copy.
    fn new_copy_holds(self, state: &State, reader: Reader) -> bool {
        let new = state.view(OWNER).copy(NEW);
        if !new.is_in() || !state.copy(NEW).is_in() {
            return false;
        }
        if self.question(state, reader).is_none() {
            return new.serves() && state.copy(NEW).serves();
        }
        let ackers = state.listed(reader.observer()).ackers();
        if self.mutated(Mutation::UnreadWaivesAcks) && ackers == Ackers::Unread {
            return true;
        }
        let new = container_id(NEW);
        let read = self.read(state, reader);
        let acked = |machine: &MachineId| {
            read.routes
                .get(machine)
                .and_then(Option::as_ref)
                .is_some_and(|routed| routed.get(&new).is_some_and(Routed::confirmed))
        };
        let beside = state.new_on == OWNER || self.mutated(Mutation::OutPastSilenceAnywhere);
        let silent: Vec<MachineName> = (ProxyAt::ALL.into_iter())
            .filter(|proxy| reader == Reader::LastIn && state.cut_off(proxy.replica()))
            .map(ProxyAt::name)
            .collect();
        ackers.complete() && ackers.holding_back(acked, beside, &silent).is_empty()
    }

    /// LastIn's sibling checks pass, so a refusal is for the new copy's routes.
    fn siblings_confirmed(self, state: &State) -> bool {
        state.view(OWNER).copy(NEW).is_in()
            && state.copy(NEW).is_in()
            && self.question(state, Reader::LastIn).is_some()
    }

    fn last_in_evidence(self, state: &State) -> Evidence {
        let new = container_id(NEW);
        let listed = state.listed(OWNER);
        ProxyAt::ALL.map(|proxy| {
            listed.names(proxy).then(|| {
                self.heard(state, Reader::LastIn, proxy)
                    .map(|routed| routed.get(&new).copied())
            })
        })
    }

    fn last_in_allows(self, state: &State) -> bool {
        self.new_copy_holds(state, Reader::LastIn)
    }

    fn boot_sets_out(self, state: &State) -> bool {
        state.copy(OLD).is_in() && self.new_copy_holds(state, Reader::Boot)
    }

    fn fence_skips(self, state: &State) -> bool {
        let read = self.read(state, Reader::Entry);
        let planned = PlannedCopies {
            planned_in: Copies::of(OLD).ids(),
            retiring: Copies::of(OLD).ids(),
            in_snapshot: state.snapshot.ids(),
        };
        let mut brought_in = Copies::of(NEW).ids();
        if self.mutated(Mutation::SkipTrustsUnknownCopies) {
            brought_in.extend(read.routes.values().flatten().flat_map(BTreeMap::keys));
        }
        fenced_retry_has_nothing_stale(&read, &planned, &brought_in)
    }

    fn next_pass(state: &State, at: ProxyAt) -> Next {
        let proxy = state.proxy(at);
        let containers: Vec<ServiceContainer> = state
            .observed(at.replica())
            .into_iter()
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
                            (copy, state.owner(copy)),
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
        Next {
            route,
            dials: routed
                .each()
                .filter(|copy| state.publishes(*copy) && runs(*copy))
                .fold(Copies::default(), Copies::with),
            acked: route.map(|_| {
                routed
                    .each()
                    .filter(|copy| !state.publishes(*copy) || runs(*copy))
                    .fold(Copies::default(), Copies::with)
            }),
        }
    }

    fn passes(state: &State, at: ProxyAt) -> bool {
        let proxy = state.proxy(at);
        let next = Self::next_pass(state, at);
        (next.route, next.dials, settled(next.acked)) != (proxy.route, proxy.dials, proxy.evidence)
    }

    fn heard_current(self, state: &State) -> bool {
        LaneAt::ALL.into_iter().all(|at| {
            let lane = state.lane(at);
            lane.flight.is_none()
                && Reader::ALL.into_iter().all(|reader| {
                    reader.observer() != at.observer()
                        || self.question(state, reader).is_none_or(|question| {
                            lane.newest.is_some_and(|read| {
                                read.fresh & reader.bit() != 0
                                    && read.asked.asked().covers(&question.asked())
                                    && read.heard
                                        == Heard::Answered(answer(
                                            state.proxy(at.proxy()).evidence,
                                            read.asked,
                                        ))
                            })
                        })
                })
        })
    }

    fn quiescent(self, state: &State) -> bool {
        state.synced()
            && state.boot != Boot::Due
            && state
                .listed
                .iter()
                .all(|listed| *listed == Listed::Complete)
            && ProxyAt::ALL
                .into_iter()
                .all(|proxy| !Self::passes(state, proxy))
            && self.heard_current(state)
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
            | Run::Fencing
            | Run::Unlisted
            | Run::Stopped
            | Run::Removed
            | Run::Gapped => false,
        }
    }

    fn init(self, publishes: [bool; COPIES], entry_lags: bool) -> State {
        let [old, ..] = publishes;
        let live_in = Row::Live {
            rotation: Rotation::In,
            running: true,
        };
        let view = View {
            copies: [live_in, Row::Absent, Row::Absent],
        };
        let entry = if entry_lags {
            View {
                copies: [Row::Absent; COPIES],
            }
        } else {
            view
        };
        let routed = Copies::of(OLD);
        let proxy = Proxy {
            route: Some(routed),
            dials: if old { routed } else { Copies::default() },
            evidence: settled(Some(routed)),
        };
        State {
            publishes,
            copies: view.copies,
            views: [view, view, entry],
            proxies: [proxy; PROXIES],
            lanes: [Lane::default(); LANES],
            listed: [Listed::Complete; 2],
            snapshot: routed,
            run: Run::Start,
            boot: Boot::NotRestarted,
            restarts: self.restarts,
            lapses: self.lapses,
            entry_restarts: self.entry_restarts,
            broke: Broke::default(),
            fenced: false,
            skipped: false,
            skipped_wait: false,
            entry_lagged: entry_lags,
            depended: false,
            dependent_started: false,
            late_set_aside: false,
            lapsed_waiting: false,
            refused_on: None,
            new_on: Replica::P2,
            cut: false,
            old_left_running_out: false,
        }
    }

    fn cut_init(self, new_on: Replica) -> State {
        State {
            new_on,
            cut: true,
            ..self.init([true; COPIES], false)
        }
    }

    fn fenced_init(self) -> State {
        let mut state = self.init([true; COPIES], false);
        let gone = Row::Live {
            rotation: Rotation::Out,
            running: false,
        };
        state.write_copy(STRAY, gone);
        *state.view_mut(Replica::P2).copy_mut(STRAY) = Row::Live {
            rotation: Rotation::In,
            running: true,
        };
        let routed = Copies::of(OLD).with(STRAY);
        *state.proxy_mut(ProxyAt::P2) = Proxy {
            route: Some(routed),
            dials: routed,
            evidence: settled(Some(routed)),
        };
        state.fenced = true;
        state
    }
}

impl Model for PublishedAcks {
    type State = State;
    type Action = Action;

    fn init_states(&self) -> Vec<State> {
        if self.fenced {
            return vec![self.fenced_init()];
        }
        if self.cut {
            return vec![self.cut_init(OWNER), self.cut_init(ENTRY)];
        }
        [(false, false), (false, true), (true, false), (true, true)]
            .into_iter()
            .flat_map(|(old, new)| {
                let lags = (old, new) == (true, false);
                [false]
                    .into_iter()
                    .chain(lags.then_some(true))
                    .map(move |entry_lags| self.init([old, new, false], entry_lags))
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
            Run::BroughtIn
                if self.question(state, Reader::Entry).is_some() && self.entry_confirmed(state) =>
            {
                actions.push(Action::GiveUp);
            }
            Run::RoutedNew if self.owner_listed(state) => actions.push(Action::OwnerListed),
            Run::OwnerListed
                if self.mutated(Mutation::RetriesOnUnchangedEvidence)
                    || state.refused_on != Some(self.last_in_evidence(state)) =>
            {
                actions.push(Action::SendOut);
            }
            Run::Gapped
                if state.publishes(OLD)
                    && state.copy(OLD).is_in()
                    && self.last_in_allows(state) =>
            {
                actions.push(Action::KeepOut);
            }
            Run::Fencing => actions.push(Action::Fence),
            Run::SentOut
                if self.none_listed(state)
                    || (state.old_left_running_out && self.mutated(Mutation::KeptCopyStopped)) =>
            {
                actions.push(Action::Unlisted);
            }
            Run::Unlisted => actions.push(Action::Stop),
            Run::Stopped => actions.push(Action::Remove),
            Run::BroughtIn
            | Run::RoutedNew
            | Run::OwnerListed
            | Run::SentOut
            | Run::Refused
            | Run::Removed
            | Run::Gapped => {}
        }
        if state.depended
            && !state.dependent_started
            && !matches!(state.run, Run::Start | Run::Created | Run::BroughtIn)
        {
            actions.push(Action::StartDependent);
        }
        for proxy in ProxyAt::ALL {
            if Self::passes(state, proxy) {
                actions.push(Action::Pass(proxy, Outcome::Settled));
                if self.doubts {
                    actions.push(Action::Pass(proxy, Outcome::Doubt { took: true }));
                    actions.push(Action::Pass(proxy, Outcome::Doubt { took: false }));
                }
            }
            if state.restarts > 0 {
                actions.push(Action::Restart(proxy));
            }
        }
        for observer in OBSERVERS {
            if state.listed(observer) != Listed::Complete {
                actions.push(Action::Relearn(observer));
            } else if state.lapses > 0 {
                for partial in Listed::PARTIAL {
                    actions.push(Action::Lapse(observer, partial));
                }
            }
        }
        if state.entry_restarts > 0 {
            actions.push(Action::RestartEntry);
        }
        if state.cut {
            actions.push(Action::Heal);
        }
        let questions = self.questions(state);
        for at in LaneAt::ALL {
            let lane = state.lane(at);
            match lane.flight {
                None => {
                    if Reader::ALL
                        .into_iter()
                        .zip(questions)
                        .any(|(reader, question)| {
                            reader.observer() == at.observer() && question.is_some()
                        })
                    {
                        actions.push(Action::Send(at));
                    }
                }
                Some(_) => {
                    actions.push(Action::Deliver(at));
                    if self.silent {
                        actions.push(Action::Lose(at));
                    }
                }
            }
        }
        for replica in Replica::ALL {
            if state.cut_off(replica) {
                continue;
            }
            let view = state.view(replica);
            for copy in CopyAt::ALL {
                if state.owner(copy) != replica && view.copy(copy) != state.copy(copy) {
                    actions.push(Action::Sync { replica, copy });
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
                if state.publishes(NEW) && !state.every_proxy_dials(NEW) {
                    state.broke.g3 = true;
                }
                state.skipped |=
                    self.variant.is_shipped() && self.question(&state, Reader::Entry).is_none();
                state.run = Run::RoutedNew;
            }
            Action::GiveUp => {
                state.broke.gave_up_blind |= !ProxyAt::ALL
                    .into_iter()
                    .any(|proxy| state.proxy(proxy).dials.has(NEW));
                state.run = Run::Gapped;
            }
            Action::KeepOut => {
                state.write_copy(
                    OLD,
                    Row::Live {
                        rotation: Rotation::Out,
                        running: true,
                    },
                );
                state.old_left_running_out = !self.cut || state.cut;
                state.run = Run::SentOut;
            }
            Action::Heal => state.cut = false,
            Action::OwnerListed => {
                if self.question(&state, Reader::Owner).is_some()
                    && state.publishes(NEW)
                    && !state.every_proxy_dials(NEW)
                {
                    state.broke.g3 = true;
                }
                state.run = Run::OwnerListed;
            }
            Action::SendOut => {
                if self.last_in_allows(&state) {
                    state.broke.last_in_stale |= self.question(&state, Reader::LastIn).is_some()
                        && state.listed(OWNER).names(ProxyAt::P2)
                        && LaneAt::of(OWNER, ProxyAt::P2)
                            .and_then(|lane| state.lane(lane).newest)
                            .is_some_and(|read| read.fresh & Reader::LastIn.bit() == 0);
                    state.write_copy(
                        OLD,
                        Row::Live {
                            rotation: Rotation::Out,
                            running: true,
                        },
                    );
                    state.run = if state.fenced {
                        Run::Fencing
                    } else {
                        Run::SentOut
                    };
                } else if self.mutated(Mutation::OutAskedOnce) {
                    if state.copy(NEW).serves() {
                        state.broke.spurious_last_in = true;
                    }
                    state.run = Run::Refused;
                } else if self.siblings_confirmed(&state) {
                    let evidence = self.last_in_evidence(&state);
                    state.broke.blind_retry |= state.refused_on == Some(evidence);
                    state.refused_on = Some(evidence);
                } else {
                    return None;
                }
            }
            Action::Fence => {
                if self.fence_skips(&state) {
                    state.skipped_wait = true;
                    state.run = Run::Unlisted;
                } else {
                    state.run = Run::SentOut;
                }
            }
            Action::Unlisted => {
                state.skipped |=
                    self.variant.is_shipped() && self.question(&state, Reader::Entry).is_none();
                state.run = Run::Unlisted;
            }
            Action::Stop => {
                let judged: Vec<&Proxy> = ProxyAt::ALL
                    .iter()
                    .map(|proxy| state.proxy(*proxy))
                    .collect();
                if state.skipped_wait {
                    state.broke.fenced_unknown |= judged.iter().any(|proxy| {
                        proxy.dials.has(STRAY) || proxy.route.is_some_and(|route| route.has(STRAY))
                    });
                } else {
                    state.broke.g2 |=
                        state.publishes(OLD) && judged.iter().any(|proxy| proxy.dials.has(OLD));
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
            Action::Pass(at, outcome) => {
                let next = Self::next_pass(&state, at);
                let unsure = self.mutated(Mutation::UnsureAsNew);
                let proxy = state.proxy_mut(at);
                match outcome {
                    Outcome::Settled => {
                        *proxy = Proxy {
                            route: next.route,
                            dials: next.dials,
                            evidence: settled(next.acked),
                        };
                    }
                    Outcome::Doubt { took } => {
                        if took {
                            proxy.dials = next.dials;
                        }
                        proxy.evidence = if unsure {
                            settled(next.acked)
                        } else {
                            widened(proxy.evidence, next.acked)
                        };
                    }
                }
            }
            Action::Sync { replica, copy } => {
                for synced in CopyAt::ALL {
                    if synced == copy || (self.cut && state.owner(synced) == state.owner(copy)) {
                        *state.view_mut(replica).copy_mut(synced) = last.copy(synced);
                    }
                }
            }
            Action::Restart(at) => {
                state.restarts -= 1;
                let empty = self.mutated(Mutation::RestartAnswersEmpty);
                let proxy = state.proxy_mut(at);
                proxy.route = None;
                proxy.evidence = empty.then_some([None; COPIES]);
                if at.replica() == OWNER {
                    for lane in LaneAt::ALL {
                        if lane.observer() == OWNER {
                            *state.lane_mut(lane) = Lane::default();
                        }
                    }
                    if state.boot == Boot::NotRestarted {
                        state.boot = Boot::Due;
                    }
                }
            }
            Action::RestartEntry => {
                state.entry_restarts -= 1;
                for lane in LaneAt::ALL {
                    if lane.observer() == ENTRY {
                        *state.lane_mut(lane) = Lane::default();
                    }
                }
            }
            Action::Lapse(observer, partial) => {
                state.lapses -= 1;
                state.lapsed_waiting |= self.waiting(&state);
                *state.listed_mut(observer) = partial;
            }
            Action::Relearn(observer) => {
                *state.listed_mut(observer) = Listed::Complete;
            }
            Action::Send(at) => {
                let questions = self.questions(&state);
                let (fresh, asked) = Reader::ALL
                    .into_iter()
                    .zip(questions)
                    .filter(|(reader, _)| reader.observer() == at.observer())
                    .filter_map(|(reader, question)| Some((reader.bit(), question?.asked())))
                    .fold((0, None::<Asked>), |(fresh, asked), (bit, question)| {
                        let joined = match asked {
                            Some(asked) => asked.joined(&question),
                            None => question,
                        };
                        (fresh | bit, Some(joined))
                    });
                let asked = Question::of(&asked?);
                let heard = if state.cut_off(at.proxy().replica()) {
                    Heard::Failed
                } else {
                    Heard::Answered(answer(state.proxy(at.proxy()).evidence, asked))
                };
                state.lane_mut(at).flight = Some(Read {
                    fresh,
                    asked,
                    heard,
                });
            }
            Action::Deliver(at) => {
                let read = state.lane_mut(at).flight.take();
                if let Some(read) = read {
                    state.late_set_aside |= Reader::ALL.into_iter().any(|reader| {
                        reader.observer() == at.observer()
                            && read.fresh & reader.bit() == 0
                            && self.question(&state, reader).is_some_and(|question| {
                                read.asked.asked().covers(&question.asked())
                            })
                    });
                }
                state.lane_mut(at).newest = read;
            }
            Action::Lose(at) => {
                let lane = state.lane_mut(at);
                lane.newest = lane.flight.take().map(|read| Read {
                    heard: Heard::Failed,
                    ..read
                });
            }
            Action::StartDependent => {
                if !state.view(DEPENDENT_TARGET).copy(NEW).is_in() {
                    state.broke.dependent_early = true;
                }
                state.dependent_started = true;
            }
            Action::BootPass => {
                if self.boot_sets_out(&state) {
                    if state.publishes(OLD) && state.publishes(NEW) && !state.every_proxy_dials(NEW)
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
        state.broke.door_shut |= self.cut
            && ProxyAt::ALL.into_iter().any(|proxy| {
                let runs = |copy| matches!(state.copy(copy), Row::Live { running: true, .. });
                !state.proxy(proxy).dials.each().any(runs)
            });
        let (before, after) = (self.questions(last), self.questions(&state));
        for ((reader, before), after) in Reader::ALL.into_iter().zip(before).zip(after) {
            if after.is_none() || after != before {
                state.floor(reader);
            }
        }
        if !self.mutated(Mutation::CountsAnyRead)
            && !self.mutated(Mutation::LastInReusesEarlierReads)
        {
            state.forget_stale_reads();
        }
        Some(state)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        let mut properties = vec![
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
            Property::always(FENCED_SKIP_KNOWN, |_, state: &State| {
                !state.broke.fenced_unknown
            }),
            Property::always(LAST_IN_FRESH, |_, state: &State| !state.broke.last_in_stale),
            Property::always(RETRIES_ON_NEW_EVIDENCE, |_, state: &State| {
                !state.broke.blind_retry
            }),
            Property::always(GIVES_UP_AFTER_A_CONFIRMATION, |_, state: &State| {
                !state.broke.gave_up_blind
            }),
            Property::sometimes(LATE_READ_SET_ASIDE, |_, state: &State| state.late_set_aside),
        ];
        if self.fenced {
            properties.extend([
                Property::sometimes(FENCED_SKIPS, |_, state: &State| {
                    state.skipped_wait && state.run == Run::Removed
                }),
                Property::sometimes(STRAY_HOLDS_THE_SKIP, |_, state: &State| {
                    !state.skipped_wait && state.run == Run::Removed
                }),
            ]);
            return properties;
        }
        if self.cut {
            properties.extend([
                Property::always(DOOR_STAYS, |_, state: &State| !state.broke.door_shut),
                Property::sometimes(KEPT_FOR_THE_SILENT, |_, state: &State| {
                    let dials = |proxy| state.proxy(proxy).dials;
                    state.old_left_running_out
                        && state.cut
                        && dials(ProxyAt::P1) == Copies::of(NEW)
                        && dials(ProxyAt::P2) == Copies::of(OLD)
                }),
                Property::sometimes(KEPT_THEN_REMOVED, |_, state: &State| {
                    state.old_left_running_out && state.run == Run::Removed
                }),
                Property::sometimes(NOT_BESIDE, |_, state: &State| {
                    state.new_on != OWNER && state.cut && state.run == Run::Gapped
                }),
            ]);
            return properties;
        }
        properties.extend([
            Property::sometimes(REMOVAL_FINISHES, |_, state: &State| {
                state.publishes == [true, false, false] && state.run == Run::Removed
            }),
            Property::sometimes(ADD_FINISHES, |_, state: &State| {
                state.publishes == [false, true, false] && state.run == Run::Removed
            }),
            Property::sometimes(UNPUBLISHED_SKIPS, |_, state: &State| state.skipped),
            Property::sometimes(GIVES_UP, |_, state: &State| state.run == Run::Gapped),
            Property::sometimes(KEPT_THEN_REMOVED, |_, state: &State| {
                state.old_left_running_out && state.run == Run::Removed
            }),
            Property::sometimes(DEPENDENT_STARTS, |_, state: &State| {
                !state.publishes(NEW) && state.dependent_started
            }),
            Property::sometimes(LAGGING_ENTRY_FINISHES, |_, state: &State| {
                state.publishes == [true, false, false]
                    && state.entry_lagged
                    && state.run == Run::Removed
            }),
        ]);
        if self.restarts > 0 {
            properties.push(Property::sometimes(BOOT_SETS_OUT, |_, state: &State| {
                matches!(
                    state.run,
                    Run::BroughtIn | Run::RoutedNew | Run::OwnerListed
                ) && !state.copy(OLD).is_in()
            }));
        }
        if self.lapses > 0 {
            properties.push(Property::sometimes(
                FINISHES_PAST_A_PARTIAL_LIST,
                |_, state: &State| {
                    state.publishes(OLD) && state.lapsed_waiting && state.run == Run::Removed
                },
            ));
        }
        properties
    }
}

fn copies(set: Copies) -> String {
    let named: Vec<String> = set
        .each()
        .map(|copy| format!("C{}", copy.index()))
        .collect();
    format!("{{{}}}", named.join(", "))
}

fn known_as(known: Known) -> String {
    let Some(routed) = known else {
        return "unknown".to_owned();
    };
    let named: Vec<String> = CopyAt::ALL
        .into_iter()
        .zip(routed)
        .filter_map(|(copy, routed)| {
            Some(match routed? {
                Routed::In => format!("C{}", copy.index()),
                Routed::DnsOnly => format!("DNS C{}", copy.index()),
                Routed::PossiblyIn => format!("C{}?", copy.index()),
            })
        })
        .collect();
    format!("{{{}}}", named.join(", "))
}

fn question_as(question: Question) -> String {
    match question {
        Question::Copies(asked) => copies(asked),
        Question::Every => "every copy".to_owned(),
    }
}

fn name(replica: Replica) -> &'static str {
    match replica {
        Replica::P1 => "P1",
        Replica::P2 => "P2",
        Replica::Entry => "E",
    }
}

fn lane_as(lane: LaneAt) -> String {
    format!(
        "{}'s lane to {}",
        name(lane.observer()),
        name(lane.proxy().replica())
    )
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
        if first.fenced {
            let _ = writeln!(
                story,
                "  the plan fences C0's retirement; C2 is an earlier run's stopped copy that P2 still routes and the plan never saw"
            );
        }
    }
    for window in path.windows(2) {
        let [(before, Some(action)), (after, _)] = window else {
            continue;
        };
        let line = match *action {
            Action::Create => format!("the run creates C1 Pending on {}", name(after.new_on)),
            Action::BringIn => "the run brings C1 In".to_owned(),
            Action::RouteNew => "the run reads C1 routed at E".to_owned(),
            Action::GiveUp => "the run gives up on E's silent proxies".to_owned(),
            Action::KeepOut => {
                "P1's LastIn lets the run send C0 Out, and the run keeps it running".to_owned()
            }
            Action::Heal => "P2's Server is reachable again".to_owned(),
            Action::OwnerListed => "the run reads C1 routed at P1".to_owned(),
            Action::SendOut => match after.run {
                Run::Refused => "P1 refuses C0's Out: LastIn".to_owned(),
                Run::Start
                | Run::Created
                | Run::BroughtIn
                | Run::RoutedNew
                | Run::OwnerListed
                | Run::Fencing
                | Run::SentOut
                | Run::Unlisted
                | Run::Stopped
                | Run::Removed
                | Run::Gapped => "P1's LastIn lets the run send C0 Out".to_owned(),
            },
            Action::Fence => {
                if after.skipped_wait {
                    "E's fenced read covers retries: the run skips the unlisting".to_owned()
                } else {
                    "E's fenced read doesn't cover retries: the run waits for the unlisting"
                        .to_owned()
                }
            }
            Action::Unlisted => "the run reads C0 routed by no proxy at E".to_owned(),
            Action::Stop => "the run stops C0".to_owned(),
            Action::Remove => "the run removes C0's row".to_owned(),
            Action::Pass(at, outcome) => {
                let proxy = after.proxy(at);
                let how = match outcome {
                    Outcome::Settled => "settles",
                    Outcome::Doubt { took: true } => "loads in doubt, and Caddy took it",
                    Outcome::Doubt { took: false } => "loads in doubt, and Caddy didn't take it",
                };
                format!(
                    "{} passes and {how}: Caddy dials {}, answers {}",
                    name(at.replica()),
                    copies(proxy.dials),
                    known_as(proxy.evidence),
                )
            }
            Action::Sync { replica, copy } => format!(
                "{} syncs C{}'s row: {}",
                name(replica),
                copy.index(),
                row(before.copy(copy))
            ),
            Action::Restart(at) => format!(
                "{}'s daemon restarts; Caddy keeps dialing {}",
                name(at.replica()),
                copies(after.proxy(at).dials)
            ),
            Action::RestartEntry => "E's daemon restarts and drops its lanes".to_owned(),
            Action::Lapse(observer, partial) => format!(
                "{}'s Machine list reads {}",
                name(observer),
                match partial {
                    Listed::Complete => "whole".to_owned(),
                    Listed::Missing(proxy) => format!("without {}", name(proxy.replica())),
                    Listed::Unread => "unread".to_owned(),
                }
            ),
            Action::Relearn(observer) => format!("{}'s Machine list reads whole", name(observer)),
            Action::Send(at) => {
                let read = after.lane(at).flight.expect("a read in flight");
                let heard = match read.heard {
                    Heard::Answered(known) => known_as(known),
                    Heard::Failed => "nothing".to_owned(),
                };
                format!(
                    "{} asks about {}; {} will answer {heard}",
                    lane_as(at),
                    question_as(read.asked),
                    name(at.proxy().replica()),
                )
            }
            Action::Deliver(at) => format!("{}'s answer arrives", lane_as(at)),
            Action::Lose(at) => format!("{}'s read gets no answer", lane_as(at)),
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
        restarts: 0,
        lapses: 0,
        entry_restarts: 0,
        silent: false,
        doubts: false,
        fenced: false,
        cut: false,
    };
    const CUT: PublishedAcks = PublishedAcks {
        cut: true,
        ..SHIPPED
    };

    fn mutated(mutation: Mutation, model: PublishedAcks) -> PublishedAcks {
        PublishedAcks {
            variant: Variant::Proposed(mutation),
            ..model
        }
    }

    fn holds(model: PublishedAcks, what: &str) {
        let checker = check(model);
        println!("{what}: {} states", checker.unique_state_count());
        checker.assert_properties();
    }

    #[test]
    fn live_answers_keep_every_property_across_restarts() {
        holds(
            PublishedAcks {
                restarts: 1,
                entry_restarts: 1,
                ..SHIPPED
            },
            "restarts",
        );
    }

    #[test]
    fn live_answers_keep_every_property_while_reads_go_unanswered() {
        holds(
            PublishedAcks {
                silent: true,
                ..SHIPPED
            },
            "silent reads",
        );
    }

    #[test]
    fn live_answers_keep_every_property_across_loads_in_doubt() {
        holds(
            PublishedAcks {
                doubts: true,
                ..SHIPPED
            },
            "loads in doubt",
        );
    }

    #[test]
    fn live_answers_keep_every_property_while_a_machine_list_is_partial() {
        holds(
            PublishedAcks {
                lapses: 1,
                ..SHIPPED
            },
            "a partial Machine list",
        );
    }

    #[test]
    fn live_answers_keep_every_property_while_silent_and_partial() {
        holds(
            PublishedAcks {
                lapses: 1,
                silent: true,
                ..SHIPPED
            },
            "silent reads and a partial Machine list",
        );
    }

    #[test]
    fn a_fenced_skip_keeps_every_property() {
        holds(
            PublishedAcks {
                fenced: true,
                ..SHIPPED
            },
            "fenced",
        );
    }

    #[test]
    fn a_fenced_skip_keeps_every_property_past_a_partial_list() {
        holds(
            PublishedAcks {
                fenced: true,
                lapses: 1,
                ..SHIPPED
            },
            "fenced and a partial Machine list",
        );
    }

    #[test]
    fn a_fenced_skip_keeps_every_property_across_loads_in_doubt() {
        holds(
            PublishedAcks {
                fenced: true,
                doubts: true,
                ..SHIPPED
            },
            "fenced and in doubt",
        );
    }

    #[test]
    fn a_server_cut_off_keeps_its_door_while_the_others_drop_the_old_copy() {
        holds(CUT, "a Server cut off");
    }

    #[test]
    fn an_out_past_a_silent_proxy_needs_the_new_copy_beside_it() {
        breaks(mutated(Mutation::OutPastSilenceAnywhere, CUT), DOOR_STAYS);
    }

    #[test]
    fn a_copy_kept_for_a_silent_proxy_keeps_running() {
        breaks(mutated(Mutation::KeptCopyStopped, CUT), G2_PUBLIC);
    }

    #[test]
    fn a_wait_judges_its_copies_not_the_view() {
        breaks(mutated(Mutation::JudgesByView, SHIPPED), G2_PUBLIC);
    }

    #[test]
    fn the_run_asks_a_refused_out_again() {
        breaks(
            mutated(Mutation::OutAskedOnce, SHIPPED),
            NO_SPURIOUS_LAST_IN,
        );
    }

    #[test]
    fn a_dependency_gate_reads_the_targets_view() {
        breaks(
            mutated(Mutation::DependencyReadAtEntry, SHIPPED),
            DEPENDENT_SEES_NEW,
        );
    }

    #[test]
    fn a_restarted_proxy_answers_unknown() {
        breaks(
            mutated(
                Mutation::RestartAnswersEmpty,
                PublishedAcks {
                    restarts: 1,
                    ..SHIPPED
                },
            ),
            G2_PUBLIC,
        );
    }

    #[test]
    fn a_load_in_doubt_answers_both_configs() {
        breaks(
            mutated(
                Mutation::UnsureAsNew,
                PublishedAcks {
                    doubts: true,
                    ..SHIPPED
                },
            ),
            G2_PUBLIC,
        );
    }

    #[test]
    fn a_refused_out_waits_for_new_answers() {
        breaks(
            mutated(Mutation::RetriesOnUnchangedEvidence, SHIPPED),
            RETRIES_ON_NEW_EVIDENCE,
        );
    }

    #[test]
    fn last_in_judges_only_reads_sent_after_the_out_was_asked() {
        breaks(
            mutated(Mutation::LastInReusesEarlierReads, SHIPPED),
            LAST_IN_FRESH,
        );
    }

    #[test]
    fn silence_is_never_a_confirmation() {
        breaks(
            mutated(
                Mutation::SilenceConfirms,
                PublishedAcks {
                    silent: true,
                    ..SHIPPED
                },
            ),
            GIVES_UP_AFTER_A_CONFIRMATION,
        );
    }

    #[test]
    fn a_wait_finishes_only_on_a_whole_machine_list() {
        breaks(
            mutated(
                Mutation::TrustsIncomplete,
                PublishedAcks {
                    lapses: 1,
                    ..SHIPPED
                },
            ),
            G2_PUBLIC,
        );
    }

    #[test]
    fn an_unread_machine_list_waives_no_proxy() {
        breaks(
            mutated(
                Mutation::UnreadWaivesAcks,
                PublishedAcks {
                    restarts: 1,
                    lapses: 1,
                    ..SHIPPED
                },
            ),
            RESTART_OUT_ROUTED,
        );
    }

    #[test]
    fn a_reader_counts_only_reads_it_asked_for_since_its_floor() {
        breaks(mutated(Mutation::CountsAnyRead, SHIPPED), G2_PUBLIC);
    }

    #[test]
    fn a_fenced_skip_needs_every_routed_copy_known() {
        breaks(
            mutated(
                Mutation::SkipTrustsUnknownCopies,
                PublishedAcks {
                    fenced: true,
                    ..SHIPPED
                },
            ),
            FENCED_SKIP_KNOWN,
        );
    }
}
