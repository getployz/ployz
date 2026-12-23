//! The Trash: every copy of a Volume this Machine deletes moves to `<pool>/ployz-trash/<id>`.
//! A root a person signed to delete (`ployz:trash-signed`), and any mirror, old or replaced
//! copy, waits there for 168 hourly sweeps, the hours the Server ran in 7 days. Any other
//! root waits until a person deletes or restores it.
//!
//! A delete ([`VolumeStorage::discard`]) is a rename, so it frees no space and never empties
//! the Trash to make room. A rename still writes a few blocks, which ZFS refuses on a Pool
//! with none left, though it lets a destroy through; so the Trash parent holds back
//! [`TRASH_SLACK`], which a rename that ran out of space gives up and the sweep takes back.
//! In order:
//!
//! 1. The trash marks go on the live copy, set locally: its Docker Volume name, its place,
//!    its own `canmount` (`ployz:trash-was`), and the sweep hour. Nothing on a live copy
//!    reads them, so a stop here leaves a working Volume. Nothing changes `canmount` before
//!    the rename, so a delete run again reads the value the first attempt read.
//! 2. The rename into the Trash. It unmounts a mounted copy, since the Trash parent mounts
//!    nowhere, and refuses one in use. Nothing touched the live copy's mounts before it.
//! 3. `canmount=off` on the entry, which the sweep sets on any entry missing it.
//! 4. The tombstone of each Copy step the entry carries ([`VolumeStorage::bury`]), only
//!    once the rename committed, so an attempt that stopped before it revokes no step.
//!
//! The sweep advances the Trash's hour counter by at most one per run, and only once an
//! hour of wall time passed since its last advance, so a Server that was off, or a clock
//! that jumped, adds at most one hour. It destroys an entry only when every mark reads, its
//! hour is 168 behind the counter and it doesn't wait for a person.
//!
//! A deleted root comes back in two calls. The first pins the entry (`ployz:trash-pin`),
//! which needs no other Server and restarts its 7 days. Once every Server showed it holds
//! no copy, the second makes it the Volume's root under the Pool lock: it checks this
//! Server holds no copy and no other pinned entry of the Volume, readies the entry inside
//! the Trash with `canmount=off`, renames it into place, then puts its `canmount` back and
//! takes the trash marks off. The root keeps the entry's ID until Docker's Create, so a
//! call stopped after the rename finishes when run again.
//!
//! Any entry, a root, a slot or a copy, can instead become the root of a new Volume a person
//! named with its birth ([`VolumeStorage::restore_trash_into`]). Under the Pool lock it marks
//! the data in the Trash only as restoring and renames it into place hidden, keeping the
//! entry's own origin, epoch and bound intact until the rename commits. After the rename it
//! sets the bound asked, releases mirror and backup holds and drops every old snapshot, makes
//! the root mountable, takes the trash marks off, and stamps the new origin and epoch 1 last.
//! A call run again after the rename finds the root by the entry's ID and finishes.

use std::fmt;

use axum::{Json, extract::State};
use chrono::DateTime;
use ployz_core::{
    EmptyTrashRequest, REPLACE_EMPTY_BYTES, Replace, RestoreTrashRequest, RpcError,
    TRASH_SWEEP_HOURS, TrashEmptied, TrashEntry, TrashFailure, TrashId, TrashList, TrashPlace,
    TrashRestore, TrashRestored, TrashRestoredInto, UnreadableTrash, VolumeIncarnation,
};
use ring::rand::{SecureRandom as _, SystemRandom};

use super::{
    Dataset, PluginError, Result, VolumeName, VolumeStorage,
    holders::{Unheld, copy_held_for_other_data, copy_unlisted},
    marks::{Mark, Write},
    origin::Origin,
    storage::{Commitment, Holds},
    transfer::Stop,
};
use crate::{
    dataset_layout::{DatasetLayout, Place, SlotAt},
    machine_pool::{MachinePool, ROOT_BACKED_POOL_NAME, Read},
    volume_copy::{RestoreTrashIntoPluginRequest, SignTrashRequest, TrashSwept},
};

const HOUR_SECONDS: i64 = 3600;

const UNLANDED_RESTORE_SECONDS: i64 = 24 * HOUR_SECONDS;

/// The `refreservation` the Trash parent keeps for a rename on a full Pool.
const TRASH_SLACK: &str = "1M";

/// The marks the move writes, which a restore takes off again.
const ENTRY_MARKS: [Mark; 5] = [
    Mark::TrashName,
    Mark::TrashPlace,
    Mark::TrashWas,
    Mark::TrashedHour,
    Mark::TrashedAt,
];

/// The `canmount` a copy set on itself before the move, `None` when it had the default.
/// The move keeps the copy's `readonly`, so a restore has nothing of it to put back.
#[derive(Clone, Debug, Eq, PartialEq)]
struct Was {
    canmount: Option<String>,
}

impl Was {
    async fn read(storage: &VolumeStorage, dataset: &str) -> Result<Self> {
        Ok(Self {
            canmount: storage.local_property(dataset, "canmount").await?,
        })
    }

    fn parse(value: &str) -> Option<Self> {
        let value = value.strip_prefix("canmount=")?;
        Some(Self {
            canmount: (value != "-").then(|| value.to_owned()),
        })
    }

    /// Puts the `canmount` back on `dataset`, a restored copy. It isn't inherited: its
    /// default is on.
    async fn put_back(&self, storage: &VolumeStorage, dataset: &str) -> Result<()> {
        let canmount = format!("canmount={}", self.canmount.as_deref().unwrap_or("on"));
        storage.zfs(&["set", &canmount, dataset]).await.map(drop)
    }
}

/// A restore's pin on a root entry: the entry's ID and the epoch it becomes the Volume's
/// data at.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Pin {
    id: TrashId,
    epoch: u32,
}

impl Pin {
    fn parse(value: &str) -> Option<Self> {
        let (id, epoch) = value.split_once(':')?;
        Some(Self {
            id: TrashId::parse(id).ok()?,
            epoch: epoch.parse().ok()?,
        })
    }
}

impl fmt::Display for Pin {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}:{}", self.id, self.epoch)
    }
}

impl fmt::Display for Was {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "canmount={}",
            self.canmount.as_deref().unwrap_or("-")
        )
    }
}

/// Whether a person signed for a delete. A Docker remove carries no signature, so its
/// entry starts unsigned and [`VolumeStorage::sign_trash`] adds one.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Consent {
    Signed,
    Unsigned,
}

/// One entry whose every mark reads.
struct Entry<'datasets> {
    id: TrashId,
    dataset: &'datasets Dataset,
    name: VolumeName,
    place: TrashPlace,
    was: Was,
    hour: u64,
    at: i64,
    pin: Option<Pin>,
    signed: bool,
}

impl Entry<'_> {
    /// The epoch a restore of this entry pinned it at; a pin naming another ID is stale.
    fn pinned(&self) -> Option<u32> {
        self.pin
            .filter(|pin| pin.id == self.id)
            .map(|pin| pin.epoch)
    }

    /// Whether only a person ends its stay: the Volume's own data, deleted with no person's
    /// signature.
    fn waits(&self) -> bool {
        self.place == TrashPlace::Root && !self.signed
    }

    /// Sweep hours left before the sweep may destroy it, at `hours`: never fewer than all of
    /// them for one that waits.
    fn left(&self, hours: u64) -> u64 {
        if self.waits() {
            return TRASH_SWEEP_HOURS;
        }
        (self.hour + TRASH_SWEEP_HOURS).saturating_sub(hours)
    }

    fn expires_at(&self, hours: u64, now: i64) -> i64 {
        now.saturating_add(i64::try_from(self.left(hours)).unwrap_or(i64::MAX) * HOUR_SECONDS)
    }
}

/// What the Trash holds when a create, grow or pull finds no room: the sentence a
/// capacity refusal ends with.
#[derive(Clone, Copy, Debug)]
pub(super) struct TrashHeld {
    bytes: u64,
    /// When the last entry no restore pinned expires, if any.
    until: Option<i64>,
    /// Whether a restore pinned any of it.
    restoring: bool,
    /// Whether any of it stays until a person deletes it.
    waits: bool,
}

impl fmt::Display for TrashHeld {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let until = self.until.map(|until| {
            DateTime::from_timestamp(until, 0)
                .map_or_else(|| until.to_string(), |at| at.format("%Y-%m-%d").to_string())
        });
        let when = match (self.waits, self.restoring, until) {
            (true, _, _) => ", kept until you delete it".to_owned(),
            (false, false, Some(until)) => format!(" until {until}"),
            (false, true, Some(until)) => format!(", kept while restoring or until {until}"),
            (false, _, None) => ", kept while restoring".to_owned(),
        };
        write!(
            formatter,
            "{} is in this Server's Trash{when}. Run `sudo ployz volume trash empty` on this Server to free it.",
            ployz_core::Bytes(self.bytes)
        )
    }
}

impl VolumeStorage {
    pub(super) fn now_seconds(&self) -> i64 {
        i64::try_from((self.now)().as_millis() / 1000).unwrap_or(i64::MAX)
    }

    /// `<pool>/ployz-trash`, made when `datasets` lack it.
    pub(super) async fn ensure_trash_parent(
        &self,
        pool: &str,
        datasets: &[Dataset],
    ) -> Result<String> {
        let parent = DatasetLayout::new(pool).trash_parent();
        if !datasets.iter().any(|dataset| dataset.name == parent) {
            self.zfs(&[
                "create",
                "-o",
                "mountpoint=none",
                "-o",
                "canmount=off",
                &parent,
            ])
            .await?;
            self.keep_slack(&parent).await;
        }
        Ok(parent)
    }

    /// Makes the Trash of a Pool created now, while it has room for the parent and its
    /// slack. A failure only leaves that to the first delete or sweep.
    pub(super) async fn trash_new_pool(&self, pool: &MachinePool) {
        if let Err(error) = self.ensure_trash_parent(pool.name(), &[]).await {
            tracing::warn!(%error, pool = pool.name(), "could not make the new Pool's Trash yet");
        }
    }

    /// Reserves [`TRASH_SLACK`] on the Trash parent when it holds none. A Pool too full for
    /// it keeps none until a later sweep finds room.
    async fn keep_slack(&self, parent: &str) {
        let slack = format!("refreservation={TRASH_SLACK}");
        match self.local_property(parent, "refreservation").await {
            Ok(Some(value)) if value == TRASH_SLACK => {}
            Ok(_) => {
                if let Err(error) = self.zfs(&["set", &slack, parent]).await {
                    tracing::debug!(%error, parent, "the Trash keeps no slack for now");
                }
            }
            Err(error) => tracing::debug!(%error, parent, "could not read the Trash's slack"),
        }
    }

    /// Renames `dataset` to `entry` under `parent`, giving up the parent's slack once if
    /// the Pool has no space left for the rename.
    async fn rename_into(&self, parent: &str, dataset: &str, entry: &str) -> Result<()> {
        match self.zfs(&["rename", dataset, entry]).await {
            Err(error) if error.to_string().contains("out of space") => {
                self.zfs(&["set", "refreservation=none", parent]).await?;
                self.zfs(&["rename", dataset, entry]).await.map(drop)
            }
            result => result.map(drop),
        }
    }

    /// The Trash's sweep hours; a parent no sweep advanced reads 0.
    async fn sweep_hours(&self, parent: &str) -> Result<u64> {
        let Some(hours) = self.marks(parent).local(Mark::TrashHours).await? else {
            return Ok(0);
        };
        hours.parse().map_err(|_| {
            PluginError::from(format!(
                "{parent} carries an unreadable {} {hours:?}",
                Mark::TrashHours
            ))
        })
    }

    /// Moves `dataset`, the copy of `name` at `place`, into the Trash; see the module doc.
    pub(super) async fn discard(
        &self,
        dataset: &str,
        place: TrashPlace,
        name: &VolumeName,
        consent: Consent,
    ) -> Result<TrashId> {
        let pool = dataset.split('/').next().unwrap_or(dataset);
        let parent = DatasetLayout::new(pool).trash_parent();
        if !self.exists(&parent).await? {
            self.ensure_trash_parent(pool, &[]).await?;
        }
        let hour = self.sweep_hours(&parent).await?;
        // A root whose restore stopped before `Was` came back still carries the `canmount`
        // it was first deleted with; reading it live would keep the restore's `off` for good.
        let was = match self.marks(dataset).local(Mark::TrashWas).await? {
            Some(was) => was,
            None => Was::read(self, dataset).await?.to_string(),
        };
        // A copy a restore made carries what that restore left; its new entry takes none.
        self.marks(dataset)
            .apply(&[
                Write::Inherit(Mark::TrashPin),
                Write::Inherit(Mark::TrashRestored),
                Write::Inherit(Mark::TrashRestoring),
                match consent {
                    Consent::Signed => Write::Set(Mark::TrashSigned, "on".to_owned()),
                    Consent::Unsigned => Write::Inherit(Mark::TrashSigned),
                },
                Write::Set(Mark::TrashName, name.to_string()),
                Write::Set(Mark::TrashPlace, place.as_str().to_owned()),
                Write::Set(Mark::TrashWas, was),
                Write::Set(Mark::TrashedHour, hour.to_string()),
                Write::Set(Mark::TrashedAt, self.now_seconds().to_string()),
            ])
            .await?;
        crate::faults::kill_inside(crate::faults::Point::Verb("Trash.Marked"));
        let mut bytes = [0; 16];
        SystemRandom::new()
            .fill(&mut bytes)
            .map_err(|_| "could not draw a Trash ID from the system's random source")?;
        let id = TrashId::from_bytes(bytes);
        let entry = DatasetLayout::new(pool).trash_entry(&id);
        self.rename_into(&parent, dataset, &entry).await?;
        crate::faults::kill_inside(crate::faults::Point::Verb("Trash.Renamed"));
        self.settle_entry(&entry).await?;
        self.bury(&entry, true).await?;
        Ok(id)
    }

    /// Leaves the tombstone of every Copy step an entry in the Trash carries. A move that
    /// stopped between its rename and its tombstone leaves the step unburied until the
    /// next sweep, so a seed reads this first: a step whose Volume is in the Trash was
    /// deleted.
    pub(super) async fn bury_trash(&self, pool: &MachinePool, datasets: &[Dataset]) -> Result<()> {
        let parent = DatasetLayout::of(pool).trash_parent();
        if datasets.iter().any(|dataset| dataset.name == parent) {
            self.bury(&parent, true).await?;
        }
        Ok(())
    }

    /// Keeps the entry from mounting anywhere: `canmount=off`, and an unmount should a
    /// mountpoint it set itself have mounted it again after the rename.
    async fn settle_entry(&self, entry: &str) -> Result<()> {
        if self.local_property(entry, "canmount").await?.as_deref() != Some("off") {
            self.zfs(&["set", "canmount=off", entry]).await?;
        }
        if self.property(entry, "mounted").await?.as_deref() == Some("yes") {
            self.zfs(&["unmount", entry]).await?;
        }
        Ok(())
    }

    /// Deletes `name`'s slot: into the Trash when its copy holds a point, outright when
    /// the slot holds no copy or only a receive that never completed one.
    pub(super) async fn discard_slot(&self, parent: &str, name: &VolumeName) -> Result<()> {
        let fs = format!("{parent}/fs");
        if !self.exists(&fs).await? {
            return self.destroy(parent, Holds::Nothing).await;
        }
        if self.newest_guid(&fs).await?.is_none() {
            return self.destroy(parent, Holds::Unreceived).await;
        }
        self.discard(parent, TrashPlace::Slot, name, Consent::Unsigned)
            .await
            .map(drop)
    }

    /// Takes the copy `fs` out of the slot `parent` so a full receive can start over in
    /// it, with its verified origin stamped on it first. The Pool must hold its bytes
    /// beside the slot's bound; otherwise the copy stays and this refuses with what the
    /// Trash holds. A copy that never completed a point goes outright.
    pub(super) async fn discard_copy(
        &self,
        parent: &str,
        fs: &str,
        name: &VolumeName,
        stop: Option<&Stop>,
    ) -> Result<()> {
        if self.newest_guid(fs).await?.is_none() {
            return self.destroy(fs, Holds::Unreceived).await;
        }
        let newest = self.newest_snapshot(fs).await?;
        let origin = self
            .origin_of(
                Some(parent),
                Some((fs, newest.as_ref().map(|newest| &newest.name))),
            )
            .await?;
        // A receive task waits for the Pool lock only until a departure stops it, since the
        // departure holds that lock while it stops receives.
        let _pool_guard = match stop {
            Some(stop) => tokio::select! {
                guard = self.pool.lock_mutation() => guard?,
                () = stop.cancelled() => {
                    return Err("stopped before the old copy moved to the Trash".into());
                }
            },
            None => self.pool.lock_mutation().await?,
        };
        let pool = self.one_pool().await?;
        let datasets = self.datasets(&pool).await?;
        // The copy's own bytes leave the managed count and join the Trash; its snapshots'
        // bytes were never managed and only change sides.
        let copy = datasets.iter().find(|dataset| dataset.name == fs);
        let mut commitment = Commitment::of(&pool, &datasets, 0)?;
        commitment.unmanaged_used_bytes = commitment
            .unmanaged_used_bytes
            .saturating_add(copy.map_or(0, |copy| copy.active_used_bytes));
        commitment.trash_bytes = commitment
            .trash_bytes
            .saturating_add(copy.map_or(0, |copy| copy.used_bytes));
        self.ensure_pool_capacity(&pool, &commitment).await?;
        if let Some(origin) = origin
            && self.local_origin(fs, Mark::Origin).await? != Some(origin)
        {
            self.set_verified(fs, Mark::Origin.name(), &origin.to_string())
                .await?;
        }
        self.discard(fs, TrashPlace::Copy, name, Consent::Unsigned)
            .await
            .map(drop)
    }

    /// Every entry under the Trash parent of `pool`, with its marks read.
    async fn entries<'datasets>(
        &self,
        pool: &MachinePool,
        datasets: &'datasets [Dataset],
    ) -> Result<Vec<std::result::Result<Entry<'datasets>, (TrashId, &'datasets Dataset, String)>>>
    {
        let layout = DatasetLayout::of(pool);
        let mut entries = Vec::new();
        for dataset in datasets {
            let Place::Trash(id) = layout.place(&dataset.name) else {
                continue;
            };
            if id.contains('/') {
                continue;
            }
            let Ok(id) = TrashId::parse(id) else {
                continue;
            };
            entries.push(
                self.entry(id, dataset)
                    .await?
                    .map_err(|why| (id, dataset, why)),
            );
        }
        Ok(entries)
    }

    /// The entry `dataset` with every mark read, or why one doesn't read.
    async fn entry<'datasets>(
        &self,
        id: TrashId,
        dataset: &'datasets Dataset,
    ) -> Result<std::result::Result<Entry<'datasets>, String>> {
        let marks = self.marks(&dataset.name);
        let mut values = Vec::new();
        for mark in ENTRY_MARKS {
            match marks.local(mark).await? {
                Some(value) => values.push(value),
                None => return Ok(Err(format!("it carries no {mark}"))),
            }
        }
        let [name, place, was, hour, at] = &values[..] else {
            unreachable!("one value per entry mark");
        };
        let pin = marks.local(Mark::TrashPin).await?;
        let signed = marks.local(Mark::TrashSigned).await?.as_deref() == Some("on");
        let unreadable = |mark: Mark, value: &str| format!("its {mark} {value:?} doesn't read");
        Ok((|| {
            Ok(Entry {
                pin: pin
                    .as_deref()
                    .map(|pin| Pin::parse(pin).ok_or_else(|| unreadable(Mark::TrashPin, pin)))
                    .transpose()?,
                signed,
                id,
                dataset,
                name: name
                    .parse()
                    .map_err(|_| unreadable(Mark::TrashName, name))?,
                place: place
                    .parse()
                    .map_err(|_| unreadable(Mark::TrashPlace, place))?,
                was: Was::parse(was).ok_or_else(|| unreadable(Mark::TrashWas, was))?,
                hour: hour
                    .parse()
                    .map_err(|_| unreadable(Mark::TrashedHour, hour))?,
                at: at.parse().map_err(|_| unreadable(Mark::TrashedAt, at))?,
            })
        })())
    }

    /// The origin of the data an entry holds: what a root or a copy carries, or what a
    /// slot's record and copy say.
    async fn entry_origin(&self, entry: &Entry<'_>) -> Result<Origin> {
        let dataset = &entry.dataset.name;
        match entry.place {
            TrashPlace::Root | TrashPlace::Copy => {
                let newest = self.newest_snapshot(dataset).await?;
                self.origin_of(
                    None,
                    Some((dataset, newest.as_ref().map(|newest| &newest.name))),
                )
                .await
            }
            TrashPlace::Slot => {
                let fs = format!("{dataset}/fs");
                let newest = self.newest_snapshot(&fs).await?;
                self.origin_of(
                    Some(dataset),
                    Some((&fs, newest.as_ref().map(|newest| &newest.name))),
                )
                .await
            }
        }
    }

    /// What the Trash holds, when it holds anything, for a capacity refusal to say.
    pub(super) async fn trash_held(&self, pool: &MachinePool) -> Option<TrashHeld> {
        let datasets = self.datasets(pool).await.ok()?;
        let parent = DatasetLayout::of(pool).trash_parent();
        let hours = self.sweep_hours(&parent).await.unwrap_or(0);
        let now = self.now_seconds();
        let mut held = TrashHeld {
            bytes: 0,
            until: None,
            restoring: false,
            waits: false,
        };
        for entry in self.entries(pool, &datasets).await.ok()? {
            match entry {
                Ok(entry) => {
                    held.bytes = held.bytes.saturating_add(entry.dataset.used_bytes);
                    held.waits |= entry.waits();
                    if entry.pin.is_some() {
                        held.restoring = true;
                    } else {
                        let until = entry.expires_at(hours, now);
                        held.until = Some(held.until.map_or(until, |held| held.max(until)));
                    }
                }
                Err((_, dataset, _)) => {
                    held.bytes = held.bytes.saturating_add(dataset.used_bytes);
                    held.until = Some(held.until.map_or(now, |held| held.max(now)));
                }
            }
        }
        (held.bytes > 0).then_some(held)
    }

    /// The Pool whose Trash List and Empty read: none on a Machine that never held one,
    /// and a refusal on one whose Pool isn't imported, whose Trash is unknown, not empty.
    async fn trash_pool(&self) -> Result<Option<MachinePool>> {
        match self.pool.one_usable().await? {
            None if self.pool.has_held_a_pool()? => Err(PluginError::HeldPoolNotImported),
            pool => Ok(pool),
        }
    }

    async fn list_trash(&self) -> Result<TrashList> {
        let _held = self.admit_mutation().await?;
        let _pool_guard = self.pool.lock_mutation().await?;
        let Some(pool) = self.trash_pool().await? else {
            return Ok(TrashList::default());
        };
        let datasets = self.datasets(&pool).await?;
        let parent = DatasetLayout::of(&pool).trash_parent();
        if !datasets.iter().any(|dataset| dataset.name == parent) {
            return Ok(TrashList::default());
        }
        let hours = self.sweep_hours(&parent).await?;
        let now = self.now_seconds();
        let mut list = TrashList::default();
        for entry in self.entries(&pool, &datasets).await? {
            match entry {
                Ok(entry) => list.entries.push(TrashEntry {
                    id: entry.id,
                    place: entry.place,
                    name: entry.name.wire(),
                    origin: self.entry_origin(&entry).await.ok().flatten(),
                    trashed_at: entry.at,
                    expires_at: entry.expires_at(hours, now),
                    used_bytes: entry.dataset.used_bytes,
                    bound_bytes: Self::entry_data(&datasets, &entry)
                        .map(|data| data.refquota)
                        .filter(|bound| *bound > 0),
                    restoring: entry.pin.is_some(),
                    waits: entry.waits(),
                }),
                Err((id, dataset, reason)) => list.unreadable.push(UnreadableTrash {
                    id,
                    used_bytes: dataset.used_bytes,
                    reason,
                }),
            }
        }
        list.entries
            .sort_by_key(|entry| std::cmp::Reverse(entry.trashed_at));
        Ok(list)
    }

    /// Pins a root entry, makes a pinned one the Volume's root, or puts a mirror or old copy
    /// back as an old copy; see the module doc and `ployz volume trash restore`.
    async fn restore_trash(
        &self,
        id: TrashId,
        promote: bool,
        replace: Option<Replace>,
    ) -> std::result::Result<TrashRestored, RpcError> {
        let _held = self.admit_mutation().await?;
        let _pool_guard = self.pool.lock_mutation().await?;
        // One listing gives the Pool it writes to and what a proof reads of it, so a root
        // comes back only in the Pool every proof here was answered from.
        let (pool, own) = self.pool.restoring().await?;
        let pool = pool.ok_or_else(|| PluginError::from("no usable existing Machine Pool"))?;
        let layout = DatasetLayout::of(&pool);
        let datasets = self.complete_datasets(&pool).await?;
        // A promote that renamed the entry left its ID on the root, so a call run again
        // finishes it there before it looks for the entry.
        if let Some(root) = self.restored_root(&layout, &datasets, id).await? {
            if self
                .marks(&root)
                .local(Mark::TrashRestoring)
                .await?
                .is_some()
            {
                return Err(RpcError::conflict(format!(
                    "Trash entry {id} is being restored into a new Volume on this Server; finish that restore instead."
                )));
            }
            let restored = self.finish_restore(&layout, &root, id).await?;
            if replace.is_some() {
                self.register_restored(&root).await?;
            }
            return Ok(restored);
        }
        let path = layout.trash_entry(&id);
        let Some(dataset) = datasets.iter().find(|dataset| dataset.name == path) else {
            return Err(RpcError::not_found(format!(
                "This Server's Trash holds no {id}, and no Volume on it came from that entry. Check `ployz volume ls`."
            )));
        };
        let entry = self.entry(id, dataset).await?.map_err(|why| {
            RpcError::conflict(format!("Trash entry {id} can't be restored: {why}"))
        })?;
        if entry.place == TrashPlace::Root {
            own_pool(own)?;
        }
        match (entry.place, promote) {
            (TrashPlace::Root, false) => self.pin(&layout, &entry).await,
            (TrashPlace::Root, true) => match replace {
                None => self.promote(&pool, &datasets, &entry, true).await,
                Some(replace) => self.replace(&pool, &datasets, &entry, replace).await,
            },
            (TrashPlace::Slot | TrashPlace::Copy, _) => {
                self.land(&pool, &datasets, dataset, &entry).await
            }
        }
    }

    async fn replace(
        &self,
        pool: &MachinePool,
        datasets: &[Dataset],
        entry: &Entry<'_>,
        replace: Replace,
    ) -> std::result::Result<TrashRestored, RpcError> {
        let name = &entry.name;
        let Some(current) = Self::dataset(datasets, pool, name)? else {
            let restored = self.promote(pool, datasets, entry, false).await?;
            self.register_restored(&DatasetLayout::of(pool).root(name))
                .await?;
            return Ok(restored);
        };
        let origin = self.entry_origin(entry).await?;
        if self.local_origin(&current.name, Mark::Origin).await? != origin {
            return Err(RpcError::conflict(format!(
                "Volume {name} on this Server holds other data than Trash entry {}, so it isn't replaced. Restore the entry once that Volume is gone.",
                entry.id
            )));
        }
        let running = self
            .mount_busy(&name.wire())
            .await
            .map_err(|unheld| match unheld {
                Unheld::Foreign => RpcError::conflict(copy_held_for_other_data(&name.wire())),
                Unheld::Unlisted(cause) => {
                    RpcError::unavailable(copy_unlisted(&name.wire(), &cause))
                }
            })?;
        if running {
            return Err(RpcError::conflict(format!(
                "A running container mounts Volume {name}. Stop its service, then run this again."
            )));
        }
        if replace == Replace::Empty && current.referenced_bytes > REPLACE_EMPTY_BYTES {
            return Err(RpcError::conflict(format!(
                "Volume {name} holds {} of its own, and Trash entry {} holds {} from before. Nothing changed. To keep the Trash entry's data, run this again with --even-with-data: the current data goes to this Server's Trash for 7 days.",
                ployz_core::Bytes(current.referenced_bytes),
                entry.id,
                ployz_core::Bytes(entry.dataset.referenced_bytes),
            )));
        }
        let within = format!("{}/", current.name);
        let without: Vec<Dataset> = datasets
            .iter()
            .filter(|dataset| dataset.name != current.name && !dataset.name.starts_with(&within))
            .cloned()
            .collect();
        self.admit_promote(pool, &without, entry).await?;
        let replaced = self
            .discard(&current.name, TrashPlace::Root, name, Consent::Signed)
            .await?;
        let kept = |mut error: RpcError| {
            error.message = format!(
                "{} The copy it was to replace is in this Server's Trash as {replaced}.",
                error.message
            );
            error
        };
        let datasets = self
            .complete_datasets(pool)
            .await
            .map_err(|error| kept(error.into()))?;
        let path = entry.dataset.name.clone();
        let dataset = datasets
            .iter()
            .find(|dataset| dataset.name == path)
            .ok_or_else(|| {
                kept(PluginError::from(format!("Trash entry {} went missing.", entry.id)).into())
            })?;
        let moved = Entry {
            dataset,
            name: entry.name.clone(),
            was: entry.was.clone(),
            ..*entry
        };
        let restored = self
            .promote(pool, &datasets, &moved, false)
            .await
            .map_err(kept)?;
        self.register_restored(&DatasetLayout::of(pool).root(name))
            .await?;
        Ok(TrashRestored {
            replaced: Some(replaced),
            ..restored
        })
    }

    /// The root carrying `id`'s restore, when a promote of it renamed it into place.
    async fn restored_root(
        &self,
        layout: &DatasetLayout<'_>,
        datasets: &[Dataset],
        id: TrashId,
    ) -> Result<Option<String>> {
        let parent = layout.root_parent();
        if !datasets.iter().any(|dataset| dataset.name == parent) {
            return Ok(None);
        }
        let output = self
            .zfs(&[
                "get",
                "-r",
                "-H",
                "-s",
                "local",
                "-o",
                "name,value",
                Mark::TrashRestored.name(),
                &parent,
            ])
            .await?;
        Ok(output.lines().find_map(|line| {
            let (name, value) = line.split_once('\t')?;
            (value == id.as_str()
                && matches!(layout.place(name), Place::Root(root) if !root.contains('/')))
            .then(|| name.to_owned())
        }))
    }

    /// Pins the root entry for its restore, or refreshes the pin it has: either way its 7
    /// days start again. The epoch it becomes the Volume's data at is the entry's next one,
    /// kept from an earlier pin.
    async fn pin(
        &self,
        layout: &DatasetLayout<'_>,
        entry: &Entry<'_>,
    ) -> std::result::Result<TrashRestored, RpcError> {
        let name = &entry.name;
        if entry.dataset.refquota == 0 {
            return Err(RpcError::conflict(format!(
                "Trash entry {} can't be restored: it carries no Volume bound",
                entry.id
            )));
        }
        let epoch = entry.pinned().unwrap_or(1);
        let hours = self.sweep_hours(&layout.trash_parent()).await?;
        let pin = Pin {
            id: entry.id,
            epoch,
        };
        // The clock first: a pin left on the old clock would let the next sweep destroy it.
        self.marks(&entry.dataset.name)
            .apply(&[
                Write::Set(Mark::TrashedHour, hours.to_string()),
                Write::Set(Mark::TrashPin, pin.to_string()),
            ])
            .await?;
        Ok(TrashRestored {
            id: entry.id,
            name: name.wire(),
            place: entry.place,
            state: TrashRestore::Pinned { epoch },
            replaced: None,
        })
    }

    async fn deleted_roots<'datasets>(
        &self,
        pool: &MachinePool,
        datasets: &'datasets [Dataset],
        name: &VolumeName,
        origin: Option<ployz_core::VolumeOrigin>,
    ) -> Result<Vec<Entry<'datasets>>> {
        let mut found = Vec::new();
        for entry in self.entries(pool, datasets).await?.into_iter().flatten() {
            if entry.place == TrashPlace::Root
                && entry.name == *name
                && (origin.is_none() || self.entry_origin(&entry).await? == origin)
            {
                found.push(entry);
            }
        }
        Ok(found)
    }

    /// The bytes the Trash holds in deleted roots of `name`, which a Create takes back
    /// into its bound rather than beside it.
    pub(super) async fn deleted_root_bytes(
        &self,
        pool: &MachinePool,
        datasets: &[Dataset],
        name: &VolumeName,
    ) -> Result<u64> {
        Ok(self
            .deleted_roots(pool, datasets, name, None)
            .await?
            .iter()
            .map(|entry| entry.dataset.used_bytes)
            .fold(0, u64::saturating_add))
    }

    pub(super) async fn take_back(
        &self,
        pool: &MachinePool,
        datasets: &[Dataset],
        name: &VolumeName,
        origin: ployz_core::VolumeOrigin,
        requested: u64,
    ) -> Result<bool> {
        let mut found = self
            .deleted_roots(pool, datasets, name, Some(origin))
            .await?;
        let entry = match found.len() {
            0 => return Ok(false),
            1 => found.remove(0),
            _ => {
                let ids: Vec<String> = found.iter().map(|entry| entry.id.to_string()).collect();
                return Err(format!(
                    "Volume {name}'s data waits in this Server's Trash as {}, so a Deploy doesn't start it empty. Restore the one to keep with `ployz volume trash restore ID`, then deploy again",
                    ids.join(" and ")
                )
                .into());
            }
        };
        let refused = |error: RpcError| PluginError::from(error.message);
        if entry.dataset.refquota < requested {
            let grown = Dataset {
                refquota: requested,
                ..entry.dataset.clone()
            };
            self.admit_restore(pool, datasets, &grown, false).await?;
            self.set_verified(&entry.dataset.name, "refquota", &requested.to_string())
                .await?;
        }
        let epoch = entry.pinned().unwrap_or(1);
        let entry = Entry {
            pin: Some(Pin {
                id: entry.id,
                epoch,
            }),
            ..entry
        };
        self.promote(pool, datasets, &entry, true)
            .await
            .map_err(refused)?;
        Ok(true)
    }

    /// Makes the pinned root entry the Volume's root; see the module doc.
    async fn promote(
        &self,
        pool: &MachinePool,
        datasets: &[Dataset],
        entry: &Entry<'_>,
        hidden: bool,
    ) -> std::result::Result<TrashRestored, RpcError> {
        let id = entry.id;
        let name = &entry.name;
        let path = &entry.dataset.name;
        let layout = DatasetLayout::of(pool);
        if entry.pinned().is_none() {
            return Err(RpcError::conflict(format!(
                "Trash entry {id} isn't being restored any more."
            )));
        }
        if Self::dataset(datasets, pool, name)?.is_some() {
            return Err(RpcError::conflict(format!(
                "Volume {name} already has a copy on this Server; delete it, then run this again."
            )));
        }
        self.admit_promote(pool, datasets, entry).await?;
        // A delete stopped before it settled the entry left it mountable.
        self.settle_entry(path).await?;
        let mut marks = vec![
            Write::Set(Mark::TrashRestored, id.to_string()),
            Write::Set(Mark::RestoredAt, self.now_seconds().to_string()),
            Write::Inherit(Mark::TrashRestoring),
            Write::Inherit(Mark::Seed),
        ];
        if hidden {
            marks.push(Write::Set(Mark::Restored, "on".to_owned()));
        } else {
            marks.push(Write::Inherit(Mark::Restored));
        }
        self.marks(path).apply(&marks).await?;
        self.zfs(&["inherit", "readonly", path]).await?;
        if !hidden {
            entry.was.put_back(self, path).await?;
        }
        self.ensure_root(datasets, &layout.root_parent()).await?;
        crate::faults::kill_inside(crate::faults::Point::Verb("Trash.Readied"));
        let root = layout.root(name);
        self.zfs(&["rename", path, &root]).await?;
        crate::faults::kill_inside(crate::faults::Point::Verb("Trash.Promoted"));
        self.finish_restore(&layout, &root, id).await
    }

    /// Refuses a promote of `entry` beside a slot of its Volume, another restore of it, a
    /// Container expecting other data, or a Pool without room for it.
    async fn admit_promote(
        &self,
        pool: &MachinePool,
        datasets: &[Dataset],
        entry: &Entry<'_>,
    ) -> std::result::Result<(), RpcError> {
        let name = &entry.name;
        if Self::slot(datasets, pool, name).is_some() {
            return Err(RpcError::conflict(format!(
                "Volume {name} already has a copy on this Server; delete it, then run this again."
            )));
        }
        if let Some(other) = self
            .pinned_entries(pool, datasets, name)
            .await?
            .into_iter()
            .find(|other| *other != entry.id)
        {
            return Err(RpcError::conflict(format!(
                "Volume {name} is also being restored on this Server from Trash entry {other}. Pick the one to keep. Delete the other with `sudo ployz volume trash empty ID`."
            )));
        }
        let origin = self.entry_origin(entry).await?;
        self.admit_holders(&name.wire(), origin)
            .await
            .map_err(|unheld| match unheld {
                Unheld::Foreign => RpcError::conflict(copy_held_for_other_data(&name.wire())),
                Unheld::Unlisted(cause) => {
                    RpcError::unavailable(copy_unlisted(&name.wire(), &cause))
                }
            })?;
        self.admit_restore(pool, datasets, entry.dataset, false)
            .await?;
        Ok(())
    }

    /// The last steps of a promote, which a call run again repeats; it answers that the
    /// restore committed.
    async fn finish_restore(
        &self,
        layout: &DatasetLayout<'_>,
        root: &str,
        id: TrashId,
    ) -> std::result::Result<TrashRestored, RpcError> {
        self.finish_promote(root).await?;
        let Place::Root(name) = layout.place(root) else {
            return Err(PluginError::from(format!("{root} is not a Volume root")).into());
        };
        let name: VolumeName = name
            .parse()
            .map_err(|_| PluginError::from(format!("{root} names no Volume")))?;
        Ok(TrashRestored {
            id,
            name: name.wire(),
            place: TrashPlace::Root,
            state: TrashRestore::Restored { epoch: 1 },
            replaced: None,
        })
    }

    /// Finishes a promote that renamed its entry into `root`: the `canmount` the copy had
    /// before its delete, while its mark still says what it was, then the trash marks and
    /// the pin off. Each step is safe to repeat.
    pub(super) async fn finish_promote(&self, root: &str) -> Result<()> {
        if let Some(was) = self.marks(root).local(Mark::TrashWas).await? {
            let was = Was::parse(&was).ok_or_else(|| {
                PluginError::from(format!(
                    "{root} carries an unreadable {} {was:?}",
                    Mark::TrashWas
                ))
            })?;
            was.put_back(self, root).await?;
            crate::faults::kill_inside(crate::faults::Point::Verb("Trash.WasBack"));
        }
        self.unmark(root).await
    }

    /// The IDs of `name`'s entries a restore pinned, whether or not their marks read. One
    /// whose name doesn't read may be `name`'s, so it refuses.
    pub(super) async fn pinned_entries(
        &self,
        pool: &MachinePool,
        datasets: &[Dataset],
        name: &VolumeName,
    ) -> Result<Vec<TrashId>> {
        let layout = DatasetLayout::of(pool);
        let mut pinned = Vec::new();
        for dataset in datasets {
            let Place::Trash(id) = layout.place(&dataset.name) else {
                continue;
            };
            let Ok(id) = TrashId::parse(id) else {
                continue;
            };
            // A proof's "not pinned" is an absence, so it comes only from a row ZFS printed.
            if self
                .listed_local(&dataset.name, Mark::TrashPin.name())
                .await?
                .is_none()
            {
                continue;
            }
            match self
                .listed_local(&dataset.name, Mark::TrashName.name())
                .await?
                .map(|held| held.parse::<VolumeName>())
            {
                Some(Ok(held)) if held == *name => pinned.push(id),
                Some(Ok(_)) => {}
                _ => {
                    return Err(PluginError::from(format!(
                        "Trash entry {id} is being restored, and its {} doesn't read",
                        Mark::TrashName
                    )));
                }
            }
        }
        Ok(pinned)
    }

    /// Refuses a restore the Pool can't hold beside what it holds: the entry's own bytes
    /// join the managed count, as `Commitment::of` reads a live copy, and its snapshots'
    /// bytes only leave the Trash. A copy whose slot a stopped restore already made adds
    /// no bound.
    async fn admit_restore(
        &self,
        pool: &MachinePool,
        datasets: &[Dataset],
        dataset: &Dataset,
        resumed: bool,
    ) -> Result<()> {
        let path = &dataset.name;
        let within = format!("{path}/");
        let active = datasets
            .iter()
            .filter(|held| held.name == *path || held.name.starts_with(&within))
            .map(|held| held.active_used_bytes)
            .fold(0u64, u64::saturating_add);
        let bound = if resumed { 0 } else { dataset.refquota };
        let mut commitment = Commitment::of(pool, datasets, bound)?;
        commitment.unmanaged_used_bytes = commitment.unmanaged_used_bytes.saturating_sub(active);
        commitment.trash_bytes = commitment.trash_bytes.saturating_sub(dataset.used_bytes);
        self.ensure_pool_capacity(pool, &commitment).await
    }

    /// Puts a mirror or old copy entry back as an old copy, as trash-1 restores it.
    async fn land(
        &self,
        pool: &MachinePool,
        datasets: &[Dataset],
        dataset: &Dataset,
        entry: &Entry<'_>,
    ) -> std::result::Result<TrashRestored, RpcError> {
        let id = entry.id;
        let layout = DatasetLayout::of(pool);
        let path = &dataset.name;
        let name = &entry.name;
        let slot = Self::slot(datasets, pool, name);
        // A restore of a copy that stopped before its rename left the slot parent it made,
        // which it takes up again.
        let resumed = match slot {
            Some(slot) if entry.place == TrashPlace::Copy => {
                self.restoring_into(datasets, slot, id).await?
            }
            _ => false,
        };
        if Self::dataset(datasets, pool, name)?.is_some() || (slot.is_some() && !resumed) {
            return Err(RpcError::conflict(format!(
                "Volume {name} already has a copy on this Server; delete it or restore this entry after it is gone"
            )));
        }
        if entry.place == TrashPlace::Slot
            && self.marks(path).local(Mark::CopyStep).await?.is_some()
        {
            return Err(RpcError::conflict(format!(
                "Trash entry {id} is a copy a restore was still making into {name}; approve that restore again instead"
            )));
        }
        let origin = self.entry_origin(entry).await?;
        self.admit_holders(&name.wire(), origin)
            .await
            .map_err(|unheld| match unheld {
                Unheld::Foreign => RpcError::conflict(copy_held_for_other_data(&name.wire())),
                Unheld::Unlisted(cause) => {
                    RpcError::unavailable(copy_unlisted(&name.wire(), &cause))
                }
            })?;
        self.admit_restore(pool, datasets, dataset, resumed).await?;
        self.ensure_mirror_root(pool, datasets).await?;
        if entry.place == TrashPlace::Slot {
            self.marks(path)
                .apply(&[
                    Write::Inherit(Mark::Pull),
                    Write::Inherit(Mark::MirrorHome),
                    Write::Inherit(Mark::MirrorRequest),
                    Write::Inherit(Mark::MirrorLag),
                ])
                .await?;
            self.zfs(&["set", "canmount=off", path]).await?;
            self.zfs(&["rename", path, &layout.slot_parent(name)])
                .await?;
            self.unmark(&layout.slot_parent(name)).await?;
            let slot_fs = layout.slot_fs(name);
            if self.exists(&slot_fs).await? {
                self.marks(&slot_fs)
                    .apply(&[
                        Write::Inherit(Mark::Restored),
                        Write::Inherit(Mark::TrashRestored),
                        Write::Inherit(Mark::TrashRestoring),
                    ])
                    .await?;
            }
        } else {
            let parent = layout.slot_parent(name);
            if !resumed {
                self.create_marked_slot(
                    &parent,
                    dataset.refquota,
                    &[(Mark::TrashRestoring, id.to_string())],
                )
                .await?;
            }
            crate::faults::kill_inside(crate::faults::Point::Verb("Trash.SlotMade"));
            entry.was.put_back(self, path).await?;
            self.zfs(&["rename", path, &layout.slot_fs(name)]).await?;
            let slot_fs = layout.slot_fs(name);
            self.unmark(&slot_fs).await?;
            self.marks(&slot_fs)
                .apply(&[
                    Write::Inherit(Mark::Restored),
                    Write::Inherit(Mark::TrashRestored),
                    Write::Inherit(Mark::TrashRestoring),
                ])
                .await?;
            self.marks(&parent)
                .apply(&[Write::Inherit(Mark::TrashRestoring)])
                .await?;
        }
        Ok(TrashRestored {
            id,
            name: name.wire(),
            place: entry.place,
            state: TrashRestore::Landed,
            replaced: None,
        })
    }

    /// Whether `slot` is the parent a restore of entry `id` made, with no copy under it yet.
    async fn restoring_into(
        &self,
        datasets: &[Dataset],
        slot: &Dataset,
        id: TrashId,
    ) -> Result<bool> {
        let within = format!("{}/", slot.name);
        if datasets.iter().any(|held| held.name.starts_with(&within)) {
            return Ok(false);
        }
        let mark = self.marks(&slot.name).local(Mark::TrashRestoring).await?;
        Ok(mark.as_deref() == Some(id.to_string().as_str()))
    }

    /// Takes the trash marks and any pin off a restored copy. `ployz:trash-was` goes after
    /// the `canmount` it records is back.
    async fn unmark(&self, dataset: &str) -> Result<()> {
        self.marks(dataset)
            .apply(&ENTRY_MARKS.map(Write::Inherit))
            .await?;
        self.marks(dataset)
            .apply(&[
                Write::Inherit(Mark::TrashPin),
                Write::Inherit(Mark::TrashSigned),
            ])
            .await
    }

    /// The dataset holding an entry's data: the entry itself for a root or a copy, the
    /// slot's `fs` for a slot, `None` for a slot that holds none.
    fn entry_data<'datasets>(
        datasets: &'datasets [Dataset],
        entry: &Entry<'_>,
    ) -> Option<&'datasets Dataset> {
        let data = match entry.place {
            TrashPlace::Root | TrashPlace::Copy => entry.dataset.name.clone(),
            TrashPlace::Slot => format!("{}/fs", entry.dataset.name),
        };
        datasets.iter().find(|dataset| dataset.name == data)
    }

    /// Makes entry `request.id` the root of `request.into`; see the module doc.
    async fn restore_trash_into(
        &self,
        request: &RestoreTrashIntoPluginRequest,
    ) -> std::result::Result<TrashRestoredInto, RpcError> {
        let RestoreTrashIntoPluginRequest {
            id,
            into: ref wire,
            origin,
            bound,
        } = *request;
        let into = VolumeName::try_from(wire)?;
        let bound = bound.get();
        let _held = self.admit_mutation().await?;
        let _pool_guard = self.pool.lock_mutation().await?;
        let (pool, own) = self.pool.restoring().await?;
        let pool = pool.ok_or_else(|| PluginError::from("no usable existing Machine Pool"))?;
        own_pool(own)?;
        let layout = DatasetLayout::of(&pool);
        let datasets = self.complete_datasets(&pool).await?;
        let restored = TrashRestoredInto {
            id,
            into: wire.clone(),
            origin,
        };
        let taken = || {
            RpcError::conflict(format!(
                "Volume {into} already has a copy on this Server, so Trash entry {id} wasn't restored into it."
            ))
        };
        // A call that renamed the entry left its ID on the root, so a call run again finishes
        // it there.
        if let Some(root) = self.restored_root(&layout, &datasets, id).await? {
            let finishing = self
                .marks(&root)
                .local(Mark::TrashRestoring)
                .await?
                .as_deref()
                == Some(id.as_str());
            if root != layout.root(&into)
                || (!finishing && self.local_origin(&root, Mark::Origin).await? != Some(origin))
            {
                return Err(RpcError::conflict(format!(
                    "Trash entry {id} was already restored into another Volume on this Server."
                )));
            }
            let slot_parent = layout.trash_entry(&id);
            let slot_prefix = format!("{slot_parent}/");
            let cleanup_slot_parent = datasets.iter().any(|dataset| dataset.name == slot_parent)
                && !datasets
                    .iter()
                    .any(|dataset| dataset.name.starts_with(&slot_prefix));
            if !finishing {
                if cleanup_slot_parent
                    && let Err(error) = self.destroy(&slot_parent, Holds::Nothing).await
                {
                    tracing::warn!(%error, slot = %slot_parent, "the restored slot's empty parent stays in the Trash until the sweep");
                }
                return Ok(restored);
            }
            if let Some(current) = datasets.iter().find(|dataset| dataset.name == root) {
                if bound < current.referenced_bytes {
                    return Err(RpcError::conflict(format!(
                        "Trash entry {id} holds {}, more than the {} bound asked for {into}.",
                        ployz_core::Bytes(current.referenced_bytes),
                        ployz_core::Bytes(bound),
                    )));
                }
                if bound > current.refquota {
                    self.ensure_commitment(&pool, &datasets, bound - current.refquota)
                        .await?;
                }
            }
            self.finish_restore_into(&layout, &root, id, origin, bound, cleanup_slot_parent)
                .await?;
            return Ok(restored);
        }
        let path = layout.trash_entry(&id);
        let listed = datasets.iter().find(|dataset| dataset.name == path);
        if let Some(existing) = Self::dataset(&datasets, &pool, &into)? {
            // Docker's Create took up a root an earlier call made: the entry is gone and the
            // root carries the origin asked.
            if listed.is_none()
                && self.local_origin(&existing.name, Mark::Origin).await? == Some(origin)
            {
                return Ok(restored);
            }
            return Err(taken());
        }
        if Self::slot(&datasets, &pool, &into).is_some() {
            return Err(taken());
        }
        let Some(dataset) = listed else {
            return Err(RpcError::not_found(format!(
                "This Server's Trash holds no {id}. Check `ployz volume trash ls` on it."
            )));
        };
        let entry = self.entry(id, dataset).await?.map_err(|why| {
            RpcError::conflict(format!("Trash entry {id} can't be restored: {why}"))
        })?;
        if entry.pinned().is_some() {
            return Err(RpcError::conflict(format!(
                "Trash entry {id} is already being restored in place on this Server."
            )));
        }
        if entry.place == TrashPlace::Slot
            && self
                .marks(&dataset.name)
                .local(Mark::CopyStep)
                .await?
                .is_some()
        {
            return Err(RpcError::conflict(format!(
                "Trash entry {id} is a copy a restore was still making into {}; approve that restore again instead.",
                entry.name
            )));
        }
        let Some(source) = Self::entry_data(&datasets, &entry) else {
            return Err(RpcError::conflict(format!(
                "Trash entry {id} is a mirror slot that holds no copy, so there is nothing to restore."
            )));
        };
        if bound < source.referenced_bytes {
            return Err(RpcError::conflict(format!(
                "Trash entry {id} holds {}, more than the {} bound asked for {into}.",
                ployz_core::Bytes(source.referenced_bytes),
                ployz_core::Bytes(bound),
            )));
        }
        self.admit_holders(wire, Some(origin))
            .await
            .map_err(|unheld| match unheld {
                Unheld::Foreign => RpcError::conflict(copy_held_for_other_data(wire)),
                Unheld::Unlisted(cause) => RpcError::unavailable(copy_unlisted(wire, &cause)),
            })?;
        let bounded = Dataset {
            refquota: bound,
            ..source.clone()
        };
        self.admit_restore(&pool, &datasets, &bounded, false)
            .await?;
        let path = &source.name;
        // Keep the Trash entry's own origin, epoch, bound and mountpoint intact until the
        // rename commits, so a failure before it leaves the entry unchanged for any other
        // restore or take_back.
        self.ensure_root(&datasets, &layout.root_parent()).await?;
        self.settle_entry(path).await?;
        self.marks(path)
            .apply(&[
                Write::Set(Mark::Restored, "on".to_owned()),
                Write::Set(Mark::TrashRestored, id.to_string()),
                Write::Set(Mark::TrashRestoring, id.to_string()),
            ])
            .await?;
        crate::faults::kill_inside(crate::faults::Point::Verb("Trash.IntoReadied"));
        let root = layout.root(&into);
        if let Err(error) = self.zfs(&["rename", path, &root]).await {
            let _ = self
                .marks(path)
                .apply(&[
                    Write::Inherit(Mark::Restored),
                    Write::Inherit(Mark::TrashRestored),
                    Write::Inherit(Mark::TrashRestoring),
                ])
                .await;
            return Err(error.into());
        }
        crate::faults::kill_inside(crate::faults::Point::Verb("Trash.IntoRenamed"));
        self.finish_restore_into(
            &layout,
            &root,
            id,
            origin,
            bound,
            entry.place == TrashPlace::Slot,
        )
        .await?;
        Ok(restored)
    }

    /// The last steps of a restore into a new Volume, which a call run again repeats: remove
    /// any empty slot parent left in Trash, set the bound, make the root writable and
    /// mountable, drop every old snapshot after releasing mirror and backup holds, take the
    /// trash marks off, and stamp the new origin and epoch 1 last so Docker's Create cannot
    /// register a half-finished root. `ployz:restored` and the entry's ID stay until Create
    /// registers the root.
    async fn finish_restore_into(
        &self,
        layout: &DatasetLayout<'_>,
        root: &str,
        id: TrashId,
        origin: ployz_core::VolumeOrigin,
        bound: u64,
        cleanup_slot_parent: bool,
    ) -> Result<()> {
        if cleanup_slot_parent {
            let slot_parent = layout.trash_entry(&id);
            if let Err(error) = self.destroy(&slot_parent, Holds::Nothing).await {
                tracing::warn!(%error, slot = %slot_parent, "the restored slot's empty parent stays in the Trash until the sweep");
            }
        }
        self.set_verified(root, "refquota", &bound.to_string())
            .await?;
        self.zfs(&["set", "readonly=off", root]).await?;
        // A slot's copy or a refreshed copy mounted where its slot put it; the root mounts
        // where every root does.
        self.zfs(&["inherit", "mountpoint", root]).await?;
        self.release_ployz_holds(root).await?;
        for snapshot in self.snapshot_names(root).await? {
            self.zfs(&["destroy", &snapshot]).await?;
        }
        if self.local_property(root, "canmount").await?.as_deref() != Some("on") {
            self.zfs(&["set", "canmount=on", root]).await?;
        }
        self.unmark(root).await?;
        // Clear old provenance marks before stamping the new origin, and clear
        // `TrashRestoring` last so Docker's Create cannot register a root until every
        // earlier ZFS mark write has committed.
        self.marks(root)
            .apply(&[
                Write::Inherit(Mark::Seed),
                Write::Inherit(Mark::CopyStep),
                Write::Inherit(Mark::TrashPin),
                Write::Set(Mark::Origin, origin.to_string()),
                Write::Set(Mark::Restored, "on".to_owned()),
                Write::Set(Mark::TrashRestored, id.to_string()),
                Write::Inherit(Mark::TrashRestoring),
            ])
            .await
    }

    /// Destroys the entries `ids` names. Emptying the whole Trash (`bulk`) keeps any a
    /// restore pinned, read again here under the lock; named, they go.
    async fn empty_trash(&self, ids: &[TrashId], bulk: bool) -> Result<TrashEmptied> {
        let _held = self.admit_mutation().await?;
        let _pool_guard = self.pool.lock_mutation().await?;
        let mut emptied = TrashEmptied::default();
        let Some(pool) = self.trash_pool().await? else {
            emptied.missing = ids.to_vec();
            return Ok(emptied);
        };
        let datasets = self.datasets(&pool).await?;
        for &id in ids {
            let path = DatasetLayout::of(&pool).trash_entry(&id);
            let Some(dataset) = datasets.iter().find(|dataset| dataset.name == path) else {
                emptied.missing.push(id);
                continue;
            };
            if bulk && self.marks(&path).local(Mark::TrashPin).await?.is_some() {
                emptied.restoring.push(id);
                continue;
            }
            let destroyed = match self.entry(id, dataset).await? {
                Ok(_) => self.destroy(&path, Holds::Expired).await,
                Err(why) => Err(PluginError::from(format!(
                    "its marks don't read, so Ployz keeps it: {why}"
                ))),
            };
            match destroyed {
                Ok(()) => emptied.emptied.push(id),
                Err(error) => emptied.failed.push(TrashFailure {
                    id,
                    reason: error.to_string(),
                }),
            }
        }
        self.release_soon();
        Ok(emptied)
    }

    /// Records that a person signed for deleting the copy `deleted` was, so the root entry
    /// holding it goes after its 7 days. `None` when no entry holds that copy, or a restore
    /// brought it back since the person signed.
    async fn sign_trash(&self, request: &SignTrashRequest) -> Result<Option<TrashId>> {
        let _held = self.admit_mutation().await?;
        let _pool_guard = self.pool.lock_mutation().await?;
        let Some(pool) = self.trash_pool().await? else {
            return Ok(None);
        };
        let layout = DatasetLayout::of(&pool);
        for dataset in self.datasets(&pool).await? {
            let Place::Trash(id) = layout.place(&dataset.name) else {
                continue;
            };
            let Ok(id) = TrashId::parse(id) else {
                continue;
            };
            if self.incarnation(&dataset.name).await? == request.deleted {
                let restored = self.marks(&dataset.name).local(Mark::RestoredAt).await?;
                if let (Some(signed), Some(restored)) = (request.signed_at, restored)
                    && restored
                        .parse::<u64>()
                        .is_ok_and(|restored| signed <= restored)
                {
                    return Ok(None);
                }
                self.marks(&dataset.name)
                    .apply(&[Write::Set(Mark::TrashSigned, "on".to_owned())])
                    .await?;
                return Ok(Some(id));
            }
        }
        Ok(None)
    }

    /// One hourly sweep; see the module doc.
    async fn sweep_trash(&self) -> Result<TrashSwept> {
        let _held = self.admit_mutation().await?;
        let _pool_guard = self.pool.lock_mutation().await?;
        let Some(pool) = self.pool.one_usable().await? else {
            return Ok(TrashSwept::default());
        };
        let datasets = self.datasets(&pool).await?;
        let parent = self.ensure_trash_parent(pool.name(), &datasets).await?;
        self.keep_slack(&parent).await;
        let mut hours = self.sweep_hours(&parent).await?;
        let layout = DatasetLayout::of(&pool);
        let holds_entries = datasets.iter().any(
            |dataset| matches!(layout.place(&dataset.name), Place::Trash(id) if !id.contains('/')),
        );
        // Skip hour tracking when Trash is empty; a later delete gains at most one sweep hour,
        // same as deleting right before a sweep.
        let now = self.now_seconds();
        let last = if holds_entries {
            self.marks(&parent).local(Mark::TrashLast).await?
        } else {
            None
        };
        let last = last.and_then(|last| last.parse::<i64>().ok());
        let advanced = last.is_some_and(|last| now.saturating_sub(last) >= HOUR_SECONDS);
        // An advance counts the hour after `last`, so a sweep that runs late loses no hour.
        // A gap of two hours or more, or a clock behind `last`, starts again from now: the
        // hours never run ahead of the wall time the sweep saw pass.
        let counted = match last {
            Some(last) if advanced && now.saturating_sub(last) < 2 * HOUR_SECONDS => {
                Some(last + HOUR_SECONDS)
            }
            Some(last) if !advanced && now >= last => None,
            _ => Some(now),
        };
        if let Some(counted) = counted.filter(|_| holds_entries) {
            // The time goes first: a stop between the two writes loses an hour rather than
            // adding one.
            self.marks(&parent)
                .apply(&[Write::Set(Mark::TrashLast, counted.to_string())])
                .await?;
        }
        if advanced {
            hours += 1;
            self.marks(&parent)
                .apply(&[Write::Set(Mark::TrashHours, hours.to_string())])
                .await?;
        }
        let mut swept = TrashSwept {
            hours,
            advanced,
            ..TrashSwept::default()
        };
        for entry in self.entries(&pool, &datasets).await? {
            let (id, dataset, expired) = match &entry {
                Ok(entry) => (entry.id, entry.dataset, entry.left(hours) == 0),
                Err((id, dataset, _)) => (*id, *dataset, false),
            };
            let result = async {
                self.settle_entry(&dataset.name).await?;
                // A move that stopped before its tombstone leaves it here.
                self.bury(&dataset.name, true).await?;
                if expired {
                    self.destroy(&dataset.name, Holds::Expired).await?;
                }
                Ok::<_, PluginError>(())
            }
            .await;
            match result {
                Ok(()) if expired => swept.destroyed.push(id),
                Ok(()) => {}
                Err(error) => swept.failed.push(TrashFailure {
                    id,
                    reason: error.to_string(),
                }),
            }
        }
        self.reap_unlanded_restores(&pool, &datasets).await;
        if Self::may_release(&pool, &datasets) {
            self.release_soon();
        }
        Ok(swept)
    }

    fn release_soon(&self) {
        let storage = self.clone();
        tokio::spawn(async move {
            let Ok(_held) = storage.admit_mutation().await else {
                return;
            };
            let Ok(_pool_guard) = storage.pool.lock_mutation().await else {
                return;
            };
            if let Ok(Some(pool)) = storage.pool.one_usable().await {
                storage.release_when_empty(&pool).await;
            }
        });
    }

    fn may_release(pool: &MachinePool, datasets: &[Dataset]) -> bool {
        if pool.name() != ROOT_BACKED_POOL_NAME {
            return false;
        }
        let layout = DatasetLayout::of(pool);
        let empty = [
            pool.name().to_owned(),
            layout.root_parent(),
            layout.mirror_root(),
            layout.trash_parent(),
        ];
        datasets.iter().all(|dataset| {
            empty.contains(&dataset.name) || matches!(layout.place(&dataset.name), Place::Trash(_))
        })
    }

    pub(super) async fn release_when_empty(&self, pool: &MachinePool) {
        if pool.name() != ROOT_BACKED_POOL_NAME {
            return;
        }
        let datasets = match self.complete_datasets(pool).await {
            Ok(datasets) => datasets,
            Err(error) => {
                tracing::debug!(%error, "could not read whether the Machine Pool is empty");
                return;
            }
        };
        let layout = DatasetLayout::of(pool);
        let empty = [
            pool.name().to_owned(),
            layout.root_parent(),
            layout.mirror_root(),
            layout.trash_parent(),
        ];
        if datasets
            .iter()
            .any(|dataset| !empty.contains(&dataset.name))
        {
            return;
        }
        let Ok(gate) = self.creation_gate() else {
            return;
        };
        match self.pool.release(gate).await {
            Ok(()) => tracing::info!("released the empty Machine Pool and its backing file"),
            Err(error) => {
                tracing::warn!(%error, "could not release the empty Machine Pool; it tries again next hour");
            }
        }
    }

    async fn reap_unlanded_restores(&self, pool: &MachinePool, datasets: &[Dataset]) {
        let layout = DatasetLayout::of(pool);
        let now = self.now_seconds();
        for dataset in datasets {
            let Place::Slot {
                name,
                at: SlotAt::Parent,
            } = layout.place(&dataset.name)
            else {
                continue;
            };
            let reaped = async {
                let name = name.parse::<VolumeName>()?;
                if Self::dataset(datasets, pool, &name)?.is_some()
                    || self.receives.status(&name).busy()
                    || self
                        .marks(&dataset.name)
                        .local(Mark::CopyStep)
                        .await?
                        .is_none()
                {
                    return Ok(false);
                }
                let made = self
                    .zfs(&["get", "-Hp", "-o", "value", "creation", &dataset.name])
                    .await?;
                let made = made.trim_end_matches('\n');
                let made = made.parse::<i64>().map_err(|error| {
                    PluginError::from(format!(
                        "{} has an unreadable creation {made:?}: {error}",
                        dataset.name
                    ))
                })?;
                if now.saturating_sub(made) < UNLANDED_RESTORE_SECONDS {
                    return Ok(false);
                }
                self.discard_slot(&dataset.name, &name).await?;
                self.receives.forget(&name);
                Ok::<_, PluginError>(true)
            }
            .await;
            match reaped {
                Ok(true) => {
                    tracing::info!(slot = %dataset.name, "the Trash sweep deleted a restore that never landed");
                }
                Ok(false) => {}
                Err(error) => {
                    tracing::warn!(slot = %dataset.name, %error, "the Trash sweep could not delete a restore that never landed; it tries again next hour");
                }
            }
        }
    }
}

pub(super) async fn list(
    State(storage): State<VolumeStorage>,
) -> Json<std::result::Result<TrashList, RpcError>> {
    Json(storage.list_trash().await.map_err(RpcError::from))
}

pub(super) async fn restore(
    State(storage): State<VolumeStorage>,
    Json(request): Json<RestoreTrashRequest>,
) -> Json<std::result::Result<TrashRestored, RpcError>> {
    Json(
        storage
            .restore_trash(request.id, request.promote, request.replace)
            .await,
    )
}

pub(super) async fn restore_into(
    State(storage): State<VolumeStorage>,
    Json(request): Json<RestoreTrashIntoPluginRequest>,
) -> Json<std::result::Result<TrashRestoredInto, RpcError>> {
    Json(storage.restore_trash_into(&request).await)
}

pub(super) async fn empty(
    State(storage): State<VolumeStorage>,
    Json(request): Json<EmptyTrashRequest>,
) -> Json<std::result::Result<TrashEmptied, RpcError>> {
    Json(
        storage
            .empty_trash(&request.ids, request.bulk)
            .await
            .map_err(RpcError::from),
    )
}

pub(super) async fn sign(
    State(storage): State<VolumeStorage>,
    Json(request): Json<SignTrashRequest>,
) -> Json<std::result::Result<Option<TrashId>, RpcError>> {
    Json(storage.sign_trash(&request).await.map_err(RpcError::from))
}

pub(super) async fn sweep(
    State(storage): State<VolumeStorage>,
) -> Json<std::result::Result<TrashSwept, RpcError>> {
    Json(storage.sweep_trash().await.map_err(RpcError::from))
}

/// Refuses unless the Pool a restore writes to is the one a proof reads, `ONLINE` and the
/// only one attached: the proof a restore relies on is answered from that Pool, so a root
/// comes back only there.
fn own_pool(own: Read) -> std::result::Result<(), RpcError> {
    match own {
        Read::Pool { .. } => Ok(()),
        Read::Unheld => Err(RpcError::conflict(
            "This Server records no Pool as its own, so it won't restore from its Trash."
                .to_owned(),
        )),
        Read::Unproven(why) => Err(RpcError::conflict(format!(
            "This Server won't restore from its Trash, since {why}."
        ))),
    }
}
