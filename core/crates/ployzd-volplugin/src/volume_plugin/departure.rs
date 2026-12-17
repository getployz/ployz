//! Departure: when a Machine leaves its cluster or is installed afresh, every root it
//! holds becomes a sealed slot, so nothing left behind is taken for the writer and a later
//! restore starts from an ordinary slot. Every receive stops before the slots are read, so
//! each slot is judged as it will stay. A Volume whose receive will not stop is left as it
//! is and named stuck; a Volume whose demote fails is named with its reason. The daemon
//! forgets every Volume the departure changed before it fails on the rest, as a retry
//! answers nothing for those.
//!
//! A slot is destroyed only on positive evidence that a writer elsewhere held its newest
//! point: a mirror pull that received that point marks the slot pulled with its guid. A
//! departure snapshot, a seed, a promote, a cut or an epoch keeps a slot even so, and each
//! writer path clears the pulled mark before it sets its own. Every other slot is kept, so
//! a state the departure cannot tell apart leaks rather than loses data. That leak is paid
//! by every mirror v0.3.0-beta.2 or earlier refreshed last: it carries no pulled mark, and
//! sync pulls only when the writer has a newer point, so a mirror of an idle Volume
//! survives the departure. A slot with no snapshot holds only a resumable receive that
//! never completed, so it holds no point and a demote destroys it.
//!
//! A departure's own marks claim its snapshot only for a root this Machine still wrote. A
//! Baton pass or Retire leaves the old holder's root read-only, its point gone to the
//! Baton's holder, so that root departs as a kept slot nothing here or elsewhere promotes
//! on this Machine's word.
//!
//! A seal is a departure that keeps every mirror: a Machine installing afresh or
//! enrolling again (#3591) cannot tell whether a copy elsewhere still holds what its
//! mirror holds, so it seals its roots and leaves every mirror where it is.

use std::collections::BTreeSet;

use crate::{
    dataset_layout::DatasetLayout,
    machine_pool::{MachinePool, Need, Read},
};
use axum::{Json, extract::State};
use ployz_core::{DepartureFailure, RpcError, StorageDeparture};
use ployz_decide::volume_handoff::{FrozenRoot, departure_owns};

use super::{
    Dataset, VolumeName, VolumeStorage,
    marks::{Mark, Write},
    storage::Holds,
};

/// Prefix of the snapshot a departure takes on each root before demoting it.
pub(super) const DEPARTURE_SNAPSHOT_PREFIX: &str = "dep-";

enum Departure<'datasets> {
    Root(&'datasets Dataset),
    RootBesideEmptySlot(&'datasets Dataset),
    RootBesideMirror,
    UnsealedSlot(&'datasets Dataset),
    Departed,
    Mirror,
}

/// What a departure does with a received mirror.
#[derive(Clone, Copy)]
enum Mirrors {
    Destroy,
    Keep,
}

impl VolumeStorage {
    /// Demotes every root to a slot and destroys every received mirror, except where a copy
    /// would not stop. Answers the names it changed, for the daemon to forget in Docker,
    /// the names it left, and the names whose demote failed. A failure stops only its own
    /// Volume: a retry answers nothing for a Volume this run changed, so the daemon must
    /// learn of it now.
    async fn demote_all(
        &self,
        now_unix_seconds: i64,
        mirrors: Mirrors,
    ) -> super::Result<StorageDeparture> {
        let held = self.admit_mutation().await?;
        let _pool_guard = self.pool.lock_mutation().await?;
        // The seal covers the Pool this Machine knows is its own. One it held but can't
        // tell apart now may hold a root that would come back as a writer, so the
        // departure fails rather than leave it unsealed.
        let pool = match self.pool.read(Need::Seal).await? {
            Read::Unheld => return Ok(StorageDeparture::default()),
            Read::Pool { pool, .. } => pool,
            Read::Unproven(why) => {
                return Err(format!("this Server's Volumes can't be sealed, since {why}").into());
            }
        };
        // Every receive starts under admission, so once these stop only this departure
        // changes a slot until it ends. A stuck receive may still write, so its Volume is
        // not judged.
        let stuck = self.receives.stop_all(self.stop_deadline).await;
        if !stuck.is_empty() {
            tracing::warn!(stuck = %stuck.join(", "), deadline = ?self.stop_deadline, "copies did not stop; leaving their Volumes");
        }
        let datasets = self.complete_datasets(&pool).await?;
        let names = datasets
            .iter()
            .filter_map(|dataset| DatasetLayout::of(&pool).place(&dataset.name).volume())
            .filter(|name| !stuck.iter().any(|stuck| stuck == name))
            .collect::<BTreeSet<&str>>()
            .into_iter()
            .map(|name| name.parse::<VolumeName>().map_err(super::PluginError::from))
            .collect::<super::Result<Vec<_>>>()?;
        let mut departure = StorageDeparture {
            stuck: stuck
                .iter()
                .map(|name| departed_name(name))
                .collect::<super::Result<_>>()?,
            ..StorageDeparture::default()
        };
        for name in names {
            let departed = name.wire();
            match self
                .demote_copy(&held, &pool, &name, now_unix_seconds, mirrors)
                .await
            {
                Ok(true) => departure.demoted.push(departed),
                Ok(false) => {}
                Err(error) => {
                    tracing::warn!(%name, %error, "could not demote a Volume");
                    departure.failed.push(DepartureFailure {
                        name: departed,
                        reason: error.to_string(),
                    });
                }
            }
        }
        self.drop_empty_mirror_root(&pool).await;
        Ok(departure)
    }

    /// Destroys `<pool>/ployz-mirror` once no slot is left in it, so a departed Machine
    /// holds no mirror dataset at all. [`Self::ensure_mirror_root`] makes it again for the
    /// next slot, and a slot made meanwhile keeps it. The root holds no data, so a
    /// failure here only leaves it behind; the departure's answer stands.
    async fn drop_empty_mirror_root(&self, pool: &MachinePool) {
        let mirror_root = DatasetLayout::of(pool).mirror_root();
        let children = format!("{mirror_root}/");
        let datasets = match self.datasets(pool).await {
            Ok(datasets) => datasets,
            Err(error) => {
                tracing::warn!(%error, "could not list the mirror root to drop it");
                return;
            }
        };
        if !datasets.iter().any(|dataset| dataset.name == mirror_root)
            || datasets
                .iter()
                .any(|dataset| dataset.name.starts_with(&children))
        {
            return;
        }
        if let Err(error) = self.destroy(&mirror_root, Holds::Nothing).await {
            tracing::warn!(%error, %mirror_root, "left the empty mirror root in place");
        }
    }

    /// Turns `name`'s root into a sealed slot, or destroys `name`'s received mirror unless
    /// `mirrors` keeps it. Answers whether it changed anything. It lists the datasets
    /// afresh, as an earlier Volume's demote may have made the mirror root.
    async fn demote_copy(
        &self,
        held: &super::storage::HeldMutation,
        pool: &MachinePool,
        name: &VolumeName,
        now_unix_seconds: i64,
        mirrors: Mirrors,
    ) -> super::Result<bool> {
        // A root missing from a cut listing would stay unsealed, so only a finished one reads.
        let datasets = self.complete_datasets(pool).await?;
        let demoted = match self.departure(pool, &datasets, name).await? {
            Departure::Root(root) | Departure::RootBesideEmptySlot(root) => {
                self.freeze_root(root, name, now_unix_seconds).await?;
                self.park_root_in_slot(held, pool, &datasets, name, root)
                    .await?;
                self.seal_fs(&DatasetLayout::of(pool).slot_fs(name)).await?;
                true
            }
            Departure::RootBesideMirror => {
                return Err(format!(
                    "Volume {name} has both a writer root and a slot holding a copy, which no ployz step makes; remove one by hand before departing"
                )
                .into());
            }
            Departure::UnsealedSlot(fs) => {
                self.seal_fs(&fs.name).await?;
                true
            }
            Departure::Departed => false,
            Departure::Mirror => match mirrors {
                Mirrors::Destroy => {
                    self.discard_slot(&DatasetLayout::of(pool).slot_parent(name), name)
                        .await?;
                    self.receives.forget(name);
                    true
                }
                Mirrors::Keep => {
                    tracing::warn!(%name, "kept this Volume's mirror; remove it with `ployz volume mirror rm` once it is not the last copy");
                    false
                }
            },
        };
        Ok(demoted)
    }

    async fn departure<'datasets>(
        &self,
        pool: &MachinePool,
        datasets: &'datasets [Dataset],
        name: &VolumeName,
    ) -> super::Result<Departure<'datasets>> {
        let root = Self::dataset(datasets, pool, name)?;
        let slot = Self::slot(datasets, pool, name);
        let fs = Self::slot_fs(datasets, pool, name);
        let Some(root) = root else {
            return Ok(match fs {
                Some(fs) if self.written_here(&fs.name).await? => {
                    if fs.readonly {
                        Departure::Departed
                    } else {
                        Departure::UnsealedSlot(fs)
                    }
                }
                _ => Departure::Mirror,
            });
        };
        Ok(match (slot, fs) {
            (_, Some(_)) => Departure::RootBesideMirror,
            (Some(_), None) => Departure::RootBesideEmptySlot(root),
            (None, None) => Departure::Root(root),
        })
    }

    /// Whether the slot's copy may be the only one. Only a mirror pull marks a slot
    /// pulled, once its receive made a snapshot a writer elsewhere had made, and that is
    /// the only evidence a departure or a seed destroys on: every slot without it is
    /// kept, so a state no release before the mark could tell apart leaks rather than
    /// loses data. A departure snapshot or a seed, promote, cut or epoch mark keeps a slot
    /// even so, as each describes a point this Machine may alone hold. A slot with no
    /// snapshot at all holds only a receive that never completed, which every receive
    /// makes resumable with `-s`, so it holds no point at all.
    pub(super) async fn written_here(&self, fs: &str) -> super::Result<bool> {
        if self.marked_written_here(fs).await? {
            return Ok(true);
        }
        let Some(newest) = self.newest_guid(fs).await? else {
            return Ok(false);
        };
        Ok(self.marks(fs).pulled_local().await? != Some(newest))
    }

    pub(super) async fn departed_here(&self, fs: &str) -> super::Result<bool> {
        let Some(newest) = self.newest_guid(fs).await? else {
            return Ok(false);
        };
        Ok(self.marks(fs).local(Mark::Departed).await? == Some(newest))
    }

    /// Whether a departure snapshot or a seed, promote, cut or epoch mark says the slot
    /// holds a point this Machine may alone hold.
    async fn marked_written_here(&self, fs: &str) -> super::Result<bool> {
        if self
            .snapshot_names(fs)
            .await?
            .iter()
            .filter_map(|snapshot| snapshot.split_once('@'))
            .any(|(_, point)| point.starts_with(DEPARTURE_SNAPSHOT_PREFIX))
        {
            return Ok(true);
        }
        self.marks(fs).holds_alone().await
    }

    /// Snapshots the root for its slot. The snapshot keeps the slot whoever owns its point;
    /// the marks that claim the point go on only where [`departure_owns`] says this Server
    /// made it, and a root claiming nothing loses any stale claim it carried.
    async fn freeze_root(
        &self,
        root: &Dataset,
        name: &VolumeName,
        now_unix_seconds: i64,
    ) -> super::Result<()> {
        root.require_provisioned(name)?;
        let marks = self.marks(&root.name);
        // A writable root owns its point whatever it carries, so only a read-only one is read.
        let owns = departure_owns(FrozenRoot {
            readonly: root.readonly,
            cut: root.readonly && marks.is_set(Mark::Cut).await?,
            unregistered: root.readonly && marks.unregistered().await?,
        });
        if !owns {
            for mark in [Mark::Frozen, Mark::Departed] {
                marks.drop_local(mark).await?;
            }
        }
        if root.mounted {
            self.zfs(&["unmount", &root.name]).await?;
        }
        for snapshot in self.snapshot_names(&root.name).await? {
            if snapshot
                .split_once('@')
                .is_some_and(|(_, name)| name.starts_with(DEPARTURE_SNAPSHOT_PREFIX))
            {
                self.zfs(&["destroy", &snapshot]).await?;
            }
        }
        let snapshot = format!(
            "{}@{DEPARTURE_SNAPSHOT_PREFIX}{now_unix_seconds}",
            root.name
        );
        self.zfs(&["snapshot", &snapshot]).await?;
        if !owns {
            return Ok(());
        }
        let guid = self
            .snapshot_listed(&root.name)
            .await?
            .into_iter()
            .find(|(name, _, _)| format!("{}@{name}", root.name) == snapshot)
            .map(|(_, guid, _)| guid.get().to_string())
            .ok_or_else(|| {
                super::PluginError::from(format!("{snapshot} is missing after its snapshot"))
            })?;
        marks
            .apply(&[Write::Set(Mark::Frozen, guid.clone())])
            .await?;
        if marks.local(Mark::Arrived).await?.is_some() {
            return Ok(());
        }
        marks.apply(&[Write::Set(Mark::Departed, guid)]).await?;
        Ok(())
    }

    async fn seal_fs(&self, fs: &str) -> super::Result<()> {
        self.zfs(&["set", "readonly=on", fs]).await?;
        Ok(())
    }
}

pub(super) async fn demote(
    State(storage): State<VolumeStorage>,
) -> Json<Result<StorageDeparture, RpcError>> {
    let now = chrono::Utc::now().timestamp();
    Json(
        storage
            .demote_all(now, Mirrors::Destroy)
            .await
            .map_err(RpcError::from),
    )
}

/// A departure that keeps every mirror; see the module doc.
pub(super) async fn seal(
    State(storage): State<VolumeStorage>,
) -> Json<Result<StorageDeparture, RpcError>> {
    let now = chrono::Utc::now().timestamp();
    Json(
        storage
            .demote_all(now, Mirrors::Keep)
            .await
            .map_err(RpcError::from),
    )
}

fn departed_name(name: &str) -> super::Result<ployz_core::DockerVolumeName> {
    name.parse()
        .map_err(|error| format!("invalid Volume name {name:?}: {error}").into())
}
