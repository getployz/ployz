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
    BUILD_GRANT_HOLDER_CAPABILITY, BUILD_GRANT_RULE_CAPABILITY, BuildGrantId, BuildGrantRepository,
    DeployIntent, InspectBuildGrantRequest, LocalMachinePhase, MachineDetails, MachineId,
    MintBuildGrantRequest, MintedKey, PREVIEW_HOME_CAPABILITY, QualifiedService,
    RETAINED_DIGEST_TAG_PREFIX, RpcError, RpcErrorCode, SealedRecord, ServiceName,
};
use ployz_store::{
    BuildStatus, ConfigStore, GithubBuildId, GithubClaims, GithubEnd, GithubGrant, GithubHandOff,
    GithubReport, GithubRule, GithubSettled, RunEnd,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::build::OutsideBuild;
use super::preparation::{BuildReceipt, OutsideBuildInput};
use super::run_support::{for_build, log_line, only};
use super::store_call;
use super::{Dialed, Session};
use crate::cluster::Call;
use crate::connect::{ClusterExpectation, ConnectError, Connector, SystemConnector};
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
    let sealed = sealed_record(
        &super::preparation::frozen_intent(deployment.clone())?,
        &id.service,
    )?;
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
        )
        .with_details(serde_json::json!({ "reason": "servers_lack" })));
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

/// What [`github_rule_check_ins`] answers: one check-in per build the run took that
/// can start, and why each other one failed.
#[derive(Clone, Debug, Serialize)]
pub struct RuleCheckIns {
    pub builds: Vec<RuleCheckIn>,
    pub failed: Vec<Unstartable>,
}

/// A build the run took that failed before its runner could start it.
#[derive(Clone, Debug, Serialize)]
pub struct Unstartable {
    pub service: ServiceName,
    pub message: String,
}

/// A rule build's runner checks in once for every build `ids` its run took
/// ([`ConfigStore::github_close_cohort`]), all of one Organization, whose Servers
/// `connections` reach: for each, what [`github_rule_check_in`] answers for one. A build
/// whose rule or inputs no longer read fails at once, saying why, and is named in
/// `failed`.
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
    let mut failed = Vec::new();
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
                let message = format!("Ployz couldn't start this build: {}", error.message);
                failed.push(Unstartable {
                    service: id.service.clone(),
                    message: message.clone(),
                });
                let end = GithubEnd::Failed { message };
                let ended =
                    store_call(&store, move |store| store.github_run_end(&id, run_id, &end)).await;
                if let Err(error) = ended {
                    tracing::warn!(%error, "could not end a build its run could not start");
                }
            }
        }
    }
    Ok(Dialed {
        outcome: RuleCheckIns {
            builds: checked_in,
            failed,
        },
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
        )
        .with_details(serde_json::json!({ "reason": "other_service" })));
    }
    let deployment = only(&built.input, &id.service)?;
    let fingerprint = super::expected_fingerprints(
        deployment.clone(),
        BTreeMap::from([(id.service.clone(), built.commit.to_string())]),
    )?
    .remove(&id.service)
    .ok_or_else(|| ployz_core::RpcError::internal("The build has no fingerprint"))?;
    let intent = super::preparation::frozen_intent(deployment)?;
    let sealed = sealed_record(&intent, &id.service)?;
    let service = QualifiedService::new(intent.namespace, id.service.clone());
    let repository = repository(&id)?;
    let terms = rule
        .open()
        .map_err(|error| RpcError::internal(error.to_string()))?;
    let request = MintBuildGrantRequest {
        repository,
        holder: Some(ask.holder),
        sealed,
        rule: Some(ployz_core::RuleGrant {
            rule,
            proof: ask.proof,
            service: ask.service,
            commit: ask.commit,
            authority: ask.authority,
            recipient: ask.recipient,
            reader,
        }),
    };
    let (machine, minted, foreign) =
        mint_off_departing(&terms, &service, connections, expect, request).await?;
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
            None => store.github_by_run(run_id)?.ok_or_else(|| {
                RpcError::not_found("No build holds this run yet".to_owned())
                    .with_details(serde_json::json!({ "reason": "no_build" }))
            })?,
        };
        let build = store.github_authorize(&id, &claims)?;
        if build.status != BuildStatus::Building || build.grant.is_some() {
            return Err(ployz_core::RpcError::conflict(
                "This build already checked in or is no longer wanted",
            )
            .with_details(serde_json::json!({ "reason": "not_wanted" })));
        }
        let rule = store.github_rule(&id)?.ok_or_else(|| {
            ployz_core::RpcError::conflict("This build runs under no automatic deploy rule")
                .with_details(serde_json::json!({ "reason": "no_rule" }))
        })?;
        let rule = rule.signed().clone();
        let built = store.github_input(&id)?;
        if built.commit.as_str() != commit {
            return Err(ployz_core::RpcError::conflict(
                "This run checked out another commit than the one this build pins",
            )
            .with_details(serde_json::json!({ "reason": "other_commit" })));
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
    intent: &DeployIntent,
    service: &ServiceName,
) -> Result<Option<SealedRecord>, RpcError> {
    intent
        .target
        .iter()
        .find(|spec| spec.name == *service)
        .map(SealedRecord::of)
        .transpose()
        .map(Option::flatten)
        .map_err(|error| RpcError::internal(error.to_string()))
}

async fn rule_grant_session(
    rule: &AutoDeployRule,
    service: &QualifiedService,
    connections: Vec<Connection>,
    expect: Option<ClusterExpectation>,
) -> Result<(Session, MachineId), RpcError> {
    if expect.is_some_and(|expect| expect.sealing_public_key != rule.cluster) {
        return Err(RpcError::conflict(
            "The automatic deploy rule is for another Cluster than your servers",
        ));
    }
    let expect = ClusterExpectation {
        sealing_public_key: rule.cluster,
        allow_unverified: false,
    };
    let named: Vec<Connection> = connections
        .into_iter()
        .filter(|connection| signed_in(rule, connection))
        .collect();
    let Some(first) = rendezvous_pick(service, &named).cloned() else {
        return Err(RpcError::conflict(
            "None of the servers the automatic deploy rule names is enrolled in this Organization",
        ));
    };
    let connector: Arc<dyn Connector> = Arc::new(SystemConnector::default());
    let pick_leads_walk = named.first().and_then(Connection::machine_id) == first.machine_id();
    if !pick_leads_walk
        && let Some(chosen) = pick_within_stagger(first, Arc::clone(&connector), expect, rule).await
    {
        return Ok(chosen);
    }
    let session = super::dial(named, connector, Some(expect)).await?;
    let taken = session
        .inspect()
        .await
        .and_then(|details| takes_rule_grant(&session, &details, rule).map(|()| details.id));
    match taken {
        Ok(machine) => Ok((session, machine)),
        Err(error) => {
            session.close().await;
            Err(error)
        }
    }
}

async fn mint_off_departing(
    rule: &AutoDeployRule,
    service: &QualifiedService,
    mut connections: Vec<Connection>,
    expect: Option<ClusterExpectation>,
    request: MintBuildGrantRequest,
) -> Result<(MachineId, ployz_core::BuildGrantMinted, Vec<MachineId>), RpcError> {
    let mut moved_on = false;
    loop {
        let (session, machine) =
            rule_grant_session(rule, service, connections.clone(), expect).await?;
        let foreign = session.foreign();
        let minted = session.mint_build_grant(request.clone()).await;
        session.close().await;
        match minted {
            Err(error) if !moved_on && registered_none_while_leaving(&error) => {
                connections.retain(|connection| connection.machine_id() != Some(&machine));
                if !connections
                    .iter()
                    .any(|connection| signed_in(rule, connection))
                {
                    return Err(error);
                }
                moved_on = true;
            }
            minted => return Ok((machine, minted?, foreign)),
        }
    }
}

fn signed_in(rule: &AutoDeployRule, connection: &Connection) -> bool {
    connection
        .machine_id()
        .is_some_and(|id| rule.machines.binary_search(id).is_ok())
}

fn registered_none_while_leaving(error: &RpcError) -> bool {
    error.code == RpcErrorCode::Conflict && error.departure().is_some() && !error.reply_lost()
}

async fn pick_within_stagger(
    pick: Connection,
    connector: Arc<dyn Connector>,
    expect: ClusterExpectation,
    rule: &AutoDeployRule,
) -> Option<(Session, MachineId)> {
    let stagger = crate::connect::entry_stagger(pick.transport());
    tokio::time::timeout(stagger, async {
        let session = super::dial(vec![pick], connector, Some(expect))
            .await
            .ok()?;
        let client = session.client().ok()?;
        let inspected = session
            .until_closed(async {
                client
                    .call_shared::<ployz_core::op::Inspect>(
                        ployz_core::InspectRequest::default(),
                        Call::once(),
                    )
                    .await
                    .map_err(crate::connect::rpc_error)
            })
            .await;
        match inspected {
            Ok(details)
                if details
                    .machine
                    .as_ref()
                    .is_some_and(|machine| machine.accepts_builds)
                    && takes_rule_grant(&session, &details, rule).is_ok() =>
            {
                Some((session, details.id))
            }
            _ => {
                session.close().await;
                None
            }
        }
    })
    .await
    .ok()
    .flatten()
}

fn rendezvous_pick<'a>(
    service: &QualifiedService,
    connections: &'a [Connection],
) -> Option<&'a Connection> {
    let keyed = Sha256::new().chain_update(format!("ployz-github-grant\0{service}\0"));
    connections
        .iter()
        .filter_map(|connection| {
            let id = connection.machine_id()?;
            let rank: [u8; 32] = keyed.clone().chain_update(id.as_str()).finalize().into();
            Some(((rank, *id), connection))
        })
        .max_by_key(|(rank, _)| *rank)
        .map(|(_, connection)| connection)
}

fn takes_rule_grant(
    session: &Session,
    details: &MachineDetails,
    rule: &AutoDeployRule,
) -> Result<(), RpcError> {
    let entry = session.client()?.entry_machine();
    let Some(machine) = details.machine.as_ref().filter(|machine| {
        entry == Some(details.id)
            && machine.id == details.id
            && details.phase == LocalMachinePhase::Participating
    }) else {
        return Err(RpcError::unavailable(
            "The server Cloud reached isn't taking part in its Cluster, so it can't take the build",
        ));
    };
    let preview = rule.preview.is_some().then_some(PREVIEW_HOME_CAPABILITY);
    if [BUILD_GRANT_RULE_CAPABILITY, BUILD_GRANT_HOLDER_CAPABILITY]
        .into_iter()
        .chain(preview)
        .all(|capability| machine.runtime.capabilities.contains(capability))
    {
        Ok(())
    } else {
        Err(RpcError::conflict(
            "GitHub builds under an automatic deploy rule need a newer Ployz on your servers",
        ))
    }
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
    /// A final report with no image whose run stopped it at its build budget.
    #[serde(default)]
    out_of_time: bool,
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
            true if report.out_of_time => RunEnd::OutOfTime,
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

/// What a Server reads a private repository's branch head with, for the early check.
#[derive(Clone, Debug)]
pub enum HeadReader {
    /// The repository is public, or the build isn't checked early.
    Anonymous,
    Token(ployz_core::GithubToken),
    /// Cloud couldn't mint the private repository's reader just now.
    Unminted,
}

/// How [`github_finish`] left a build.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GithubFinish {
    /// Still on GitHub: its Machine couldn't be reached to read the grant yet.
    Waiting,
    /// Built, and no Server that can check its image answered yet while its token can
    /// still be checked: look again soon.
    Checking,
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
/// A build under a rule ends Built only once a Server checked its image online, with
/// `reader` for the head read, and what the Server issued is kept in the same write.
/// While no Server that can check it answers, it waits as long as its token can still
/// be checked; then, or when no Server can check one early, it ends Built on its token
/// alone. A Server's refusal fails it with why.
///
/// Only for run `run_id`, the run the caller follows, and worker attempt `attempt`, which
/// must own the Deployment: the Store checks both in the write that ends it. A run past
/// its budget or its start limit is owed a cancel in that write.
///
/// # Errors
/// Returns a storage error; the Store's `conflict` means the build already ended or
/// another run holds it, and `newer` that another attempt owns the Deployment.
#[expect(clippy::too_many_arguments, reason = "one look's inputs, passed once")]
pub async fn github_finish(
    store: Arc<ConfigStore>,
    id: GithubBuildId,
    look: GithubLook,
    connections: Vec<Connection>,
    expect: Option<ClusterExpectation>,
    attempt: String,
    run_id: u64,
    reader: HeadReader,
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
    let (end, waits) = match github_build::first(build.taken(), look) {
        First::Unstarted(why) => {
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
            let read = inspect_grant(grant, connections.clone(), expect).await;
            let ended = build.ended.as_ref().map(|ended| match ended {
                RunEnd::Built { platforms, .. } => EndedRun::Built(platforms),
                RunEnd::Failed => EndedRun::Failed,
                RunEnd::OutOfTime => EndedRun::OutOfTime,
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
                    let built = GithubEnd::Built {
                        receipt: serde_json::to_value(receipt).expect("a build receipt is JSON"),
                    };
                    let checked = Early {
                        store: &store,
                        id: &id,
                        build: &build,
                        machine: &grant.machine,
                    };
                    match checked.check(&pushed, reader, connections, expect).await? {
                        Checked::Verified(kept) => {
                            return settle(&store, id, run_id, built, attempt, owe, Some(*kept))
                                .await;
                        }
                        Checked::Refused(why) => GithubEnd::Failed {
                            message: format!("Your server refused the image GitHub built: {why}"),
                        },
                        Checked::Unanswered if checked.still_online() => {
                            return Ok(GithubFinish::Checking);
                        }
                        Checked::Unanswered | Checked::Unverifiable => built,
                    }
                }
            };
            (end, false)
        }
    };
    match settle(&store, id, run_id, end, attempt, owe, None).await {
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

/// What checking a build's image early on a Server found.
enum Checked {
    Verified(Box<ployz_store::VerifiedClaim>),
    Refused(String),
    /// No Server that can check it answered.
    Unanswered,
    /// It's under no rule, carries no token, or no Server can check one early.
    Unverifiable,
}

/// A GitHub build whose Machine received `pushed`, to check on a Server before it ends.
struct Early<'a> {
    store: &'a Arc<ConfigStore>,
    id: &'a GithubBuildId,
    build: &'a ployz_store::GithubBuild,
    /// The Machine that minted its grant, asked first.
    machine: &'a ployz_core::MachineId,
}

impl Early<'_> {
    fn token(&self) -> Option<&str> {
        match &self.build.ended {
            Some(RunEnd::Built {
                image_token: Some(token),
                ..
            }) => Some(token.as_str()),
            _ => None,
        }
    }

    fn still_online(&self) -> bool {
        self.token().is_some_and(|token| {
            super::store_runner::still_online(token, std::time::SystemTime::now())
        })
    }

    /// Ask the grant's Machine, then each other Server, to check the image online.
    async fn check(
        &self,
        pushed: &ployz_core::ImageDigest,
        reader: HeadReader,
        connections: Vec<Connection>,
        expect: Option<ClusterExpectation>,
    ) -> Result<Checked, RpcError> {
        use ployz_core::authority::{
            BuiltImageDigest, CommitAuthority, CommitSha, RuleEvidence, RuleProof,
        };
        let Some(token) = self.token() else {
            return Ok(Checked::Unverifiable);
        };
        let reader = match reader {
            HeadReader::Anonymous => None,
            HeadReader::Token(reader) => Some(reader),
            HeadReader::Unminted => return Ok(Checked::Unanswered),
        };
        let (input, rule) = store_call(self.store, {
            let id = self.id.clone();
            move |store| Ok((store.github_input(&id)?, store.github_rule(&id)?))
        })
        .await?;
        let Some(rule) = rule else {
            return Ok(Checked::Unverifiable);
        };
        let signed = rule.signed().clone();
        let terms = signed
            .open()
            .map_err(|error| RpcError::internal(error.to_string()))?;
        let (Ok(image), Ok(commit)) = (
            BuiltImageDigest::parse(&pushed.to_string()),
            CommitSha::parse(input.commit.as_str()),
        ) else {
            return Ok(Checked::Unverifiable);
        };
        let token = ployz_store::ImageToken {
            token: token.to_owned(),
            image: pushed.to_string(),
            generation: terms.generation,
            authority: input
                .approval
                .map_or(CommitAuthority::Head, CommitAuthority::Approved),
        };
        let service = &self.id.service;
        let namespace = super::preparation::frozen_intent(only(&input.input, service)?)?.namespace;
        let (mut asked, others): (Vec<_>, Vec<_>) = connections
            .into_iter()
            .partition(|connection| connection.machine_id() == Some(self.machine));
        asked.extend(others);
        let mut unanswered = false;
        for connection in asked {
            let connector = Arc::new(SystemConnector::default());
            let Ok(session) = super::dial(vec![connection], connector, expect).await else {
                unanswered = true;
                continue;
            };
            let checked = async {
                let contract = session.about().await?;
                let (true, Some(ployz_core::Sealing::Held { public_key }), Some(attest)) = (
                    contract.supports(ployz_core::VERIFY_RULE_BUILD_CAPABILITY),
                    contract.sealing,
                    contract.attest,
                ) else {
                    return Ok(None);
                };
                let Some(claim) = super::store_runner::token_claim(
                    &terms,
                    service,
                    (public_key, attest),
                    (commit, image),
                    &token,
                ) else {
                    return Ok(None);
                };
                let request = ployz_core::VerifyRuleBuildRequest {
                    proof: RuleProof {
                        rule: signed.clone(),
                        evidence: RuleEvidence::Online(ployz_core::GithubToken::new(
                            token.token.clone(),
                        )),
                        claim: Some(claim.clone()),
                        reader: reader.clone(),
                    },
                    namespace: namespace.clone(),
                    service: service.clone(),
                };
                let verified = session.verify_rule_build(request).await?.verified;
                Ok::<_, RpcError>(Some(ployz_store::VerifiedClaim { claim, verified }))
            }
            .await;
            session.close().await;
            match checked {
                Ok(Some(kept)) => return Ok(Checked::Verified(Box::new(kept))),
                Ok(None) => {}
                Err(error) if refused_the_build(&error) => {
                    return Ok(Checked::Refused(error.message));
                }
                Err(error) => {
                    tracing::warn!(%error, "a Server could not check a GitHub build early");
                    unanswered = true;
                }
            }
        }
        Ok(if unanswered {
            Checked::Unanswered
        } else {
            Checked::Unverifiable
        })
    }
}

/// Whether a Server's answer to the early check refuses the build itself. GitHub keeping
/// it from deciding answers Unavailable, so only the rule's gate is a refusal.
fn refused_the_build(error: &RpcError) -> bool {
    crate::connect::refused_by_enforcement(error, ployz_core::DEPLOY_RULE_CAPABILITY)
}

async fn settle(
    store: &Arc<ConfigStore>,
    id: GithubBuildId,
    run_id: u64,
    end: GithubEnd,
    attempt: String,
    owe: bool,
    verified: Option<ployz_store::VerifiedClaim>,
) -> Result<GithubFinish, RpcError> {
    store_call(store, move |store| {
        store.github_settle(&id, run_id, &end, &attempt, owe, verified.as_ref())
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
    use crate::sdk::test_support::{self as support, DeployService};
    use ployz_core::authority::rule::{Builder, GithubSource, PreviewTerms, RuleSource, Runner};
    use ployz_core::authority::{CommitSha, RuleId, SignerKey, Timestamp};
    use ployz_core::{DeviceKey, Machine, Namespace, SealingPublicKey};
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn cluster() -> SealingPublicKey {
        SealingPublicKey::from_bytes([7; 32])
    }

    fn rule_naming(machines: &[MachineId], preview: bool) -> AutoDeployRule {
        let mut machines = machines.to_vec();
        machines.sort();
        AutoDeployRule {
            proposal: None,
            preview: preview.then(|| PreviewTerms {
                parent: uuid::Uuid::nil(),
                pushers: Vec::new(),
                pinned: Vec::new(),
            }),
            cluster: cluster(),
            rule: RuleId::from_bytes([1; 16]),
            generation: 1,
            namespace: Namespace::parse("shop").unwrap(),
            machines,
            source: RuleSource::Github(GithubSource {
                repository_id: 1,
                owner_id: 1,
                repository: "acme/web".into(),
                branch: "main".into(),
                workflow: ".github/workflows/ployz-build.yml".into(),
                events: Vec::new(),
                builder: Builder {
                    r#ref: "acme/web/.github/workflows/ployz-build.yml@refs/heads/main".into(),
                    sha: CommitSha::parse(&"a".repeat(40)).unwrap(),
                },
                runner: Runner::GithubHosted,
            }),
            services: Vec::new(),
            issued_at: Timestamp::from_millis(0).unwrap(),
            ended: false,
            signer: SignerKey::Device(DeviceKey::from_bytes([1; 32])),
        }
    }

    fn unreachable(id: MachineId) -> Connection {
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        Connection::tcp(closed.local_addr().unwrap()).with_machine_id(id)
    }

    type Serving = tokio::task::JoinHandle<Result<(), tonic::transport::Error>>;

    async fn grant_server(
        hex: char,
        sealing: SealingPublicKey,
        shape: fn(&mut Machine),
    ) -> (Connection, Arc<AtomicUsize>, Serving) {
        let (id, service) = grant_service(hex, sealing, shape);
        serve_grants(id, service).await
    }

    fn grant_service(
        hex: char,
        sealing: SealingPublicKey,
        shape: fn(&mut Machine),
    ) -> (MachineId, DeployService) {
        let mut observed = support::machine(hex, &format!("s{hex}"));
        observed.machine.runtime.daemon_version = "test".into();
        observed.machine.runtime.capabilities = [
            BUILD_GRANT_RULE_CAPABILITY,
            BUILD_GRANT_HOLDER_CAPABILITY,
            PREVIEW_HOME_CAPABILITY,
        ]
        .map(str::to_owned)
        .into();
        shape(&mut observed.machine);
        let id = observed.machine.id;
        let service = DeployService::new(observed)
            .sealed_with(sealing)
            .minting_grants();
        (id, service)
    }

    async fn serve_grants(
        id: MachineId,
        service: DeployService,
    ) -> (Connection, Arc<AtomicUsize>, Serving) {
        let mutations = service.mutating_rpcs();
        let (address, server) = support::listening(service).await;
        (
            Connection::tcp(address).with_machine_id(id),
            mutations,
            server,
        )
    }

    fn leaving(server: &str) -> RpcError {
        RpcError::conflict("This server doesn't take that work")
            .overlapping_leave(&ployz_core::MachineName::parse(server).unwrap())
    }

    fn grant_request() -> MintBuildGrantRequest {
        MintBuildGrantRequest {
            repository: BuildGrantRepository::parse("ployz-build/web").unwrap(),
            holder: None,
            sealed: None,
            rule: None,
        }
    }

    struct MintedAcross {
        minted: Result<(MachineId, ployz_core::BuildGrantMinted, Vec<MachineId>), RpcError>,
        mints: Vec<usize>,
    }

    async fn mint_across(
        service: &QualifiedService,
        refusals: &[Option<RpcError>],
    ) -> MintedAcross {
        let mut servers = Vec::new();
        for (hex, refusal) in HEXES.into_iter().zip(refusals.iter().cloned()) {
            let (id, service) = grant_service(hex, cluster(), |_| {});
            let service = match refusal {
                Some(refusal) => service.refusing_mints(refusal),
                None => service,
            };
            servers.push(serve_grants(id, service).await);
        }
        let connections = servers.iter().map(|(connection, ..)| connection.clone());
        let minted = mint_off_departing(
            &rule_naming(&ids(), false),
            service,
            connections.collect(),
            None,
            grant_request(),
        )
        .await;
        let mints = servers
            .into_iter()
            .map(|(_, mutations, server)| {
                server.abort();
                mutations.load(Ordering::SeqCst)
            })
            .collect();
        MintedAcross { minted, mints }
    }

    #[tokio::test]
    async fn a_rule_grant_moves_on_once_from_a_server_that_is_leaving() {
        let (service, first) = service_preferring_a_non_entry_server();
        let refusals = ids().map(|id| (id == first).then(|| leaving("sa")));
        let MintedAcross { minted, mints } = mint_across(&service, &refusals).await;
        let (machine, ..) = minted.unwrap();
        assert_ne!(machine, first, "the leaving Server registered nothing");
        assert_eq!(mints.iter().sum::<usize>(), 2, "{mints:?}");

        let MintedAcross { minted, mints } =
            mint_across(&service, &ids().map(|_| Some(leaving("sa")))).await;
        let error = minted.expect_err("every Server is leaving");
        assert!(error.departure().is_some(), "{error:?}");
        assert_eq!(mints.iter().sum::<usize>(), 2, "one move only: {mints:?}");
    }

    #[tokio::test]
    async fn a_rule_grant_whose_only_server_is_leaving_says_so() {
        let (service, _) = service_preferring_a_non_entry_server();
        let MintedAcross { minted, mints } = mint_across(&service, &[Some(leaving("sa"))]).await;
        let error = minted.expect_err("the only Server is leaving");
        assert!(error.departure().is_some(), "{error:?}");
        assert_eq!(mints, [1]);
    }

    #[tokio::test]
    async fn a_rule_grant_refused_for_any_other_reason_tries_no_other_server() {
        let (service, first) = service_preferring_a_non_entry_server();
        let refusals = ids().map(|id| (id == first).then(|| RpcError::conflict("refused")));
        let MintedAcross { minted, mints } = mint_across(&service, &refusals).await;
        assert_eq!(minted.expect_err("refused").code, RpcErrorCode::Conflict);
        assert_eq!(mints.iter().sum::<usize>(), 1, "{mints:?}");
    }

    #[test]
    fn only_an_answered_leaving_refusal_says_no_grant_was_registered() {
        let machine = MachineId::random();
        assert!(registered_none_while_leaving(&leaving("sa")));
        assert!(!registered_none_while_leaving(
            &leaving("sa").reply_lost_from(&machine)
        ));
        assert!(!registered_none_while_leaving(&RpcError::conflict(
            "refused"
        )));
        assert!(!registered_none_while_leaving(
            &RpcError::unavailable("timed out")
                .overlapping_leave(&ployz_core::MachineName::parse("sa").unwrap())
        ));
    }

    const HEXES: [char; 3] = ['a', 'b', 'c'];

    fn ids() -> [MachineId; 3] {
        HEXES.map(|hex| support::machine(hex, "x").machine.id)
    }

    fn service_preferring_a_non_entry_server() -> (QualifiedService, MachineId) {
        let connections: Vec<Connection> = ids().into_iter().map(unreachable).collect();
        (0..1000)
            .map(|project| QualifiedService::parse(format!("p{project}/web")).unwrap())
            .find_map(|service| {
                let first = *rendezvous_pick(&service, &connections)?.machine_id()?;
                (first != ids()[0]).then_some((service, first))
            })
            .unwrap()
    }

    #[test]
    fn grants_spread_services_over_servers_and_keep_each_on_its_server() {
        let connections: Vec<Connection> = (0..250)
            .map(|index| unreachable(MachineId::parse(format!("{index:032x}")).unwrap()))
            .collect();
        let owner = |connections: &[Connection], service: &QualifiedService| {
            *rendezvous_pick(service, connections)
                .unwrap()
                .machine_id()
                .unwrap()
        };
        let services: Vec<QualifiedService> = (0..200)
            .map(|project| QualifiedService::parse(format!("project-{project}-prod/web")).unwrap())
            .collect();
        let owners: Vec<MachineId> = services
            .iter()
            .map(|service| owner(&connections, service))
            .collect();
        let mut load = BTreeMap::<MachineId, usize>::new();
        for machine in &owners {
            *load.entry(*machine).or_default() += 1;
        }
        assert!(
            load.len() > 100 && load.values().all(|builds| *builds <= 6),
            "{load:?}"
        );
        let reversed: Vec<Connection> = connections.iter().rev().cloned().collect();
        let left = *owners.first().unwrap();
        let without: Vec<Connection> = connections
            .iter()
            .filter(|connection| connection.machine_id() != Some(&left))
            .cloned()
            .collect();
        for (service, machine) in services.iter().zip(&owners) {
            assert_eq!(owner(&reversed, service), *machine, "Cloud's order");
            if *machine != left {
                assert_eq!(owner(&without, service), *machine, "{left} left");
            }
        }
    }

    struct Case {
        name: &'static str,
        preview: bool,
        shape: fn(&mut Machine),
        takes: bool,
    }

    #[tokio::test]
    async fn a_rule_grant_goes_to_its_services_server_while_it_can_take_it_else_to_the_entry() {
        let (service, first) = service_preferring_a_non_entry_server();
        let cases = [
            Case {
                name: "takes builds",
                preview: false,
                shape: |_| {},
                takes: true,
            },
            Case {
                name: "turned builds off",
                preview: false,
                shape: |machine| machine.accepts_builds = false,
                takes: false,
            },
            Case {
                name: "runs an older Ployz",
                preview: false,
                shape: |machine| machine.runtime.capabilities.clear(),
                takes: false,
            },
            Case {
                name: "can't hold a preview",
                preview: true,
                shape: |machine| {
                    machine.runtime.capabilities.remove(PREVIEW_HOME_CAPABILITY);
                },
                takes: false,
            },
        ];
        for Case {
            name,
            preview,
            shape,
            takes,
        } in cases
        {
            let mut servers = Vec::new();
            for (hex, id) in HEXES.into_iter().zip(ids()) {
                let shape = if id == first {
                    shape
                } else {
                    |_: &mut Machine| {}
                };
                servers.push(grant_server(hex, cluster(), shape).await);
            }
            let connections = servers.iter().map(|(connection, ..)| connection.clone());
            let (session, machine) = rule_grant_session(
                &rule_naming(&ids(), preview),
                &service,
                connections.collect(),
                None,
            )
            .await
            .unwrap();
            session.close().await;
            let expected = if takes { first } else { ids()[0] };
            assert_eq!(machine, expected, "its Server {name}");
            for (_, mutations, server) in servers {
                assert_eq!(
                    mutations.load(Ordering::SeqCst),
                    0,
                    "choosing mints nothing"
                );
                server.abort();
            }
        }
    }

    #[tokio::test]
    async fn a_rule_grant_walks_from_the_entry_when_its_services_server_does_not_answer() {
        let (service, first) = service_preferring_a_non_entry_server();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let silent = Connection::tcp(listener.local_addr().unwrap()).with_machine_id(first);
        for (case, away) in [
            ("refuses connections", unreachable(first)),
            ("never answers", silent.clone()),
        ] {
            let mut connections = Vec::new();
            let mut servers = Vec::new();
            for (hex, id) in HEXES.into_iter().zip(ids()) {
                if id == first {
                    connections.push(away.clone());
                    continue;
                }
                let (connection, _, server) = grant_server(hex, cluster(), |machine| {
                    machine.accepts_builds = false;
                })
                .await;
                connections.push(connection);
                servers.push(server);
            }
            let (session, machine) =
                rule_grant_session(&rule_naming(&ids(), false), &service, connections, None)
                    .await
                    .unwrap();
            session.close().await;
            assert_eq!(
                machine,
                ids()[0],
                "its Server {case}: the entry takes it, builds off as before"
            );
            servers.into_iter().for_each(|server| server.abort());
        }
    }

    #[tokio::test]
    async fn a_rule_grant_picks_only_a_server_of_the_rules_cluster_that_it_names() {
        let mut servers = Vec::new();
        for hex in HEXES {
            servers.push(grant_server(hex, cluster(), |_| {}).await);
        }
        let connections: Vec<Connection> = servers
            .iter()
            .map(|(connection, ..)| connection.clone())
            .collect();
        let service = QualifiedService::parse("shop/web").unwrap();
        let ask = |rule: AutoDeployRule, expect| {
            let (service, connections) = (service.clone(), connections.clone());
            async move { rule_grant_session(&rule, &service, connections, expect).await }
        };

        let [entry, rest @ ..] = ids();
        let (session, machine) = ask(rule_naming(&rest, false), None).await.unwrap();
        session.close().await;
        assert_ne!(machine, entry, "the entry isn't one of the rule's");
        let Err(error) = ask(rule_naming(&[MachineId::random()], false), None).await else {
            panic!("no connection names a Server of the rule");
        };
        assert_eq!(error.code, RpcErrorCode::Conflict, "{error:?}");
        let elsewhere = ClusterExpectation {
            sealing_public_key: SealingPublicKey::from_bytes([9; 32]),
            allow_unverified: false,
        };
        let Err(error) = ask(rule_naming(&ids(), false), Some(elsewhere)).await else {
            panic!("Cloud expects another Cluster than the rule's");
        };
        assert_eq!(error.code, RpcErrorCode::Conflict, "{error:?}");

        let (foreign, _, foreign_server) =
            grant_server('d', SealingPublicKey::from_bytes([9; 32]), |_| {}).await;
        let foreign_id = *foreign.machine_id().unwrap();
        let Err(error) = rule_grant_session(
            &rule_naming(&[foreign_id], false),
            &service,
            vec![foreign],
            None,
        )
        .await
        else {
            panic!("a Server of another Cluster than the rule's, though Cloud expects none");
        };
        assert!(
            error.message.contains("belongs to another Cluster"),
            "{error:?}"
        );
        foreign_server.abort();

        let mut old = Vec::new();
        for hex in HEXES {
            old.push(
                grant_server(hex, cluster(), |machine| {
                    machine.runtime.capabilities.clear()
                })
                .await,
            );
        }
        let Err(error) = rule_grant_session(
            &rule_naming(&ids(), false),
            &service,
            old.iter()
                .map(|(connection, ..)| connection.clone())
                .collect(),
            None,
        )
        .await
        else {
            panic!("no Server can take the grant");
        };
        assert!(error.message.contains("need a newer Ployz"), "{error:?}");
        for (.., server) in servers.into_iter().chain(old) {
            server.abort();
        }
    }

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

    /// The statuses a Server's early check writes (`verified` in ployzd's machine API),
    /// read the way a session reads them.
    #[test]
    fn a_servers_refusal_of_the_built_image_fails_the_build_and_github_failing_does_not() {
        use ployz_core::rpc::Evidence as _;
        let read = |status: tonic::Status| {
            refused_the_build(&crate::connect::TransportError::from(status).to_rpc_error())
        };
        let why = std::io::Error::other("the build's commit does not match the rule");
        assert!(read(ployz_core::rpc::hinted_status(
            tonic::Code::PermissionDenied,
            &why,
            ployz_core::rpc::Gate::new(ployz_core::DEPLOY_RULE_CAPABILITY).to_details(),
        )));
        assert!(!read(ployz_core::rpc::caused_status(
            tonic::Code::Unavailable,
            &why
        )));
        assert!(!read(ployz_core::rpc::hinted_status(
            tonic::Code::PermissionDenied,
            &why,
            ployz_core::rpc::Gate::new(ployz_core::BUILD_CAPABILITY).to_details(),
        )));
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
            HeadReader::Anonymous,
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
            .github_close_cohort(
                &claims,
                ployz_store::testing::shop::H1,
                true,
                &[(ployz_store::testing::shop::org(), true)].into(),
            )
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
