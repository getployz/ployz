//! SetVolumeSize: a Provisioned Volume's bound changed in place. The bound is the
//! `refquota` of the dataset this Machine holds for the Volume, its root or its slot's
//! parent, so a grow commits the difference to the Pool, writes the one property and
//! reads it back, with the Container on the Volume still running. A slot's landed copy
//! carries the same bound, and a promote renames that copy into the writer root, so a
//! grow raises the copy too, with nothing more committed. A shrink the request allows
//! lowers the bound, and a slot's copy with it, no lower than [`ployz_core::shrink_floor`] of what
//! the Volume references, and so releases the difference.

use axum::{Json, extract::State};
use ployz_core::{
    ProvisionedVolumeMaximumBytes, RpcError, SetVolumeSizeRefused, SetVolumeSizeReply,
    SetVolumeSizeRequest, SizeRefusal,
};
use ployz_decide::volume_size::{Refused, SizeFacts, SizePlan, size_plan};

use super::{PluginError, VolumeName, VolumeStorage, storage::Held};
use crate::volume_copy::SizeSetRequest;

impl VolumeStorage {
    async fn set_size(
        &self,
        SizeSetRequest { size, signed }: SizeSetRequest,
    ) -> Result<SetVolumeSizeReply, RpcError> {
        let name = VolumeName::try_from(&size.name)?;
        let admission = self.admit_mutation().await?;
        let storage = self.clone();
        tokio::spawn(async move {
            let _admission = admission;
            storage.set_size_admitted(&name, &size, signed).await
        })
        .await
        .unwrap_or_else(|error| Err(RpcError::internal(error.to_string())))
    }

    async fn set_size_admitted(
        &self,
        name: &VolumeName,
        &SetVolumeSizeRequest {
            maximum_bytes: wanted,
            allow_shrink,
            ..
        }: &SetVolumeSizeRequest,
        signed: bool,
    ) -> Result<SetVolumeSizeReply, RpcError> {
        let _pool_guard = self.pool.lock_mutation().await?;
        let not_found = || {
            refuse(
                SizeRefusal::NotFound,
                None,
                format!("Volume {name} does not exist on this Machine"),
            )
        };
        let Some(pool) = self
            .pool
            .admit(super::pool::UnlabeledBacking::Preserve)
            .await?
        else {
            return Err(not_found());
        };
        // A receive that finishes during the listing can land a copy the listing missed.
        // The admission keeps a new one from starting, and a finished one changes
        // nothing more, so one retake reads the slot as it stays.
        let mut receiving = self.receives.status(name).busy();
        let mut datasets = self.datasets(&pool).await?;
        if receiving && !self.receives.status(name).busy() {
            datasets = self.datasets(&pool).await?;
            receiving = false;
        }
        let Some(held) = self.held(&datasets, &pool, name, receiving)? else {
            return Err(not_found());
        };
        if let Held::Root(root) = &held {
            root.require_mountpoint(&name.mountpoint())?;
        }
        let Some(bound) = held.bound() else {
            return Err(refuse(
                SizeRefusal::NotProvisioned,
                None,
                format!("Volume {name} has no Provisioned Volume bound to change"),
            ));
        };
        let bound = ProvisionedVolumeMaximumBytes::new(bound);
        let copy_behind = match &held {
            Held::Slot { fs: Some(fs), .. } if fs.refquota < wanted.get() => Some(fs.name.as_str()),
            Held::Root(_) | Held::Slot { .. } => None,
        };
        let plan = size_plan(SizeFacts {
            bound,
            wanted,
            allow_shrink,
            switching: held.switching(),
            referenced_bytes: held.referenced_bytes(),
            copy_behind: copy_behind.is_some(),
        });
        match plan {
            SizePlan::Answer(bound) => Ok(SetVolumeSizeReply { bound_bytes: bound }),
            SizePlan::Refuse(Refused::Shrink) => Err(refuse(
                SizeRefusal::Shrink,
                Some(bound),
                format!("Volume {name} holds a {bound} bound; a Volume does not shrink to {wanted}"),
            )),
            SizePlan::Refuse(Refused::Switching) => {
                let message = match &held {
                    Held::Root(root) => format!(
                        "Volume {name} is mid-run on this Machine (ZFS dataset {} is read-only); wait for the run to finish",
                        root.name
                    ),
                    Held::Slot { .. } => format!(
                        "Volume {name} is receiving a copy on this Machine; wait for the receive to land"
                    ),
                };
                Err(refuse(SizeRefusal::Switching, Some(bound), message))
            }
            SizePlan::Refuse(Refused::BelowFloor { floor }) => Err(SetVolumeSizeRefused {
                reason: SizeRefusal::BelowFloor,
                bound_bytes: Some(bound),
                capacity: None,
                floor_bytes: Some(floor),
            }
            .rpc_error(format!(
                "Volume {name} references {referenced}, so it shrinks to no less than {floor}, not {wanted}",
                referenced = ployz_core::Bytes(held.referenced_bytes()),
            ))),
            SizePlan::Shrink => {
                self.shrink_bound(&held, wanted.get(), signed)
                    .await
                    ?;
                Ok(SetVolumeSizeReply {
                    bound_bytes: wanted,
                })
            }
            SizePlan::Grow { raise_copy } => {
                match self
                    .grow_bound(
                        &pool,
                        &datasets,
                        &held.dataset().name,
                        bound.get(),
                        wanted.get(),
                    )
                    .await
                {
                    Ok(()) => {}
                    Err(error @ PluginError::Capacity(..)) => {
                        let note = error.trash_note();
                        let PluginError::Capacity(capacity, _) = error else {
                            unreachable!("matched a capacity refusal");
                        };
                        return Err(SetVolumeSizeRefused {
                            reason: SizeRefusal::NoCapacity,
                            bound_bytes: Some(bound),
                            capacity: Some(capacity.clone()),
                            floor_bytes: None,
                        }
                        .rpc_error(format!(
                            "this Machine has no room to grow Volume {name} to {wanted}: {capacity}{note}"
                        )));
                    }
                    Err(error) => return Err(RpcError::from(error)),
                }
                if raise_copy && let Some(fs) = copy_behind {
                    self.set_verified(fs, "refquota", &wanted.get().to_string())
                        .await
                        ?;
                }
                Ok(SetVolumeSizeReply {
                    bound_bytes: wanted,
                })
            }
            SizePlan::RaiseCopy => {
                if let Some(fs) = copy_behind {
                    self.set_verified(fs, "refquota", &wanted.get().to_string())
                        .await
                        ?;
                }
                Ok(SetVolumeSizeReply {
                    bound_bytes: wanted,
                })
            }
        }
    }
}

fn refuse(
    reason: SizeRefusal,
    bound_bytes: Option<ProvisionedVolumeMaximumBytes>,
    message: String,
) -> RpcError {
    SetVolumeSizeRefused {
        reason,
        bound_bytes,
        capacity: None,
        floor_bytes: None,
    }
    .rpc_error(message)
}

pub(super) async fn set_volume_size(
    State(storage): State<VolumeStorage>,
    Json(request): Json<SizeSetRequest>,
) -> Json<Result<SetVolumeSizeReply, RpcError>> {
    Json(storage.set_size(request).await)
}
