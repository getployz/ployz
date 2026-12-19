//! `ployz build --cluster`: a build under an automatic deploy rule, on the GitHub run the
//! rule's workflow started, straight to the rule's Servers with no Cloud in between.
//!
//! The runner builds the commit GitHub ran, with the policy a person signed into the rule,
//! and proves every request with a GitHub token the Server checks against the rule it
//! holds. A Server's word is trusted only for where to dial the rule's other Servers.
//! The runner's GitHub credentials stay in this process: Buildx gets a fresh environment.
//!
//!   check-in ─▶ per Service: grant on each Server (holder K, recipient R) ─▶ secrets
//!     opened with A ─▶ build with the rule's policy ─▶ push to each Server ─▶ built
//!     claim (image, A) ─▶ rollout under each Server's Deploy lease

use std::{collections::BTreeMap, net::IpAddr, path::Path, sync::Arc};

use ployz_core::{
    BuildGrant, BuildGrantId, BuildGrantRepository, CheckedInRule, GithubToken, ManagementIdentity,
    MintedKey, RequestedServiceSpec, RpcError, RuleBuilt, RuleCheckIn, RuleCheckedIn, RuleMachine,
    RuleRunnerGrant, RuleRunnerReply, RuleRunnerRequest, SealedRecord, SealingPublicKey,
    ServiceName, X25519Secret,
    authority::{
        AttestKey, AutoDeployRule, BuildClaim, BuildPolicy, BuildStage, BuiltImageDigest,
        CommitAuthority, CommitSha, PolicyDigest,
        rule::{PolicyCache, PolicyMethod},
    },
    config::{BuildMethod, ServiceBuildConfig},
    separation,
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use super::{BuildCommandError, Events, Pushed, push, until_cancelled};
use crate::{
    connect::{ManagementRelay, ask_rule_runner, open_grant_registry},
    handlers::Error,
};

/// Where a runner dials its Cluster: `PLOYZ_CLUSTER`, as
/// `<Sealing public key>:<Server identity>@<ip>[,<ip>...]`. The key names the Cluster in
/// the check-in token's audience; the Server is only the first one asked.
#[derive(Clone, Debug)]
pub(super) struct Cluster {
    key: SealingPublicKey,
    entry: ManagementIdentity,
    addresses: Vec<IpAddr>,
}

impl Cluster {
    pub(super) fn parse(text: &str) -> Result<Self, Error> {
        let usage = || {
            Error::usage("--cluster must be <Sealing public key>:<Server identity>@<ip>[,<ip>...]")
        };
        let (key, server) = text.trim().split_once(':').ok_or_else(usage)?;
        let (entry, addresses) = server.split_once('@').ok_or_else(usage)?;
        Ok(Self {
            key: SealingPublicKey::try_from(key.to_owned()).map_err(|_| usage())?,
            entry: ManagementIdentity::parse_hex(entry).map_err(|_| usage())?,
            addresses: addresses
                .split(',')
                .map(|ip| ip.trim().parse().map_err(|_| usage()))
                .collect::<Result<_, _>>()?,
        })
    }
}

/// The runner's connection to its Cluster's Servers and to GitHub.
pub(super) struct Runner {
    pub(super) cluster: Cluster,
    pub(super) oidc: Oidc,
    /// A token that reads a private repository's branch head, such as the run's
    /// `${{ github.token }}`.
    pub(super) reader: Option<GithubToken>,
    pub(super) relay: ManagementRelay,
}

impl Runner {
    /// Ask `machine` one request. A Server's refusal comes back as the error it names.
    pub(super) async fn ask(
        &self,
        machine: &RuleMachine,
        request: &RuleRunnerRequest,
    ) -> Result<RuleRunnerReply, RpcError> {
        let identity = machine.management_identity.ok_or_else(|| {
            RpcError::unanswered_target(
                ployz_core::RpcErrorCode::Unavailable,
                format!("Server {} named no identity to dial", machine.id),
            )
        })?;
        self.ask_at(identity, &ips(machine), request).await
    }

    async fn ask_at(
        &self,
        identity: ManagementIdentity,
        addresses: &[IpAddr],
        request: &RuleRunnerRequest,
    ) -> Result<RuleRunnerReply, RpcError> {
        let reply = ask_rule_runner(identity, addresses, &self.relay, request).await?;
        if let RuleRunnerReply::Refused(refusal) = reply {
            return Err(refusal);
        }
        Ok(reply)
    }

    /// Check in with the Cluster's entry Server, which names the rules this run builds.
    /// `None` when the Cluster holds no rule for this run's repository.
    pub(super) async fn check_in(&self) -> Result<Option<RuleCheckedIn>, Error> {
        let token = self
            .oidc
            .token(&ployz_core::check_in_audience(&self.cluster.key))
            .await?;
        let request = RuleRunnerRequest::CheckIn(RuleCheckIn {
            token,
            reader: self.reader.clone(),
            install: None,
        });
        let reply = self
            .ask_at(self.cluster.entry, &self.cluster.addresses, &request)
            .await;
        let reply = match reply {
            Err(refusal)
                if refusal
                    .details
                    .get("reason")
                    .and_then(serde_json::Value::as_str)
                    == Some(ployz_core::RULE_RUNNER_NO_RULE) =>
            {
                return Ok(None);
            }
            reply => reply.map_err(refused)?,
        };
        let RuleRunnerReply::CheckedIn(checked_in) = reply else {
            return Err(BuildCommandError::Rule(
                "the Server answered a check-in with something else",
            )
            .into());
        };
        if checked_in.cluster != self.cluster.key {
            return Err(BuildCommandError::Rule("the Server checked in to another Cluster").into());
        }
        Ok(Some(checked_in))
    }

    /// The proof a step after the build carries, with a fresh token for `claim`.
    pub(super) async fn built(&self, claim: &BuildClaim) -> Result<RuleBuilt, Error> {
        Ok(RuleBuilt {
            rule: claim.rule,
            token: self
                .oidc
                .token(&claim.audience().map_err(Error::command)?)
                .await?,
            claim: claim.clone(),
            reader: self.reader.clone(),
        })
    }
}

/// The IPs `machine` takes management connections on.
pub(super) fn ips(machine: &RuleMachine) -> Vec<IpAddr> {
    machine
        .addresses
        .iter()
        .map(std::net::SocketAddr::ip)
        .collect()
}

/// A Server's refusal as this command's error.
pub(super) fn refused(error: RpcError) -> Error {
    Error::from(error)
}

/// One Service of a rule, built and pushed to every Server of the rule.
pub(super) struct Built {
    pub(super) service: ServiceName,
    pub(super) template: RequestedServiceSpec,
    /// The image every copy runs: the build's repository at the pushed digest.
    pub(super) image: String,
    pub(super) claim: BuildClaim,
}

/// Build `service` of `rule` at `commit` from the checkout at `source`, and push it to
/// each of the rule's Servers under a grant each one mints.
#[expect(clippy::too_many_arguments, reason = "one build's state, passed once")]
pub(super) async fn build_service(
    runner: &Runner,
    (checked_in, rule, body): (&RuleCheckedIn, &CheckedInRule, &AutoDeployRule),
    service: &ServiceName,
    commit: CommitSha,
    source: &Path,
    events: &Arc<Events>,
    (cancellation, grace): (&CancellationToken, &CancellationToken),
    machines: &BTreeMap<ployz_core::MachineId, RuleMachine>,
) -> Result<Built, Error> {
    let template = rule.templates.get(service).ok_or(BuildCommandError::Rule(
        "the rule holds no spec for this Service",
    ))?;
    let policy =
        body.build_policy(service, &CommitAuthority::Head)
            .ok_or(BuildCommandError::Rule(
                "the rule does not build this Service",
            ))?;
    let settings = settings_of(&policy, template)?;
    let keys = Keys::generate();
    let grant_claim = BuildClaim {
        cluster: checked_in.cluster,
        rule: body.rule,
        generation: body.generation,
        service: service.clone(),
        policy: PolicyDigest::of(&policy).map_err(Error::command)?,
        commit,
        authority: CommitAuthority::Head,
        stage: BuildStage::Grant {
            holder: keys.holder(),
            recipient: keys.recipient.recipient(),
        },
    };
    let audience = grant_claim.audience().map_err(Error::command)?;
    let repository = BuildGrantRepository::for_service(service).map_err(Error::command)?;
    let sealed = if policy.secrets.is_empty() {
        None
    } else {
        SealedRecord::of(template).map_err(|error| BuildCommandError::Sealed(error.to_string()))?
    };
    let mut grants = Vec::new();
    for machine in machines.values() {
        let request = RuleRunnerRequest::Grant(Box::new(RuleRunnerGrant {
            rule: body.rule,
            token: runner.oidc.token(&audience).await?,
            service: service.clone(),
            commit,
            authority: CommitAuthority::Head,
            recipient: keys.recipient.recipient(),
            holder: keys.holder(),
            repository: repository.clone(),
            sealed: sealed.clone(),
            reader: runner.reader.clone(),
        }));
        let reply = until_cancelled(cancellation, async {
            runner.ask(machine, &request).await.map_err(refused)
        })
        .await?;
        let RuleRunnerReply::Granted(minted) = reply else {
            return Err(
                BuildCommandError::Rule("a Server answered a grant with something else").into(),
            );
        };
        let MintedKey::Holder { machine: dial } = minted.key else {
            return Err(
                BuildCommandError::Rule("a Server minted a grant this runner can't hold").into(),
            );
        };
        grants.push((BuildGrant::new(dial, keys.holder_seed), ips(machine)));
    }
    let (first, first_addresses) = grants
        .first()
        .ok_or(BuildCommandError::Rule("the rule deploys to no Server"))?;
    // A build with no secrets opens an empty set: it still proves the Cluster.
    let opened = until_cancelled(cancellation, async {
        let registry = open_grant_registry(first, first_addresses, &runner.relay).await?;
        Ok(registry
            .sealed_for_build(&keys.recipient, &checked_in.attest, &audience)
            .await
            .inspect_err(|_| events.push_line(super::SEALED_UNREAD))?)
    })
    .await?
    .covering(policy.secrets.iter().map(String::as_str))
    .map_err(|missing| BuildCommandError::Sealed(missing.to_string()))?;
    let mut captured = ployz_build::preparation::capture_service(
        source,
        (&policy.context, &settings),
        template,
        Some(opened),
    )?;
    captured.pin_local(
        policy.platforms.iter().cloned().collect(),
        cache_scope(body, service, &policy, &checked_in.attest)?,
    );
    let token = ployz_build::Cancellation::from(cancellation.clone()).cleaning_until(grace.clone());
    let building = Arc::clone(events);
    let built = tokio::task::spawn_blocking(move || {
        crate::build::execute_local(&captured, &token, &|event| building.write(event))
    })
    .await
    .map_err(std::io::Error::other)?
    .map_err(BuildCommandError::from)?;
    let mut pushed: Option<Pushed> = None;
    for (grant, addresses) in &grants {
        let one = push((grant, addresses), &built, events, (cancellation, grace)).await?;
        one.untag(grace).await;
        pushed = Some(one);
    }
    let pushed = pushed.ok_or(BuildCommandError::Rule("the rule deploys to no Server"))?;
    pushed.print(None, Some(service))?;
    let image = BuiltImageDigest::parse(&pushed.digest)
        .map_err(|_| BuildCommandError::NotDigestIdentified)?;
    Ok(Built {
        service: service.clone(),
        template: template.clone(),
        image: format!("{repository}@{}", pushed.digest),
        claim: BuildClaim {
            stage: BuildStage::Built {
                image,
                attest: checked_in.attest,
            },
            ..grant_claim
        },
    })
}

/// The build settings `policy` names, once the template derives exactly that policy: the
/// person signed both, so a build that differs from either is refused before any token.
fn settings_of(
    policy: &BuildPolicy,
    template: &RequestedServiceSpec,
) -> Result<ServiceBuildConfig, Error> {
    let settings = match &policy.method {
        PolicyMethod::Dockerfile { path } => ServiceBuildConfig {
            build_method: BuildMethod::Dockerfile,
            dockerfile_path: Some(path.clone()),
            command: None,
        },
        PolicyMethod::Railpack { command } => ServiceBuildConfig {
            build_method: BuildMethod::Railpack,
            dockerfile_path: None,
            command: command.clone(),
        },
    };
    let derived = BuildPolicy::derive(
        &policy.context,
        &settings,
        template,
        policy.platforms.clone(),
        policy.cache,
    );
    if derived != *policy {
        return Err(BuildCommandError::Rule(
            "the rule's build policy doesn't match its spec; refusing to build",
        )
        .into());
    }
    Ok(settings)
}

/// The Actions cache scope of a rule build: a digest of its policy and of `attest`, the
/// attest key its secrets opened with. `None` keeps the cache off.
///
/// BuildKit leaves secret values out of its cache keys, so a scope shared with a build
/// that opened values from another key would let that build's layers into honest builds.
/// Only a Server holds the Cluster's attest key, and it seals, even an empty set, only
/// after admitting the grant. So every build that writes the Cluster's scope is one a
/// Server admitted, and a build fed another key writes a scope no honest build reads.
fn cache_scope(
    rule: &AutoDeployRule,
    service: &ServiceName,
    policy: &BuildPolicy,
    attest: &AttestKey,
) -> Result<Option<String>, Error> {
    if policy.cache == PolicyCache::Off {
        return Ok(None);
    }
    let digest = PolicyDigest::of(policy).map_err(Error::command)?;
    let secrets = rule
        .service(service)
        .and_then(|named| named.secrets)
        .map(|secrets| secrets.to_string())
        .unwrap_or_default();
    let mut scope = Sha256::new().chain_update(separation::BUILD_CACHE_SERVICE);
    for field in [
        rule.namespace.as_str().as_bytes(),
        service.as_str().as_bytes(),
        rule.rule.as_bytes(),
        &rule.generation.to_be_bytes(),
        digest.to_string().as_bytes(),
        secrets.as_bytes(),
        attest.as_bytes(),
    ] {
        let length = u32::try_from(field.len()).map_err(Error::command)?;
        scope.update(length.to_be_bytes());
        scope.update(field);
    }
    Ok(Some(hex::encode(scope.finalize())))
}

const DROPPED_CONNECTION_TRIES: u32 = 3;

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
        let client = ployz_core::http_client_builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(120))
            .build()
            .map_err(Error::command)?;
        Ok(Self { url, token, client })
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
        let unissued = || BuildCommandError::Rule("GitHub did not issue a token for this run");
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
                Err(error) if !error.is_timeout() && tries < DROPPED_CONNECTION_TRIES => {
                    tokio::time::sleep(std::time::Duration::from_millis(250 * u64::from(tries)))
                        .await;
                    tries += 1;
                }
                Err(_) => return Err(unissued().into()),
            }
        };
        if !response.status().is_success() {
            return Err(unissued().into());
        }
        let issued: Issued = response.json().await.map_err(|_| unissued())?;
        Ok(GithubToken::new(issued.value))
    }
}

/// This build's keys: the holder K its pushes authenticate with, and the recipient R its
/// secrets are sealed to. Neither leaves the process.
struct Keys {
    holder_seed: [u8; 32],
    recipient: X25519Secret,
}

impl Keys {
    fn generate() -> Self {
        Self {
            holder_seed: iroh::SecretKey::generate().to_bytes(),
            recipient: X25519Secret::generate(),
        }
    }

    fn holder(&self) -> BuildGrantId {
        let public = iroh::SecretKey::from_bytes(&self.holder_seed).public();
        BuildGrantId::parse(hex::encode(public.as_bytes())).expect("an ed25519 key is 32 bytes")
    }
}
