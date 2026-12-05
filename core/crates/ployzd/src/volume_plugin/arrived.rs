//! Whether a Volume's writer root holds data that arrived here by a seed or a promote of a
//! copy, with no Copy step a person signed: a Baton's first start refuses such a root, so a
//! stateful Service starts only on data a hand-over, a recorded restore or its own first
//! Create put here.

use axum::{Json, extract::State};
use ployz_core::RpcError;

use super::{PluginError, Result, VolumeName, VolumeStorage, marks::Mark};
use crate::volume_copy::ArrivedRequest;

pub(super) async fn arrived(
    State(storage): State<VolumeStorage>,
    Json(request): Json<ArrivedRequest>,
) -> Json<std::result::Result<bool, RpcError>> {
    Json(storage.arrived(&request).await.map_err(RpcError::from))
}

impl VolumeStorage {
    async fn arrived(&self, request: &ArrivedRequest) -> Result<bool> {
        let name = VolumeName::try_from(&request.name).map_err(PluginError::from)?;
        let Some(pool) = self.pool.one_usable().await? else {
            return Ok(false);
        };
        let datasets = self.datasets(&pool).await?;
        let Some(root) = Self::dataset(&datasets, &pool, &name)? else {
            return Ok(false);
        };
        let marks = self.marks(&root.name);
        Ok(marks.generation().await? > 0 && marks.local(Mark::CopyStep).await?.is_none())
    }
}
