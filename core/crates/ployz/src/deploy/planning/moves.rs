use ployz_core::{
    AnonymousVolumes, DeployIntent, DeployOperation, DockerVolumeName, HandOver, MachineName,
    RawVolumeSource, RemoveContainerPurpose, ReplacementOperation, RequestedServiceSpec,
    ResolvedServiceSpec, ServiceMode, ServiceVolumeGraph,
};

use crate::deploy::{DeploySnapshot, PlanError};

/// `operations`, a Service's, with its staged move made a hand-over. Refused when the move
/// can't be carried out, before anything changes.
pub(super) fn hand_over(
    intent: &DeployIntent,
    snapshot: &DeploySnapshot,
    spec: &RequestedServiceSpec,
    operations: Vec<DeployOperation>,
) -> Result<Vec<DeployOperation>, PlanError> {
    let Some((new, staged)) = intent
        .moves
        .iter()
        .find(|(new, _)| managed(spec.volume_graph()).any(|name| name == *new))
    else {
        return Ok(operations);
    };
    if intent.deployed_volumes.contains(new) {
        return Ok(operations);
    }
    let to = snapshot.machine(staged.to).map_or_else(
        || MachineName::parse(staged.to.to_string()).expect("a Machine ID is a name"),
        |machine| machine.machine.name.clone(),
    );
    let refuse = |why: &'static str| PlanError::CannotMove {
        service: spec.name.clone(),
        to: to.clone(),
        why,
    };
    let Some((start, (machine_id, resolved, skip_health_monitor), leftover)) = operations
        .iter()
        .enumerate()
        .find_map(|(index, operation)| match operation {
            DeployOperation::RunContainer {
                machine_id,
                spec,
                skip_health_monitor,
            } if *machine_id == staged.to => Some((
                index,
                (*machine_id, spec.clone(), *skip_health_monitor),
                None,
            )),
            DeployOperation::ReplaceContainer(ReplacementOperation {
                machine_id,
                old_container_id,
                spec,
                skip_health_monitor,
                hand_over: None,
            }) if *machine_id == staged.to => Some((
                index,
                (*machine_id, spec.clone(), *skip_health_monitor),
                Some(*old_container_id),
            )),
            DeployOperation::RunContainer { .. }
            | DeployOperation::ReplaceContainer(_)
            | DeployOperation::PrepareVolumes { .. }
            | DeployOperation::WaitHealthy { .. }
            | DeployOperation::StopContainer { .. }
            | DeployOperation::RemoveContainer { .. }
            | DeployOperation::UpdateContainer(_)
            | DeployOperation::StopHook { .. }
            | DeployOperation::RunHook { .. }
            | DeployOperation::RemoveVolume { .. } => None,
        })
    else {
        return Err(refuse("this Deploy starts no copy of it there"));
    };
    if leftover.is_some_and(|leftover| {
        !snapshot.containers.iter().any(|observed| {
            observed.machine_id == staged.to
                && observed.container_id == leftover
                && observed.runtime.at_rest()
        })
    }) {
        return Err(refuse("another copy of it there is still running"));
    }
    let old: Vec<(usize, &ployz_core::ContainerObservation)> = operations
        .iter()
        .enumerate()
        .filter_map(|(index, operation)| match operation {
            DeployOperation::RemoveContainer {
                machine_id,
                container_id,
                ..
            } => snapshot
                .containers
                .iter()
                .find(|observed| {
                    observed.machine_id == *machine_id && observed.container_id == *container_id
                })
                .filter(|observed| {
                    managed(observed.resolved_spec.volume_graph()).any(|name| *name == staged.from)
                })
                .map(|observed| (index, observed)),
            DeployOperation::PrepareVolumes { .. }
            | DeployOperation::WaitHealthy { .. }
            | DeployOperation::RunContainer { .. }
            | DeployOperation::StopContainer { .. }
            | DeployOperation::ReplaceContainer(_)
            | DeployOperation::UpdateContainer(_)
            | DeployOperation::StopHook { .. }
            | DeployOperation::RunHook { .. }
            | DeployOperation::RemoveVolume { .. } => None,
        })
        .collect();
    if !matches!(spec.mode, ServiceMode::Replicated { .. }) {
        return Err(refuse("it runs on every Server"));
    }
    let starts = operations
        .iter()
        .filter(|operation| {
            matches!(
                operation,
                DeployOperation::RunContainer { .. } | DeployOperation::ReplaceContainer(_)
            )
        })
        .count();
    let [(remove, old)] = old.as_slice() else {
        if old.is_empty() && !intent.deployed_volumes.contains(&staged.from) {
            return Ok(operations);
        }
        return Err(if old.is_empty() {
            refuse("no running copy of it holds the volume, so there's nothing to move from")
        } else {
            refuse("it runs more than one replica")
        });
    };
    if starts != 1 {
        return Err(refuse("it runs more than one replica"));
    }
    if !resolved.update.order.stops_first() {
        return Err(refuse(
            "it starts a new copy before the old one stops, and a move stops it first",
        ));
    }
    if !spec.container.shared_writes.is_empty() {
        return Err(refuse("its volume takes shared writes"));
    }
    if others(spec.volume_graph(), new) || others_resolved(&old.resolved_spec, &staged.from) {
        return Err(refuse("it mounts other volumes too, and a move takes one"));
    }
    let (from, old_container_id, remove) = (old.machine_id, old.container_id, *remove);
    let mut handed = Some(DeployOperation::ReplaceContainer(ReplacementOperation {
        machine_id,
        old_container_id,
        spec: resolved,
        skip_health_monitor,
        hand_over: Some(HandOver {
            from,
            old_volume: staged.from.clone(),
            new_volume: new.clone(),
            max_downtime_secs: staged.max_downtime_secs,
            keep_mirror: staged.keep_mirror,
            prepare: None,
        }),
    }));
    let mut carried = Vec::with_capacity(operations.len() + 1);
    for (index, operation) in operations.into_iter().enumerate() {
        if index == start {
            carried.extend(
                leftover.map(|container_id| DeployOperation::RemoveContainer {
                    machine_id,
                    container_id,
                    purpose: RemoveContainerPurpose::Retire,
                    anonymous_volumes: AnonymousVolumes::keep(),
                }),
            );
            carried.extend(handed.take());
        } else if index != remove {
            carried.push(operation);
        }
    }
    Ok(carried)
}

/// Each hand-over's new Volume leaves the Volumes `operations` prepares beforehand: the
/// hand-over prepares it once it landed from the Mirror.
pub(super) fn prepare_after_landing(operations: &mut [DeployOperation]) {
    let landing: Vec<(usize, ployz_core::MachineId, DockerVolumeName)> = operations
        .iter()
        .enumerate()
        .filter_map(|(index, operation)| match operation {
            DeployOperation::ReplaceContainer(ReplacementOperation {
                machine_id,
                hand_over: Some(hand_over),
                ..
            }) => Some((index, *machine_id, hand_over.new_volume.clone())),
            DeployOperation::ReplaceContainer(ReplacementOperation {
                hand_over: None, ..
            })
            | DeployOperation::PrepareVolumes { .. }
            | DeployOperation::WaitHealthy { .. }
            | DeployOperation::RunContainer { .. }
            | DeployOperation::StopContainer { .. }
            | DeployOperation::RemoveContainer { .. }
            | DeployOperation::UpdateContainer(_)
            | DeployOperation::StopHook { .. }
            | DeployOperation::RunHook { .. }
            | DeployOperation::RemoveVolume { .. } => None,
        })
        .collect();
    for (index, to, new) in landing {
        let mut taken = None;
        for operation in operations.iter_mut() {
            if let DeployOperation::PrepareVolumes { machine_id, specs } = operation
                && *machine_id == to
                && let Some(at) = specs.iter().position(|spec| {
                    spec.volume_graph()
                        .mounted_provisioned_volumes()
                        .filter_map(|volume| volume.source.docker_volume_name())
                        .any(|name| *name == new)
                })
            {
                taken = Some(specs.remove(at));
            }
        }
        if let Some(DeployOperation::ReplaceContainer(ReplacementOperation {
            hand_over: Some(hand_over),
            ..
        })) = operations.get_mut(index)
        {
            hand_over.prepare = taken;
        }
    }
}

fn managed(graph: &ServiceVolumeGraph) -> impl Iterator<Item = &DockerVolumeName> {
    graph
        .mounted_volumes()
        .filter_map(|volume| volume.source.managed_docker_volume_name())
}

fn others(graph: &ServiceVolumeGraph, moving: &DockerVolumeName) -> bool {
    graph.mounted_volumes().any(|volume| {
        !matches!(volume.source.kind(), RawVolumeSource::Tmpfs { .. })
            && volume.source.docker_volume_name() != Some(moving)
    })
}

fn others_resolved(spec: &ResolvedServiceSpec, moving: &DockerVolumeName) -> bool {
    others(spec.volume_graph(), moving)
}
