use std::collections::{BTreeMap, BTreeSet};

use futures_util::{FutureExt, StreamExt, future::Either, stream::FuturesUnordered};
use ployz_core::deploy_steps::StepName;
use ployz_core::{
    AnonymousVolumes, ContainerDetails, ContainerId, ContainerKind, ContainerLocator,
    ContainerUpdateOperation, ContainerWant, CopyRotation, CreationKey, DependencyHealthFailure,
    DeployEvent, DeployWarning, DeploymentLogId, DockerVolumeName, Drain, ExecutionError,
    ExposedPort, FailedOperation, HealthFailure, HealthVerdict, ImagePulled, InPlaceChange,
    MachineAction, MachineId, Namespace, OperationPhase, PortPublication, PullPolicy,
    QualifiedService, RemoveContainerPurpose, ResolvedServiceSpec, RpcError, RpcErrorCode,
    SealedLogin, ServiceId, ServiceName, ServiceOutcome, SlotKey, StopOptions, TransportProtocol,
};
use sha2::{Digest, Sha256};
use tokio::sync::mpsc::UnboundedSender;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::{
    DeployOperation, DeployOutcome, ReplacementCompensation, ReplacementOperation, RestoreAttempt,
    StopAttempt,
    schedule::{Action, Event, GroupRole, Schedule, ServiceGroup, Stage, Task, TaskKind},
};

use super::cleanup::{self, ACK_WAIT};
pub(super) use super::progress::Progress;
use crate::image::ImageHolders;

mod asked;
mod gens;
mod hand_over;
mod health;
mod hooks;
mod partway;
mod publish;
mod report;
mod start;
mod stop_first;

use super::machine_calls::{
    DeployOperations, MachineOperations, Observer, RestartTolerant, SlotPolicy, naming_machine,
};
use gens::Gens;
pub use gens::Start;
use health::{Expected, Started, wait_healthy};
use hooks::run_hook;
use publish::{
    Done, GappedPublishes, GroupCopies, ListedPublishes, Permission, Published, Retiring, Switch,
    ack_tick, old_copies, publish_group, rolling_step, route_new,
};
use report::Report;
use start::{
    Attempt, FailedStart, LateStrays, NewCopy, Row, SlotRun, Unstarted, answer_when, out_of_memory,
    remove_stray, start,
};
pub use start::{MoveEnd, MoveError, move_container};
use stop_first::{
    StopFirstSteps, remove_container, replace_stop_first, restore_group, stop_old_copy,
};

struct Stop {
    index: usize,
    error: ExecutionError,
    compensation: Option<ReplacementCompensation<ExecutionError>>,
}

/// The step an operation's own work is in: starting a copy, or waiting on a
/// dependency's health or a hook. A removal records its stop itself, open while a
/// proxy still routes the copy, and a stop-first replacement records its stop and start. Route and switch waits are steps of their own,
/// recorded where they wait.
fn step_of(operation: &DeployOperation) -> Option<StepName> {
    match operation {
        DeployOperation::WaitHealthy { .. } | DeployOperation::RunHook { .. } => {
            Some(StepName::HealthCheck)
        }
        DeployOperation::ReplaceContainer(replacement)
            if replacement.spec.update.order.stops_first() =>
        {
            None
        }
        DeployOperation::RunContainer { .. }
        | DeployOperation::ReplaceContainer(_)
        | DeployOperation::UpdateContainer(_) => Some(StepName::Starting),
        DeployOperation::PrepareVolumes { .. }
        | DeployOperation::RemoveContainer { .. }
        | DeployOperation::StopContainer { .. }
        | DeployOperation::StopHook { .. }
        | DeployOperation::RemoveVolume { .. } => None,
    }
}

fn operation_at(operations: &[DeployOperation], index: usize) -> &DeployOperation {
    operations
        .get(index)
        .expect("schedule indices come from this plan")
}

fn outcome_from(
    operations: &[DeployOperation],
    completed: &BTreeSet<usize>,
    stop: Option<Stop>,
    services: Vec<ServiceOutcome>,
) -> DeployOutcome<ExecutionError> {
    let done = |skip: Option<usize>, wanted: bool| {
        operations
            .iter()
            .enumerate()
            .filter(|(index, _)| Some(*index) != skip && completed.contains(index) == wanted)
            .map(|(_, operation)| operation.clone())
            .collect::<Vec<_>>()
    };
    match stop {
        None if completed.len() == operations.len() => DeployOutcome::Success {
            completed: done(None, true),
            services,
        },
        None => {
            let index = (0..operations.len())
                .find(|index| !completed.contains(index))
                .unwrap_or_default();
            DeployOutcome::Failed {
                completed: done(Some(index), true),
                failed: FailedOperation::Operation {
                    operation: operation_at(operations, index).clone(),
                    error: ExecutionError::Cancelled,
                },
                unexecuted: done(Some(index), false),
                services,
            }
        }
        Some(Stop {
            index,
            error,
            compensation,
        }) => {
            let operation = operation_at(operations, index);
            let failed = match (operation, compensation) {
                (DeployOperation::ReplaceContainer(replacement), Some(compensation)) => {
                    FailedOperation::Replacement {
                        operation: replacement.clone(),
                        error,
                        compensation,
                    }
                }
                (_, _) => FailedOperation::Operation {
                    operation: operation.clone(),
                    error,
                },
            };
            DeployOutcome::Failed {
                completed: done(Some(index), true),
                failed,
                unexecuted: done(Some(index), false),
                services,
            }
        }
    }
}

/// What a completed operation left behind.
#[derive(Default)]
struct Ran {
    /// The new Container it started.
    started: Option<NewCopy>,
    /// The old copy it withdrew and stopped, which a failed Service restores.
    held_old: Option<Box<(ResolvedServiceSpec, cleanup::Copy)>>,
}

impl Ran {
    fn started(copy: NewCopy) -> Self {
        Self {
            started: Some(copy),
            ..Self::default()
        }
    }
}

#[derive(Clone)]
enum OperationFailure {
    Ordinary(ExecutionError),
    /// A start that failed, which may leave a copy that failed its health.
    Start(Unstarted),
    Replacement {
        error: ExecutionError,
        compensation: Box<ReplacementCompensation<ExecutionError>>,
    },
}

impl OperationFailure {
    fn into_parts(
        self,
    ) -> (
        ExecutionError,
        Option<ReplacementCompensation<ExecutionError>>,
    ) {
        match self {
            Self::Ordinary(error) | Self::Start(Unstarted { error, .. }) => (error, None),
            Self::Replacement {
                error,
                compensation,
            } => (error, Some(*compensation)),
        }
    }
}

impl From<ExecutionError> for OperationFailure {
    fn from(error: ExecutionError) -> Self {
        Self::Ordinary(error)
    }
}

impl From<Unstarted> for OperationFailure {
    fn from(unstarted: Unstarted) -> Self {
        Self::Start(unstarted)
    }
}

/// Names the slot each new Container of one Deploy lands on. A resend of the same
/// operation of the same run names the same slot, so a lost reply never doubles a
/// Container; another run or another plan names another slot.
pub(super) struct Slots<'a> {
    run: &'a DeploymentLogId,
    /// Of the plan's operations, so another plan of the same run names other slots.
    digest: String,
    namespace: &'a Namespace,
}

impl<'a> Slots<'a> {
    /// `run` names the attempt: Cloud's deployment id, or a fresh id per CLI run.
    pub(super) fn new(
        run: &'a DeploymentLogId,
        namespace: &'a Namespace,
        operations: &[DeployOperation],
    ) -> Self {
        let digest = Sha256::digest(
            serde_json::to_vec(operations).expect("a Deploy Plan serializes to JSON"),
        );
        let digest = digest
            .iter()
            .take(8)
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        Self {
            run,
            digest,
            namespace,
        }
    }

    fn slot(
        &self,
        kind: ContainerKind,
        spec: &ResolvedServiceSpec,
        index: usize,
        replacing: Option<ContainerId>,
    ) -> SlotKey {
        SlotPolicy::of(kind, &spec.mode).slot(self.namespace, kind, spec, replacing, || {
            CreationKey::for_slot(self.run, &self.digest, index)
        })
    }
}

#[cfg(test)]
pub(super) async fn execute_operation_sequence<C: MachineOperations>(
    plan: &super::DeployPlan,
    run: &DeploymentLogId,
    client: &C,
    cancellation: &CancellationToken,
    tx: Option<UnboundedSender<DeployEvent>>,
) -> DeployOutcome<ExecutionError> {
    execute_with_switch_commit(
        plan,
        run,
        client,
        cancellation,
        tx,
        None,
        super::pipeline::CensusTail::default(),
        test_start(),
    )
    .await
}

/// A run that starts at a fixed time with no draw, so its gen is the plan's newest
/// copy's plus one, or [`ployz_core::Gen::FIRST`] when the plan saw none.
#[cfg(test)]
pub(super) const fn test_start() -> Start {
    Start {
        at: std::time::SystemTime::UNIX_EPOCH,
        draw: 0,
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "the run's caller-owned inputs; the census tail moves in so the run owns its calls"
)]
pub(super) async fn execute_with_switch_commit<C: MachineOperations>(
    plan: &super::DeployPlan,
    run: &DeploymentLogId,
    client: &C,
    cancellation: &CancellationToken,
    tx: Option<UnboundedSender<DeployEvent>>,
    switch_commit: Option<tokio::sync::oneshot::Receiver<crate::deploy::SwitchDecision>>,
    census: super::pipeline::CensusTail,
    start: Start,
) -> DeployOutcome<ExecutionError> {
    // TODO: there is deliberately no persisted "already run" guard at this boundary.
    let operations = plan.operations();
    let slots = Slots::new(run, &plan.namespace, operations);
    let progress = Progress::new(plan.pending_rows(), tx);
    progress.emit();
    let facts = plan.facts();
    let client = RestartTolerant::new(client, cancellation)
        .warning_of_unanswered_reads(&progress, &facts.machine_names);
    let mut completed = BTreeSet::new();
    let tasks = operations
        .iter()
        .map(|operation| Task {
            machine: operation.machine_id(),
            kind: TaskKind::of(operation),
        })
        .collect();
    let mut schedule = Schedule::new(plan.groups().to_vec(), tasks);
    let pulls: Vec<_> = pulls(operations, plan.groups())
        .into_iter()
        .filter(|pull| {
            !(pull.spec.container.pull_policy == PullPolicy::Missing
                && facts
                    .image_hints
                    .has_live_container(&pull.machine, &pull.spec.container.image))
        })
        .collect();
    for task in pulls.iter().flat_map(|pull| &pull.tasks) {
        schedule.wait_for_pull(*task);
    }
    let mut exposed = BTreeMap::new();
    let mut pull_failures: BTreeMap<usize, ExecutionError> = BTreeMap::new();

    let shared = Shared::new(plan, run, start, census);
    let caught_up = async {
        for (index, operation) in operations.iter().enumerate() {
            let DeployOperation::ReplaceContainer(replacement) = operation else {
                continue;
            };
            let Some(hand_over) = &replacement.hand_over else {
                continue;
            };
            let to = shared.report.machine_name(&replacement.machine_id);
            let old_volumes = shared
                .plan
                .facts
                .copy_volumes
                .get(&replacement.old_container_id)
                .map_or(&[][..], Vec::as_slice);
            match Box::pin(hand_over::catch_up(
                &client,
                &progress,
                (replacement, hand_over, old_volumes),
                &to,
                cancellation,
            ))
            .await
            {
                Ok(caught_up) => {
                    shared
                        .caught_up
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .insert(index, caught_up);
                }
                Err(error) => {
                    return Some(partway::StopAt {
                        operation: index,
                        error,
                    });
                }
            }
        }
        None
    };
    let stopped = match Box::pin(partway::restore_stopped_partway(
        &client,
        &progress,
        &shared,
        cancellation,
    ))
    .await
    {
        Some(stop) => Some(stop),
        None => Box::pin(caught_up).await,
    };
    if let Some(partway::StopAt { operation, error }) = stopped {
        progress.fail(operation, error.clone());
        progress.settle_unexecuted();
        let stop = Stop {
            index: operation,
            error,
            compensation: None,
        };
        let outcome = outcome_from(operations, &completed, Some(stop), schedule.services());
        progress.outcome(outcome.clone(), None);
        return outcome;
    }
    let mut records: BTreeMap<usize, GroupRecord> = BTreeMap::new();
    let mut stop: Option<Stop> = None;
    let switches = Switches::new(plan, switch_commit);
    let switches = &switches;
    let (listed, mut listings) = tokio::sync::mpsc::unbounded_channel();
    let listed = &listed;
    let mut blocked_since: Option<Instant> = None;
    let mut blocked_before = Vec::new();
    let (progress, client, slots, shared) = (&progress, &client, &slots, &shared);
    let mut inflight = FuturesUnordered::new();
    let mut restoring = FuturesUnordered::new();
    let mut restored = BTreeSet::new();
    let auth = plan.registry_logins();
    let holders = &ImageHolders::hinted_by(plan.facts().image_hints.clone());
    let mut pulling_step =
        (!pulls.is_empty()).then(|| progress.step(StepName::PullingImages, None));
    let mut pull_failed = false;
    let mut pulling = pulls
        .iter()
        .enumerate()
        .map(|(at, pull)| async move {
            Done::Pulled(at, pull.run(client, progress, auth, holders).await)
        })
        .collect::<FuturesUnordered<_>>();

    loop {
        for action in schedule.next() {
            let next = match action {
                Action::Start(index) => {
                    let pull_failure = pull_failures.get(&index).cloned();
                    Either::Left(Either::Left(async move {
                        let operation = operation_at(operations, index);
                        let step = step_of(operation)
                            .map(|name| progress.step(name, progress.service_of(index).as_ref()));
                        let result = if let Some(error) = pull_failure {
                            Err(error.into())
                        } else if cancellation.is_cancelled() {
                            Err(ExecutionError::Cancelled.into())
                        } else {
                            Box::pin(execute_operation(
                                operation,
                                Row { progress, index },
                                client,
                                cancellation,
                                slots,
                                shared,
                            ))
                            .await
                        };
                        if let (Ok(_), Some(step)) = (&result, step) {
                            step.done();
                        }
                        Done::Task(index, result)
                    }))
                }
                Action::Publish(group, service) => {
                    let dependent_servers = schedule.dependent_servers_of(&service);
                    let service = QualifiedService::new(plan.namespace.clone(), service);
                    let new = records
                        .get(&group)
                        .map(|record| {
                            record
                                .started
                                .iter()
                                .map(|(task, machine, copy)| (*task, *machine, copy.container_id))
                                .collect()
                        })
                        .unwrap_or_default();
                    let old = old_copies(schedule.group(group), operations);
                    Either::Right(async move {
                        let copies = GroupCopies {
                            service: &service,
                            new,
                            old,
                            dependent_servers,
                        };
                        let published = publish_group(
                            client,
                            operations,
                            progress,
                            shared,
                            copies,
                            cancellation,
                            async |switch| {
                                switches
                                    .listed(
                                        group,
                                        switch,
                                        &service.name,
                                        listed,
                                        progress,
                                        cancellation,
                                    )
                                    .await
                            },
                        )
                        .await;
                        Done::Publish(group, service.name, published)
                    })
                }
            };
            inflight.push(next);
        }
        let blocked = schedule.waiting_on_routes();
        if blocked != blocked_before {
            blocked_since = None;
            blocked_before.clone_from(&blocked);
        }
        if blocked.is_empty() && inflight.is_empty() && pulling.is_empty() && restoring.is_empty() {
            break;
        }
        let done = tokio::select! {
            biased;
            Some(service) = listings.recv() => {
                schedule.listed(service);
                continue;
            },
            Some(taken_back) = restoring.next(), if !restoring.is_empty() => {
                let taken_back: Option<(BTreeSet<usize>, ServiceName)> = taken_back;
                if let Some((tasks, service)) = taken_back
                    && let Some(stop) = &mut stop
                    && tasks.contains(&stop.index)
                {
                    stop.error = stop.error.clone().taken_back(service);
                    progress.fail(stop.index, stop.error.clone());
                }
                continue;
            }
            done = inflight.next(), if !inflight.is_empty() => done,
            done = pulling.next(), if !pulling.is_empty() => done,
            () = ack_tick(cancellation, blocked_since), if !blocked.is_empty() => None,
        };
        match done {
            Some(Done::Task(index, result)) => {
                let group = schedule.group_of(index);
                let operation = operation_at(operations, index);
                let new_copy = match &result {
                    Ok(ran) => ran.started,
                    Err(OperationFailure::Start(unstarted)) => unstarted.unhealthy(),
                    Err(OperationFailure::Ordinary(_) | OperationFailure::Replacement { .. }) => {
                        None
                    }
                };
                let record = records.entry(group).or_default();
                if let Some(copy) = new_copy {
                    record.started.push((index, operation.machine_id(), copy));
                }
                match result {
                    Ok(ran) => {
                        if let (Some(copy), Some(spec)) = (ran.started, operation.spec()) {
                            shared.started.record(
                                &spec.name,
                                copy.container_id,
                                operation.machine_id(),
                            );
                        }
                        if let Some(old) = ran.held_old {
                            record.stopped.push(*old);
                        }
                        let publishing = schedule.group(group).publishing_service();
                        if let (Some(_), Some(copy)) = (publishing, ran.started) {
                            progress.set_running(
                                index,
                                OperationPhase::WaitingForSwitch {
                                    container_id: copy.container_id,
                                },
                            );
                            record.awaiting_flip.push(index);
                        } else {
                            completed.insert(index);
                            progress.set_completed(index);
                        }
                        let service = publishing.map(|service| {
                            QualifiedService::new(plan.namespace.clone(), service.clone())
                        });
                        if let Some((service, new)) = service
                            .filter(|service| shared.plan.routed(service))
                            .zip(rolling_step(
                                operation,
                                ran.started.map(|copy| copy.container_id),
                            ))
                        {
                            inflight.push(Either::Left(Either::Right(async move {
                                let new = [(index, new.0, new.1)];
                                match route_new(
                                    client,
                                    operations,
                                    progress,
                                    shared,
                                    &service,
                                    &new,
                                    cancellation,
                                )
                                .await
                                {
                                    Ok(_) => Done::Admitted(index),
                                    Err(published) => Done::Publish(group, service.name, published),
                                }
                            })));
                        } else {
                            schedule.apply(Event::Completed(index));
                        }
                    }
                    Err(failure) => {
                        let (error, compensation) = failure.into_parts();
                        Ledger::new(progress, &mut stop, &mut schedule).fail(
                            group,
                            index,
                            error,
                            compensation,
                            Event::Failed(index),
                        );
                    }
                }
            }
            Some(Done::Pulled(at, pulled)) => {
                // Pulls that already ended land together, so a step whose images
                // are all in place starts in plan order.
                let mut ended = vec![(at, pulled)];
                while let Some(Some(Done::Pulled(at, pulled))) = pulling.next().now_or_never() {
                    ended.push((at, pulled));
                }
                for (at, pulled) in ended {
                    let pull = pulls.get(at).expect("pull indices come from this Deploy");
                    match pulled {
                        Ok(pulled) => {
                            exposed.insert(
                                (pull.machine, pull.spec.container.image.as_str()),
                                pulled.exposed_ports,
                            );
                        }
                        Err(error) => {
                            pull_failed = true;
                            for task in &pull.tasks {
                                pull_failures.entry(*task).or_insert_with(|| error.clone());
                            }
                            let group = schedule.group_of(pull.owner);
                            Ledger::new(progress, &mut stop, &mut schedule).fail(
                                group,
                                pull.owner,
                                error,
                                None,
                                Event::Failed(pull.owner),
                            );
                        }
                    }
                    for task in &pull.tasks {
                        schedule.apply(Event::Pulled(*task));
                    }
                }
                if pulling.is_empty() {
                    if let Some(step) = pulling_step.take()
                        && !pull_failed
                    {
                        step.done();
                    }
                    for warning in port_mismatches(operations, &exposed) {
                        progress.warn(warning);
                    }
                }
            }
            Some(Done::Admitted(index)) => schedule.apply(Event::Completed(index)),
            Some(Done::Publish(group, service, published)) => {
                let on: &[MachineId] = match &published {
                    Published::Unconfirmed(unconfirmed) => &unconfirmed.machines,
                    Published::DependentServersUnseen(machines)
                    | Published::OutUnconfirmed { on: machines, .. } => machines,
                    Published::Listed
                    | Published::Gapped
                    | Published::Cancelled
                    | Published::CopyFailed { .. }
                    | Published::Failed(_) => &[],
                };
                let row = schedule.publish_failure_task(group, |task| {
                    !completed.contains(&task)
                        && on.contains(&operation_at(operations, task).machine_id())
                });
                let record = records.entry(group).or_default();
                let mut ledger = Ledger::new(progress, &mut stop, &mut schedule);
                match published {
                    Published::Listed => {
                        for index in std::mem::take(&mut record.awaiting_flip) {
                            completed.insert(index);
                            progress.set_completed(index);
                        }
                        ledger.schedule.apply(Event::Routed(service));
                        ledger.schedule.apply(Event::Published(group));
                    }
                    // Its old copies were left In beside the new ones and named.
                    Published::Gapped => {
                        for index in std::mem::take(&mut record.awaiting_flip) {
                            completed.insert(index);
                            progress.set_completed(index);
                        }
                        ledger.schedule.apply(Event::Routed(service));
                        ledger.schedule.apply(Event::PublishGapped(group));
                    }
                    Published::Unconfirmed(machines) => {
                        record.unread = true;
                        let error = machine_error(
                            MachineAction::ReadRoutes,
                            RpcError::unavailable(shared.report.not_confirmed(&machines)),
                        );
                        ledger.fail(group, row, error, None, Event::PublishUnconfirmed(group));
                    }
                    Published::DependentServersUnseen(machines) => {
                        record.unread = true;
                        let error = machine_error(
                            MachineAction::ReadRoutes,
                            RpcError::unavailable(shared.report.not_seen(&machines, &service)),
                        );
                        ledger.fail(group, row, error, None, Event::PublishUnconfirmed(group));
                    }
                    // The new copies serve and the old ones went Out: none
                    // is removed or brought back.
                    Published::OutUnconfirmed { error, .. } => {
                        record.unread = true;
                        record.forget_stopped();
                        ledger.fail(group, row, error, None, Event::PublishUnconfirmed(group));
                    }
                    Published::Cancelled => ledger.fail(
                        group,
                        row,
                        ExecutionError::Cancelled,
                        None,
                        Event::PublishFailed(group),
                    ),
                    Published::CopyFailed { task, error } => {
                        ledger.fail(group, task, error, None, Event::PublishFailed(group));
                    }
                    Published::Failed(error) => {
                        ledger.fail(group, row, error, None, Event::PublishFailed(group));
                    }
                }
            }
            None => {
                let expired = blocked_since.is_some_and(|since| since.elapsed() >= ACK_WAIT);
                if cancellation.is_cancelled() || expired {
                    let mut failed = BTreeSet::new();
                    for (task, dependency) in blocked {
                        if !failed.insert(task) {
                            continue;
                        }
                        let error = if cancellation.is_cancelled() {
                            ExecutionError::Cancelled
                        } else {
                            ExecutionError::DependencyHealth {
                                dependency: QualifiedService::new(
                                    plan.namespace.clone(),
                                    dependency,
                                ),
                                failure: DependencyHealthFailure::NotRouted {
                                    machine_id: operation_at(operations, task).machine_id(),
                                },
                            }
                        };
                        let group = schedule.group_of(task);
                        Ledger::new(progress, &mut stop, &mut schedule).fail(
                            group,
                            task,
                            error,
                            None,
                            Event::Failed(task),
                        );
                    }
                } else {
                    blocked_since.get_or_insert_with(Instant::now);
                }
            }
        }
        if stop.is_some() {
            switches.block();
        }
        for group in schedule.failed_groups() {
            let record = records.remove(&group);
            if !restored.insert(group) && record.is_none() {
                continue;
            }
            let service = schedule
                .group(group)
                .service()
                .map(|name| QualifiedService::new(plan.namespace.clone(), name.clone()));
            let tasks: BTreeSet<usize> = schedule
                .group(group)
                .steps
                .iter()
                .flat_map(Stage::tasks)
                .copied()
                .collect();
            restoring.push(async move {
                shared
                    .stop_first
                    .restore_unclaimed(client, progress, shared, |task| tasks.contains(&task))
                    .await;
                let taken_back = restore_group(
                    client,
                    progress,
                    service.as_ref(),
                    record.unwrap_or_default(),
                    shared,
                )
                .await;
                service
                    .filter(|_| taken_back)
                    .map(|service| (tasks, service.name))
            });
        }
    }

    progress.settle_unexecuted();
    let live_at = if stop.is_none() && completed.len() == operations.len() {
        match switches
            .finished(completed.last().copied(), progress, cancellation)
            .await
        {
            Ok(at) => at,
            Err(cancelled) => {
                stop = Some(cancelled);
                None
            }
        }
    } else {
        None
    };
    let outcome = outcome_from(operations, &completed, stop, schedule.services());
    if *switches.gate.borrow() == Some(Permission::Unavailable) {
        shared.retiring.abandon(progress, &shared.report);
        shared.late_strays.abandon(progress, shared);
        return outcome;
    }
    if !matches!(outcome, DeployOutcome::Success { .. })
        || *switches.gate.borrow() != Some(Permission::Committed)
    {
        shared.late_strays.abandon(progress, shared);
    }
    let retiring = shared
        .retiring
        .retire(client, progress, &shared.report, cancellation);
    progress.outcome(outcome.clone(), live_at);
    futures_util::future::join(
        retiring,
        shared
            .late_strays
            .retire(client, progress, shared, cancellation),
    )
    .await;
    outcome
}

struct Switches {
    tally: std::sync::Mutex<SwitchTally>,
    commit: std::sync::Mutex<Option<tokio::sync::oneshot::Receiver<crate::deploy::SwitchDecision>>>,
    gate: tokio::sync::watch::Sender<Option<Permission>>,
    recorded: bool,
}

impl Switches {
    fn new(
        plan: &super::DeployPlan,
        commit: Option<tokio::sync::oneshot::Receiver<crate::deploy::SwitchDecision>>,
    ) -> Self {
        let tally = SwitchTally::new(plan);
        let recorded = commit.is_some();
        let (gate, _) = tokio::sync::watch::channel(None);
        Self {
            tally: std::sync::Mutex::new(tally),
            commit: std::sync::Mutex::new(commit),
            gate,
            recorded,
        }
    }

    async fn listed(
        &self,
        group: usize,
        switch: Switch,
        service: &ServiceName,
        listed: &UnboundedSender<ServiceName>,
        progress: &Progress,
        cancellation: &CancellationToken,
    ) -> Permission {
        let confirmed = matches!(switch, Switch::Confirmed);
        let (at, blocked) = {
            let mut tally = self.tally.lock().expect("switch lock");
            if cancellation.is_cancelled() && !tally.requested {
                tally.blocked = true;
                return Permission::Refused;
            }
            let at = tally.observe(group, switch);
            (at, tally.blocked)
        };
        if let Some(at) = at {
            return self.commit(at, progress).await;
        }
        if blocked {
            self.release_without_switch();
            return Permission::WithoutCommit;
        }
        if !self.recorded || !confirmed {
            return Permission::WithoutCommit;
        }
        let _ = listed.send(service.clone());
        let waiting = progress.step(StepName::WaitingForSwitch, Some(service));
        let mut gate = self.gate.subscribe();
        tokio::select! {
            biased;
            ready = gate.wait_for(Option::is_some) => {
                waiting.done();
                return ready.ok().and_then(|value| *value).unwrap_or(Permission::Unavailable);
            }
            () = cancellation.cancelled() => {}
        }
        {
            let mut tally = self.tally.lock().expect("switch lock");
            if !tally.requested {
                tally.blocked = true;
                return Permission::Refused;
            }
        }
        let permission = gate
            .wait_for(Option::is_some)
            .await
            .ok()
            .and_then(|value| *value)
            .unwrap_or(Permission::Unavailable);
        if permission == Permission::Committed {
            waiting.done();
        }
        permission
    }

    fn block(&self) {
        self.tally.lock().expect("switch lock").blocked = true;
        self.release_without_switch();
    }

    fn release_without_switch(&self) {
        let tally = self.tally.lock().expect("switch lock");
        // Once the last group has asked for the commit, only its acknowledgement
        // can permit withdrawal.
        if !tally.requested {
            self.gate.send_replace(Some(Permission::WithoutCommit));
        }
    }

    async fn commit(&self, at: i64, progress: &Progress) -> Permission {
        use crate::deploy::SwitchDecision;
        let switching = progress.step(StepName::SwitchingTraffic, None);
        progress.emit_switch(Some(at));
        let commit = self.commit.lock().expect("commit lock").take();
        let permission = match commit {
            Some(commit) => match commit.await {
                Ok(SwitchDecision::Committed) => Permission::Committed,
                Ok(SwitchDecision::Refused) => Permission::Refused,
                Err(_) => Permission::Unavailable,
            },
            None => Permission::WithoutCommit,
        };
        if matches!(
            permission,
            Permission::Committed | Permission::WithoutCommit
        ) {
            switching.done();
        }
        self.gate.send_replace(Some(permission));
        permission
    }

    async fn finished(
        &self,
        last_step: Option<usize>,
        progress: &Progress,
        cancellation: &CancellationToken,
    ) -> Result<Option<i64>, Stop> {
        let Some(index) = last_step else {
            return Ok(None);
        };
        {
            let tally = self.tally.lock().expect("switch lock");
            if tally.blocked || !tally.awaiting.is_empty() {
                return Ok(None);
            }
            if tally.requested {
                return Ok(tally.last_at.filter(|_| {
                    matches!(
                        *self.gate.borrow(),
                        Some(Permission::Committed | Permission::WithoutCommit)
                    )
                }));
            }
        }
        // A removal-only or in-place plan goes Live after its last successful step.
        let at = ployz_core::deploy_steps::now_ms() / 1000;
        let permission = if cancellation.is_cancelled() {
            Permission::Refused
        } else {
            self.commit(at, progress).await
        };
        match permission {
            Permission::Refused => Err(Stop {
                index,
                error: ExecutionError::Cancelled,
                compensation: None,
            }),
            Permission::Committed | Permission::WithoutCommit => Ok(Some(at)),
            Permission::Unavailable => Ok(None),
        }
    }
}

struct SwitchTally {
    awaiting: BTreeSet<usize>,
    last_at: Option<i64>,
    blocked: bool,
    requested: bool,
}

impl SwitchTally {
    fn new(plan: &super::DeployPlan) -> Self {
        let awaiting = plan
            .groups()
            .iter()
            .enumerate()
            .filter(|(_, group)| {
                group.publishing_service().is_some()
                    && group.steps.iter().flat_map(Stage::tasks).any(|&index| {
                        super::schedule::creates_container(operation_at(plan.operations(), index))
                    })
            })
            .map(|(index, _)| index)
            .collect();
        Self {
            awaiting,
            last_at: None,
            blocked: plan.preview().waits().next().is_some(),
            requested: false,
        }
    }

    fn observe(&mut self, group: usize, switch: Switch) -> Option<i64> {
        if matches!(switch, Switch::Unconfirmed) {
            self.blocked = true;
        }
        if self.blocked || !self.awaiting.remove(&group) {
            return None;
        }
        if matches!(switch, Switch::Confirmed) {
            self.last_at = Some(ployz_core::deploy_steps::now_ms() / 1000);
        }
        let at = self.awaiting.is_empty().then_some(self.last_at).flatten();
        self.requested |= at.is_some();
        at
    }
}

/// Where the loop records that a task or a publish of a group failed: the row,
/// the Deploy's first failure, and the Schedule's phase for the group.
struct Ledger<'a> {
    progress: &'a Progress,
    stop: &'a mut Option<Stop>,
    schedule: &'a mut Schedule,
}

impl<'a> Ledger<'a> {
    fn new(progress: &'a Progress, stop: &'a mut Option<Stop>, schedule: &'a mut Schedule) -> Self {
        Self {
            progress,
            stop,
            schedule,
        }
    }

    /// `task` of `group` failed with `error`. A publish names the group itself,
    /// since the row it reports under can belong to the group after it.
    fn fail(
        &mut self,
        group: usize,
        task: usize,
        error: ExecutionError,
        compensation: Option<ReplacementCompensation<ExecutionError>>,
        event: Event,
    ) {
        if lost_to_newer(&error, compensation.as_ref()) {
            self.schedule.apply(Event::NewerServing(group));
        }
        self.progress.fail(task, error.clone());
        self.stop.get_or_insert(Stop {
            index: task,
            error,
            compensation,
        });
        self.schedule.apply(event);
    }
}

/// What one group's tasks left that its cleanup has to undo or finish.
#[derive(Default)]
struct GroupRecord {
    /// The new Containers its tasks started, with their tasks and Machines.
    started: Vec<(usize, MachineId, NewCopy)>,
    /// The old copies its tasks withdrew and stopped.
    stopped: Vec<(ResolvedServiceSpec, cleanup::Copy)>,
    /// The tasks that finished and wait for the group's flip to complete.
    awaiting_flip: Vec<usize>,
    /// The publish ended with its routes unread, so the new copies may serve.
    unread: bool,
}

impl GroupRecord {
    /// A restored copy is no longer stopped.
    fn forget_stopped(&mut self) {
        self.stopped.clear();
    }
}

fn lost_to_newer(
    error: &ExecutionError,
    compensation: Option<&ReplacementCompensation<ExecutionError>>,
) -> bool {
    matches!(error, ExecutionError::NewerServing { .. })
        || matches!(
            compensation,
            Some(ReplacementCompensation::OldStopped {
                restore_old_container: RestoreAttempt::NewerServing,
                ..
            })
        )
}

/// One pull of an image on one Machine, and the tasks that wait for it.
struct Pull<'a> {
    machine: MachineId,
    /// The operation whose Service asked for the strongest policy: the pull runs its
    /// spec, and a failed pull fails it.
    owner: usize,
    spec: &'a ResolvedServiceSpec,
    tasks: BTreeSet<usize>,
    consumers: Vec<usize>,
}

impl Pull<'_> {
    async fn run<C: DeployOperations>(
        &self,
        client: &C,
        progress: &Progress,
        auth: &BTreeMap<ServiceName, SealedLogin>,
        holders: &ImageHolders,
    ) -> Result<ImagePulled, ExecutionError> {
        let pulled = progress
            .showing_pull(
                self.consumers.clone(),
                client.ensure_image(
                    &self.machine,
                    self.spec,
                    auth.get(&self.spec.name).cloned(),
                    holders,
                ),
            )
            .await;
        for index in &self.consumers {
            progress.set_pending_after_pull(*index);
        }
        pulled.map_err(|error| machine_error(MachineAction::PullImage, error))
    }
}

/// One pull per image on each Machine, under the strongest policy any of its
/// Services asks for: what `Always` pulls also satisfies `Missing` and `Never`.
/// A task that runs an image waits only for that image on its own Machine. A task
/// that runs none, such as a stop that frees host ports, waits for every pull of
/// its group, so nothing of a Service stops before its new image is in place.
fn pulls<'a>(operations: &'a [DeployOperation], groups: &[ServiceGroup]) -> Vec<Pull<'a>> {
    let mut pulls: BTreeMap<(MachineId, &str), Pull<'a>> = BTreeMap::new();
    for (index, operation) in operations.iter().enumerate() {
        let Some(spec) = operation.spec() else {
            continue;
        };
        let pull = pulls
            .entry((operation.machine_id(), spec.container.image.as_str()))
            .or_insert_with(|| Pull {
                machine: operation.machine_id(),
                owner: index,
                spec,
                tasks: BTreeSet::new(),
                consumers: Vec::new(),
            });
        pull.tasks.insert(index);
        pull.consumers.push(index);
        if strength(spec.container.pull_policy) > strength(pull.spec.container.pull_policy) {
            pull.owner = index;
            pull.spec = spec;
        }
    }
    for group in groups {
        let tasks = group.steps.iter().flat_map(Stage::tasks).copied();
        let (runs, others): (Vec<_>, Vec<_>) =
            tasks.partition(|task| operation_at(operations, *task).spec().is_some());
        for pull in pulls.values_mut() {
            if runs.iter().any(|task| pull.tasks.contains(task)) {
                pull.tasks.extend(&others);
            }
        }
    }
    pulls.into_values().collect()
}

/// One warning per Service that some Machine pulled an image for whose TCP ports
/// its domains send to none of. `exposed` joins the ports of those Machines only.
/// A Machine that reports no ports claims nothing.
fn port_mismatches(
    operations: &[DeployOperation],
    exposed: &BTreeMap<(MachineId, &str), Vec<ExposedPort>>,
) -> Vec<DeployWarning> {
    struct Mismatch<'a> {
        service_id: ServiceId,
        image: &'a str,
        machines: BTreeSet<MachineId>,
        exposed: BTreeSet<u16>,
        routed: BTreeSet<u16>,
    }
    let mut services: BTreeMap<&ServiceName, Mismatch<'_>> = BTreeMap::new();
    for operation in operations {
        let Some(spec) = operation.spec() else {
            continue;
        };
        let image = spec.container.image.as_str();
        let machine_id = operation.machine_id();
        let tcp = exposed
            .get(&(machine_id, image))
            .into_iter()
            .flatten()
            .filter(|port| port.protocol == TransportProtocol::Tcp)
            .map(|port| port.port.get())
            .collect::<BTreeSet<_>>();
        let routed = spec
            .ports
            .iter()
            .filter_map(|port| match port {
                PortPublication::Ingress { container_port, .. } => Some(container_port.get()),
                PortPublication::Host { .. } => None,
            })
            .collect::<BTreeSet<_>>();
        if tcp.is_empty() || routed.is_empty() || !tcp.is_disjoint(&routed) {
            continue;
        }
        let mismatch = services.entry(&spec.name).or_insert_with(|| Mismatch {
            service_id: spec.service_id,
            image,
            machines: BTreeSet::new(),
            exposed: BTreeSet::new(),
            routed: BTreeSet::new(),
        });
        mismatch.machines.insert(machine_id);
        mismatch.exposed.extend(tcp);
        mismatch.routed.extend(routed);
    }
    services
        .into_iter()
        .map(|(service, mismatch)| DeployWarning::ImagePortMismatch {
            service: service.clone(),
            service_id: mismatch.service_id,
            image: mismatch.image.to_owned(),
            machines: mismatch.machines.into_iter().collect(),
            exposed: mismatch.exposed.into_iter().collect(),
            routed: mismatch.routed.into_iter().collect(),
        })
        .collect()
}

fn strength(policy: PullPolicy) -> u8 {
    match policy {
        PullPolicy::Never => 0,
        PullPolicy::Missing => 1,
        PullPolicy::Always => 2,
    }
}

/// What every task of one Deploy shares.
struct Shared<'a> {
    plan: PlanFacts<'a>,
    census: super::pipeline::CensusTail,
    report: Report<'a>,
    gens: Gens<'a>,
    gapped: GappedPublishes,
    listed: ListedPublishes,
    retiring: Retiring,
    late_strays: LateStrays,
    stop_first: StopFirstSteps<'a>,
    started: Started,
    asked: asked::AskedOnce,
    caught_up: std::sync::Mutex<BTreeMap<usize, hand_over::CaughtUp>>,
}

impl<'a> Shared<'a> {
    fn new(
        plan: &'a super::DeployPlan,
        run: &'a DeploymentLogId,
        start: Start,
        census: super::pipeline::CensusTail,
    ) -> Self {
        let facts = plan.facts();
        Self {
            plan: PlanFacts::new(plan, run),
            census,
            report: Report::new(&facts.machine_names, &facts.dropped_large_packets),
            gens: Gens::new(facts, start),
            gapped: GappedPublishes::default(),
            listed: ListedPublishes::default(),
            retiring: Retiring::default(),
            late_strays: LateStrays::default(),
            stop_first: StopFirstSteps::new(plan.operations(), plan.groups()),
            started: Started::default(),
            asked: asked::AskedOnce::default(),
            caught_up: std::sync::Mutex::new(BTreeMap::new()),
        }
    }

    fn volume_name<'name>(&'name self, docker: &'name DockerVolumeName) -> &'name str {
        self.plan.facts.volume_names.get(docker).map_or_else(
            || Namespace::declared_volume_name(docker).unwrap_or(docker.as_str()),
            String::as_str,
        )
    }

    fn caught_up(&self, index: usize) -> Option<hand_over::CaughtUp> {
        self.caught_up
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&index)
            .copied()
    }
}

/// Who runs this Deploy, and the Services its removals take copies of.
struct PlanFacts<'a> {
    namespace: &'a Namespace,
    run: &'a DeploymentLogId,
    /// The Service each rollout removal retires a copy of, so one that cannot
    /// inspect its copy can still name it.
    removals: BTreeMap<usize, &'a ServiceName>,
    /// The removals of copies ended runs left Pending, with each copy's Service.
    strays: &'a BTreeMap<usize, ServiceName>,
    operations: &'a [DeployOperation],
    facts: &'a super::planning::Facts,
}

impl<'a> PlanFacts<'a> {
    fn new(plan: &'a super::DeployPlan, run: &'a DeploymentLogId) -> Self {
        let operations = plan.operations();
        let removals = plan
            .groups()
            .iter()
            .filter_map(|group| match &group.role {
                GroupRole::Removals(service) => Some((service, &group.steps)),
                GroupRole::Prelude | GroupRole::Service { .. } | GroupRole::Tail(_) => None,
            })
            .flat_map(|(service, steps)| {
                steps
                    .iter()
                    .flat_map(Stage::tasks)
                    .map(move |index| (*index, service))
            })
            .filter(|(index, _)| {
                matches!(
                    operation_at(operations, *index),
                    DeployOperation::RemoveContainer {
                        purpose: RemoveContainerPurpose::Rollout,
                        ..
                    }
                )
            })
            .collect();
        Self {
            namespace: &plan.namespace,
            run,
            removals,
            strays: &plan.facts().strays,
            operations,
            facts: plan.facts(),
        }
    }

    fn expected(&self, service: &QualifiedService, started: &Started) -> Expected {
        let started = if service.namespace == *self.namespace {
            started.of(&service.name)
        } else {
            BTreeMap::new()
        };
        if !started.is_empty() {
            return Expected::Started(started);
        }
        let retired = self
            .operations
            .iter()
            .filter_map(|operation| match operation {
                DeployOperation::StopContainer { container_id, .. }
                | DeployOperation::RemoveContainer { container_id, .. } => Some(container_id),
                DeployOperation::ReplaceContainer(replacement) => {
                    Some(&replacement.old_container_id)
                }
                DeployOperation::PrepareVolumes { .. }
                | DeployOperation::WaitHealthy { .. }
                | DeployOperation::RunContainer { .. }
                | DeployOperation::UpdateContainer(_)
                | DeployOperation::StopHook { .. }
                | DeployOperation::RunHook { .. }
                | DeployOperation::RemoveVolume { .. } => None,
            })
            .collect::<BTreeSet<_>>();
        let kept = self
            .facts
            .serving
            .get(service)
            .into_iter()
            .flatten()
            .filter(|(container_id, _)| !retired.contains(container_id))
            .map(|(container_id, machine_id)| (*container_id, *machine_id))
            .collect::<BTreeMap<_, _>>();
        if !kept.is_empty() {
            return Expected::Kept(kept);
        }
        if self.facts.unobserved_containers.is_empty() {
            return Expected::Anywhere;
        }
        Expected::Unseen(self.facts.unobserved_containers.clone())
    }

    fn run(&self) -> &'a DeploymentLogId {
        self.run
    }

    /// The Machines the plan's listing left unanswered whose proxy acks nothing, so no
    /// publish waits on them. A Suspect Machine still turns Down, and one behind a path
    /// dropping large packets still acks.
    fn gaps(&self) -> &'a BTreeSet<MachineId> {
        &self.facts.acks_unwritten
    }

    fn ingress_proxies(&self) -> &'a [MachineId] {
        &self.facts.ingress_proxies
    }

    fn service(&self, name: &ServiceName) -> QualifiedService {
        QualifiedService::new(self.namespace.clone(), name.clone())
    }

    /// Whether proxies route `service`'s copies. The Ingress Proxy's stay Pending for
    /// life and no route lists them, so none is withdrawn, routed or waited on.
    fn routed(&self, service: &QualifiedService) -> bool {
        *service != QualifiedService::system_ingress()
    }

    async fn proxy_wait<C: super::machine_calls::CopyLifecycle>(
        &self,
        client: &C,
        observer: Observer,
        service: &QualifiedService,
        brought_in: &BTreeSet<ContainerId>,
    ) -> cleanup::ProxyWait {
        let Some(planned) = self.facts.skips_proxy_wait.get(service) else {
            return cleanup::ProxyWait::UntilUnlisted;
        };
        let question = ployz_core::RouteQuestion {
            token: None,
            service: service.clone(),
            asked: ployz_core::Asked::Every,
            satisfied: BTreeSet::new(),
            budget_ms: cleanup::budget(cleanup::ROUTE_WITHIN),
            proxies: BTreeSet::new(),
        };
        match client.read_routes(observer, &question).await {
            Ok(read) if cleanup::fenced_retry_has_nothing_stale(&read, planned, brought_in) => {
                cleanup::ProxyWait::Skip
            }
            Ok(_) | Err(_) => cleanup::ProxyWait::UntilUnlisted,
        }
    }

    fn publishes_hostname(&self, container_id: &ContainerId) -> bool {
        !self.facts.without_hostname.contains(container_id)
    }

    /// The Service rollout removal `index` retires a copy of.
    fn removed_by(&self, index: usize) -> Option<QualifiedService> {
        self.removals.get(&index).map(|name| self.service(name))
    }

    /// The Service of the copy an ended run left Pending that removal `index` removes.
    fn stray(&self, index: usize) -> Option<QualifiedService> {
        self.strays.get(&index).map(|name| self.service(name))
    }
}

/// `make`'s future, built on the heap in a frame of its own, so a large one costs the
/// caller's poll no stack while it is made.
#[inline(never)]
fn built<'a, T>(make: impl FnOnce() -> T + 'a) -> std::pin::Pin<Box<T>> {
    Box::pin(make())
}

async fn execute_operation<C: MachineOperations>(
    operation: &DeployOperation,
    row: Row<'_>,
    client: &C,
    cancellation: &CancellationToken,
    slots: &Slots<'_>,
    shared: &Shared<'_>,
) -> Result<Ran, OperationFailure> {
    let Row { progress, index } = row;
    row.running(match operation {
        DeployOperation::StopContainer { .. } | DeployOperation::StopHook { .. } => {
            OperationPhase::StoppingContainer
        }
        DeployOperation::RemoveContainer { .. } => OperationPhase::RemovingContainer,
        DeployOperation::RemoveVolume { .. } => OperationPhase::RemovingVolume,
        DeployOperation::UpdateContainer(_) => OperationPhase::UpdatingContainer,
        DeployOperation::PrepareVolumes { .. }
        | DeployOperation::WaitHealthy { .. }
        | DeployOperation::RunContainer { .. }
        | DeployOperation::ReplaceContainer(_)
        | DeployOperation::RunHook { .. } => OperationPhase::Starting,
    });
    if let DeployOperation::RunContainer { spec, .. } | DeployOperation::RunHook { spec, .. } =
        operation
    {
        built(|| asked::before_start(client, progress, shared, &spec.name)).await;
    }
    if let DeployOperation::ReplaceContainer(replacement) = operation {
        built(|| asked::before_start(client, progress, shared, &replacement.spec.name)).await;
    }
    let attempt = Attempt {
        client,
        row: Some(row),
        cancellation,
    };
    match operation {
        DeployOperation::PrepareVolumes { machine_id, specs } => client
            .prepare_volumes(machine_id, specs)
            .await
            .map(|_| Ran::default())
            .map_err(|error| {
                machine_error(
                    MachineAction::PrepareVolumes,
                    naming_machine(error, machine_id),
                )
                .into()
            }),
        DeployOperation::WaitHealthy { dependency, .. } => {
            let expected = shared.plan.expected(dependency, &shared.started);
            built(|| wait_healthy(client, index, progress, dependency, &expected, cancellation))
                .await
        }
        .map(|()| Ran::default())
        .map_err(Into::into),
        DeployOperation::RunContainer {
            machine_id,
            spec,
            skip_health_monitor,
        } => {
            let slot = slots.slot(ContainerKind::ServiceContainer, spec, index, None);
            let r#gen = shared.gens.r#gen()?;
            let run = SlotRun {
                machine_id,
                slot,
                spec,
                deploy: Some(shared.plan.run()),
                r#gen,
                answer: answer_when(*skip_health_monitor),
                replaces: None,
            };
            built(|| start(&attempt, run, FailedStart::Discard))
                .await
                .map(Ran::started)
                .map_err(Into::into)
        }
        DeployOperation::StopContainer {
            machine_id,
            container_id,
            ..
        } => match inspect(client, machine_id, container_id).await {
            Ok(details) => built(|| {
                stop_old_copy(
                    client,
                    (index, progress),
                    &details.container,
                    None,
                    shared,
                    cancellation,
                )
            })
            .await
            .map(|copy| Ran {
                held_old: (copy.rotation == CopyRotation::Held(shared.plan.run().clone()))
                    .then(|| Box::new((details.container.resolved_spec.clone(), copy))),
                ..Ran::default()
            })
            .map_err(Into::into),
            Err(ExecutionError::Machine { error, .. }) if error.code == RpcErrorCode::NotFound => {
                Ok(Ran::default())
            }
            Err(error) => Err(error.into()),
        },
        DeployOperation::RemoveContainer {
            machine_id,
            container_id,
            ..
        } if let Some(service) = shared.plan.stray(index) => {
            built(|| {
                remove_stray(
                    client,
                    progress,
                    shared,
                    (&service, machine_id, *container_id),
                    cancellation,
                )
            })
            .await;
            Ok(Ran::default())
        }
        DeployOperation::RemoveContainer {
            machine_id,
            container_id,
            purpose,
            anonymous_volumes,
        } => {
            built(|| {
                remove_container(
                    client,
                    index,
                    progress,
                    (machine_id, container_id, *purpose, *anonymous_volumes),
                    shared,
                    cancellation,
                )
            })
            .await
        }
        DeployOperation::ReplaceContainer(replacement) => {
            let slot = slots.slot(
                ContainerKind::ServiceContainer,
                &replacement.spec,
                index,
                Some(replacement.old_container_id),
            );
            let r#gen = shared.gens.r#gen()?;
            if let Some(hand_over) = &replacement.hand_over {
                let old = built(|| {
                    shared.stop_first.inspect(
                        client,
                        (progress, slots),
                        shared,
                        index,
                        cancellation,
                    )
                })
                .await?;
                let run = SlotRun {
                    machine_id: &replacement.machine_id,
                    slot,
                    spec: &replacement.spec,
                    deploy: Some(shared.plan.run()),
                    r#gen,
                    answer: answer_when(replacement.skip_health_monitor),
                    replaces: None,
                };
                return built(|| {
                    hand_over::replace(
                        client,
                        row,
                        replacement,
                        hand_over,
                        old,
                        run,
                        shared,
                        cancellation,
                    )
                })
                .await;
            }
            if replacement.spec.update.order.stops_first() {
                let old = built(|| {
                    shared.stop_first.inspect(
                        client,
                        (progress, slots),
                        shared,
                        index,
                        cancellation,
                    )
                })
                .await?;
                let run = SlotRun {
                    machine_id: &replacement.machine_id,
                    slot,
                    spec: &replacement.spec,
                    deploy: Some(shared.plan.run()),
                    r#gen,
                    answer: answer_when(replacement.skip_health_monitor),
                    replaces: Some(replacement.old_container_id),
                };
                return built(|| {
                    replace_stop_first(client, row, replacement, old, run, shared, cancellation)
                })
                .await;
            }
            // The old Container keeps serving until every new copy of the
            // Service is In and listed; it retires in the group's cleanup.
            let run = SlotRun {
                machine_id: &replacement.machine_id,
                slot,
                spec: &replacement.spec,
                deploy: Some(shared.plan.run()),
                r#gen,
                answer: answer_when(replacement.skip_health_monitor),
                replaces: Some(replacement.old_container_id),
            };
            built(|| start(&attempt, run, FailedStart::Discard))
                .await
                .map(Ran::started)
                .map_err(Into::into)
        }
        // The copy stays In under its own id whether the update succeeds or fails.
        DeployOperation::UpdateContainer(update) => {
            let ContainerUpdateOperation {
                machine_id,
                container_id,
                spec,
                change,
            } = update;
            let (updated, action) = match change {
                InPlaceChange::Limits => (
                    client
                        .update_container_limits(machine_id, container_id, spec)
                        .await
                        .map(drop),
                    MachineAction::UpdateContainerLimits,
                ),
                InPlaceChange::Placement => (
                    client
                        .update_container_placement(machine_id, container_id, spec)
                        .await
                        .map(drop),
                    MachineAction::UpdateContainerPlacement,
                ),
            };
            updated
                .map(|()| Ran::default())
                .map_err(|error| machine_error(action, naming_machine(error, machine_id)).into())
        }
        DeployOperation::StopHook {
            machine_id,
            container_id,
        } => built(|| stop(client, machine_id, container_id, Drain::NONE, None, None))
            .await
            .map(|()| Ran::default())
            .map_err(Into::into),
        DeployOperation::RunHook {
            machine_id,
            spec,
            old_hook_containers,
        } => {
            let slot = slots.slot(ContainerKind::PreDeployHook, spec, index, None);
            built(|| {
                run_hook(
                    client,
                    row,
                    (machine_id, slot),
                    (spec, shared.plan.run()),
                    old_hook_containers,
                    cancellation,
                )
            })
            .await
            .map(|()| Ran::default())
            .map_err(Into::into)
        }
        DeployOperation::RemoveVolume { id } => ignore_not_found(client.remove_volume(id).await)
            .map(|()| Ran::default())
            .map_err(|error| machine_error(MachineAction::RemoveVolume, error).into()),
    }
}

async fn stop<C: MachineOperations>(
    client: &C,
    machine_id: &MachineId,
    container_id: &ContainerId,
    drain: Drain,
    grace_period_seconds: Option<u16>,
    run: Option<&DeploymentLogId>,
) -> Result<(), ExecutionError> {
    ignore_not_found(
        client
            .ensure_container(
                machine_id,
                ContainerWant::Stopped {
                    container: ContainerLocator::Id(*container_id),
                    drain,
                    stop: StopOptions {
                        signal: None,
                        grace_period_seconds,
                    },
                    run: run.cloned(),
                },
            )
            .await
            .map(|_| ()),
    )
    .map_err(|error| machine_error(MachineAction::StopContainer, error))
}

async fn stop_slot<C: MachineOperations>(
    client: &C,
    machine_id: &MachineId,
    slot: &SlotKey,
    run: &DeploymentLogId,
) -> Result<(), RpcError> {
    ignore_not_found(
        client
            .ensure_container(
                machine_id,
                ContainerWant::Stopped {
                    container: ContainerLocator::Key(slot.clone()),
                    drain: Drain::NONE,
                    stop: StopOptions {
                        signal: None,
                        grace_period_seconds: None,
                    },
                    run: Some(run.clone()),
                },
            )
            .await
            .map(|_| ()),
    )
}

/// Remove a Container by its id, keeping its anonymous Volumes: an old hook, or a new
/// copy that failed its health, neither of which a copy replaced.
async fn remove_by_id<C: MachineOperations>(
    client: &C,
    machine_id: &MachineId,
    container_id: &ContainerId,
    drain: Drain,
) -> Result<(), ExecutionError> {
    client
        .ensure_container(
            machine_id,
            ContainerWant::Gone {
                container: ContainerLocator::Id(*container_id),
                drain,
                anonymous_volumes: AnonymousVolumes::keep(),
            },
        )
        .await
        .map(|_| ())
        .map_err(|error| machine_error(MachineAction::RemoveContainer, error))
}

pub fn health_error(
    container_id: ContainerId,
    health: Option<HealthVerdict>,
    spec: &ResolvedServiceSpec,
) -> ExecutionError {
    let out_of_memory = health
        .as_ref()
        .and_then(|health| out_of_memory(health, spec));
    let departing = health.as_ref().and_then(HealthVerdict::departing).cloned();
    let failure = health
        .and_then(HealthVerdict::into_failure)
        .unwrap_or(HealthFailure::TimedOut {
            deadline_millis: None,
            last_check: None,
        });
    ExecutionError::Health {
        container_id,
        failure,
        out_of_memory,
        last_run: None,
        departing,
    }
}

pub(super) async fn inspect<C: MachineOperations>(
    client: &C,
    machine_id: &MachineId,
    container_id: &ContainerId,
) -> Result<ContainerDetails, ExecutionError> {
    client
        .inspect_container(machine_id, container_id)
        .await
        .map_err(|error| machine_error(MachineAction::InspectContainer, error))
}

fn machine_error(action: MachineAction, error: RpcError) -> ExecutionError {
    ExecutionError::Machine { action, error }
}

fn ignore_not_found(result: Result<(), RpcError>) -> Result<(), RpcError> {
    match result {
        Err(error) if error.code == RpcErrorCode::NotFound => Ok(()),
        result => result,
    }
}

#[cfg(test)]
#[path = "../exec_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "../exec_cluster_tests.rs"]
mod cluster_tests;
