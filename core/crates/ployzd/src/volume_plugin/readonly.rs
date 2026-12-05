//! Sets a Volume's writer root read-only, or writable again: a Volume leaving the Baton's
//! Held set keeps its data and takes no more writes.

use axum::{Json, extract::State};
use ployz_core::RpcError;

use super::{PluginError, Result, VolumeName, VolumeStorage};
use crate::volume_copy::ReadonlyRequest;

pub(super) async fn readonly(
    State(storage): State<VolumeStorage>,
    Json(request): Json<ReadonlyRequest>,
) -> Json<std::result::Result<(), RpcError>> {
    Json(storage.set_readonly(&request).await.map_err(RpcError::from))
}

impl VolumeStorage {
    async fn set_readonly(&self, request: &ReadonlyRequest) -> Result<()> {
        let name = VolumeName::try_from(&request.name).map_err(PluginError::from)?;
        let pool = self
            .pool
            .one_usable()
            .await?
            .ok_or_else(|| PluginError::from("this Server has no Machine Pool".to_owned()))?;
        let datasets = self.datasets(&pool).await?;
        let Some(held) = Self::dataset(&datasets, &pool, &name)? else {
            return Err(PluginError::from(format!(
                "{name} has no writer root on this Server"
            )));
        };
        let value = if request.readonly { "on" } else { "off" };
        self.zfs(&["set", &format!("readonly={value}"), &held.name])
            .await?;
        Ok(())
    }
}
