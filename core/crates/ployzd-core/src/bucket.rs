use std::{sync::Arc, time::Duration};

use bytes::Bytes;
use futures_util::TryStreamExt as _;
use object_store::{
    ClientOptions, ObjectStore, ObjectStoreExt as _, PutMode, PutOptions, PutPayload,
    UpdateVersion,
    aws::{AmazonS3Builder, S3ConditionalPut},
    client::{HttpClient, HttpConnector},
    path::Path,
};
use ployz_core::{VolumeOrigin, backup::BucketCredentials};
use uuid::Uuid;

#[derive(Clone)]
pub(crate) struct Bucket {
    store: Arc<dyn ObjectStore>,
}

#[derive(Debug, thiserror::Error)]
pub enum BucketError {
    #[error("another write to {0} landed first")]
    Conflict(String),
    #[error("the bucket endpoint must be https: {0}")]
    Insecure(url::Url),
    #[error("The bucket refused this key.")]
    Refused,
    #[error("The bucket wasn't found at that endpoint.")]
    Missing,
    #[error("The bucket didn't answer.")]
    Unanswered,
}

impl BucketError {
    pub(crate) const fn lasting(&self) -> bool {
        matches!(self, Self::Refused | Self::Missing | Self::Insecure(_))
    }
}

impl From<object_store::Error> for BucketError {
    fn from(error: object_store::Error) -> Self {
        tracing::warn!(error = %ployz_core::error_chain::inline(&error), "the bucket refused a request");
        match error {
            object_store::Error::PermissionDenied { .. }
            | object_store::Error::Unauthenticated { .. } => Self::Refused,
            object_store::Error::NotFound { .. } => Self::Missing,
            object_store::Error::Generic { .. }
            | object_store::Error::InvalidPath { .. }
            | object_store::Error::JoinError { .. }
            | object_store::Error::NotSupported { .. }
            | object_store::Error::AlreadyExists { .. }
            | object_store::Error::Precondition { .. }
            | object_store::Error::NotModified { .. }
            | object_store::Error::NotImplemented { .. }
            | object_store::Error::UnknownConfigurationKey { .. }
            | _ => Self::Unanswered,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Versioned {
    pub(crate) bytes: Bytes,
    pub(crate) etag: String,
}

impl Bucket {
    pub(crate) fn reach(access: &ployz_core::BucketAccess) -> Result<Self, BucketError> {
        Self::open(
            &access.endpoint,
            &access.bucket,
            &access.region,
            &access.credentials,
        )
    }

    pub(crate) fn open(
        endpoint: &url::Url,
        bucket: &str,
        region: &str,
        credentials: &BucketCredentials,
    ) -> Result<Self, BucketError> {
        if endpoint.scheme() != "https" {
            return Err(BucketError::Insecure(endpoint.clone()));
        }
        Self::at(endpoint, bucket, region, credentials)
    }

    fn at(
        endpoint: &url::Url,
        bucket: &str,
        region: &str,
        credentials: &BucketCredentials,
    ) -> Result<Self, BucketError> {
        let store = AmazonS3Builder::new()
            .with_endpoint(endpoint.as_str().trim_end_matches('/'))
            .with_bucket_name(bucket)
            .with_region(region)
            .with_access_key_id(&credentials.access_key_id)
            .with_secret_access_key(&credentials.secret_access_key)
            .with_conditional_put(S3ConditionalPut::ETagMatch)
            .with_http_connector(StaysAtEndpoint)
            .build()?;
        Ok(Self {
            store: Arc::new(store),
        })
    }

    #[cfg(test)]
    pub(crate) fn in_memory() -> Self {
        Self {
            store: Arc::new(object_store::memory::InMemory::new()),
        }
    }

    #[cfg(test)]
    pub(crate) fn in_memory_reading_in(each: Duration, byte: Duration) -> Self {
        use object_store::throttle::{ThrottleConfig, ThrottledStore};
        let slow = ThrottleConfig {
            wait_get_per_call: each,
            wait_get_per_byte: byte,
            ..ThrottleConfig::default()
        };
        Self {
            store: Arc::new(ThrottledStore::new(
                object_store::memory::InMemory::new(),
                slow,
            )),
        }
    }

    pub(crate) async fn read(&self, key: &Path) -> Result<Option<Versioned>, BucketError> {
        let got = match self.store.get(key).await {
            Ok(got) => got,
            Err(object_store::Error::NotFound { .. }) => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let etag = got.meta.e_tag.clone().unwrap_or_default();
        Ok(Some(Versioned {
            bytes: got.bytes().await?,
            etag,
        }))
    }

    pub(crate) async fn create(&self, key: &Path, bytes: Vec<u8>) -> Result<String, BucketError> {
        self.conditional(key, bytes, PutMode::Create).await
    }

    pub(crate) async fn replace(
        &self,
        key: &Path,
        bytes: Vec<u8>,
        etag: &str,
    ) -> Result<String, BucketError> {
        self.conditional(
            key,
            bytes,
            PutMode::Update(UpdateVersion {
                e_tag: Some(etag.to_owned()),
                version: None,
            }),
        )
        .await
    }

    pub(crate) async fn put(&self, key: &Path, bytes: Vec<u8>) -> Result<(), BucketError> {
        self.store.put(key, PutPayload::from(bytes)).await?;
        Ok(())
    }

    pub(crate) async fn list(&self, prefix: &Path) -> Result<Vec<Path>, BucketError> {
        Ok(self
            .store
            .list(Some(prefix))
            .map_ok(|meta| meta.location)
            .try_collect()
            .await?)
    }

    pub(crate) async fn volumes(&self) -> Result<Vec<VolumeOrigin>, BucketError> {
        let prefix = Path::from(VOLUMES_PREFIX);
        let listed = match self.store.list_with_delimiter(Some(&prefix)).await {
            Ok(listed) => listed,
            Err(maybe_a_refused_key) => {
                self.read(&key_copy_key()).await?;
                return Err(maybe_a_refused_key.into());
            }
        };
        Ok(listed
            .common_prefixes
            .iter()
            .filter_map(|prefix| VolumeOrigin::parse(prefix.filename()?).ok())
            .collect())
    }

    pub(crate) async fn delete(&self, key: &Path) -> Result<(), BucketError> {
        match self.store.delete(key).await {
            Ok(()) | Err(object_store::Error::NotFound { .. }) => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    async fn conditional(
        &self,
        key: &Path,
        bytes: Vec<u8>,
        mode: PutMode,
    ) -> Result<String, BucketError> {
        let options = PutOptions {
            mode,
            ..PutOptions::default()
        };
        match self
            .store
            .put_opts(key, PutPayload::from(bytes), options)
            .await
        {
            Ok(put) => Ok(put.e_tag.unwrap_or_default()),
            Err(
                object_store::Error::Precondition { .. }
                | object_store::Error::AlreadyExists { .. },
            ) => Err(BucketError::Conflict(key.to_string())),
            Err(error) => Err(error.into()),
        }
    }
}

#[derive(Debug)]
struct StaysAtEndpoint;

impl HttpConnector for StaysAtEndpoint {
    fn connect(&self, _: &ClientOptions) -> object_store::Result<HttpClient> {
        let client = ployz_core::http_client_builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .read_timeout(Duration::from_secs(60))
            .build()
            .map_err(|source| object_store::Error::Generic {
                store: "S3",
                source: Box::new(source),
            })?;
        Ok(HttpClient::new(client))
    }
}

const VOLUMES_PREFIX: &str = "ployz/volumes";

pub(crate) fn key_copy_key() -> Path {
    Path::from("ployz/sealing-key")
}

/// Where a passkey's or Device's copy of the Sealing Key is kept, by its holder code.
pub(crate) fn holder_copy_key(holder: ployz_core::DeviceCode) -> Path {
    Path::from(format!("ployz/sealing-key-copies/{holder}"))
}

pub(crate) fn record_key() -> Path {
    Path::from("ployz/bucket-record")
}

pub(crate) fn volume_prefix(volume: VolumeOrigin) -> Path {
    Path::from(format!("{VOLUMES_PREFIX}/{volume}"))
}

pub(crate) fn catalog_key(volume: VolumeOrigin) -> Path {
    volume_prefix(volume).join("catalog")
}

pub(crate) fn attempt_prefix(volume: VolumeOrigin, upload: u64, attempt: Uuid) -> Path {
    volume_prefix(volume).join(format!("{upload:020}-{attempt}"))
}

pub(crate) fn upload_of(volume: VolumeOrigin, key: &Path) -> Option<(u64, Uuid)> {
    let prefix = volume_prefix(volume);
    let mut parts = key.prefix_match(&prefix)?;
    let part = parts.next()?;
    let (upload, attempt) = part.as_ref().split_once('-')?;
    Some((upload.parse().ok()?, attempt.parse().ok()?))
}

#[cfg(test)]
#[path = "bucket_tests.rs"]
mod tests;
