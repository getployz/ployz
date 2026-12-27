//! Service storage declarations and machine-local Docker Volume observations.

use std::{collections::BTreeMap, num::NonZeroU64};

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use sha2::{Digest as _, Sha256};

use crate::ProvisionedVolumeMaximumBytes;

use crate::{
    BindPropagation, BindRecursive, ContainerPath, DockerVolumeId, DockerVolumeName, MachinePath,
    Namespace, ServiceVolumeReference, ValueError,
    canonical::{self, CanonicalError, Timestamp},
    labels,
    value::hex_newtype,
};

/// Where a Volume's data began. The signer mints it in the approval that first mounts the
/// Volume, and nothing else makes one.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields, remote = "Self")]
pub struct VolumeBirth {
    pub namespace: Namespace,
    /// The Volume's name in the draft the signer approved.
    pub name: String,
    pub made_at: Timestamp,
    pub nonce: BirthNonce,
    /// The Server whose data from before births this birth names, which it stamps on that
    /// data in place of beginning new data.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub adopts: Option<crate::MachineId>,
    /// Only this Machine may start the first writer of new or restored exclusive data.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub first_on: Option<crate::MachineId>,
    /// A restored Volume must start from the landed copy. Older births omit this flag.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(optional, as = "Option<bool>")]
    pub restored: bool,
}

impl Serialize for VolumeBirth {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.validate().map_err(serde::ser::Error::custom)?;
        Self::serialize(self, serializer)
    }
}

impl<'de> Deserialize<'de> for VolumeBirth {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let birth = Self::deserialize(deserializer)?;
        birth.validate().map_err(serde::de::Error::custom)?;
        Ok(birth)
    }
}

impl VolumeBirth {
    fn validate(&self) -> Result<(), &'static str> {
        if self.adopts.is_some() && self.first_on.is_some() {
            return Err("a Volume cannot both adopt existing data and start fresh");
        }
        if self.restored && self.first_on.is_none() {
            return Err("a restored Volume names the Server its copy lands on");
        }
        Ok(())
    }

    /// Whether this birth authorizes a restore on `machine`.
    #[must_use]
    pub fn restores_onto(&self, machine: crate::MachineId) -> bool {
        self.restored && self.first_on == Some(machine) && self.adopts.is_none()
    }

    /// The nonce of a Volume a move fills with `source`'s data, so the birth a person
    /// signs says which data the Volume continues. A new Volume's random nonce never is.
    #[must_use]
    pub fn moved_nonce(source: &VolumeOrigin) -> BirthNonce {
        let digest: [u8; 32] = Sha256::new()
            .chain_update(b"ployz.volume.moved.v1\0")
            .chain_update(source.0)
            .finalize()
            .into();
        let (nonce, _) = digest.split_first_chunk().expect("a digest holds 16 bytes");
        BirthNonce::from_bytes(*nonce)
    }

    /// Whether a move to this Volume is what a person signed for the data of `source`.
    #[must_use]
    pub fn continues(&self, source: &VolumeOrigin) -> bool {
        self.nonce == Self::moved_nonce(source)
    }
}

hex_newtype!(
    /// The 16 random bytes that set one birth apart from every other.
    BirthNonce, "birth nonce", 16, "", "32 lowercase hex digits"
);
hex_newtype!(
    /// What every copy of one Volume carries, on its datasets as `ployz:origin` and on its
    /// Docker Volume as the `ployz.origin` label. Data from before births has no value
    /// written anywhere and reads as [`VolumeOrigin::legacy`].
    VolumeOrigin, "volume origin", 32, "", "64 lowercase hex digits"
);

/// What opens the origin of every preview's own Volume.
pub const PREVIEW_ORIGIN_TAG: &[u8; 16] = b"ployz-preview-v1";

/// The send request header listing what the pulling Server claims, comma separated.
pub const CAPABILITIES_HEADER: &str = "ployz-capabilities";
/// The send reply header carrying the origin of a born copy. Legacy data sends none.
pub const ORIGIN_HEADER: &str = "ployz-origin";

impl VolumeOrigin {
    /// The origin of every copy of the Volume `birth` began. A preview's own Volume opens
    /// with [`PREVIEW_ORIGIN_TAG`], so its data reads as a preview's wherever it lands, and no
    /// birth a signer mints ever carries the tag by chance of its hash alone.
    ///
    /// # Errors
    /// Returns a [`CanonicalError`] when the birth has no canonical form.
    pub fn of(birth: &VolumeBirth) -> Result<Self, CanonicalError> {
        let body = canonical::to_canonical(birth)?;
        let origin = Self::hashed(b"born", body.as_bytes());
        if !birth.is_preview() {
            return Ok(origin);
        }
        let mut tagged = [0; 32];
        tagged[..16].copy_from_slice(PREVIEW_ORIGIN_TAG);
        tagged[16..].copy_from_slice(&origin.0[..16]);
        Ok(Self(tagged))
    }

    /// Whether this is the origin of a preview's own Volume.
    #[must_use]
    pub fn is_preview(&self) -> bool {
        self.0.starts_with(PREVIEW_ORIGIN_TAG)
    }

    /// The origin data from before births reads as, keyed by its physical name.
    #[must_use]
    pub fn legacy(physical: &DockerVolumeName) -> Self {
        Self::hashed(b"legacy", physical.as_str().as_bytes())
    }

    /// The origin a mount of `physical` expects: its birth's, or Legacy without one.
    ///
    /// # Errors
    /// Returns a [`CanonicalError`] when the birth has no canonical form.
    pub fn expected(
        birth: Option<&VolumeBirth>,
        physical: &DockerVolumeName,
    ) -> Result<Self, CanonicalError> {
        birth.map_or_else(|| Ok(Self::legacy(physical)), Self::of)
    }

    fn hashed(kind: &[u8], body: &[u8]) -> Self {
        let mut hasher = Sha256::new();
        for part in [
            crate::VOLUME_ORIGIN_CAPABILITY.as_bytes(),
            b"\0",
            kind,
            b"\0",
            body,
        ] {
            hasher.update(part);
        }
        Self(hasher.finalize().into())
    }
}

/// The `ployz.origins` label of a Container: the origin each named-volume mount expects,
/// by physical name, as canonical JSON. A Container without it expects Legacy everywhere.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct MountOrigins(BTreeMap<DockerVolumeName, VolumeOrigin>);

impl MountOrigins {
    /// The origins `graph`'s named-volume mounts expect, Legacy ones included, or `None`
    /// when it has none. Docker fills a label a create leaves out from the image's, so a
    /// Container with a named mount always carries its own.
    ///
    /// # Errors
    /// Returns a [`CanonicalError`] when a birth has no canonical form.
    pub fn of(graph: &crate::ResolvedServiceVolumeGraph) -> Result<Option<Self>, CanonicalError> {
        let mut origins = BTreeMap::new();
        for mount in graph.mounts() {
            let source = &graph.volume_for(mount).source;
            let Some(name) = source.docker_volume_name() else {
                continue;
            };
            origins.insert(name.clone(), VolumeOrigin::expected(source.birth(), name)?);
        }
        Ok((!origins.is_empty()).then_some(Self(origins)))
    }

    /// The label's value.
    ///
    /// # Errors
    /// Returns a [`CanonicalError`] when the map has no canonical form.
    pub fn label(&self) -> Result<String, CanonicalError> {
        canonical::to_canonical(self)
    }

    /// Reads a label written by [`Self::label`], refusing any other encoding of the map.
    ///
    /// # Errors
    /// Returns a [`CanonicalError`] unless `label` is the canonical JSON of such a map.
    pub fn parse(label: &str) -> Result<Self, CanonicalError> {
        canonical::from_canonical(label)
    }

    /// The origin the mount of `physical` expects; `None` for a name the label omits.
    #[must_use]
    pub fn get(&self, physical: &DockerVolumeName) -> Option<VolumeOrigin> {
        self.0.get(physical).copied()
    }
}

/// The value a `ployz-origin` reply header, or any other single origin on the wire,
/// carries: absent is Legacy, one well-formed value is born, anything else refuses.
///
/// # Errors
/// Returns a [`ValueError`] for more than one value or a malformed one.
pub fn single_origin<'value>(
    mut values: impl Iterator<Item = &'value str>,
) -> Result<Option<VolumeOrigin>, ValueError> {
    let Some(first) = values.next() else {
        return Ok(None);
    };
    if values.next().is_some() {
        return Err(ValueError::new(
            "volume origin",
            first,
            "one value, not several",
        ));
    }
    VolumeOrigin::parse(first).map(Some)
}

/// Whether a `ployz-capabilities` request header names `capability`.
#[must_use]
pub fn claims_capability<'value>(
    values: impl Iterator<Item = &'value str>,
    capability: &str,
) -> bool {
    values
        .flat_map(|value| value.split(','))
        .any(|claimed| claimed.trim() == capability)
}

/// A storage source declared under a service-local reference.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct ServiceVolume {
    pub reference: ServiceVolumeReference,
    pub source: VolumeSource,
}

/// A container mount that refers to a declared Service Volume by its local name.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct ServiceMount {
    /// Service-local Volume Reference to mount.
    pub volume: ServiceVolumeReference,
    /// Absolute path inside the container.
    pub target: ContainerPath,
    /// Mount the source read-only.
    #[serde(default)]
    pub read_only: bool,
    /// Disable Docker's initial copy into a named Volume for this mount.
    #[serde(default)]
    pub no_copy: bool,
    /// Mount only this Volume subdirectory.
    #[serde(default)]
    pub subpath: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case", tag = "kind")]
#[ts(rename = "VolumeSource")]
pub enum RawVolumeSource {
    Bind {
        machine_path: MachinePath,
        #[serde(default)]
        create_machine_path: bool,
        #[serde(default)]
        propagation: Option<BindPropagation>,
        #[serde(default)]
        recursive: Option<BindRecursive>,
    },
    /// A Docker Volume managed outside Ployz.
    External { name: DockerVolumeName },
    /// An ordinary Docker Volume managed by Ployz.
    Ordinary {
        name: DockerVolumeName,
        driver: VolumeDriver,
        #[serde(default)]
        labels: BTreeMap<String, String>,
        /// Absent for data from before births, which reads as Legacy.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        birth: Option<VolumeBirth>,
    },
    /// A bounded Docker Volume backed by a Machine Pool.
    Provisioned {
        /// Logical declaration name; immutable scoped views expose the physical name.
        name: DockerVolumeName,
        /// Required positive storage maximum.
        maximum_bytes: ProvisionedVolumeMaximumBytes,
        /// Labels applied when the Docker Volume is created.
        #[serde(default)]
        labels: BTreeMap<String, String>,
        /// Absent for data from before births, which reads as Legacy.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        birth: Option<VolumeBirth>,
    },
    Tmpfs {
        #[serde(default)]
        size_bytes: Option<u64>,
        #[serde(default)]
        mode: Option<u32>,
        #[serde(default)]
        options: Vec<Vec<String>>,
    },
}

/// A source admitted from a raw declaration, or retained from a resolved observation.
/// Its scoping state is private and cannot be asserted by a user-supplied label: the
/// wire form is the raw declaration, and observed scope travels only on
/// [`ResolvedVolumeSource`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(try_from = "RawVolumeSource", into = "RawVolumeSource")]
#[ts(as = "RawVolumeSource")]
pub struct VolumeSource {
    source: RawVolumeSource,
    scope: Option<ScopedVolumeSource>,
}

/// Checked Namespace and logical identity from which a physical name and owner labels derive.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct ScopedVolumeSource {
    namespace: Namespace,
    logical_name: DockerVolumeName,
}

impl ScopedVolumeSource {
    fn physical_name(&self) -> DockerVolumeName {
        self.namespace.volume_name(&self.logical_name)
    }
}

/// Admits a new declaration. A stored one decodes through [`VolumeSource::decoded`],
/// which leaves out the origin labels: a spec stored before they were reserved may hold
/// one as a user label.
impl TryFrom<RawVolumeSource> for VolumeSource {
    type Error = ValueError;
    fn try_from(source: RawVolumeSource) -> Result<Self, Self::Error> {
        Self::refuse_labels(&source, &[labels::VOLUME_ORIGIN, labels::VOLUME_ORIGINS])?;
        Self::decoded(source)
    }
}

/// A raw declaration is the only wire form; observed scope travels on the
/// resolved wire, never on a declaration.
impl From<VolumeSource> for RawVolumeSource {
    fn from(value: VolumeSource) -> Self {
        value.source
    }
}

impl VolumeSource {
    fn decoded(source: RawVolumeSource) -> Result<Self, ValueError> {
        Self::refuse_labels(&source, &[labels::MANAGED, labels::NAMESPACE])?;
        Ok(Self {
            source,
            scope: None,
        })
    }

    fn refuse_labels(source: &RawVolumeSource, reserved: &[&str]) -> Result<(), ValueError> {
        if let RawVolumeSource::Ordinary { labels, .. }
        | RawVolumeSource::Provisioned { labels, .. } = source
            && let Some(key) = labels.keys().find(|key| reserved.contains(&key.as_str()))
        {
            return Err(ValueError::new(
                "volume label",
                key.clone(),
                "a non-reserved user label",
            ));
        }
        Ok(())
    }

    /// The birth of a managed source; `None` for Legacy and for every other kind.
    #[must_use]
    pub fn birth(&self) -> Option<&VolumeBirth> {
        match self.kind() {
            RawVolumeSource::Ordinary { birth, .. }
            | RawVolumeSource::Provisioned { birth, .. } => birth.as_ref(),
            RawVolumeSource::External { .. }
            | RawVolumeSource::Bind { .. }
            | RawVolumeSource::Tmpfs { .. } => None,
        }
    }

    /// The origin a born source's datasets and Docker Volume carry; `None` for Legacy,
    /// which writes no value.
    fn born_origin(&self) -> Option<VolumeOrigin> {
        self.birth().map(|birth| {
            VolumeOrigin::of(birth).expect("a birth's fields all have a canonical form")
        })
    }

    /// Read the source's current physical shape without granting mutation of provenance.
    #[must_use]
    pub fn kind(&self) -> &RawVolumeSource {
        &self.source
    }

    #[must_use]
    pub fn docker_volume_name(&self) -> Option<&DockerVolumeName> {
        match self.kind() {
            RawVolumeSource::External { name }
            | RawVolumeSource::Ordinary { name, .. }
            | RawVolumeSource::Provisioned { name, .. } => Some(name),
            RawVolumeSource::Bind { .. } | RawVolumeSource::Tmpfs { .. } => None,
        }
    }

    /// Physical name of an ordinary or provisioned Docker Volume Ployz may create or destroy.
    #[must_use]
    pub fn managed_docker_volume_name(&self) -> Option<&DockerVolumeName> {
        match self.kind() {
            RawVolumeSource::Ordinary { name, .. } | RawVolumeSource::Provisioned { name, .. } => {
                Some(name)
            }
            RawVolumeSource::External { .. }
            | RawVolumeSource::Bind { .. }
            | RawVolumeSource::Tmpfs { .. } => None,
        }
    }

    /// Scope admitted declarations once; preserve imported observations' exact identity.
    pub fn scope_to_namespace(&mut self, namespace: &Namespace) {
        if self.scope.is_some() {
            return;
        }
        let name = match &mut self.source {
            RawVolumeSource::Ordinary { name, .. } | RawVolumeSource::Provisioned { name, .. } => {
                name
            }
            RawVolumeSource::External { .. }
            | RawVolumeSource::Bind { .. }
            | RawVolumeSource::Tmpfs { .. } => return,
        };
        let logical_name = name.clone();
        *name = namespace.volume_name(&logical_name);
        self.scope = Some(ScopedVolumeSource {
            namespace: namespace.clone(),
            logical_name,
        });
    }

    /// The name a managed source was declared under, before any scope.
    #[must_use]
    pub fn declared_name(&self) -> Option<&DockerVolumeName> {
        let name = self.managed_docker_volume_name()?;
        Some((self.scope.as_ref()).map_or(name, |scope| &scope.logical_name))
    }

    /// This source in the scope of `other`, a source of the same spec.
    #[must_use]
    pub fn scoped_as(mut self, other: &Self) -> Self {
        if let Some(scope) = &other.scope {
            self.scope_to_namespace(&scope.namespace);
        }
        self
    }

    /// Undoes [`Self::scope_to_namespace`].
    pub(crate) fn unscope(&mut self) {
        if let Some(scope) = self.scope.take()
            && let RawVolumeSource::Ordinary { name, .. }
            | RawVolumeSource::Provisioned { name, .. } = &mut self.source
        {
            *name = scope.logical_name;
        }
    }

    /// This source with a Provisioned Volume's maximum set to one fixed value.
    #[must_use]
    pub fn with_bound_cleared(&self) -> Self {
        let mut cleared = self.clone();
        if let RawVolumeSource::Provisioned { maximum_bytes, .. } = &mut cleared.source {
            *maximum_bytes = ProvisionedVolumeMaximumBytes::new(NonZeroU64::MIN);
        }
        cleared
    }

    /// This managed source carrying `birth`, when it carries none yet. A Legacy source of
    /// any other kind, or one already born, stays as it is.
    #[must_use]
    pub(crate) fn born(
        &self,
        birth: impl FnOnce(&DockerVolumeName) -> Option<VolumeBirth>,
    ) -> Self {
        let mut born = self.clone();
        if let RawVolumeSource::Ordinary {
            name, birth: held, ..
        }
        | RawVolumeSource::Provisioned {
            name, birth: held, ..
        } = &mut born.source
            && held.is_none()
        {
            *held = birth(name);
        }
        born
    }

    pub(crate) fn is_resolved(&self) -> bool {
        !matches!(
            self.source,
            RawVolumeSource::Ordinary { .. } | RawVolumeSource::Provisioned { .. }
        ) || self.scope.is_some()
    }

    /// Ownership labels are derived, never taken from user declarations.
    #[must_use]
    pub fn creation_labels(&self) -> BTreeMap<String, String> {
        let mut labels = match self.kind() {
            RawVolumeSource::Ordinary { labels, .. }
            | RawVolumeSource::Provisioned { labels, .. } => labels.clone(),
            RawVolumeSource::External { .. }
            | RawVolumeSource::Bind { .. }
            | RawVolumeSource::Tmpfs { .. } => return BTreeMap::new(),
        };
        if let Some(scope) = &self.scope {
            labels.insert(labels::MANAGED.into(), String::new());
            labels.insert(labels::NAMESPACE.into(), scope.namespace.to_string());
        }
        if let Some(origin) = self.born_origin() {
            labels.insert(labels::VOLUME_ORIGIN.into(), origin.to_string());
        }
        labels
    }

    fn origin_is_labelled(&self) -> bool {
        !matches!(self.kind(), RawVolumeSource::Provisioned { .. })
    }

    /// Whether an observed Docker Volume exactly matches this managed source.
    ///
    /// Requested labels must match; extra observed labels are accepted. External
    /// Volumes, Bind Mounts, and Tmpfs are not managed shapes and return false.
    /// A Provisioned Volume's limit is its live ZFS bound, not the `size` option
    /// Docker froze at create. A bound grown above the request still holds it.
    #[must_use]
    pub fn matches_managed_volume(&self, observed: &DockerVolume) -> bool {
        let Some(expected) = self.to_create_volume_request() else {
            return false;
        };
        observed.id.name == expected.name
            && observed.driver() == expected.driver
            && expected
                .labels
                .iter()
                .filter(|(key, _)| self.origin_is_labelled() || *key != labels::VOLUME_ORIGIN)
                .all(|(key, value)| observed.labels.get(key) == Some(value))
            && match (self.kind(), &observed.storage) {
                (
                    RawVolumeSource::Ordinary { .. },
                    DockerVolumeStorageObservation::Plain { .. },
                ) => observed.options == expected.options,
                (
                    RawVolumeSource::Provisioned { maximum_bytes, .. },
                    DockerVolumeStorageObservation::Provisioned { bound_bytes, .. },
                ) => bound_bytes.get() >= maximum_bytes.get(),
                _ => false,
            }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CreateVolumeRequest {
    pub name: DockerVolumeName,
    pub driver: String,
    #[serde(default)]
    pub options: BTreeMap<String, String>,
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
}

impl VolumeSource {
    /// Build the exact Docker creation request for a managed Volume source.
    ///
    /// External Volumes, Bind Mounts, and Tmpfs Mounts have no creation
    /// request because Ployz does not create them as Docker Volumes. Managed
    /// declarations have no creation request until Namespace scoping establishes ownership.
    #[must_use]
    pub fn to_create_volume_request(&self) -> Option<CreateVolumeRequest> {
        if !self.is_resolved() {
            return None;
        }
        match self.kind() {
            crate::RawVolumeSource::Ordinary { name, driver, .. } => Some(CreateVolumeRequest {
                name: name.clone(),
                driver: driver.name().into(),
                options: driver.options().clone(),
                labels: self.creation_labels(),
            }),
            crate::RawVolumeSource::Provisioned {
                name,
                maximum_bytes,
                ..
            } => {
                let mut options =
                    BTreeMap::from([("size".into(), format!("{}b", maximum_bytes.get()))]);
                if let Some(origin) = self.born_origin() {
                    options.insert(PROVISIONED_ORIGIN_OPTION.into(), origin.to_string());
                }
                Some(CreateVolumeRequest {
                    name: name.clone(),
                    driver: PROVISIONED_VOLUME_DRIVER.into(),
                    options,
                    labels: self.creation_labels(),
                })
            }
            crate::RawVolumeSource::External { .. }
            | crate::RawVolumeSource::Bind { .. }
            | crate::RawVolumeSource::Tmpfs { .. } => None,
        }
    }
}

/// Reserved Docker driver used only by [`RawVolumeSource::Provisioned`].
pub const PROVISIONED_VOLUME_DRIVER: &str = "ployz";
/// The driver option naming a born Provisioned Volume's origin, which its first dataset
/// is created with.
pub const PROVISIONED_ORIGIN_OPTION: &str = "origin";

impl From<ProvisionedVolumeMaximumBytes> for u64 {
    fn from(value: ProvisionedVolumeMaximumBytes) -> Self {
        value.get()
    }
}

/// A Docker Volume driver that cannot name Ployz's reserved Provisioned Volume driver.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(try_from = "VolumeDriverData")]
#[ts(as = "VolumeDriverData")]
pub struct VolumeDriver {
    name: String,
    #[serde(default)]
    options: BTreeMap<String, String>,
}

impl VolumeDriver {
    /// Parse an ordinary Docker Volume driver and its options.
    ///
    /// # Errors
    ///
    /// Returns [`ValueError`] when `name` is reserved for Provisioned Volumes.
    pub fn parse(
        name: impl Into<String>,
        options: BTreeMap<String, String>,
    ) -> Result<Self, ValueError> {
        let name = name.into();
        if name == PROVISIONED_VOLUME_DRIVER {
            return Err(ValueError::new(
                "ordinary Docker Volume driver",
                name,
                "a driver other than the reserved 'ployz' driver",
            ));
        }
        Ok(Self { name, options })
    }

    /// The driver name, never the reserved `ployz` Provisioned Volume driver.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The driver's options; empty when none were given.
    #[must_use]
    pub fn options(&self) -> &BTreeMap<String, String> {
        &self.options
    }
}

/// Unchecked driver declaration; admission refuses the reserved Provisioned Volume driver.
#[derive(Deserialize, TS)]
struct VolumeDriverData {
    name: String,
    #[serde(default)]
    options: BTreeMap<String, String>,
}

impl TryFrom<VolumeDriverData> for VolumeDriver {
    type Error = ValueError;

    fn try_from(driver: VolumeDriverData) -> Result<Self, Self::Error> {
        Self::parse(driver.name, driver.options)
    }
}

/// Current storage evidence for one observed Docker Volume.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DockerVolumeStorageObservation {
    /// A Docker Volume without a Ployz-managed byte bound.
    Plain {
        /// Docker driver reported for the ordinary Volume.
        driver: String,
    },
    /// A Provisioned Volume observed through the Ployz Docker driver.
    Provisioned {
        /// Current ZFS dataset mountpoint.
        mountpoint: MachinePath,
        /// Current ZFS dataset byte bound.
        bound_bytes: NonZeroU64,
        /// Current referenced ZFS dataset bytes.
        used_bytes: u64,
        /// The copy's role; unset when the plugin did not report one, which readers treat
        /// as a writer.
        #[serde(default)]
        role: Option<crate::CopyRole>,
        /// What a slot's Machine recorded it as; unset on every other role and from older
        /// daemons.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        slot_role: Option<crate::SlotRole>,
    },
}

impl DockerVolumeStorageObservation {
    /// A Provisioned Volume observation whose copy sits at `place`; `None` when the plugin
    /// reported no place.
    #[must_use]
    pub fn provisioned(
        mountpoint: MachinePath,
        bound_bytes: NonZeroU64,
        used_bytes: u64,
        place: Option<crate::CopyPlace>,
    ) -> Self {
        Self::Provisioned {
            mountpoint,
            bound_bytes,
            used_bytes,
            role: place.map(crate::CopyPlace::role),
            slot_role: place.and_then(crate::CopyPlace::slot_role),
        }
    }

    /// Where the observed copy sits; `None` for an ordinary Volume or when the plugin
    /// reported no role.
    #[must_use]
    pub fn copy_place(&self) -> Option<crate::CopyPlace> {
        match self {
            Self::Provisioned {
                role, slot_role, ..
            } => role.map(|role| crate::CopyPlace::of(role, *slot_role)),
            Self::Plain { .. } => None,
        }
    }

    /// Records a copy's two wire fields as received on a Provisioned Volume; an ordinary Volume
    /// has no copy.
    pub fn set_copy(&mut self, copy: Option<&crate::ProvisionedCopy>) {
        if let Self::Provisioned {
            role, slot_role, ..
        } = self
        {
            let pair = copy.map(crate::ProvisionedCopy::wire_pair);
            *role = pair.map(|(role, _)| role);
            *slot_role = pair.and_then(|(_, slot_role)| slot_role);
        }
    }
}

/// One Docker Volume observed on one Machine.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct DockerVolume {
    pub id: DockerVolumeId,
    #[serde(default)]
    pub options: BTreeMap<String, String>,
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
    /// Current storage kind and Provisioned Volume usage evidence.
    pub storage: DockerVolumeStorageObservation,
}

impl DockerVolume {
    /// Docker driver implied by the observed storage kind.
    #[must_use]
    pub fn driver(&self) -> &str {
        match &self.storage {
            DockerVolumeStorageObservation::Plain { driver } => driver,
            DockerVolumeStorageObservation::Provisioned { .. } => PROVISIONED_VOLUME_DRIVER,
        }
    }
}

/// Destroy these Docker Volumes. The list is the confirmation.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct RemoveVolumesRequest {
    pub volumes: Vec<DockerVolumeId>,
    /// Force-remove an in-use Docker Volume. Defaults to false.
    #[serde(default)]
    pub force: bool,
}

/// Wire source in a Resolved Service Spec. Import checks physical identity correspondence.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(
    try_from = "ResolvedVolumeSourceWire",
    into = "ResolvedVolumeSourceWire"
)]
pub struct ResolvedVolumeSource(VolumeSource);

/// Says in TypeScript what [`TryFrom<ResolvedVolumeSourceWire>`] enforces: a
/// managed source carries its scope and no other source does. A derive on the
/// flattened wire struct would allow either combination.
impl TS for ResolvedVolumeSource {
    type WithoutGenerics = Self;
    type OptionInnerType = Self;

    fn name(_: &ts_rs::Config) -> String {
        "ResolvedVolumeSource".to_owned()
    }

    fn inline(cfg: &ts_rs::Config) -> String {
        let source = VolumeSource::name(cfg);
        let scope = ScopedVolumeSource::name(cfg);
        let managed = "{ kind: \"ordinary\" | \"provisioned\" }";
        format!(
            "(Extract<{source}, {managed}> & {{ scope: {scope} }}) | (Exclude<{source}, {managed}> & {{ scope: null }})"
        )
    }

    fn decl(cfg: &ts_rs::Config) -> String {
        format!("type {} = {};", Self::name(cfg), Self::inline(cfg))
    }

    fn output_path() -> Option<std::path::PathBuf> {
        Some(std::path::PathBuf::from("ResolvedVolumeSource.ts"))
    }

    fn visit_dependencies(visitor: &mut impl ts_rs::TypeVisitor)
    where
        Self: 'static,
    {
        visitor.visit::<VolumeSource>();
        visitor.visit::<ScopedVolumeSource>();
    }
}

#[derive(Serialize, Deserialize)]
struct ResolvedVolumeSourceWire {
    #[serde(flatten)]
    source: RawVolumeSource,
    #[serde(default)]
    scope: Option<ScopedVolumeSource>,
}

impl TryFrom<ResolvedVolumeSourceWire> for ResolvedVolumeSource {
    type Error = ValueError;
    fn try_from(wire: ResolvedVolumeSourceWire) -> Result<Self, Self::Error> {
        let mut source = VolumeSource::decoded(wire.source)?;
        if let Some(scope) = &wire.scope
            && (!matches!(
                source.kind(),
                RawVolumeSource::Ordinary { .. } | RawVolumeSource::Provisioned { .. }
            ) || source.docker_volume_name() != Some(&scope.physical_name()))
        {
            return Err(ValueError::new(
                "resolved volume",
                "scope",
                "ownership matching the managed physical source",
            ));
        }
        source.scope = wire.scope;
        Self::try_from(source)
    }
}
impl From<ResolvedVolumeSource> for ResolvedVolumeSourceWire {
    fn from(value: ResolvedVolumeSource) -> Self {
        Self {
            source: value.0.source,
            scope: value.0.scope,
        }
    }
}
impl TryFrom<VolumeSource> for ResolvedVolumeSource {
    type Error = ValueError;
    fn try_from(source: VolumeSource) -> Result<Self, Self::Error> {
        if !source.is_resolved() {
            return Err(ValueError::new(
                "resolved volume",
                "unscoped",
                "a Namespace-scoped managed source",
            ));
        }
        Ok(Self(source))
    }
}
impl ResolvedVolumeSource {
    /// Consume this source while retaining its Namespace ownership.
    #[must_use]
    pub fn into_requested(self) -> VolumeSource {
        self.0
    }
}

impl RawVolumeSource {
    /// Admit a raw source, rejecting reserved ownership labels.
    ///
    /// # Errors
    ///
    /// Returns [`ValueError`] if user labels assert Ployz ownership.
    pub fn admit(self) -> Result<VolumeSource, ValueError> {
        self.try_into()
    }
}

/// The outcome of attempting to remove one Machine-local Docker Volume.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
pub struct VolumeRemoval {
    pub id: DockerVolumeId,
    pub outcome: VolumeRemovalOutcome,
}

/// Evidence from one bounded removal attempt, never an atomicity guarantee.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum VolumeRemovalOutcome {
    /// Removed or already absent.
    Removed,
    /// The request failed. A transport error or timeout leaves completion unknown.
    Failed { error: crate::RpcError },
    /// Not attempted because the Machine was absent or did not invite RPC.
    Omitted,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MachineId;

    fn scoped(source: RawVolumeSource) -> VolumeSource {
        let mut source = source.admit().unwrap();
        source.scope_to_namespace(&Namespace::parse("app").unwrap());
        source
    }

    #[test]
    fn earlier_births_keep_their_signed_bytes_and_cannot_also_start_fresh_when_adopted() {
        let wire = r#"{"made_at":0,"name":"data","namespace":"app","nonce":"00112233445566778899aabbccddeeff"}"#;
        let mut birth: VolumeBirth = serde_json::from_str(wire).unwrap();
        assert_eq!(canonical::to_canonical(&birth).unwrap(), wire);
        birth.adopts = Some(MachineId::parse("1".repeat(32)).unwrap());
        let mut value = serde_json::to_value(&birth).unwrap();
        value
            .as_object_mut()
            .expect("birth object")
            .insert("first_on".into(), serde_json::json!("2".repeat(32)));
        assert!(serde_json::from_value::<VolumeBirth>(value).is_err());
        birth.first_on = Some(MachineId::parse("2".repeat(32)).unwrap());
        assert!(VolumeOrigin::of(&birth).is_err());
    }

    #[test]
    fn a_restored_birth_signs_its_flag_and_always_names_where_it_lands() {
        let wire = r#"{"first_on":"22222222222222222222222222222222","made_at":0,"name":"data","namespace":"app","nonce":"00112233445566778899aabbccddeeff"}"#;
        let fresh: VolumeBirth = serde_json::from_str(wire).unwrap();
        assert!(
            !fresh.restored,
            "a birth from before the flag never reads as restored"
        );
        assert_eq!(canonical::to_canonical(&fresh).unwrap(), wire);
        let restored = VolumeBirth {
            restored: true,
            ..fresh.clone()
        };
        assert_ne!(
            VolumeOrigin::of(&restored).unwrap(),
            VolumeOrigin::of(&fresh).unwrap(),
            "the flag is part of what the signer approved"
        );
        let landing_nowhere = VolumeBirth {
            first_on: None,
            ..restored
        };
        assert!(VolumeOrigin::of(&landing_nowhere).is_err());
        let mut value = serde_json::to_value(&fresh).unwrap();
        let object = value.as_object_mut().expect("birth object");
        object.remove("first_on");
        object.insert("restored".into(), serde_json::json!(true));
        assert!(serde_json::from_value::<VolumeBirth>(value).is_err());
    }

    #[test]
    fn a_provisioned_observation_keeps_its_role_pair_on_the_wire() {
        for json in [
            r#"{"kind":"provisioned","mountpoint":"/v/data","bound_bytes":1024,"used_bytes":7,"role":null}"#,
            r#"{"kind":"provisioned","mountpoint":"/v/data","bound_bytes":1024,"used_bytes":7,"role":"writer"}"#,
            r#"{"kind":"provisioned","mountpoint":"/v/data","bound_bytes":1024,"used_bytes":7,"role":"switching"}"#,
            r#"{"kind":"provisioned","mountpoint":"/v/data","bound_bytes":1024,"used_bytes":7,"role":"slot"}"#,
            r#"{"kind":"provisioned","mountpoint":"/v/data","bound_bytes":1024,"used_bytes":7,"role":"slot","slot_role":"mirror"}"#,
            r#"{"kind":"provisioned","mountpoint":"/v/data","bound_bytes":1024,"used_bytes":7,"role":"slot","slot_role":"old_copy"}"#,
        ] {
            let observation: DockerVolumeStorageObservation = serde_json::from_str(json).unwrap();
            assert_eq!(serde_json::to_string(&observation).unwrap(), json);
        }
    }

    fn observed(source: &VolumeSource, storage: DockerVolumeStorageObservation) -> DockerVolume {
        let request = source.to_create_volume_request().unwrap();
        DockerVolume {
            id: DockerVolumeId {
                machine_id: MachineId::random(),
                name: request.name,
            },
            options: request.options,
            labels: request.labels,
            storage,
        }
    }

    fn bound(bytes: u64) -> DockerVolumeStorageObservation {
        DockerVolumeStorageObservation::Provisioned {
            mountpoint: MachinePath::parse("/var/lib/ployz-volumes/app_data").unwrap(),
            bound_bytes: NonZeroU64::new(bytes).unwrap(),
            used_bytes: 0,
            role: None,
            slot_role: None,
        }
    }

    #[test]
    fn a_provisioned_volume_matches_a_live_bound_at_or_above_its_request_whatever_docker_froze() {
        let source = scoped(RawVolumeSource::Provisioned {
            name: DockerVolumeName::parse("data").unwrap(),
            maximum_bytes: ProvisionedVolumeMaximumBytes::new(NonZeroU64::new(2_000).unwrap()),
            labels: BTreeMap::new(),
            birth: None,
        });

        let mut grown = observed(&source, bound(2_000));
        grown.options = BTreeMap::from([("size".into(), "1000b".into())]);
        assert!(source.matches_managed_volume(&grown));
        assert!(source.matches_managed_volume(&observed(&source, bound(3_000))));

        let smaller = observed(&source, bound(1_000));
        assert!(!source.matches_managed_volume(&smaller));

        let adopted = source.born(|name| {
            Some(VolumeBirth {
                namespace: Namespace::parse("app").unwrap(),
                name: name.to_string(),
                made_at: Timestamp::from_millis(0).unwrap(),
                nonce: BirthNonce::from_bytes([1; 16]),
                adopts: Some(MachineId::parse("6".repeat(32)).unwrap()),
                first_on: None,
                restored: false,
            })
        });
        assert!(adopted.matches_managed_volume(&observed(&source, bound(2_000))));
    }

    #[test]
    fn an_ordinary_volume_still_matches_on_its_driver_options() {
        let source = scoped(RawVolumeSource::Ordinary {
            name: DockerVolumeName::parse("data").unwrap(),
            driver: VolumeDriver::parse("local", BTreeMap::from([("o".into(), "size=1g".into())]))
                .unwrap(),
            labels: BTreeMap::new(),
            birth: None,
        });
        let plain = DockerVolumeStorageObservation::Plain {
            driver: "local".into(),
        };

        assert!(source.matches_managed_volume(&observed(&source, plain.clone())));

        let mut changed = observed(&source, plain);
        changed.options.insert("o".into(), "size=2g".into());
        assert!(!source.matches_managed_volume(&changed));
    }

    #[test]
    fn a_stored_spec_with_an_origin_label_still_decodes_but_a_new_declaration_refuses_it() {
        for key in [labels::VOLUME_ORIGIN, labels::VOLUME_ORIGINS] {
            let raw = serde_json::json!({
                "kind": "provisioned",
                "name": "app_data",
                "maximum_bytes": 1024,
                "labels": {key: "inventory"},
                "scope": {"namespace": "app", "logical_name": "data"},
            });
            let stored: ResolvedVolumeSource = serde_json::from_value(raw.clone()).unwrap();
            assert_eq!(
                stored
                    .into_requested()
                    .creation_labels()
                    .get(key)
                    .map(String::as_str),
                Some("inventory")
            );
            let error = serde_json::from_value::<VolumeSource>(raw).unwrap_err();
            assert!(
                error.to_string().contains("a non-reserved user label"),
                "{key}: {error}"
            );
        }
    }

    #[test]
    fn a_storage_limit_is_written_and_read_in_exact_gb() {
        for (text, bytes, shown) in [
            ("5", 5_000_000_000, "5 GB"),
            ("5GB", 5_000_000_000, "5 GB"),
            ("1.005 GB", 1_005_000_000, "1.005 GB"),
            (".5", 500_000_000, "0.5 GB"),
            ("0.000000001", 1, "0.000000001 GB"),
        ] {
            let limit = ProvisionedVolumeMaximumBytes::parse_gb(text).unwrap();
            assert_eq!(limit.get(), bytes, "{text}");
            assert_eq!(limit.to_string(), shown);
            assert_eq!(ProvisionedVolumeMaximumBytes::parse_gb(shown), Ok(limit));
        }
        for refused in [
            "0",
            "0.0",
            "",
            "5GiB",
            "500MB",
            "-1",
            "1.0000000001",
            "1e3",
            ".",
            "18446744073709551615GB",
        ] {
            assert!(
                ProvisionedVolumeMaximumBytes::parse_gb(refused).is_err(),
                "{refused}"
            );
        }
    }
}
