//! Shared BuildKit execution for one captured Build.
//!
//! A caller captures a Build's inputs into a private directory holding a
//! Compose file and the sources it points at, then executes that capture
//! here: execute, verify the image, clean up. Builder lifecycle, subprocess
//! orchestration, image import, and cleanup stay private so no caller has to
//! restate them.
//!
//! BuildKit owns build options and their validation; this crate hands it the
//! captured Compose file and adds only the rules BuildKit cannot enforce: one
//! bounded attempt, and one image bound to the content that attempt produced.
//!
//! It prints nothing itself: rendered progress goes to the writer its caller passes,
//! which for the CLI masks URL user info like everything else it prints.
#![cfg_attr(
    not(test),
    deny(clippy::print_stdout, clippy::print_stderr, clippy::dbg_macro)
)]

mod builder;
pub use builder::forget_local_state;
pub mod capture;
pub mod checkout;
mod execution;
mod fence;
pub use fence::{CgroupPath, Fence, FenceInstaller};
mod image_contexts;
mod index;
mod limits;
pub use limits::{LIMITS, Limits, TIMING, Timing};
mod owner;
mod policy;
pub use policy::{CacheFloor, clear_cache};
mod received_recipe;
mod retention;
pub use retention::{ImageRetention, RetainedImages};
mod prepared;
pub use prepared::{PrepareError, Prepared};
pub mod preparation;
pub mod remote;
mod upload;

pub use execution::{
    Admission, BuildStep, Cancellation, HostPolicy, Progress, Stage, StepPhase, TargetEvidence,
    WorkEvidence,
};
pub mod railpack;
pub use railpack::Railpack;
mod scrub;
pub use scrub::OutputScrub;
mod sealed;
pub use sealed::{SealedStaging, Staged, sealed_file, valid_name};
mod solve;
pub use solve::PlainRenderer;

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    process::{Child, Command, ExitStatus, Stdio},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use builder::Builder;

/// The Docker release that serves [`MINIMUM_DOCKER_API`].
pub const MINIMUM_DOCKER_RELEASE: &str = "29.2";
/// bollard sends Engine API 1.53 without negotiating, so older daemons reject every call.
pub const MINIMUM_DOCKER_API: (u32, u32) = (1, 53);
/// Build cache retention runs `buildx prune --max-used-space`, added in buildx 0.18.
pub const MINIMUM_BUILDX: (u32, u32) = (0, 18);
/// Pinned BuildKit release. Every Ployz Build runs this version. BuildKit runs
/// privileged and any image route can write its tag, so only the index digest names it.
pub const BUILDKIT_IMAGE: ployz_core::PinnedImage = ployz_core::PinnedImage::new(
    "moby/buildkit:v0.26.2@sha256:de10faf919fc71ba4eb1dd7bd6449566d012b0c9436b1c61bfee21d621b009aa",
);
/// Interface prefix of the bridge each build slot's steps run on. Host
/// firewall rules match it as `ployz-build+`.
pub const BUILD_BRIDGE_PREFIX: &str = "ployz-build";

/// Variables through which a GitHub Actions runner exposes its build cache
/// service. A Build passes only these through, never the run's other credentials.
pub const GITHUB_CACHE_ENV: [&str; 4] = [
    "ACTIONS_CACHE_URL",
    "ACTIONS_RESULTS_URL",
    GITHUB_CACHE_TOKEN,
    "ACTIONS_CACHE_SERVICE_V2",
];
/// The cache service variable whose presence in a Build's environment turns the
/// GitHub Actions cache on.
pub const GITHUB_CACHE_TOKEN: &str = "ACTIONS_RUNTIME_TOKEN";

/// Longest one Build Attempt may run, from owning the builder through image
/// verification. Waiting for another local build is queueing, not attempt time.
pub const EXECUTION_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// Budget for releasing an attempt's resources once it is over.
const CLEANUP_TIMEOUT: Duration = Duration::from_secs(60);

/// The Ployz builder for this user. Its cache volume outlives the container.
///
/// One builder per user keeps two people sharing a Docker daemon from
/// removing each other's build container.
#[must_use]
pub fn builder_name() -> String {
    format!("ployz-{}", rustix::process::getuid().as_raw())
}

/// The label a Free Build's image carries, so its Server's cleanup removes only images
/// Ployz built.
pub const FREE_IMAGE_LABEL: &str = "ployz.build.free";

/// Who a Build runs for, which decides what it may read and how it names its images.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Access {
    /// A Full caller's: its Sealed values, registry logins, other Services' images and tags.
    #[default]
    Full,
    /// A Free Build, which nothing signed: it reads none of those, and reaches no mesh
    /// image server. It runs on a builder and cache of its own, so it never takes a Full Build's
    /// cache, and loads its images by content under no name.
    Free,
}

impl Access {
    /// The builder this access uses in build `slot`. Slot 0 keeps the historical names.
    pub(crate) fn builder(self, slot: usize) -> String {
        let name = match self {
            Self::Full => builder_name(),
            Self::Free => format!("ployz-free-{}", rustix::process::getuid().as_raw()),
        };
        match slot {
            0 => name,
            slot => format!("{name}-{slot}"),
        }
    }
}

/// Whether `volume` is the build cache of a Ployz builder, any user's and any slot's, a
/// Free Build's included: Ployz's own, not data. Its node is `<uid>0`, or `<uid>-<slot>0`
/// for slots 1 to 255, after `free-` for a Free Build's.
#[must_use]
pub fn is_builder_cache(volume: &str) -> bool {
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    // Exactly as `builder_name` and `slot_name` write them: no leading zero, a uid's range,
    // and a slot within `Lock::slots`.
    let uid = |part: &str| {
        part.parse::<u32>()
            .is_ok_and(|uid| uid != u32::MAX && uid.to_string() == part)
    };
    let slot = |part: &str| {
        part.parse::<u8>()
            .is_ok_and(|slot| slot > 0 && slot.to_string() == part)
    };
    volume
        .strip_prefix("buildx_buildkit_ployz-")
        .map(|rest| rest.strip_prefix("free-").unwrap_or(rest))
        .and_then(|rest| rest.strip_suffix("_state"))
        .is_some_and(|node| match node.split_once('-') {
            // Buildx appends `0` to the builder name, so a slot's node is `<slot>0`.
            Some((owner, node)) => uid(owner) && node.strip_suffix('0').is_some_and(slot),
            None => digits(node),
        })
}

/// One Build's captured inputs, ready to execute.
///
/// Paths point into the caller's private capture; nothing here is read from
/// the original sources again.
pub struct Request<'a> {
    /// Completed Service image contexts served from their actual Build hosts.
    pub image_contexts: &'a BTreeMap<String, ImageContext>,
    /// Captured Compose file describing every target of this Build.
    pub compose_file: &'a Path,
    /// Private Server-only Compose override holding opened Sealed arguments.
    pub sealed_override: Option<&'a Path>,
    /// Private directory the build runs in, so no stray file can join it.
    pub working_dir: &'a Path,
    /// Values captured for this command. Later shell state is never consulted.
    pub environment: &'a BTreeMap<String, String>,
    /// Docker CLI to execute, defaulting to `docker` on the search path.
    pub docker: Option<&'a Path>,
    /// Images to build, named as the captured Compose file names them.
    pub targets: &'a [Target],
    /// Railpack targets with their captured source and private effective values.
    pub railpack: &'a [Railpack],
    /// Effective `KEY=VALUE` build-argument overrides for every target.
    pub build_args: &'a [String],
    /// What this attempt does with what it builds.
    pub output: Output,
    /// Build without reusing retained cache.
    pub no_cache: bool,
    /// Always attempt to pull a newer version of a referenced image.
    pub pull: bool,
    /// Hide unreadable progress lines when this Build reads Sealed values.
    pub sealed: bool,
    /// The GitHub Actions cache scope, in place of each target's own name.
    pub cache_scope: Option<&'a str>,
}

/// One image to produce, named by the caller.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Target {
    /// Caller's name for this image, as the captured Compose file names it.
    pub name: String,
    /// Platforms the capture asks for, which the completed image must carry.
    /// Empty accepts the native platform.
    pub platforms: Vec<String>,
}

impl Target {
    /// Whether the capture leaves the platform to the Builder's native one.
    #[must_use]
    pub fn is_native(&self) -> bool {
        self.platforms.is_empty()
    }
}

/// What an attempt does with its result. These outcomes are exclusive: an
/// attempt cannot both validate and produce an image.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum Output {
    /// Load completed images into the execution host's Docker image store.
    #[default]
    Load,
    /// Publish to the registry each tag names, retaining no local image.
    Registry,
    /// Validate the recipe without producing an image.
    Validate,
}

/// What an attempt's bake runs produce: the requested [`Output`], or only an
/// upload to the GitHub Actions cache. Only a local caller asks for the upload,
/// so it never travels in the remote Build protocol.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Produce {
    Output(Output),
    Cache,
}

/// What one bake invocation emits: an attempt's [`Produce`], or one platform of a
/// multi-platform Railpack image as an OCI archive for assembly. Only the second
/// is never an attempt's own result, so it stays out of [`Produce`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Bake<'a> {
    Produce(Produce),
    OciArchive {
        destination: &'a Path,
        platform: &'a str,
    },
}

impl From<Produce> for Bake<'_> {
    fn from(produce: Produce) -> Self {
        Self::Produce(produce)
    }
}

/// Whether a Build solves with opened values that its cache or provenance would
/// record: a staged Sealed ARG override, or a Railpack setting planned with its value.
#[must_use]
pub fn reads_plaintext(sealed_override: Option<&Path>, railpack: &[Railpack]) -> bool {
    sealed_override.is_some()
        || railpack
            .iter()
            .any(|recipe| recipe.sealed.keys().any(|name| railpack::planned(name)))
}

/// Whether the captured environment exposes a GitHub Actions runner's cache
/// service, which only `ployz build` passes through.
fn github_cache(request: &Request<'_>) -> bool {
    request.environment.contains_key(GITHUB_CACHE_TOKEN)
}

/// A completed image in the execution host's Docker image store, identified by
/// the content this attempt observed there.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct BuiltImage {
    /// Docker content digest on the execution host. Unlike repository@digest,
    /// this still resolves after the repository's last tag moves to another image.
    pub reference: String,
    /// Tags this attempt applied, as the execution host recorded them.
    pub tags: Vec<String>,
    /// Platforms verified in the execution host’s image store.
    pub platforms: Vec<String>,
    /// Docker endpoint holding this content.
    pub location: String,
}

impl BuiltImage {
    /// Name this manifest in the caller's requested repository.
    /// # Errors
    /// Rejects malformed repository references.
    pub fn repository_reference(&self, image: &str) -> Result<String, BuildError> {
        let reference = image
            .parse::<oci_client::Reference>()
            .map_err(|error| BuildError::Result(error.to_string()))?;
        Ok(format!(
            "{}/{}@{}",
            reference.registry(),
            reference.repository(),
            self.reference
        ))
    }
}

/// An immutable named image context, delivered by the existing Machine image
/// server. It carries no Machine selection or Deploy policy into the host.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ImageContext {
    /// Repository reference pinned to the completed manifest’s SHA-256 digest.
    pub reference: String,
    /// Platforms actually available in that completed image.
    pub platforms: Vec<String>,
    /// Open serving endpoint of the Machine containing that exact content.
    pub source: ployz_core::ImageIngestDestination,
}

const INSPECT_CONTEXT: &str = "inspect Docker context";
const INSPECT_IMAGE_STORE: &str = "inspect the image store";
const REACH_DAEMON: &str = "reach the Docker daemon";

/// Why a Build Attempt did not produce the image it was asked for.
#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum BuildError {
    /// The first phase proven to have failed, retained through cleanup.
    #[error("{failure}")]
    AtStage {
        stage: Stage,
        failure: Box<BuildError>,
    },
    /// Another attempt owns the retained builder state.
    #[error("the builder is busy; retry after the active Build finishes")]
    Busy,
    /// Cancellation was requested and termination was confirmed.
    #[error("the Build was cancelled and terminated")]
    Cancelled,
    /// The execution host cannot run Builds at all.
    #[error("{0}")]
    Prerequisite(String),
    /// The request itself cannot be executed as given.
    #[error("{0}")]
    Request(String),
    /// One Docker command failed. BuildKit's own diagnosis is the diagnostic.
    #[error("{action} failed: {diagnostic}")]
    Docker {
        action: &'static str,
        diagnostic: String,
    },
    /// A build step failed. BuildKit names the step and gives its diagnosis.
    #[error("{step}: {error}")]
    Step { step: String, error: String },
    /// The attempt exceeded its bounded execution time and was terminated.
    #[error("the build exceeded its {0}s execution timeout and was terminated")]
    TimedOut(u64),
    /// The attempt stopped, but its termination could not be observed.
    #[error("build resource cleanup could not be confirmed: {0}")]
    UncertainTermination(String),
    /// [`Self::UncertainTermination`] of an earlier Build, which holds the builder until
    /// its processes are gone.
    #[error("build resource cleanup could not be confirmed: {0}")]
    Quarantined(String),
    #[error("{detail}")]
    Unsupported {
        blocker: remote::BuildBlocker,
        detail: String,
    },
    /// The build finished, but its result is not the image it claims.
    #[error("{0}")]
    Result(String),
}

impl BuildError {
    #[must_use]
    /// Earliest phase proven to have failed.
    pub fn stage(&self) -> Stage {
        match self {
            Self::AtStage { stage, .. } => *stage,
            Self::Busy => Stage::Admission,
            Self::Prerequisite(_) | Self::Request(_) | Self::Unsupported { .. } => {
                Stage::Preparation
            }
            Self::Result(_) => Stage::Output,
            Self::UncertainTermination(_) | Self::Quarantined(_) => Stage::Cleanup,
            Self::Cancelled | Self::TimedOut(_) | Self::Docker { .. } | Self::Step { .. } => {
                Stage::Building
            }
        }
    }
    #[must_use]
    /// Whether any owned process has unconfirmed termination.
    pub fn is_unknown(&self) -> bool {
        match self {
            Self::AtStage { failure, .. } => failure.is_unknown(),
            Self::UncertainTermination(_) | Self::Quarantined(_) => true,
            Self::Busy
            | Self::Cancelled
            | Self::Prerequisite(_)
            | Self::Unsupported { .. }
            | Self::Request(_)
            | Self::Docker { .. }
            | Self::Step { .. }
            | Self::TimedOut(_)
            | Self::Result(_) => false,
        }
    }
    pub(crate) fn unanswered(self) -> Self {
        let Self::Docker { .. } = self else {
            return self;
        };
        Self::Unsupported {
            blocker: remote::BuildBlocker::DockerUnavailable,
            detail: self.to_string(),
        }
    }
    #[must_use]
    pub fn blocker(&self) -> Option<remote::BuildBlocker> {
        match self {
            Self::AtStage { failure, .. } => failure.blocker(),
            Self::Busy => Some(remote::BuildBlocker::Busy),
            Self::Quarantined(_) => Some(remote::BuildBlocker::Quarantined),
            Self::Unsupported { blocker, .. } => Some(*blocker),
            Self::Cancelled
            | Self::Prerequisite(_)
            | Self::Request(_)
            | Self::Docker { .. }
            | Self::Step { .. }
            | Self::TimedOut(_)
            | Self::UncertainTermination(_)
            | Self::Result(_) => None,
        }
    }
    fn with_later_failure(self, later: Self) -> Self {
        if later.is_unknown() && !self.is_unknown() {
            Self::UncertainTermination(format!("{self}; {later}")).at(self.stage())
        } else {
            self
        }
    }
    fn at(self, stage: Stage) -> Self {
        Self::AtStage {
            stage,
            failure: Box::new(self),
        }
    }
}

/// Execute one captured Build against local Docker.
///
/// Requires Docker with Buildx and the containerd image store. It does not
/// require a Ployz daemon. Every Docker phase of the attempt runs inside
/// [`EXECUTION_TIMEOUT`], with a separate bounded budget for cleanup.
///
/// Returns the completed images in the order of `targets`. Validation and
/// registry publication retain no local image, so they return none. Cancellation
/// is supplied by the caller; this function never installs process signal handlers.
/// Progress renders as text to `show` and also reaches `observe`.
///
/// # Errors
/// Returns a prerequisite error when Docker cannot serve the Build, a request
/// error when the targets cannot be told apart, the failing command's own
/// diagnosis, a timeout, an uncertain outcome when termination could not be
/// observed, or a result error when the completed image is not the content it
/// claims.
pub fn execute(
    request: &Request<'_>,
    cancellation: &Cancellation,
    scrub: Option<&OutputScrub>,
    observe: &(dyn Fn(&Progress) + Sync),
    show: &(dyn Fn(&[u8]) + Sync),
) -> Result<Vec<BuiltImage>, BuildError> {
    execute_rendered(
        request,
        Produce::Output(request.output),
        cancellation,
        Sinks::new(show, scrub, observe),
    )
}

/// Upload a captured Build's cache to the GitHub Actions cache service by
/// running it again, producing no image; `request.output` is not consulted.
/// Without that service in the captured environment, or when the Build
/// [reads plaintext](reads_plaintext), it does nothing: other workflows read that
/// cache. Progress renders as text to `show` only.
///
/// # Errors
/// Returns the same failures as [`execute`].
pub fn export_cache(
    request: &Request<'_>,
    cancellation: &Cancellation,
    scrub: Option<&OutputScrub>,
    show: &(dyn Fn(&[u8]) + Sync),
) -> Result<(), BuildError> {
    if !github_cache(request) || reads_plaintext(request.sealed_override, request.railpack) {
        return Ok(());
    }
    execute_rendered(
        request,
        Produce::Cache,
        cancellation,
        Sinks::new(show, scrub, &|_| {}),
    )
    .map(drop)
}

fn execute_rendered(
    request: &Request<'_>,
    produce: Produce,
    cancellation: &Cancellation,
    sinks: Sinks<'_>,
) -> Result<Vec<BuiltImage>, BuildError> {
    let built = Admission::wait(
        request.docker.unwrap_or_else(|| Path::new("docker")),
        cancellation,
    )
    .and_then(|admission| execute_produce(request, produce, admission, &|event| sinks.emit(event)));
    sinks.finish();
    built.map_err(|error| sinks.error(error))
}

/// Where a local Build's progress goes, after the scrub.
struct Sinks<'a> {
    renderer: PlainRenderer,
    write: &'a (dyn Fn(&[u8]) + Sync),
    observe: &'a (dyn Fn(&Progress) + Sync),
    scrub: Option<&'a OutputScrub>,
}

impl<'a> Sinks<'a> {
    fn new(
        write: &'a (dyn Fn(&[u8]) + Sync),
        scrub: Option<&'a OutputScrub>,
        observe: &'a (dyn Fn(&Progress) + Sync),
    ) -> Self {
        Self {
            renderer: PlainRenderer::default(),
            write,
            observe,
            scrub,
        }
    }

    fn emit(&self, event: Progress) {
        match self.scrub {
            Some(scrub) => scrub
                .progress(event)
                .iter()
                .for_each(|event| self.show(event)),
            None => self.show(&event),
        }
    }

    fn show(&self, event: &Progress) {
        if let Some(text) = self.renderer.render(event) {
            (self.write)(text.as_bytes());
        }
        (self.observe)(event);
    }

    fn finish(&self) {
        if let Some(scrub) = self.scrub {
            scrub.finish().iter().for_each(|event| self.show(event));
        }
    }

    fn error(&self, error: BuildError) -> BuildError {
        match self.scrub {
            Some(scrub) => scrub.error(error),
            None => error,
        }
    }
}

/// Execute using admission acquired before source upload. The same deadline
/// and exclusive builder ownership cover upload, execution, and cleanup.
///
/// # Errors
/// Returns the earliest proven failure, or uncertain termination when owned
/// resources cannot be confirmed stopped. Uncertainty blocks competing work.
pub fn execute_admitted(
    request: &Request<'_>,
    admission: Admission,
    progress: &(dyn Fn(Progress) + Sync),
) -> Result<Vec<BuiltImage>, BuildError> {
    execute_produce(
        request,
        Produce::Output(request.output),
        admission,
        progress,
    )
}

fn execute_produce(
    request: &Request<'_>,
    produce: Produce,
    mut admission: Admission,
    progress: &(dyn Fn(Progress) + Sync),
) -> Result<Vec<BuiltImage>, BuildError> {
    let planned = plan(request.targets)?;
    for target in request.targets {
        if target.platforms.len() > 1 && !request.railpack.iter().any(|r| r.name == target.name) {
            return Err(BuildError::Request(
                "a Dockerfile Build produces one platform".into(),
            ));
        }
    }
    if produce != Produce::Output(Output::Load)
        && request.targets.iter().any(|t| t.platforms.len() > 1)
    {
        return Err(BuildError::Request(
            "multi-platform Railpack builds require local image output".into(),
        ));
    }
    // A Free Build's image loads under no name, and an assembled index would carry one.
    let free = admission.access == Access::Free;
    if free && request.targets.iter().any(|t| t.platforms.len() > 1) {
        return Err(BuildError::Request(
            "A free Build produces one platform".into(),
        ));
    }
    if planned.is_empty() {
        return Ok(Vec::new());
    }
    admission.check()?;
    let recorder = admission.lock.recorder();
    let docker = Docker {
        program: request.docker.unwrap_or_else(|| Path::new("docker")),
        environment: request.environment,
        working_dir: request.working_dir,
        deadline: admission.deadline,
        cancellation: Some(&admission.cancellation),
        progress: Some(progress),
        recorder: Some(&recorder),
    };
    progress(Progress::Stage(Stage::Preparation));
    // Preflight processes also use private inputs. Persist ownership before
    // spawning them, including across a daemon crash or uncertain termination.
    admission
        .lock
        .quarantine()
        .map_err(|error| error.at(Stage::Preparation))?;
    docker
        .require_local()
        .and_then(|()| docker.run("check Buildx", &["buildx", "version"], Streams::Captured))
        .and_then(|_| image_contexts::prepare(request))
        .map_err(|error| {
            let error = error.at(Stage::Preparation);
            if !error.is_unknown()
                && let Err(cleanup) = admission.lock.clear()
            {
                return error.with_later_failure(cleanup);
            }
            error
        })?;
    let fence = admission
        .fence
        .map(|install| (install, image_contexts::loopback_ports(request)));
    let builder = Builder::acquire(
        &docker,
        admission.lock,
        admission.access,
        &admission.resources,
        fence,
        admission.reuse,
    )
    .map_err(|error| error.at(Stage::Preparation))?;
    let mut preparation = None;
    let result = (|| {
        let native = builder
            .native_platform(request.targets, &admission.resources)
            .map_err(|error| error.at(Stage::Preparation))?;
        if request.sealed
            && let Some(cgroup) = builder.cgroup()
        {
            admission.staging.solved_in(cgroup.clone());
        }
        preparation = railpack::prepare(
            &docker,
            request,
            &native,
            builder.name(),
            &admission.resources,
        )
        .map_err(|error| error.at(Stage::Preparation))?;
        let overrides = preparation
            .as_ref()
            .map(railpack::Preparation::override_file);
        let (multi, ordinary): (Vec<_>, Vec<_>) = planned
            .into_iter()
            .partition(|target| target.target.platforms.len() > 1);
        let mut images = Vec::new();
        // One image per Bake run, one run after another under the held builder
        // lock: each run's steps and output belong to one Image Build, and a
        // failed run cannot hide which earlier exports completed.
        for target in &ordinary {
            // Per-run metadata, so a failed run never reads an earlier result.
            let metadata = request
                .working_dir
                .join(format!("build-metadata-{}.json", target.bake));
            let mut arguments = bake_arguments(
                request,
                produce,
                builder.name(),
                target,
                &metadata,
                overrides.as_deref(),
            );
            if free {
                // Loaded by content only, so no tag a Full creation runs can name it.
                arguments.push("--set".into());
                arguments.push(format!("{}.tags=", target.bake));
                arguments.push("--set".into());
                arguments.push(format!("{}.labels.{FREE_IMAGE_LABEL}=true", target.bake));
            }
            arguments.push("--set".into());
            arguments.push(format!(
                "{}.platform={}",
                target.bake,
                target
                    .target
                    .platforms
                    .first()
                    .map_or(native.as_str(), String::as_str)
            ));
            if free {
                resolved_alone(&docker, &arguments, target)
                    .map_err(|error| error.at(Stage::Preparation))?;
            }
            progress(Progress::Stage(Stage::Building));
            if let Err(error) = builder.run(&arguments, request.sealed, || {
                progress(Progress::Target {
                    name: target.target.name.clone(),
                    outcome: TargetEvidence::Unknown,
                });
            }) {
                // Bake may have imported the image before the run failed.
                // Only verify after termination is known; keep the original failure.
                if produce == Produce::Output(Output::Load)
                    && !error.is_unknown()
                    && metadata.is_file()
                    && let Err(verification) = built_image(
                        &docker.releasing(),
                        &metadata,
                        target,
                        admission.access,
                        progress,
                    )
                {
                    return Err(error.at(Stage::Building).with_later_failure(verification));
                }
                return Err(error.at(Stage::Building));
            }
            progress(Progress::Stage(Stage::Output));
            match produce {
                Produce::Output(Output::Load) => images.push(
                    built_image(&docker, &metadata, target, admission.access, progress)
                        .map_err(|error| error.at(Stage::Output))?,
                ),
                Produce::Output(output @ (Output::Registry | Output::Validate)) => {
                    progress(Progress::Target {
                        name: target.target.name.clone(),
                        outcome: if output == Output::Validate {
                            TargetEvidence::Validated
                        } else {
                            TargetEvidence::Published
                        },
                    });
                }
                Produce::Cache => {}
            }
        }
        for target in &multi {
            let image = index::build(&docker, &builder, request, target, overrides.as_deref())?;
            images.push(image);
        }
        let mut by_name = ordinary
            .iter()
            .chain(&multi)
            .map(|target| target.target.name.as_str())
            .zip(images)
            .collect::<BTreeMap<_, _>>();
        Ok(request
            .targets
            .iter()
            .filter_map(|target| by_name.remove(target.name.as_str()))
            .collect())
    })();
    progress(Progress::Stage(Stage::Cleanup));
    // A Machine's worker never evicts on its own, so cache goes here, while the same
    // ownership is still held. A failed Build prunes too: its batch may never reach
    // the Build that would have.
    let cache = admission.cache;
    let deferred = result.is_ok()
        && cache.deferred.is_some()
        && crate::policy::room_to_defer(&docker.releasing())
        && !admission.cancellation.is_cancelled()
        && cache.deferred.is_some_and(|later| later());
    let collect = || {
        if let Some(first) = cache.first {
            first(admission.resources.cache_floor());
        }
        let freed = admission
            .resources
            .collect_cache(&docker.releasing(), builder.name())
            .map_err(|error| error.at(Stage::Cleanup));
        if let Some(pruned) = cache.pruned {
            pruned(freed.is_ok());
        }
        let freed = freed?;
        if let Some(freed) = freed {
            progress(Progress::Output(
                format!("Freed {freed} of build cache.\n").into_bytes(),
            ));
        }
        Ok::<(), BuildError>(())
    };
    let result = match result {
        Ok(images) if deferred => Ok(images),
        Ok(images) => collect().map(|()| images),
        Err(error) if error.is_unknown() => Err(error),
        Err(error) => Err(match collect() {
            Ok(()) => error,
            Err(later) => error.with_later_failure(later),
        }),
    };
    builder.finish(result)
}

/// Refuses a Free Build whose plan, as Bake resolves `arguments`, builds anything but
/// `planned` or names its image. A requested name can resolve to a group, such as a Service
/// named `default`, and `--load` then loads every target in it under its own tags.
fn resolved_alone(
    docker: &Docker<'_>,
    arguments: &[String],
    planned: &Planned<'_>,
) -> Result<(), BuildError> {
    let mut print = arguments.iter().map(String::as_str).collect::<Vec<_>>();
    print.push("--print");
    let printed = docker.run("resolve the Free Build's plan", &print, Streams::Captured)?;
    alone(&printed, &planned.bake)
}

/// Whether the plan Bake `printed` builds only `bake`, under no name.
fn alone(printed: &str, bake: &str) -> Result<(), BuildError> {
    #[derive(Deserialize)]
    struct Plan {
        #[serde(default)]
        target: BTreeMap<String, Resolved>,
    }
    #[derive(Deserialize)]
    struct Resolved {
        #[serde(default)]
        tags: Vec<String>,
    }
    let plan: Plan = serde_json::from_str(printed)
        .map_err(|error| BuildError::Result(format!("read the Free Build's plan: {error}")))?;
    match plan.target.iter().collect::<Vec<_>>().as_slice() {
        [(name, resolved)] if name.as_str() == bake && resolved.tags.is_empty() => Ok(()),
        [(name, _)] if name.as_str() == bake => Err(BuildError::Request(format!(
            "A Free Build loads its image under no name, but its plan tags '{bake}'"
        ))),
        _ => Err(BuildError::Request(format!(
            "A Free Build builds only '{bake}', but its plan builds {}",
            plan.target
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        ))),
    }
}

/// One target with the Buildx name it will carry, derived once.
#[derive(Debug)]
struct Planned<'a> {
    target: &'a Target,
    bake: String,
}

/// Name each target for Buildx, refusing names that would share one result.
fn plan(targets: &[Target]) -> Result<Vec<Planned<'_>>, BuildError> {
    let mut names = BTreeSet::new();
    targets
        .iter()
        .map(|target| {
            // Compose names may contain a dot; Buildx target names may not.
            let bake = target.name.replace('.', "_");
            if names.insert(bake.clone()) {
                Ok(Planned { target, bake })
            } else {
                Err(BuildError::Request(format!(
                    "'{}' and an earlier target share the build name '{bake}', so their results cannot be told apart",
                    target.name
                )))
            }
        })
        .collect()
}

fn bake_arguments<'a>(
    request: &Request<'_>,
    kind: impl Into<Bake<'a>>,
    builder: &str,
    planned: &Planned<'_>,
    metadata: &Path,
    overrides: Option<&Path>,
) -> Vec<String> {
    let mut arguments = vec![
        "buildx".to_owned(),
        "bake".to_owned(),
        "--builder".to_owned(),
        builder.to_owned(),
        "--file".to_owned(),
        request.compose_file.to_string_lossy().into_owned(),
    ];
    for overrides in request.sealed_override.into_iter().chain(overrides) {
        arguments.extend([
            "--file".to_owned(),
            overrides.to_string_lossy().into_owned(),
        ]);
    }
    let kind = kind.into();
    let metadata_file = |arguments: &mut Vec<String>| {
        arguments.push("--metadata-file".to_owned());
        arguments.push(metadata.to_string_lossy().into_owned());
    };
    match kind {
        // Check runs the frontend only; an image would contradict the result.
        Bake::Produce(Produce::Output(Output::Validate)) => arguments.push("--check".to_owned()),
        // Publication leaves the image with its registry, so there is no local
        // result to bind and no metadata to read.
        Bake::Produce(Produce::Output(Output::Registry)) => arguments.push("--push".to_owned()),
        Bake::Produce(Produce::Output(Output::Load)) => {
            arguments.push("--load".to_owned());
            metadata_file(&mut arguments);
        }
        Bake::Produce(Produce::Cache) => {
            arguments.push("--set".to_owned());
            arguments.push(format!("{}.output=type=cacheonly", planned.bake));
        }
        // The archive replaces the image store, so no `--load`; the metadata still
        // names the tags the assembled index carries.
        Bake::OciArchive { .. } => metadata_file(&mut arguments),
    }
    if request.no_cache {
        arguments.push("--no-cache".to_owned());
    }
    if request.pull {
        arguments.push("--pull".to_owned());
    }
    // Scoped per target so one repository's Services don't evict each other. Only a
    // cache export writes to it, so uploading cache never delays the image.
    if github_cache(request) {
        let bake = &planned.bake;
        let scope = request.cache_scope.unwrap_or(bake);
        arguments.push("--set".to_owned());
        arguments.push(format!("{bake}.cache-from=type=gha,scope={scope}"));
        if kind == Bake::Produce(Produce::Cache) {
            arguments.push("--set".to_owned());
            arguments.push(format!("{bake}.cache-to=type=gha,scope={scope},mode=max"));
        }
    }
    // Platforms travel in the captured Compose file, which upstream reads.
    for argument in request.build_args {
        arguments.push("--set".to_owned());
        arguments.push(format!("*.args.{argument}"));
    }
    arguments.push(planned.bake.clone());
    if let Bake::OciArchive {
        destination,
        platform,
    } = kind
    {
        for setting in [
            format!("{}.platform={platform}", planned.bake),
            format!(
                "{}.output=type=oci,dest={}",
                planned.bake,
                destination.display()
            ),
            format!("{}.attest=type=provenance,disabled=true", planned.bake),
        ] {
            arguments.extend(["--set".to_owned(), setting]);
        }
    }
    arguments
}

/// The image one Bake run loaded, as its metadata names it and the image store holds it.
/// A Free Build's carries no tag; any other's must carry one.
fn built_image(
    docker: &Docker<'_>,
    metadata: &Path,
    planned: &Planned<'_>,
    access: Access,
    progress: &(dyn Fn(Progress) + Sync),
) -> Result<BuiltImage, BuildError> {
    let content = std::fs::read(metadata)
        .map_err(|error| BuildError::Result(format!("read the build result: {error}")))?;
    let results: BTreeMap<String, serde_json::Value> = serde_json::from_slice(&content)
        .map_err(|error| BuildError::Result(format!("parse the build result: {error}")))?;
    let name = &planned.target.name;
    let result = results
        .get(&planned.bake)
        .ok_or_else(|| BuildError::Result(format!("the build reported no result for '{name}'")))
        .and_then(|value| {
            TargetMetadata::deserialize(value).map_err(|error| {
                BuildError::Result(format!(
                    "the build result for '{name}' is incomplete: {error}"
                ))
            })
        })?;
    let tags = result.tags();
    match (access, tags.is_empty()) {
        (Access::Full, true) => {
            return Err(BuildError::Result(format!(
                "the build tagged no image for '{name}'"
            )));
        }
        (Access::Free, false) => {
            return Err(BuildError::Result(format!(
                "a Free Build tagged its image for '{name}'"
            )));
        }
        (Access::Full, false) | (Access::Free, true) => {}
    }
    let reference = result.digest;
    let platform = verify(
        docker,
        &reference,
        planned.target.platforms.first().map(String::as_str),
    )?;
    let image = BuiltImage {
        reference,
        tags,
        platforms: vec![platform],
        location: docker.location(),
    };
    progress(Progress::Target {
        name: name.clone(),
        outcome: TargetEvidence::Image(image.clone()),
    });
    Ok(image)
}

/// Confirm the execution host holds exactly the content this attempt claims,
/// and report the platform it actually holds.
fn verify(
    docker: &Docker<'_>,
    reference: &str,
    requested: Option<&str>,
) -> Result<String, BuildError> {
    let inspected = docker
        .run(
            "inspect the completed image",
            &["image", "inspect", reference, "--format", "{{json .}}"],
            Streams::Captured,
        )
        .map_err(|error| match error {
            BuildError::Cancelled | BuildError::TimedOut(_) | BuildError::UncertainTermination(_) | BuildError::Quarantined(_) => error,
            error @ (BuildError::AtStage { .. } | BuildError::Busy | BuildError::Prerequisite(_) | BuildError::Unsupported { .. } | BuildError::Request(_) | BuildError::Docker { .. } | BuildError::Step { .. } | BuildError::Result(_)) => BuildError::Result(format!(
                "the completed image {reference} is not in the local image store, which Ployz Builds require Docker's containerd image store to provide: {error}"
            ))
        })?;
    let image: ImageInspection = serde_json::from_str(&inspected)
        .map_err(|error| BuildError::Result(format!("read the completed image: {error}")))?;
    // The descriptor names the content the store holds under this reference.
    // Docker reports one only with the containerd image store; without it an
    // image is identified by its configuration and cannot be bound to a build.
    let Some(descriptor) = image.descriptor else {
        return Err(BuildError::Result(format!(
            "the local image store reports no content descriptor for {reference}; Ployz Builds require Docker {MINIMUM_DOCKER_RELEASE} or newer with the containerd image store"
        )));
    };
    if descriptor.digest != reference {
        return Err(BuildError::Result(format!(
            "the local image store holds {} for {reference} rather than the completed content",
            descriptor.digest
        )));
    }
    // Several platforms arrive as an index whatever asked for them, and one
    // Build produces one image. Refuse the content rather than the request.
    if descriptor.media_type.contains("index") {
        return Err(BuildError::Result(format!(
            "{reference} contains several platforms; a Dockerfile Build produces one image for one platform"
        )));
    }
    let variant = image.variant.unwrap_or_default();
    let observed = if variant.is_empty() {
        format!("{}/{}", image.os, image.architecture)
    } else {
        format!("{}/{}/{variant}", image.os, image.architecture)
    };
    match requested {
        Some(requested) if !covers(&observed, requested) => Err(BuildError::Result(format!(
            "{reference} contains {observed}, not the requested {requested}"
        ))),
        Some(_) | None => Ok(observed),
    }
}

/// Whether an observed platform satisfies a request, ignoring an unstated
/// variant: `linux/arm64` asks for whichever variant the host builds.
fn covers(observed: &str, requested: &str) -> bool {
    observed == requested
        || observed
            .strip_prefix(requested)
            .or_else(|| requested.strip_prefix(observed))
            .is_some_and(|rest| rest.starts_with('/'))
}

#[derive(Deserialize)]
struct TargetMetadata {
    #[serde(rename = "containerimage.digest")]
    digest: String,
    /// Absent for an image loaded under no name.
    #[serde(rename = "image.name", default)]
    name: String,
}

impl TargetMetadata {
    fn tags(&self) -> Vec<String> {
        self.name
            .split(',')
            .map(str::trim)
            .filter(|tag| !tag.is_empty())
            .map(ToOwned::to_owned)
            .collect()
    }
}

#[derive(Deserialize)]
struct ImageInspection {
    #[serde(rename = "Os")]
    os: String,
    #[serde(rename = "Architecture")]
    architecture: String,
    #[serde(rename = "Variant")]
    variant: Option<String>,
    #[serde(rename = "Descriptor")]
    descriptor: Option<Descriptor>,
}

#[derive(Deserialize)]
struct Descriptor {
    #[serde(rename = "mediaType")]
    media_type: String,
    digest: String,
}

/// When this attempt must be over, so no Docker command can outlast it.
#[derive(Clone, Copy)]
pub(crate) struct Deadline {
    expires: Instant,
    budget: Duration,
    cleanup_never_extends: bool,
}

impl Deadline {
    fn starting_now(budget: Duration) -> Self {
        Self {
            expires: Instant::now() + budget,
            budget,
            cleanup_never_extends: false,
        }
    }

    fn until(expires: Instant) -> Self {
        Self {
            expires,
            budget: expires.saturating_duration_since(Instant::now()),
            cleanup_never_extends: true,
        }
    }

    fn remaining(self) -> Duration {
        self.expires.saturating_duration_since(Instant::now())
    }
}

/// Whether a command's output belongs to the operator or to this crate.
#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum Streams {
    /// Build progress the operator watches.
    Inherited,
    /// Evidence this crate reads.
    Captured,
    /// Read failure diagnostics while discarding binary image content.
    Discarded,
}

/// The Docker CLI this attempt drives, with the values captured for it.
///
/// Every command runs inside the attempt's deadline, so no phase of a bounded
/// Build can wait forever on Docker.
pub(crate) struct Docker<'a> {
    program: &'a Path,
    environment: &'a BTreeMap<String, String>,
    working_dir: &'a Path,
    deadline: Deadline,
    cancellation: Option<&'a Cancellation>,
    progress: Option<&'a (dyn Fn(Progress) + Sync)>,
    recorder: Option<&'a builder::Recorder>,
}

impl<'a> Docker<'a> {
    fn location(&self) -> String {
        self.environment
            .get("DOCKER_HOST")
            .filter(|host| !host.is_empty())
            .cloned()
            .unwrap_or_else(|| owner::DEFAULT_ENDPOINT.into())
    }

    /// Host policy and builder ownership apply only to this Machine's Docker.
    fn require_local(&self) -> Result<(), BuildError> {
        if self
            .environment
            .get("DOCKER_HOST")
            .is_some_and(|host| !host.is_empty() && !host.starts_with("unix:///"))
            || self
                .environment
                .get("DOCKER_CONTEXT")
                .is_some_and(|context| !matches!(context.as_str(), "" | "default"))
        {
            return Err(BuildError::Prerequisite(
                "build operations require local Docker; use a selected Machine for remote builds"
                    .into(),
            ));
        }
        // Resolve currentContext before any builder mutation.
        if self
            .run(INSPECT_CONTEXT, &["context", "show"], Streams::Captured)?
            .trim()
            != "default"
        {
            return Err(BuildError::Prerequisite(
                "build operations require local Docker's default context".into(),
            ));
        }
        Ok(())
    }

    /// The same Docker with a fresh budget for releasing resources, so
    /// cleanup still runs, bounded, after the attempt's deadline passes.
    pub(crate) fn releasing(&self) -> Docker<'a> {
        Docker {
            program: self.program,
            environment: self.environment,
            working_dir: self.working_dir,
            deadline: if self.deadline.cleanup_never_extends {
                self.deadline
            } else {
                Deadline::starting_now(if self.deadline.remaining().is_zero() {
                    CLEANUP_TIMEOUT
                } else {
                    self.deadline.remaining().min(CLEANUP_TIMEOUT)
                })
            },
            cancellation: self.cancellation.and_then(Cancellation::cleanup_stop),
            progress: self.progress,
            recorder: self.recorder,
        }
    }

    /// Run work with a private helper container, confirming its absence afterwards.
    /// The work and the removal act on the container's ID, never its name.
    ///
    /// # Errors
    /// Preserves the work's failure unless container removal cannot be confirmed.
    pub(crate) fn with_container<T>(
        &self,
        name: &str,
        arguments: &[&str],
        work: impl FnOnce(&str) -> Result<T, BuildError>,
    ) -> Result<T, BuildError> {
        // A container Ployz did not create under this name is never removed.
        match crate::builder::holder(self, name)? {
            crate::builder::Holder::Other => {
                return Err(crate::builder::foreign(name).at(Stage::Preparation));
            }
            crate::builder::Holder::Ployz(id) => self.remove_container(&id)?,
            crate::builder::Holder::Nobody => {}
        }
        let marker = format!("{}={}", crate::builder::OWNER, crate::builder::owner());
        let mut create = vec!["create", "--name", name, "--env", &marker];
        create.extend_from_slice(arguments);
        // A create that failed reports no ID, so nothing is removed: another
        // container may hold the name. One that reached Docker anyway left a
        // marked helper, which its next use or recovery removes by ID.
        let id = self
            .run("create build helper", &create, Streams::Captured)
            .map_err(|error| error.at(Stage::Preparation))?
            .trim()
            .to_owned();
        if id.is_empty() {
            return Err(BuildError::Prerequisite(format!(
                "Docker created the build helper {name} without reporting its ID"
            ))
            .at(Stage::Preparation));
        }
        let result = work(&id);
        match (result, self.remove_container(&id)) {
            (result, Ok(())) => result,
            (Ok(_), Err(cleanup)) => Err(cleanup),
            (Err(error), Err(cleanup)) => Err(error.with_later_failure(cleanup)),
        }
    }

    /// Remove the container with ID `id`.
    fn remove_container(&self, id: &str) -> Result<(), BuildError> {
        match self.releasing().run(
            "remove build helper",
            &["rm", "--force", id],
            Streams::Captured,
        ) {
            Ok(_) => Ok(()),
            Err(BuildError::Docker { diagnostic, .. })
                if diagnostic.contains("No such container") =>
            {
                Ok(())
            }
            Err(error) => Err(BuildError::UncertainTermination(error.to_string())),
        }
    }

    /// Run one Docker command to completion within the deadline.
    ///
    /// # Errors
    /// Returns the command's own diagnosis, or a timeout after terminating it.
    pub(crate) fn run(
        &self,
        action: &'static str,
        arguments: &[&str],
        streams: Streams,
    ) -> Result<String, BuildError> {
        self.run_started(action, arguments, streams, || {})
    }

    fn run_started(
        &self,
        action: &'static str,
        arguments: &[&str],
        streams: Streams,
        started: impl FnOnce(),
    ) -> Result<String, BuildError> {
        if self.cancellation.is_some_and(Cancellation::is_cancelled) {
            return Err(BuildError::Cancelled);
        }
        if self.deadline.remaining().is_zero() {
            return Err(BuildError::TimedOut(self.deadline.budget.as_secs()));
        }
        let mut command = match self.recorder {
            Some(_) => builder::gated(self.program),
            None => Command::new(self.program),
        };
        command
            .env_clear()
            .envs(self.environment)
            .current_dir(self.working_dir)
            .args(arguments);
        if self.recorder.is_none() {
            command.stdin(Stdio::null());
        }
        // Captured output goes to files rather than pipes: nothing reads a
        // pipe until the child exits, so a chatty command would fill one and
        // block until its deadline. Each call's files are its own and unlinked,
        // so concurrent calls sharing a working directory never read each other's.
        let mut output = None;
        let mut diagnosis = None;
        if streams != Streams::Inherited {
            if streams == Streams::Captured {
                let file = self.private_file(action)?;
                command.stdout(self.duplicate(action, &file)?);
                output = Some(file);
            } else {
                command.stdout(Stdio::null());
            }
            let file = self.private_file(action)?;
            command.stderr(self.duplicate(action, &file)?);
            diagnosis = Some(file);
        }
        let mut progress_reader = if streams == Streams::Inherited && self.progress.is_some() {
            // The pipe applies backpressure instead of retaining an unbounded
            // progress file on the execution host.
            let (reader, writer) = std::io::pipe().map_err(|error| BuildError::Docker {
                action,
                diagnostic: error.to_string(),
            })?;
            rustix::fs::fcntl_setfl(&reader, rustix::fs::OFlags::NONBLOCK).map_err(|error| {
                BuildError::Docker {
                    action,
                    diagnostic: error.to_string(),
                }
            })?;
            command
                .stdout(writer.try_clone().map_err(|error| BuildError::Docker {
                    action,
                    diagnostic: error.to_string(),
                })?)
                .stderr(writer);
            Some(reader)
        } else {
            None
        };
        let mut drain = || {
            use std::io::Read as _;
            if let (Some(reader), Some(progress)) = (&mut progress_reader, self.progress) {
                let mut bytes = [0; 16 * 1024];
                // Bound each polling round so chatty output cannot starve
                // cancellation or the deadline.
                for _ in 0..64 {
                    match reader.read(&mut bytes) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => progress(Progress::Output(bytes.split_at(n).0.to_vec())),
                    }
                }
            }
        };
        let mut start = || {
            let mut child = command.spawn().map_err(|error| BuildError::Docker {
                action,
                diagnostic: error.to_string(),
            })?;
            if let Some(recorder) = self.recorder
                && let Err(error) = recorder.record(&mut child, &self.location())
            {
                let _ = child.wait();
                return Err(error);
            }
            Ok(child)
        };
        // Set up, the process starts only under the lock a cancel takes, and checked there:
        // a cancel that came first starts nothing.
        let mut child = match self.cancellation {
            Some(cancellation) => cancellation.spawn(start).ok_or(BuildError::Cancelled)??,
            None => start()?,
        };
        drop(command);
        started();
        let status = wait_controlled(&mut child, self.deadline, self.cancellation, &mut drain);
        if !status.as_ref().is_err_and(|error| error.is_unknown()) {
            // Drain the bounded pipe tail. Keep the quota: after cancellation,
            // a surviving Buildx plugin can still hold the write end.
            drain();
        }
        let status = status?;
        if !status.success() {
            // Only a captured command has a diagnosis this side can read back.
            // Inherited output already reached the operator.
            let diagnostic = diagnosis
                .map(read_back)
                .transpose()
                .unwrap_or_default()
                .unwrap_or_default();
            let diagnostic = diagnostic.trim();
            return Err(BuildError::Docker {
                action,
                diagnostic: if diagnostic.is_empty() {
                    format!("exited with {status}")
                } else {
                    diagnostic.to_owned()
                },
            });
        }
        // An unreadable output is an error, never an empty answer.
        output
            .map(read_back)
            .transpose()
            .map(Option::unwrap_or_default)
            .map_err(|error| BuildError::Docker {
                action,
                diagnostic: error.to_string(),
            })
    }

    /// A new file only this call holds: created under a unique name, then
    /// unlinked, so no other call can open it.
    fn private_file(&self, action: &'static str) -> Result<std::fs::File, BuildError> {
        use std::os::unix::fs::OpenOptionsExt as _;
        let failed = |error: std::io::Error| BuildError::Docker {
            action,
            diagnostic: error.to_string(),
        };
        let path = self
            .working_dir
            .join(format!("docker-{}", uuid::Uuid::new_v4().simple()));
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .map_err(failed)?;
        std::fs::remove_file(&path).map_err(failed)?;
        Ok(file)
    }

    fn duplicate(&self, action: &'static str, file: &std::fs::File) -> Result<Stdio, BuildError> {
        file.try_clone()
            .map(Stdio::from)
            .map_err(|error| BuildError::Docker {
                action,
                diagnostic: error.to_string(),
            })
    }
}

/// What a command wrote to its private file.
fn read_back(mut file: std::fs::File) -> std::io::Result<String> {
    use std::io::{Read as _, Seek as _};
    let mut text = String::new();
    file.rewind()?;
    file.read_to_string(&mut text)?;
    Ok(text)
}

/// Polling is bounded even after kill: inability to observe termination must
/// not become an unbounded wait or release shared builder ownership.
fn wait_controlled(
    child: &mut Child,
    deadline: Deadline,
    cancellation: Option<&Cancellation>,
    drain: &mut impl FnMut(),
) -> Result<ExitStatus, BuildError> {
    let cause = loop {
        drain();
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) => {}
            Err(error) => break BuildError::UncertainTermination(error.to_string()),
        }
        if cancellation.is_some_and(Cancellation::is_cancelled) {
            break BuildError::Cancelled;
        }
        if deadline.remaining().is_zero() {
            break BuildError::TimedOut(deadline.budget.as_secs());
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let _ = child.kill();
    let stop = Instant::now() + Duration::from_secs(5);
    while Instant::now() < stop {
        match child.try_wait() {
            Ok(Some(_)) => return Err(cause),
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(error) => return Err(BuildError::UncertainTermination(error.to_string())),
        }
    }
    Err(BuildError::UncertainTermination(format!(
        "{cause}; Docker CLI termination was not observed"
    )))
}

#[cfg(test)]
mod tests;
