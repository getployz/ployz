use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use ployz_build::{
    Progress, Stage,
    checkout::Submission,
    preparation::{PreparationInput, prepare},
    remote::{self, Event, Input, Outcome, SourceAuthority, SourceBuild},
};
use ployz_core::{
    OpaquePayload, ResolvedUpdateConfig, ServiceId, UpdateOrder,
    authority::{
        BuildPolicy, PolicyDigest, SealedDigest, Timestamp,
        rule::{PolicyCache, template},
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

const UNSIGNED: &str =
    "The deployment Ployz Cloud sent doesn't build what you signed, so this server won't build it.";
const UNRULED: &str = "The deployment Ployz Cloud sent doesn't build what your automatic deploy rule approves, so this server won't build it.";

pub(crate) fn start(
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
        SourceAuthority::Rule {
            rule: signed,
            commit: pinned,
        } => {
            let rule = local
                .check_rule_build(signed, &namespace, &service, Timestamp::now())
                .await
                .map_err(|error| format!("{UNRULED} {}", error_chain::inline(&error)))?;
            let source = rule
                .github()
                .map_err(|refusal| format!("{UNRULED} {refusal}"))?;
            let head = github
                .branch_head(source.repository_id, &source.branch, reader.as_ref())
                .await
                .map_err(|error| error_chain::inline(&error))?;
            if head != *pinned {
                return Err(format!(
                    "{} moved to {head} after this deployment pinned {pinned}, so this server won't build it. Deploy again.",
                    source.branch
                ));
            }
            github
                .owned_by(source.repository_id, source.owner_id, head, reader.as_ref())
                .await
                .map_err(|error| error_chain::inline(&error))?;
            let policy = rule.build_policy(&service).ok_or(UNRULED)?;
            if let Some(platform) = platforms
                .iter()
                .find(|platform| !policy.platforms.contains(*platform))
            {
                return Err(format!(
                    "Your servers need {platform}, which your automatic deploy rule doesn't build. Approve the rule again."
                ));
            }
            let platforms = policy.platforms.iter().cloned().collect();
            (source.repository_id, head, platforms, Some((rule, policy)))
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
    let prepared = prepare(PreparationInput {
        deployment,
        sources: BTreeMap::from([(service.clone(), checkout)]),
        source_commits: BTreeMap::from([(service.clone(), commit.to_string())]),
        ..PreparationInput::default()
    })
    .map_err(|error| error.message)?;
    let input = prepared
        .input_of(&service)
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
                .scope_to_namespace(&namespace)
                .map_err(|_| UNSIGNED.to_owned())?;
            let update = ResolvedUpdateConfig {
                order: signed.update.order.unwrap_or(UpdateOrder::StartFirst),
                monitor_millis: signed.update.monitor_millis,
            };
            let resolved = signed
                .to_resolved(
                    ServiceId::parse("0".repeat(32)).expect("a valid ID"),
                    update,
                )
                .map_err(|_| UNSIGNED.to_owned())?;
            local
                .source_versions_admit(&namespace, &resolved, &versions)
                .await
                .map_err(|error| error_chain::inline(&error))?
                .map_err(|refusal| format!("{UNSIGNED} {refusal}"))?;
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
            }))
        }
        (SourceAuthority::Rule { rule: signed, .. }, Some((rule, policy))) => {
            let derived = BuildPolicy::derive(
                input.root_dir,
                input.settings,
                input.service,
                policy.platforms.clone(),
                policy.cache,
            );
            let approved = rule.service(&service).map(|approved| approved.template);
            if derived != policy || template(input.service, &namespace).ok() != approved {
                return Err(UNRULED.into());
            }
            Caller::Rule(Box::new(super::CheckedRuleBuild {
                namespace: namespace.clone(),
                policy: PolicyDigest::of(&policy).map_err(|_| UNRULED.to_owned())?,
                rule: *signed,
                service: service.clone(),
                commit,
            }))
        }
        (SourceAuthority::Rule { .. }, None) => return Err(UNRULED.into()),
    };
    let mut build = prepared
        .capture(None)
        .map_err(|_| "This server couldn't capture the commit's build.".to_owned())?
        .build;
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
