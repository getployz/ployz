use super::start::{Attempt, FailedStart, Row, SlotRun, start};
use super::{PlanFacts, inspect, machine_error, remove_by_id};
use crate::deploy::machine_calls::MachineOperations;
use ployz_core::{
    AnswerWhen, Claim, ContainerId, ContainerLocator, ContainerRuntimeObservation, ContainerWant,
    Drain, ExecutionError, Gen, HEALTH_POLL_INTERVAL, HookFailure, HookNotRun, HookTaken,
    MachineAction, MachineId, OperationPhase, QualifiedService, ResolvedServiceSpec, RpcErrorCode,
    SlotKey, StopOptions, TakeHookRequest,
};
use ployz_decide::hook_take::{self, Clear, Unsupported};
use std::time::Duration;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

const DEFAULT_HOOK_TIMEOUT: Duration = Duration::from_secs(5 * 60);

#[derive(Clone, Copy)]
pub(super) enum HookInterruption {
    Cancelled,
    TimedOut,
}

pub(super) async fn run_hook<C: MachineOperations>(
    client: &C,
    row: Row<'_>,
    (machine_id, slot): (&MachineId, SlotKey),
    (spec, plan): (&ResolvedServiceSpec, &PlanFacts<'_>),
    old_hook_containers: &[(MachineId, ContainerId)],
    cancellation: &CancellationToken,
) -> Result<(), ExecutionError> {
    row.running(OperationPhase::RemovingContainer);
    clear_hooks(client, spec, plan, old_hook_containers).await?;
    let run = plan.run;

    let attempt = Attempt {
        client,
        row: Some(row),
        cancellation,
    };
    let run = SlotRun {
        machine_id,
        slot,
        spec,
        deploy: Some(run),
        r#gen: Gen::FIRST,
        answer: AnswerWhen::Started,
        replaces: None,
    };
    let container_id = start(&attempt, run, FailedStart::Discard)
        .await
        .map_err(|unstarted| unstarted.error)?
        .container_id;

    let timeout = spec
        .pre_deploy
        .as_ref()
        .and_then(|hook| hook.timeout_millis)
        .map_or(DEFAULT_HOOK_TIMEOUT, Duration::from_millis);
    let started = Instant::now();
    let deadline = started + timeout;
    let deadline_ms = u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX);
    loop {
        row.running(OperationPhase::WaitingForHook {
            container_id,
            elapsed_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            deadline_ms,
        });
        let observed = tokio::select! {
            biased;
            () = cancellation.cancelled() => {
                return Err(interrupt_hook(
                    client,
                    machine_id,
                    &container_id,
                    HookInterruption::Cancelled,
                ).await);
            }
            () = tokio::time::sleep_until(deadline) => {
                return Err(interrupt_hook(
                    client,
                    machine_id,
                    &container_id,
                    HookInterruption::TimedOut,
                ).await);
            }
            observed = inspect(client, machine_id, &container_id) => observed?.container,
        };
        match observed.runtime {
            ContainerRuntimeObservation::Exited { code: 0 } => return Ok(()),
            ContainerRuntimeObservation::Exited { code } => {
                return Err(ExecutionError::Hook {
                    container_id,
                    failure: HookFailure::Exit { code },
                });
            }
            ContainerRuntimeObservation::Created
            | ContainerRuntimeObservation::Running { .. }
            | ContainerRuntimeObservation::Paused
            | ContainerRuntimeObservation::Restarting
            | ContainerRuntimeObservation::Removing
            | ContainerRuntimeObservation::Dead
            | ContainerRuntimeObservation::Unknown { .. } => {}
        }
        let wake = std::cmp::min(Instant::now() + HEALTH_POLL_INTERVAL, deadline);
        tokio::select! {
            biased;
            () = cancellation.cancelled() => {
                return Err(interrupt_hook(
                    client,
                    machine_id,
                    &container_id,
                    HookInterruption::Cancelled,
                ).await);
            }
            () = tokio::time::sleep_until(deadline) => {
                return Err(interrupt_hook(
                    client,
                    machine_id,
                    &container_id,
                    HookInterruption::TimedOut,
                ).await);
            }
            () = tokio::time::sleep_until(wake) => {}
        }
    }
}

/// Clear the hooks the plan saw before this run's own starts: take the last one from its
/// Machine when the plan saw only that one, ended, on a Machine that may know the take, and
/// otherwise remove each.
async fn clear_hooks<C: MachineOperations>(
    client: &C,
    spec: &ResolvedServiceSpec,
    plan: &PlanFacts<'_>,
    old_hook_containers: &[(MachineId, ContainerId)],
) -> Result<(), ExecutionError> {
    let last = match old_hook_containers {
        [(holder, hook)] => plan
            .facts
            .ended_hooks
            .get(hook)
            .map(|held| (holder, hook, held)),
        _ => None,
    };
    let clear = hook_take::clear(
        last.is_some(),
        last.map_or(Claim::Lacks, |(_, _, (claim, _))| *claim),
    );
    let (Clear::Take, Some((holder, hook, (claim, name)))) = (clear, last) else {
        for (old_machine_id, old_container_id) in old_hook_containers {
            remove_by_id(client, old_machine_id, old_container_id, Drain::NONE).await?;
        }
        return Ok(());
    };
    let service = QualifiedService::new(plan.namespace.clone(), spec.name.clone());
    let taken = client
        .take_hook(
            holder,
            TakeHookRequest {
                hook: *hook,
                service: service.clone(),
                run: plan.run.clone(),
            },
        )
        .await;
    let reason = match taken {
        Ok(HookTaken::Taken) => return Ok(()),
        Ok(HookTaken::Superseded { by }) => HookNotRun::Superseded { by },
        Err(error) if error.code == RpcErrorCode::Unsupported => {
            match hook_take::unsupported(*claim) {
                Unsupported::Remove => {
                    return remove_by_id(client, holder, hook, Drain::NONE).await;
                }
                Unsupported::Refuse => HookNotRun::Unconfirmed {
                    machine: name.clone(),
                },
            }
        }
        Err(error) => return Err(machine_error(MachineAction::RemoveContainer, error)),
    };
    Err(ExecutionError::HookNotRun { service, reason })
}

pub(super) async fn interrupt_hook<C: MachineOperations>(
    client: &C,
    machine_id: &MachineId,
    container_id: &ContainerId,
    interruption: HookInterruption,
) -> ExecutionError {
    let stop_error = client
        .ensure_container(
            machine_id,
            ContainerWant::Stopped {
                container: ContainerLocator::Id(*container_id),
                drain: Drain::NONE,
                stop: StopOptions {
                    signal: None,
                    grace_period_seconds: Some(0),
                },
            },
        )
        .await
        .err();
    let failure = match interruption {
        HookInterruption::Cancelled => HookFailure::Cancelled { stop_error },
        HookInterruption::TimedOut => HookFailure::TimedOut { stop_error },
    };
    ExecutionError::Hook {
        container_id: *container_id,
        failure,
    }
}
