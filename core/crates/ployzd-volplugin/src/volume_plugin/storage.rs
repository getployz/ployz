//! Durable ZFS Volume storage ownership and mutation admission.

use std::{
    collections::BTreeMap,
    io,
    num::NonZeroU64,
    path::{Path, PathBuf},
    process::Output,
    sync::Arc,
    time::Duration,
};

use crate::{
    dataset_layout::{DatasetLayout, MOUNT_ROOT, Place, SlotAt},
    host_command::{self, Deadline, Exit, Ran},
    machine_pool::MachinePool,
};
use ployz_decide::snapshots::Shrunk;
use tokio::sync::{Mutex, OwnedMutexGuard};

use super::{
    PluginError, Result, VolumeName,
    marks::{Mark, Write},
    origin::Origin,
    pool::{PoolStorage, UnlabeledBacking},
    transfer::{RECEIVE_STALL, STOP_DEADLINE},
};

#[derive(Clone)]
pub(super) struct VolumeStorage {
    pub(super) pool: PoolStorage,
    pub(super) zfs: PathBuf,
    pub(super) mutation: MutationLock,
    pub(super) installation: crate::mutation::MutationGate,
    pub(super) receives: super::transfer::Receives,
    /// Where a writer Machine serves send streams; tests point it at a local server.
    pub(super) send_port: u16,
    pub(super) disconnected: Disconnected,
    pub(super) receive_stall: Duration,
    /// How long a departure waits for every receive to stop. Demote answers within its
    /// 120 s timeout even when ZFS hangs one of them.
    pub(super) stop_deadline: Duration,
    /// Where a rename under a name lists the Containers that mount it.
    pub(super) holders: super::holders::Holders,
    /// Where each Copy step whose Volume was destroyed leaves its tombstone
    /// ([`super::seed`]).
    pub(super) copies: PathBuf,
    /// The wall clock a Copy step's window is read against.
    pub(super) now: Clock,
}

type Disconnected =
    Arc<dyn Fn(ployz_core::ManagementAddress) -> crate::volume_send::Removal + Send + Sync>;

/// A wall clock; tests set the time it reads.
pub(super) type Clock = Arc<dyn Fn() -> ployz_core::authority::Timestamp + Send + Sync>;

/// The directory of Copy tombstones under the plugin's data directory.
const COPIES_DIR: &str = "seed-copies";

/// Bytes a dataset commits the Pool to: a root's `refquota`, or a slot parent's. The
/// slot's `fs` copy carries the same bound and is not counted again.
pub(super) fn committed_bytes(dataset: &Dataset, pool: &str) -> u64 {
    match DatasetLayout::new(pool).place(&dataset.name) {
        Place::Root(_)
        | Place::Slot {
            at: SlotAt::Parent, ..
        } => dataset.refquota,
        Place::Fenced(_) | Place::Slot { .. } | Place::Trash(_) | Place::Outside => 0,
    }
}

/// What a Pool's datasets commit it to once `requested` more bytes are bound, and the
/// Pool bytes no managed dataset accounts for. The one place admission adds bounds up.
pub(super) struct Commitment {
    pub(super) bytes: u64,
    pub(super) requested: u64,
    pub(super) unmanaged_used_bytes: u64,
    /// The part of the unmanaged bytes the Trash's entries hold: admission never grows a
    /// Pool for them ([`VolumeStorage::ensure_pool_capacity`]).
    pub(super) trash_bytes: u64,
}

impl Commitment {
    /// The Pool size that holds the commitment beside `other` bytes. One that asks for no
    /// new room is held to the headroom alone, so a deploy that adds none still runs.
    pub(super) fn pool_size(&self, other: u64) -> Result<u64> {
        if self.requested > 0 {
            return Ok(ployz_core::storage_set_aside(self.bytes, other)?);
        }
        Ok(ployz_core::storage_with_headroom(self.bytes)?
            .checked_add(other)
            .ok_or("Pool occupancy overflows u64")?)
    }

    pub(super) fn of(pool: &MachinePool, datasets: &[Dataset], requested: u64) -> Result<Self> {
        let layout = DatasetLayout::of(pool);
        let committed = datasets
            .iter()
            .filter(|dataset| layout.place(&dataset.name).commits());
        let bytes = committed
            .clone()
            .map(|dataset| committed_bytes(dataset, pool.name()))
            .try_fold(requested, u64::checked_add)
            .ok_or_else(|| PluginError::from("Provisioned Volume commitments overflowed u64"))?;
        let managed_used = committed
            .map(|dataset| dataset.active_used_bytes)
            .try_fold(0u64, u64::checked_add)
            .ok_or("Dataset occupancy overflows u64")?;
        Ok(Self {
            bytes,
            requested,
            unmanaged_used_bytes: pool.used_bytes().saturating_sub(managed_used),
            trash_bytes: Self::trash_of(pool, datasets),
        })
    }

    /// The bytes the Trash's entries of `pool` hold, without the Trash parent's slack.
    pub(super) fn trash_of(pool: &MachinePool, datasets: &[Dataset]) -> u64 {
        let layout = DatasetLayout::of(pool);
        datasets
            .iter()
            .filter(|dataset| matches!(layout.place(&dataset.name), Place::Trash(id) if !id.contains('/')))
            .map(|dataset| dataset.used_bytes)
            .fold(0, u64::saturating_add)
    }
}

/// The plugin's one mutation lock: every storage change runs under it.
#[derive(Clone, Default)]
pub(super) struct MutationLock {
    lock: Arc<Mutex<()>>,
}

pub(super) struct HeldMutation {
    _guard: OwnedMutexGuard<()>,
}

impl MutationLock {
    pub(super) async fn lock(&self) -> HeldMutation {
        HeldMutation {
            _guard: Arc::clone(&self.lock).lock_owned().await,
        }
    }
}

pub(super) enum FirstPool {
    Exists(MachinePool),
    Absent(crate::mutation::MutationGuard),
}

pub(super) enum CapacityAdmission {
    Required,
    Ensured,
}

impl VolumeStorage {
    pub(super) fn new(
        data_dir: impl Into<PathBuf>,
        run_dir: impl Into<PathBuf>,
        disconnected: Disconnected,
    ) -> Self {
        let data_dir = data_dir.into();
        Self {
            disconnected,
            copies: data_dir.join(COPIES_DIR),
            now: Arc::new(ployz_core::authority::Timestamp::now),
            pool: PoolStorage::new("zpool"),
            zfs: "zfs".into(),
            mutation: MutationLock::default(),
            installation: crate::mutation::MutationGate::new(run_dir, data_dir),
            receives: super::transfer::Receives::default(),
            send_port: ployz_core::VOLUME_SEND_PORT,
            receive_stall: RECEIVE_STALL,
            stop_deadline: STOP_DEADLINE,
            holders: super::holders::Holders::Docker,
        }
    }

    #[cfg(test)]
    pub(super) fn with_programs(zpool: impl Into<PathBuf>, zfs: impl Into<PathBuf>) -> Self {
        let zpool = zpool.into();
        let backing = zpool.with_file_name("machine-pool");
        let fixture = zpool
            .parent()
            .expect("test command has a fixture directory")
            .to_owned();
        Self {
            pool: PoolStorage::new(zpool).with_backing(backing),
            zfs: zfs.into(),
            mutation: MutationLock::default(),
            installation: crate::mutation::MutationGate::new(
                fixture.join("admission-run"),
                fixture.join("admission-data"),
            ),
            receives: super::transfer::Receives::default(),
            send_port: ployz_core::VOLUME_SEND_PORT,
            receive_stall: RECEIVE_STALL,
            stop_deadline: STOP_DEADLINE,
            holders: super::holders::Holders::none(),
            disconnected: Arc::new(|_| Box::pin(std::future::pending())),
            copies: fixture.join("admission-data").join(COPIES_DIR),
            now: Arc::new(ployz_core::authority::Timestamp::now),
        }
    }

    pub(super) async fn admit_mutation(&self) -> Result<HeldMutation> {
        let local = self.mutation.lock().await;
        if let Some(call) = host_command::fencing_call(&self.zfs) {
            return Err(PluginError::NotResponding(call));
        }
        Ok(local)
    }

    pub(super) async fn pool_or_gate(&self, unlabeled: UnlabeledBacking) -> Result<FirstPool> {
        if let Some(pool) = self.pool.one_usable().await? {
            return Ok(FirstPool::Exists(pool));
        }
        let gate = self.creation_gate()?;
        if let Some(pool) = self.pool.one_usable().await? {
            return Ok(FirstPool::Exists(pool));
        }
        Ok(match self.pool.recover(unlabeled).await? {
            Some(pool) => FirstPool::Exists(pool),
            None => FirstPool::Absent(gate),
        })
    }

    pub(super) fn creation_gate(&self) -> Result<crate::mutation::MutationGuard> {
        self.installation
            .try_mutation()
            .map_err(|error| PluginError::from(ployz_core::error_chain::inline(&error)))
    }

    pub(super) async fn create_volume(
        &self,
        pool: &MachinePool,
        name: &VolumeName,
        requested: u64,
        admission: CapacityAdmission,
        origin: Origin,
    ) -> Result<()> {
        let datasets = self.datasets(pool).await?;
        let layout = DatasetLayout::of(pool);
        let root = layout.root_parent();
        let volume = layout.root(name);

        if let Some(existing) = Self::dataset(&datasets, pool, name)? {
            existing.require_requested(name, requested)?;
            let marks = self.marks(&existing.name);
            // A root restored from the Trash registers only for the data it holds; a Create
            // for other data changes nothing on it.
            let restored = marks.is_set(Mark::Restored).await?;
            if restored
                && (marks.is_set(Mark::TrashRestoring).await?
                    || self.local_origin(&existing.name, Mark::Origin).await? != origin)
            {
                return Err(PluginError::RestoredForOtherData {
                    name: name.to_string(),
                });
            }
            return if restored {
                self.register_restored(&existing.name).await
            } else {
                Ok(())
            };
        }

        let slot = layout.slot_parent(name);
        if datasets.iter().any(|dataset| dataset.name == slot) {
            return Err(PluginError::from(format!(
                "Volume {name} is held in slot {slot}; promote or restore it before creating it again"
            )));
        }
        // A fenced copy's data moved on; a fresh root under its name here would be a second
        // writer of that Volume.
        let fenced = layout.fenced(name);
        if datasets.iter().any(|dataset| dataset.name == fenced) {
            return Err(PluginError::from(format!(
                "Volume {name} was fenced on this Server for a move ({fenced}); it isn't made again here"
            )));
        }

        // A Container kept from an earlier Volume of this name may still mount it. A fresh
        // root goes under the name only if every such Container expects its origin.
        match self.admit_holders(&name.wire(), origin).await {
            Ok(()) => {}
            Err(super::holders::Unheld::Foreign) => {
                return Err(PluginError::HeldForOtherData {
                    name: name.to_string(),
                });
            }
            Err(super::holders::Unheld::Unlisted(cause)) => {
                return Err(PluginError::HoldersUnlisted {
                    name: name.to_string(),
                    cause,
                });
            }
        }

        if let Some(born) = origin
            && self
                .take_back(pool, &datasets, name, born, requested)
                .await?
        {
            return Box::pin(self.create_volume(pool, name, requested, admission, origin)).await;
        }

        if matches!(admission, CapacityAdmission::Required) {
            self.ensure_commitment(pool, &datasets, requested).await?;
        }

        self.ensure_root(&datasets, &root).await?;
        if matches!(admission, CapacityAdmission::Ensured) {
            // A Pool made now gets its Trash while it has room: a delete is only a rename,
            // and needs none. The daemon's first sweep makes it on a Pool from before.
            self.ensure_trash_parent(pool.name(), &datasets).await?;
        }
        // The first create carries the origin, so no crash leaves a born root unmarked.
        let mut args = vec![
            "create".to_owned(),
            "-o".to_owned(),
            format!("refquota={requested}"),
        ];
        if let Some(origin) = origin {
            args.extend(["-o".to_owned(), format!("{}={origin}", Mark::Origin)]);
        }
        args.push(volume);
        self.zfs(&args.iter().map(String::as_str).collect::<Vec<_>>())
            .await?;
        Ok(())
    }

    pub(super) async fn register_restored(&self, root: &str) -> Result<()> {
        self.finish_promote(root).await?;
        self.marks(root)
            .apply(&[
                super::marks::Write::Inherit(Mark::Restored),
                super::marks::Write::Inherit(Mark::TrashRestored),
            ])
            .await
    }

    /// Grows the Pool, when it can, for `requested` more committed bytes.
    pub(super) async fn ensure_commitment(
        &self,
        pool: &MachinePool,
        datasets: &[Dataset],
        requested: u64,
    ) -> Result<()> {
        self.ensure_pool_capacity(pool, &Commitment::of(pool, datasets, requested)?)
            .await
    }

    /// Raises the bound `dataset` carries from `held` to `wanted`: the difference is
    /// committed to the Pool first, then the one property is written and read back.
    pub(super) async fn grow_bound(
        &self,
        pool: &MachinePool,
        datasets: &[Dataset],
        dataset: &str,
        held: u64,
        wanted: u64,
    ) -> Result<()> {
        self.ensure_commitment(pool, datasets, wanted - held)
            .await?;
        self.set_verified(dataset, "refquota", &wanted.to_string())
            .await
    }

    /// Lowers the bound `held` carries to `wanted`, which releases the difference from the
    /// Pool's commitment. A slot's copy comes down before its parent, so a write that
    /// fails between them leaves the committed bound at or above the copy's. The bound it
    /// held is noted first, so no prune sees the lower one without it.
    pub(super) async fn shrink_bound(
        &self,
        held: &Held<'_>,
        wanted: u64,
        signed: bool,
    ) -> Result<()> {
        let wanted = wanted.to_string();
        let copy = match held {
            Held::Root(root) => Some(*root),
            Held::Slot { fs, .. } => *fs,
        };
        if let Some(copy) = copy {
            let marks = self.marks(&copy.name);
            let before = marks.shrunk().await?;
            let shrunk = Shrunk::of(copy.refquota, before, self.now_seconds(), signed);
            marks
                .apply(&[Write::Set(Mark::Shrunk, shrunk.to_string())])
                .await?;
        }
        if let Held::Slot { fs: Some(fs), .. } = held {
            self.set_verified(&fs.name, "refquota", &wanted).await?;
        }
        self.set_verified(&held.dataset().name, "refquota", &wanted)
            .await
    }

    /// Sets `property` on `dataset` and reads it back in bytes (`-p`): the value ZFS
    /// reports is the one that counts, whatever the write accepted.
    pub(super) async fn set_verified(
        &self,
        dataset: &str,
        property: &str,
        value: &str,
    ) -> Result<()> {
        self.zfs(&["set", &format!("{property}={value}"), dataset])
            .await?;
        let actual = self
            .zfs(&["get", "-Hp", "-o", "value", property, dataset])
            .await?;
        let actual = actual.trim_end_matches('\n');
        if actual == value {
            return Ok(());
        }
        Err(format!("{dataset} has {property}={actual} after setting it to {value}").into())
    }

    pub(super) async fn create_root(&self, root: &str) -> Result<()> {
        self.zfs(&[
            "create",
            "-o",
            "canmount=off",
            "-o",
            "readonly=off",
            "-o",
            &format!("mountpoint={MOUNT_ROOT}"),
            root,
        ])
        .await?;
        Ok(())
    }

    pub(super) async fn mountpoint(&self, name: &VolumeName) -> Result<String> {
        let _guard = self.admit_mutation().await?;
        let _pool_guard = self.pool.lock_mutation().await?;
        let pool = self
            .pool
            .admit(super::pool::UnlabeledBacking::Preserve)
            .await?
            .ok_or("no usable existing Machine Pool")?;
        let datasets = self.datasets(&pool).await?;
        let dataset = Self::dataset(&datasets, &pool, name)?
            .ok_or_else(|| format!("Provisioned Volume {name} does not exist"))?;
        dataset.require_provisioned(name)?;
        dataset.require_not_switching(name)?;
        if self.marks(&dataset.name).is_set(Mark::Restored).await? {
            return Err(PluginError::RestoredUnregistered {
                name: name.to_string(),
            });
        }
        if dataset.mounted {
            return Ok(dataset.mountpoint.clone());
        }
        self.zfs(&["mount", &dataset.name]).await?;
        let datasets = self.datasets(&pool).await?;
        let dataset = Self::dataset(&datasets, &pool, name)?
            .ok_or_else(|| format!("Provisioned Volume {name} disappeared while mounting"))?;
        dataset.require_provisioned(name)?;
        dataset.require_not_switching(name)?;
        if !dataset.mounted {
            return Err(format!("Provisioned Volume {name} did not mount").into());
        }
        Ok(dataset.mountpoint.clone())
    }

    pub(super) async fn one_pool(&self) -> Result<MachinePool> {
        self.pool
            .one_usable()
            .await?
            .ok_or_else(|| "no usable existing Machine Pool".into())
    }

    pub(super) async fn datasets(&self, pool: &MachinePool) -> Result<Vec<Dataset>> {
        Self::parse_datasets(pool, &self.zfs(&dataset_listing(pool)).await?)
    }

    /// [`Self::datasets`] from a listing that ZFS finished, for an answer that says a
    /// dataset is absent.
    pub(super) async fn complete_datasets(&self, pool: &MachinePool) -> Result<Vec<Dataset>> {
        let datasets =
            Self::parse_datasets(pool, &self.zfs_listing(&dataset_listing(pool)).await?)?;
        // A listing of the Pool always holds the Pool's own row, so one without it saw
        // nothing, which is no absence.
        if !datasets.iter().any(|dataset| dataset.name == pool.name()) {
            return Err(format!(
                "zfs list -r {} printed no row for the Pool itself",
                pool.name()
            )
            .into());
        }
        Ok(datasets)
    }

    fn parse_datasets(pool: &MachinePool, output: &str) -> Result<Vec<Dataset>> {
        output
            .lines()
            .map(|line| Dataset::parse(line, pool.name()))
            .collect()
    }

    pub(super) fn dataset<'datasets>(
        datasets: &'datasets [Dataset],
        pool: &MachinePool,
        name: &VolumeName,
    ) -> Result<Option<&'datasets Dataset>> {
        let layout = DatasetLayout::of(pool);
        let root_name = layout.root_parent();
        let root = datasets.iter().find(|dataset| dataset.name == root_name);
        if let Some(root) = root {
            root.require_mountpoint(MOUNT_ROOT)?;
            root.require_writable()?;
        }

        let requested = layout.root(name);
        let descendant_prefix = format!("{requested}/");
        if let Some(dataset) = datasets
            .iter()
            .find(|dataset| dataset.name.starts_with(&descendant_prefix))
        {
            return Err(format!(
                "ZFS dataset {} is a descendant of Provisioned Volume {name}; remove it before retrying",
                dataset.name
            )
            .into());
        }
        let dataset = datasets.iter().find(|dataset| dataset.name == requested);
        if dataset.is_some() && root.is_none() {
            return Err(format!("ZFS did not report managed root dataset {root_name}").into());
        }
        Ok(dataset)
    }

    pub(super) async fn exists(&self, dataset: &str) -> Result<bool> {
        let names = self
            .zfs_listing(&["list", "-H", "-o", "name", "-t", "filesystem"])
            .await?;
        Ok(names.lines().any(|name| name == dataset))
    }

    /// Runs `zfs` with `args`. It refuses a `destroy` of a filesystem: data leaves through
    /// the Trash ([`super::trash`]), and the few datasets that hold none go through
    /// [`Self::destroy`].
    pub(super) async fn zfs(&self, args: &[&str]) -> Result<String> {
        if let ["destroy", .., dataset] = args
            && !dataset.contains(['@', '#'])
        {
            return Err(format!("refusing to destroy {dataset} outside the Trash").into());
        }
        checked_command(&self.zfs, args).await
    }

    /// Destroys `dataset`, which `holds` says holds no data a person could want back,
    /// after leaving the tombstone of each Copy step it or a dataset under it carries
    /// ([`Self::bury`]), so no path destroys a Copy's Volume without it.
    pub(super) async fn destroy(&self, dataset: &str, holds: Holds) -> Result<()> {
        let recursive = match holds {
            Holds::Nothing => false,
            Holds::Unreceived | Holds::Expired | Holds::Restoring => true,
        };
        self.bury(dataset, recursive).await?;
        let mut args = vec!["destroy"];
        if recursive {
            args.push("-r");
        }
        args.push(dataset);
        match checked_command(&self.zfs, &args).await {
            Err(error) if recursive => {
                if self.release_mirror_holds(dataset).await? {
                    checked_command(&self.zfs, &args)
                        .await
                        .map(drop)
                        .map_err(|_| error)
                } else {
                    Err(error)
                }
            }
            destroyed => destroyed.map(drop),
        }
    }

    /// Like [`Self::zfs`], under [`Exit::Listing`].
    pub(super) async fn zfs_listing(&self, args: &[&str]) -> Result<String> {
        checked_listing(&self.zfs, args).await
    }

    /// What this Machine holds for `name` in `datasets`, if anything, with `receiving`
    /// as sampled after that listing.
    pub(super) fn held<'datasets>(
        &self,
        datasets: &'datasets [Dataset],
        pool: &MachinePool,
        name: &VolumeName,
        receiving: bool,
    ) -> Result<Option<Held<'datasets>>> {
        if let Some(root) = Self::dataset(datasets, pool, name)? {
            return Ok(Some(Held::Root(root)));
        }
        let Some(parent) = Self::slot(datasets, pool, name) else {
            return Ok(None);
        };
        Ok(Some(Held::Slot {
            parent,
            fs: Self::slot_fs(datasets, pool, name),
            receiving,
        }))
    }
}

/// The datasets this Machine holds for a Volume: its writer root, or its mirror slot's
/// parent with the copy once a receive or a cut landed one. The bound is the root's
/// `refquota` or the parent's; the copy carries the same bound without committing it.
pub(super) enum Held<'datasets> {
    Root(&'datasets Dataset),
    Slot {
        parent: &'datasets Dataset,
        fs: Option<&'datasets Dataset>,
        receiving: bool,
    },
}

impl Held<'_> {
    /// The dataset carrying the bound.
    pub(super) fn dataset(&self) -> &Dataset {
        match self {
            Self::Root(root) => root,
            Self::Slot { parent, .. } => parent,
        }
    }

    /// The Provisioned Volume bound; a `refquota` of 0 is none.
    pub(super) fn bound(&self) -> Option<NonZeroU64> {
        self.dataset().bound()
    }

    /// Bytes the dataset holding the data references, the root or the slot's copy; a
    /// slot with no copy holds none.
    pub(super) fn referenced_bytes(&self) -> u64 {
        match self {
            Self::Root(root) => root.referenced_bytes,
            Self::Slot { fs: Some(fs), .. } => fs.referenced_bytes,
            Self::Slot { fs: None, .. } => 0,
        }
    }

    /// Whether the Volume is mid-switch on this Machine. A root switches while
    /// [`Dataset::switching`]; a slot switches only while a receive runs into it, because
    /// its pull mark stays until a later pull settles.
    pub(super) fn switching(&self) -> bool {
        match self {
            Self::Root(root) => root.switching(),
            Self::Slot { receiving, .. } => *receiving,
        }
    }
}

#[derive(Clone)]
pub(super) struct Dataset {
    pub(super) name: String,
    pub(super) refquota: u64,
    /// ZFS `referenced`: the copy's data as `refquota` bounds it, shared snapshot
    /// blocks included.
    pub(super) referenced_bytes: u64,
    /// ZFS `used`: the dataset with its snapshots and descendants.
    pub(super) used_bytes: u64,
    pub(super) active_used_bytes: u64,
    pub(super) mountpoint: String,
    pub(super) mounted: bool,
    pub(super) readonly: bool,
}

impl Dataset {
    pub(super) fn parse(line: &str, pool: &str) -> Result<Self> {
        let mut fields = line.split('\t');
        let invalid = || format!("invalid ZFS dataset output for Pool {pool}: {line}");
        let (
            Some(name),
            Some(refquota),
            Some(used_bytes),
            Some(active_used_bytes),
            Some(referenced_bytes),
            Some(mountpoint),
            Some(mounted),
            Some(readonly),
            None,
        ) = (
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
        )
        else {
            return Err(invalid().into());
        };
        let used_bytes = used_bytes.parse::<u64>().map_err(|_| invalid())?;
        let active_used_bytes = active_used_bytes.parse::<u64>().map_err(|_| invalid())?;
        if active_used_bytes > used_bytes {
            return Err(invalid().into());
        }
        Ok(Self {
            name: name.to_owned(),
            refquota: parse_zfs_bytes(refquota)?,
            referenced_bytes: referenced_bytes.parse::<u64>().map_err(|_| invalid())?,
            used_bytes,
            active_used_bytes,
            mountpoint: mountpoint.to_owned(),
            mounted: mounted == "yes",
            readonly: match readonly {
                "off" => false,
                "on" => true,
                _ => return Err(invalid().into()),
            },
        })
    }

    pub(super) fn require_mountpoint(&self, expected: &str) -> Result<()> {
        if self.mountpoint == expected {
            return Ok(());
        }
        Err(format!(
            "ZFS dataset {} has incompatible mountpoint {}; set it to {expected} before retrying",
            self.name, self.mountpoint
        )
        .into())
    }

    pub(super) fn require_writable(&self) -> Result<()> {
        if !self.readonly {
            return Ok(());
        }
        Err(format!(
            "ZFS dataset {} is read-only; make it writable before retrying",
            self.name
        )
        .into())
    }

    /// Whether a Volume Run holds this root read-only, from its cut until a Writer want
    /// makes it writable again.
    pub(super) fn switching(&self) -> bool {
        self.readonly
    }

    pub(super) fn require_not_switching(&self, name: &VolumeName) -> Result<()> {
        if !self.switching() {
            return Ok(());
        }
        Err(PluginError::MidRun {
            name: name.to_string(),
            dataset: self.name.clone(),
        })
    }

    /// The Provisioned Volume bound the dataset carries; a `refquota` of 0 is none.
    pub(super) fn bound(&self) -> Option<NonZeroU64> {
        NonZeroU64::new(self.refquota)
    }

    pub(super) fn require_provisioned(&self, name: &VolumeName) -> Result<()> {
        if self.bound().is_none() {
            return Err(PluginError::NotProvisioned {
                dataset: self.name.clone(),
            });
        }
        self.require_mountpoint(&name.mountpoint())
    }

    pub(super) fn require_requested(&self, name: &VolumeName, requested: u64) -> Result<()> {
        self.require_mountpoint(&name.mountpoint())?;
        self.require_writable()?;
        if self.refquota >= requested {
            return Ok(());
        }
        Err(format!(
            "Volume {name} already has a {} bound, below the {} requested; creating a Volume never grows its bound",
            ployz_core::Bytes(self.refquota),
            ployz_core::Bytes(requested)
        )
        .into())
    }
}

fn parse_zfs_bytes(value: &str) -> Result<u64> {
    match value {
        "none" | "-" => Ok(0),
        _ => value
            .parse()
            .map_err(|_| PluginError::from(format!("invalid byte count from ZFS: {value}"))),
    }
}

/// Why a dataset may be destroyed outright rather than moved to the Trash.
#[derive(Clone, Copy, Debug)]
pub(super) enum Holds {
    /// A dataset with nothing under it: an empty slot parent, the empty mirror root, or a
    /// closed preview's own copy once its snapshots went. ZFS refuses the destroy if a copy
    /// or a snapshot is under it.
    Nothing,
    /// A receive's copy that never completed a first snapshot, so it holds no point.
    Unreceived,
    /// A Trash entry the sweep or an Empty destroys.
    Expired,
    /// The copy a backup restore received into its slot and never landed.
    Restoring,
}

/// What Docker's Create asks of a Provisioned Volume: its bound, and its origin when born.
pub(super) struct CreateOptions {
    pub(super) size: u64,
    pub(super) origin: Origin,
}

pub(super) fn parse_create(options: &BTreeMap<String, String>) -> Result<CreateOptions> {
    let origin_key = ployz_core::PROVISIONED_ORIGIN_OPTION;
    if options.keys().any(|key| key != "size" && key != origin_key) {
        return Err(format!("Volume options are size, which is required, and {origin_key}").into());
    }
    let Some(size) = options.get("size") else {
        return Err("Volume option size is required".into());
    };
    let origin = options
        .get(origin_key)
        .map(|value| {
            ployz_core::VolumeOrigin::parse(value)
                .map_err(|error| PluginError::from(format!("invalid Volume origin: {error}")))
        })
        .transpose()?;
    Ok(CreateOptions {
        size: parse_size(size)?,
        origin,
    })
}

fn parse_size(value: &str) -> Result<u64> {
    let (amount, suffix) = value.split_at(value.len().saturating_sub(1));
    let multiplier = match suffix {
        "b" => 1,
        "k" => 1024_u64,
        "m" => 1024_u64.pow(2),
        "g" => 1024_u64.pow(3),
        "t" => 1024_u64.pow(4),
        _ => {
            return Err(format!(
                "invalid Volume size {value:?}; use a positive integer followed by b, k, m, g, or t"
            )
            .into());
        }
    };
    let amount = amount.parse::<u64>().map_err(|_| {
        format!(
            "invalid Volume size {value:?}; use a positive integer followed by b, k, m, g, or t"
        )
    })?;
    if amount == 0 {
        return Err("Volume size must be greater than zero".into());
    }
    amount
        .checked_mul(multiplier)
        .ok_or_else(|| format!("Volume size {value:?} overflows bytes").into())
}

fn dataset_listing(pool: &MachinePool) -> [&str; 6] {
    [
        "list",
        "-Hp",
        "-o",
        "name,refquota,used,usedbydataset,referenced,mountpoint,mounted,readonly",
        "-r",
        pool.name(),
    ]
}

pub(super) async fn checked_command(program: &Path, args: &[&str]) -> Result<String> {
    checked_output(
        program,
        args,
        host_command::run(program, args, Deadline::of(args)).await,
    )
}

/// [`checked_command`] under [`Exit::Listing`], for output an absence or a choice is judged
/// from.
pub(super) async fn checked_listing(program: &Path, args: &[&str]) -> Result<String> {
    listed_output(
        program,
        args,
        host_command::run(program, args, Deadline::of(args)).await,
    )
}

/// [`checked_output`] under [`Exit::Listing`]: ZFS exits 0 when it stopped early and says
/// so only on stderr, so any stderr fails it.
pub(super) fn listed_output(
    program: &Path,
    args: &[&str],
    output: io::Result<Output>,
) -> Result<String> {
    if let Ok(output) = &output
        && Exit::Listing.judge(output) == Ran::StoppedEarly
    {
        return Err(format!(
            "{} {} stopped early: {}",
            program.display(),
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        )
        .into());
    }
    checked_output(program, args, output)
}

pub(super) fn launch_failure(program: &Path, error: &io::Error) -> PluginError {
    match host_command::not_responding(error) {
        Some(call) => PluginError::NotResponding(call.clone()),
        None => format!(
            "could not run {}: {error}",
            program.display(),
            error = ployz_core::error_chain::inline(error),
        )
        .into(),
    }
}

pub(super) fn checked_output(
    program: &Path,
    args: &[&str],
    output: io::Result<Output>,
) -> Result<String> {
    let output = output.map_err(|error| launch_failure(program, &error))?;
    if !output.status.success() {
        return Err(format!(
            "{} {} failed: {}",
            program.display(),
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        )
        .into());
    }
    String::from_utf8(output.stdout)
        .map_err(|_| format!("{} returned non-UTF-8 output", program.display()).into())
}
