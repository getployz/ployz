use super::publish::{gaps_still_routing, left_unless_done};
use super::report::{Left, NotBack, left_by};
use super::start::{Attempt, FailedStart, NewCopy, Row, SlotRun, Unstarted, discard_new, start};
use super::{
    DeployOperation, ReplacementCompensation, ReplacementOperation, RestoreAttempt, StopAttempt,
    cleanup,
};
use super::{
    GroupRecord, OperationFailure, Ran, Shared, Slots, health_error, inspect, machine_error,
    operation_at, remove_by_id, stop,
};
use crate::deploy::cleanup::{EmptyPolicy, NotIn, RotationFailure};
use crate::deploy::machine_calls::MachineOperations;
use crate::deploy::progress::Progress;
use crate::deploy::schedule::ServiceGroup;
use futures_util::future::join_all;
use ployz_core::deploy_steps::StepName;
use ployz_core::{
    AnonymousVolumes, ContainerId, ContainerKind, ContainerLocator, ContainerObservation,
    ContainerRefusalReason, ContainerRuntimeObservation, ContainerWant, CopyRotation,
    DeploymentLogId, Drain, ExecutionError, HandoffOutcome, MachineAction, MachineId,
    OperationPhase, QualifiedService, RemoveContainerPurpose, ResolvedServiceSpec, RpcError,
    RpcErrorCode, RunRotation, RunTarget, SlotKey,
};
use std::collections::{BTreeMap, BTreeSet};
use tokio_util::sync::CancellationToken;

/// A stop-first copy shares its Volume with the new copy on its Machine, so
/// each new copy is gone or stopped before an old copy runs again. Cleanup
/// that must finish after a cancel waits on its own token; every wait is
/// bounded by `ACK_WAIT`.
pub(super) async fn restore_group<C: MachineOperations>(
    client: &C,
    progress: &Progress,
    service: Option<&QualifiedService>,
    record: GroupRecord,
    shared: &Shared<'_>,
) {
    let GroupRecord {
        started,
        stopped,
        unread,
        ..
    } = record;
    // A copy a start adopted may predate this run, so it stays and blocks its Machine.
    let started: Vec<(MachineId, Option<ContainerId>)> = started
        .into_iter()
        .map(|(_, machine, copy)| (machine, copy.made()))
        .collect();
    let cleanup = CancellationToken::new();
    if stopped.is_empty() {
        if !unread {
            join_all(started.iter().filter_map(|(machine, made)| {
                Some(discard_new(
                    client,
                    progress,
                    shared,
                    (service, machine, (*made)?),
                    None,
                    &cleanup,
                ))
            }))
            .await;
        }
        return;
    }
    // Unconfirmed new copies may serve, so they stay and block their Machine.
    let withdrawn = if unread {
        started
            .iter()
            .map(|(machine, _)| Withdrawn::Running(*machine))
            .collect()
    } else {
        let cleanup = &cleanup;
        join_all(started.iter().map(|(machine, made)| async move {
            match made {
                Some(id) => {
                    discard_new(
                        client,
                        progress,
                        shared,
                        (service, machine, *id),
                        Some(shared.plan.run()),
                        cleanup,
                    )
                    .await
                }
                None => Withdrawn::Running(*machine),
            }
        }))
        .await
    };
    let blocked: BTreeSet<&MachineId> = withdrawn
        .iter()
        .filter_map(|withdrawn| match withdrawn {
            Withdrawn::Running(machine) => Some(machine),
            Withdrawn::Gone | Withdrawn::Held(..) => None,
        })
        .collect();
    // Each old copy comes back on its own Server, so the restores run side by side.
    let restores = join_all(stopped.iter().map(|(spec, old)| {
        let cleanup = &cleanup;
        let blocked = blocked.contains(&old.machine_id);
        async move {
            let (attempt, may_run) = if blocked {
                (None, false)
            } else {
                let restore = restore_old(client, progress, old, spec, shared, cleanup).await;
                (Some(restore.attempt), restore.may_run)
            };
            let why = match &attempt {
                None => Some("its new copy may be serving".to_owned()),
                Some(
                    RestoreAttempt::Restored
                    | RestoreAttempt::NotServing
                    | RestoreAttempt::NewerServing,
                ) => None,
                Some(RestoreAttempt::LeftHeld) => Some("another Deploy holds it".to_owned()),
                Some(RestoreAttempt::Failed { error }) => Some(error.to_string()),
            };
            if let Some(why) = why {
                shared.report.leave_running(
                    progress,
                    old,
                    Left::NotRestored(Box::new(Left::DeployFailed), why),
                );
            }
            (
                old.machine_id,
                matches!(attempt, Some(RestoreAttempt::Restored)),
                may_run,
            )
        }
    }))
    .await;
    let restored = restores.iter().any(|(_, restored, _)| *restored);
    let may_run: BTreeSet<MachineId> = restores
        .iter()
        .filter(|(_, _, may_run)| *may_run)
        .map(|(machine, _, _)| *machine)
        .collect();
    join_all(withdrawn.into_iter().filter_map(|withdrawn| {
        let Withdrawn::Held(copy) = withdrawn else {
            return None;
        };
        let (cleanup, may_run) = (&cleanup, &may_run);
        Some(async move {
            if restored {
                let left = match cleanup::retire(
                    client,
                    &copy,
                    EmptyPolicy::RequireOtherIn,
                    AnonymousVolumes::keep(),
                    cleanup,
                )
                .await
                {
                    Ok(step) => Option::<Left>::from(step),
                    Err(error) => Some(Left::Failed(error)),
                };
                if let Some(left) = left {
                    shared.report.leave_running(progress, &copy, left);
                }
            } else if may_run.contains(&copy.machine_id) {
                // Its old copy may be writing the Volume, so it stays stopped.
                shared.report.leave_running(
                    progress,
                    &copy,
                    Left::NotRestored(
                        Box::new(Left::DeployFailed),
                        "its old copy may be serving".to_owned(),
                    ),
                );
            } else {
                // No old copy came back, so the healthy new copy serves again.
                leave_unstopped(client, progress, &copy, shared, Left::DeployFailed).await;
            }
        })
    }))
    .await;
}

pub(super) enum Withdrawn {
    Gone,
    /// Held by this run and stopped: it can go back In if no old copy does.
    Held(cleanup::Copy),
    /// It may still run on this Machine.
    Running(MachineId),
}

pub(super) async fn replace_stop_first<C: MachineOperations>(
    client: &C,
    row: Row<'_>,
    operation: &ReplacementOperation,
    old: Option<ContainerObservation>,
    run: SlotRun<'_>,
    shared: &Shared<'_>,
    cancellation: &CancellationToken,
) -> Result<Ran, OperationFailure> {
    let Row { progress, index } = row;
    let held_old = match old {
        Some(old) => {
            let was_running = match old.runtime {
                ContainerRuntimeObservation::Created
                | ContainerRuntimeObservation::Exited { .. }
                | ContainerRuntimeObservation::Dead => !shared.plan.routed(&old.identity()),
                ContainerRuntimeObservation::Removing => false,
                ContainerRuntimeObservation::Running { .. }
                | ContainerRuntimeObservation::Paused
                | ContainerRuntimeObservation::Restarting
                | ContainerRuntimeObservation::Unknown { .. } => true,
            };
            let stopped = stop_old_copy(
                client,
                (index, progress),
                &old,
                Some(&run.slot),
                shared,
                cancellation,
            )
            .await?;
            // A copy that was neither serving nor running has nothing to restore.
            (was_running || stopped.rotation != CopyRotation::Pending)
                .then(|| (old.resolved_spec.clone(), stopped))
        }
        None => None,
    };
    let attempt = Attempt {
        client,
        row: Some(row),
        cancellation,
    };
    let starting = progress.step(StepName::Starting, Some(&run.spec.name));
    let started = start(&attempt, run, FailedStart::Retain).await;
    if started.is_ok() {
        starting.done();
    }
    match started {
        Ok(new_copy) => Ok(Ran {
            started: Some(new_copy),
            held_old: held_old.map(Box::new),
        }),
        Err(unstarted) => Err(compensate(
            client,
            row,
            operation,
            held_old,
            shared,
            cancellation,
            unstarted,
        )
        .await),
    }
}

/// An In copy is Held for this run so a failed Service can bring it back; a
/// copy another run holds goes Out, since Held never passes between runs.
/// Returns the copy as it now is, or `None` when it needs no withdrawal.
pub(super) async fn withdraw<C: MachineOperations>(
    client: &C,
    old: &ContainerObservation,
    handoff: Option<&SlotKey>,
    shared: &Shared<'_>,
    cancellation: &CancellationToken,
) -> Option<(cleanup::Copy, Result<cleanup::Rotated, RpcError>)> {
    let mut copy = cleanup::Copy::observed(old);
    let run = shared.plan.run();
    let (step, now) = match &copy.rotation {
        CopyRotation::Pending | CopyRotation::Out => return None,
        _ if !shared.plan.routed(&old.identity()) => return None,
        CopyRotation::In => (
            cleanup::hold(client, &copy, run.clone(), handoff.cloned(), cancellation).await,
            CopyRotation::Held(run.clone()),
        ),
        CopyRotation::Held(held) if held == run => (
            cleanup::hold(client, &copy, run.clone(), handoff.cloned(), cancellation).await,
            copy.rotation.clone(),
        ),
        CopyRotation::Held(_) => (
            cleanup::take_out(client, &copy, EmptyPolicy::RequireOtherIn, cancellation).await,
            CopyRotation::Out,
        ),
    };
    copy.rotation = now;
    Some((copy, step))
}

/// Removes one Container. A copy that is not there is already removed. Otherwise
/// what the removal must reach decides how it goes:
///
/// - A `Rollout` removal takes a copy its Service outlives, such as an old copy a new
///   one replaced or one a scale-down drops. A copy still In goes Out first, and the
///   drain waits for every proxy to confirm.
/// - A `Retire` may leave the Service empty.
///   - For a Service this Deploy keeps, such as an exited pre-deploy hook of one
///     that stays, it is plain cleanup. The Service's other copies are its own,
///     wherever they run, so none is named.
///   - For a Service this Deploy removes, named or pruned, it must take the
///     Service out everywhere. Every proxy keeps the route while the entry
///     Machine's store lists an In or Pending copy on a Machine this Deploy did
///     not observe. So when the store lists such a copy, or could not be read, a
///     live copy that drains goes Out and is removed without waiting for the
///     proxies to confirm. Once the live copy is gone, each copy the store listed
///     is named `LeftRunning`, once per Deploy, for the next full Deploy to prune.
///     A store that could not be read names nothing here. The plan's observation
///     gap names those Machines, and the Deploy ends partial.
///
/// Either way it asks `anonymous_volumes`, what the plan asked of the copy's anonymous
/// Volumes. A removal that fails, is refused, is cancelled or goes unconfirmed names the
/// live copy as left running and no unreached copy, so a retry names them all.
pub(super) async fn remove_container<C: MachineOperations>(
    client: &C,
    index: usize,
    progress: &Progress,
    (machine_id, container_id, purpose, anonymous_volumes): (
        &MachineId,
        &ContainerId,
        RemoveContainerPurpose,
        AnonymousVolumes,
    ),
    shared: &Shared<'_>,
    cancellation: &CancellationToken,
) -> Result<Ran, OperationFailure> {
    let observed = match inspect(client, machine_id, container_id).await {
        Ok(details) => details.container,
        Err(ExecutionError::Machine { error, .. }) if error.code == RpcErrorCode::NotFound => {
            return Ok(Ran::default());
        }
        Err(error) => {
            // Unread, the copy may still be In and serving the old version.
            if let (ExecutionError::Machine { error: cause, .. }, Some(service)) =
                (&error, shared.plan.removed_by(index))
            {
                let copy = cleanup::Copy {
                    machine_id: *machine_id,
                    service,
                    container_id: *container_id,
                    rotation: CopyRotation::In,
                };
                shared
                    .report
                    .leave_running(progress, &copy, Left::Failed(cause.clone()));
            }
            return Err(error.into());
        }
    };
    let running = crate::deploy::is_active_runtime(&observed.runtime);
    let copy = cleanup::Copy::observed(&observed);
    // A copy a proxy still routes stays: its step stays open with it.
    let stopping = progress.step(StepName::StoppingOld, Some(&copy.service.name));
    let gapped = copy
        .drains()
        .then(|| shared.gapped.get(&copy.service))
        .flatten();
    if let Some(gapped) = &gapped
        && let Some(routing) =
            gaps_still_routing(client, &copy, gapped.machines.iter().copied()).await
    {
        shared
            .report
            .leave_running(progress, &copy, Left::NotConfirmed(routing));
        return Ok(Ran::default());
    }
    // A copy an earlier gapped Deploy left may still be routed by a gap Server's
    // proxy, which never acks its drain (#3676).
    if copy.drains()
        && matches!(purpose, RemoveContainerPurpose::Rollout)
        && let Some(gaps) =
            gaps_still_routing(client, &copy, shared.plan.gaps().iter().copied()).await
    {
        shared
            .report
            .leave_running(progress, &copy, Left::NotConfirmed(gaps));
        return Ok(Ran::default());
    }
    let empty = EmptyPolicy::from(purpose);
    let unreached = shared
        .gens
        .unreached(client, &copy.service, cancellation)
        .await?;
    let retired = if copy.drains() && unreached.may_keep_route() {
        cleanup::retire_unconfirmed(client, &copy, empty, anonymous_volumes).await
    } else if empty == EmptyPolicy::RequireOtherIn
        && copy.rotation == CopyRotation::In
        && let Some(listed) = shared.listed.get(&copy.service)
    {
        match cleanup::retire_listed(client, &copy, &listed, anonymous_volumes, cancellation).await
        {
            Ok(retired) => retired,
            Err(cleanup::NotListed::Failure(failure)) => {
                let (left, error) = shared
                    .report
                    .failed(failure, MachineAction::RemoveContainer);
                shared
                    .report
                    .unfinished_removal(progress, &copy, running, left);
                return Err(error.into());
            }
            Err(cleanup::NotListed::Error(error)) => {
                shared.report.unfinished_removal(
                    progress,
                    &copy,
                    running,
                    Left::Failed(error.clone()),
                );
                return Err(machine_error(MachineAction::RemoveContainer, error).into());
            }
        }
    } else {
        cleanup::retire(client, &copy, empty, anonymous_volumes, cancellation).await
    };
    match retired.map(cleanup::Rotated::failure) {
        Ok(Ok(())) => {
            stopping.done();
            shared.report.leave_unreached(progress, unreached.copies());
            Ok(Ran::default())
        }
        // The run already ends with its Service's publish gapped, and no In copy
        // the gap proxy routes is acked by every proxy: the owner keeps this one In
        // for the next Deploy.
        Ok(Err(RotationFailure::Refused(refusal)))
            if gapped.is_some() && refusal.reason == ContainerRefusalReason::LastIn =>
        {
            shared
                .report
                .leave_running(progress, &copy, Left::Refused(refusal));
            Ok(Ran::default())
        }
        Ok(Err(failure)) => {
            let (left, error) = shared
                .report
                .failed(failure, MachineAction::RemoveContainer);
            shared
                .report
                .unfinished_removal(progress, &copy, running, left);
            Err(error.into())
        }
        Err(error) => {
            shared
                .report
                .unfinished_removal(progress, &copy, running, Left::Failed(error.clone()));
            Err(machine_error(MachineAction::RemoveContainer, error).into())
        }
    }
}

pub(super) async fn stop_old_copy<C: MachineOperations>(
    client: &C,
    (index, progress): (usize, &Progress),
    old: &ContainerObservation,
    handoff: Option<&SlotKey>,
    shared: &Shared<'_>,
    cancellation: &CancellationToken,
) -> Result<cleanup::Copy, ExecutionError> {
    let stopping = progress.step(StepName::StoppingOld, Some(&old.resolved_spec.name));
    let stopped = stop_old_copy_now(
        client,
        (index, progress),
        old,
        handoff,
        shared,
        cancellation,
    )
    .await;
    if stopped.is_ok() {
        stopping.done();
    }
    stopped
}

async fn stop_old_copy_now<C: MachineOperations>(
    client: &C,
    (index, progress): (usize, &Progress),
    old: &ContainerObservation,
    handoff: Option<&SlotKey>,
    shared: &Shared<'_>,
    cancellation: &CancellationToken,
) -> Result<cleanup::Copy, ExecutionError> {
    match shared.stop_first.claim(index) {
        Claim::Withdrawn(copy) => {
            return stop_held(client, index, progress, shared, copy).await;
        }
        Claim::Restored => return Err(ExecutionError::Cancelled),
        Claim::Own => {}
    }
    let mut copy = cleanup::Copy::observed(old);
    if let Some((withdrawn, step)) = withdraw(client, old, handoff, shared, cancellation).await {
        let now = withdrawn.rotation;
        progress.set_running(
            index,
            OperationPhase::WaitingForSwitch {
                container_id: copy.container_id,
            },
        );
        let (left, error) = match step.map(cleanup::Rotated::failure) {
            Ok(Ok(())) => {
                copy.rotation = now;
                return stop_held(client, index, progress, shared, copy).await;
            }
            // Answered before the Machine acted, so there is nothing to put back.
            Ok(Err(RotationFailure::Refused(refusal))) => {
                return Err(machine_error(
                    MachineAction::StopContainer,
                    refusal.into_error(),
                ));
            }
            Ok(Err(failure)) => shared.report.failed(failure, MachineAction::StopContainer),
            // The ask may have landed, so the copy is restored as if Held.
            Err(error) => (
                Left::Failed(error.clone()),
                machine_error(MachineAction::StopContainer, error),
            ),
        };
        copy.rotation = now;
        leave_unstopped(client, progress, &copy, shared, left).await;
        return Err(error);
    }
    stop_withdrawn(client, index, progress, &copy, shared.plan.run()).await?;
    Ok(copy)
}

pub(super) async fn stop_held<C: MachineOperations>(
    client: &C,
    index: usize,
    progress: &Progress,
    shared: &Shared<'_>,
    copy: cleanup::Copy,
) -> Result<cleanup::Copy, ExecutionError> {
    match stop_withdrawn(client, index, progress, &copy, shared.plan.run()).await {
        Ok(()) => Ok(copy),
        Err(error) => {
            let left = left_by(error.clone());
            leave_unstopped(client, progress, &copy, shared, left).await;
            Err(error)
        }
    }
}

pub(super) async fn stop_withdrawn<C: MachineOperations>(
    client: &C,
    index: usize,
    progress: &Progress,
    copy: &cleanup::Copy,
    run: &DeploymentLogId,
) -> Result<(), ExecutionError> {
    progress.set_running(index, OperationPhase::StoppingContainer);
    Row { progress, index }
        .showing(stop(
            client,
            &copy.machine_id,
            &copy.container_id,
            Drain::DEFAULT,
            None,
            Some(run),
        ))
        .await
}

/// A copy this run Held goes back In, so a Service it was serving keeps serving.
pub(super) async fn leave_unstopped<C: MachineOperations>(
    client: &C,
    progress: &Progress,
    copy: &cleanup::Copy,
    shared: &Shared<'_>,
    left: Left,
) {
    if copy.rotation != CopyRotation::Held(shared.plan.run().clone()) {
        shared.report.leave_running(progress, copy, left);
        return;
    }
    let run = shared.plan.run();
    let not_restored = match cleanup::bring_in(client, copy, Some(run.clone()), Some(run)).await {
        Ok(brought) => match brought.not_in() {
            Ok(()) => None,
            Err(NotIn::Health(_)) => Some("it failed health".to_owned()),
            Err(NotIn::OlderThanIn(_)) => {
                return retire_older(client, progress, copy, shared).await;
            }
            Err(NotIn::Refused(refusal)) => Some(refusal.message),
        },
        Err(error) => Some(error.message),
    };
    match not_restored {
        None => shared.report.leave_running(progress, copy, left),
        Some(why) => {
            shared
                .report
                .leave_running(progress, copy, Left::NotRestored(Box::new(left), why))
        }
    }
}

pub(super) async fn retire_older<C: MachineOperations>(
    client: &C,
    progress: &Progress,
    copy: &cleanup::Copy,
    shared: &Shared<'_>,
) {
    // The newer copy may serve from another Server, so nothing is known to take this
    // copy's slot.
    let retired = cleanup::retire(
        client,
        copy,
        EmptyPolicy::RequireOtherIn,
        AnonymousVolumes::keep(),
        &CancellationToken::new(),
    )
    .await;
    if let Some(left) = left_unless_done(retired) {
        shared
            .report
            .leave_running(progress, copy, Left::OlderNotRemoved(Box::new(left)));
    }
}

pub(super) async fn compensate<C: MachineOperations>(
    client: &C,
    row: Row<'_>,
    operation: &ReplacementOperation,
    held_old: Option<(ResolvedServiceSpec, cleanup::Copy)>,
    shared: &Shared<'_>,
    cancellation: &CancellationToken,
    unstarted: Unstarted,
) -> OperationFailure {
    // A copy the start adopted may predate this run, so it stays.
    let new_container = unstarted.unhealthy().and_then(NewCopy::made);
    if held_old.is_none() && new_container.is_none() {
        return unstarted.into();
    }
    let error = unstarted.error;
    let Row { progress, .. } = row;
    row.running(OperationPhase::Compensating);
    let stop_new_container = match new_container {
        Some(container_id) => Some(StopAttempt::from(
            remove_by_id(client, &operation.machine_id, &container_id, Drain::NONE).await,
        )),
        None => None,
    };
    let compensation = match held_old {
        Some((spec, old)) => ReplacementCompensation::OldStopped {
            stop_new_container,
            restore_old_container: restore_old(client, progress, &old, &spec, shared, cancellation)
                .await
                .attempt,
        },
        None => match stop_new_container {
            Some(stop_new_container) => {
                ReplacementCompensation::OldUntouched { stop_new_container }
            }
            None => return error.into(),
        },
    };
    OperationFailure::Replacement {
        error,
        compensation: Box::new(compensation),
    }
}

/// A restore that failed may still have started the old copy: `may_run`
/// stays true unless the Machine refused it. An error, even one the Machine
/// answered, can come after the copy already runs.
pub(super) struct Restore {
    pub(super) attempt: RestoreAttempt<ExecutionError>,
    pub(super) may_run: bool,
}

pub(super) async fn restore_old<C: MachineOperations>(
    client: &C,
    progress: &Progress,
    old: &cleanup::Copy,
    spec: &ResolvedServiceSpec,
    shared: &Shared<'_>,
    cancellation: &CancellationToken,
) -> Restore {
    let ended = |attempt, may_run| Restore { attempt, may_run };
    let failed = |error| RestoreAttempt::Failed { error };
    match &old.rotation {
        CopyRotation::Out => return ended(RestoreAttempt::NotServing, false),
        CopyRotation::Pending => {
            let want = ContainerWant::Running {
                container: RunTarget::Existing(ContainerLocator::Id(old.container_id)),
                rotation: RunRotation::Pending,
                run: Some(shared.plan.run().clone()),
            };
            return match client.ensure_container(&old.machine_id, want).await {
                Ok(_) => ended(RestoreAttempt::Restored, true),
                Err(error) => ended(
                    failed(machine_error(MachineAction::StartContainer, error)),
                    true,
                ),
            };
        }
        CopyRotation::In | CopyRotation::Held(_) => {}
    }
    let run = shared.plan.run();
    match cleanup::bring_in(client, old, Some(run.clone()), Some(run))
        .await
        .map(cleanup::BroughtIn::not_in)
    {
        Ok(Ok(())) => {}
        Ok(Err(NotIn::Health(health))) => {
            return ended(failed(health_error(old.container_id, health, spec)), true);
        }
        Ok(Err(NotIn::Refused(refusal)))
            if refusal.reason == ployz_core::ContainerRefusalReason::HeldByOtherRun =>
        {
            return ended(RestoreAttempt::LeftHeld, false);
        }
        Ok(Err(NotIn::OlderThanIn(_))) => {
            retire_older(client, progress, old, shared).await;
            return ended(RestoreAttempt::NewerServing, false);
        }
        Ok(Err(NotIn::Refused(refusal))) => {
            return ended(
                failed(machine_error(
                    MachineAction::StartContainer,
                    refusal.into_error(),
                )),
                false,
            );
        }
        Err(error) => {
            return ended(
                failed(machine_error(MachineAction::StartContainer, error)),
                true,
            );
        }
    }
    let copies = BTreeSet::from([old.container_id]);
    let attempt = match cleanup::wait_listed(
        client,
        &old.machine_id,
        &old.service,
        &copies,
        cancellation,
        |_| {},
    )
    .await
    {
        Ok(wait) => match wait.failure() {
            Ok(()) => RestoreAttempt::Restored,
            Err(failure) => failed(shared.report.failed(failure, MachineAction::ReadRoutes).1),
        },
        Err(error) => failed(machine_error(MachineAction::ReadRoutes, error)),
    };
    ended(attempt, true)
}

/// The stop-first steps of one Deploy, each withdrawing its old copies together
/// before any of its tasks creates a copy.
pub(super) struct StopFirstSteps<'a>(Vec<StopFirstStep<'a>>);

struct StopFirstStep<'a> {
    tasks: Vec<(usize, &'a ReplacementOperation)>,
    ready: tokio::sync::OnceCell<Inspected>,
}

struct Inspected {
    old: BTreeMap<usize, Result<Option<ContainerObservation>, ExecutionError>>,
    /// A withdrawal that failed, so no task of the step creates a copy.
    failed: Option<ExecutionError>,
    withdrawn: std::sync::Mutex<BTreeMap<usize, StepCopy>>,
}

/// An old copy the step withdrew before any of its tasks created a copy:
/// a new copy left Pending would keep every proxy routing the copies not
/// yet withdrawn.
enum StepCopy {
    Unclaimed(cleanup::Copy),
    /// The Service failed before the task claimed it, so it was brought back.
    Restored,
}

pub(super) enum Claim {
    Withdrawn(cleanup::Copy),
    Restored,
    /// Not withdrawn for a step: the task withdraws it itself.
    Own,
}

impl<'a> StopFirstSteps<'a> {
    pub(super) fn new(operations: &'a [DeployOperation], groups: &[ServiceGroup]) -> Self {
        let steps = groups
            .iter()
            .flat_map(|group| &group.steps)
            .map(|step| {
                step.tasks()
                    .iter()
                    .copied()
                    .filter_map(|index| {
                        let DeployOperation::ReplaceContainer(replacement) =
                            operation_at(operations, index)
                        else {
                            return None;
                        };
                        replacement
                            .spec
                            .update
                            .order
                            .stops_first()
                            .then_some((index, replacement))
                    })
                    .collect::<Vec<_>>()
            })
            .filter(|tasks| !tasks.is_empty())
            .map(|tasks| StopFirstStep {
                tasks,
                ready: tokio::sync::OnceCell::new(),
            })
            .collect();
        Self(steps)
    }

    fn step_of(&self, index: usize) -> Option<&StopFirstStep<'a>> {
        self.0
            .iter()
            .find(|step| step.tasks.iter().any(|(task, _)| *task == index))
    }

    /// The old copy of stop-first task `index`, once its step withdrew every old copy.
    pub(super) async fn inspect<C: MachineOperations>(
        &self,
        client: &C,
        (progress, slots): (&Progress, &Slots<'_>),
        shared: &Shared<'_>,
        index: usize,
        cancellation: &CancellationToken,
    ) -> Result<Option<ContainerObservation>, ExecutionError> {
        let step = self
            .step_of(index)
            .expect("stop-first tasks belong to a step");
        let inspected = step
            .ready
            .get_or_init(|| async {
                let mut old = BTreeMap::new();
                let mut handoffs = BTreeMap::new();
                for (task, operation) in &step.tasks {
                    handoffs.insert(
                        *task,
                        slots.slot(
                            ContainerKind::ServiceContainer,
                            &operation.spec,
                            *task,
                            Some(operation.old_container_id),
                        ),
                    );
                    old.insert(
                        *task,
                        inspect_old(client, &operation.machine_id, &operation.old_container_id)
                            .await,
                    );
                }
                let old = restore_handed_off(client, progress, shared, &step.tasks, old).await;
                withdraw_step(client, progress, shared, old, &handoffs, cancellation).await
            })
            .await;
        if let Some(error) = &inspected.failed {
            return Err(error.clone());
        }
        inspected
            .old
            .get(&index)
            .cloned()
            .expect("every task of the step was inspected")
    }

    pub(super) fn claim(&self, index: usize) -> Claim {
        let Some(inspected) = self.step_of(index).and_then(|step| step.ready.get()) else {
            return Claim::Own;
        };
        let mut withdrawn = inspected.withdrawn.lock().expect("withdrawn copies lock");
        match withdrawn.remove(&index) {
            Some(StepCopy::Unclaimed(copy)) => Claim::Withdrawn(copy),
            Some(StepCopy::Restored) => {
                withdrawn.insert(index, StepCopy::Restored);
                Claim::Restored
            }
            None => Claim::Own,
        }
    }

    /// Bring back each old copy a failed group's steps withdrew that no task claimed.
    pub(super) async fn restore_unclaimed<C: MachineOperations>(
        &self,
        client: &C,
        progress: &Progress,
        shared: &Shared<'_>,
        in_group: impl Fn(usize) -> bool,
    ) {
        let mut unclaimed = Vec::new();
        for step in &self.0 {
            let Some(inspected) = step.ready.get() else {
                continue;
            };
            let mut withdrawn = inspected.withdrawn.lock().expect("withdrawn copies lock");
            for (task, entry) in withdrawn.iter_mut() {
                if !in_group(*task) {
                    continue;
                }
                if let StepCopy::Unclaimed(copy) = std::mem::replace(entry, StepCopy::Restored) {
                    unclaimed.push(copy);
                }
            }
        }
        join_all(
            unclaimed
                .iter()
                .map(|copy| leave_unstopped(client, progress, copy, shared, Left::Interrupted)),
        )
        .await;
    }
}

async fn inspect_old<C: MachineOperations>(
    client: &C,
    machine_id: &MachineId,
    container_id: &ContainerId,
) -> Result<Option<ContainerObservation>, ExecutionError> {
    match inspect(client, machine_id, container_id).await {
        Ok(details) => Ok(Some(details.container)),
        Err(ExecutionError::Machine { error, .. }) if error.code == RpcErrorCode::NotFound => {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

type Place = (MachineId, QualifiedService);
type OldCopies = BTreeMap<usize, Result<Option<ContainerObservation>, ExecutionError>>;

/// The runs other than this one that stopped a copy to replace it where this run makes
/// copies, and those stopped copies the plan removes.
struct StepHandoffs {
    runs: BTreeSet<(Place, DeploymentLogId)>,
    stopped: Vec<ContainerObservation>,
}

async fn restore_handed_off<C: MachineOperations>(
    client: &C,
    progress: &Progress,
    shared: &Shared<'_>,
    tasks: &[(usize, &ReplacementOperation)],
    mut old: OldCopies,
) -> OldCopies {
    let places = tasks
        .iter()
        .map(|(_, operation)| place(shared, operation))
        .collect();
    let seen = old
        .values()
        .filter_map(|observed| observed.as_ref().ok()?.clone())
        .collect();
    let handoffs = handoffs_at(client, shared, &places, seen).await;
    if handoffs.runs.is_empty() {
        return old;
    }
    restore(client, progress, shared, &handoffs).await;
    let reread = reread(client, shared, tasks, &handoffs, &old).await;
    old.extend(reread);
    old
}

/// Before a stop-first create where the plan removes a copy another run stopped to
/// replace, Restore that run here, so it can't act here again. Returns the copy the
/// Restore brought back, which the create must stop first.
pub(super) async fn restore_before_create<C: MachineOperations>(
    client: &C,
    progress: &Progress,
    shared: &Shared<'_>,
    machine_id: MachineId,
    spec: &ResolvedServiceSpec,
) -> Result<Option<ContainerObservation>, ExecutionError> {
    if !spec.update.order.stops_first() {
        return Ok(None);
    }
    let places = BTreeSet::from([(machine_id, shared.plan.service(&spec.name))]);
    let handoffs = handoffs_at(client, shared, &places, Vec::new()).await;
    if handoffs.runs.is_empty() {
        return Ok(None);
    }
    restore(client, progress, shared, &handoffs).await;
    for stopped in &handoffs.stopped {
        if let Some(now) = inspect_old(client, &stopped.machine_id, &stopped.container_id).await?
            && now.runtime.is_running()
        {
            return Ok(Some(now));
        }
    }
    Ok(None)
}

fn place(shared: &Shared<'_>, operation: &ReplacementOperation) -> Place {
    (
        operation.machine_id,
        shared.plan.service(&operation.spec.name),
    )
}

async fn handoffs_at<C: MachineOperations>(
    client: &C,
    shared: &Shared<'_>,
    places: &BTreeSet<Place>,
    mut seen: Vec<ContainerObservation>,
) -> StepHandoffs {
    let removed = shared
        .plan
        .removals
        .iter()
        .filter_map(|(index, service)| {
            let DeployOperation::RemoveContainer {
                machine_id,
                container_id,
                ..
            } = operation_at(shared.plan.operations, *index)
            else {
                return None;
            };
            places
                .contains(&(*machine_id, shared.plan.service(service)))
                .then_some((*machine_id, *container_id))
        })
        .collect::<Vec<_>>();
    for (machine_id, container_id) in &removed {
        if seen.iter().any(|copy| copy.container_id == *container_id) {
            continue;
        }
        if let Ok(Some(copy)) = inspect_old(client, machine_id, container_id).await {
            seen.push(copy);
        }
    }
    let stopped = seen
        .into_iter()
        .filter(|copy| {
            copy.handed_off
                .as_ref()
                .is_some_and(|run| run != shared.plan.run())
                && places.contains(&(copy.machine_id, copy.identity()))
        })
        .collect::<Vec<_>>();
    let runs = stopped
        .iter()
        .filter_map(|copy| Some(((copy.machine_id, copy.identity()), copy.handed_off.clone()?)))
        .collect();
    let stopped = stopped
        .into_iter()
        .filter(|copy| removed.iter().any(|(_, id)| *id == copy.container_id))
        .collect();
    StepHandoffs { runs, stopped }
}

/// Restore each run, warning for each Restore, or copy in one, that did not bring the
/// old version back.
async fn restore<C: MachineOperations>(
    client: &C,
    progress: &Progress,
    shared: &Shared<'_>,
    handoffs: &StepHandoffs,
) {
    let answers = join_all(handoffs.runs.iter().map(|((machine_id, service), run)| {
        client.restore_and_fence_handoff(machine_id, run, service)
    }))
    .await;
    for (((machine_id, service), _), answer) in handoffs.runs.iter().zip(answers) {
        let failed = match answer {
            Ok(answer) => answer
                .copies
                .into_iter()
                .filter_map(|copy| match copy.outcome {
                    HandoffOutcome::Failed { message, .. } => Some(NotBack::Step(message)),
                    HandoffOutcome::Restored
                    | HandoffOutcome::KeptReplacement { .. }
                    | HandoffOutcome::Released => None,
                })
                .collect(),
            Err(error) => vec![NotBack::Call(error)],
        };
        for why in failed {
            shared
                .report
                .not_brought_back(progress, service, *machine_id, why);
        }
    }
}

/// Each task's old copy, read again where a Restore ran. A task whose planned old copy
/// is gone since takes the stopped copy that one was made to replace, whether or not the
/// Restore's answer arrived.
async fn reread<C: MachineOperations>(
    client: &C,
    shared: &Shared<'_>,
    tasks: &[(usize, &ReplacementOperation)],
    handoffs: &StepHandoffs,
    old: &OldCopies,
) -> OldCopies {
    let mut reread = OldCopies::new();
    for (index, operation) in tasks {
        let at = place(shared, operation);
        if !handoffs.runs.iter().any(|(restored, _)| *restored == at) {
            continue;
        }
        let planned = operation.old_container_id;
        let was_there = matches!(old.get(index), Some(Ok(Some(_))));
        let mut now = inspect_old(client, &operation.machine_id, &planned).await;
        if was_there
            && matches!(now, Ok(None))
            && let Some(stopped) = handoffs
                .stopped
                .iter()
                .find(|copy| copy.replaced_by == Some(planned))
        {
            now = inspect_old(client, &stopped.machine_id, &stopped.container_id).await;
        }
        reread.insert(*index, now);
    }
    reread
}

/// Withdraw every old copy of a stop-first step together. If one is not
/// withdrawn, bring back each one this run Held, before any copy starts.
async fn withdraw_step<C: MachineOperations>(
    client: &C,
    progress: &Progress,
    shared: &Shared<'_>,
    mut old: BTreeMap<usize, Result<Option<ContainerObservation>, ExecutionError>>,
    handoffs: &BTreeMap<usize, SlotKey>,
    cancellation: &CancellationToken,
) -> Inspected {
    // A dead run's Pending copies were never routed, so when the step
    // withdraws a routed copy, they go first with no proxy wait.
    let withdraws = old
        .values()
        .filter_map(|observed| observed.as_ref().ok()?.as_ref())
        .any(|observed| {
            shared.plan.routed(&observed.identity())
                && matches!(
                    observed.rotation(),
                    CopyRotation::In | CopyRotation::Held(_)
                )
        });
    let pending = join_all(
        old.iter()
            .filter(|_| withdraws)
            .filter_map(|(task, observed)| Some((*task, observed.as_ref().ok()?.as_ref()?)))
            .filter(|(_, observed)| {
                *observed.rotation() == CopyRotation::Pending
                    && shared.plan.routed(&observed.identity())
            })
            .map(|(task, observed)| async move {
                let copy = cleanup::Copy::observed(observed);
                let removed = cleanup::remove(client, &copy, AnonymousVolumes::keep()).await;
                (task, removed)
            }),
    )
    .await;
    for (task, removed) in pending {
        let error = match removed {
            Ok(cleanup::Removal::Removed) => {
                old.insert(task, Ok(None));
                continue;
            }
            Ok(cleanup::Removal::Refused(refusal)) => {
                machine_error(MachineAction::RemoveContainer, refusal.into_error())
            }
            Err(error) => machine_error(MachineAction::RemoveContainer, error),
        };
        return Inspected {
            old,
            failed: Some(error),
            withdrawn: std::sync::Mutex::new(BTreeMap::new()),
        };
    }
    let withdrawals = join_all(old.iter().filter_map(|(task, observed)| {
        let observed = observed.as_ref().ok()?.as_ref()?;
        Some(async move {
            let (copy, step) =
                withdraw(client, observed, handoffs.get(task), shared, cancellation).await?;
            Some((*task, observed, copy, step))
        })
    }))
    .await;
    let mut failed = None;
    let mut withdrawn = Vec::new();
    for (task, observed, mut copy, step) in withdrawals.into_iter().flatten() {
        let (left, error) = match step.map(cleanup::Rotated::failure) {
            Ok(Ok(())) => (None, None),
            Ok(Err(failure)) => {
                // A refusal came before the Machine acted, so the copy is as observed.
                if matches!(failure, RotationFailure::Refused(_)) {
                    copy.rotation = observed.rotation().clone();
                }
                let (left, error) = shared.report.failed(failure, MachineAction::StopContainer);
                (Some(left), Some(error))
            }
            Err(error) => (
                Some(Left::Failed(error.clone())),
                Some(machine_error(MachineAction::StopContainer, error)),
            ),
        };
        if let Some(error) = error {
            failed.get_or_insert(error);
        }
        withdrawn.push((task, copy, left));
    }
    if failed.is_some() {
        join_all(withdrawn.iter().map(|(_, copy, left)| {
            let left = left.clone().unwrap_or(Left::Interrupted);
            leave_unstopped(client, progress, copy, shared, left)
        }))
        .await;
        withdrawn.clear();
    }
    let withdrawn = withdrawn
        .into_iter()
        .map(|(task, copy, _)| (task, StepCopy::Unclaimed(copy)))
        .collect();
    Inspected {
        old,
        failed,
        withdrawn: std::sync::Mutex::new(withdrawn),
    }
}
