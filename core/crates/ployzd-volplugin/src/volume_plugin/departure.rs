//! Minimal departure for D3: snapshot each writer root and fence it with an atomic rename
//! into `<pool>/ployz-fenced/<name>`, and optionally destroy mirror slots.

use std::collections::BTreeSet;

use axum::{Json, extract::State};
use ployz_core::{DepartureFailure, RpcError, StorageDeparture};

use crate::{
    dataset_layout::DatasetLayout,
    machine_pool::{MachinePool, Need, Read},
};

use super::{VolumeName, VolumeStorage};

/// Prefix of the snapshot a departure takes on each root before fencing it.
pub(super) const DEPARTURE_SNAPSHOT_PREFIX: &str = "dep-";

#[derive(Clone, Copy)]
enum Mirrors {
    Destroy,
    Keep,
}

impl VolumeStorage {
    async fn demote_all(
        &self,
        now_unix_seconds: i64,
        mirrors: Mirrors,
    ) -> super::Result<StorageDeparture> {
        let _held = self.admit_mutation().await?;
        let _pool_guard = self.pool.lock_mutation().await?;
        let pool = match self.pool.read(Need::Seal).await? {
            Read::Unheld => return Ok(StorageDeparture::default()),
            Read::Pool { pool, .. } => pool,
            Read::Unproven(why) => {
                return Err(format!("this Server's Volumes can't be sealed, since {why}").into());
            }
        };
        let stuck = self.receives.stop_all(self.stop_deadline).await;
        if !stuck.is_empty() {
            tracing::warn!(stuck = %stuck.join(", "), deadline = ?self.stop_deadline, "copies did not stop; leaving their Volumes");
        }
        let datasets = self.complete_datasets(&pool).await?;
        let names = datasets
            .iter()
            .filter_map(|dataset| DatasetLayout::of(&pool).place(&dataset.name).volume())
            .filter(|name| !stuck.iter().any(|stuck| stuck == name))
            .collect::<BTreeSet<&str>>()
            .into_iter()
            .map(|name| name.parse::<VolumeName>().map_err(super::PluginError::from))
            .collect::<super::Result<Vec<_>>>()?;
        let mut departure = StorageDeparture {
            stuck: stuck
                .iter()
                .map(|name| departed_name(name))
                .collect::<super::Result<_>>()?,
            ..StorageDeparture::default()
        };
        for name in names {
            let departed = name.wire();
            match self
                .demote_copy(&pool, &name, now_unix_seconds, mirrors)
                .await
            {
                Ok(true) => departure.demoted.push(departed),
                Ok(false) => {}
                Err(error) => {
                    tracing::warn!(%name, %error, "could not demote a Volume");
                    departure.failed.push(DepartureFailure {
                        name: departed,
                        reason: error.to_string(),
                    });
                }
            }
        }
        Ok(departure)
    }

    async fn demote_copy(
        &self,
        pool: &MachinePool,
        name: &VolumeName,
        now_unix_seconds: i64,
        mirrors: Mirrors,
    ) -> super::Result<bool> {
        let datasets = self.complete_datasets(pool).await?;
        let layout = DatasetLayout::of(pool);
        if let Some(root) = Self::dataset(&datasets, pool, name)? {
            root.require_provisioned(name)?;
            for snapshot in self.snapshot_names(&root.name).await? {
                if snapshot
                    .split_once('@')
                    .is_some_and(|(_, snap)| snap.starts_with(DEPARTURE_SNAPSHOT_PREFIX))
                {
                    self.zfs(&["destroy", &snapshot]).await?;
                }
            }
            let snapshot = format!(
                "{}@{DEPARTURE_SNAPSHOT_PREFIX}{now_unix_seconds}",
                root.name
            );
            self.zfs(&["snapshot", &snapshot]).await?;
            self.ensure_fenced_parent(&datasets, &layout.fenced_parent())
                .await?;
            let fenced = layout.fenced(name);
            self.zfs(&["rename", &root.name, &fenced]).await?;
            return Ok(true);
        }
        if Self::slot(&datasets, pool, name).is_some() {
            return match mirrors {
                Mirrors::Destroy => {
                    self.discard_slot(&layout.slot_parent(name), name).await?;
                    self.receives.forget(name);
                    Ok(true)
                }
                Mirrors::Keep => Ok(false),
            };
        }
        Ok(false)
    }
}

pub(super) async fn demote(
    State(storage): State<VolumeStorage>,
) -> Json<Result<StorageDeparture, RpcError>> {
    let now = chrono::Utc::now().timestamp();
    Json(
        storage
            .demote_all(now, Mirrors::Destroy)
            .await
            .map_err(RpcError::from),
    )
}

pub(super) async fn seal(
    State(storage): State<VolumeStorage>,
) -> Json<Result<StorageDeparture, RpcError>> {
    let now = chrono::Utc::now().timestamp();
    Json(
        storage
            .demote_all(now, Mirrors::Keep)
            .await
            .map_err(RpcError::from),
    )
}

fn departed_name(name: &str) -> super::Result<ployz_core::DockerVolumeName> {
    name.parse()
        .map_err(|error| format!("invalid Volume name {name:?}: {error}").into())
}
