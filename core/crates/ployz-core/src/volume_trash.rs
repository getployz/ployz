//! A Server's Trash: the data its Pool kept from each Volume copy it deleted, and the routes
//! that list, restore and empty it. An Operator lists it; it restores or empties only with a
//! person's [`TrashApproval`] of those entries on that Server, and restores one into a new
//! Volume only with a person's [`TrashIntoApproval`] of that entry, Volume and birth.

use crate::Replace;
use crate::TrashId;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::{
    DockerVolumeName, ProvisionedVolumeMaximumBytes, ValueError, VolumeBirth, VolumeOrigin,
    authority::{Signed, TrashApproval, TrashIntoApproval},
};

/// How many hourly sweeps a Trash entry stays before the sweep destroys it, 7 days of hours
/// the Server ran, unless it [`waits`](TrashEntry::waits).
pub const TRASH_SWEEP_HOURS: u64 = 168;

/// Which copy of a Volume an entry was before its delete.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum TrashPlace {
    /// The Writer's root.
    Root,
    /// A Mirror or Old copy slot, with its copy.
    Slot,
    /// The copy inside a Mirror slot a full refresh replaced; the slot stayed.
    Copy,
}

impl TrashPlace {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Root => "root",
            Self::Slot => "slot",
            Self::Copy => "copy",
        }
    }
}

impl FromStr for TrashPlace {
    type Err = ValueError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "root" => Ok(Self::Root),
            "slot" => Ok(Self::Slot),
            "copy" => Ok(Self::Copy),
            _ => Err(ValueError::new("trash place", value, "root, slot or copy")),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct ListTrashRequest {}

/// What this Server's Trash holds.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct TrashList {
    #[serde(default)]
    pub entries: Vec<TrashEntry>,
    /// Entries whose marks are missing or unreadable. Neither the sweep nor an Empty
    /// destroys them; only root on the Server can.
    #[serde(default)]
    pub unreadable: Vec<UnreadableTrash>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct TrashEntry {
    pub id: TrashId,
    pub place: TrashPlace,
    pub name: DockerVolumeName,
    /// The born origin of its data; `None` is Legacy, or an origin this Server can't read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<VolumeOrigin>,
    /// Unix seconds by this Server's clock when the delete moved it here.
    #[ts(type = "number")]
    pub trashed_at: i64,
    /// Unix seconds when the sweep is expected to destroy it: an estimate from the hours
    /// it has left, which only advance while the Server runs. Always 7 days ahead for one that
    /// `waits`.
    #[ts(type = "number")]
    pub expires_at: i64,
    #[ts(type = "number")]
    pub used_bytes: u64,
    /// The Volume bound its data had, which a restore into a new Volume starts from. `None`
    /// from a Server that doesn't say, or for data that carries no bound.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub bound_bytes: Option<u64>,
    /// A restore pinned it: it waits to become the Volume's data, and `expires_at` counts
    /// from the restore's last attempt.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub restoring: bool,
    /// No person signed for its delete, so it stays until a person deletes or restores it.
    /// False from a Server that destroys every entry after 7 days.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub waits: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct UnreadableTrash {
    pub id: TrashId,
    #[ts(type = "number")]
    pub used_bytes: u64,
    pub reason: String,
}

/// A deleted root comes back in two calls: the first pins it, so it waits in the Trash for
/// the restore, and the second, once every Server showed it holds no copy, makes it the
/// Volume's data. A mirror or old copy lands as an old copy in the first.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RestoreTrashRequest {
    pub id: TrashId,
    /// Make the pinned root the Volume's data, at the epoch its pin holds.
    #[serde(default)]
    pub promote: bool,
    /// Whether the promote puts a copy this Server holds of the same data into the Trash
    /// first, and which.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replace: Option<Replace>,
    /// A person's approval of restoring `id` on this Machine, which an Operator's restore
    /// needs and a Full caller's doesn't.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval: Option<Signed<TrashApproval>>,
    /// The lease of the run this step belongs to; see [`DeployLease`](crate::DeployLease).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deploy_lease: Option<crate::DeployLease>,
}

/// Where a restore of `id` stands, under the entry's Docker Volume name.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct TrashRestored {
    pub id: TrashId,
    pub name: DockerVolumeName,
    pub place: TrashPlace,
    pub state: TrashRestore,
    /// The entry the copy it replaced went to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaced: Option<TrashId>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TrashRestore {
    /// The root waits in the Trash for a promote at `epoch`.
    Pinned { epoch: u32 },
    /// The mirror or old copy is back as an old copy.
    Landed,
    /// The root is the Volume's data at `epoch`. It says only that the restore committed:
    /// the root may have changed since.
    Restored { epoch: u32 },
}

/// Any entry's data made the root of a new Volume `into`, born as `birth`, bounded at
/// `bound`: a root, a mirror or old copy's slot, or a copy a refresh replaced alike. The
/// entry leaves the Trash, and the root waits for Docker's Create of `into` by a version that
/// expects `birth`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RestoreTrashIntoRequest {
    pub id: TrashId,
    pub into: DockerVolumeName,
    pub birth: VolumeBirth,
    pub bound: ProvisionedVolumeMaximumBytes,
    /// A person's approval of restoring `id` into `into` as `birth` on this Machine, which
    /// an Operator's restore needs and a Full caller's doesn't.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval: Option<Signed<TrashIntoApproval>>,
    /// The lease of the run this step belongs to; see [`DeployLease`](crate::DeployLease).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deploy_lease: Option<crate::DeployLease>,
}

/// A restore of entry `id` that made the root of `into`, carrying `origin`. It says only that
/// the restore committed: the root waits for Docker's Create, and may have changed since.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct TrashRestoredInto {
    pub id: TrashId,
    pub into: DockerVolumeName,
    pub origin: VolumeOrigin,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct EmptyTrashRequest {
    pub ids: Vec<TrashId>,
    /// Emptying the whole Trash: entries a restore pinned stay. Named alone, they go.
    #[serde(default)]
    pub bulk: bool,
    /// A person's approval of emptying exactly `ids` on this Machine, which an Operator's
    /// empty needs and a Full caller's doesn't.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval: Option<Signed<TrashApproval>>,
}

/// Each named entry destroyed, or why not. A named entry the Trash doesn't hold is
/// `missing`, not a failure.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct TrashEmptied {
    #[serde(default)]
    pub emptied: Vec<TrashId>,
    #[serde(default)]
    pub missing: Vec<TrashId>,
    #[serde(default)]
    pub failed: Vec<TrashFailure>,
    /// Entries a bulk empty kept because a restore pinned them.
    #[serde(default)]
    pub restoring: Vec<TrashId>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct TrashFailure {
    pub id: TrashId,
    pub reason: String,
}

impl<'a> From<&'a RestoreTrashRequest> for crate::authority::TrashAsk<'a> {
    fn from(request: &'a RestoreTrashRequest) -> Self {
        Self::Restore {
            id: request.id,
            replace: request.replace,
        }
    }
}

impl<'a> From<&'a EmptyTrashRequest> for crate::authority::TrashAsk<'a> {
    fn from(request: &'a EmptyTrashRequest) -> Self {
        Self::Empty {
            ids: &request.ids,
            bulk: request.bulk,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::TrashId;

    #[test]
    fn an_id_is_its_bytes_in_lowercase_base32_and_reads_back() {
        let id = TrashId::from_bytes([0xff; 16]);
        assert_eq!(id.as_str(), "77777777777777777777777774");
        assert_eq!(TrashId::parse(id.as_str()).unwrap(), id);
        assert_eq!(TrashId::from_bytes([0; 16]).as_str(), "a".repeat(26));
        for refused in ["", "A".repeat(26).as_str(), "a".repeat(25).as_str(), "../x"] {
            assert!(TrashId::parse(refused).is_err(), "{refused}");
        }
    }
}
