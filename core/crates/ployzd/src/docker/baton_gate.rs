use ployz_core::{
    ContainerId, ContainerKind, DockerVolumeName, MountOrigins, VolumeOrigin,
    baton::{KeptBaton, Kind, MachineIds, Mount, Record},
    labels::{self, LabelMap, ServiceLabels},
};
use ployz_decide::baton::{Start, Starter, admit_start};

use super::{MachineSpecStore, inspect::Inspected};

pub(super) async fn observe(specs: &MachineSpecStore, container: ContainerId, me: &Inspected) {
    let Some(labels) = me.labels() else {
        return;
    };
    let Some(origins) = labels
        .label(labels::VOLUME_ORIGINS)
        .and_then(|label| MountOrigins::parse(label).ok())
    else {
        return;
    };
    let Some(kind) = ServiceLabels::parse(labels)
        .ok()
        .map(|service| match service.kind {
            ContainerKind::ServiceContainer => Kind::Service,
            ContainerKind::PreDeployHook => Kind::Hook,
        })
    else {
        return;
    };
    let mounted: Vec<VolumeOrigin> = me
        .mounts
        .iter()
        .flatten()
        .filter(|mount| mount.typ.as_deref() == Some("volume"))
        .filter_map(|mount| origins.get(&DockerVolumeName::parse(mount.name.clone()?).ok()?))
        .collect();
    if mounted.is_empty() {
        return;
    }
    let batons = match specs.batons().await {
        Ok(batons) => batons,
        Err(error) => {
            tracing::warn!(
                %container,
                error = %ployz_core::error_chain::inline(&error),
                "the Baton's gate couldn't read this Machine's records (observe only)"
            );
            return;
        }
    };
    for KeptBaton { birth, record } in batons {
        let governed: Vec<(VolumeOrigin, _)> = mounted
            .iter()
            .filter(|origin| mounts(&record).iter().any(|mount| mount.volume == **origin))
            .map(|origin| (*origin, None))
            .collect();
        if governed.is_empty() {
            continue;
        }
        let start = Start {
            by: Starter::Supervisor,
            container,
            kind,
            volumes: governed,
            beside: None,
        };
        match admit_start(Some(&record), &start) {
            Ok(_) => tracing::info!(
                %container,
                ?birth,
                "the Baton's gate would admit this start (observe only)"
            ),
            Err(refused) => tracing::warn!(
                %container,
                ?birth,
                ?refused,
                "the Baton's gate would refuse this start (observe only)"
            ),
        }
    }
}

fn mounts(record: &Record<MachineIds>) -> &[Mount<MachineIds>] {
    match record {
        Record::Held(held) => &held.volumes,
        Record::Passing(passing) => &passing.held.volumes,
        Record::Passed(passed) => &passed.volumes,
    }
}
