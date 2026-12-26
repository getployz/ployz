//! Moving a Service's mount from one existing Managed Volume to another, as after a restore
//! into a new Volume and to go back. Neither Volume's data is touched.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::Moved;
use crate::{
    ContainerPath, DockerVolumeName, ProvisionedVolumeMaximumBytes, RawVolumeSource,
    RequestedServiceSpec, ServiceVolume, ServiceVolumeGraph, ServiceVolumeReference, VolumeBirth,
    VolumeSource,
};

/// A Managed Volume with a size limit, as a spec declares it. One from before births has no
/// record of where its data began, so no edit names it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(rename = "PatchVolume")]
pub struct MountedVolume {
    /// The name the spec declares, never the one its Servers gave it.
    pub name: DockerVolumeName,
    pub maximum_bytes: ProvisionedVolumeMaximumBytes,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[ts(optional, as = "Option<BTreeMap<String, String>>")]
    pub labels: BTreeMap<String, String>,
    pub birth: VolumeBirth,
}

impl MountedVolume {
    /// What `spec` mounts at `target`: the `from` of an edit that moves it off.
    #[must_use]
    pub fn at(spec: &RequestedServiceSpec, target: &ContainerPath) -> Option<Self> {
        let graph = spec.volume_graph();
        let mount = (graph.mounts().iter()).find(|mount| mount.target == *target)?;
        Self::of(&graph.volume_for(mount).source)
    }

    fn of(source: &VolumeSource) -> Option<Self> {
        let RawVolumeSource::Provisioned {
            maximum_bytes,
            labels,
            birth: Some(birth),
            ..
        } = source.kind()
        else {
            return None;
        };
        Some(Self {
            name: source.declared_name()?.clone(),
            maximum_bytes: *maximum_bytes,
            labels: labels.clone(),
            birth: birth.clone(),
        })
    }

    /// Whether both are one Volume, whatever limit each was read with.
    pub(super) fn is(&self, other: &Self) -> bool {
        self.name == other.name && self.birth == other.birth
    }

    fn source(&self) -> Result<VolumeSource, Moved> {
        VolumeSource::try_from(RawVolumeSource::Provisioned {
            name: self.name.clone(),
            maximum_bytes: self.maximum_bytes,
            labels: self.labels.clone(),
            birth: Some(self.birth.clone()),
        })
        .map_err(|_| Moved)
    }
}

/// Mount `to` at `target` in place of `from`, keeping the mount's own options. Going there
/// and back gives the spec it started as.
pub(super) fn land(
    spec: &mut RequestedServiceSpec,
    target: &ContainerPath,
    from: &MountedVolume,
    to: &MountedVolume,
) -> Result<(), Moved> {
    let graph = spec.volume_graph();
    let held = MountedVolume::at(spec, target).ok_or(Moved)?;
    if held.is(to) {
        return Ok(());
    }
    if !held.is(from) {
        return Err(Moved);
    }
    let (mut volumes, mut mounts) = (graph.volumes().to_vec(), graph.mounts().to_vec());
    let at = (mounts.iter())
        .position(|mount| mount.target == *target)
        .ok_or(Moved)?;
    let old = mounts.get(at).ok_or(Moved)?.volume.clone();
    let scope = graph.volume_for(mounts.get(at).ok_or(Moved)?);
    let source = to.source()?.scoped_as(&scope.source);
    let elsewhere =
        (mounts.iter().enumerate()).any(|(index, mount)| index != at && mount.volume == old);
    let declared = (volumes.iter())
        .find(|volume| volume.source == source)
        .map(|volume| volume.reference.clone());
    let reference = match declared {
        Some(reference) => reference,
        None if !elsewhere => {
            let volume = volumes.iter_mut().find(|volume| volume.reference == old);
            volume.ok_or(Moved)?.source = source;
            old.clone()
        }
        None => {
            let reference = unused(&to.name, &volumes)?;
            volumes.push(ServiceVolume {
                reference: reference.clone(),
                source,
            });
            reference
        }
    };
    mounts.get_mut(at).ok_or(Moved)?.volume = reference.clone();
    let dropped = reference != old && !elsewhere;
    if dropped {
        volumes.retain(|volume| volume.reference != old);
    }
    let graph = ServiceVolumeGraph::parse(volumes, mounts).map_err(|_| Moved)?;
    spec.mount_graph = spec.mount_graph.with_volumes(graph).map_err(|_| Moved)?;
    let shared = &mut spec.container.shared_writes;
    if shared.contains(&old) {
        shared.insert(reference);
        if dropped {
            shared.remove(&old);
        }
    }
    Ok(())
}

fn unused(
    name: &DockerVolumeName,
    volumes: &[ServiceVolume],
) -> Result<ServiceVolumeReference, Moved> {
    let mut reference = name.to_string();
    while (volumes.iter()).any(|volume| volume.reference.as_str() == reference) {
        reference.push_str("-2");
    }
    ServiceVolumeReference::parse(reference).map_err(|_| Moved)
}
