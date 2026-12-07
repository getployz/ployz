//! `SetVolumeCopy`: one verb that moves a Machine's copy of a Volume between Writer,
//! Mirror and nothing, and the pure planner that picks the one transition it runs.
//!
//! A request names the copy its sender last saw here and the copy it wants. A match
//! takes one transition, a copy already at the want succeeds, and anything else is
//! refused; every reply reports this Machine's copy as it is now. No Machine records
//! the run or reads another Machine's copy or floor.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::{
    CodedRefusal, ContainerId, DeploymentLogId, DockerVolumeName, Evidence, Gen, ManagementAddress,
    Namespace, ResolvedServiceSpec, RpcError, RpcErrorCode, RunRotation, SlotId, SlotRole,
    SnapshotGuid, SnapshotName, VolumeCopy, VolumeGen, WriterEpoch, authority::Signed,
};

/// The idempotency key a driver gives a new Container.
///
/// Invariant: non-empty, at most 512 bytes. No charset rule: the daemon hashes
/// the key into the Docker name, and today's Global replacement keys
/// (`global:{service}:{shape}:replace:{old_container_id}`) run past 128 bytes.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize, TS)]
#[serde(try_from = "String", into = "String")]
#[ts(type = "string")]
pub struct CreationKey(String);

impl CreationKey {
    pub const MAX_BYTES: usize = 512;

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The slot of operation `index` of `run`'s Deploy Plan, whose operations hash to
    /// `digest`: `{run}:{digest}:{index}`.
    #[must_use]
    pub fn for_slot(run: &DeploymentLogId, digest: &str, index: usize) -> Self {
        Self(format!("{run}:{digest}:{index}"))
    }

    /// The slot one drain's move of `old` mints once and every resend carries:
    /// `move:{old}:{nonce}`.
    #[must_use]
    pub fn for_move(old: &ContainerId, nonce: uuid::Uuid) -> Self {
        Self(format!("move:{old}:{}", nonce.simple()))
    }

    /// Whether `key`, a `ployz.creation.key` label, names a slot of `run`.
    #[must_use]
    pub fn made_under(key: &str, run: &DeploymentLogId) -> bool {
        key.strip_prefix(run.as_str())
            .is_some_and(|slot| slot.starts_with(':'))
    }

    /// Whether `key`, a `ployz.creation.key` label, names a move of `old`: minted
    /// `move:{old}:{nonce}`, or `move:{old}` from a release before minted keys.
    #[must_use]
    pub fn made_by_move(key: &str, old: &ContainerId) -> bool {
        key.strip_prefix("move:")
            .and_then(|key| key.strip_prefix(old.to_string().as_str()))
            .is_some_and(|nonce| nonce.is_empty() || nonce.starts_with(':'))
    }
}

impl TryFrom<String> for CreationKey {
    type Error = String;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        if value.is_empty() {
            return Err("a creation key must not be empty".to_owned());
        }
        if value.len() > Self::MAX_BYTES {
            return Err(format!(
                "a creation key must be at most {} bytes; this one is {}",
                Self::MAX_BYTES,
                value.len()
            ));
        }
        Ok(Self(value))
    }
}

impl From<CreationKey> for String {
    fn from(key: CreationKey) -> Self {
        key.0
    }
}

/// The most old copies of one Service a Deploy retires without waiting for every proxy to
/// drop them.
pub const FENCED_RETIREMENTS: usize = 4;

/// How long the Machine keeps a running Container out of ingress before it
/// stops it. Patience, not a safety wait (DESIGN.md bet 6). The
/// Machine does not check that any other Machine's proxy reloaded.
///
/// Invariant: `0 ..= MAX` milliseconds, checked at deserialize. Required on the
/// wire, so the Machine owns no default.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize, TS)]
#[serde(try_from = "u32", into = "u32")]
#[ts(type = "number")]
pub struct Drain(u32);

impl Drain {
    pub const NONE: Drain = Drain(0);
    /// What Cloud sends. Mark to Caddy withdrawn on both Machines, worst of 92
    /// observations: 1.41 s unloaded, 2.0 s under CPU load
    /// (evidence/drain/REPORT.md). 3 s is 2.1x and 1.5x those.
    pub const DEFAULT: Drain = Drain(3_000);
    /// What a Deploy sends for an old copy it removes without waiting for every proxy to
    /// drop it.
    pub const FENCED: Drain = Drain(8_000);
    pub const MAX: Drain = Drain(30_000);

    #[must_use]
    pub fn as_duration(self) -> Duration {
        Duration::from_millis(u64::from(self.0))
    }
}

impl TryFrom<u32> for Drain {
    type Error = String;
    fn try_from(millis: u32) -> Result<Self, Self::Error> {
        if millis > Self::MAX.0 {
            return Err(format!(
                "a drain must be at most {} ms; this one is {millis}",
                Self::MAX.0
            ));
        }
        Ok(Self(millis))
    }
}

impl From<Drain> for u32 {
    fn from(drain: Drain) -> Self {
        drain.0
    }
}

/// Docker's own stop options, unchanged in meaning. `u16` on the wire; the
/// handler widens to the `i32` Docker takes.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(default)]
pub struct StopOptions {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signal: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grace_period_seconds: Option<u16>,
}

/// Move this Machine's copy of `name` to `want`, provided it holds `expect` now.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct SetVolumeCopyRequest {
    pub name: DockerVolumeName,
    pub expect: ExpectedCopy,
    pub want: WantedCopy,
    #[serde(default)]
    #[ts(as = "Option<VolumeGen>", optional)]
    pub r#gen: VolumeGen,
}

/// What the sender believes this Machine holds. Compared by equality; a copy already at
/// the want is accepted whatever this says.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ExpectedCopy {
    Writer {
        epoch: WriterEpoch,
    },
    /// A slot at `newest`. With a `role`, only a slot this Machine still records in that
    /// role matches: an old copy's delete names it, so a pull that made the slot the mirror
    /// at the same snapshot refuses the delete. A Machine that predates it ignores it.
    Mirror {
        newest: SnapshotGuid,
        slot: SlotId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        role: Option<SlotRole>,
        /// With it, only a slot whose `written_here` reads the same matches, so a Forget
        /// someone confirmed on a copy written nowhere else refuses once it is. A Machine
        /// without [`crate::VOLUME_KEEP_WRITTEN_CAPABILITY`] ignores it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        written_here: Option<bool>,
    },
    None,
}

/// The copy the sender wants this Machine to hold.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WantedCopy {
    /// A writable root whose newest snapshot is `at`, numbered `epoch`, with its
    /// Container running when `start` is given.
    Writer {
        at: SnapshotGuid,
        epoch: WriterEpoch,
        #[serde(default)]
        start: Option<Start>,
    },
    /// A read-only slot whose newest snapshot is `target`. On a Writer, the cut: stop the
    /// Container behind ingress for `drain`, take `target`, park the root in the slot.
    /// On a Mirror or nothing, pull `target` from `from`.
    Mirror {
        #[serde(default)]
        #[ts(type = "string | null")]
        from: Option<ManagementAddress>,
        target: SnapshotName,
        drain: Drain,
        /// On a Writer, the one Container the cut may stop: any other running holder
        /// refuses the cut [`CopyRefusal::Held`] before it stops anything. `None` stops
        /// every holder, as a Machine that predates it does.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        holder: Option<ContainerId>,
        /// With `holder`, the cut refuses [`CopyRefusal::Stopped`] when that Container
        /// no longer runs, unless a cut at this `gen` stopped it, so the Service a
        /// Move starts elsewhere is one that was running. A Machine without
        /// [`crate::VOLUME_CUT_RUNNING_CAPABILITY`] ignores it and cuts a stopped holder,
        /// so a caller sends it only to one advertising it.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[ts(optional, as = "Option<bool>")]
        running: bool,
    },
    /// A Writer with a run snapshot named `name`, taken only if anything was written
    /// since its newest one.
    Snapshot { name: SnapshotName },
    /// No run snapshots on a Writer, no slot on a Mirror.
    Forget {
        /// Destroy a slot even when it may hold writes no other Machine has
        /// (`written_here`). Without it, such a slot refuses [`CopyRefusal::WrittenHere`],
        /// so a Forget from a sender that can't tell `ployz volume mirror rm` from a full
        /// sync never destroys one. A sender says it only for a copy someone confirmed
        /// deleting, and names that copy as `expect`, `written_here` included. A Machine without
        /// [`crate::VOLUME_KEEP_WRITTEN_CAPABILITY`] ignores it and destroys any slot, so
        /// a caller sends a Forget without it only to one advertising it.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[ts(optional, as = "Option<bool>")]
        discard: bool,
    },
    /// Raise the floor to `gen` and answer with the copy, whatever `expect` says.
    Floor,
}

/// The Container a Writer runs: one Docker already holds, or one to create under a key.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[ts(rename = "CopyStart")]
pub enum Start {
    Kept {
        container_id: ContainerId,
    },
    /// A Move's destination copy, created at the source copy's `gen`. With `In`, the
    /// owner routes it once healthy, as an In want does.
    ///
    /// An Operator's Create needs `versions` or `rule` to admit the spec, as
    /// `EnsureContainer` does, and a spec that mounts the request's Volume. Sent only to a
    /// daemon advertising [`crate::VOLUME_START_CAPABILITY`]; an older daemon ignores
    /// them and refuses an Operator's Create.
    Create {
        namespace: Namespace,
        resolved_spec: ResolvedServiceSpec,
        creation_key: CreationKey,
        r#gen: Gen,
        rotation: RunRotation,
        /// At most [`crate::authority::version::MAX_PRESENTED`].
        #[serde(
            default,
            skip_serializing_if = "Vec::is_empty",
            deserialize_with = "crate::authority::version::at_most_presented"
        )]
        #[ts(optional, as = "Option<Vec<Signed<crate::authority::ServiceVersion>>>")]
        versions: Vec<Signed<crate::authority::ServiceVersion>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        rule: Option<Box<crate::authority::RuleProof>>,
        /// The Service's sealed registry login, which a registry rule's start pulls with.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        registry_login: Option<crate::SealedLogin>,
        /// Answer only whether this Machine would admit the start, its placement
        /// included, and change nothing: no floor, mark, copy or Container.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[ts(as = "Option<bool>", optional)]
        check: bool,
    },
}

/// The copy as it is after the request, or as it was when the request refused.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct SetVolumeCopyReply {
    pub copy: Option<VolumeCopy>,
}

/// Why a Machine refused a `SetVolumeCopy`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum CopyRefusal {
    /// The copy is neither at the want nor what `expect` says.
    Mismatch,
    /// The table has no cell from this copy to the want, or the want lowers the epoch.
    NoTransition,
    /// A Container runs on the root, or a pull into the slot is still receiving.
    Busy,
    NoCapacity,
    /// The copy's newest snapshot is not the one the want names.
    Behind,
    /// The cut's target exists but the root was written after it.
    Written,
    /// A pull names no `from`.
    NoSource,
    /// The request's `gen` is below the floor: a newer lane owns the Volume.
    Stale,
    /// A Container that mounts the Volume expects data of another origin than the copy
    /// carries.
    Foreign,
    /// Docker could not say which Containers mount the Volume, so no copy went under its
    /// name.
    DockerUnavailable,
    /// A Container other than the cut's `holder` runs on the root, so the cut stopped
    /// nothing.
    Held,
    /// The cut's `holder` no longer runs, and no cut at this `gen` stopped it, so the
    /// cut stopped nothing.
    Stopped,
    /// A Forget without `discard` names a slot that may hold writes no other Machine
    /// has: a copy a cut or a departure parked, or one no pull is known to have made.
    WrittenHere,
    /// A pull from the Server that started the Mirror, which fills it only with its own
    /// stamped pulls.
    Followed,
    /// A reason introduced after this build. This daemon never sends it.
    #[serde(other)]
    Unrecognized,
}

/// `RpcError.details` of a refused `SetVolumeCopy`: the reason and the copy it left.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
pub struct SetVolumeCopyRefused {
    pub reason: CopyRefusal,
    pub copy: Option<VolumeCopy>,
    /// The floor that refused a Stale request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub floor: Option<VolumeGen>,
    /// The Docker name of the running Container that refused a cut `Held`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub holder: Option<String>,
}

impl SetVolumeCopyRefused {
    /// An RPC error that carries this refusal in `details`.
    #[must_use]
    pub fn rpc_error(self, message: impl Into<String>) -> RpcError {
        RpcError::refused(&self, message)
    }
}

impl Evidence for SetVolumeCopyRefused {
    const KEY: Option<&'static str> = None;
}

impl CodedRefusal for SetVolumeCopyRefused {
    fn code(&self) -> RpcErrorCode {
        match self.reason {
            CopyRefusal::NoCapacity | CopyRefusal::DockerUnavailable => RpcErrorCode::Unavailable,
            CopyRefusal::Mismatch
            | CopyRefusal::NoTransition
            | CopyRefusal::Busy
            | CopyRefusal::Behind
            | CopyRefusal::Written
            | CopyRefusal::NoSource
            | CopyRefusal::Stale
            | CopyRefusal::Foreign
            | CopyRefusal::Held
            | CopyRefusal::Stopped
            | CopyRefusal::WrittenHere
            | CopyRefusal::Followed => RpcErrorCode::Conflict,
            CopyRefusal::Unrecognized => RpcErrorCode::Internal,
        }
    }
}

/// One cell of the transition table with an effect.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CopyTransition {
    /// Raise the root's epoch, make it writable again if a cut left it read-only, then
    /// resume the start.
    WriterToWriter,
    /// The cut.
    WriterToMirror,
    WriterToSnapshot,
    WriterToForget,
    /// Destroy a root `Volume.Seed` landed that Docker never adopted.
    SeedToForget,
    /// Promote the slot to a writable root at the wanted epoch, then start.
    MirrorToWriter,
    /// Pull `target` from `from`.
    MirrorToMirror,
    MirrorToForget,
    /// Create the slot, then pull.
    NoneToMirror,
}

/// What `SetVolumeCopy` does for one request against the copy it found.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CopyPlan {
    AtWant,
    Refuse(CopyRefusal),
    Transition(CopyTransition),
}

/// The one plan for `want` against `copy`, given what the sender expected.
///
/// `start_running` says whether the Container a Writer want's `start` names is running;
/// it is ignored for every other want. Checks run in order: at the want already, then
/// `expect` against the copy, then the table. An empty slot (no snapshot landed yet)
/// counts as nothing for `expect`, so a pull resent after a crash between the slot and
/// its first snapshot converges. A root already at a Writer want's snapshot and epoch
/// resumes its start whatever `expect` says, so a promote resent after its ZFS half
/// converges too. A slot whose pull for the want's target landed finishes that pull
/// whatever `expect` says, since the landing itself moved `newest` past the expect. A
/// slot pulling the want's target continues that pull when `expect` names the same
/// slot, even after its `newest` moved or emptied. An old copy already at a sourced
/// Mirror want's target becomes the mirror whatever `expect` says.
#[must_use]
pub fn plan(
    copy: Option<&VolumeCopy>,
    start_running: bool,
    expect: &ExpectedCopy,
    want: &WantedCopy,
) -> CopyPlan {
    use CopyPlan::{AtWant, Refuse, Transition};
    use CopyTransition::{
        MirrorToForget, MirrorToMirror, MirrorToWriter, NoneToMirror, SeedToForget, WriterToForget,
        WriterToMirror, WriterToSnapshot, WriterToWriter,
    };
    let expected = |transition| {
        if expect_matches(copy, expect) {
            Transition(transition)
        } else {
            Refuse(CopyRefusal::Mismatch)
        }
    };
    let refuse = |reason| {
        if expect_matches(copy, expect) {
            Refuse(reason)
        } else {
            Refuse(CopyRefusal::Mismatch)
        }
    };
    match (copy, want) {
        (
            Some(VolumeCopy::Root {
                readonly,
                newest,
                epoch: held,
                ..
            }),
            WantedCopy::Writer { at, epoch, start },
        ) => {
            let at_snapshot = newest.as_ref().is_some_and(|newest| newest.guid == *at);
            if held == epoch && at_snapshot {
                if !readonly && (start.is_none() || start_running) {
                    return AtWant;
                }
                return Transition(WriterToWriter);
            }
            if !expect_matches(copy, expect) {
                return Refuse(CopyRefusal::Mismatch);
            }
            if held > epoch {
                return Refuse(CopyRefusal::NoTransition);
            }
            if !at_snapshot {
                return Refuse(CopyRefusal::Behind);
            }
            Transition(WriterToWriter)
        }
        (Some(VolumeCopy::Root { .. }), WantedCopy::Mirror { .. }) => expected(WriterToMirror),
        (Some(VolumeCopy::Root { newest, .. }), WantedCopy::Snapshot { name }) => {
            // A resend at the want still runs, so the route prunes past the newest two.
            if newest.as_ref().is_some_and(|newest| newest.name == *name) {
                return Transition(WriterToSnapshot);
            }
            expected(WriterToSnapshot)
        }
        (Some(VolumeCopy::Root { seed: true, .. }), WantedCopy::Forget { .. }) => {
            expected(SeedToForget)
        }
        (Some(VolumeCopy::Root { newest, .. }), WantedCopy::Forget { .. }) => {
            if newest.is_none() {
                return AtWant;
            }
            expected(WriterToForget)
        }
        (Some(VolumeCopy::Slot { newest, .. }), WantedCopy::Writer { at, .. }) => {
            if !expect_matches(copy, expect) {
                return Refuse(CopyRefusal::Mismatch);
            }
            if newest.as_ref().is_some_and(|newest| newest.guid == *at) {
                return Transition(MirrorToWriter);
            }
            Refuse(CopyRefusal::Behind)
        }
        (
            Some(VolumeCopy::Slot {
                slot,
                newest,
                pull,
                role,
                ..
            }),
            WantedCopy::Mirror { from, target, .. },
        ) => {
            let landed = newest.as_ref().is_some_and(|newest| newest.name == *target);
            // A cut carries no source, and the old copy it left is its want. A pull's want
            // is a mirror, so an old copy already at its target still takes the pull.
            if landed && pull.is_none() {
                if role.unwrap_or_default() == SlotRole::Mirror || from.is_none() {
                    return AtWant;
                }
                return Transition(MirrorToMirror);
            }
            // This request's own pull moves `newest` past its expect: it lands, or a Full
            // fallback empties the slot first. A resend continues it on the same slot.
            let pulling = pull.as_ref().is_some_and(|pull| pull.target == *target);
            let same_slot =
                matches!(expect, ExpectedCopy::Mirror { slot: expected, .. } if expected == slot);
            if from.is_some() && pulling && (landed || same_slot) {
                return Transition(MirrorToMirror);
            }
            if from.is_none() {
                return refuse(CopyRefusal::NoSource);
            }
            expected(MirrorToMirror)
        }
        (Some(VolumeCopy::Slot { .. }), WantedCopy::Snapshot { .. }) => {
            refuse(CopyRefusal::NoTransition)
        }
        (Some(VolumeCopy::Slot { written_here, .. }), WantedCopy::Forget { discard }) => {
            if *written_here && !*discard {
                return refuse(CopyRefusal::WrittenHere);
            }
            expected(MirrorToForget)
        }
        (None, WantedCopy::Writer { .. } | WantedCopy::Snapshot { .. }) => {
            refuse(CopyRefusal::NoTransition)
        }
        (None, WantedCopy::Mirror { from, .. }) => {
            if from.is_none() {
                return refuse(CopyRefusal::NoSource);
            }
            expected(NoneToMirror)
        }
        (None, WantedCopy::Forget { .. }) => AtWant,
        (_, WantedCopy::Floor) => AtWant,
    }
}

fn expect_matches(copy: Option<&VolumeCopy>, expect: &ExpectedCopy) -> bool {
    match (copy, expect) {
        (Some(VolumeCopy::Root { epoch, .. }), ExpectedCopy::Writer { epoch: expected }) => {
            epoch == expected
        }
        (
            Some(VolumeCopy::Slot {
                slot,
                newest: Some(newest),
                role,
                written_here,
                ..
            }),
            ExpectedCopy::Mirror {
                newest: expected,
                slot: expected_slot,
                role: expected_role,
                written_here: expected_written,
            },
        ) => {
            newest.guid == *expected
                && slot == expected_slot
                && expected_role.is_none_or(|expected| expected == role.unwrap_or_default())
                && expected_written.is_none_or(|expected| expected == *written_here)
        }
        (Some(VolumeCopy::Slot { newest: None, .. }) | None, ExpectedCopy::None) => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Pull, SlotRole, Snapshot};

    fn snapshot(name: &str, guid: u64) -> Snapshot {
        Snapshot {
            name: name.parse().unwrap(),
            guid: SnapshotGuid::new(guid),
            created_unix_seconds: 1,
        }
    }

    fn root(epoch: u32, readonly: bool, newest: Option<Snapshot>) -> VolumeCopy {
        VolumeCopy::Root {
            readonly,
            newest,
            epoch: WriterEpoch::new(epoch),
            seed: false,
            mark: None,
            origin: None,
            placed: None,
        }
    }

    fn seed_root() -> VolumeCopy {
        VolumeCopy::Root {
            readonly: false,
            newest: None,
            epoch: WriterEpoch::default(),
            seed: true,
            mark: None,
            origin: None,
            placed: None,
        }
    }

    fn slot(newest: Option<Snapshot>, pull: Option<Pull>) -> VolumeCopy {
        VolumeCopy::Slot {
            slot: SLOT,
            readonly: true,
            newest,
            resume_token: None,
            pull,
            role: Some(SlotRole::Mirror),
            pull_state: None,
            origin: None,
            written_here: false,
        }
    }

    fn old_copy(newest: Option<Snapshot>) -> VolumeCopy {
        VolumeCopy::Slot {
            slot: SLOT,
            readonly: true,
            newest,
            resume_token: None,
            pull: None,
            role: Some(SlotRole::OldCopy),
            pull_state: None,
            origin: None,
            written_here: true,
        }
    }

    fn writer(at: u64, epoch: u32, start: bool) -> WantedCopy {
        WantedCopy::Writer {
            at: SnapshotGuid::new(at),
            epoch: WriterEpoch::new(epoch),
            start: start.then(|| Start::Kept {
                container_id: ContainerId::parse("a".repeat(64)).unwrap(),
            }),
        }
    }

    fn mirror(from: bool, target: &str) -> WantedCopy {
        WantedCopy::Mirror {
            from: from.then(|| ManagementAddress("fd00::1".parse().unwrap())),
            target: target.parse().unwrap(),
            drain: Drain::NONE,
            holder: None,
            running: false,
        }
    }

    fn snapshot_want(name: &str) -> WantedCopy {
        WantedCopy::Snapshot {
            name: name.parse().unwrap(),
        }
    }

    const WRITER_1: ExpectedCopy = ExpectedCopy::Writer {
        epoch: WriterEpoch::new(1),
    };
    const SLOT: SlotId = SlotId::new(1);
    const MIRROR_AT_10: ExpectedCopy = ExpectedCopy::Mirror {
        newest: SnapshotGuid::new(10),
        slot: SLOT,
        role: None,
        written_here: None,
    };

    const OLD_COPY_AT_10: ExpectedCopy = ExpectedCopy::Mirror {
        newest: SnapshotGuid::new(10),
        slot: SLOT,
        role: Some(SlotRole::OldCopy),
        written_here: None,
    };

    type Row = (
        &'static str,
        Option<VolumeCopy>,
        bool,
        ExpectedCopy,
        WantedCopy,
        CopyPlan,
    );

    #[test]
    fn plans_every_cell_of_the_table() {
        use CopyPlan::{AtWant, Refuse, Transition};
        use CopyRefusal::{Behind, Mismatch, NoSource, NoTransition, WrittenHere};
        use CopyTransition::*;
        let g = snapshot("f-1", 10);
        let w = snapshot("w-1-1", 9);
        let pull = Pull {
            target: "f-1".parse().unwrap(),
            failure: None,
        };
        let table: &[Row] = &[
            (
                "writer at want",
                Some(root(1, false, Some(g.clone()))),
                false,
                WRITER_1,
                writer(10, 1, false),
                AtWant,
            ),
            (
                "writer at want, start running",
                Some(root(1, false, Some(g.clone()))),
                true,
                ExpectedCopy::None,
                writer(10, 1, true),
                AtWant,
            ),
            (
                "writer start stopped resumes whatever expect",
                Some(root(1, false, Some(g.clone()))),
                false,
                MIRROR_AT_10,
                writer(10, 1, true),
                Transition(WriterToWriter),
            ),
            (
                "readonly root at want resumes",
                Some(root(1, true, Some(g.clone()))),
                false,
                WRITER_1,
                writer(10, 1, false),
                Transition(WriterToWriter),
            ),
            (
                "writer higher epoch at the snapshot raises it",
                Some(root(1, false, Some(g.clone()))),
                false,
                WRITER_1,
                writer(10, 2, true),
                Transition(WriterToWriter),
            ),
            (
                "writer lower epoch refuses",
                Some(root(2, false, Some(g.clone()))),
                false,
                ExpectedCopy::Writer {
                    epoch: WriterEpoch::new(2),
                },
                writer(10, 1, false),
                Refuse(NoTransition),
            ),
            (
                "writer higher epoch behind",
                Some(root(1, false, Some(w.clone()))),
                false,
                WRITER_1,
                writer(10, 2, false),
                Refuse(Behind),
            ),
            (
                "writer higher epoch, expect mismatch",
                Some(root(1, false, Some(g.clone()))),
                false,
                ExpectedCopy::None,
                writer(10, 2, false),
                Refuse(Mismatch),
            ),
            (
                "writer behind",
                Some(root(1, false, Some(w.clone()))),
                false,
                WRITER_1,
                writer(10, 1, false),
                Refuse(Behind),
            ),
            (
                "writer no snapshot",
                Some(root(1, false, None)),
                false,
                WRITER_1,
                writer(10, 1, false),
                Refuse(Behind),
            ),
            (
                "mirror to writer",
                Some(slot(Some(g.clone()), None)),
                false,
                MIRROR_AT_10,
                writer(10, 2, true),
                Transition(MirrorToWriter),
            ),
            (
                "mirror to writer behind",
                Some(slot(Some(w.clone()), None)),
                false,
                ExpectedCopy::Mirror {
                    newest: SnapshotGuid::new(9),
                    slot: SLOT,
                    role: None,
                    written_here: None,
                },
                writer(10, 2, true),
                Refuse(Behind),
            ),
            (
                "mirror to writer mismatch",
                Some(slot(Some(g.clone()), None)),
                false,
                ExpectedCopy::Mirror {
                    newest: SnapshotGuid::new(9),
                    slot: SLOT,
                    role: None,
                    written_here: None,
                },
                writer(10, 2, true),
                Refuse(Mismatch),
            ),
            (
                "none to writer",
                None,
                false,
                ExpectedCopy::None,
                writer(10, 1, true),
                Refuse(NoTransition),
            ),
            (
                "none to writer mismatch",
                None,
                false,
                WRITER_1,
                writer(10, 1, true),
                Refuse(Mismatch),
            ),
            (
                "the cut",
                Some(root(1, false, Some(w.clone()))),
                false,
                WRITER_1,
                mirror(false, "f-1"),
                Transition(WriterToMirror),
            ),
            (
                "the cut resumed on a readonly root",
                Some(root(1, true, Some(g.clone()))),
                false,
                WRITER_1,
                mirror(false, "f-1"),
                Transition(WriterToMirror),
            ),
            (
                "the cut mismatch",
                Some(root(2, false, Some(w.clone()))),
                false,
                WRITER_1,
                mirror(false, "f-1"),
                Refuse(Mismatch),
            ),
            (
                "mirror at want",
                Some(slot(Some(g.clone()), None)),
                false,
                ExpectedCopy::None,
                mirror(true, "f-1"),
                AtWant,
            ),
            (
                "old copy at the mirror's target becomes the mirror whatever expect",
                Some(old_copy(Some(g.clone()))),
                false,
                ExpectedCopy::None,
                mirror(true, "f-1"),
                Transition(MirrorToMirror),
            ),
            (
                "cut resent to the old copy it left",
                Some(old_copy(Some(g.clone()))),
                false,
                WRITER_1,
                mirror(false, "f-1"),
                AtWant,
            ),
            (
                "mirror landed but not pruned",
                Some(slot(Some(g.clone()), Some(pull.clone()))),
                false,
                MIRROR_AT_10,
                mirror(true, "f-1"),
                Transition(MirrorToMirror),
            ),
            (
                "mirror landed under its own pull finishes whatever expect",
                Some(slot(Some(g.clone()), Some(pull))),
                false,
                ExpectedCopy::Mirror {
                    newest: SnapshotGuid::new(9),
                    slot: SLOT,
                    role: None,
                    written_here: None,
                },
                mirror(true, "f-1"),
                Transition(MirrorToMirror),
            ),
            (
                "mirror pull",
                Some(slot(Some(w.clone()), None)),
                false,
                ExpectedCopy::Mirror {
                    newest: SnapshotGuid::new(9),
                    slot: SLOT,
                    role: None,
                    written_here: None,
                },
                mirror(true, "f-1"),
                Transition(MirrorToMirror),
            ),
            (
                "mirror pull mismatch",
                Some(slot(Some(w.clone()), None)),
                false,
                MIRROR_AT_10,
                mirror(true, "f-1"),
                Refuse(Mismatch),
            ),
            (
                "mirror pull no source",
                Some(slot(Some(w.clone()), None)),
                false,
                ExpectedCopy::Mirror {
                    newest: SnapshotGuid::new(9),
                    slot: SLOT,
                    role: None,
                    written_here: None,
                },
                mirror(false, "f-1"),
                Refuse(NoSource),
            ),
            (
                "empty slot counts as none",
                Some(slot(None, None)),
                false,
                ExpectedCopy::None,
                mirror(true, "f-1"),
                Transition(MirrorToMirror),
            ),
            (
                "none to mirror",
                None,
                false,
                ExpectedCopy::None,
                mirror(true, "f-1"),
                Transition(NoneToMirror),
            ),
            (
                "none to mirror no source",
                None,
                false,
                ExpectedCopy::None,
                mirror(false, "f-1"),
                Refuse(NoSource),
            ),
            (
                "none to mirror mismatch",
                None,
                false,
                MIRROR_AT_10,
                mirror(true, "f-1"),
                Refuse(Mismatch),
            ),
            (
                "snapshot at want prunes whatever expect",
                Some(root(1, false, Some(g.clone()))),
                false,
                ExpectedCopy::None,
                snapshot_want("f-1"),
                Transition(WriterToSnapshot),
            ),
            (
                "snapshot",
                Some(root(1, false, Some(w.clone()))),
                false,
                WRITER_1,
                snapshot_want("f-1"),
                Transition(WriterToSnapshot),
            ),
            (
                "first snapshot",
                Some(root(1, false, None)),
                false,
                WRITER_1,
                snapshot_want("w-1-1"),
                Transition(WriterToSnapshot),
            ),
            (
                "snapshot mismatch",
                Some(root(1, false, Some(w))),
                false,
                ExpectedCopy::None,
                snapshot_want("f-1"),
                Refuse(Mismatch),
            ),
            (
                "snapshot on a mirror",
                Some(slot(Some(g.clone()), None)),
                false,
                MIRROR_AT_10,
                snapshot_want("f-2"),
                Refuse(NoTransition),
            ),
            (
                "snapshot on a mirror mismatch",
                Some(slot(Some(g.clone()), None)),
                false,
                WRITER_1,
                snapshot_want("f-2"),
                Refuse(Mismatch),
            ),
            (
                "snapshot on nothing",
                None,
                false,
                ExpectedCopy::None,
                snapshot_want("f-2"),
                Refuse(NoTransition),
            ),
            (
                "forget at want on a bare root",
                Some(root(1, false, None)),
                false,
                MIRROR_AT_10,
                WantedCopy::Forget { discard: false },
                AtWant,
            ),
            (
                "forget",
                Some(root(1, false, Some(g.clone()))),
                false,
                WRITER_1,
                WantedCopy::Forget { discard: false },
                Transition(WriterToForget),
            ),
            (
                "forget mismatch",
                Some(root(1, false, Some(g.clone()))),
                false,
                ExpectedCopy::None,
                WantedCopy::Forget { discard: false },
                Refuse(Mismatch),
            ),
            (
                "destroy an unadopted seed root",
                Some(seed_root()),
                false,
                ExpectedCopy::Writer {
                    epoch: WriterEpoch::default(),
                },
                WantedCopy::Forget { discard: false },
                Transition(SeedToForget),
            ),
            (
                "destroy an unadopted seed root mismatch",
                Some(seed_root()),
                false,
                ExpectedCopy::None,
                WantedCopy::Forget { discard: false },
                Refuse(Mismatch),
            ),
            (
                "destroy the slot",
                Some(slot(Some(g.clone()), None)),
                false,
                MIRROR_AT_10,
                WantedCopy::Forget { discard: false },
                Transition(MirrorToForget),
            ),
            (
                "destroy an old copy a mirror rm names by its role",
                Some(old_copy(Some(g.clone()))),
                false,
                OLD_COPY_AT_10,
                WantedCopy::Forget { discard: true },
                Transition(MirrorToForget),
            ),
            (
                "keep an old copy a Forget doesn't discard",
                Some(old_copy(Some(g.clone()))),
                false,
                OLD_COPY_AT_10,
                WantedCopy::Forget { discard: false },
                Refuse(WrittenHere),
            ),
            (
                "keep an old copy a Forget doesn't discard mismatch",
                Some(old_copy(Some(g.clone()))),
                false,
                ExpectedCopy::None,
                WantedCopy::Forget { discard: false },
                Refuse(Mismatch),
            ),
            (
                "destroy an old copy that became the mirror",
                Some(slot(Some(g.clone()), None)),
                false,
                OLD_COPY_AT_10,
                WantedCopy::Forget { discard: false },
                Refuse(Mismatch),
            ),
            (
                "destroy an empty slot",
                Some(slot(None, None)),
                false,
                ExpectedCopy::None,
                WantedCopy::Forget { discard: false },
                Transition(MirrorToForget),
            ),
            (
                "destroy the slot mismatch",
                Some(slot(Some(g), None)),
                false,
                ExpectedCopy::None,
                WantedCopy::Forget { discard: false },
                Refuse(Mismatch),
            ),
            (
                "forget nothing",
                None,
                false,
                WRITER_1,
                WantedCopy::Forget { discard: false },
                AtWant,
            ),
        ];
        for (case, copy, start_running, expect, want, expected) in table {
            assert_eq!(
                plan(copy.as_ref(), *start_running, expect, want),
                *expected,
                "{case}"
            );
        }
    }

    #[test]
    fn a_mirror_expect_without_a_role_keeps_its_wire_shape() {
        let wire = serde_json::to_value(MIRROR_AT_10).unwrap();
        assert_eq!(wire.get("role"), None, "{wire}");
        assert_eq!(
            serde_json::from_value::<ExpectedCopy>(wire).unwrap(),
            MIRROR_AT_10
        );
        let named = serde_json::to_value(OLD_COPY_AT_10).unwrap();
        assert_eq!(named.get("role"), Some(&serde_json::json!("old_copy")));
    }

    #[test]
    fn a_slot_whose_machine_reports_no_role_keeps_none_on_the_wire() {
        let older = serde_json::json!({
            "kind": "slot", "slot": "7", "readonly": true, "newest": null,
        });
        let copy: VolumeCopy = serde_json::from_value(older).unwrap();
        assert_eq!(serde_json::to_value(&copy).unwrap().get("role"), None);
        let reported: VolumeCopy = serde_json::from_value(serde_json::json!({
            "kind": "slot", "slot": "7", "readonly": true, "newest": null, "role": "mirror",
        }))
        .unwrap();
        assert_eq!(
            serde_json::to_value(&reported).unwrap().get("role"),
            Some(&serde_json::json!("mirror"))
        );
    }

    #[test]
    fn a_mirror_expect_refuses_a_slot_created_again_at_the_same_snapshot() {
        let mut again = slot(Some(snapshot("f-1", 10)), None);
        if let VolumeCopy::Slot { slot, .. } = &mut again {
            *slot = SlotId::new(2);
        }
        for want in [
            writer(10, 2, true),
            mirror(true, "f-2"),
            WantedCopy::Forget { discard: false },
        ] {
            assert_eq!(
                plan(Some(&again), false, &MIRROR_AT_10, &want),
                CopyPlan::Refuse(CopyRefusal::Mismatch),
                "{want:?}"
            );
        }
    }

    #[test]
    fn a_mirror_want_continues_its_own_pull_after_the_slot_newest_moved() {
        let pull = |target: &str| Pull {
            target: target.parse().unwrap(),
            failure: None,
        };
        let restarted = slot(None, Some(pull("f-1")));
        let moved = slot(Some(snapshot("w-1-1", 9)), Some(pull("f-1")));
        for copy in [&restarted, &moved] {
            assert_eq!(
                plan(Some(copy), false, &MIRROR_AT_10, &mirror(true, "f-1")),
                CopyPlan::Transition(CopyTransition::MirrorToMirror),
                "{copy:?}"
            );
        }
        let mut again = restarted;
        if let VolumeCopy::Slot { slot, .. } = &mut again {
            *slot = SlotId::new(2);
        }
        let other = slot(None, Some(pull("f-2")));
        for copy in [&again, &other] {
            assert_eq!(
                plan(Some(copy), false, &MIRROR_AT_10, &mirror(true, "f-1")),
                CopyPlan::Refuse(CopyRefusal::Mismatch),
                "{copy:?}"
            );
        }
    }

    /// An older Cloud sends the same bare Forget for `volume sync --full`, which would
    /// copy again, as for `volume mirror rm`. Only `mirror rm` from a Cloud that knows
    /// `discard` destroys a slot that may hold writes no other Machine has.
    #[test]
    fn a_forget_from_an_older_cloud_keeps_a_slot_written_here() {
        let bare: WantedCopy = serde_json::from_str(r#"{"kind":"forget"}"#).unwrap();
        let discard: WantedCopy =
            serde_json::from_str(r#"{"kind":"forget","discard":true}"#).unwrap();
        let parked = old_copy(Some(snapshot("dep-1700000000", 10)));
        assert_eq!(
            plan(Some(&parked), false, &MIRROR_AT_10, &bare),
            CopyPlan::Refuse(CopyRefusal::WrittenHere)
        );
        assert_eq!(
            plan(Some(&parked), false, &MIRROR_AT_10, &discard),
            CopyPlan::Transition(CopyTransition::MirrorToForget)
        );
        let pulled = slot(Some(snapshot("w-1-0", 10)), None);
        assert_eq!(
            plan(Some(&pulled), false, &MIRROR_AT_10, &bare),
            CopyPlan::Transition(CopyTransition::MirrorToForget)
        );
    }

    /// A person confirmed deleting a copy written nowhere else is safe to lose. If the
    /// same slot is written here by the time the Forget lands, it is no longer that copy.
    #[test]
    fn a_confirmed_forget_keeps_a_slot_whose_written_here_changed() {
        let confirmed = |written: bool| -> ExpectedCopy {
            serde_json::from_value(serde_json::json!({
                "kind": "mirror", "newest": "10", "slot": SLOT, "written_here": written,
            }))
            .unwrap()
        };
        let discard: WantedCopy =
            serde_json::from_str(r#"{"kind":"forget","discard":true}"#).unwrap();
        let parked = old_copy(Some(snapshot("dep-1700000000", 10)));
        assert_eq!(
            plan(Some(&parked), false, &confirmed(false), &discard),
            CopyPlan::Refuse(CopyRefusal::Mismatch)
        );
        assert_eq!(
            plan(Some(&parked), false, &confirmed(true), &discard),
            CopyPlan::Transition(CopyTransition::MirrorToForget)
        );
        let pulled = slot(Some(snapshot("w-1-0", 10)), None);
        assert_eq!(
            plan(Some(&pulled), false, &confirmed(true), &discard),
            CopyPlan::Refuse(CopyRefusal::Mismatch)
        );
        assert_eq!(
            plan(Some(&pulled), false, &confirmed(false), &discard),
            CopyPlan::Transition(CopyTransition::MirrorToForget)
        );
    }

    #[test]
    fn a_root_from_an_older_daemon_reads_as_no_seed() {
        let old: VolumeCopy =
            serde_json::from_str(r#"{"kind":"root","readonly":false,"newest":null,"epoch":0}"#)
                .unwrap();
        assert_eq!(old, root(0, false, None));
        assert_eq!(
            plan(
                Some(&old),
                false,
                &ExpectedCopy::Writer {
                    epoch: WriterEpoch::default()
                },
                &WantedCopy::Forget { discard: false }
            ),
            CopyPlan::AtWant
        );
    }

    #[test]
    fn wire_bounds_hold_at_deserialize() {
        assert!(serde_json::from_str::<Drain>("30000").is_ok());
        assert_eq!(
            serde_json::from_str::<Drain>("30001")
                .unwrap_err()
                .to_string(),
            "a drain must be at most 30000 ms; this one is 30001"
        );
        assert_eq!(
            serde_json::from_str::<CreationKey>("\"\"")
                .unwrap_err()
                .to_string(),
            "a creation key must not be empty"
        );
        let long = format!("\"{}\"", "k".repeat(513));
        assert_eq!(
            serde_json::from_str::<CreationKey>(&long)
                .unwrap_err()
                .to_string(),
            "a creation key must be at most 512 bytes; this one is 513"
        );
        assert_eq!(
            serde_json::to_value(StopOptions::default()).unwrap(),
            serde_json::json!({})
        );
        assert_eq!(
            serde_json::to_value(WriterEpoch::default()).unwrap(),
            serde_json::json!(0)
        );
    }

    #[test]
    fn refusals_carry_the_reason_and_the_copy() {
        let refused = SetVolumeCopyRefused {
            reason: CopyRefusal::Busy,
            copy: Some(root(1, false, None)),
            floor: None,
            holder: None,
        };
        assert!(
            serde_json::to_value(&refused)
                .unwrap()
                .get("floor")
                .is_none()
        );
        let error = refused.clone().rpc_error("the Container still runs");
        assert_eq!(error.code, RpcErrorCode::Conflict);
        assert_eq!(error.evidence(), Some(refused));
        let capacity = SetVolumeCopyRefused {
            reason: CopyRefusal::NoCapacity,
            copy: None,
            floor: None,
            holder: None,
        }
        .rpc_error("no room");
        assert_eq!(capacity.code, RpcErrorCode::Unavailable);
    }

    #[test]
    fn a_stale_refusal_names_the_floor_and_conflicts() {
        let stale = SetVolumeCopyRefused {
            reason: CopyRefusal::Stale,
            copy: None,
            floor: Some(VolumeGen::new(7)),
            holder: None,
        };
        assert_eq!(
            serde_json::to_value(&stale).unwrap(),
            serde_json::json!({"reason": "stale", "copy": null, "floor": 7})
        );
        let error = stale.clone().rpc_error("a newer lane owns the Volume");
        assert_eq!(error.code, RpcErrorCode::Conflict);
        assert_eq!(error.evidence(), Some(stale));
    }

    #[test]
    fn a_request_without_gen_reads_as_zero_and_a_floor_want_parses() {
        let request: SetVolumeCopyRequest = serde_json::from_value(serde_json::json!({
            "name": "data",
            "expect": {"kind": "none"},
            "want": {"kind": "floor"},
        }))
        .unwrap();
        assert_eq!(request.r#gen, VolumeGen::new(0));
        assert_eq!(request.want, WantedCopy::Floor);
        let sent = SetVolumeCopyRequest {
            r#gen: VolumeGen::new(7),
            ..request
        };
        let wire = serde_json::to_value(&sent).unwrap();
        assert_eq!(wire.get("gen"), Some(&serde_json::json!(7)));
        assert_eq!(
            wire.get("want"),
            Some(&serde_json::json!({"kind": "floor"}))
        );
        assert_eq!(
            serde_json::from_value::<SetVolumeCopyRequest>(wire).unwrap(),
            sent
        );
    }

    #[test]
    fn creation_keys_keep_the_label_text_older_containers_carry() {
        let run = DeploymentLogId::parse("deploy-7").unwrap();
        let old = ContainerId::parse("a".repeat(64)).unwrap();
        let other = ContainerId::parse("b".repeat(64)).unwrap();
        let a = "a".repeat(64);
        let slot = CreationKey::for_slot(&run, "0f3a9c2e5b7d1a48", 3);
        let moved = CreationKey::for_move(&old, uuid::Uuid::from_u128(0x0123_4567_89ab_cdef));
        assert_eq!(slot.as_str(), "deploy-7:0f3a9c2e5b7d1a48:3");
        assert_eq!(
            moved.as_str(),
            format!("move:{a}:00000000000000000123456789abcdef")
        );
        for (key, under_run, by_move) in [
            (slot.as_str().to_owned(), true, false),
            ("deploy-7:0".to_owned(), true, false),
            ("deploy-70:0".to_owned(), false, false),
            ("deploy-7".to_owned(), false, false),
            (moved.as_str().to_owned(), false, true),
            (format!("move:{a}"), false, true),
            (format!("move:{a}0"), false, false),
            (format!("move:{}", "b".repeat(64)), false, false),
        ] {
            assert_eq!(CreationKey::made_under(&key, &run), under_run, "{key}");
            assert_eq!(CreationKey::made_by_move(&key, &old), by_move, "{key}");
        }
        assert!(!CreationKey::made_by_move(moved.as_str(), &other));
    }
}
