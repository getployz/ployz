//! Cloud's Deployment runner. One call claims a Deployment, builds its Git and
//! uploaded Services, prepares and confirms it on the Organization's Cluster and records each step's
//! evidence, so the Deploy Intent with its unsealed secrets, the session and the raw
//! SDK evidence never leave it: the caller gets only the Deployment's summary.

use ployz_core::deploy_steps::{StepName, Steps, now_ms};
use ployz_core::error_chain;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt as _;
use futures_util::stream::FuturesUnordered;
use ployz_agent_tools::{LogText, SealedValues, Withheld};
use ployz_build::remote::SourceAuthority;
use ployz_core::authority::{ServiceVersion, SessionAdmission, Signed, SourceBuilt};
use ployz_core::{
    ContainerId, ContainerRuntimeObservation, DeployOperation, DeployOutcome, DeployWarning,
    ExecutionError, FailedOperation, HealthFailure, LastRun, MachineId, MachineName, Operator,
    RpcError, RpcErrorCode, RunnerOptions, ServiceName,
};
use ployz_decide::standing::{Latch, Over, Read, Standing, standing};
use ployz_store::{
    BuildReport, BuildStatus, Builder, Claimed, CommitSha, ConfigStore, DeploymentId,
    DeploymentStatus, DeploymentSummary, DeploymentWarning, EnvironmentId, Failure, RowState,
    RowTracker, RunEvidence, RunnerId,
};
use serde::Deserialize as _;
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use tracing::Instrument as _;

use super::build::BuildOutcome;
use super::preparation::needs_upload;
use super::run_support::{for_build, log_line};
use super::sealed::{Names, values_under};
use super::{ImageCleanup, PreparedDeploy, Running, RunningBuild, Session, Unprepared};
use crate::connect::{Client, SystemConnector};
use crate::context::Connection;
use ployz_build::preparation::{BuildReceipt, PreparationInput};
use ployz_core::UploadDigest;

/// How often a running Deployment renews its lease and checks whether it was cancelled.
const CANCEL_POLL: Duration = Duration::from_secs(2);

/// How long a run waits for the Servers' admission receipts before going on without them.
const ADMITTED_WAIT: Duration = Duration::from_secs(10);

/// How often a build's new log output is recorded.
const LOG_FLUSH: Duration = Duration::from_secs(3);

/// Each Git Service's checkout at its pinned commit, by runtime Service name, and the
/// Deployment's upload, if Cloud still holds it; or why Cloud could not read them.
/// Users read the reason: it holds no secret.
pub type Checkouts = Result<Sources, String>;

/// Where a Deployment's Services build from.
#[derive(Debug, Default)]
pub struct Sources {
    /// Each Git Service's checkout, by runtime Service name.
    pub checkouts: BTreeMap<ServiceName, PathBuf>,
    /// The Deployment's uploaded directory. Without it, uploaded Services reuse
    /// their latest usable image or need a new upload.
    pub upload: Option<PathBuf>,
    pub readers: BTreeMap<ServiceName, ployz_core::GithubToken>,
}

/// Why a Deployment's builds didn't all succeed.
enum Unbuilt {
    /// Users read it.
    Failed(String),
    /// These uploaded Services need a new upload.
    UploadNeeded(Vec<ServiceName>),
}

/// One Service to build.
struct Target {
    service: ServiceName,
    build: Build,
}

/// What a Service builds from.
enum Build {
    /// A Git Service's checkout at its pinned commit.
    Git {
        commit: CommitSha,
        checkout: PathBuf,
        /// The Server the build tries first.
        preferred_machine: Option<ployz_core::MachineId>,
    },
    /// An uploaded Service, from its upload when Cloud still holds it and extracted it.
    Upload {
        digest: UploadDigest,
        source: Option<PathBuf>,
        /// It builds from an earlier upload than the one its Deployment carries,
        /// which is the one Cloud extracts.
        earlier: bool,
        /// Its Build Order has GitHub, which can't build it.
        github_skipped: bool,
    },
}

impl Target {
    /// This target's part of a preparation input.
    fn input(&self, input: &mut PreparationInput) {
        let service = self.service.clone();
        match &self.build {
            Build::Git {
                commit, checkout, ..
            } => {
                input
                    .source_commits
                    .insert(service.clone(), commit.to_string());
                input.sources.insert(service, checkout.clone());
            }
            Build::Upload { digest, source, .. } => {
                input.uploads.insert(service.clone(), digest.clone());
                input.sources.extend(one(&service, source.clone()));
            }
        }
    }
}

fn signed_deployment(deployment: &Value, full: &Value) -> Value {
    let mut deployment = deployment.clone();
    if let (Value::Object(deployment), Some(configs)) = (&mut deployment, full.get("configs")) {
        deployment.insert("configs".into(), configs.clone());
    }
    deployment
}

fn revoked_source(claimed: &Claimed, service: &ServiceName) -> Option<String> {
    let built = claimed
        .sources
        .iter()
        .find(|source| source.service == *service)?;
    let branch = built.branch.as_ref()?;
    claimed.rules.iter().find_map(|signed| {
        let rule = signed.open().ok()?;
        let github = rule.source.github()?;
        (rule.ended
            && rule.preview.is_none()
            && rule.service(service).is_some()
            && github.repository_id == built.repository_id.get()
            && github.branch == branch.as_str())
        .then(|| format!("{}:{}", github.repository, github.branch))
    })
}

fn revoked_refusal(error: RpcError, revoked: Option<&str>) -> RpcError {
    match revoked {
        Some(source)
            if error_chain::row(&error).contains(ployz_core::BUILD_REFUSED_BY_ENFORCEMENT) =>
        {
            RpcError::new(
                error.code,
                format!(
                    "Automatic deploys from {source} are revoked, so your servers refuse this build. Run ployz deploy to approve them again."
                ),
            )
        }
        _ => error,
    }
}

/// The receipts `claimed` holds for `service`, own first, that decode.
fn receipts(claimed: &Claimed, service: &ServiceName) -> Vec<BuildReceipt> {
    claimed
        .receipts
        .get(service)
        .into_iter()
        .flatten()
        .filter_map(|receipt| BuildReceipt::deserialize(receipt).ok())
        .collect()
}

/// Run Deployment `deployment` as `runner`, driving it as `operator`, on one of
/// `connections`, and return its summary once its outcome is recorded. Its Git and uploaded Services
/// build first, at once, each from its checkout or the upload in `checkouts`; then
/// preparation reuses their images. A failed connection, build or preparation is
/// recorded as not executed; an uploaded Service with neither its upload nor a usable
/// image records that it needs a new upload; a cancel stops it; losing the session
/// mid-execution records that the outcome is unknown.
///
/// # Errors
/// Returns the Store's `conflict` when this runner has nothing to run (another runner
/// owns it, it was replaced, cancelled or ended, or this runner already prepared it),
/// or a storage error.
pub async fn run_deployment(
    operator: Operator,
    store: Arc<ConfigStore>,
    deployment: DeploymentId,
    runner: RunnerId,
    connections: Vec<Connection>,
    checkouts: Checkouts,
) -> Result<DeploymentSummary, RpcError> {
    let run = Run::new(store, deployment, runner, RunLease::default(), &checkouts);
    Box::pin(run_deployment_in(
        run,
        operator,
        connections,
        (None, false),
        checkouts,
    ))
    .await
}

/// [`run_deployment`] as Cloud runs it: through an entry of `expect`'s Cluster only, when
/// given, with each public tag pinned to its digest before any Server is asked.
///
/// # Errors
/// As [`run_deployment`].
pub async fn run_deployment_expecting(
    operator: Operator,
    store: Arc<ConfigStore>,
    deployment: DeploymentId,
    runner: RunnerId,
    connections: Vec<Connection>,
    expect: Option<crate::connect::ClusterExpectation>,
    checkouts: Checkouts,
) -> Result<DeploymentSummary, RpcError> {
    let run = Run::new(store, deployment, runner, RunLease::default(), &checkouts);
    Box::pin(run_deployment_in(
        run,
        operator,
        connections,
        (expect, true),
        checkouts,
    ))
    .await
}

async fn run_deployment_in(
    run: Run,
    operator: Operator,
    connections: Vec<Connection>,
    (expect, pins): (Option<crate::connect::ClusterExpectation>, bool),
    checkouts: Checkouts,
) -> Result<DeploymentSummary, RpcError> {
    let root = crate::trace::run(&run.deployment.trace_id(), run.deployment.as_str());
    let span = root.span.clone();
    async move {
        let claimed = match Box::pin(run.claim_pinned(operator, pins)).await? {
            Ok(claimed) => claimed,
            Err(failure) => return run.not_executed(failure).await,
        };
        let builder_of = match ployz_build::preparation::image_builders(&claimed.input) {
            Ok(builder_of) => builder_of,
            Err(error) => return run.unbuilt(Unbuilt::Failed(error.message)).await,
        };
        let (targets, built) = match checkouts
            .map_err(Unbuilt::Failed)
            .and_then(|sources| targets(&claimed, sources, &builder_of))
        {
            Ok(targets) => targets,
            Err(unbuilt) => return run.unbuilt(unbuilt).await,
        };
        if connections.is_empty() {
            return run
                .not_executed("No Server is enrolled in this Organization".into())
                .await;
        }
        let session = match run
            .connecting(async {
                super::dial(connections, Arc::new(SystemConnector::default()), expect)
                    .await
                    .map(|session| session.traced(&root.traceparent))
            })
            .await
        {
            Ok(Some(session)) => session,
            // A run the store no longer holds stops here too. The store refuses this record
            // from it, and that refusal is what the run returns.
            Ok(None) => return run.not_executed("Cancelled before connecting".into()).await,
            // Users read it on the Deployment: the connection's own sentence first, naming the
            // Server where it knows which and saying whether a daemon answered, then what the
            // connection said.
            Err(error) => {
                return run
                    .not_executed(Failure {
                        reason: error.to_string(),
                        cause: ployz_core::error_chain::causes(&error),
                        same_again: false,
                    })
                    .await;
            }
        };
        let recorded = Box::pin(run.execute(&session, claimed, targets, built, &builder_of)).await;
        session.close().await;
        recorded
    }
    .instrument(span)
    .await
}

/// Every claim pair is kept, under its name: a name sealed after the claim
/// still names a value this Deploy shipped, and the names are read again at each tail.
/// A Container's Machine reports the rest, so a failed tail is scrubbed of both.
struct Scrub {
    environment: EnvironmentId,
    sealed_at_claim: BTreeSet<String>,
    claim: BTreeSet<(String, String)>,
}

impl Scrub {
    fn new(claimed: &Claimed) -> Self {
        Self {
            environment: claimed.deployment.environment_id.clone(),
            sealed_at_claim: claimed.sealed_names.clone(),
            claim: claimed
                .intent
                .target
                .iter()
                .flat_map(|spec| spec.container.environment.iter())
                .filter_map(|(key, value)| Some((key.clone(), value.text()?.to_owned())))
                .collect(),
        }
    }

    /// The values under `names` from the claim and from `env`, what the Container's
    /// Machine reports: an image can supply a variable the claim never named.
    fn values(&self, names: &BTreeSet<String>, env: BTreeMap<String, String>) -> SealedValues {
        values_under(
            self.claim.iter().cloned().chain(env),
            &Names::Only(names.clone()),
        )
    }
}

const SEALED_REREADS: usize = 2;

struct Run {
    store: Arc<ConfigStore>,
    deployment: DeploymentId,
    runner: RunnerId,
    over: Latch,
    /// When each step ran, until the next record takes the changed ones.
    steps: std::sync::Mutex<Steps>,
    readers: BTreeMap<ServiceName, ployz_core::GithubToken>,
    pending_live_at: std::sync::Mutex<Option<i64>>,
    lease: RunLease,
}

/// The last lease acknowledged by the Store, shared with a local runner's CLI.
#[derive(Clone, Default)]
pub struct RunLease(tokio::sync::watch::Sender<Option<Lease>>);

struct Lease {
    until: i64,
    deadline: tokio::time::Instant,
}

impl RunLease {
    pub async fn run_local(
        self,
        store: Arc<ConfigStore>,
        deployment: DeploymentId,
        runner: RunnerId,
        connections: Vec<Connection>,
        checkouts: Checkouts,
    ) -> Result<DeploymentSummary, RpcError> {
        let run = Run::new(store, deployment, runner, self, &checkouts);
        Box::pin(run_deployment_in(
            run,
            Operator::Cli,
            connections,
            (None, false),
            checkouts,
        ))
        .await
    }

    #[must_use]
    pub fn expired(&self) -> bool {
        self.deadline()
            .is_some_and(|deadline| deadline <= tokio::time::Instant::now())
    }

    pub fn acknowledge(&self, until: i64) {
        self.0.send_if_modified(|lease| {
            if lease
                .as_ref()
                .is_some_and(|previous| previous.until == until)
            {
                return false;
            }
            let remaining = until.saturating_mul(1000).saturating_sub(now_ms());
            *lease = Some(Lease {
                until,
                deadline: tokio::time::Instant::now()
                    + Duration::from_millis(remaining.try_into().unwrap_or(0)),
            });
            true
        });
    }

    fn deadline(&self) -> Option<tokio::time::Instant> {
        self.0.borrow().as_ref().map(|lease| lease.deadline)
    }

    pub async fn wait<T>(&self, work: impl std::future::Future<Output = T>) -> Result<T, RpcError> {
        tokio::pin!(work);
        let mut lease = self.0.subscribe();
        loop {
            let deadline = lease
                .borrow_and_update()
                .as_ref()
                .map(|lease| lease.deadline);
            let expired = async {
                if let Some(deadline) = deadline {
                    if deadline > tokio::time::Instant::now() {
                        tokio::time::sleep_until(deadline).await;
                    }
                } else {
                    std::future::pending::<()>().await;
                }
            };
            tokio::select! {
                biased;
                _ = lease.changed() => {}
                () = expired => {
                    return Err(RpcError::unavailable("The Deployment runner's lease expired"));
                }
                result = &mut work => return Ok(result),
            }
        }
    }
}

/// What `read`, the store's answer to one of this run's records, says about the Deployment.
fn read_of(read: &Result<DeploymentSummary, RpcError>) -> Read {
    match read {
        Ok(summary) => match summary.status {
            DeploymentStatus::Running => Read::Running,
            DeploymentStatus::Cancelling => Read::Cancelling,
            DeploymentStatus::Unknown => Read::Unknown,
            DeploymentStatus::Applied
            | DeploymentStatus::Failed
            | DeploymentStatus::Cancelled
            | DeploymentStatus::WaitingForCi
            | DeploymentStatus::Queued
            | DeploymentStatus::Superseded
            | DeploymentStatus::Unrecognized => Read::Ended,
        },
        // `record` refuses an ended Deployment, or another runner's, as a conflict.
        Err(refused) if refused.code == RpcErrorCode::Conflict => Read::Ended,
        Err(_) => Read::Unavailable,
    }
}

/// Builds a future on the heap from a frame of its own. `Box::pin(f())` would first
/// build `f()` in the awaiting fn's frame, and an unoptimized build keeps a slot there
/// for every await, so `Run::execute` alone outgrew a 2 MiB thread stack.
fn boxed<F: Future>(make: impl FnOnce() -> F) -> std::pin::Pin<Box<F>> {
    Box::pin(make())
}

fn ingress_failure_message<'a>(
    client: &Client,
    machine_names: &'a BTreeMap<MachineId, MachineName>,
) -> impl FnOnce(crate::failure::Failure) -> String + 'a {
    let server = client.server();
    let known = client
        .connection()
        .machine_id()
        .copied()
        .or_else(|| client.entry_machine())
        .and_then(|id| machine_names.get_key_value(&id));
    move |failure| crate::ingress::unchecked(&failure, server, known)
}

impl Run {
    fn new(
        store: Arc<ConfigStore>,
        deployment: DeploymentId,
        runner: RunnerId,
        lease: RunLease,
        checkouts: &Checkouts,
    ) -> Self {
        Self {
            store,
            deployment,
            runner,
            over: Latch::new(),
            steps: std::sync::Mutex::default(),
            pending_live_at: std::sync::Mutex::default(),
            lease,
            readers: checkouts
                .as_ref()
                .map(|sources| sources.readers.clone())
                .unwrap_or_default(),
        }
    }

    /// Keep the verified builds the Servers issued during the run, so a later Deployment
    /// or drain of the same image needs no token. Failing to keep them costs only that.
    async fn keep_verified(&self, kept: BTreeMap<ServiceName, ployz_store::VerifiedClaim>) {
        if kept.is_empty() {
            return;
        }
        let (deployment, runner) = (self.deployment.clone(), self.runner.clone());
        let stored = self
            .store_call(move |store| store.keep_verified(&deployment, &runner, &kept))
            .await;
        if let Err(error) = stored {
            tracing::warn!(%error, "could not keep the verified builds the Servers issued");
        }
    }

    async fn keep_source_built(&self, built: BTreeMap<ServiceName, SourceBuilt>) {
        if built.is_empty() {
            return;
        }
        let (deployment, runner) = (self.deployment.clone(), self.runner.clone());
        let stored = self
            .store_call(move |store| store.keep_source_built(&deployment, &runner, &built))
            .await;
        if let Err(error) = stored {
            tracing::warn!(%error, "could not keep the source builds the Servers made");
        }
    }

    /// Keep each receipt a Server answers for a session-signed version of `versions` that
    /// carries none yet, beside the statement the Store holds, so a later run of it stands
    /// once that Server is gone. Asks nothing when no session signed one. Failing to keep
    /// them costs only that.
    async fn keep_admitted(&self, session: &Session, versions: &[Signed<ServiceVersion>]) {
        let asked: Vec<_> = (versions.iter())
            .filter(|version| version.admission.is_none())
            .filter(|version| SessionAdmission::of(version).is_some())
            .cloned()
            .collect();
        if asked.is_empty() {
            return;
        }
        let answer = match tokio::time::timeout(ADMITTED_WAIT, session.admitted(&asked)).await {
            Ok(Ok(answer)) => answer,
            Ok(Err(error)) => {
                tracing::warn!(%error, "could not ask the Servers for their admission receipts");
                return;
            }
            Err(_) => {
                tracing::warn!("the Servers didn't answer for their admission receipts in time");
                return;
            }
        };
        let admitted: Vec<_> = (asked.into_iter().zip(answer.admitted))
            .filter_map(|(mut version, held)| {
                version.admission = Some(held?.receipt);
                Some(version)
            })
            .collect();
        if admitted.is_empty() {
            return;
        }
        let (deployment, runner) = (self.deployment.clone(), self.runner.clone());
        let stored = self
            .store_call(move |store| store.keep_admitted(&deployment, &runner, &admitted))
            .await;
        if let Err(error) = stored {
            tracing::warn!(%error, "could not keep the admission receipts the Servers issued");
        }
    }

    /// Claim the Deployment, with the Intent's options this runner plans it with,
    /// driving it as `operator`.
    async fn claim(&self, operator: Operator) -> Result<Claimed, RpcError> {
        let (deployment, runner) = (self.deployment.clone(), self.runner.clone());
        let mut claimed = self
            .store_call(move |store| store.claim(&deployment, &runner))
            .await?;
        self.acknowledge_lease(claimed.lease_until);
        // The Store lowers the Intent without knowing who will run it, so the runner
        // sets who does. Each ended run labels its copies with its Deployment's id,
        // as this run does.
        let ended_runs = claimed
            .ended_runs
            .iter()
            .filter_map(|ended| ended.as_str().parse().ok())
            .collect();
        let recreate = std::mem::take(&mut claimed.intent.options.recreate);
        // Each Service the claim hands signed versions for; a rule's proofs join them
        // once its builds are verified.
        let signed = claimed
            .ran
            .iter()
            .filter(|(_, pinned)| !pinned.versions.is_empty())
            .map(|(service, _)| service.clone())
            .collect();
        let admitted_prune = claimed.admitted_prune.clone();
        claimed.intent.options = claimed.intent.options.as_runner(RunnerOptions {
            operator,
            ended_runs,
            recreate,
            signed,
            admitted_prune,
        });
        Ok(claimed)
    }

    async fn claim_pinned(
        &self,
        operator: Operator,
        pins: bool,
    ) -> Result<Result<Claimed, Failure>, RpcError> {
        let mut claimed = self.claim(operator).await?;
        if !pins || claimed.tags.is_empty() {
            return Ok(Ok(claimed));
        }
        let lookups = claimed
            .tags
            .iter()
            .map(|(service, tag)| async move { (service, crate::image::pin_public(tag).await) });
        let mut pins = BTreeMap::new();
        for (service, found) in futures_util::future::join_all(lookups).await {
            match found {
                Ok(pinned) => {
                    pins.insert(service.clone(), pinned.as_str().to_owned());
                }
                Err(error) => {
                    return Ok(Err(Failure {
                        reason: format!("Couldn't pin {service}'s image to a digest: {error}"),
                        cause: error_chain::causes(&error),
                        same_again: false,
                    }));
                }
            }
        }
        let (deployment, runner) = (self.deployment.clone(), self.runner.clone());
        let runs = self
            .store_call(move |store| store.pin_tags(&deployment, &runner, &pins))
            .await?;
        for (service, ran) in runs {
            if let Some(pinned) = claimed.ran.get_mut(&service) {
                pinned.ran = ran;
            }
        }
        Ok(Ok(claimed))
    }

    async fn execute(
        &self,
        session: &Session,
        mut claimed: Claimed,
        targets: Vec<Target>,
        built: BTreeMap<ServiceName, BuildReceipt>,
        builder_of: &BTreeMap<ServiceName, ServiceName>,
    ) -> Result<DeploymentSummary, RpcError> {
        let deletes = claimed.deletes.clone();
        let closes = claimed.closes.clone();
        let pins = pins(&claimed.ran);
        for spec in &mut claimed.intent.target {
            if let Some(image) = pins.get(&spec.name) {
                spec.container.image.clone_from(image);
            }
        }
        let versions: Vec<_> = claimed
            .ran
            .values()
            .flat_map(|pinned| pinned.versions.iter().cloned())
            .collect();
        // A receipt an earlier run of these versions earned, before this one runs them.
        boxed(|| self.keep_admitted(session, &versions)).await;
        let scrub = Scrub::new(&claimed);
        let earlier = earlier(&targets);
        let mut rules = crate::deploy::RuleProofs::default();
        registry_proofs(&claimed, &mut rules);
        claimed
            .intent
            .options
            .signed
            .extend(rules.services().cloned());
        let mut source_built = BTreeMap::new();
        let mut rule_built = BTreeMap::new();
        let prepared = if targets.is_empty() && built.is_empty() {
            self.steps().start(StepName::Planning, None, now_ms());
            boxed(|| {
                self.renewing(session.plan(claimed.intent), || {
                    session.inner.cancel.cancel()
                })
            })
            .await
        } else {
            match boxed(|| self.build(session, &claimed, &targets, builder_of)).await? {
                Ok(mut receipts) => {
                    {
                        let mut steps = self.steps();
                        let at = steps.last_ended(StepName::Building).unwrap_or_else(now_ms);
                        steps.start(StepName::Planning, None, at);
                    }
                    receipts.extend(built);
                    source_built.extend(receipts.iter().filter_map(|(service, receipt)| {
                        Some((service.clone(), receipt.source.as_deref()?.clone()))
                    }));
                    rule_built.extend(receipts.iter().filter_map(|(service, receipt)| {
                        let built = receipt.rule_built.as_deref()?;
                        Some((
                            service.clone(),
                            ployz_store::VerifiedClaim {
                                claim: built.claim.clone(),
                                verified: built.verified,
                            },
                        ))
                    }));
                    rules = boxed(|| rule_proofs(session, &claimed, &receipts, self)).await;
                    registry_proofs(&claimed, &mut rules);
                    claimed
                        .intent
                        .options
                        .signed
                        .extend(rules.services().cloned());
                    boxed(|| self.prepare(session, claimed, targets, (receipts, pins))).await
                }
                Err(unbuilt) => return self.unbuilt(unbuilt).await,
            }
        };
        let prepared = match prepared {
            Ok(prepared) => {
                self.steps().end(StepName::Planning, None, now_ms());
                prepared
            }
            Err(unprepared) => return self.unprepared(&earlier, &deletes, unprepared).await,
        };
        let recorded = self
            .record(RunEvidence::Prepared(prepared.preview().clone()))
            .await;
        let standing = standing(read_of(&recorded));
        if matches!(standing, Standing::Cancel | Standing::Over(_)) {
            let _ = session.prune_images(prepared.prune_targets()).await;
        }
        match standing {
            Standing::Keep => {}
            Standing::Cancel => {
                return self
                    .not_executed("Cancelled before it executed".into())
                    .await;
            }
            Standing::Over(_) | Standing::Unread => return recorded,
        }
        if let Some(behind) = registry_rule_behind(session, &rules, prepared.preview()).await {
            return self.not_executed(behind.into()).await;
        }
        let log_id = self.deployment.as_str().parse().ok();
        let issued = rules.clone();
        let (acknowledge, switch_commit) = tokio::sync::oneshot::channel();
        let running = match prepared.confirm_approved(
            log_id,
            ImageCleanup::Auto,
            rules,
            versions.clone(),
            Some(switch_commit),
        ) {
            Ok(running) => running,
            Err(error) => return self.not_executed(Failure::from(&error)).await,
        };
        let outcome = boxed(|| {
            self.renewing(
                self.executing(session, &running, &scrub, Some(acknowledge)),
                || running.abort(),
            )
        })
        .await;
        let mut verified = issued.issued();
        verified.extend(rule_built);
        self.keep_verified(verified).await;
        self.keep_source_built(source_built).await;
        boxed(|| self.keep_admitted(session, &versions)).await;
        let (outcome, progress, mut warnings) = match outcome {
            Ok(outcome) => outcome,
            Err(error) => return boxed(|| self.runtime_failed(error)).await,
        };
        let (outcome, progress) = Box::pin(self.fail_on_stopped_replicas(
            session,
            &running,
            &scrub,
            &prepared.preview().operations,
            (outcome, progress),
        ))
        .await;
        let standing = self.standing().await;
        if matches!(standing, Standing::Cancel) {
            running.abort();
        }
        let recorded = match standing {
            Standing::Over(Over::Lost) => boxed(|| self.interrupted(outcome, progress)).await,
            // The store refuses the outcome, and nothing more is deleted.
            Standing::Over(Over::Ended) => {
                boxed(|| self.executed(outcome, progress, Vec::new())).await
            }
            Standing::Keep | Standing::Cancel | Standing::Unread => {
                // The last chance: the store takes most warnings only while the
                // Deployment runs.
                self.record_warnings(&mut warnings).await;
                let had_work = !prepared.preview().operations.is_empty()
                    || !deletes.is_empty()
                    || closes.is_some();
                let removed = if matches!(outcome, DeployOutcome::Success { .. })
                    && !running.cancel.is_cancelled()
                {
                    if !deletes.is_empty() || closes.is_some() {
                        // An old copy may still mount a Volume this deletes.
                        if let Err(error) = boxed(|| self.retired(&running, &mut warnings)).await {
                            return boxed(|| self.retirement_failed(error, warnings)).await;
                        }
                    }
                    // Deleting is never interrupted: a half-deleted set stays accepted.
                    boxed(|| {
                        let removal = async {
                            match &closes {
                                Some(namespace) => session.close_preview(namespace, deletes).await,
                                None => remove_volumes(session, deletes).await,
                            }
                        };
                        self.renewing(removal, || running.abort())
                    })
                    .await
                } else {
                    Vec::new()
                };
                if had_work {
                    match self.standing().await {
                        Standing::Keep | Standing::Unread => {
                            let at = now_ms();
                            self.step(StepName::CheckingIngress, None, at, false);
                            boxed(|| self.fill_ingress(session, prepared.preview.machine_names()))
                                .await;
                            self.step(StepName::CheckingIngress, None, now_ms(), true);
                        }
                        Standing::Cancel | Standing::Over(_) => {}
                    }
                }
                boxed(|| self.executed(outcome, progress, removed)).await
            }
        };
        boxed(|| self.finish_retirement(&running, recorded, warnings)).await
    }

    async fn runtime_failed(&self, error: RpcError) -> Result<DeploymentSummary, RpcError> {
        let _ = self
            .retry_store(|| self.record(RunEvidence::RuntimeFailed))
            .await;
        Err(error)
    }

    async fn retirement_failed(
        &self,
        mut error: RpcError,
        mut warnings: Vec<DeployWarning>,
    ) -> Result<DeploymentSummary, RpcError> {
        error.cause.extend(warnings.iter().map(ToString::to_string));
        self.record_warnings(&mut warnings).await;
        self.runtime_failed(error).await
    }

    fn pending_live_at(&self) -> std::sync::MutexGuard<'_, Option<i64>> {
        self.pending_live_at
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    async fn record_switch(&self, live_at: Option<i64>) -> Result<DeploymentSummary, RpcError> {
        if let Some(at) = live_at {
            self.pending_live_at().get_or_insert(at);
        }
        self.record(RunEvidence::Finishing { live_at }).await
    }

    async fn commit_switch(
        &self,
        at: i64,
        cancelled: &CancellationToken,
    ) -> Result<(crate::deploy::SwitchDecision, bool), RpcError> {
        use crate::deploy::SwitchDecision;

        self.until_lease(async {
            let mut poll = tokio::time::interval(CANCEL_POLL);
            poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    biased;
                    () = cancelled.cancelled() => {}
                    _ = poll.tick() => {}
                }
                // A cancellation can arrive while the blocking write is committing.
                // Always resolve that write before telling the executor whether to undo.
                match self.record_switch(Some(at)).await {
                    Ok(summary) if summary.live_at.is_some() && summary.status.claimed() => {
                        return Ok((
                            SwitchDecision::Committed,
                            summary.status == DeploymentStatus::Cancelling
                                || summary.cleanup == Some(ployz_store::CleanupStatus::Unconfirmed),
                        ));
                    }
                    Err(error)
                        if error
                            .details
                            .get("switch_cancelled")
                            .and_then(serde_json::Value::as_bool)
                            == Some(true) =>
                    {
                        *self.pending_live_at() = None;
                        return Ok((SwitchDecision::Refused, true));
                    }
                    Err(error)
                        if !cancelled.is_cancelled()
                            && !matches!(
                                error.code,
                                RpcErrorCode::Conflict | RpcErrorCode::NotFound
                            )
                            && self.over.latched() != Some(Over::Lost) =>
                    {
                        tracing::warn!(%error, "couldn't record Deployment evidence");
                    }
                    Err(error) => return Err(error),
                    Ok(_) => {
                        return Err(RpcError::unavailable(
                            "The Deployment no longer holds the traffic switch",
                        ));
                    }
                }
            }
        })
        .await?
    }

    async fn finish_retirement(
        &self,
        running: &super::RunningDeploy,
        recorded: Result<DeploymentSummary, RpcError>,
        mut warnings: Vec<DeployWarning>,
    ) -> Result<DeploymentSummary, RpcError> {
        if let Err(error) = self.retired(running, &mut warnings).await {
            return self.retirement_failed(error, warnings).await;
        }
        let finished = self
            .retry_store(|| {
                self.record(RunEvidence::Finished {
                    warnings: warnings.clone(),
                })
            })
            .await;
        if self.pending_live_at().is_some() {
            finished?;
            return Err(RpcError::internal(
                "Couldn't record the Deployment's traffic switch",
            ));
        }
        let recorded = recorded?;
        match finished {
            Ok(summary) => Ok(summary),
            Err(error) => {
                tracing::warn!(%error, "couldn't confirm the end of cleanup");
                let mut summary = recorded;
                summary.cleanup = Some(ployz_store::CleanupStatus::Unconfirmed);
                for warning in warnings {
                    let warning = DeploymentWarning::Deploy { warning };
                    if !summary.warnings.contains(&warning) {
                        summary.warnings.push(warning);
                    }
                }
                Ok(summary)
            }
        }
    }

    /// Wait out what the Deploy does after its Outcome, retiring the old copies and
    /// cleaning up images. Keep the warnings for the Finished record. After a
    /// successful join, a second wait returns at once.
    async fn retired(
        &self,
        running: &super::RunningDeploy,
        warnings: &mut Vec<DeployWarning>,
    ) -> Result<(), RpcError> {
        let mut renewed = tokio::time::interval_at(
            tokio::time::Instant::now() + Duration::from_secs(60),
            Duration::from_secs(60),
        );
        let mut poll =
            tokio::time::interval_at(tokio::time::Instant::now() + CANCEL_POLL, CANCEL_POLL);
        loop {
            let event = tokio::select! {
                biased;
                event = running.next() => event,
                _ = poll.tick(), if !running.cancel.is_cancelled() => {
                    let deployment = self.deployment.clone();
                    if self.store_call(move |store| store.cleanup_unconfirmed(&deployment)).await == Ok(true) {
                        running.abort();
                    }
                    continue;
                }
                _ = renewed.tick() => {
                    let _ = self.record(RunEvidence::Finishing { live_at: None }).await;
                    continue;
                }
            };
            let Some(event) = event else { break };
            match event {
                ployz_core::DeployEvent::Step {
                    name,
                    service,
                    at,
                    ended,
                } => {
                    self.step(name, service.as_ref(), at, ended);
                    if name == StepName::StoppingOld && !ended {
                        self.record_steps().await;
                    }
                }
                ployz_core::DeployEvent::Retired { .. } => self.record_steps().await,
                ployz_core::DeployEvent::Warning { warning } => warnings.push(warning),
                ployz_core::DeployEvent::Progress { .. }
                | ployz_core::DeployEvent::Outcome { .. }
                | ployz_core::DeployEvent::ImagesPruned { .. } => {}
            }
        }
        let _ = running.join_if_pending().await?;
        Ok(())
    }

    /// Record the steps that changed since the last record, after the Deployment ended
    /// too. A step write that fails only warns.
    async fn record_steps(&self) {
        let steps = self.steps().take_changed();
        if steps.is_empty() {
            return;
        }
        let deployment = self.deployment.clone();
        let recorded = self
            .store_call(move |store| store.record_steps(&deployment, &steps))
            .await;
        if let Err(error) = recorded {
            tracing::warn!(%error, "couldn't record the Deployment's steps");
        }
    }

    async fn fill_ingress(
        &self,
        session: &Session,
        machine_names: &BTreeMap<MachineId, ployz_core::MachineName>,
    ) {
        let filled = match session.client() {
            Ok(mut client) => {
                let message = ingress_failure_message(&client, machine_names);
                let stop = CancellationToken::new();
                self.renewing(crate::ingress::fill_slots(&mut client, &[], &stop), || {
                    stop.cancel()
                })
                .await
                .map_err(message)
            }
            Err(error) => Err(error_chain::row(&error)),
        };
        let evidence: Vec<_> = match filled {
            Ok(check) => (!check.repairs.is_empty())
                .then_some(RunEvidence::Ingress(check.repairs))
                .into_iter()
                .chain(
                    check
                        .unchecked
                        .into_iter()
                        .map(RunEvidence::IngressUnchecked),
                )
                .collect(),
            Err(cause) => vec![RunEvidence::IngressUnchecked(cause)],
        };
        for evidence in evidence {
            if let Err(error) = self.record(evidence).await {
                tracing::warn!(
                    code = error.code.as_str(),
                    error = error.message.as_str(),
                    "couldn't record what the Deploy did to ingress"
                );
            }
        }
    }

    /// Build every target at once and record each build's progress, log and receipt.
    /// Returns every receipt, or why they didn't all build once all of them ended: the
    /// ones that succeeded still count on a retry.
    async fn build(
        &self,
        session: &Session,
        claimed: &Claimed,
        targets: &[Target],
        builder_of: &BTreeMap<ServiceName, ServiceName>,
    ) -> Result<Result<BTreeMap<ServiceName, BuildReceipt>, Unbuilt>, RpcError> {
        let mut builds = Vec::new();
        let mut starts = Vec::new();
        let mut revokes = Vec::new();
        for (index, target) in targets.iter().enumerate() {
            let service = &target.service;
            let mut input = PreparationInput {
                deployment: for_build(&claimed.input, service)?,
                build_receipts: one(service, Some(receipts(claimed, service))),
                build_index: index,
                preferred_machine: match &target.build {
                    Build::Git {
                        preferred_machine, ..
                    } => *preferred_machine,
                    Build::Upload { .. } => None,
                },
                ..PreparationInput::default()
            };
            target.input(&mut input);
            let signed = (claimed.ran.get(service)).and_then(|pinned| {
                Some(SourceAuthority::Signed {
                    source: pinned.ran.source.clone()?,
                    versions: pinned.versions.clone(),
                })
            });
            let pinned = match &target.build {
                Build::Git { commit, .. } => {
                    ployz_core::authority::CommitSha::parse(commit.as_str()).ok()
                }
                Build::Upload { .. } => None,
            };
            let revoked = (signed.is_none() && pinned.is_some())
                .then(|| revoked_source(claimed, service))
                .flatten();
            let ruled = pinned.and_then(|pinned| {
                let (signed, rule) = (claimed.rules.iter())
                    .filter_map(|signed| Some((signed, signed.open().ok()?)))
                    .find(|(_, rule)| {
                        !rule.ended
                            && rule.service(service).is_some()
                            && rule.built_by(service) == service
                    })?;
                let rule_box = Box::new(signed.clone());
                if rule.preview.is_none() {
                    return Some(SourceAuthority::Rule {
                        rule: rule_box,
                        pinned,
                    });
                }
                let source = claimed
                    .sources
                    .iter()
                    .find(|source| source.service == *service)?;
                Some(SourceAuthority::Preview {
                    rule: rule_box,
                    pinned,
                    branch: source
                        .branch
                        .as_ref()
                        .map(ToString::to_string)
                        .unwrap_or_default(),
                    authority: claimed.authorities.get(service)?.clone(),
                })
            });
            let revoked = revoked.filter(|_| ruled.is_none());
            if let Some(authority) = signed.or(ruled) {
                input.source = Some(ployz_build::remote::SourceBuild {
                    namespace: claimed.intent.namespace.clone(),
                    service: service.clone(),
                    authority,
                    deployment: signed_deployment(&input.deployment, &claimed.input),
                    platforms: Vec::new(),
                    reader: self.readers.get(service).cloned(),
                });
            }
            starts.push(now_ms());
            let running = match session.build(input, None) {
                Ok(running) => running,
                Err(error) => return Err(stop_builds(&builds, error).await),
            };
            builds.push((target, running));
            revokes.push(revoked);
            if let Err(error) = self
                .report(service, BuildStatus::Building, None, String::new(), None)
                .await
            {
                return Err(stop_builds(&builds, error).await);
            }
        }
        let all = futures_util::future::join_all(builds.iter().zip(&starts).zip(&revokes).map(
            |(((target, running), started), revoked)| {
                self.follow(target, running, *started, revoked.as_deref())
            },
        ));
        let ended = self
            .renewing(all, || {
                for (_, running) in &builds {
                    running.abort();
                }
            })
            .await;
        let mut receipts = BTreeMap::new();
        let mut failed = Vec::new();
        let mut uploads = Vec::new();
        for (ended, (target, _)) in ended.into_iter().zip(&builds) {
            match ended? {
                Ok(receipt) => {
                    receipts.insert(target.service.clone(), receipt);
                }
                Err(error) => match needs_upload(&error) {
                    Some(services) => uploads.extend(services),
                    None => {
                        failed.push(format!("{}: {}", target.service, error_chain::row(&error)));
                        failed.extend(runners_failed(builder_of, &target.service));
                    }
                },
            }
        }
        // A new upload is the one fix a user can act on first.
        if !uploads.is_empty() {
            return Ok(Err(upload_needed(&earlier(targets), uploads)));
        }
        if !failed.is_empty() {
            return Ok(Err(Unbuilt::Failed(format!(
                "Build failed. {}",
                failed.join("; ")
            ))));
        }
        Ok(Ok(receipts))
    }

    /// Follow one build to its end, recording its progress and log as it goes.
    async fn follow(
        &self,
        target: &Target,
        running: &RunningBuild,
        started: i64,
        revoked: Option<&str>,
    ) -> Result<Result<BuildReceipt, RpcError>, RpcError> {
        let service = &target.service;
        // GitHub can't build uploaded source: the walk skips it, and says so when the
        // Build Order has it.
        let github_skipped = matches!(
            target.build,
            Build::Upload {
                github_skipped: true,
                ..
            }
        );
        let mut log = if github_skipped {
            "GitHub can't build uploaded source: it builds on your Servers\n".to_owned()
        } else {
            String::new()
        };
        let mut server = None;
        let mut queued = false;
        let mut flushed = tokio::time::Instant::now();
        loop {
            let next = if log.is_empty() {
                running.next().await
            } else {
                tokio::select! {
                    next = running.next() => next,
                    () = tokio::time::sleep_until(flushed + LOG_FLUSH) => {
                        // ponytail: a failed flush keeps the output for the next one.
                        if self
                            .report(service, BuildStatus::Building, None, log.clone(), server.clone())
                            .await
                            .is_ok()
                        {
                            log.clear();
                        }
                        flushed = tokio::time::Instant::now();
                        continue;
                    }
                }
            };
            let Some(event) = next else { break };
            build_stage(&mut self.steps(), service, (started, &mut queued), &event);
            if let Some(name) = event
                .pointer("/Selected/machine/name")
                .and_then(Value::as_str)
            {
                server = Some(name.to_owned());
            }
            log.push_str(&log_line(&event));
        }
        let (status, message, ended) = match running.finished().await {
            Ok(BuildOutcome::Built { receipt, reused }) => {
                let status = if reused {
                    BuildStatus::Reused
                } else {
                    BuildStatus::Built
                };
                (status, None, Ok(*receipt))
            }
            Ok(BuildOutcome::Queued) => {
                let error = RpcError::internal("No Server started the build");
                (
                    BuildStatus::Failed,
                    Some(error_chain::row(&error)),
                    Err(error),
                )
            }
            Err(error) => {
                let error = revoked_refusal(error, revoked);
                (
                    BuildStatus::Failed,
                    Some(error_chain::row(&error)),
                    Err(error),
                )
            }
        };
        build_ended(&mut self.steps(), service, started, ended.is_ok());
        self.report(service, status, message, log, server).await?;
        let receipt = match ended {
            Ok(receipt) => receipt,
            Err(error) => return Ok(Err(error)),
        };
        let recorded = serde_json::to_value(&receipt).expect("a build receipt is JSON");
        self.record(RunEvidence::Built(BTreeMap::from([(
            service.clone(),
            recorded,
        )])))
        .await?;
        Ok(Ok(receipt))
    }

    /// Prepare the Deployment with its built Services' fresh receipts, so preparation
    /// reuses their images and only delivers them. It reads no checkout: only a receipt
    /// whose image no longer runs everywhere its Service may be placed needs one, to
    /// rebuild from, and then preparation runs again with them.
    async fn prepare(
        &self,
        session: &Session,
        claimed: Claimed,
        targets: Vec<Target>,
        (receipts, pins): (
            BTreeMap<ServiceName, BuildReceipt>,
            BTreeMap<ServiceName, String>,
        ),
    ) -> Result<PreparedDeploy, Unprepared> {
        let input = |checkouts: bool| {
            let mut input = PreparationInput {
                deployment: claimed.input.clone(),
                build_receipts: receipts
                    .iter()
                    .map(|(service, receipt)| (service.clone(), vec![receipt.clone()]))
                    .collect(),
                pins: pins.clone(),
                ..PreparationInput::default()
            };
            for target in &targets {
                target.input(&mut input);
            }
            if !checkouts {
                input.sources.clear();
            }
            // A Service GitHub built keeps its pin, so its receipt's fingerprint matches.
            for source in &claimed.sources {
                if let Some(commit) = &source.commit
                    && input.build_receipts.contains_key(&source.service)
                {
                    input
                        .source_commits
                        .entry(source.service.clone())
                        .or_insert_with(|| commit.to_string());
                }
            }
            input
        };
        match self.prepare_from(session, &claimed, input(false)).await {
            Err(unprepared) if needs_upload(&unprepared.error).is_some() => {
                self.prepare_from(session, &claimed, input(true)).await
            }
            prepared => prepared,
        }
    }

    async fn prepare_from(
        &self,
        session: &Session,
        claimed: &Claimed,
        input: PreparationInput,
    ) -> Result<PreparedDeploy, Unprepared> {
        // Delivering images can outlast the lease: keep renewing it.
        let running: Running<PreparedDeploy, Unprepared> = session.prepare_with(
            input,
            claimed.intent.registry_logins.clone(),
            claimed.intent.options.runner(),
        )?;
        let delivering = async {
            while let Some(event) = running.next().await {
                delivery(&mut self.steps(), &event);
            }
        };
        let (prepared, ()) = self
            .renewing(
                futures_util::future::join(running.finished(), delivering),
                || running.abort(),
            )
            .await;
        prepared
    }

    /// Records a Deploy its preparation refused: the upload it needs, or nothing
    /// executed, kept with whether deploying the same thing again fails the same way.
    async fn unprepared(
        &self,
        earlier: &BTreeSet<ServiceName>,
        deletes: &[ployz_core::DockerVolumeId],
        unprepared: Unprepared,
    ) -> Result<DeploymentSummary, RpcError> {
        match needs_upload(&unprepared.error) {
            Some(services) => self.unbuilt(upload_needed(earlier, services)).await,
            None => {
                self.not_executed(Failure {
                    same_again: unprepared.same_again,
                    ..refused_before_deletes(&unprepared, deletes)
                })
                .await
            }
        }
    }

    /// Wait for `running`'s outcome, recording each Service once every one of its
    /// planned operations completed: a replaced Service reads Deployed at once, and
    /// stays so if this runner is lost before the outcome. It returns at the Outcome,
    /// before the old copies retire; [`Self::retired`] waits for those.
    async fn executing(
        &self,
        session: &Session,
        running: &super::RunningDeploy,
        scrub: &Scrub,
        mut acknowledge: Option<tokio::sync::oneshot::Sender<crate::deploy::SwitchDecision>>,
    ) -> Result<
        (
            DeployOutcome<ExecutionError>,
            Vec<ployz_store::ServerProgress>,
            Vec<DeployWarning>,
        ),
        RpcError,
    > {
        let mut confirmed = std::collections::BTreeSet::new();
        let mut tracker = RowTracker::default();
        let mut pending = Vec::new();
        // Numbers each row change as it is held, within this execution, so a batch
        // sent again is known as one.
        let exec = uuid::Uuid::new_v4().simple().to_string();
        let mut seq = 0;
        let mut done = Vec::new();
        let mut warnings = Vec::new();
        let mut stopped = BTreeMap::new();
        let mut reading = FuturesUnordered::new();
        let mut asked = BTreeSet::new();
        let mut awaiting: BTreeMap<
            (ServiceName, MachineId),
            (ContainerId, ployz_store::ServerProgress),
        > = BTreeMap::new();
        let mut latest = (Vec::new(), 0);
        let mut ended = None;
        let mut open = true;
        loop {
            let wake = tokio::select! {
                biased;
                event = running.next(), if open && ended.is_none() => match event {
                    Some(event) => Wake::Event(Box::new(event)),
                    None => {
                        open = false;
                        continue;
                    }
                },
                Some((container, read)) = reading.next(), if !reading.is_empty() => {
                    stopped.insert(container, read);
                    Wake::LogRead
                }
                else => break,
            };
            let (mut rows, sent) = match wake {
                Wake::LogRead => latest.clone(),
                Wake::Event(event) => match *event {
                    ployz_core::DeployEvent::Progress {
                        rows,
                        live_at,
                        sent_ms,
                        ..
                    } => {
                        if let Some(at) = live_at {
                            self.flush(&mut pending, &done, &mut confirmed).await;
                            let (decision, cancel) = self
                                .commit_switch(at, &running.cancel)
                                .await
                                .inspect_err(|_| {
                                    if self.over.latched() == Some(Over::Lost) {
                                        running.abort();
                                    }
                                })?;
                            if cancel {
                                running.abort();
                            }
                            if let Some(acknowledge) = acknowledge.take() {
                                let _ = acknowledge.send(decision);
                            }
                        }
                        (rows, sent_ms.unwrap_or_else(now_ms))
                    }
                    ployz_core::DeployEvent::Step {
                        name,
                        service,
                        at,
                        ended,
                    } => {
                        self.step(name, service.as_ref(), at, ended);
                        if !running.behind() {
                            self.flush(&mut pending, &done, &mut confirmed).await;
                        }
                        continue;
                    }
                    ployz_core::DeployEvent::Warning { warning } => {
                        warnings.push(warning);
                        self.record_warnings(&mut warnings).await;
                        continue;
                    }
                    ployz_core::DeployEvent::Outcome { outcome, .. } => {
                        self.flush(&mut pending, &done, &mut confirmed).await;
                        if let Err(error) =
                            self.record(RunEvidence::Finishing { live_at: None }).await
                        {
                            tracing::warn!(%error, "couldn't record the start of cleanup");
                        }
                        ended = Some(outcome);
                        continue;
                    }
                    ployz_core::DeployEvent::ImagesPruned { .. }
                    | ployz_core::DeployEvent::Retired { .. } => continue,
                },
            };
            latest = (rows.clone(), sent);
            self.record_warnings(&mut warnings).await;
            let client = session.client().ok();
            let mut unread = Vec::new();
            if client.is_some() {
                for row in &mut rows {
                    if let ployz_core::OperationStatus::Failed { error } = &mut row.status {
                        fill_last_run(error, &stopped);
                        if let Some(container) = unread_stop(error, &stopped) {
                            unread.push((row.machine_id, container));
                        }
                    }
                }
            }
            let changes = tracker.changes(&rows);
            let at = sent / 1000;
            for mut row in changes {
                let container = tracker.container(&row);
                if let (RowState::Failed { log: Some(log), .. }, Some(container), Some(_)) =
                    (&mut row.state, container, &client)
                {
                    match stopped.get(&container) {
                        Some((read, _)) => *log = read.clone(),
                        None => unread.push((row.machine, container)),
                    }
                }
                row.at = Some(at);
                seq += 1;
                row.exec = Some(exec.clone());
                row.seq = Some(seq);
                awaiting.remove(&(row.service.clone(), row.machine));
                if let Some(container) = container.filter(|container| {
                    !stopped.contains_key(container)
                        && matches!(row.state, RowState::Failed { log: Some(_), .. })
                }) {
                    awaiting.insert((row.service.clone(), row.machine), (container, row.clone()));
                }
                pending.push(row);
            }
            let mut filled = Vec::new();
            for (key, (waits_on, row)) in &mut awaiting {
                let Some(container) = tracker.container(row) else {
                    continue;
                };
                if container != *waits_on {
                    *waits_on = container;
                    unread.push((key.1, container));
                }
                if stopped.contains_key(&container) {
                    filled.push(key.clone());
                }
            }
            for key in filled {
                let Some((container, mut row)) = awaiting.remove(&key) else {
                    continue;
                };
                if let (RowState::Failed { log: Some(log), .. }, Some((read, _))) =
                    (&mut row.state, stopped.get(&container))
                {
                    *log = read.clone();
                }
                seq += 1;
                row.seq = Some(seq);
                pending.push(row);
            }
            if let Some(client) = &client {
                for (machine, container) in unread {
                    if asked.insert(container) {
                        let client = client.clone();
                        reading.push(async move {
                            let read = self.failed_log(&client, scrub, machine, container).await;
                            (container, read)
                        });
                    }
                }
            }
            let mut completed: BTreeMap<&ServiceName, bool> = BTreeMap::new();
            for row in &rows {
                if let Some(service) = &row.service_name {
                    *completed.entry(service).or_insert(true) &=
                        matches!(row.status, ployz_core::OperationStatus::Completed);
                }
            }
            done = completed
                .into_iter()
                .filter(|(_, done)| *done)
                .map(|(service, _)| service.clone())
                .collect();
            if ended.is_some() || !running.behind() {
                self.flush(&mut pending, &done, &mut confirmed).await;
            }
        }
        self.flush(&mut pending, &done, &mut confirmed).await;
        let mut outcome = match ended {
            Some(outcome) => outcome,
            None => running.finished().await?,
        };
        if let (DeployOutcome::Failed { failed, .. }, Ok(client)) = (&mut outcome, session.client())
        {
            let (machine, error) = match failed {
                FailedOperation::Operation { operation, error } => (operation.machine_id(), error),
                FailedOperation::Replacement {
                    operation, error, ..
                } => (operation.machine_id, error),
            };
            if let Some(container) = unread_stop(error, &stopped) {
                let read = self.failed_log(&client, scrub, machine, container).await;
                stopped.insert(container, read);
            }
            fill_last_run(error, &stopped);
        }
        Ok((outcome, pending, warnings))
    }

    /// Record the row changes held in `pending`, in the order they happened, then
    /// confirm each Service of `done` not yet `confirmed`. A refused record keeps
    /// them for the next.
    async fn flush(
        &self,
        pending: &mut Vec<ployz_store::ServerProgress>,
        done: &[ServiceName],
        confirmed: &mut std::collections::BTreeSet<ServiceName>,
    ) {
        if !pending.is_empty()
            && self
                .record(RunEvidence::Progress(pending.clone()))
                .await
                .is_ok()
        {
            pending.clear();
        }
        let new: Vec<ServiceName> = done
            .iter()
            .filter(|service| !confirmed.contains(*service))
            .cloned()
            .collect();
        if new.is_empty() {
            return;
        }
        // ponytail: a refused record leaves these to the outcome, which confirms them too.
        if self
            .record(RunEvidence::Confirmed(new.clone()))
            .await
            .is_ok()
        {
            confirmed.extend(new);
        }
    }

    /// Record each held warning, keeping the ones the store refused for the next try.
    /// The store keeps a warning once, so a retry after a lost reply changes nothing.
    async fn record_warnings(&self, warnings: &mut Vec<DeployWarning>) {
        let mut unrecorded = Vec::new();
        for warning in warnings.drain(..) {
            match self.record(RunEvidence::Warned(warning.clone())).await {
                Ok(_) => {}
                Err(error) => {
                    tracing::warn!(
                        code = error.code.as_str(),
                        error = error.message.as_str(),
                        "couldn't record a Deploy warning; retrying later"
                    );
                    unrecorded.push(warning);
                }
            }
        }
        *warnings = unrecorded;
    }

    async fn connecting<T, E>(
        &self,
        work: impl std::future::Future<Output = Result<T, E>>,
    ) -> Result<Option<T>, E> {
        tokio::pin!(work);
        let mut poll = tokio::time::interval(CANCEL_POLL);
        loop {
            tokio::select! {
                biased;
                _ = self.until_lease(std::future::pending::<()>()) => return Ok(None),
                _ = poll.tick() => match self.standing().await {
                    Standing::Keep | Standing::Unread => {}
                    Standing::Cancel | Standing::Over(_) => return Ok(None),
                },
                done = &mut work => return done.map(Some),
            }
        }
    }

    /// Await `work` while renewing this runner's lease on the Deployment; a cancel, or
    /// the store no longer holding the run, calls `abort`.
    async fn renewing<T>(&self, work: impl std::future::Future<Output = T>, abort: impl Fn()) -> T {
        tokio::pin!(work);
        let mut poll = tokio::time::interval(CANCEL_POLL);
        let mut expired = false;
        loop {
            tokio::select! {
                biased;
                _ = self.until_lease(std::future::pending::<()>()), if !expired => {
                    expired = true;
                    abort();
                }
                done = &mut work => return done,
                _ = poll.tick(), if !expired => match self.standing().await {
                    Standing::Keep | Standing::Unread => {}
                    Standing::Cancel | Standing::Over(_) => abort(),
                },
            }
        }
    }

    async fn report(
        &self,
        service: &ServiceName,
        status: BuildStatus,
        message: Option<String>,
        log: String,
        server: Option<String>,
    ) -> Result<DeploymentSummary, RpcError> {
        self.record(RunEvidence::Build(BuildReport {
            service: service.clone(),
            status,
            message,
            log,
            server,
        }))
        .await
    }

    async fn unbuilt(&self, unbuilt: Unbuilt) -> Result<DeploymentSummary, RpcError> {
        match unbuilt {
            Unbuilt::Failed(reason) => self.not_executed(reason.into()).await,
            Unbuilt::UploadNeeded(services) => {
                self.record(RunEvidence::UploadNeeded(services)).await
            }
        }
    }

    /// Records what ran before the store set the Deployment Unknown: Interrupted is the
    /// one outcome it takes from the run then.
    async fn interrupted(
        &self,
        outcome: DeployOutcome<ExecutionError>,
        progress: Vec<ployz_store::ServerProgress>,
    ) -> Result<DeploymentSummary, RpcError> {
        self.record(RunEvidence::Executed {
            progress,
            outcome: Box::new(interrupted(outcome)),
            removed: Vec::new(),
        })
        .await
    }

    /// Record what executing did. The store refuses any outcome but Interrupted from a
    /// run it set Unknown, so a refused one is sent again as Interrupted. Its other
    /// refusals turn on what it holds, not on the outcome sent, so the resend meets them
    /// again. The one exception changes nothing: a store that already holds this same
    /// Interrupted outcome accepts the resend as a replay. Not when the run tried to
    /// delete a Volume: the store reads an Interrupted outcome's removed Volumes as never
    /// attempted, and the refusal claims nothing.
    async fn executed(
        &self,
        outcome: DeployOutcome<ExecutionError>,
        progress: Vec<ployz_store::ServerProgress>,
        removed: Vec<ployz_core::VolumeRemoval>,
    ) -> Result<DeploymentSummary, RpcError> {
        let deleted = removed
            .iter()
            .any(|removal| !matches!(removal.outcome, ployz_core::VolumeRemovalOutcome::Omitted));
        let cancelled = matches!(
            &outcome,
            DeployOutcome::Failed {
                failed: ployz_core::FailedOperation::Operation { error, .. }
                    | ployz_core::FailedOperation::Replacement { error, .. },
                ..
            } if error.cancelled()
        );
        let evidence = RunEvidence::Executed {
            progress: progress.clone(),
            outcome: Box::new(outcome.clone()),
            removed,
        };
        let mut recorded = self.record(evidence.clone()).await;
        if recorded.is_err() && cancelled && self.pending_live_at().take().is_some() {
            recorded = self.record(evidence).await;
        }
        match recorded {
            Err(refused) if refused.code == RpcErrorCode::Conflict && !deleted => {
                self.interrupted(outcome, progress).await.or(Err(refused))
            }
            recorded => recorded,
        }
    }

    async fn fail_on_stopped_replicas(
        &self,
        session: &Session,
        running: &super::RunningDeploy,
        scrub: &Scrub,
        operations: &[ployz_core::OperationRow],
        (outcome, mut progress): (
            DeployOutcome<ExecutionError>,
            Vec<ployz_store::ServerProgress>,
        ),
    ) -> (
        DeployOutcome<ExecutionError>,
        Vec<ployz_store::ServerProgress>,
    ) {
        let Ok(client) = session.client() else {
            return (outcome, progress);
        };
        let DeployOutcome::Success {
            mut completed,
            services,
        } = outcome
        else {
            return (outcome, progress);
        };
        let replicas = running.started_replicas();
        let observed =
            futures_util::future::join_all(replicas.iter().map(|replica| {
                super::inspect_container(&client, replica.machine, replica.container)
            }))
            .await;
        let mut stopped = Vec::new();
        for (replica, details) in replicas.into_iter().zip(observed) {
            let Some(details) = details else {
                tracing::warn!(
                    service = %replica.service,
                    machine = %replica.machine,
                    container = %replica.container,
                    "couldn't check a new replica as the deploy finished"
                );
                continue;
            };
            let stopped_now = matches!(
                details.container.runtime,
                ContainerRuntimeObservation::Exited { .. }
                    | ContainerRuntimeObservation::Restarting
                    | ContainerRuntimeObservation::Dead
            );
            if stopped_now
                && !stopped
                    .iter()
                    .any(|(seen, _): &(crate::deploy::StartedReplica, _)| {
                        seen.machine == replica.machine && seen.service == replica.service
                    })
            {
                stopped.push((replica, details));
            }
        }
        let tails = futures_util::future::join_all(stopped.iter().map(|(replica, details)| {
            self.log_of(&client, scrub, replica.machine, details.clone())
        }))
        .await;
        let mut failed = None;
        for ((replica, details), (log, last_run)) in stopped.into_iter().zip(tails) {
            let observation = details.container.runtime.clone();
            let error = ExecutionError::Health {
                container_id: replica.container,
                failure: HealthFailure::Runtime {
                    observation,
                    last_check: None,
                },
                out_of_memory: None,
                last_run: Some(last_run),
                departing: None,
            };
            let Failure { reason, cause, .. } =
                Failure::on(&error, operations, Some(replica.machine));
            progress.push(ployz_store::ServerProgress {
                service: replica.service.clone(),
                machine: replica.machine,
                server: operations
                    .iter()
                    .find(|row| row.machine_id == replica.machine)
                    .and_then(|row| row.machine_name.as_ref())
                    .map_or_else(|| replica.machine.to_string(), ToString::to_string),
                state: RowState::Failed {
                    reason,
                    cause,
                    step: Some(ployz_store::FailedAt::Health),
                    log: Some(log),
                    unanswered: false,
                    out_of_memory: None,
                    stopped_by: ployz_store::StoppedBy::Nothing,
                },
                stopped: false,
                at: Some(now_ms() / 1000),
                exec: None,
                seq: None,
            });
            if failed.is_none() {
                failed = completed
                    .iter()
                    .position(|operation| {
                        let made_it = match (operation, replica.replaces) {
                            (DeployOperation::RunContainer { .. }, None) => true,
                            (DeployOperation::ReplaceContainer(replacement), Some(old)) => {
                                replacement.old_container_id == old
                            }
                            _ => false,
                        };
                        made_it
                            && operation.machine_id() == replica.machine
                            && operation.service_name() == Some(&replica.service)
                    })
                    .map(|index| (index, error));
            }
        }
        let Some((index, error)) = failed else {
            return (
                DeployOutcome::Success {
                    completed,
                    services,
                },
                progress,
            );
        };
        let operation = completed.remove(index);
        (
            DeployOutcome::Failed {
                completed,
                failed: FailedOperation::Operation { operation, error },
                unexecuted: Vec::new(),
                services,
            },
            progress,
        )
    }

    async fn not_executed(&self, failure: Failure) -> Result<DeploymentSummary, RpcError> {
        self.record(RunEvidence::NotExecuted(failure)).await
    }

    /// The failed Container's scrubbed tail, and the run Docker says it ended: its exit code
    /// from inspect, read before the Container is removed. The code the Machine saw when it
    /// judged a restarting Container, which Docker stops showing once it runs again, wins in
    /// `fill_last_run`.
    async fn failed_log(
        &self,
        client: &Client,
        scrub: &Scrub,
        machine: MachineId,
        container: ContainerId,
    ) -> (LogText, LastRun) {
        let Some(details) = super::inspect_container(client, machine, container).await else {
            return (
                LogText::Withheld {
                    why: Withheld::NoSecretContext,
                },
                LastRun::default(),
            );
        };
        self.log_of(client, scrub, machine, details).await
    }

    /// [`Self::failed_log`] from what an inspect already read.
    async fn log_of(
        &self,
        client: &Client,
        scrub: &Scrub,
        machine: MachineId,
        details: ployz_core::ContainerDetails,
    ) -> (LogText, LastRun) {
        let container = details.container.container_id;
        let withheld = |why| (LogText::Withheld { why }, LastRun::default());
        let exit_code = match details.container.runtime {
            ContainerRuntimeObservation::Exited { code } => Some(code),
            ContainerRuntimeObservation::Restarting
            | ContainerRuntimeObservation::Running { .. } => details.last_exit_code,
            ContainerRuntimeObservation::Created
            | ContainerRuntimeObservation::Paused
            | ContainerRuntimeObservation::Removing
            | ContainerRuntimeObservation::Dead
            | ContainerRuntimeObservation::Unknown { .. } => None,
        };
        let Some(env) = details.environment else {
            return withheld(Withheld::NoSecretContext);
        };
        let Ok(mut names) = self.sealed_names(&scrub.environment).await else {
            return withheld(Withheld::NoSecretContext);
        };
        names.extend(scrub.sealed_at_claim.iter().cloned());
        let Some(tail) = super::tail_frames(client, machine, container).await else {
            return (
                LogText::Withheld {
                    why: Withheld::Unanswered,
                },
                LastRun {
                    exit_code,
                    last_line: None,
                },
            );
        };
        match self.settled_sealed_names(&scrub.environment, names).await {
            Some(names) => {
                let (text, last_line) = tail.scrubbed(&scrub.values(&names, env));
                (
                    text,
                    LastRun {
                        exit_code,
                        last_line,
                    },
                )
            }
            None => (
                LogText::Withheld {
                    why: Withheld::NoSecretContext,
                },
                LastRun {
                    exit_code,
                    last_line: None,
                },
            ),
        }
    }

    /// `names` grown by every name Sealed since they were read, once a read adds none.
    /// None when the set still grows after `SEALED_REREADS` reads, or the Store does not
    /// answer: the tail was read under names that may be stale, so it is withheld.
    async fn settled_sealed_names(
        &self,
        environment: &EnvironmentId,
        mut names: BTreeSet<String>,
    ) -> Option<BTreeSet<String>> {
        for _ in 0..=SEALED_REREADS {
            let fresh = self.sealed_names(environment).await.ok()?;
            if fresh.is_subset(&names) {
                return Some(names);
            }
            names.extend(fresh);
        }
        None
    }

    async fn sealed_names(
        &self,
        environment: &EnvironmentId,
    ) -> Result<BTreeSet<String>, RpcError> {
        let environment = environment.clone();
        self.store_call(move |store| store.sealed_names(&environment))
            .await
    }

    /// Start or end step `name` at `at`, as the Deploy reported it.
    fn step(&self, name: StepName, service: Option<&ServiceName>, at: i64, ended: bool) {
        let mut steps = self.steps();
        if ended {
            steps.end(name, service, at);
        } else {
            steps.start(name, service, at);
        }
    }

    fn steps(&self) -> std::sync::MutexGuard<'_, Steps> {
        self.steps
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn acknowledge_lease(&self, until: i64) {
        self.lease.acknowledge(until);
    }

    #[cfg(test)]
    fn lease_deadline(&self) -> Option<tokio::time::Instant> {
        self.lease.deadline()
    }

    async fn until_lease<T>(
        &self,
        work: impl std::future::Future<Output = T>,
    ) -> Result<T, RpcError> {
        self.lease.wait(work).await.inspect_err(|_| {
            self.over.settle(Read::Unknown);
        })
    }

    async fn store_call<T: Send + 'static>(
        &self,
        work: impl FnOnce(&ConfigStore) -> Result<T, RpcError> + Send + 'static,
    ) -> Result<T, RpcError> {
        self.until_lease(super::store_call(&self.store, work))
            .await?
    }

    async fn retry_store<T, F>(&self, mut write: impl FnMut() -> F) -> Result<T, RpcError>
    where
        F: std::future::Future<Output = Result<T, RpcError>>,
    {
        self.until_lease(async {
            let mut poll = tokio::time::interval(CANCEL_POLL);
            poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                poll.tick().await;
                match write().await {
                    Err(error)
                        if !matches!(
                            error.code,
                            RpcErrorCode::Conflict | RpcErrorCode::NotFound
                        ) =>
                    {
                        tracing::warn!(%error, "couldn't record Deployment evidence");
                    }
                    recorded => return recorded,
                }
            }
        })
        .await?
    }

    /// Record `evidence`, after the steps that changed since the last record.
    async fn record(&self, evidence: RunEvidence) -> Result<DeploymentSummary, RpcError> {
        let (deployment, runner) = (self.deployment.clone(), self.runner.clone());
        if matches!(evidence, RunEvidence::Finished { .. }) {
            self.steps().end(StepName::Recording, None, now_ms());
        }
        let steps = if matches!(evidence, RunEvidence::Finishing { live_at: Some(_) }) {
            Vec::new()
        } else {
            self.steps().take_changed()
        };
        let pending_live_at = if matches!(evidence, RunEvidence::Alive) {
            None
        } else {
            *self.pending_live_at()
        };
        let recorded = self
            .store_call(move |store| {
                if !steps.is_empty()
                    && let Err(error) = store.record_steps(&deployment, &steps)
                {
                    tracing::warn!(%error, "couldn't record the Deployment's steps");
                }
                store.record_with_live_at(&deployment, &runner, evidence, pending_live_at)
            })
            .await;
        recorded.map(|(summary, lease)| {
            if let Some(until) = lease {
                self.acknowledge_lease(until);
            }
            if summary.live_at.is_some() {
                *self.pending_live_at() = None;
            }
            summary
        })
    }

    /// Renew this runner's lease on the Deployment and read what the run may do. Once a
    /// read found the store no longer holding the run, it reads nothing more and says
    /// the same: a read that fails after a takeover still leaves the run lost.
    async fn standing(&self) -> Standing {
        if let Some(over) = self.over.latched() {
            return Standing::Over(over);
        }
        let recorded = self.record(RunEvidence::Alive).await;
        self.over
            .latched()
            .map_or_else(|| self.over.settle(read_of(&recorded)), Standing::Over)
    }
}

/// Move one build's steps on with `event`, one of its progress frames. Its upload
/// starts with the build, or once a Build Machine admits it after queueing.
fn build_stage(
    steps: &mut Steps,
    service: &ServiceName,
    (started, queued): (i64, &mut bool),
    event: &Value,
) {
    let at = now_ms();
    let service = Some(service);
    match event.pointer("/Build/Stage").and_then(Value::as_str) {
        Some("Queued") => *queued = true,
        Some("Upload") => steps.start(
            StepName::Uploading,
            service,
            if *queued { at } else { started },
        ),
        Some("Preparation") => {
            steps.end(StepName::Uploading, service, at);
            steps.start(StepName::StartingBuilder, service, at);
        }
        Some("Building") => {
            steps.end(StepName::Uploading, service, at);
            steps.end(StepName::StartingBuilder, service, at);
            steps.start(StepName::Building, service, at);
        }
        _ => {}
    }
}

/// End one build's steps. A build that reused an image builds from its start to its
/// end; a failed one stays open in the step it failed in.
fn build_ended(steps: &mut Steps, service: &ServiceName, started: i64, built: bool) {
    let at = now_ms();
    let service = Some(service);
    let stages = [
        StepName::Uploading,
        StepName::StartingBuilder,
        StepName::Building,
    ];
    if !stages.iter().any(|stage| steps.started(*stage, service)) {
        steps.start(StepName::Building, service, started);
    }
    if built {
        for stage in stages {
            steps.end(stage, service, at);
        }
    }
}

/// Move a Service's image delivery on with `event`, one of preparation's progress
/// frames: from sending it until its Machines have it. Planning ends at the first send.
fn delivery(steps: &mut Steps, event: &Value) {
    let at = now_ms();
    let service = |pointer| {
        event
            .pointer(pointer)
            .and_then(Value::as_str)
            .and_then(|name| name.parse::<ServiceName>().ok())
    };
    if let Some(service) = service("/Sending/service") {
        steps.end(StepName::Planning, None, at);
        steps.start(StepName::DeliveringImage, Some(&service), at);
    } else if let Some(service) = service("/Delivered/service") {
        steps.end(StepName::DeliveringImage, Some(&service), at);
    }
}

/// `outcome` as the store's takeover left it: what completed stays completed, and
/// everything else, including the operation the abort stopped, was not executed.
fn interrupted(outcome: DeployOutcome<ExecutionError>) -> DeployOutcome<ExecutionError> {
    match outcome {
        DeployOutcome::Success {
            completed,
            services,
        } => DeployOutcome::Interrupted {
            completed,
            unexecuted: Vec::new(),
            services,
        },
        DeployOutcome::Failed {
            completed,
            failed,
            mut unexecuted,
            services,
        } => {
            let stopped = match failed {
                FailedOperation::Operation { operation, .. } => operation,
                FailedOperation::Replacement { operation, .. } => {
                    DeployOperation::ReplaceContainer(operation)
                }
            };
            unexecuted.insert(0, stopped);
            DeployOutcome::Interrupted {
                completed,
                unexecuted,
                services,
            }
        }
        DeployOutcome::Interrupted {
            completed,
            unexecuted,
            services,
        } => DeployOutcome::Interrupted {
            completed,
            unexecuted,
            services,
        },
    }
}

async fn stop_builds(builds: &[(&Target, RunningBuild)], mut error: RpcError) -> RpcError {
    for (_, running) in builds {
        running.abort();
    }
    let settled = futures_util::future::join_all(builds.iter().map(|(target, running)| async {
        running
            .finished()
            .await
            .err()
            .map(|error| serde_json::json!({ "service": target.service, "error": error }))
    }))
    .await;
    let cleanup: Vec<_> = settled.into_iter().flatten().collect();
    if !cleanup.is_empty() {
        let mut details = match error.details {
            Value::Object(details) => details,
            Value::Null => serde_json::Map::new(),
            original @ (Value::Bool(_) | Value::Number(_) | Value::String(_) | Value::Array(_)) => {
                serde_json::Map::from_iter([("original".into(), original)])
            }
        };
        details.insert("build_cleanup".into(), Value::Array(cleanup));
        error.details = Value::Object(details);
    }
    error
}

/// What to build on the Servers, and the images GitHub already built, by Service.
/// A build GitHub failed, or one whose walk leaves the Servers out, fails them all.
fn targets(
    claimed: &Claimed,
    sources: Sources,
    builder_of: &BTreeMap<ServiceName, ServiceName>,
) -> Result<(Vec<Target>, BTreeMap<ServiceName, BuildReceipt>), Unbuilt> {
    let mut targets = Vec::new();
    let mut built = BTreeMap::new();
    let mut failed = Vec::new();
    for source in &claimed.sources {
        match (
            source.status,
            receipts(claimed, &source.service).into_iter().next(),
        ) {
            (Some(BuildStatus::Built | BuildStatus::Reused), Some(receipt)) => {
                built.insert(source.service.clone(), receipt);
                continue;
            }
            (Some(BuildStatus::Failed), _) => {
                let why = source.message.as_deref().unwrap_or("its build failed");
                failed.push(format!("{}: {why}", source.service));
                failed.extend(runners_failed(builder_of, &source.service));
                continue;
            }
            _ => {}
        }
        if !source.builders.contains(&Builder::Servers) {
            let why = source.message.as_deref().unwrap_or_default();
            failed.push(format!(
                "{}: {}",
                source.service,
                error_chain::then_sentence(why, "No other Builder in your Build Order can take it")
            ));
            failed.extend(runners_failed(builder_of, &source.service));
            continue;
        }
        let (Some(commit), Some(checkout)) =
            (&source.commit, sources.checkouts.get(&source.service))
        else {
            return Err(Unbuilt::Failed(format!(
                "{} has no source at a pinned commit",
                source.service
            )));
        };
        targets.push(Target {
            service: source.service.clone(),
            build: Build::Git {
                commit: commit.clone(),
                checkout: checkout.clone(),
                preferred_machine: source.preferred_machine,
            },
        });
    }
    if !failed.is_empty() {
        return Err(Unbuilt::Failed(format!(
            "Build failed. {}",
            failed.join("; ")
        )));
    }
    let missing: Vec<ServiceName> = claimed
        .uploads
        .iter()
        .filter(|(_, digest)| digest.is_none())
        .map(|(service, _)| service.clone())
        .collect();
    if !missing.is_empty() {
        return Err(Unbuilt::UploadNeeded(missing));
    }
    let carried = claimed
        .deployment
        .upload
        .as_ref()
        .map(|upload| &upload.digest);
    targets.extend(claimed.uploads.iter().filter_map(|(service, digest)| {
        let digest = digest.as_ref()?;
        let earlier = carried != Some(digest);
        Some(Target {
            service: service.clone(),
            build: Build::Upload {
                digest: digest.clone(),
                source: if earlier {
                    None
                } else {
                    sources.upload.clone()
                },
                earlier,
                github_skipped: claimed.build_order.contains(&Builder::Github),
            },
        })
    }));
    Ok((targets, built))
}

fn runners_failed(
    builder_of: &BTreeMap<ServiceName, ServiceName>,
    service: &ServiceName,
) -> Vec<String> {
    builder_of
        .iter()
        .filter(|(_, from)| *from == service)
        .map(|(name, _)| format!("{name}: runs {service}'s image, which didn't build"))
        .collect()
}

async fn rule_proofs(
    session: &Session,
    claimed: &Claimed,
    receipts: &BTreeMap<ServiceName, BuildReceipt>,
    run: &Run,
) -> crate::deploy::RuleProofs {
    let mut proofs = built_proofs(session, claimed, receipts, run).await;
    for rule in claimed.rules.iter().filter_map(|signed| signed.open().ok()) {
        proofs.share(&rule);
    }
    proofs
}

fn naming<'a>(
    claimed: &'a Claimed,
    service: &ServiceName,
) -> Option<(
    &'a ployz_core::authority::Signed<ployz_core::authority::AutoDeployRule>,
    ployz_core::authority::AutoDeployRule,
)> {
    let names = (claimed.rules.iter())
        .filter_map(|signed| Some((signed, signed.open().ok()?)))
        .filter(|(_, rule)| rule.service(service).is_some());
    let (live, ended): (Vec<_>, Vec<_>) = names.partition(|(_, rule)| !rule.ended);
    live.into_iter().next().or_else(|| ended.into_iter().last())
}

async fn built_proofs(
    session: &Session,
    claimed: &Claimed,
    receipts: &BTreeMap<ServiceName, BuildReceipt>,
    run: &Run,
) -> crate::deploy::RuleProofs {
    use ployz_core::authority::{
        BuildClaim, BuildStage, BuiltImageDigest, CommitSha, KeptRule, PolicyDigest, RuleEvidence,
        RuleProof,
    };
    let mut proofs = crate::deploy::RuleProofs::default();
    for (service, receipt) in receipts {
        let Some(built) = &receipt.rule_built else {
            continue;
        };
        if let Some(signed) = (claimed.rules.iter()).find(|signed| {
            signed
                .open()
                .is_ok_and(|rule| rule.rule == built.claim.rule)
        }) {
            proofs.insert(
                service.clone(),
                KeptRule::built(RuleProof {
                    rule: signed.clone(),
                    evidence: RuleEvidence::Verified(built.verified),
                    claim: Some(built.claim.clone()),
                    reader: None,
                }),
            );
        }
    }
    for (service, kept) in &claimed.verified {
        if proofs.contains(service) {
            continue;
        }
        let Some(signed) = (claimed.rules.iter())
            .find(|signed| signed.open().is_ok_and(|rule| rule.rule == kept.claim.rule))
        else {
            continue;
        };
        let runs = receipts
            .get(service)
            .and_then(|receipt| BuiltImageDigest::parse(&receipt.image.reference).ok());
        if matches!(kept.claim.stage, BuildStage::Built { image, .. } if Some(image) == runs) {
            proofs.insert(
                service.clone(),
                KeptRule::built(RuleProof {
                    rule: signed.clone(),
                    evidence: RuleEvidence::Verified(kept.verified),
                    claim: Some(kept.claim.clone()),
                    reader: None,
                }),
            );
        }
    }
    // An image this Deployment reuses without its own evidence carries what a Server
    // issued for it under the rule's current generation, as a drain's copy does, and
    // needs no token or branch head. With none, its build's token below proves it.
    for (service, receipt) in receipts {
        let Ok(image) = BuiltImageDigest::parse(&receipt.image.reference) else {
            continue;
        };
        if proofs.contains(service) {
            continue;
        }
        let (deployment, namespace, name) = (
            run.deployment.clone(),
            claimed.intent.namespace.clone(),
            service.clone(),
        );
        match run
            .store_call(move |store| store.verified_proof(&deployment, (&namespace, &name), image))
            .await
        {
            Ok(Some(proof)) => proofs.insert(service.clone(), KeptRule::built(proof)),
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(%error, %service, "could not read a reused image's verified build")
            }
        }
    }
    if claimed.image_tokens.is_empty() {
        return proofs;
    }
    let contract = match session.about().await {
        Ok(contract) => contract,
        Err(error) => {
            tracing::warn!(%error, "could not read the Cluster's keys for a rule's proof");
            return proofs;
        }
    };
    let (Some(ployz_core::Sealing::Held { public_key }), Some(attest)) =
        (contract.sealing, contract.attest)
    else {
        return proofs;
    };
    for (service, token) in &claimed.image_tokens {
        if proofs.contains(service) {
            continue;
        }
        let Some((signed, rule)) = naming(claimed, service) else {
            continue;
        };
        let approved = rule.build_policy(service, &token.authority);
        let receipt = receipts.get(service);
        let commit = claimed
            .sources
            .iter()
            .find(|source| source.service == *service)
            .and_then(|source| source.commit.as_ref())
            .and_then(|commit| CommitSha::parse(commit.as_str()).ok());
        let (Some(policy), Some(receipt), Some(commit)) = (approved, receipt, commit) else {
            continue;
        };
        let (Ok(image), Ok(policy)) = (
            BuiltImageDigest::parse(&receipt.image.reference),
            PolicyDigest::of(&policy),
        ) else {
            continue;
        };
        // The generation and authority the token was built under: the Machine checks
        // each against the rule.
        let claim = BuildClaim {
            cluster: public_key,
            rule: rule.rule,
            generation: token.generation,
            service: service.clone(),
            policy,
            commit,
            authority: token.authority.clone(),
            stage: BuildStage::Built { image, attest },
        };
        let token = ployz_core::GithubToken::new(token.token.clone());
        proofs.insert(
            service.clone(),
            KeptRule::built(RuleProof {
                rule: signed.clone(),
                evidence: RuleEvidence::Online(token),
                claim: Some(claim),
                reader: run.readers.get(service).cloned(),
            }),
        );
    }
    proofs
}

fn registry_proofs(claimed: &Claimed, proofs: &mut crate::deploy::RuleProofs) {
    for signed in &claimed.rules {
        registry_proof(claimed, signed, proofs);
    }
}

fn registry_proof(
    claimed: &Claimed,
    signed: &ployz_core::authority::Signed<ployz_core::authority::AutoDeployRule>,
    proofs: &mut crate::deploy::RuleProofs,
) {
    use ployz_core::authority::{KeptRule, RuleEvidence, RuleProof};
    let Some(rule) = signed.open().ok().filter(|rule| !rule.ended) else {
        return;
    };
    let kept = |evidence, service: &ServiceName| KeptRule {
        proof: Box::new(RuleProof {
            rule: signed.clone(),
            evidence,
            claim: None,
            reader: None,
        }),
        // The logins this Deploy's own Deployment froze become what's applied.
        login: claimed.intent.registry_logins.get(service).cloned(),
    };
    if let Some(preview) = &rule.preview {
        for pinned in &preview.pinned {
            let runs = (claimed.intent.target.iter()).any(|spec| spec.name == pinned.name);
            if runs && !proofs.contains(&pinned.name) {
                proofs.insert(
                    pinned.name.clone(),
                    kept(RuleEvidence::Pinned, &pinned.name),
                );
            }
        }
        return;
    }
    let Some(source) = rule.source.registry() else {
        return;
    };
    for spec in &claimed.intent.target {
        if proofs.contains(&spec.name) || rule.service(&spec.name).is_none() {
            continue;
        }
        let ours = ployz_core::registry_image(&spec.container.image).is_ok_and(|named| {
            named.host == source.host
                && named.repository == source.repository
                && named.digest.is_some()
        });
        if ours {
            proofs.insert(spec.name.clone(), kept(RuleEvidence::Registry, &spec.name));
        }
    }
}

/// Why this Deploy stops before it runs: a Server it places a Service on under a registry
/// rule runs an older Ployz that can't check one. Asked once for the whole Deploy. A
/// listing that fails lets it run, since each such Server still refuses the Service.
async fn registry_rule_behind(
    session: &Session,
    rules: &crate::deploy::RuleProofs,
    preview: &ployz_core::DeployPreview,
) -> Option<String> {
    let placed: BTreeSet<&MachineId> = rules
        .registry_services()
        .filter_map(|service| preview.placed_on.get(service))
        .flatten()
        .collect();
    if placed.is_empty() {
        return None;
    }
    let listed = match session.client() {
        Ok(mut client) => client.machines().await.map_err(|error| error.to_string()),
        Err(error) => Err(error.message),
    };
    let machines = listed
        .inspect_err(|error| {
            tracing::warn!(%error, "couldn't check each Server can deploy under a registry rule");
        })
        .ok()?;
    machines
        .iter()
        .find(|observation| {
            placed.contains(&observation.machine.id)
                && !observation
                    .machine
                    .runtime
                    .capabilities
                    .contains(ployz_core::DEPLOY_REGISTRY_RULE_CAPABILITY)
        })
        .map(|observation| {
            format!(
                "{} runs an older Ployz that can't deploy images under a registry rule. Upgrade it, then deploy again.",
                observation.machine.name
            )
        })
}

/// The image each Service's tag runs as, which the runner writes into its spec so the
/// Servers are asked to create the spec a person signed. The Saved State keeps the tag.
fn pins(ran: &BTreeMap<ServiceName, ployz_store::Pinned>) -> BTreeMap<ServiceName, String> {
    ran.iter()
        .filter_map(|(service, pinned)| {
            let pin = pinned.ran.pin.as_ref()?;
            Some((service.clone(), pin.image.clone()))
        })
        .collect()
}

/// The uploaded Services among `targets` that build from an earlier upload than
/// their Deployment carries.
fn earlier(targets: &[Target]) -> BTreeSet<ServiceName> {
    targets
        .iter()
        .filter(|target| matches!(target.build, Build::Upload { earlier: true, .. }))
        .map(|target| target.service.clone())
        .collect()
}

/// Why `needed`, uploaded Services with neither their upload nor a usable image,
/// didn't build. One that builds from an earlier upload than its Deployment's may
/// still have it: Cloud extracts only the Deployment's, so it builds again on its
/// own. The rest need a new upload, the fix a user acts on first.
fn upload_needed(earlier: &BTreeSet<ServiceName>, needed: Vec<ServiceName>) -> Unbuilt {
    let (alone, rest): (Vec<_>, Vec<_>) = needed
        .into_iter()
        .partition(|service| earlier.contains(service));
    if !rest.is_empty() || alone.is_empty() {
        return Unbuilt::UploadNeeded(rest);
    }
    let names = alone
        .iter()
        .map(ServiceName::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    let deploys = alone
        .iter()
        .map(|service| format!("ployz deploy {service}"))
        .collect::<Vec<_>>()
        .join(", then ");
    Unbuilt::Failed(format!(
        "{names} must build again from an earlier upload than this Deployment's, and a \
         Deployment builds from one upload. Deploy it on its own: {deploys}"
    ))
}

/// `value` as a one-entry map for `service`, or an empty one.
fn one<T>(service: &ServiceName, value: Option<T>) -> BTreeMap<ServiceName, T> {
    value
        .map(|value| BTreeMap::from([(service.clone(), value)]))
        .unwrap_or_default()
}

/// `unprepared` as a Failure. A Server short of storage whose Volumes this Deploy also
/// deletes is told why they don't help: they are deleted only once the Deploy succeeds.
fn refused_before_deletes(
    unprepared: &Unprepared,
    deletes: &[ployz_core::DockerVolumeId],
) -> Failure {
    let mut failure = Failure::from(&unprepared.error);
    if let Some(short) = unprepared.short_of_storage
        && deletes.iter().any(|volume| volume.machine_id == short)
    {
        failure.reason.push_str(
            " Volumes this deploy deletes free their space only after it succeeds, so they don't make room for its new volumes.",
        );
    }
    failure
}

/// Delete exactly the Docker Volumes admission accepted, never others of the same
/// name. Failing to reach the Cluster deletes none, so their Volumes stay deployed.
pub(super) async fn remove_volumes(
    session: &Session,
    volumes: Vec<ployz_core::DockerVolumeId>,
) -> Vec<ployz_core::VolumeRemoval> {
    if volumes.is_empty() {
        return Vec::new();
    }
    session
        .remove_volumes(ployz_core::RemoveVolumesRequest {
            volumes,
            force: false,
        })
        .await
        .unwrap_or_default()
}

enum Wake {
    Event(Box<ployz_core::DeployEvent>),
    LogRead,
}

fn unread_stop(
    error: &ExecutionError,
    stopped: &BTreeMap<ContainerId, (LogText, LastRun)>,
) -> Option<ContainerId> {
    if let ExecutionError::TakenBack { cause, .. } = error {
        return unread_stop(cause, stopped);
    }
    let ExecutionError::Health {
        container_id,
        failure: HealthFailure::Runtime { .. },
        ..
    } = error
    else {
        return None;
    };
    (!stopped.contains_key(container_id)).then_some(*container_id)
}

fn fill_last_run(error: &mut ExecutionError, stopped: &BTreeMap<ContainerId, (LogText, LastRun)>) {
    if let ExecutionError::TakenBack { cause, .. } = error {
        fill_last_run(cause, stopped);
        return;
    }
    let ExecutionError::Health {
        container_id,
        failure: HealthFailure::Runtime { .. },
        last_run,
        ..
    } = error
    else {
        return;
    };
    let Some((_, run)) = stopped.get(container_id) else {
        return;
    };
    let seen = last_run.as_ref().and_then(|seen| seen.exit_code);
    *last_run = Some(LastRun {
        exit_code: seen.or(run.exit_code),
        last_line: run.last_line.clone(),
    });
}

#[cfg(test)]
#[path = "store_runner_tests.rs"]
mod tests;
