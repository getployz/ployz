use std::sync::{Arc, Mutex};

use ployz_build::{
    BuiltImage, Progress, Stage, TargetEvidence, WorkEvidence,
    checkout::{CapturedBuild, ImageRunners},
    remote::Outcome,
};
use ployz_core::{DeployIntent, MachineId, Placement, ServiceName};
use thiserror::Error;

#[cfg(feature = "ui")]
mod local;
#[cfg(feature = "ui")]
pub use local::{LocalImage, execute_local, export_local_cache};
mod remote;
mod reuse;
pub use reuse::{Cancelled, image_stores, place, place_listing, reuse_images, runs_everywhere};

/// Remote failure evidence cannot contain a successful build outcome.
#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum RemoteBuildFailure {
    /// The Build Machine confirmed the attempt ended without an image. The
    /// caller says the Build failed; this is why.
    #[error("{message}")]
    Failed {
        stage: Stage,
        message: String,
        work: WorkEvidence,
    },
    /// The attempt's termination was not confirmed.
    #[error("Build outcome unknown: {message}")]
    Unknown {
        stage: Stage,
        message: String,
        work: WorkEvidence,
    },
}

impl RemoteBuildFailure {
    fn work(&self) -> &WorkEvidence {
        let (Self::Failed { work, .. } | Self::Unknown { work, .. }) = self;
        work
    }

    /// The same diagnosis with `evidence` as its observed work.
    #[must_use]
    fn with_work(mut self, evidence: WorkEvidence) -> Self {
        let (Self::Failed { work, .. } | Self::Unknown { work, .. }) = &mut self;
        *work = evidence;
        self
    }

    fn into_message(self) -> String {
        let (Self::Failed { message, .. } | Self::Unknown { message, .. }) = self;
        message
    }
}

/// The Build Machine's report when it names a failure; any other report comes back.
impl TryFrom<Outcome> for RemoteBuildFailure {
    type Error = Outcome;

    fn try_from(outcome: Outcome) -> Result<Self, Outcome> {
        match outcome {
            Outcome::Failed {
                stage,
                message,
                work,
                ..
            } => Ok(Self::Failed {
                stage,
                message,
                work,
            }),
            Outcome::Unknown {
                stage,
                message,
                work,
                ..
            } => Ok(Self::Unknown {
                stage,
                message,
                work,
            }),
            outcome @ (Outcome::CapabilitiesChecked { .. }
            | Outcome::Images { .. }
            | Outcome::Source { .. }
            | Outcome::RuleBuilt { .. }
            | Outcome::Validated { .. }
            | Outcome::Published { .. }) => Err(outcome),
        }
    }
}

impl From<RemoteBuildFailure> for Error {
    fn from(failure: RemoteBuildFailure) -> Self {
        Self::RemoteBuild {
            outcome: Box::new(failure),
        }
    }
}

/// Why a Build could not be captured, run, or bound to its Service.
#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum Error {
    #[error(transparent)]
    RemoteBuild { outcome: Box<RemoteBuildFailure> },
    #[error("invalid Build: {0}")]
    Invalid(String),
    #[error("{0}")]
    Sealed(String),
    #[error("Could not build {service}.")]
    Build {
        service: ServiceName,
        #[source]
        source: ployz_build::BuildError,
    },
    #[error("{0}")]
    Io(String),
    /// No Build Machine admitted the Build by its deadline; it was withdrawn
    /// before any source left the client.
    #[error("no Build Machine admitted the Build in time; nothing was uploaded")]
    Withdrawn,
}

impl From<ployz_build::checkout::Error> for Error {
    fn from(error: ployz_build::checkout::Error) -> Self {
        use ployz_build::checkout::Error as Capture;
        match error {
            Capture::Invalid(message) => Self::Invalid(message),
            Capture::Sealed(message) => Self::Sealed(message),
            Capture::Io(message) => Self::Io(message),
        }
    }
}

/// A Service whose image this preparation built, bound to the content produced.
#[derive(Clone, Debug)]
pub struct BuiltService {
    pub name: ServiceName,
    /// Machine whose image store holds the completed image.
    pub machine_id: MachineId,
    /// Reference the Service requested, used when the image is delivered.
    pub image: String,
    pub placement: Placement,
    /// The completed image, identified by content.
    pub built: BuiltImage,
    /// The Server's answer binding the image to the signed source it built it from, which
    /// a creation of it carries. None for any other Build.
    pub source: Option<ployz_core::authority::SourceBuilt>,
    pub rule_built: Option<ployz_build::remote::RuleBuilt>,
    /// Keeps the Build Machine's temporary image retention alive.
    pub _retention: Option<Arc<Mutex<tonic::Streaming<ployz_core::OpaquePayload>>>>,
}

impl PartialEq for BuiltService {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
            && self.machine_id == other.machine_id
            && self.image == other.image
            && self.placement == other.placement
            && self.built == other.built
            && self.source == other.source
            && self.rule_built == other.rule_built
    }
}

#[must_use]
pub fn with_runners(runners: &ImageRunners, mut images: Vec<BuiltService>) -> Vec<BuiltService> {
    let taken: Vec<BuiltService> = runners
        .iter()
        .filter_map(|(name, from)| {
            let built = images.iter().find(|built| built.name == *from)?;
            Some(BuiltService {
                name: name.clone(),
                ..built.clone()
            })
        })
        .collect();
    images.extend(taken);
    images
}

/// Run each Build of `build` in order on one resolved Machine over the authenticated
/// Ployz stream, and bind each completed image to its Service. With
/// `admit_by`, a Build the Machine hasn't admitted by then is withdrawn.
///
/// # Errors
/// Reports failed, unknown, or withdrawn work and leaves the remaining targets unattempted.
/// A push a Server built under an automatic deploy rule, from the spec it holds.
pub struct HeldRuleBuild {
    pub image: BuiltImage,
    pub built: ployz_build::remote::RuleBuilt,
    /// Keeps the Build Machine's temporary image retention alive.
    pub retention: Arc<Mutex<tonic::Streaming<ployz_core::OpaquePayload>>>,
}

/// Have `machine_id` build the push `request` names from the spec it holds for the rule's
/// Service. `request.deployment` is null: the Server captures the commit itself.
///
/// # Errors
/// Reports a refused, failed, unknown or withdrawn build.
pub async fn build_held_rule(
    request: ployz_build::remote::SourceBuild,
    client: &crate::connect::Client,
    machine_id: MachineId,
    cancellation: tokio_util::sync::CancellationToken,
    progress: impl Fn(Progress),
) -> Result<HeldRuleBuild, Error> {
    match remote::execute_source(
        request,
        WorkEvidence::default(),
        client,
        machine_id,
        None,
        cancellation,
        &progress,
    )
    .await
    {
        remote::SourceCompletion::Built {
            image,
            built: remote::SourceProof::Rule(built),
            retention,
        } => Ok(HeldRuleBuild {
            image,
            built: *built,
            retention,
        }),
        remote::SourceCompletion::Built { .. } => Err(Error::Invalid(
            "the Server answered a rule's build with a signed source's".into(),
        )),
        remote::SourceCompletion::Failed(failure) => Err(failure.into()),
        remote::SourceCompletion::Withdrawn => Err(Error::Withdrawn),
    }
}

pub async fn execute_remote_images(
    build: CapturedBuild,
    client: &crate::connect::Client,
    machine_id: MachineId,
    admit_by: Option<tokio::time::Instant>,
    cancellation: tokio_util::sync::CancellationToken,
    source: Option<&ployz_build::remote::SourceBuild>,
    progress: impl Fn(Progress),
) -> Result<Vec<BuiltService>, Error> {
    let targets = build.to_targets();
    let mut work = WorkEvidence::new(&targets);
    let mut completed = Vec::new();
    for captured in build.into_targets() {
        if cancellation.is_cancelled() {
            return Err(remote::failed(
                Stage::Admission,
                "Build cancelled before the next target was submitted",
            )
            .with_work(work)
            .into());
        }
        let name = captured.name().clone();
        let image = captured.image().to_owned();
        let placement = captured.placement().clone();
        let target = captured.target().name.clone();
        if let Some(request) = source.filter(|request| request.service == name) {
            let request = ployz_build::remote::SourceBuild {
                platforms: captured.target().platforms.clone(),
                ..request.clone()
            };
            match remote::execute_source(
                request,
                WorkEvidence::new(std::slice::from_ref(captured.target())),
                client,
                machine_id,
                admit_by,
                cancellation.clone(),
                &progress,
            )
            .await
            {
                remote::SourceCompletion::Built {
                    image: built,
                    built: proof,
                    retention,
                } => {
                    work.0.insert(target, TargetEvidence::Image(built.clone()));
                    let (source, rule_built) = match proof {
                        remote::SourceProof::Signed(built) => (Some(*built), None),
                        remote::SourceProof::Rule(built) => (None, Some(*built)),
                    };
                    completed.push(BuiltService {
                        name,
                        machine_id,
                        image,
                        placement,
                        built,
                        source,
                        rule_built,
                        _retention: Some(retention),
                    });
                }
                remote::SourceCompletion::Failed(failure) => {
                    if let Some(evidence) = failure.work().0.get(&target) {
                        work.0.insert(target, evidence.clone());
                    }
                    return Err(failure.with_work(work).into());
                }
                remote::SourceCompletion::Withdrawn => return Err(Error::Withdrawn),
            }
            continue;
        }
        let outcome = remote::execute(
            captured.submission(),
            client,
            machine_id,
            admit_by,
            cancellation.clone(),
            &progress,
        )
        .await;
        match outcome {
            remote::Completion::Images { images, stream } => {
                let built = images
                    .into_iter()
                    .next()
                    .expect("remote adapter validated the count");
                work.0.insert(target, TargetEvidence::Image(built.clone()));
                completed.push(BuiltService {
                    name,
                    machine_id,
                    image,
                    placement,
                    built,
                    source: None,
                    rule_built: None,
                    _retention: Some(stream),
                });
            }
            remote::Completion::Failed(failure) => {
                if let Some(evidence) = failure.work().0.get(&target) {
                    work.0.insert(target, evidence.clone());
                }
                return Err(failure.with_work(work).into());
            }
            remote::Completion::Withdrawn => return Err(Error::Withdrawn),
        }
    }
    Ok(completed)
}

/// # Errors
/// Rejects a completed image whose reference cannot name its content.
pub fn bind(intent: &mut DeployIntent, builds: &[BuiltService]) -> Result<(), Error> {
    for service in &mut intent.target {
        if let Some(build) = builds.iter().find(|build| build.name == service.name) {
            service.container.image =
                build
                    .built
                    .repository_reference(&build.image)
                    .map_err(|source| Error::Build {
                        service: build.name.clone(),
                        source,
                    })?;
            service.container.pull_policy = ployz_core::PullPolicy::Never;
        }
    }
    Ok(())
}

#[cfg(feature = "ui")]
fn invalid(message: impl Into<String>) -> Error {
    Error::Invalid(message.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ployz_core::RequestedServiceSpec;

    #[test]
    fn deploy_binds_each_service_to_its_build_when_requested_tags_are_shared() {
        let spec = |name: &str| {
            serde_json::from_value::<RequestedServiceSpec>(serde_json::json!({
                "name": name,
                "mode": {"mode": "replicated", "replicas": 1},
                "container": {"image": "example.test/shared:latest", "pull_policy": "missing"},
            }))
            .unwrap()
        };
        let mut intent = DeployIntent::new(
            ployz_core::Namespace::parse("app").unwrap(),
            vec![spec("one"), spec("two")],
            Default::default(),
        );
        let builds = [("one", "1"), ("two", "2")].map(|(name, digit)| BuiltService {
            name: ServiceName::parse(name).unwrap(),
            machine_id: MachineId::parse("a".repeat(32)).unwrap(),
            image: "example.test/shared:latest".into(),
            placement: Placement::default(),
            built: BuiltImage {
                reference: format!("sha256:{}", digit.repeat(64)),
                tags: vec![
                    "auxiliary.test:5000/other:extra".into(),
                    "example.test/shared:latest".into(),
                ],
                platforms: vec!["linux/amd64".into()],
                location: "unix:///var/run/docker.sock".into(),
            },
            source: None,
            rule_built: None,
            _retention: None,
        });
        bind(&mut intent, &builds).unwrap();
        for (service, digit) in intent.target.iter().zip(["1", "2"]) {
            assert_eq!(
                service.container.image,
                format!("example.test/shared@sha256:{}", digit.repeat(64))
            );
            assert_eq!(service.container.pull_policy, ployz_core::PullPolicy::Never);
        }
    }
}
