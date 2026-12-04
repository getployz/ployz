//! Once per daemon start, set Out each In copy on this Machine that a Deploy
//! would make anew, or that its Service has more of than it asks for, beside the
//! newest In copies every live proxy routes. A Machine
//! powered off during a Deploy comes back with its old copy In, and proxies would
//! route it again. The pass decides only after this Machine has caught up with a
//! peer's store and its own ingress has published since, and it never stops a
//! Container. It asks the proxies only about Services with a local In copy that a
//! newer In sibling may supersede, so a quiet boot reads no routes.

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
    ResolvedServiceSpec, RouteQuestion, Routed, ServiceMode,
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
    route_acks::{Ackers, Membership, sample_ackers},
};

pub(crate) const BOOT_PASS_WAIT: Duration = ployz_core::ACK_WAIT;
const PEER_TIMEOUT: Duration = Duration::from_secs(2);
const INSPECT_TIMEOUT: Duration = Duration::from_secs(10);
const PEER_RETRY: Duration = Duration::from_secs(1);
/// Retries end this long before the deadline, so the Outs they decide still go.
const OUT_MARGIN: Duration = Duration::from_secs(30);
/// The first wait before asking again a proxy that didn't answer; each one doubles to
/// [`ROUND_BACKOFF_MAX`].
const ROUND_BACKOFF: Duration = Duration::from_secs(1);
const ROUND_BACKOFF_MAX: Duration = Duration::from_secs(8);

/// Each proxy's answer per Service: the asked copies it may route, or `None` when it
/// didn't answer or answered unknown.
pub(crate) type Answers =
    BTreeMap<QualifiedService, BTreeMap<MachineId, Option<BTreeMap<ContainerId, Routed>>>>;

pub(crate) trait BootHost: Send + Sync {
    fn machine_id(&self) -> MachineId;
    /// One round over the peers. The first answer wins.
    fn peer_targets(&self) -> impl Future<Output = Peers> + Send;
    fn local_actor(&self) -> impl Future<Output = Result<String, CorrosionError>> + Send;
    fn catch_up(
        &self,
        target: &BTreeMap<String, i64>,
    ) -> impl Future<Output = Result<(), CorrosionError>> + Send;
    fn observe(&self) -> impl Future<Output = Result<Observed, CorrosionError>> + Send;
    /// What each of `membership`'s proxies but this Machine's answers about `asked`,
    /// within [`READ_BOUND`].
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
pub(crate) enum Peers {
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
pub(crate) struct Observed {
    pub(crate) containers: Vec<ContainerObservation>,
    pub(crate) membership: Membership,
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

fn serving(membership: &Membership, copy: &ContainerObservation) -> bool {
    copy.kind == ContainerKind::ServiceContainer
        && *copy.rotation() == CopyRotation::In
        && !membership.down.contains(&copy.machine_id)
}

/// Each local In copy whose proxies must ack, beside a newer In sibling on a live
/// Machine: the only copies the pass asks the proxies about. A Machine list that is
/// only partly replicated, or never read, yields nothing.
fn pre_candidates<'a>(
    local: &MachineId,
    Observed {
        containers,
        membership,
    }: &'a Observed,
) -> Vec<&'a ContainerObservation> {
    if !membership.ackers.complete() {
        return Vec::new();
    }
    containers
        .iter()
        .filter(|copy| {
            copy.machine_id == *local
                && serving(membership, copy)
                && membership.ackers.must_ack(&copy.resolved_spec)
                && containers.iter().any(|sibling| {
                    serving(membership, sibling)
                        && sibling.container_id != copy.container_id
                        && sibling.identity() == copy.identity()
                        && sibling.copy_gen() > copy.copy_gen()
                })
        })
        .collect()
}

/// Each proxy's answer about every serving copy of each pre-candidate's Service. This
/// Machine's own answer comes from `route_publishes`, what its ingress applied since it
/// started.
async fn ask<H: BootHost>(
    host: &H,
    observed: &Observed,
    route_publishes: &watch::Receiver<PublishedRoutes>,
) -> Answers {
    let local = host.machine_id();
    let asked: Question = pre_candidates(&local, observed)
        .into_iter()
        .map(|copy| {
            let service = copy.identity();
            let copies = observed
                .containers
                .iter()
                .filter(|sibling| {
                    serving(&observed.membership, sibling) && sibling.identity() == service
                })
                .map(|sibling| sibling.container_id)
                .collect();
            (service, Asked::Copies(copies))
        })
        .collect();
    if asked.is_empty() {
        return Answers::new();
    }
    let own = route_publishes.borrow().evidence.answer(&asked);
    let mut heard = host.routes(&observed.membership, asked.clone()).await;
    for service in asked.keys() {
        let own = own
            .as_ref()
            .map(|own| own.get(service).cloned().unwrap_or_default());
        heard.entry(service.clone()).or_default().insert(local, own);
    }
    heard
}

/// Whether `proxy` answered that it routes `copy` In.
fn routes_in(heard: &Answers, proxy: &MachineId, copy: &ContainerObservation) -> bool {
    heard
        .get(&copy.identity())
        .and_then(|routes| routes.get(proxy))
        .and_then(Option::as_ref)
        .is_some_and(|routed| routed.get(&copy.container_id) == Some(&Routed::In))
}

/// Each local In copy that has a newer In sibling every live proxy routes. A
/// Machine list that is only partly replicated, or never read, yields nothing, and
/// a copy on a Down Machine serves no one. A proxy that didn't answer routes nothing.
fn candidates<'a>(
    local: &MachineId,
    Observed {
        containers,
        membership,
    }: &'a Observed,
    heard: &Answers,
) -> Vec<Candidate<'a>> {
    if !membership.ackers.complete() {
        return Vec::new();
    }
    let serving = |copy: &&ContainerObservation| serving(membership, copy);
    containers
        .iter()
        .filter(serving)
        .filter(|copy| copy.machine_id == *local)
        .filter_map(|copy| {
            let service = copy.identity();
            let acked = |sibling: &ContainerObservation| {
                if !membership.ackers.must_ack(&copy.resolved_spec) {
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

/// The pre-candidates left In whose Service some required proxy hasn't answered for.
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
                        .is_some_and(Option::is_some)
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

/// Runs the whole pass under one [`BOOT_PASS_WAIT`] deadline, and stops it there.
pub(crate) async fn run<H: BootHost>(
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
    let local = host.machine_id();
    let retry_until = deadline.checked_sub(OUT_MARGIN).unwrap_or(deadline);
    let mut fetched = BTreeMap::new();
    let mut outs = BTreeSet::new();
    let mut backoff = ROUND_BACKOFF;
    loop {
        let observed = host.observe().await?;
        let heard = ask(host, &observed, &route_publishes).await;
        let rows = candidates(&local, &observed, &heard)
            .iter()
            .flat_map(Candidate::rows)
            .filter(|row| !fetched.contains_key(&row.container_id))
            .map(|row| (row.container_id, row))
            .collect::<BTreeMap<_, _>>();
        fetched.extend(
            join_all(rows.into_iter().map(|(container, row)| async move {
                Some((container, confirmed(host, row, retry_until).await?))
            }))
            .await
            .into_iter()
            .flatten(),
        );
        // The fetch can take minutes, and a Deploy meanwhile may have kept this
        // Machine's copy and retired the siblings it was ranked against.
        let observed = host.observe().await?;
        let heard = ask(host, &observed, &route_publishes).await;
        decide(host, &observed, &heard, &fetched, &mut outs, sent).await;
        let left = unresolved(&local, &observed, &heard, &outs);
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
    }
}

/// Judges the local copies on `observed` and `heard` and sets Out each one judged
/// superseded that no earlier round set Out.
async fn decide<H: BootHost>(
    host: &H,
    observed: &Observed,
    heard: &Answers,
    fetched: &BTreeMap<ContainerId, (ResolvedServiceSpec, bool)>,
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
        if !observed
            .membership
            .ackers
            .must_ack(&candidate.copy.resolved_spec)
        {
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

pub(crate) struct DaemonHost {
    pub(crate) machine_id: MachineId,
    pub(crate) machine: LocalMachine,
    pub(crate) replicated: ReplicatedStore,
    pub(crate) machines: MachineView,
    pub(crate) admin: AdminClient,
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
        let membership = match self.machines.current() {
            Some(machines) => {
                sample_ackers(&machines, &disabled, &self.machine_id, &self.admin).await
            }
            None => Membership {
                ackers: Ackers::Unread,
                down: Default::default(),
                addresses: Default::default(),
            },
        };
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
            })
            .collect();
        waits
            .read(questions, &proxies, READ_BOUND)
            .await
            .into_iter()
            .zip(services)
            .map(|((_, heard), service)| {
                let routes = heard
                    .into_iter()
                    .map(|(proxy, heard)| {
                        let routes = match heard {
                            Heard::Answered(Some(mut answer)) => {
                                Some(answer.remove(&service).unwrap_or_default())
                            }
                            Heard::Answered(None) | Heard::Waiting | Heard::Failed => None,
                        };
                        (proxy, routes)
                    })
                    .collect();
                (service, routes)
            })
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
