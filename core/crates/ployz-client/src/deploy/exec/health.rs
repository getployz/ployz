use ployz_core::{
    ContainerId, CopyRotation, DependencyHealthFailure, ExecutionError, HEALTH_POLL_INTERVAL,
    HEALTHCHECK_RUNTIME_GRACE, HealthExpectation, HealthPoll, MachineId, OperationPhase,
    QualifiedService, ServiceName, Unconfigured, classify_health, health_deadline_for,
    monitor_deadline, observed_health,
};
use std::collections::{BTreeMap, BTreeSet};

use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::Progress;
use crate::deploy::machine_calls::CopyLifecycle;

#[derive(Default)]
pub(super) struct Started(
    std::sync::Mutex<BTreeMap<ServiceName, BTreeMap<ContainerId, MachineId>>>,
);

impl Started {
    pub(super) fn record(&self, service: &ServiceName, copy: ContainerId, machine: MachineId) {
        self.0
            .lock()
            .expect("started copies lock")
            .entry(service.clone())
            .or_default()
            .insert(copy, machine);
    }

    pub(super) fn of(&self, service: &ServiceName) -> BTreeMap<ContainerId, MachineId> {
        self.0
            .lock()
            .expect("started copies lock")
            .get(service)
            .cloned()
            .unwrap_or_default()
    }
}

pub(super) enum Expected {
    Started(BTreeMap<ContainerId, MachineId>),
    Kept(BTreeMap<ContainerId, MachineId>),
    Unseen(BTreeSet<MachineId>),
    Anywhere,
}

pub(super) async fn wait_healthy<C: CopyLifecycle>(
    client: &C,
    index: usize,
    progress: &Progress,
    dependency: &QualifiedService,
    expected: &Expected,
    cancellation: &CancellationToken,
) -> Result<(), ExecutionError> {
    let started = Instant::now();
    let mut reported = BTreeSet::new();
    loop {
        if cancellation.is_cancelled() {
            return Err(dependency_health_error(
                dependency,
                DependencyHealthFailure::Cancelled,
            ));
        }
        let listed = match expected {
            Expected::Started(copies) | Expected::Kept(copies) => {
                let owners = copies.values().copied().collect();
                client.listed_copies_on(&owners, dependency).await
            }
            Expected::Unseen(machines) => client.listed_copies_on(machines, dependency).await,
            Expected::Anywhere => client.listed_copies(dependency).await,
        }
        .map_err(|error| {
            dependency_health_error(dependency, DependencyHealthFailure::Observation { error })
        })?;
        let silent = listed
            .unanswered
            .iter()
            .map(|silent| silent.failure.machine_id)
            .collect::<BTreeSet<_>>();
        for silent in listed.unanswered {
            if reported.insert(silent.failure.machine_id) {
                silent.warn(progress);
            }
        }
        let mut containers = Vec::new();
        match expected {
            Expected::Started(copies) | Expected::Kept(copies) => {
                for (container_id, machine_id) in copies {
                    if silent.contains(machine_id) || listed.omitted.contains(machine_id) {
                        continue;
                    }
                    let Some(copy) = listed.copies.iter().find(|copy| {
                        copy.container_id == *container_id
                            && match copy.rotation() {
                                CopyRotation::In => true,
                                CopyRotation::Pending => matches!(expected, Expected::Started(_)),
                                CopyRotation::Held(_) | CopyRotation::Out => false,
                            }
                    }) else {
                        return Err(dependency_health_error(
                            dependency,
                            DependencyHealthFailure::NoContainers,
                        ));
                    };
                    containers.push(copy.clone());
                }
            }
            Expected::Unseen(_) | Expected::Anywhere => {
                containers.extend(listed.copies.into_iter().filter(|container| {
                    container.kind == ployz_core::ContainerKind::ServiceContainer
                        && container.namespace == dependency.namespace
                        && container.resolved_spec.name == dependency.name
                        && *container.rotation() == CopyRotation::In
                }))
            }
        }
        if containers.is_empty() {
            return Err(dependency_health_error(
                dependency,
                DependencyHealthFailure::NoContainers,
            ));
        }

        let elapsed = started.elapsed();
        let mut pending = None;
        for observed in &containers {
            let healthcheck = observed.resolved_spec.container.healthcheck.as_ref();
            let health_deadline =
                health_deadline_for(healthcheck, observed, Unconfigured::UseDeadline);
            let deadline = match classify_health(
                &observed.runtime,
                None,
                elapsed,
                monitor_deadline(healthcheck, health_deadline, HEALTHCHECK_RUNTIME_GRACE),
                health_deadline,
                HealthExpectation::Healthy,
            ) {
                HealthPoll::Complete => continue,
                HealthPoll::PendingUntil(deadline) => deadline,
                HealthPoll::Failed(failure) => {
                    return Err(dependency_health_error(
                        dependency,
                        DependencyHealthFailure::Container {
                            container_id: observed.container_id,
                            failure,
                        },
                    ));
                }
            };
            let health = observed_health(&observed.runtime);
            if pending
                .as_ref()
                .is_none_or(|(_, _, pending_deadline)| deadline < *pending_deadline)
            {
                pending = Some((observed.container_id, health, deadline));
            }
        }
        let Some((container_id, health, deadline)) = pending else {
            return Ok(());
        };
        progress.set_running(
            index,
            OperationPhase::WaitingForHealth {
                container_id,
                health,
                elapsed_ms: u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX),
                deadline_ms: u64::try_from(deadline.as_millis()).unwrap_or(u64::MAX),
            },
        );
        tokio::select! {
            () = cancellation.cancelled() => {
                return Err(dependency_health_error(
                    dependency,
                    DependencyHealthFailure::Cancelled,
                ));
            }
            () = tokio::time::sleep_until(started + std::cmp::min(elapsed + HEALTH_POLL_INTERVAL, deadline)) => {}
        }
    }
}

fn dependency_health_error(
    dependency: &QualifiedService,
    failure: DependencyHealthFailure,
) -> ExecutionError {
    ExecutionError::DependencyHealth {
        dependency: dependency.clone(),
        failure,
    }
}
