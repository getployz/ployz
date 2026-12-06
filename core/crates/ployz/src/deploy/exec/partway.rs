use std::collections::BTreeMap;

use futures_util::future::join_all;
use ployz_core::{ExecutionError, HandoffOutcome, PartwayService, ServiceName};
use tokio_util::sync::CancellationToken;

use super::{MachineOperations, Progress, Shared};
use crate::deploy::planning::StrandedCopy;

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
    let this_run = shared.plan.run();
    for StrandedCopy {
        server: machine_id,
        service,
        volumes,
    } in &shared.plan.facts.stranded
    {
        let Some(operation) = first.get(&service.name).copied() else {
            continue;
        };
        let ended = |passed: &ployz_core::baton::Passed<ployz_core::baton::MachineIds>| {
            passed.run != *this_run
                && passed
                    .volumes
                    .iter()
                    .map(|mount| &mount.volume)
                    .chain(&passed.gave)
                    .any(|volume| volumes.contains(volume))
        };
        if let Err(why) = Box::pin(super::hand_over::bring_home(
            client,
            *machine_id,
            ended,
            volumes,
        ))
        .await
        {
            return Some(StopAt {
                operation,
                error: ExecutionError::Move {
                    service: service.name.clone(),
                    failure: format!(
                        "{} is stopped: its data is still on the Server an earlier move handed it to, and it couldn't come back: {why}. Deploy again once that Server answers.",
                        service.name
                    ),
                },
            });
        }
    }
    let held = shared
        .plan
        .facts
        .handed_off
        .iter()
        .filter(|(_, service, run)| {
            run != shared.plan.run()
                && service.namespace == *shared.plan.namespace
                && first.contains_key(&service.name)
        })
        .collect::<Vec<_>>();
    let operation = held
        .iter()
        .filter_map(|(_, service, _)| first.get(&service.name).copied())
        .min()?;
    if cancellation.is_cancelled() {
        return Some(StopAt {
            operation,
            error: ExecutionError::Cancelled,
        });
    }
    let answers = join_all(held.iter().map(|(machine_id, service, run)| async move {
        let volumes = shared
            .plan
            .facts
            .handed_volumes
            .get(&(*machine_id, run.clone()))
            .map_or(&[][..], Vec::as_slice);
        let this_run =
            |passed: &ployz_core::baton::Passed<ployz_core::baton::MachineIds>| passed.run == *run;
        if let Err(why) = Box::pin(super::hand_over::bring_home(
            client,
            *machine_id,
            this_run,
            volumes,
        ))
        .await
        {
            return Err(ployz_core::RpcError::new(
                ployz_core::RpcErrorCode::Unavailable,
                format!(
                    "{} couldn't get its data back from the Server it was moving to: {why}",
                    service.name
                ),
            ));
        }
        client
            .restore_and_fence_handoff(machine_id, run, service)
            .await
    }))
    .await;
    let mut ended: BTreeMap<&ServiceName, PartwayService> = BTreeMap::new();
    for ((machine_id, service, _), answer) in held.iter().zip(answers) {
        let partway = ended
            .entry(&service.name)
            .or_insert_with(|| PartwayService {
                service: service.name.clone(),
                restored: true,
                failed_on: BTreeMap::new(),
            });
        let server = shared.report.machine_name(machine_id);
        let copies = match answer {
            Ok(answer) => answer.copies,
            Err(error) => {
                partway.restored = false;
                let (reason, _) = shared.report.failed_on(*machine_id, error);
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
