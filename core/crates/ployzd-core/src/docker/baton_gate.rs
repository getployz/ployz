use bollard::{models::RestartPolicyNameEnum, query_parameters::EventsOptionsBuilder};
use futures_util::{Stream, StreamExt as _};
use ployz_core::{
    ContainerId, ContainerKind, DockerVolumeName, MountOrigins, PROVISIONED_VOLUME_DRIVER,
    QualifiedService, ResolvedServiceSpec, RestartPolicy, ServiceMode, VolumeOrigin,
    baton::{KeptBaton, Kind, MachineIds, Mount, Record, ServiceBirth},
    labels::{self, LabelMap, ServiceLabels},
};

use super::{
    Error, Lifecycle, MachineSpecStore,
    inspect::{self, Inspected, inspect},
};

/// A Service Container that mounts Provisioned Volumes it doesn't share, as the Baton
/// reads it.
#[derive(Clone, Debug)]
pub struct Governed {
    pub container: ContainerId,
    pub service: QualifiedService,
    pub kind: Kind,
    pub volumes: Vec<(VolumeOrigin, DockerVolumeName)>,
    pub running: bool,
    pub exit: Option<i64>,
    /// The kept spec's restart policy, `None` without a kept spec.
    pub restart: Option<RestartPolicy>,
    /// Whether a start may take the Baton's genesis for it: a Replicated Service's
    /// Container outside a preview, with a kept spec.
    pub may_begin: bool,
}

impl Governed {
    pub fn origins(&self) -> Vec<VolumeOrigin> {
        self.volumes.iter().map(|(origin, _)| *origin).collect()
    }

    pub fn names(&self) -> Vec<DockerVolumeName> {
        self.volumes.iter().map(|(_, name)| name.clone()).collect()
    }
}

/// Whether Docker keeps the spec's restart policy for a Container of `kind` made from
/// `spec`: not when the Baton may govern it, so only this Machine starts it again.
pub(super) fn docker_restarts(
    kind: ContainerKind,
    spec: &ResolvedServiceSpec,
    namespace: &ployz_core::Namespace,
) -> bool {
    let governable = kind == ContainerKind::ServiceContainer
        && ployz_core::PreviewNamespace::of(namespace).is_none()
        && matches!(spec.mode, ServiceMode::Replicated { .. })
        && !super::holder::exclusive(spec).is_empty();
    ployz_decide::baton::docker_restarts(governable)
}

fn governed(me: &Inspected, spec: Option<&ResolvedServiceSpec>) -> Option<Governed> {
    let container = ContainerId::parse(me.id.as_deref()?).ok()?;
    let labels = me.labels()?;
    let service = ServiceLabels::parse(labels)
        .ok()
        .filter(|service| service.kind == ContainerKind::ServiceContainer)?;
    let origins = MountOrigins::parse(labels.label(labels::VOLUME_ORIGINS)?).ok()?;
    let shared = labels.label(labels::SHARED_WRITES).unwrap_or_default();
    let volumes: Vec<(VolumeOrigin, DockerVolumeName)> = me
        .mounts
        .iter()
        .flatten()
        .filter(|mount| {
            mount.typ.as_deref() == Some("volume")
                && mount.driver.as_deref() == Some(PROVISIONED_VOLUME_DRIVER)
        })
        .filter_map(|mount| mount.name.clone())
        .filter(|name| !shared.split(',').any(|shared| shared == name))
        .filter_map(|name| {
            let name = DockerVolumeName::parse(name).ok()?;
            Some((origins.get(&name)?, name))
        })
        .collect();
    if volumes.is_empty() {
        return None;
    }
    let preview = ployz_core::PreviewNamespace::of(&service.identity.namespace).is_some();
    Some(Governed {
        container,
        kind: Kind::Service,
        volumes,
        running: me.is_running(),
        exit: me.exit_code(),
        restart: spec.map(|spec| spec.container.restart),
        may_begin: !preview
            && spec.is_some_and(|spec| matches!(spec.mode, ServiceMode::Replicated { .. })),
        service: service.identity,
    })
}

fn from_before_births(
    me: &Inspected,
    spec: &ResolvedServiceSpec,
) -> Vec<(VolumeOrigin, DockerVolumeName)> {
    let service = me.labels().and_then(|labels| {
        let service = ServiceLabels::parse(labels).ok()?;
        (labels.label(labels::VOLUME_ORIGINS).is_none()
            && service.kind == ContainerKind::ServiceContainer)
            .then_some(service.identity)
    });
    let writes = me.is_running()
        && matches!(spec.mode, ServiceMode::Replicated { .. })
        && service
            .is_some_and(|service| ployz_core::PreviewNamespace::of(&service.namespace).is_none());
    if !writes {
        return Vec::new();
    }
    super::holder::exclusive(spec)
        .into_iter()
        .filter_map(|name| {
            let name = DockerVolumeName::parse(name).ok()?;
            Some((VolumeOrigin::legacy(&name), name))
        })
        .collect()
}

pub fn named_volumes(record: &Record<MachineIds>) -> &[Mount<MachineIds>] {
    match record {
        Record::Held(held) => &held.volumes,
        Record::Passing(passing) => &passing.held.volumes,
        Record::Passed(passed) => &passed.volumes,
    }
}

pub fn naming<'a>(batons: &'a [KeptBaton], origins: &[VolumeOrigin]) -> Option<&'a KeptBaton> {
    batons.iter().find(|kept| {
        let gave = match &kept.record {
            Record::Passed(passed) => passed.gave.as_slice(),
            Record::Held(_) | Record::Passing(_) => &[],
        };
        named_volumes(&kept.record)
            .iter()
            .any(|mount| origins.contains(&mount.volume))
            || gave.iter().any(|volume| origins.contains(volume))
    })
}

/// Refuses a start of `me` when a Baton record here names one of its Volumes and isn't
/// Held naming it.
pub(super) async fn check(specs: &MachineSpecStore, me: &Inspected) -> Result<(), Error> {
    let Some(governed) = governed(me, None) else {
        return Ok(());
    };
    let batons = specs.batons().await?;
    let Some(kept) = naming(&batons, &governed.origins()) else {
        return Ok(());
    };
    match kept.record.held() {
        Some(held) if held.names(&governed.container) => Ok(()),
        Some(_) => Err(Error::BatonRefused(format!(
            "{} isn't the copy of {} this Server runs; deploy {} again to start a new one",
            governed.container, governed.service, governed.service
        ))),
        None => Err(Error::BatonRefused(format!(
            "this Server doesn't hold the data Volumes of {} right now",
            governed.service
        ))),
    }
}

impl Lifecycle {
    pub async fn keep_baton(
        &self,
        birth: &ServiceBirth,
        record: &Record<MachineIds>,
    ) -> Result<(), Error> {
        Ok(self.specs.keep_baton(birth, record).await?)
    }

    pub async fn kept_spec(&self, id: &ContainerId) -> Result<Option<ResolvedServiceSpec>, Error> {
        Ok(self.specs.get(id).await?)
    }

    /// `id` as the Baton reads it, `None` when it is gone or mounts no Provisioned Volume it
    /// doesn't share.
    ///
    /// # Errors
    /// The error of a read that failed.
    pub async fn governed(&self, id: &ContainerId) -> Result<Option<Governed>, Error> {
        let Some(me) = inspect(&self.docker.client, &id.to_string())
            .await
            .map_err(inspect::failed)?
        else {
            return Ok(None);
        };
        let spec = self.specs.get(id).await?;
        Ok(governed(&me, spec.as_ref()))
    }

    pub async fn every_governed(&self) -> Result<Vec<Governed>, Error> {
        let mut found = Vec::new();
        for (id, _) in self.docker.managed_containers().await? {
            if let Some(governed) = self.governed(&id).await? {
                found.push(governed);
            }
        }
        Ok(found)
    }

    pub(crate) async fn written_from_before_births(
        &self,
    ) -> Result<Vec<(VolumeOrigin, DockerVolumeName)>, Error> {
        let mut found = Vec::new();
        for (id, _) in self.docker.managed_containers().await? {
            let Some(me) = inspect(&self.docker.client, &id.to_string())
                .await
                .map_err(inspect::failed)?
            else {
                continue;
            };
            if let Some(spec) = self.specs.get(&id).await? {
                found.extend(from_before_births(&me, &spec));
            }
        }
        Ok(found)
    }

    /// Each Container other than `except` that is running, restarting or paused on one
    /// of `volumes`, with its Docker name. A pre-deploy hook and the Ingress Proxy run
    /// beside the serving copy by design, so neither counts.
    ///
    /// # Errors
    /// The error of a read that failed.
    pub async fn active_on(
        &self,
        volumes: &[DockerVolumeName],
        except: Option<&ContainerId>,
    ) -> Result<Vec<(ContainerId, String)>, Error> {
        let except = except.map(ToString::to_string);
        let mut active = Vec::new();
        for volume in volumes {
            for (id, holder) in super::holder::active_beside(
                &self.docker.client,
                except.as_deref(),
                volume.as_str(),
            )
            .await?
            {
                let hook_or_proxy = holder
                    .labels()
                    .and_then(|labels| ServiceLabels::parse(labels).ok())
                    .is_some_and(|service| {
                        service.kind == ContainerKind::PreDeployHook
                            || service.identity == QualifiedService::system_ingress()
                    });
                let Ok(id) = ContainerId::parse(&id) else {
                    continue;
                };
                if hook_or_proxy {
                    continue;
                }
                let name = holder
                    .name
                    .as_deref()
                    .unwrap_or_default()
                    .trim_start_matches('/')
                    .to_owned();
                if !active.iter().any(|(seen, _)| *seen == id) {
                    active.push((id, name));
                }
            }
        }
        Ok(active)
    }

    /// Stop `id`, which runs on a Volume the Baton governs without a record naming it,
    /// and keep Docker from starting it again.
    ///
    /// # Errors
    /// Docker's.
    pub async fn stop_stray(&self, id: &ContainerId) -> Result<(), Error> {
        super::holder::keep_down(&self.docker.client, &id.to_string()).await?;
        self.stop_if_running(id).await
    }

    pub async fn docker_restarts(&self, id: &ContainerId) -> Result<bool, Error> {
        Ok(inspect(&self.docker.client, &id.to_string())
            .await
            .map_err(inspect::failed)?
            .and_then(|me| me.restart_policy())
            .is_some_and(|policy| policy != RestartPolicyNameEnum::NO))
    }
}

#[derive(Clone, Debug)]
pub enum BatonEvent {
    Started(ContainerId),
    /// Docker was asked to signal it: a stop, a kill or a restart through Docker.
    Killed(ContainerId),
    Died {
        id: ContainerId,
        exit: i64,
    },
}

impl Lifecycle {
    /// Docker's Container starts, kills and deaths from now on.
    pub fn baton_events(&self) -> impl Stream<Item = Result<BatonEvent, Error>> + Send + use<> {
        let filters = std::collections::HashMap::from([
            ("type", vec!["container"]),
            ("event", vec!["start", "kill", "die"]),
        ]);
        let options = EventsOptionsBuilder::default().filters(&filters).build();
        self.docker
            .client
            .events(Some(options))
            .filter_map(|event| async move {
                let event = match event {
                    Ok(event) => event,
                    Err(error) => return Some(Err(Error::from(error))),
                };
                let actor = event.actor?;
                let id = ContainerId::parse(actor.id.as_deref()?).ok()?;
                match event.action.as_deref()? {
                    "start" => Some(Ok(BatonEvent::Started(id))),
                    "kill" => Some(Ok(BatonEvent::Killed(id))),
                    "die" => {
                        let exit = actor
                            .attributes
                            .as_ref()
                            .and_then(|attributes| attributes.get("exitCode"))
                            .and_then(|code| code.parse().ok())
                            .unwrap_or(-1);
                        Some(Ok(BatonEvent::Died { id, exit }))
                    }
                    _ => None,
                }
            })
    }
}

#[cfg(test)]
mod tests {
    use ployz_core::{
        BirthNonce, ContainerKind, DeploymentLogId, MachineId, Namespace, SnapshotGuid,
        VolumeOrigin,
        authority::Timestamp,
        baton::{Held, KeptBaton, Mount, Number, Pass, Record, ServiceBirth, To},
    };
    use ployz_decide::baton::{Begin, Steps, begin_pass, end_pass};

    use super::{docker_restarts, naming};
    use crate::docker::test_support::{provisioned_source, spec_with_sources};

    fn origin(digit: char) -> VolumeOrigin {
        VolumeOrigin::parse(&digit.to_string().repeat(64)).unwrap()
    }

    #[test]
    fn a_volume_handed_to_another_server_stays_under_its_baton_here() {
        let given = origin('a');
        let held = Record::Held(Held {
            never_started: false,
            number: Number::FIRST,
            branch: None,
            owner: DeploymentLogId::parse("run-1").unwrap(),
            volumes: vec![Mount {
                volume: given,
                point: Some(SnapshotGuid::new(7)),
            }],
            started: Vec::new(),
            skipped: Vec::new(),
            fault: None,
            served: false,
            service: None,
            moved: false,
        });
        let pass = Pass {
            signed: false,
            number: Number::FIRST,
            to: To::Machine(MachineId::random()),
            run: DeploymentLogId::parse("run-2").unwrap(),
            volumes: vec![Mount {
                volume: origin('b'),
                point: Some(SnapshotGuid::new(7)),
            }],
        };
        let Ok(Begin::Passing(passing)) = begin_pass(Some(&held), &pass) else {
            panic!("the pass didn't begin");
        };
        let batons = vec![KeptBaton {
            birth: ServiceBirth {
                namespace: Namespace::parse("app").unwrap(),
                made_at: Timestamp::from_millis(1_700_000_000_000).unwrap(),
                nonce: BirthNonce::parse(&"0".repeat(32)).unwrap(),
            },
            record: end_pass(&passing, &Steps::Done { newest: Vec::new() }),
        }];
        assert!(matches!(
            naming(&batons, &[given]).map(|kept| &kept.record),
            Some(Record::Passed(_))
        ));
    }

    #[test]
    fn only_a_preview_keeps_dockers_restart_policy_for_its_stateful_service() {
        let spec = spec_with_sources(vec![provisioned_source("data", 1 << 30)]);
        let preview = Namespace::parse("pv-0123456789abcdef-01234567-89abcdef").unwrap();
        let app = Namespace::parse("app").unwrap();
        assert!(docker_restarts(
            ContainerKind::ServiceContainer,
            &spec,
            &preview
        ));
        assert!(!docker_restarts(
            ContainerKind::ServiceContainer,
            &spec,
            &app
        ));
    }
}
