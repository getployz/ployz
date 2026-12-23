use axum::{Json, extract::State};
use ployz_core::{DockerVolumeName, Namespace, PreviewNamespace, RpcError, SnapshotGuid};
use ployz_decide::backup::Since;
use ployz_decide::snapshots::{
    self, BackupKeeper, Kind, Listed, Pressure, backup_released, pool_pressure, prune, share_limit,
    spares, takes, volume_over,
};

use super::mirror::Spent;
use super::storage::Commitment;
use super::{Dataset, PluginError, Result, VolumeName, VolumeStorage};
use crate::{
    dataset_layout::DatasetLayout,
    machine_pool::MachinePool,
    volume_copy::{
        BackupKeep, BackupKeepRequest, BackupReleased, BackupSince, BackupSinceRequest,
        BackupSnapRequest, BackupSnapped, SnapshotTakeRequest, SnapshotTickRequest, SnapshotTicked,
        TakenSnapshot,
    },
};

/// How many snapshots one pass deletes while the Pool isn't pressed: about 5 seconds of
/// holding up every other Volume change.
const CALM_PER_PASS: usize = 100;

pub(super) const BACKUP_HOLD: &str = "ployz-backup";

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

pub(super) async fn list(
    State(storage): State<VolumeStorage>,
    Json(request): Json<ployz_core::mirror::ListSnapshotsRequest>,
) -> Json<std::result::Result<ployz_core::mirror::VolumeSnapshots, RpcError>> {
    Json(
        storage
            .snapshot_list(&request)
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

pub(super) async fn backup_snap(
    State(storage): State<VolumeStorage>,
    Json(request): Json<BackupSnapRequest>,
) -> Json<std::result::Result<BackupSnapped, RpcError>> {
    Json(storage.backup_snap(&request).await.map_err(RpcError::from))
}

pub(super) async fn backup_since(
    State(storage): State<VolumeStorage>,
    Json(request): Json<BackupSinceRequest>,
) -> Json<std::result::Result<BackupSince, RpcError>> {
    Json(storage.backup_since(&request).await.map_err(RpcError::from))
}

pub(super) async fn backup_keep(
    State(storage): State<VolumeStorage>,
    Json(request): Json<BackupKeepRequest>,
) -> Json<std::result::Result<BackupReleased, RpcError>> {
    Json(storage.backup_keep(&request).await.map_err(RpcError::from))
}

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

fn preview(name: &VolumeName) -> bool {
    name.to_string()
        .split_once('_')
        .and_then(|(namespace, _)| Namespace::parse(namespace).ok())
        .is_some_and(|namespace| PreviewNamespace::of(&namespace).is_some())
}

struct Root<'a> {
    dataset: &'a Dataset,
    name: VolumeName,
    pressure: Pressure,
}

/// A Pool's room beside what admission set aside for its live Volumes.
struct Room {
    size: u64,
    used: u64,
    committed: u64,
    unmanaged: u64,
    /// A writer has no bound, so nothing is set aside for what it may still write.
    unbounded: bool,
}

impl Room {
    fn of(pool: &MachinePool, datasets: &[Dataset]) -> Result<Self> {
        let commitment = Commitment::of(pool, datasets, 0)?;
        let layout = DatasetLayout::of(pool);
        Ok(Self {
            size: pool.size_bytes().get(),
            used: pool.size_bytes().get().saturating_sub(pool.free_bytes()),
            committed: commitment.bytes,
            unmanaged: commitment.unmanaged_used_bytes,
            unbounded: datasets.iter().any(|dataset| {
                layout.place(&dataset.name).writer_root().is_some() && dataset.bound().is_none()
            }),
        })
    }

    /// Calm while the Pool still holds everything set aside for its live Volumes, however
    /// full it is.
    fn pressure(&self) -> Result<Pressure> {
        let holds = ployz_core::storage_set_aside(self.committed, self.unmanaged)? <= self.size;
        Ok(if holds && !self.unbounded {
            Pressure::Calm
        } else {
            pool_pressure(self.used, self.size)
        })
    }

    fn released(&mut self, bytes: u64) {
        self.used = self.used.saturating_sub(bytes);
        self.unmanaged = self.unmanaged.saturating_sub(bytes);
    }
}

/// What the snapshots of a Pool's writers hold. It counts a destroy at once, which the
/// Pool's own free bytes don't.
fn snapshot_bytes(pool: &MachinePool, datasets: &[Dataset]) -> u64 {
    let layout = DatasetLayout::of(pool);
    datasets
        .iter()
        .filter(|dataset| layout.place(&dataset.name).writer_root().is_some())
        .map(|dataset| dataset.used_bytes - dataset.active_used_bytes)
        .fold(0, u64::saturating_add)
}

impl VolumeStorage {
    async fn take_snapshot(&self, request: &SnapshotTakeRequest) -> Result<TakenSnapshot> {
        let name = VolumeName::try_from(&request.name).map_err(PluginError::from)?;
        let _held = self.admit_mutation().await?;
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
            pressure: Room::of(&pool, &datasets)?.pressure()?,
            name,
        };
        let mut taken = None;
        if let Some(snapshot) = &request.snapshot {
            let kind = Kind::of(snapshot).ok_or_else(|| {
                PluginError::from(format!("{snapshot:?} isn't a snapshot name Ployz gives"))
            })?;
            taken = self.take_named(&root, kind, snapshot).await?;
        }
        self.prune_root(&root, &request.keep, CALM_PER_PASS).await?;
        let listed = self.listed(&root.dataset.name).await?;
        let mut unwritten = None;
        let mut written_after_kept = Vec::new();
        for kept in listed.iter().filter(|s| request.keep.contains(&s.point)) {
            if self
                .written_since_name(&root.dataset.name, &kept.name)
                .await?
            {
                written_after_kept.push(kept.point);
            } else {
                unwritten = unwritten.or(Some(kept.point));
            }
        }
        let newest = unwritten.or_else(|| listed.first().map(|s| s.point));
        Ok(TakenSnapshot {
            taken,
            newest,
            unwritten,
            written_after_kept,
        })
    }

    async fn backup_snap(&self, request: &BackupSnapRequest) -> Result<BackupSnapped> {
        let snapshot = backup_name(request.upload);
        let name = VolumeName::try_from(&request.name).map_err(PluginError::from)?;
        let _held = self.admit_mutation().await?;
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
            pressure: Room::of(&pool, &datasets)?.pressure()?,
            name,
        };
        let guid = self.take_named(&root, Kind::Backup, &snapshot).await?;
        let origin = match guid {
            Some(_) => {
                self.hold_backup(&dataset.name, &snapshot).await?;
                self.point(&dataset.name, &snapshot).await?.origin
            }
            None => None,
        };
        Ok(BackupSnapped {
            dataset: dataset.name.clone(),
            guid,
            origin,
            bound: dataset.refquota,
        })
    }

    async fn backup_since(&self, request: &BackupSinceRequest) -> Result<BackupSince> {
        let name = VolumeName::try_from(&request.name).map_err(PluginError::from)?;
        let elsewhere = || BackupSince {
            since: vec![Since::Elsewhere; request.points.len()],
        };
        let Some(pool) = self.pool.one_usable().await? else {
            return Ok(elsewhere());
        };
        let datasets = self.datasets(&pool).await?;
        let Some(dataset) = VolumeStorage::dataset(&datasets, &pool, &name)? else {
            return Ok(elsewhere());
        };
        let listed = self.listed(&dataset.name).await?;
        let mut since = Vec::with_capacity(request.points.len());
        for point in &request.points {
            let snapshot = backup_name(point.upload);
            let here = listed
                .iter()
                .any(|listed| listed.name == snapshot && listed.point.get() == point.guid);
            since.push(if !here {
                Since::Elsewhere
            } else if self.written_since_name(&dataset.name, &snapshot).await? {
                Since::Written
            } else {
                Since::Quiet
            });
        }
        Ok(BackupSince { since })
    }

    async fn backup_keep(&self, request: &BackupKeepRequest) -> Result<BackupReleased> {
        let _held = self.admit_mutation().await?;
        let Some(pool) = self.pool.one_usable().await? else {
            return Ok(BackupReleased::default());
        };
        let datasets = self.datasets(&pool).await?;
        let mut writing = Vec::new();
        for kept in &request.writing {
            let name = VolumeName::try_from(&kept.name).map_err(PluginError::from)?;
            if let Some(dataset) = VolumeStorage::dataset(&datasets, &pool, &name)? {
                let keep: Option<Vec<String>> = match &kept.keep {
                    BackupKeep::Unread => None,
                    BackupKeep::Listed(uploads) => {
                        Some(uploads.iter().map(|upload| backup_name(*upload)).collect())
                    }
                };
                writing.push((dataset.name.clone(), keep));
            }
        }
        let mut absent = Vec::new();
        for dataset in &datasets {
            let listed = self.listed(&dataset.name).await?;
            let keeper = match writing.iter().find(|(name, _)| *name == dataset.name) {
                Some((_, Some(keep))) => BackupKeeper::Keeps(keep),
                Some((_, None)) => BackupKeeper::Unread,
                None => {
                    let held = BackupKeeper::NotWrittenHere {
                        absent_last_pass: true,
                    };
                    if !backup_released(&listed, held).is_empty() {
                        absent.push(dataset.name.clone());
                    }
                    BackupKeeper::NotWrittenHere {
                        absent_last_pass: request.absent_before.contains(&dataset.name),
                    }
                }
            };
            for snapshot in backup_released(&listed, keeper) {
                if self.backup_held(&dataset.name, snapshot).await? {
                    self.zfs(&[
                        "release",
                        BACKUP_HOLD,
                        &format!("{}@{snapshot}", dataset.name),
                    ])
                    .await?;
                }
            }
        }
        Ok(BackupReleased { absent })
    }

    async fn hold_backup(&self, dataset: &str, snapshot: &str) -> Result<()> {
        if !self.backup_held(dataset, snapshot).await? {
            self.zfs(&["hold", BACKUP_HOLD, &format!("{dataset}@{snapshot}")])
                .await?;
        }
        Ok(())
    }

    async fn backup_held(&self, dataset: &str, snapshot: &str) -> Result<bool> {
        if !self
            .listed(dataset)
            .await?
            .iter()
            .any(|listed| listed.name == snapshot)
        {
            return Ok(false);
        }
        let holds = self
            .zfs(&["holds", "-H", &format!("{dataset}@{snapshot}")])
            .await?;
        Ok(holds
            .lines()
            .any(|line| line.split('\t').nth(1) == Some(BACKUP_HOLD)))
    }

    async fn snapshot_list(
        &self,
        request: &ployz_core::mirror::ListSnapshotsRequest,
    ) -> Result<ployz_core::mirror::VolumeSnapshots> {
        use ployz_core::mirror::{ListedSnapshot, SnapshotKind};
        let name = VolumeName::try_from(&request.name).map_err(PluginError::from)?;
        let pool = self
            .pool
            .one_usable()
            .await?
            .ok_or_else(|| PluginError::from("this Server has no Machine Pool".to_owned()))?;
        let datasets = self.datasets(&pool).await?;
        let dataset = VolumeStorage::dataset(&datasets, &pool, &name)?.ok_or_else(|| {
            PluginError::from(format!("Volume {name} has no writer root on this Server"))
        })?;
        let output = self
            .zfs(&[
                "list",
                "-Hp",
                "-t",
                "snapshot",
                "-o",
                "name,guid,creation,used",
                "-S",
                "createtxg",
                "-d",
                "1",
                &dataset.name,
            ])
            .await?;
        let mut snapshots = Vec::new();
        for line in output.lines().filter(|line| !line.trim().is_empty()) {
            let invalid = || PluginError::from(format!("invalid ZFS snapshot output: {line}"));
            let mut fields = line.split('\t');
            let (Some(full), Some(guid), Some(created), Some(used), None) = (
                fields.next(),
                fields.next(),
                fields.next(),
                fields.next(),
                fields.next(),
            ) else {
                return Err(invalid());
            };
            let Some((_, snapshot)) = full.split_once('@') else {
                return Err(invalid());
            };
            let kind = match Kind::of(snapshot) {
                Some(Kind::Hourly) => SnapshotKind::Hourly,
                Some(Kind::Pass) => SnapshotKind::BeforeDeploy,
                Some(Kind::Asked) => SnapshotKind::Asked,
                Some(Kind::Manual) => SnapshotKind::Manual,
                Some(Kind::Backup) | None => continue,
            };
            snapshots.push(ListedSnapshot {
                snapshot: snapshot.to_owned(),
                guid: SnapshotGuid::new(guid.parse().map_err(|_| invalid())?),
                kind,
                created_unix_seconds: created.parse().map_err(|_| invalid())?,
                used_bytes: used.parse().map_err(|_| invalid())?,
            });
        }
        Ok(ployz_core::mirror::VolumeSnapshots { snapshots })
    }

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
        let _held = self.admit_mutation().await?;
        let Some(pool) = self.pool.one_usable().await? else {
            return Ok(SnapshotTicked::default());
        };
        let datasets = self.datasets(&pool).await?;
        let layout = DatasetLayout::of(&pool);
        let mut room = Room::of(&pool, &datasets)?;
        let pressure = room.pressure()?;
        let mut left = match pressure {
            Pressure::Calm | Pressure::Volume => CALM_PER_PASS,
            Pressure::Pool | Pressure::Full => usize::MAX,
        };
        let mut ticked = SnapshotTicked::default();
        for dataset in &datasets {
            let Some(name) = layout
                .place(&dataset.name)
                .writer_root()
                .and_then(|name| name.parse::<VolumeName>().ok())
            else {
                continue;
            };
            if dataset.bound().is_some_and(|bound| {
                u128::from(dataset.referenced_bytes) * 10 >= u128::from(bound.get()) * 9
            }) {
                ticked.nearly_full.push(name.to_string());
            }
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
            let pruned = self.prune_root(&root, &request.keep, left).await?;
            left = left.saturating_sub(pruned.len());
            ticked.pruned.extend(pruned);
        }
        let after = snapshot_bytes(&pool, &self.datasets(&pool).await?);
        room.released(snapshot_bytes(&pool, &datasets).saturating_sub(after));
        self.prune_pool(&pool, &datasets, room, &request.keep, &mut ticked)
            .await?;
        Ok(ticked)
    }

    /// Deletes snapshots of a pressed Pool's Volumes, one at a time in the order of
    /// [`spares`], until the Pool holds what is set aside for its live Volumes. The points
    /// Mirrors hold go before the last ones, a Volume's newest and those a person took. It stops
    /// at one still being sent, so the daemon ends that send and asks again.
    async fn prune_pool(
        &self,
        pool: &MachinePool,
        datasets: &[Dataset],
        mut room: Room,
        keep: &[SnapshotGuid],
        ticked: &mut SnapshotTicked,
    ) -> Result<()> {
        if room.pressure()? == Pressure::Calm {
            return Ok(());
        }
        let layout = DatasetLayout::of(pool);
        let mut writers = Vec::new();
        let mut listed = Vec::new();
        for dataset in datasets {
            if layout.place(&dataset.name).writer_root().is_some() {
                writers.push(dataset.name.as_str());
                listed.push(self.listed(&dataset.name).await?);
            }
        }
        let mut mirroring = writers.clone();
        let spares = spares(&listed, keep).into_iter().map(Some);
        for spare in spares.chain([None]) {
            while spare
                .as_ref()
                .is_none_or(|spare| !spare.goes(Pressure::Pool))
                && room.pressure()? == Pressure::Full
                && let Some(dataset) = mirroring.last()
            {
                let before = self.used_by_snapshots(dataset).await?;
                match self.spend_mirror_point(dataset).await {
                    Ok(Some(Spent::Gone { point, renewed })) => {
                        let after = self.used_by_snapshots(dataset).await?;
                        room.released(before.saturating_sub(after));
                        ticked.pruned.push(point);
                        if renewed {
                            mirroring.pop();
                        }
                    }
                    Ok(Some(Spent::Sending)) => {
                        ticked.sending = (layout.place(dataset).writer_root())
                            .and_then(|name| DockerVolumeName::parse(name).ok());
                        return Ok(());
                    }
                    Ok(None) => drop(mirroring.pop()),
                    Err(error) => {
                        tracing::warn!(%error, dataset, "couldn't let go of a mirror's point in a full pool");
                        mirroring.pop();
                    }
                }
            }
            let Some(spare) = spare else { break };
            if !spare.goes(room.pressure()?) {
                break;
            }
            let Some(dataset) = writers.get(spare.volume) else {
                continue;
            };
            let before = self.used_by_snapshots(dataset).await?;
            let snapshot = format!("{dataset}@{}", spare.name);
            if let Err(error) = self.zfs(&["destroy", &snapshot]).await {
                tracing::warn!(%error, snapshot, "couldn't delete a snapshot of a full pool");
                continue;
            }
            room.released(before.saturating_sub(self.used_by_snapshots(dataset).await?));
            ticked.pruned.push(snapshot);
        }
        Ok(())
    }

    /// Deletes at most `at_most` of the snapshots `root` keeps no longer, the oldest first.
    async fn prune_root(
        &self,
        root: &Root<'_>,
        keep: &[SnapshotGuid],
        at_most: usize,
    ) -> Result<Vec<String>> {
        let dataset = &root.dataset.name;
        let now = self.now_seconds();
        let limit = match root.dataset.bound() {
            Some(bound) => {
                let shrunk = self.marks(dataset).shrunk().await?;
                Some(share_limit(bound.get(), shrunk, now))
            }
            None => None,
        };
        let pressure = if volume_over(self.used_by_snapshots(dataset).await?, limit) {
            Pressure::Volume
        } else {
            root.pressure
        };
        let listed = self.listed(dataset).await?;
        let plan = prune(&listed, keep, pressure, preview(&root.name), now);
        let mut pruned = Vec::new();
        for snapshot in plan.now.into_iter().take(at_most) {
            self.zfs(&["destroy", &format!("{dataset}@{snapshot}")])
                .await?;
            pruned.push(format!("{dataset}@{snapshot}"));
        }
        for snapshot in plan.for_room {
            if pruned.len() >= at_most
                || !volume_over(self.used_by_snapshots(dataset).await?, limit)
            {
                break;
            }
            self.zfs(&["destroy", &format!("{dataset}@{snapshot}")])
                .await?;
            pruned.push(format!("{dataset}@{snapshot}"));
        }
        Ok(pruned)
    }

    pub(super) async fn listed(&self, dataset: &str) -> Result<Vec<Listed<SnapshotGuid>>> {
        let output = self
            .zfs(&[
                "list",
                "-Hp",
                "-t",
                "snapshot",
                "-o",
                "name,guid,creation,userrefs",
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
                let (Some(full), Some(guid), Some(created), Some(refs)) =
                    (fields.next(), fields.next(), fields.next(), fields.next())
                else {
                    return Err(invalid());
                };
                let (_, name) = full.split_once('@').ok_or_else(invalid)?;
                Ok(Listed {
                    name: name.to_owned(),
                    point: SnapshotGuid::new(guid.parse().map_err(|_| invalid())?),
                    created: created.parse().map_err(|_| invalid())?,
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

fn backup_name(upload: u64) -> String {
    snapshots::name(Kind::Backup, &upload.to_string()).expect("a number is a snapshot key")
}
