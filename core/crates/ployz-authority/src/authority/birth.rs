//! A Volume's birth as the approver's client mints it, and the line a person reads for
//! each mount before signing.

use crate::Unheard;
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use ts_rs::TS;

use super::{
    TrustedKeys,
    canonical::Timestamp,
    deploy::PayloadDigest,
    keys::Signed,
    shown::Shown,
    version::{self, ServiceVersion},
};
use crate::{
    BirthNonce, ContainerKind, ContainerObservation, ContainerRuntimeObservation, DockerVolumeName,
    MachineId, MountOrigins, Namespace, PreviewNamespace, RawVolumeSource, Region,
    RequestedServiceSpec, SealingPublicKey, ServiceMount, ServiceName, VolumeBirth, VolumeDriver,
    VolumeOrigin,
};

/// A Volume a plan's specs mount, as the Config Store names it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct PlannedVolume {
    /// What Ployz Cloud calls it now.
    pub name: String,
    /// No approval has mounted it and no Server can hold its data yet, so the approval
    /// that first mounts it mints its birth.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(optional, as = "Option<bool>")]
    pub unborn: bool,
    /// A move fills it with the data of the Volume it replaces, so the Service moves with
    /// its data.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(optional, as = "Option<bool>")]
    pub moved: bool,
}

/// Each Volume a plan mounts, by the name its specs declare it under.
pub type PlannedVolumes = BTreeMap<DockerVolumeName, PlannedVolume>;

/// The births one approval minted, by the name the specs declare each Volume under.
pub type Births = BTreeMap<DockerVolumeName, VolumeBirth>;

/// Why a spec can't be signed with the births it carries.
#[derive(Debug, thiserror::Error)]
pub enum BirthError {
    #[error("No eligible server for the first start of volume {0}. Nothing signed.")]
    NoServer(DockerVolumeName),
    #[error(
        "The first server for volume {0} differs from the version you approved. Nothing signed."
    )]
    Retargeted(DockerVolumeName),
    #[error("{0} mounts a volume from another environment. Nothing signed.")]
    OtherEnvironment(ServiceName),
    #[error(
        "{service} moves with its data at {path}, but no version you approved mounts data \
         there to move. Approve the version {service} runs now, then approve the move. \
         Nothing signed."
    )]
    Unmoved { service: ServiceName, path: String },
    #[error(
        "{service} mounts {volume}, data from before Ployz recorded where data began, but \
         {why} Nothing signed."
    )]
    Legacy {
        service: ServiceName,
        volume: DockerVolumeName,
        why: Unvouched,
    },
}

/// Why nothing vouches for data from before births.
#[derive(Debug, thiserror::Error)]
pub enum Unvouched {
    /// A mount never drops the birth it had.
    #[error("the version you approved mounts it with a birth.")]
    Unbirthed,
    #[error(
        "{UNASKED}. Add --connect ssh://<server> or a direct context to every deploy that \
         mounts it."
    )]
    Unasked,
    #[error(
        "no version you approved mounts it and no server lists a container using it{}. Start \
         its old container once, or restore the data into a new volume.",
        .0.shown()
    )]
    Unused(Box<Unlisted>),
}

/// Give every mount in `target`'s specs of a Volume `volumes` lists as unborn, and whose
/// spec carries no birth for it, a birth minted now: one per Volume, named as `volumes` names
/// it and made in `namespace`, with the nonce `nonce` gives it. A Volume a move fills
/// takes the nonce [`continued`] finds against `before` instead, so the signature carries
/// the move. Only fresh exclusive Provisioned mounts ask `first_on` for their first Server.
///
/// # Errors
/// Returns [`BirthError::OtherEnvironment`] for a spec carrying a birth from another
/// Namespace, which every Server refuses, or [`BirthError::NoServer`] when no Server can
/// begin an exclusive Volume.
pub fn mint<'a>(
    target: impl IntoIterator<Item = &'a mut RequestedServiceSpec>,
    (namespace, volumes, before): (
        &Namespace,
        &PlannedVolumes,
        Option<&BTreeMap<ServiceName, Before>>,
    ),
    made_at: Timestamp,
    mut nonce: impl FnMut(&DockerVolumeName) -> BirthNonce,
    first_on: impl Fn(&RequestedServiceSpec, &DockerVolumeName) -> Option<MachineId>,
) -> Result<Births, BirthError> {
    let target: Vec<&mut RequestedServiceSpec> = target.into_iter().collect();
    let continued = before.map_or_else(BTreeMap::new, |before| {
        continued(
            target.iter().map(|spec| &**spec),
            (namespace, volumes),
            before,
        )
    });
    let preview = PreviewNamespace::of(namespace);
    let mut first = BTreeMap::new();
    for spec in &target {
        if !spec.volume_graph().born_in(namespace) {
            return Err(BirthError::OtherEnvironment(spec.name.clone()));
        }
        for mounted in mounts_of(namespace, spec) {
            let name = mounted.volume.name;
            let Some(planned) = volumes.get(name).filter(|planned| planned.unborn) else {
                continue;
            };
            if mounted.volume.birth.is_some() {
                continue;
            }
            if planned.moved && !continued.contains_key(name) {
                return Err(BirthError::Unmoved {
                    service: spec.name.clone(),
                    path: mounted.mount.target.as_str().to_owned(),
                });
            }
            if !planned.moved
                && preview.is_none()
                && mounted.volume.driver.is_none()
                && !spec.container.shared_writes.contains(&mounted.mount.volume)
                && let std::collections::btree_map::Entry::Vacant(slot) = first.entry(name.clone())
            {
                slot.insert(
                    first_on(spec, name).ok_or_else(|| BirthError::NoServer(name.clone()))?,
                );
            }
        }
    }
    let mut nonce = |name: &DockerVolumeName| {
        continued
            .get(name)
            .map_or_else(|| nonce(name), VolumeBirth::moved_nonce)
    };
    let mut births = Births::new();
    for spec in target {
        spec.mount_graph = spec.mount_graph.with_births(|name| {
            let planned = volumes.get(name).filter(|planned| planned.unborn)?;
            let birth = births.entry(name.clone()).or_insert_with(|| {
                // A preview's own Volume takes the birth its Namespace derives, never a
                // random one, so a Server tags its data as the preview's.
                preview.as_ref().map_or_else(
                    || VolumeBirth {
                        namespace: namespace.clone(),
                        name: planned.name.clone(),
                        made_at,
                        nonce: nonce(name),
                        adopts: None,
                        first_on: first.get(name).copied(),
                        restored: false,
                    },
                    |preview| preview.birth(name.as_str()),
                )
            });
            Some(birth.clone())
        });
    }
    Ok(births)
}

/// Give each Provisioned Volume from before births that `target`'s specs mount a birth that
/// adopts its data where it is: on the one Server whose Containers `held` lists mounting
/// it, when every Server answered and no Container expects other data under its name.
#[must_use]
pub fn adopt<'a>(
    target: impl IntoIterator<Item = &'a mut RequestedServiceSpec>,
    (namespace, volumes, held): (&Namespace, &PlannedVolumes, Option<&Held>),
    made_at: Timestamp,
    mut nonce: impl FnMut(&DockerVolumeName) -> BirthNonce,
) -> Births {
    let mut births = Births::new();
    let Some(held) = held.filter(|held| held.unlisted.is_empty()) else {
        return births;
    };
    if PreviewNamespace::of(namespace).is_some() {
        return births;
    }
    let home = |physical: &DockerVolumeName| {
        let mut machines = std::collections::BTreeSet::new();
        for (container, (_, origin)) in (held.containers.iter()).flat_map(|container| {
            (container.mounts.values().flatten())
                .filter(|(name, _)| name == physical)
                .map(move |mount| (container, mount))
        }) {
            if *origin != VolumeOrigin::legacy(physical) {
                return None;
            }
            machines.insert(container.machine?);
        }
        let mut machines = machines.into_iter();
        match (machines.next(), machines.next()) {
            (Some(machine), None) => Some(machine),
            _ => None,
        }
    };
    for spec in target {
        let legacy: Vec<DockerVolumeName> = (spec.volume_graph().volumes().iter())
            .filter(|volume| volume.source.birth().is_none())
            .filter_map(|volume| match volume.source.kind() {
                RawVolumeSource::Provisioned { name, .. } => Some(name.clone()),
                RawVolumeSource::Ordinary { .. }
                | RawVolumeSource::External { .. }
                | RawVolumeSource::Bind { .. }
                | RawVolumeSource::Tmpfs { .. } => None,
            })
            .collect();
        spec.mount_graph = spec.mount_graph.with_births(|name| {
            if !legacy.contains(name) {
                return None;
            }
            if let Some(birth) = births.get(name) {
                return Some(birth.clone());
            }
            let planned = volumes.get(name).filter(|planned| !planned.unborn)?;
            let adopts = home(&namespace.volume_name(name))?;
            let birth = VolumeBirth {
                namespace: namespace.clone(),
                name: planned.name.clone(),
                made_at,
                nonce: nonce(name),
                adopts: Some(adopts),
                first_on: None,
                restored: false,
            };
            births.insert(name.clone(), birth.clone());
            Some(birth)
        });
    }
    births
}

/// The data each Volume a move fills continues, by the name the specs declare it under:
/// what the approved version of a Service mounting it mounts at the same path. A move
/// mints its birth from that, so the signature carries the move. A Service with no
/// approved version gives none, and its Volume is born new.
fn continued<'a>(
    services: impl IntoIterator<Item = &'a RequestedServiceSpec>,
    (namespace, volumes): (&Namespace, &PlannedVolumes),
    before: &BTreeMap<ServiceName, Before>,
) -> BTreeMap<DockerVolumeName, VolumeOrigin> {
    let mut continued = BTreeMap::new();
    for spec in services {
        let Some(Before::Approved(base)) = before.get(&spec.name) else {
            continue;
        };
        let was = mounts_of(namespace, &base.spec);
        for mounted in mounts_of(namespace, spec) {
            let name = mounted.volume.name;
            if continued.contains_key(name)
                || !volumes
                    .get(name)
                    .is_some_and(|planned| planned.unborn && planned.moved)
            {
                continue;
            }
            if let Some(origin) = was
                .iter()
                .find(|was| was.mount.target == mounted.mount.target)
                .and_then(Mounted::origin)
            {
                continued.insert(name.clone(), origin);
            }
        }
    }
    continued
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Moved {
    pub service: ServiceName,
    pub from: crate::authority::GrantVolume,
    pub to: crate::authority::GrantVolume,
    pub from_name: String,
    pub to_name: String,
}

/// Each mount of `target` a move fills: where the Service's approved version in `before`
/// mounts other data at the same path, and the new mount's birth continues it.
#[must_use]
pub fn moves(
    target: &[RequestedServiceSpec],
    namespace: &Namespace,
    before: &BTreeMap<ServiceName, Before>,
) -> Vec<Moved> {
    let named = |mounted: &Mounted<'_>| {
        mounted
            .volume
            .birth
            .map_or_else(|| mounted.physical.to_string(), |birth| birth.name.clone())
    };
    let mut moves = Vec::new();
    for spec in target {
        let Some(Before::Approved(base)) = before.get(&spec.name) else {
            continue;
        };
        let was = mounts_of(namespace, &base.spec);
        for mounted in mounts_of(namespace, spec) {
            let (Some(birth), Some(to)) = (mounted.volume.birth, mounted.origin()) else {
                continue;
            };
            let Some((old, from)) = was
                .iter()
                .filter(|was| was.mount.target == mounted.mount.target)
                .find_map(|was| Some((was, was.origin()?)))
            else {
                continue;
            };
            if old.physical == mounted.physical || !birth.continues(&from) {
                continue;
            }
            moves.push(Moved {
                service: spec.name.clone(),
                from: crate::authority::GrantVolume {
                    origin: from,
                    name: old.physical.clone(),
                },
                to: crate::authority::GrantVolume {
                    origin: to,
                    name: mounted.physical.clone(),
                },
                from_name: named(old),
                to_name: named(&mounted),
            });
        }
    }
    moves
}

/// The nonce minted for the Volume declared as `name` from `seed`, 16 random bytes one
/// approval draws once for all its births.
#[must_use]
pub fn nonce(seed: &[u8; 16], name: &DockerVolumeName) -> BirthNonce {
    let mut hash = Sha256::new();
    hash.update(b"ployz.volume.birth.v1\0");
    hash.update(seed);
    hash.update(name.as_str().as_bytes());
    let digest: [u8; 32] = hash.finalize().into();
    let mut nonce = [0; 16];
    nonce.copy_from_slice(&digest[..16]);
    BirthNonce::from_bytes(nonce)
}

/// 16 random bytes for [`nonce`].
#[cfg(not(target_arch = "wasm32"))]
#[must_use]
pub fn seed() -> [u8; 16] {
    use rand_core::{OsRng, RngCore as _, TryRngCore as _};
    let mut seed = [0; 16];
    OsRng.unwrap_err().fill_bytes(&mut seed);
    seed
}

/// The births of `minted` that `spec` carries, which its signed version posts.
#[must_use]
pub fn carried(spec: &RequestedServiceSpec, minted: &Births) -> Births {
    spec.volume_graph()
        .volumes()
        .iter()
        .filter_map(|volume| {
            let name = volume.source.docker_volume_name()?;
            let birth = volume.source.birth()?;
            (minted.get(name) == Some(birth)).then(|| (name.clone(), birth.clone()))
        })
        .collect()
}

/// A parentless version a person or a Full CLI key signed, with the spec its digest
/// covers. Only [`Approved::verify`] makes one. It proves who signed, not that it is the
/// newest.
#[derive(Clone, Debug)]
pub struct Approved {
    spec: RequestedServiceSpec,
    signed_at: Timestamp,
}

impl Approved {
    /// `spec` as `statement` approved it, when `statement` opens as a root under `trusted`
    /// for `cluster`, names `service` in `namespace`, and `spec` comes to its digest.
    #[must_use]
    pub fn verify(
        statement: &Signed<ServiceVersion>,
        spec: RequestedServiceSpec,
        (trusted, cluster): (&TrustedKeys, SealingPublicKey),
        (namespace, service): (&Namespace, &ServiceName),
    ) -> Option<Self> {
        let version = version::open_root(statement, trusted, cluster).ok()?;
        let digest = PayloadDigest::of(&spec, namespace).ok();
        (version.service == *service
            && version.namespace == *namespace
            && digest == Some(version.digest))
        .then_some(Self {
            spec,
            signed_at: version.signed_at,
        })
    }

    #[must_use]
    pub fn spec(&self) -> &RequestedServiceSpec {
        &self.spec
    }
}

#[cfg(test)]
impl Approved {
    pub(crate) fn unchecked(spec: RequestedServiceSpec) -> Self {
        Self {
            spec,
            signed_at: Timestamp::from_millis(0).expect("the epoch is a time"),
        }
    }
}

/// A Service's last approved version, as the signer could check it.
#[derive(Clone, Debug)]
pub enum Before {
    Approved(Approved),
    /// No Deployment ran the Service.
    New,
    Unknown(Unknown),
    Claimed(Unknown, Box<RequestedServiceSpec>),
}

/// Why a Service has no approved version to compare with.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Unknown {
    /// It runs, but no Deploy a person approved is on record.
    NoRecord,
    /// The version on record doesn't check against the Servers' keys.
    Unchecked,
    Unread,
    /// Ployz Cloud didn't say which version it is.
    Unsaid,
}

impl Unknown {
    fn why(self) -> &'static str {
        match self {
            Self::NoRecord => "it runs, but no deploy a person approved is on record",
            Self::Unchecked => {
                "the version Ployz Cloud returned doesn't check against your servers' keys"
            }
            Self::Unread => "your servers' keys weren't checked",
            Self::Unsaid => "Ployz Cloud didn't say",
        }
    }
}

/// The named-volume mounts of each Service Container in one Namespace, as its Servers
/// list them.
#[derive(Clone, Debug, Default)]
pub struct Held {
    containers: Vec<HeldContainer>,
    unlisted: Unlisted,
}

#[derive(Clone, Debug, Default)]
pub struct Unlisted(Vec<(String, Unheard)>);

impl Unlisted {
    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn named(&self, why: Unheard) -> Vec<&str> {
        (self.0.iter())
            .filter(|(_, unheard)| *unheard == why)
            .map(|(name, _)| name.as_str())
            .collect()
    }

    fn shown(&self) -> Shown {
        missing(&self.named(Unheard::NoAnswer))
            .and(stopped(&self.named(Unheard::DockerDown)))
            .and(silent(&self.named(Unheard::DaemonSilent)))
            .and(full(&self.named(Unheard::DiskFull)))
            .and(reported_full(&self.named(Unheard::ReportedFull)))
    }
}

/// One Service Container's mount evidence: what [`Held`] reads of it, and all Ployz Cloud
/// relays of it, never its labels or spec.
#[derive(Clone, Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct HeldContainer {
    service: ServiceName,
    /// Running, paused or restarting, so it uses its data now.
    running: bool,
    /// By target, each mount that holds data: the physical name mounted there and the
    /// origin the Container's label expects of it. `None` for a bind mount, or a label that
    /// doesn't parse or leaves the name out.
    mounts: BTreeMap<String, Option<(DockerVolumeName, VolumeOrigin)>>,
    #[serde(skip)]
    #[ts(skip)]
    machine: Option<MachineId>,
}

impl Held {
    /// The Service Containers of `namespace` among `containers`, with each Server whose
    /// listing is missing and why.
    #[must_use]
    pub fn of(
        namespace: &Namespace,
        containers: &[ContainerObservation],
        unheard: Vec<(String, Unheard)>,
    ) -> Self {
        Self {
            containers: HeldContainer::listed(namespace, containers),
            unlisted: Unlisted(unheard),
        }
    }

    /// The evidence [`HeldContainer::listed`] made, with the Servers in `unanswered`.
    #[must_use]
    pub fn relayed(containers: Vec<HeldContainer>, unanswered: Vec<String>) -> Self {
        Self {
            containers,
            unlisted: Unlisted(
                (unanswered.into_iter())
                    .map(|name| (name, Unheard::NoAnswer))
                    .collect(),
            ),
        }
    }

    /// Who mounts `mounted`'s data.
    fn holders(&self, mounted: &Mounted<'_>) -> Option<Holders<'_>> {
        self.mounting(|held| mounted.is(held))
    }

    /// Who mounts the data `mounted`'s birth continues, which a move copies there.
    fn sources(&self, mounted: &Mounted<'_>) -> Option<Holders<'_>> {
        let birth = mounted.volume.birth?;
        self.mounting(|held| held.is_some_and(|(_, origin)| birth.continues(origin)))
    }

    fn mounting(
        &self,
        is: impl Fn(Option<&(DockerVolumeName, VolumeOrigin)>) -> bool,
    ) -> Option<Holders<'_>> {
        Holders::of(
            (self.containers.iter())
                .filter(|container| container.mounts.values().any(|held| is(held.as_ref())))
                .map(|container| (container.service.as_str(), container.running)),
        )
    }
}

impl HeldContainer {
    /// The mount evidence of each Service Container of `namespace` among `containers`. A
    /// Container without the origins label expects Legacy data at every mount.
    pub fn listed<'a>(
        namespace: &Namespace,
        containers: impl IntoIterator<Item = &'a ContainerObservation>,
    ) -> Vec<Self> {
        containers
            .into_iter()
            .filter(|seen| {
                seen.namespace == *namespace && seen.kind == ContainerKind::ServiceContainer
            })
            .map(|seen| {
                let label = seen.labels.get(crate::labels::VOLUME_ORIGINS);
                let origins = label.map(|label| MountOrigins::parse(label).ok());
                let graph = seen.resolved_spec.volume_graph();
                let mounts = graph.mounts().iter().filter_map(|mount| {
                    let source = &graph.volume_for(mount).source;
                    let named = source.docker_volume_name().and_then(|physical| {
                        let origin = match &origins {
                            None => Some(VolumeOrigin::legacy(physical)),
                            Some(origins) => origins.as_ref().and_then(|held| held.get(physical)),
                        };
                        Some((physical.clone(), origin?))
                    });
                    holds_data(source.kind()).then(|| (mount.target.as_str().to_owned(), named))
                });
                Self {
                    service: seen.resolved_spec.name.clone(),
                    running: is_running(&seen.runtime),
                    mounts: mounts.collect(),
                    machine: Some(seen.machine_id),
                }
            })
            .collect()
    }
}

/// Running, paused or restarting, so a Container uses its data now.
pub(super) const fn is_running(runtime: &ContainerRuntimeObservation) -> bool {
    matches!(
        runtime,
        ContainerRuntimeObservation::Running { .. }
            | ContainerRuntimeObservation::Paused
            | ContainerRuntimeObservation::Restarting
    )
}

/// What a person's Deploy compares each mount with.
#[derive(Clone, Copy, Debug)]
pub struct Against<'a> {
    pub before: &'a BTreeMap<ServiceName, Before>,
    pub held: Option<&'a Held>,
}

/// What the approver's client knows about the Volumes a spec mounts beyond the spec.
#[derive(Clone, Copy, Debug)]
pub struct Mounts<'a> {
    /// The Namespace the approval signs for, which names each Volume on its Servers.
    pub namespace: &'a Namespace,
    pub volumes: &'a PlannedVolumes,
    /// The births this approval minted, the only ones that read as new. One that adopts
    /// data from before births reads as that data.
    pub minted: &'a Births,
    pub now: Timestamp,
    /// `None` shows every mount in full and asks nothing: a silent child's mounts are
    /// pinned to its parent. A rule reads its lines from [`Self::asked`].
    pub against: Option<Against<'a>>,
}

/// The lines for a spec's mounts, the targets they cover, and the lines a person must say
/// yes to before signing.
#[derive(Clone, Debug, Default)]
pub struct MountLines {
    pub lines: Vec<Shown>,
    pub targets: Vec<String>,
    pub confirm: Vec<Shown>,
    pub storage: Vec<StorageView>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, TS)]
pub struct StorageView {
    pub volume: String,
    pub target: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub subpath: Option<String>,
    pub read_only: bool,
    pub data: String,
    /// A volume this approval made, which holds no data yet.
    pub fresh: bool,
    /// The person must say yes to the data it holds.
    pub confirm: bool,
}

/// What one mount's line says after its settings.
enum Said {
    /// Counted in one line with the other mounts that keep what the version signed at
    /// this time approved.
    Kept(Timestamp),
    Told(Shown),
    Asked(Shown),
}

impl Mounts<'_> {
    /// Where a Service with a managed volume runs, which decides where its data lives:
    /// `moves data to fsn` when the approved version kept it in another region, and
    /// `any region` while it is kept in none, since a move then needs no other approval.
    #[must_use]
    pub fn region(&self, spec: &RequestedServiceSpec) -> Option<Shown> {
        let volume = spec.volume_graph().mounted_provisioned_volumes().next()?;
        let name = volume.source.docker_volume_name()?;
        let called = (self.volumes.get(name).map(|planned| planned.name.as_str()))
            .or_else(|| volume.source.birth().map(|birth| birth.name.as_str()))
            .unwrap_or(name.as_str());
        let region = |spec: &RequestedServiceSpec| Region::kept_in(&spec.placement, &spec.regions);
        let now = region(spec);
        let was = match self
            .against
            .and_then(|against| against.before.get(&spec.name))
        {
            Some(Before::Approved(base)) => Some(region(&base.spec)),
            _ => None,
        };
        let place = now
            .as_ref()
            .map_or(Shown::words("any region"), |now| Shown::text(now.as_str()));
        match was {
            Some(was) if was != now => Some(
                Shown::words("moves ")
                    .and_text(called)
                    .and_words(" to ")
                    .and(place),
            ),
            _ => now.is_none().then_some(place),
        }
    }

    /// One line for each mount of `spec` that a managed or Docker volume backs, such as
    /// `mounts managed volume previews at /srv/previews, read-write: a new volume`,
    /// and the targets of those mounts. Each line names the data its Servers check: the
    /// birth, or for data from before births, the name the Volume has on its Servers. It
    /// carries every other setting the mount signs. Every other mount shows with the
    /// spec's other settings.
    ///
    /// Against a person's Deploy, mounts that keep the data the approved version mounts,
    /// as every listed Container of the Service does, collapse into one line. Any other
    /// existing data, and a new volume that may hide data, also goes in `confirm`.
    ///
    /// # Errors
    /// Returns [`BirthError::Legacy`] for data from before births that neither the approved
    /// version nor a listed Container vouches for.
    pub fn lines(&self, spec: &RequestedServiceSpec) -> Result<MountLines, BirthError> {
        match self.against {
            None => Ok(self.shown(spec)),
            Some(against) => self.each(spec, |mounted| self.review(against, spec, mounted)),
        }
    }

    /// [`Self::lines`] with nothing compared: every mount in full, none asked.
    #[must_use]
    pub fn shown(&self, spec: &RequestedServiceSpec) -> MountLines {
        let told = |mounted: &Mounted<'_>| {
            Ok::<_, std::convert::Infallible>(Said::Told(self.data(mounted, Shown::default())))
        };
        let Ok(lines) = self.each(spec, told);
        lines
    }

    /// [`Self::lines`] for a rule, which has no verified version to compare with: every
    /// mount in full, and each one with data that is not new also asked. A mount of an
    /// external Docker volume or a host path is asked too. It keeps its place among the
    /// spec's other settings.
    #[must_use]
    pub fn asked(&self, spec: &RequestedServiceSpec) -> MountLines {
        let said = |mounted: &Mounted<'_>| {
            let data = self.data(mounted, Shown::default());
            Ok::<_, std::convert::Infallible>(match self.is_minted(mounted) {
                true => Said::Told(data),
                false => Said::Asked(data),
            })
        };
        let Ok(mut lines) = self.each(spec, said);
        let graph = spec.volume_graph();
        lines.confirm.extend(
            (graph.mounts().iter())
                .filter_map(|mount| outside(mount, graph.volume_for(mount).source.kind())),
        );
        lines
    }

    /// Whether `mounted` is a Volume this approval minted, which holds no data yet.
    fn is_minted(&self, mounted: &Mounted<'_>) -> bool {
        mounted.volume.birth.is_some()
            && self.minted.get(mounted.volume.name) == mounted.volume.birth
    }

    /// The lines for `spec`'s mounts, each as `say` says it.
    fn each<E>(
        &self,
        spec: &RequestedServiceSpec,
        mut say: impl FnMut(&Mounted<'_>) -> Result<Said, E>,
    ) -> Result<MountLines, E> {
        let mut out = MountLines::default();
        let mut kept = Vec::new();
        for mut mounted in mounts_of(self.namespace, spec) {
            if mounted.volume.birth.is_some_and(|birth| {
                birth.adopts.is_some() && self.minted.get(mounted.volume.name) == Some(birth)
            }) {
                mounted.volume.birth = None;
            }
            out.targets.push(mounted.mount.target.as_str().to_owned());
            let said = say(&mounted)?;
            let line = |data| self.prefix(&mounted).and(data);
            let view = |data: &Shown, confirm| StorageView {
                volume: (self.volumes.get(mounted.volume.name))
                    .map(|planned| planned.name.clone())
                    .or_else(|| mounted.volume.birth.map(|birth| birth.name.clone()))
                    .unwrap_or_else(|| mounted.physical.to_string()),
                target: mounted.mount.target.as_str().to_owned(),
                subpath: mounted.mount.subpath.as_ref().map(ToString::to_string),
                read_only: mounted.mount.read_only,
                data: data.to_string(),
                fresh: self.is_minted(&mounted),
                confirm,
            };
            match said {
                Said::Kept(signed_at) => kept.push(signed_at),
                Said::Told(data) => {
                    out.storage.push(view(&data, false));
                    out.lines.push(line(data));
                }
                Said::Asked(data) => {
                    out.storage.push(view(&data, true));
                    out.confirm.push(line(data.clone()));
                    out.lines.push(line(data));
                }
            }
        }
        if let Some(signed_at) = kept.first() {
            let count = match kept.len() {
                1 => Shown::words("1 volume keeps"),
                count => Shown::text(&count.to_string()).and_words(" volumes keep"),
            };
            let line = count
                .and_words(" the data you approved (signed ")
                .and(when(*signed_at, self.now))
                .and_words(")");
            out.lines.insert(0, line);
        }
        let unknown = match self.against.map(|against| against.before.get(&spec.name)) {
            Some(Some(Before::Unknown(why) | Before::Claimed(why, _))) => Some(*why),
            Some(None) => Some(Unknown::Unsaid),
            _ => None,
        };
        if let Some(why) = unknown
            && !out.lines.is_empty()
        {
            let heading =
                Shown::words("no approved version to compare with: ").and_words(why.why());
            out.lines.insert(0, heading);
        }
        Ok(out)
    }

    /// `mounts managed volume previews at /srv/previews, read-write: `.
    fn prefix(&self, mounted: &Mounted<'_>) -> Shown {
        let (mount, volume) = (mounted.mount, &mounted.volume);
        let line = Shown::words(match volume.driver {
            None => "mounts managed volume ",
            Some(_) => "mounts Docker volume ",
        });
        let line = match volume.birth {
            Some(birth) => line.and_text(&birth.name),
            None => line.and_text(mounted.physical.as_str()),
        };
        let mut line = line.and_words(" at ").and_text(mount.target.as_str());
        if let Some(subpath) = &mount.subpath {
            line = line.and_words(", subpath ").and_text(subpath);
        }
        if mount.no_copy {
            line = line.and_words(", no initial copy");
        }
        if !volume.labels.is_empty() {
            line = line.and_words(", labels ").and_value(volume.labels);
        }
        if let Some(driver) = volume
            .driver
            .filter(|driver| driver.name() != "local" || !driver.options().is_empty())
        {
            line = line.and_words(", driver ").and_value(driver);
        }
        line.and_words(match mount.read_only {
            true => ", read-only: ",
            false => ", read-write: ",
        })
    }

    /// The data `mounted` holds, with `witness` before the name Ployz Cloud gives it.
    fn data(&self, mounted: &Mounted<'_>, witness: Shown) -> Shown {
        let name = mounted.volume.name;
        let called = self.volumes.get(name).map(|planned| planned.name.as_str());
        match mounted.volume.birth {
            Some(_) if self.is_minted(mounted) => Shown::words("a new volume").and(witness),
            Some(birth) => calls(
                self.made(birth),
                called.filter(|called| *called != birth.name),
            )
            .and(witness),
            None => calls(Shown::words(LEGACY), called).and(witness),
        }
    }

    /// What `mounted` says against the approved version and the listed Containers.
    fn review(
        &self,
        against: Against<'_>,
        spec: &RequestedServiceSpec,
        mounted: &Mounted<'_>,
    ) -> Result<Said, BirthError> {
        let (service, target, held) = (&spec.name, mounted.mount.target.as_str(), against.held);
        let mine: Vec<&HeldContainer> = held
            .into_iter()
            .flat_map(|held| &held.containers)
            .filter(|container| container.service == *service)
            .collect();
        let complete = held.is_some_and(|held| held.unlisted.is_empty());
        let base = match against.before.get(service) {
            Some(Before::Approved(base)) => Some(base),
            _ => None,
        };
        let was = base.map_or_else(Vec::new, |base| mounts_of(self.namespace, &base.spec));
        let at_target = was
            .iter()
            .find(|was| was.mount.target == mounted.mount.target);
        if let Some(birth) = mounted.volume.birth
            && was.iter().any(|old| {
                old.physical == mounted.physical
                    && old.volume.birth.is_some_and(|approved| {
                        approved.nonce == birth.nonce
                            && (approved.first_on, approved.restored)
                                != (birth.first_on, birth.restored)
                    })
            })
        {
            return Err(BirthError::Retargeted(mounted.physical.clone()));
        }
        if self.is_minted(mounted) {
            let replaced = base.is_some_and(|base| holds_at(&base.spec, target))
                || mine
                    .iter()
                    .any(|container| container.mounts.contains_key(target));
            let moved = self
                .volumes
                .get(mounted.volume.name)
                .is_some_and(|planned| planned.moved);
            return Ok(match (replaced, complete) {
                (true, _) if moved => Said::Asked(
                    Shown::text(service.as_str())
                        .and_words(" moves with its data at ")
                        .and_text(target)
                        .and_words(", in a new volume."),
                ),
                (true, _) => Said::Asked(
                    Shown::words("a new volume in place of the data at ")
                        .and_text(target)
                        .and_words(". That data stays, but ")
                        .and_text(service.as_str())
                        .and_words(" no longer sees it."),
                ),
                (false, true) => Said::Told(Shown::words("a new volume")),
                (false, false) => Said::Asked(Shown::words("a new volume").and(unseen(held))),
            });
        }
        let holders = held.and_then(|held| held.holders(mounted));
        let sources = held.and_then(|held| held.sources(mounted));
        let seen = match (&holders, &sources, held) {
            (Some(holders), _, _) => holders.witness(),
            (None, Some(sources), _) => Shown::words(", a move of the data ")
                .and(sources.names())
                .and_words(sources.verb(" mounts", " mount")),
            (None, None, Some(_)) => Shown::words(", that no server lists a container using"),
            (None, None, None) => Shown::default(),
        }
        .and(unseen(held));
        if mounted.volume.birth.is_none() {
            let named = || was.iter().filter(|was| was.physical == mounted.physical);
            let refused = |why| BirthError::Legacy {
                service: service.clone(),
                volume: mounted.physical.clone(),
                why,
            };
            if named().any(|was| was.volume.birth.is_some()) {
                return Err(refused(Unvouched::Unbirthed));
            }
            if named().next().is_none() {
                return match (holders, held) {
                    (Some(_), _) => Ok(Said::Asked(self.data(mounted, seen))),
                    (None, None) => Err(refused(Unvouched::Unasked)),
                    (None, Some(held)) => {
                        Err(refused(Unvouched::Unused(Box::new(held.unlisted.clone()))))
                    }
                };
            }
        }
        let agrees = |container: &&HeldContainer| {
            mounted.is(container.mounts.get(target).and_then(Option::as_ref))
        };
        let current =
            complete && mine.iter().any(|container| container.running) && mine.iter().all(agrees);
        if let Some(base) = base {
            match at_target {
                Some(was) if was.same_data(mounted) => {
                    let settings = |mounted: &Mounted<'_>| {
                        let mount = mounted.mount;
                        (mount.read_only, mount.no_copy, mount.subpath.clone())
                    };
                    return Ok(if was.volume.driver != mounted.volume.driver {
                        Said::Asked(Shown::words("the data you approved, on another driver"))
                    } else if !current {
                        Said::Asked(self.stale(base, service, !mine.iter().all(agrees), held))
                    } else if settings(was) == settings(mounted)
                        && was.volume.labels == mounted.volume.labels
                    {
                        Said::Kept(base.signed_at)
                    } else {
                        Said::Told(Shown::words("the data you approved"))
                    });
                }
                Some(was) => return Ok(Said::Asked(self.different(was, mounted))),
                None if current && was.iter().any(|was| was.same_data(mounted)) => {
                    return Ok(Said::Told(Shown::words("the data you approved")));
                }
                None => {}
            }
        }
        Ok(Said::Asked(self.data(mounted, seen)))
    }

    /// `the data of your version signed 1 Oct 09:00 UTC`, and that a listed Container of
    /// `service` `disagrees`, or that `service` may not use it now.
    fn stale(
        &self,
        base: &Approved,
        service: &ServiceName,
        disagrees: bool,
        held: Option<&Held>,
    ) -> Shown {
        let then =
            Shown::words("the data of your version signed ").and(when(base.signed_at, self.now));
        match disagrees {
            true => then
                .and_words(", not what a container of ")
                .and_text(service.as_str())
                .and_words(" mounts"),
            false => then
                .and_words(", which ")
                .and_text(service.as_str())
                .and_words(" may not use now")
                .and(unseen(held)),
        }
    }

    /// `different data than the version you approved: was …, now …`. When the two read
    /// the same, each carries a prefix of its origin long enough to tell them apart.
    fn different(&self, was: &Mounted<'_>, now: &Mounted<'_>) -> Shown {
        let (mut then, mut later) = (self.named(was), self.named(now));
        if then == later {
            let origins = [was, now].map(|mounted| {
                mounted
                    .origin()
                    .map(|origin| origin.to_string())
                    .unwrap_or_default()
            });
            let [one, two] = &origins;
            let length = (6..64).find(|length| one.get(..*length) != two.get(..*length));
            let short = |origin: &str| {
                origin
                    .get(..length.unwrap_or(64))
                    .unwrap_or(origin)
                    .to_owned()
            };
            then = then.and_words(" #").and_text(&short(one));
            later = later.and_words(" #").and_text(&short(two));
        }
        Shown::words("different data than the version you approved: was ")
            .and(then)
            .and_words(", now ")
            .and(later)
    }

    /// `previews, 3 Nov 14:02 UTC`, or the name data from before births has on its Servers.
    fn named(&self, mounted: &Mounted<'_>) -> Shown {
        match mounted.volume.birth {
            Some(birth) if birth.is_preview() => Shown::text(&birth.name),
            Some(birth) => Shown::text(&birth.name)
                .and_words(", ")
                .and(when(birth.made_at, self.now)),
            None => Shown::text(mounted.physical.as_str()),
        }
    }

    /// `data made as previews, 3 Nov 14:02 UTC, 16 days ago`.
    fn made(&self, birth: &VolumeBirth) -> Shown {
        if birth.is_preview() {
            return Shown::words("this preview's own data");
        }
        let made = Shown::words("data made as ")
            .and_text(&birth.name)
            .and_words(", ")
            .and(when(birth.made_at, self.now));
        let ago = self
            .now
            .as_millis()
            .checked_sub(birth.made_at.as_millis())
            .map(|millis| millis / 86_400_000);
        match ago {
            Some(0) => made.and_words(", today"),
            Some(1) => made.and_words(", 1 day ago"),
            Some(days) => made
                .and_words(", ")
                .and_text(&days.to_string())
                .and_words(" days ago"),
            None => made,
        }
    }
}

const LEGACY: &str = "data from before this version of Ployz recorded where data began";
const UNASKED: &str = "your servers' containers weren't checked";

/// `3 Nov 14:02 UTC`, with the year when it isn't `now`'s.
fn when(at: Timestamp, now: Timestamp) -> Shown {
    let mut shown = Shown::default();
    for (index, part) in at.day_and_time(now).split(' ').enumerate() {
        if index > 0 {
            shown = shown.and_words(" ");
        }
        shown = shown.and_text(part);
    }
    shown
}

/// The Services that mount one Volume's data: every running one when any runs, else every
/// stopped one.
pub(super) struct Holders<'a> {
    services: BTreeSet<&'a str>,
    running: bool,
}

impl<'a> Holders<'a> {
    /// `None` when `seen`, each a Container's Service and whether it runs, is empty.
    pub(super) fn of(seen: impl Iterator<Item = (&'a str, bool)>) -> Option<Self> {
        let (running, stopped): (Vec<_>, Vec<_>) = seen.partition(|(_, running)| *running);
        let picked = if running.is_empty() {
            &stopped
        } else {
            &running
        };
        let services: BTreeSet<&str> = picked.iter().map(|(service, _)| *service).collect();
        (!services.is_empty()).then_some(Self {
            services,
            running: !running.is_empty(),
        })
    }

    fn verb(&self, one: &'static str, many: &'static str) -> &'static str {
        if self.services.len() == 1 { one } else { many }
    }

    fn names(&self) -> Shown {
        let mut names = Shown::default();
        for (index, service) in self.services.iter().enumerate() {
            let gap = match index {
                0 => "",
                last if last + 1 == self.services.len() => " and ",
                _ => ", ",
            };
            names = names.and_words(gap).and_text(service);
        }
        names
    }

    /// `, that db uses now`, or `, that a container of db mounts` when none runs.
    pub(super) fn witness(&self) -> Shown {
        let (before, after) = match self.running {
            true => ("", self.verb(" uses now", " use now")),
            false => (
                self.verb("a container of ", "containers of "),
                self.verb(" mounts", " mount"),
            ),
        };
        Shown::words(", that ")
            .and_words(before)
            .and(self.names())
            .and_words(after)
    }
}

fn unseen(held: Option<&Held>) -> Shown {
    match held {
        None => Shown::words("; ").and_words(UNASKED),
        Some(held) => held.unlisted.shown(),
    }
}

fn stopped(names: &[&str]) -> Shown {
    match names {
        [] => Shown::default(),
        names => Shown::words("; Docker isn't running on ")
            .and(Shown::list(names.iter().map(|name| Shown::text(name))))
            .and_words(". Start it there with ")
            .and_text(crate::START_DOCKER),
    }
}

fn silent(names: &[&str]) -> Shown {
    match names {
        [] => Shown::default(),
        names => Shown::words("; ")
            .and(Shown::list(names.iter().map(|name| Shown::text(name))))
            .and_words(
                " is up, but its ployzd isn't answering. If ployzd stopped, start it there with ",
            )
            .and_text(crate::START_PLOYZD),
    }
}

fn full(names: &[&str]) -> Shown {
    match names {
        [] => Shown::default(),
        names => Shown::words("; the disk is full on ")
            .and(Shown::list(names.iter().map(|name| Shown::text(name))))
            .and_words(". Free space there, then deploy again"),
    }
}

fn reported_full(names: &[&str]) -> Shown {
    match names {
        [] => Shown::default(),
        names => Shown::words("; no answer from ")
            .and(Shown::list(names.iter().map(|name| Shown::text(name))))
            .and_words(", whose disk was nearly full when it last reported. If that's why, free space there, then deploy again"),
    }
}

/// `; no answer from web-2. Try again when it answers, or remove it with `ployz server rm``,
/// or nothing when every Server answered.
fn missing(unanswered: &[&str]) -> Shown {
    match unanswered {
        [] => Shown::default(),
        names => Shown::words("; no answer from ")
            .and(Shown::list(names.iter().map(|name| Shown::text(name))))
            .and_words(". Try again when it answers, or remove it with `ployz server rm`"),
    }
}

/// One mount of a managed or Docker volume, with the name its Servers know the volume by.
struct Mounted<'a> {
    mount: &'a ServiceMount,
    volume: Lined<'a>,
    physical: DockerVolumeName,
}

impl Mounted<'_> {
    fn origin(&self) -> Option<VolumeOrigin> {
        VolumeOrigin::expected(self.volume.birth, &self.physical).ok()
    }

    /// Whether a Container's mount, `held`, holds this mount's data.
    fn is(&self, held: Option<&(DockerVolumeName, VolumeOrigin)>) -> bool {
        held.is_some_and(|(physical, origin)| {
            *physical == self.physical && self.origin().as_ref() == Some(origin)
        })
    }

    fn same_data(&self, other: &Mounted<'_>) -> bool {
        match (self.volume.birth, other.volume.birth) {
            (Some(one), Some(two)) => one == two,
            (None, None) => self.physical == other.physical,
            _ => false,
        }
    }
}

/// Each mount of `spec` a managed or Docker volume backs, in order.
fn mounts_of<'a>(namespace: &Namespace, spec: &'a RequestedServiceSpec) -> Vec<Mounted<'a>> {
    let graph = spec.volume_graph();
    graph
        .mounts()
        .iter()
        .filter_map(|mount| {
            let volume = Lined::of(graph.volume_for(mount).source.kind())?;
            Some(Mounted {
                mount,
                physical: namespace.volume_name(volume.name),
                volume,
            })
        })
        .collect()
}

/// Whether `spec` mounts data at `target`.
fn holds_at(spec: &RequestedServiceSpec, target: &str) -> bool {
    let graph = spec.volume_graph();
    (graph.mounts().iter()).any(|mount| {
        mount.target.as_str() == target && holds_data(graph.volume_for(mount).source.kind())
    })
}

/// `mounts external Docker volume customer-db at /archive, read-write: data from outside
/// Ployz`, or the same for a host path, when `mount` uses data Ployz didn't make.
fn outside(mount: &ServiceMount, source: &RawVolumeSource) -> Option<Shown> {
    let line = match source {
        RawVolumeSource::External { name } => {
            Shown::words("mounts external Docker volume ").and_text(name.as_str())
        }
        RawVolumeSource::Bind { machine_path, .. } => {
            Shown::words("mounts host path ").and_text(machine_path.as_str())
        }
        RawVolumeSource::Ordinary { .. }
        | RawVolumeSource::Provisioned { .. }
        | RawVolumeSource::Tmpfs { .. } => return None,
    };
    let mut line = line.and_words(" at ").and_text(mount.target.as_str());
    if let Some(subpath) = &mount.subpath {
        line = line.and_words(", subpath ").and_text(subpath);
    }
    Some(line.and_words(match mount.read_only {
        true => ", read-only: data from outside Ployz",
        false => ", read-write: data from outside Ployz",
    }))
}

/// Whether a mount of `source` holds data a new volume in its place hides: any but a tmpfs.
fn holds_data(source: &RawVolumeSource) -> bool {
    !matches!(source, RawVolumeSource::Tmpfs { .. })
}

/// `shown`, then the name Ployz Cloud gives the Volume, when it gives one.
fn calls(shown: Shown, called: Option<&str>) -> Shown {
    match called {
        Some(called) => shown
            .and_words(" (Ployz Cloud calls it ")
            .and_text(called)
            .and_words(")"),
        None => shown,
    }
}

/// A managed or Docker volume a mount's line names, with the settings it signs.
struct Lined<'a> {
    name: &'a DockerVolumeName,
    birth: Option<&'a VolumeBirth>,
    labels: &'a BTreeMap<String, String>,
    /// A Docker volume's driver; `None` for a managed volume.
    driver: Option<&'a VolumeDriver>,
}

impl<'a> Lined<'a> {
    fn of(source: &'a RawVolumeSource) -> Option<Self> {
        match source {
            RawVolumeSource::Ordinary {
                name,
                driver,
                labels,
                birth,
            } => Some(Self {
                name,
                birth: birth.as_ref(),
                labels,
                driver: Some(driver),
            }),
            RawVolumeSource::Provisioned {
                name,
                labels,
                birth,
                ..
            } => Some(Self {
                name,
                birth: birth.as_ref(),
                labels,
                driver: None,
            }),
            RawVolumeSource::External { .. }
            | RawVolumeSource::Bind { .. }
            | RawVolumeSource::Tmpfs { .. } => None,
        }
    }
}

#[cfg(test)]
#[path = "birth_tests.rs"]
pub(crate) mod tests;
