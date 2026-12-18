//! The internal routes the daemon drives on the volume plugin, and the request types
//! SetVolumeCopy sends on its own, one route per ZFS effect.
//!
//! The daemon owns the transition table and the Container half; the plugin owns ZFS. Each
//! route is check-then-act over the datasets it finds, so a resend after a crash at any
//! point converges. Every route answers the copy as it is afterwards, the same shape
//! InspectVolumeCopy reports.

use ployz_core::{
    DockerVolumeName, ExpectedCopy, ManagementAddress, SlotId, Snapshot, SnapshotGuid,
    SnapshotName, VolumeGen, VolumeOrigin, WriterEpoch,
};
use serde::{Deserialize, Serialize};

/// A Volume as Docker's Get and List read it from the plugin, and as
/// [`VOLUME_STATUSES_ROUTE`] answers it.
#[derive(Debug, Serialize, Deserialize)]
pub struct PluginVolume {
    #[serde(rename = "Name")]
    pub name: String,
    #[serde(rename = "Mountpoint")]
    pub mountpoint: String,
    #[serde(rename = "Status")]
    pub status: crate::VolumePluginStatus,
}

/// The plugin's words, after a Volume's name, for a root it refused because a Container
/// that mounts the name expects other data. The daemon reads them back out of Docker's
/// refusal of a create.
pub const HELD_FOR_OTHER_DATA: &str = "is mounted by a Container approved for other data";

/// The plugin's words for a root it held back because Docker did not list the Containers
/// that mount the name in time. The daemon reads them back out of Docker's refusal of a
/// create.
pub const DOCKER_NOT_ANSWERING: &str = "Docker is not answering on this Machine";

/// The Pool's capacity and commitments, with no effect.
pub const STORAGE_INSPECT_ROUTE: &str = "Storage.Inspect";
/// The Pool made ready for Volumes.
pub const STORAGE_PREPARE_ROUTE: &str = "Storage.Prepare";
/// The Pool's roots parked read-only for a departing Machine.
pub const STORAGE_DEMOTE_ROUTE: &str = "Storage.Demote";
/// The departure snapshots taken.
pub const STORAGE_SEAL_ROUTE: &str = "Storage.Seal";
/// One Volume as the plugin finds it.
pub const VOLUME_INSPECT_ROUTE: &str = "Volume.Inspect";
/// Every Volume Docker's Get would show, each as Get shows it.
pub const VOLUME_STATUSES_ROUTE: &str = "Volume.Statuses";
/// A Volume created from a seed.
pub const VOLUME_SEED_ROUTE: &str = "Volume.Seed";
/// A Volume created from a seed a person's Copy step approved, carrying the step's birth.
pub const VOLUME_SEED_COPY_ROUTE: &str = "Volume.SeedCopy";
/// A Volume's bound set to a new size.
pub const VOLUME_SIZE_SET_ROUTE: &str = "Volume.Size.Set";
/// What this Server's Trash holds.
pub const TRASH_LIST_ROUTE: &str = "Ployz.Trash.List";
/// A Trash entry put back where it was taken from.
pub const TRASH_RESTORE_ROUTE: &str = "Ployz.Trash.Restore";
/// A Trash entry's data made the root of a new Volume.
pub const TRASH_RESTORE_INTO_ROUTE: &str = "Ployz.Trash.RestoreInto";
/// Named Trash entries destroyed.
pub const TRASH_EMPTY_ROUTE: &str = "Ployz.Trash.Empty";
/// The hourly sweep: one hour counted, and the entries 168 hours old destroyed.
pub const TRASH_SWEEP_ROUTE: &str = "Ployz.Trash.Sweep";
/// A preview's Volumes swept from the Pool: its own data destroyed, any other to the Trash.
pub const PREVIEW_CLOSE_ROUTE: &str = "Ployz.Preview.Close";
/// The copy as it is now, with no effect.
pub const INSPECT_ROUTE: &str = "Volume.Copy.Inspect";
/// The cut: the writer root becomes the slot's read-only copy at `target`.
pub const CUT_ROUTE: &str = "Volume.Copy.Cut";
/// A run snapshot on the writer root, pruned to the newest two.
pub const SNAPSHOT_ROUTE: &str = "Volume.Copy.Snapshot";
/// Every run snapshot dropped from the writer root.
pub const FORGET_ROUTE: &str = "Volume.Copy.Forget";
/// A writable root at `at` numbered `epoch`, promoted from the slot when the root is absent.
pub const WRITER_ROUTE: &str = "Volume.Copy.Writer";
/// The pull of `target` from `from` into the slot, created when absent.
pub const PULL_ROUTE: &str = "Volume.Copy.Pull";
/// The slot destroyed with its copy.
pub const DESTROY_ROUTE: &str = "Volume.Copy.Destroy";
/// On the Server whose cut or departure left a Volume's copy in its slot: hand that point
/// to the Server `to`, which pulled it and asks before it promotes it. The send port calls
/// it with the Machine its mesh admission named ([`crate::volume_send::protocol::HANDOFF_PATH`]).
pub const HANDOFF_ROUTE: &str = "Volume.Copy.Handoff";
/// A snapshot of a Volume's writer root taken when named and absent, its filesystem
/// synced first, then that Volume's snapshots pruned; answers its newest snapshot.
pub const SNAPSHOT_TAKE_ROUTE: &str = "Ployz.Snapshot.Take";
/// A Volume's snapshots a person can roll back or restore from, newest first.
pub const SNAPSHOT_LIST_ROUTE: &str = "Ployz.Snapshot.List";
/// Sets a Volume's writer root read-only, or writable again: a Volume leaving the Baton's
/// Held set keeps its data and takes no more writes.
pub const READONLY_ROUTE: &str = "Ployz.Volume.Readonly";
/// Whether a writer root's data arrived by a seed or a promote of a copy, with no signed
/// Copy step: a Baton's first start refuses such a root.
pub const ARRIVED_ROUTE: &str = "Ployz.Volume.Arrived";
/// Stamps a birth's origin on a writer root of data from before births that began here.
pub const ADOPT_ROUTE: &str = "Ployz.Volume.Adopt";
/// The Volume loop's hour: an Hourly snapshot of each writer root written since its newest,
/// then every Volume's snapshots pruned as the Pool's room calls for.
pub const SNAPSHOT_TICK_ROUTE: &str = "Ployz.Snapshot.Tick";
/// The dataset a send of `target` reads, with the snapshot's GUID and origin, observed in
/// one answer under the plugin's mutation, so no receive replaces the copy between them.
pub const SEND_POINT_ROUTE: &str = "Volume.SendPoint";
pub const BACKUP_SNAP_ROUTE: &str = "Ployz.Backup.Snap";
pub const BACKUP_SINCE_ROUTE: &str = "Ployz.Backup.Since";
pub const BACKUP_KEEP_ROUTE: &str = "Ployz.Backup.Keep";
pub const BACKUP_RECEIVE_ROUTE: &str = "Ployz.Backup.Receive";
pub const BACKUP_RECEIVE_HEADER: &str = "x-ployz-backup-receive";

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BackupReceiveRequest {
    pub into: DockerVolumeName,
    pub step: ployz_core::authority::StepDigest,
    pub guid: SnapshotGuid,
    pub base: Option<SnapshotGuid>,
    pub snapshot: SnapshotName,
}

/// A seed the daemon admitted under a Copy step, and what the step binds it to.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SeedCopy {
    pub seed: ployz_core::SeedVolumeRequest,
    pub copy: CopyBinding,
}

/// What a Copy step holds a seed to on the plugin.
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct CopyBinding {
    /// The origin of the step's birth: the slot records it, and the new Volume carries it
    /// once it lands. A slot or root of the new Volume that carries any other is not this
    /// copy's.
    pub birth: VolumeOrigin,
    /// The origin the source's point must carry, Legacy as its own value.
    pub source: VolumeOrigin,
    /// When the point was taken, as the source's snapshot records it to the second.
    pub taken_at: ployz_core::authority::Timestamp,
    /// The step's digest. The slot the copy makes carries it, and so does the root it
    /// lands as, so only that slot is this step's, and destroying either leaves the step's
    /// tombstone: a new Volume gone with its step's tombstone was deleted.
    pub step: ployz_core::authority::StepDigest,
    /// Whether the call may make a new copy into an absent Volume. A copy starting over in
    /// the slot the step made, which carries the step and its birth, does not read it.
    pub window: StartWindow,
    #[serde(default)]
    pub from: CopySource,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CopySource {
    #[default]
    Point,
    Backup {
        bound: u64,
    },
}

/// Whether a Copy may still make its new Volume's slot, as the daemon found its window when
/// it took the call. The window bounds when an approval may make a new destination. A copy
/// whose slot the step already made is underway, so starting its receive over in that slot,
/// like landing it, takes no window.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StartWindow {
    /// The window holds until `closes`, the last instant on the plugin's clock a new copy
    /// may start. The plugin reads its clock right before making the slot and right before
    /// starting the receive into the slot it just made.
    Open {
        closes: ployz_core::authority::Timestamp,
    },
    /// The window had closed: the call makes no slot, whatever the plugin's clock reads,
    /// and only finishes a copy underway in the slot the step made.
    Closed,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SendPointRequest {
    pub name: DockerVolumeName,
    pub target: SnapshotName,
}

/// What a send of one snapshot reads: the root or the slot's `fs`, the snapshot's GUID,
/// which the stream's BEGIN record must name, and its origin, `None` for Legacy.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SendPoint {
    pub dataset: String,
    pub guid: SnapshotGuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<VolumeOrigin>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct CopyRequest {
    pub name: DockerVolumeName,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct CutRequest {
    pub name: DockerVolumeName,
    pub target: SnapshotName,
    #[serde(default)]
    pub r#gen: VolumeGen,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ForgetRequest {
    pub name: DockerVolumeName,
    #[serde(default)]
    pub r#gen: VolumeGen,
}

/// A slot's Forget as the daemon planned it. The plugin plans it again on the copy it
/// holds under its mutation, after no receive is left to change the slot, and destroys
/// only if the same Forget still deletes it. A request without `expect` comes from a daemon
/// before this check, and destroys as that daemon planned.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct DestroyRequest {
    pub name: DockerVolumeName,
    #[serde(default)]
    pub r#gen: VolumeGen,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expect: Option<ExpectedCopy>,
    #[serde(default)]
    pub discard: bool,
}

/// A snapshot a Baton pass, a person or a Deploy asks for, or the newest one a start reads.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SnapshotTakeRequest {
    pub name: DockerVolumeName,
    /// `<kind>-<key>`, as `ployz_decide::snapshots` names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<String>,
    /// Points a Baton record names, which pruning never lets go.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keep: Vec<SnapshotGuid>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ArrivedRequest {
    pub name: DockerVolumeName,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub settle: bool,
}

/// Entry `id`'s data made the root of `into`, carrying `origin`, bounded at `bound` bytes.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct RestoreTrashIntoPluginRequest {
    pub id: ployz_core::TrashId,
    pub into: DockerVolumeName,
    pub origin: VolumeOrigin,
    pub bound: ployz_core::ProvisionedVolumeMaximumBytes,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct AdoptRequest {
    pub name: DockerVolumeName,
    pub origin: ployz_core::VolumeOrigin,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ReadonlyRequest {
    pub name: DockerVolumeName,
    pub readonly: bool,
}

/// The snapshot a take named, and the Volume's newest after it: a kept point nothing was
/// written since, else its newest snapshot.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct TakenSnapshot {
    pub taken: Option<SnapshotGuid>,
    pub newest: Option<SnapshotGuid>,
    /// The first kept point the root was not written after since, if any.
    #[serde(default)]
    pub unwritten: Option<SnapshotGuid>,
    #[serde(default)]
    pub written_after_kept: Vec<SnapshotGuid>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SnapshotTickRequest {
    /// The UTC hour, `YYYYMMDDHH`, the Hourly snapshots are named by.
    pub hour: String,
    #[serde(default)]
    pub keep: Vec<SnapshotGuid>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct SnapshotTicked {
    pub taken: Vec<String>,
    pub pruned: Vec<String>,
    /// The Volumes whose data is past 90% of their size limit.
    #[serde(default)]
    pub nearly_full: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct BackupSnapRequest {
    pub name: DockerVolumeName,
    pub upload: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct BackupSnapped {
    pub dataset: String,
    /// `None` when the Pool is too full to take it.
    pub guid: Option<SnapshotGuid>,
    #[serde(default)]
    pub origin: Option<ployz_core::VolumeOrigin>,
    pub bound: u64,
}

/// Every backup snapshot on this Server loses its backup hold but those a Volume written
/// here keeps.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct BackupKeepRequest {
    pub writing: Vec<BackupKept>,
    pub absent_before: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct BackupReleased {
    pub absent: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct BackupKept {
    pub name: DockerVolumeName,
    pub keep: BackupKeep,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "catalog", content = "uploads", rename_all = "snake_case")]
pub enum BackupKeep {
    Unread,
    Listed(Vec<u64>),
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct BackupPoint {
    pub upload: u64,
    pub guid: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct BackupSinceRequest {
    pub name: DockerVolumeName,
    pub points: Vec<BackupPoint>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct BackupSince {
    pub since: Vec<ployz_decide::backup::Since>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SnapshotRequest {
    pub name: DockerVolumeName,
    pub snapshot: SnapshotName,
    #[serde(default)]
    pub r#gen: VolumeGen,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct WriterRequest {
    pub name: DockerVolumeName,
    pub at: SnapshotGuid,
    pub epoch: WriterEpoch,
    #[serde(default)]
    pub r#gen: VolumeGen,
    /// The image the start placed before this promote, recorded beside `epoch` as
    /// `ployz:image`. `None` clears an earlier record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<ployz_core::PlacedImage>,
}

/// The body of [`HANDOFF_ROUTE`]. The answer echoes `at` once the slot records the
/// handoff to `to`.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct HandoffRequest {
    pub name: DockerVolumeName,
    pub at: SnapshotGuid,
    pub to: ployz_core::MachineId,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PullRequest {
    pub name: DockerVolumeName,
    pub from: ManagementAddress,
    pub target: SnapshotName,
    #[serde(default)]
    pub r#gen: VolumeGen,
}

/// The start of every hold tag a Mirror puts on its Volume's points:
/// `ployz-mirror:<slot id>:<Machine ID>`.
pub const MIRROR_HOLD_PREFIX: &str = "ployz-mirror:";

/// On the Server that would hold a Mirror: a slot for the Volume `home` writes, made once
/// per request id. Answers the slot's id, or that the request's slot was stopped.
pub const MIRROR_START_ROUTE: &str = "Ployz.Mirror.Start";
/// On the Mirror's Server: the slot to the Trash, when it still has the id named.
pub const MIRROR_STOP_ROUTE: &str = "Ployz.Mirror.Stop";
/// On the Mirror's Server: what the slot holds, and with `upto` a pull of that point from
/// the Server its start named.
pub const MIRROR_PULL_ROUTE: &str = "Ployz.Mirror.Pull";
/// On the Volume's own Server: a point to send, taken when the root was written since its
/// newest run snapshot, and held for one Mirror.
pub const MIRROR_POINT_ROUTE: &str = "Ployz.Mirror.Point";
/// On the Volume's own Server: one Mirror's holds set to exactly the points named.
pub const MIRROR_HOLD_ROUTE: &str = "Ployz.Mirror.Hold";
/// On the Volume's own Server: the Mirror holds on its writer roots, which are its Mirrors.
pub const MIRROR_HOLDS_ROUTE: &str = "Ployz.Mirror.Holds";
/// On a Baton's successor: its Mirror slot of the giver's Volume made the root of a new
/// Volume, at the point the Baton passed. Answers the same once landed.
pub const MIRROR_LAND_ROUTE: &str = "Ployz.Mirror.Land";
pub const MIRROR_BATON_ROUTE: &str = "Ployz.Mirror.Baton";
/// On the Volume's own Server: what its writer root takes, against its size limit.
pub const VOLUME_USAGE_ROUTE: &str = "Ployz.Volume.Usage";

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct MirrorStartRequest {
    pub name: DockerVolumeName,
    pub home: ManagementAddress,
    /// Minted once by whoever asks, so a resend answers the same slot.
    pub request: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum MirrorStarted {
    Slot {
        slot: SlotId,
    },
    /// The request's slot was stopped; a late start never makes it again.
    Stopped,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct MirrorStopRequest {
    pub name: DockerVolumeName,
    pub slot: SlotId,
}

/// From the Volume's own Server at `from`: what slot `slot` holds, after asking it to pull
/// `upto` when named.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct MirrorPullRequest {
    pub name: DockerVolumeName,
    pub slot: SlotId,
    pub from: ManagementAddress,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upto: Option<SnapshotName>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stamp: Option<ployz_core::baton::StampedBaton>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct MirrorBatonRequest {
    pub name: DockerVolumeName,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum MirrorSeen {
    /// No slot of that id is here: it was stopped or never made. Only this answer lets the
    /// Volume's Server release its holds for it.
    Gone,
    Here {
        /// The newest whole point the slot holds.
        newest: Option<Snapshot>,
        pulling: Option<SnapshotName>,
        /// Why the last pull failed, until one lands.
        failure: Option<String>,
        #[serde(default)]
        size_bytes: Option<u64>,
        #[serde(default)]
        stamp: Option<Box<ployz_core::baton::StampedBaton>>,
    },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct MirrorPointRequest {
    pub name: DockerVolumeName,
    pub tag: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct MirrorHoldRequest {
    pub name: DockerVolumeName,
    pub tag: String,
    /// The run snapshots the tag holds afterwards; empty releases the Mirror.
    pub keep: Vec<SnapshotName>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct VolumeUsageRequest {
    pub name: DockerVolumeName,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct MirrorHoldsRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<DockerVolumeName>,
}

/// One Mirror's holds on a writer root, newest first.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct MirrorHold {
    pub name: DockerVolumeName,
    pub tag: String,
    pub snapshots: Vec<Snapshot>,
}

/// What one Trash sweep did.
#[derive(Debug, Default, Deserialize, Serialize)]
pub struct TrashSwept {
    pub hours: u64,
    pub advanced: bool,
    pub destroyed: Vec<ployz_core::TrashId>,
    pub failed: Vec<ployz_core::TrashFailure>,
}
