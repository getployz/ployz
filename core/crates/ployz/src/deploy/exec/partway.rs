use std::collections::BTreeMap;

use futures_util::future::join_all;
use ployz_core::{ExecutionError, HandoffOutcome, ServiceName};

use super::{MachineOperations, Progress, Shared};

/// Before any step, Restore each other run the plan's snapshot saw holding a copy of a
/// Service this plan changes. Returns the operation the Deploy stops at and why, so the
/// next Deploy plans from what the Restores put back.
pub(super) async fn restore_stopped_partway<C: MachineOperations>(
    client: &C,
    progress: &Progress,
    shared: &Shared<'_>,
) -> Option<(usize, ExecutionError)> {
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
        .filter(|(_, service, run)| {
            run != shared.plan.run()
                && service.namespace == *shared.plan.namespace
                && first.contains_key(&service.name)
        })
        .collect::<Vec<_>>();
    if held.is_empty() {
        return None;
    }
    let answers = join_all(held.iter().map(|(machine_id, service, run)| {
        client.restore_and_fence_handoff(machine_id, run, service)
    }))
    .await;
    let mut ended: BTreeMap<&ServiceName, (bool, BTreeMap<String, String>)> = BTreeMap::new();
    for ((machine_id, service, _), answer) in held.iter().zip(answers) {
        let (restored, not_back) = ended
            .entry(&service.name)
            .or_insert_with(|| (true, BTreeMap::new()));
        let server = shared.report.machine_name(machine_id);
        let copies = match answer {
            Ok(answer) => answer.copies,
            Err(error) => {
                *restored = false;
                not_back.insert(server, shared.report.failed_on(*machine_id, error).0);
                continue;
            }
        };
        *restored &= !copies.is_empty();
        for copy in copies {
            match copy.outcome {
                HandoffOutcome::Restored => {}
                HandoffOutcome::Failed { message, .. } => {
                    *restored = false;
                    not_back.insert(server.clone(), message);
                }
                HandoffOutcome::KeptReplacement { .. } | HandoffOutcome::Released => {
                    *restored = false;
                }
            }
        }
    }
    let (index, service, (restored, not_back)) = first
        .iter()
        .filter_map(|(service, index)| Some((*index, service, ended.remove(service)?)))
        .min_by_key(|(index, ..)| *index)?;
    Some((
        index,
        ExecutionError::StoppedPartway {
            service: service.clone(),
            restored,
            not_back,
        },
    ))
}
