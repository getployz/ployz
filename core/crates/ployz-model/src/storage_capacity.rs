//! Shared provisioning arithmetic for observed plans and machine-local admission.

use crate::{Bytes, ValueError};
use std::collections::BTreeMap;
use std::fmt;
use std::fmt::Display;
use std::fmt::Formatter;
use std::num::NonZeroU64;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::{CodedRefusal, DockerVolumeName, Evidence, RpcError, RpcErrorCode};

/// Bytes in one GiB; Pool growth rounds up to a multiple of it.
pub const STORAGE_GIB: u64 = 1024 * 1024 * 1024;

/// The physical backing from which a Machine can provision storage.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StorageBacking {
    /// No imported Pool or recoverable backing file exists.
    Unallocated {
        /// Total size of the host filesystem in bytes.
        host_total_bytes: u64,
        /// Bytes currently available to allocation on the host filesystem.
        host_available_bytes: u64,
    },
    /// Ployz can grow its preallocated backing file on the host root.
    RootBacked {
        /// Observed usable Pool size in bytes.
        pool_size_bytes: u64,
        /// Logical backing file length in bytes.
        backing_length_bytes: u64,
        /// Physical bytes allocated to the backing file.
        backing_allocated_bytes: u64,
        /// Total size of the host filesystem in bytes.
        host_total_bytes: u64,
        /// Bytes currently available to allocation on the host filesystem.
        host_available_bytes: u64,
    },
    /// An operator-managed Pool cannot be automatically expanded.
    Fixed {
        /// Observed usable Pool size in bytes.
        pool_size_bytes: u64,
    },
}

/// What a Machine's copy of a Volume is for. Derived from the dataset's place and its
/// markers, never from the readonly bit alone.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum CopyRole {
    /// A writable root.
    Writer,
    /// A mirror slot Docker never sees.
    Slot,
    /// A read-only root a run holds.
    Switching,
}

/// Where a Machine's copy of a Volume sits: its [`CopyRole`] with what a slot's Machine
/// recorded the slot as, which only a slot has. The wire spells it as the two fields
/// `role` and `slot_role`; this is their one decoding.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CopyPlace {
    Writer,
    Switching,
    /// `None` until a step marked the slot, and from older daemons.
    Slot(Option<crate::SlotRole>),
}

impl CopyPlace {
    /// The place a `role` and `slot_role` pair names; a `slot_role` on any role but a slot
    /// is read as absent.
    #[must_use]
    pub const fn of(role: CopyRole, slot_role: Option<crate::SlotRole>) -> Self {
        match role {
            CopyRole::Writer => Self::Writer,
            CopyRole::Switching => Self::Switching,
            CopyRole::Slot => Self::Slot(slot_role),
        }
    }

    #[must_use]
    pub const fn role(self) -> CopyRole {
        match self {
            Self::Writer => CopyRole::Writer,
            Self::Switching => CopyRole::Switching,
            Self::Slot(_) => CopyRole::Slot,
        }
    }

    #[must_use]
    pub const fn slot_role(self) -> Option<crate::SlotRole> {
        match self {
            Self::Slot(slot_role) => slot_role,
            Self::Writer | Self::Switching => None,
        }
    }
}

/// One copy of a Volume on a Machine and the bytes it commits.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct ProvisionedCopy {
    role: CopyRole,
    pub maximum_bytes: ProvisionedVolumeMaximumBytes,
    /// ZFS `referenced` bytes of the copy's data: a root's, or its slot `fs`'s, zero
    /// until a slot holds a copy.
    pub used_bytes: u64,
    /// What a slot's Machine recorded it as; unset on every other role and from older daemons.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    slot_role: Option<crate::SlotRole>,
}

impl ProvisionedCopy {
    #[must_use]
    pub const fn new(
        place: CopyPlace,
        maximum_bytes: ProvisionedVolumeMaximumBytes,
        used_bytes: u64,
    ) -> Self {
        Self {
            role: place.role(),
            maximum_bytes,
            used_bytes,
            slot_role: place.slot_role(),
        }
    }

    #[must_use]
    pub const fn place(&self) -> CopyPlace {
        CopyPlace::of(self.role, self.slot_role)
    }

    /// The two wire fields as received, for an observation that repeats them whole.
    pub(crate) const fn wire_pair(&self) -> (CopyRole, Option<crate::SlotRole>) {
        (self.role, self.slot_role)
    }
}

/// Fresh storage evidence, including commitments whose Docker metadata may be missing.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct StorageCapacity {
    /// Observed physical backing and host filesystem capacity.
    pub backing: StorageBacking,
    /// Allocated Pool bytes outside the managed datasets, including snapshots and metadata.
    pub unmanaged_used_bytes: u64,
    /// Every managed dataset commitment, including Volumes without Docker metadata.
    pub volumes: BTreeMap<DockerVolumeName, ProvisionedVolumeMaximumBytes>,
    /// Every copy on this Machine by role, slots included. A daemon that predates roles
    /// omits it; its `volumes` are then writers.
    #[serde(default)]
    pub copies: BTreeMap<DockerVolumeName, ProvisionedCopy>,
    /// Every mirror slot's bound, summed apart from `copies`, where a root of the same name
    /// hides its slot. Zero from a daemon that predates it.
    #[serde(default)]
    pub slot_bound_bytes: u64,
}

impl StorageCapacity {
    /// The role of every copy this Machine holds, roots of older daemons as writers.
    pub fn roles(&self) -> impl Iterator<Item = (&DockerVolumeName, CopyRole)> {
        self.volumes
            .keys()
            .filter(|name| !self.copies.contains_key(*name))
            .map(|name| (name, CopyRole::Writer))
            .chain(
                self.copies
                    .iter()
                    .map(|(name, copy)| (name, copy.place().role())),
            )
    }
}

/// Capacity required by the complete set of requested Volumes on one Machine.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct StorageBudget {
    /// Sum of unique bounds requested by this deployment, including reused Volumes.
    pub requested_bytes: u64,
    /// Bounds not already committed by existing managed datasets.
    pub additional_commitment_bytes: u64,
    /// Conservative backing-growth estimate; initial Pools include one GiB for ZFS size loss.
    /// Allocation rechecks actual usable capacity, which cannot be known before Pool creation.
    pub required_growth_bytes: u64,
    /// Free host filesystem bytes, or remaining usable capacity for a fixed Pool.
    pub available_bytes: u64,
    /// Host filesystem bytes retained for the OS; zero for a fixed Pool.
    pub reserve_bytes: u64,
}

/// Storage admission failure shared by the planner, daemon, and SDK.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS, thiserror::Error)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum StorageCapacityError {
    #[error("Not enough disk space: about {} more free space is needed, including storage overhead and OS reserve. Free disk space, expand the disk, or reduce requested volume sizes.", shortfall(*required_growth_bytes, *available_bytes, *reserve_bytes))]
    /// The complete request would consume the protected host reserve.
    InsufficientStorage {
        /// Additional physical backing required in bytes.
        required_growth_bytes: u64,
        /// Observed available bytes before preserving the reserve.
        available_bytes: u64,
        /// Host bytes retained for the operating system.
        reserve_bytes: u64,
    },
    #[error("{}", pool_full(*required_bytes, *capacity_bytes, *committed_bytes, *requested_bytes))]
    /// A fixed Pool cannot hold the complete request.
    PoolCannotGrow {
        /// Total Pool capacity required including overhead and occupancy.
        required_bytes: u64,
        /// Observed usable capacity of the fixed Pool.
        capacity_bytes: u64,
        /// Every Volume size limit the Pool would hold, the requested ones included.
        #[serde(default)]
        committed_bytes: u64,
        /// The size limits this request adds to the Pool.
        #[serde(default)]
        requested_bytes: u64,
    },
    #[error("This Server's storage pool is missing")]
    /// The Machine has held a Pool that isn't imported, so it can't say what it holds.
    PoolMissing,
    #[error("{}", not_responding(command, *stuck_in_kernel))]
    /// A `zfs` or `zpool` call hung, as on a suspended Pool or a stuck import.
    StorageNotResponding {
        command: String,
        since_unix_seconds: u64,
        /// It still runs after SIGKILL, blocked in the kernel.
        stuck_in_kernel: bool,
    },
    #[error("Storage capacity is unknown: {message}")]
    /// Capacity cannot be established from the available evidence.
    StorageCapacityUnknown {
        /// The missing or invalid evidence.
        message: String,
    },
    #[error(
        "Volume {name} is requested larger than its existing bound, or at two sizes at once; it will not be grown or replaced"
    )]
    /// An existing Volume's bound is below the request, or one request names it twice at different sizes.
    VolumeSizeConflict {
        /// The conflicting Volume.
        name: DockerVolumeName,
    },
}

impl StorageCapacityError {
    #[must_use]
    pub fn pool_missing(error: &RpcError) -> bool {
        error.evidence::<Self>() == Some(Self::PoolMissing)
    }

    #[must_use]
    pub fn not_responding(error: &RpcError) -> bool {
        matches!(
            error.evidence::<Self>(),
            Some(Self::StorageNotResponding { .. })
        )
    }

    /// A readable RPC failure with stable, machine-readable capacity details.
    #[must_use]
    pub fn into_rpc_error(self) -> RpcError {
        RpcError::refused(&self, self.to_string())
    }
}

impl Evidence for StorageCapacityError {
    const KEY: Option<&'static str> = None;

    fn to_details(&self) -> serde_json::Value {
        let mut details = serde_json::to_value(self).expect("storage error is JSON serializable");
        if let Self::InsufficientStorage {
            required_growth_bytes,
            available_bytes,
            reserve_bytes,
        } = self
        {
            let fields = details
                .as_object_mut()
                .expect("storage errors serialize as objects");
            fields.insert(
                "shortfall_bytes".into(),
                serde_json::json!(
                    (u128::from(*required_growth_bytes) + u128::from(*reserve_bytes))
                        .saturating_sub(u128::from(*available_bytes))
                        .min(u128::from(u64::MAX)) as u64
                ),
            );
            fields.insert(
                "suggestions".into(),
                serde_json::json!([
                    "Free disk space",
                    "Expand the disk",
                    "Reduce requested volume sizes"
                ]),
            );
        }
        details
    }
}

impl CodedRefusal for StorageCapacityError {
    fn code(&self) -> RpcErrorCode {
        if matches!(
            self,
            Self::StorageCapacityUnknown { .. }
                | Self::PoolMissing
                | Self::StorageNotResponding { .. }
        ) {
            RpcErrorCode::Unavailable
        } else {
            RpcErrorCode::Conflict
        }
    }
}

fn not_responding(command: &str, stuck_in_kernel: bool) -> String {
    let fix = if stuck_in_kernel {
        "Run zpool status there; zpool clear or a reboot frees a suspended pool"
    } else {
        "Run zpool status there to see why"
    };
    format!("This Server's storage is not responding: `{command}` hung. {fix}")
}

fn shortfall(growth: u64, available: u64, reserve: u64) -> Bytes {
    Bytes(growth.saturating_add(reserve).saturating_sub(available))
}

const POOL_FULL_DOCS: &str =
    "https://ployz.dev/docs/troubleshooting/servers#a-servers-storage-pool-is-full";

fn pool_full(required: u64, capacity: u64, committed: u64, requested: u64) -> String {
    let other = required.saturating_sub(storage_with_headroom(committed).unwrap_or(required));
    let fix = format!("See {POOL_FULL_DOCS} to grow the pool, or lower size limits.");
    let existing = committed.saturating_sub(requested);
    let held = [
        (
            existing,
            if requested == 0 {
                "volume size limits"
            } else {
                "other volumes' limits"
            },
        ),
        (other, "snapshots and other data"),
    ]
    .into_iter()
    .filter(|(bytes, _)| *bytes > 0)
    .map(|(bytes, what)| format!("{what} take {}", Bytes(bytes)))
    .collect::<Vec<_>>()
    .join(" and ");
    if requested == 0 {
        return format!(
            "The storage pool holds {} and needs {}: {held}. {fix}",
            Bytes(capacity),
            Bytes(required),
        );
    }
    let room = most_committable(capacity.saturating_sub(other)).saturating_sub(existing);
    let held = if held.is_empty() {
        String::new()
    } else {
        format!(" Of its {}, {held}.", Bytes(capacity))
    };
    format!(
        "The storage pool has room for {} more of volume size limits, and this asks for {}.{held} {fix}",
        Bytes(room),
        Bytes(requested),
    )
}

fn most_committable(free: u64) -> u64 {
    let (mut fits, mut over) = (0u64, free.saturating_add(1));
    while over - fits > 1 {
        let mid = fits + (over - fits) / 2;
        if storage_with_headroom(mid).is_ok_and(|needed| needed <= free) {
            fits = mid;
        } else {
            over = mid;
        }
    }
    fits
}

fn unknown(message: &str) -> StorageCapacityError {
    StorageCapacityError::StorageCapacityUnknown {
        message: message.into(),
    }
}

/// The least headroom a Pool keeps beside its commitments, small enough that a 1 GiB Volume
/// fits on an 8 GiB disk.
const MINIMUM_HEADROOM_BYTES: u64 = 256 * 1024 * 1024;

/// The root space kept for the operating system, its images and logs: a tenth of the disk, at
/// least this on a small one and at most [`MAXIMUM_HOST_RESERVE_BYTES`] on a large one.
const MINIMUM_HOST_RESERVE_BYTES: u64 = STORAGE_GIB;
const MAXIMUM_HOST_RESERVE_BYTES: u64 = 20 * STORAGE_GIB;

/// What ZFS keeps for itself of a new file-backed Pool's backing of `size` bytes: the space past
/// its last whole metaslab, plus labels. Below 4 GiB a metaslab is at most 256 MiB; up to 100 GiB
/// it's 512 MiB, and beyond that at most a hundredth of the Pool. A first Pool allocates this up
/// front, so it doesn't grow by a whole GiB the moment it's created.
#[must_use]
pub fn first_pool_zfs_bytes(size: u64) -> u64 {
    const MIB: u64 = 1024 * 1024;
    if size < 3 * STORAGE_GIB + 512 * MIB {
        return 384 * MIB;
    }
    (size / 100).max(512 * MIB) + 128 * MIB
}

/// Pool headroom applied consistently when planning, creating, and growing.
///
/// # Errors
/// Returns unknown capacity if arithmetic overflows.
pub fn storage_with_headroom(commitment: u64) -> Result<u64, StorageCapacityError> {
    commitment
        .checked_add((commitment / 10).max(MINIMUM_HEADROOM_BYTES))
        .ok_or_else(|| unknown("commitments overflow u64"))
}

/// The Pool size that holds `commitment` with its headroom beside `other` bytes. ZFS keeps back
/// a 32nd of a Pool, at most 128 GiB, which the headroom covers only while `other` is small.
///
/// # Errors
/// Returns unknown capacity if arithmetic overflows.
pub fn storage_set_aside(commitment: u64, other: u64) -> Result<u64, StorageCapacityError> {
    let overflow = || unknown("Pool occupancy overflows u64");
    let held = commitment.checked_add(other).ok_or_else(overflow)?;
    let kept_back = (held / 31 + 1).min(128 * STORAGE_GIB);
    let usable = held.checked_add(kept_back).ok_or_else(overflow)?;
    let headroomed = storage_with_headroom(commitment)?
        .checked_add(other)
        .ok_or_else(overflow)?;
    Ok(headroomed.max(usable))
}

/// Root space preserved for the operating system.
#[must_use]
pub fn storage_host_reserve(total: u64) -> u64 {
    (total / 10).clamp(MINIMUM_HOST_RESERVE_BYTES, MAXIMUM_HOST_RESERVE_BYTES)
}

/// Rounded backing growth, preserving the difference between backing length and ZFS size.
///
/// # Errors
/// Returns unknown capacity for invalid observations or overflow.
pub fn storage_growth_target(
    length: u64,
    observed: u64,
    minimum: u64,
) -> Result<u64, StorageCapacityError> {
    if length < observed {
        return Err(unknown("backing length is below the observed Pool size"));
    }
    minimum
        .checked_sub(observed)
        .and_then(|extension| extension.checked_next_multiple_of(STORAGE_GIB))
        .and_then(|extension| length.checked_add(extension))
        .ok_or_else(|| unknown("Pool growth overflow or inconsistent observation"))
}

impl StorageCapacity {
    /// Evaluate all requested Volumes together; existing names and shared mounts count once.
    ///
    /// # Errors
    /// Returns a typed shortage, conflicting bound, or unknown capacity.
    pub fn budget(
        &self,
        requested: &BTreeMap<DockerVolumeName, ProvisionedVolumeMaximumBytes>,
    ) -> Result<StorageBudget, StorageCapacityError> {
        let mut additional = 0u64;
        for (name, maximum) in requested {
            match self.volumes.get(name) {
                Some(existing) if existing < maximum => {
                    return Err(StorageCapacityError::VolumeSizeConflict { name: name.clone() });
                }
                Some(_) => {}
                None => {
                    additional = additional
                        .checked_add(maximum.get())
                        .ok_or_else(|| unknown("requested bounds overflow u64"))?
                }
            }
        }
        let commitment = self
            .volumes
            .values()
            .map(|maximum| maximum.get())
            .try_fold(additional, u64::checked_add)
            .ok_or_else(|| unknown("existing commitments overflow u64"))?;
        let requested_bytes = requested
            .values()
            .map(|maximum| maximum.get())
            .try_fold(0u64, u64::checked_add)
            .ok_or_else(|| unknown("requested bounds overflow u64"))?;
        let admitted = self.admit(commitment).map_err(|mut error| {
            if let StorageCapacityError::PoolCannotGrow {
                requested_bytes, ..
            } = &mut error
            {
                *requested_bytes = additional;
            }
            error
        })?;
        Ok(StorageBudget {
            requested_bytes,
            additional_commitment_bytes: additional,
            ..admitted
        })
    }

    /// The largest further Provisioned Volume bound this Machine's Pool admits now, net of
    /// every root and slot bound it already commits, growing its backing where it can.
    ///
    /// # Errors
    /// Returns unknown capacity for inconsistent observations.
    pub fn committable_bytes(&self) -> Result<u64, StorageCapacityError> {
        let committed = self
            .volumes
            .values()
            .map(|maximum| maximum.get())
            .try_fold(self.slot_bound_bytes, u64::checked_add)
            .ok_or_else(|| unknown("existing commitments overflow u64"))?;
        match self.admit(committed) {
            Ok(_) => {}
            Err(error @ StorageCapacityError::StorageCapacityUnknown { .. }) => return Err(error),
            Err(_) => return Ok(0),
        }
        // Admission only gets harder as the commitment grows, on every backing. A
        // commitment of u64::MAX overflows its headroom, so the top starts refused.
        let (mut admitted, mut refused) = (0u64, u64::MAX - committed);
        while refused - admitted > 1 {
            let extra = admitted + (refused - admitted) / 2;
            if self.admit(committed + extra).is_ok() {
                admitted = extra;
            } else {
                refused = extra;
            }
        }
        Ok(admitted)
    }

    fn admit(&self, commitment: u64) -> Result<StorageBudget, StorageCapacityError> {
        let minimum = storage_with_headroom(commitment)?
            .checked_add(self.unmanaged_used_bytes)
            .ok_or_else(|| unknown("Pool occupancy overflows u64"))?;
        let (growth, available, reserve) = match self.backing {
            StorageBacking::Unallocated {
                host_total_bytes,
                host_available_bytes,
            } => {
                validate_host(host_total_bytes, host_available_bytes)?;
                if !self.volumes.is_empty() || self.unmanaged_used_bytes != 0 {
                    return Err(unknown(
                        "an unallocated Pool cannot have existing commitments or occupancy",
                    ));
                }
                (
                    if commitment == 0 {
                        0
                    } else {
                        minimum
                            .checked_add(first_pool_zfs_bytes(minimum))
                            .ok_or_else(|| unknown("initial Pool estimate overflows u64"))?
                    },
                    host_available_bytes,
                    storage_host_reserve(host_total_bytes),
                )
            }
            StorageBacking::RootBacked {
                pool_size_bytes,
                backing_length_bytes,
                backing_allocated_bytes,
                host_total_bytes,
                host_available_bytes,
            } => {
                validate_host(host_total_bytes, host_available_bytes)?;
                if pool_size_bytes == 0
                    || self.unmanaged_used_bytes > pool_size_bytes
                    || backing_length_bytes < pool_size_bytes
                {
                    return Err(unknown("Machine Pool size observations are inconsistent"));
                }
                // A TRIM punches holes in the backing file; admission allocates them again.
                let target = if minimum <= pool_size_bytes {
                    backing_length_bytes
                } else {
                    storage_growth_target(backing_length_bytes, pool_size_bytes, minimum)?
                };
                (
                    target.saturating_sub(backing_allocated_bytes),
                    host_available_bytes,
                    storage_host_reserve(host_total_bytes),
                )
            }
            StorageBacking::Fixed { pool_size_bytes } => {
                if pool_size_bytes == 0 || self.unmanaged_used_bytes > pool_size_bytes {
                    return Err(unknown(
                        "fixed Pool occupancy is inconsistent with its size",
                    ));
                }
                if minimum > pool_size_bytes {
                    return Err(StorageCapacityError::PoolCannotGrow {
                        required_bytes: minimum,
                        capacity_bytes: pool_size_bytes,
                        committed_bytes: commitment,
                        requested_bytes: 0,
                    });
                }
                (0, pool_size_bytes.saturating_sub(minimum), 0)
            }
        };
        if growth > 0 && growth as u128 + reserve as u128 > available as u128 {
            return Err(StorageCapacityError::InsufficientStorage {
                required_growth_bytes: growth,
                available_bytes: available,
                reserve_bytes: reserve,
            });
        }
        Ok(StorageBudget {
            requested_bytes: 0,
            additional_commitment_bytes: 0,
            required_growth_bytes: growth,
            available_bytes: available,
            reserve_bytes: reserve,
        })
    }
}

fn validate_host(total: u64, available: u64) -> Result<(), StorageCapacityError> {
    if total == 0 || available > total {
        return Err(unknown("invalid host filesystem capacity"));
    }
    Ok(())
}

/// A positive maximum byte count for one Provisioned Volume.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize, TS)]
#[serde(try_from = "u64", into = "u64")]
pub struct ProvisionedVolumeMaximumBytes(NonZeroU64);

impl ProvisionedVolumeMaximumBytes {
    #[must_use]
    pub const fn new(bytes: NonZeroU64) -> Self {
        Self(bytes)
    }

    #[must_use]
    pub const fn get(self) -> u64 {
        self.0.get()
    }
}

impl ProvisionedVolumeMaximumBytes {
    /// Parse a limit in GB, like `5`, `5GB` or `1.5 GB`, exact to the byte.
    ///
    /// # Errors
    ///
    /// Returns [`ValueError`] unless `value` is a positive number of GB with at most
    /// nine decimals.
    pub fn parse_gb(value: &str) -> Result<Self, ValueError> {
        let invalid = || {
            ValueError::new(
                "storage limit",
                value,
                "a positive number of GB, like 5GB or 1.5GB",
            )
        };
        let number = value.trim();
        let number = number
            .strip_suffix("GB")
            .or_else(|| number.strip_suffix("gb"))
            .unwrap_or(number)
            .trim_end();
        let (whole, fraction) = number.split_once('.').unwrap_or((number, ""));
        let digits = |text: &str| text.bytes().all(|byte| byte.is_ascii_digit());
        if (whole.is_empty() && fraction.is_empty())
            || fraction.len() > 9
            || !digits(whole)
            || !digits(fraction)
        {
            return Err(invalid());
        }
        let whole = if whole.is_empty() {
            0
        } else {
            whole.parse::<u64>().map_err(|_| invalid())?
        };
        let fraction = format!("{fraction:0<9}")
            .parse::<u64>()
            .map_err(|_| invalid())?;
        whole
            .checked_mul(GB)
            .and_then(|bytes| bytes.checked_add(fraction))
            .and_then(|bytes| Self::try_from(bytes).ok())
            .ok_or_else(invalid)
    }
}

impl ProvisionedVolumeMaximumBytes {
    /// The limit as a GB number without its unit, exact: `5`, `1.5`.
    #[must_use]
    pub fn gb(self) -> String {
        let (whole, fraction) = (self.get() / GB, self.get() % GB);
        if fraction == 0 {
            return whole.to_string();
        }
        let fraction = format!("{fraction:09}");
        format!("{whole}.{}", fraction.trim_end_matches('0'))
    }
}

/// The limit in GB, exact: `5 GB`, `1.5 GB`.
impl Display for ProvisionedVolumeMaximumBytes {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        write!(formatter, "{} GB", self.gb())
    }
}

impl TryFrom<u64> for ProvisionedVolumeMaximumBytes {
    type Error = ValueError;

    fn try_from(value: u64) -> Result<Self, Self::Error> {
        NonZeroU64::new(value).map(Self).ok_or_else(|| {
            ValueError::new(
                "Provisioned Volume maximum bytes",
                value.to_string(),
                "a positive byte count",
            )
        })
    }
}

pub const GB: u64 = 1_000_000_000;

/// What a slot holds its copy for, as its own Machine recorded it: a pull makes it a
/// Mirror, and a cut or a departure leaves the root behind as an old copy. A slot no step
/// marked reads as a Mirror.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum SlotRole {
    #[default]
    Mirror,
    OldCopy,
}

impl SlotRole {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Mirror => "mirror",
            Self::OldCopy => "old_copy",
        }
    }
}

impl FromStr for SlotRole {
    type Err = SlotRoleParseError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "mirror" => Ok(Self::Mirror),
            "old_copy" => Ok(Self::OldCopy),
            _ => Err(SlotRoleParseError(value.to_owned())),
        }
    }
}

/// A slot role this Machine did not write.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[error("invalid slot role {0:?}; expected mirror or old_copy")]
pub struct SlotRoleParseError(pub String);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_first_pool_backing_holds_its_size_after_zfs_takes_its_metaslab_tail() {
        // OpenZFS's vdev_metaslab_set_size: 16 to 200 metaslabs of 512 MiB, with a one-based
        // highbit picking the size outside that band; ZFS keeps whole metaslabs only.
        let labels = 5 * 1024 * 1024;
        let usable = |backing: u64| {
            let asize = backing - labels;
            let count = asize >> 29;
            let shift = if count < 16 {
                64 - (asize / 16).leading_zeros()
            } else if count > 200 {
                64 - (asize / 200).leading_zeros()
            } else {
                29
            };
            (asize >> shift) << shift
        };
        let mib = 1024 * 1024;
        for size in (256..400_000).step_by(17).map(|size| size * mib) {
            let backing = size + first_pool_zfs_bytes(size);
            assert!(usable(backing) >= size, "{size} byte Pool in {backing}");
        }
    }

    #[test]
    fn a_copy_keeps_its_wire_pair_for_every_place() {
        for json in [
            r#"{"role":"writer","maximum_bytes":1024,"used_bytes":7}"#,
            r#"{"role":"switching","maximum_bytes":1024,"used_bytes":7}"#,
            r#"{"role":"slot","maximum_bytes":1024,"used_bytes":0}"#,
            r#"{"role":"slot","maximum_bytes":1024,"used_bytes":0,"slot_role":"mirror"}"#,
            r#"{"role":"slot","maximum_bytes":1024,"used_bytes":0,"slot_role":"old_copy"}"#,
        ] {
            let copy: ProvisionedCopy = serde_json::from_str(json).unwrap();
            assert_eq!(serde_json::to_string(&copy).unwrap(), json);
        }
    }

    #[test]
    fn a_daemon_that_predates_slot_roles_reads_as_a_slot_with_no_role() {
        let copy: ProvisionedCopy =
            serde_json::from_str(r#"{"role":"slot","maximum_bytes":1,"used_bytes":0}"#).unwrap();
        assert_eq!(copy.place(), CopyPlace::Slot(None));
    }

    #[test]
    fn a_place_reads_back_the_pair_it_was_made_from_and_a_stray_slot_role_is_absent() {
        use crate::SlotRole;
        for place in [
            CopyPlace::Writer,
            CopyPlace::Switching,
            CopyPlace::Slot(None),
            CopyPlace::Slot(Some(SlotRole::Mirror)),
            CopyPlace::Slot(Some(SlotRole::OldCopy)),
        ] {
            assert_eq!(CopyPlace::of(place.role(), place.slot_role()), place);
        }
        let stray: ProvisionedCopy = serde_json::from_str(
            r#"{"role":"writer","maximum_bytes":1,"used_bytes":0,"slot_role":"mirror"}"#,
        )
        .unwrap();
        assert_eq!(stray.place(), CopyPlace::Writer);
    }

    #[test]
    fn a_pool_holds_a_commitment_beside_other_data_without_the_room_zfs_keeps_back() {
        for (commitment, other) in [(10, 0), (10, 85), (1, 900), (60, 30), (500, 9000)] {
            let (commitment, other) = (commitment * STORAGE_GIB, other * STORAGE_GIB);
            let size = storage_set_aside(commitment, other).unwrap();
            let kept_back = (size / 32).min(128 * STORAGE_GIB);
            assert!(
                size - kept_back >= commitment + other,
                "{commitment} {other}"
            );
            assert!(size >= storage_with_headroom(commitment).unwrap() + other);
        }
    }

    #[test]
    fn arithmetic_overflow_and_inconsistent_observations_hold_capacity_unknown() {
        assert!(storage_with_headroom(u64::MAX).is_err());
        assert!(storage_set_aside(1, u64::MAX).is_err());
        assert!(storage_growth_target(u64::MAX, 1, 2).is_err());
        assert!(storage_growth_target(1, 2, 3).is_err());
        assert!(storage_growth_target(3, 2, 1).is_err());
    }

    #[test]
    fn occupied_pools_and_unusable_backing_bytes_do_not_count_as_capacity() {
        let name = DockerVolumeName::parse("data").unwrap();
        let maximum = |gib| {
            ProvisionedVolumeMaximumBytes::new(
                std::num::NonZeroU64::new(gib * STORAGE_GIB).unwrap(),
            )
        };
        let mut capacity = StorageCapacity {
            backing: StorageBacking::Fixed {
                pool_size_bytes: 100 * STORAGE_GIB,
            },
            unmanaged_used_bytes: 95 * STORAGE_GIB,
            slot_bound_bytes: 0,
            volumes: BTreeMap::new(),
            copies: BTreeMap::new(),
        };
        assert!(matches!(
            capacity.budget(&BTreeMap::from([(name.clone(), maximum(10))])),
            Err(StorageCapacityError::PoolCannotGrow { .. })
        ));
        capacity.backing = StorageBacking::RootBacked {
            pool_size_bytes: 15 * STORAGE_GIB / 4,
            backing_length_bytes: 4 * STORAGE_GIB,
            backing_allocated_bytes: 4 * STORAGE_GIB,
            host_total_bytes: 80 * STORAGE_GIB,
            host_available_bytes: 8 * STORAGE_GIB,
        };
        capacity.unmanaged_used_bytes = 0;
        let error = capacity
            .budget(&BTreeMap::from([(name, maximum(4))]))
            .unwrap_err()
            .into_rpc_error();
        assert_eq!(error.details.get("shortfall_bytes").unwrap(), STORAGE_GIB);
    }

    #[test]
    fn reused_volumes_recheck_space_consumed_by_snapshots_and_other_data() {
        let volumes = BTreeMap::from([(
            DockerVolumeName::parse("data").unwrap(),
            ProvisionedVolumeMaximumBytes::new(
                std::num::NonZeroU64::new(90 * STORAGE_GIB).unwrap(),
            ),
        )]);
        let mut capacity = StorageCapacity {
            backing: StorageBacking::Fixed {
                pool_size_bytes: 100 * STORAGE_GIB,
            },
            unmanaged_used_bytes: 20 * STORAGE_GIB,
            slot_bound_bytes: 0,
            volumes: volumes.clone(),
            copies: BTreeMap::new(),
        };
        assert!(matches!(
            capacity.budget(&volumes),
            Err(StorageCapacityError::PoolCannotGrow { .. })
        ));
        capacity.backing = StorageBacking::RootBacked {
            pool_size_bytes: 100 * STORAGE_GIB,
            backing_length_bytes: 101 * STORAGE_GIB,
            backing_allocated_bytes: 101 * STORAGE_GIB,
            host_total_bytes: 200 * STORAGE_GIB,
            host_available_bytes: 30 * STORAGE_GIB,
        };
        assert!(matches!(
            capacity.budget(&volumes),
            Err(StorageCapacityError::InsufficientStorage { .. })
        ));
        capacity.unmanaged_used_bytes = 0;
        assert_eq!(capacity.budget(&volumes).unwrap().required_growth_bytes, 0);
    }

    #[test]
    fn an_existing_volume_at_or_above_the_request_needs_no_commitment_and_a_smaller_one_conflicts()
    {
        let name = DockerVolumeName::parse("data").unwrap();
        let gib = |gib| {
            BTreeMap::from([(
                name.clone(),
                ProvisionedVolumeMaximumBytes::new(
                    std::num::NonZeroU64::new(gib * STORAGE_GIB).unwrap(),
                ),
            )])
        };
        let capacity = StorageCapacity {
            backing: StorageBacking::Fixed {
                pool_size_bytes: 100 * STORAGE_GIB,
            },
            unmanaged_used_bytes: 0,
            slot_bound_bytes: 0,
            volumes: gib(10),
            copies: BTreeMap::new(),
        };

        for requested in [2, 10] {
            assert_eq!(
                capacity
                    .budget(&gib(requested))
                    .unwrap()
                    .additional_commitment_bytes,
                0
            );
        }
        assert!(matches!(
            capacity.budget(&gib(11)),
            Err(StorageCapacityError::VolumeSizeConflict { .. })
        ));
    }

    #[test]
    fn trimmed_backing_counts_its_holes_as_growth() {
        let volumes = BTreeMap::from([(
            DockerVolumeName::parse("data").unwrap(),
            ProvisionedVolumeMaximumBytes::new(std::num::NonZeroU64::new(STORAGE_GIB).unwrap()),
        )]);
        let mut capacity = StorageCapacity {
            backing: StorageBacking::RootBacked {
                pool_size_bytes: 12 * STORAGE_GIB,
                backing_length_bytes: 13 * STORAGE_GIB,
                backing_allocated_bytes: STORAGE_GIB,
                host_total_bytes: 100 * STORAGE_GIB,
                host_available_bytes: 60 * STORAGE_GIB,
            },
            unmanaged_used_bytes: 0,
            slot_bound_bytes: 0,
            volumes: BTreeMap::new(),
            copies: BTreeMap::new(),
        };
        assert_eq!(
            capacity.budget(&volumes).unwrap().required_growth_bytes,
            12 * STORAGE_GIB
        );
        if let StorageBacking::RootBacked {
            host_available_bytes,
            ..
        } = &mut capacity.backing
        {
            *host_available_bytes = 20 * STORAGE_GIB;
        }
        assert!(matches!(
            capacity.budget(&volumes),
            Err(StorageCapacityError::InsufficientStorage { .. })
        ));
    }

    fn bound(bytes: u64) -> ProvisionedVolumeMaximumBytes {
        ProvisionedVolumeMaximumBytes::new(std::num::NonZeroU64::new(bytes).unwrap())
    }

    fn admits_new_volume(capacity: &StorageCapacity, bytes: u64) -> bool {
        let next = DockerVolumeName::parse("next").unwrap();
        capacity
            .budget(&BTreeMap::from([(next, bound(bytes))]))
            .is_ok()
    }

    fn assert_committable_is_the_admission_edge(capacity: &StorageCapacity) -> u64 {
        let committable = capacity.committable_bytes().unwrap();
        assert!(committable > 0);
        assert!(admits_new_volume(capacity, committable));
        assert!(!admits_new_volume(capacity, committable + 1));
        committable
    }

    #[test]
    fn committable_bytes_is_the_largest_bound_a_fixed_pool_admits() {
        let mut capacity = StorageCapacity {
            backing: StorageBacking::Fixed {
                pool_size_bytes: 2 * STORAGE_GIB,
            },
            unmanaged_used_bytes: 0,
            slot_bound_bytes: 0,
            volumes: BTreeMap::new(),
            copies: BTreeMap::new(),
        };
        assert_eq!(
            assert_committable_is_the_admission_edge(&capacity),
            2 * STORAGE_GIB - MINIMUM_HEADROOM_BYTES
        );
        capacity.backing = StorageBacking::Fixed {
            pool_size_bytes: 100 * STORAGE_GIB,
        };
        capacity.unmanaged_used_bytes = 7 * STORAGE_GIB;
        capacity.volumes.insert(
            DockerVolumeName::parse("data").unwrap(),
            bound(40 * STORAGE_GIB),
        );
        assert_committable_is_the_admission_edge(&capacity);
    }

    #[test]
    fn committable_bytes_counts_backing_growth_in_whole_gib_against_the_host_reserve() {
        let capacity = StorageCapacity {
            backing: StorageBacking::RootBacked {
                pool_size_bytes: 12 * STORAGE_GIB,
                backing_length_bytes: 13 * STORAGE_GIB,
                backing_allocated_bytes: 13 * STORAGE_GIB,
                host_total_bytes: 100 * STORAGE_GIB,
                host_available_bytes: 30 * STORAGE_GIB + 123,
            },
            unmanaged_used_bytes: STORAGE_GIB / 3,
            slot_bound_bytes: 0,
            volumes: BTreeMap::from([(
                DockerVolumeName::parse("data").unwrap(),
                bound(5 * STORAGE_GIB),
            )]),
            copies: BTreeMap::new(),
        };
        let committable = assert_committable_is_the_admission_edge(&capacity);
        let next = DockerVolumeName::parse("next").unwrap();
        let growth = capacity
            .budget(&BTreeMap::from([(next.clone(), bound(committable))]))
            .unwrap()
            .required_growth_bytes;
        assert!(growth > 0);
        assert_eq!(growth % STORAGE_GIB, 0);
        assert!(matches!(
            capacity.budget(&BTreeMap::from([(next, bound(committable + 1))])),
            Err(StorageCapacityError::InsufficientStorage { .. })
        ));
    }

    #[test]
    fn a_1_gib_volume_fits_on_an_aws_8_gib_root_and_a_large_disk_keeps_at_most_20_gib() {
        let gib = |tenths: u64| tenths * STORAGE_GIB / 10;
        // Each root after install: total, free, and the largest whole-GiB Volume it then takes.
        // EC2's 8 GiB Ubuntu root is a 6.8 GiB filesystem with 3.1 GiB free.
        for (total, available, largest_gib) in [
            (gib(68), gib(31), 1),
            (gib(160), gib(130), 9),
            (gib(1000), gib(970), 78),
            (gib(10240), gib(10200), 899),
        ] {
            let capacity = StorageCapacity {
                backing: StorageBacking::Unallocated {
                    host_total_bytes: total,
                    host_available_bytes: available,
                },
                unmanaged_used_bytes: 0,
                slot_bound_bytes: 0,
                volumes: BTreeMap::new(),
                copies: BTreeMap::new(),
            };
            assert_eq!(
                assert_committable_is_the_admission_edge(&capacity) / STORAGE_GIB,
                largest_gib,
                "{total} byte root"
            );
        }
    }

    #[test]
    fn slot_bounds_count_against_committable_bytes() {
        let capacity = StorageCapacity {
            backing: StorageBacking::Fixed {
                pool_size_bytes: 2 * STORAGE_GIB,
            },
            unmanaged_used_bytes: 0,
            slot_bound_bytes: STORAGE_GIB,
            volumes: BTreeMap::new(),
            copies: BTreeMap::new(),
        };
        assert_eq!(
            capacity.committable_bytes().unwrap(),
            STORAGE_GIB - MINIMUM_HEADROOM_BYTES
        );
    }

    #[test]
    fn a_pool_already_over_its_commitment_can_take_nothing_more() {
        let mut capacity = StorageCapacity {
            backing: StorageBacking::Fixed {
                pool_size_bytes: 10 * STORAGE_GIB,
            },
            unmanaged_used_bytes: 0,
            slot_bound_bytes: 0,
            volumes: BTreeMap::from([(
                DockerVolumeName::parse("data").unwrap(),
                bound(10 * STORAGE_GIB),
            )]),
            copies: BTreeMap::new(),
        };
        assert_eq!(capacity.committable_bytes().unwrap(), 0);
        assert!(!admits_new_volume(&capacity, 1));
        capacity.unmanaged_used_bytes = 11 * STORAGE_GIB;
        assert!(matches!(
            capacity.committable_bytes(),
            Err(StorageCapacityError::StorageCapacityUnknown { .. })
        ));
    }

    #[test]
    fn shortage_messages_never_round_a_positive_shortfall_to_zero() {
        for (bytes, expected) in [
            (1, "1 B"),
            (1024, "1 KB"),
            (1_100_000, "1.1 MB"),
            (43_744_232_448, "43.7 GB"),
        ] {
            let error = StorageCapacityError::InsufficientStorage {
                required_growth_bytes: bytes,
                available_bytes: 0,
                reserve_bytes: 0,
            };
            assert!(error.to_string().contains(expected), "{error}");
        }
    }

    #[test]
    fn a_full_fixed_pool_says_what_the_deploy_asks_for_and_what_holds_the_rest() {
        let capacity = StorageCapacity {
            backing: StorageBacking::Fixed {
                pool_size_bytes: 428_959_858_688,
            },
            unmanaged_used_bytes: 91_833_714_432,
            slot_bound_bytes: 0,
            volumes: BTreeMap::from([(
                DockerVolumeName::parse("mysql").unwrap(),
                bound(272_000_000_000),
            )]),
            copies: BTreeMap::new(),
        };
        let requested = BTreeMap::from([
            (
                DockerVolumeName::parse("clickhouse").unwrap(),
                bound(40_000_000_000),
            ),
            (
                DockerVolumeName::parse("kafka").unwrap(),
                bound(22_000_000_000),
            ),
        ]);
        let error = capacity.budget(&requested).unwrap_err().into_rpc_error();
        assert_eq!(
            error.message,
            format!(
                "The storage pool has room for 34.5 GB more of volume size limits, and this asks for 62 GB. Of its 429 GB, other volumes' limits take 272 GB and snapshots and other data take 91.8 GB. See {POOL_FULL_DOCS} to grow the pool, or lower size limits."
            )
        );
        assert_eq!(
            error.details.get("required_bytes").unwrap(),
            459_233_714_432u64
        );
        assert_eq!(
            error.details.get("capacity_bytes").unwrap(),
            428_959_858_688u64
        );
        assert_eq!(
            error.details.get("requested_bytes").unwrap(),
            62_000_000_000u64
        );
        assert_eq!(
            most_committable(428_959_858_688 - 91_833_714_432) - 272_000_000_000,
            capacity.committable_bytes().unwrap()
        );
    }

    #[test]
    fn complete_deploy_shortage_is_structured_and_existing_volumes_are_reused() {
        let volume = |name: &str, gib| {
            (
                DockerVolumeName::parse(name).unwrap(),
                ProvisionedVolumeMaximumBytes::new(
                    std::num::NonZeroU64::new(gib * STORAGE_GIB).unwrap(),
                ),
            )
        };
        let mut capacity = StorageCapacity {
            backing: StorageBacking::Unallocated {
                host_total_bytes: 80 * STORAGE_GIB,
                host_available_bytes: 60 * STORAGE_GIB,
            },
            unmanaged_used_bytes: 0,
            slot_bound_bytes: 0,
            volumes: BTreeMap::new(),
            copies: BTreeMap::new(),
        };
        let requested = BTreeMap::from([
            volume("postgres", 10),
            volume("redis", 4),
            volume("data", 30),
            volume("server", 8),
        ]);
        let error = capacity.budget(&requested).unwrap_err().into_rpc_error();
        assert_eq!(error.details.get("code").unwrap(), "insufficient_storage");
        assert_eq!(
            error.details.get("shortfall_bytes").unwrap(),
            6_331_855_535u64
        );
        assert!(error.message.contains("6.3 GB"), "{}", error.message);
        capacity.backing = StorageBacking::Fixed {
            pool_size_bytes: 60 * STORAGE_GIB,
        };
        capacity.volumes = requested.clone();
        assert_eq!(
            capacity
                .budget(&requested)
                .unwrap()
                .additional_commitment_bytes,
            0
        );
    }
}
