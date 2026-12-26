use std::collections::BTreeMap;

use futures_util::future::join_all;
use ployz_core::{
    DeployOperation, ExecutionError, HandoffOutcome, MachineId, PartwayService, ServiceName,
};
use tokio_util::sync::CancellationToken;

use super::{MachineOperations, Progress, Shared};

pub(super) struct StopAt {
    pub(super) operation: usize,
    pub(super) error: ExecutionError,
}

pub(super) async fn restore_stopped_partway<C: MachineOperations>(
    client: &C,
    progress: &Progress,
    shared: &Shared<'_>,
    cancellation: &CancellationToken,
) -> Option<StopAt> {
    let mut first: BTreeMap<ServiceName, usize> = BTreeMap::new();
    for index in 0..shared.plan.operations.len() {
        if let Some(service) = progress.service_of(index) {
            first.entry(service).or_insert(index);
        }
    }
    let held = shared
        .plan
        .facts
        .handed_off
        .iter()
        .filter(|(machine_id, service, run, _)| {
            run != shared.plan.run()
                && service.namespace == *shared.plan.namespace
                && first.contains_key(&service.name)
                && !moves_from(shared, machine_id, &service.name)
        })
        .collect::<Vec<_>>();
    let operation = held
        .iter()
        .filter_map(|(_, service, _, _)| first.get(&service.name).copied())
        .min()?;
    if cancellation.is_cancelled() {
        return Some(StopAt {
            operation,
            error: ExecutionError::Cancelled,
        });
    }
    let answers = join_all(
        held.iter()
            .map(|(machine_id, service, run, service_id)| async move {
                client
                    .restore_and_fence_handoff(machine_id, run, (service, Some(*service_id)))
                    .await
                    .map_err(|error| shared.report.failed_on(*machine_id, error).0)
            }),
    )
    .await;
    let mut ended: BTreeMap<&ServiceName, PartwayService> = BTreeMap::new();
    for ((machine_id, service, _, _), answer) in held.iter().zip(answers) {
        let partway = ended
            .entry(&service.name)
            .or_insert_with(|| PartwayService {
                service: service.name.clone(),
                restored: true,
                left: shared.plan.facts.left_volumes.get(&service.name).cloned(),
                failed_on: BTreeMap::new(),
            });
        let server = shared.report.machine_name(machine_id);
        let copies = match answer {
            Ok(answer) => answer.copies,
            Err(reason) => {
                partway.restored = false;
                partway.failed_on.insert(server, reason);
                continue;
            }
        };
        partway.restored &= !copies.is_empty();
        for copy in copies {
            match copy.outcome {
                HandoffOutcome::Restored => {}
                HandoffOutcome::Failed { message, .. } => {
                    partway.restored = false;
                    partway.failed_on.insert(server.clone(), message);
                }
                HandoffOutcome::KeptReplacement { .. } | HandoffOutcome::Released => {
                    partway.restored = false;
                }
            }
        }
    }
    let mut services = ended.into_values().collect::<Vec<_>>();
    services.sort_by_key(|partway| first.get(&partway.service).copied());
    Some(StopAt {
        operation,
        error: ExecutionError::StoppedPartway { services },
    })
}

/// Whether this Deploy moves `service` off `machine_id`. A Move cut short after it stopped
/// the old copy may have fenced its Volume there, so the copy is never started again; the
/// Move takes it over and finishes.
fn moves_from(shared: &Shared<'_>, machine_id: &MachineId, service: &ServiceName) -> bool {
    shared.plan.operations.iter().any(|operation| {
        matches!(
            operation,
            DeployOperation::ReplaceContainer(replacement)
                if replacement.spec.name == *service
                    && replacement
                        .hand_over
                        .as_ref()
                        .is_some_and(|hand_over| hand_over.from == *machine_id)
        )
    })
}
