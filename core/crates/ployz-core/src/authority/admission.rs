//! Which specs a Machine runs only signed: the ones that reach data.
//!
//! A spec reaches data when its Container would open a Sealed value, mount a Volume,
//! reach its Machine beyond its own Environment, or run an image pulled with a login.
//! Anything else gets nothing Cloud does not already hold, so Cloud may run it alone.

use crate::Admission;
use crate::MachineId;
use crate::Namespace;
use crate::PreviewNamespace;
use crate::PreviewRefusal;
use std::fmt;

use super::deploy::{Creation, host_reach};
use crate::{EnvValue, RawVolumeSource, RequestedServiceSpec};

/// What a spec reaches that makes a Machine run it only signed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DataReach {
    /// It opens a Sealed value.
    Sealed,
    /// It mounts a Volume.
    Volume,
    /// It reaches its Machine beyond its own Environment.
    Host,
    /// Its image is pulled with a registry login.
    ImageLogin,
}

impl fmt::Display for DataReach {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Sealed => "opens a secret",
            Self::Volume => "mounts a volume",
            Self::Host => "reaches its server",
            Self::ImageLogin => "pulls its image with a login",
        })
    }
}

/// What `creation` reaches that needs a signature, or `None` when it reaches no data.
/// `image_login` says the request carries a registry login for its image.
#[must_use]
pub fn needs_signature(creation: Creation<'_>, image_login: bool) -> Option<DataReach> {
    reach(&creation.spec.to_requested(), image_login)
}

/// What `spec` reaches that needs a signature, or `None` when it reaches no data: the one
/// rule a Server admits by and the Config Store asks a person to sign by. `image_login`
/// says its image is pulled with a registry login.
///
/// A hook's Sealed values count for the Service's own Container too, and a Volume counts
/// whether or not the Container mounts it: the spec is signed whole.
#[must_use]
pub fn reach(spec: &RequestedServiceSpec, image_login: bool) -> Option<DataReach> {
    let hook = spec.pre_deploy.as_ref();
    let sealed = spec
        .container
        .environment
        .values()
        .chain(hook.into_iter().flat_map(|hook| hook.environment.values()))
        .any(EnvValue::is_sealed);
    if sealed {
        return Some(DataReach::Sealed);
    }
    let volume = spec
        .volume_graph()
        .volumes()
        .iter()
        .any(|volume| !matches!(volume.source.kind(), RawVolumeSource::Tmpfs { .. }));
    if volume {
        return Some(DataReach::Volume);
    }
    if !host_reach(spec).is_empty() {
        return Some(DataReach::Host);
    }
    image_login.then_some(DataReach::ImageLogin)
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

#[cfg(test)]
#[path = "admission_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "preview_admission_tests.rs"]
mod preview_tests;
