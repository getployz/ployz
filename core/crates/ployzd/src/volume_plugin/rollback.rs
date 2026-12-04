//! A person's rollback of a Volume to one of its snapshots, by clone: the snapshot is
//! cloned beside the writer root with the root's bound and marks, the root goes to the
//! Trash, the clone takes its name and is promoted. The promote moves every snapshot up to
//! the chosen one onto the new root, so the old data in the Trash holds only what came
//! after it and the sweep can let it go like any entry. Nothing may run on the Volume.
//!
//! A rollback run again after a stop finishes: a clone left beside a missing root lands,
//! and a landed root still marked `ployz:restored` is promoted and unmarked.

use axum::{Json, extract::State};
use ployz_core::{RpcError, TrashPlace};

use super::{
    PluginError, Result, VolumeName, VolumeStorage,
    marks::{Mark, Write},
};
use crate::{
    dataset_layout::DatasetLayout,
    volume_copy::{RollbackRequest, RolledBack},
};

/// The marks a root carries that say what its data is; the clone takes them.
const CARRIED: [Mark; 4] = [Mark::Origin, Mark::Epoch, Mark::Generation, Mark::Image];

pub(super) async fn rollback(
    State(storage): State<VolumeStorage>,
    Json(request): Json<RollbackRequest>,
) -> Json<std::result::Result<RolledBack, RpcError>> {
    Json(storage.roll_back(&request).await.map_err(RpcError::from))
}

impl VolumeStorage {
    async fn roll_back(&self, request: &RollbackRequest) -> Result<RolledBack> {
        let name = VolumeName::try_from(&request.name).map_err(PluginError::from)?;
        let (_held, _installation) = self.admit_mutation().await?;
        let _pool_guard = self.pool.lock_mutation().await?;
        let pool = self
            .pool
            .one_usable()
            .await?
            .ok_or_else(|| PluginError::from("this Server has no Machine Pool".to_owned()))?;
        let layout = DatasetLayout::of(&pool);
        let datasets = self.datasets(&pool).await?;
        let landing: VolumeName = format!("{name}.rollback")
            .parse()
            .map_err(PluginError::from)?;
        let clone = layout.root(&landing);
        let root = layout.root(&name);
        let cloned = datasets.iter().any(|dataset| dataset.name == clone);
        let mut trash = None;
        match Self::dataset(&datasets, &pool, &name)? {
            Some(held) if !cloned && self.marks(&held.name).is_set(Mark::Restored).await? => {}
            Some(held) => {
                held.require_provisioned(&name)?;
                if !cloned {
                    let listed = self.listed(&held.name).await?;
                    if !listed.iter().any(|listed| listed.name == request.snapshot) {
                        let names: Vec<&str> =
                            listed.iter().map(|listed| listed.name.as_str()).collect();
                        return Err(PluginError::from(format!(
                            "{name} has no snapshot {} on this Server; it has {}",
                            request.snapshot,
                            if names.is_empty() {
                                "none".to_owned()
                            } else {
                                names.join(", ")
                            }
                        )));
                    }
                    self.ensure_commitment(&pool, &datasets, held.refquota)
                        .await?;
                    let mut args = vec![
                        "clone".to_owned(),
                        "-o".to_owned(),
                        format!("refquota={}", held.refquota),
                        "-o".to_owned(),
                        format!("{}=on", Mark::Restored),
                    ];
                    for mark in CARRIED {
                        if let Some(value) = self.marks(&held.name).local(mark).await? {
                            args.extend(["-o".to_owned(), format!("{mark}={value}")]);
                        }
                    }
                    args.extend([format!("{}@{}", held.name, request.snapshot), clone.clone()]);
                    self.zfs(&args.iter().map(String::as_str).collect::<Vec<_>>())
                        .await?;
                }
                trash = Some(self.discard(&held.name, TrashPlace::Root, &name).await?);
                self.zfs(&["rename", &clone, &root]).await?;
            }
            None if cloned => {
                self.zfs(&["rename", &clone, &root]).await?;
            }
            None => {
                return Err(PluginError::from(format!(
                    "Volume {name} has no writer root on this Server"
                )));
            }
        }
        let origin = self
            .zfs(&["get", "-H", "-o", "value", "origin", &root])
            .await?;
        if !matches!(origin.trim(), "" | "-") {
            self.zfs(&["promote", &root]).await?;
        }
        self.marks(&root)
            .apply(&[Write::Inherit(Mark::Restored)])
            .await?;
        let point = self
            .listed(&root)
            .await?
            .into_iter()
            .find(|listed| listed.name == request.snapshot)
            .map(|listed| listed.point)
            .ok_or_else(|| {
                PluginError::from(format!(
                    "{root} lost snapshot {} while it rolled back",
                    request.snapshot
                ))
            })?;
        Ok(RolledBack { point, trash })
    }
}
