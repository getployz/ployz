//! The registry logins a Cluster keeps, which its Servers pull private images with.

use ployz_core::{
    Hint, LIST_REGISTRY_LOGINS_CAPABILITY, ListRegistryLoginsRequest, NotARegistry, RegistryAuth,
    RegistryLoginChange, RegistryLoginSet, RegistryLogins, RpcErrorCode,
    SET_REGISTRY_LOGIN_CAPABILITY, SealingPublicKey, SetRegistryLoginRequest, op, seal_login,
};
use serde_json::json;

use super::{Call, Client};
use crate::failure::Failure;

/// The host a login for `registry`, as a person typed it, is kept under.
///
/// # Errors
/// Refuses what names no registry, and a host of Ployz's own.
pub fn host(registry: &str) -> Result<String, Failure> {
    ployz_core::registry_host(registry).map_err(|error: NotARegistry| {
        Failure::caused(
            RpcErrorCode::InvalidArgument,
            "Could not read the registry",
            error,
        )
    })
}

/// Seal `auth` for `host` to `seal_for`, the Cluster Sealing Key [`crate::sealing_pin`]
/// checked, and save it. `not_on_ployz` is the person's word that the registry and its
/// sign-in run elsewhere.
///
/// # Errors
/// Returns the Server's refusal, which names each Server that must be upgraded first.
pub async fn save(
    client: &Client,
    seal_for: &SealingPublicKey,
    host: &str,
    auth: &RegistryAuth,
    not_on_ployz: bool,
) -> Result<RegistryLoginSet, Failure> {
    let login = seal_login(seal_for, host, auth).map_err(|error| {
        Failure::caused(
            RpcErrorCode::Internal,
            "Could not seal the registry login",
            error,
        )
    })?;
    change(client, RegistryLoginChange::Save(login), not_on_ployz).await
}

/// Stop using the login kept for `host`.
///
/// # Errors
/// Returns the Server's refusal.
pub async fn remove(client: &Client, host: String) -> Result<RegistryLoginSet, Failure> {
    change(client, RegistryLoginChange::Remove(host), false).await
}

async fn change(
    client: &Client,
    change: RegistryLoginChange,
    not_on_ployz: bool,
) -> Result<RegistryLoginSet, Failure> {
    require(client, SET_REGISTRY_LOGIN_CAPABILITY).await?;
    Ok(client
        .call_shared::<op::SetRegistryLogin>(
            SetRegistryLoginRequest {
                change,
                not_on_ployz,
            },
            Call::once(),
        )
        .await
        .map_err(crate::connect::rpc_error)?)
}

/// The registries the Cluster keeps a login for, by host. Never a username or a token.
///
/// # Errors
/// Returns the Server's refusal.
pub async fn list(client: &Client) -> Result<RegistryLogins, Failure> {
    require(client, LIST_REGISTRY_LOGINS_CAPABILITY).await?;
    Ok(client
        .call_shared::<op::ListRegistryLogins>(ListRegistryLoginsRequest {}, Call::once())
        .await
        .map_err(crate::connect::rpc_error)?)
}

async fn require(client: &Client, capability: &str) -> Result<(), Failure> {
    if client
        .supports(None, capability)
        .await
        .map_err(crate::connect::rpc_error)?
    {
        return Ok(());
    }
    Err(Failure::detailed(
        RpcErrorCode::Unsupported,
        "This Server's Ployz release can't keep a registry login.",
        json!({ "capability": capability }),
    )
    .hint(Hint::Next("ployz server upgrade".into())))
}
