use std::time::{Duration, SystemTime};

use ployz_core::{
    VolumeOrigin,
    backup::{BackupKeys, Catalog, OpenFailed},
};
use ployz_decide::backup::{self as decide, Listed, Pending, Schedule};
use uuid::Uuid;

use crate::bucket::{Bucket, BucketError, attempt_prefix, catalog_key, upload_of, volume_prefix};

#[derive(Debug, thiserror::Error)]
pub enum CatalogError {
    #[error(transparent)]
    Bucket(#[from] BucketError),
    #[error("the Volume's backup catalog doesn't open: {0}")]
    Unopenable(#[from] OpenFailed),
    #[error("the Volume's backup catalog doesn't encode: {0}")]
    Encode(#[from] serde_json::Error),
}

pub(crate) struct VolumeBackups<'a> {
    pub(crate) bucket: &'a Bucket,
    pub(crate) keys: &'a BackupKeys,
    pub(crate) volume: VolumeOrigin,
}

struct Held {
    catalog: Catalog,
    etag: Option<String>,
}

impl VolumeBackups<'_> {
    pub(crate) async fn prune(
        &self,
        schedule: &Schedule,
        now: SystemTime,
    ) -> Result<(), CatalogError> {
        let gone = loop {
            let held = self.read().await?;
            let pruned = decide::prune(
                schedule,
                &listed(&held.catalog),
                &pending(&held.catalog),
                now,
            );
            if pruned.is_empty() {
                break Vec::new();
            }
            let mut catalog = held.catalog.clone();
            let mut gone = Vec::new();
            catalog.listed.retain(|entry| {
                let kept = !pruned.removed.contains(&entry.upload);
                if !kept {
                    gone.push((entry.upload, entry.attempt));
                }
                kept
            });
            catalog.pending.retain(|entry| {
                let kept = !pruned.abandoned.contains(&entry.upload);
                if !kept {
                    gone.push((entry.upload, entry.attempt));
                }
                kept
            });
            match self.write(&held, &catalog).await {
                Ok(()) => break gone,
                Err(CatalogError::Bucket(BucketError::Conflict(_))) => {}
                Err(error) => return Err(error),
            }
        };
        for (upload, attempt) in gone {
            for key in self
                .bucket
                .list(&attempt_prefix(self.volume, upload, attempt))
                .await?
            {
                self.bucket.delete(&key).await?;
            }
        }
        Ok(())
    }

    pub(crate) async fn sweep(&self) -> Result<(), CatalogError> {
        let held = self.read().await?;
        let listed = listed(&held.catalog);
        let pending = pending(&held.catalog);
        let named = |upload: u64, attempt: Uuid| {
            held.catalog
                .listed
                .iter()
                .any(|entry| entry.upload == upload && entry.attempt == attempt)
                || held
                    .catalog
                    .pending
                    .iter()
                    .any(|entry| entry.upload == upload && entry.attempt == attempt)
        };
        for key in self.bucket.list(&volume_prefix(self.volume)).await? {
            let Some((upload, attempt)) = upload_of(self.volume, &key) else {
                continue;
            };
            if decide::swept(upload, held.catalog.next, &listed, &pending)
                || (upload < held.catalog.next && !named(upload, attempt))
            {
                self.bucket.delete(&key).await?;
            }
        }
        Ok(())
    }

    async fn read(&self) -> Result<Held, CatalogError> {
        Ok(match self.bucket.read(&catalog_key(self.volume)).await? {
            None => Held {
                catalog: Catalog {
                    volume: self.volume,
                    next: 0,
                    listed: Vec::new(),
                    pending: Vec::new(),
                },
                etag: None,
            },
            Some(read) => Held {
                catalog: self.keys.open(&self.volume, &read.bytes)?,
                etag: Some(read.etag),
            },
        })
    }

    async fn write(&self, held: &Held, catalog: &Catalog) -> Result<(), CatalogError> {
        let sealed = self.keys.seal(catalog)?;
        let key = catalog_key(self.volume);
        match &held.etag {
            None => self.bucket.create(&key, sealed).await?,
            Some(etag) => self.bucket.replace(&key, sealed, etag).await?,
        };
        Ok(())
    }
}

fn at(seconds: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(seconds)
}

fn listed(catalog: &Catalog) -> Vec<Listed<u64>> {
    catalog
        .listed
        .iter()
        .map(|entry| Listed {
            backup: entry.upload,
            tier: entry.tier,
            snapped: at(entry.snapped),
            base: entry.base,
        })
        .collect()
}

fn pending(catalog: &Catalog) -> Vec<Pending<u64>> {
    catalog
        .pending
        .iter()
        .map(|entry| Pending {
            upload: entry.upload,
            started: at(entry.started),
        })
        .collect()
}

#[cfg(test)]
#[path = "backup_catalog_tests.rs"]
mod tests;
