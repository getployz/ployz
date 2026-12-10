//! Cloud tokens and signed-in devices: listing, making and revoking them.

use ployz_core::MachineId;
use reqwest::Method;
use serde::{Deserialize, Serialize};

use super::{calls::call, credential::Credential};
use crate::cloud::login::LoginError;

/// An Organization Token as listed: never its secret.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct TokenEntry {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) created_at: String,
    pub(crate) expires_at: String,
    pub(crate) expired: bool,
    pub(crate) current: bool,
    #[serde(default)]
    pub(crate) kind: TokenKind,
    pub(crate) scope: String,
    /// Whose token it is. A Cloud older than 0.3.2 names no owner.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) owner: Option<TokenOwner>,
}

/// The member a listed token acts as; `you` when that is the caller.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct TokenOwner {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) email: String,
    pub(crate) you: bool,
}

/// What a CI key's Cloud token carries when it is made: the hash of the token the key
/// derives, never the token, and the one Environment it may change, by ID, when the key
/// names one.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub(crate) struct CiToken {
    pub(crate) secret_hash: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) environment_id: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum TokenKind {
    #[default]
    Cli,
    Agent,
    #[serde(other)]
    Unrecognized,
}

impl TokenKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Cli => "cli",
            Self::Agent => "agent",
            Self::Unrecognized => "other",
        }
    }
}

/// A signed-in device of the caller's.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct DeviceEntry {
    pub(crate) id: String,
    pub(crate) created_at: String,
    pub(crate) expires_at: String,
    pub(crate) current: bool,
}

/// A revoked token or device whose Clear some Servers haven't confirmed yet.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct RevokingEntry {
    pub(crate) id: String,
    pub(crate) kind: CredentialKind,
    /// Servers still holding its Management Client.
    pub(crate) unconfirmed: Vec<MachineId>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum CredentialKind {
    /// A Cloud token: a CI key's or an agent login's.
    Token,
    Device,
    #[serde(other)]
    Unrecognized,
}

/// The Organization's tokens, the caller's signed-in devices, and revocations still to confirm.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Credentials {
    pub(crate) tokens: Vec<TokenEntry>,
    pub(crate) devices: Vec<DeviceEntry>,
    pub(crate) revoking: Vec<RevokingEntry>,
}

/// Which Servers (by Machine ID) confirmed clearing a revoked credential's Management Client.
/// Cloud refuses the credential at once either way; `unconfirmed` Servers still let its key in.
#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct ServerClears {
    pub(crate) confirmed: Vec<MachineId>,
    pub(crate) unconfirmed: Vec<MachineId>,
}

/// A token just made: the one reply that carries its secret, which a CI key's never does.
#[derive(Serialize, Deserialize)]
pub(crate) struct NewToken {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) organization: String,
    pub(crate) expires_at: String,
    #[serde(default)]
    pub(crate) secret: Option<String>,
    #[serde(default)]
    pub(crate) kind: TokenKind,
    pub(crate) scope: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Removed {
    pub(crate) id: String,
    pub(crate) kind: CredentialKind,
}

/// The Organization's tokens and the caller's signed-in devices.
///
/// # Errors
///
/// Returns a Cloud failure.
pub(crate) async fn credentials(credential: &Credential) -> Result<Credentials, LoginError> {
    call(credential, Method::GET, "tokens", None).await
}

/// Make a token acting as the caller in the caller's Organization: an agent login's, or,
/// with `ci`, a CI key's.
///
/// # Errors
///
/// Returns a Cloud failure; a rejected name or expiry is HTTP 422.
pub(crate) async fn new_token(
    credential: &Credential,
    name: &str,
    kind: TokenKind,
    expires_in_days: u16,
    ci: Option<&CiToken>,
) -> Result<NewToken, LoginError> {
    #[derive(Serialize)]
    struct Body<'a> {
        name: &'a str,
        kind: TokenKind,
        expires_in_days: u16,
        #[serde(flatten, skip_serializing_if = "Option::is_none")]
        ci: Option<&'a CiToken>,
    }
    #[derive(Deserialize)]
    struct Reply {
        token: NewToken,
    }
    let body = serde_json::to_value(Body {
        name,
        kind,
        expires_in_days,
        ci,
    })
    .expect("a token request serializes");
    let reply: Reply = call(credential, Method::POST, "tokens", Some(&body)).await?;
    Ok(reply.token)
}

/// Revoke a token of the Organization, or sign out one of the caller's devices, then clear
/// its Management Client on each Server. Rerun on a revoked id, it retries unconfirmed Servers.
///
/// # Errors
///
/// Returns [`LoginError::UnknownCredential`] when there is no such id, or a Cloud failure.
pub(crate) async fn remove_token(
    credential: &Credential,
    id: &str,
) -> Result<(Removed, ServerClears), LoginError> {
    #[derive(Deserialize)]
    struct Reply {
        removed: Removed,
        servers: ServerClears,
    }
    match call::<Reply>(credential, Method::DELETE, &format!("tokens/{id}"), None).await {
        Ok(reply) => Ok((reply.removed, reply.servers)),
        Err(LoginError::Status { status: 404, .. }) => Err(LoginError::UnknownCredential(
            crate::cli::shown::Minted::parse(id).map_or_else(
                || crate::cli::Shown::placeholder("CREDENTIAL"),
                |id| crate::cli::shown::of(&id),
            ),
        )),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud::account::{
        credential, organizations,
        testing::{fake_cloud, signed_in_store, token},
    };

    #[test]
    fn a_token_or_credential_kind_from_a_newer_cloud_still_lists() {
        let listed: Credentials = serde_json::from_value(serde_json::json!({
            "tokens": [{
                "id": "00000000-0000-4000-8000-00000000000a", "name": "ci",
                "created_at": "2026-11-01", "expires_at": "2027-01-30",
                "expired": false, "current": false, "kind": "future_kind", "scope": "full",
            }],
            "devices": [],
            "revoking": [{ "id": "x", "kind": "future_kind", "unconfirmed": [] }],
        }))
        .unwrap();
        let [token] = listed.tokens.as_slice() else {
            panic!("one token");
        };
        assert_eq!(token.kind, TokenKind::Unrecognized);
        assert_eq!(token.kind.as_str(), "other");
        let [revoking] = listed.revoking.as_slice() else {
            panic!("one revocation");
        };
        assert_eq!(revoking.kind, CredentialKind::Unrecognized);
    }

    #[tokio::test]
    async fn a_refused_credential_names_its_fix() {
        let cloud = fake_cloud(|route, _| match route {
            "GET /api/cli/tokens" => (401, serde_json::json!({ "code": "UNAUTHORIZED" })),
            _ => (403, serde_json::json!({ "code": "FORBIDDEN" })),
        });
        let (_dir, store) = signed_in_store(&cloud);
        let device = credential(&store, None, None).await.unwrap();
        assert!(matches!(credentials(&device).await, Err(LoginError::Ended)));
        assert!(matches!(
            credentials(&token(&cloud)).await,
            Err(LoginError::TokenRefused)
        ));
        let error = organizations(&device).await.unwrap_err();
        assert!(
            matches!(&error, LoginError::NotMember(slug) if slug == "acme"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn cloud_answers_become_their_own_errors() {
        let cloud = fake_cloud(|_, _| (404, serde_json::json!({ "code": "NOT_FOUND" })));
        let credential = token(&cloud);
        let error = remove_token(&credential, "t1").await.unwrap_err();
        assert!(matches!(error, LoginError::UnknownCredential(_)), "{error}");
        // A Cloud without the CLI surface (or with it switched off).
        let error = credentials(&credential).await.unwrap_err();
        assert!(matches!(error, LoginError::Unsupported(_)), "{error}");
    }

    #[tokio::test]
    async fn a_ci_keys_token_sends_only_its_hash() {
        let cloud = fake_cloud(|route, body| match route {
            "POST /api/cli/tokens" => {
                let body: serde_json::Value = serde_json::from_str(body).unwrap();
                assert_eq!(
                    body,
                    serde_json::json!({
                        "name": "ci", "kind": "cli", "expires_in_days": 30,
                        "secret_hash": "ab", "environment_id": "e1",
                    })
                );
                (
                    200,
                    serde_json::json!({ "token": {
                        "id": "t1", "name": "ci", "organization": "acme",
                        "expires_at": "2026-10-29T00:00:00.000Z", "kind": "cli",
                        "scope": "Deploy shop/staging",
                    } }),
                )
            }
            other => panic!("unexpected {other}"),
        });
        let ci = CiToken {
            secret_hash: "ab".into(),
            environment_id: Some("e1".into()),
        };
        let made = new_token(&token(&cloud), "ci", TokenKind::Cli, 30, Some(&ci))
            .await
            .unwrap();
        assert_eq!(made.secret, None);
        assert_eq!(made.scope, "Deploy shop/staging");
    }
}
