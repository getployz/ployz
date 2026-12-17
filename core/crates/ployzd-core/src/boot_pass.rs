use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use futures_util::future::join_all;
use ployz_core::{
    Asked, ContainerId, ContainerKind, ContainerLocator, ContainerObservation, ContainerWant,
    CopyRotation, EnsuredContainer, Gen, Machine, MachineId, QualifiedService, ResolvedServiceSpec,
    ServiceMode,
};
use tokio::{sync::watch, time::Instant};

use crate::{
    live_routes::{Heard, Question},
    machine::{LocalMachine, LocalMachineError, LocalMachineRecord},
    mesh_peer::{confirmed_row, deploy_input, recreates},
    owners::{MachineView, ViewedMachines},
    route_acks::{Membership, required_ackers},
};

pub(crate) const BOOT_PASS_WAIT: Duration = ployz_core::ACK_WAIT;

pub struct BootPassGuard(watch::Sender<bool>);

pub struct BootPassWait(watch::Receiver<bool>);

#[must_use]
pub fn boot_pass_signal() -> (BootPassGuard, BootPassWait) {
    let (sender, receiver) = watch::channel(false);
    (BootPassGuard(sender), BootPassWait(receiver))
}

impl BootPassGuard {
    pub fn pass(&self) {
        self.0.send_replace(true);
    }
}

impl Drop for BootPassGuard {
    fn drop(&mut self) {
        self.pass();
    }
}

impl BootPassWait {
    pub(crate) async fn passed(&self) {
        let mut passed = self.0.clone();
        let _ = passed.wait_for(|passed| *passed).await;
    }
}
const PEER_RETRY: Duration = Duration::from_secs(1);
/// Retries end this long before the deadline, so the Outs they decide still go.
const OUT_MARGIN: Duration = Duration::from_secs(30);
const ROUND_BACKOFF: Duration = Duration::from_secs(1);
const ROUND_BACKOFF_MAX: Duration = Duration::from_secs(8);
/// The most the pass waits, in all, for a view it can judge. The Machine view
/// publishes within a second, an owner's inventory fetch takes up to 3s, and a
/// missed fetch retries 2s later, so this covers the first round and five retries
/// of a peer still coming up. A Server away longer leaves every copy here In, and
/// held-back restarts wait no longer for it.
const SETTLE: Duration = Duration::from_secs(30);

pub(crate) type Answers = BTreeMap<QualifiedService, BTreeMap<MachineId, Heard>>;

/// Why a sweep has no view to judge.
#[derive(Clone, Debug, Eq, PartialEq)]
enum Unready {
    /// The Machine view, an inventory, the roster or the record is still changing.
    Settling(&'static str),
    /// Waiting cannot help.
    Never(&'static str),
}

trait BootHost: Send + Sync {
    fn machine_id(&self) -> MachineId;
    fn observe(&self) -> impl Future<Output = Result<Observed, Unready>> + Send;
    fn routes(
        &self,
        membership: &Membership,
        asked: Question,
    ) -> impl Future<Output = Answers> + Send;
    /// `container` as `machine` observes it now, with the environment and Config
    /// content omitted from inventory. `None` means it did not answer.
    fn inspect(
        &self,
        machine: MachineId,
        container: ContainerId,
    ) -> impl Future<Output = Option<ContainerObservation>> + Send;
    fn ensure(
        &self,
        want: ContainerWant,
    ) -> impl Future<Output = Result<EnsuredContainer, LocalMachineError>> + Send;
}

#[derive(Clone)]
struct Observed {
    pub(crate) containers: Vec<ContainerObservation>,
    pub(crate) membership: Membership,
    /// Changes with the Machine record the view was read under. A spec confirmed
    /// under another record decides nothing.
    pub(crate) record: u64,
}

/// A local In copy, and the gen of the newest In siblings every live proxy routes.
#[derive(Debug, Eq, PartialEq)]
pub(crate) struct Superseded {
    pub(crate) service: QualifiedService,
    pub(crate) container: ContainerId,
    pub(crate) by: Gen,
}

/// A local In copy and the other In copies of its Service that every live proxy
/// routes.
pub(crate) struct Candidate<'a> {
    copy: &'a ContainerObservation,
    /// Those of the newest gen, newer than `copy`.
    newest: Vec<&'a ContainerObservation>,
    routed: Vec<&'a ContainerObservation>,
}

impl<'a> Candidate<'a> {
    /// Every copy whose full spec the judgement reads.
    fn rows(&self) -> impl Iterator<Item = &'a ContainerObservation> + '_ {
        std::iter::once(self.copy).chain(self.routed.iter().copied())
    }
}

fn serving(copy: &ContainerObservation) -> bool {
    copy.kind == ContainerKind::ServiceContainer && *copy.rotation() == CopyRotation::In
}

fn pre_candidates<'a>(
    local: &MachineId,
    Observed {
        containers,
        membership,
        ..
    }: &'a Observed,
) -> Vec<&'a ContainerObservation> {
    if !membership.ackers.complete() {
        return Vec::new();
    }
    containers
        .iter()
        .filter(|copy| {
            copy.machine_id == *local
                && serving(copy)
                && copy.resolved_spec.publishes_hostname()
                && containers.iter().any(|sibling| {
                    serving(sibling)
                        && sibling.container_id != copy.container_id
                        && sibling.identity() == copy.identity()
                        && sibling.copy_gen() > copy.copy_gen()
                })
        })
        .collect()
}

async fn ask<H: BootHost>(host: &H, observed: &Observed) -> Answers {
    let local = host.machine_id();
    let asked: Question = pre_candidates(&local, observed)
        .into_iter()
        .map(|copy| {
            let service = copy.identity();
            let copies = observed
                .containers
                .iter()
                .filter(|sibling| serving(sibling) && sibling.identity() == service)
                .map(|sibling| sibling.container_id)
                .collect();
            (service, Asked::Copies(copies))
        })
        .collect();
    if asked.is_empty() {
        return Answers::new();
    }
    host.routes(&observed.membership, asked).await
}

fn routes_in(heard: &Answers, proxy: &MachineId, copy: &ContainerObservation) -> bool {
    let service = copy.identity();
    heard
        .get(&service)
        .and_then(|routes| routes.get(proxy))
        .is_some_and(|heard| heard.routes_in(&service, &copy.container_id))
}

fn candidates<'a>(
    local: &MachineId,
    Observed {
        containers,
        membership,
        ..
    }: &'a Observed,
    heard: &Answers,
) -> Vec<Candidate<'a>> {
    if !membership.ackers.complete() {
        return Vec::new();
    }
    let serving = |copy: &&ContainerObservation| serving(copy);
    containers
        .iter()
        .filter(serving)
        .filter(|copy| copy.machine_id == *local)
        .filter_map(|copy| {
            let service = copy.identity();
            let acked = |sibling: &ContainerObservation| {
                if !copy.resolved_spec.publishes_hostname() {
                    return sibling.runtime.may_serve() && sibling.address.is_some();
                }
                membership
                    .ackers
                    .unacked(|proxy| routes_in(heard, proxy, sibling))
                    .is_empty()
            };
            let routed = containers
                .iter()
                .filter(serving)
                .filter(|sibling| {
                    sibling.container_id != copy.container_id
                        && sibling.identity() == service
                        && acked(sibling)
                })
                .collect::<Vec<_>>();
            let newest = routed.iter().map(|sibling| sibling.copy_gen()).max()?;
            let newest = routed
                .iter()
                .copied()
                .filter(|sibling| sibling.copy_gen() == newest && newest > copy.copy_gen())
                .collect::<Vec<_>>();
            (!newest.is_empty()).then_some(Candidate {
                copy,
                newest,
                routed,
            })
        })
        .collect()
}

fn unresolved(
    local: &MachineId,
    observed: &Observed,
    heard: &Answers,
    sent: &BTreeSet<ContainerId>,
) -> usize {
    pre_candidates(local, observed)
        .into_iter()
        .filter(|copy| !sent.contains(&copy.container_id))
        .filter(|copy| {
            let routes = heard.get(&copy.identity());
            !observed
                .membership
                .ackers
                .unacked(|proxy| {
                    routes
                        .and_then(|routes| routes.get(proxy))
                        .is_some_and(Heard::answered)
                })
                .is_empty()
        })
        .count()
}

/// The local In copies to set Out, and how many copies it could not judge. The
/// candidates come from the view read just before the Outs, while `specs` holds
/// each copy's full spec as its owner confirmed it, read since an earlier view, so a
/// copy the fetch never read cannot decide anything.
///
/// A local copy C is judged only when its newest siblings, all started by one
/// Deploy, agree on that Deploy's input W, compared without the update order the
/// planner resolves per copy. C goes Out when a Deploy of W would make a new
/// Container in its place. Otherwise, when W is Replicated with R replicas, let M be
/// C and every other routed In copy of the Service whose confirmed spec W would not
/// recreate. C goes Out when more than R - 1 copies of M rank above it, by gen
/// descending and then id ascending. Every Machine ranks the same view the same
/// way, so two Machines never both drop a copy the other keeps. A Machine sets Out
/// only its own copies, so a surplus copy on a Machine that is not restarting stays
/// until it restarts or the next Deploy. A copy whose spec went unconfirmed leaves
/// M, which only ever keeps C In. A Global Service uses only the first rule.
///
/// R is the replica count in W's spec. A replicas-only Deploy that starts no copy
/// leaves every spec with the old count, so after scaling down without starting a
/// copy, a returning Machine still counts the old R.
pub(crate) fn superseded(
    candidates: &[Candidate<'_>],
    specs: &BTreeMap<ContainerId, ResolvedServiceSpec>,
) -> (Vec<Superseded>, usize) {
    let mut unjudged = 0;
    let superseded = candidates
        .iter()
        .filter_map(|candidate| {
            let copy = candidate.copy;
            judge(candidate, specs)
                .unwrap_or_else(|why| {
                    tracing::info!(
                        "boot pass left {}/{} in: {why}",
                        copy.identity(),
                        copy.container_id
                    );
                    unjudged += 1;
                    false
                })
                .then(|| Superseded {
                    service: copy.identity(),
                    container: copy.container_id,
                    by: candidate
                        .newest
                        .first()
                        .map_or(copy.copy_gen(), |newest| newest.copy_gen()),
                })
        })
        .collect();
    (superseded, unjudged)
}

/// Whether [`superseded`] sets `copy` Out, or why it cannot decide.
fn judge(
    Candidate {
        copy,
        newest,
        routed,
    }: &Candidate<'_>,
    specs: &BTreeMap<ContainerId, ResolvedServiceSpec>,
) -> Result<bool, &'static str> {
    let spec = |copy: &ContainerObservation| specs.get(&copy.container_id);
    let current = spec(copy).ok_or("this Machine could not read it")?;
    let mut newest = newest.iter().map(|sibling| spec(sibling).map(deploy_input));
    let wanted = newest
        .next()
        .flatten()
        .ok_or("its newest sibling's owner did not confirm it")?;
    if !newest.all(|sibling| sibling.as_ref() == Some(&wanted)) {
        return Err("its newest siblings disagree or did not answer");
    }
    if recreates(&wanted, current) {
        return Ok(true);
    }
    let ServiceMode::Replicated { replicas } = wanted.mode else {
        return Ok(false);
    };
    let rank =
        |copy: &ContainerObservation| (std::cmp::Reverse(copy.copy_gen()), copy.container_id);
    let above = routed
        .iter()
        .filter(|sibling| {
            rank(sibling) < rank(copy)
                && spec(sibling).is_some_and(|spec| !recreates(&wanted, spec))
        })
        .count();
    Ok(u32::try_from(above).is_ok_and(|above| above >= replicas.get()))
}

/// `row`'s full spec as its owner answers for it, retried until `retry_until`.
/// `None` when the owner never answers, or answers that the copy is not the In
/// copy at the gen the row shows.
async fn confirmed<H: BootHost>(
    host: &H,
    row: &ContainerObservation,
    retry_until: Instant,
) -> Option<(ResolvedServiceSpec, bool)> {
    let (machine, container) = (row.machine_id, row.container_id);
    loop {
        if let Some(answer) = host.inspect(machine, container).await {
            let serves = answer.runtime.may_serve() && answer.address.is_some();
            if answer.container_id != container
                || answer.identity() != row.identity()
                || answer.resolved_spec.publishes_hostname()
                    != row.resolved_spec.publishes_hostname()
            {
                return None;
            }
            let spec = confirmed_row(row, answer).map(|spec| (spec, serves));
            if spec.is_none() {
                tracing::info!(
                    "boot pass trusts no row for {container}: {machine} no longer reports it In at gen {}",
                    row.copy_gen()
                );
            }
            return spec;
        }
        if Instant::now() + PEER_RETRY > retry_until {
            tracing::info!("boot pass could not read {container} from {machine}");
            return None;
        }
        tokio::time::sleep(PEER_RETRY).await;
    }
}

pub async fn run(host: DaemonHost, first_synced: watch::Receiver<bool>) {
    let round = Mutex::new((host.machine.record(), 0));
    run_pass(Session { host, round }, first_synced).await;
}

async fn run_pass<H: BootHost>(host: H, first_synced: watch::Receiver<bool>) {
    let deadline = Instant::now() + BOOT_PASS_WAIT;
    let mut sent = 0;
    let pass = pass(&host, first_synced, deadline, &mut sent);
    match tokio::time::timeout_at(deadline, pass).await {
        Ok(Ok(())) => {}
        Ok(Err(Unready::Never(why))) => tracing::info!("boot pass skipped: {why}"),
        Ok(Err(Unready::Settling(why))) => {
            tracing::warn!(
                "boot pass left every copy here In, no view settled within {}s: {why}",
                SETTLE.as_secs()
            );
        }
        Err(_) => {
            // An admitted Out finishes even when the pass stops waiting for it.
            tracing::warn!(
                "boot pass stopped after {}s; {sent} Outs already sent may still finish",
                BOOT_PASS_WAIT.as_secs()
            );
        }
    }
}

async fn pass<H: BootHost>(
    host: &H,
    mut first_synced: watch::Receiver<bool>,
    deadline: Instant,
    sent: &mut usize,
) -> Result<(), Unready> {
    if first_synced.wait_for(|synced| *synced).await.is_err() {
        std::future::pending::<()>().await;
    }
    let local = host.machine_id();
    let retry_until = deadline.checked_sub(OUT_MARGIN).unwrap_or(deadline);
    let mut fetched = BTreeMap::new();
    let binding = |row: &ContainerObservation| {
        (
            row.container_id,
            row.machine_id,
            row.copy_gen(),
            row.identity(),
        )
    };
    let mut tried = BTreeSet::new();
    let mut outs = BTreeSet::new();
    let mut backoff = ROUND_BACKOFF;
    let (mut settling, mut settle_backoff) = (Duration::ZERO, ROUND_BACKOFF);
    let mut record = None;
    loop {
        let (observed, heard) = match sweep(host).await {
            Ok(swept) => swept,
            Err(Unready::Settling(why)) => {
                let wait = jittered(settle_backoff);
                if settling + wait > SETTLE || Instant::now() + wait >= retry_until {
                    return Err(Unready::Settling(why));
                }
                tracing::info!("boot pass looks again in {wait:?}: {why}");
                tokio::time::sleep(wait).await;
                settling += wait;
                settle_backoff = (settle_backoff * 2).min(ROUND_BACKOFF_MAX);
                continue;
            }
            Err(never) => return Err(never),
        };
        if record
            .replace(observed.record)
            .is_some_and(|was| was != observed.record)
        {
            fetched.clear();
            tried.clear();
        }
        let rows = candidates(&local, &observed, &heard)
            .iter()
            .flat_map(Candidate::rows)
            .filter(|row| !fetched.contains_key(&binding(row)))
            .map(|row| (binding(row), row))
            .collect::<BTreeMap<_, _>>();
        if rows.keys().any(|container| !tried.contains(container)) {
            tried.extend(rows.keys().cloned());
            fetched.extend(
                join_all(rows.into_iter().map(|(container, row)| async move {
                    Some((container, confirmed(host, row, retry_until).await?))
                }))
                .await
                .into_iter()
                .flatten(),
            );
            continue;
        }
        let current = observed
            .containers
            .iter()
            .filter_map(|row| {
                fetched
                    .get(&binding(row))
                    .map(|answer| (row.container_id, answer))
            })
            .collect();
        decide(host, &observed, &heard, &current, &mut outs, sent).await;
        let left = unresolved(&local, &observed, &heard, &outs);
        if left == 0 {
            return Ok(());
        }
        let wait = jittered(backoff);
        if Instant::now() + wait >= retry_until {
            tracing::info!(
                "boot pass left {left} In copies here, a proxy never answered for their Service"
            );
            return Ok(());
        }
        tracing::info!(
            "boot pass asks again in {wait:?}, a proxy didn't answer for {left} In copies here"
        );
        tokio::time::sleep(wait).await;
        backoff = (backoff * 2).min(ROUND_BACKOFF_MAX);
        tried.clear();
    }
}

fn jittered(backoff: Duration) -> Duration {
    backoff.mul_f64(1.0 + fastrand::f64() / 2.0)
}

async fn sweep<H: BootHost>(host: &H) -> Result<(Observed, Answers), Unready> {
    let observed = host.observe().await?;
    let heard = ask(host, &observed).await;
    Ok((observed, heard))
}

async fn decide<H: BootHost>(
    host: &H,
    observed: &Observed,
    heard: &Answers,
    fetched: &BTreeMap<ContainerId, &(ResolvedServiceSpec, bool)>,
    outs: &mut BTreeSet<ContainerId>,
    sent: &mut usize,
) {
    let not_serving = fetched
        .iter()
        .filter(|(_, (_, serves))| !*serves)
        .map(|(container, _)| *container)
        .collect::<BTreeSet<_>>();
    let specs = fetched
        .iter()
        .map(|(container, (spec, _))| (*container, spec.clone()))
        .collect();
    let mut judged = candidates(&host.machine_id(), observed, heard);
    for candidate in &mut judged {
        if !candidate.copy.resolved_spec.publishes_hostname() {
            candidate
                .newest
                .retain(|sibling| !not_serving.contains(&sibling.container_id));
            candidate
                .routed
                .retain(|sibling| !not_serving.contains(&sibling.container_id));
        }
    }
    let (superseded, unjudged) = superseded(&judged, &specs);
    if unjudged > 0 {
        tracing::info!(
            "boot pass could not judge {unjudged} In copies here, their specs went unconfirmed"
        );
    } else if superseded.is_empty() {
        tracing::info!("boot pass found no In copy here that a Deploy would replace");
    }
    for Superseded {
        service,
        container,
        by,
    } in superseded
    {
        if !outs.insert(container) {
            continue;
        }
        let want = ContainerWant::Out {
            container: ContainerLocator::Id(container),
            allow_empty: false,
            expect: Some(CopyRotation::In),
        };
        *sent += 1;
        match host.ensure(want).await {
            Ok(EnsuredContainer::Ensured { .. }) => {
                tracing::info!(
                    "boot pass set {service}/{container} out, gen {by} is routed everywhere"
                );
            }
            Ok(EnsuredContainer::Refused { refusal, .. }) => {
                tracing::info!(
                    "boot pass left {service}/{container} in: {}",
                    refusal.message
                );
            }
            Err(error) => {
                tracing::warn!(error = %ployz_core::error_chain::inline(&error), "boot pass could not set {service}/{container} out");
            }
        }
    }
}

pub struct DaemonHost {
    pub machine_id: MachineId,
    pub machine: LocalMachine,
    pub machines: MachineView,
}

struct Session {
    host: DaemonHost,
    /// The record the latest sweep read, and how often it changed. Every fetch and
    /// Out after that sweep runs only while the record is still this one.
    round: Mutex<(Arc<LocalMachineRecord>, u64)>,
}

impl Session {
    fn check_record(&self) -> Result<(), LocalMachineError> {
        let round = self.round.lock().unwrap_or_else(PoisonError::into_inner);
        if Arc::ptr_eq(&round.0, &self.host.machine.record()) {
            Ok(())
        } else {
            Err(LocalMachineError::Unavailable(
                "Machine assignments changed during the boot pass.",
            ))
        }
    }

    /// Binds this sweep to the current record.
    fn rebind(&self) -> (Arc<LocalMachineRecord>, u64) {
        let record = self.host.machine.record();
        let mut round = self.round.lock().unwrap_or_else(PoisonError::into_inner);
        if !Arc::ptr_eq(&round.0, &record) {
            *round = (record, round.1 + 1);
        }
        round.clone()
    }
}

fn has_peer(assignments: &[Machine], local: MachineId) -> bool {
    assignments.iter().any(|machine| machine.id == local)
        && assignments.iter().any(|machine| machine.id != local)
}

/// What this Machine's record and view show, or why they show nothing to judge
/// yet. A Machine alone, a record of another Machine or a conflict never settles.
fn read(
    local: MachineId,
    record: &LocalMachineRecord,
    machines: Option<&ViewedMachines>,
) -> Result<(Vec<ContainerObservation>, Membership), Unready> {
    let assignments = record.assignments();
    if record.id() != local || record.conflicts().next().is_some() || !has_peer(assignments, local)
    {
        return Err(Unready::Never(
            "Boot cleanup needs undisputed assignments for this Machine and a peer.",
        ));
    }
    let machines = machines.ok_or(Unready::Settling("The Machine view is unavailable."))?;
    if !machines.conflicts.is_empty() {
        return Err(Unready::Never(
            "The Machine view holds conflicting Machines.",
        ));
    }
    let membership = required_ackers(machines);
    if !membership.ackers.complete()
        || assignments.len() != machines.observations.len()
        || assignments.iter().any(|assigned| {
            !machines.get(&assigned.id).is_some_and(|peer| {
                peer.subnet == assigned.subnet
                    && peer.public_key == assigned.public_key
                    && peer.waypost_key == assigned.waypost_key
            })
        })
    {
        return Err(Unready::Settling(
            "The Machine view does not match the current assignments yet.",
        ));
    }
    let mut containers = Vec::new();
    for assigned in assignments {
        let (copies, current) = machines.containers(assigned);
        if !current {
            return Err(Unready::Settling(
                "An owner's inventory is not current yet.",
            ));
        }
        containers.extend_from_slice(copies);
    }
    let mut ids = BTreeSet::new();
    if containers.iter().any(|copy| !ids.insert(copy.container_id)) {
        return Err(Unready::Never(
            "More than one copy has the same Container ID.",
        ));
    }
    Ok((containers, membership))
}

impl BootHost for Session {
    fn machine_id(&self) -> MachineId {
        self.host.machine_id
    }

    async fn observe(&self) -> Result<Observed, Unready> {
        let (record, epoch) = self.rebind();
        let machines = self.host.machines.current();
        let (containers, membership) = read(self.machine_id(), &record, machines.as_deref())?;
        if self.check_record().is_err() {
            return Err(Unready::Settling(
                "Machine assignments changed while the boot pass read them.",
            ));
        }
        Ok(Observed {
            containers,
            membership,
            record: epoch,
        })
    }

    async fn routes(&self, membership: &Membership, asked: Question) -> Answers {
        let Some(waits) = self.host.machine.route_waits() else {
            return Answers::new();
        };
        let within = crate::live_routes::READ_BOUND;
        let questions = asked
            .iter()
            .map(|(service, copies)| ployz_core::RouteQuestion {
                token: None,
                service: service.clone(),
                asked: copies.clone(),
                satisfied: BTreeSet::new(),
                budget_ms: crate::live_routes::millis(within),
                proxies: BTreeSet::new(),
            })
            .collect();
        let replies = waits.read(questions, &membership.proxies(), within).await;
        asked
            .into_keys()
            .zip(replies.into_iter().map(|(_, heard)| heard))
            .collect()
    }

    async fn inspect(
        &self,
        machine: MachineId,
        container: ContainerId,
    ) -> Option<ContainerObservation> {
        if machine == self.machine_id() {
            return self.host
                .machine
                .containers()?
                .observation().inspect_managed(&container, &machine)
                .await
                .inspect_err(|error| {
                    tracing::debug!(error = %ployz_core::error_chain::inline(error), "boot pass could not inspect {container}");
                })
                .ok();
        }
        self.check_record().ok()?;
        let answer = self.host.machine.inspect_peer(machine, container).await?;
        self.check_record().ok()?;
        Some(answer.container)
    }

    async fn ensure(&self, want: ContainerWant) -> Result<EnsuredContainer, LocalMachineError> {
        self.check_record()?;
        self.host.machine.ensure_container(want, None).await
    }
}

#[cfg(test)]
#[path = "boot_pass_tests.rs"]
mod tests;
