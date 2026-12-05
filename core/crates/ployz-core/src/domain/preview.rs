//! Preview Namespaces, which a pull request's preview deploys into, and what a Server admits
//! in one. The Namespace names the one Server that may hold its Containers and data, so no
//! second Server ever holds the same preview.

use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::{
    Admission, ContainerPath, DockerVolumeName, MachineId, Namespace, RawVolumeSource,
    RequestedServiceSpec, TrashId, VolumeBirth, VolumeOrigin,
    authority::{RuleId, canonical::Timestamp, deploy::host_reach},
    separation::{PREVIEW_BIRTH, PREVIEW_HOME},
    value::{hex_newtype, is_lower_hex},
};

hex_newtype!(
    /// The Server a preview Namespace names: the first 4 bytes of a hash of its Machine ID.
    PreviewHome, "preview home", 4, ""
);

impl PreviewHome {
    #[must_use]
    pub fn of(machine: &MachineId) -> Self {
        let digest: [u8; 32] = Sha256::new()
            .chain_update(PREVIEW_HOME)
            .chain_update(machine.as_str())
            .finalize()
            .into();
        let (home, _) = digest.split_first_chunk().expect("a digest holds 4 bytes");
        Self::from_bytes(*home)
    }
}

/// A Namespace of the exact form `pv-<16 hex rule>-<8 hex home>-<8 hex nonce>`. Any other
/// Namespace, one that only starts with `pv-` included, is an ordinary one.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PreviewNamespace {
    namespace: Namespace,
    home: PreviewHome,
}

impl PreviewNamespace {
    /// `namespace` as a preview Namespace, or `None` when it isn't of the exact form.
    #[must_use]
    pub fn of(namespace: &Namespace) -> Option<Self> {
        let mut parts = namespace.as_str().strip_prefix("pv-")?.split('-');
        let (rule, home, nonce) = (parts.next()?, parts.next()?, parts.next()?);
        if parts.next().is_some() || !is_lower_hex(rule, 16) || !is_lower_hex(nonce, 8) {
            return None;
        }
        Some(Self {
            namespace: namespace.clone(),
            home: PreviewHome::parse(home).ok()?,
        })
    }

    /// A new preview of `rule` homed on `home`: the Namespace a pull request's preview
    /// gets when it opens, with `nonce` keeping each opening apart.
    #[must_use]
    pub fn mint(rule: &RuleId, home: &MachineId, nonce: [u8; 4]) -> Self {
        let rule = rule.to_string();
        let home = PreviewHome::of(home);
        let nonce = PreviewHome::from_bytes(nonce);
        let namespace = Namespace::parse(format!("pv-{}-{home}-{nonce}", &rule[..16]))
            .expect("hex and hyphens make a Namespace");
        Self { namespace, home }
    }

    #[must_use]
    pub fn namespace(&self) -> &Namespace {
        &self.namespace
    }

    /// Whether `machine` is the one Server this preview may run on.
    #[must_use]
    pub fn homed_on(&self, machine: &MachineId) -> bool {
        self.home == PreviewHome::of(machine)
    }

    /// The origin of `physical` when this preview made it: what a Docker Volume of this
    /// Namespace carries when its data was born here for the preview, and `None` for a name
    /// outside the Namespace.
    #[must_use]
    pub fn own_origin(&self, physical: &str) -> Option<VolumeOrigin> {
        VolumeOrigin::of(&self.birth(self.logical(physical)?)).ok()
    }

    /// The preview whose Docker Volume `physical` is, if any.
    #[must_use]
    pub fn holding(physical: &DockerVolumeName) -> Option<Self> {
        let (namespace, _) = physical.as_str().split_once('_')?;
        Self::of(&Namespace::parse(namespace).ok()?)
    }

    /// Refuse this preview on any Server but its home.
    ///
    /// # Errors
    /// Returns [`PreviewRefusal::Elsewhere`] on a Server the Namespace doesn't name.
    pub fn admit_on(&self, machine: &MachineId) -> Result<(), PreviewRefusal> {
        if self.homed_on(machine) {
            Ok(())
        } else {
            Err(PreviewRefusal::Elsewhere {
                namespace: self.namespace.clone(),
            })
        }
    }

    /// The birth of the preview's Volume `logical`, as its drafts name it: derived from the
    /// two names alone, so every Deploy of the preview mounts the same empty Volume, and no
    /// signer's random nonce ever matches it. It has no time of its own, so it is shown as
    /// the preview's own data rather than by when it was made.
    #[must_use]
    pub fn birth(&self, logical: &str) -> VolumeBirth {
        let digest: [u8; 32] = Sha256::new()
            .chain_update(PREVIEW_BIRTH)
            .chain_update(self.namespace.as_str())
            .chain_update(b"\0")
            .chain_update(logical)
            .finalize()
            .into();
        let (nonce, _) = digest.split_first_chunk().expect("a digest holds 16 bytes");
        VolumeBirth {
            namespace: self.namespace.clone(),
            name: logical.to_owned(),
            made_at: Timestamp::from_millis(0).expect("zero is a time"),
            nonce: crate::BirthNonce::from_bytes(*nonce),
        }
    }

    /// The name the preview's drafts give `physical`, when it is a Docker Volume of this
    /// Namespace.
    fn logical<'a>(&self, physical: &'a str) -> Option<&'a str> {
        physical
            .strip_prefix(self.namespace.as_str())
            .and_then(|declared| declared.strip_prefix('_'))
            .filter(|declared| !declared.is_empty())
    }
}

impl VolumeBirth {
    /// Whether this is the birth a preview Namespace derives for its own Volume.
    #[must_use]
    pub fn is_preview(&self) -> bool {
        PreviewNamespace::of(&self.namespace)
            .is_some_and(|preview| preview.birth(&self.name) == *self)
    }
}

/// Why a Server refused a Container or data in a preview Namespace.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum PreviewRefusal {
    #[error("Preview {namespace} runs on another Server, so this one holds none of it.")]
    Elsewhere { namespace: Namespace },
    #[error("A preview runs only signed Containers.")]
    Unsigned,
    #[error("A preview can't reach its Server, and this one asks for {what}.")]
    HostReach { what: String },
    #[error("A preview mounts no data from outside it, and what it mounts at {target} is.")]
    Outside { target: ContainerPath },
    #[error(
        "A preview mounts only Volumes it made, and the one at {target} is a Volume this preview didn't make."
    )]
    NotItsOwn { target: ContainerPath },
    #[error("The image keeps data at {target}, which isn't a path a preview can mount a tmpfs at.")]
    ImageVolume { target: String },
    #[error("Docker didn't say which image {image} is, so a preview doesn't run it.")]
    ImageUnidentified { image: String },
    #[error(
        "The Container this start made earlier runs another image than {image} names now, so a preview doesn't start it."
    )]
    ImageChanged { image: String },
    #[error(
        "This Server lists no readable Trash entry {id}, so it can't tell whose data it holds and restores nothing."
    )]
    UnreadTrash { id: String },
    #[error("Preview {namespace} is closed on this Server, so it runs and receives nothing more.")]
    Closed { namespace: Namespace },
    #[error("This Server never ran preview {namespace}, so it has nothing of it to close.")]
    NeverOpened { namespace: Namespace },
}

/// Close preview `namespace` on its home Server: its Containers removed, the Volumes it made
/// destroyed, any other data of its Docker Volumes moved to the Trash.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ClosePreviewRequest {
    pub namespace: Namespace,
}

/// List the previews this Server holds open.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListPreviewsRequest {}

/// The previews this Server ran and hasn't closed, which Cloud checks against what it
/// holds open.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct PreviewsHeld {
    #[serde(default)]
    pub open: Vec<Namespace>,
    /// Those whose Close began and didn't finish, which only another Close finishes.
    #[serde(default)]
    pub closing: Vec<Namespace>,
}

/// What a Close took off this Server, and what it left.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct PreviewClosed {
    /// Docker Volumes whose data the preview made, destroyed.
    #[serde(default)]
    pub destroyed: Vec<DockerVolumeName>,
    /// Docker Volumes holding data from elsewhere, moved to the Trash.
    #[serde(default)]
    pub trashed: Vec<PreviewTrashed>,
    /// Docker Volumes of the Namespace that no Ployz Pool holds, kept as they are.
    #[serde(default)]
    pub kept: Vec<DockerVolumeName>,
}

/// A copy of a preview's Docker Volume that a Close moved to the Trash.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PreviewTrashed {
    pub name: DockerVolumeName,
    pub id: TrashId,
}

/// Refuse a Container in a preview Namespace unless this Server is its home, a person's
/// signature or rule admitted it, it reaches nothing of its Server, and it mounts only tmpfs
/// and the preview's own Provisioned Volumes, each with its preview birth. A Container in
/// any other Namespace passes.
///
/// Config mounts are the one exception: each binds read only a file this Server wrote from
/// the signed spec itself, so it carries nothing from outside the preview.
///
/// # Errors
/// Returns the first [`PreviewRefusal`] that holds.
pub fn admit_preview(
    machine: &MachineId,
    namespace: &Namespace,
    admission: Admission,
    spec: &RequestedServiceSpec,
) -> Result<(), PreviewRefusal> {
    let Some(preview) = PreviewNamespace::of(namespace) else {
        return Ok(());
    };
    preview.admit_on(machine)?;
    // What the spec asks is refused before who sent it: no signature makes it a preview's.
    let volumes = spec.volume_graph();
    for mount in volumes.mounts() {
        let target = || mount.target.clone();
        match volumes.volume_for(mount).source.kind() {
            RawVolumeSource::Tmpfs { .. } => {}
            RawVolumeSource::Provisioned {
                name,
                birth: Some(birth),
                ..
            } if preview
                .logical(name.as_str())
                .is_some_and(|logical| *birth == preview.birth(logical)) => {}
            RawVolumeSource::Bind { .. } | RawVolumeSource::External { .. } => {
                return Err(PreviewRefusal::Outside { target: target() });
            }
            RawVolumeSource::Provisioned { .. } | RawVolumeSource::Ordinary { .. } => {
                return Err(PreviewRefusal::NotItsOwn { target: target() });
            }
        }
    }
    if let Some(what) = host_reach(spec).first() {
        return Err(PreviewRefusal::HostReach {
            what: what.to_string(),
        });
    }
    match admission {
        Admission::Signed => Ok(()),
        Admission::Free => Err(PreviewRefusal::Unsigned),
    }
}

/// The `VOLUME` paths a preview's image declares that no mount of `spec` covers, where its
/// Server mounts a tmpfs: Docker would make an anonymous Volume there, which no preview
/// birth names and a Close would leave behind. `declared` is the image's `VOLUME` paths.
/// None outside a preview.
///
/// # Errors
/// Returns [`PreviewRefusal::ImageVolume`] for a declared path no tmpfs can mount at.
pub fn uncovered_image_volumes<'a>(
    namespace: &Namespace,
    spec: &RequestedServiceSpec,
    declared: impl IntoIterator<Item = &'a str>,
) -> Result<Vec<ContainerPath>, PreviewRefusal> {
    if PreviewNamespace::of(namespace).is_none() {
        return Ok(Vec::new());
    }
    let mounted = spec
        .mounts()
        .iter()
        .map(|mount| &mount.target)
        .chain(
            spec.config_mounts()
                .iter()
                .filter_map(|mount| mount.target.as_ref()),
        )
        .collect::<Vec<_>>();
    let mut uncovered = Vec::new();
    for path in declared {
        let parsed = ContainerPath::parse(path.trim_end_matches('/')).map_err(|_| {
            PreviewRefusal::ImageVolume {
                target: path.to_owned(),
            }
        })?;
        if !mounted.contains(&&parsed) && !uncovered.contains(&parsed) {
            uncovered.push(parsed);
        }
    }
    Ok(uncovered)
}

/// Refuse data arriving into the Docker Volume `physical` when it belongs to a preview
/// whose home is another Server.
///
/// # Errors
/// Returns [`PreviewRefusal::Elsewhere`] for another Server's preview.
pub fn admit_preview_arrival(
    machine: &MachineId,
    physical: &DockerVolumeName,
) -> Result<(), PreviewRefusal> {
    PreviewNamespace::holding(physical).map_or(Ok(()), |preview| preview.admit_on(machine))
}

#[cfg(test)]
#[path = "preview_tests.rs"]
mod tests;
