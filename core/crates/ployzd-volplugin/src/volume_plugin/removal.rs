//! Docker Volume plugin removal and lookup endpoints.

use crate::{
    VolumePluginStatus,
    dataset_layout::{DatasetLayout, MOUNT_ROOT},
    machine_pool::MachinePool,
    volume_copy::PluginVolume,
};
use axum::{
    Json,
    extract::{State, rejection::JsonRejection},
};
use ployz_core::{TrashPlace, VolumeIncarnation};
use serde::Serialize;

use super::{
    ErrorResponse, HangUp, PluginError, Result, VolumeName, VolumeRequest, VolumeStorage,
    error_response, marks::Mark,
};

impl VolumeStorage {
    /// The Pool a route for one Volume looks in, with the Pool lock held until the guard
    /// drops. `None` when this Machine never held a Pool, so the Volume is absent.
    ///
    /// # Errors
    ///
    /// Refuses when this Machine has held a Pool that is not imported, so a Volume is
    /// never reported absent only because its Pool is missing.
    pub(super) async fn imported_pool(&self) -> Result<(std::fs::File, Option<MachinePool>)> {
        let guard = self.pool.lock_mutation().await?;
        let pool = self
            .pool
            .admit(super::pool::UnlabeledBacking::Preserve)
            .await?;
        Ok((guard, self.held_imported(pool)?))
    }

    /// [`Self::imported_pool`] for a read, admitted by [`super::pool::PoolStorage::observe`].
    async fn observed_pool(&self) -> Result<(std::fs::File, Option<MachinePool>)> {
        let guard = self.pool.lock_mutation().await?;
        let pool = self.pool.observe().await?;
        Ok((guard, self.held_imported(pool)?))
    }

    fn held_imported(&self, pool: Option<MachinePool>) -> Result<Option<MachinePool>> {
        if pool.is_none() && self.pool.has_held_a_pool()? {
            return Err(PluginError::HeldPoolNotImported);
        }
        Ok(pool)
    }

    async fn remove(&self, name: &VolumeName) -> Result<()> {
        let _guard = self.admit_mutation().await?;
        let (_pool_guard, pool) = self.imported_pool().await?;
        let Some(pool) = pool else {
            return Ok(());
        };
        let datasets = self.datasets(&pool).await?;
        let requested = DatasetLayout::of(&pool).root(name);
        if !datasets.iter().any(|dataset| dataset.name == requested) {
            return Ok(());
        }
        let dataset = Self::dataset(&datasets, &pool, name)?
            .expect("the requested dataset was just observed");
        dataset.require_provisioned(name)?;
        // A root restored from the Trash that no Create took up goes back to the Trash.
        if self.marks(&dataset.name).unregistered().await? {
            return Err(PluginError::UnregisteredRoot {
                name: name.to_string(),
                dataset: dataset.name.clone(),
            });
        }
        self.discard(&dataset.name, TrashPlace::Root, name).await?;
        Ok(())
    }

    async fn inspect(&self, name: &VolumeName) -> Result<Option<PluginVolume>> {
        let (_pool_guard, pool) = self.observed_pool().await?;
        let Some(pool) = pool else {
            return Ok(None);
        };
        let datasets = self.datasets(&pool).await?;
        let Some(dataset) = Self::dataset(&datasets, &pool, name)? else {
            return self.inspect_cut(&datasets, &pool, name).await;
        };
        dataset.require_provisioned(name)?;
        if self.marks(&dataset.name).hidden().await? {
            return Ok(None);
        }
        let mut volume = PluginVolume::new(name, dataset);
        volume.status.observe(self.incarnation(&dataset.name).await);
        Ok(Some(volume))
    }

    async fn incarnation(&self, dataset: &str) -> Result<VolumeIncarnation> {
        let guid = self.property(dataset, "guid").await?.unwrap_or_default();
        let guid = guid.parse::<u64>().map_err(|error| {
            PluginError::from(format!(
                "{dataset} carries an unreadable guid {guid:?}: {error}"
            ))
        })?;
        Ok(VolumeIncarnation::zfs(
            guid,
            self.marks(dataset).generation().await?,
        ))
    }

    /// A root that SetVolumeCopy cut into the slot keeps Docker's record for the Volume
    /// while it is away, so Get answers from the slot with no mountpoint. Mount still
    /// refuses until the root is back.
    async fn inspect_cut(
        &self,
        datasets: &[super::Dataset],
        pool: &MachinePool,
        name: &VolumeName,
    ) -> Result<Option<PluginVolume>> {
        let Some(fs) = Self::slot_fs(datasets, pool, name) else {
            return Ok(None);
        };
        if !self.marks(&fs.name).is_set(Mark::Cut).await? {
            return Ok(None);
        }
        let mut status = VolumePluginStatus {
            bound_bytes: fs.refquota,
            used_bytes: fs.referenced_bytes,
            incarnation: None,
            incarnation_error: None,
        };
        status.observe(self.incarnation(&fs.name).await);
        Ok(Some(PluginVolume {
            name: name.to_string(),
            mountpoint: String::new(),
            status,
        }))
    }

    /// Every root Get answers for, with what Get answers, from one dataset listing and one
    /// `zfs get` however many roots there are.
    async fn list(&self) -> Result<Vec<PluginVolume>> {
        let _guard = self.mutation.lock().await;
        let _pool_guard = self.pool.lock_mutation().await?;
        let Some(pool) = self.pool.observe().await? else {
            return Ok(Vec::new());
        };
        let datasets = self.datasets(&pool).await?;
        let layout = DatasetLayout::of(&pool);
        let root_name = layout.root_parent();
        let Some(root) = datasets.iter().find(|dataset| dataset.name == root_name) else {
            let prefix = format!("{root_name}/");
            if datasets
                .iter()
                .any(|dataset| dataset.name.starts_with(&prefix))
            {
                return Err(format!("ZFS did not report managed root dataset {root_name}").into());
            }
            return Ok(Vec::new());
        };
        root.require_mountpoint(MOUNT_ROOT)?;
        root.require_writable()?;
        let reads = self.root_reads(&root_name).await?;
        let prefix = format!("{root_name}/");
        let mut volumes = Vec::new();
        for dataset in &datasets {
            let Some(name) = dataset.name.strip_prefix(&prefix) else {
                continue;
            };
            if let Some((name, _)) = name.split_once('/') {
                return Err(format!(
                    "ZFS dataset {} is a descendant of Provisioned Volume {name}; remove it before retrying",
                    dataset.name
                )
                .into());
            }
            let name = name.parse::<VolumeName>()?;
            dataset.require_provisioned(&name)?;
            let read = reads.get(&dataset.name).ok_or_else(|| {
                PluginError::from(format!("zfs get printed no row for {}", dataset.name))
            })?;
            if read.hidden() {
                continue;
            }
            let mut volume = PluginVolume::new(&name, dataset);
            volume.status.observe(read.incarnation(&dataset.name));
            volumes.push(volume);
        }
        Ok(volumes)
    }
}

pub(super) async fn remove(
    State(storage): State<VolumeStorage>,
    Json(request): Json<VolumeRequest>,
) -> Json<ErrorResponse> {
    let result = match request.name.parse::<VolumeName>() {
        Ok(name) => storage.remove(&name).await,
        Err(error) => Err(error.into()),
    };
    error_response(result)
}

pub(super) async fn get(
    State(storage): State<VolumeStorage>,
    request: std::result::Result<Json<VolumeRequest>, JsonRejection>,
) -> std::result::Result<Json<GetResponse>, HangUp> {
    let Json(request) = request.map_err(|rejection| HangUp(rejection.body_text()))?;
    let (volume, error) = match request.name.parse::<VolumeName>() {
        Err(error) => (None, ployz_core::error_chain::inline(&error)),
        Ok(name) => match storage.inspect(&name).await {
            Ok(Some(volume)) => (Some(volume), String::new()),
            Ok(None) => (None, format!("Provisioned Volume {name} does not exist")),
            Err(error) => return Err(HangUp(ployz_core::error_chain::inline(&error))),
        },
    };
    Ok(Json(GetResponse { volume, error }))
}

/// Every Volume Docker's Get would show, as Get shows it, so the daemon reads them all
/// with one call instead of one Get each.
pub(super) async fn statuses(
    State(storage): State<VolumeStorage>,
) -> Json<std::result::Result<Vec<PluginVolume>, ployz_core::RpcError>> {
    Json(storage.list().await.map_err(ployz_core::RpcError::from))
}

pub(super) async fn list(State(storage): State<VolumeStorage>) -> Json<ListResponse> {
    match storage.list().await {
        Ok(volumes) => Json(ListResponse {
            volumes,
            error: String::new(),
        }),
        Err(error) => Json(ListResponse {
            volumes: Vec::new(),
            error: ployz_core::error_chain::inline(&error),
        }),
    }
}

#[derive(Serialize)]
pub(super) struct GetResponse {
    #[serde(rename = "Volume", skip_serializing_if = "Option::is_none")]
    volume: Option<PluginVolume>,
    #[serde(rename = "Err")]
    error: String,
}

#[derive(Serialize)]
pub(super) struct ListResponse {
    #[serde(rename = "Volumes")]
    volumes: Vec<PluginVolume>,
    #[serde(rename = "Err")]
    error: String,
}

impl PluginVolume {
    fn new(name: &VolumeName, dataset: &super::Dataset) -> Self {
        Self {
            name: name.to_string(),
            mountpoint: dataset.mountpoint.clone(),
            status: VolumePluginStatus {
                bound_bytes: dataset.refquota,
                used_bytes: dataset.referenced_bytes,
                incarnation: None,
                incarnation_error: None,
            },
        }
    }
}
