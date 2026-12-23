//! Organization-scoped Sealing Key pin lookups used when sealing or approving joins.

use std::path::Path;

use ployz_core::RpcErrorCode;

use crate::cloud;
use crate::cloud::account::Credential;
use crate::cloud::login::CredentialStore;
use crate::connect::Client;
use crate::failure::Failure as Error;
use crate::sealing_pin::{Pin, Pins, SealTo};

/// What a seal through `client` checks its key against: the entry's own report over a
/// connection the person chose, else this computer's pin for the Organization the
/// sign-in acts in.
///
/// # Errors
///
/// Fails when Cloud can't say which Organization the sign-in acts in, or the pins can't
/// be read.
pub async fn seal_to(config: &Path, client: &Client) -> Result<SealTo, Error> {
    SealTo::of(client, async || organization_pin(config).await).await
}

/// The key this computer pinned for the Organization its sign-in acts in, not another
/// Organization's: one Device may hold pins for several.
///
/// # Errors
///
/// Fails when Cloud can't say which Organization the sign-in acts in, or the pins can't
/// be read.
pub async fn organization_pin(config: &Path) -> Result<Option<Pin>, Error> {
    let credential = cloud::account::from_env(&CredentialStore::beside(config)).await?;
    pin_for(config, &credential).await
}

/// The key this computer pinned for the Organization `credential` acts in.
///
/// # Errors
///
/// As [`organization_pin`].
pub async fn pin_for(config: &Path, credential: &Credential) -> Result<Option<Pin>, Error> {
    let organization = cloud::account::acting_in(credential).await?;
    Ok(Pins::beside(config).get(&organization.id)?)
}

/// [`seal_to`] for signing a join: the Organization must come from this computer's own
/// sign-in, never from Cloud's answer, since this Device may be pinned in several.
///
/// # Errors
///
/// Refuses under an Organization Token, and fails as [`seal_to`] does.
pub async fn join_seal_to(config: &Path, client: &Client) -> Result<SealTo, Error> {
    SealTo::of(client, async || join_pin(config).await).await
}

/// [`organization_pin`] for signing a join, refused under an Organization Token: with a
/// token, Cloud's answer names the Organization, and Cloud could pick another one this
/// Device is pinned in.
///
/// # Errors
///
/// Refuses under an Organization Token, and fails as [`organization_pin`] does.
pub async fn join_pin(config: &Path) -> Result<Option<Pin>, Error> {
    let credential = cloud::account::from_env(&CredentialStore::beside(config)).await?;
    if matches!(credential, Credential::Token { .. }) {
        return Err(Error::coded(
            RpcErrorCode::Unsupported,
            "A Server join relayed through Ployz Cloud is approved only from this computer's \
             own sign-in, not with PLOYZ_KEY. Unset PLOYZ_KEY and run ployz login, or \
             approve over --connect ssh://<server>. Nothing was approved.",
        ));
    }
    organization_pin(config).await
}
