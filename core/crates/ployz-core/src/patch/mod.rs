//! A Patch: the changes a person staged for one Environment and hasn't deployed. The CLI
//! keeps one in a local file, Cloud's inbox keeps one per Environment, and a link carries
//! one in its fragment, all in these bytes. A Patch holds no authority: deploying it means
//! a person signs the specs [`overlay`] makes of it.
//!
//! Each edit names the value it changes from, as the person saw it on the Servers, so a
//! Patch staged against one version of a Service lands only on that version or on what the
//! edit already made of it. A Server's newer value is a [`Conflict`], never overwritten.

pub mod confirm;
mod overlay;
mod volume;

pub use overlay::*;
pub use volume::MountedVolume;

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU32;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::{
    ConfigMount, ConfigSpec, ContainerPath, ContainerResources, DockerVolumeName, EnvValue,
    HealthcheckSpec, Namespace, Placement, PortPublication, PreDeployHook, Region, ReplicaRowSpec,
    RequestedServiceSpec, RestartPolicy, SealedIdentity, ServiceConfigGraph, ServiceId,
    ServiceMode, ServiceName, UpdateConfig,
};

/// Authored config, so strict: a field or edit this release doesn't know is refused
/// rather than dropped, and nothing deploys short of what was staged. It is read only
/// through [`Patch::from_json`], which checks that; it has no `Deserialize`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, TS)]
#[serde(into = "PatchWire")]
#[ts(as = "PatchWire")]
pub struct Patch {
    namespace: Namespace,
    services: BTreeMap<ServiceId, ServiceChange>,
    new: Vec<RequestedServiceSpec>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(rename = "Patch")]
pub struct PatchWire {
    pub namespace: Namespace,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[ts(optional, as = "Option<BTreeMap<ServiceId, ServiceChange>>")]
    pub services: BTreeMap<ServiceId, ServiceChange>,
    /// Services the Environment doesn't run yet, by name: each is a draft until a Deploy
    /// starts it, and has no Service ID until then.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<RequestedServiceSpec>>")]
    pub new: Vec<RequestedServiceSpec>,
}

/// What a Patch does to one Service the Servers run.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
#[ts(rename = "PatchServiceChange")]
pub enum ServiceChange {
    /// `name` is the Service's name when it was staged, for display.
    Edit {
        name: ServiceName,
        edits: Vec<Edit>,
    },
    Remove {
        name: ServiceName,
    },
}

impl ServiceChange {
    #[must_use]
    pub fn name(&self) -> &ServiceName {
        match self {
            Self::Edit { name, .. } | Self::Remove { name } => name,
        }
    }
}

/// A value an edit moves a field from, as it was staged, and to.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(rename = "PatchChange")]
pub struct Change<T> {
    pub from: T,
    pub to: T,
}

/// One field of a Service's spec, changed. Each lands only where the field still holds
/// `from` or already holds `to`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
#[ts(rename = "PatchEdit")]
pub enum Edit {
    /// A tag `to` matches the same tag pinned to a digest, as a Deploy pins it.
    Image(Change<String>),
    Command(Change<Vec<String>>),
    Entrypoint(Change<Vec<String>>),
    /// `None` is a variable the Service doesn't set. A Sealed value is the ciphertext as
    /// sealed, carried unopened.
    Var {
        key: String,
        from: Option<EnvValue>,
        to: Option<EnvValue>,
    },
    /// Who the Service's Sealed values open for, set beside the first one sealed.
    SealedIdentity(Change<Option<SealedIdentity>>),
    Healthcheck(Change<Option<HealthcheckSpec>>),
    Resources(Change<ContainerResources>),
    Restart(Change<RestartPolicy>),
    StopTimeout(Change<Option<i64>>),
    StopSignal(Change<Option<String>>),
    Replicas(Change<Replicas>),
    Placement(Change<Placement>),
    Ports(Change<Vec<PortPublication>>),
    PreDeploy(Change<Option<PreDeployHook>>),
    Update(Change<UpdateConfig>),
    /// One config file by name: `None` is a file the Service doesn't have. Its content is
    /// carried whole, as the bytes a container reads.
    Config {
        name: String,
        from: Option<Vec<u8>>,
        to: Option<Vec<u8>>,
    },
    /// Where each config file is mounted in the Service's containers, and as whom.
    ConfigMounts(Change<Vec<ConfigMount>>),
    /// Which Volume the Service mounts at one path, both of them existing. The old copy
    /// always stops before the new one starts, whatever order the Service asks for.
    Volume {
        target: ContainerPath,
        from: Box<MountedVolume>,
        to: Box<MountedVolume>,
    },
}

/// How many copies a Service runs and where, which only change together: `mode` holds the
/// sum of `regions`, and `regions` the sums of `rows`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(rename = "PatchReplicas")]
pub struct Replicas {
    pub mode: ServiceMode,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[ts(optional, as = "Option<BTreeMap<Region, NonZeroU32>>")]
    pub regions: BTreeMap<Region, NonZeroU32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<ReplicaRowSpec>>")]
    pub rows: Vec<ReplicaRowSpec>,
}

impl Replicas {
    #[must_use]
    pub fn of(spec: &RequestedServiceSpec) -> Self {
        Self {
            mode: spec.mode.clone(),
            regions: spec.regions.clone(),
            rows: spec.rows.clone(),
        }
    }

    fn put(self, spec: &mut RequestedServiceSpec) {
        spec.mode = self.mode;
        spec.regions = self.regions;
        spec.rows = self.rows;
    }
}

/// Which field an [`Edit`] changes. A Service has at most one edit per field.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(rename = "PatchField")]
pub enum Field {
    Image,
    Command,
    Entrypoint,
    Var { key: String },
    SealedIdentity,
    Healthcheck,
    Resources,
    Restart,
    StopTimeout,
    StopSignal,
    Replicas,
    Placement,
    Ports,
    PreDeploy,
    Update,
    Config { name: String },
    ConfigMounts,
    Volume { target: ContainerPath },
}

impl std::fmt::Display for Field {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = match self {
            Self::Var { key } => return write!(formatter, "variable {key}"),
            Self::Config { name } => return write!(formatter, "config file {name}"),
            Self::Volume { target } => return write!(formatter, "volume at {target}"),
            Self::Image => "image",
            Self::Command => "start command",
            Self::Entrypoint => "entrypoint",
            Self::SealedIdentity => "sealed identity",
            Self::Healthcheck => "healthcheck",
            Self::Resources => "resources",
            Self::Restart => "restart policy",
            Self::StopTimeout => "stop timeout",
            Self::StopSignal => "stop signal",
            Self::Replicas => "replicas",
            Self::Placement => "placement",
            Self::Ports => "ports",
            Self::PreDeploy => "pre-deploy command",
            Self::Update => "update order",
            Self::ConfigMounts => "config mounts",
        };
        formatter.write_str(name)
    }
}

/// The spec a field edit moved off its base: the Server holds neither `from` nor `to`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Moved;

impl<T: Clone + PartialEq> Change<T> {
    fn land(&self, slot: &mut T) -> Result<(), Moved> {
        self.land_by(slot, |left, right| left == right)
    }

    fn land_by(&self, slot: &mut T, same: impl Fn(&T, &T) -> bool) -> Result<(), Moved> {
        if same(slot, &self.to) {
            Ok(())
        } else if same(slot, &self.from) {
            slot.clone_from(&self.to);
            Ok(())
        } else {
            Err(Moved)
        }
    }

    fn is_noop(&self) -> bool {
        self.from == self.to
    }
}

impl Edit {
    #[must_use]
    pub fn field(&self) -> Field {
        match self {
            Self::Image(_) => Field::Image,
            Self::Command(_) => Field::Command,
            Self::Entrypoint(_) => Field::Entrypoint,
            Self::Var { key, .. } => Field::Var { key: key.clone() },
            Self::SealedIdentity(_) => Field::SealedIdentity,
            Self::Healthcheck(_) => Field::Healthcheck,
            Self::Resources(_) => Field::Resources,
            Self::Restart(_) => Field::Restart,
            Self::StopTimeout(_) => Field::StopTimeout,
            Self::StopSignal(_) => Field::StopSignal,
            Self::Replicas(_) => Field::Replicas,
            Self::Placement(_) => Field::Placement,
            Self::Ports(_) => Field::Ports,
            Self::PreDeploy(_) => Field::PreDeploy,
            Self::Update(_) => Field::Update,
            Self::Config { name, .. } => Field::Config { name: name.clone() },
            Self::ConfigMounts(_) => Field::ConfigMounts,
            Self::Volume { target, .. } => Field::Volume {
                target: target.clone(),
            },
        }
    }

    /// Land this edit on `spec`: set the field to `to` where it holds `from`, and leave it
    /// where it already holds `to`.
    ///
    /// # Errors
    /// [`Moved`] when the field holds neither, and `spec` is left as it was.
    pub fn land(&self, spec: &mut RequestedServiceSpec) -> Result<(), Moved> {
        let container = &mut spec.container;
        match self {
            Self::Image(change) => change.land_by(&mut container.image, |live, image| {
                live == image || crate::authority::deploy::pins_tag(image, live)
            }),
            Self::Command(change) => change.land(&mut container.command),
            Self::Entrypoint(change) => change.land(&mut container.entrypoint),
            Self::Var { key, from, to } => {
                let mut slot = container.environment.get(key).cloned();
                Change {
                    from: from.clone(),
                    to: to.clone(),
                }
                .land(&mut slot)?;
                match slot {
                    Some(value) => container.environment.insert(key.clone(), value),
                    None => container.environment.remove(key),
                };
                Ok(())
            }
            Self::SealedIdentity(change) => change.land(&mut container.sealed_identity),
            Self::Healthcheck(change) => change.land(&mut container.healthcheck),
            Self::Resources(change) => change.land(&mut container.resources),
            Self::Restart(change) => change.land(&mut container.restart),
            Self::StopTimeout(change) => change.land(&mut container.stop_timeout_secs),
            Self::StopSignal(change) => change.land(&mut container.stop_signal),
            Self::Replicas(change) => {
                let mut replicas = Replicas::of(spec);
                change.land(&mut replicas)?;
                replicas.put(spec);
                Ok(())
            }
            Self::Placement(change) => change.land(&mut spec.placement),
            Self::Ports(change) => change.land(&mut spec.ports),
            Self::PreDeploy(change) => change.land(&mut spec.pre_deploy),
            Self::Update(change) => change.land(&mut spec.update),
            Self::Config { .. } | Self::ConfigMounts(_) => {
                let mut files = ConfigFiles::of(spec);
                files.land(self)?;
                files.put(spec).map_err(|_| Moved)
            }
            Self::Volume { target, from, to } => volume::land(spec, target, from, to),
        }
    }

    fn is_noop(&self) -> bool {
        match self {
            Self::Image(change) => change.is_noop(),
            Self::Command(change) | Self::Entrypoint(change) => change.is_noop(),
            Self::Var { from, to, .. } => from == to,
            Self::SealedIdentity(change) => change.is_noop(),
            Self::Healthcheck(change) => change.is_noop(),
            Self::Resources(change) => change.is_noop(),
            Self::Restart(change) => change.is_noop(),
            Self::StopTimeout(change) => change.is_noop(),
            Self::StopSignal(change) => change.is_noop(),
            Self::Replicas(change) => change.is_noop(),
            Self::Placement(change) => change.is_noop(),
            Self::Ports(change) => change.is_noop(),
            Self::PreDeploy(change) => change.is_noop(),
            Self::Update(change) => change.is_noop(),
            Self::Config { from, to, .. } => from == to,
            Self::ConfigMounts(change) => change.is_noop(),
            Self::Volume { from, to, .. } => from.is(to),
        }
    }

    /// This edit followed by `later` on the same field: from this one's base to the later
    /// one's value.
    fn then(self, later: Self) -> Self {
        match (self, later) {
            (Self::Image(first), Self::Image(then)) => Self::Image(first.then(then)),
            (Self::Command(first), Self::Command(then)) => Self::Command(first.then(then)),
            (Self::Entrypoint(first), Self::Entrypoint(then)) => Self::Entrypoint(first.then(then)),
            (Self::Var { key, from, .. }, Self::Var { to, .. }) => Self::Var { key, from, to },
            (Self::SealedIdentity(first), Self::SealedIdentity(then)) => {
                Self::SealedIdentity(first.then(then))
            }
            (Self::Healthcheck(first), Self::Healthcheck(then)) => {
                Self::Healthcheck(first.then(then))
            }
            (Self::Resources(first), Self::Resources(then)) => Self::Resources(first.then(then)),
            (Self::Restart(first), Self::Restart(then)) => Self::Restart(first.then(then)),
            (Self::StopTimeout(first), Self::StopTimeout(then)) => {
                Self::StopTimeout(first.then(then))
            }
            (Self::StopSignal(first), Self::StopSignal(then)) => Self::StopSignal(first.then(then)),
            (Self::Replicas(first), Self::Replicas(then)) => Self::Replicas(first.then(then)),
            (Self::Placement(first), Self::Placement(then)) => Self::Placement(first.then(then)),
            (Self::Ports(first), Self::Ports(then)) => Self::Ports(first.then(then)),
            (Self::PreDeploy(first), Self::PreDeploy(then)) => Self::PreDeploy(first.then(then)),
            (Self::Update(first), Self::Update(then)) => Self::Update(first.then(then)),
            (Self::Config { name, from, .. }, Self::Config { to, .. }) => {
                Self::Config { name, from, to }
            }
            (Self::ConfigMounts(first), Self::ConfigMounts(then)) => {
                Self::ConfigMounts(first.then(then))
            }
            (Self::Volume { target, from, .. }, Self::Volume { to, .. }) => {
                Self::Volume { target, from, to }
            }
            (_, later) => later,
        }
    }

    /// `later` once this edit of the same field was deployed: from the value this one set.
    fn landed_then(self, later: Self) -> Self {
        self.reversed().then(later)
    }

    fn reversed(self) -> Self {
        match self {
            Self::Image(change) => Self::Image(change.reversed()),
            Self::Command(change) => Self::Command(change.reversed()),
            Self::Entrypoint(change) => Self::Entrypoint(change.reversed()),
            Self::Var { key, from, to } => Self::Var {
                key,
                from: to,
                to: from,
            },
            Self::SealedIdentity(change) => Self::SealedIdentity(change.reversed()),
            Self::Healthcheck(change) => Self::Healthcheck(change.reversed()),
            Self::Resources(change) => Self::Resources(change.reversed()),
            Self::Restart(change) => Self::Restart(change.reversed()),
            Self::StopTimeout(change) => Self::StopTimeout(change.reversed()),
            Self::StopSignal(change) => Self::StopSignal(change.reversed()),
            Self::Replicas(change) => Self::Replicas(change.reversed()),
            Self::Placement(change) => Self::Placement(change.reversed()),
            Self::Ports(change) => Self::Ports(change.reversed()),
            Self::PreDeploy(change) => Self::PreDeploy(change.reversed()),
            Self::Update(change) => Self::Update(change.reversed()),
            Self::Config { name, from, to } => Self::Config {
                name,
                from: to,
                to: from,
            },
            Self::ConfigMounts(change) => Self::ConfigMounts(change.reversed()),
            Self::Volume { target, from, to } => Self::Volume {
                target,
                from: to,
                to: from,
            },
        }
    }

    /// Whether `spec` already holds what this edit sets.
    fn runs_on(&self, spec: &RequestedServiceSpec) -> bool {
        let mut landed = spec.clone();
        self.land(&mut landed).is_ok() && landed == *spec
    }
}

/// A difference between two specs the edits made here don't carry, such as a label, a
/// privilege or a Volume: only [`Edit::Volume`] staged on purpose moves a Service to other
/// data, never a rollback.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Unreachable;

/// The edits that make `from`, a spec the Servers run, into `to`, such as a version they
/// kept, each from what `from` holds: a rollback staged as an ordinary change. A version
/// signs no replica count and keeps the one it first ran with, so the count that runs now
/// stays, unless `to` splits it over other regions.
///
/// # Errors
/// [`Unreachable`] when `to` differs from `from` in a way no edit carries.
pub fn edits_to(
    from: &crate::ResolvedServiceSpec,
    to: &RequestedServiceSpec,
) -> Result<Vec<Edit>, Unreachable> {
    let from = from.to_requested();
    let mut to = to.clone();
    let replicated = |spec: &RequestedServiceSpec| {
        matches!(spec.mode, ServiceMode::Replicated { .. }) && spec.rows.is_empty()
    };
    if replicated(&from) && replicated(&to) {
        if from.regions.keys().eq(to.regions.keys()) {
            Replicas::of(&from).put(&mut to);
        } else if to.regions.is_empty() {
            to.mode = from.mode.clone();
        }
    }
    edits_between(&from, &to)
}

/// The edits that make `was` into `to`, each from what `was` holds.
///
/// # Errors
/// [`Unreachable`] when `to` differs from `was` in a way no edit carries.
pub fn edits_between(
    was: &RequestedServiceSpec,
    to: &RequestedServiceSpec,
) -> Result<Vec<Edit>, Unreachable> {
    let (old, new) = (&was.container, &to.container);
    let mut edits = Vec::new();
    let mut edit = |changed: bool, made: Edit| {
        if changed {
            edits.push(made);
        }
    };
    edit(
        old.image != new.image,
        Edit::Image(Change {
            from: old.image.clone(),
            to: new.image.clone(),
        }),
    );
    edit(
        old.command != new.command,
        Edit::Command(Change {
            from: old.command.clone(),
            to: new.command.clone(),
        }),
    );
    edit(
        old.entrypoint != new.entrypoint,
        Edit::Entrypoint(Change {
            from: old.entrypoint.clone(),
            to: new.entrypoint.clone(),
        }),
    );
    let keys: BTreeSet<&String> = old
        .environment
        .keys()
        .chain(new.environment.keys())
        .collect();
    for key in keys {
        let (before, after) = (old.environment.get(key), new.environment.get(key));
        edit(
            before != after,
            Edit::Var {
                key: key.clone(),
                from: before.cloned(),
                to: after.cloned(),
            },
        );
    }
    edit(
        old.sealed_identity != new.sealed_identity,
        Edit::SealedIdentity(Change {
            from: old.sealed_identity.clone(),
            to: new.sealed_identity.clone(),
        }),
    );
    edit(
        old.healthcheck != new.healthcheck,
        Edit::Healthcheck(Change {
            from: old.healthcheck.clone(),
            to: new.healthcheck.clone(),
        }),
    );
    edit(
        old.resources != new.resources,
        Edit::Resources(Change {
            from: old.resources.clone(),
            to: new.resources.clone(),
        }),
    );
    edit(
        old.restart != new.restart,
        Edit::Restart(Change {
            from: old.restart,
            to: new.restart,
        }),
    );
    edit(
        old.stop_timeout_secs != new.stop_timeout_secs,
        Edit::StopTimeout(Change {
            from: old.stop_timeout_secs,
            to: new.stop_timeout_secs,
        }),
    );
    edit(
        old.stop_signal != new.stop_signal,
        Edit::StopSignal(Change {
            from: old.stop_signal.clone(),
            to: new.stop_signal.clone(),
        }),
    );
    let (replicas_was, replicas_now) = (Replicas::of(was), Replicas::of(to));
    edit(
        replicas_was != replicas_now,
        Edit::Replicas(Change {
            from: replicas_was,
            to: replicas_now,
        }),
    );
    edit(
        was.placement != to.placement,
        Edit::Placement(Change {
            from: was.placement.clone(),
            to: to.placement.clone(),
        }),
    );
    edit(
        was.ports != to.ports,
        Edit::Ports(Change {
            from: was.ports.clone(),
            to: to.ports.clone(),
        }),
    );
    edit(
        was.pre_deploy != to.pre_deploy,
        Edit::PreDeploy(Change {
            from: was.pre_deploy.clone(),
            to: to.pre_deploy.clone(),
        }),
    );
    edit(
        was.update != to.update,
        Edit::Update(Change {
            from: was.update.clone(),
            to: to.update.clone(),
        }),
    );
    let names: BTreeSet<&String> = (was.configs().iter().map(|config| &config.name))
        .chain(to.configs().iter().map(|config| &config.name))
        .collect();
    for name in names {
        let content = |spec: &RequestedServiceSpec| {
            (spec.configs().iter())
                .find(|config| config.name == *name)
                .map(|config| config.content.clone())
        };
        let (before, after) = (content(was), content(to));
        edit(
            before != after,
            Edit::Config {
                name: name.clone(),
                from: before,
                to: after,
            },
        );
    }
    edit(
        was.config_mounts() != to.config_mounts(),
        Edit::ConfigMounts(Change {
            from: was.config_mounts().to_vec(),
            to: to.config_mounts().to_vec(),
        }),
    );
    let mut landed = was.clone();
    let result = land_edits(&edits, &mut landed);
    if !result.moved.is_empty() || result.invalid_configs.is_some() || landed != *to {
        return Err(Unreachable);
    }
    Ok(edits)
}

/// A Service's config files and their mounts, edited together: a mount must name a file
/// only once every edit of the Service has landed.
struct ConfigFiles {
    configs: Vec<ConfigSpec>,
    mounts: Vec<ConfigMount>,
}

/// Config files and mounts that don't agree: a mount names a file the Service doesn't have,
/// or two files share a name.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InvalidConfigs(pub String);

impl ConfigFiles {
    fn of(spec: &RequestedServiceSpec) -> Self {
        Self {
            configs: spec.configs().to_vec(),
            mounts: spec.config_mounts().to_vec(),
        }
    }

    fn land(&mut self, edit: &Edit) -> Result<(), Moved> {
        match edit {
            Edit::Config { name, from, to } => {
                let at = self.configs.iter().position(|config| config.name == *name);
                let mut slot = at
                    .and_then(|at| self.configs.get(at))
                    .map(|config| config.content.clone());
                Change {
                    from: from.clone(),
                    to: to.clone(),
                }
                .land(&mut slot)?;
                match (at, slot) {
                    (Some(at), Some(content)) => {
                        if let Some(config) = self.configs.get_mut(at) {
                            config.content = content;
                        }
                    }
                    (Some(at), None) => {
                        self.configs.remove(at);
                    }
                    (None, Some(content)) => self.configs.push(ConfigSpec {
                        name: name.clone(),
                        content,
                    }),
                    (None, None) => {}
                }
                Ok(())
            }
            Edit::ConfigMounts(change) => change.land(&mut self.mounts),
            Edit::Image(_)
            | Edit::Command(_)
            | Edit::Entrypoint(_)
            | Edit::Var { .. }
            | Edit::SealedIdentity(_)
            | Edit::Healthcheck(_)
            | Edit::Resources(_)
            | Edit::Restart(_)
            | Edit::StopTimeout(_)
            | Edit::StopSignal(_)
            | Edit::Replicas(_)
            | Edit::Placement(_)
            | Edit::Ports(_)
            | Edit::PreDeploy(_)
            | Edit::Update(_)
            | Edit::Volume { .. } => Ok(()),
        }
    }

    fn put(self, spec: &mut RequestedServiceSpec) -> Result<(), InvalidConfigs> {
        let graph = ServiceConfigGraph::parse(self.configs, self.mounts)
            .map_err(|error| InvalidConfigs(error.to_string()))?;
        spec.set_config_graph(graph)
            .map_err(|error| InvalidConfigs(error.to_string()))
    }
}

/// What landing a Service's edits left: the fields whose base moved, and why its config
/// files and mounts don't agree once all landed.
#[derive(Debug, Default)]
pub struct Landed {
    pub moved: BTreeSet<Field>,
    pub invalid_configs: Option<InvalidConfigs>,
}

/// Land each of one Service's `edits` on `spec`, its config edits on the files and mounts
/// together, which must agree only once every edit has landed.
pub fn land_edits(edits: &[Edit], spec: &mut RequestedServiceSpec) -> Landed {
    let mut landed = Landed::default();
    let mut files = ConfigFiles::of(spec);
    let mut touches_configs = false;
    for edit in edits {
        let result = match edit {
            Edit::Config { .. } | Edit::ConfigMounts(_) => {
                touches_configs = true;
                files.land(edit)
            }
            Edit::Image(_)
            | Edit::Command(_)
            | Edit::Entrypoint(_)
            | Edit::Var { .. }
            | Edit::SealedIdentity(_)
            | Edit::Healthcheck(_)
            | Edit::Resources(_)
            | Edit::Restart(_)
            | Edit::StopTimeout(_)
            | Edit::StopSignal(_)
            | Edit::Replicas(_)
            | Edit::Placement(_)
            | Edit::Ports(_)
            | Edit::PreDeploy(_)
            | Edit::Update(_)
            | Edit::Volume { .. } => edit.land(spec),
        };
        if result.is_err() {
            landed.moved.insert(edit.field());
        }
    }
    if touches_configs && let Err(invalid) = files.put(spec) {
        landed.invalid_configs = Some(invalid);
    }
    landed
}

impl<T> Change<T> {
    fn then(self, later: Self) -> Self {
        Self {
            from: self.from,
            to: later.to,
        }
    }

    fn reversed(self) -> Self {
        Self {
            from: self.to,
            to: self.from,
        }
    }
}

#[derive(Clone, Debug, thiserror::Error)]
pub enum PatchError {
    #[error("A Patch changes the {field} of Service {service} twice.")]
    FieldTwice { service: ServiceName, field: Field },
    #[error("A Patch adds Service {0} twice.")]
    NewTwice(ServiceName),
    #[error("A Patch edits Service {0} without changing anything.")]
    EmptyEdit(ServiceName),
    #[error("This Patch link is damaged.")]
    Fragment,
    #[error("This Patch isn't a Patch.")]
    Json(#[source] std::sync::Arc<serde_json::Error>),
    /// A newer release staged a setting at `at` that this release reads past: deploying
    /// the Patch here would leave it out.
    #[error("This Patch sets {at}, which this version of Ployz doesn't know.")]
    Unknown { at: String },
}

/// Refuse `raw`, the JSON `typed` was parsed from, when parsing left any of it out. The
/// spec types read past fields they don't know, as Servers must; a Patch is authored, and
/// one setting dropped on its way to a signature deploys less than was staged. A Patch has
/// no version: this is how an older release refuses a newer one's.
///
/// # Errors
/// [`PatchError::Unknown`] naming the first field left out.
pub fn refuse_dropped<T: Serialize>(raw: &serde_json::Value, typed: &T) -> Result<(), PatchError> {
    let kept = serde_json::to_string(typed)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or(serde_json::Value::Null);
    match dropped(raw, &kept) {
        Some(at) => Err(PatchError::Unknown { at }),
        None => Ok(()),
    }
}

/// The fields of a Patch's types that serde writes only when set: spelled out empty, as
/// another writer may, they drop nothing. A field a later release starts skipping joins
/// this list, or its Patches read as carrying an unknown field.
const SKIPPED_WHEN_EMPTY: &[&str] = &[
    "labels",
    "new",
    "only",
    "open",
    "regions",
    "restored",
    "rows",
    "servers",
    "services",
    "shared_writes",
    "snapshot_before_start",
    "without",
];

fn is_empty(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Bool(set) => !set,
        serde_json::Value::Array(items) => items.is_empty(),
        serde_json::Value::Object(fields) => fields.is_empty(),
        serde_json::Value::Null | serde_json::Value::Number(_) | serde_json::Value::String(_) => {
            false
        }
    }
}

/// The path of the first value in `raw` that `kept` lacks. A `null` left out, as a field
/// serialized only when set is, carries nothing. A list is matched as a set: an item named
/// twice, as a set keeps it once, drops nothing.
fn dropped(raw: &serde_json::Value, kept: &serde_json::Value) -> Option<String> {
    use serde_json::Value;
    match (raw, kept) {
        (Value::Object(raw), Value::Object(kept)) => {
            raw.iter().find_map(|(key, value)| match kept.get(key) {
                Some(kept) => dropped(value, kept).map(|at| format!("{key}.{at}")),
                None if value.is_null() => None,
                None if SKIPPED_WHEN_EMPTY.contains(&key.as_str()) && is_empty(value) => None,
                None => Some(key.clone()),
            })
        }
        (Value::Array(raw), Value::Array(kept)) => {
            raw.iter().enumerate().find_map(|(index, raw)| {
                let matched = kept.iter().any(|kept| dropped(raw, kept).is_none());
                (!matched).then(|| {
                    let deepest = kept.iter().filter_map(|kept| dropped(raw, kept)).next();
                    format!("{index}.{}", deepest.unwrap_or_default())
                })
            })
        }
        _ => None,
    }
    .map(|at| at.trim_end_matches('.').to_owned())
}

impl Patch {
    fn from_wire(wire: PatchWire) -> Result<Self, PatchError> {
        for change in wire.services.values() {
            let ServiceChange::Edit { name, edits } = change else {
                continue;
            };
            if edits.is_empty() {
                return Err(PatchError::EmptyEdit(name.clone()));
            }
            let mut fields = BTreeSet::new();
            for edit in edits {
                let field = edit.field();
                if !fields.insert(field.clone()) {
                    return Err(PatchError::FieldTwice {
                        service: name.clone(),
                        field,
                    });
                }
            }
        }
        let mut names = BTreeSet::new();
        for spec in &wire.new {
            if !names.insert(&spec.name) {
                return Err(PatchError::NewTwice(spec.name.clone()));
            }
        }
        Ok(Self {
            namespace: wire.namespace,
            services: wire.services,
            new: wire.new,
        })
    }
}

impl From<Patch> for PatchWire {
    fn from(patch: Patch) -> Self {
        Self {
            namespace: patch.namespace,
            services: patch.services,
            new: patch.new,
        }
    }
}

impl Patch {
    /// A Patch that changes nothing yet: an Environment with nothing running is one.
    #[must_use]
    pub fn empty(namespace: Namespace) -> Self {
        Self {
            namespace,
            services: BTreeMap::new(),
            new: Vec::new(),
        }
    }

    #[must_use]
    pub fn namespace(&self) -> &Namespace {
        &self.namespace
    }

    #[must_use]
    pub fn services(&self) -> &BTreeMap<ServiceId, ServiceChange> {
        &self.services
    }

    #[must_use]
    pub fn new_services(&self) -> &[RequestedServiceSpec] {
        &self.new
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.services.is_empty() && self.new.is_empty()
    }

    /// Whether this moves `service` onto another Volume.
    #[must_use]
    pub fn switches_volume(&self, service: &ServiceId) -> bool {
        !self.volumes_switched_to(service).is_empty()
    }

    /// The Volumes this moves `service` onto, by the names it declares.
    pub(crate) fn volumes_switched_to(&self, service: &ServiceId) -> Vec<&DockerVolumeName> {
        let Some(ServiceChange::Edit { edits, .. }) = self.services.get(service) else {
            return Vec::new();
        };
        (edits.iter())
            .filter_map(|edit| {
                let Edit::Volume { to, .. } = edit else {
                    return None;
                };
                Some(&to.name)
            })
            .collect()
    }

    /// Stage `edit` on Service `service`, called `name`. A second edit of a field keeps the
    /// first one's `from`, and an edit back to it unstages the field. Staging on a Service
    /// staged for removal does nothing: the removal wins until it is unstaged.
    pub fn stage(&mut self, service: ServiceId, name: ServiceName, edit: Edit) {
        let change = self.services.entry(service).or_insert(ServiceChange::Edit {
            name,
            edits: Vec::new(),
        });
        let ServiceChange::Edit { edits, .. } = change else {
            return;
        };
        let field = edit.field();
        let edit = match edits.iter().position(|staged| staged.field() == field) {
            Some(index) => edits.remove(index).then(edit),
            None => edit,
        };
        if !edit.is_noop() {
            edits.push(edit);
            edits.sort_by_key(Edit::field);
        }
        if edits.is_empty() {
            self.services.remove(&service);
        }
    }

    /// Stage removing Service `service`, called `name`, in place of any edit staged on it.
    pub fn remove(&mut self, service: ServiceId, name: ServiceName) {
        self.services
            .insert(service, ServiceChange::Remove { name });
    }

    pub fn unstage(&mut self, service: &ServiceId) {
        self.services.remove(service);
    }

    /// Stage a new Service, or replace the draft of the same name.
    pub fn put_new(&mut self, spec: RequestedServiceSpec) {
        match self.new.iter_mut().find(|draft| draft.name == spec.name) {
            Some(draft) => *draft = spec,
            None => {
                self.new.push(spec);
                self.new.sort_by(|left, right| left.name.cmp(&right.name));
            }
        }
    }

    pub fn drop_new(&mut self, name: &ServiceName) {
        self.new.retain(|draft| draft.name != *name);
    }

    /// The Patch as the compact JSON a file and Cloud's inbox keep.
    #[must_use]
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("a Patch is JSON")
    }

    /// # Errors
    /// [`PatchError::Json`] when `text` isn't a Patch, and the other variants when it is one
    /// no client could stage.
    pub fn from_json(text: &str) -> Result<Self, PatchError> {
        let json = |error| PatchError::Json(std::sync::Arc::new(error));
        let patch = Self::from_wire(serde_json::from_str::<PatchWire>(text).map_err(json)?)?;
        refuse_dropped(&serde_json::from_str(text).map_err(json)?, &patch)?;
        Ok(patch)
    }

    /// The Patch as a link's fragment: its JSON, base64url without padding.
    #[must_use]
    pub fn to_fragment(&self) -> String {
        URL_SAFE_NO_PAD.encode(self.to_json())
    }

    /// # Errors
    /// [`PatchError::Fragment`] when `fragment` isn't base64url text, and
    /// [`Self::from_json`]'s errors for what it decodes to.
    pub fn from_fragment(fragment: &str) -> Result<Self, PatchError> {
        let bytes = URL_SAFE_NO_PAD
            .decode(fragment.trim_start_matches('#'))
            .map_err(|_| PatchError::Fragment)?;
        let text = std::str::from_utf8(&bytes).map_err(|_| PatchError::Fragment)?;
        Self::from_json(text)
    }
}

#[cfg(test)]
#[path = "patch_tests.rs"]
mod tests;

/// Take out of `patch`, staging as it is now, each change `staged` held of a Service that
/// `shipped` deployed. A field staged again since keeps its new value, which counts from the
/// one that was deployed: left on the older base, it would read as a conflict for good.
pub fn drop_shipped(patch: &mut Patch, staged: &Patch, shipped: &Patch) {
    for (id, change) in staged.services() {
        if !shipped.services().contains_key(id) {
            continue;
        }
        if let (ServiceChange::Edit { edits: went, .. }, Some(ServiceChange::Edit { edits, .. })) =
            (change, patch.services.get_mut(id))
        {
            *edits = (std::mem::take(edits).into_iter())
                .map(
                    |edit| match went.iter().find(|went| went.field() == edit.field()) {
                        Some(went) => went.clone().landed_then(edit),
                        None => edit,
                    },
                )
                .filter(|edit| !edit.is_noop())
                .collect();
            if edits.is_empty() {
                patch.unstage(id);
            }
        } else if patch.services().get(id) == Some(change) {
            patch.unstage(id);
        }
    }
    for draft in staged.new_services() {
        let went = (shipped.new_services().iter()).any(|shipped| shipped.name == draft.name);
        if went && patch.new_services().contains(draft) {
            patch.drop_new(&draft.name);
        }
    }
}
