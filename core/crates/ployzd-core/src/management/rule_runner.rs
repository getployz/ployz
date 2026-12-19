//! [`RULE_RUNNER_ALPN`]: a GitHub Actions runner's requests under a rule this Cluster
//! holds, with no Cloud in between. Each bidirectional stream carries one JSON request,
//! and the Server answers once on it.
//!
//! The connection proves no key, so nothing here trusts the caller. Every request
//! carries a GitHub token that `local_machine::rule_runner` checks before this Server
//! asks GitHub anything else, and only a rule a person signed admits what it asks.

use std::{sync::Arc, time::Duration};

use iroh::endpoint::{Connection, RecvStream, SendStream, VarInt};
use ployz_core::{
    ContainerKind, MintBuildGrantRequest, RULE_RUNNER_HOOK_RAN, RULE_RUNNER_NO_RULE,
    RULE_RUNNER_REQUEST_BYTES, RpcError, RpcErrorCode, RuleRunnerReply, RuleRunnerRequest,
    authority::{AuthorityRefusal, MismatchField, Timestamp},
};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

use super::{BuildGrants, build_grant::Minter};
use crate::{
    docker::ImageIngest,
    machine::{
        LocalMachine, LocalMachineError as Error,
        local_machine::{
            rule_deploy::RuleDeployRefusal,
            rule_grant::{Github, GithubOnline},
            rule_runner::RuleRunnerRefusal,
        },
    },
};

/// Runner connections served at once. Each may wait on GitHub.
pub(super) const MAX_RUNNERS: usize = 16;
/// Requests one runner connection has in flight at once.
const MAX_STREAMS: usize = 4;
/// How long a runner's connection may sit with no request before its slot is freed.
const IDLE: Duration = Duration::from_secs(15);
/// How long a runner may take to send a whole request, or to take its reply.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a refused caller's reply may take to be taken before its connection closes.
const UNVOUCHED_WAIT: Duration = Duration::from_secs(1);
/// The longest one runner connection is served, so no client keeps a slot for good.
const LIFETIME: Duration = Duration::from_secs(30 * 60);
/// Close code for a runner turned away while [`MAX_RUNNERS`] are served.
pub const RULE_RUNNER_BUSY: VarInt = VarInt::from_u32(0x60);
/// Close code once a request is refused for its token or its bytes, so a caller GitHub
/// never vouched for keeps no slot.
pub const RULE_RUNNER_REFUSED: VarInt = VarInt::from_u32(0x61);

/// What a runner's grant mints into: the live grants, and this Server's image ingest.
#[derive(Default)]
pub struct Builds {
    pub(super) grants: Arc<BuildGrants>,
    ingest: Option<Arc<ImageIngest>>,
}

impl Builds {
    #[must_use]
    pub fn new(grants: Arc<BuildGrants>, ingest: Arc<ImageIngest>) -> Self {
        Self {
            grants,
            ingest: Some(ingest),
        }
    }
}

/// Grants alone: a rule runner's grant is refused, since no ingest takes its push.
impl From<Arc<BuildGrants>> for Builds {
    fn from(grants: Arc<BuildGrants>) -> Self {
        Self {
            grants,
            ingest: None,
        }
    }
}

pub(super) fn runners() -> Arc<Semaphore> {
    Arc::new(Semaphore::new(MAX_RUNNERS))
}

pub(super) async fn serve(
    connection: Connection,
    runners: Arc<Semaphore>,
    local: LocalMachine,
    builds: Arc<Builds>,
    shutdown: CancellationToken,
) {
    let Ok(_runner) = runners.try_acquire_owned() else {
        connection.close(RULE_RUNNER_BUSY, b"too many rule runners");
        return;
    };
    let streams = Arc::new(Semaphore::new(MAX_STREAMS));
    let ends = tokio::time::Instant::now() + LIFETIME;
    let mut served = tokio::task::JoinSet::new();
    loop {
        let (mut send, recv) = tokio::select! {
            () = shutdown.cancelled() => break,
            () = tokio::time::sleep_until(ends) => break,
            _ = served.join_next(), if !served.is_empty() => continue,
            accepted = tokio::time::timeout(IDLE, connection.accept_bi()) => match accepted {
                Ok(Ok(stream)) => stream,
                Ok(Err(_)) => break,
                Err(_) if served.is_empty() => break,
                Err(_) => continue,
            },
        };
        let permit = tokio::select! {
            () = shutdown.cancelled() => break,
            permit = tokio::time::timeout(REQUEST_TIMEOUT, Arc::clone(&streams).acquire_owned()) => permit,
        };
        let Ok(Ok(permit)) = permit else {
            let _ = send.reset(VarInt::from_u32(0));
            continue;
        };
        let (local, builds, connection) = (local.clone(), Arc::clone(&builds), connection.clone());
        served.spawn(async move {
            if answer(send, recv, &local, &builds).await == Answered::Unvouched {
                connection.close(RULE_RUNNER_REFUSED, b"refused");
            }
            drop(permit);
        });
    }
    served.abort_all();
    while served.join_next().await.is_some() {}
}

#[derive(Debug, Eq, PartialEq)]
enum Answered {
    Served,
    /// Refused for its bytes or its token: nothing shows GitHub vouched for the caller.
    Unvouched,
}

async fn answer(
    mut send: SendStream,
    mut recv: RecvStream,
    local: &LocalMachine,
    builds: &Builds,
) -> Answered {
    let unvouched = |code, message: &str| (refusal(code, message), Answered::Unvouched);
    let (reply, answered) =
        match tokio::time::timeout(REQUEST_TIMEOUT, recv.read_to_end(RULE_RUNNER_REQUEST_BYTES))
            .await
        {
            Err(_) => unvouched(
                RpcErrorCode::Unavailable,
                "The request took too long to arrive.",
            ),
            Ok(Err(_)) => unvouched(
                RpcErrorCode::InvalidArgument,
                "The request is unreadable or too large.",
            ),
            Ok(Ok(bytes)) => match serde_json::from_slice::<RuleRunnerRequest>(&bytes) {
                Err(error) => unvouched(RpcErrorCode::InvalidArgument, &error.to_string()),
                Ok(request) => match GithubOnline::shared() {
                    Some(github) => {
                        let reply = handle(request, local, builds, github, Timestamp::now()).await;
                        let answered = match &reply {
                            RuleRunnerReply::Refused(error)
                                if error.code == RpcErrorCode::Unauthenticated =>
                            {
                                Answered::Unvouched
                            }
                            RuleRunnerReply::Refused(_)
                            | RuleRunnerReply::CheckedIn(_)
                            | RuleRunnerReply::Granted(_)
                            | RuleRunnerReply::LeaseAcquired(_)
                            | RuleRunnerReply::LeaseRenewed(_)
                            | RuleRunnerReply::LeaseReleased(_)
                            | RuleRunnerReply::Copies(_)
                            | RuleRunnerReply::Ensured(_) => Answered::Served,
                        };
                        (reply, answered)
                    }
                    None => (
                        refusal(
                            RpcErrorCode::Unavailable,
                            "This Server can't reach GitHub to check a rule build.",
                        ),
                        Answered::Served,
                    ),
                },
            },
        };
    let Ok(bytes) = serde_json::to_vec(&reply) else {
        return answered;
    };
    // A runner that never takes its reply frees the stream once the wait is up, and a caller
    // GitHub never vouched for gets only a moment before its connection closes.
    let wait = match answered {
        Answered::Served => REQUEST_TIMEOUT,
        Answered::Unvouched => UNVOUCHED_WAIT,
    };
    let _ = tokio::time::timeout(wait, async {
        if send.write_all(&bytes).await.is_ok() && send.finish().is_ok() {
            let _ = send.stopped().await;
        }
    })
    .await;
    answered
}

pub(crate) async fn handle(
    request: RuleRunnerRequest,
    local: &LocalMachine,
    builds: &Builds,
    github: &impl Github,
    now: Timestamp,
) -> RuleRunnerReply {
    let answered = match request {
        RuleRunnerRequest::CheckIn(check_in) => local
            .rule_check_in(&check_in, github, now)
            .await
            .map(RuleRunnerReply::CheckedIn),
        RuleRunnerRequest::Grant(grant) => return mint(&grant, local, builds, github, now).await,
        RuleRunnerRequest::Lease(lease) => local.rule_runner_lease(*lease, github, now).await,
        RuleRunnerRequest::Copies(copies) => local
            .rule_runner_copies(&copies, github, now)
            .await
            .map(RuleRunnerReply::Copies),
        RuleRunnerRequest::Retire(retire) => local
            .rule_runner_retire(&retire, github, now)
            .await
            .map(|ensured| RuleRunnerReply::Ensured(Box::new(ensured))),
        RuleRunnerRequest::Deploy(deploy) => local
            .rule_runner_deploy(*deploy, ContainerKind::ServiceContainer, github, now)
            .await
            .map(|ensured| RuleRunnerReply::Ensured(Box::new(ensured))),
        RuleRunnerRequest::RunHook(hook) => local
            .rule_runner_deploy(*hook, ContainerKind::PreDeployHook, github, now)
            .await
            .map(|ensured| RuleRunnerReply::Ensured(Box::new(ensured))),
    };
    answered.unwrap_or_else(|error| RuleRunnerReply::Refused(refused(&error)))
}

async fn mint(
    request: &ployz_core::RuleRunnerGrant,
    local: &LocalMachine,
    builds: &Builds,
    github: &impl Github,
    now: Timestamp,
) -> RuleRunnerReply {
    let Some(ingest) = &builds.ingest else {
        return refusal(
            RpcErrorCode::Unavailable,
            "This Server takes no image pushes.",
        );
    };
    if let Err(error) = local.refuse_departing() {
        return RuleRunnerReply::Refused(refused(&error));
    }
    let (admitted, grant) = match local.rule_runner_grant(request, github, now).await {
        Ok(admitted) => admitted,
        Err(error) => return RuleRunnerReply::Refused(refused(&error)),
    };
    let mint = MintBuildGrantRequest {
        repository: request.repository.clone(),
        holder: Some(request.holder),
        sealed: request.sealed.clone(),
        rule: Some(grant),
    };
    match super::build_grant::mint(
        &builds.grants,
        local,
        Arc::clone(ingest),
        mint,
        Minter::Rule(admitted),
    )
    .await
    {
        Ok(Ok(minted)) => RuleRunnerReply::Granted(minted),
        Ok(Err(refusal)) => RuleRunnerReply::Refused(refusal),
        Err(error) => RuleRunnerReply::Refused(refused(&error)),
    }
}

fn refusal(code: RpcErrorCode, message: &str) -> RuleRunnerReply {
    RuleRunnerReply::Refused(RpcError::new(code, message))
}

fn refused(error: &Error) -> RpcError {
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "only a refusal or an absence is the runner's to act on"
    )]
    let code = match error {
        Error::RuleGrantRefused(_)
        | Error::RuleProofRefused(_)
        | Error::RuleDeployRefused(_)
        | Error::RuleRunnerRefused(_)
        | Error::DeployRefused(_) => RpcErrorCode::Unauthenticated,
        Error::RuleHeadUnread(_) | Error::NotParticipating | Error::DockerUnavailable => {
            RpcErrorCode::Unavailable
        }
        Error::DeployLeaseLost | Error::DeployLeaseHeld => RpcErrorCode::Conflict,
        _ => {
            // The caller proved no key, so it learns nothing of this Server's insides.
            tracing::warn!(error = %ployz_core::error_chain::row(error), "a rule runner's request failed");
            return RpcError::new(
                RpcErrorCode::Internal,
                "This Server couldn't answer the request. Its log says why.",
            );
        }
    };
    // GitHub's own error, such as the request it failed on, stays in this Server's log.
    let message = if let Error::RuleHeadUnread(head) = error {
        tracing::warn!(error = %ployz_core::error_chain::row(error), "a rule runner's branch head was not read");
        format!("{error}: {head}.")
    } else {
        ployz_core::error_chain::row(error)
    };
    let refusal = RpcError::new(code, message);
    let reason = if matches!(error, Error::RuleRunnerRefused(RuleRunnerRefusal::NoRule)) {
        RULE_RUNNER_NO_RULE
    } else if matches!(
        error,
        Error::RuleDeployRefused(RuleDeployRefusal::Rule(AuthorityRefusal::Mismatch {
            field: MismatchField::HookRun,
        }))
    ) {
        RULE_RUNNER_HOOK_RAN
    } else {
        return refusal;
    };
    refusal.with_details(serde_json::json!({ "reason": reason }))
}
