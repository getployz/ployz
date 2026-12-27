use std::collections::{BTreeMap, BTreeSet};
use std::ops::ControlFlow;
use std::time::Duration;

use ployz_core::{
    AnonymousVolumes, Asked, ContainerId, ContainerKind, ContainerLocator, ContainerNotFoundReason,
    ContainerNow, ContainerObservation, ContainerRefusal, ContainerRefusalReason, ContainerWant,
    CopyRotation, DeploymentLogId, Drain, EnsuredContainer, HandoffOutcome, HandoffsRestored,
    HealthVerdict, LastInRefused, MachineId, QualifiedService, RestoreStep, RouteQuestion, Routed,
    RoutesRead, RpcError, RpcErrorCode, RunRotation, RunTarget, SlotKey, StopOptions, Unacked,
    routes_all, routes_none,
};
use serde::Serialize;
use serde_json::json;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::CopyLifecycle;
use super::machine_calls::Observer;
use ployz_core::error_chain::{then_sentence, with_reason};
pub use ployz_decide::fenced_skip::{PlannedCopies, fenced_retry_has_nothing_stale};

pub const ACK_POLL: Duration = Duration::from_millis(50);
pub const ROUTE_WITHIN: Duration = Duration::from_secs(5);
const LAST_IN_BACKOFF: Duration = Duration::from_secs(1);
const LAST_IN_BACKOFF_CAP: Duration = Duration::from_secs(16);
/// How long a restart that withdrew its copy waits for a Deploy's lease to end before it
/// gives up on bringing the copy back.
const LEASE_WAIT: Duration = Duration::from_secs(30 * 60);
const LEASE_POLL: Duration = Duration::from_secs(1);

#[must_use]
pub fn budget(left: Duration) -> u32 {
    u32::try_from(left.as_millis()).unwrap_or(u32::MAX)
}
/// How long a proxy may stay silent once every other proxy has confirmed a route change
/// before its Server counts as a gap. A live proxy that missed the change still rereads
/// the store on its 30 s safety tick, so two ticks covers a slow load; a stopped or
/// wedged one never acks, and holding the rest of the Deploy for it to [`ACK_WAIT`] helps
/// nobody. A gap keeps every old copy the silent proxy may still route.
pub const STRAGGLER_WAIT: Duration = Duration::from_secs(60);
pub use ployz_core::ACK_WAIT;
pub const UNANSWERED_READS_FOR: Duration = Duration::from_secs(30);

#[must_use]
pub fn unanswered_read(error: &RpcError) -> bool {
    error.code == RpcErrorCode::Unavailable || error.target_unanswered() || error.timed_out()
}

#[must_use]
pub fn fresh_run() -> DeploymentLogId {
    DeploymentLogId::parse(uuid::Uuid::new_v4().simple().to_string())
        .expect("a simple uuid is a deployment log id")
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Copy {
    pub machine_id: MachineId,
    pub service: QualifiedService,
    pub container_id: ContainerId,
    pub rotation: CopyRotation,
    pub publishes_hostname: bool,
}

impl Copy {
    #[must_use]
    pub fn observed(observation: &ContainerObservation) -> Self {
        Self {
            machine_id: observation.machine_id,
            service: observation.identity(),
            container_id: observation.container_id,
            rotation: observation.rotation().clone(),
            publishes_hostname: observation.resolved_spec.publishes_hostname(),
        }
    }

    /// A Pending copy was never routed, so it is removed without a drain.
    #[must_use]
    pub fn drains(&self) -> bool {
        self.rotation != CopyRotation::Pending
    }

    fn locator(&self) -> ContainerLocator {
        ContainerLocator::Id(self.container_id)
    }
}

#[derive(Debug)]
pub enum BroughtIn {
    In(Box<ContainerObservation>),
    NotIn { health: Option<HealthVerdict> },
    Refused(ContainerRefusal),
}

/// Why a copy asked In is not In.
#[derive(Debug)]
pub enum NotIn {
    /// It ran but did not come In; the verdict is what its health check said, if it did.
    Health(Option<HealthVerdict>),
    /// A newer copy is In, so this one is superseded.
    OlderThanIn(ContainerRefusal),
    Refused(ContainerRefusal),
}

impl BroughtIn {
    pub fn not_in(self) -> Result<(), NotIn> {
        self.into_observation().map(|_| ())
    }

    pub fn into_observation(self) -> Result<ContainerObservation, NotIn> {
        match self {
            BroughtIn::In(observation) => Ok(*observation),
            BroughtIn::NotIn { health } => Err(NotIn::Health(health)),
            BroughtIn::Refused(refusal)
                if refusal.reason == ContainerRefusalReason::OlderThanIn =>
            {
                Err(NotIn::OlderThanIn(refusal))
            }
            BroughtIn::Refused(refusal) => Err(NotIn::Refused(refusal)),
        }
    }
}

pub async fn bring_in<C: CopyLifecycle>(
    client: &C,
    copy: &Copy,
    run: Option<DeploymentLogId>,
    by: Option<&DeploymentLogId>,
) -> Result<BroughtIn, RpcError> {
    let want = ContainerWant::Running {
        container: RunTarget::Existing(copy.locator()),
        rotation: RunRotation::In {
            run,
            expect: Some(copy.rotation.clone()),
        },
        run: by.cloned(),
    };
    let answer = client.ensure_unsettled(&copy.machine_id, want).await;
    match answer {
        Ok(EnsuredContainer::Ensured { now, health, .. }) => Ok(match now.present() {
            Some(observed) if *observed.rotation() == CopyRotation::In => {
                BroughtIn::In(Box::new(observed.clone()))
            }
            _ => BroughtIn::NotIn { health },
        }),
        Ok(EnsuredContainer::Refused { refusal, .. }) => Ok(BroughtIn::Refused(refusal)),
        Err(error) if error.target_unanswered() => {
            let details = client
                .inspect_container(&copy.machine_id, &copy.container_id)
                .await
                .map_err(|_| error)?;
            if *details.container.rotation() == CopyRotation::In {
                Ok(BroughtIn::In(Box::new(details.container)))
            } else {
                Ok(BroughtIn::NotIn { health: None })
            }
        }
        Err(error) => Err(error),
    }
}

#[derive(Debug, Eq, PartialEq)]
pub enum Waited {
    Done,
    TimedOut(Unconfirmed),
    /// Every proxy confirmed but those on gap Servers: the wait's own, and any that
    /// stayed silent for [`STRAGGLER_WAIT`] after the others confirmed.
    Gapped(Unconfirmed),
    Cancelled,
}

/// Why a rotation did not finish. A site says it in its own words; this is the split.
#[derive(Debug, thiserror::Error)]
pub enum RotationFailure {
    #[error("{}", .0.message)]
    Refused(ContainerRefusal),
    #[error("the proxies on {} did not confirm", listed(&.0.machines))]
    NotConfirmed(Unconfirmed),
    #[error("the wait for its proxies was cancelled")]
    Cancelled,
}

impl Unconfirmed {
    /// Whether every proxy left is one that gave no answer, as on a Server that is off.
    #[must_use]
    pub fn only_silent(&self) -> bool {
        !self.machines.is_empty() && self.machines == self.unanswered
    }

    /// Why a copy these proxies didn't confirm was left, naming each Machine by `name`.
    pub fn left_reason(&self, name: impl Fn(&MachineId) -> String) -> String {
        // Every proxy in the read confirmed, but the read did not name every live Machine.
        if self.machines.is_empty() {
            return "the route set did not name every live Machine".into();
        }
        let named = |machines: &[MachineId]| {
            let names: Vec<String> = machines.iter().map(&name).collect();
            names.join(", ")
        };
        let mut reason = format!("proxy on {} did not confirm", named(&self.machines));
        if !self.held_up_by.is_empty() {
            let servers = named(&self.held_up_by);
            reason.push_str(&format!(": Ployz isn't answering on {servers}"));
        }
        reason
    }
}

/// Why a copy was left when a call to its Machine, named `machine`, failed with `error`
/// unanswered or unavailable, which says the Machine may be away. None when the error
/// says something else, whose own message is the reason.
#[must_use]
pub fn did_not_answer(machine: &str, error: &RpcError) -> Option<String> {
    (error.code == RpcErrorCode::Unavailable || error.target_unanswered())
        .then(|| format!("{machine} did not answer"))
}

impl Waited {
    /// A wait that ended at its gap Servers is as unconfirmed as one that timed out; a
    /// site that treats the gap differently matches on the wait itself.
    pub fn failure(self) -> Result<(), RotationFailure> {
        match self {
            Waited::Done => Ok(()),
            Waited::TimedOut(unconfirmed) | Waited::Gapped(unconfirmed) => {
                Err(RotationFailure::NotConfirmed(unconfirmed))
            }
            Waited::Cancelled => Err(RotationFailure::Cancelled),
        }
    }
}

/// The live Machines whose proxy had not confirmed when the wait ended.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Unconfirmed {
    pub machines: Vec<MachineId>,
    /// Those whose proxy row never arrived: the only ones that may be away.
    pub unanswered: Vec<MachineId>,
    /// The Machines every proxy waited on, as [`RoutesRead::held_up_by`].
    pub held_up_by: Vec<MachineId>,
}

pub async fn wait_listed<C: CopyLifecycle>(
    client: &C,
    copy: &Copy,
    cancellation: &CancellationToken,
) -> Result<Waited, RpcError> {
    wait_listed_beside(
        client,
        Observer::Machine(copy.machine_id),
        &copy.service,
        &Listed::of(copy),
        &BTreeSet::new(),
        cancellation,
    )
    .await
}

pub struct Listed {
    pub ids: BTreeSet<ContainerId>,
    pub publishes_hostname: bool,
}

impl Listed {
    #[must_use]
    pub fn of(copy: &Copy) -> Self {
        Self {
            ids: BTreeSet::from([copy.container_id]),
            publishes_hostname: copy.publishes_hostname,
        }
    }
}

/// [`wait_listed`] as `observer` reads the acks, the entry when `None`, that ends at
/// [`Waited::Gapped`] once only `gaps`' proxies are unconfirmed. A gap Server is one this
/// Deploy already reports unobserved, such as an Up one whose daemon the entry couldn't
/// dial: nothing there writes its ack.
pub async fn wait_listed_beside<C: CopyLifecycle>(
    client: &C,
    observer: Observer,
    service: &QualifiedService,
    copies: &Listed,
    gaps: &BTreeSet<MachineId>,
    cancellation: &CancellationToken,
) -> Result<Waited, RpcError> {
    wait_listed_until(
        client,
        observer,
        service,
        copies,
        gaps,
        cancellation,
        Instant::now() + ACK_WAIT,
    )
    .await
}

/// [`wait_listed_beside`] that gives up at `deadline`, for a caller whose next step shares it.
pub async fn wait_listed_until<C: CopyLifecycle>(
    client: &C,
    observer: Observer,
    service: &QualifiedService,
    copies: &Listed,
    gaps: &BTreeSet<MachineId>,
    cancellation: &CancellationToken,
    deadline: Instant,
) -> Result<Waited, RpcError> {
    if !copies.publishes_hostname {
        return Ok(Waited::Done);
    }
    wait_routes(
        client,
        observer,
        service,
        &copies.ids,
        |routed| routes_all(routed, &copies.ids),
        gaps,
        &BTreeSet::new(),
        cancellation,
        deadline,
    )
    .await
}

pub async fn wait_none_listed<C: CopyLifecycle>(
    client: &C,
    service: &QualifiedService,
    copies: &Listed,
    cancellation: &CancellationToken,
) -> Result<Waited, RpcError> {
    if !copies.publishes_hostname {
        return Ok(Waited::Done);
    }
    wait_routes(
        client,
        Observer::Entry,
        service,
        &copies.ids,
        |routed| routes_none(routed, &copies.ids),
        &BTreeSet::new(),
        &BTreeSet::new(),
        cancellation,
        Instant::now() + ACK_WAIT,
    )
    .await
}

pub async fn wait_unlisted<C: CopyLifecycle>(
    client: &C,
    copy: &Copy,
    cancellation: &CancellationToken,
) -> Result<Waited, RpcError> {
    if !copy.publishes_hostname {
        return Ok(Waited::Done);
    }
    let copies = BTreeSet::from([copy.container_id]);
    wait_routes(
        client,
        Observer::Machine(copy.machine_id),
        &copy.service,
        &copies,
        |routed| routes_none(routed, &copies),
        &BTreeSet::new(),
        &BTreeSet::new(),
        cancellation,
        Instant::now() + ACK_WAIT,
    )
    .await
}

/// [`wait_unlisted`] that is done without the proxies of Servers that are off or cut off.
/// `copy`'s own Server has no link to those, so no request reaches `copy` through them.
/// One that answers again is waited on like any other.
async fn wait_unlisted_or_cut_off<C: CopyLifecycle>(
    client: &C,
    copy: &Copy,
    cancellation: &CancellationToken,
) -> Result<Waited, RpcError> {
    if !copy.publishes_hostname {
        return Ok(Waited::Done);
    }
    let deadline = Instant::now() + ACK_WAIT;
    let copies = BTreeSet::from([copy.container_id]);
    let wait = |cut_off| {
        let copies = &copies;
        async move {
            wait_routes(
                client,
                Observer::Machine(copy.machine_id),
                &copy.service,
                copies,
                |routed| routes_none(routed, copies),
                &BTreeSet::new(),
                cut_off,
                cancellation,
                deadline,
            )
            .await
        }
    };
    let none = BTreeSet::new();
    let cut_off = {
        let mut waited = std::pin::pin!(wait(&none));
        let cut_off = async {
            loop {
                tokio::time::sleep(ROUTE_WITHIN).await;
                let cut_off = client.servers_cut_off().await;
                if !cut_off.is_empty() {
                    break cut_off;
                }
            }
        };
        tokio::select! {
            biased;
            waited = &mut waited => return waited,
            cut_off = cut_off => cut_off,
        }
    };
    wait(&cut_off).await
}

#[expect(
    clippy::too_many_arguments,
    reason = "each wait names its copies, what it waits for and where it reads"
)]
async fn wait_routes<C: CopyLifecycle>(
    client: &C,
    observer: Observer,
    service: &QualifiedService,
    copies: &BTreeSet<ContainerId>,
    satisfied: impl Fn(&BTreeMap<ContainerId, Routed>) -> bool,
    gaps: &BTreeSet<MachineId>,
    cut_off: &BTreeSet<MachineId>,
    cancellation: &CancellationToken,
    deadline: Instant,
) -> Result<Waited, RpcError> {
    let mut question = RouteQuestion {
        token: None,
        service: service.clone(),
        asked: Asked::Copies(copies.clone()),
        satisfied: BTreeSet::new(),
        budget_ms: budget(deadline.saturating_duration_since(Instant::now())),
        proxies: BTreeSet::new(),
    };
    let mut confirmed = BTreeSet::new();
    let mut progressed = Instant::now();
    let mut heard = Heard::default();
    loop {
        let asked = Instant::now();
        question.budget_ms = budget(deadline.saturating_duration_since(asked));
        let read = tokio::select! {
            biased;
            () = cancellation.cancelled() => return Ok(Waited::Cancelled),
            () = tokio::time::sleep_until(deadline) => return heard.out_of_time(),
            read = client.poll_routes(observer, &question) => read,
        };
        let read = match read {
            Ok(read) => read,
            Err(error) if !unanswered_read(&error) => return Err(error),
            Err(error) => {
                if let ControlFlow::Break(end) = heard.unanswered(error, asked, observer, deadline)
                {
                    return end;
                }
                client.route_read_unanswered(observer);
                tokio::select! {
                    () = tokio::time::sleep_until(asked + ACK_POLL) => {}
                    () = cancellation.cancelled() => return Ok(Waited::Cancelled),
                }
                continue;
            }
        };
        let waiting = still_waiting(&read, &satisfied);
        question.token = read.token;
        question.satisfied = read.acked(&satisfied).collect();
        for machine in &question.satisfied {
            if confirmed.insert(*machine) {
                progressed = Instant::now();
            }
        }
        if read.complete && waiting.machines.is_empty() {
            return Ok(Waited::Done);
        }
        // Some proxy took the change, so it replicated: the ones still silent past
        // their bound are stopped or wedged, not slow.
        let stragglers = !confirmed.is_empty() && progressed.elapsed() >= STRAGGLER_WAIT;
        if read.complete && waiting.only_silent() && all_in(&waiting.machines, cut_off) {
            return Ok(Waited::Done);
        }
        if read.complete && (stragglers || all_in(&waiting.machines, gaps)) {
            // A gap Server is away even when its stale row arrived.
            let away = waiting.machines.clone();
            return Ok(Waited::Gapped(Unconfirmed {
                machines: away.clone(),
                unanswered: away,
                held_up_by: Vec::new(),
            }));
        }
        if Instant::now() >= deadline {
            return Ok(Waited::TimedOut(waiting));
        }
        heard.answered(waiting);
        // From when this read was asked, so waiters on one shared round ask for the
        // next together.
        tokio::select! {
            () = tokio::time::sleep_until(asked + ACK_POLL) => {}
            () = cancellation.cancelled() => return Ok(Waited::Cancelled),
        }
    }
}

fn all_in(machines: &[MachineId], set: &BTreeSet<MachineId>) -> bool {
    machines.iter().all(|machine| set.contains(machine))
}

pub async fn wait_in_on<C: CopyLifecycle>(
    client: &C,
    machines: &BTreeSet<MachineId>,
    ids: &BTreeSet<ContainerId>,
    cancellation: &CancellationToken,
) -> Result<Waited, RpcError> {
    let deadline = Instant::now() + ACK_WAIT;
    let watch = |machine: MachineId| async move {
        loop {
            let read = tokio::select! {
                read = client.containers_in_own_store(&machine) => read,
                () = tokio::time::sleep_until(deadline) => return Ok((machine, Some(true))),
            };
            let unanswered = match read {
                Ok(rows) => {
                    let lists = ids.iter().all(|id| {
                        rows.iter().any(|row| {
                            row.container_id == *id && *row.rotation() == CopyRotation::In
                        })
                    });
                    if lists {
                        return Ok((machine, None));
                    }
                    false
                }
                Err(error) if unanswered_read(&error) => true,
                Err(error) => return Err(error),
            };
            let next = Instant::now() + ACK_POLL;
            if next >= deadline {
                return Ok((machine, Some(unanswered)));
            }
            tokio::time::sleep_until(next).await;
        }
    };
    let watched = tokio::select! {
        watched = futures_util::future::try_join_all(machines.iter().copied().map(watch)) => watched?,
        () = cancellation.cancelled() => return Ok(Waited::Cancelled),
    };
    let mut behind = Unconfirmed::default();
    for (machine, waiting) in watched {
        let Some(unanswered) = waiting else {
            continue;
        };
        behind.machines.push(machine);
        if unanswered {
            behind.unanswered.push(machine);
        }
    }
    if behind.machines.is_empty() {
        return Ok(Waited::Done);
    }
    Ok(Waited::TimedOut(behind))
}

#[derive(Default)]
struct Heard {
    last_waiting: Option<Unconfirmed>,
    silence: Option<Silence>,
}

struct Silence {
    since: Instant,
    reads: u32,
}

impl Heard {
    fn answered(&mut self, waiting: Unconfirmed) {
        self.last_waiting = Some(waiting);
        self.silence = None;
    }

    fn unanswered(
        &mut self,
        error: RpcError,
        asked: Instant,
        observer: Observer,
        deadline: Instant,
    ) -> ControlFlow<Result<Waited, RpcError>> {
        let silence = self.silence.get_or_insert(Silence {
            since: asked,
            reads: 0,
        });
        silence.reads += 1;
        tracing::warn!(
            target: crate::trace::TARGET,
            observer = observer
                .machine()
                .map_or_else(|| String::from("entry"), |machine| machine.to_string())
                .as_str(),
            code = error.code.as_str(),
            error = error.message.as_str(),
            reads = silence.reads,
            "a route read went unanswered"
        );
        if silence.since.elapsed() >= UNANSWERED_READS_FOR {
            return ControlFlow::Break(Err(error));
        }
        if Instant::now() < deadline {
            return ControlFlow::Continue(());
        }
        ControlFlow::Break(self.last_waiting.take().map(Waited::TimedOut).ok_or(error))
    }

    fn out_of_time(&mut self) -> Result<Waited, RpcError> {
        self.last_waiting
            .take()
            .map(Waited::TimedOut)
            .ok_or_else(|| {
                RpcError::unavailable("No route read was answered before the wait's deadline.")
                    .timed_out_call()
            })
    }
}

pub fn still_waiting(
    read: &RoutesRead,
    satisfied: &impl Fn(&BTreeMap<ContainerId, Routed>) -> bool,
) -> Unconfirmed {
    let mut waiting = Unconfirmed {
        held_up_by: read.held_up_by.clone(),
        ..Unconfirmed::default()
    };
    for unacked in read.unacked(satisfied) {
        waiting.machines.push(unacked.machine());
        if let Unacked::Unanswered(machine) = unacked {
            waiting.unanswered.push(machine);
        }
    }
    waiting
}

/// What one rotation ask came to: the copy moved as asked, or why it did not.
#[derive(Debug)]
pub enum Rotated {
    Done,
    Refused(ContainerRefusal),
    NotConfirmed(Unconfirmed),
    Cancelled,
}

impl Rotated {
    pub fn failure(self) -> Result<(), RotationFailure> {
        match self {
            Rotated::Done => Ok(()),
            Rotated::Refused(refusal) => Err(RotationFailure::Refused(refusal)),
            Rotated::NotConfirmed(unconfirmed) => Err(RotationFailure::NotConfirmed(unconfirmed)),
            Rotated::Cancelled => Err(RotationFailure::Cancelled),
        }
    }
}

impl From<Waited> for Rotated {
    fn from(wait: Waited) -> Self {
        match wait {
            Waited::Done => Rotated::Done,
            Waited::TimedOut(machines) | Waited::Gapped(machines) => {
                Rotated::NotConfirmed(machines)
            }
            Waited::Cancelled => Rotated::Cancelled,
        }
    }
}

pub async fn hold<C: CopyLifecycle>(
    client: &C,
    copy: &Copy,
    run: DeploymentLogId,
    handoff: Option<SlotKey>,
    cancellation: &CancellationToken,
) -> Result<Rotated, RpcError> {
    let want = ContainerWant::Held {
        container: copy.locator(),
        run: run.clone(),
        expect: Some(copy.rotation.clone()),
        handoff,
    };
    let answer = client.ensure_unsettled(&copy.machine_id, want).await;
    match answer {
        Ok(EnsuredContainer::Refused { refusal, .. }) => return Ok(Rotated::Refused(refusal)),
        Ok(EnsuredContainer::Ensured { .. }) => {}
        // As with In, the owner may have written Held after the deadline.
        Err(error) if error.target_unanswered() => {
            let details = client
                .inspect_container(&copy.machine_id, &copy.container_id)
                .await
                .map_err(|_| error.clone())?;
            if *details.container.rotation() != CopyRotation::Held(run) {
                return Err(error);
            }
        }
        Err(error) => return Err(error),
    }
    wait_unlisted_or_cut_off(client, copy, cancellation)
        .await
        .map(Rotated::from)
}

/// Whether taking a copy Out may leave its Service with no copy In.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EmptyPolicy {
    RequireOtherIn,
    MayEmpty,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProxyWait {
    UntilUnlisted,
    /// Without the proxies of Servers that are off or cut off.
    UntilUnlistedOrCutOff,
    Skip,
}

impl ProxyWait {
    #[must_use]
    pub fn skips(self, copy: &Copy, empty: EmptyPolicy, sent: Sent) -> bool {
        self == Self::Skip
            && empty == EmptyPolicy::RequireOtherIn
            && copy.rotation == CopyRotation::In
            && sent == Sent::Wrote
    }

    #[must_use]
    pub const fn drain(self) -> Drain {
        match self {
            Self::UntilUnlisted | Self::UntilUnlistedOrCutOff => Drain::DEFAULT,
            Self::Skip => Drain::FENCED,
        }
    }
}

impl From<ployz_core::RemoveContainerPurpose> for EmptyPolicy {
    fn from(purpose: ployz_core::RemoveContainerPurpose) -> Self {
        match purpose {
            ployz_core::RemoveContainerPurpose::Rollout => Self::RequireOtherIn,
            ployz_core::RemoveContainerPurpose::Retire => Self::MayEmpty,
        }
    }
}

pub async fn take_out<C: CopyLifecycle>(
    client: &C,
    copy: &Copy,
    empty: EmptyPolicy,
    cancellation: &CancellationToken,
) -> Result<Rotated, RpcError> {
    if let Err(refusal) = send_out(client, copy, empty).await? {
        return Ok(Rotated::Refused(refusal));
    }
    wait_unlisted(client, copy, cancellation)
        .await
        .map(Rotated::from)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Sent {
    Wrote,
    Unwritten,
}

/// Asks the copy Out without waiting for proxies to drop it, giving the Machine's
/// refusal when it has one.
pub async fn send_out<C: CopyLifecycle>(
    client: &C,
    copy: &Copy,
    empty: EmptyPolicy,
) -> Result<Result<Sent, ContainerRefusal>, RpcError> {
    if !matches!(copy.rotation, CopyRotation::In | CopyRotation::Held(_)) {
        return Ok(Ok(Sent::Unwritten));
    }
    let want = ContainerWant::Out {
        container: copy.locator(),
        allow_empty: empty == EmptyPolicy::MayEmpty,
        expect: Some(copy.rotation.clone()),
    };
    Ok(
        match client.ensure_unsettled(&copy.machine_id, want).await? {
            EnsuredContainer::Ensured {
                rotation_written: true,
                ..
            } => Ok(Sent::Wrote),
            EnsuredContainer::Ensured { .. } => Ok(Sent::Unwritten),
            EnsuredContainer::Refused { refusal, .. } => Err(refusal),
        },
    )
}

pub async fn send_out_retrying_last_in<C: CopyLifecycle>(
    client: &C,
    copy: &Copy,
    cancellation: &CancellationToken,
    deadline: Instant,
) -> Result<Result<Sent, ContainerRefusal>, RpcError> {
    let abandoned = |why: &str| {
        RpcError::unavailable(format!(
            "The Out to {} on {} {why} before its answer came back.",
            copy.container_id, copy.machine_id
        ))
        .reply_lost_from(&copy.machine_id)
    };
    let mut backoff = LAST_IN_BACKOFF;
    loop {
        let sent = tokio::select! {
            biased;
            sent = send_out(client, copy, EmptyPolicy::RequireOtherIn) => sent?,
            () = cancellation.cancelled() => return Err(abandoned("was cancelled")),
            () = tokio::time::sleep_until(deadline) => {
                return Err(abandoned("reached its deadline").timed_out_call());
            }
        };
        let refusal = match sent {
            Ok(sent) => return Ok(Ok(sent)),
            Err(refusal) => refusal,
        };
        let retry = match (&refusal.reason, &refusal.last_in) {
            (ContainerRefusalReason::LastIn, Some(LastInRefused::Routes { siblings, service })) => {
                let routed_as = service.as_deref().unwrap_or(&copy.service);
                routed_elsewhere(client, copy, (routed_as, siblings), cancellation, deadline).await
            }
            (ContainerRefusalReason::LastIn, _) => {
                let floor = if backoff == LAST_IN_BACKOFF_CAP {
                    0.75
                } else {
                    0.5
                };
                let wait = backoff.mul_f64(floor + fastrand::f64() * (1.0 - floor));
                backoff = (backoff * 2).min(LAST_IN_BACKOFF_CAP);
                tokio::select! {
                    biased;
                    () = cancellation.cancelled() => false,
                    () = tokio::time::sleep_until(deadline) => false,
                    () = tokio::time::sleep(wait) => true,
                }
            }
            _ => false,
        };
        if !retry {
            return Ok(Err(refusal));
        }
    }
}

/// Whether every proxy routes one of `siblings` under `routed_as`, the name the Server
/// named in its refusal, which a rename leaves different from `copy`'s own.
async fn routed_elsewhere<C: CopyLifecycle>(
    client: &C,
    copy: &Copy,
    (routed_as, siblings): (&QualifiedService, &BTreeSet<ContainerId>),
    cancellation: &CancellationToken,
    deadline: Instant,
) -> bool {
    let mut question = RouteQuestion {
        token: None,
        service: routed_as.clone(),
        asked: Asked::Copies(siblings.clone()),
        satisfied: BTreeSet::new(),
        budget_ms: 0,
        proxies: BTreeSet::new(),
    };
    let mut asked = Instant::now();
    loop {
        tokio::select! {
            biased;
            () = cancellation.cancelled() => return false,
            () = tokio::time::sleep_until(deadline) => return false,
            () = tokio::time::sleep_until(asked + ACK_POLL) => {}
        }
        asked = Instant::now();
        question.budget_ms = budget(deadline.saturating_duration_since(asked));
        let read = tokio::select! {
            biased;
            () = cancellation.cancelled() => return false,
            () = tokio::time::sleep_until(deadline) => return false,
            read = client.poll_routes(Observer::Machine(copy.machine_id), &question) => read,
        };
        if let Ok(read) = read {
            question.token = read.token;
            question.satisfied = read
                .routes
                .iter()
                .filter(|(_, routed)| {
                    routed.as_ref().is_some_and(|routed| {
                        siblings
                            .iter()
                            .any(|sibling| routed.get(sibling).is_some_and(Routed::confirmed))
                    })
                })
                .map(|(machine, _)| *machine)
                .collect();
            if read.complete
                && siblings.iter().any(|sibling| {
                    read.unacked(|routed| routed.get(sibling).is_some_and(Routed::confirmed))
                        .next()
                        .is_none()
                })
            {
                return true;
            }
        }
    }
}

/// Why `copy`'s owner never read the new copies listed. Nothing was asked of `copy`.
#[derive(Debug)]
pub enum NotListed {
    Failure(RotationFailure),
    Error(RpcError),
}

/// `listed` names the new copies and the name they route under, which a rename leaves
/// other than `copy`'s own.
pub async fn retire_listed<C: CopyLifecycle>(
    client: &C,
    copy: &Copy,
    (routed_as, listed): (&QualifiedService, &BTreeSet<ContainerId>),
    proxy_wait: ProxyWait,
    anonymous_volumes: AnonymousVolumes,
    cancellation: &CancellationToken,
) -> Result<Result<Rotated, RpcError>, NotListed> {
    let deadline = Instant::now() + ACK_WAIT;
    let waited = wait_listed_until(
        client,
        Observer::Machine(copy.machine_id),
        routed_as,
        &Listed {
            ids: listed.clone(),
            publishes_hostname: copy.publishes_hostname,
        },
        &BTreeSet::new(),
        cancellation,
        deadline,
    )
    .await
    .map_err(NotListed::Error)?;
    waited.failure().map_err(NotListed::Failure)?;
    if cancellation.is_cancelled() {
        return Err(NotListed::Failure(RotationFailure::Cancelled));
    }
    Ok(
        match send_out_retrying_last_in(client, copy, cancellation, deadline).await {
            Ok(Ok(sent)) if proxy_wait.skips(copy, EmptyPolicy::RequireOtherIn, sent) => {
                remove(client, copy, proxy_wait.drain(), anonymous_volumes)
                    .await
                    .map(Rotated::from)
            }
            Ok(Ok(_)) => {
                let out = Copy {
                    rotation: CopyRotation::Out,
                    ..copy.clone()
                };
                retire(
                    client,
                    &out,
                    EmptyPolicy::RequireOtherIn,
                    ProxyWait::UntilUnlisted,
                    anonymous_volumes,
                    cancellation,
                )
                .await
            }
            Ok(Err(refusal)) => Ok(Rotated::Refused(refusal)),
            Err(error) => Err(error),
        },
    )
}

pub async fn retire<C: CopyLifecycle>(
    client: &C,
    copy: &Copy,
    empty: EmptyPolicy,
    proxy_wait: ProxyWait,
    anonymous_volumes: AnonymousVolumes,
    cancellation: &CancellationToken,
) -> Result<Rotated, RpcError> {
    if !copy.drains() {
        return remove(client, copy, Drain::DEFAULT, anonymous_volumes)
            .await
            .map(Rotated::from);
    }
    let sent = match send_out(client, copy, empty).await? {
        Ok(sent) => sent,
        Err(refusal) => return Ok(Rotated::Refused(refusal)),
    };
    if proxy_wait.skips(copy, empty, sent) {
        return remove(client, copy, proxy_wait.drain(), anonymous_volumes)
            .await
            .map(Rotated::from);
    }
    let unlisted = match proxy_wait {
        ProxyWait::UntilUnlistedOrCutOff => {
            wait_unlisted_or_cut_off(client, copy, cancellation).await?
        }
        ProxyWait::UntilUnlisted | ProxyWait::Skip => {
            wait_unlisted(client, copy, cancellation).await?
        }
    };
    match Rotated::from(unlisted) {
        Rotated::Done => remove(client, copy, Drain::DEFAULT, anonymous_volumes)
            .await
            .map(Rotated::from),
        rotated @ (Rotated::Refused(_) | Rotated::NotConfirmed(_) | Rotated::Cancelled) => {
            Ok(rotated)
        }
    }
}

pub async fn retire_unconfirmed<C: CopyLifecycle>(
    client: &C,
    copy: &Copy,
    empty: EmptyPolicy,
    anonymous_volumes: AnonymousVolumes,
) -> Result<Rotated, RpcError> {
    match send_out(client, copy, empty).await? {
        Ok(_) => remove(client, copy, Drain::DEFAULT, anonymous_volumes)
            .await
            .map(Rotated::from),
        Err(refusal) => Ok(Rotated::Refused(refusal)),
    }
}

/// What asking a copy Gone came to. A removal waits on no proxy, so it is never
/// unconfirmed or cancelled.
#[derive(Debug)]
pub enum Removal {
    Removed,
    Refused(ContainerRefusal),
}

impl Removal {
    pub fn failure(self) -> Result<(), RotationFailure> {
        Rotated::from(self).failure()
    }
}

impl From<Removal> for Rotated {
    fn from(removal: Removal) -> Self {
        match removal {
            Removal::Removed => Rotated::Done,
            Removal::Refused(refusal) => Rotated::Refused(refusal),
        }
    }
}

pub async fn remove<C: CopyLifecycle>(
    client: &C,
    copy: &Copy,
    drain: Drain,
    anonymous_volumes: AnonymousVolumes,
) -> Result<Removal, RpcError> {
    match gone(
        client,
        &copy.machine_id,
        copy.locator(),
        drain,
        anonymous_volumes,
    )
    .await?
    {
        Gone::Removed => Ok(Removal::Removed),
        Gone::InRotation { refusal, .. } | Gone::Refused(refusal) => Ok(Removal::Refused(refusal)),
    }
}

/// What asking a copy Gone came to. A copy that is not there is removed.
#[derive(Debug)]
pub enum Gone {
    Removed,
    /// The owner refuses Gone on a copy that is In or Held; `now` is what it observes.
    InRotation {
        now: Box<ContainerNow>,
        refusal: ContainerRefusal,
    },
    Refused(ContainerRefusal),
}

pub async fn gone<C: CopyLifecycle>(
    client: &C,
    machine_id: &MachineId,
    container: ContainerLocator,
    drain: Drain,
    anonymous_volumes: AnonymousVolumes,
) -> Result<Gone, RpcError> {
    let want = ContainerWant::Gone {
        container,
        drain,
        anonymous_volumes,
    };
    // A daemon that exits mid-removal loses the reply. Gone converges on a resend, so
    // the restarted daemon finishes the removal instead of the copy staying Exited.
    let mut resent = false;
    let ensured = loop {
        match client.ensure_unsettled(machine_id, want.clone()).await {
            Err(error) if error.reply_lost() && !error.timed_out() && !resent => resent = true,
            ensured => break ensured,
        }
    };
    Ok(match ensured? {
        EnsuredContainer::Ensured { .. } => Gone::Removed,
        EnsuredContainer::Refused { refusal, .. }
            if refusal.reason == ContainerRefusalReason::NotFound =>
        {
            Gone::Removed
        }
        EnsuredContainer::Refused { now, refusal }
            if refusal.reason == ContainerRefusalReason::InRotation =>
        {
            Gone::InRotation {
                now: Box::new(now),
                refusal,
            }
        }
        EnsuredContainer::Refused { refusal, .. } => Gone::Refused(refusal),
    })
}

#[derive(Clone, Debug, PartialEq)]
pub enum UserStarted {
    In,
    /// In, but not every proxy confirmed in time that it routes to the copy.
    Unlisted(Unconfirmed),
    /// Started outside rotation; its health is the caller's to wait for.
    Running,
    NotIn(Option<HealthVerdict>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum ServiceStarted {
    Started(UserStarted),
    HandedBack(HandedBack),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HandedBack {
    Restored,
    KeptReplacement,
}

pub async fn user_stop<C: CopyLifecycle>(
    client: &C,
    machine_id: &MachineId,
    container_id: &ContainerId,
    stop: StopOptions,
    cancellation: &CancellationToken,
) -> Result<(), RpcError> {
    let observed = observe(client, machine_id, container_id).await?;
    let copy = Copy::observed(&observed);
    if routable(&observed) && copy.rotation != CopyRotation::Out {
        let run = match &copy.rotation {
            CopyRotation::Held(run) => run.clone(),
            // Under the run that created it, so start can tell it never served.
            CopyRotation::Pending => observed.deploy_label().unwrap_or_else(fresh_run),
            CopyRotation::In | CopyRotation::Out => fresh_run(),
        };
        let step = hold(client, &copy, run.clone(), None, cancellation).await;
        if copy.rotation == CopyRotation::In {
            let failed = match step {
                Ok(Rotated::Cancelled) => Some(RpcError::unavailable(
                    "the wait for its proxies was cancelled".to_owned(),
                )),
                // The ask may have landed, so the copy is restored as if Held.
                Err(ref error) => Some(error.clone()),
                Ok(Rotated::Done | Rotated::Refused(_) | Rotated::NotConfirmed(_)) => None,
            };
            if let Some(error) = failed {
                return Err(not_stopped(client, &copy, run, error).await);
            }
        }
        // A proxy that never confirmed after the wait, such as one on a Server whose
        // daemon is stopped, does not veto a stop the user asked for: stopping on is
        // the owner's own decision, and holding the copy there would leave it running
        // and unrouted everywhere, for good (#3995).
        let step = match step? {
            Rotated::NotConfirmed(_) => Rotated::Done,
            Rotated::Refused(refusal) if refusal.reason == ContainerRefusalReason::RunRestored => {
                Rotated::Done
            }
            step @ (Rotated::Done | Rotated::Refused(_) | Rotated::Cancelled) => step,
        };
        left_running(&copy, "Held", step)?;
    }
    stopped(client, &copy, stop).await
}

pub async fn user_start<C: CopyLifecycle>(
    client: &C,
    machine_id: &MachineId,
    container_id: &ContainerId,
) -> Result<UserStarted, RpcError> {
    start_observed(client, &observe(client, machine_id, container_id).await?).await
}

pub async fn start_or_take_back_handoff<C: CopyLifecycle>(
    client: &C,
    machine_id: &MachineId,
    container_id: &ContainerId,
) -> Result<ServiceStarted, RpcError> {
    let observed = observe(client, machine_id, container_id).await?;
    let Some(run) = observed.handed_off.clone() else {
        return start_unless_replaced(client, &observed).await;
    };
    let restored = client
        .restore_and_fence_handoff(
            machine_id,
            &run,
            (&observed.identity(), Some(observed.service_id())),
        )
        .await;
    after_restore(client, machine_id, container_id, &restored).await
}

pub async fn after_restore<C: CopyLifecycle>(
    client: &C,
    machine_id: &MachineId,
    old: &ContainerId,
    restored: &Result<HandoffsRestored, RpcError>,
) -> Result<ServiceStarted, RpcError> {
    let restored = restored
        .as_ref()
        .map_err(|error| not_brought_back(old, error.clone()))?;
    let outcome = restored
        .copies
        .iter()
        .find(|copy| copy.old == *old)
        .map(|copy| &copy.outcome);
    match outcome {
        Some(HandoffOutcome::Restored) => Ok(ServiceStarted::HandedBack(HandedBack::Restored)),
        Some(HandoffOutcome::KeptReplacement { .. }) => {
            Ok(ServiceStarted::HandedBack(HandedBack::KeptReplacement))
        }
        Some(HandoffOutcome::Failed { step, message }) => {
            let error = match step {
                RestoreStep::RemoveReplacement => RpcError::conflict(message.clone()),
                RestoreStep::StartOld | RestoreStep::BringOldIn => {
                    RpcError::unavailable(message.clone())
                }
            };
            Err(not_brought_back(
                old,
                error.with_details(json!({ "step": step })),
            ))
        }
        Some(HandoffOutcome::Released) | None => {
            start_unless_replaced(client, &observe(client, machine_id, old).await?).await
        }
    }
}

async fn start_unless_replaced<C: CopyLifecycle>(
    client: &C,
    observed: &ContainerObservation,
) -> Result<ServiceStarted, RpcError> {
    if matches!(observed.rotation(), CopyRotation::Held(_))
        && let Some(replacement) = observed.replaced_by
    {
        match observe(client, &observed.machine_id, &replacement).await {
            Ok(now) if *now.rotation() == CopyRotation::In => {
                return Ok(ServiceStarted::HandedBack(HandedBack::KeptReplacement));
            }
            Err(error) if error.code != RpcErrorCode::NotFound => return Err(error),
            Ok(_) | Err(_) => {}
        }
    }
    start_observed(client, observed)
        .await
        .map(ServiceStarted::Started)
}

#[derive(Default)]
pub struct Handoffs {
    stopped: BTreeMap<(MachineId, DeploymentLogId), Vec<ContainerId>>,
    replacements: BTreeSet<ContainerId>,
}

impl Handoffs {
    pub fn of<'a>(copies: impl IntoIterator<Item = &'a ContainerObservation>) -> Self {
        let mut handoffs = Self::default();
        for copy in copies {
            if let Some(run) = &copy.handed_off {
                handoffs
                    .stopped
                    .entry((copy.machine_id, run.clone()))
                    .or_default()
                    .push(copy.container_id);
                handoffs.replacements.extend(copy.replaced_by);
            }
        }
        handoffs
    }

    pub fn not_switched<'a>(copies: impl IntoIterator<Item = &'a ContainerObservation>) -> Self {
        let copies = copies.into_iter().collect::<Vec<_>>();
        let routed = copies
            .iter()
            .filter(|copy| *copy.rotation() == CopyRotation::In)
            .map(|copy| copy.container_id)
            .collect::<BTreeSet<_>>();
        Self::of(copies.into_iter().filter(|copy| {
            !copy
                .replaced_by
                .is_some_and(|replacement| routed.contains(&replacement))
        }))
    }

    #[must_use]
    pub fn holds(&self, copy: &ContainerObservation) -> bool {
        copy.handed_off.as_ref().is_some_and(|run| {
            self.stopped
                .get(&(copy.machine_id, run.clone()))
                .is_some_and(|stopped| stopped.contains(&copy.container_id))
        })
    }

    #[must_use]
    pub fn awaits_restore(&self, copy: &ContainerObservation) -> bool {
        copy.handed_off.is_none()
            && *copy.rotation() != CopyRotation::In
            && self.replacements.contains(&copy.container_id)
    }
}

impl IntoIterator for Handoffs {
    type Item = ((MachineId, DeploymentLogId), Vec<ContainerId>);
    type IntoIter =
        std::collections::btree_map::IntoIter<(MachineId, DeploymentLogId), Vec<ContainerId>>;

    fn into_iter(self) -> Self::IntoIter {
        self.stopped.into_iter()
    }
}

fn not_brought_back(container_id: &ContainerId, error: RpcError) -> RpcError {
    let message = with_reason(
        format_args!("Container {container_id} was not brought back"),
        &error.message,
    );
    error.with_message(message)
}

async fn start_observed<C: CopyLifecycle>(
    client: &C,
    observed: &ContainerObservation,
) -> Result<UserStarted, RpcError> {
    let copy = Copy::observed(observed);
    if !routable(observed) {
        return run_pending(client, &copy).await;
    }
    if never_in(observed) {
        run_pending(client, &copy).await?;
        return Err(not_admitted(&copy));
    }
    let run = match &copy.rotation {
        CopyRotation::Out => return Err(deploy_again(&copy)),
        CopyRotation::Held(run) => Some(run.clone()),
        CopyRotation::Pending | CopyRotation::In => None,
    };
    started(&copy, bring_in(client, &copy, run, None).await?)
}

fn deploy_lease_held(error: &RpcError) -> bool {
    error
        .details
        .get("reason")
        .and_then(serde_json::Value::as_str)
        == Some(ployz_core::DEPLOY_LEASE_HELD)
}

/// Waits before the caller asks again for what a Deploy's lease refused. False when `answer`
/// is final: anything but that refusal, or `deadline` passed or the caller cancelled.
async fn lease_delays<T: Sync>(
    answer: &Result<T, RpcError>,
    deadline: Instant,
    cancellation: &CancellationToken,
) -> bool {
    if !answer.as_ref().is_err_and(deploy_lease_held) {
        return false;
    }
    tokio::select! {
        biased;
        () = cancellation.cancelled() => false,
        () = tokio::time::sleep_until(deadline) => false,
        () = tokio::time::sleep(LEASE_POLL) => true,
    }
}

/// `started`, once every proxy routes to `copy` again, so a caller that restarts a
/// Service's copies in turn never withdraws the next one while a proxy still has only that
/// one. As in a Deploy, a proxy that stays silent after the others confirmed is passed over.
async fn listed_again<C: CopyLifecycle>(
    client: &C,
    copy: &Copy,
    started: UserStarted,
    cancellation: &CancellationToken,
) -> UserStarted {
    if started != UserStarted::In {
        return started;
    }
    match wait_listed(client, copy, cancellation).await {
        Ok(Waited::Done | Waited::Gapped(_) | Waited::Cancelled) => started,
        Ok(Waited::TimedOut(unconfirmed)) => UserStarted::Unlisted(unconfirmed),
        Err(_) => UserStarted::Unlisted(Unconfirmed::default()),
    }
}

/// Restarts a copy and waits until every proxy routes to it again. Once it has withdrawn the
/// copy, a Deploy's lease only delays it: it waits the lease out, then finishes. The copy
/// comes back In only from the Held this restart wrote, so one the Deploy replaced stays out.
pub async fn user_restart<C: CopyLifecycle>(
    client: &C,
    machine_id: &MachineId,
    container_id: &ContainerId,
    stop: StopOptions,
    cancellation: &CancellationToken,
) -> Result<UserStarted, RpcError> {
    let observed = observe(client, machine_id, container_id).await?;
    let copy = Copy::observed(&observed);
    if routable(&observed) && never_in(&observed) {
        restart_pending(client, &copy, stop).await?;
        return Err(not_admitted(&copy));
    }
    let run = match (routable(&observed), &copy.rotation) {
        (true, CopyRotation::Out) => return Err(deploy_again(&copy)),
        (true, CopyRotation::Held(run)) => {
            let started = started(
                &copy,
                bring_in(client, &copy, Some(run.clone()), None).await?,
            )?;
            return Ok(listed_again(client, &copy, started, cancellation).await);
        }
        (true, CopyRotation::In) => fresh_run(),
        (false, _) | (true, CopyRotation::Pending) => {
            return restart_pending(client, &copy, stop).await;
        }
    };
    let held = Copy {
        rotation: CopyRotation::Held(run.clone()),
        ..copy.clone()
    };
    let withdrawn = hold(client, &copy, run.clone(), None, cancellation).await;
    let deadline = Instant::now() + LEASE_WAIT;
    let stopped = match withdrawn {
        Ok(rotated) => match rotated.failure() {
            Ok(()) => loop {
                let answer = stopped(client, &held, stop.clone()).await;
                if !lease_delays(&answer, deadline, cancellation).await {
                    break answer;
                }
            },
            // Answered before the Machine acted, so there is nothing to put back.
            Err(RotationFailure::Refused(refusal)) => return Err(refusal.into_error()),
            Err(failure) => Err(left_unrouted(
                &format!("Container {} was not restarted", copy.container_id),
                failure,
            )),
        },
        Err(error) if refused_unasked(&error) => {
            let message = with_reason(
                format_args!("Container {} was not restarted", copy.container_id),
                &error.message,
            );
            return Err(error.with_message(message));
        }
        // The ask may have landed, so the copy is restored as if Held.
        Err(error) => {
            let message = with_reason(
                format_args!("Container {} was not restarted", copy.container_id),
                &error.message,
            );
            Err(error.with_message(message))
        }
    };
    let brought = loop {
        let answer = bring_in(client, &held, Some(run.clone()), None).await;
        if !lease_delays(&answer, deadline, cancellation).await {
            break answer;
        }
    };
    if let Ok(BroughtIn::Refused(refusal)) = &brought
        && refusal.reason == ContainerRefusalReason::NotFound
    {
        return Err(RpcError::conflict(format!(
            "Container {} was replaced or removed while it restarted.",
            copy.container_id
        )));
    }
    let unanswered = brought.as_ref().is_err_and(RpcError::target_unanswered);
    let left = format!(
        "It {} no requests until you start or deploy {}.",
        if unanswered { "may get" } else { "gets" },
        copy.service.name
    );
    if let Err(error) = stopped {
        return Err(say_restored(error, &brought, &left));
    }
    let brought = brought.map_err(|error| {
        let message = with_reason(
            format_args!("Container {} was not started again", copy.container_id),
            &error.message,
        );
        error.with_message(then_sentence(&message, &left))
    })?;
    let started = started(&held, brought)?;
    Ok(listed_again(client, &held, started, cancellation).await)
}

pub async fn user_remove<C: CopyLifecycle>(
    client: &C,
    machine_id: &MachineId,
    container_id: &ContainerId,
    cancellation: &CancellationToken,
) -> Result<(), RpcError> {
    let observed = match observe(client, machine_id, container_id).await {
        Err(error) if error.code == RpcErrorCode::NotFound => {
            return match error.evidence::<ContainerNotFoundReason>() {
                Some(ContainerNotFoundReason::NoResolvedSpec) => {
                    Err(kept_without_spec(container_id, error))
                }
                None => Ok(()),
            };
        }
        observed => observed?,
    };
    let copy = Copy::observed(&observed);
    let rotated = if routable(&observed) {
        retire(
            client,
            &copy,
            EmptyPolicy::MayEmpty,
            ProxyWait::UntilUnlisted,
            AnonymousVolumes::keep(),
            cancellation,
        )
        .await?
    } else {
        remove(client, &copy, Drain::DEFAULT, AnonymousVolumes::keep())
            .await?
            .into()
    };
    left_running(&copy, "Out", rotated)
}

/// The inspect saw Docker answer for `container_id` while its Machine holds no Resolved
/// Service Spec under that ID. The remove asks for nothing, so the Container stays.
fn kept_without_spec(container_id: &ContainerId, inspected: RpcError) -> RpcError {
    RpcError::conflict(format!(
            "Container {container_id} was not removed: Docker on its Server has it, and the Server holds no Resolved Service Spec under its ID."
        )).with_evidence(&ContainerNotFoundReason::NoResolvedSpec).with_causes(std::iter::once(inspected.message)
            .chain(inspected.cause)
            .collect())
}

async fn observe<C: CopyLifecycle>(
    client: &C,
    machine_id: &MachineId,
    container_id: &ContainerId,
) -> Result<ContainerObservation, RpcError> {
    client
        .inspect_container(machine_id, container_id)
        .await
        .map(|details| details.container)
}

/// No Deploy brought this copy In: it is Pending, or a user stop withdrew it from
/// Pending under its own Deploy's run. A failed Deploy leaves such copies beside
/// the configured ones, and a user command that routed one would leave two
/// versions answering, then refuse the configured copies as older.
pub(crate) fn never_in(observed: &ContainerObservation) -> bool {
    match observed.rotation() {
        CopyRotation::Pending => true,
        CopyRotation::Held(run) => observed.deploy_label().as_ref() == Some(run),
        CopyRotation::In | CopyRotation::Out => false,
    }
}

fn not_admitted(copy: &Copy) -> RpcError {
    RpcError::conflict(format!(
        "Container {} is left {} and not routed: no Deploy brought it In. Deploy the Service again to route it.",
        copy.container_id,
        rotation_name(&copy.rotation)
    ))
}

/// Hooks stay Pending for life, and neither Ingress door is ever routed.
fn routable(observed: &ContainerObservation) -> bool {
    observed.kind == ContainerKind::ServiceContainer && !observed.identity().is_ingress_door()
}

async fn stopped<C: CopyLifecycle>(
    client: &C,
    copy: &Copy,
    stop: StopOptions,
) -> Result<(), RpcError> {
    let want = ContainerWant::Stopped {
        container: copy.locator(),
        drain: Drain::DEFAULT,
        stop,
        run: None,
    };
    client
        .ensure_unsettled(&copy.machine_id, want)
        .await?
        .into_settled()
        .map(|_| ())
}

async fn restart_pending<C: CopyLifecycle>(
    client: &C,
    copy: &Copy,
    stop: StopOptions,
) -> Result<UserStarted, RpcError> {
    let stopped = stopped(client, copy, stop).await;
    let started = run_pending(client, copy).await;
    stopped?;
    started
}

async fn run_pending<C: CopyLifecycle>(client: &C, copy: &Copy) -> Result<UserStarted, RpcError> {
    let want = ContainerWant::Running {
        container: RunTarget::Existing(copy.locator()),
        rotation: RunRotation::Pending,
        run: None,
    };
    client
        .ensure_unsettled(&copy.machine_id, want)
        .await?
        .into_settled()?;
    Ok(UserStarted::Running)
}

/// `copy` carries the rotation the In ask expected, which a refusal leaves in place.
fn started(copy: &Copy, brought: BroughtIn) -> Result<UserStarted, RpcError> {
    match brought {
        BroughtIn::In(_) => Ok(UserStarted::In),
        BroughtIn::NotIn { health } => Ok(UserStarted::NotIn(health)),
        // The user rows of the caller table never retire a copy, so a superseded one
        // is named with the rotation it keeps.
        BroughtIn::Refused(refusal) if refusal.reason == ContainerRefusalReason::OlderThanIn => {
            let mut error = refusal.into_error();
            error.message = then_sentence(
                &format!(
                    "Container {} is left {} and not routed: {}",
                    copy.container_id,
                    rotation_name(&copy.rotation),
                    error.message
                ),
                &format!(
                    "The newer copy serves the Service; ployz deploy {} replaces this one.",
                    copy.service.name
                ),
            );
            Err(error)
        }
        BroughtIn::Refused(refusal) => Err(refusal.into_error()),
    }
}

fn rotation_name(rotation: &CopyRotation) -> &'static str {
    match rotation {
        CopyRotation::Pending => "Pending",
        CopyRotation::In => "In",
        CopyRotation::Held(_) => "Held",
        CopyRotation::Out => "Out",
    }
}

/// A stop that ends while its proxies drop the copy withdrew a serving copy for
/// nothing, so it goes back In, as a restart does when its wait fails. A refusal was
/// answered before the Machine acted, so the copy is as it was and only the reason is said.
async fn not_stopped<C: CopyLifecycle>(
    client: &C,
    copy: &Copy,
    run: DeploymentLogId,
    mut error: RpcError,
) -> RpcError {
    error.message = with_reason(
        format_args!("Container {} was not stopped", copy.container_id),
        &error.message,
    );
    if refused_unasked(&error) {
        return error;
    }
    let held = Copy {
        rotation: CopyRotation::Held(run.clone()),
        ..copy.clone()
    };
    let brought = bring_in(client, &held, Some(run), None).await;
    say_restored(error, &brought, "It is left running and Held.")
}

/// A Hold refused before the Machine acted, so its copy is as it was.
fn refused_unasked(error: &RpcError) -> bool {
    error.code.as_str() == ployz_core::FORBIDDEN_CODE || deploy_lease_held(error)
}

/// Ends a failed user command with whether its copy is back In or what it was left as.
fn say_restored(
    mut error: RpcError,
    brought: &Result<BroughtIn, RpcError>,
    left: &str,
) -> RpcError {
    let tail = if matches!(brought, Ok(BroughtIn::In(_))) {
        "It is back In."
    } else {
        left
    };
    error.message = then_sentence(&error.message, tail);
    error
}

/// A user command's line for a proxy wait that did not finish, after `lead` says what
/// became of the copy.
fn left_unrouted(lead: &str, failure: RotationFailure) -> RpcError {
    match failure {
        RotationFailure::Refused(refusal) => refusal.into_error(),
        RotationFailure::NotConfirmed(unconfirmed) => RpcError::unavailable(format!(
            "{lead}: the proxies on {} did not confirm they stopped routing it.",
            listed(&unconfirmed.machines)
        )),
        RotationFailure::Cancelled => {
            RpcError::unavailable(format!("{lead}: the wait for its proxies was cancelled."))
        }
    }
}

fn left_running(copy: &Copy, rotation: &str, rotated: Rotated) -> Result<(), RpcError> {
    rotated.failure().map_err(|failure| {
        left_unrouted(
            &format!(
                "Container {} is left running and {rotation}",
                copy.container_id
            ),
            failure,
        )
    })
}

fn deploy_again(copy: &Copy) -> RpcError {
    RpcError::conflict(format!(
        "Container {} is out of rotation and cannot start again. Deploy the Service again.",
        copy.container_id
    ))
}

fn listed(machines: &[MachineId]) -> String {
    machines
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}
