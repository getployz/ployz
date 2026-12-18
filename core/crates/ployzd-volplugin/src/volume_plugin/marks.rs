//! The `ployz:*` ZFS user properties a Volume's datasets carry, and what each combination
//! of them means.
//!
//! The names and the order in which each transition sets and inherits them are on disk on
//! live Machines: a daemon that stops between two `zfs` calls leaves the marks of the first,
//! and the next daemon reads them. Every transition below is a list run in order, so a stop
//! between any two entries leaves a state the readers keep rather than destroy:
//!
//! - A mark that says another step made the copy goes before the mark that says this step
//!   did. [`Marks::received`] drops the cut, epoch, promote and seed marks first and records
//!   `ployz:pulled` last, so a stop between leaves a slot with neither, which a departure
//!   keeps ([`Marks::holds_alone`], `written_here`).
//! - A copy gains the marks that make it a root before it is renamed into place. A landing
//!   seed ([`Marks::landed`]) and a promoted slot ([`Marks::promote_slot`]) carry
//!   `ployz:promote` before the rename, so a root never shows to Docker before its labels.
//! - A stop before a rename leaves a slot carrying marks that read as this Machine's own
//!   copy, which a departure and a seed both keep.
//!
//! Each read is a fresh `zfs get` at the point a decision is made, because every transition
//! re-reads between its own steps and a value read earlier goes stale across them. `get`
//! answers the effective value, inherited ones included; [`Marks::pulled_local`] answers a
//! value set on the dataset itself, since an inherited `ployz:pulled` proves nothing about
//! where the copy came from.

use std::fmt;

use ployz_core::{
    ManagementAddress, PlacedImage, SlotRole, SnapshotGuid, SnapshotName, WriterEpoch,
};

use super::{PluginError, Result, VolumeStorage};

/// A ZFS property the plugin reads or writes on a Volume's dataset.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Mark {
    /// Set on a root renamed into place until Docker's Create registers it with its labels.
    /// Get and List hide a marked root, so Docker never records it without them.
    Promote,
    /// Set on a root the cut renames into its slot, so the rename carries it to the slot's
    /// `fs`. It means Docker on this Machine still holds a record for the Volume, and plugin
    /// Get keeps answering for it until a Writer want makes the root writable again.
    Cut,
    /// On a root: the SetVolumeCopy run of writes it belongs to. Missing reads as 0.
    Epoch,
    /// On the root a seed lands as: the guid of the restore point it holds. Landing sets it
    /// on the slot just before the rename, so a completed copy that has not landed carries
    /// none.
    Seed,
    /// On a slot's `fs`: the guid of the snapshot a mirror pull received, set once the
    /// receive exits having made a snapshot newer than the slot held. That snapshot came
    /// from a writer elsewhere, so while it is still the newest the departure may destroy
    /// the slot. Read only where set locally: a value inherited from a parent proves
    /// nothing.
    Pulled,
    /// On a slot parent: the target of the SetVolumeCopy pull in flight, from its start
    /// until its prune is done.
    Pull,
    /// On a slot parent: what this Machine holds the slot for, `mirror` once a pull starts
    /// and `old_copy` once a cut or a departure parks a root in it. Unset reads as a Mirror.
    Role,
    /// Set by ZFS on a dataset whose `receive -s` was interrupted; `-` otherwise. ZFS's own
    /// property, only read here.
    ResumeToken,
    /// On a root or a slot's `fs`: the born origin its data carries ([`super::origin`]).
    Origin,
    /// On a slot parent: the origin the pull's stream proved, until completion stamps it on
    /// `fs` ([`super::origin`]).
    PullOrigin,
    /// On a slot parent a Copy step's seed made: the step's digest, set as ZFS makes the
    /// parent. Only a slot carrying it is that step's copy ([`super::seed`]).
    CopyStep,
    /// On a slot parent a restore from a backup made: its copy is whole only once the
    /// restore lands it, so nothing else promotes it.
    BackupRestore,
    /// On a root restored from the Trash until Docker's Create of its name registers it.
    /// Get and List hide a marked root, as they hide a promoted one; unlike
    /// `ployz:promote`, it says nothing about seeds or Forget.
    Restored,
    /// On a Trash entry, and set just before the move that makes one: the Docker Volume
    /// name the copy was under ([`super::trash`]).
    TrashName,
    /// On a Trash entry: `root`, `slot` or `copy`, the place the copy was taken from.
    TrashPlace,
    /// On a Trash entry: the copy's own `canmount` before the move, `-` when it had the
    /// default.
    TrashWas,
    /// On a Trash entry: the Trash's sweep hours when the move committed.
    TrashedHour,
    /// On a Trash entry: Unix seconds of the move, for people to read only.
    TrashedAt,
    /// On the Trash parent: how many hourly sweeps advanced it.
    TrashHours,
    /// On the Trash parent: Unix seconds of the wall hour the last advance counted.
    TrashLast,
    /// On a slot parent a restore of a Trash entry taken from `copy` made, until the copy
    /// lands under it: the entry's ID. A restore stopped before its rename finds the
    /// parent by it and finishes ([`super::trash`]).
    TrashRestoring,
    /// On a root entry a restore pinned: `<id>:<epoch>`, the entry's own ID and the epoch
    /// it becomes the Volume's data at. It counts only on the entry whose ID it names.
    TrashPin,
    /// On a root a restore made from the Trash, until Docker's Create registers it: the
    /// entry's ID, which a restore run again finds it by ([`super::trash`]).
    TrashRestored,
    /// On a root: the image a Writer start placed before its promote, with that promote's
    /// epoch and the start's admitted spec digest ([`ployz_core::PlacedImage`]). Every
    /// promote writes it just before `ployz:epoch`, set or cleared.
    Image,
    Generation,
    /// On a root a Writer promote made of a copy: its data arrived outside a hand-over and
    /// a Copy step, so a Baton's first start refuses it.
    Arrived,
    /// On a root a departure froze as this Machine's own: the guid of the departure snapshot
    /// it took. A slot
    /// whose newest snapshot has that guid holds this Machine's own data, so promoting it
    /// back marks no arrival.
    Departed,
    /// On a slot parent a Mirror start made, set as ZFS makes it: the request id that
    /// started it. It goes with the slot into the Trash, where a late start finds it and
    /// answers that the Mirror was stopped ([`super::mirror`]).
    MirrorRequest,
    /// On a slot parent a Mirror start made: the management address of the Server that
    /// writes the Volume, the only one that may ask the slot to pull.
    MirrorHome,
    /// On a slot parent a Mirror start made: `<newest> <why>`, the point the slot held
    /// when its last pull failed (`-` for none) and why. It stops counting once a later
    /// point lands.
    MirrorLag,
    MirrorBaton,
    LandedBaton,
    /// On a slot's `fs`: `<guid>:<Machine ID>`, the point this Machine handed to the
    /// Server named, set before the answer that lets that Server promote it
    /// ([`super::handoff`]). While the slot's newest is that point, nothing here makes it a
    /// writer and no other Server gets it.
    Handed,
    /// On a root a departure froze as this Machine's own, whatever else it carries: the guid
    /// of the departure snapshot it took. A slot whose newest is that guid holds a point this Server made
    /// ([`super::handoff`]). Unlike `ployz:departed`, it says nothing about arrival.
    Frozen,
    /// On a slot's `fs`: the management address of the writer whose stream a mirror pull
    /// received, set just before `ployz:pulled`. The promote asks it for the point
    /// ([`super::handoff`]).
    PulledFrom,
}

impl Mark {
    pub(super) const fn name(self) -> &'static str {
        match self {
            Self::Promote => "ployz:promote",
            Self::Cut => "ployz:cut",
            Self::Epoch => "ployz:epoch",
            Self::Seed => "ployz:seed",
            Self::Pulled => "ployz:pulled",
            Self::Pull => "ployz:pull",
            Self::Role => "ployz:role",
            Self::ResumeToken => "receive_resume_token",
            Self::Origin => "ployz:origin",
            Self::PullOrigin => "ployz:pull-origin",
            Self::CopyStep => "ployz:copy-step",
            Self::BackupRestore => "ployz:backup-restore",
            Self::Restored => "ployz:restored",
            Self::TrashName => "ployz:trash-name",
            Self::TrashPlace => "ployz:trash-place",
            Self::TrashWas => "ployz:trash-was",
            Self::TrashedHour => "ployz:trashed-hour",
            Self::TrashedAt => "ployz:trashed-at",
            Self::TrashHours => "ployz:trash-hours",
            Self::TrashLast => "ployz:trash-last",
            Self::TrashRestoring => "ployz:trash-restoring",
            Self::TrashPin => "ployz:trash-pin",
            Self::TrashRestored => "ployz:trash-restored",
            Self::Image => "ployz:image",
            Self::Generation => "ployz:generation",
            Self::Arrived => "ployz:arrived",
            Self::Departed => "ployz:departed",
            Self::MirrorRequest => "ployz:mirror-request",
            Self::MirrorHome => "ployz:mirror-home",
            Self::MirrorLag => "ployz:mirror-lag",
            Self::MirrorBaton => "ployz:mirror-baton",
            Self::LandedBaton => "ployz:landed-baton",
            Self::Handed => "ployz:handed",
            Self::PulledFrom => "ployz:pulled-from",
            Self::Frozen => "ployz:frozen",
        }
    }
}

impl fmt::Display for Mark {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.name())
    }
}

/// One step of a transition: `zfs set <mark>=<value>` or `zfs inherit <mark>`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum Write {
    Set(Mark, String),
    Inherit(Mark),
}

impl Write {
    fn on(mark: Mark) -> Self {
        Self::Set(mark, "on".to_owned())
    }

    fn argv<'dataset>(&'dataset self, dataset: &'dataset str) -> [String; 3] {
        match self {
            Self::Set(mark, value) => [
                "set".to_owned(),
                format!("{mark}={value}"),
                dataset.to_owned(),
            ],
            Self::Inherit(mark) => [
                "inherit".to_owned(),
                mark.name().to_owned(),
                dataset.to_owned(),
            ],
        }
    }
}

/// The marks of one dataset. Each method reads or writes ZFS afresh.
pub(super) struct Marks<'storage> {
    storage: &'storage VolumeStorage,
    dataset: &'storage str,
}

impl VolumeStorage {
    pub(super) fn marks<'storage>(&'storage self, dataset: &'storage str) -> Marks<'storage> {
        Marks {
            storage: self,
            dataset,
        }
    }
}

impl Marks<'_> {
    /// The effective value of `mark`, or `None` when ZFS reports it unset (`-`).
    pub(super) async fn get(&self, mark: Mark) -> Result<Option<String>> {
        self.storage.property(self.dataset, mark.name()).await
    }

    pub(super) async fn is_set(&self, mark: Mark) -> Result<bool> {
        Ok(self.get(mark).await?.is_some())
    }

    /// Whether the dataset is a root Docker has not registered yet: `ployz:promote` is set.
    pub(super) async fn unregistered(&self) -> Result<bool> {
        self.is_set(Mark::Promote).await
    }

    /// Whether Get and List keep the root from Docker: it waits for Docker's Create to
    /// register it, promoted or restored from the Trash.
    pub(super) async fn hidden(&self) -> Result<bool> {
        Ok(self.unregistered().await? || self.is_set(Mark::Restored).await?)
    }

    /// `mark` as set on the dataset itself, ignoring any value it inherits.
    pub(super) async fn local(&self, mark: Mark) -> Result<Option<String>> {
        self.storage.local_property(self.dataset, mark.name()).await
    }

    /// Whether the dataset is a seed root Docker has not adopted: it carries both
    /// `ployz:seed` and `ployz:promote`.
    pub(super) async fn unadopted_seed(&self) -> Result<bool> {
        Ok(self.unregistered().await? && self.is_set(Mark::Seed).await?)
    }

    /// Whether a seed, promote, cut or epoch mark says the dataset holds a point this
    /// Machine may alone hold. Read in that order, stopping at the first one set.
    pub(super) async fn holds_alone(&self) -> Result<bool> {
        for mark in [Mark::Seed, Mark::Promote, Mark::Cut, Mark::Epoch] {
            if self.is_set(mark).await? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// `ployz:pulled` as set on the dataset itself, ignoring any value it inherits.
    pub(super) async fn pulled_local(&self) -> Result<Option<String>> {
        self.local(Mark::Pulled).await
    }

    /// The run of writes a root belongs to; a root SetVolumeCopy never numbered reads 0.
    pub(super) async fn epoch(&self) -> Result<WriterEpoch> {
        match self.get(Mark::Epoch).await? {
            None => Ok(WriterEpoch::default()),
            Some(value) => value.parse().map(WriterEpoch::new).map_err(|error| {
                PluginError::from(format!(
                    "{} carries an unreadable {} {value:?}: {error}",
                    self.dataset,
                    Mark::Epoch
                ))
            }),
        }
    }

    /// What this Machine recorded a slot parent as.
    pub(super) async fn role(&self) -> Result<SlotRole> {
        match self.get(Mark::Role).await? {
            None => Ok(SlotRole::default()),
            Some(value) => value.parse().map_err(|error| {
                PluginError::from(format!(
                    "{} carries an unreadable {} {value:?}: {error}",
                    self.dataset,
                    Mark::Role
                ))
            }),
        }
    }

    /// The target a slot parent's `ployz:pull` names.
    pub(super) async fn pull_target(&self) -> Result<Option<SnapshotName>> {
        let Some(target) = self.get(Mark::Pull).await? else {
            return Ok(None);
        };
        target.parse().map(Some).map_err(|error| {
            PluginError::from(format!(
                "{} carries an unreadable {} {target:?}: {error}",
                self.dataset,
                Mark::Pull
            ))
        })
    }

    /// Runs `writes` in order, stopping at the first that fails.
    pub(super) async fn apply(&self, writes: &[Write]) -> Result<()> {
        for write in writes {
            let argv = write.argv(self.dataset);
            let args: Vec<&str> = argv.iter().map(String::as_str).collect();
            self.storage.zfs(&args).await?;
        }
        Ok(())
    }

    pub(super) async fn set_role(&self, role: SlotRole) -> Result<()> {
        self.apply(&[Write::Set(Mark::Role, role.as_str().to_owned())])
            .await
    }

    pub(super) async fn set_pull(&self, target: &str) -> Result<()> {
        self.apply(&[Write::Set(Mark::Pull, target.to_owned())])
            .await
    }

    pub(super) async fn clear_pull(&self) -> Result<()> {
        self.apply(&[Write::Inherit(Mark::Pull)]).await
    }

    pub(super) async fn set_cut(&self) -> Result<()> {
        self.apply(&[Write::on(Mark::Cut)]).await
    }

    /// Binds the cut to the snapshot it parks at, once that snapshot exists, so the slot's
    /// own claim names the point ([`super::handoff`]). Writes nothing when it already does.
    pub(super) async fn bind_cut(&self, guid: SnapshotGuid) -> Result<()> {
        let guid = guid.to_string();
        if self.local(Mark::Cut).await?.as_deref() == Some(guid.as_str()) {
            return Ok(());
        }
        self.apply(&[Write::Set(Mark::Cut, guid)]).await
    }

    /// Drops `mark` when the dataset carries it itself.
    pub(super) async fn drop_local(&self, mark: Mark) -> Result<()> {
        if self.local(mark).await?.is_some() {
            self.apply(&[Write::Inherit(mark)]).await?;
        }
        Ok(())
    }

    /// The image a promote recorded, or `None` when it recorded none.
    /// The image the root's epoch's start placed, when its mark reads as one. A mark that
    /// doesn't parse answers none, so the start places afresh and its promote rewrites it.
    pub(super) async fn placed(&self) -> Result<Option<PlacedImage>> {
        Ok(self
            .get(Mark::Image)
            .await?
            .and_then(|value| value.parse().ok()))
    }

    pub(super) async fn set_epoch(&self, epoch: impl fmt::Display) -> Result<()> {
        self.apply(&[Write::Set(Mark::Epoch, epoch.to_string())])
            .await
    }

    /// Records the image a promote's start placed, or clears an earlier record when it
    /// placed none. Every promote runs it just before it writes `ployz:epoch`, so a stop
    /// between leaves the new image beside the old epoch, which no start at the new epoch
    /// takes. Writes nothing when the mark already says so, as a resend finds it.
    pub(super) async fn record_image(&self, image: Option<&PlacedImage>) -> Result<()> {
        let image = image.map(PlacedImage::to_string);
        if self.get(Mark::Image).await? == image {
            return Ok(());
        }
        self.apply(&[match image {
            Some(image) => Write::Set(Mark::Image, image),
            None => Write::Inherit(Mark::Image),
        }])
        .await
    }

    /// Docker's Create registered the root, so it shows to Get and List.
    pub(super) async fn clear_promote(&self) -> Result<()> {
        self.apply(&[Write::Inherit(Mark::Promote)]).await
    }

    /// Drops the cut once the root is back and writable, if the root carries it.
    pub(super) async fn clear_cut(&self) -> Result<()> {
        if self.is_set(Mark::Cut).await? {
            self.apply(&[Write::Inherit(Mark::Cut)]).await?;
        }
        Ok(())
    }

    /// The marks of a slot's `fs` a mirror pull received `newest` into from `from`: each
    /// mark that describes a point the writer has since built on goes, then the writer,
    /// then `newest`.
    pub(super) fn received(newest: impl fmt::Display, from: ManagementAddress) -> Vec<Write> {
        let mut writes = Self::clear_provenance();
        writes.push(Write::Set(Mark::PulledFrom, from.0.to_string()));
        writes.push(Write::Set(Mark::Pulled, newest.to_string()));
        writes
    }

    /// Any cut, epoch, promote or seed mark describes a point another writer has since
    /// built on, and a handoff of the point this copy held ends once a pull proves another
    /// Server sent it back. A restore mark stays through a pull: only the Create that takes up the
    /// restored root clears it, so Mount and Path keep refusing the root until then.
    pub(super) fn clear_provenance() -> Vec<Write> {
        [
            Mark::Cut,
            Mark::Epoch,
            Mark::Promote,
            Mark::Seed,
            Mark::Handed,
        ]
        .into_iter()
        .map(Write::Inherit)
        .collect()
    }

    pub(super) async fn generation(&self) -> Result<u64> {
        match self.local(Mark::Generation).await? {
            None => Ok(0),
            Some(value) => value.parse().map_err(|error| {
                PluginError::from(format!(
                    "{} carries an unreadable {} {value:?}: {error}",
                    self.dataset,
                    Mark::Generation
                ))
            }),
        }
    }

    async fn next_generation(&self) -> Result<u64> {
        self.generation().await?.checked_add(1).ok_or_else(|| {
            PluginError::from(format!("{} ran out of {}", self.dataset, Mark::Generation))
        })
    }

    /// The marks a seed lands its slot's `fs` with, just before the rename makes it the
    /// root: the slot may be a mirror that pulled this point, so its pulled mark goes first.
    pub(super) fn landed(guid: impl fmt::Display, generation: u64) -> Vec<Write> {
        vec![
            Write::Inherit(Mark::Pulled),
            Write::Set(Mark::Seed, guid.to_string()),
            Write::on(Mark::Promote),
            Write::Set(Mark::Generation, generation.to_string()),
        ]
    }

    pub(super) async fn land(
        &self,
        guid: impl fmt::Display,
        step: Option<impl fmt::Display>,
    ) -> Result<()> {
        let landed = Self::landed(guid, self.next_generation().await?);
        let step = step.map(|step| Write::Set(Mark::CopyStep, step.to_string()));
        let writes: Vec<_> = step.into_iter().chain(landed).collect();
        self.apply(&writes).await
    }

    /// The slot's `fs` takes a writer's marks before the rename that makes it the root:
    /// `ployz:pulled` goes, `ployz:seed` goes whenever the slot carries it, `ployz:image`
    /// becomes `image` ([`Self::record_image`]), `ployz:epoch` becomes `epoch`, and
    /// `ployz:promote` is set unless the slot was cut. `ployz:arrived` is set unless the data
    /// is where this Machine's own departure left it, and cleared if it is; `ployz:departed`
    /// stays until the root is made writable. The reads sit between the writes,
    /// as the plugin ran them before this type, and each follows the write before it.
    pub(super) async fn promote_slot(
        &self,
        epoch: impl fmt::Display,
        image: Option<&PlacedImage>,
        departed_here: bool,
    ) -> Result<()> {
        let generation = self.next_generation().await?;
        let arrival = if departed_here {
            Write::Inherit(Mark::Arrived)
        } else {
            Write::on(Mark::Arrived)
        };
        self.apply(&[
            Write::Inherit(Mark::Pulled),
            Write::Set(Mark::Generation, generation.to_string()),
            arrival,
        ])
        .await?;
        if self.is_set(Mark::Seed).await? {
            self.apply(&[Write::Inherit(Mark::Seed)]).await?;
        }
        self.record_image(image).await?;
        self.set_epoch(epoch).await?;
        if !self.is_set(Mark::Cut).await? {
            self.apply(&[Write::on(Mark::Promote)]).await?;
        }
        Ok(())
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct RootRead {
    guid: Option<String>,
    promote: bool,
    restored: bool,
    generation: Option<String>,
    rows: usize,
}

/// The properties [`VolumeStorage::root_reads`] asks for, one row each per dataset.
const ROOT_READ_PROPERTIES: usize = 4;

impl RootRead {
    pub(super) fn hidden(&self) -> bool {
        self.promote || self.restored
    }

    pub(super) fn incarnation(&self, dataset: &str) -> Result<ployz_core::VolumeIncarnation> {
        let guid = self.guid.as_deref().unwrap_or_default();
        let guid = guid.parse::<u64>().map_err(|error| {
            PluginError::from(format!(
                "{dataset} carries an unreadable guid {guid:?}: {error}"
            ))
        })?;
        let generation = match &self.generation {
            None => 0,
            Some(value) => value.parse().map_err(|error| {
                PluginError::from(format!(
                    "{dataset} carries an unreadable {} {value:?}: {error}",
                    Mark::Generation
                ))
            })?,
        };
        Ok(ployz_core::VolumeIncarnation::zfs(guid, generation))
    }

    pub(super) fn parse(output: &str) -> Result<std::collections::BTreeMap<String, Self>> {
        let mut reads = std::collections::BTreeMap::<String, Self>::new();
        for line in output.lines() {
            let mut fields = line.split('\t');
            let (Some(dataset), Some(property), Some(value), Some(source), None) = (
                fields.next(),
                fields.next(),
                fields.next(),
                fields.next(),
                fields.next(),
            ) else {
                return Err(format!("zfs get printed a row Ployz doesn't read: {line:?}").into());
            };
            let read = reads.entry(dataset.to_owned()).or_default();
            read.rows += 1;
            let set = value != "-";
            match property {
                "guid" => read.guid = set.then(|| value.to_owned()),
                _ if property == Mark::Promote.name() => read.promote = set,
                _ if property == Mark::Restored.name() => read.restored = set,
                _ if property == Mark::Generation.name() => {
                    read.generation =
                        (source == "local" && set && !value.is_empty()).then(|| value.to_owned());
                }
                _ => {
                    return Err(format!(
                        "zfs get printed a property Ployz didn't ask for: {line:?}"
                    )
                    .into());
                }
            }
        }
        // A root missing a row would read as not hidden, so a cut listing shows nothing.
        if let Some((dataset, _)) = reads
            .iter()
            .find(|(_, read)| read.rows != ROOT_READ_PROPERTIES)
        {
            return Err(format!("zfs get printed only part of {dataset}'s properties").into());
        }
        Ok(reads)
    }
}

impl VolumeStorage {
    pub(super) async fn root_reads(
        &self,
        parent: &str,
    ) -> Result<std::collections::BTreeMap<String, RootRead>> {
        let properties = format!(
            "guid,{},{},{}",
            Mark::Promote.name(),
            Mark::Restored.name(),
            Mark::Generation.name()
        );
        RootRead::parse(
            &self
                .zfs_listing(&[
                    "get",
                    "-H",
                    "-r",
                    "-t",
                    "filesystem",
                    "-o",
                    "name,property,value,source",
                    &properties,
                    parent,
                ])
                .await?,
        )
    }
}
