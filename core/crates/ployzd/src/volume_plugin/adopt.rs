use axum::{Json, extract::State};
use ployz_core::RpcError;

use super::{PluginError, VolumeStorage, marks::Mark};
use crate::volume_copy::AdoptRequest;

pub(super) async fn adopt(
    State(storage): State<VolumeStorage>,
    Json(request): Json<AdoptRequest>,
) -> Json<std::result::Result<(), RpcError>> {
    Json(storage.adopt(&request).await)
}

impl VolumeStorage {
    /// Stamps `request.origin` on the writer root of `request.name` when it carries none: data
    /// from before births that began here, never a copy of other data. A root that already
    /// carries the origin changes nothing.
    async fn adopt(&self, request: &AdoptRequest) -> Result<(), RpcError> {
        let scope = self
            .scope(&request.name)
            .await?
            .ok_or_else(|| PluginError::from("this Server has no Machine Pool".to_owned()))?;
        let name = &scope.name;
        let other = || {
            RpcError::from(PluginError::HeldForOtherData {
                name: name.to_string(),
            })
        };
        let Some(root) = scope.root()? else {
            return Err(
                PluginError::from(format!("{name} has no writer root on this Server")).into(),
            );
        };
        let root = root.name.clone();
        match self.local_origin(&root, Mark::Origin).await? {
            Some(carried) if carried == request.origin => return Ok(()),
            Some(_) => return Err(other()),
            None => {}
        }
        let marks = self.marks(&root);
        for mark in [
            Mark::Seed,
            Mark::Arrived,
            Mark::Promote,
            Mark::Restored,
            Mark::TrashRestored,
            Mark::Cut,
        ] {
            if marks.is_set(mark).await? {
                return Err(other());
            }
        }
        self.set_verified(&root, Mark::Origin.name(), &request.origin.to_string())
            .await?;
        Ok(())
    }
}
