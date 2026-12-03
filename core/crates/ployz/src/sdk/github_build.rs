//! GitHub as a Builder for Store Deployments. Cloud dispatches the repository's
//! build workflow and follows the run; these calls do the parts that touch the
//! Store's secrets or a Machine, so neither leaves Rust except to the one runner
//! the Store authorized:
//!
//!   start (reuse or dispatch) ──▶ check-in (grant + inputs) ──▶ reports … ──▶ finish (inspect grant ──▶ receipt)
//!
//! A run that never checked in, or that GitHub failed for its own reasons, is
//! skipped: the next Builder of the build's walk takes it. A failed build step fails it.

use ployz_core::authority::{AutoDeployRule, GithubSource};
use ployz_core::error_chain;
pub use ployz_decide::github_build::GithubLook;
use ployz_decide::github_build::{self, EndedRun, Ending, First, GrantRead};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use ployz_core::{
    BUILD_GRANT_HOLDER_CAPABILITY, BuildGrantId, BuildGrantRepository, InspectBuildGrantRequest,
    MintBuildGrantRequest, MintedKey, RETAINED_DIGEST_TAG_PREFIX, RpcError, RpcErrorCode,
    SealedRecord, ServiceName,
};
use ployz_store::{
    BuildStatus, ConfigStore, GithubBuildId, GithubClaims, GithubEnd, GithubGrant, GithubHandOff,
    GithubReport, GithubRule, GithubSettled, RunEnd,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::build::OutsideBuild;
use super::preparation::{BuildReceipt, OutsideBuildInput};
use super::run_support::{for_build, log_line, only};
use super::store_call;
use super::{Dialed, Session};
use crate::connect::{ClusterExpectation, ConnectError, SystemConnector};
use crate::context::Connection;

/// What starting a GitHub build found.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GithubStart {
    /// An earlier build's image, still on a Machine, served it: nothing to dispatch.
    Reused,
    /// Dispatch the workflow on this GitHub-hosted runner, native to its one platform.
    Dispatch { runner: String },
    /// GitHub can't take it; the Store recorded why, for the next Builder.
    Skipped { message: String },
    /// It builds under an automatic deploy rule, on the run the push started: follow
    /// that run of `workflow`, whose builder job's OIDC token names `workflow_ref`.
    Follow {
        workflow: String,
        workflow_ref: String,
        /// The pushed commit the build pins.
        commit: String,
    },
    /// It builds under an automatic deploy rule for a person's Deploy: dispatch
    /// `workflow` on `branch` with `commit` as its input. Its builder job's OIDC token
    /// names `workflow_ref`. No `branch` under a preview rule, which names none: the commit
    /// a person approved builds on the repository's default branch, which holds the
    /// workflow, and the builder checks out the commit itself.
    Approved {
        workflow: String,
        workflow_ref: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        branch: Option<String>,
        commit: String,
    },
}

/// Decide how GitHub build `id` starts: reuse the Service's latest image when a
/// Machine still holds it for this commit, else dispatch to the runner of its one
/// platform. A Service that needs several platforms, or a Cluster Cloud can't read,
/// skips GitHub. A push under an automatic deploy rule follows the push's own run. A
/// person's Deploy under it reuses only an image a Server verified under the rule as it
/// stands, and otherwise dispatches the rule's workflow when the rule's platforms are
/// what the Service's Servers run, else skips GitHub saying why.
/// With `expect`, it reads only an entry of that Cluster, as [`super::run_deployment_expecting`] runs, naming the
/// Machines it left.
///
/// # Errors
/// Returns the Store's `conflict` when the build already started or ended, or when
/// another attempt than `attempt` owns the Deployment's GitHub runs.
pub async fn github_start(
    store: Arc<ConfigStore>,
    id: GithubBuildId,
    connections: Vec<Connection>,
    expect: Option<ClusterExpectation>,
    attempt: String,
) -> Result<Dialed<GithubStart>, RpcError> {
    // A push under a rule already started its own run; an older image has no image
    // token, so it isn't reused.
    let rule = store_call(&store, {
        let id = id.clone();
        move |store| store.github_rule(&id)
    })
    .await?;
    let built = store_call(&store, {
        let id = id.clone();
        move |store| store.github_input(&id)
    })
    .await?;
    let approved = match rule {
        Some(GithubRule::Push(signed)) => {
            if let Some(github) = signed
                .open()
                .ok()
                .and_then(|rule| rule.source.github().cloned())
            {
                return Ok(Dialed {
                    outcome: GithubStart::Follow {
                        workflow: github.workflow,
                        workflow_ref: github.builder.r#ref,
                        commit: built.commit.to_string(),
                    },
                    foreign: Vec::new(),
                });
            }
            None
        }
        // A registry rule builds nothing, so the build goes on as if there were no rule.
        Some(GithubRule::Dispatch(signed)) => signed
            .open()
            .ok()
            .filter(|rule| rule.source.github().is_some()),
        None => None,
    };
    let deployment = for_build(&built.input, &id.service)?;
    let commit = built.commit;
    let mut receipt: Option<BuildReceipt> = built
        .receipt
        .and_then(|receipt| serde_json::from_value(receipt).ok());
    // A person's Deploy under the rule reuses only an image a Server verified under the
    // rule as it stands. Any other receipt is left out before the Servers are asked, so
    // the platforms they answer are the Service's own, not the rejected image's.
    if let (Some(_), Some(offered)) = (&approved, &receipt) {
        let (id, image) = (id.clone(), offered.image.reference.clone());
        if !store_call(&store, move |store| store.github_proven(&id, &image)).await? {
            receipt = None;
        }
    }
    let mut foreign = Vec::new();
    let outside = match session(connections, expect).await {
        Ok(session) => {
            foreign = session.foreign();
            let outside = outside(&session, deployment, commit.to_string(), receipt).await;
            session.close().await;
            outside
        }
        Err(error) => Err(error),
    };
    // Any other build under the rule is for the platforms it signed, when those are what
    // the Service's Servers run.
    let mut refused = None;
    if let Some(rule) = approved
        && let Some(github) = rule.source.github()
        && !matches!(outside, Ok(OutsideBuild::Reuse { .. }))
    {
        let signed = (rule.service(&id.service))
            .and_then(|approved| approved.policy.as_ref())
            .map(|policy| policy.platforms.clone())
            .unwrap_or_default();
        match unbuildable(&signed, &id.service, &outside) {
            None => {
                return Ok(Dialed {
                    outcome: approved_start(&rule, github, commit.to_string()),
                    foreign,
                });
            }
            Some(message) => refused = Some(GithubEnd::Skipped { message }),
        }
    }
    let end = match (refused, outside) {
        (Some(end), _) => end,
        (None, Ok(OutsideBuild::Reuse { receipt, .. })) => GithubEnd::Built {
            receipt: serde_json::to_value(receipt).expect("a build receipt is JSON"),
        },
        (None, Ok(OutsideBuild::Build { platforms })) => match platforms.as_slice() {
            [platform] => {
                let runner = if platform == "linux/arm64" {
                    "ubuntu-24.04-arm"
                } else {
                    "ubuntu-latest"
                };
                return Ok(Dialed {
                    outcome: GithubStart::Dispatch {
                        runner: runner.to_owned(),
                    },
                    foreign,
                });
            }
            _ => GithubEnd::Skipped {
                message: format!(
                    "GitHub builds one platform, and this Service runs on {}",
                    platforms.join(" and ")
                ),
            },
        },
        (None, Err(error)) => GithubEnd::Skipped {
            message: format!(
                "Cloud couldn't read your Servers: {}",
                error_chain::row(&error)
            ),
        },
    };
    let start = match &end {
        GithubEnd::Skipped { message } => GithubStart::Skipped {
            message: message.clone(),
        },
        GithubEnd::Built { .. } | GithubEnd::Failed { .. } | GithubEnd::Unstarted { .. } => {
            GithubStart::Reused
        }
    };
    // Only the attempt that owns the Deployment's GitHub runs ends a build before GitHub.
    store_call(&store, move |store| {
        store.github_pass_on(&id, &end, None, &attempt)
    })
    .await?;
    Ok(Dialed {
        outcome: start,
        foreign,
    })
}

/// How a person's build of `commit` under `rule`, whose source is `github`, starts: on
/// the rule's branch, or under a preview rule on the repository's default branch.
fn approved_start(rule: &AutoDeployRule, github: &GithubSource, commit: String) -> GithubStart {
    GithubStart::Approved {
        workflow: github.workflow.clone(),
        workflow_ref: github.builder.r#ref.clone(),
        branch: rule.preview.is_none().then(|| github.branch.clone()),
        commit,
    }
}

/// Why GitHub can't build `service` under its automatic deploy rule, which signed the
/// `signed` platforms its builder builds, for what `outside` observed of its Servers, or
/// none when it can. A Service whose Servers run other platforms, or whose Servers Cloud
/// couldn't read, isn't dispatched to a build no Server could run.
fn unbuildable(
    signed: &BTreeSet<String>,
    service: &ServiceName,
    outside: &Result<OutsideBuild, RpcError>,
) -> Option<String> {
    match outside {
        Ok(OutsideBuild::Reuse { .. }) => None,
        Ok(OutsideBuild::Build { platforms })
            if platforms.iter().collect::<BTreeSet<_>>() == signed.iter().collect() =>
        {
            None
        }
        Ok(OutsideBuild::Build { platforms }) => Some(format!(
            "Its automatic deploy rule builds {service} for {}, but its servers run {}",
            signed.iter().cloned().collect::<Vec<_>>().join(" and "),
            platforms.join(" and ")
        )),
        Err(error) => Some(format!(
            "Cloud couldn't read your Servers: {}",
            error_chain::row(error)
        )),
    }
}

/// A receipt that can't be checked is only a missed shortcut: GitHub builds.
async fn outside(
    session: &Session,
    deployment: Value,
    commit: String,
    receipt: Option<BuildReceipt>,
) -> Result<OutsideBuild, RpcError> {
    let input = |receipt| OutsideBuildInput {
        deployment: deployment.clone(),
        commit: commit.clone(),
        receipt,
    };
    match session.outside_build(input(receipt.clone())).await {
        Err(_) if receipt.is_some() => session.outside_build(input(None)).await,
        outside => outside,
    }
}

/// What a runner receives at check-in. Holds the build secrets.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GithubCheckIn {
    #[serde(flatten)]
    pub key: GithubKey,
    /// The pinned commit the runner checks out and builds.
    pub commit: String,
    /// The build's fingerprint; the runner's `ployz build` refuses to build any other.
    pub fingerprint: String,
    /// The ployz version that computed the fingerprint: the runner installs it.
    pub ployz_version: String,
    /// The Deployment's lowering input narrowed to this Service, secrets unsealed.
    pub deployment: Value,
}

/// How a checked-in runner pushes into this Service's one repository.
#[derive(Clone, Debug, Serialize)]
#[serde(untagged)]
pub enum GithubKey {
    /// The Build Grant's secret, minted by the Machine.
    Grant {
        /// `ployzgrant1:` and the Machine and secret key, unpadded base64url.
        grant: String,
    },
    /// The runner's own key holds the grant.
    Machine {
        /// The Management Identity of the Machine to dial, as lowercase hex.
        machine: String,
    },
}

/// A runner's one check-in, with the OIDC `claims` Cloud verified: the build
/// starts. Mints a Build Grant on a Machine, for the runner's `holder` key when it
/// sent one, and returns it with the Service's build inputs. Accepted once, while
/// GitHub still holds the build. With `expect`, it mints only on an entry of that
/// Cluster, naming the Machines it left.
///
/// # Errors
/// Returns `unauthenticated` for a token of another repository, workflow or run,
/// `conflict` once it checked in or is no longer wanted or when only the next
/// Builder can build it, or the Machine's refusal.
pub async fn github_check_in(
    store: Arc<ConfigStore>,
    id: GithubBuildId,
    claims: GithubClaims,
    holder: Option<BuildGrantId>,
    connections: Vec<Connection>,
    expect: Option<ClusterExpectation>,
) -> Result<Dialed<GithubCheckIn>, RpcError> {
    let build = store_call(&store, {
        let id = id.clone();
        move |store| store.github_authorize(&id, &claims)
    })
    .await?;
    if build.status != BuildStatus::Building || build.grant.is_some() {
        return Err(RpcError::conflict(
            "This build already checked in or is no longer wanted",
        ));
    }
    let run_id = build.run.run_id;
    let built = store_call(&store, {
        let id = id.clone();
        move |store| store.github_input(&id)
    })
    .await?;
    let deployment = only(&built.input, &id.service)?;
    let commit = built.commit;
    let fingerprint = super::expected_fingerprints(
        deployment.clone(),
        BTreeMap::from([(id.service.clone(), commit.to_string())]),
    )?
    .remove(&id.service)
    .ok_or_else(|| RpcError::internal("The build has no fingerprint"))?;
    let sealed = sealed_record(&deployment, &id.service)?;
    let session = session(connections, expect).await?;
    let foreign = session.foreign();
    let minted = mint(&session, &id, holder, sealed).await;
    let (machine, minted) = match minted {
        Ok(Some(minted)) => minted,
        Ok(None) => {
            session.close().await;
            let end = GithubEnd::Unstarted {
                message: github_build::OLD_MINT_SKIPS.to_owned(),
            };
            store_call(&store, {
                let id = id.clone();
                move |store| store.github_run_end(&id, run_id, &end)
            })
            .await?;
            return Err(RpcError::conflict(github_build::OLD_MINT_SKIPS));
        }
        Err(error) => {
            session.close().await;
            // An enforcing Machine takes no build Cloud starts. Say so on the build, so
            // the Deployment reads why now and not after the run's own end.
            if crate::connect::refused_by_enforcement(
                &error,
                ployz_core::MINT_BUILD_GRANT_CAPABILITY,
            ) {
                let end = GithubEnd::Unstarted {
                    message: error.message.clone(),
                };
                // The runner still reads the refusal if the run no longer holds the build.
                let _ = store_call(&store, {
                    let id = id.clone();
                    move |store| store.github_run_end(&id, run_id, &end)
                })
                .await;
            }
            return Err(error);
        }
    };
    let grant = GithubGrant {
        id: minted.id.to_string(),
        machine,
        fingerprint: fingerprint.clone(),
    };
    let checked_in = store_call(&store, {
        let id = id.clone();
        move |store| store.github_check_in(&id, run_id, &grant)
    })
    .await;
    session.close().await;
    // Lost to another check-in or the walk moving on: the secret never left, and the
    // grant expires by itself.
    checked_in?;
    let key = match minted.key {
        MintedKey::Grant { grant } => GithubKey::Grant {
            grant: grant.to_secret_string(),
        },
        MintedKey::Holder { machine } => GithubKey::Machine {
            machine: machine.to_hex(),
        },
    };
    Ok(Dialed {
        outcome: GithubCheckIn {
            key,
            commit: commit.to_string(),
            fingerprint,
            ployz_version: super::preparation::VERSION.to_owned(),
            deployment,
        },
        foreign,
    })
}

/// What a rule build's runner receives at check-in. Cloud relays all of it; the
/// runner and the grant Machine check it, so none of it is trusted. Holds no secret:
/// the Sealed values stay sealed to the Cluster.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuleCheckIn {
    /// The build's id, which its grant and reports name.
    pub build: GithubBuildId,
    pub rule: ployz_core::authority::Signed<ployz_core::authority::AutoDeployRule>,
    pub cluster: ployz_core::SealingPublicKey,
    pub attest: ployz_core::authority::AttestKey,
    pub service: ServiceName,
    /// The Deployment's lowering input narrowed to the Service, its Sealed values sealed.
    pub deployment: Value,
    /// A person's approval of the commit for one preview, which the runner claims in place
    /// of the branch head and every Server checks.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approval: Option<ployz_core::authority::Signed<ployz_core::authority::CommitApproval>>,
}

/// A rule build's runner checks in, on the run of the push it builds, with the OIDC
/// `claims` Cloud verified and the `commit` it checked out. Returns the rule and the
/// Cluster's keys as the entry Machine reports them. Changes nothing: the grant does.
///
/// # Errors
/// Returns `not_found` when no build holds the run, `unauthenticated` for a token of
/// another repository, workflow or run, and `conflict` when the build pins another
/// commit, holds a grant, or builds under no rule.
pub async fn github_rule_check_in(
    store: Arc<ConfigStore>,
    claims: GithubClaims,
    commit: String,
    connections: Vec<Connection>,
    expect: Option<ClusterExpectation>,
) -> Result<Dialed<RuleCheckIn>, RpcError> {
    let (id, rule, built) = rule_build(&store, &claims, None, &commit).await?;
    let session = session(connections, expect).await?;
    let foreign = session.foreign();
    let contract = session.about().await;
    session.close().await;
    let contract = contract?;
    let (Some(ployz_core::Sealing::Held { public_key }), Some(attest)) =
        (contract.sealing, contract.attest)
    else {
        return Err(ployz_core::RpcError::conflict(
            "GitHub builds under an automatic deploy rule need a newer Ployz on your servers",
        ));
    };
    Ok(Dialed {
        outcome: RuleCheckIn {
            deployment: only(&built.input, &id.service)?,
            build: id.clone(),
            rule,
            cluster: public_key,
            attest,
            service: id.service,
            approval: built.approval,
        },
        foreign,
    })
}

/// What [`github_rule_check_ins`] answers: one check-in per build the run took.
#[derive(Clone, Debug, Serialize)]
pub struct RuleCheckIns {
    pub builds: Vec<RuleCheckIn>,
}

/// A rule build's runner checks in once for every build `ids` its run took
/// ([`ConfigStore::github_close_cohort`]), all of one Organization, whose Servers
/// `connections` reach: for each, what [`github_rule_check_in`] answers for one. A build
/// whose rule or inputs no longer read fails at once, saying why, and is left out.
///
/// # Errors
/// As [`github_rule_check_in`] for the Cluster's keys.
pub async fn github_rule_check_ins(
    store: Arc<ConfigStore>,
    ids: Vec<GithubBuildId>,
    claims: GithubClaims,
    commit: String,
    connections: Vec<Connection>,
    expect: Option<ClusterExpectation>,
) -> Result<Dialed<RuleCheckIns>, RpcError> {
    let session = session(connections, expect).await?;
    let foreign = session.foreign();
    let contract = session.about().await;
    session.close().await;
    let contract = contract?;
    let (Some(ployz_core::Sealing::Held { public_key }), Some(attest)) =
        (contract.sealing, contract.attest)
    else {
        return Err(ployz_core::RpcError::conflict(
            "GitHub builds under an automatic deploy rule need a newer Ployz on your servers",
        ));
    };
    let run_id: u64 = claims
        .run_id
        .parse()
        .map_err(|_| RpcError::unauthenticated("The token names no run".to_owned()))?;
    let mut checked_in = Vec::with_capacity(ids.len());
    for id in ids {
        let taken = rule_build(&store, &claims, Some(id.clone()), &commit)
            .await
            .and_then(|(id, rule, built)| {
                Ok(RuleCheckIn {
                    deployment: only(&built.input, &id.service)?,
                    build: id.clone(),
                    rule,
                    cluster: public_key,
                    attest,
                    service: id.service,
                    approval: built.approval,
                })
            });
        match taken {
            Ok(build) => checked_in.push(build),
            Err(error) => {
                tracing::warn!(%error, "a build of a run's check-in could not start");
                let end = GithubEnd::Failed {
                    message: format!("Ployz couldn't start this build: {}", error.message),
                };
                let ended =
                    store_call(&store, move |store| store.github_run_end(&id, run_id, &end)).await;
                if let Err(error) = ended {
                    tracing::warn!(%error, "could not end a build its run could not start");
                }
            }
        }
    }
    Ok(Dialed {
        outcome: RuleCheckIns { builds: checked_in },
        foreign,
    })
}

/// What a rule build's runner asks the grant Machine for, in its own words: the grant
/// token's audience binds every field.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuleAsk {
    pub proof: ployz_core::GithubToken,
    pub service: ServiceName,
    pub holder: BuildGrantId,
    pub recipient: ployz_core::authority::RecipientKey,
    pub commit: ployz_core::authority::CommitSha,
    pub authority: ployz_core::authority::CommitAuthority,
}

/// The Machine that minted a rule build's grant.
#[derive(Clone, Debug, Serialize)]
pub struct RuleGranted {
    /// Its Management Identity, as lowercase hex.
    pub machine: String,
}

/// Relay a rule build's grant `ask` for build `id`, which the run must hold, to a Machine
/// with the build's Sealed values, still sealed, and `reader` for its head read. The
/// Machine checks the token, the rule and the head before anything opens. Recorded as the
/// run's check-in on that build.
///
/// # Errors
/// As [`github_rule_check_in`], plus `unauthenticated` for a build of another repository,
/// workflow or run, and the Machine's refusal.
pub async fn github_rule_grant(
    store: Arc<ConfigStore>,
    id: GithubBuildId,
    claims: GithubClaims,
    ask: RuleAsk,
    reader: Option<ployz_core::GithubToken>,
    connections: Vec<Connection>,
    expect: Option<ClusterExpectation>,
) -> Result<Dialed<RuleGranted>, RpcError> {
    let (id, rule, built) = rule_build(&store, &claims, Some(id), &ask.commit.to_string()).await?;
    if ask.service != id.service {
        return Err(ployz_core::RpcError::conflict(
            "The grant asks for another Service than its build's",
        ));
    }
    let deployment = only(&built.input, &id.service)?;
    let fingerprint = super::expected_fingerprints(
        deployment.clone(),
        BTreeMap::from([(id.service.clone(), built.commit.to_string())]),
    )?
    .remove(&id.service)
    .ok_or_else(|| ployz_core::RpcError::internal("The build has no fingerprint"))?;
    let sealed = sealed_record(&deployment, &id.service)?;
    let session = session(connections, expect).await?;
    let foreign = session.foreign();
    let minted = async {
        let details = session.inspect().await?;
        if !details.machine.as_ref().is_some_and(|machine| {
            machine
                .runtime
                .capabilities
                .contains(ployz_core::BUILD_GRANT_RULE_CAPABILITY)
        }) {
            return Err(ployz_core::RpcError::conflict(
                "GitHub builds under an automatic deploy rule need a newer Ployz on your servers",
            ));
        }
        let rule = ployz_core::RuleGrant {
            rule,
            proof: ask.proof,
            service: ask.service,
            commit: ask.commit,
            authority: ask.authority,
            recipient: ask.recipient,
            reader,
        };
        let minted = session
            .mint_build_grant(MintBuildGrantRequest {
                repository: repository(&id)?,
                holder: Some(ask.holder),
                sealed,
                rule: Some(rule),
            })
            .await?;
        Ok::<_, RpcError>((details.id, minted))
    }
    .await;
    session.close().await;
    let (machine, minted) = minted?;
    let MintedKey::Holder { machine: identity } = minted.key else {
        return Err(ployz_core::RpcError::internal(
            "The Machine returned a grant secret for a held grant",
        ));
    };
    let grant = GithubGrant {
        id: minted.id.to_string(),
        machine,
        fingerprint,
    };
    let run_id = claims_run(&claims)?;
    store_call(&store, {
        let id = id.clone();
        move |store| store.github_check_in(&id, run_id, &grant)
    })
    .await?;
    Ok(Dialed {
        outcome: RuleGranted {
            machine: identity.to_hex(),
        },
        foreign,
    })
}

/// Build `id`, or without one the first the run `claims` names holds, authorized for
/// that run, with its rule and inputs, once it pins `commit` and has no grant yet.
async fn rule_build(
    store: &Arc<ConfigStore>,
    claims: &GithubClaims,
    id: Option<GithubBuildId>,
    commit: &str,
) -> Result<
    (
        GithubBuildId,
        ployz_core::authority::Signed<ployz_core::authority::AutoDeployRule>,
        ployz_store::GithubInput,
    ),
    RpcError,
> {
    let run_id = claims_run(claims)?;
    let claims = claims.clone();
    let commit = commit.to_owned();
    store_call(store, move |store| {
        let id = match id {
            Some(id) => id,
            None => store
                .github_by_run(run_id)?
                .ok_or_else(|| RpcError::not_found("No build holds this run yet".to_owned()))?,
        };
        let build = store.github_authorize(&id, &claims)?;
        if build.status != BuildStatus::Building || build.grant.is_some() {
            return Err(ployz_core::RpcError::conflict(
                "This build already checked in or is no longer wanted",
            ));
        }
        let rule = store.github_rule(&id)?.ok_or_else(|| {
            ployz_core::RpcError::conflict("This build runs under no automatic deploy rule")
        })?;
        let rule = rule.signed().clone();
        let built = store.github_input(&id)?;
        if built.commit.as_str() != commit {
            return Err(ployz_core::RpcError::conflict(
                "This run checked out another commit than the one this build pins",
            ));
        }
        Ok((id, rule, built))
    })
    .await
}

fn claims_run(claims: &GithubClaims) -> Result<u64, RpcError> {
    claims
        .run_id
        .parse()
        .map_err(|_| RpcError::unauthenticated("The token names no run".to_owned()))
}

/// The Sealed values the built Service reads, still sealed, for its Machine to open.
fn sealed_record(
    deployment: &Value,
    service: &ServiceName,
) -> Result<Option<SealedRecord>, RpcError> {
    let intent = super::preparation::frozen_intent(deployment.clone())?;
    intent
        .target
        .iter()
        .find(|spec| spec.name == *service)
        .map(SealedRecord::of)
        .transpose()
        .map(Option::flatten)
        .map_err(|error| RpcError::internal(error.to_string()))
}

/// Mint on the session's Machine, or `None` when GitHub can't take this build.
async fn mint(
    session: &Session,
    id: &GithubBuildId,
    holder: Option<BuildGrantId>,
    sealed: Option<SealedRecord>,
) -> Result<Option<(ployz_core::MachineId, ployz_core::BuildGrantMinted)>, RpcError> {
    // Inspect first: a failure after the mint would leave an unclaimed grant.
    let details = session.inspect().await?;
    let capabilities = details
        .machine
        .map(|machine| machine.runtime.capabilities)
        .unwrap_or_default();
    let holder = match minting(holder, &capabilities, sealed.is_some()) {
        Minting::Holder(holder) => Some(holder),
        Minting::Legacy => None,
        Minting::Skip => return Ok(None),
    };
    let minted = session
        .mint_build_grant(MintBuildGrantRequest {
            repository: repository(id)?,
            holder,
            sealed,
            rule: None,
        })
        .await?;
    Ok(Some((details.id, minted)))
}

#[derive(Debug, Eq, PartialEq)]
enum Minting {
    Holder(BuildGrantId),
    Legacy,
    Skip,
}

// The one place an old Action or an old Machine is told apart. Delete it, with
// `Minting::Legacy` and `Skip`, once every Machine advertises the capability and
// every Action sends a holder.
fn minting(holder: Option<BuildGrantId>, capabilities: &BTreeSet<String>, sealed: bool) -> Minting {
    match holder {
        Some(holder) if capabilities.contains(BUILD_GRANT_HOLDER_CAPABILITY) => {
            Minting::Holder(holder)
        }
        _ if sealed => Minting::Skip,
        _ => Minting::Legacy,
    }
}

/// The one repository a runner's Build Grant may push into.
fn repository(id: &GithubBuildId) -> Result<BuildGrantRepository, RpcError> {
    BuildGrantRepository::for_service(&id.service)
        .map_err(|_| RpcError::internal("The Service has no Build Grant repository"))
}

/// One batch of a runner's `ployz build --events` lines, from line `from`, and once
/// its build ended, the platforms it built (empty: it failed). `installFailed`: it
/// couldn't install ployz, which GitHub failing it, not the build; never both.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StepsReport {
    from: u64,
    events: Vec<Line>,
    #[serde(default)]
    platforms: Option<Vec<String>>,
    #[serde(default)]
    install_failed: Option<String>,
    /// A rule build's image token, in its final report.
    #[serde(default)]
    image_token: Option<String>,
}

#[derive(Deserialize)]
struct Line {
    event: Value,
}

/// What a report did: how many lines were taken, and whether it was the last.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct GithubReported {
    /// How many of the report's lines the build log took.
    pub received: u64,
    /// Whether the report ended the build.
    pub ended: bool,
}

/// Take a runner's report, with the OIDC `claims` Cloud verified. Its lines go to
/// the build's log; a final one marks the build ended, for [`github_finish`].
///
/// # Errors
/// Returns `unauthenticated` as [`github_check_in`], `invalid_argument` for a body
/// that is not a report, and the Store's `conflict` before check-in, after the end,
/// or for missing lines.
pub async fn github_report(
    store: Arc<ConfigStore>,
    id: GithubBuildId,
    claims: GithubClaims,
    report: Value,
) -> Result<GithubReported, RpcError> {
    let report: StepsReport = serde_json::from_value(report)
        .map_err(|_| RpcError::invalid_argument("The report is not Build Steps"))?;
    let mut lines: Vec<String> = report
        .events
        .iter()
        .map(|line| log_line(&line.event))
        .collect();
    let run_end = match (report.install_failed, report.platforms) {
        (Some(_), Some(_)) => {
            return Err(RpcError::invalid_argument(
                "A report ends a build or says ployz didn't install, not both",
            ));
        }
        // No final report: GitHub failed it, so the next Builder takes it.
        (Some(version), None) => {
            lines.push(format!("GitHub couldn't install ployz {version}\n"));
            None
        }
        (None, platforms) => platforms.map(|platforms| match platforms.is_empty() {
            true => RunEnd::Failed,
            false => RunEnd::Built {
                platforms,
                image_token: report.image_token,
            },
        }),
    };
    let ended = run_end.is_some();
    let report = GithubReport {
        from: report.from,
        lines,
        ended: run_end,
    };
    let received = store_call(&store, move |store| {
        let build = store.github_authorize(&id, &claims)?;
        store.github_report(&id, build.run.run_id, &report)
    })
    .await?;
    Ok(GithubReported { received, ended })
}

/// Why a build passes on when an older builder built another Service of its run instead.
pub const ONE_SERVICE_PER_RUN: &str = "This push's workflow builds one service per push, so it didn't build this one. Update the workflow under Organization → Builds, then approve the rule again.";

/// How [`github_finish`] left a build.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GithubFinish {
    /// Still on GitHub: its Machine couldn't be reached to read the grant yet.
    Waiting,
    /// Where the build is now, built, failed, or pending for the next Builder, and whether
    /// its run is owed a cancel.
    Ended(GithubSettled),
}

/// End a GitHub build at Cloud's `look`: read its grant on the Machine that minted it,
/// and write the receipt from the digest it received. A run that never checked in, or
/// that GitHub failed for its own reasons, is skipped for the next Builder. With
/// `expect`, it reads the grant only on an entry of that Cluster: a grant Machine of
/// another Cluster fails the build with the connection's sentence, since waiting won't
/// change it. One that doesn't answer reads as unreachable.
///
/// Only for run `run_id`, the run the caller follows, and worker attempt `attempt`, which
/// must own the Deployment: the Store checks both in the write that ends it. A run past
/// its budget or its start limit is owed a cancel in that write.
///
/// # Errors
/// Returns a storage error; the Store's `conflict` means the build already ended or
/// another run holds it, and `newer` that another attempt owns the Deployment.
pub async fn github_finish(
    store: Arc<ConfigStore>,
    id: GithubBuildId,
    look: GithubLook,
    connections: Vec<Connection>,
    expect: Option<ClusterExpectation>,
    attempt: String,
    run_id: u64,
) -> Result<GithubFinish, RpcError> {
    let build = match store_call(&store, {
        let id = id.clone();
        move |store| store.github_build(&id)
    })
    .await?
    {
        GithubHandOff::Held(build) => *build,
        GithubHandOff::PassedOn { .. } => {
            return Ok(GithubFinish::Ended(GithubSettled {
                status: BuildStatus::Pending,
                owed: false,
            }));
        }
    };
    if build.run.run_id != run_id {
        return Err(RpcError::conflict("Another run holds this build"));
    }
    if build.status != BuildStatus::Building {
        return Ok(GithubFinish::Ended(GithubSettled {
            status: build.status,
            owed: false,
        }));
    }
    let owe = matches!(look, GithubLook::Budget | GithubLook::StartLimit);
    let (end, waits) = match github_build::first(build.grant.as_ref(), build.accepted, look) {
        First::Unstarted(why) => {
            // An older builder builds one Service of a run and leaves the rest: say how to
            // move to one that builds them all.
            let alone = why == github_build::Why::EndedBeforeStart
                && store_call(&store, move |store| store.github_run_alone(run_id))
                    .await
                    .unwrap_or(false);
            let message = if alone {
                ONE_SERVICE_PER_RUN.to_owned()
            } else {
                why.message().to_owned()
            };
            (GithubEnd::Unstarted { message }, true)
        }
        First::Unbuilt(why) => (
            GithubEnd::Failed {
                message: why.message().to_owned(),
            },
            false,
        ),
        First::ReadGrant(grant) => {
            let read = inspect_grant(grant, connections, expect).await;
            let ended = build.ended.as_ref().map(|ended| match ended {
                RunEnd::Built { platforms, .. } => EndedRun::Built(platforms),
                RunEnd::Failed => EndedRun::Failed,
            });
            let Some(ending) = github_build::after_read(ended, look, read) else {
                return Ok(GithubFinish::Waiting);
            };
            let end = match ending {
                Ending::Failed(why) => GithubEnd::Failed {
                    message: why.message().to_owned(),
                },
                Ending::Skipped(why) => GithubEnd::Skipped {
                    message: why.message().to_owned(),
                },
                Ending::Built {
                    pushed,
                    run: platforms,
                } => {
                    let tag = format!(
                        "{}:{RETAINED_DIGEST_TAG_PREFIX}{}",
                        repository(&id)?,
                        pushed.hex()
                    );
                    let receipt = BuildReceipt {
                        fingerprint: grant.fingerprint.clone(),
                        variables: super::BuildVariables::All,
                        machine_id: grant.machine,
                        image: ployz_build::BuiltImage {
                            reference: pushed.to_string(),
                            tags: vec![tag],
                            platforms: platforms.to_vec(),
                            location: "build-grant".to_owned(),
                        },
                        free: None,
                    };
                    GithubEnd::Built {
                        receipt: serde_json::to_value(receipt).expect("a build receipt is JSON"),
                    }
                }
            };
            (end, false)
        }
    };
    match settle(&store, id, run_id, end, attempt, owe).await {
        // It checked in meanwhile: the next look finds it started. A newer attempt's
        // refusal is not that: the caller no longer follows the build.
        Err(error)
            if waits
                && error.code == RpcErrorCode::Conflict
                && error.details.get("newer") != Some(&Value::Bool(true)) =>
        {
            Ok(GithubFinish::Waiting)
        }
        finished => finished,
    }
}

async fn settle(
    store: &Arc<ConfigStore>,
    id: GithubBuildId,
    run_id: u64,
    end: GithubEnd,
    attempt: String,
    owe: bool,
) -> Result<GithubFinish, RpcError> {
    store_call(store, move |store| {
        store.github_settle(&id, run_id, &end, &attempt, owe)
    })
    .await
    .map(GithubFinish::Ended)
}

async fn inspect_grant(
    grant: &GithubGrant,
    connections: Vec<Connection>,
    expect: Option<ClusterExpectation>,
) -> GrantRead {
    let connections: Vec<Connection> = connections
        .into_iter()
        .filter(|connection| connection.machine_id() == Some(&grant.machine))
        .collect();
    if connections.is_empty() {
        return GrantRead::Unreachable;
    }
    let connector = Arc::new(SystemConnector::default());
    let session = match super::dial(connections, connector, expect).await {
        Ok(session) => session,
        Err(error) => {
            return foreign_refusal(&error).map_or(GrantRead::Unreachable, GrantRead::Refused);
        }
    };
    let Ok(id) = BuildGrantId::parse(&grant.id) else {
        return GrantRead::Unreachable;
    };
    let read = session
        .inspect_build_grant(InspectBuildGrantRequest { id })
        .await;
    session.close().await;
    grant_read(read, &grant.machine)
}

/// The sentence of a dial refused because the Machine holds another Cluster's key.
fn foreign_refusal(error: &ConnectError) -> Option<String> {
    if let ConnectError::AllFailed {
        last: Some(last), ..
    } = error
    {
        return foreign_refusal(last);
    }
    matches!(error, ConnectError::ClusterMismatch { .. }).then(|| error.to_string())
}

fn grant_read(
    read: Result<ployz_core::BuildGrantInspected, RpcError>,
    machine: &ployz_core::MachineId,
) -> GrantRead {
    match read {
        Ok(inspected) => GrantRead::Pushed(inspected.pushed),
        Err(error) if error.code == RpcErrorCode::NotFound => GrantRead::Pushed(None),
        Err(error) => {
            let error = crate::connect::name_refusal(
                error,
                <ployz_core::op::InspectBuildGrant as ployz_core::Rpc>::PATH,
                &ployz_core::MachineTarget::from(machine),
            );
            match error.refusal() {
                Some(refusal) => GrantRead::Refused(refusal.to_string()),
                None => GrantRead::Unreachable,
            }
        }
    }
}

/// A session through one of `connections`, of `expect`'s Cluster when given.
async fn session(
    connections: Vec<Connection>,
    expect: Option<ClusterExpectation>,
) -> Result<Session, RpcError> {
    if connections.is_empty() {
        return Err(RpcError::unavailable(
            "No Server is enrolled in this Organization",
        ));
    }
    Ok(super::dial(connections, Arc::new(SystemConnector::default()), expect).await?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rule_build_dispatches_only_for_the_platforms_the_rule_signed() {
        let web = ServiceName::parse("web").unwrap();
        let signed = BTreeSet::from(["linux/amd64".to_owned()]);
        let build = |platforms: &[&str]| -> Result<OutsideBuild, RpcError> {
            Ok(OutsideBuild::Build {
                platforms: platforms.iter().map(|p| (*p).to_owned()).collect(),
            })
        };

        assert_eq!(unbuildable(&signed, &web, &build(&["linux/amd64"])), None);
        assert_eq!(
            unbuildable(&signed, &web, &build(&["linux/amd64", "linux/arm64"])).as_deref(),
            Some(
                "Its automatic deploy rule builds web for linux/amd64, but its servers run \
                 linux/amd64 and linux/arm64"
            )
        );
        assert!(unbuildable(&signed, &web, &build(&["linux/arm64"])).is_some());
        assert!(unbuildable(&signed, &web, &Err(RpcError::unavailable("down"))).is_some());
    }

    #[test]
    fn only_a_sealed_build_without_a_holder_mint_skips_github() {
        let holder = BuildGrantId::parse("d".repeat(64)).unwrap();
        let new = BTreeSet::from([BUILD_GRANT_HOLDER_CAPABILITY.to_owned()]);
        let old = BTreeSet::new();
        for sealed in [false, true] {
            assert_eq!(minting(Some(holder), &new, sealed), Minting::Holder(holder));
        }
        for (holder, capabilities) in [(Some(holder), &old), (None, &new), (None, &old)] {
            assert_eq!(minting(holder, capabilities, false), Minting::Legacy);
            assert_eq!(minting(holder, capabilities, true), Minting::Skip);
        }
    }

    #[test]
    fn a_check_in_reads_as_the_grant_or_the_machine_to_dial() {
        let check_in = |key| GithubCheckIn {
            key,
            commit: "a".repeat(40),
            fingerprint: "f".into(),
            ployz_version: "1".into(),
            deployment: Value::Null,
        };
        let legacy = serde_json::to_value(check_in(GithubKey::Grant {
            grant: "ployzgrant1:x".into(),
        }))
        .unwrap();
        assert_eq!(legacy.get("grant"), Some(&Value::from("ployzgrant1:x")));
        assert!(legacy.get("machine").is_none());
        assert_eq!(legacy.get("ployzVersion"), Some(&Value::from("1")));
        let holder = serde_json::to_value(check_in(GithubKey::Machine {
            machine: "0".repeat(64),
        }))
        .unwrap();
        assert_eq!(holder.get("machine"), Some(&Value::from("0".repeat(64))));
        assert!(holder.get("grant").is_none());
    }

    #[test]
    fn a_start_or_check_in_keeps_its_shape_beside_the_machines_it_left() {
        let foreign = vec![ployz_core::MachineId::parse("a".repeat(32)).unwrap()];
        let start = |outcome| {
            serde_json::to_value(Dialed {
                outcome,
                foreign: foreign.clone(),
            })
            .unwrap()
        };
        assert_eq!(
            start(GithubStart::Reused),
            serde_json::json!({ "kind": "reused", "foreign": ["a".repeat(32)] })
        );
        assert_eq!(
            start(GithubStart::Dispatch {
                runner: "ubuntu-latest".into()
            }),
            serde_json::json!({ "kind": "dispatch", "runner": "ubuntu-latest", "foreign": ["a".repeat(32)] })
        );
        let check_in = serde_json::to_value(Dialed {
            outcome: GithubCheckIn {
                key: GithubKey::Grant {
                    grant: "ployzgrant1:x".into(),
                },
                commit: "c".into(),
                fingerprint: "f".into(),
                ployz_version: "1".into(),
                deployment: Value::Null,
            },
            foreign: Vec::new(),
        })
        .unwrap();
        assert_eq!(
            check_in,
            serde_json::json!({
                "grant": "ployzgrant1:x", "commit": "c", "fingerprint": "f", "ployzVersion": "1",
                "deployment": null, "foreign": [],
            })
        );
    }

    #[test]
    fn a_machine_that_cannot_read_grants_fails_the_build_by_name() {
        let machine = ployz_core::MachineId::random();
        let error = |code| RpcError::new(code, "refused");
        let GrantRead::Refused(message) =
            grant_read(Err(error(RpcErrorCode::Unsupported)), &machine)
        else {
            panic!("an Unsupported reply must refuse the build");
        };
        assert!(
            message.contains("ployz.build.grant.inspect.v1"),
            "{message}"
        );
        assert_eq!(
            grant_read(Err(error(RpcErrorCode::NotFound)), &machine),
            GrantRead::Pushed(None)
        );
        assert_eq!(
            grant_read(Err(error(RpcErrorCode::Unavailable)), &machine),
            GrantRead::Unreachable
        );
    }

    #[test]
    fn only_an_enforcing_machines_refusal_of_the_mint_ends_the_build_by_name() {
        let refusal = |code: &str, capability: &str| {
            RpcError::new(
                RpcErrorCode::from(code),
                "This server runs only builds an approved device starts.",
            )
            .with_details(serde_json::json!({ "capability": capability }))
        };
        let mint = ployz_core::MINT_BUILD_GRANT_CAPABILITY;
        let refused = |error| crate::connect::refused_by_enforcement(&error, mint);
        assert!(refused(refusal(ployz_core::FORBIDDEN_CODE, mint)));
        assert!(!refused(refusal(
            ployz_core::FORBIDDEN_CODE,
            ployz_core::BUILD_CAPABILITY
        )));
        assert!(!refused(refusal("conflict", mint)));
    }

    #[tokio::test]
    async fn a_report_that_ends_a_build_and_says_install_failed_is_refused() {
        let key = ployz_store::SealingKey::new(&[7; 32]).unwrap();
        let store = Arc::new(ConfigStore::open("sqlite::memory:", key).unwrap());
        let id = GithubBuildId::parse("00000000-0000-4000-8000-000000000001.web").unwrap();
        let claims = GithubClaims {
            repository_id: "1".into(),
            job_workflow_ref: "acme/app/.github/workflows/ployz.yml@refs/heads/main".into(),
            run_id: "1".into(),
            event_name: "workflow_dispatch".into(),
        };
        let report = serde_json::json!({
            "from": 0, "events": [], "platforms": ["linux/amd64"], "installFailed": "0.1.0",
        });
        let Err(error) = github_report(store, id, claims, report).await else {
            panic!("a report can't both end a build and say ployz didn't install");
        };
        assert_eq!(error.code, RpcErrorCode::InvalidArgument, "{error:?}");
    }

    /// A store with `web` and `api` of one push's Deployment held by run 77, under the rule.
    fn held_by_one_run() -> (Arc<ConfigStore>, GithubBuildId, GithubBuildId) {
        use ployz_store::testing::shop::{self, H1};
        let (store, who) = shop::shop();
        shop::publish(&store, &who);
        shop::approve_push_rule(&store, &who);
        let automated = shop::system(&store, &shop::push(None, Some(H1), None));
        let pushed = automated.admitted.first().unwrap().deployment.id.clone();
        store.github_begin(&pushed, "runner").unwrap();
        let run = ployz_store::GithubRun {
            run_id: 77,
            run_url: "https://github.com/acme/web/actions/runs/77".into(),
            workflow_ref: "acme/web/.github/workflows/ployz-build.yml@refs/heads/main".into(),
            repository: ployz_store::testing::backend::repo_name("acme/web"),
            installation_id: 7,
            push: Some(true),
            attempt: Some("runner".into()),
        };
        let id = |service: &str| GithubBuildId::parse(&format!("{pushed}.{service}")).unwrap();
        let (web, api) = (id("web"), id("api"));
        for build in [&web, &api] {
            store.github_dispatched(build, &run).unwrap();
        }
        (Arc::new(store), web, api)
    }

    async fn finish(store: &Arc<ConfigStore>, id: &GithubBuildId) -> (BuildStatus, Option<String>) {
        let finished = github_finish(
            Arc::clone(store),
            id.clone(),
            GithubLook::Ended,
            Vec::new(),
            None,
            "runner".into(),
            77,
        )
        .await
        .unwrap();
        let GithubFinish::Ended(settled) = finished else {
            panic!("the run's end settles the build: {finished:?}");
        };
        let who = ployz_store::Actor::system(ployz_store::testing::shop::org());
        let query = ployz_store::Query::BuildLog(ployz_store::BuildLogQuery {
            deployment: id.deployment.clone(),
            service: id.service.clone(),
        });
        let ployz_store::View::BuildLog(log) = store.read(&who, &query).unwrap() else {
            panic!("a build log")
        };
        (settled.status, log.build.message)
    }

    #[tokio::test]
    async fn a_build_its_run_took_but_never_started_fails_when_the_run_ends() {
        let (store, web, api) = held_by_one_run();
        let claims = GithubClaims {
            repository_id: "11".into(),
            job_workflow_ref: "acme/web/.github/workflows/ployz-build.yml@refs/heads/main".into(),
            run_id: "77".into(),
            event_name: "push".into(),
        };
        store
            .github_close_cohort(&claims, ployz_store::testing::shop::H1)
            .unwrap();
        let (status, message) = finish(&store, &web).await;
        assert_eq!(
            status,
            BuildStatus::Failed,
            "taken by the run, never passed on"
        );
        assert_eq!(
            message.as_deref(),
            Some(github_build::Why::EndedBeforeStart.message())
        );
        assert_eq!(finish(&store, &api).await.0, BuildStatus::Failed);
    }

    #[tokio::test]
    async fn an_older_builder_that_built_one_service_passes_the_other_on_saying_how_to_build_both()
    {
        let (store, web, api) = held_by_one_run();
        let grant = ployz_store::GithubGrant {
            id: "grant".into(),
            machine: ployz_core::MachineId::parse("0123456789abcdef0123456789abcdef").unwrap(),
            fingerprint: "f".repeat(64),
        };
        store.github_check_in(&api, 77, &grant).unwrap();
        let (status, message) = finish(&store, &web).await;
        assert_eq!(status, BuildStatus::Pending);
        assert_eq!(message.as_deref(), Some(ONE_SERVICE_PER_RUN));
    }
}
