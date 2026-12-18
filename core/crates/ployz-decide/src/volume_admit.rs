//! The ledger keeps every non-preview Volume birth this Machine held and how it ended, so
//! no data reaches a birth once it ended here. Each check reads the ledger entry under the
//! birth's lock, and the caller writes the entry it returns before the ZFS effect.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Tag {
    /// A Volume's first data, made by its first Create.
    New,
    /// Data that only a Restore lands.
    Restored,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Entry<S> {
    /// A root holds it: Ready.
    Ready,
    /// The admitted Restore step `S` fills its slot.
    Restoring(S),
    /// The step failed; the slot is kept with its reason.
    Failed(S),
    Ended(End),
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum End {
    Cancelled,
    Trashed,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Create {
    /// A first Create: record Ready, then make the root.
    Make,
    Exists,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Refused {
    Ended,
    /// A restored birth gets data only from a Restore.
    Restored,
    /// A Restore never writes into a Volume that holds data.
    Exists,
    /// The birth is restoring or failed, not Ready.
    NotReady,
    /// Another step fills it, or the step names another point.
    OtherStep,
}

/// The local data proven before creating a Volume, adopting it or starting its first Writer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InitialRoot {
    Missing,
    Unstamped,
    Matching,
}

/// Which Server a birth lets begin its first Writer, and from what local data.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FirstWriter {
    /// Fresh data may begin on this Server, from no root or its own.
    Fresh(ployz_core::MachineId),
    /// A Restore lands the data on this Server, which begins only from that copy.
    Restored(ployz_core::MachineId),
    /// This Server's data from before births becomes the Volume's.
    Adopts(ployz_core::MachineId),
    /// No Server begins a Writer.
    Nowhere,
}

impl FirstWriter {
    #[must_use]
    pub const fn of(birth: &ployz_core::VolumeBirth) -> Self {
        match (birth.first_on, birth.adopts) {
            (Some(id), None) if birth.restored => Self::Restored(id),
            (Some(id), None) => Self::Fresh(id),
            (None, Some(id)) => Self::Adopts(id),
            _ => Self::Nowhere,
        }
    }
}

/// Whether this Server may begin the first Writer of a birth that grants `grant`, from the
/// local data `root`. A fresh birth names where data may begin, a restored one where its
/// copy lands, and an adoption where it already exists.
#[must_use]
pub fn first_writer(
    grant: FirstWriter,
    here: ployz_core::MachineId,
    root: InitialRoot,
    forgotten: bool,
) -> bool {
    !forgotten
        && match grant {
            FirstWriter::Fresh(id) => id == here && root != InitialRoot::Unstamped,
            FirstWriter::Restored(id) => id == here && root == InitialRoot::Matching,
            FirstWriter::Adopts(id) => id == here && root != InitialRoot::Missing,
            FirstWriter::Nowhere => false,
        }
}

/// Whether a Create may make the root of a birth tagged `tag`.
///
/// # Errors
/// [`Refused::Ended`] once the ledger says it ended, [`Refused::Restored`] for a birth only
/// a Restore fills, [`Refused::NotReady`] while a Restore fills it.
pub const fn create<S>(entry: Option<&Entry<S>>, tag: Tag) -> Result<Create, Refused> {
    match (entry, tag) {
        (None, Tag::New) => Ok(Create::Make),
        (None, Tag::Restored) => Err(Refused::Restored),
        (Some(Entry::Ready), _) => Ok(Create::Exists),
        (Some(Entry::Restoring(_) | Entry::Failed(_)), _) => Err(Refused::NotReady),
        (Some(Entry::Ended(_)), _) => Err(Refused::Ended),
    }
}

/// Whether step `step` may fill a new slot for a birth tagged `tag`. On `Ok`, record
/// `Restoring(step)` before the slot is made; a resend of the same step is admitted again.
///
/// # Errors
/// Why nothing may arrive into the birth.
pub fn admit_restore<S: PartialEq>(
    entry: Option<&Entry<S>>,
    tag: Tag,
    step: &S,
) -> Result<(), Refused> {
    match (entry, tag) {
        (_, Tag::New) => Err(Refused::Exists),
        (None, Tag::Restored) => Ok(()),
        (Some(Entry::Restoring(admitted)), Tag::Restored) if admitted == step => Ok(()),
        (Some(Entry::Restoring(_) | Entry::Failed(_)), Tag::Restored) => Err(Refused::OtherStep),
        (Some(Entry::Ready), Tag::Restored) => Err(Refused::Exists),
        (Some(Entry::Ended(_)), Tag::Restored) => Err(Refused::Ended),
    }
}

/// Whether a slot holding point `landing` may land as the root, for step `step` that names
/// point `named`. On `Ok`, the root is renamed in and the entry becomes Ready.
///
/// # Errors
/// [`Refused::Ended`] once the birth ended, [`Refused::OtherStep`] for another step or
/// point.
pub fn land<S: PartialEq, P: PartialEq>(
    entry: Option<&Entry<S>>,
    step: &S,
    (landing, named): (&P, &P),
) -> Result<(), Refused> {
    match entry {
        Some(Entry::Restoring(admitted)) if admitted == step && landing == named => Ok(()),
        Some(Entry::Restoring(_) | Entry::Failed(_)) => Err(Refused::OtherStep),
        Some(Entry::Ended(_)) => Err(Refused::Ended),
        Some(Entry::Ready) => Err(Refused::Exists),
        None => Err(Refused::NotReady),
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Cancel {
    /// Record the birth ended, then stop the receive and clear the slot: a slot holding a
    /// whole point goes to Trash, any other is destroyed.
    End,
    Ended,
    /// It landed: a cancel no longer reaches it.
    Landed,
    OtherStep,
}

/// What a cancel of `step` does to the birth. A cancel that arrives before its step ends
/// the birth, so the late step is refused.
#[must_use]
pub fn cancel<S: PartialEq>(entry: Option<&Entry<S>>, step: &S) -> Cancel {
    match entry {
        None => Cancel::End,
        Some(Entry::Restoring(admitted) | Entry::Failed(admitted)) if admitted == step => {
            Cancel::End
        }
        Some(Entry::Restoring(_) | Entry::Failed(_)) => Cancel::OtherStep,
        Some(Entry::Ended(_)) => Cancel::Ended,
        Some(Entry::Ready) => Cancel::Landed,
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum DeleteRefused {
    /// A deployed or staged mount, or a Held record, names it.
    InUse,
    NotReady,
}

/// Whether a Ready Volume may go to Trash. On `Ok`, record `Ended(Trashed)` and rename it
/// to Trash.
///
/// # Errors
/// [`DeleteRefused::InUse`] while anything names it, [`DeleteRefused::NotReady`] for a
/// birth that isn't Ready here.
pub const fn delete<S>(entry: Option<&Entry<S>>, named: bool) -> Result<(), DeleteRefused> {
    match entry {
        Some(Entry::Ready) if named => Err(DeleteRefused::InUse),
        Some(Entry::Ready) => Ok(()),
        _ => Err(DeleteRefused::NotReady),
    }
}

/// Whether the sweep may destroy a Trash entry whose time is up: nothing holds a point of
/// it and no clone still uses its data.
#[must_use]
pub const fn sweeps(held: bool, cloned: bool) -> bool {
    !held && !cloned
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct Slot<R, I> {
    pub request: R,
    pub id: I,
    pub stopped: bool,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum MirrorStart<I> {
    /// Mint an id and make a slot.
    Make,
    /// The slot this request made, or the live slot the birth already has.
    Slot { id: I, stopped: bool },
}

/// What `mirror.start(request)` does, given every slot this Machine made for the birth.
/// The same request always answers the slot it made, even stopped, so a late start never
/// makes one again; another request answers the live slot.
#[must_use]
pub fn mirror_start<R: PartialEq, I: Clone>(slots: &[Slot<R, I>], request: &R) -> MirrorStart<I> {
    slots
        .iter()
        .find(|slot| slot.request == *request)
        .or_else(|| slots.iter().find(|slot| !slot.stopped))
        .map_or(MirrorStart::Make, |slot| MirrorStart::Slot {
            id: slot.id.clone(),
            stopped: slot.stopped,
        })
}

/// Whether a pull may fill slot `id`: it is this birth's and not stopped.
#[must_use]
pub fn mirror_pulls<R, I: PartialEq>(slots: &[Slot<R, I>], id: &I) -> bool {
    slots.iter().any(|slot| slot.id == *id && !slot.stopped)
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum MirrorStop {
    /// Mark the slot stopped, then move it to Trash.
    Stop,
    /// It stopped already, or no slot has this id: nothing changes.
    Nothing,
    /// A Held record here names the slot as a landing source.
    Landing,
}

/// What `mirror.stop(id)` does. It touches only the slot with that id, never a newer one.
#[must_use]
pub fn mirror_stop<R, I: PartialEq>(slots: &[Slot<R, I>], id: &I, landing: bool) -> MirrorStop {
    match slots.iter().find(|slot| slot.id == *id) {
        Some(slot) if !slot.stopped && landing => MirrorStop::Landing,
        Some(slot) if !slot.stopped => MirrorStop::Stop,
        Some(_) | None => MirrorStop::Nothing,
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum Sent<P> {
    Begins(P),
    /// The target names `base` as the point it holds whole.
    Confirmed(P),
    /// The target answered that it has no such slot. Silence is never this.
    NoSuchSlot,
}

/// The points a home holds for one slot after `sent`, from `held` before it, oldest send
/// first. A point is held from its send's start, and an older base only until the target
/// names a newer one; a send begun after the named base stays held.
#[must_use]
pub fn slot_holds<P: Clone + PartialEq>(held: &[P], sent: &Sent<P>) -> Vec<P> {
    match sent {
        Sent::Begins(point) => {
            let mut held = held.to_vec();
            if !held.contains(point) {
                held.push(point.clone());
            }
            held
        }
        Sent::Confirmed(base) => match held.iter().position(|point| point == base) {
            Some(at) => held.iter().skip(at).cloned().collect(),
            None => std::iter::once(base.clone())
                .chain(held.iter().cloned())
                .collect(),
        },
        Sent::NoSuchSlot => Vec::new(),
    }
}

/// A resize's revision: the home's count of the bounds it set for one birth.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Revision(pub u64);

/// Whether a resize naming revision `asked` applies at the home, whose revision is
/// `current`, and the revision it leaves. A delayed resize names an old revision and is
/// refused.
///
/// # Errors
/// The home's current revision, when `asked` isn't it.
pub const fn resize(current: Revision, asked: Revision) -> Result<Revision, Revision> {
    if asked.0 == current.0 {
        Ok(Revision(current.0 + 1))
    } else {
        Err(current)
    }
}

/// The bound the Store keeps once a resize read back `read` while it held `kept`: the one
/// with the newer revision.
#[must_use]
pub fn kept_bound<B>(kept: (B, Revision), read: (B, Revision)) -> (B, Revision) {
    if read.1 > kept.1 { read } else { kept }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Kind {
    Hourly,
    BeforeDeploy,
    /// Asked for by a Service before its Deploy's first hook or Container.
    AskedFor,
    Manual,
    /// A Mirror pull's or a backup's.
    Sent,
}

impl Kind {
    /// How many of the newest snapshots of this kind retention keeps, or `None` for all.
    #[must_use]
    pub const fn kept(self) -> Option<usize> {
        match self {
            Self::Hourly => Some(24),
            Self::BeforeDeploy | Self::AskedFor => Some(10),
            Self::Manual => None,
            Self::Sent => Some(0),
        }
    }

    const fn pressure_order(self) -> Option<u8> {
        match self {
            Self::Hourly => Some(0),
            Self::Sent => Some(1),
            Self::BeforeDeploy => Some(2),
            Self::AskedFor => Some(3),
            Self::Manual => None,
        }
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct Snapshot<P> {
    pub point: P,
    pub kind: Kind,
    /// A hold pins it: a Mirror's base or in-flight point, a restore source, a backup base.
    pub held: bool,
}

/// The snapshots retention prunes from `snapshots`, oldest first in creation order. It
/// never prunes the newest snapshot, a held one, or a Manual one, and keeps each kind's
/// newest [`Kind::kept`].
#[must_use]
pub fn prune<P: Clone>(snapshots: &[Snapshot<P>]) -> Vec<P> {
    let Some((_, older)) = snapshots.split_last() else {
        return Vec::new();
    };
    older
        .iter()
        .enumerate()
        .filter(|(at, snapshot)| {
            let Some(kept) = snapshot.kind.kept() else {
                return false;
            };
            let newer = snapshots
                .iter()
                .skip(at + 1)
                .filter(|newer| newer.kind == snapshot.kind)
                .count();
            !snapshot.held && newer >= kept
        })
        .map(|(_, snapshot)| snapshot.point.clone())
        .collect()
}

/// The snapshot a Volume whose snapshots take more than half its bound prunes next: the
/// oldest unheld Hourly, then Sent, then Before deploy, then Asked for, never its newest.
#[must_use]
pub fn prune_under_pressure<P: Clone>(snapshots: &[Snapshot<P>]) -> Option<P> {
    let (_, older) = snapshots.split_last()?;
    older
        .iter()
        .filter(|snapshot| !snapshot.held)
        .filter_map(|snapshot| Some((snapshot.kind.pressure_order()?, snapshot)))
        .min_by_key(|(order, _)| *order)
        .map(|(_, snapshot)| snapshot.point.clone())
}
