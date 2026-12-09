use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    net::{IpAddr, SocketAddr},
    num::{NonZeroU8, NonZeroU64},
    str::FromStr,
};
use ts_rs::TS;

use serde::{Deserialize, Serialize};

use super::NameMatches;
use crate::{
    AdvertisedEndpoint, DeviceKey, FanoutSelector, MachineId, MachineLabelKey, MachineLabelValue,
    MachineName, MachineSubnet, MachineTarget, ManagementAddress, ManagementIdentity, Placement,
    Sealing, SealingPublicKey, SelectedEndpoint, ValueError, WireGuardPublicKey,
};

pub(super) fn resolve_machine_text<'a>(
    text: &str,
    visible: impl IntoIterator<Item = &'a Machine>,
) -> NameMatches<&'a Machine> {
    let mut exact_id = None;
    let mut names = Vec::new();
    for machine in visible {
        if machine.id.as_str() == text {
            exact_id = Some(machine);
        }
        if machine.name.as_str() == text {
            names.push(machine);
        }
    }
    exact_id.map_or_else(|| NameMatches::from_matches(names), NameMatches::One)
}

/// Complete admission policy committed with a Machine's initial assignment.
/// Every field is required on the wire; defaults are explicit caller choices.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct InitialMachinePolicy {
    /// Operator classifications used by placement constraints.
    pub labels: BTreeMap<MachineLabelKey, MachineLabelValue>,
    /// Whether to admit new Builds; revocation preserves existing work.
    pub accepts_builds: bool,
    /// Whether to admit new application Services; revocation preserves existing work.
    pub accepts_services: bool,
    /// Whether to admit the trusted Ingress Proxy; revocation preserves existing work.
    pub accepts_ingress: bool,
}

impl InitialMachinePolicy {
    /// Whether this complete policy matches the currently observed Machine.
    #[must_use]
    pub fn matches(&self, machine: &Machine) -> bool {
        self.labels == machine.labels
            && self.accepts_builds == machine.accepts_builds
            && self.accepts_services == machine.accepts_services
            && self.accepts_ingress == machine.accepts_ingress
    }
}

impl Default for InitialMachinePolicy {
    fn default() -> Self {
        Self {
            labels: BTreeMap::new(),
            accepts_builds: true,
            accepts_services: true,
            accepts_ingress: true,
        }
    }
}

/// One Machine's durable advertised record.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct Machine {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub join_approval: Option<crate::authority::Signed<crate::authority::JoinApproval>>,
    /// Operator classifications used by placement constraints.
    pub labels: BTreeMap<MachineLabelKey, MachineLabelValue>,
    /// Whether to admit new Builds; revocation preserves existing work.
    pub accepts_builds: bool,
    /// Whether to admit new application Services; revocation preserves existing work.
    pub accepts_services: bool,
    /// Whether to admit the trusted Ingress Proxy; revocation preserves existing work.
    pub accepts_ingress: bool,
    pub id: MachineId,
    pub name: MachineName,
    pub subnet: MachineSubnet,
    pub public_key: WireGuardPublicKey,
    #[serde(default)]
    pub public_ip: Option<IpAddr>,
    #[serde(default)]
    pub advertised_endpoints: Vec<AdvertisedEndpoint>,
    #[serde(default)]
    pub runtime: MachineRuntime,
    /// Builds this Machine runs at once; absent means automatic.
    #[serde(default)]
    pub build_concurrency: Option<BuildConcurrency>,
}

impl Machine {
    #[must_use]
    pub fn without_join_approval(&self) -> Self {
        let Self {
            join_approval: _,
            labels,
            accepts_builds,
            accepts_services,
            accepts_ingress,
            id,
            name,
            subnet,
            public_key,
            public_ip,
            advertised_endpoints,
            runtime,
            build_concurrency,
        } = self;
        Self {
            join_approval: None,
            labels: labels.clone(),
            accepts_builds: *accepts_builds,
            accepts_services: *accepts_services,
            accepts_ingress: *accepts_ingress,
            id: *id,
            name: name.clone(),
            subnet: *subnet,
            public_key: *public_key,
            public_ip: *public_ip,
            advertised_endpoints: advertised_endpoints.clone(),
            runtime: runtime.clone(),
            build_concurrency: *build_concurrency,
        }
    }

    /// The set build concurrency, or the automatic value from this record.
    #[must_use]
    pub fn effective_build_concurrency(&self) -> BuildConcurrency {
        self.build_concurrency.unwrap_or_else(|| {
            BuildConcurrency::automatic(self.accepts_services, self.runtime.memory_total_bytes)
        })
    }

    /// When the join that admitted this Machine was approved, as its record keeps it. None for
    /// the founder and for a Machine that joined before approvals were kept. An observation: the
    /// signature is not checked here.
    #[must_use]
    pub fn joined_at(&self) -> Option<crate::authority::Timestamp> {
        let approval = self.join_approval.as_ref()?.open().ok()?;
        Some(approval.issued_at)
    }

    /// Management-plane address derived solely from this Machine's public key.
    #[must_use]
    pub fn management_address(&self) -> ManagementAddress {
        management_address(self.public_key)
    }

    /// Where this copy of the row stands, read from its daemon version and its leaving
    /// mark alone. The leaving mark wins over the version.
    #[must_use]
    pub fn standing(&self) -> RowStanding {
        let versioned = !self.runtime.daemon_version.is_empty();
        if self.runtime.leaving {
            RowStanding::Leaving { versioned }
        } else if versioned {
            RowStanding::Versioned
        } else {
            RowStanding::Registered
        }
    }

    /// Whether this Machine takes part in the ingress, door and access sets: its row is
    /// not marked leaving. Placement of a Service Container keeps its own rule for a
    /// departing Machine.
    #[must_use]
    pub fn takes_part(&self) -> bool {
        match self.standing() {
            RowStanding::Registered | RowStanding::Versioned => true,
            RowStanding::Leaving { .. } => false,
        }
    }

    /// The Cluster's Sealing public key when this Machine's row says it holds it.
    #[must_use]
    pub const fn held_sealing_key(&self) -> Option<SealingPublicKey> {
        match self.runtime.sealing {
            Some(sealing) => sealing.held_key(),
            None => None,
        }
    }
}

/// The Cluster's Sealing public key as the first of `machines` that holds one claims it.
/// A seal trusts it only through a check of the key's own source.
#[must_use]
pub fn cluster_sealing_key<'a>(
    machines: impl IntoIterator<Item = &'a Machine>,
) -> Option<SealingPublicKey> {
    machines.into_iter().find_map(Machine::held_sealing_key)
}

/// Where a Machine's row stands in this observer's copy of it. It is neither the
/// Machine's Local Machine Phase nor a Membership Observation: it reads only what the
/// row holds. A row without the leaving mark claims nothing about whether its Machine
/// is leaving: see [`MachineRuntime::leaving`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RowStanding {
    /// The row names no daemon version, as Cloud's Register writes it.
    Registered,
    /// The row names a daemon version. A daemon's own publish writes one, and so does
    /// the CLI's own Register, which `ployz server add --standalone` sends.
    Versioned,
    /// The row is marked leaving, as its own daemon marks it once a Leave is admitted.
    Leaving {
        /// Whether the row also names a daemon version.
        versioned: bool,
    },
}

/// A Management Client's public key, as a Machine's local record stores it in a slot and
/// the management transport proves it. It is a distinct type from a Management Identity,
/// a Build Grant key or any secret, so none of them passes for it. It serializes as its
/// 32 bytes, the shape the local Machine record has always held.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ClientKey([u8; 32]);

impl ClientKey {
    #[must_use]
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Display for ClientKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0
            .iter()
            .try_for_each(|byte| write!(formatter, "{byte:02x}"))
    }
}

impl From<DeviceKey> for ClientKey {
    fn from(key: DeviceKey) -> Self {
        Self(*key.as_bytes())
    }
}

/// The leading bytes of every Machine's management address: the mesh's `fdcc::/16`.
pub const MESH_PREFIX_BYTES: [u8; 2] = [0xfd, 0xcc];

/// How many leading bits of a management address are [`MESH_PREFIX_BYTES`].
pub const MESH_PREFIX_BITS: u8 = 16;

/// The mesh prefix as a firewall rule names it: `fdcc::/16`.
#[must_use]
pub fn mesh_cidr() -> String {
    format!("{}/{MESH_PREFIX_BITS}", mesh_address(&[]))
}

/// The address with the mesh prefix, then `host` bytes, then zeros.
fn mesh_address(host: &[u8]) -> std::net::Ipv6Addr {
    let mut address = [0_u8; 16];
    for (slot, byte) in address.iter_mut().zip(MESH_PREFIX_BYTES.iter().chain(host)) {
        *slot = *byte;
    }
    std::net::Ipv6Addr::from(address)
}

/// Deterministic management-plane address for a WireGuard identity.
#[must_use]
pub fn management_address(public_key: WireGuardPublicKey) -> ManagementAddress {
    ManagementAddress(mesh_address(&public_key.0[..14]))
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(default)]
pub struct MachineRuntime {
    pub daemon_version: String,
    pub docker_version: String,
    pub hostname: String,
    pub architecture: String,
    pub os_pretty_name: String,
    pub kernel_version: String,
    /// Host memory, absent when the daemon could not observe it.
    #[ts(optional = nullable)]
    pub memory_total_bytes: Option<u64>,
    /// Whether this Machine's daemon is running a Build now, republished only when that
    /// flips. Live, never persisted. Absent from older daemons, which publish
    /// [`Self::legacy_running_builds`] instead: read [`Self::is_building`].
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub building: Option<bool>,
    /// How many Builds an older daemon was running. A newer daemon leaves it 0 and
    /// publishes [`Self::building`].
    #[serde(rename = "running_builds", skip_serializing_if = "is_zero")]
    #[ts(as = "Option<u32>", optional)]
    pub legacy_running_builds: u32,
    /// What this Machine holds of the Cluster's Sealing Key. Live, never persisted.
    /// Absent when unobserved and from older daemons.
    #[ts(optional = nullable)]
    pub sealing: Option<Sealing>,
    /// Filesystem type under the daemon's replicated state, such as `ext4` or `zfs`, or
    /// its magic number in hex when the daemon does not name it. Absent when unobserved
    /// and from older daemons.
    #[ts(optional = nullable)]
    pub store_filesystem: Option<String>,
    /// Whether the replicated store syncs each commit to disk before peers see it, so a
    /// power cut loses none of this Machine's changes. Absent from older daemons, so
    /// absence claims nothing.
    #[ts(optional = nullable)]
    pub store_syncs_commits: Option<bool>,
    /// Every capability name the daemon binary serves. Empty from a daemon
    /// that predates the field, and when an older entry relays a newer peer's
    /// record, so empty claims nothing.
    #[ts(as = "Option<BTreeSet<String>>", optional)]
    pub capabilities: BTreeSet<String>,
    /// Whether this Machine requires a customer key's approval before an Operator caller
    /// changes a Service. Live, never persisted. Absent when unobserved and from older
    /// daemons, so absence claims nothing.
    #[ts(optional = nullable)]
    pub device_enforcement: Option<bool>,
    /// The daemon's Management Identity as 64 hex digits, so a member can tell a
    /// Machine that asks whether the Cluster forgot it. Absent from a record written
    /// by a daemon that predates the field, so absence claims nothing.
    #[serde(default, with = "crate::management_identity_hex")]
    #[ts(skip)]
    pub management_identity: Option<ManagementIdentity>,
    /// Whether this Machine is leaving the Cluster: its own daemon sets it once a Leave
    /// is admitted, and its row goes when the Leave completes. False claims nothing: a
    /// daemon from before the field never sets it, and an older entry Machine drops it
    /// when it relays the row.
    #[ts(as = "Option<bool>", optional)]
    pub leaving: bool,
    /// This Machine's own storage reading, republished only when it changes past
    /// [`StorageReading::republishes`]. Live, never persisted. Absent before the
    /// Machine's first reading, from older daemons, and when an older entry relays the
    /// row, so absence claims nothing.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub storage: Option<StorageReading>,
    /// The lines this Machine's Docker root is under, republished only when one flips.
    /// Live, never persisted. Absent before the Machine's first reading, when it could not
    /// read it, and from older daemons, which publish [`Self::legacy_docker_disk`] instead:
    /// read [`Self::docker_disk`].
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub docker_disk_flags: Option<DockerDiskFlags>,
    /// The free space an older daemon published under its Docker root. A newer daemon
    /// publishes [`Self::docker_disk_flags`] instead and never sets it.
    #[serde(rename = "docker_disk", skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub legacy_docker_disk: Option<DockerDiskReading>,
    /// How this Machine's own subsystems answer it, republished only when one changes.
    /// Live, never persisted. Absent from older daemons and before the first reading.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub health: Option<MachineHealth>,
}

/// How each of a Machine's subsystems answers it. A subsystem without a reading claims
/// nothing.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(default)]
pub struct MachineHealth {
    /// The volume plugin and the `zfs` and `zpool` calls it makes.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub storage: Option<SubsystemHealth>,
}

/// How one subsystem answers its Machine.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum SubsystemHealth {
    Ok,
    /// A call into it hung past its deadline and was killed.
    Wedged {
        since_unix_seconds: u64,
        /// The call that hung.
        what: String,
    },
    /// A call that hung outlived SIGKILL, blocked in the kernel: only clearing what it
    /// waits on, such as a suspended Pool, or a reboot frees it.
    NeedsReboot {
        since_unix_seconds: u64,
        what: String,
    },
    /// A value introduced after this build.
    #[serde(other)]
    Unrecognized,
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde's skip_serializing_if passes a reference"
)]
const fn is_zero(count: &u32) -> bool {
    *count == 0
}

/// The lines a Machine's Docker root is under.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(default)]
pub struct DockerDiskFlags {
    /// Under [`crate::DOCKER_ROOT_NEARLY_FULL_BYTES`] free, so a pull fails or soon will.
    pub nearly_full: bool,
    /// Under the free space its builds keep, so they free cache. Never set on a Machine
    /// that takes no Builds.
    pub under_build_floor: bool,
}

impl DockerDiskFlags {
    const MARGIN_FLOOR_BYTES: u64 = 100_000_000;

    /// The lines a Docker root with `free_bytes` free is under, after `published`. It
    /// goes under a line below it, and back over only once it clears the line by a tenth,
    /// at least 100 MB, so a disk hovering at a line flips once.
    #[must_use]
    pub fn read(published: Option<Self>, free_bytes: u64, build_floor: Option<u64>) -> Self {
        let published = published.unwrap_or_default();
        let under = |was_under: bool, line: u64| {
            let line = if was_under {
                line.saturating_add((line / 10).max(Self::MARGIN_FLOOR_BYTES))
            } else {
                line
            };
            free_bytes < line
        };
        Self {
            nearly_full: under(published.nearly_full, crate::DOCKER_ROOT_NEARLY_FULL_BYTES),
            under_build_floor: build_floor
                .is_some_and(|floor| under(published.under_build_floor, floor)),
        }
    }
}

/// The bytes free under a Machine's Docker root, as a daemon before
/// [`MachineRuntime::docker_disk_flags`] published them.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct DockerDiskReading {
    pub free_bytes: u64,
    pub observed_at_unix_seconds: u64,
    /// Free bytes a build keeps on the Docker root before it frees cache. Absent from a
    /// Machine that takes no Builds, keeps no such floor, or predates it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub build_cache_floor_bytes: Option<u64>,
}

impl From<DockerDiskReading> for DockerDiskFlags {
    fn from(reading: DockerDiskReading) -> Self {
        Self {
            nearly_full: reading.free_bytes < crate::DOCKER_ROOT_NEARLY_FULL_BYTES,
            under_build_floor: reading
                .build_cache_floor_bytes
                .is_some_and(|floor| reading.free_bytes < floor),
        }
    }
}

/// One storage reading a Machine took of itself, and when.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct StorageReading {
    /// `None` when the Machine could not tell, as an `Inspect` would answer then.
    pub storage: Option<MachineStorageObservation>,
    pub observed_at_unix_seconds: u64,
}

impl StorageReading {
    /// Whether `read` differs from this published reading enough to publish: another
    /// state or Pool size.
    #[must_use]
    pub fn republishes(&self, read: Option<MachineStorageObservation>) -> bool {
        match (self.storage, read) {
            (
                Some(MachineStorageObservation::Pool {
                    size_bytes: published,
                    ..
                }),
                Some(MachineStorageObservation::Pool { size_bytes, .. }),
            ) => published != size_bytes,
            (published, read) => published != read,
        }
    }
}

/// What a Machine's row says about one capability. An empty list is a row that predates
/// the field, or a newer peer's record relayed by an older entry, so it claims nothing:
/// it is never read as a list that lacks the capability.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Claim {
    /// The list names the capability.
    Advertises,
    /// The list names others but not this one.
    Lacks,
    /// The list is empty, so the daemon is asked and answers for itself.
    Unclaimed,
}

impl MachineRuntime {
    /// Whether this Machine's daemon is running a Build, from a row of any daemon.
    #[must_use]
    pub fn is_building(&self) -> bool {
        self.building.unwrap_or(self.legacy_running_builds > 0)
    }

    /// The lines this Machine's Docker root is under, from a row of any daemon; `None`
    /// when its row carries no reading.
    #[must_use]
    pub fn docker_disk(&self) -> Option<DockerDiskFlags> {
        self.docker_disk_flags
            .or_else(|| self.legacy_docker_disk.map(DockerDiskFlags::from))
    }

    /// What this row claims about `capability`.
    #[must_use]
    pub fn claim(&self, capability: &str) -> Claim {
        if self.capabilities.is_empty() {
            Claim::Unclaimed
        } else if self.capabilities.contains(capability) {
            Claim::Advertises
        } else {
            Claim::Lacks
        }
    }
}

impl Claim {
    /// Whether the daemon may be asked: it advertises the capability, or the row claims
    /// nothing either way.
    #[must_use]
    pub fn may_ask(self) -> bool {
        !matches!(self, Self::Lacks)
    }
}

/// How many Builds one Machine runs at once.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize, TS)]
#[serde(transparent)]
pub struct BuildConcurrency(NonZeroU8);

impl BuildConcurrency {
    /// One Build at a time.
    pub const ONE: Self = Self(NonZeroU8::MIN);
    const AUTOMATIC_MAX: u64 = 4;
    const AUTOMATIC_BYTES_PER_BUILD: u64 = 4_000_000_000;

    /// Parse an explicit count of simultaneous Builds.
    ///
    /// # Errors
    ///
    /// Returns [`ValueError`] unless `value` is an integer from 1 to 255.
    pub fn parse(value: impl AsRef<str>) -> Result<Self, ValueError> {
        let value = value.as_ref();
        value
            .parse::<NonZeroU8>()
            .map(Self)
            .map_err(|_| ValueError::new("Build concurrency", value, "an integer from 1 to 255"))
    }

    /// 1 for a Machine that accepts Services, otherwise one Build per 4 GB of
    /// RAM, clamped to 1–4. Unknown memory builds one at a time.
    #[must_use]
    pub fn automatic(accepts_services: bool, memory_total_bytes: Option<u64>) -> Self {
        let builds = match memory_total_bytes {
            Some(bytes) if !accepts_services => {
                (bytes / Self::AUTOMATIC_BYTES_PER_BUILD).clamp(1, Self::AUTOMATIC_MAX)
            }
            _ => 1,
        };
        Self(NonZeroU8::new(u8::try_from(builds).expect("clamped to 1–4")).expect("clamped to 1–4"))
    }
}

impl From<BuildConcurrency> for usize {
    fn from(value: BuildConcurrency) -> Self {
        usize::from(value.0.get())
    }
}

impl fmt::Display for BuildConcurrency {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

impl FromStr for BuildConcurrency {
    type Err = ValueError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value)
    }
}

/// Keep, clear to automatic, or set a Machine's build concurrency.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case", tag = "action", content = "value")]
pub enum BuildConcurrencyUpdate {
    #[default]
    Keep,
    Automatic,
    Set(BuildConcurrency),
}

/// Storage preparation requested while enrolling one Machine.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum StorageChoice {
    #[default]
    None,
    Zfs,
}

impl StorageChoice {
    /// Parse an installer storage choice.
    ///
    /// # Errors
    ///
    /// Returns [`ValueError`] unless `value` is `none` or `zfs`.
    pub fn parse(value: impl AsRef<str>) -> Result<Self, ValueError> {
        let value = value.as_ref();
        match value {
            "none" => Ok(Self::None),
            "zfs" => Ok(Self::Zfs),
            _ => Err(ValueError::new("Storage Choice", value, "none or zfs")),
        }
    }

    /// Installer environment spelling for this choice.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Zfs => "zfs",
        }
    }
}

impl fmt::Display for StorageChoice {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for StorageChoice {
    type Err = ValueError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value)
    }
}

/// An absolute device path chosen for ZFS preparation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ZfsDevice(std::path::PathBuf);

impl ZfsDevice {
    /// Validates an absolute device path without resolving it on the caller's host.
    ///
    /// # Errors
    /// Returns an error when the path is not absolute.
    pub fn parse(value: impl AsRef<str>) -> Result<Self, ValueError> {
        let value = value.as_ref();
        let path = std::path::Path::new(value);
        if !path.is_absolute() {
            return Err(ValueError::new(
                "ZFS device",
                value,
                "an absolute device path",
            ));
        }
        Ok(Self(path.to_owned()))
    }

    /// The chosen device path, retaining stable symlinks.
    #[must_use]
    pub fn as_path(&self) -> &std::path::Path {
        &self.0
    }
}

impl fmt::Display for ZfsDevice {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.display().fmt(formatter)
    }
}

/// Installer intent. The backing device stays outside durable Machine RPC records.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum StoragePreparation {
    #[default]
    None,
    Zfs {
        device: Option<ZfsDevice>,
    },
}

impl StoragePreparation {
    /// The storage mode carried by enrollment RPC and allocation history.
    #[must_use]
    pub const fn choice(&self) -> StorageChoice {
        match self {
            Self::None => StorageChoice::None,
            Self::Zfs { .. } => StorageChoice::Zfs,
        }
    }

    /// Parse `none`, `zfs`, or `zfs:<absolute device path>`.
    ///
    /// # Errors
    /// Returns an error for an unknown mode or a device path that is not absolute.
    pub fn parse(value: impl AsRef<str>) -> Result<Self, ValueError> {
        let value = value.as_ref();
        match value {
            "none" => Ok(Self::None),
            "zfs" => Ok(Self::Zfs { device: None }),
            _ => match value.strip_prefix("zfs:") {
                Some(device) => Ok(Self::Zfs {
                    device: Some(ZfsDevice::parse(device)?),
                }),
                _ => Err(ValueError::new(
                    "Storage Preparation",
                    value,
                    "none, zfs, or zfs:<absolute device path>",
                )),
            },
        }
    }
}

impl From<StorageChoice> for StoragePreparation {
    fn from(choice: StorageChoice) -> Self {
        match choice {
            StorageChoice::None => Self::None,
            StorageChoice::Zfs => Self::Zfs { device: None },
        }
    }
}

impl fmt::Display for StoragePreparation {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::None => formatter.write_str("none"),
            Self::Zfs { device: None } => formatter.write_str("zfs"),
            Self::Zfs {
                device: Some(device),
            } => write!(formatter, "zfs:{device}"),
        }
    }
}

impl FromStr for StoragePreparation {
    type Err = ValueError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value)
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case", tag = "mode", content = "address")]
pub enum PublicIpDiscovery {
    #[default]
    Auto,
    Disabled,
    Override(IpAddr),
}

/// Which of its own addresses a Machine's operator chose. Daemon start refreshes
/// only the unpinned ones from discovery. Kept on the Machine, never replicated.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(default)]
pub struct PinnedAddresses {
    pub public_ip: bool,
    pub advertised_endpoints: bool,
}

impl PinnedAddresses {
    /// Pins for what an enrollment asked for: any public IP choice but `auto`,
    /// and any explicit endpoint list.
    #[must_use]
    pub fn chosen(
        public_ip: &PublicIpDiscovery,
        advertised_endpoints: &[AdvertisedEndpoint],
    ) -> Self {
        Self {
            public_ip: *public_ip != PublicIpDiscovery::Auto,
            advertised_endpoints: !advertised_endpoints.is_empty(),
        }
    }

    /// These pins plus every address `update` sets.
    #[must_use]
    pub fn with_update(self, update: &MachineUpdate) -> Self {
        Self {
            public_ip: self.public_ip || update.public_ip != PublicIpUpdate::Keep,
            advertised_endpoints: self.advertised_endpoints
                || update.advertised_endpoints.is_some(),
        }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct MachineToken {
    pub id: MachineId,
    pub public_key: WireGuardPublicKey,
    #[serde(default)]
    pub public_ip: Option<IpAddr>,
    pub advertised_endpoints: Vec<AdvertisedEndpoint>,
    #[serde(default)]
    pub runtime: MachineRuntime,
    // Capacity is nullable when the daemon could not observe it.
    #[serde(default)]
    pub memory_total_bytes: Option<u64>,
    #[serde(default)]
    pub disk_total_bytes: Option<u64>,
    #[serde(default)]
    pub disk_available_bytes: Option<u64>,
    /// The key this Machine's First Key file waits for, when it waits for one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub first_key: Option<crate::first_key::FirstKeyHint>,
}

#[cfg(test)]
mod machine_token_tests {
    use super::*;

    #[test]
    fn capacity_is_nullable_and_missing_fields_decode_for_older_daemons() {
        let token = MachineToken {
            id: MachineId::random(),
            public_key: WireGuardPublicKey([0; 32]),
            public_ip: None,
            advertised_endpoints: Vec::new(),
            runtime: MachineRuntime::default(),
            memory_total_bytes: None,
            disk_total_bytes: None,
            disk_available_bytes: None,
            first_key: None,
        };
        let mut wire = serde_json::to_value(&token).unwrap();
        assert_eq!(
            wire.get("memory_total_bytes"),
            Some(&serde_json::Value::Null)
        );
        assert_eq!(wire.get("disk_total_bytes"), Some(&serde_json::Value::Null));
        assert_eq!(
            wire.get("disk_available_bytes"),
            Some(&serde_json::Value::Null)
        );

        let object = wire.as_object_mut().unwrap();
        object.remove("memory_total_bytes");
        object.remove("disk_total_bytes");
        object.remove("disk_available_bytes");
        assert_eq!(serde_json::from_value::<MachineToken>(wire).unwrap(), token);
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct MachineIdentity {
    pub id: MachineId,
    pub name: MachineName,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case", tag = "action", content = "value")]
pub enum PublicIpUpdate {
    #[default]
    Keep,
    Remove,
    Set(IpAddr),
}

/// One atomic metadata edit; omitted fields and Label keys preserve current values.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct MachineUpdate {
    /// One change per Label key: a value sets it, `None` removes it.
    #[serde(default)]
    pub label_changes: BTreeMap<MachineLabelKey, Option<MachineLabelValue>>,
    /// Change Build acceptance independently; `None` preserves it and existing work remains.
    #[serde(default)]
    pub accepts_builds: Option<bool>,
    /// Change application Service acceptance independently; `None` preserves it.
    #[serde(default)]
    pub accepts_services: Option<bool>,
    /// Change trusted Ingress acceptance independently; `None` preserves it.
    #[serde(default)]
    pub accepts_ingress: Option<bool>,
    /// Replace the Machine Name, or preserve it when omitted.
    #[serde(default)]
    pub name: Option<MachineName>,
    /// Explicitly preserve, remove, or replace the advertised public IP.
    #[serde(default)]
    pub public_ip: PublicIpUpdate,
    /// Replace all Advertised Endpoints, or preserve them when omitted.
    #[serde(default)]
    pub advertised_endpoints: Option<Vec<AdvertisedEndpoint>>,
    /// Explicitly preserve, clear to automatic, or set build concurrency.
    #[serde(default)]
    pub build_concurrency: BuildConcurrencyUpdate,
}

impl MachineUpdate {
    /// Whether the patch requests no metadata changes.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.label_changes.is_empty()
            && self.accepts_builds.is_none()
            && self.accepts_services.is_none()
            && self.accepts_ingress.is_none()
            && self.name.is_none()
            && self.public_ip == PublicIpUpdate::Keep
            && self.advertised_endpoints.is_none()
            && self.build_concurrency == BuildConcurrencyUpdate::Keep
    }

    /// Whether the patch sets none of the name, public IP and Advertised Endpoints, so what
    /// it changes is admission policy, which applies without waiting for active Builds.
    /// Every field is named here, so a new one is placed before this compiles.
    #[must_use]
    pub fn is_policy_edit(&self) -> bool {
        let Self {
            label_changes: _,
            accepts_builds: _,
            accepts_services: _,
            accepts_ingress: _,
            name,
            public_ip,
            advertised_endpoints,
            build_concurrency: _,
        } = self;
        name.is_none() && *public_ip == PublicIpUpdate::Keep && advertised_endpoints.is_none()
    }
}

/// A metadata edit that cannot be applied to the observed Machine set.
#[derive(Clone, Debug, Eq, thiserror::Error, PartialEq)]
pub enum MachineUpdateError {
    /// Another observed Machine already uses the requested Name.
    #[error("Machine name is already visible on another Machine")]
    DuplicateName,
    /// Replacing Advertised Endpoints with an empty list is not allowed.
    #[error("at least one Advertised Endpoint is required")]
    MissingEndpoints,
}

/// Apply one complete edit without modifying the source Machine.
///
/// # Errors
/// Rejects a Name used by another visible Machine or an empty endpoint replacement.
pub fn apply_machine_update(
    machine: &Machine,
    visible: &[Machine],
    update: MachineUpdate,
) -> Result<Machine, MachineUpdateError> {
    if update.name.as_ref().is_some_and(|name| {
        name != &machine.name
            && visible
                .iter()
                .any(|other| other.id != machine.id && &other.name == name)
    }) {
        return Err(MachineUpdateError::DuplicateName);
    }
    if update
        .advertised_endpoints
        .as_ref()
        .is_some_and(Vec::is_empty)
    {
        return Err(MachineUpdateError::MissingEndpoints);
    }

    let mut updated = machine.clone();
    for (key, value) in update.label_changes {
        if let Some(value) = value {
            updated.labels.insert(key, value);
        } else {
            updated.labels.remove(&key);
        }
    }
    if let Some(accepts) = update.accepts_builds {
        updated.accepts_builds = accepts;
    }
    if let Some(accepts) = update.accepts_services {
        updated.accepts_services = accepts;
    }
    if let Some(accepts) = update.accepts_ingress {
        updated.accepts_ingress = accepts;
    }
    if let Some(name) = update.name {
        updated.name = name;
    }
    match update.public_ip {
        PublicIpUpdate::Keep => {}
        PublicIpUpdate::Remove => updated.public_ip = None,
        PublicIpUpdate::Set(address) => updated.public_ip = Some(address),
    }
    if let Some(endpoints) = update.advertised_endpoints {
        updated.advertised_endpoints = endpoints;
    }
    match update.build_concurrency {
        BuildConcurrencyUpdate::Keep => {}
        BuildConcurrencyUpdate::Automatic => updated.build_concurrency = None,
        BuildConcurrencyUpdate::Set(concurrency) => {
            updated.build_concurrency = Some(concurrency);
        }
    }
    Ok(updated)
}

/// Current storage evidence observed from one Machine.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum MachineStorageObservation {
    /// Usable ZFS support was not observed.
    Stateless,
    /// ZFS is usable and no Machine Pool is imported.
    Ready,
    /// Exactly one writable `ONLINE` or `DEGRADED` Machine Pool is imported.
    Pool {
        /// Current ZFS Pool size in bytes.
        size_bytes: NonZeroU64,
        /// Current allocated ZFS Pool bytes.
        used_bytes: u64,
        /// Current free ZFS Pool bytes.
        free_bytes: u64,
    },
}

/// An observer-relative view layered over a Machine's advertised record.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct MachineObservation {
    pub machine: Machine,
    pub membership: MembershipObservation,
    /// Raw admin evidence, absent for synthetic membership and older responders.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub membership_evidence: Option<MembershipEvidence>,
    /// Current storage evidence, absent when this observer could not obtain it.
    #[serde(default)]
    pub storage: Option<MachineStorageObservation>,
    #[serde(default)]
    pub selected_endpoint: Option<SelectedEndpoint>,
    /// Entry-local RTT. `ListMachines` omits it; Runtime Watch may include it.
    #[serde(default)]
    pub rtt: Option<RttStatistics>,
    /// The entry's mesh path to this Machine. Absent from the entry's own row, before the
    /// entry has probed the path, and from daemons before 0.3.7.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub path: Option<PathObservation>,
    /// The entry's WireGuard view of this Machine. Absent from the entry's own row, while
    /// the entry can't yet tell, and from daemons before 0.4.0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub wireguard: Option<WireGuardObservation>,
}

/// One Machine's WireGuard view of a peer, judged by the peer's latest handshake.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum WireGuardObservation {
    Up,
    /// No handshake for long enough that nothing this Machine sends the peer arrives.
    Down {
        /// Seconds since the latest handshake, as of the observation; `None` when there
        /// never was one.
        since_handshake_secs: Option<u64>,
    },
    /// A value introduced after this build.
    #[serde(other)]
    Unrecognized,
}

impl MachineObservation {
    /// Whether this Machine answers but its published storage reading says it can't tell
    /// what storage it has, as when its storage pool didn't come back after a reboot.
    #[must_use]
    pub fn storage_pool_missing(&self) -> bool {
        self.invites_rpc()
            && self
                .machine
                .runtime
                .storage
                .is_some_and(|reading| reading.storage.is_none())
    }

    /// Recognized responding peers invite RPC; unrecognized admin values never do.
    #[must_use]
    pub fn invites_rpc(&self) -> bool {
        self.membership_evidence.as_ref().map_or_else(
            || self.membership.invites_rpc(),
            MembershipEvidence::invites_rpc,
        )
    }

    /// Whether a command that sets something on every Server may ask this one: it
    /// responds, and its row is not marked leaving. A role or a capability narrows the set
    /// further, where the command has one.
    #[must_use]
    pub fn can_be_asked(&self) -> bool {
        self.invites_rpc() && self.machine.takes_part()
    }

    /// An Unarrived Machine: omitted, never recorded by this observer's admin, and with
    /// no daemon version in its row. Cloud's Register writes an empty runtime, and a
    /// daemon publishes its own row, version included, only once it participates, so
    /// this observer has no sign the Machine ever participated or held a Service
    /// Container. A row its own daemon marked leaving while the row named no version is
    /// still Unarrived: the mark shows that daemon ran, not that it participated.
    #[must_use]
    pub fn unarrived(&self) -> bool {
        !self.invites_rpc()
            && self.membership_evidence.is_none()
            && matches!(
                self.machine.standing(),
                RowStanding::Registered | RowStanding::Leaving { versioned: false }
            )
    }

    /// Start an observer-relative Machine view with optional observations absent.
    #[must_use]
    pub fn new(machine: Machine, membership: MembershipObservation) -> Self {
        Self {
            machine,
            membership,
            membership_evidence: None,
            storage: None,
            selected_endpoint: None,
            rtt: None,
            path: None,
            wireguard: None,
        }
    }
}

/// Match a Machine by exact ID or observer-relative Name. `all` is identity text.
#[must_use]
pub fn machine_matches_target(machine: &Machine, target: &MachineTarget) -> bool {
    machine.id.as_str() == target.as_str() || machine.name.as_str() == target.as_str()
}

/// Empty Placement is every Machine; otherwise every constraint must match.
#[must_use]
pub fn machine_matches_placement(machine: &Machine, placement: &Placement) -> bool {
    placement
        .constraints
        .iter()
        .all(|constraint| constraint.matches(machine))
}

/// Resolve fan-out selection to visible Machines. `*` selects every visible Machine;
/// other text is a Machine Target.
///
/// # Errors
///
/// Returns [`MachineSelectorError::NoTargets`] when `selectors` is empty,
/// [`MachineSelectorError::NotFound`] when a Machine Target matches nothing,
/// [`MachineSelectorError::Ambiguous`] when a name matches more than one Machine,
/// or [`MachineSelectorError::NoVisibleMachines`] when `*` matches no Machines.
pub fn resolve_machine_selectors(
    visible: &[Machine],
    selectors: &[FanoutSelector],
) -> Result<Vec<Machine>, MachineSelectorError> {
    if selectors.is_empty() {
        return Err(MachineSelectorError::NoTargets);
    }
    let mut targets = Vec::new();
    let mut seen = BTreeSet::new();
    let mut missing = Vec::new();
    for selector in selectors {
        match selector {
            FanoutSelector::All => {
                for machine in visible {
                    if seen.insert(machine.id) {
                        targets.push(machine.clone());
                    }
                }
            }
            FanoutSelector::One(target) => match target.resolve(visible) {
                NameMatches::One(machine) if seen.insert(machine.id) => {
                    targets.push(machine.clone());
                }
                NameMatches::One(_) => {}
                NameMatches::None => missing.push(target.clone()),
                matches @ NameMatches::Ambiguous { .. } => {
                    return Err(MachineSelectorError::Ambiguous {
                        selector: target.clone(),
                        matches: matches.iter().map(|machine| machine.id).collect(),
                    });
                }
            },
        }
    }
    if !missing.is_empty() {
        Err(MachineSelectorError::NotFound(missing))
    } else if targets.is_empty() {
        Err(MachineSelectorError::NoVisibleMachines)
    } else {
        Ok(targets)
    }
}

#[derive(Clone, Debug, Eq, thiserror::Error, PartialEq)]
pub enum MachineSelectorError {
    #[error("no Machine targets were requested")]
    NoTargets,
    #[error("no Machines are visible to this entry Machine")]
    NoVisibleMachines,
    #[error("No Server named {}", .0.iter().map(|target| format!("{:?}", target.as_str())).collect::<Vec<_>>().join(", "))]
    NotFound(Vec<MachineTarget>),
    #[error("{} matches more than one Server; name one by ID: {}", .selector.as_str().escape_debug(), .matches.iter().map(ToString::to_string).collect::<Vec<_>>().join(", "))]
    Ambiguous {
        selector: MachineTarget,
        matches: Vec<MachineId>,
    },
}

/// Membership Observation of advertised Machines from the responder's admin view.
///
/// The responder is Up. A peer absent from `states` is Unknown. Selected endpoint
/// and RTT start empty so the caller can overlay live values.
#[must_use]
pub fn synthesize_membership(
    machines: Vec<Machine>,
    responder_id: &MachineId,
    states: &BTreeMap<ManagementAddress, MembershipEvidence>,
) -> Vec<MachineObservation> {
    machines
        .into_iter()
        .map(|machine| {
            let evidence = (&machine.id != responder_id)
                .then(|| states.get(&machine.management_address()).cloned())
                .flatten();
            let membership = if &machine.id == responder_id {
                MembershipObservation::Up
            } else {
                evidence.as_ref().map_or(
                    MembershipObservation::Unknown,
                    MembershipEvidence::membership,
                )
            };
            MachineObservation {
                membership_evidence: evidence,
                ..MachineObservation::new(machine, membership)
            }
        })
        .collect()
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct RttStatistics {
    pub median_ns: u64,
    pub population_stddev_ns: u64,
}

/// One directed Corrosion RTT observation, retaining the peer's native identity.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct RttObservation {
    pub peer_id: String,
    pub address: SocketAddr,
    #[serde(default)]
    pub machine: Option<MachineIdentity>,
    pub statistics: RttStatistics,
    /// The observing Machine's mesh path to this peer. Absent before it has probed the
    /// path, for a peer it can't name, and from daemons before 0.3.7.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub path: Option<PathObservation>,
    /// The observing Machine's WireGuard view of this peer. Absent while it can't yet
    /// tell, for a peer it can't name, and from daemons before 0.4.0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub wireguard: Option<WireGuardObservation>,
}

/// One Machine's observation of its WireGuard path to a peer, from the full-size probes
/// it sends that peer's management address.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct PathObservation {
    /// Bytes in the largest inner packet this Machine sends the peer: the full
    /// WireGuard MTU, or the lower route MTU it set when larger packets were lost.
    pub mtu: u32,
    pub large_packets: LargePackets,
    /// Whether `mtu` is below this Machine's WireGuard MTU, because larger packets were lost.
    /// Absent from Machines before it was added, which read as not lowered.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(optional, as = "Option<bool>")]
    pub lowered: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum LargePackets {
    /// Packets of `mtu` bytes cross the path both ways.
    Carried,
    /// Small packets cross, but even a 1280-byte packet, the smallest MTU IPv6 allows,
    /// is lost: no MTU this Machine can set carries a large reply.
    Dropped,
    /// A value introduced after this build.
    #[serde(other)]
    Unrecognized,
}

#[must_use]
pub fn rtt_statistics(samples_ms: &[f64]) -> Option<RttStatistics> {
    if samples_ms.is_empty() {
        return None;
    }
    let mut sorted = samples_ms.to_vec();
    sorted.sort_by(f64::total_cmp);
    let middle = sorted.len() / 2;
    let upper = *sorted
        .get(middle)
        .expect("a non-empty sample set has a median");
    let median = if sorted.len().is_multiple_of(2) {
        let lower = *sorted
            .get(middle - 1)
            .expect("an even non-empty sample set has a lower median");
        (lower + upper) / 2.0
    } else {
        upper
    };
    let mean = sorted.iter().sum::<f64>() / sorted.len() as f64;
    let variance = sorted
        .iter()
        .map(|sample| (sample - mean).powi(2))
        .sum::<f64>()
        / sorted.len() as f64;
    Some(RttStatistics {
        median_ns: (median * 1_000_000.0) as u64,
        population_stddev_ns: (variance.sqrt() * 1_000_000.0) as u64,
    })
}

crate::value::open_string_enum!(LocalMachinePhase, Unrecognized {
    Uninitialized => "uninitialized",
    Joining => "joining",
    Participating => "participating",
    Resetting => "resetting",
});

crate::value::open_string_enum!(MembershipObservation, Unrecognized {
    Unknown => "unknown",
    Up => "up",
    Suspect => "suspect",
    Down => "down",
});

/// Membership evidence from the Entry Machine's admin decoder. The tag preserves
/// unrecognized raw values even when they equal a known Membership Observation wire value.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MembershipEvidence {
    Up,
    Suspect,
    Down,
    Unrecognized { raw: String },
}

impl MembershipEvidence {
    /// The legacy observation value, without discarding the separate decoder evidence.
    #[must_use]
    pub fn membership(&self) -> MembershipObservation {
        match self {
            Self::Up => MembershipObservation::Up,
            Self::Suspect => MembershipObservation::Suspect,
            Self::Down => MembershipObservation::Down,
            Self::Unrecognized { raw } => MembershipObservation::Unrecognized(raw.clone()),
        }
    }

    /// Only recognized Up and Suspect evidence invites a peer RPC.
    #[must_use]
    pub fn invites_rpc(&self) -> bool {
        matches!(self, Self::Up | Self::Suspect)
    }
}

impl MembershipObservation {
    /// Up and Suspect invite one peer RPC. Down, Unknown, and Unrecognized do not.
    #[must_use]
    pub fn invites_rpc(&self) -> bool {
        matches!(self, Self::Up | Self::Suspect)
    }
}

#[cfg(test)]
mod placement_tests {
    use crate::{
        MachineId, MachineName, MachineSubnet, Placement, Sealing, SealingPublicKey,
        WireGuardPublicKey,
    };

    use super::{
        BuildConcurrency, BuildConcurrencyUpdate, Machine, MachineObservation, MachineUpdate,
        MembershipEvidence, MembershipObservation, RowStanding, cluster_sealing_key,
        machine_matches_placement,
    };

    fn machine(hex: char, name: &str) -> Machine {
        Machine {
            labels: Default::default(),
            accepts_builds: true,
            accepts_services: true,
            accepts_ingress: true,
            id: MachineId::parse(hex.to_string().repeat(32)).unwrap(),
            name: MachineName::parse(name).unwrap(),
            subnet: MachineSubnet::parse("10.210.0.0/24").unwrap(),
            public_key: WireGuardPublicKey([hex as u8; 32]),
            public_ip: None,
            advertised_endpoints: Vec::new(),
            runtime: Default::default(),
            join_approval: None,
            build_concurrency: None,
        }
    }

    #[test]
    fn automatic_build_concurrency_follows_services_role_and_ram() {
        const GB: u64 = 1_000_000_000;
        let automatic =
            |services, memory| usize::from(BuildConcurrency::automatic(services, memory));
        assert_eq!(automatic(true, Some(64 * GB)), 1);
        assert_eq!(automatic(false, None), 1);
        assert_eq!(automatic(false, Some(2 * GB)), 1);
        assert_eq!(automatic(false, Some(8 * GB + 1)), 2);
        assert_eq!(automatic(false, Some(12 * GB)), 3);
        assert_eq!(automatic(false, Some(64 * GB)), 4);
        assert!(BuildConcurrency::parse("0").is_err());
        assert!(BuildConcurrency::parse("256").is_err());
        assert_eq!(usize::from(BuildConcurrency::parse("8").unwrap()), 8);
    }

    #[test]
    fn older_records_decode_as_automatic_and_updates_keep_clear_or_set() {
        let mut machine = machine('a', "builder");
        machine.accepts_services = false;
        machine.runtime.memory_total_bytes = Some(16_500_000_000);
        let mut wire = serde_json::to_value(&machine).unwrap();
        let object = wire.as_object_mut().unwrap();
        object.remove("build_concurrency");
        object
            .get_mut("runtime")
            .and_then(serde_json::Value::as_object_mut)
            .unwrap()
            .remove("memory_total_bytes");
        let older: Machine = serde_json::from_value(wire).unwrap();
        assert_eq!(older.build_concurrency, None);
        assert_eq!(older.runtime.memory_total_bytes, None);
        assert_eq!(usize::from(machine.effective_build_concurrency()), 4);

        let two = BuildConcurrency::parse("2").unwrap();
        let update = |machine: &Machine, build_concurrency| {
            super::apply_machine_update(
                machine,
                &[],
                MachineUpdate {
                    build_concurrency,
                    ..Default::default()
                },
            )
            .unwrap()
        };
        assert!(
            !MachineUpdate {
                build_concurrency: BuildConcurrencyUpdate::Automatic,
                ..Default::default()
            }
            .is_empty()
        );
        let set = update(&machine, BuildConcurrencyUpdate::Set(two));
        assert_eq!(set.effective_build_concurrency(), two);
        assert_eq!(update(&set, BuildConcurrencyUpdate::Keep), set);
        let cleared = update(&set, BuildConcurrencyUpdate::Automatic);
        assert_eq!(cleared.build_concurrency, None);
        assert_eq!(usize::from(cleared.effective_build_concurrency()), 4);
    }

    #[test]
    fn only_an_omitted_row_with_no_sign_of_running_is_unarrived() {
        let registered =
            MachineObservation::new(machine('a', "claimed"), MembershipObservation::Down);
        assert!(registered.unarrived());

        let mut recorded = registered.clone();
        recorded.membership_evidence = Some(MembershipEvidence::Down);
        assert!(!recorded.unarrived(), "the admin recorded it, even as Down");

        let mut versioned = registered.clone();
        versioned.machine.runtime.daemon_version = "0.3.0".into();
        assert!(!versioned.unarrived(), "its row names a daemon version");

        let mut leaving = registered.clone();
        leaving.machine.runtime.leaving = true;
        assert!(
            leaving.unarrived(),
            "its row is marked leaving but names no daemon version"
        );

        let mut leaving_versioned = versioned;
        leaving_versioned.machine.runtime.leaving = true;
        assert!(
            !leaving_versioned.unarrived(),
            "its row is marked leaving and names a daemon version"
        );

        let mut answering = registered;
        answering.membership = MembershipObservation::Up;
        assert!(!answering.unarrived(), "it invites RPC");
    }

    #[test]
    fn a_rows_standing_reads_its_version_and_leaving_mark_and_leaving_wins() {
        for (version, leaving, expected) in [
            ("", false, RowStanding::Registered),
            ("0.3.0", false, RowStanding::Versioned),
            ("", true, RowStanding::Leaving { versioned: false }),
            ("0.3.0", true, RowStanding::Leaving { versioned: true }),
            ("  ", false, RowStanding::Versioned),
            ("  ", true, RowStanding::Leaving { versioned: true }),
        ] {
            let mut row = machine('a', "row");
            row.runtime.daemon_version = version.into();
            row.runtime.leaving = leaving;
            assert_eq!(
                row.standing(),
                expected,
                "daemon version {version:?}, leaving {leaving}"
            );
        }

        for (runtime, expected) in [
            (serde_json::json!({}), RowStanding::Registered),
            (
                serde_json::json!({ "daemon_version": "0.3.0" }),
                RowStanding::Versioned,
            ),
            (
                serde_json::json!({ "daemon_version": "0.3.0", "leaving": false }),
                RowStanding::Versioned,
            ),
            (
                serde_json::json!({ "daemon_version": "", "leaving": true }),
                RowStanding::Leaving { versioned: false },
            ),
        ] {
            let mut wire = serde_json::to_value(machine('a', "row")).unwrap();
            *wire.get_mut("runtime").unwrap() = runtime.clone();
            let row: Machine = serde_json::from_value(wire).unwrap();
            assert_eq!(row.standing(), expected, "runtime {runtime}");
        }
    }

    #[test]
    fn a_machine_takes_part_unless_its_row_is_marked_leaving() {
        for (version, leaving, takes_part) in [
            ("", false, true),
            ("0.3.0", false, true),
            ("", true, false),
            ("0.3.0", true, false),
        ] {
            let mut row = machine('a', "row");
            row.runtime.daemon_version = version.into();
            row.runtime.leaving = leaving;
            assert_eq!(
                row.takes_part(),
                takes_part,
                "daemon version {version:?}, leaving {leaving}"
            );
        }
    }

    #[test]
    fn a_command_asks_only_a_responding_machine_that_is_not_leaving() {
        for (membership, leaving, asked) in [
            (MembershipObservation::Up, false, true),
            (MembershipObservation::Suspect, false, true),
            (MembershipObservation::Down, false, false),
            (MembershipObservation::Up, true, false),
        ] {
            let mut row = machine('a', "row");
            row.runtime.leaving = leaving;
            let observed = MachineObservation::new(row, membership.clone());
            assert_eq!(
                observed.can_be_asked(),
                asked,
                "{membership:?}, leaving {leaving}"
            );
        }
    }

    #[test]
    fn the_cluster_key_is_the_first_machines_held_one() {
        let key = |byte| SealingPublicKey::from_bytes([byte; 32]);
        let with = |letter, sealing| {
            let mut row = machine(letter, "row");
            row.runtime.sealing = sealing;
            row
        };
        let held = |byte| {
            Some(Sealing::Held {
                public_key: key(byte),
            })
        };
        let awaits = Some(Sealing::AwaitsRecovery { public_key: key(9) });
        let rows = [
            with('a', None),
            with('b', Some(Sealing::NeedsAccess)),
            with('c', awaits),
            with('d', held(1)),
            with('e', held(2)),
        ];
        assert_eq!(rows[3].held_sealing_key(), Some(key(1)));
        for row in &rows[..3] {
            assert_eq!(row.held_sealing_key(), None);
        }
        assert_eq!(cluster_sealing_key(&rows), Some(key(1)));
        assert_eq!(
            cluster_sealing_key(rows[4..].iter().chain(&rows[..4])),
            Some(key(2))
        );
        assert_eq!(cluster_sealing_key(&rows[..3]), None);
        assert_eq!(cluster_sealing_key(&[]), None);
    }

    #[test]
    fn empty_placement_matches_every_machine() {
        let first = machine('a', "first");
        assert!(machine_matches_placement(&first, &Placement::default()));
    }

    #[test]
    fn placement_constraints_follow_swarm_matching() {
        let mut first = machine('a', "first");
        first
            .labels
            .insert("Region".parse().unwrap(), "EU-West".parse().unwrap());
        for (expressions, expected) in [
            (vec!["node.labels.Region==eu-WEST"], true),
            (vec!["node.labels.region==eu-west"], false),
            (vec!["node.labels.missing!=anything"], true),
            (vec!["node.labels.missing==anything"], false),
            (vec!["node.labels.Region==eu-*"], false),
            (
                vec![
                    "node.labels.Region==eu-west",
                    "node.id!=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                ],
                false,
            ),
            (vec!["node.id==AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"], true),
        ] {
            let placement = Placement {
                constraints: expressions
                    .into_iter()
                    .map(|text| crate::PlacementConstraint::parse(text).unwrap())
                    .collect(),
            };
            assert_eq!(machine_matches_placement(&first, &placement), expected);
        }
    }
}

#[cfg(test)]
mod machine_runtime_capabilities_tests {
    use serde_json::json;

    use super::{Claim, MachineRuntime};

    #[test]
    fn a_row_claims_nothing_when_its_list_is_empty_and_lacks_only_what_a_populated_list_omits() {
        let claim = |capabilities: &[&str], asked: &str| {
            let runtime = MachineRuntime {
                capabilities: capabilities.iter().map(|name| (*name).to_owned()).collect(),
                ..MachineRuntime::default()
            };
            runtime.claim(asked)
        };
        let cases = [
            (&[][..], Claim::Unclaimed, true),
            (&["ployz.a.v1"][..], Claim::Advertises, true),
            (&["ployz.a.v1", "ployz.b.v1"][..], Claim::Advertises, true),
            (&["ployz.b.v1"][..], Claim::Lacks, false),
        ];
        for (capabilities, expected, may_ask) in cases {
            let got = claim(capabilities, "ployz.a.v1");
            assert_eq!(got, expected, "{capabilities:?}");
            assert_eq!(got.may_ask(), may_ask, "{capabilities:?}");
        }
    }

    #[test]
    fn runtime_without_capabilities_decodes_to_an_empty_set() {
        let runtime: MachineRuntime =
            serde_json::from_value(json!({ "daemon_version": "0.2.4" })).unwrap();
        assert!(runtime.capabilities.is_empty());
        assert_eq!(runtime.store_filesystem, None);
    }

    #[test]
    fn runtime_store_filesystem_round_trips() {
        let runtime: MachineRuntime = serde_json::from_value(json!({
            "daemon_version": "0.3.0",
            "store_filesystem": "zfs",
        }))
        .unwrap();
        assert_eq!(runtime.store_filesystem.as_deref(), Some("zfs"));
        let encoded = serde_json::to_value(&runtime).unwrap();
        assert_eq!(
            serde_json::from_value::<MachineRuntime>(encoded).unwrap(),
            runtime
        );
    }

    /// A row written by a daemon that encodes the identity differently must still load
    /// as a Machine; an identity this daemon cannot read claims nothing, like none.
    #[test]
    fn runtime_with_an_unreadable_management_identity_decodes_to_none() {
        for unreadable in [
            json!("not-hex"),
            json!([]),
            json!({}),
            json!(7),
            json!(true),
        ] {
            let runtime: MachineRuntime = serde_json::from_value(json!({
                "daemon_version": "0.3.2",
                "management_identity": unreadable,
            }))
            .unwrap();
            assert_eq!(runtime.management_identity, None, "{unreadable}");
        }
    }

    #[test]
    fn runtime_with_capabilities_decodes_the_set() {
        let runtime: MachineRuntime = serde_json::from_value(json!({
            "daemon_version": "0.2.5",
            "capabilities": ["ployz.logs.tail.v1", "ployz.build.v1", "ployz.logs.tail.v1"],
        }))
        .unwrap();
        assert_eq!(
            runtime.capabilities.into_iter().collect::<Vec<_>>(),
            ["ployz.build.v1", "ployz.logs.tail.v1"]
        );
    }
}

#[cfg(test)]
mod client_key_tests {
    use serde_json::json;

    use super::ClientKey;

    #[test]
    fn a_client_key_serializes_as_its_bytes_and_displays_as_hex() {
        let key = ClientKey::from_bytes([0xab; 32]);

        assert_eq!(serde_json::to_value(key).unwrap(), json!(vec![0xab; 32]));
        assert_eq!(
            serde_json::from_value::<ClientKey>(json!(vec![0xab; 32])).unwrap(),
            key
        );
        assert_eq!(key.to_string(), "ab".repeat(32));
    }
}

#[cfg(test)]
mod mesh_prefix_tests {
    use super::{WireGuardPublicKey, management_address, mesh_cidr};

    #[test]
    fn the_mesh_prefix_is_fdcc_slash_16_in_every_management_address() {
        assert_eq!(mesh_cidr(), "fdcc::/16");
        let address = management_address(WireGuardPublicKey([0xab; 32]));
        assert_eq!(
            address.0.to_string(),
            "fdcc:abab:abab:abab:abab:abab:abab:abab"
        );
    }
}

#[cfg(test)]
mod docker_disk_tests {
    use std::num::NonZeroU64;

    use serde_json::json;

    use super::{DockerDiskFlags, MachineRuntime, MachineStorageObservation, StorageReading};

    const FLOOR: Option<u64> = Some(8_000_000_000);

    fn walk(free: &[u64]) -> Vec<DockerDiskFlags> {
        let mut published = None;
        free.iter()
            .map(|&free_bytes| {
                let read = DockerDiskFlags::read(published, free_bytes, FLOOR);
                published = Some(read);
                read
            })
            .collect()
    }

    #[test]
    fn a_disk_hovering_at_a_line_flips_once_and_clears_only_past_the_margin() {
        let nearly_full = |free: &[u64]| {
            walk(free)
                .iter()
                .map(|flags| flags.nearly_full)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            nearly_full(&[
                1_000_000_000,
                999_999_999,
                1_020_000_000,
                990_000_000,
                1_099_999_999
            ]),
            [false, true, true, true, true]
        );
        assert_eq!(
            nearly_full(&[900_000_000, 1_100_000_000, 1_050_000_000]),
            [true, false, false]
        );
        let under_floor = |free: &[u64]| {
            walk(free)
                .iter()
                .map(|flags| flags.under_build_floor)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            under_floor(&[
                8_100_000_000,
                7_900_000_000,
                8_700_000_000,
                8_800_000_000,
                8_100_000_000
            ]),
            [false, true, true, false, false]
        );
    }

    #[test]
    fn a_machine_without_a_build_floor_is_never_under_it() {
        assert!(!DockerDiskFlags::read(None, 1, None).under_build_floor);
    }

    #[test]
    fn an_older_daemons_row_reads_as_building_and_its_disk_reading_as_flags() {
        let runtime: MachineRuntime = serde_json::from_value(json!({
            "running_builds": 2,
            "docker_disk": {
                "free_bytes": 4_100_000_000_u64,
                "observed_at_unix_seconds": 0,
                "build_cache_floor_bytes": 8_100_000_000_u64,
            },
        }))
        .unwrap();
        assert!(runtime.is_building());
        assert_eq!(
            runtime.docker_disk(),
            Some(DockerDiskFlags {
                nearly_full: false,
                under_build_floor: true,
            })
        );
        let idle: MachineRuntime = serde_json::from_value(json!({ "running_builds": 0 })).unwrap();
        assert!(!idle.is_building());
        assert_eq!(idle.docker_disk(), None);
    }

    #[test]
    fn a_newer_daemons_row_is_read_by_its_flags_and_relayed_as_written() {
        let runtime = MachineRuntime {
            building: Some(true),
            docker_disk_flags: Some(DockerDiskFlags {
                nearly_full: true,
                under_build_floor: false,
            }),
            ..MachineRuntime::default()
        };
        let encoded = serde_json::to_value(&runtime).unwrap();
        assert_eq!(encoded.get("running_builds"), None);
        assert_eq!(encoded.get("docker_disk"), None);
        let decoded: MachineRuntime = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded, runtime);
        assert!(decoded.is_building());
        assert!(decoded.docker_disk().unwrap().nearly_full);
    }

    #[test]
    fn storage_republishes_on_a_state_or_pool_size_change_never_on_usage() {
        let pool = |size: u64, used: u64| {
            Some(MachineStorageObservation::Pool {
                size_bytes: NonZeroU64::new(size).unwrap(),
                used_bytes: used,
                free_bytes: size - used,
            })
        };
        let published = StorageReading {
            storage: pool(100 << 30, 1 << 30),
            observed_at_unix_seconds: 0,
        };
        assert!(!published.republishes(pool(100 << 30, 90 << 30)));
        assert!(published.republishes(pool(200 << 30, 1 << 30)));
        assert!(published.republishes(Some(MachineStorageObservation::Ready)));
        assert!(published.republishes(None));
    }
}
