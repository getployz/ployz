//! The snapshots a Server takes of its Volumes' writer roots, and the ones it lets go, as
//! [`ployz_decide::snapshots`] decides: a take a Baton pass, a person or a Deploy asks for,
//! and the Volume loop's hour, which takes an Hourly snapshot of each root written since
//! its newest and prunes every root as the Pool's room calls for.
//!
//! A take syncs the root's filesystem before the snapshot, so a snapshot after a stop holds
//! every write the stopped Container made. Only snapshots named by a kind are ever pruned,
//! and never a root's newest, a held one or a point the caller names.

use axum::{Json, extract::State};
use ployz_core::{Namespace, PreviewNamespace, RpcError, SnapshotGuid};
use ployz_decide::snapshots::{
    self, Kind, Listed, Pressure, pool_pressure, prune, takes, volume_over,
};

use super::{Dataset, PluginError, Result, VolumeName, VolumeStorage};
use crate::{
    dataset_layout::DatasetLayout,
    machine_pool::MachinePool,
    volume_copy::{SnapshotTakeRequest, SnapshotTickRequest, SnapshotTicked, TakenSnapshot},
};

pub(super) async fn take(
    State(storage): State<VolumeStorage>,
    Json(request): Json<SnapshotTakeRequest>,
) -> Json<std::result::Result<TakenSnapshot, RpcError>> {
    Json(
        storage
            .take_snapshot(&request)
            .await
            .map_err(RpcError::from),
    )
}

pub(super) async fn tick(
    State(storage): State<VolumeStorage>,
    Json(request): Json<SnapshotTickRequest>,
) -> Json<std::result::Result<SnapshotTicked, RpcError>> {
    Json(
        storage
            .snapshot_tick(&request)
            .await
            .map_err(RpcError::from),
    )
}

/// Flush what the root's filesystem holds in memory, so the snapshot after holds every write
/// a stopped Container made.
fn sync_filesystem(mountpoint: &str) -> Result<()> {
    rustix::fs::open(
        mountpoint,
        rustix::fs::OFlags::RDONLY | rustix::fs::OFlags::DIRECTORY | rustix::fs::OFlags::CLOEXEC,
        rustix::fs::Mode::empty(),
    )
    .and_then(|directory| rustix::fs::syncfs(&directory))
    .map_err(|error| {
        PluginError::from(format!(
            "couldn't sync the filesystem at {mountpoint}: {error}"
        ))
    })
}

/// Whether the Volume belongs to a preview: its Docker name starts with a preview's
/// Namespace.
fn preview(name: &VolumeName) -> bool {
    name.to_string()
        .split_once('_')
        .and_then(|(namespace, _)| Namespace::parse(namespace).ok())
        .is_some_and(|namespace| PreviewNamespace::of(&namespace).is_some())
}

/// A root's snapshots, newest first.
struct Root<'a> {
    dataset: &'a Dataset,
    name: VolumeName,
    pressure: Pressure,
}

impl VolumeStorage {
    async fn take_snapshot(&self, request: &SnapshotTakeRequest) -> Result<TakenSnapshot> {
        let name = VolumeName::try_from(&request.name).map_err(PluginError::from)?;
        let (_held, _installation) = self.admit_mutation().await?;
        let pool = self
            .pool
            .one_usable()
            .await?
            .ok_or_else(|| PluginError::from("this Server has no Machine Pool".to_owned()))?;
        let datasets = self.datasets(&pool).await?;
        let dataset = VolumeStorage::dataset(&datasets, &pool, &name)?.ok_or_else(|| {
            PluginError::from(format!("Volume {name} has no writer root on this Server"))
        })?;
        let root = Root {
            dataset,
            pressure: pool_pressure(pool_used(&pool), pool.size_bytes().get()),
            name,
        };
        let mut taken = None;
        if let Some(snapshot) = &request.snapshot {
            let kind = Kind::of(snapshot).ok_or_else(|| {
                PluginError::from(format!("{snapshot:?} isn't a snapshot name Ployz gives"))
            })?;
            taken = self.take_named(&root, kind, snapshot).await?;
        }
        self.prune_root(&root, &request.keep).await?;
        Ok(TakenSnapshot {
            taken,
            newest: self
                .listed(&root.dataset.name)
                .await?
                .first()
                .map(|s| s.point),
        })
    }

    /// Takes `snapshot` of `root` when absent and its kind is taken under the Pool's room,
    /// and answers its GUID; a resend answers the one already taken.
    async fn take_named(
        &self,
        root: &Root<'_>,
        kind: Kind,
        snapshot: &str,
    ) -> Result<Option<SnapshotGuid>> {
        let listed = self.listed(&root.dataset.name).await?;
        if let Some(found) = listed.iter().find(|listed| listed.name == snapshot) {
            return Ok(Some(found.point));
        }
        if !takes(kind, root.pressure, preview(&root.name)) {
            return Ok(None);
        }
        if root.dataset.mounted {
            sync_filesystem(&root.dataset.mountpoint)?;
        }
        self.zfs(&["snapshot", &format!("{}@{snapshot}", root.dataset.name)])
            .await?;
        Ok(self
            .listed(&root.dataset.name)
            .await?
            .into_iter()
            .find(|listed| listed.name == snapshot)
            .map(|listed| listed.point))
    }

    async fn snapshot_tick(&self, request: &SnapshotTickRequest) -> Result<SnapshotTicked> {
        let hourly = snapshots::name(Kind::Hourly, &request.hour)
            .ok_or_else(|| PluginError::from(format!("{:?} isn't an hour", request.hour)))?;
        let (_held, _installation) = self.admit_mutation().await?;
        let Some(pool) = self.pool.one_usable().await? else {
            return Ok(SnapshotTicked::default());
        };
        let datasets = self.datasets(&pool).await?;
        let layout = DatasetLayout::of(&pool);
        let pressure = pool_pressure(pool_used(&pool), pool.size_bytes().get());
        let mut ticked = SnapshotTicked::default();
        for dataset in &datasets {
            let Some(name) = layout
                .place(&dataset.name)
                .writer_root()
                .and_then(|name| name.parse::<VolumeName>().ok())
            else {
                continue;
            };
            let root = Root {
                dataset,
                name,
                pressure,
            };
            let newest = self.listed(&dataset.name).await?.into_iter().next();
            let written = match &newest {
                Some(newest) if newest.name == hourly => false,
                Some(newest) => self.written_since_name(&dataset.name, &newest.name).await?,
                None => true,
            };
            if written
                && self
                    .take_named(&root, Kind::Hourly, &hourly)
                    .await?
                    .is_some()
            {
                ticked.taken.push(format!("{}@{hourly}", dataset.name));
            }
            ticked
                .pruned
                .extend(self.prune_root(&root, &request.keep).await?);
        }
        Ok(ticked)
    }

    /// Destroys what [`prune`] lets `root` go of, and answers what it destroyed.
    async fn prune_root(&self, root: &Root<'_>, keep: &[SnapshotGuid]) -> Result<Vec<String>> {
        let dataset = &root.dataset.name;
        let pressure = match root.pressure {
            Pressure::Calm
                if volume_over(
                    self.used_by_snapshots(dataset).await?,
                    root.dataset.bound().map(std::num::NonZeroU64::get),
                ) =>
            {
                Pressure::Volume
            }
            pressure @ (Pressure::Calm | Pressure::Volume | Pressure::Pool | Pressure::Full) => {
                pressure
            }
        };
        let listed = self.listed(dataset).await?;
        let plan = prune(&listed, keep, pressure, preview(&root.name));
        let mut pruned = Vec::new();
        for snapshot in plan.now {
            self.zfs(&["destroy", &format!("{dataset}@{snapshot}")])
                .await?;
            pruned.push(format!("{dataset}@{snapshot}"));
        }
        for snapshot in plan.for_room {
            let bound = root.dataset.bound().map(std::num::NonZeroU64::get);
            if !volume_over(self.used_by_snapshots(dataset).await?, bound) {
                break;
            }
            self.zfs(&["destroy", &format!("{dataset}@{snapshot}")])
                .await?;
            pruned.push(format!("{dataset}@{snapshot}"));
        }
        Ok(pruned)
    }

    /// `dataset`'s snapshots of any name, newest first, with whether ZFS holds each.
    async fn listed(&self, dataset: &str) -> Result<Vec<Listed<SnapshotGuid>>> {
        let output = self
            .zfs(&[
                "list",
                "-Hp",
                "-t",
                "snapshot",
                "-o",
                "name,guid,userrefs",
                "-S",
                "createtxg",
                "-d",
                "1",
                dataset,
            ])
            .await?;
        output
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| {
                let invalid = || PluginError::from(format!("invalid ZFS snapshot output: {line}"));
                let mut fields = line.split('\t');
                let (Some(full), Some(guid), Some(refs)) =
                    (fields.next(), fields.next(), fields.next())
                else {
                    return Err(invalid());
                };
                let (_, name) = full.split_once('@').ok_or_else(invalid)?;
                Ok(Listed {
                    name: name.to_owned(),
                    point: SnapshotGuid::new(guid.parse().map_err(|_| invalid())?),
                    held: refs.parse::<u64>().map_err(|_| invalid())? > 0,
                })
            })
            .collect()
    }

    async fn used_by_snapshots(&self, dataset: &str) -> Result<u64> {
        let value = self
            .zfs(&["get", "-Hp", "-o", "value", "usedbysnapshots", dataset])
            .await?;
        value.trim().parse().map_err(|_| {
            PluginError::from(format!(
                "{dataset} carries an unreadable usedbysnapshots {value:?}"
            ))
        })
    }

    async fn written_since_name(&self, dataset: &str, snapshot: &str) -> Result<bool> {
        let written = self
            .zfs(&[
                "get",
                "-Hp",
                "-o",
                "value",
                &format!("written@{snapshot}"),
                dataset,
            ])
            .await?;
        Ok(written.trim() != "0")
    }
}

fn pool_used(pool: &MachinePool) -> u64 {
    pool.size_bytes().get().saturating_sub(pool.free_bytes())
}
