use super::report::{Left, left_by};
use super::{DeployOperation, cleanup};
use super::{OperationFailure, Ran, Shared, health_error, inspect, machine_error, operation_at};
use crate::deploy::cleanup::{ACK_POLL, EmptyPolicy, NotIn, ProxyWait, RotationFailure};
use crate::deploy::machine_calls::{MachineOperations, Observer};
use crate::deploy::progress::Progress;
use crate::deploy::schedule::{ServiceGroup, Stage};
use futures_util::FutureExt;
use futures_util::future::join_all;
use ployz_core::deploy_steps::StepName;
use ployz_core::{
    AnonymousVolumes, Asked, ContainerId, CopyRotation, ExecutionError, MachineAction, MachineId,
    QualifiedService, ResolvedServiceSpec, RouteQuestion, RpcError, RpcErrorCode, ServiceName,
    UpdateOrder, routes_none,
};
use std::collections::{BTreeMap, BTreeSet};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

/// The first look at acks is immediate; later ones wait a poll interval.
pub(super) async fn ack_tick(cancellation: &CancellationToken, since: Option<Instant>) {
    if since.is_none() {
        return;
    }
    tokio::select! {
        () = cancellation.cancelled() => {}
        () = tokio::time::sleep(ACK_POLL) => {}
    }
}

/// Each Service whose publish ended with only gap Servers' proxies unconfirmed.
/// Those proxies may still route any of its old copies, so none is stopped.
#[derive(Default)]
pub(super) struct GappedPublishes(
    std::sync::Mutex<BTreeMap<QualifiedService, cleanup::Unconfirmed>>,
);

impl GappedPublishes {
    pub(super) fn record(&self, service: &QualifiedService, gapped: &cleanup::Unconfirmed) {
        self.0
            .lock()
            .expect("gapped lock")
            .insert(service.clone(), gapped.clone());
    }

    /// The proxies that never confirmed `service`'s publish, when only gap Servers'
    /// did not.
    pub(super) fn get(&self, service: &QualifiedService) -> Option<cleanup::Unconfirmed> {
        self.0.lock().expect("gapped lock").get(service).cloned()
    }
}

/// The new copies each Service's publish saw every proxy list, through the entry.
#[derive(Default)]
pub(super) struct ListedPublishes(
    std::sync::Mutex<BTreeMap<QualifiedService, BTreeSet<ContainerId>>>,
);

impl ListedPublishes {
    fn record(&self, service: &QualifiedService, copies: &BTreeSet<ContainerId>) {
        self.0
            .lock()
            .expect("listed lock")
            .insert(service.clone(), copies.clone());
    }

    pub(super) fn get(&self, service: &QualifiedService) -> Option<BTreeSet<ContainerId>> {
        self.0.lock().expect("listed lock").get(service).cloned()
    }
}

struct Retirement {
    copy: cleanup::Copy,
    ask: AnonymousVolumes,
    running: bool,
    proxy_wait: ProxyWait,
}

#[derive(Default)]
pub(super) struct Retiring(std::sync::Mutex<Vec<Retirement>>);

impl Retiring {
    fn add(&self, copies: impl IntoIterator<Item = Retirement>) {
        self.0.lock().expect("retiring lock").extend(copies);
    }

    pub(super) fn abandon(&self, progress: &Progress, report: &super::report::Report<'_>) {
        for retirement in std::mem::take(&mut *self.0.lock().expect("retiring lock")) {
            report.unfinished_retirement(
                progress,
                &retirement.copy,
                retirement.running,
                Left::Interrupted,
                false,
            );
        }
    }

    /// Stop and remove every copy, each Machine's at once, and say when each
    /// Service's are done. A copy that stays is a warning, never a failure: the
    /// Outcome is already out. Each Service's stopping_old step opens when this is
    /// called, so it is recorded before the Outcome that follows.
    pub(super) fn retire<'a, C: MachineOperations>(
        &self,
        client: &'a C,
        progress: &'a Progress,
        report: &'a super::report::Report<'_>,
        cancellation: &'a CancellationToken,
    ) -> impl std::future::Future<Output = ()> + 'a {
        let mut services: BTreeMap<ServiceName, Vec<Retirement>> = BTreeMap::new();
        for retirement in std::mem::take(&mut *self.0.lock().expect("retiring lock")) {
            services
                .entry(retirement.copy.service.name.clone())
                .or_default()
                .push(retirement);
        }
        let services: Vec<_> = services
            .into_iter()
            .map(|(service, copies)| {
                let stopping = progress.step(StepName::StoppingOld, Some(&service));
                (service, copies, stopping)
            })
            .collect();
        join_all(services.into_iter().map(move |(service, copies, stopping)| async move {
            let left_any = std::sync::atomic::AtomicBool::new(false);
            join_all(
                copies
                    .iter()
                    .map(|Retirement { copy, ask, running, proxy_wait }| async {
                        let (left, known_running) = if cancellation.is_cancelled() {
                            (Some(Left::Interrupted), *running)
                        } else {
                            tokio::select! {
                                biased;
                                removed = cleanup::remove(client, copy, proxy_wait.drain(), *ask) => {
                                    (left_unless_done(removed.map(cleanup::Rotated::from)), *running)
                                }
                                () = cancellation.cancelled() => (Some(Left::RemovalReplyInterrupted), false),
                            }
                        };
                        if let Some(left) = left {
                            left_any.store(true, std::sync::atomic::Ordering::Relaxed);
                            let unrouted = known_running
                                && tokio::select! {
                                    biased;
                                    () = cancellation.cancelled() => false,
                                    dropped = every_proxy_dropped(client, copy) => dropped,
                                };
                            report.unfinished_retirement(
                                progress,
                                copy,
                                known_running,
                                left,
                                unrouted,
                            );
                        }
                    }),
            )
            .await;
            if !cancellation.is_cancelled() {
                if !left_any.into_inner() {
                    stopping.done();
                }
                progress.retired(service);
            }
        }))
        .map(|_| ())
    }
}

pub(super) enum Done {
    Task(usize, Result<Ran, OperationFailure>),
    /// A Rolling step's new copy is In and listed, so the next step may begin.
    Admitted(usize),
    /// The group's publish of its Service ended.
    Publish(usize, ServiceName, Published),
    /// The pull at this index of the Deploy's pulls ended.
    Pulled(usize, Result<ployz_core::ImagePulled, ExecutionError>),
}

pub(super) enum Switch {
    NotNeeded,
    Confirmed,
    Unconfirmed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Permission {
    WithoutCommit,
    Committed,
    Refused,
    Unavailable,
}

pub(super) enum Published {
    Listed,
    /// Listed by every proxy but those on gap Servers, which may still route the
    /// old copies, so those keep running out of rotation.
    Gapped,
    Unconfirmed(cleanup::Unconfirmed),
    DependentServersUnseen(Vec<MachineId>),
    /// The new copies are listed, but an old copy's Out was not seen through.
    OutUnconfirmed {
        error: ExecutionError,
        /// The Servers the failure was on: a failed Out's target, or the proxies that
        /// never confirmed the unlisting. Empty when it names none.
        on: Vec<MachineId>,
    },
    Cancelled,
    CopyFailed {
        task: usize,
        error: ExecutionError,
    },
    Failed(ExecutionError),
}

/// The copies one group's publish flips: the new ones its tasks started and the
/// old ones they replace.
pub(super) struct GroupCopies<'a> {
    pub(super) service: &'a QualifiedService,
    pub(super) new: Vec<(usize, MachineId, ContainerId)>,
    pub(super) old: Vec<(MachineId, ContainerId)>,
    pub(super) dependent_servers: BTreeSet<MachineId>,
}

pub(super) async fn publish_group<C: MachineOperations>(
    client: &C,
    operations: &[DeployOperation],
    progress: &Progress,
    shared: &Shared<'_>,
    copies: GroupCopies<'_>,
    cancellation: &CancellationToken,
    switched: impl AsyncFnOnce(Switch) -> Permission,
) -> Published {
    let GroupCopies {
        service,
        new,
        old,
        dependent_servers,
    } = copies;
    let routed = shared.plan.routed(service);
    let gapped = if routed && !new.is_empty() {
        match route_new(
            client,
            operations,
            progress,
            shared,
            service,
            &new,
            cancellation,
        )
        .await
        {
            Ok(gapped) => gapped,
            Err(published) => return published,
        }
    } else {
        None
    };
    if routed
        && !new.is_empty()
        && !dependent_servers.is_empty()
        && !any_publishes_hostname(operations, &new)
    {
        let ids = new.iter().map(|(_, _, id)| *id).collect();
        let waiting = progress.step(StepName::WaitingForNewRoutes, Some(&service.name));
        match cleanup::wait_in_on(client, &dependent_servers, &ids, cancellation).await {
            Ok(cleanup::Waited::Done | cleanup::Waited::Gapped(_)) => waiting.done(),
            Ok(cleanup::Waited::TimedOut(behind)) => {
                return Published::DependentServersUnseen(behind.machines);
            }
            Ok(cleanup::Waited::Cancelled) => return Published::Cancelled,
            Err(error) => {
                return Published::Failed(machine_error(MachineAction::ReadRoutes, error));
            }
        }
    }
    let switch = if new.is_empty() {
        Switch::NotNeeded
    } else if gapped.is_some() {
        Switch::Unconfirmed
    } else {
        Switch::Confirmed
    };
    let permission = switched(switch).await;
    match permission {
        Permission::Committed => {}
        Permission::WithoutCommit if !cancellation.is_cancelled() => {}
        Permission::WithoutCommit | Permission::Refused => return Published::Cancelled,
        Permission::Unavailable => {
            return Published::OutUnconfirmed {
                error: machine_error(
                    MachineAction::ReadRoutes,
                    RpcError::unavailable("The Deployment's switch could not be recorded"),
                ),
                on: Vec::new(),
            };
        }
    }
    if new.is_empty() {
        return Published::Listed;
    }
    if let Some(gapped) = &gapped {
        shared.gapped.record(service, gapped);
    }
    let ids: BTreeSet<ContainerId> = new.iter().map(|(_, _, id)| *id).collect();
    if routed && gapped.is_none() {
        shared.listed.record(service, &ids);
    }
    // What each old copy's removal asks for its anonymous Volumes: they go only with a
    // copy its Machine made to take its place that this Deploy keeps.
    let mut running_old = BTreeSet::new();
    let mut asks = BTreeMap::new();
    let inspected = join_all(
        old.iter()
            .map(|(machine_id, container_id)| inspect(client, machine_id, container_id)),
    )
    .await;
    let mut checks: BTreeMap<MachineId, Vec<OldCopy>> = BTreeMap::new();
    for ((machine_id, container_id), inspected) in old.iter().zip(inspected) {
        let check = match inspected {
            Ok(details) => {
                if crate::deploy::is_active_runtime(&details.container.runtime) {
                    running_old.insert(*container_id);
                }
                asks.insert(
                    *container_id,
                    AnonymousVolumes::of(&details.container, |id| ids.contains(id)),
                );
                OldCopy::Observed(cleanup::Copy::observed(&details.container))
            }
            Err(ExecutionError::Machine { error, .. }) if error.code == RpcErrorCode::NotFound => {
                OldCopy::Missing(*container_id)
            }
            Err(error) => {
                let copy = cleanup::Copy {
                    machine_id: *machine_id,
                    service: service.clone(),
                    container_id: *container_id,
                    rotation: CopyRotation::Pending,
                    publishes_hostname: shared.plan.publishes_hostname(container_id),
                };
                shared.report.leave_running(progress, &copy, left_by(error));
                continue;
            }
        };
        checks.entry(*machine_id).or_default().push(check);
    }
    // Each Server's old copies are checked side by side with every other Server's, so
    // one slow Server holds only its own. A Server's copies go in turn: once one waits
    // until that Server lists the new copies, the rest there need not.
    let checked = join_all(checks.into_iter().map(|(machine_id, copies)| {
        let mut listed = false;
        let (ids, gapped, running_old) = (&ids, &gapped, &running_old);
        async move {
            let mut checked = Checked::default();
            for copy in copies {
                let copy = match copy {
                    OldCopy::Observed(copy) => copy,
                    OldCopy::Missing(container_id) => {
                        // A copy left under a rename's old name routes under that name.
                        let routed_as = progress.routed_name(&container_id).map_or_else(
                            || service.clone(),
                            |name| QualifiedService::new(service.namespace.clone(), name),
                        );
                        if !shared.plan.publishes_hostname(&container_id)
                            || owner_sees_no_proxy_routing(
                                client,
                                &machine_id,
                                &routed_as,
                                &container_id,
                            )
                            .await
                        {
                            checked.missing += 1;
                        } else {
                            drop(progress.step(StepName::StoppingOld, Some(&service.name)));
                        }
                        continue;
                    }
                };
                if copy.rotation == CopyRotation::Pending {
                    checked.gone.push(copy);
                    continue;
                }
                // Any copy proxies ever routed, Out ones included, may still be on a gap
                // Server's proxy. A copy its last routes leave out, such as one an earlier
                // gapped Deploy started, drains as usual (#3683).
                let routing = match gapped {
                    Some(gapped) if copy.drains() => {
                        gaps_still_routing(client, &copy, gapped.machines.iter().copied()).await
                    }
                    _ => None,
                };
                // The owner refuses this Out (LastIn) until its own view lists a new copy.
                // A gap Server's proxy never does.
                if routed && copy.rotation == CopyRotation::In && !listed {
                    let gaps = gapped
                        .iter()
                        .flat_map(|gapped| gapped.machines.iter().copied())
                        .collect();
                    let waiting = progress.step(StepName::WaitingForNewRoutes, Some(&service.name));
                    let judged = cleanup::Listed {
                        ids: ids.clone(),
                        publishes_hostname: copy.publishes_hostname,
                    };
                    let left = match cleanup::wait_listed_beside(
                        client,
                        Observer::Machine(copy.machine_id),
                        service,
                        &judged,
                        &gaps,
                        cancellation,
                    )
                    .await
                    {
                        Ok(cleanup::Waited::Done | cleanup::Waited::Gapped(_)) => {
                            waiting.done();
                            None
                        }
                        Ok(cleanup::Waited::TimedOut(_)) => Some(Left::NotListed),
                        Ok(cleanup::Waited::Cancelled) => Some(Left::Interrupted),
                        Err(error) => Some(Left::Failed(error)),
                    };
                    if let Some(left) = left {
                        shared.report.leave_running(progress, &copy, left);
                        continue;
                    }
                    listed = true;
                }
                if let Some(routing) = routing {
                    let may_serve_gaps = running_old.contains(&copy.container_id);
                    if !may_serve_gaps {
                        let within = Instant::now() + cleanup::ROUTE_WITHIN;
                        let out =
                            cleanup::send_out_retrying_last_in(client, &copy, cancellation, within);
                        if matches!(out.await, Ok(Ok(_))) {
                            checked.gone.push(cleanup::Copy {
                                rotation: CopyRotation::Out,
                                ..copy
                            });
                            continue;
                        }
                    }
                    // The copy stays, so its Service's stopping_old never ends.
                    drop(progress.step(StepName::StoppingOld, Some(&service.name)));
                    leave_for_gaps(client, progress, shared, &copy, routing, cancellation).await;
                    continue;
                }
                checked.outs.push(copy);
            }
            checked
        }
    }))
    .await;
    let (mut outs, mut gone, mut missing) = (Vec::new(), Vec::new(), 0);
    for mut checked in checked {
        outs.append(&mut checked.outs);
        gone.append(&mut checked.gone);
        missing += checked.missing;
    }
    // Every Out goes together and one wait covers the set, so a group's
    // retirement costs one unlisting, not one per copy.
    if cancellation.is_cancelled() {
        if permission != Permission::Committed {
            return Published::Cancelled;
        }
        for copy in outs.iter().chain(&gone) {
            shared.report.unfinished_removal(
                progress,
                copy,
                running_old.contains(&copy.container_id),
                Left::Interrupted,
            );
        }
        return Published::Listed;
    }
    let deadline = Instant::now() + cleanup::ACK_WAIT;
    let sent = join_all(
        outs.iter()
            .map(|copy| cleanup::send_out_retrying_last_in(client, copy, cancellation, deadline)),
    )
    .await;
    // An Out that may have landed but was never seen unlisted admits no
    // later rotation change, so the group does not publish.
    let mut unconfirmed = None;
    let mut unlisting = Vec::new();
    let mut fenced = Vec::new();
    let proxy_wait = shared
        .plan
        .proxy_wait(client, Observer::Entry, service, &ids)
        .await;
    for (copy, sent) in outs.into_iter().zip(sent) {
        match sent {
            // The wait was read under the Service's name; a copy a rename left routing
            // under another waits to be unlisted under its own.
            Ok(Ok(sent))
                if copy.service == *service
                    && proxy_wait.skips(&copy, EmptyPolicy::RequireOtherIn, sent) =>
            {
                fenced.push(copy);
            }
            Ok(Ok(_)) => unlisting.push(copy),
            Ok(Err(refusal)) => {
                shared.report.unfinished_removal(
                    progress,
                    &copy,
                    running_old.contains(&copy.container_id),
                    Left::Refused(refusal),
                );
            }
            Err(error) => {
                unconfirmed.get_or_insert_with(|| {
                    // A call that never left this client says nothing of its target.
                    let on = if error.never_reached() && !error.reply_lost() {
                        Vec::new()
                    } else {
                        vec![copy.machine_id]
                    };
                    (
                        machine_error(MachineAction::StopContainer, error.clone()),
                        on,
                    )
                });
                shared.report.unfinished_removal(
                    progress,
                    &copy,
                    running_old.contains(&copy.container_id),
                    Left::Failed(error),
                );
            }
        }
    }
    // Each old copy is unlisted under the name it routes, which a rename leaves its own.
    let mut by_name = BTreeMap::<QualifiedService, Vec<cleanup::Copy>>::new();
    for copy in unlisting {
        by_name.entry(copy.service.clone()).or_default().push(copy);
    }
    for (routed_as, mut unlisting) in by_name {
        let unlisted = cleanup::Listed {
            ids: unlisting.iter().map(|copy| copy.container_id).collect(),
            publishes_hostname: unlisting.iter().any(|copy| copy.publishes_hostname),
        };
        let waiting = progress.step(StepName::WaitingForOldRoutes, Some(&service.name));
        let unlisted = cleanup::wait_none_listed(client, &routed_as, &unlisted, cancellation).await;
        let (left, error) = match unlisted.map(cleanup::Waited::failure) {
            Ok(Ok(())) => {
                waiting.done();
                (None, None)
            }
            // A cancelled wait leaves the copies running but is no failure to report.
            Ok(Err(RotationFailure::Cancelled)) => (Some(Left::Interrupted), None),
            Ok(Err(failure)) => {
                let on = match &failure {
                    RotationFailure::NotConfirmed(unconfirmed) => unconfirmed.machines.clone(),
                    RotationFailure::Refused(_) | RotationFailure::Cancelled => Vec::new(),
                };
                let (left, error) = shared.report.failed(failure, MachineAction::ReadRoutes);
                (Some(left), Some((error, on)))
            }
            Err(error) => (
                Some(Left::Unread(error.clone())),
                Some((machine_error(MachineAction::ReadRoutes, error), Vec::new())),
            ),
        };
        match left {
            None => gone.append(&mut unlisting),
            Some(left) => {
                for copy in &unlisting {
                    shared.report.unfinished_removal(
                        progress,
                        copy,
                        running_old.contains(&copy.container_id),
                        left.clone(),
                    );
                }
            }
        }
        if let Some(error) = error {
            unconfirmed.get_or_insert(error);
        }
    }
    // The group retires only once no proxy routes any of its old copies: one left
    // running, such as a copy a gap Server's proxy still routes, holds it switching.
    let switched = unconfirmed.is_none() && gone.len() + fenced.len() + missing == old.len();
    if switched && !(gone.is_empty() && fenced.is_empty()) {
        retiring(operations, progress, &new);
    }
    let retirements = gone
        .into_iter()
        .map(|copy| (copy, ProxyWait::UntilUnlisted))
        .chain(fenced.into_iter().map(|copy| (copy, ProxyWait::Skip)));
    shared.retiring.add(retirements.map(|(copy, proxy_wait)| {
        let ask = asks
            .get(&copy.container_id)
            .copied()
            .unwrap_or(AnonymousVolumes::keep());
        Retirement {
            running: running_old.contains(&copy.container_id),
            copy,
            ask,
            proxy_wait,
        }
    }));
    match (unconfirmed, gapped) {
        (Some((error, on)), _) => Published::OutUnconfirmed { error, on },
        (None, Some(_)) => Published::Gapped,
        (None, None) => Published::Listed,
    }
}

/// One old copy of a group, as its inspect found it.
enum OldCopy {
    Observed(cleanup::Copy),
    /// Its Machine no longer knows it.
    Missing(ContainerId),
}

/// What checking one Server's old copies left.
#[derive(Default)]
struct Checked {
    outs: Vec<cleanup::Copy>,
    gone: Vec<cleanup::Copy>,
    /// Copies no proxy routes that their Machine no longer knows.
    missing: usize,
}

pub(super) async fn owner_sees_no_proxy_routing<C: MachineOperations>(
    client: &C,
    machine_id: &MachineId,
    service: &QualifiedService,
    container_id: &ContainerId,
) -> bool {
    let copies = BTreeSet::from([*container_id]);
    client
        .read_routes(Observer::Machine(*machine_id), &asking(service, &copies))
        .await
        .is_ok_and(|read| {
            read.complete
                && read.routes.values().all(|routed| {
                    routed
                        .as_ref()
                        .is_some_and(|routed| routes_none(routed, &copies))
                })
        })
}

fn asking(service: &QualifiedService, copies: &BTreeSet<ContainerId>) -> RouteQuestion {
    RouteQuestion {
        token: None,
        service: service.clone(),
        asked: Asked::Copies(copies.clone()),
        satisfied: BTreeSet::new(),
        budget_ms: cleanup::budget(cleanup::ROUTE_WITHIN),
        proxies: BTreeSet::new(),
    }
}

async fn every_proxy_dropped<C: MachineOperations>(client: &C, copy: &cleanup::Copy) -> bool {
    let copies = BTreeSet::from([copy.container_id]);
    client
        .read_routes(Observer::Entry, &asking(&copy.service, &copies))
        .await
        .is_ok_and(|read| {
            read.complete
                && cleanup::still_waiting(&read, &|routed| routes_none(routed, &copies))
                    .machines
                    .is_empty()
        })
}

/// Move each new copy that started beside the copy it replaces on to retiring it. A
/// stop-first copy's old one already stopped, so its row stays where it is.
fn retiring(
    operations: &[DeployOperation],
    progress: &Progress,
    new: &[(usize, MachineId, ContainerId)],
) {
    for (index, _, container_id) in new {
        if let DeployOperation::ReplaceContainer(replacement) = operation_at(operations, *index)
            && replacement.spec.update.order != UpdateOrder::StopFirst
        {
            progress.set_running(
                *index,
                ployz_core::OperationPhase::RetiringOld {
                    container_id: *container_id,
                },
            );
        }
    }
}

pub(super) async fn gaps_still_routing<C: MachineOperations>(
    client: &C,
    copy: &cleanup::Copy,
    gaps: impl IntoIterator<Item = MachineId>,
) -> Option<cleanup::Unconfirmed> {
    let gaps: BTreeSet<MachineId> = gaps.into_iter().collect();
    if gaps.is_empty() || !copy.publishes_hostname {
        return None;
    }
    let question = RouteQuestion {
        proxies: gaps.clone(),
        ..asking(&copy.service, &BTreeSet::from([copy.container_id]))
    };
    let read = client
        .read_routes(Observer::Machine(copy.machine_id), &question)
        .await
        .ok();
    let routing: Vec<MachineId> = gaps
        .into_iter()
        .filter(|gap| {
            read.as_ref().is_none_or(|read| {
                read.routes.get(gap).is_none_or(|routed| {
                    routed
                        .as_ref()
                        .is_none_or(|routed| routed.contains_key(&copy.container_id))
                })
            })
        })
        .collect();
    (!routing.is_empty()).then(|| cleanup::Unconfirmed {
        machines: routing.clone(),
        unanswered: routing,
        held_up_by: Vec::new(),
    })
}

/// Take a copy the proxies in `routing` may still send visitors to out of rotation and leave
/// it running for them. Its owner refuses that until a new copy beside it is confirmed by
/// every other proxy, and the copy then stays In.
pub(super) async fn leave_for_gaps<C: MachineOperations>(
    client: &C,
    progress: &Progress,
    shared: &Shared<'_>,
    copy: &cleanup::Copy,
    routing: cleanup::Unconfirmed,
    cancellation: &CancellationToken,
) {
    let deadline = Instant::now() + cleanup::ROUTE_WITHIN;
    let sent = cleanup::send_out_retrying_last_in(client, copy, cancellation, deadline).await;
    shared
        .report
        .leave_for_gaps(progress, copy, routing, matches!(sent, Ok(Ok(_))));
}

pub(super) fn left_unless_done(step: Result<cleanup::Rotated, RpcError>) -> Option<Left> {
    match step {
        Ok(step) => step.into(),
        Err(error) => Some(Left::Failed(error)),
    }
}

/// A Rolling replacement's new copy, which goes In before the next Machine's
/// old copy is withdrawn: while it stays Pending, proxies keep that old copy.
pub(super) fn rolling_step(
    operation: &DeployOperation,
    started: Option<ContainerId>,
) -> Option<(MachineId, ContainerId)> {
    let DeployOperation::ReplaceContainer(replacement) = operation else {
        return None;
    };
    (replacement.spec.update.order == UpdateOrder::Rolling)
        .then_some((replacement.machine_id, started?))
}

pub(super) async fn route_new<C: MachineOperations>(
    client: &C,
    operations: &[DeployOperation],
    progress: &Progress,
    shared: &Shared<'_>,
    service: &QualifiedService,
    new: &[(usize, MachineId, ContainerId)],
    cancellation: &CancellationToken,
) -> Result<Option<cleanup::Unconfirmed>, Published> {
    let brought = join_all(
        new.iter()
            .map(|(task, machine_id, container_id)| async move {
                let spec = operation_at(operations, *task)
                    .spec()
                    .expect("a started copy has a spec");
                let copy = cleanup::Copy {
                    machine_id: *machine_id,
                    service: service.clone(),
                    container_id: *container_id,
                    rotation: CopyRotation::Pending,
                    publishes_hostname: spec.publishes_hostname(),
                };
                let run = shared.plan.run();
                let error =
                    match cleanup::bring_in(client, &copy, Some(run.clone()), Some(run)).await {
                        Ok(brought) => match brought.not_in() {
                            Ok(()) => return Ok(()),
                            Err(NotIn::Health(health)) => health_error(*container_id, health, spec),
                            Err(NotIn::OlderThanIn(_)) => ExecutionError::NewerServing {
                                service: service.clone(),
                            },
                            Err(NotIn::Refused(refusal)) => {
                                machine_error(MachineAction::StartContainer, refusal.into_error())
                            }
                        },
                        Err(error) => machine_error(MachineAction::StartContainer, error),
                    };
                Err(Published::CopyFailed { task: *task, error })
            }),
    )
    .await;
    brought.into_iter().collect::<Result<(), _>>()?;
    let ids = cleanup::Listed {
        ids: new.iter().map(|(_, _, id)| *id).collect(),
        publishes_hostname: any_publishes_hostname(operations, new),
    };
    // The entry's view, which every group's publish shares: an old copy's owner, which
    // must see the new copies acked before it lets that copy Out, is asked on its own
    // before each Out.
    let waiting = progress.step(StepName::WaitingForNewRoutes, Some(&service.name));
    let waited = wait_new_routes(client, service, &ids, shared, cancellation).await;
    if matches!(
        waited,
        Ok(cleanup::Waited::Done | cleanup::Waited::Gapped(_))
    ) {
        waiting.done();
    }
    match waited {
        Ok(cleanup::Waited::Done) => Ok(None),
        Ok(cleanup::Waited::Gapped(machines)) => Ok(Some(machines)),
        Ok(cleanup::Waited::TimedOut(machines)) => Err(Published::Unconfirmed(machines)),
        Ok(cleanup::Waited::Cancelled) => Err(Published::Cancelled),
        Err(error) => Err(Published::Failed(machine_error(
            MachineAction::ReadRoutes,
            error,
        ))),
    }
}

fn any_publishes_hostname(
    operations: &[DeployOperation],
    new: &[(usize, MachineId, ContainerId)],
) -> bool {
    new.iter().any(|(task, _, _)| {
        operation_at(operations, *task)
            .spec()
            .is_some_and(ResolvedServiceSpec::publishes_hostname)
    })
}

async fn wait_new_routes<C: MachineOperations>(
    client: &C,
    service: &QualifiedService,
    ids: &cleanup::Listed,
    shared: &Shared<'_>,
    cancellation: &CancellationToken,
) -> Result<cleanup::Waited, RpcError> {
    let deadline = Instant::now() + cleanup::ACK_WAIT;
    let gaps = shared.plan.gaps();
    let late_gaps = {
        let waited = cleanup::wait_listed_until(
            client,
            Observer::Entry,
            service,
            ids,
            gaps,
            cancellation,
            deadline,
        );
        tokio::pin!(waited);
        tokio::select! {
            biased;
            waited = &mut waited => return waited,
            late_gaps = shared.census.late_gaps() => {
                if late_gaps.is_empty() {
                    return waited.await;
                }
                late_gaps
            }
        }
    };
    cleanup::wait_listed_until(
        client,
        Observer::Entry,
        service,
        ids,
        &gaps.union(&late_gaps).copied().collect(),
        cancellation,
        deadline,
    )
    .await
}

/// The copies the group's publish retires. A copy updated in place is one of
/// the Service's serving copies and stays.
pub(super) fn old_copies(
    group: &ServiceGroup,
    operations: &[DeployOperation],
) -> Vec<(MachineId, ContainerId)> {
    group
        .steps
        .iter()
        .flat_map(|step| match step {
            Stage::Serial(index) => vec![*index],
            Stage::Parallel(indices) => indices.clone(),
        })
        .filter_map(|index| match operation_at(operations, index) {
            DeployOperation::ReplaceContainer(replacement) => {
                Some((replacement.old_machine(), replacement.old_container_id))
            }
            DeployOperation::PrepareVolumes { .. }
            | DeployOperation::WaitHealthy { .. }
            | DeployOperation::RunContainer { .. }
            | DeployOperation::StopContainer { .. }
            | DeployOperation::RemoveContainer { .. }
            | DeployOperation::UpdateContainer(_)
            | DeployOperation::StopHook { .. }
            | DeployOperation::RunHook { .. }
            | DeployOperation::RemoveVolume { .. } => None,
        })
        .collect()
}
