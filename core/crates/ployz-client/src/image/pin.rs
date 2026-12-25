//! Pin an image tag to the digest its registry serves it under, so a Deploy approves one
//! image and a Machine pulls exactly that. The CLI asks the registry itself, over TLS and
//! without credentials: Cloud never answers the lookup. Only a registry that wants a login
//! sends the question to a Server, which holds the ones the Cluster keeps.

use std::time::Duration;

use oci_client::{
    Client, Reference,
    client::{ClientConfig, ClientProtocol},
    errors::{OciDistributionError, OciErrorCode},
    secrets::RegistryAuth,
};
use ployz_core::{
    ImageResolved, ResolveImageRequest, RpcError, RpcErrorCode,
    authority::deploy::content_addressed, op,
};
use thiserror::Error;

use crate::{
    cluster::{Call, Deadline},
    connect::{Client as Cluster, rpc_error},
};

/// How long one registry lookup may take, token exchange included.
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(10);

/// How long a Server may take to answer, which gives its registry ten seconds.
pub(crate) const SERVER_TIMEOUT: Duration = Duration::from_secs(20);

/// An image reference that names its content: what the person wrote, then `@sha256:` and
/// the registry's index digest. Docker pulls the digest and ignores the tag before it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PinnedImage(String);

impl PinnedImage {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Error)]
pub enum PinError {
    #[error("`{reference}` can't be pinned: it isn't a tag reference.")]
    NotATag { reference: String },
    /// The registry wants credentials to read the image, or doesn't say the image exists.
    #[error("{registry} wants credentials to read `{reference}`.")]
    NeedsCredentials { registry: String, reference: String },
    #[error(
        "{registry} wants a login to read `{reference}`, or doesn't have it. Save one with `ployz registry login {registry} --username NAME`."
    )]
    NoLogin { registry: String, reference: String },
    /// What the registry said stays in the Server's log, so this names each likely cause.
    #[error(
        "{registry} gave no image for `{reference}` with the saved login. Check the tag and that the registry is up, or save the login again with `ployz registry login {registry} --username NAME`."
    )]
    LoginRefused { registry: String, reference: String },
    #[error(
        "{registry} wants a login to read `{reference}`, and this Server's Ployz can't look up a private tag. Upgrade it with `ployz server upgrade`, or name the image by digest."
    )]
    OlderServer { registry: String, reference: String },
    #[error("The Server didn't look up `{reference}` with the saved login.")]
    Unasked {
        reference: String,
        #[source]
        source: Box<RpcError>,
    },
    #[error("{registry} didn't answer within {} seconds.", LOOKUP_TIMEOUT.as_secs())]
    TimedOut { registry: String },
    #[error("{registry} didn't give a digest for `{reference}`.")]
    Unread {
        registry: String,
        reference: String,
        #[source]
        source: OciDistributionError,
    },
}

/// Pin `reference`, a tag on a public registry, to the digest of its manifest index or
/// image manifest, whichever the tag names, so it matches what `docker pull` resolves.
///
/// # Errors
/// [`PinError::NeedsCredentials`] when the registry refuses an anonymous read,
/// [`PinError::TimedOut`] after ten seconds, [`PinError::Unread`] when it answers
/// without a usable digest or can't be reached, and [`PinError::NotATag`] for a
/// reference that is not parseable or already carries a digest.
pub async fn pin_public(reference: &str) -> Result<PinnedImage, PinError> {
    pin(reference, ClientProtocol::Https).await
}

/// [`pin_public`], and for an image its registry shows only with a login, the digest a Server
/// reads with the one the Cluster keeps.
///
/// # Errors
/// As [`pin_public`], and why the Server has no digest either.
pub async fn pin_image(client: &Cluster, reference: &str) -> Result<PinnedImage, PinError> {
    pin_with(client, reference, ClientProtocol::Https).await
}

async fn pin_with(
    client: &Cluster,
    reference: &str,
    protocol: ClientProtocol,
) -> Result<PinnedImage, PinError> {
    match pin(reference, protocol).await {
        Err(PinError::NeedsCredentials {
            registry,
            reference,
        }) => {
            let registry = ployz_core::login_host(&reference)
                .map(str::to_owned)
                .unwrap_or(registry);
            pin_private(client, registry, reference).await
        }
        done => done,
    }
}

async fn pin_private(
    client: &Cluster,
    registry: String,
    reference: String,
) -> Result<PinnedImage, PinError> {
    let request = ResolveImageRequest {
        image: reference.clone(),
    };
    let call = Call::once().within(Deadline::Target(SERVER_TIMEOUT));
    let answer = client.call_shared::<op::ResolveImage>(request, call).await;
    match answer.map_err(rpc_error) {
        Ok(ImageResolved::Digest(digest)) => Ok(PinnedImage(format!("{reference}@{digest}"))),
        Ok(ImageResolved::NoLogin) => Err(PinError::NoLogin {
            registry,
            reference,
        }),
        Ok(ImageResolved::Unread) => Err(PinError::LoginRefused {
            registry,
            reference,
        }),
        Err(error) if error.code == RpcErrorCode::Unsupported => Err(PinError::OlderServer {
            registry,
            reference,
        }),
        Err(error) => Err(PinError::Unasked {
            reference,
            source: Box::new(error),
        }),
    }
}

async fn pin(reference: &str, protocol: ClientProtocol) -> Result<PinnedImage, PinError> {
    let not_a_tag = || PinError::NotATag {
        reference: reference.to_owned(),
    };
    if reference.contains('@') {
        return Err(not_a_tag());
    }
    let parsed: Reference = reference.parse().map_err(|_| not_a_tag())?;
    let registry = parsed.registry().to_owned();
    ployz_core::ensure_tls_provider();
    let client = Client::new(ClientConfig {
        protocol,
        connect_timeout: Some(LOOKUP_TIMEOUT),
        read_timeout: Some(LOOKUP_TIMEOUT),
        ..ClientConfig::default()
    });
    let digest = tokio::time::timeout(
        LOOKUP_TIMEOUT,
        client.fetch_manifest_digest(&parsed, &RegistryAuth::Anonymous),
    )
    .await
    .map_err(|_| PinError::TimedOut {
        registry: registry.clone(),
    })?
    .map_err(|source| refused(&registry, reference, source))?;
    let pinned = format!("{reference}@{digest}");
    if !content_addressed(&pinned) {
        return Err(PinError::Unread {
            registry,
            reference: reference.to_owned(),
            source: OciDistributionError::RegistryNoDigestError,
        });
    }
    Ok(PinnedImage(pinned))
}

fn refused(registry: &str, reference: &str, source: OciDistributionError) -> PinError {
    let wants_credentials = matches!(
        &source,
        OciDistributionError::AuthenticationFailure(_)
            | OciDistributionError::UnauthorizedError { .. }
            | OciDistributionError::ServerError {
                code: 401 | 403,
                ..
            }
    ) || matches!(
        &source,
        OciDistributionError::RegistryError { envelope, .. }
            if envelope.errors.iter().any(|error| {
                matches!(error.code, OciErrorCode::Unauthorized | OciErrorCode::Denied)
            })
    );
    if wants_credentials {
        PinError::NeedsCredentials {
            registry: registry.to_owned(),
            reference: reference.to_owned(),
        }
    } else {
        PinError::Unread {
            registry: registry.to_owned(),
            reference: reference.to_owned(),
            source,
        }
    }
}

#[cfg(test)]
#[path = "pin_tests.rs"]
mod tests;
