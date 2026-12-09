use std::sync::Arc;

use bytes::Bytes;
use futures_util::{Stream, stream};
use ployz_core::{
    VolumeOrigin,
    backup::{BackupKeys, CatalogEntry, ChunkAt, Manifest, ManifestDigest, OpenFailed},
};

use crate::backup_catalog::{CatalogError, VolumeBackups};
use crate::bucket::{Bucket, BucketError, attempt_prefix};

#[derive(Debug, thiserror::Error)]
pub enum RestoreError {
    #[error(transparent)]
    Catalog(#[from] CatalogError),
    #[error(transparent)]
    Bucket(#[from] BucketError),
    #[error("the backup is no longer listed in the bucket")]
    Gone,
    #[error("backup {0}, which this one builds on, is no longer listed in the bucket")]
    NotListed(u64),
    #[error("an object of backup {upload} is missing from the bucket")]
    Missing { upload: u64 },
    #[error("backup {upload} was refused: {cause}")]
    Refused { upload: u64, cause: OpenFailed },
}

impl RestoreError {
    pub(crate) const fn retryable(&self) -> bool {
        match self {
            Self::Bucket(bucket) | Self::Catalog(CatalogError::Bucket(bucket)) => !bucket.lasting(),
            Self::Catalog(_)
            | Self::Gone
            | Self::NotListed(_)
            | Self::Missing { .. }
            | Self::Refused { .. } => false,
        }
    }
}

pub(crate) async fn chain(
    backups: &VolumeBackups<'_>,
    target: ManifestDigest,
) -> Result<Vec<Manifest>, RestoreError> {
    let listed = backups.listed().await?;
    let entry = listed
        .iter()
        .find(|entry| entry.manifest == target)
        .ok_or(RestoreError::Gone)?;
    let refused = |upload, cause| RestoreError::Refused { upload, cause };
    let mut chain = vec![opened_manifest(backups, entry).await?];
    while let Some(base) = chain.last().and_then(|child| child.base) {
        let parent = listed
            .iter()
            .find(|entry| entry.upload == base.upload)
            .ok_or(RestoreError::NotListed(base.upload))?;
        let sealed = sealed_manifest(backups, parent).await?;
        let child = chain.last().expect("the chain holds the child");
        let opened = backups
            .keys
            .open_base(child, &sealed)
            .map_err(|cause| refused(base.upload, cause))?;
        if (opened.upload, opened.attempt) != (parent.upload, parent.attempt) {
            return Err(refused(base.upload, OpenFailed::NotTheBase));
        }
        chain.push(opened);
    }
    chain.reverse();
    Ok(chain)
}

pub(crate) async fn opened_manifest(
    backups: &VolumeBackups<'_>,
    entry: &CatalogEntry,
) -> Result<Manifest, RestoreError> {
    let sealed = sealed_manifest(backups, entry).await?;
    let refused = |cause| RestoreError::Refused {
        upload: entry.upload,
        cause,
    };
    if ManifestDigest::of(&sealed) != entry.manifest {
        return Err(refused(OpenFailed::Forged));
    }
    let manifest: Manifest = backups
        .keys
        .open(&backups.volume, &sealed)
        .map_err(refused)?;
    if (manifest.upload, manifest.attempt, manifest.guid)
        != (entry.upload, entry.attempt, entry.guid)
    {
        return Err(refused(OpenFailed::Misplaced));
    }
    Ok(manifest)
}

async fn sealed_manifest(
    backups: &VolumeBackups<'_>,
    entry: &CatalogEntry,
) -> Result<Bytes, RestoreError> {
    let key = attempt_prefix(backups.volume, entry.upload, entry.attempt).join("manifest");
    Ok(backups
        .bucket
        .read(&key)
        .await?
        .ok_or(RestoreError::Missing {
            upload: entry.upload,
        })?
        .bytes)
}

pub(crate) fn stream(
    bucket: Bucket,
    keys: Arc<BackupKeys>,
    volume: VolumeOrigin,
    manifest: &Manifest,
) -> impl Stream<Item = Result<Bytes, RestoreError>> + Send + 'static {
    let (upload, attempt) = (manifest.upload, manifest.attempt);
    let prefix = attempt_prefix(volume, upload, attempt);
    let sizes = manifest.chunks.clone();
    stream::try_unfold(0_usize, move |index| {
        let (bucket, keys, prefix) = (bucket.clone(), Arc::clone(&keys), prefix.clone());
        let size = sizes.get(index).copied();
        async move {
            let Some(size) = size else {
                return Ok(None);
            };
            let key = prefix.join(format!("{index:08}"));
            let sealed = bucket
                .read(&key)
                .await?
                .ok_or(RestoreError::Missing { upload })?;
            let at = ChunkAt {
                volume,
                upload,
                attempt,
                index: index as u64,
            };
            let plain = keys
                .open_chunk(at, &sealed.bytes)
                .map_err(|cause| RestoreError::Refused { upload, cause })?;
            if plain.len() as u64 != size {
                return Err(RestoreError::Refused {
                    upload,
                    cause: OpenFailed::Forged,
                });
            }
            Ok(Some((Bytes::from(plain), index + 1)))
        }
    })
}

#[cfg(test)]
#[path = "backup_restore_tests.rs"]
mod tests;
