//! A Build of a source a person signed. An Operator names the source and the deployment;
//! this Server reads the commit from GitHub itself, captures it, checks the capture against
//! the signed versions, and builds it. What it answers binds the image to the source, so a
//! version of the source admits the image on any Server of the Cluster.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use ployz_build::{
    Progress, Stage,
    checkout::Submission,
    preparation::{PreparationInput, prepare},
    remote::{self, Event, Input, Outcome, SourceBuild},
};
use ployz_core::{
    OpaquePayload, ResolvedUpdateConfig, ServiceId, UpdateOrder,
    authority::{BuildPolicy, PolicyDigest, rule::PolicyCache},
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

/// What a Server refuses to build in place of what a person signed.
const UNSIGNED: &str =
    "The deployment Ployz Cloud sent doesn't build what you signed, so this server won't build it.";

/// Run one source Build for an Operator's `requests`.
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
        // Reading the commit can outlast an admission wait, so the client hears it queued.
        if let Ok(queued) = remote::encode(&Event::Progress(Progress::Stage(Stage::Queued)))
            && events.send(Ok(queued)).await.is_err()
        {
            return;
        }
        let source = request.source.clone();
        let (submission, checkout) = match captured(&local, request).await {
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
            Caller::Source(source),
        );
        while let Some(event) = built.next().await {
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

/// The signed source's commit, read from GitHub, captured as `request`'s deployment builds
/// its Service, once the capture is what the versions sign; and the directory holding it.
async fn captured(
    local: &LocalMachine,
    request: SourceBuild,
) -> Result<(Submission, tempfile::TempDir), String> {
    let SourceBuild {
        namespace,
        service,
        source,
        versions,
        deployment,
        platforms,
        reader,
    } = request;
    let github = GithubOnline::shared()
        .ok_or("This server can't reach GitHub to read the signed commit.")?
        .api();
    let reader = reader.map(|token| GithubToken::new(token.as_str().into()));
    github
        .reachable(
            source.repository_id,
            &source.git_ref,
            source.commit,
            reader.as_ref(),
        )
        .await
        .map_err(|error| error_chain::inline(&error))?;
    let directory = tempfile::tempdir().map_err(|error| error_chain::inline(&error))?;
    let mut tarball = tempfile::tempfile().map_err(|error| error_chain::inline(&error))?;
    github
        .tarball(
            source.repository_id,
            source.commit,
            reader.as_ref(),
            &mut tarball,
        )
        .await
        .map_err(|error| error_chain::inline(&error))?;
    let into = directory.path().to_owned();
    let checkout = tokio::task::spawn_blocking(move || unpack(tarball, &into))
        .await
        .map_err(|_| "unpacking the commit's files stopped".to_owned())??;
    let prepared = prepare(PreparationInput {
        deployment,
        sources: BTreeMap::from([(service.clone(), checkout)]),
        source_commits: BTreeMap::from([(service.clone(), source.commit.to_string())]),
        ..PreparationInput::default()
    })
    .map_err(|error| error.message)?;
    let input = prepared
        .input_of(&service)
        .ok_or("The deployment doesn't build this service from Git.")?;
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
    Ok((submission, directory))
}

/// Unpack GitHub's tarball into `into`, and answer the one directory it holds: the
/// commit's tree. Unpacking keeps every entry inside `into`.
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
