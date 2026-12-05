//! A staged move of a stateful Service: the copy placement starts on the move's Server,
//! with the new Volume, replaces the old copy on its own Server through a hand-over, and
//! the new Volume is made there from its Mirror instead of fresh.

use ployz_core::{
    DeployIntent, DeployOperation, DockerVolumeName, HandOver, MachineName, RawVolumeSource,
    ReplacementOperation, RequestedServiceSpec, ResolvedServiceSpec, ServiceMode,
    ServiceVolumeGraph,
};

use crate::deploy::{DeploySnapshot, PlanError};

/// `operations`, a Service's, with its staged move made a hand-over. Refused when the move
/// can't be carried out, before anything changes.
pub(super) fn hand_over(
    intent: &DeployIntent,
    snapshot: &DeploySnapshot,
    spec: &RequestedServiceSpec,
    mut operations: Vec<DeployOperation>,
) -> Result<Vec<DeployOperation>, PlanError> {
    let Some((new, staged)) = intent
        .moves
        .iter()
        .find(|(new, _)| managed(spec.volume_graph()).any(|name| name == *new))
    else {
        return Ok(operations);
    };
    let Some(start) = operations.iter().position(|operation| {
        matches!(operation, DeployOperation::RunContainer { machine_id, .. } if *machine_id == staged.to)
    }) else {
        return Ok(operations);
    };
    let to = snapshot.machine(staged.to).map_or_else(
        || MachineName::parse(staged.to.to_string()).expect("a Machine ID is a name"),
        |machine| machine.machine.name.clone(),
    );
    let refuse = |why: &str| PlanError::CannotMove {
        service: spec.name.clone(),
        to: to.clone(),
        why: why.to_owned(),
    };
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
        return Err(if old.is_empty() {
            refuse(&format!(
                "no running copy of it writes {}, so there's nothing to move from",
                staged.from
            ))
        } else {
            refuse("it runs more than one replica")
        });
    };
    if starts != 1 {
        return Err(refuse("it runs more than one replica"));
    }
    if let Some(DeployOperation::RunContainer { spec: resolved, .. }) = operations.get(start)
        && !resolved.update.order.stops_first()
    {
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
    let Some(DeployOperation::RunContainer {
        machine_id,
        spec: resolved,
        skip_health_monitor,
    }) = operations.get(start).cloned()
    else {
        return Ok(operations);
    };
    let Some(slot) = operations.get_mut(start) else {
        return Ok(operations);
    };
    *slot = DeployOperation::ReplaceContainer(ReplacementOperation {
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
    });
    operations.remove(remove);
    Ok(operations)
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
