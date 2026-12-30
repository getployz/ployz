use std::time::{Duration, SystemTime};

use ployz_core::{
    VolumeOrigin,
    backup::{
        BackupKeys, Base, Catalog, CatalogEntry, Manifest, ManifestDigest, OpenFailed,
        PendingUpload, Tier,
    },
};
use ployz_decide::backup::{self as decide, Listed, Newest, Pending, Plan, Schedule, Since};
use uuid::Uuid;

use crate::bucket::{Bucket, BucketError, attempt_prefix, catalog_key, upload_of, volume_prefix};

#[derive(Debug, thiserror::Error)]
pub enum CatalogError {
    #[error(transparent)]
    Bucket(#[from] BucketError),
    #[error("the Volume's backup catalog doesn't open")]
    Unopenable(#[from] OpenFailed),
    #[error("the Volume's backup catalog doesn't encode")]
    Encode(#[from] serde_json::Error),
    #[error("another manifest is already stored for this upload")]
    ManifestDiffers,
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

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Reserved {
    pub(crate) upload: u64,
    pub(crate) attempt: Uuid,
    pub(crate) tier: Tier,
    pub(crate) snapped: u64,
    pub(crate) base: Option<Base>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Reservation {
    NothingDue,
    Skipped { snapped: u64 },
    Reserved(Reserved),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum When {
    Due,
    Now,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Settled {
    Listed,
    Retired,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Standing {
    Listed(ManifestDigest),
    Pending,
    Gone,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Published {
    Listed,
    Abandoned,
    BaseGone,
}

impl VolumeBackups<'_> {
    pub(crate) async fn reserve(
        &self,
        schedule: &Schedule,
        now: SystemTime,
        when: When,
        since: impl Fn(&CatalogEntry) -> Since,
    ) -> Result<Reservation, CatalogError> {
        let attempt = Uuid::new_v4();
        let mut tried: Option<Reserved> = None;
        loop {
            let held = self.read().await?;
            if let Some(tried) = tried
                && held
                    .catalog
                    .pending
                    .iter()
                    .any(|entry| entry.attempt == attempt)
            {
                return Ok(Reservation::Reserved(tried));
            }
            let tier = match when {
                When::Due => decide::due(schedule, &newest(&held.catalog), now),
                When::Now => Some(Tier::Hourly),
            };
            let Some(tier) = tier else {
                return Ok(Reservation::NothingDue);
            };
            let entry = |upload: &u64| {
                held.catalog
                    .listed
                    .iter()
                    .find(|entry| entry.upload == *upload)
            };
            let decided = decide::plan(tier, &listed(&held.catalog), |upload| {
                entry(upload).map_or(Since::Elsewhere, &since)
            });
            let base = match decided {
                Plan::Skip { holds } => {
                    return Ok(Reservation::Skipped {
                        snapped: entry(&holds).map_or(0, |entry| entry.snapped),
                    });
                }
                Plan::Full => None,
                Plan::Diff { base } => entry(&base).map(|entry| Base {
                    upload: entry.upload,
                    manifest: entry.manifest,
                    guid: entry.guid,
                }),
            };
            let upload = next_unused_in_any_bucket(&held.catalog, now);
            let reserved = Reserved {
                upload,
                attempt,
                tier,
                snapped: seconds(now),
                base,
            };
            let mut catalog = held.catalog.clone();
            catalog.next = upload + 1;
            catalog.pending.push(PendingUpload {
                upload: reserved.upload,
                started: reserved.snapped,
                attempt,
            });
            tried = Some(reserved);
            match self.write(&held, &catalog).await {
                Ok(()) => return Ok(Reservation::Reserved(reserved)),
                Err(CatalogError::Bucket(BucketError::Conflict(_))) => {}
                Err(error) => return Err(error),
            }
        }
    }

    pub(crate) async fn publish(
        &self,
        reserved: &Reserved,
        guid: u64,
        manifest: ManifestDigest,
    ) -> Result<Published, CatalogError> {
        loop {
            let held = self.read().await?;
            if held
                .catalog
                .listed
                .iter()
                .any(|entry| entry.attempt == reserved.attempt)
            {
                return Ok(Published::Listed);
            }
            let ours: Vec<Pending<u64>> = held
                .catalog
                .pending
                .iter()
                .filter(|entry| entry.attempt == reserved.attempt)
                .map(|entry| Pending {
                    upload: entry.upload,
                    started: at(entry.started),
                })
                .collect();
            if ours.is_empty() {
                return Ok(Published::Abandoned);
            }
            let base_listed = reserved.base.is_none_or(|base| {
                held.catalog
                    .listed
                    .iter()
                    .any(|entry| entry.upload == base.upload && entry.manifest == base.manifest)
            });
            if !base_listed
                || !decide::publishes(
                    &listed(&held.catalog),
                    &ours,
                    reserved.upload,
                    reserved.base.map(|base| base.upload),
                )
            {
                return Ok(Published::BaseGone);
            }
            let mut catalog = held.catalog.clone();
            catalog
                .pending
                .retain(|entry| entry.attempt != reserved.attempt);
            catalog.listed.push(CatalogEntry {
                upload: reserved.upload,
                attempt: reserved.attempt,
                manifest,
                tier: reserved.tier,
                snapped: reserved.snapped,
                guid,
                base: reserved.base.map(|base| base.upload),
            });
            match self.write(&held, &catalog).await {
                Ok(()) => return Ok(Published::Listed),
                Err(CatalogError::Bucket(BucketError::Conflict(_))) => {}
                Err(error) => return Err(error),
            }
        }
    }

    pub(crate) async fn listed(&self) -> Result<Vec<CatalogEntry>, CatalogError> {
        Ok(self.read().await?.catalog.listed)
    }

    pub(crate) async fn base_uploads(&self) -> Result<Vec<u64>, CatalogError> {
        let catalog = self.read().await?.catalog;
        Ok(catalog
            .listed
            .iter()
            .map(|entry| entry.upload)
            .chain(catalog.pending.iter().map(|entry| entry.upload))
            .collect())
    }

    pub(crate) async fn standing(&self, attempt: Uuid) -> Result<Standing, CatalogError> {
        let catalog = self.read().await?.catalog;
        if let Some(entry) = catalog.listed.iter().find(|entry| entry.attempt == attempt) {
            return Ok(Standing::Listed(entry.manifest));
        }
        Ok(
            if catalog.pending.iter().any(|entry| entry.attempt == attempt) {
                Standing::Pending
            } else {
                Standing::Gone
            },
        )
    }

    pub(crate) async fn retire(&self, attempt: Uuid) -> Result<Settled, CatalogError> {
        loop {
            let held = self.read().await?;
            if held
                .catalog
                .listed
                .iter()
                .any(|entry| entry.attempt == attempt)
            {
                return Ok(Settled::Listed);
            }
            if !held
                .catalog
                .pending
                .iter()
                .any(|entry| entry.attempt == attempt)
            {
                return Ok(Settled::Retired);
            }
            let mut catalog = held.catalog.clone();
            catalog.pending.retain(|entry| entry.attempt != attempt);
            match self.write(&held, &catalog).await {
                Ok(()) => return Ok(Settled::Retired),
                Err(CatalogError::Bucket(BucketError::Conflict(_))) => {}
                Err(error) => return Err(error),
            }
        }
    }

    pub(crate) async fn put_manifest(
        &self,
        reserved: &Reserved,
        sealed: Vec<u8>,
    ) -> Result<ManifestDigest, CatalogError> {
        let key = attempt_prefix(self.volume, reserved.upload, reserved.attempt).join("manifest");
        let ours = ManifestDigest::of(&sealed);
        match self.bucket.create(&key, sealed).await {
            Ok(_) => return Ok(ours),
            Err(BucketError::Conflict(_)) => {}
            Err(error) => return Err(error.into()),
        }
        let stored = self
            .bucket
            .read(&key)
            .await?
            .ok_or(CatalogError::ManifestDiffers)?;
        let theirs = ManifestDigest::of(&stored.bytes);
        let expected = match self.standing(reserved.attempt).await? {
            Standing::Listed(listed) => listed,
            Standing::Pending | Standing::Gone => ours,
        };
        if theirs == expected
            && self
                .keys
                .open::<Manifest>(&self.volume, &stored.bytes)
                .is_ok()
        {
            Ok(theirs)
        } else {
            Err(CatalogError::ManifestDiffers)
        }
    }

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

fn seconds(time: SystemTime) -> u64 {
    time.duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

fn next_unused_in_any_bucket(catalog: &Catalog, now: SystemTime) -> u64 {
    let milliseconds = now
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |since| {
            u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
        });
    catalog.next.max(milliseconds)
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

fn newest(catalog: &Catalog) -> Newest {
    let mut newest = Newest::default();
    for entry in &catalog.listed {
        let slot = match entry.tier {
            Tier::Hourly => &mut newest.hourly,
            Tier::Daily => &mut newest.daily,
            Tier::Weekly => &mut newest.weekly,
            Tier::Monthly => &mut newest.monthly,
        };
        *slot = (*slot).max(Some(at(entry.snapped)));
    }
    newest
}

#[cfg(test)]
#[path = "backup_catalog_tests.rs"]
mod tests;
