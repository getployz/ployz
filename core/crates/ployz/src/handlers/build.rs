//! `ployz build`: check out one Git Service's commit, refuse unless its build inputs
//! match the expected fingerprint, build it with local Buildx, and push it into one
//! Machine with a Build Grant. It knows nothing of the CI system running it; it uses
//! the GitHub Actions cache when that runtime's environment is exported to it.

use std::{collections::BTreeMap, path::Path, process::Command, sync::Arc};

mod rule;

use clap::{ArgMatches, ValueHint};
use tokio_util::sync::CancellationToken;

use crate::cli::value;
use crate::env;
use ployz_core::{
    BuildGrant, OpenedSealed, RETAINED_DIGEST_TAG_PREFIX, RpcErrorCode, SealedRecord, ServiceName,
    config::{ServiceSource, parse_service_config},
};
use serde_json::{Value, json};

use super::{Error, leaf_matches, required, runtime};
use crate::{
    build::{CapturedBuild, LocalImage},
    connect::{ManagementRelay, open_grant_registry},
    failure::Failure,
    sdk::{
        PreparationInput, expected_fingerprints,
        preparation::{capture_opened, frozen_intent, prepare},
    },
};

/// Why `ployz build` refused or failed after its arguments were accepted.
#[derive(Debug, thiserror::Error)]
enum BuildCommandError {
    #[error(
        "the checkout's build inputs do not match the expected fingerprint; refusing to build. \
         The fingerprint covers this ployz version ({version}), so install the version that computed it"
    )]
    FingerprintMismatch { version: &'static str },
    #[error("the checkout is not at {0}")]
    NotAtCommit(String),
    #[error("the checkout has changes outside its commit; refusing to build")]
    UncleanCheckout,
    #[error("git {command} failed: {stderr}")]
    Git { command: String, stderr: String },
    #[error("docker {command} failed: {stderr}")]
    Docker { command: String, stderr: String },
    #[error(transparent)]
    Build(#[from] crate::build::Error),
    #[error("the built image is not identified by a SHA-256 digest")]
    NotDigestIdentified,
    #[error("{0}")]
    GrantRefused(&'static str),
    #[error("{0}")]
    Sealed(String),
    #[error("the build was cancelled")]
    Cancelled,
    #[error("the run used its build budget before this build finished")]
    OutOfBudget,
    #[error("{0}")]
    Rule(&'static str),
    #[error("not every Service built: {0}")]
    Unbuilt(String),
    #[error("the local build state could not be cleared, so no Service builds here: {0}")]
    StateLeft(String),
    #[error("the image was pushed, but Ployz Cloud did not take its report: {0}")]
    Unreported(String),
}

impl From<BuildCommandError> for Failure {
    fn from(error: BuildCommandError) -> Self {
        Self::command(error)
    }
}

pub(super) fn build(root: &ArgMatches, out: crate::ui::Raw) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    if let Some(cloud) = matches.get_one::<String>("cloud") {
        return build_under_rule(matches, cloud, out);
    }
    let grant = BuildGrant::parse(required(matches, "grant")?)?;
    let expected = required(matches, "fingerprint")?;
    let commit = required(matches, "commit")?;
    let source = Path::new(
        matches
            .get_one::<String>("source")
            .expect("source has a default"),
    )
    .canonicalize()?;
    let deployment: Value =
        serde_json::from_slice(&std::fs::read(required(matches, "deployment")?)?)?;
    let service = git_service(&deployment)?;
    if !ployz_core::is_lower_hex(&commit, 40) {
        return Err(Error::usage("--commit must be a full lowercase Git SHA"));
    }
    check_out(&source, &commit)?;
    let fingerprint = expected_fingerprints(
        deployment.clone(),
        BTreeMap::from([(service.clone(), commit.clone())]),
    )?
    .remove(&service);
    if fingerprint.as_ref() != Some(&expected) {
        return Err(BuildCommandError::FingerprintMismatch {
            version: env!("CARGO_PKG_VERSION"),
        }
        .into());
    }
    let events = Arc::new(Events::to(matches.get_one::<String>("events"), false)?);
    // A CI runner's TERM must unwind the staged values and capture, not kill the process.
    let (cancellation, _sigterm) = crate::cancellation::interrupted_or_terminated()?;
    let runtime = runtime()?;
    let opened = runtime.block_on(until_cancelled(
        &cancellation,
        sealed(&grant, &deployment, &service, &events),
    ))?;
    let captured = capture_opened(
        PreparationInput {
            deployment,
            sources: BTreeMap::from([(service.clone(), source)]),
            source_commits: BTreeMap::from([(service, commit)]),
            ..PreparationInput::default()
        },
        opened,
    )?;
    let (pushed, build) = runtime.block_on(run(
        captured.build,
        &grant,
        events,
        async { Ok(()) },
        (&cancellation, &CancellationToken::new()),
    ))?;
    runtime.block_on(pushed.untag(&CancellationToken::new()));
    pushed.print(None, None)?;
    export_cache(&runtime, build, (&cancellation, &CancellationToken::new()));
    Ok(out.end())
}

/// A build under the automatic deploy rule Cloud relays, on the run GitHub started for
/// `commit`. See [`rule`].
fn build_under_rule(
    matches: &ArgMatches,
    cloud: &str,
    out: crate::ui::Raw,
) -> Result<crate::ui::Done, Error> {
    let commit = required(matches, "commit")?;
    let commit = ployz_core::authority::CommitSha::parse(&commit)
        .map_err(|_| Error::usage("--commit must be a full lowercase Git SHA"))?;
    let source = Path::new(
        matches
            .get_one::<String>("source")
            .expect("source has a default"),
    )
    .canonicalize()?;
    let cloud = rule::Cloud::new(cloud)?;
    let oidc = rule::Oidc::from_env()?;
    check_out(&source, &commit.to_string())?;
    let (cancellation, _sigterm) = crate::cancellation::interrupted_or_terminated()?;
    let runtime = runtime()?;
    let checked_in: rule::CheckIns = match runtime.block_on(until_cancelled(
        &cancellation,
        cloud.post(
            &oidc,
            "/api/builds/check-in",
            &json!({"commit": commit, "every": true}),
        ),
    )) {
        Err(error) if error.report().details.get("reason") == Some(&json!("no_build")) => {
            crate::ui::note("Ployz Cloud has nothing for this run to build.");
            return Ok(out.end());
        }
        checked_in => checked_in?,
    };
    let rule::Taken {
        builds,
        failed,
        budget,
    } = checked_in.taken(RUN_BUDGET);
    if builds.is_empty() && failed.is_empty() {
        return Err(Error::not_found("Ployz Cloud has no build for this run"));
    }
    let stop = until_budget(&runtime, &cancellation, std::time::Instant::now() + budget);
    let grace = after_grace(&runtime, &stop);
    let mut isolation = Isolation::default();
    let ended = each_until(&stop, &builds, |checked_in| {
        let events = Arc::new(Events::to(matches.get_one::<String>("events"), true)?);
        let report = |platforms: &[String], token: Option<&ployz_core::GithubToken>| {
            let body = FinalReport {
                from: 0,
                events: events.report_lines(),
                platforms,
                image_token: token.map(ployz_core::GithubToken::as_str),
                out_of_time: token.is_none() && stop.is_cancelled() && !cancellation.is_cancelled(),
            };
            runtime.block_on(until_cancelled(
                &grace.ended,
                cloud.post::<Value>(
                    &oidc,
                    &format!("/api/builds/{}/steps", checked_in.build),
                    &body,
                ),
            ))
        };
        let service = (builds.len() > 1).then_some(&checked_in.service);
        let built = isolation.around(&runtime, &grace, || {
            let (pushed, token, build) = built_under_rule(
                checked_in,
                commit,
                source.clone(),
                &oidc,
                &cloud,
                &events,
                &runtime,
                (&stop, &grace.ended),
            )?;
            let reported = report(&pushed.platforms, Some(&token));
            let printed = pushed.print(Some(&token), service);
            runtime.block_on(pushed.untag(&grace.ended));
            export_cache(&runtime, build, (&stop, &grace.ended));
            Ok(printed.and(
                reported
                    .map(drop)
                    .map_err(|error| BuildCommandError::Unreported(error.to_string()).into()),
            ))
        });
        match built {
            Ok(done) => done,
            Err(error) => {
                let error = if stop.is_cancelled() && !cancellation.is_cancelled() {
                    events.push_line(OUT_OF_BUDGET);
                    BuildCommandError::OutOfBudget.into()
                } else {
                    error
                };
                if let Err(unreported) = report(&[], None) {
                    crate::ui::warn_cause(
                        "Ployz Cloud did not take the build's report",
                        &unreported,
                    );
                }
                Err(error)
            }
        }
    });
    let services: Vec<&ServiceName> = builds.iter().map(|build| &build.service).collect();
    let stopped = if cancellation.is_cancelled() {
        "the build was cancelled"
    } else {
        "the run used its build budget"
    };
    let built = unbuilt(&services, ended, &failed, stopped);
    if built.is_err() {
        isolation.warn_left();
    }
    built?;
    if let Some(left) = isolation.left {
        return Err(BuildCommandError::StateLeft(left).into());
    }
    Ok(out.end())
}

const RUN_BUDGET: std::time::Duration = std::time::Duration::from_secs(2 * 60 * 60);

/// How long cleanup and the final report may still take once the run is told to stop.
const GRACE: std::time::Duration = std::time::Duration::from_secs(30);

/// The line a build's log ends with when the run's budget stopped it mid-build.
const OUT_OF_BUDGET: &str = "Stopped: the run used its build budget before this build finished";

/// The one point, `GRACE` after the run is told to stop, past which nothing it does after
/// building may run.
#[derive(Clone)]
struct Grace {
    stop: CancellationToken,
    at: Arc<std::sync::OnceLock<std::time::Instant>>,
    /// Cancelled at `at`.
    ended: CancellationToken,
}

impl Grace {
    /// `at`, once the run was told to stop.
    fn until(&self) -> Option<std::time::Instant> {
        self.stop
            .is_cancelled()
            .then(|| *self.at.get_or_init(|| std::time::Instant::now() + GRACE))
    }
}

fn after_grace(runtime: &tokio::runtime::Runtime, stop: &CancellationToken) -> Grace {
    let grace = Grace {
        stop: stop.clone(),
        at: Arc::default(),
        ended: CancellationToken::new(),
    };
    let ending = grace.clone();
    runtime.spawn(async move {
        ending.stop.cancelled().await;
        if let Some(at) = ending.until() {
            tokio::time::sleep_until(at.into()).await;
        }
        ending.ended.cancel();
    });
    grace
}

fn until_budget(
    runtime: &tokio::runtime::Runtime,
    cancellation: &CancellationToken,
    deadline: std::time::Instant,
) -> CancellationToken {
    let stop = cancellation.child_token();
    let budget = stop.clone();
    runtime.spawn(async move {
        tokio::select! {
            () = budget.cancelled() => {}
            () = tokio::time::sleep_until(deadline.into()) => budget.cancel(),
        }
    });
    stop
}

#[derive(Debug)]
enum Ended {
    Built,
    Failed(Error),
    Unstarted,
}

fn each_until<T>(
    stop: &CancellationToken,
    builds: &[T],
    mut build: impl FnMut(&T) -> Result<(), Error>,
) -> Vec<Ended> {
    builds
        .iter()
        .map(|each| {
            if stop.is_cancelled() {
                return Ended::Unstarted;
            }
            match build(each) {
                Ok(()) => Ended::Built,
                Err(error) => Ended::Failed(error),
            }
        })
        .collect()
}

fn unbuilt(
    services: &[&ServiceName],
    ended: Vec<Ended>,
    unstartable: &[rule::Unstartable],
    stopped: &str,
) -> Result<(), Error> {
    let mut failed = Vec::new();
    for unstartable in unstartable {
        crate::ui::warn(format!(
            "{} was not built: {}",
            unstartable.service, unstartable.message
        ));
        failed.push(unstartable.service.to_string());
    }
    let mut unstarted = Vec::new();
    for (service, ended) in services.iter().zip(ended) {
        match ended {
            Ended::Built => {}
            Ended::Failed(error) if services.len() == 1 && unstartable.is_empty() => {
                return Err(error);
            }
            Ended::Failed(error) => {
                crate::ui::warn_cause(format!("{service} was not built"), &error);
                failed.push(service.to_string());
            }
            Ended::Unstarted => unstarted.push(service.to_string()),
        }
    }
    let mut why = Vec::new();
    if !failed.is_empty() {
        why.push(format!("{} failed", failed.join(", ")));
    }
    if !unstarted.is_empty() {
        why.push(format!(
            "{} never started, since {stopped}",
            unstarted.join(", ")
        ));
    }
    if why.is_empty() {
        return Ok(());
    }
    Err(BuildCommandError::Unbuilt(why.join("; ")).into())
}

/// Each Service builds on a worker and build state of its own: BuildKit keeps no secret
/// in its cache keys. Once that state isn't confirmed gone, no later Service builds here.
#[derive(Default)]
struct Isolation {
    left: Option<String>,
}

impl Isolation {
    /// Run `build` between two removals of the local build state, or refuse it when an
    /// earlier removal failed. Each removal, its recovery of the slot included, runs until
    /// `grace` ends, however late the run is told to stop.
    fn around<T>(
        &mut self,
        runtime: &tokio::runtime::Runtime,
        grace: &Grace,
        build: impl FnOnce() -> Result<T, Error>,
    ) -> Result<T, Error> {
        self.clear(runtime, grace);
        let built = match &self.left {
            None => build(),
            Some(left) => Err(BuildCommandError::StateLeft(left.clone()).into()),
        };
        self.clear(runtime, grace);
        built
    }

    /// Name build state a removal left behind, when the job already fails for another
    /// reason.
    fn warn_left(&self) {
        if let Some(left) = &self.left {
            crate::ui::warn(BuildCommandError::StateLeft(left.clone()).to_string());
        }
    }

    /// Remove the local build state off the runtime's thread, which keeps driving the
    /// grace's timer meanwhile.
    fn clear(&mut self, runtime: &tokio::runtime::Runtime, grace: &Grace) {
        if self.left.is_some() {
            return;
        }
        let until = grace.until();
        let cancellation = ployz_build::Cancellation::binding(grace.ended.clone());
        let forgotten = runtime.block_on(tokio::task::spawn_blocking(move || {
            ployz_build::forget_local_state(Path::new("docker"), &cancellation, until)
        }));
        self.left = match forgotten {
            Ok(forgotten) => forgotten.err().map(|error| error.to_string()),
            Err(error) => Some(error.to_string()),
        };
    }
}

/// A rule build's last Build Steps report, which carries its image token.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct FinalReport<'a> {
    from: u64,
    events: Vec<Value>,
    platforms: &'a [String],
    #[serde(skip_serializing_if = "Option::is_none")]
    image_token: Option<&'a str>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    out_of_time: bool,
}

/// Everything a rule build does after check-in: the grant, the secrets, the build, the
/// push, and the image token. Answers the build too, whose cache the caller exports once
/// it reported the image.
#[expect(clippy::too_many_arguments, reason = "one build's state, passed once")]
fn built_under_rule(
    checked_in: &rule::CheckedIn,
    commit: ployz_core::authority::CommitSha,
    source: std::path::PathBuf,
    oidc: &rule::Oidc,
    cloud: &rule::Cloud,
    events: &Arc<Events>,
    runtime: &tokio::runtime::Runtime,
    (cancellation, grace): (&CancellationToken, &CancellationToken),
) -> Result<(Pushed, ployz_core::GithubToken, CapturedBuild), Error> {
    let service = checked_in.service.clone();
    let relayed = rule::open(&checked_in.rule, &service)?;
    // Frozen once: the policy is checked against exactly what is captured and built.
    let prepared = prepare(PreparationInput {
        deployment: checked_in.deployment.clone(),
        sources: BTreeMap::from([(service.clone(), source)]),
        source_commits: BTreeMap::from([(service.clone(), commit.to_string())]),
        ..PreparationInput::default()
    })?;
    let policy = rule::policy(&relayed, &service, &prepared)?.clone();
    let authority = checked_in.authority();
    let keys = rule::Keys::generate();
    let grant_claim = rule::grant_claim(
        checked_in,
        &relayed,
        &policy,
        (commit, authority.clone()),
        keys.holder(),
        keys.recipient.recipient(),
    )?;
    let audience = grant_claim.audience().map_err(Error::command)?;
    let (grant, opened) = runtime.block_on(until_cancelled(cancellation, async {
        let proof = oidc.token(&audience).await?;
        let granted: rule::Granted = cloud
            .post(
                oidc,
                &format!("/api/builds/{}/grant", checked_in.build),
                &rule::GrantAsk {
                    proof: &proof,
                    service: &checked_in.service,
                    holder: keys.holder(),
                    recipient: keys.recipient.recipient(),
                    commit,
                    authority: authority.clone(),
                },
            )
            .await?;
        let machine = ployz_core::ManagementIdentity::parse_hex(&granted.machine)
            .map_err(|_| BuildCommandError::Rule("Cloud named no valid Machine"))?;
        let grant = BuildGrant::new(machine, keys.holder_seed);
        let registry = open_grant_registry(&grant, &ManagementRelay::default()).await?;
        // A build with no secrets opens an empty set: it still proves the Cluster.
        let opened = registry
            .sealed_for_build(&keys.recipient, &checked_in.attest, &audience)
            .await
            .inspect_err(|_| events.push_line(SEALED_UNREAD))?;
        drop(registry);
        Ok((grant, opened))
    }))?;
    let opened = opened
        .covering(policy.secrets.iter().map(String::as_str))
        .map_err(|missing| BuildCommandError::Sealed(missing.to_string()))?;
    let mut captured = prepared.capture(Some(opened))?.build;
    captured.pin_local(
        policy.platforms.iter().cloned().collect(),
        rule::cache_scope(&relayed, &service, &policy, &authority, &checked_in.attest)?,
    );
    let wanted = async {
        let mut tries = 1;
        loop {
            let still = cloud
                .post::<Value>(
                    oidc,
                    &format!("/api/builds/{}/steps", checked_in.build),
                    &json!({"from": 0, "events": []}),
                )
                .await;
            let error = match still {
                Ok(_) => return Ok(()),
                Err(error) => error,
            };
            if matches!(
                error.report().code,
                RpcErrorCode::Conflict | RpcErrorCode::NotFound | RpcErrorCode::Unauthenticated
            ) {
                return Err(error.context("Ployz Cloud no longer wants this build"));
            }
            if tries == WANTED_TRIES {
                return Err(error.context("Ployz Cloud didn't confirm it still wants this build"));
            }
            tokio::time::sleep(std::time::Duration::from_secs(2 << tries)).await;
            tries += 1;
        }
    };
    let (pushed, build) = runtime.block_on(run(
        captured,
        &grant,
        Arc::clone(events),
        wanted,
        (cancellation, grace),
    ))?;
    // The Machine confirmed the image: its token is minted and reported even once the
    // run is told to stop, until the grace after it.
    let image = ployz_core::authority::BuiltImageDigest::parse(&pushed.digest)
        .map_err(|_| BuildCommandError::NotDigestIdentified);
    let token = runtime.block_on(until_cancelled(grace, async {
        let built = rule::built_claim(&grant_claim, image?, checked_in.attest);
        oidc.token(&built.audience().map_err(Error::command)?).await
    }));
    match token {
        Ok(token) => Ok((pushed, token, build)),
        Err(error) => {
            runtime.block_on(pushed.untag(grace));
            Err(error)
        }
    }
}

/// How many times a build asks Cloud whether it still wants the image before it pushes.
const WANTED_TRIES: u32 = 3;

async fn run(
    build: CapturedBuild,
    grant: &BuildGrant,
    events: Arc<Events>,
    wanted: impl Future<Output = Result<(), Error>>,
    (cancellation, grace): (&CancellationToken, &CancellationToken),
) -> Result<(Pushed, CapturedBuild), Error> {
    let token = ployz_build::Cancellation::from(cancellation.clone()).cleaning_until(grace.clone());
    let building = Arc::clone(&events);
    let (build, built) = tokio::task::spawn_blocking(move || {
        let built = build.execute_local(&token, &|event| building.write(event));
        (build, built)
    })
    .await
    .map_err(std::io::Error::other)?;
    let built = built.map_err(BuildCommandError::from)?;
    until_cancelled(cancellation, wanted).await?;
    let pushed = push(grant, &built, &events, (cancellation, grace)).await?;
    Ok((pushed, build))
}

/// Upload `build`'s cache, which only speeds up the next Build: its failure is a warning
/// and never reaches the events file.
fn export_cache(
    runtime: &tokio::runtime::Runtime,
    build: CapturedBuild,
    (stop, grace): (&CancellationToken, &CancellationToken),
) {
    let export = ployz_build::Cancellation::from(stop.clone()).cleaning_until(grace.clone());
    let exported = runtime
        .block_on(tokio::task::spawn_blocking(move || {
            build.export_local_cache(&export)
        }))
        .map_err(std::io::Error::other);
    let failed = match exported {
        Ok(Ok(())) => return,
        Ok(Err(error)) => error.to_string(),
        Err(error) => error.to_string(),
    };
    crate::ui::warn(format!(
        "the image was pushed, but its build cache was not exported: {failed}"
    ));
}

/// What the Machine verified it received.
struct Pushed {
    digest: String,
    tag: String,
    platforms: Vec<String>,
    /// The loopback name it was pushed under, meaningless once this command exits.
    local: String,
}

impl Pushed {
    /// Remove the loopback name, until `grace`.
    async fn untag(&self, grace: &CancellationToken) {
        let _ = until_cancelled(grace, docker(&["image", "rm", &self.local])).await;
    }

    /// The Cloud runner's fixed result line, on stdout in every mode.
    fn print(
        &self,
        image_token: Option<&ployz_core::GithubToken>,
        service: Option<&ServiceName>,
    ) -> Result<(), Error> {
        #[derive(serde::Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Line<'a> {
            #[serde(skip_serializing_if = "Option::is_none")]
            service: Option<&'a ServiceName>,
            digest: &'a str,
            tag: &'a str,
            platforms: &'a [String],
            #[serde(skip_serializing_if = "Option::is_none")]
            image_token: Option<&'a str>,
        }
        let line = Line {
            service,
            digest: &self.digest,
            tag: &self.tag,
            platforms: &self.platforms,
            image_token: image_token.map(ployz_core::GithubToken::as_str),
        };
        crate::ui::Json::stdout().write(&line, false)?;
        Ok(())
    }
}

async fn until_cancelled<T>(
    cancellation: &CancellationToken,
    work: impl Future<Output = Result<T, Error>>,
) -> Result<T, Error> {
    tokio::select! {
        done = work => done,
        () = cancellation.cancelled() => Err(BuildCommandError::Cancelled.into()),
    }
}

/// The Sealed values `service` reads, opened by the grant's Machine. A failure reaches
/// the events file only as a fixed line, naming at most a variable.
async fn sealed(
    grant: &BuildGrant,
    deployment: &Value,
    service: &ServiceName,
    events: &Events,
) -> Result<Option<OpenedSealed>, Error> {
    let intent = frozen_intent(deployment.clone())?;
    let record = intent
        .target
        .iter()
        .find(|spec| spec.name == *service)
        .map(SealedRecord::of)
        .transpose()
        .map_err(|error| BuildCommandError::Sealed(error.to_string()))?
        .flatten();
    let Some(record) = record else {
        return Ok(None);
    };
    let fetched = async {
        let registry = open_grant_registry(grant, &ManagementRelay::default()).await?;
        Ok(registry.sealed().await?)
    }
    .await;
    covering(fetched, &record, events).map(Some)
}

fn covering(
    fetched: Result<OpenedSealed, Error>,
    record: &SealedRecord,
    events: &Events,
) -> Result<OpenedSealed, Error> {
    let opened = fetched.inspect_err(|_| events.push_line(SEALED_UNREAD))?;
    opened.covering(record.keys()).map_err(|missing| {
        let missing = missing.to_string();
        events.push_line(&missing);
        BuildCommandError::Sealed(missing).into()
    })
}

const SEALED_UNREAD: &str = "the Server did not open this Build's sealed values";

/// What a build reports as it goes: one `{"at": <unix ms>, "event": {"Build": <progress>}}`
/// value per event, the SDK preparation event shape Cloud's build log reads. They go to the
/// `--events` file, one line each, when it is given. A build that reports to Cloud keeps
/// them for its report only when that file is given, so a build without it holds none in
/// memory and reports none. Progress is best effort: a failed write never fails the build
/// or shortens the report.
struct Events {
    file: Option<std::sync::Mutex<std::fs::File>>,
    recorded: Option<std::sync::Mutex<Vec<Value>>>,
}

impl Events {
    /// Events written to the `--events` file at `path`, when given, and also kept when the
    /// build `reports` them to Cloud.
    fn to(path: Option<&String>, reports: bool) -> std::io::Result<Self> {
        Ok(Self {
            file: path
                .map(|path| {
                    std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(path)
                })
                .transpose()?
                .map(std::sync::Mutex::new),
            recorded: (reports && path.is_some()).then(|| std::sync::Mutex::new(Vec::new())),
        })
    }

    fn write(&self, event: &ployz_build::Progress) {
        use std::io::Write as _;
        let at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_millis());
        let event = json!({"at": at, "event": {"Build": event}});
        if let Some(file) = &self.file
            && let Ok(mut file) = file.lock()
        {
            let _ = writeln!(file, "{event}");
        }
        if let Some(recorded) = &self.recorded {
            recorded
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(event);
        }
    }

    /// Every event written to the `--events` file of a reporting build, in the order it
    /// happened; none without the file.
    fn report_lines(&self) -> Vec<Value> {
        self.recorded.as_ref().map_or_else(Vec::new, |recorded| {
            recorded
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        })
    }

    /// One line of the push: output of the open `Push` stage.
    fn push_line(&self, line: &str) {
        self.write(&ployz_build::Progress::Output(
            format!("{line}\n").into_bytes(),
        ));
    }
}

/// The deployment's single Git-sourced Service: the one this command builds.
fn git_service(deployment: &Value) -> Result<ServiceName, Error> {
    let mut services = deployment
        .get("snapshots")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|snapshot| parse_service_config(snapshot.get("config")?.clone()).ok())
        .filter(|config| matches!(config.settings.source, ServiceSource::Git { .. }))
        .map(|config| config.settings.private_dns);
    match (services.next(), services.next()) {
        (Some(service), None) => Ok(service),
        _ => Err(Error::usage(
            "--deployment must hold exactly one Git-sourced Service",
        )),
    }
}

/// Check out `commit`, fetching it from `origin` when absent, and require a clean tree.
fn check_out(source: &Path, commit: &str) -> Result<(), Error> {
    if git(source, &["rev-parse", "HEAD"])? != commit {
        git(source, &["fetch", "--quiet", "--depth=1", "origin", commit])?;
        git(source, &["checkout", "--quiet", "--detach", commit])?;
    }
    if git(source, &["rev-parse", "HEAD"])? != commit {
        return Err(BuildCommandError::NotAtCommit(commit.to_owned()).into());
    }
    if !git(source, &["status", "--porcelain"])?.is_empty() {
        return Err(BuildCommandError::UncleanCheckout.into());
    }
    Ok(())
}

fn git(source: &Path, args: &[&str]) -> Result<String, Error> {
    let output = Command::new("git")
        .arg("-C")
        .arg(source)
        .args(args)
        .output()?;
    if !output.status.success() {
        return Err(BuildCommandError::Git {
            command: args.join(" "),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        }
        .into());
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// Push through the grant with `docker push`, which sends only the layers the Machine
/// lacks, and print what the Machine verified it received. Each layer's progress line
/// goes to the events file as the push's output.
async fn push(
    grant: &BuildGrant,
    built: &LocalImage,
    events: &Events,
    (cancellation, grace): (&CancellationToken, &CancellationToken),
) -> Result<Pushed, Error> {
    let digest = &built.image.reference;
    let tag = retained_tag(&built.repository, digest)?;
    events.write(&ployz_build::Progress::Stage(ployz_build::Stage::Push));
    let registry = until_cancelled(cancellation, async {
        Ok(open_grant_registry(grant, &ManagementRelay::default()).await?)
    })
    .await?;
    let local = format!("{}/{tag}", registry.address());
    until_cancelled(cancellation, docker(&["tag", digest, &local])).await?;
    let pushed_or = until_cancelled(cancellation, docker_push(&local, events)).await;
    let pushed = Pushed {
        digest: digest.clone(),
        tag,
        platforms: built.image.platforms.clone(),
        local,
    };
    if let Err(error) = pushed_or {
        pushed.untag(grace).await;
        return Err(registry.refusal().map_or(error, |refusal| {
            BuildCommandError::GrantRefused(refusal).into()
        }));
    }
    events.push_line(&format!("Pushed {digest}"));
    // The Machine stores a tagged manifest only when its bytes hash to the tag's
    // digest, so a completed push is the Machine's confirmation of `digest`.
    Ok(pushed)
}

/// The tag that retains the image `digest` in `repository`.
fn retained_tag(repository: &str, digest: &str) -> Result<String, BuildCommandError> {
    let hex = digest
        .strip_prefix("sha256:")
        .ok_or(BuildCommandError::NotDigestIdentified)?;
    Ok(format!("{repository}:{RETAINED_DIGEST_TAG_PREFIX}{hex}"))
}

/// `docker push`, its per-layer lines streamed to the events file as they come.
async fn docker_push(reference: &str, events: &Events) -> Result<(), Error> {
    use tokio::io::AsyncBufReadExt as _;
    let mut child = tokio::process::Command::new("docker")
        .args(["push", reference])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let stderr = child.stderr.take().map(|stderr| {
        tokio::spawn(async move {
            let mut text = String::new();
            let _ = tokio::io::AsyncReadExt::read_to_string(
                &mut tokio::io::BufReader::new(stderr),
                &mut text,
            )
            .await;
            text
        })
    });
    if let Some(stdout) = child.stdout.take() {
        let mut lines = tokio::io::BufReader::new(stdout).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            events.push_line(&line);
        }
    }
    let status = child.wait().await?;
    let stderr = match stderr {
        Some(task) => task.await.unwrap_or_default(),
        None => String::new(),
    };
    if status.success() {
        return Ok(());
    }
    Err(BuildCommandError::Docker {
        command: "push".to_owned(),
        stderr: stderr.trim().to_owned(),
    }
    .into())
}

const DOCKER_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// `docker` with `args`, killed past `DOCKER_TIMEOUT` or once its caller stops waiting.
async fn docker(args: &[&str]) -> Result<(), Error> {
    let output = tokio::process::Command::new("docker")
        .args(args)
        .kill_on_drop(true)
        .output();
    let Ok(output) = tokio::time::timeout(DOCKER_TIMEOUT, output).await else {
        return Err(BuildCommandError::Docker {
            command: args.first().copied().unwrap_or_default().to_owned(),
            stderr: "timed out".to_owned(),
        }
        .into());
    };
    let output = output?;
    if output.status.success() {
        return Ok(());
    }
    Err(BuildCommandError::Docker {
        command: args.first().copied().unwrap_or_default().to_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
    }
    .into())
}

pub(super) fn command(command: clap::Command) -> clap::Command {
    command
        .about("Build one Git Service and push it to a Server that granted the build")
        .long_about("Build one Git Service and push it to the Server whose Build Grant allows it.\n\nChecks out --commit and refuses to build unless the build inputs match --fingerprint. When the GitHub Actions cache runtime (ACTIONS_RUNTIME_TOKEN and its cache URLs) is in the environment, Buildx uses the GitHub Actions cache.")
        .arg(
            value("grant", None)
                .env(env::BUILD_GRANT)
                .hide_env_values(true)
                .required_unless_present("cloud")
                .conflicts_with("cloud")
                .help("Build Grant naming the receiving Server; prefer the environment variable"),
        )
        .arg(
            value("deployment", None)
                .required_unless_present("cloud")
                .conflicts_with("cloud")
                .value_hint(ValueHint::FilePath)
                .help("Frozen deployment JSON holding exactly one Git-sourced Service"),
        )
        .arg(value("commit", None).required(true).help("Commit to build"))
        .arg(
            value("fingerprint", None)
                .required_unless_present("cloud")
                .conflicts_with("cloud")
                .help("Expected build-input fingerprint; the build is refused on mismatch"),
        )
        .arg(
            value("source", None)
                .default_value(".")
                .value_hint(ValueHint::DirPath)
                .help("Repository working tree of the Service"),
        )
        .arg(
            value("cloud", None)
                .value_hint(ValueHint::Url)
                .help("Build under the automatic deploy rule this Ployz Cloud origin relays, on a GitHub Actions run"),
        )
        .arg(
            value("events", None)
                .value_hint(ValueHint::FilePath)
                .help("Also write build progress to this file, one JSON line per event"),
        )
}

#[cfg(test)]
mod tests {
    use std::fs;

    use ployz_core::{EnvValue, SealedIdentity, SealedScope, SealedValue};

    use super::*;

    const MARKER: &str = "marker-sealed-0123456789";

    #[test]
    fn a_sha256_prefixed_reference_names_a_retained_tag_as_given() {
        let hex = "ab01".repeat(16);
        // Only the prefix is checked here: the report that carried the digest checked its hex.
        for hex in [
            hex.clone(),
            hex.to_uppercase(),
            "a".repeat(63),
            "zz".to_owned(),
            String::new(),
        ] {
            assert_eq!(
                retained_tag("ployz-build/api", &format!("sha256:{hex}")).unwrap(),
                format!("ployz-build/api:{RETAINED_DIGEST_TAG_PREFIX}{hex}")
            );
        }
        for refused in [hex, "SHA256:ab".into(), String::new()] {
            assert!(
                matches!(
                    retained_tag("ployz-build/api", &refused),
                    Err(BuildCommandError::NotDigestIdentified)
                ),
                "{refused}"
            );
        }
    }

    fn sealed_record() -> SealedRecord {
        let value = EnvValue::Sealed(SealedValue {
            sealed: ployz_core::Ciphertext::from_bytes(vec![7; 48]),
            scope: SealedScope::Shared,
            key: "NPM_TOKEN".into(),
        });
        SealedRecord::new(
            SealedIdentity {
                organization: "org_test".into(),
                environment: uuid::Uuid::from_u128(1),
                service: uuid::Uuid::from_u128(2),
            },
            BTreeMap::from([("NPM_TOKEN".into(), value)]),
        )
    }

    fn events() -> (tempfile::TempDir, Events) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("events").display().to_string();
        let events = Events::to(Some(&path), true).unwrap();
        (directory, events)
    }

    /// The build output the events file carries.
    fn written(directory: &tempfile::TempDir) -> String {
        fs::read_to_string(directory.path().join("events"))
            .unwrap()
            .lines()
            .map(|line| {
                let event: Value = serde_json::from_str(line).unwrap();
                let bytes: Vec<u8> =
                    serde_json::from_value(event.pointer("/event/Build/Output").unwrap().clone())
                        .unwrap();
                String::from_utf8(bytes).unwrap()
            })
            .collect()
    }

    #[test]
    fn each_event_is_one_line_in_the_shape_cloud_s_build_log_reads() {
        let (directory, events) = events();
        events.write(&ployz_build::Progress::Stage(ployz_build::Stage::Push));
        events.push_line("Pushed sha256:abc");
        let file = fs::read_to_string(directory.path().join("events")).unwrap();
        let lines: Vec<Value> = file
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let [stage, output] = &lines[..] else {
            panic!("one line per event: {file}");
        };
        for line in [stage, output] {
            let keys: Vec<&String> = line.as_object().unwrap().keys().collect();
            assert_eq!(keys, ["at", "event"], "{line}");
            assert!(line["at"].is_u64(), "{line}");
        }
        assert_eq!(
            stage["event"],
            json!({"Build": ployz_build::Progress::Stage(ployz_build::Stage::Push)})
        );
        assert_eq!(
            output["event"],
            json!({"Build": {"Output": b"Pushed sha256:abc\n".to_vec()}})
        );
    }

    #[test]
    fn the_report_is_the_events_the_build_recorded_in_order() {
        let (directory, events) = events();
        events.write(&ployz_build::Progress::Stage(ployz_build::Stage::Push));
        events.push_line("Pushed sha256:abc");
        let file = fs::read_to_string(directory.path().join("events")).unwrap();
        let lines: Vec<Value> = file
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(events.report_lines(), lines);
        assert_eq!(lines.len(), 2);
    }

    #[test]
    fn a_verbose_build_without_an_events_file_keeps_its_final_report_small() {
        let events = Events::to(None, true).unwrap();
        let line = "x".repeat(8 * 1024);
        for _ in 0..4096 {
            events.push_line(&line);
        }
        let platforms = ["linux/amd64".to_owned()];
        let body = serde_json::to_string(&FinalReport {
            from: 0,
            events: events.report_lines(),
            platforms: &platforms,
            image_token: Some("token"),
            out_of_time: false,
        })
        .unwrap();
        assert_eq!(
            body,
            r#"{"from":0,"events":[],"platforms":["linux/amd64"],"imageToken":"token"}"#
        );
    }

    #[test]
    fn a_build_with_an_events_file_that_does_not_report_keeps_no_events() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("events").display().to_string();
        let events = Events::to(Some(&path), false).unwrap();
        events.push_line("one");
        assert!(events.report_lines().is_empty());
        assert_eq!(
            fs::read_to_string(&path).unwrap().lines().count(),
            1,
            "the file still gets the event"
        );
    }

    #[test]
    fn a_failed_write_to_the_events_file_does_not_shorten_the_report() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("events");
        fs::write(&path, "").unwrap();
        let events = Events {
            file: Some(std::sync::Mutex::new(fs::File::open(&path).unwrap())),
            recorded: Some(std::sync::Mutex::new(Vec::new())),
        };
        events.push_line("one");
        events.push_line("two");
        assert_eq!(fs::read_to_string(&path).unwrap(), "");
        assert_eq!(events.report_lines().len(), 2);
    }

    #[test]
    fn a_failed_fetch_reaches_the_events_file_as_a_fixed_line() {
        let (directory, events) = events();
        let machine = std::io::Error::other("the Machine did not open them: machine detail");
        let error = covering(Err(machine.into()), &sealed_record(), &events).unwrap_err();
        assert!(error.to_string().contains("machine detail"), "{error}");
        let written = written(&directory);
        assert!(written.contains(SEALED_UNREAD), "{written}");
        assert!(!written.contains("machine detail"), "{written}");
    }

    #[test]
    fn a_fetch_missing_a_value_names_only_the_variable() {
        let (directory, events) = events();
        let opened = OpenedSealed::new(
            BTreeMap::from([("OTHER".into(), MARKER.into())]),
            Vec::new(),
        );
        covering(Ok(opened), &sealed_record(), &events).unwrap_err();
        let written = written(&directory);
        assert!(written.contains("NPM_TOKEN"), "{written}");
        assert!(!written.contains(MARKER), "{written}");
    }

    fn named(names: &[&str]) -> Vec<ServiceName> {
        names
            .iter()
            .map(|name| ServiceName::parse(*name).unwrap())
            .collect()
    }

    #[test]
    fn a_run_stopped_mid_build_starts_no_later_build_and_fails_naming_each() {
        let services = named(&["api", "web", "worker"]);
        let stop = CancellationToken::new();
        let mut started = Vec::new();
        let ended = each_until(&stop, &services, |service| {
            started.push(service.to_string());
            if service.as_str() == "web" {
                stop.cancel();
                return Err(BuildCommandError::Cancelled.into());
            }
            Ok(())
        });
        assert_eq!(started, ["api", "web"]);
        let services: Vec<&ServiceName> = services.iter().collect();
        let error = unbuilt(&services, ended, &[], "the build was cancelled").unwrap_err();
        assert_eq!(
            error.to_string(),
            "not every Service built: web failed; worker never started, since the build was cancelled"
        );
    }

    #[test]
    fn a_run_that_builds_every_service_succeeds() {
        let services = named(&["api", "web"]);
        let ended = each_until(&CancellationToken::new(), &services, |_| Ok(()));
        let services: Vec<&ServiceName> = services.iter().collect();
        unbuilt(&services, ended, &[], "unused").unwrap();
    }

    #[test]
    fn the_run_stops_at_its_budget_without_a_signal() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .start_paused(true)
            .build()
            .unwrap();
        let cancellation = CancellationToken::new();
        let started = runtime.block_on(async { tokio::time::Instant::now() });
        let stop = until_budget(&runtime, &cancellation, started.into_std() + RUN_BUDGET);
        assert!(!stop.is_cancelled());
        let stopped = runtime.block_on(async {
            stop.cancelled().await;
            tokio::time::Instant::now()
        });
        assert!(stopped >= started + RUN_BUDGET);
        assert!(
            !cancellation.is_cancelled(),
            "the budget signals nothing else"
        );
    }

    #[cfg(target_os = "linux")]
    mod terminated {
        use std::time::Duration;

        use ployz_core::ManagementIdentity;

        use super::*;
        use crate::build::{BuildSpec, Recipe};

        const CHILD: &str = "PLOYZ_BUILD_TERM_CHILD";

        /// Every capture under `tmp` and the Sealed files staged in it.
        fn staged(tmp: &Path) -> (usize, usize) {
            let captures = fs::read_dir(tmp)
                .unwrap()
                .flatten()
                .filter(|entry| {
                    entry
                        .file_name()
                        .to_string_lossy()
                        .starts_with("ployz-build-")
                })
                .collect::<Vec<_>>();
            let sealed = captures
                .iter()
                .filter(|capture| capture.path().join("private/sealed/NPM_TOKEN").exists())
                .count();
            (captures.len(), sealed)
        }

        #[test]
        fn a_sigterm_mid_build_unwinds_its_staged_values_and_capture() {
            use std::os::unix::fs::PermissionsExt as _;
            let directory = tempfile::tempdir().unwrap();
            let bin = directory.path().join("bin");
            let tmp = directory.path().join("tmp");
            fs::create_dir_all(&bin).unwrap();
            fs::create_dir_all(&tmp).unwrap();
            // The solve hangs until it is stopped; teardown succeeds, so the
            // builder's state is confirmed and not quarantined.
            // Buildx's worker is the one this host user's Ployz made, so the
            // build reaches Bake.
            fs::write(
                bin.join("docker"),
                format!(
                    r#"#!/bin/sh
    worker='{{"Id":"worker","Config":{{"Image":"{image}","Env":["PLOYZ_BUILD_OWNER='"$(id -u)"'"]}}}}'
    case "$1 $2" in
      'inspect --type') case "$6" in buildx_buildkit_*) printf '%s\n' "$worker" ;; *) echo "Error: No such container: $6" >&2; exit 1 ;; esac ;;
      'context show') echo default ;;
      'info --format') echo '{{"DriverStatus":[["driver-type","io.containerd.snapshotter.v1"]],"Architecture":"amd64","OSType":"linux","CgroupVersion":"2"}}' ;;
      'buildx ls') echo "{{\"Name\":\"ployz-$(id -u)\",\"Nodes\":[{{\"Status\":\"running\",\"Platforms\":[\"linux/amd64\"]}}]}}" ;;
      'buildx bake') echo $$ >> "$0.pids"; exec sleep 60 ;;
    esac
    exit 0
    "#,
                    image = ployz_build::BUILDKIT_IMAGE,
                ),
            )
            .unwrap();
            fs::set_permissions(bin.join("docker"), fs::Permissions::from_mode(0o700)).unwrap();
            let path = format!(
                "{}:{}",
                bin.display(),
                std::env::var("PATH").unwrap_or_default()
            );
            let mut child = Command::new(std::env::current_exe().unwrap())
                .args([
                    "handlers::build::tests::terminated::a_build_runs_until_its_process_is_terminated",
                    "--exact",
                    "--ignored",
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .env("PATH", path)
                .env("TMPDIR", &tmp)
                .spawn()
                .unwrap();
            let pids = bin.join("docker.pids");
            let mut waited = Duration::ZERO;
            while fs::read_to_string(&pids).map_or(true, |pids| !pids.ends_with('\n')) {
                assert!(
                    waited < Duration::from_secs(30),
                    "the child never started its build"
                );
                // real-wait: the Docker stand-in is another process; its start emits no event to await
                std::thread::sleep(Duration::from_millis(20));
                waited += Duration::from_millis(20);
            }
            assert_eq!(staged(&tmp), (1, 1), "the build staged its Sealed value");
            Command::new("kill")
                .args(["-TERM", &child.id().to_string()])
                .status()
                .unwrap();
            let mut waited = Duration::ZERO;
            let status = loop {
                if let Some(status) = child.try_wait().unwrap() {
                    break status;
                }
                assert!(
                    waited < Duration::from_secs(30),
                    "the build ignored SIGTERM"
                );
                // real-wait: the child is another process; its exit emits no event to await
                std::thread::sleep(Duration::from_millis(50));
                waited += Duration::from_millis(50);
            };
            assert!(status.success(), "{status}");
            assert_eq!(staged(&tmp), (0, 0));
            let pids = fs::read_to_string(&pids).unwrap();
            for pid in pids.lines() {
                let alive = Command::new("kill").args(["-0", pid]).status().unwrap();
                assert!(!alive.success(), "docker {pid} outlived the build");
            }
        }

        #[test]
        #[ignore = "child of a_sigterm_mid_build_unwinds_its_staged_values_and_capture"]
        fn a_build_runs_until_its_process_is_terminated() {
            assert!(std::env::var_os(CHILD).is_some());
            let (cancellation, _sigterm) =
                crate::cancellation::interrupted_or_terminated().unwrap();
            let mut intent = crate::build::tests::intent(&["api"]);
            let record = sealed_record();
            let container = &mut intent.target.first_mut().unwrap().container;
            container.environment.extend(record.values().clone());
            container.sealed_identity = Some(record.identity().clone());
            let source = tempfile::tempdir().unwrap();
            fs::write(
                source.path().join("Dockerfile"),
                "FROM scratch\nRUN --mount=type=secret,id=NPM_TOKEN true\n",
            )
            .unwrap();
            let spec = BuildSpec {
                context: source.path().to_owned(),
                recipe: Recipe::Dockerfile(source.path().join("Dockerfile")),
            };
            let opened = OpenedSealed::new(
                BTreeMap::from([("NPM_TOKEN".into(), MARKER.into())]),
                Vec::new(),
            );
            let name = intent.target.first().unwrap().name.clone();
            let build =
                crate::build::capture(&intent, BTreeMap::from([(name, spec)]), Some(opened))
                    .unwrap();
            let grant = BuildGrant::new(ManagementIdentity::from_bytes([7; 32]), [3; 32]);
            let runtime = tokio::runtime::Runtime::new().unwrap();
            let built = runtime.block_on(run(
                build,
                &grant,
                Arc::new(Events::to(None, false).unwrap()),
                async { Ok(()) },
                (&cancellation, &cancellation),
            ));
            assert!(built.is_err());
        }
    }
}
