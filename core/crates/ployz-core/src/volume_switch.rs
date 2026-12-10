//! Snapshots, markers and copies shared by a Volume run and the Machines it drives.

use crate::SlotRole;
use crate::ValueError;
use std::{fmt, str::FromStr, time::Duration};

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::{
    CodedRefusal, CopyRole, DockerVolumeName, Evidence, MachineName, RpcError, RpcErrorCode,
};

/// Which run of writes a Writer root belongs to. Cloud numbers it; the Machine stores it
/// on the root and only ever raises it. A root without one reads as 0.
#[derive(
    Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize, TS,
)]
#[serde(transparent)]
pub struct WriterEpoch(u32);

impl WriterEpoch {
    #[must_use]
    pub const fn new(epoch: u32) -> Self {
        Self(epoch)
    }

    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }
}

impl fmt::Display for WriterEpoch {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

/// Which lane Cloud opened on a Volume. The Machine keeps the newest one it accepted per
/// Volume as its floor and refuses a lower one. A request without one reads as 0.
#[derive(
    Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize, TS,
)]
#[serde(transparent)]
#[ts(type = "number")]
pub struct VolumeGen(u64);

impl VolumeGen {
    #[must_use]
    pub const fn new(gen_: u64) -> Self {
        Self(gen_)
    }

    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

impl fmt::Display for VolumeGen {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

/// How long a Machine waits on one call to its volume plugin, such as the call that
/// mounts a handed-over Volume and starts its Container.
pub const VOLUME_PLUGIN_CALL_TIMEOUT: Duration = Duration::from_secs(120);

/// What a storage departure changed. The daemon forgets each `demoted` name in Docker.
/// A `stuck` Volume's copy would not stop, and a `failed` Volume's demote went wrong;
/// either way the departure fails naming it, and a retry judges it again.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct StorageDeparture {
    pub demoted: Vec<DockerVolumeName>,
    pub stuck: Vec<DockerVolumeName>,
    pub failed: Vec<DepartureFailure>,
}

/// A Volume a storage departure could not demote, and why.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DepartureFailure {
    pub name: DockerVolumeName,
    pub reason: String,
}

/// ZFS `guid` of a snapshot; stable across send and receive.
///
/// A decimal string on the wire: guids span all of u64, and a JSON number above 2^53 loses
/// digits in JavaScript.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize, TS)]
#[serde(try_from = "String", into = "String")]
#[ts(type = "string")]
pub struct SnapshotGuid(u64);

impl SnapshotGuid {
    #[must_use]
    pub const fn new(guid: u64) -> Self {
        Self(guid)
    }

    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

impl fmt::Display for SnapshotGuid {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

impl TryFrom<String> for SnapshotGuid {
    type Error = std::num::ParseIntError;

    fn try_from(guid: String) -> Result<Self, Self::Error> {
        guid.parse().map(Self)
    }
}

impl From<SnapshotGuid> for String {
    fn from(guid: SnapshotGuid) -> Self {
        guid.to_string()
    }
}

/// ZFS `guid` of a slot parent dataset. A slot is created fresh and destroyed whole, so the
/// guid names one incarnation of the slot: a slot pulled again after a Forget gets a new one
/// even when it lands the same snapshot.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize, TS)]
#[serde(try_from = "String", into = "String")]
#[ts(type = "string")]
pub struct SlotId(u64);

impl SlotId {
    #[must_use]
    pub const fn new(guid: u64) -> Self {
        Self(guid)
    }

    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

impl fmt::Display for SlotId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

impl TryFrom<String> for SlotId {
    type Error = std::num::ParseIntError;

    fn try_from(guid: String) -> Result<Self, Self::Error> {
        guid.parse().map(Self)
    }
}

impl From<SlotId> for String {
    fn from(guid: SlotId) -> Self {
        guid.to_string()
    }
}

/// Name of a copy's snapshot without the `@`: `w-<run>-<round>` taken warm, `f-<run>` taken
/// final, or `dep-<unix seconds>` taken when the Machine departed, the restore point of a
/// copy no run ever snapshotted.
#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize, TS)]
#[serde(try_from = "String", into = "String")]
pub struct SnapshotName(String);

impl SnapshotName {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The run that took it, as the writer epoch Cloud's `observedEpoch` reads: the `<run>` of
    /// `w-<run>-<round>` or `f-<run>`. A departure restore point, or a run number that does not
    /// fit an epoch, shows none.
    #[must_use]
    pub fn epoch(&self) -> Option<u32> {
        let rest = self
            .0
            .strip_prefix("w-")
            .or_else(|| self.0.strip_prefix("f-"))?;
        let digits = rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len());
        rest.get(..digits)?.parse().ok()
    }
}

/// A snapshot name that is not `w-<run>-<round>`, `f-<run>` or `dep-<unix seconds>`.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[error("invalid snapshot name {0:?}; expected w-<run>-<round>, f-<run> or dep-<unix seconds>")]
pub struct SnapshotNameParseError(pub String);

impl FromStr for SnapshotName {
    type Err = SnapshotNameParseError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let invalid = || SnapshotNameParseError(value.to_owned());
        let valid = match value.split_once('-') {
            Some(("w", rest)) => rest
                .split_once('-')
                .is_some_and(|(run, index)| is_number(run) && is_number(index)),
            Some(("f", run)) => is_number(run),
            Some(("dep", seconds)) => is_number(seconds),
            _ => false,
        };
        valid.then(|| Self(value.to_owned())).ok_or_else(invalid)
    }
}

fn is_number(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit())
}

impl TryFrom<String> for SnapshotName {
    type Error = SnapshotNameParseError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        value.parse()
    }
}

impl From<SnapshotName> for String {
    fn from(name: SnapshotName) -> Self {
        name.0
    }
}

impl fmt::Display for SnapshotName {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// One snapshot of a copy, by name, GUID and creation time.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct Snapshot {
    pub name: SnapshotName,
    pub guid: SnapshotGuid,
    pub created_unix_seconds: i64,
}

/// The copy of a Volume this Machine holds, by its place in the dataset layout.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum VolumeCopy {
    /// `<pool>/ployz/<name>`: the writer's dataset, mounted for Containers.
    Root {
        readonly: bool,
        newest: Option<Snapshot>,
        /// The run of writes this root belongs to; 0 until `SetVolumeCopy` numbers it.
        #[serde(default)]
        epoch: WriterEpoch,
        /// A root `Volume.Seed` landed that Docker has not adopted yet: it carries both
        /// `ployz:seed` and `ployz:promote`. Older daemons never report it.
        #[serde(default)]
        seed: bool,
        /// On a read-only root, the `ployz:*` mark it carries: `cut` if it has `ployz:cut`,
        /// else `promote` if it has `ployz:promote` (ployzd `RootCopy::parse` and
        /// `RootCopy::view`). It narrows which steps can have left the root read-only and
        /// names none; see [`RootMark`]. Absent on a writable root, on a read-only root with
        /// neither mark, and from older daemons.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        mark: Option<RootMark>,
        /// The born origin the root carries. Absent for Legacy data and from older daemons.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        origin: Option<crate::VolumeOrigin>,
        /// The image a Writer start placed before its promote, with the epoch it promoted
        /// to and its admitted spec's digest, as `ployz:image` records them. Absent for a
        /// promote with no start, for a mark that doesn't parse, and from older daemons.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        placed: Option<PlacedImage>,
    },
    /// `<pool>/ployz-mirror/<name>`: a read-only copy Docker never sees. `newest` is of
    /// its `fs` child; `resume_token` is set while a receive into `fs` is interrupted.
    Slot {
        /// The slot parent's guid, which changes when the slot is destroyed and created again.
        slot: SlotId,
        readonly: bool,
        newest: Option<Snapshot>,
        #[serde(default)]
        resume_token: Option<String>,
        /// The `SetVolumeCopy` pull in flight, from its start until its prune is done.
        #[serde(default)]
        pull: Option<Pull>,
        /// What this Machine recorded the slot as. Older daemons omit it, and it stays
        /// omitted: an unreported role is unknown, not a Mirror.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        role: Option<SlotRole>,
        /// What attends the pull `pull` names, for the same target. Absent when there is no
        /// pull, and from older daemons. When present it agrees with `pull`: ployzd builds both
        /// from one read of the receive, and it is `Failed` exactly when `pull.failure` is set,
        /// with the same text. A reader that knows this field matches on it rather than
        /// re-deriving the state from `pull`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        pull_state: Option<PullState>,
        /// The born origin of the copy: the pull's record until it is stamped on `fs`, then
        /// `fs`'s own. Absent for Legacy data and from older daemons.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        origin: Option<crate::VolumeOrigin>,
        /// The slot may hold writes no other Machine has: it carries a departure's
        /// snapshot or a seed, promote, cut or epoch mark, or no pull is known to have
        /// received its newest snapshot. A Forget without `discard` refuses it. A daemon
        /// without [`crate::VOLUME_KEEP_WRITTEN_CAPABILITY`] never reports it.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[ts(optional, as = "Option<bool>")]
        written_here: bool,
    },
}

/// The image a Writer start placed on this Machine before the promote it asked for: the
/// epoch that promote wrote, the digest of the admitted spec (its namespace and whole
/// spec, as ployzd's admission hashes them), and the image ID Docker named then. The
/// promote records it in the same step as the epoch, so a resend of that same admitted
/// spec at that epoch creates its holder from this ID, pulling nothing and reading no
/// tag. Another spec, or another epoch, never matches it.
///
/// On the wire and on disk it is one string, `<epoch> <spec digest> <image ID>`: a decimal
/// epoch, 64 lowercase hex digits, and `sha256:` with 64 more. Nothing else parses.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(try_from = "String", into = "String")]
#[ts(type = "string")]
pub struct PlacedImage {
    epoch: WriterEpoch,
    spec: [u8; 32],
    id: [u8; 32],
}

impl PlacedImage {
    /// The record of image `id` placed for the spec whose digest is `spec`, promoted at
    /// `epoch`.
    ///
    /// # Errors
    ///
    /// When `id` is not `sha256:` and 64 lowercase hex digits.
    pub fn new(epoch: WriterEpoch, spec: [u8; 32], id: &str) -> Result<Self, String> {
        Ok(Self {
            epoch,
            spec,
            id: image_id(id)?,
        })
    }

    #[must_use]
    pub const fn epoch(&self) -> WriterEpoch {
        self.epoch
    }

    #[must_use]
    pub const fn spec(&self) -> &[u8; 32] {
        &self.spec
    }

    /// The image ID, as Docker names it.
    #[must_use]
    pub fn id(&self) -> String {
        format!("sha256:{}", crate::hex::encode(&self.id))
    }
}

impl fmt::Display for PlacedImage {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{} {} {}",
            self.epoch.get(),
            crate::hex::encode(&self.spec),
            self.id()
        )
    }
}

impl FromStr for PlacedImage {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let invalid = || format!("{value:?} is not `<epoch> <spec digest> <image ID>`");
        let mut fields = value.split(' ');
        let (Some(epoch), Some(spec), Some(id), None) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            return Err(invalid());
        };
        if epoch.is_empty() || !epoch.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(invalid());
        }
        let epoch = epoch.parse().map_err(|_| invalid())?;
        Ok(Self {
            epoch: WriterEpoch::new(epoch),
            spec: crate::hex::decode(spec).ok_or_else(invalid)?,
            id: image_id(id).map_err(|_| invalid())?,
        })
    }
}

impl TryFrom<String> for PlacedImage {
    type Error = String;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        value.parse()
    }
}

impl From<PlacedImage> for String {
    fn from(placed: PlacedImage) -> Self {
        placed.to_string()
    }
}

fn image_id(id: &str) -> Result<[u8; 32], String> {
    id.strip_prefix("sha256:")
        .and_then(crate::hex::decode)
        .ok_or_else(|| format!("{id:?} is not an image ID"))
}

/// The `ployz:*` mark on a read-only root, named after the mark and claiming no more.
/// Open: a mark this build does not know reads as `Unrecognized`, so a newer daemon's
/// value never breaks an older reader's whole reply.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum RootMark {
    /// `ployz:cut`. A cut leaves it from setting the mark until its rename into the slot,
    /// and a promote of a cut copy from its rename back until `readonly=off`. The marks do
    /// not tell those two apart.
    Cut,
    /// `ployz:promote` without `ployz:cut`. A promote of a pulled copy, or a Seed landing,
    /// leaves it from its rename until `readonly=off`. So does a cut of a root Docker has
    /// not registered, from `readonly=on` until it sets `ployz:cut`.
    Promote,
    /// A mark introduced after this build. This daemon never sends it: ployzd
    /// `RootCopy::view` answers only `Cut` and `Promote`.
    #[serde(other)]
    Unrecognized,
}

/// A `SetVolumeCopy` pull into a slot: which snapshot it fetches and, once its receive task
/// ended with a failure, possibly after the snapshot arrived, why.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct Pull {
    pub target: SnapshotName,
    #[serde(default)]
    pub failure: Option<String>,
}

/// A slot's pull as its own Machine reads it: `ployz:pull` names the target, the plugin
/// process's receive of that target says whether it is alive or failed, and otherwise the
/// newest snapshot says whether it landed. Open: a state this build does not know reads as
/// `Unrecognized`, so a newer daemon's value never breaks an older reader's whole reply.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PullState {
    /// The receive of `target`, or a `zfs` child it dropped, is alive. A Seed's reply sets
    /// `failure` when the receive task failed and only a child it dropped is still alive:
    /// that failure is answered once the child exits. A reader without the field reads the
    /// copy as still receiving.
    Receiving {
        target: SnapshotName,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        failure: Option<String>,
    },
    /// The slot's newest snapshot is `target`, and no receive of it is alive or failed.
    Landed { target: SnapshotName },
    /// The receive task of `target` ended with a failure, possibly after `target` arrived.
    Failed {
        target: SnapshotName,
        failure: String,
    },
    /// No receive of `target` is alive or failed, and the slot's newest is not `target`, as
    /// after a restart of the plugin process, an answered failure, or a departure's stop.
    /// `resumable` when the slot holds a resume token, which the next pull resumes from.
    Unattended {
        target: SnapshotName,
        resumable: bool,
    },
    /// A state introduced after this build. This daemon never sends it.
    #[serde(other)]
    Unrecognized,
}

/// Live answer to `InspectVolumeCopy`: what this Machine holds. `read` and `pinned` come
/// only when the request asked to `prove` absence, and only from a Machine that knows how;
/// an older Machine leaves both out, which proves nothing. An answer with `read` must
/// say `copy`, as `null` when there is none, so a dropped field never reads as no copy.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, TS)]
pub struct VolumeCopyView {
    pub copy: Option<VolumeCopy>,
    /// Which Pool the answer read, and how this Machine knows it is its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub read: Option<PoolRead>,
    /// Every Trash entry of the Volume in that Pool that a restore pinned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, as = "Option<Vec<String>>")]
    pub pinned: Option<Vec<crate::TrashId>>,
}

impl<'de> Deserialize<'de> for VolumeCopyView {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        /// `Some` for a field the answer holds, `null` included.
        fn present<'de, D: serde::Deserializer<'de>>(
            deserializer: D,
        ) -> Result<Option<Option<VolumeCopy>>, D::Error> {
            Option::deserialize(deserializer).map(Some)
        }
        #[derive(Deserialize)]
        struct Wire {
            #[serde(default, deserialize_with = "present")]
            copy: Option<Option<VolumeCopy>>,
            #[serde(default)]
            read: Option<PoolRead>,
            #[serde(default)]
            pinned: Option<Vec<crate::TrashId>>,
        }
        let wire = Wire::deserialize(deserializer)?;
        let copy = match (wire.copy, &wire.read) {
            (Some(copy), _) => copy,
            (None, None) => None,
            (None, Some(_)) => return Err(serde::de::Error::missing_field("copy")),
        };
        Ok(Self {
            copy,
            read: wire.read,
            pinned: wire.pinned,
        })
    }
}

impl VolumeCopyView {
    /// An answer that carries no proof.
    #[must_use]
    pub const fn of(copy: Option<VolumeCopy>) -> Self {
        Self {
            copy,
            read: None,
            pinned: None,
        }
    }
}

/// Which Pool a Machine read to answer, judged from its own records and what ZFS lists and
/// can import, without changing either.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PoolRead {
    /// This Machine never held a Pool, and none is imported or importable.
    Unheld,
    /// The Pool this Machine owns.
    Pool {
        name: String,
        health: String,
        by: PoolBy,
    },
    /// This Machine can't tell which Pool is its own.
    Unproven { why: String },
    #[serde(other)]
    Unknown,
}

/// How a Machine knows a Pool is its own.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum PoolBy {
    /// Its only vdev is the backing file this Machine records.
    File,
    /// It is the one `ployz-device` Pool this Machine records.
    Device,
    /// It is the only Pool, and this Machine records nothing.
    Sole,
}

/// Ask a Machine what it holds for one Volume name. With `prove`, the answer also says
/// which Pool it read and which Trash entries of the Volume a restore pinned there.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct InspectVolumeCopyRequest {
    pub name: DockerVolumeName,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub prove: bool,
}

/// SeedVolume on the writer: a new Volume `into` holding the restore point `guid` of
/// `name`, received locally from the writer's own snapshot. Resent until it converges: it
/// answers the copy of `into`, a slot while it copies and a root once it lands.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct SeedVolumeRequest {
    pub name: DockerVolumeName,
    pub into: DockerVolumeName,
    pub guid: SnapshotGuid,
    /// The seed run's gen. The Machine refuses it Stale below `into`'s floor and leaves
    /// the floor where it is. `None` skips the check, as a Machine that predates it does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub r#gen: Option<VolumeGen>,
}

/// Which stream a mirror asks its writer Machine for over the mesh.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SendSource {
    Full {
        target: SnapshotName,
    },
    Incremental {
        base: SnapshotGuid,
        target: SnapshotName,
    },
    Resume {
        token: String,
        target: SnapshotName,
    },
}

/// `GET /volume-send/<name>?<query>` on the writer Machine's management address.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SendStream {
    pub name: DockerVolumeName,
    pub source: SendSource,
}

impl SendStream {
    pub const PATH_PREFIX: &'static str = "/volume-send/";

    #[must_use]
    pub fn path_and_query(&self) -> String {
        let query = match &self.source {
            SendSource::Full { target } => format!("target={target}"),
            SendSource::Incremental { base, target } => format!("target={target}&base={base}"),
            SendSource::Resume { token, target } => format!("target={target}&token={token}"),
        };
        format!("{}{}?{query}", Self::PATH_PREFIX, self.name)
    }

    /// [`Self::path_and_query`] fit to print or store: a resume token reads `token=…`,
    /// so it never lands in a run's message, the CLI or a log.
    #[must_use]
    pub fn shown(&self) -> String {
        match &self.source {
            SendSource::Resume { target, .. } => {
                format!("{}{}?target={target}&token=…", Self::PATH_PREFIX, self.name)
            }
            SendSource::Full { .. } | SendSource::Incremental { .. } => self.path_and_query(),
        }
    }

    /// Reads a request path and query; `None` when it names no stream this Machine can send.
    ///
    /// Values are a Volume name, a snapshot name, a GUID or a ZFS resume token, none of
    /// which contain `&` or `=`, so the query needs no decoding.
    #[must_use]
    pub fn parse(path: &str, query: Option<&str>) -> Option<Self> {
        let name = DockerVolumeName::parse(path.strip_prefix(Self::PATH_PREFIX)?).ok()?;
        let mut target = None;
        let mut base = None;
        let mut token = None;
        for pair in query?.split('&') {
            match pair.split_once('=')? {
                ("target", value) => target = Some(value.parse::<SnapshotName>().ok()?),
                ("base", value) => base = Some(SnapshotGuid(value.parse().ok()?)),
                ("token", value) if !value.is_empty() => token = Some(value.to_owned()),
                _ => return None,
            }
        }
        let source = match (target, base, token) {
            (Some(target), None, None) => SendSource::Full { target },
            (Some(target), Some(base), None) => SendSource::Incremental { base, target },
            (Some(target), None, Some(token)) => SendSource::Resume { token, target },
            _ => return None,
        };
        Some(Self { name, source })
    }
}

/// The managed root under a Pool: `<pool>/ployz/<name>` holds a Volume's writer.
pub const DATASET_ROOT: &str = "ployz";
/// The mirror root under a Pool: `<pool>/ployz-mirror/<name>` holds a Volume's slot.
pub const MIRROR_ROOT: &str = "ployz-mirror";

/// Why a Machine refused a switch request, in `RpcError.details`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum SwitchError {
    Precondition,
    Busy,
    VolumeSwitching,
    NoWriter,
    /// The restore point a seed asked for is no longer on the writer.
    RestorePointGone,
    NoCapacity,
    /// A Container that mounts the new Volume expects data of another origin than the
    /// seed carries.
    Foreign,
    /// Docker could not say which Containers mount the new Volume, so the seed stayed in
    /// its slot.
    DockerUnavailable,
    /// A SeedCopy's Copy step needed its bundle's window to start the copy, and the
    /// window had closed. A person approves the copy again.
    Expired,
    /// A reason introduced after this build. This daemon never sends it.
    #[serde(other)]
    Unrecognized,
}

impl SwitchError {
    /// An RPC error that carries this reason in `details`.
    #[must_use]
    pub fn rpc_error(self, message: impl Into<String>) -> RpcError {
        RpcError::refused(&self, message)
    }
}

impl Evidence for SwitchError {
    const KEY: Option<&'static str> = None;
}

impl CodedRefusal for SwitchError {
    fn code(&self) -> RpcErrorCode {
        match self {
            Self::Precondition
            | Self::Busy
            | Self::VolumeSwitching
            | Self::NoWriter
            | Self::RestorePointGone
            | Self::Foreign
            | Self::Expired => RpcErrorCode::Conflict,
            Self::NoCapacity | Self::DockerUnavailable => RpcErrorCode::Unavailable,
            Self::Unrecognized => RpcErrorCode::Internal,
        }
    }
}

/// A copy of a Volume on another Machine, as this Machine's replicated observation names it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct KnownCopy {
    pub machine: MachineName,
    pub role: CopyRole,
}

/// Whether a plain Deploy may mount a Volume on this Machine. `held` is the copy this
/// Machine holds; `elsewhere` is every copy its replicated observation knows on other
/// Machines.
///
/// A Machine holding nothing mounts a fresh Volume while no other Machine holds a copy.
/// Its own root mounts while writable.
///
/// # Errors
/// `NoWriter` when the data lives elsewhere or only in this Machine's slot;
/// `VolumeSwitching` when a run holds the root read-only.
pub fn admit_plain_mount(
    held: Option<&VolumeCopy>,
    elsewhere: &[KnownCopy],
) -> Result<(), SwitchError> {
    match held {
        None if elsewhere.is_empty() => Ok(()),
        None | Some(VolumeCopy::Slot { .. }) => Err(SwitchError::NoWriter),
        Some(VolumeCopy::Root {
            readonly: false, ..
        }) => Ok(()),
        Some(VolumeCopy::Root { .. }) => Err(SwitchError::VolumeSwitching),
    }
}

/// Who drives a Deploy, and so what a refusal can offer as the way back.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum Operator {
    /// Ployz Cloud, whose Volume Runs make a copy the writer again. An Intent that
    /// doesn't say is Cloud's.
    #[default]
    Cloud,
    /// The CLI alone, with no Cloud: `ployz volume restore` runs from the CLI, and Moves
    /// can't be stopped.
    Cli,
}

impl Operator {
    /// Whether this is the default, Ployz Cloud, which serialized Intents leave out.
    #[must_use]
    pub const fn is_cloud(&self) -> bool {
        matches!(self, Self::Cloud)
    }
}

/// What a Machine saw of Volume `name` when it could not mount a writer: the Server that
/// holds the writer, the Move holding it, or the copies left. No command line: a Machine
/// does not know who drives the Deploy, so it cannot name the way back. `name` is the
/// Volume as its owner named it, not its Docker name.
#[must_use]
pub fn no_writer_observation(name: &str, copies: &[KnownCopy]) -> String {
    match NoWriterCase::of(copies) {
        NoWriterCase::WriterElsewhere(writer) => format!(
            "Volume {name}'s writer is on {}, so this Server cannot mount it",
            writer.machine
        ),
        NoWriterCase::MidMove => format!(
            "Volume {name} is mid-Move; it is held as {}",
            listed(copies)
        ),
        NoWriterCase::NoCopy => {
            format!("Volume {name} was deployed, but no Server in this Cluster holds a copy of it")
        }
        NoWriterCase::OneCopy(only) => {
            format!(
                "Volume {name} has no writer; {} holds its only copy",
                only.machine
            )
        }
        NoWriterCase::SeveralCopies => {
            format!(
                "Volume {name} has no writer; it is held as {}",
                listed(copies)
            )
        }
    }
}

/// Why a Volume has no writer this Server can mount, read off the copies known of it.
pub enum NoWriterCase<'a> {
    /// Another Machine holds the writer.
    WriterElsewhere(&'a KnownCopy),
    /// A Move holds the Volume.
    MidMove,
    /// No Machine holds a copy.
    NoCopy,
    /// One Machine holds the only copy, as a slot.
    OneCopy(&'a KnownCopy),
    /// Several Machines hold copies, none of them the writer.
    SeveralCopies,
}

impl<'a> NoWriterCase<'a> {
    /// The case `copies` are in.
    #[must_use]
    pub fn of(copies: &'a [KnownCopy]) -> Self {
        if let Some(writer) = copies.iter().find(|copy| copy.role == CopyRole::Writer) {
            return Self::WriterElsewhere(writer);
        }
        if copies.iter().any(|copy| copy.role == CopyRole::Switching) {
            return Self::MidMove;
        }
        match copies {
            [] => Self::NoCopy,
            [only] => Self::OneCopy(only),
            _ => Self::SeveralCopies,
        }
    }
}

fn listed(copies: &[KnownCopy]) -> String {
    copies
        .iter()
        .map(|copy| {
            let role = if copy.role == CopyRole::Switching {
                "switching"
            } else {
                "copy"
            };
            format!("{} ({role})", copy.machine)
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Lowercase RFC 4648 base32, which ZFS takes in a dataset name.
const ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";
const ID_LEN: usize = 26;

/// One Trash entry's name under `<pool>/ployz-trash`: 16 random bytes in base32. The Server
/// that made the entry minted it and never reuses one.
#[derive(Clone, Copy, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize, TS)]
#[serde(try_from = "String", into = "String")]
#[ts(type = "string")]
pub struct TrashId([u8; ID_LEN]);

impl TrashId {
    /// The ID of `bytes`.
    #[must_use]
    pub fn from_bytes(bytes: [u8; 16]) -> Self {
        // 128 bits fill 26 five-bit characters with two bits to spare, padded with zeros.
        let bits = u128::from_be_bytes(bytes);
        let mut id = [0; ID_LEN];
        for (at, character) in id.iter_mut().enumerate() {
            let shift = 5 * (ID_LEN - 1 - at);
            let value = if shift >= 2 {
                bits >> (shift - 2)
            } else {
                bits << (2 - shift)
            };
            *character = ALPHABET.get((value & 31) as usize).copied().unwrap_or(b'a');
        }
        Self(id)
    }

    /// # Errors
    /// Returns a [`ValueError`] for anything but 26 lowercase base32 characters.
    pub fn parse(value: impl AsRef<str>) -> Result<Self, ValueError> {
        let value = value.as_ref();
        let mut id = [0; ID_LEN];
        if value.len() != ID_LEN || !value.bytes().all(|byte| ALPHABET.contains(&byte)) {
            return Err(ValueError::new(
                "trash ID",
                value,
                "26 characters from a-z and 2-7",
            ));
        }
        id.copy_from_slice(value.as_bytes());
        Ok(Self(id))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        std::str::from_utf8(&self.0).expect("a trash ID is ASCII")
    }
}

impl fmt::Display for TrashId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl fmt::Debug for TrashId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_tuple("TrashId")
            .field(&self.as_str())
            .finish()
    }
}

impl FromStr for TrashId {
    type Err = ValueError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::parse(value)
    }
}

impl TryFrom<String> for TrashId {
    type Error = ValueError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(value)
    }
}

/// Which copy of the same data a promote moves to the Trash to make room for the entry.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum Replace {
    /// Only one that holds no more than [`REPLACE_EMPTY_BYTES`].
    Empty,
    /// One that holds data of its own too.
    Any,
}

/// The most a copy holds and still counts as holding nothing of its own for
/// [`Replace::Empty`]: a new Volume an app has only opened.
pub const REPLACE_EMPTY_BYTES: u64 = 1024 * 1024;

#[cfg(test)]
mod tests {
    use super::*;

    fn name(machine: &str) -> MachineName {
        MachineName::parse(machine).unwrap()
    }

    #[test]
    fn a_root_mark_this_build_does_not_know_reads_as_unrecognized() {
        for (wire, mark) in [
            ("\"cut\"", RootMark::Cut),
            ("\"promote\"", RootMark::Promote),
            ("\"demote\"", RootMark::Unrecognized),
        ] {
            assert_eq!(serde_json::from_str::<RootMark>(wire).unwrap(), mark);
        }
        let copy: VolumeCopy = serde_json::from_value(serde_json::json!({
            "kind": "root",
            "readonly": true,
            "newest": null,
            "mark": "demote",
        }))
        .unwrap();
        assert!(matches!(
            copy,
            VolumeCopy::Root {
                mark: Some(RootMark::Unrecognized),
                ..
            }
        ));
    }

    #[test]
    fn a_pull_state_this_build_does_not_know_reads_as_unrecognized() {
        let copy: VolumeCopy = serde_json::from_value(serde_json::json!({
            "kind": "slot",
            "slot": "1",
            "readonly": true,
            "newest": null,
            "pull": {"target": "w-1-2"},
            "pull_state": {"kind": "verifying", "target": "w-1-2", "progress": 3},
        }))
        .unwrap();
        assert!(matches!(
            copy,
            VolumeCopy::Slot {
                pull_state: Some(PullState::Unrecognized),
                ..
            }
        ));
    }

    /// `ployz:image` parses only as the three fields a promote writes, so no caller's
    /// string can make a root's mark unreadable to the next start.
    #[test]
    fn a_placed_image_parses_only_as_epoch_digest_and_id() {
        let (spec, id) = ("ab".repeat(32), format!("sha256:{}", "cd".repeat(32)));
        let mark = format!("7 {spec} {id}");
        let placed: PlacedImage = mark.parse().unwrap();
        assert_eq!(placed.epoch(), WriterEpoch::new(7));
        assert_eq!(placed.id(), id);
        assert_eq!(placed.to_string(), mark);
        assert_eq!(
            serde_json::from_value::<PlacedImage>(serde_json::json!(mark)).unwrap(),
            placed
        );
        for bad in [
            String::new(),
            "\n\n".to_owned(),
            format!("{id} \n\n"),
            format!("{id} move-1"),
            format!("7 {spec}"),
            format!("7 {spec} {id} extra"),
            format!("+7 {spec} {id}"),
            format!("7 {} {id}", spec.to_uppercase()),
            format!("7 {spec} sha256:{}", "cd".repeat(31)),
            format!("7  {spec} {id}"),
            format!("4294967296 {spec} {id}"),
        ] {
            assert!(bad.parse::<PlacedImage>().is_err(), "{bad:?} parsed");
        }
    }

    #[test]
    fn a_proof_answer_that_drops_its_copy_is_not_read_as_no_copy() {
        let view = |answer| serde_json::from_value::<VolumeCopyView>(answer);
        let unheld = serde_json::json!({ "kind": "unheld" });
        assert!(
            view(serde_json::json!({ "read": unheld, "pinned": [] })).is_err(),
            "a proof without `copy` read as no copy"
        );
        assert_eq!(
            view(serde_json::json!({ "copy": null, "read": unheld, "pinned": [] })).unwrap(),
            VolumeCopyView {
                copy: None,
                read: Some(PoolRead::Unheld),
                pinned: Some(Vec::new()),
            }
        );
        // An older Machine's answer carries no proof, which the restore refuses on its own.
        assert_eq!(
            view(serde_json::json!({})).unwrap(),
            VolumeCopyView::of(None)
        );
    }

    #[test]
    fn plain_mount_admission_table() {
        let root = |readonly| VolumeCopy::Root {
            readonly,
            newest: None,
            epoch: WriterEpoch::default(),
            seed: false,
            mark: None,
            origin: None,
            placed: None,
        };
        let slot = VolumeCopy::Slot {
            slot: SlotId::new(1),
            readonly: true,
            newest: None,
            resume_token: None,
            pull: None,
            role: Some(SlotRole::Mirror),
            pull_state: None,
            origin: None,
            written_here: false,
        };
        let known = |role| {
            vec![KnownCopy {
                machine: name("fsn-2"),
                role,
            }]
        };
        let rows = [
            ("nothing anywhere", None, vec![], Ok(())),
            (
                "a slot elsewhere",
                None,
                known(CopyRole::Slot),
                Err(SwitchError::NoWriter),
            ),
            (
                "a writer elsewhere",
                None,
                known(CopyRole::Writer),
                Err(SwitchError::NoWriter),
            ),
            (
                "a slot here",
                Some(slot),
                vec![],
                Err(SwitchError::NoWriter),
            ),
            ("a writable root", Some(root(false)), vec![], Ok(())),
            (
                "a writable root beside a slot elsewhere",
                Some(root(false)),
                known(CopyRole::Slot),
                Ok(()),
            ),
            (
                "a read-only root",
                Some(root(true)),
                vec![],
                Err(SwitchError::VolumeSwitching),
            ),
        ];
        for (case, held, elsewhere, expected) in rows {
            assert_eq!(
                admit_plain_mount(held.as_ref(), &elsewhere),
                expected,
                "{case}"
            );
        }
    }

    fn copy(machine: &str, role: CopyRole) -> KnownCopy {
        KnownCopy {
            machine: name(machine),
            role,
        }
    }

    #[test]
    fn no_writer_observation_reports_what_the_machine_saw_without_a_command() {
        let cases = [
            vec![],
            vec![copy("fsn-2", CopyRole::Slot)],
            vec![copy("fsn-2", CopyRole::Slot), copy("hel-1", CopyRole::Slot)],
            vec![copy("hel-1", CopyRole::Switching)],
            vec![copy("hel-1", CopyRole::Writer)],
        ];
        for copies in cases {
            let observed = no_writer_observation("data", &copies);
            assert!(!observed.contains("ployz "), "{observed}");
        }
        assert_eq!(
            no_writer_observation("data", &[copy("fsn-2", CopyRole::Slot)]),
            "Volume data has no writer; fsn-2 holds its only copy"
        );
    }

    fn through_javascript(value: serde_json::Value) -> serde_json::Value {
        use serde_json::Value;
        match value {
            Value::Number(number) => Value::from(number.as_f64().unwrap()),
            Value::Array(items) => {
                Value::Array(items.into_iter().map(through_javascript).collect())
            }
            Value::Object(fields) => Value::Object(
                fields
                    .into_iter()
                    .map(|(key, value)| (key, through_javascript(value)))
                    .collect(),
            ),
            other @ (Value::Null | Value::Bool(_) | Value::String(_)) => other,
        }
    }

    #[test]
    fn a_guid_above_two_to_the_53_survives_javascript() {
        let guid = SnapshotGuid(5_695_289_101_028_938_467);
        let json = serde_json::to_string(&guid).unwrap();
        let js = through_javascript(serde_json::from_str(&json).unwrap());
        let back: SnapshotGuid = serde_json::from_value(js).unwrap();
        assert_eq!(back, guid);
    }

    #[test]
    fn snapshot_names_are_run_snapshots_or_a_departure_restore_point() {
        for valid in ["w-3-1", "f-3", "dep-1690000000"] {
            assert_eq!(valid.parse::<SnapshotName>().unwrap().as_str(), valid);
        }
        for invalid in ["w-3", "f-", "dep-", "dep-x", "d-1", "manual"] {
            assert!(invalid.parse::<SnapshotName>().is_err(), "{invalid}");
        }
    }

    #[test]
    fn a_snapshot_shows_the_epoch_of_the_run_that_took_it() {
        for (name, epoch) in [
            ("w-3-1", Some(3)),
            ("w-4-2", Some(4)),
            ("f-7", Some(7)),
            ("f-007", Some(7)),
            ("w-4294967295-1", Some(u32::MAX)),
            ("w-4294967296-1", None),
            ("f-99999999999999999999", None),
            ("dep-1690000000", None),
        ] {
            assert_eq!(
                name.parse::<SnapshotName>().unwrap().epoch(),
                epoch,
                "{name}"
            );
        }
    }
}
