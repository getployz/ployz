//! `ployz build --cloud`: a build under an automatic deploy rule, on the GitHub run the
//! rule's workflow started.
//!
//! The runner checks out the commit GitHub ran, or under a preview rule one a person
//! approved, never one Cloud names alone. Everything Cloud relays at check-in (the rule,
//! the Cluster key, the attest key, the deployment, an approval) goes into the grant
//! token's audience or opens the secrets, so a lie fails a check on the Machine or here.
//! The runner's GitHub token credentials stay in this process: Buildx gets a fresh
//! environment.
//!
//!   check-in ─▶ grant token (holder K, recipient R) ─▶ grant ─▶ secrets opened with A
//!     ─▶ build with the rule's policy ─▶ push ─▶ image token (image, A)

use ployz_core::{
    BuildGrantId, GithubToken, RpcErrorCode, ServiceName, X25519Secret,
    authority::{
        AttestKey, AutoDeployRule, BuildClaim, BuildPolicy, BuildStage, BuiltImageDigest,
        CommitApproval, CommitAuthority, CommitSha, PolicyDigest, RecipientKey, RuleId,
        SelectedCommit, Signed, rule::PolicyCache,
    },
    separation,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::BuildCommandError;
use crate::handlers::Error;
use ployz_build::preparation::{BuildInput, Prepared};

/// What Cloud relays to a rule build at check-in. None of it is trusted here: the
/// Machine checks the rule and the audience, and the secrets open only with the real
/// attest key.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CheckedIn {
    /// Cloud's handle for this build, which its reports name.
    pub(super) build: String,
    pub(super) rule: Signed<AutoDeployRule>,
    pub(super) cluster: ployz_core::SealingPublicKey,
    pub(super) attest: AttestKey,
    pub(super) service: ServiceName,
    /// The Deployment's lowering input narrowed to the Service, its Sealed values sealed.
    pub(super) deployment: Value,
    /// A person's approval of the commit for one preview, which no branch head need hold.
    #[serde(default)]
    pub(super) approval: Option<Signed<CommitApproval>>,
    #[serde(default)]
    pub(super) selected: Option<Signed<SelectedCommit>>,
}

impl CheckedIn {
    pub(super) fn authority(&self) -> Result<CommitAuthority, Error> {
        match (&self.approval, &self.selected) {
            (None, None) => Ok(CommitAuthority::Head),
            (Some(approval), None) => Ok(CommitAuthority::Approved(approval.clone())),
            (None, Some(selected)) => Ok(CommitAuthority::Selected(selected.clone())),
            (Some(_), Some(_)) => Err(BuildCommandError::Rule(
                "Cloud relayed both a preview's approval and a picked commit",
            )
            .into()),
        }
    }
}

#[derive(Debug, Deserialize)]
pub(super) struct CheckIns {
    pub(super) builds: Vec<CheckedIn>,
    #[serde(rename = "budgetMs")]
    pub(super) budget_ms: u64,
    pub(super) failed: Vec<Unstartable>,
}

#[derive(Debug, Deserialize)]
pub(super) struct Unstartable {
    pub(super) service: ServiceName,
    pub(super) message: String,
}

/// What a build takes from the relayed rule, once its signature checks.
pub(super) struct Opened {
    pub(super) rule: RuleId,
    pub(super) generation: u64,
    namespace: ployz_core::Namespace,
    preview: bool,
    secrets: Option<ployz_core::authority::SealedDigest>,
    /// The policy a build of the Service runs under; `None` when it names no such Service.
    policy: Option<BuildPolicy>,
}

/// Check the relayed rule's signature and take what the build needs for `service`.
///
/// # Errors
/// Refuses a rule whose signature does not check.
pub(super) fn open(
    signed: &Signed<AutoDeployRule>,
    service: &ServiceName,
    authority: &CommitAuthority,
) -> Result<Opened, Error> {
    let rule = signed
        .open()
        .map_err(|_| BuildCommandError::Rule("Cloud relayed no readable rule"))?;
    Ok(Opened {
        rule: rule.rule,
        generation: rule.generation,
        namespace: rule.namespace.clone(),
        preview: rule.preview.is_some(),
        secrets: rule.service(service).and_then(|named| named.secrets),
        policy: rule.build_policy(service, authority),
    })
}

/// What the runner asks Cloud to relay to the grant Machine. Its own word, which the
/// grant token's audience binds.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct GrantAsk<'a> {
    pub(super) proof: &'a GithubToken,
    pub(super) service: &'a ServiceName,
    pub(super) holder: BuildGrantId,
    pub(super) recipient: RecipientKey,
    pub(super) commit: CommitSha,
    pub(super) authority: CommitAuthority,
}

/// The grant Machine Cloud relayed the ask to.
#[derive(Deserialize)]
pub(super) struct Granted {
    pub(super) machine: String,
}

/// The rule's policy for `service`, once the deployment Cloud sent builds exactly it.
/// `prepared` is the frozen deployment the build then captures, so what is checked
/// here is what is built.
///
/// # Errors
/// Refuses a rule without the Service, a deployment that does not build it from a
/// checkout, and one whose build inputs differ from the policy in any field, before any
/// token is asked for.
pub(super) fn policy<'rule>(
    rule: &'rule Opened,
    service: &ServiceName,
    prepared: &Prepared,
) -> Result<&'rule BuildPolicy, Error> {
    let policy = rule.policy.as_ref().ok_or(BuildCommandError::Rule(
        "the rule does not build this Service",
    ))?;
    let input = prepared.input_of(service).ok_or(BuildCommandError::Rule(
        "the deployment does not build the Service from Git",
    ))?;
    let derived = if rule.preview {
        if ployz_core::PreviewNamespace::of(prepared.namespace()).is_none() {
            return Err(BuildCommandError::Rule(
                "the deployment Cloud sent does not build with the rule's policy; refusing to build",
            )
            .into());
        }
        BuildPolicy::derive_preview(
            input.root_dir,
            input.settings,
            input.service,
            policy.platforms.clone(),
            policy.cache,
            prepared.namespace(),
        )
        .ok()
    } else {
        Some(derived(&input, policy))
    };
    if derived.as_ref() != Some(policy) {
        return Err(BuildCommandError::Rule(
            "the deployment Cloud sent does not build with the rule's policy; refusing to build",
        )
        .into());
    }
    Ok(policy)
}

/// The policy `input` builds with. Platforms and cache are the rule's own: the build
/// takes them from the policy, not from Cloud.
fn derived(input: &BuildInput<'_>, rule: &BuildPolicy) -> BuildPolicy {
    BuildPolicy::derive(
        input.root_dir,
        input.settings,
        input.service,
        rule.platforms.clone(),
        rule.cache,
    )
}

/// The grant token's claim: this build's keys, at `commit` under `authority`, under the
/// relayed rule.
///
/// # Errors
/// Only when the policy cannot be hashed.
pub(super) fn grant_claim(
    checked_in: &CheckedIn,
    rule: &Opened,
    policy: &BuildPolicy,
    (commit, authority): (CommitSha, CommitAuthority),
    holder: BuildGrantId,
    recipient: RecipientKey,
) -> Result<BuildClaim, Error> {
    Ok(BuildClaim {
        cluster: checked_in.cluster,
        rule: rule.rule,
        generation: rule.generation,
        service: checked_in.service.clone(),
        policy: PolicyDigest::of(policy).map_err(Error::command)?,
        commit,
        authority,
        stage: BuildStage::Grant { holder, recipient },
    })
}

/// The image token's claim: the grant's, naming the pushed `image` and the attest key
/// the secrets opened with.
pub(super) fn built_claim(
    grant: &BuildClaim,
    image: BuiltImageDigest,
    attest: AttestKey,
) -> BuildClaim {
    BuildClaim {
        stage: BuildStage::Built { image, attest },
        ..grant.clone()
    }
}

/// The Actions cache scope of a rule build: a digest of its policy and of `attest`, the
/// attest key its secrets opened with. `None` keeps the cache off. A preview rule's policy
/// has it off ([`AutoDeployRule::build_policy`]), and the grant's audience binds that
/// policy, so a rule relayed as no preview's gets no grant. A build of a commit a person
/// approved, which only a preview rule admits, has it off whatever the relayed rule says.
///
/// BuildKit leaves secret values out of its cache keys, so a scope shared with a build
/// that opened values from another key would let that build's layers into honest
/// builds. Only the Machine holds the Cluster's attest key, and it seals, even an empty
/// set, only after admitting the grant: the pinned builder, the approved branch's head,
/// the rule's policy. So every build that writes the Cluster's scope is one the Machine
/// admitted, built with the Cluster's own values, and a build fed another key writes a
/// scope no honest build reads.
pub(super) fn cache_scope(
    opened: &Opened,
    service: &ServiceName,
    policy: &BuildPolicy,
    authority: &CommitAuthority,
    attest: &AttestKey,
) -> Result<Option<String>, Error> {
    match (policy.cache, authority) {
        (PolicyCache::Off, _)
        | (PolicyCache::Actions, CommitAuthority::Approved(_) | CommitAuthority::Selected(_)) => {
            Ok(None)
        }
        (PolicyCache::Actions, CommitAuthority::Head) => {
            let policy = PolicyDigest::of(policy).map_err(Error::command)?;
            let secrets = opened
                .secrets
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_default();
            let mut scope = Sha256::new().chain_update(separation::BUILD_CACHE_SERVICE);
            for field in [
                opened.namespace.as_str().as_bytes(),
                service.as_str().as_bytes(),
                opened.rule.as_bytes(),
                &opened.generation.to_be_bytes(),
                policy.to_string().as_bytes(),
                secrets.as_bytes(),
                attest.as_bytes(),
            ] {
                let length = u32::try_from(field.len()).map_err(Error::command)?;
                scope.update(length.to_be_bytes());
                scope.update(field);
            }
            Ok(Some(hex::encode(scope.finalize())))
        }
    }
}

const DROPPED_CONNECTION_TRIES: u32 = 3;

fn connection_dropped(error: &reqwest::Error) -> bool {
    !error.is_timeout()
}

/// The runner's GitHub OIDC credentials, read once and kept in this process.
pub(super) struct Oidc {
    url: String,
    token: String,
    client: reqwest::Client,
}

impl Oidc {
    /// # Errors
    /// Without `permissions: id-token: write` the run has no credentials.
    pub(super) fn from_env() -> Result<Self, Error> {
        let read = |name| {
            std::env::var(name)
                .ok()
                .filter(|value: &String| !value.is_empty())
        };
        let (Some(url), Some(token)) = (
            read("ACTIONS_ID_TOKEN_REQUEST_URL"),
            read("ACTIONS_ID_TOKEN_REQUEST_TOKEN"),
        ) else {
            return Err(BuildCommandError::Rule(
                "the workflow needs 'permissions: id-token: write'",
            )
            .into());
        };
        Ok(Self {
            url,
            token,
            client: client()?,
        })
    }

    /// A GitHub-signed token for this run whose audience is `audience`.
    ///
    /// # Errors
    /// Reports GitHub's refusal without the token.
    pub(super) async fn token(&self, audience: &str) -> Result<GithubToken, Error> {
        #[derive(Deserialize)]
        struct Issued {
            value: String,
        }
        let mut tries = 1;
        let response = loop {
            let sent = self
                .client
                .get(&self.url)
                .query(&[("audience", audience)])
                .bearer_auth(&self.token)
                .send()
                .await;
            match sent {
                Ok(response) => break response,
                Err(error) if connection_dropped(&error) && tries < DROPPED_CONNECTION_TRIES => {
                    tokio::time::sleep(std::time::Duration::from_millis(250 * u64::from(tries)))
                        .await;
                    tries += 1;
                }
                Err(_) => {
                    return Err(BuildCommandError::Rule(
                        "GitHub did not issue a token for this run",
                    )
                    .into());
                }
            }
        };
        if !response.status().is_success() {
            return Err(
                BuildCommandError::Rule("GitHub did not issue a token for this run").into(),
            );
        }
        let issued: Issued = response
            .json()
            .await
            .map_err(|_| BuildCommandError::Rule("GitHub did not issue a token for this run"))?;
        Ok(GithubToken::new(issued.value))
    }
}

/// Cloud's runner API, each call proven by a fresh token whose audience is its origin.
pub(super) struct Cloud {
    origin: String,
    client: reqwest::Client,
}

impl Cloud {
    /// # Errors
    /// Refuses anything but an origin.
    pub(super) fn new(origin: &str) -> Result<Self, Error> {
        let origin = origin.trim_end_matches('/');
        let url = reqwest::Url::parse(origin)
            .map_err(|_| Error::usage("--cloud must be an origin like https://ployz.dev"))?;
        if url.origin().ascii_serialization() != origin {
            return Err(Error::usage(
                "--cloud must be an origin like https://ployz.dev",
            ));
        }
        Ok(Self {
            origin: origin.to_owned(),
            client: client()?,
        })
    }

    /// POST `body` to `path` as this run, reading Cloud's answer.
    ///
    /// # Errors
    /// Names Cloud's status and message: never a token.
    pub(super) async fn post<T: serde::de::DeserializeOwned>(
        &self,
        oidc: &Oidc,
        path: &str,
        body: &impl Serialize,
    ) -> Result<T, Error> {
        let token = oidc.token(&self.origin).await?;
        let response = self
            .client
            .post(format!("{}{path}", self.origin))
            .bearer_auth(token.as_str())
            .json(body)
            .send()
            .await
            .map_err(|error| {
                Error::caused(
                    RpcErrorCode::Unavailable,
                    format!("could not reach Ployz Cloud at {}", self.origin),
                    error,
                )
            })?;
        let status = response.status();
        let reason = response
            .headers()
            .get("ployz-refusal-reason")
            .and_then(|reason| reason.to_str().ok())
            .map(str::to_owned);
        if status.is_success() {
            return response.json().await.map_err(|error| {
                Error::caused(
                    RpcErrorCode::Unavailable,
                    "Ployz Cloud's answer is unreadable",
                    error,
                )
            });
        }
        let body = response.bytes().await.unwrap_or_default();
        // The build endpoints also answer a bare `{"message": ...}`.
        let message = crate::cloud::reply::message(&body)
            .or_else(|| {
                serde_json::from_slice::<Value>(&body)
                    .ok()?
                    .get("message")?
                    .as_str()
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| status.canonical_reason().unwrap_or("refused").to_owned());
        let code = match status.as_u16() {
            400 | 413 => RpcErrorCode::InvalidArgument,
            401 | 403 => RpcErrorCode::Unauthenticated,
            404 => RpcErrorCode::NotFound,
            409 => RpcErrorCode::Conflict,
            _ => RpcErrorCode::Unavailable,
        };
        Err(Error::detailed(
            code,
            format!(
                "Ployz Cloud refused the build (HTTP {}): {message}",
                status.as_u16()
            ),
            serde_json::json!({ "status": status.as_u16(), "reason": reason, "message": message }),
        ))
    }
}

fn client() -> Result<reqwest::Client, Error> {
    ployz_core::http_client_builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(120))
        .build()
        .map_err(Error::command)
}

/// This build's keys: the holder K its push authenticates with, and the recipient R its
/// secrets are sealed to. Neither leaves the process.
pub(super) struct Keys {
    pub(super) holder_seed: [u8; 32],
    pub(super) recipient: X25519Secret,
}

impl Keys {
    pub(super) fn generate() -> Self {
        Self {
            holder_seed: iroh::SecretKey::generate().to_bytes(),
            recipient: X25519Secret::generate(),
        }
    }

    pub(super) fn holder(&self) -> BuildGrantId {
        let public = iroh::SecretKey::from_bytes(&self.holder_seed).public();
        BuildGrantId::parse(hex::encode(public.as_bytes())).expect("an ed25519 key is 32 bytes")
    }
}

#[cfg(test)]
#[path = "rule_tests.rs"]
mod tests;
