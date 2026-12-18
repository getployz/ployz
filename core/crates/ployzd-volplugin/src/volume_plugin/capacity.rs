//! Fresh capacity and bounded batch preparation on the plugin's existing mutation lock.

use crate::dataset_layout::{DatasetLayout, Place, SlotAt};
use axum::{Json, extract::State};
use ployz_core::{
    CopyPlace, ProvisionedCopy, ProvisionedVolumeMaximumBytes, StorageCapacity,
    StorageCapacityError,
};
use std::collections::BTreeMap;

use super::{VolumeName, VolumeStorage};
use crate::machine_pool::MachinePool;

type Volumes = BTreeMap<ployz_core::DockerVolumeName, ProvisionedVolumeMaximumBytes>;

fn unknown(error: impl std::fmt::Display) -> ployz_core::RpcError {
    StorageCapacityError::StorageCapacityUnknown {
        message: error.to_string(),
    }
    .into_rpc_error()
}

fn unread(error: super::PluginError) -> ployz_core::RpcError {
    if error.is_storage_evidence() {
        return error.into();
    }
    unknown(error)
}

fn storage_error(error: super::PluginError) -> ployz_core::RpcError {
    if error.is_storage_evidence() {
        return error.into();
    }
    ployz_core::RpcError::internal("Storage preparation failed")
        .with_details(serde_json::json!({"code": "storage_preparation_failed"}))
        .with_causes(
            std::iter::once(error.to_string())
                .chain(ployz_core::error_chain::causes(&error))
                .collect(),
        )
}

impl VolumeStorage {
    async fn capacity(&self, pool: Option<&MachinePool>) -> super::Result<StorageCapacity> {
        let mut volumes = BTreeMap::new();
        let mut copies: BTreeMap<ployz_core::DockerVolumeName, ProvisionedCopy> = BTreeMap::new();
        let mut managed_used_bytes = 0u64;
        let mut slot_bound_bytes = 0u64;
        if let Some(pool) = pool {
            let datasets = self.datasets(pool).await?;
            for dataset in &datasets {
                let place = DatasetLayout::of(pool).place(&dataset.name);
                if !place.commits() {
                    continue;
                }
                managed_used_bytes = managed_used_bytes
                    .checked_add(dataset.active_used_bytes)
                    .ok_or("Dataset occupancy overflows u64")?;
                let Some(name) = place.volume() else {
                    continue;
                };
                let name = ployz_core::DockerVolumeName::parse(name)
                    .map_err(|error| ployz_core::error_chain::inline(&error))?;
                let (copy_place, maximum_bytes, used_bytes) = match place {
                    Place::Root(_) => (
                        if dataset.switching() {
                            CopyPlace::Switching
                        } else {
                            CopyPlace::Writer
                        },
                        dataset.refquota,
                        dataset.referenced_bytes,
                    ),
                    Place::Slot { at, .. } => {
                        let bound = super::storage::committed_bytes(dataset, pool.name());
                        if bound == 0 {
                            if at == SlotAt::Fs
                                && let Some(copy) = copies.get_mut(&name)
                            {
                                copy.used_bytes = dataset.referenced_bytes;
                            }
                            continue;
                        }
                        slot_bound_bytes = slot_bound_bytes
                            .checked_add(bound)
                            .ok_or("Volume commitments overflow u64")?;
                        (
                            CopyPlace::Slot(Some(ployz_core::SlotRole::Mirror)),
                            bound,
                            0,
                        )
                    }
                    Place::Fenced(_) | Place::Trash(_) | Place::Outside => continue,
                };
                let maximum = ProvisionedVolumeMaximumBytes::new(
                    std::num::NonZeroU64::new(maximum_bytes).ok_or("Volume has no finite bound")?,
                );
                if !matches!(copy_place, CopyPlace::Slot(_)) {
                    volumes.insert(name.clone(), maximum);
                }
                copies.insert(name, ProvisionedCopy::new(copy_place, maximum, used_bytes));
            }
        }
        Ok(StorageCapacity {
            backing: self.pool.capacity_backing(pool).await?,
            unmanaged_used_bytes: pool.map_or(0, |pool| {
                pool.used_bytes().saturating_sub(managed_used_bytes)
            }),
            volumes,
            copies,
            slot_bound_bytes,
        })
    }

    async fn inspect_capacity(&self) -> Result<StorageCapacity, ployz_core::RpcError> {
        let admission = self.admit_mutation().await.map_err(unread)?;
        let storage = self.clone();
        tokio::spawn(async move {
            let _admission = admission;
            let _pool_guard = storage.pool.lock_mutation().await.map_err(unread)?;
            let pool = storage.pool.observe().await;
            if !matches!(pool, Ok(Some(_))) && storage.pool.disk_missing().map_err(unread)? {
                return Err(StorageCapacityError::PoolMissing.into_rpc_error());
            }
            storage
                .capacity(pool.map_err(unread)?.as_ref())
                .await
                .map_err(unread)
        })
        .await
        .unwrap_or_else(|error| Err(unknown(error)))
    }

    async fn prepare(
        &self,
        requested: &Volumes,
    ) -> Result<Vec<ployz_core::DockerVolumeName>, ployz_core::RpcError> {
        let admission = self.admit_mutation().await.map_err(storage_error)?;
        let storage = self.clone();
        let requested = requested.clone();
        tokio::spawn(async move {
            let _admission = admission;
            storage.prepare_admitted(&requested).await
        })
        .await
        .unwrap_or_else(|error| Err(unknown(error)))
    }

    async fn prepare_admitted(
        &self,
        requested: &Volumes,
    ) -> Result<Vec<ployz_core::DockerVolumeName>, ployz_core::RpcError> {
        let _pool_guard = self.pool.lock_mutation().await.map_err(storage_error)?;
        let existing_pool = self
            .pool
            .admit(super::pool::UnlabeledBacking::Preserve)
            .await
            .map_err(unread)?;
        let mut capacity = self
            .capacity(existing_pool.as_ref())
            .await
            .map_err(unread)?;
        let datasets = match &existing_pool {
            Some(pool) => self.datasets(pool).await.map_err(storage_error)?,
            None => Vec::new(),
        };
        let mut returning = 0u64;
        if let Some(pool) = &existing_pool {
            for name in requested.keys() {
                let name =
                    VolumeName::try_from(name).map_err(|error| storage_error(error.into()))?;
                if Self::dataset(&datasets, pool, &name)
                    .map_err(storage_error)?
                    .is_none()
                {
                    returning = returning.saturating_add(
                        self.deleted_root_bytes(pool, &datasets, &name)
                            .await
                            .map_err(storage_error)?,
                    );
                }
            }
        }
        let trash_bytes = existing_pool
            .as_ref()
            .map_or(0, |pool| {
                super::storage::Commitment::trash_of(pool, &datasets)
            })
            .saturating_sub(returning);
        // The host is budgeted for live data only, as a Pool grows for nothing else; what
        // fits only once the Trash is emptied is refused below, saying what it holds.
        let unmanaged_used_bytes = capacity.unmanaged_used_bytes.saturating_sub(returning);
        capacity.unmanaged_used_bytes = unmanaged_used_bytes.saturating_sub(trash_bytes);
        let budget = capacity
            .budget(requested)
            .map_err(StorageCapacityError::into_rpc_error)?;
        if requested.is_empty() {
            return Ok(Vec::new());
        }
        if let Some(pool) = &existing_pool {
            for (name, maximum) in requested {
                let plugin_name =
                    VolumeName::try_from(name).map_err(|error| storage_error(error.into()))?;
                if let Some(existing) =
                    Self::dataset(&datasets, pool, &plugin_name).map_err(storage_error)?
                {
                    existing
                        .require_requested(&plugin_name, maximum.get())
                        .map_err(storage_error)?;
                }
            }
        }
        let commitment = capacity
            .volumes
            .values()
            .map(|maximum| maximum.get())
            .try_fold(budget.additional_commitment_bytes, u64::checked_add)
            .and_then(|roots| roots.checked_add(capacity.slot_bound_bytes))
            .ok_or_else(|| unknown("Volume commitments overflow u64"))?;
        match existing_pool {
            Some(pool) => {
                let commitment = super::storage::Commitment {
                    bytes: commitment,
                    requested: budget.additional_commitment_bytes,
                    unmanaged_used_bytes,
                    trash_bytes,
                };
                self.ensure_pool_capacity(&pool, &commitment)
                    .await
                    .map_err(storage_error)?;
            }
            None => {
                let gate = self.creation_gate().map_err(storage_error)?;
                if self
                    .pool
                    .one_usable()
                    .await
                    .map_err(storage_error)?
                    .is_some()
                {
                    return Err(unknown(
                        "a Machine Pool appeared while storage was prepared; retry",
                    ));
                }
                let created = self
                    .pool
                    .create(gate, commitment)
                    .await
                    .map_err(storage_error)?;
                self.trash_new_pool(&created).await;
            }
        }
        Ok(requested.keys().cloned().collect())
    }
}

pub(super) async fn inspect(
    State(storage): State<VolumeStorage>,
) -> Json<Result<StorageCapacity, ployz_core::RpcError>> {
    Json(storage.inspect_capacity().await)
}

pub(super) async fn prepare(
    State(storage): State<VolumeStorage>,
    Json(requested): Json<Volumes>,
) -> Json<Result<Vec<ployz_core::DockerVolumeName>, ployz_core::RpcError>> {
    Json(storage.prepare(&requested).await)
}
