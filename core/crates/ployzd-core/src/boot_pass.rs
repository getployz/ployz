use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    net::{IpAddr, SocketAddr},
    time::Duration,
};

use futures_util::future::join_all;
use ployz_core::{
    Asked, ContainerId, ContainerKind, ContainerLocator, ContainerObservation, ContainerWant,
    CopyRotation, EnsuredContainer, Gen, MACHINE_API_PORT, Machine, MachineId, QualifiedService,
    RequestedServiceSpec, ResolvedServiceSpec, RouteQuestion, ServiceMode,
};
use tokio::{sync::watch, time::Instant};

use crate::{
    corrosion::{
        AdminClient, Error as CorrosionError, MachineView, ReplicatedObservations, ReplicatedStore,
        wait_for_catch_up,
    },
    ingress::PublishedRoutes,
    live_routes::{Heard, Question, READ_BOUND},
    machine::{LocalMachine, LocalMachineError},
    mesh_peer::{confirmed_row, deploy_input, inspect_peer, recreates, target_versions},
    route_acks::{Membership, sample_ackers},
};

pub(crate) const BOOT_PASS_WAIT: Duration = ployz_core::ACK_WAIT;

const PEER_TIMEOUT: Duration = Duration::from_secs(2);
const INSPECT_TIMEOUT: Duration = Duration::from_secs(10);
const PEER_RETRY: Duration = Duration::from_secs(1);
/// Retries end this long before the deadline, so the Outs they decide still go.
const OUT_MARGIN: Duration = Duration::from_secs(30);
const ROUND_BACKOFF: Duration = Duration::from_secs(1);
const ROUND_BACKOFF_MAX: Duration = Duration::from_secs(8);

pub(crate) type Answers = BTreeMap<QualifiedService, BTreeMap<MachineId, Heard>>;

pub trait BootHost: Send + Sync {
    fn machine_id(&self) -> MachineId;
    /// One round over the peers. The first answer wins.
    fn peer_targets(&self) -> impl Future<Output = Peers> + Send;
    fn local_actor(&self) -> impl Future<Output = Result<String, CorrosionError>> + Send;
    fn catch_up(
        &self,
        target: &BTreeMap<String, i64>,
    ) -> impl Future<Output = Result<(), CorrosionError>> + Send;
    fn observe(&self) -> impl Future<Output = Result<Observed, CorrosionError>> + Send;
    fn routes(
        &self,
        membership: &Membership,
        asked: Question,
    ) -> impl Future<Output = Answers> + Send;
    /// `container` as `machine` observes it now, with the environment and Config
    /// content a store row drops. `None` means it did not answer.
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
pub enum Peers {
    /// This Machine founded the Cluster, and its Machine list names no other
    /// Machine and has no partly replicated row. An empty list counts too. A
    /// joiner is never alone: its first read can predate its peers' rows.
    Alone,
    /// The Machine list is unread, or no peer answered.
    Silent,
    /// A peer's store versions.
    Answered(BTreeMap<String, i64>),
}

#[derive(Clone)]
pub struct Observed {
    pub(crate) containers: Vec<ContainerObservation>,
    pub(crate) membership: Membership,
}

struct Candidate<'a> {
    copy: &'a ContainerObservation,
    routed: Vec<&'a ContainerObservation>,
    newest: Gen,
    needs_routes: bool,
}

impl<'a> Candidate<'a> {
    fn rows(&self) -> impl Iterator<Item = &'a ContainerObservation> + '_ {
        std::iter::once(self.copy).chain(self.routed.iter().copied())
    }
}

type CopyKey = (MachineId, ContainerId, Gen);
type Inspections = BTreeMap<CopyKey, Result<Confirmed, &'static str>>;

enum Round<'a> {
    Inspect(BTreeMap<CopyKey, &'a ContainerObservation>),
    Decide(Vec<Candidate<'a>>, usize),
}

struct Confirmed {
    spec: ResolvedServiceSpec,
    serves: bool,
}

fn key(copy: &ContainerObservation) -> CopyKey {
    (copy.machine_id, copy.container_id, copy.copy_gen())
}

async fn ask<H: BootHost>(
    host: &H,
    membership: &Membership,
    asked: Question,
    publishes: &watch::Receiver<PublishedRoutes>,
) -> Answers {
    if asked.is_empty() {
        return Answers::new();
    }
    let own = Heard::of(publishes.borrow().evidence.answer(&asked));
    let mut heard = host.routes(membership, asked.clone()).await;
    for service in asked.keys() {
        heard
            .entry(service.clone())
            .or_default()
            .insert(host.machine_id(), own.clone());
    }
    heard
}

async fn round<'a, H: BootHost>(
    host: &H,
    observed: &'a Observed,
    publishes: &watch::Receiver<PublishedRoutes>,
    sent: &BTreeSet<ContainerId>,
    fetched: &Inspections,
) -> Round<'a> {
    let membership = &observed.membership;
    if !membership.complete() {
        return Round::Decide(Vec::new(), 0);
    }
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    for copy in &observed.containers {
        if copy.kind == ContainerKind::ServiceContainer
            && *copy.rotation() == CopyRotation::In
            && !membership.down.contains(&copy.machine_id)
        {
            groups.entry(copy.identity()).or_default().push(copy);
        }
    }
    let mut asked = Question::new();
    let mut local = Vec::new();
    for (service, copies) in &groups {
        for &copy in copies {
            if copy.machine_id != host.machine_id()
                || sent.contains(&copy.container_id)
                || !copies.iter().any(|other| {
                    other.container_id != copy.container_id && other.copy_gen() > copy.copy_gen()
                })
            {
                continue;
            }
            let needs_routes = membership.must_ack(&copy.resolved_spec);
            if needs_routes {
                asked.entry(service.clone()).or_insert_with(|| {
                    Asked::Copies(copies.iter().map(|other| other.container_id).collect())
                });
            }
            local.push((service, copies, copy, needs_routes));
        }
    }
    let heard = ask(host, membership, asked, publishes).await;
    let mut missing = 0;
    let mut ready = Vec::new();
    for (service, copies, copy, needs_routes) in local {
        let reply = |proxy: &MachineId| heard.get(service).and_then(|answers| answers.get(proxy));
        if needs_routes && !membership.all_acked(|proxy| reply(proxy).is_some_and(Heard::answered))
        {
            missing += 1;
            continue;
        }
        let routed = copies
            .iter()
            .copied()
            .filter(|sibling| sibling.container_id != copy.container_id)
            .filter(|sibling| {
                if needs_routes {
                    membership.all_acked(|proxy| {
                        reply(proxy)
                            .is_some_and(|routes| routes.routes_in(service, &sibling.container_id))
                    })
                } else {
                    sibling.runtime.may_serve() && sibling.address.is_some()
                }
            })
            .collect::<Vec<_>>();
        if let Some(newest) = routed.iter().map(|sibling| sibling.copy_gen()).max()
            && newest > copy.copy_gen()
        {
            ready.push(Candidate {
                copy,
                routed,
                newest,
                needs_routes,
            });
        }
    }
    let inspect = ready
        .iter()
        .flat_map(Candidate::rows)
        .map(|row| (key(row), row))
        .filter(|(id, _)| !fetched.get(id).is_some_and(Result::is_ok))
        .collect::<BTreeMap<_, _>>();
    if inspect.keys().any(|id| !fetched.contains_key(id)) {
        Round::Inspect(inspect)
    } else {
        Round::Decide(ready, missing)
    }
}

fn agreed_input<'a>(
    mut newest: impl Iterator<Item = Result<&'a Confirmed, &'static str>>,
) -> Result<RequestedServiceSpec, &'static str> {
    let Some(first) = newest.next() else {
        return Err("none of the newest siblings still serves");
    };
    let wanted = deploy_input(&first?.spec);
    for other in newest {
        if deploy_input(&other?.spec) != wanted {
            return Err("its newest siblings disagree");
        }
    }
    Ok(wanted)
}

fn rank(row: &ContainerObservation) -> (std::cmp::Reverse<Gen>, ContainerId) {
    (std::cmp::Reverse(row.copy_gen()), row.container_id)
}

fn superseded(candidate: &Candidate<'_>, fetched: &Inspections) -> Result<bool, &'static str> {
    let copy = candidate.copy;
    let read = |row: &ContainerObservation| match fetched.get(&key(row)) {
        Some(Ok(confirmed)) => Ok(confirmed),
        Some(Err(reason)) => Err(*reason),
        None => Err("this copy has not been inspected"),
    };
    let current = read(copy)?;
    let routed = candidate
        .routed
        .iter()
        .map(|&row| (row, read(row)))
        .filter(|(_, answer)| candidate.needs_routes || answer.map_or(true, |owner| owner.serves));
    let wanted = agreed_input(
        routed
            .clone()
            .filter(|(row, _)| row.copy_gen() == candidate.newest)
            .map(|(_, check)| check),
    )?;
    if recreates(&wanted, &current.spec) {
        return Ok(true);
    }
    let ServiceMode::Replicated { replicas } = wanted.mode else {
        return Ok(false);
    };
    let above = routed
        .filter(|(row, checked)| {
            rank(row) < rank(copy) && checked.is_ok_and(|answer| !recreates(&wanted, &answer.spec))
        })
        .count();
    Ok(u32::try_from(above).is_ok_and(|above| above >= replicas.get()))
}

async fn confirmed<H: BootHost>(
    host: &H,
    row: &ContainerObservation,
    retry_until: Instant,
) -> Result<Confirmed, &'static str> {
    let (machine, container) = (row.machine_id, row.container_id);
    loop {
        if let Some(answer) = host.inspect(machine, container).await {
            let serves = answer.runtime.may_serve() && answer.address.is_some();
            let spec = confirmed_row(row, answer).map(|spec| Confirmed { spec, serves });
            if spec.is_none() {
                tracing::info!(
                    "boot pass trusts no row for {container}: {machine} no longer reports it In at gen {}",
                    row.copy_gen()
                );
            }
            return spec.ok_or("its owner no longer confirms that copy");
        }
        if Instant::now() + PEER_RETRY > retry_until {
            tracing::info!("boot pass could not read {container} from {machine}");
            return Err("its owner did not answer");
        }
        tokio::time::sleep(PEER_RETRY).await;
    }
}

/// Runs the whole pass under one [`BOOT_PASS_WAIT`] deadline, and stops it there.
pub async fn run<H: BootHost>(
    host: H,
    first_synced: watch::Receiver<bool>,
    route_publishes: watch::Receiver<PublishedRoutes>,
) {
    let deadline = Instant::now() + BOOT_PASS_WAIT;
    let mut sent = 0;
    let pass = pass(&host, first_synced, route_publishes, deadline, &mut sent);
    match tokio::time::timeout_at(deadline, pass).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => {
            tracing::warn!(error = %ployz_core::error_chain::inline(&error), "boot pass skipped, could not read the store");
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

/// Waits for this Machine's first container sync, a peer's store versions,
/// catch-up to them, and a route publish that read the store after catch-up, then
/// decides once.
async fn pass<H: BootHost>(
    host: &H,
    mut first_synced: watch::Receiver<bool>,
    mut route_publishes: watch::Receiver<PublishedRoutes>,
    deadline: Instant,
    sent: &mut usize,
) -> Result<(), CorrosionError> {
    if first_synced.wait_for(|synced| *synced).await.is_err() {
        std::future::pending::<()>().await;
    }
    let mut target = loop {
        match host.peer_targets().await {
            Peers::Answered(target) => break target,
            Peers::Alone => {
                tracing::info!(
                    "boot pass skipped, this Machine is the only one in its Machine list"
                );
                return Ok(());
            }
            Peers::Silent => tokio::time::sleep(PEER_RETRY).await,
        }
    };
    // A power cut can lose this Machine's last commits, which only its own later
    // writes would replace, so its own actor is never a target.
    let local = actor_key(&host.local_actor().await?);
    target.retain(|actor, _| actor_key(actor) != local);
    host.catch_up(&target).await?;
    tracing::info!("boot pass caught up to the peer's store versions");
    // The publish in flight may have read the store before catch-up, so the one
    // after it is the first that surely read it after.
    let after = route_publishes.borrow_and_update().count + 2;
    if route_publishes
        .wait_for(|published| published.count >= after)
        .await
        .is_err()
    {
        return std::future::pending().await;
    }
    tracing::info!("boot pass saw this Machine's routes published after catch-up");
    let retry_until = deadline.checked_sub(OUT_MARGIN).unwrap_or(deadline);
    let mut fetched = Inspections::new();
    let mut outs = BTreeSet::new();
    let mut backoff = ROUND_BACKOFF;
    loop {
        let observed = host.observe().await?;
        let (ready, left) = match round(host, &observed, &route_publishes, &outs, &fetched).await {
            Round::Decide(ready, left) => (ready, left),
            Round::Inspect(rows) => {
                fetched.extend(
                    join_all(rows.into_iter().map(|(key, row)| async move {
                        (key, confirmed(host, row, retry_until).await)
                    }))
                    .await,
                );
                continue;
            }
        };
        for candidate in ready {
            let service = candidate.copy.identity();
            let container = candidate.copy.container_id;
            match superseded(&candidate, &fetched) {
                Ok(true) => {
                    outs.insert(container);
                    *sent += 1;
                    retire(host, &service, container, candidate.newest).await;
                }
                Ok(false) => {}
                Err(why) => tracing::info!("boot pass left {service}/{container} in: {why}"),
            }
        }
        if left == 0 {
            return Ok(());
        }
        let wait = backoff.mul_f64(1.0 + fastrand::f64() / 2.0);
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
        fetched.retain(|_, answer| answer.is_ok());
    }
}

async fn retire<H: BootHost>(
    host: &H,
    service: &QualifiedService,
    container: ContainerId,
    by: Gen,
) {
    let want = ContainerWant::Out {
        container: ContainerLocator::Id(container),
        allow_empty: false,
        expect: Some(CopyRotation::In),
    };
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

fn actor_key(actor: &str) -> String {
    actor.replace('-', "").to_ascii_lowercase()
}

fn alone(
    machines: &ReplicatedObservations<Machine, MachineId>,
    local: &MachineId,
    bootstrap: &[Machine],
) -> bool {
    bootstrap.is_empty()
        && machines.incomplete_ids.is_empty()
        && machines
            .observations
            .iter()
            .all(|machine| machine.id == *local)
}

pub struct DaemonHost {
    pub machine_id: MachineId,
    pub machine: LocalMachine,
    pub replicated: ReplicatedStore,
    pub machines: MachineView,
    pub admin: AdminClient,
}

impl BootHost for DaemonHost {
    fn machine_id(&self) -> MachineId {
        self.machine_id
    }

    async fn peer_targets(&self) -> Peers {
        let Some(machines) = self.machines.current() else {
            return Peers::Silent;
        };
        if alone(
            &machines,
            &self.machine_id,
            &self.machine.record().bootstrap(),
        ) {
            return Peers::Alone;
        }
        for peer in machines
            .observations
            .iter()
            .filter(|peer| peer.id != self.machine_id)
        {
            let address =
                SocketAddr::new(IpAddr::V6(peer.management_address().0), MACHINE_API_PORT);
            match tokio::time::timeout(PEER_TIMEOUT, target_versions(address)).await {
                Ok(Ok(target)) => {
                    tracing::info!("boot pass read store versions from {}", peer.name);
                    return Peers::Answered(target);
                }
                Ok(Err(error)) => {
                    tracing::debug!(error = %ployz_core::error_chain::inline(&error), "boot pass could not ask {}", peer.name);
                }
                Err(_) => tracing::debug!("boot pass timed out asking {}", peer.name),
            }
        }
        Peers::Silent
    }

    async fn local_actor(&self) -> Result<String, CorrosionError> {
        self.replicated.local_actor().await
    }

    async fn catch_up(&self, target: &BTreeMap<String, i64>) -> Result<(), CorrosionError> {
        wait_for_catch_up(&self.replicated, target).await
    }

    async fn observe(&self) -> Result<Observed, CorrosionError> {
        let (containers, disabled) = tokio::try_join!(
            self.replicated.containers(),
            self.replicated.disabled_proxies()
        )?;
        let machines = self.machines.snapshot()?;
        let membership = sample_ackers(&machines, &disabled, &self.machine_id, &self.admin).await;
        Ok(Observed {
            containers: containers.observations,
            membership,
        })
    }

    async fn routes(&self, membership: &Membership, asked: Question) -> Answers {
        let Some(waits) = self.machine.route_waits() else {
            return Answers::new();
        };
        let proxies = membership
            .proxies()
            .into_iter()
            .filter(|proxy| proxy.id != self.machine_id)
            .collect::<Vec<_>>();
        let services = asked.keys().cloned().collect::<Vec<_>>();
        let questions = asked
            .into_iter()
            .map(|(service, asked)| RouteQuestion {
                token: None,
                service,
                asked,
                satisfied: BTreeSet::new(),
                budget_ms: crate::live_routes::millis(READ_BOUND),
                proxies: BTreeSet::new(),
            })
            .collect();
        waits
            .read(questions, &proxies, READ_BOUND)
            .await
            .into_iter()
            .zip(services)
            .map(|((_, heard), service)| (service, heard))
            .collect()
    }

    async fn inspect(
        &self,
        machine: MachineId,
        container: ContainerId,
    ) -> Option<ContainerObservation> {
        if machine == self.machine_id {
            return self
                .machine
                .containers()?
                .observation().inspect_managed(&container, &machine)
                .await
                .inspect_err(|error| {
                    tracing::debug!(error = %ployz_core::error_chain::inline(error), "boot pass could not inspect {container}");
                })
                .ok();
        }
        let (name, address) = {
            let machines = self.machines.current()?;
            let peer = machines.get(&machine)?;
            (peer.name.clone(), peer.management_address())
        };
        inspect_peer(&name, address, container, INSPECT_TIMEOUT)
            .await
            .map(|details| details.container)
    }

    async fn ensure(&self, want: ContainerWant) -> Result<EnsuredContainer, LocalMachineError> {
        self.machine.ensure_container(want, None).await
    }
}

#[cfg(test)]
#[path = "boot_pass_tests.rs"]
mod tests;
