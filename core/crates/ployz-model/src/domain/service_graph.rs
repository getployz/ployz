//! Validated Service Volume and Config definition-plus-mount graphs.

use std::collections::{BTreeMap, BTreeSet};

use super::{ConfigMount, ConfigSpec, ServiceMount, ServiceVolume, VolumeSource};
use crate::{DockerVolumeName, ServiceVolumeReference};

/// Service Volume definitions together with the mounts that refer to them.
///
/// Duplicate references and dangling mounts are rejected. Unused definitions,
/// repeated mounts, and compatible aliases for one Docker Volume stay legal.
/// [`ServiceMountGraph`] additionally admits destinations across Volumes and Configs.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ServiceVolumeGraph {
    volumes: Vec<ServiceVolume>,
    mounts: Vec<ServiceMount>,
}

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum ServiceVolumeGraphError {
    #[error("duplicate Service Volume Reference: {reference}")]
    DuplicateVolumeReference { reference: ServiceVolumeReference },
    #[error("mount references an undeclared Service Volume: {reference}")]
    UnknownVolumeReference { reference: ServiceVolumeReference },
    /// Two references describe incompatible sources for one physical Docker Volume.
    #[error("incompatible Service Volume aliases use Docker Volume {name}")]
    IncompatibleVolumeAliases { name: DockerVolumeName },
    #[error("resolved Service Volume {reference} has no Namespace scope")]
    UnscopedVolume { reference: ServiceVolumeReference },
}

impl ServiceVolumeGraph {
    /// Build a graph from Volume definitions and the mounts that refer to them.
    ///
    /// # Errors
    ///
    /// Returns [`ServiceVolumeGraphError`] when two definitions share a
    /// reference, a mount names a reference that was not declared, or an
    /// alias for one Docker Volume declares an incompatible source shape.
    pub fn parse(
        volumes: Vec<ServiceVolume>,
        mounts: Vec<ServiceMount>,
    ) -> Result<Self, ServiceVolumeGraphError> {
        let mut references = BTreeSet::new();
        let mut docker_volumes = BTreeMap::<&DockerVolumeName, &VolumeSource>::new();
        for volume in &volumes {
            if !references.insert(&volume.reference) {
                return Err(ServiceVolumeGraphError::DuplicateVolumeReference {
                    reference: volume.reference.clone(),
                });
            }
            let Some(name) = volume.source.docker_volume_name() else {
                continue;
            };
            if docker_volumes
                .insert(name, &volume.source)
                .is_some_and(|existing| existing != &volume.source)
            {
                return Err(ServiceVolumeGraphError::IncompatibleVolumeAliases {
                    name: name.clone(),
                });
            }
        }
        for mount in &mounts {
            if !references.contains(&mount.volume) {
                return Err(ServiceVolumeGraphError::UnknownVolumeReference {
                    reference: mount.volume.clone(),
                });
            }
        }
        Ok(Self { volumes, mounts })
    }

    /// Scope managed declarations and revalidate aliases after physical names change.
    ///
    /// # Errors
    ///
    /// Returns an incompatible-alias error if scoping creates a physical-name collision.
    pub fn scope_to_namespace(
        self,
        namespace: &crate::Namespace,
    ) -> Result<Self, ServiceVolumeGraphError> {
        let (mut volumes, mounts) = self.into_parts();
        for volume in &mut volumes {
            volume.source.scope_to_namespace(namespace);
        }
        Self::parse(volumes, mounts)
    }

    /// Whether every birth among the declarations was minted in `namespace`. A birth from
    /// another Environment names data that Environment approved, never this one's.
    #[must_use]
    pub fn born_in(&self, namespace: &crate::Namespace) -> bool {
        self.volumes
            .iter()
            .filter_map(|volume| volume.source.birth())
            .all(|birth| &birth.namespace == namespace)
    }

    #[must_use]
    pub fn volumes(&self) -> &[ServiceVolume] {
        &self.volumes
    }

    #[must_use]
    pub fn mounts(&self) -> &[ServiceMount] {
        &self.mounts
    }

    /// Volume definition for a mount that belongs to this graph.
    ///
    /// # Panics
    ///
    /// Panics if `mount` names a reference that is not in this graph. [`parse`](Self::parse)
    /// rejects dangling mounts, so that is a programmer bug.
    #[must_use]
    pub fn volume_for(&self, mount: &ServiceMount) -> &ServiceVolume {
        self.volumes
            .iter()
            .find(|volume| volume.reference == mount.volume)
            .expect("ServiceVolumeGraph::parse rejects dangling mounts")
    }

    pub fn mounts_of<'a>(
        &'a self,
        volume: &'a crate::VolumeOrigin,
    ) -> impl Iterator<Item = &'a ServiceMount> {
        self.mounts.iter().filter(move |mount| {
            self.volume_for(mount)
                .source
                .birth()
                .and_then(|birth| crate::VolumeOrigin::of(birth).ok())
                .as_ref()
                == Some(volume)
        })
    }

    /// Whether `other` mounts the Volume born as `its` at the same paths, in the same way,
    /// as this graph mounts the one born as `volume`, whatever each graph calls it.
    #[must_use]
    pub fn mounts_alike(
        &self,
        volume: &crate::VolumeOrigin,
        other: &Self,
        its: &crate::VolumeOrigin,
    ) -> bool {
        let theirs: Vec<&ServiceMount> = other.mounts_of(its).collect();
        let mine: Vec<&ServiceMount> = self.mounts_of(volume).collect();
        !mine.is_empty()
            && mine.len() == theirs.len()
            && mine.iter().all(|mount| {
                theirs.iter().any(|their| {
                    **their
                        == ServiceMount {
                            volume: their.volume.clone(),
                            ..(*mount).clone()
                        }
                })
            })
    }

    /// Volume definitions used by mounts, including repeated mounts of one definition.
    pub fn mounted_volumes(&self) -> impl Iterator<Item = &ServiceVolume> {
        self.mounts.iter().map(|mount| self.volume_for(mount))
    }

    /// Mounted Provisioned Volume definitions, including repeated mounts.
    pub fn mounted_provisioned_volumes(&self) -> impl Iterator<Item = &ServiceVolume> {
        self.mounted_volumes().filter(|volume| {
            matches!(
                volume.source.kind(),
                crate::RawVolumeSource::Provisioned { .. }
            )
        })
    }

    /// Whether any mounted source requires Provisioned storage capability.
    #[must_use]
    pub fn has_mounted_provisioned_volume(&self) -> bool {
        self.mounted_provisioned_volumes().next().is_some()
    }

    pub(crate) fn into_parts(self) -> (Vec<ServiceVolume>, Vec<ServiceMount>) {
        (self.volumes, self.mounts)
    }
}

/// Config definitions together with the mounts that refer to them.
///
/// Duplicate names and dangling mounts are rejected. Unused definitions and
/// repeated mounts stay legal. Destination admission belongs to [`ServiceMountGraph`].
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ServiceConfigGraph {
    configs: Vec<ConfigSpec>,
    mounts: Vec<ConfigMount>,
}

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum ServiceConfigGraphError {
    #[error("duplicate config name: {name}")]
    DuplicateConfigName { name: String },
    #[error("config mount references an undeclared config: {name}")]
    UnknownConfigName { name: String },
}

impl ServiceConfigGraph {
    /// Build a graph from Config definitions and the mounts that refer to them.
    ///
    /// # Errors
    ///
    /// Returns [`ServiceConfigGraphError`] when two definitions share a name or
    /// a mount names a config that was not declared.
    pub fn parse(
        configs: Vec<ConfigSpec>,
        mounts: Vec<ConfigMount>,
    ) -> Result<Self, ServiceConfigGraphError> {
        let mut names = BTreeSet::new();
        for config in &configs {
            if !names.insert(config.name.as_str()) {
                return Err(ServiceConfigGraphError::DuplicateConfigName {
                    name: config.name.clone(),
                });
            }
        }
        for mount in &mounts {
            if !names.contains(mount.config_name.as_str()) {
                return Err(ServiceConfigGraphError::UnknownConfigName {
                    name: mount.config_name.clone(),
                });
            }
        }
        Ok(Self { configs, mounts })
    }

    #[must_use]
    pub fn configs(&self) -> &[ConfigSpec] {
        &self.configs
    }

    pub fn configs_mut(&mut self) -> &mut [ConfigSpec] {
        &mut self.configs
    }

    #[must_use]
    pub fn mounts(&self) -> &[ConfigMount] {
        &self.mounts
    }

    /// Config definition for a mount that belongs to this graph.
    ///
    /// # Panics
    ///
    /// Panics if `mount` names a config that is not in this graph. [`parse`](Self::parse)
    /// rejects dangling mounts, so that is a programmer bug.
    #[must_use]
    pub fn config_for(&self, mount: &ConfigMount) -> &ConfigSpec {
        self.configs
            .iter()
            .find(|config| config.name == mount.config_name)
            .expect("ServiceConfigGraph::parse rejects dangling mounts")
    }

    pub(crate) fn into_parts(self) -> (Vec<ConfigSpec>, Vec<ConfigMount>) {
        (self.configs, self.mounts)
    }
}

/// Failure to read a Service spec as validated Volume and Config graphs.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum ServiceSpecGraphError {
    #[error("mount target resolves to root /")]
    RootMountTarget,
    #[error("duplicate effective mount target: {target}")]
    DuplicateMountTarget { target: crate::ContainerPath },
    #[error(transparent)]
    Volume(#[from] ServiceVolumeGraphError),
    #[error(transparent)]
    Config(#[from] ServiceConfigGraphError),
}

/// A graph whose managed sources all carry privately established Namespace scope.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ResolvedServiceVolumeGraph(ServiceVolumeGraph);

impl TryFrom<ServiceVolumeGraph> for ResolvedServiceVolumeGraph {
    type Error = ServiceVolumeGraphError;
    fn try_from(graph: ServiceVolumeGraph) -> Result<Self, Self::Error> {
        if let Some(volume) = graph
            .volumes()
            .iter()
            .find(|volume| !volume.source.is_resolved())
        {
            return Err(ServiceVolumeGraphError::UnscopedVolume {
                reference: volume.reference.clone(),
            });
        }
        Ok(Self(graph))
    }
}
impl std::ops::Deref for ResolvedServiceVolumeGraph {
    type Target = ServiceVolumeGraph;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl ResolvedServiceVolumeGraph {
    /// Preserve exact scoped source identity for an observed scale request.
    #[must_use]
    pub fn to_requested(&self) -> ServiceVolumeGraph {
        self.0.clone()
    }
    /// Consume this graph while retaining its scoped sources.
    #[must_use]
    pub fn into_requested(self) -> ServiceVolumeGraph {
        self.0
    }

    pub(crate) fn into_parts(self) -> (Vec<ServiceVolume>, Vec<ServiceMount>) {
        self.0.into_parts()
    }
}

/// Volume and Config graphs admitted together with unique effective destinations.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ServiceMountGraph {
    volumes: ServiceVolumeGraph,
    configs: ServiceConfigGraph,
}

impl ServiceMountGraph {
    /// Admit the combined mounts and retain their canonical Linux destinations.
    ///
    /// # Errors
    /// Rejects root destinations and repeated effective destinations.
    pub fn parse(
        mut volumes: ServiceVolumeGraph,
        mut configs: ServiceConfigGraph,
    ) -> Result<Self, ServiceSpecGraphError> {
        let mut destinations = BTreeSet::new();
        for mount in &mut volumes.mounts {
            mount.target = admit_target(mount.target.as_str(), &mut destinations)?;
        }
        for mount in &mut configs.mounts {
            let default = format!("/{}", mount.config_name);
            mount.target = Some(admit_target(
                mount
                    .target
                    .as_ref()
                    .map_or(default.as_str(), |target| target.as_str()),
                &mut destinations,
            )?);
        }
        Ok(Self { volumes, configs })
    }

    /// Admitted Volume declarations and mounts.
    #[must_use]
    pub fn volume_graph(&self) -> &ServiceVolumeGraph {
        &self.volumes
    }
    /// Admitted Config declarations and mounts.
    #[must_use]
    pub fn config_graph(&self) -> &ServiceConfigGraph {
        &self.configs
    }

    pub fn configs_mut(&mut self) -> &mut [ConfigSpec] {
        self.configs.configs_mut()
    }

    /// These mounts with their Volume declarations replaced, admitted together with the
    /// Config mounts this graph keeps.
    ///
    /// # Errors
    /// Rejects root destinations and repeated effective destinations.
    pub fn with_volumes(&self, volumes: ServiceVolumeGraph) -> Result<Self, ServiceSpecGraphError> {
        Self::parse(volumes, self.configs.clone())
    }

    /// These mounts with their Config declarations replaced, admitted together with the
    /// Volume mounts this graph keeps.
    ///
    /// # Errors
    /// Rejects root destinations and repeated effective destinations.
    pub fn with_configs(&self, configs: ServiceConfigGraph) -> Result<Self, ServiceSpecGraphError> {
        Self::parse(self.volumes.clone(), configs)
    }

    /// Scope sources without changing the admitted destinations.
    ///
    /// # Errors
    /// Rejects physical volume aliases made incompatible by scoping.
    pub fn scope_to_namespace(
        self,
        namespace: &crate::Namespace,
    ) -> Result<Self, ServiceVolumeGraphError> {
        Ok(Self {
            volumes: self.volumes.scope_to_namespace(namespace)?,
            configs: self.configs,
        })
    }

    /// This graph with every Provisioned Volume's maximum set to one fixed value.
    #[must_use]
    pub fn with_bounds_cleared(&self) -> Self {
        let volumes = self
            .volumes
            .volumes
            .iter()
            .map(|volume| ServiceVolume {
                reference: volume.reference.clone(),
                source: volume.source.with_bound_cleared(),
            })
            .collect();
        Self {
            volumes: ServiceVolumeGraph {
                volumes,
                mounts: self.volumes.mounts.clone(),
            },
            configs: self.configs.clone(),
        }
    }

    /// Puts every managed Volume back under the name its spec declares, the only form a
    /// declaration can travel in: its wire carries no scope.
    pub fn unscope(&mut self) {
        for volume in &mut self.volumes.volumes {
            volume.source.unscope();
        }
    }

    /// These mounts with `birth` asked for each managed Volume that carries none, by the
    /// name it is declared under. Every alias of one Volume gets the same answer, so
    /// aliases stay compatible.
    #[must_use]
    pub fn with_births(
        &self,
        mut birth: impl FnMut(&DockerVolumeName) -> Option<crate::VolumeBirth>,
    ) -> Self {
        let volumes = self
            .volumes
            .volumes
            .iter()
            .map(|volume| ServiceVolume {
                reference: volume.reference.clone(),
                source: volume.source.born(&mut birth),
            })
            .collect();
        Self {
            volumes: ServiceVolumeGraph {
                volumes,
                mounts: self.volumes.mounts.clone(),
            },
            configs: self.configs.clone(),
        }
    }

    pub(crate) fn into_parts(self) -> (ServiceVolumeGraph, ServiceConfigGraph) {
        (self.volumes, self.configs)
    }
}

/// Admitted mounts whose managed Volume sources also have Namespace scope.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ResolvedServiceMountGraph {
    volumes: ResolvedServiceVolumeGraph,
    configs: ServiceConfigGraph,
}

impl TryFrom<ServiceMountGraph> for ResolvedServiceMountGraph {
    type Error = ServiceVolumeGraphError;
    fn try_from(graph: ServiceMountGraph) -> Result<Self, Self::Error> {
        Ok(Self {
            volumes: graph.volumes.try_into()?,
            configs: graph.configs,
        })
    }
}

impl ResolvedServiceMountGraph {
    /// Admitted Volume declarations and mounts.
    #[must_use]
    pub fn volume_graph(&self) -> &ResolvedServiceVolumeGraph {
        &self.volumes
    }
    /// Admitted Config declarations and mounts.
    #[must_use]
    pub fn config_graph(&self) -> &ServiceConfigGraph {
        &self.configs
    }
    /// These mounts with their Volume declarations replaced, admitted together with the
    /// Config mounts this graph keeps.
    ///
    /// # Errors
    /// Rejects root destinations, repeated effective destinations and unscoped sources.
    pub fn with_volumes(
        &self,
        volumes: ResolvedServiceVolumeGraph,
    ) -> Result<Self, ServiceSpecGraphError> {
        Ok(ServiceMountGraph::parse(volumes.into_requested(), self.configs.clone())?.try_into()?)
    }

    /// Copy the admitted mounts, retaining exact scoped source identity.
    #[must_use]
    pub fn to_requested(&self) -> ServiceMountGraph {
        ServiceMountGraph {
            volumes: self.volumes.to_requested(),
            configs: self.configs.clone(),
        }
    }
    /// Empty every Config's content, keeping names and mounts.
    pub fn redact_config_content(&mut self) {
        for config in &mut self.configs.configs {
            config.content.clear();
        }
    }
    pub(crate) fn into_parts(self) -> (ResolvedServiceVolumeGraph, ServiceConfigGraph) {
        (self.volumes, self.configs)
    }
}

fn admit_target(
    raw: &str,
    destinations: &mut BTreeSet<crate::ContainerPath>,
) -> Result<crate::ContainerPath, ServiceSpecGraphError> {
    let target = clean_target(raw).ok_or(ServiceSpecGraphError::RootMountTarget)?;
    if !destinations.insert(target.clone()) {
        return Err(ServiceSpecGraphError::DuplicateMountTarget { target });
    }
    Ok(target)
}

/// `raw` as Docker keys a mount destination, `None` for the root.
// Linux destination keys are lexical: no filesystem or symlink resolution.
pub(crate) fn clean_target(raw: &str) -> Option<crate::ContainerPath> {
    let mut parts = Vec::new();
    for part in raw.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            _ => parts.push(part),
        }
    }
    if parts.is_empty() {
        return None;
    }
    Some(
        crate::ContainerPath::parse(format!("/{}", parts.join("/")))
            .expect("canonical target is absolute"),
    )
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::{
        ConfigMount, ConfigSpec, RequestedServiceSpec, ServiceConfigGraph, ServiceSpecGraphError,
    };

    #[test]
    fn replacing_one_half_is_admitted_against_the_other_and_a_refusal_changes_nothing() {
        let mut spec: RequestedServiceSpec = serde_json::from_value(json!({
            "name": "db",
            "mode": { "mode": "replicated", "replicas": 1 },
            "container": { "image": "postgres:17", "pull_policy": "missing" },
            "volumes": [{ "reference": "data", "source": { "kind": "tmpfs", "size_bytes": 4096 } }],
            "mounts": [{ "volume": "data", "target": "/data" }],
        }))
        .unwrap();
        let before = spec.clone();
        let config = |target: &str| {
            let mount = ConfigMount {
                config_name: "app".into(),
                target: Some(crate::ContainerPath::parse(target).unwrap()),
                uid: None,
                gid: None,
                mode: None,
            };
            let config = ConfigSpec {
                name: "app".into(),
                content: Vec::new(),
            };
            ServiceConfigGraph::parse(vec![config], vec![mount]).unwrap()
        };

        assert!(matches!(
            spec.set_config_graph(config("/data/")),
            Err(ServiceSpecGraphError::DuplicateMountTarget { .. })
        ));
        assert_eq!(spec, before);

        spec.set_config_graph(config("/etc/app")).unwrap();
        assert_eq!(spec.config_mounts().len(), 1);
        assert_eq!(spec.volume_graph(), before.volume_graph());
    }

    #[test]
    fn a_volume_mounted_at_the_same_paths_is_alike_whatever_each_spec_calls_it() {
        let birth = |nonce: &str| {
            json!({"namespace": "app", "name": "data", "made_at": 1_762_178_640_000_u64,
                "nonce": nonce})
        };
        let spec = |reference: &str, nonce: &str, target: &str| -> RequestedServiceSpec {
            serde_json::from_value(json!({
                "name": "db",
                "mode": { "mode": "replicated", "replicas": 1 },
                "container": { "image": "postgres:17", "pull_policy": "missing" },
                "volumes": [{ "reference": reference, "source": { "kind": "provisioned",
                    "name": reference, "maximum_bytes": 1_073_741_824_u64,
                    "birth": birth(nonce) } }],
                "mounts": [{ "volume": reference, "target": target }],
            }))
            .unwrap()
        };
        let origin = |nonce: &str| {
            crate::VolumeOrigin::of(&serde_json::from_value(birth(nonce)).unwrap()).unwrap()
        };
        let (a, b) = (
            "00112233445566778899aabbccddeeff",
            "ffeeddccbbaa99887766554433221100",
        );
        let (old, new) = (origin(a), origin(b));
        let was = spec("data-1", a, "/var/lib/postgresql/data");
        let moved = spec("data-2", b, "/var/lib/postgresql/data");
        let elsewhere = spec("data-2", b, "/srv");

        assert!(
            was.volume_graph()
                .mounts_alike(&old, moved.volume_graph(), &new)
        );
        assert!(
            !was.volume_graph()
                .mounts_alike(&old, elsewhere.volume_graph(), &new)
        );
        assert!(
            !was.volume_graph()
                .mounts_alike(&new, moved.volume_graph(), &new)
        );
    }
}
