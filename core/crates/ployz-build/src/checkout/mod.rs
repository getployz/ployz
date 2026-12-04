//! Capture Git checkouts as Builds.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use ployz_core::{
    DeployIntent, OpenedSealed, Placement, RequestedServiceSpec, ServiceName, config::BuildMethod,
};
use serde::Serialize;
use thiserror::Error;

use crate::{
    Access, Output, Target,
    remote::{Definition, Input, InputError, SealedFiles},
};
use inputs::BuildInputs;
pub use inputs::{UploadListing, content_digest};

mod ignore;
mod inputs;
mod platforms;
pub use platforms::{placeable, placement_platforms, platform_compatible};
mod sealed;

/// How one Service's checked-out source becomes an image.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BuildSpec {
    /// Build context directory inside the checkout.
    pub context: PathBuf,
    /// How the context becomes an image.
    pub recipe: Recipe,
}

/// The build implementation for one Service.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Recipe {
    /// Dockerfile path inside the checkout.
    Dockerfile(PathBuf),
    /// Railpack detection, optionally with an explicit build command.
    Railpack { command: Option<String> },
}

/// Why a checkout could not be captured as a Build.
#[derive(Clone, Debug, Eq, Error, PartialEq)]
pub enum Error {
    #[error("invalid Build: {0}")]
    Invalid(String),
    #[error("{0}")]
    Sealed(String),
    #[error("{0}")]
    Io(String),
}

/// Builds whose sources and settings have already been captured.
pub struct CapturedBuild {
    targets: Vec<CapturedTarget>,
    /// The Sealed values a runner fetched for this Build, held for every solve.
    opened: Option<OpenedSealed>,
    /// The GitHub Actions cache a local Build uses.
    local_cache: LocalCache,
    image_runners: ImageRunners,
}

#[derive(Clone, Debug, Default)]
pub struct ImageRunners {
    builder_of: BTreeMap<ServiceName, ServiceName>,
}

impl ImageRunners {
    pub fn runners_of<'a>(
        &'a self,
        builder: &'a ServiceName,
    ) -> impl Iterator<Item = &'a ServiceName> {
        self.builder_of
            .iter()
            .filter(move |(_, from)| *from == builder)
            .map(|(name, _)| name)
    }

    #[must_use]
    pub fn builder_of(&self, runner: &ServiceName) -> Option<&ServiceName> {
        self.builder_of.get(runner)
    }

    /// Each runner and the Service whose image it runs.
    pub fn iter(&self) -> impl Iterator<Item = (&ServiceName, &ServiceName)> {
        self.builder_of.iter()
    }
}

/// The GitHub Actions cache a local Build may read and write.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum LocalCache {
    /// Whatever the runner exposes, each target in a scope of its own name.
    #[default]
    Runner,
    /// A rule's: off, or one scope its policy names.
    Pinned(Option<String>),
}

pub struct CapturedTarget {
    name: ServiceName,
    image: String,
    placement: Placement,
    target: Target,
    build_method: BuildMethod,
    retained_tag: String,
    inputs: BuildInputs,
    /// Whether it builds free: with nothing secret, its image loaded under no name.
    access: Access,
}

impl CapturedTarget {
    #[must_use]
    pub fn name(&self) -> &ServiceName {
        &self.name
    }

    /// The reference the Service requested.
    #[must_use]
    pub fn image(&self) -> &str {
        &self.image
    }

    #[must_use]
    pub fn placement(&self) -> &Placement {
        &self.placement
    }

    #[must_use]
    pub fn target(&self) -> &Target {
        &self.target
    }

    /// The private capture directory, removed when this target is dropped.
    #[must_use]
    pub fn root(&self) -> &Path {
        self.inputs.root()
    }

    /// This target as the Build protocol carries it to a Builder. A free Build's Server
    /// loads its image under no name, so it retains no tag.
    #[must_use]
    pub fn submission(self) -> Submission {
        let retained_tags = match self.access {
            Access::Full => vec![self.retained_tag],
            Access::Free => Vec::new(),
        };
        Submission {
            definition: Definition {
                retained_tags,
                targets: vec![self.target],
                image_contexts: BTreeMap::new(),
                output: Output::Load,
                no_cache: false,
                pull: false,
            },
            access: self.access,
            inputs: self.inputs,
        }
    }
}

/// One captured target as a Builder receives it: [`Input::Start`] with its Definition,
/// then the capture as [`Input::Entry`] and [`Input::Data`] frames, then
/// [`Input::Finish`].
pub struct Submission {
    definition: Definition,
    access: Access,
    inputs: BuildInputs,
}

impl Submission {
    #[must_use]
    pub fn definition(&self) -> &Definition {
        &self.definition
    }

    #[must_use]
    pub fn access(&self) -> Access {
        self.access
    }

    /// Check the capture is one a Builder takes for its access. The Builder opens the
    /// Sealed values; here their files are named, not present. A free Build's capture
    /// drops its registry configuration first.
    ///
    /// # Errors
    /// Names what the Builder would refuse.
    pub fn check(&self) -> Result<(), InputError> {
        let files = match self.access {
            Access::Full => SealedFiles::Pending,
            Access::Free => {
                self.inputs
                    .without_registry_config()
                    .map_err(|error| error.to_string())?;
                SealedFiles::Free
            }
        };
        crate::remote::validate_capture(self.inputs.root(), &self.definition, files).map(drop)
    }

    /// Send the capture as Entry and Data frames, then Finish: what follows
    /// [`Input::Start`] once a Builder admits it.
    ///
    /// # Errors
    /// Reports unreadable or special files, and the first error `send` returns.
    pub fn upload(
        &self,
        send: impl FnMut(Input) -> Result<(), InputError>,
    ) -> Result<(), InputError> {
        crate::remote::upload(self.inputs.root(), send)
    }

    /// [`Self::check`] the capture, then send every frame in order: [`Input::Start`]
    /// with the Definition, then [`Self::upload`]'s.
    ///
    /// # Errors
    /// Reports a capture the Builder would refuse, unreadable files, and the first error
    /// `send` returns.
    pub fn frames(
        &self,
        mut send: impl FnMut(Input) -> Result<(), InputError>,
    ) -> Result<(), InputError> {
        self.check()?;
        send(Input::Start(self.definition.clone()))?;
        self.upload(send)
    }
}

/// Freeze each Service's source and effective variables before any Build runs.
/// Text variables become build variables; a Railpack command is added as
/// `RAILPACK_BUILD_CMD`. Build variables may be exposed in build output or history.
/// Sealed values stay sealed in private material and reach the Build only as
/// secret mounts the Builder opens. A runner that already holds them `opened` plans
/// a Railpack Build with its sealed settings.
///
/// # Errors
/// Rejects Services absent from `intent`, unreadable or unstable source files, and
/// invalid ignore rules.
pub fn capture(
    intent: &DeployIntent,
    specs: BTreeMap<ServiceName, BuildSpec>,
    opened: Option<OpenedSealed>,
) -> Result<CapturedBuild, Error> {
    let targets = specs
        .into_iter()
        .map(|(name, spec)| {
            let service = intent
                .target
                .iter()
                .find(|service| service.name == name)
                .ok_or_else(|| invalid(format!("undefined service '{name}'")))?;
            capture_target(service, spec, opened.as_ref())
        })
        .collect::<Result<_, _>>()?;
    Ok(CapturedBuild {
        targets,
        opened,
        local_cache: LocalCache::Runner,
        image_runners: ImageRunners::default(),
    })
}

fn capture_target(
    service: &RequestedServiceSpec,
    spec: BuildSpec,
    opened: Option<&OpenedSealed>,
) -> Result<CapturedTarget, Error> {
    let mut inputs = BuildInputs::new()?;
    let image = service.container.image.clone();
    let reference = image
        .parse::<oci_client::Reference>()
        .map_err(|error| invalid(error.to_string()))?;
    // A later Build moving the Service tag cannot remove this image before delivery.
    let retained_tag = format!(
        "{}/{}:ployz-build-{}",
        reference.registry(),
        reference.repository(),
        uuid::Uuid::new_v4()
    );
    let mut args: BTreeMap<String, String> = service
        .container
        .environment
        .iter()
        .filter_map(|(key, value)| Some((key.clone(), value.text()?.to_owned())))
        .collect();
    let name = service.name.to_string();
    let (build_method, context, dockerfile, secrets) = match spec.recipe {
        Recipe::Railpack { command } => {
            let sealed = sealed::capture_railpack(service, command.as_deref(), &inputs, opened)?;
            if let Some(command) = command {
                args.insert(crate::railpack::BUILD_CMD.into(), command);
            }
            let config = args
                .get(crate::railpack::CONFIG_FILE)
                .map(String::as_str)
                .or_else(|| opened.and_then(|opened| opened.get(crate::railpack::CONFIG_FILE)));
            let context = inputs.railpack_context(&spec.context, config)?;
            let context = inputs.relative(&context);
            // Railpack variables stay in private upload material, not the recipe.
            inputs.railpack(&crate::Railpack {
                name: name.clone(),
                context: context.clone(),
                variables: std::mem::take(&mut args),
                sealed: sealed.fingerprints,
                refresh_cache: false,
            })?;
            (BuildMethod::Railpack, context, None, BTreeMap::new())
        }
        Recipe::Dockerfile(dockerfile) => {
            let context = inputs.context(&spec.context, &dockerfile)?;
            let file = inputs.dockerfile(&dockerfile)?;
            let sealed = sealed::capture_dockerfile(service, &file, &inputs)?;
            args.extend(sealed.args);
            if !sealed.declared.is_empty() {
                inputs.sealed_args(&name, &sealed.declared)?;
            }
            // Both context and recipe live directly beneath source/.
            let dockerfile = Path::new("..").join(file.file_name().expect("captured recipe"));
            (
                BuildMethod::Dockerfile,
                inputs.relative(&context),
                Some(dockerfile),
                sealed.secrets,
            )
        }
    };
    inputs.verify()?;
    let recipe = CapturedFile {
        services: BTreeMap::from([(
            name.as_str(),
            CapturedService {
                image: &image,
                build: CapturedRecipe {
                    context,
                    dockerfile,
                    args,
                    secrets: secrets.keys().cloned().collect(),
                    tags: vec![image.clone(), retained_tag.clone()],
                },
            },
        )]),
        secrets: &secrets,
    };
    // Buildx interpolates the recipe. Escape dollars so captured values cannot
    // pick up an execution host value or lose a literal dollar.
    let yaml = serde_norway::to_string(&recipe)
        .map_err(|error| Error::Io(format!("encode captured build: {error}")))?
        .replace('$', "$$");
    inputs.recipe(&yaml)?;
    Ok(CapturedTarget {
        target: crate::Target {
            name,
            platforms: Vec::new(),
        },
        name: service.name.clone(),
        image,
        placement: service.placement.clone(),
        build_method,
        retained_tag,
        inputs,
        access: crate::Access::Full,
    })
}

/// The Buildx file BuildKit reads, one Service per capture.
#[derive(Serialize)]
struct CapturedFile<'target> {
    services: BTreeMap<&'target str, CapturedService<'target>>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    secrets: &'target BTreeMap<String, sealed::CapturedSecret>,
}

#[derive(Serialize)]
struct CapturedService<'target> {
    image: &'target str,
    build: CapturedRecipe,
}

#[derive(Serialize)]
struct CapturedRecipe {
    context: PathBuf,
    #[serde(skip_serializing_if = "Option::is_none")]
    dockerfile: Option<PathBuf>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    args: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    secrets: Vec<String>,
    tags: Vec<String>,
}

impl CapturedBuild {
    /// Build every target for exactly `platforms`, with the Actions cache in `scope` or
    /// off without one: a rule's policy, not the runner's environment, decides both.
    pub fn pin_local(&mut self, platforms: Vec<String>, scope: Option<String>) {
        for target in &mut self.targets {
            target.target.platforms.clone_from(&platforms);
        }
        self.local_cache = LocalCache::Pinned(scope);
    }

    /// Images still to produce, with the platforms each must carry.
    pub fn targets(&self) -> impl Iterator<Item = &Target> {
        self.targets.iter().map(|captured| &captured.target)
    }

    /// The captured targets still to build, in order.
    #[must_use]
    pub fn captured(&self) -> &[CapturedTarget] {
        &self.targets
    }

    /// Keep only the targets `keep` accepts, visiting each once in order.
    pub fn retain_targets(&mut self, keep: impl FnMut(&CapturedTarget) -> bool) {
        self.targets.retain(keep);
    }

    /// The captured targets, in order, to submit to a Builder.
    #[must_use]
    pub fn into_targets(self) -> Vec<CapturedTarget> {
        self.targets
    }

    /// The Sealed values a runner fetched for this Build, held for every solve.
    #[must_use]
    pub fn opened(&self) -> Option<&OpenedSealed> {
        self.opened.as_ref()
    }

    #[must_use]
    pub fn local_cache(&self) -> &LocalCache {
        &self.local_cache
    }

    /// Build each of `free` free: with nothing secret, its image loaded under no name and
    /// run by the receipt its Server gives.
    pub fn build_free(&mut self, free: &std::collections::BTreeSet<ServiceName>) {
        for captured in &mut self.targets {
            if free.contains(&captured.name) {
                captured.access = Access::Free;
            }
        }
    }

    pub fn set_image_runners(&mut self, builder_of: BTreeMap<ServiceName, ServiceName>) {
        self.image_runners = ImageRunners { builder_of };
    }

    #[must_use]
    pub fn image_runners(&self) -> &ImageRunners {
        &self.image_runners
    }

    /// The Services it builds free.
    pub fn free(&self) -> impl Iterator<Item = &ServiceName> {
        self.targets
            .iter()
            .filter(|captured| captured.access == Access::Free)
            .map(|captured| &captured.name)
    }

    /// How a Builder is checked for it: free when every target builds free, since a
    /// Server that enforces Device approval refuses a Full Build from Cloud.
    #[must_use]
    pub fn access(&self) -> Access {
        if !self.targets.is_empty()
            && self
                .targets
                .iter()
                .all(|captured| captured.access == Access::Free)
        {
            Access::Free
        } else {
            Access::Full
        }
    }

    /// Owned copies of [`Self::targets`], for requests that carry them.
    #[must_use]
    pub fn to_targets(&self) -> Vec<Target> {
        self.targets().cloned().collect()
    }
}

fn invalid(message: impl Into<String>) -> Error {
    Error::Invalid(message.into())
}

#[cfg(any(test, feature = "test-support"))]
pub mod test_support {
    use ployz_core::DeployIntent;

    /// Image-sourced Cloud Services; each test sets the fields it exercises.
    #[must_use]
    pub fn intent(names: &[&str]) -> DeployIntent {
        let snapshots = names
            .iter()
            .map(|name| {
                serde_json::json!({"config": {
                    "version": 2, "privateDns": name, "healthcheck": {"type": "none"},
                    "restartPolicy": "on-failure",
                    "source": {"type": "image", "version": 1,
                        "image": format!("registry.invalid/{name}:1"), "credentials": {"type": "none"}}
                }})
            })
            .collect::<Vec<_>>();
        ployz_core::config::lower_deployment(
            serde_json::from_value(serde_json::json!({"namespace": "app", "snapshots": snapshots}))
                .unwrap(),
        )
        .unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};
    use test_support::intent;

    pub(super) fn capture_one(
        intent: &DeployIntent,
        spec: BuildSpec,
    ) -> Result<CapturedTarget, Error> {
        let name = intent.target.first().unwrap().name.clone();
        let mut captured = capture(intent, BTreeMap::from([(name, spec)]), None)?;
        Ok(captured.targets.pop().unwrap())
    }

    pub(super) fn recipe(captured: &CapturedTarget) -> serde_norway::Value {
        serde_norway::from_slice(&fs::read(captured.inputs.root().join("compose.yaml")).unwrap())
            .unwrap()
    }

    #[test]
    #[expect(clippy::indexing_slicing, reason = "fixed capture fixture")]
    fn dockerfile_capture_follows_its_ignore_rules_and_freezes_variables() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("repository");
        fs::create_dir_all(source.join("cache")).unwrap();
        fs::write(source.join("cache/keep"), "keep").unwrap();
        fs::write(source.join("cache/drop"), "drop").unwrap();
        fs::write(source.join(".dockerignore"), "cache\n").unwrap();
        fs::write(source.join("app.Dockerfile"), "FROM scratch\n").unwrap();
        fs::write(
            source.join("app.Dockerfile.dockerignore"),
            "cache\n!**/keep\n",
        )
        .unwrap();
        fs::write(source.join("value"), "included").unwrap();
        symlink("value", source.join("link")).unwrap();
        // Docker retains contained links even when their targets are excluded.
        symlink("cache/drop", source.join("dangling")).unwrap();
        let mut intent = intent(&["api"]);
        intent
            .target
            .first_mut()
            .unwrap()
            .container
            .environment
            .insert("PRICE".into(), "$5".into());
        let spec = BuildSpec {
            context: source.clone(),
            recipe: Recipe::Dockerfile(source.join("app.Dockerfile")),
        };
        let captured = capture_one(&intent, spec.clone()).unwrap();
        let recipe = recipe(&captured);
        let build = &recipe["services"]["api"]["build"];
        let context = captured
            .inputs
            .root()
            .join(build["context"].as_str().unwrap());
        assert_eq!(
            fs::read_to_string(context.join("cache/keep")).unwrap(),
            "keep"
        );
        assert!(!context.join("cache/drop").exists());
        assert_eq!(
            fs::read_to_string(context.join("link")).unwrap(),
            "included"
        );
        assert_eq!(
            fs::read_link(context.join("dangling")).unwrap(),
            Path::new("cache/drop")
        );
        assert!(
            context
                .join(build["dockerfile"].as_str().unwrap())
                .is_file()
        );
        // Buildx interpolation cannot turn a literal dollar into a host value.
        assert_eq!(build["args"]["PRICE"].as_str(), Some("$$5"));
        assert_eq!(
            build["tags"],
            serde_norway::to_value([&captured.image, &captured.retained_tag]).unwrap()
        );
        crate::remote::validate_capture(
            captured.inputs.root(),
            &Definition {
                targets: vec![captured.target.clone()],
                retained_tags: vec![captured.retained_tag.clone()],
                image_contexts: BTreeMap::new(),
                output: Output::Load,
                no_cache: false,
                pull: false,
            },
            crate::remote::SealedFiles::Opened,
        )
        .unwrap();
        for target in [root.path().join("outside"), "../outside".into()] {
            fs::write(root.path().join("outside"), "host-only").unwrap();
            symlink(target, source.join("escape")).unwrap();
            let error = capture_one(&intent, spec.clone())
                .err()
                .unwrap()
                .to_string();
            assert!(error.contains("symlink"), "{error}");
            fs::remove_file(source.join("escape")).unwrap();
        }
    }

    #[test]
    #[expect(clippy::indexing_slicing, reason = "fixed capture fixture")]
    fn railpack_capture_applies_config_exclusions_and_keeps_variables_private() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path();
        fs::create_dir_all(source.join("config")).unwrap();
        fs::write(
            source.join(".dockerignore"),
            "*.txt\nconfig\n.dockerignore\n",
        )
        .unwrap();
        fs::write(
            source.join("config/custom.json"),
            "{ // Railpack permits comments\n\"exclude\": [\"!keep.txt\", \"drop.log\",],\n}",
        )
        .unwrap();
        for name in ["drop.txt", "drop.log"] {
            fs::write(source.join(name), "excluded").unwrap();
        }
        fs::write(source.join("keep.txt"), "captured").unwrap();
        let mut intent = intent(&["api"]);
        let environment = &mut intent.target.first_mut().unwrap().container.environment;
        environment.insert("TOKEN".into(), "private-token".into());
        environment.insert("RAILPACK_CONFIG_FILE".into(), "config/custom.json".into());
        let captured = capture_one(
            &intent,
            BuildSpec {
                context: source.to_owned(),
                recipe: Recipe::Railpack {
                    command: Some("make release".into()),
                },
            },
        )
        .unwrap();
        assert_eq!(captured.build_method, BuildMethod::Railpack);
        let recipe = recipe(&captured);
        let build = &recipe["services"]["api"]["build"];
        assert!(build.get("args").is_none());
        let context = captured
            .inputs
            .root()
            .join(build["context"].as_str().unwrap());
        assert_eq!(
            fs::read_to_string(context.join("keep.txt")).unwrap(),
            "captured"
        );
        assert!(context.join("config/custom.json").exists());
        assert!(context.join(".dockerignore").exists());
        for name in ["drop.txt", "drop.log"] {
            assert!(!context.join(name).exists(), "{name}");
        }
        let private: serde_json::Value = serde_json::from_slice(
            &fs::read(captured.inputs.root().join("private/railpack.json")).unwrap(),
        )
        .unwrap();
        let variables = &private[0]["variables"];
        assert_eq!(variables["TOKEN"], "private-token");
        assert_eq!(variables["RAILPACK_BUILD_CMD"], "make release");
        assert!(
            !fs::read_to_string(captured.inputs.root().join("compose.yaml"))
                .unwrap()
                .contains("private-token")
        );
    }

    #[test]
    fn a_submission_streams_start_then_an_upload_a_builder_accepts() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("Dockerfile"), "FROM scratch\n").unwrap();
        fs::write(root.path().join("payload"), "captured").unwrap();
        let submission = capture_one(
            &intent(&["api"]),
            BuildSpec {
                context: root.path().to_owned(),
                recipe: Recipe::Dockerfile(root.path().join("Dockerfile")),
            },
        )
        .unwrap()
        .submission();
        let mut frames = Vec::new();
        submission
            .frames(|frame| {
                frames.push(frame);
                Ok(())
            })
            .unwrap();
        let mut frames = frames.into_iter();
        let Some(Input::Start(definition)) = frames.next() else {
            panic!("the first frame is not Start")
        };
        assert_eq!(
            serde_json::to_value(&definition).unwrap(),
            serde_json::to_value(submission.definition()).unwrap()
        );
        let mut upload = crate::remote::Upload::new().unwrap();
        for frame in frames {
            upload.accept(frame).unwrap();
        }
        upload.complete().unwrap();
    }
}
