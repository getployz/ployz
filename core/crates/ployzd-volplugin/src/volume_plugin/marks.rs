use std::fmt;

use ployz_core::SnapshotName;
use ployz_decide::snapshots::Shrunk;

use super::{PluginError, Result, VolumeStorage};

/// A ZFS property the plugin reads or writes on a Volume's dataset.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Mark {
    /// On the root a seed lands as: the guid of the restore point it holds. Landing sets it
    /// on the slot just before the rename, and it outlives Docker's Create, so a seed resent
    /// later goes on only with a root it made itself.
    Seed,
    /// On a slot parent: the target of the pull in flight, from its start until its prune is done.
    Pull,
    /// Set by ZFS on a dataset whose `receive -s` was interrupted; `-` otherwise.
    ResumeToken,
    /// On a root or a slot's `fs`: the born origin its data carries ([`super::origin`]).
    Origin,
    /// On a root: the whole birth its origin is the digest of ([`super::birth`]).
    Birth,
    /// On a slot parent: the origin the pull's stream proved, until completion stamps it on `fs`.
    PullOrigin,
    /// On a slot parent a Copy step's seed made: the step's digest.
    CopyStep,
    /// On a slot parent a restore from a backup made.
    BackupRestore,
    /// On a landed or restored root until Docker's Create registers it with matching origin.
    Restored,
    TrashName,
    TrashPlace,
    TrashWas,
    TrashedHour,
    TrashedAt,
    TrashHours,
    TrashLast,
    TrashRestoring,
    TrashPin,
    TrashRestored,
    /// On a root a restore brought back: Unix seconds when. It outlives the next delete, so
    /// no approval signed before the restore counts for that delete.
    RestoredAt,
    /// On a deleted root: a person signed for its delete, so the sweep may destroy it.
    TrashSigned,
    /// On a root about to be fenced, and so on its fenced copy: the one Server a Move
    /// fenced it for. A fence for any other Server is refused.
    FencedFor,
    /// On a root or a slot's `fs`: the bound a shrink lowered it from, and when
    /// ([`ployz_decide::snapshots::Shrunk`]).
    Shrunk,
    MirrorRequest,
    MirrorHome,
    MirrorLag,
}

impl Mark {
    pub(super) const fn name(self) -> &'static str {
        match self {
            Self::Seed => "ployz:seed",
            Self::Pull => "ployz:pull",
            Self::ResumeToken => "receive_resume_token",
            Self::Origin => "ployz:origin",
            Self::Birth => "ployz:birth",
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
            Self::RestoredAt => "ployz:restored-at",
            Self::TrashSigned => "ployz:trash-signed",
            Self::FencedFor => "ployz:fenced-for",
            Self::Shrunk => "ployz:shrunk",
            Self::MirrorRequest => "ployz:mirror-request",
            Self::MirrorHome => "ployz:mirror-home",
            Self::MirrorLag => "ployz:mirror-lag",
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
    pub(super) async fn get(&self, mark: Mark) -> Result<Option<String>> {
        self.storage.property(self.dataset, mark.name()).await
    }

    pub(super) async fn is_set(&self, mark: Mark) -> Result<bool> {
        Ok(self.get(mark).await?.is_some())
    }

    pub(super) async fn hidden(&self) -> Result<bool> {
        self.is_set(Mark::Restored).await
    }

    pub(super) async fn local(&self, mark: Mark) -> Result<Option<String>> {
        self.storage.local_property(self.dataset, mark.name()).await
    }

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

    pub(super) async fn shrunk(&self) -> Result<Option<Shrunk>> {
        let Some(shrunk) = self.get(Mark::Shrunk).await? else {
            return Ok(None);
        };
        shrunk.parse().map(Some).map_err(|error| {
            PluginError::from(format!(
                "{} carries an unreadable {} {shrunk:?}: {error}",
                self.dataset,
                Mark::Shrunk
            ))
        })
    }

    pub(super) async fn apply(&self, writes: &[Write]) -> Result<()> {
        for write in writes {
            let argv = write.argv(self.dataset);
            let args: Vec<&str> = argv.iter().map(String::as_str).collect();
            self.storage.zfs(&args).await?;
        }
        Ok(())
    }

    pub(super) async fn set_pull(&self, target: &str) -> Result<()> {
        self.apply(&[Write::Set(Mark::Pull, target.to_owned())])
            .await
    }

    pub(super) async fn clear_pull(&self) -> Result<()> {
        self.apply(&[Write::Inherit(Mark::Pull)]).await
    }

    pub(super) async fn land(
        &self,
        guid: impl fmt::Display,
        step: Option<impl fmt::Display>,
    ) -> Result<()> {
        let mut writes = Vec::new();
        if let Some(step) = step {
            writes.push(Write::Set(Mark::CopyStep, step.to_string()));
        }
        writes.push(Write::Set(Mark::Seed, guid.to_string()));
        writes.push(Write::Set(Mark::Restored, "on".to_owned()));
        self.apply(&writes).await
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct RootRead {
    guid: Option<String>,
    restored: bool,
    /// Set on the root itself, never inherited or received.
    origin: Option<String>,
    birth: Option<String>,
    rows: usize,
}

const ROOT_READ_PROPERTIES: usize = 4;

impl RootRead {
    pub(super) fn hidden(&self) -> bool {
        self.restored
    }

    pub(super) fn birth(&self) -> Option<ployz_core::VolumeBirth> {
        super::birth::matching(self.birth.as_deref()?, self.origin.as_deref()?)
    }

    pub(super) fn incarnation(&self, dataset: &str) -> Result<ployz_core::VolumeIncarnation> {
        let guid = self.guid.as_deref().unwrap_or_default();
        let guid = guid.parse::<u64>().map_err(|error| {
            PluginError::from(format!(
                "{dataset} carries an unreadable guid {guid:?}: {error}"
            ))
        })?;
        Ok(ployz_core::VolumeIncarnation::zfs(guid, 0))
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
            let local = || (source == "local").then(|| value.to_owned());
            match property {
                "guid" => read.guid = set.then(|| value.to_owned()),
                _ if property == Mark::Restored.name() => read.restored = set,
                _ if property == Mark::Origin.name() => read.origin = local(),
                _ if property == Mark::Birth.name() => read.birth = local(),
                _ => {
                    return Err(format!(
                        "zfs get printed a property Ployz didn't ask for: {line:?}"
                    )
                    .into());
                }
            }
        }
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
            Mark::Restored.name(),
            Mark::Origin.name(),
            Mark::Birth.name()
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
