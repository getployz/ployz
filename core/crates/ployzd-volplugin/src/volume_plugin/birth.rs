//! `ployz:birth` on a root: the whole birth whose digest `ployz:origin` is, so a Service can
//! mount a Volume again once no Container's spec says where its data began. It proves
//! nothing: only a birth that comes to the origin beside it is written or read.

use axum::{Json, extract::State};
use ployz_core::{RpcError, VolumeBirth, VolumeOrigin};

use super::{PluginError, VolumeStorage, marks::Mark};
use crate::volume_copy::BirthRequest;

/// `kept` when it is the birth of the data that carries `origin`.
pub(super) fn matching(kept: &str, origin: &str) -> Option<VolumeBirth> {
    let birth: VolumeBirth = serde_json::from_str(kept).ok()?;
    (VolumeOrigin::of(&birth).ok()?.to_string() == origin).then_some(birth)
}

pub(super) async fn keep(
    State(storage): State<VolumeStorage>,
    Json(request): Json<BirthRequest>,
) -> Json<std::result::Result<(), RpcError>> {
    Json(storage.keep_birth(&request).await)
}

impl VolumeStorage {
    async fn keep_birth(&self, request: &BirthRequest) -> Result<(), RpcError> {
        let scope = self
            .scope(&request.name)
            .await?
            .ok_or_else(|| PluginError::from("this Server has no Machine Pool".to_owned()))?;
        let Some(root) = scope.root()? else {
            return Err(PluginError::from(format!(
                "{} has no writer root on this Server",
                request.name
            ))
            .into());
        };
        let origin = VolumeOrigin::of(&request.birth)
            .map_err(|error| PluginError::from(error.to_string()))?;
        if self.local_origin(&root.name, Mark::Origin).await? != Some(origin) {
            return Err(PluginError::HeldForOtherData {
                name: request.name.to_string(),
            }
            .into());
        }
        let birth = serde_json::to_string(&request.birth).expect("a birth is JSON");
        if self.marks(&root.name).local(Mark::Birth).await?.as_ref() != Some(&birth) {
            self.set_verified(&root.name, Mark::Birth.name(), &birth)
                .await?;
        }
        Ok(())
    }
}
