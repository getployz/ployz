//! The Volumes of a Patch's specs, as the approver's client can vouch for them from what the
//! Servers list. A Volume is new only when this client mints its birth. A birth that came with
//! the Patch names data that may exist, so it reads by who holds that data.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::{
    Against, Before, Births, Held, Mounts, PlannedVolume, PlannedVolumes, StorageView,
    birth::{self, BirthError, Holders, is_running},
    canonical::Timestamp,
    deploy::{placement_signed, volume_reach},
    shown::Shown,
};
use crate::{
    ContainerObservation, DockerVolumeName, MachineId, Namespace, PreviewNamespace,
    RawVolumeSource, RequestedServiceSpec,
};

/// Specs to sign in `namespace`, and every Container the Servers list. The caller refuses new
/// Services while a Server is silent, since that one may hold the data.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatchVolumesAsked {
    pub namespace: Namespace,
    pub specs: Vec<RequestedServiceSpec>,
    pub containers: Vec<ContainerObservation>,
    /// The Server each new managed Volume begins on, by the name its spec declares.
    pub first_on: BTreeMap<DockerVolumeName, MachineId>,
    pub made_at: Timestamp,
    /// 16 random bytes for the births minted here.
    pub seed: [u8; 16],
}

/// One spec with the birth of each new Volume minted, and what each Volume is.
#[derive(Clone, Debug, Serialize, TS)]
pub struct PatchVolumes {
    pub spec: RequestedServiceSpec,
    /// By the reference the spec's mounts name it by.
    pub volumes: BTreeMap<String, PatchVolume>,
    /// Whether the signature covers where the Service runs.
    pub placement_signed: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, TS)]
pub struct PatchVolume {
    /// Born in this approval, so it holds no data.
    pub fresh: bool,
    /// What a Volume that isn't new holds, and every Service that uses it.
    pub data: Option<String>,
    /// Its source can name files or devices of the Server.
    pub reaches_host: bool,
}

impl PatchVolumesAsked {
    /// Each spec in the order given.
    ///
    /// # Errors
    /// Returns [`BirthError`] for a Volume born in another Namespace, a new managed Volume with
    /// no first Server, or data from before births nothing vouches for.
    pub fn review(self) -> Result<Vec<PatchVolumes>, BirthError> {
        let Self {
            namespace,
            mut specs,
            containers,
            first_on,
            made_at,
            seed,
        } = self;
        let volumes = unborn(&namespace, &specs, &containers);
        let minted = birth::mint(
            &mut specs,
            (&namespace, &volumes, None),
            made_at,
            |name| birth::nonce(&seed, name),
            |_, name| first_on.get(name).copied(),
        )?;
        let minted = never_filled(&namespace, minted);
        let before = (specs.iter())
            .map(|spec| (spec.name.clone(), Before::New))
            .collect();
        let held = Held::of(&namespace, &containers, Vec::new());
        let mounts = Mounts {
            namespace: &namespace,
            volumes: &volumes,
            minted: &minted,
            now: made_at,
            against: Some(Against {
                before: &before,
                held: Some(&held),
            }),
        };
        specs
            .iter()
            .map(|spec| {
                let storage = mounts.lines(spec)?.storage;
                Ok(PatchVolumes {
                    volumes: described(spec, &storage, &containers),
                    placement_signed: placement_signed(spec),
                    spec: spec.clone(),
                })
            })
            .collect()
    }
}

/// Each managed or Docker Volume of `specs` with no birth, whose name no Container in
/// `namespace` declares. A Server that keeps other data under it refuses the birth minted here.
fn unborn(
    namespace: &Namespace,
    specs: &[RequestedServiceSpec],
    containers: &[ContainerObservation],
) -> PlannedVolumes {
    let declared =
        |physical: &DockerVolumeName| (containers.iter()).any(|seen| uses(seen, physical));
    (specs.iter())
        .flat_map(|spec| spec.volume_graph().volumes())
        .filter(|volume| volume.source.birth().is_none())
        .filter_map(|volume| match volume.source.kind() {
            RawVolumeSource::Ordinary { name, .. } | RawVolumeSource::Provisioned { name, .. } => {
                Some(name)
            }
            RawVolumeSource::External { .. }
            | RawVolumeSource::Bind { .. }
            | RawVolumeSource::Tmpfs { .. } => None,
        })
        .filter(|name| !declared(&namespace.volume_name(name)))
        .map(|name| {
            let planned = PlannedVolume {
                name: name.to_string(),
                unborn: true,
                moved: false,
            };
            (name.clone(), planned)
        })
        .collect()
}

/// The births of `minted` no earlier Volume can have. A preview's derives from its Namespace, so
/// a preview before it may have filled that Volume.
fn never_filled(namespace: &Namespace, minted: Births) -> Births {
    match PreviewNamespace::of(namespace) {
        Some(_) => Births::new(),
        None => minted,
    }
}

fn uses(seen: &ContainerObservation, physical: &DockerVolumeName) -> bool {
    (seen.resolved_spec.volume_graph().volumes().iter())
        .any(|volume| volume.source.docker_volume_name() == Some(physical))
}

fn described(
    spec: &RequestedServiceSpec,
    storage: &[StorageView],
    containers: &[ContainerObservation],
) -> BTreeMap<String, PatchVolume> {
    let graph = spec.volume_graph();
    (graph.volumes().iter())
        .map(|volume| {
            let views = || {
                storage.iter().filter(|view| {
                    (graph.mounts().iter()).any(|mount| {
                        mount.volume == volume.reference && mount.target.as_str() == view.target
                    })
                })
            };
            let data = match volume.source.kind() {
                RawVolumeSource::External { name } => Some(outside(name, containers)),
                RawVolumeSource::Ordinary { .. }
                | RawVolumeSource::Provisioned { .. }
                | RawVolumeSource::Bind { .. }
                | RawVolumeSource::Tmpfs { .. } => {
                    (views().find(|view| view.confirm)).map(|view| view.data.clone())
                }
            };
            let described = PatchVolume {
                fresh: data.is_none() && views().any(|view| view.fresh),
                data,
                reaches_host: volume_reach(volume).is_some(),
            };
            (volume.reference.to_string(), described)
        })
        .collect()
}

/// `data from outside this Service, that db uses now, in shop--staging`.
fn outside(physical: &DockerVolumeName, containers: &[ContainerObservation]) -> String {
    let holders = || containers.iter().filter(|seen| uses(seen, physical));
    let mut data = Shown::words("data from outside this Service");
    let places: BTreeSet<&str> = holders().map(|seen| seen.namespace.as_str()).collect();
    for place in places {
        let here = holders().filter(|seen| seen.namespace.as_str() == place);
        let named = here.map(|seen| (seen.resolved_spec.name.as_str(), is_running(&seen.runtime)));
        if let Some(holders) = Holders::of(named) {
            data = (data.and(holders.witness()).and_words(", in ")).and_text(place);
        }
    }
    data.to_string()
}

#[cfg(test)]
#[path = "patch_volumes_tests.rs"]
mod tests;
