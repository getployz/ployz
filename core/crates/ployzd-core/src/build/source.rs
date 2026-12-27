use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use ployz_build::{
    Progress, Stage,
    checkout::{CapturedBuild, Submission},
    preparation::{PreparationInput, capture_service, prepare, rule_settings},
    remote::{self, Event, Input, Outcome, RuleBuildTerms, SourceAuthority, SourceBuild},
};
use ployz_core::{
    Namespace, OpaquePayload, ResolvedUpdateConfig, ServiceId, ServiceName, UpdateOrder,
    authority::{
        AutoDeployRule, BuildPolicy, CommitAuthority, CommitSha, PolicyDigest, SealedDigest,
        Timestamp,
        rule::{PolicyCache, preview_template, template},
    },
    error_chain,
};
use tokio::sync::{mpsc, oneshot};
use tokio_stream::{Stream, StreamExt as _, wrappers::ReceiverStream};
use tonic::Status;

use super::{Caller, Runner, failed};
use crate::github::head::GithubToken;
use crate::logs::RpcStream;
use crate::machine::LocalMachine;
use crate::machine::local_machine::rule_grant::GithubOnline;
use crate::sealed_env::SealingKeyStore;

pub(super) const UNSIGNED: &str =
    "The deployment Ployz Cloud sent doesn't build what you signed, so this server won't build it.";
const UNRULED: &str = "The deployment Ployz Cloud sent doesn't build what your automatic deploy rule approves, so this server won't build it.";
const UNHELD: &str = "This server doesn't hold the automatic deploy rule's spec for this service, so it won't build it.";

pub fn start(
    local: LocalMachine,
    mut requests: impl Stream<Item = Result<OpaquePayload, Status>> + Send + Unpin + 'static,
    runner: Arc<Runner>,
    sealing: SealingKeyStore,
) -> RpcStream {
    let (events, receiver) = mpsc::channel(8);
    tokio::spawn(async move {
        let request = match tokio::time::timeout(Duration::from_secs(10), requests.next()).await {
            Ok(Some(Ok(payload))) => match remote::decode(&payload) {
                Ok(Input::Source(request)) => *request,
                _ => return finish(&events, "expected a source Build frame").await,
            },
            _ => return finish(&events, "Build request ended before admission").await,
        };
        if let Ok(queued) = remote::encode(&Event::Progress(Progress::Stage(Stage::Queued)))
            && events.send(Ok(queued)).await.is_err()
        {
            return;
        }
        let (submission, checkout, caller) = match captured(&local, request).await {
            Ok(captured) => captured,
            Err(message) => return finish(&events, &message).await,
        };
        let (frames, uploaded) = mpsc::channel(2);
        let (admitted, upload) = oneshot::channel();
        let Ok(start) = remote::encode(&Input::Start(submission.definition().clone())) else {
            return finish(&events, "the source Build's definition is too large").await;
        };
        let _ = frames.send(Ok(start)).await;
        tokio::task::spawn_blocking(move || {
            let _checkout = checkout;
            if upload.blocking_recv().is_err() {
                return;
            }
            let _ = submission.upload(|input| {
                let frame = remote::encode(&input)?;
                frames
                    .blocking_send(Ok(frame))
                    .map_err(|_| "the source Build ended".into())
            });
        });
        let mut admitted = Some(admitted);
        let mut built = super::start(
            local,
            ReceiverStream::new(uploaded).chain(requests),
            runner,
            sealing,
            caller,
        );
        loop {
            let event = tokio::select! {
                event = built.next() => match event {
                    Some(event) => event,
                    None => return,
                },
                () = events.closed() => return,
            };
            if let Ok(payload) = &event {
                match remote::decode(payload) {
                    Ok(Event::Admitted { .. }) => {
                        if let Some(admitted) = admitted.take() {
                            let _ = admitted.send(());
                        }
                    }
                    Ok(Event::Progress(Progress::Stage(Stage::Queued))) => continue,
                    _ => {}
                }
            }
            if events.send(event).await.is_err() {
                return;
            }
        }
    });
    ReceiverStream::new(receiver)
}

async fn finish(events: &mpsc::Sender<Result<OpaquePayload, Status>>, message: &str) {
    let outcome: Outcome = failed(Stage::Preparation, message);
    if let Ok(payload) = remote::encode(&Event::Finished(outcome)) {
        let _ = events.send(Ok(payload)).await;
    }
}

async fn captured(
    local: &LocalMachine,
    request: SourceBuild,
) -> Result<(Submission, tempfile::TempDir, Caller), String> {
    let SourceBuild {
        namespace,
        service,
        authority,
        deployment,
        platforms,
        reader,
    } = request;
    let github = GithubOnline::shared()
        .ok_or("This server can't reach GitHub to read the commit.")?
        .api();
    let reader = reader.map(|token| GithubToken::new(token.as_str().into()));
    let (repository_id, commit, platforms, ruled) = match &authority {
        SourceAuthority::Signed { source, .. } => {
            github
                .reachable(
                    (source.repository_id, &source.repository),
                    &source.git_ref,
                    source.commit,
                    reader.as_ref(),
                )
                .await
                .map_err(|error| error_chain::inline(&error))?;
            (source.repository_id, source.commit, platforms, None)
        }
        ruled @ (SourceAuthority::Rule { .. } | SourceAuthority::Preview { .. }) => {
            let RuleBuildTerms {
                rule: signed,
                pinned,
                preview_branch,
                authority: commit_authority,
            } = ruled.ruled().ok_or(UNRULED)?;
            let rule = local
                .check_rule_build(
                    (signed, &commit_authority),
                    &namespace,
                    (&service, pinned),
                    Timestamp::now(),
                )
                .await
                .map_err(|error| format!("{UNRULED} {}", error_chain::inline(&error)))?;
            if rule.preview.is_some() != preview_branch.is_some() {
                return Err(UNRULED.into());
            }
            let source = rule
                .github()
                .map_err(|refusal| format!("{UNRULED} {refusal}"))?;
            if matches!(commit_authority, CommitAuthority::Head) {
                let branch = preview_branch.unwrap_or(&source.branch);
                let head = github
                    .branch_head(source.repository_id, branch, reader.as_ref())
                    .await
                    .map_err(|error| error_chain::inline(&error))?;
                local
                    .saw_head(&rule, head)
                    .await
                    .map_err(|error| error_chain::inline(&error))?;
                let head = head.commit;
                if head != pinned {
                    return Err(format!(
                        "{branch} moved to {head} after this deployment pinned {pinned}, so this server won't build it. Deploy again."
                    ));
                }
            }
            github
                .is_signed(
                    (source.repository_id, &source.repository),
                    source.owner_id,
                    pinned,
                    reader.as_ref(),
                )
                .await
                .map_err(|error| error_chain::inline(&error))?;
            let policy = rule
                .build_policy(&service, &commit_authority)
                .ok_or(UNRULED)?;
            if let Some(platform) = platforms
                .iter()
                .find(|platform| !policy.platforms.contains(*platform))
            {
                return Err(format!(
                    "Your servers need {platform}, which your automatic deploy rule doesn't build. Approve the rule again."
                ));
            }
            let platforms = policy.platforms.iter().cloned().collect();
            (
                source.repository_id,
                pinned,
                platforms,
                Some((rule, policy, commit_authority)),
            )
        }
    };
    let directory = tempfile::tempdir().map_err(|error| error_chain::inline(&error))?;
    let mut tarball = tempfile::tempfile().map_err(|error| error_chain::inline(&error))?;
    github
        .tarball(repository_id, commit, reader.as_ref(), &mut tarball)
        .await
        .map_err(|error| error_chain::inline(&error))?;
    let into = directory.path().to_owned();
    let checkout = tokio::task::spawn_blocking(move || unpack(tarball, &into))
        .await
        .map_err(|_| "unpacking the commit's files stopped".to_owned())??;
    let (mut build, caller) = if deployment.is_null() {
        held_rule_build(
            local,
            (&namespace, &service, commit),
            &checkout,
            authority,
            ruled,
        )?
    } else {
        deployment_build(
            (deployment, &namespace, &service, commit),
            checkout,
            authority,
            ruled,
        )?
    };
    build.retain_targets(|target| target.name() == &service);
    build.pin_local(platforms, None);
    let target = build
        .into_targets()
        .into_iter()
        .next()
        .ok_or("The deployment doesn't build this service from Git.")?;
    let submission = target.submission();
    submission
        .check()
        .map_err(|error| error_chain::inline(&error))?;
    Ok((submission, directory, caller))
}

type Ruled = Option<(AutoDeployRule, BuildPolicy, CommitAuthority)>;

/// Build `service` from the spec the Server holds for it under the rule, with no
/// deployment to lower. The rule's template digest binds the spec, so it is the spec a
/// person signed whoever holds it.
fn held_rule_build(
    local: &LocalMachine,
    (namespace, service, commit): (&Namespace, &ServiceName, CommitSha),
    checkout: &std::path::Path,
    authority: SourceAuthority,
    ruled: Ruled,
) -> Result<(CapturedBuild, Caller), String> {
    let (SourceAuthority::Rule { rule: signed, .. }, Some((rule, policy, authority))) =
        (authority, ruled)
    else {
        return Err(UNRULED.into());
    };
    let spec = local
        .record()
        .held_rule(rule.rule)
        .ok()
        .flatten()
        .and_then(|held| held.templates.get(service).cloned())
        .ok_or(UNHELD)?;
    let approved = rule.service(service).map(|approved| approved.template);
    if template(&spec, namespace).ok() != approved {
        return Err(UNRULED.into());
    }
    let source = rule
        .github()
        .map_err(|refusal| format!("{UNRULED} {refusal}"))?;
    if actions_builds(checkout, &source.workflow) {
        return Err(format!(
            "This commit holds {}, the workflow your automatic deploy rule builds with on GitHub Actions, so this server won't build it.",
            source.workflow
        ));
    }
    let settings = rule_settings(&policy, &spec).ok_or(UNRULED)?;
    let build = capture_service(checkout, (&policy.context, &settings), &spec, None)
        .map_err(|error| error.message)?;
    let caller = Caller::Rule(Box::new(super::CheckedRuleBuild {
        namespace: namespace.clone(),
        policy: PolicyDigest::of(&policy).map_err(|_| UNRULED.to_owned())?,
        rule: *signed,
        service: service.clone(),
        commit,
        authority,
    }));
    Ok((build, caller))
}

/// Whether the commit at `checkout` holds `workflow`, the file a rule names as the one that
/// builds it: the rule's builder on GitHub Actions then builds that commit, never a Server.
fn actions_builds(checkout: &std::path::Path, workflow: &str) -> bool {
    let workflow = std::path::Path::new(workflow);
    workflow
        .components()
        .all(|part| matches!(part, std::path::Component::Normal(_)))
        && checkout.join(workflow).symlink_metadata().is_ok()
}

/// Build `service` from the frozen `deployment` the caller lowered, checking it against
/// what the signed source or the rule approves.
fn deployment_build(
    (deployment, namespace, service, commit): (
        serde_json::Value,
        &Namespace,
        &ServiceName,
        CommitSha,
    ),
    checkout: std::path::PathBuf,
    authority: SourceAuthority,
    ruled: Ruled,
) -> Result<(CapturedBuild, Caller), String> {
    let prepared = prepare(PreparationInput {
        deployment,
        sources: BTreeMap::from([(service.clone(), checkout)]),
        source_commits: BTreeMap::from([(service.clone(), commit.to_string())]),
        ..PreparationInput::default()
    })
    .map_err(|error| error.message)?;
    let input = prepared
        .input_of(service)
        .ok_or("The deployment doesn't build this service from Git.")?;
    let caller = match (authority, ruled) {
        (SourceAuthority::Signed { source, versions }, _) => {
            let policy = BuildPolicy::derive(
                input.root_dir,
                input.settings,
                input.service,
                BTreeSet::new(),
                PolicyCache::Off,
            );
            if PolicyDigest::of(&policy).ok() != Some(source.policy) {
                return Err(UNSIGNED.into());
            }
            let mut signed = input.service.clone();
            signed.container.image = source.image().map_err(|_| UNSIGNED.to_owned())?;
            signed.mount_graph = signed
                .mount_graph
                .scope_to_namespace(namespace)
                .map_err(|_| UNSIGNED.to_owned())?;
            let update = ResolvedUpdateConfig {
                order: signed.update.order.unwrap_or(UpdateOrder::StartFirst),
                monitor_millis: signed.update.monitor_millis,
                snapshot_before_start: signed.update.snapshot_before_start.clone(),
            };
            let resolved = signed
                .to_resolved(
                    ServiceId::parse("0".repeat(32)).expect("a valid ID"),
                    update,
                )
                .map_err(|_| UNSIGNED.to_owned())?;
            let sealed = ployz_core::SealedRecord::of(input.service)
                .map_err(|error| error_chain::inline(&error))?
                .as_ref()
                .map(SealedDigest::of)
                .transpose()
                .map_err(|_| UNSIGNED.to_owned())?;
            Caller::Source(Box::new(super::SourceCaller {
                source,
                namespace: namespace.clone(),
                sealed,
                resolved,
                versions,
            }))
        }
        (
            SourceAuthority::Rule { rule: signed, .. }
            | SourceAuthority::Preview { rule: signed, .. },
            Some((rule, policy, authority)),
        ) => {
            let derived = match rule.preview {
                Some(_) => BuildPolicy::derive_preview(
                    input.root_dir,
                    input.settings,
                    input.service,
                    policy.platforms.clone(),
                    policy.cache,
                    namespace,
                )
                .ok(),
                None => Some(BuildPolicy::derive(
                    input.root_dir,
                    input.settings,
                    input.service,
                    policy.platforms.clone(),
                    policy.cache,
                )),
            };
            let approved = rule.service(service).map(|approved| approved.template);
            let template = match rule.preview {
                Some(_) => preview_template(input.service, namespace, false),
                None => template(input.service, namespace),
            };
            if derived.as_ref() != Some(&policy) || template.ok() != approved {
                return Err(UNRULED.into());
            }
            Caller::Rule(Box::new(super::CheckedRuleBuild {
                namespace: namespace.clone(),
                policy: PolicyDigest::of(&policy).map_err(|_| UNRULED.to_owned())?,
                rule: *signed,
                service: service.clone(),
                commit,
                authority,
            }))
        }
        (SourceAuthority::Rule { .. } | SourceAuthority::Preview { .. }, None) => {
            return Err(UNRULED.into());
        }
    };
    let build = prepared
        .capture(None)
        .map_err(|_| "This server couldn't capture the commit's build.".to_owned())?
        .build;
    Ok((build, caller))
}

fn unpack(tarball: std::fs::File, into: &std::path::Path) -> Result<std::path::PathBuf, String> {
    use std::io::Seek as _;
    let mut tarball = tarball;
    tarball
        .rewind()
        .map_err(|error| error_chain::inline(&error))?;
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(tarball));
    archive.set_preserve_permissions(false);
    archive.set_overwrite(false);
    archive
        .unpack(into)
        .map_err(|_| "The commit's files couldn't be unpacked.".to_owned())?;
    let mut roots = std::fs::read_dir(into)
        .map_err(|error| error_chain::inline(&error))?
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()));
    match (roots.next(), roots.next()) {
        (Some(root), None) => Ok(root.path()),
        _ => Err("GitHub's tarball isn't one commit's tree.".into()),
    }
}

#[cfg(test)]
#[path = "source_tests.rs"]
mod tests;
