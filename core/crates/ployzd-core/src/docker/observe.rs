use ployz_core::labels;
use std::{
    collections::HashMap,
    time::{Duration, SystemTime},
};

use bollard::query_parameters::EventsOptionsBuilder;
use futures_util::{StreamExt, TryStreamExt};
use ployz_core::{
    CADDY_ADMIN_ENV, ContainerId, ContainerKind, ContainerObservation, ContainerRuntimeObservation,
    CopyPlace, DockerVolume, DockerVolumeName, DockerVolumeStorageObservation, LocalMachinePhase,
    MachineId, ResolvedServiceSpec, VolumeInventory,
};
use tokio_util::sync::CancellationToken;

use super::{
    ContainerRuntime, Error,
    doors::{Door, DoorFacts, door_facts},
    recovery,
};
use crate::machine::RecordOwner;

const RESCAN_INTERVAL: Duration = Duration::from_secs(30);
const EVENT_DEBOUNCE: Duration = Duration::from_millis(100);
/// Inspects at once in a scan, so a few unanswering HTTP health probes don't stall the rest.
const INSPECTS_AT_ONCE: usize = 8;

#[derive(Clone)]
pub(super) struct ObservationSink {
    local: RecordOwner,
    plugin: crate::storage::Plugin,
    rescan_interval: Duration,
    storage: tokio::sync::watch::Sender<Option<ployz_core::StorageReading>>,
    docker_disk: tokio::sync::watch::Sender<Option<ployz_core::DockerDiskFlags>>,
    health: tokio::sync::watch::Sender<Option<ployz_core::MachineHealth>>,
    build_policy: Option<std::sync::Arc<ployz_build::HostPolicy>>,
}

impl ContainerRuntime {
    #[must_use]
    pub fn observing(self, local: RecordOwner, plugin: crate::storage::Plugin) -> Self {
        self.configured(|settings| {
            settings.sink = Some(ObservationSink {
                local,
                plugin,
                rescan_interval: RESCAN_INTERVAL,
                storage: tokio::sync::watch::Sender::new(None),
                docker_disk: tokio::sync::watch::Sender::new(None),
                health: tokio::sync::watch::Sender::new(None),
                build_policy: None,
            });
        })
    }

    #[must_use]
    pub fn with_build_policy(self, policy: ployz_build::HostPolicy) -> Self {
        self.configured(|settings| {
            if let Some(sink) = &mut settings.sink {
                sink.build_policy = Some(std::sync::Arc::new(policy));
            }
        })
    }

    /// This Machine's storage as of the last reading that changed it past
    /// [`ployz_core::StorageReading::republishes`].
    #[must_use]
    pub fn storage_reading(
        &self,
    ) -> tokio::sync::watch::Receiver<Option<ployz_core::StorageReading>> {
        self.settings.sink.as_ref().map_or_else(
            || tokio::sync::watch::channel(None).1,
            |sink| sink.storage.subscribe(),
        )
    }

    #[must_use]
    pub fn docker_disk_flags(
        &self,
    ) -> tokio::sync::watch::Receiver<Option<ployz_core::DockerDiskFlags>> {
        self.settings.sink.as_ref().map_or_else(
            || tokio::sync::watch::channel(None).1,
            |sink| sink.docker_disk.subscribe(),
        )
    }

    #[must_use]
    pub fn health(&self) -> tokio::sync::watch::Receiver<Option<ployz_core::MachineHealth>> {
        self.settings.sink.as_ref().map_or_else(
            || tokio::sync::watch::channel(None).1,
            |sink| sink.health.subscribe(),
        )
    }

    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn with_rescan_interval(self, interval: Duration) -> Self {
        self.configured(|settings| {
            if let Some(sink) = &mut settings.sink {
                sink.rescan_interval = interval;
            }
        })
    }

    /// Turns `true` once this process has completed a local Container scan
    /// while participating, and stays `true` across watch retries.
    #[must_use]
    pub fn first_synced(&self) -> tokio::sync::watch::Receiver<bool> {
        self.first_synced.subscribe()
    }

    pub async fn publish_observations(&self, shutdown: CancellationToken) -> Result<(), Error> {
        let Some(sink) = self.settings.sink.clone() else {
            shutdown.cancelled().await;
            return Ok(());
        };
        tokio::try_join!(
            self.retry_watch(
                &sink,
                shutdown.clone(),
                "local Docker observation failed, retrying",
                Self::watch_observations,
            ),
            self.retry_watch(
                &sink,
                shutdown,
                "local Docker Volume observation failed, retrying",
                Self::watch_volume_observations,
            ),
        )?;
        Ok(())
    }

    async fn retry_watch<F>(
        &self,
        sink: &ObservationSink,
        shutdown: CancellationToken,
        retry: &str,
        watch: F,
    ) -> Result<(), Error>
    where
        F: AsyncFn(&Self, &ObservationSink, &CancellationToken) -> Result<(), Error>,
    {
        while !shutdown.is_cancelled() {
            if let Err(error) = watch(self, sink, &shutdown).await {
                eprintln!(
                    "{retry}: {error}",
                    error = ployz_core::error_chain::inline(&error),
                );
                tokio::select! {
                    () = tokio::time::sleep(Duration::from_secs(1)) => {}
                    () = shutdown.cancelled() => {}
                }
            }
        }
        Ok(())
    }

    async fn watch_observations(
        &self,
        sink: &ObservationSink,
        shutdown: &CancellationToken,
    ) -> Result<(), Error> {
        self.watch_docker_events(
            sink,
            shutdown,
            HashMap::from([
                ("type", vec!["container"]),
                ("scope", vec!["local"]),
                ("label", vec![labels::MANAGED, labels::NAMESPACE]),
                (
                    "event",
                    vec![
                        "create",
                        "start",
                        "stop",
                        "pause",
                        "unpause",
                        "kill",
                        "die",
                        "oom",
                        "destroy",
                        "health_status",
                        // `docker update` keeps the id but changes the limits
                        // inspect_managed reports.
                        "update",
                    ],
                ),
            ]),
            Self::sync_observations,
            true,
        )
        .await
    }

    async fn watch_volume_observations(
        &self,
        sink: &ObservationSink,
        shutdown: &CancellationToken,
    ) -> Result<(), Error> {
        self.watch_docker_events(
            sink,
            shutdown,
            HashMap::from([
                ("type", vec!["volume"]),
                ("event", vec!["create", "destroy"]),
            ]),
            Self::sync_volume_observations,
            false,
        )
        .await
    }

    async fn watch_docker_events<F>(
        &self,
        sink: &ObservationSink,
        shutdown: &CancellationToken,
        filters: HashMap<&str, Vec<&str>>,
        sync: F,
        on_local_marks: bool,
    ) -> Result<(), Error>
    where
        F: AsyncFn(&Self, &ObservationSink) -> Result<(), Error>,
    {
        let since = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_err(|error| Error::Clock(ployz_core::error_chain::inline(&error)))?
            .as_secs()
            .to_string();
        let options = EventsOptionsBuilder::default()
            .since(&since)
            .filters(&filters)
            .build();
        // Bollard opens this lazy stream when first polled. The cursor replays any event
        // between capturing `since` and completing the initial snapshot.
        let mut events = Box::pin(self.docker.client.events(Some(options)));
        let mut stopping = self.observation.standing.subscribe();
        let mut rotations = self.specs.subscribe_rotations();
        sync(self, sink).await?;

        let mut rescans = tokio::time::interval(sink.rescan_interval);
        rescans.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        rescans.tick().await;
        let mut scan_at = None;
        loop {
            tokio::select! {
                event = events.next() => match event {
                    Some(Ok(_)) => {
                        scan_at = Some(tokio::time::Instant::now() + EVENT_DEBOUNCE);
                    }
                    Some(Err(error)) => return Err(error.into()),
                    None => return Err(Error::EventStreamClosed),
                },
                _ = rescans.tick() => sync(self, sink).await?,
                // Stopping marks and rotation writes change no Docker state, so no event announces them.
                Ok(()) = stopping.changed(), if on_local_marks => sync(self, sink).await?,
                Ok(()) = rotations.changed(), if on_local_marks => sync(self, sink).await?,
                () = async {
                    match scan_at {
                        Some(deadline) => tokio::time::sleep_until(deadline).await,
                        None => std::future::pending().await,
                    }
                } => {
                    scan_at = None;
                    sync(self, sink).await?;
                }
                () = shutdown.cancelled() => return Ok(()),
            }
        }
    }

    async fn sync_observations(&self, sink: &ObservationSink) -> Result<(), Error> {
        let machine_id = sink.local.record().id();
        let creates = self.docker.creates();
        let container_ids = self.observation().managed_inventory().await?;
        let mut doors = Vec::new();
        let mut at_rest = Vec::new();
        let mut complete = true;
        let scans: Vec<_> = container_ids
            .iter()
            .map(|container_id| self.scan_one(container_id, &machine_id))
            .collect();
        let mut scanned = futures_util::stream::iter(scans).buffered(INSPECTS_AT_ONCE);
        while let Some((container_id, observation, door)) = scanned.next().await {
            match observation {
                Ok(observation) => {
                    if matches!(
                        observation.runtime,
                        ContainerRuntimeObservation::Exited { .. }
                            | ContainerRuntimeObservation::Created
                    ) {
                        at_rest.push(*container_id);
                    }
                    match door {
                        Some(Ok(Some(facts))) => doors.push(facts),
                        Some(Ok(None)) | None => {}
                        Some(Err(error)) => {
                            complete = false;
                            eprintln!(
                                "failed to inspect Ingress door {container_id}: {error}",
                                error = ployz_core::error_chain::inline(&error),
                            );
                        }
                    }
                }
                Err(error) => {
                    complete = false;
                    eprintln!(
                        "failed to inspect managed container {container_id}: {error}",
                        error = ployz_core::error_chain::inline(&error),
                    );
                }
            }
        }
        let local = sink.local.record();
        if local.phase() != LocalMachinePhase::Participating || local.id() != machine_id {
            return Ok(());
        }
        if complete {
            self.first_synced
                .send_if_modified(|synced| !std::mem::replace(synced, true));
        }
        if local
            .machine()
            .is_some_and(|machine| machine.accepts_ingress)
            && let Some(repair) = recovery::plan(&doors, complete)
        {
            // Off the event loop, so a slow Docker start never delays later scans.
            let runtime = self.clone();
            tokio::spawn(async move { runtime.lifecycle().recover(repair, creates).await });
        }
        if !at_rest.is_empty() {
            let runtime = self.clone();
            let gate = sink.local.mutation_gate().clone();
            tokio::spawn(async move {
                if let Err(error) = runtime.lifecycle().start_refused(&gate, &at_rest).await {
                    eprintln!(
                        "could not read whether an installation is active: {error}",
                        error = ployz_core::error_chain::inline(&error),
                    );
                }
            });
        }
        Ok(())
    }

    async fn scan_one<'a>(
        &self,
        container_id: &'a ContainerId,
        machine_id: &MachineId,
    ) -> (
        &'a ContainerId,
        Result<ContainerObservation, Error>,
        Option<Result<Option<DoorFacts>, Error>>,
    ) {
        let observation = self
            .observation()
            .inspect_managed(container_id, machine_id)
            .await;
        let door = match &observation {
            Ok(observation) => Some(self.door_facts_of(observation).await),
            Err(_) => None,
        };
        (container_id, observation, door)
    }

    /// The Docker facts of a reserved Ingress Container, or `None` for any other.
    async fn door_facts_of(
        &self,
        observation: &ContainerObservation,
    ) -> Result<Option<DoorFacts>, Error> {
        if observation.kind != ContainerKind::ServiceContainer {
            return Ok(None);
        }
        let Some(door) = Door::of(&observation.identity()) else {
            return Ok(None);
        };
        let inspected = self.docker.inspect(&observation.container_id).await?;
        Ok(Some(door_facts(observation, door, &inspected)))
    }

    async fn sync_volume_observations(&self, sink: &ObservationSink) -> Result<(), Error> {
        let read = crate::host_facts::local_storage(
            std::path::Path::new("zpool"),
            crate::host_facts::STORAGE_OBSERVATION_TIMEOUT,
        )
        .await;
        sink.storage.send_if_modified(|published| {
            if published.is_some_and(|published| !published.republishes(read)) {
                return false;
            }
            *published = Some(ployz_core::StorageReading {
                storage: read,
                observed_at_unix_seconds: SystemTime::now()
                    .duration_since(SystemTime::UNIX_EPOCH)
                    .map_or(0, |elapsed| elapsed.as_secs()),
            });
            true
        });
        let root = self
            .docker
            .docker_root_space()
            .await
            .inspect_err(|error| {
                tracing::warn!(
                    error = %ployz_core::error_chain::inline(error),
                    "could not read Docker root space"
                );
            })
            .ok();
        let builds = sink
            .local
            .record()
            .machine()
            .is_some_and(|machine| machine.accepts_builds);
        let root = root.map(|root| {
            let floor = sink
                .build_policy
                .as_ref()
                .filter(|_| builds)
                .and_then(|policy| policy.cache_floor_bytes(root.total()));
            (root.available(), floor)
        });
        sink.docker_disk.send_if_modified(|published| {
            let read = root.map(|(free_bytes, floor)| {
                ployz_core::DockerDiskFlags::read(*published, free_bytes, floor)
            });
            std::mem::replace(published, read) != read
        });
        let inspected = sink
            .plugin
            .call::<ployz_core::StorageCapacity>(crate::volume_copy::STORAGE_INSPECT_ROUTE, &())
            .await;
        let storage = storage_health(inspected.as_ref().map(|_| ()));
        sink.health.send_if_modified(|published| {
            let read = Some(ployz_core::MachineHealth {
                storage: storage.clone(),
            });
            std::mem::replace(published, read.clone()) != read
        });
        Ok(())
    }

    /// A direct inventory must account for every managed ID, even if a spec is unreadable.
    /// Callers must redact the result before returning it to a peer.
    pub async fn list_containers(
        &self,
        machine_id: &MachineId,
    ) -> Result<Vec<ContainerObservation>, Error> {
        futures_util::stream::iter(self.observation().managed_inventory().await?)
            .map(|id| async move {
                self.observation()
                    .inspect_managed(&id, machine_id)
                    .await
                    .map_err(|source| Error::ContainerUnread {
                        id,
                        source: Box::new(source),
                    })
            })
            .buffered(INSPECTS_AT_ONCE)
            .try_collect()
            .await
    }

    /// Docker cannot see mirror slots or roots that lost their Docker metadata.
    pub async fn list_volumes(&self, machine_id: &MachineId) -> Result<VolumeInventory, Error> {
        let sink = self
            .settings
            .sink
            .as_ref()
            .ok_or(Error::StorageUnobservable)?;
        let mut inventory = self.volumes().list_volumes(machine_id).await?;
        let capacity = sink
            .plugin
            .call::<ployz_core::StorageCapacity>(crate::volume_copy::STORAGE_INSPECT_ROUTE, &())
            .await
            .map_err(|error| Error::VolumeCopiesUnread(Box::new(error)))?;
        // A root and slot of the same name share one map key. Refuse an incomplete census.
        let slot_bytes = capacity
            .copies
            .values()
            .filter(|copy| matches!(copy.place(), CopyPlace::Slot(_)))
            .map(|copy| copy.maximum_bytes.get())
            .try_fold(0_u64, u64::checked_add);
        if slot_bytes != Some(capacity.slot_bound_bytes)
            || capacity.volumes.keys().any(|name| {
                !matches!(
                    capacity
                        .copies
                        .get(name)
                        .map(ployz_core::ProvisionedCopy::place),
                    Some(CopyPlace::Writer | CopyPlace::Switching)
                )
            })
        {
            return Err(Error::StorageUnobservable);
        }
        observe_copies(machine_id, &mut inventory, capacity.copies)?;
        Ok(inventory)
    }
}

fn observe_copies(
    machine_id: &MachineId,
    inventory: &mut VolumeInventory,
    mut copies: std::collections::BTreeMap<DockerVolumeName, ployz_core::ProvisionedCopy>,
) -> Result<(), Error> {
    for volume in &mut inventory.volumes {
        let copy = copies.remove(&volume.id.name);
        if matches!(
            volume.storage,
            DockerVolumeStorageObservation::Provisioned { .. }
        ) != copy.is_some()
        {
            return Err(Error::StorageUnobservable);
        }
        volume.storage.set_copy(copy.as_ref());
    }
    for failure in &inventory.failures {
        copies.remove(&failure.id.name);
    }
    for (name, copy) in copies {
        let path = match copy.place() {
            CopyPlace::Slot(_) => crate::dataset_layout::slot_fs_mountpoint(&name),
            CopyPlace::Writer | CopyPlace::Switching => {
                crate::dataset_layout::root_mountpoint(&name)
            }
        };
        let mountpoint =
            ployz_core::MachinePath::parse(path).map_err(|_| Error::StorageUnobservable)?;
        let bound_bytes = std::num::NonZeroU64::new(copy.maximum_bytes.get())
            .ok_or(Error::StorageUnobservable)?;
        inventory.volumes.push(DockerVolume {
            id: ployz_core::DockerVolumeId {
                machine_id: *machine_id,
                name,
            },
            options: Default::default(),
            labels: Default::default(),
            storage: DockerVolumeStorageObservation::provisioned(
                mountpoint,
                bound_bytes,
                copy.used_bytes,
                Some(copy.place()),
            ),
        });
    }
    Ok(())
}

#[must_use]
pub fn redacted_container(observation: &ContainerObservation) -> ContainerObservation {
    let mut parts = observation.clone().into_parts();
    parts.labels.remove(labels::SEALED_ENV);
    parts.resolved_spec = published_spec(parts.resolved_spec);
    ContainerObservation::try_from(parts)
        .expect("environment redaction preserves Container identity")
}

/// A spec as this Machine publishes it: no environment and no Config content.
pub(crate) fn published_spec(mut spec: ResolvedServiceSpec) -> ResolvedServiceSpec {
    let admin = format!(
        "unix/{}/caddy/admin.sock",
        ployz_core::INGRESS_RUNTIME_MOUNT
    );
    spec.container
        .environment
        .retain(|key, value| key == CADDY_ADMIN_ENV && value.text() == Some(admin.as_str()));
    if let Some(hook) = &mut spec.pre_deploy {
        hook.environment.clear();
    }
    spec.mount_graph.redact_config_content();
    spec
}

fn storage_health(
    inspected: Result<(), &ployz_core::RpcError>,
) -> Option<ployz_core::SubsystemHealth> {
    match inspected {
        Ok(()) => Some(ployz_core::SubsystemHealth::Ok),
        Err(error) => match error.evidence::<ployz_core::StorageCapacityError>() {
            Some(ployz_core::StorageCapacityError::StorageNotResponding {
                command,
                since_unix_seconds,
                stuck_in_kernel,
            }) => Some(if stuck_in_kernel {
                ployz_core::SubsystemHealth::StuckInKernel {
                    since_unix_seconds,
                    command,
                }
            } else {
                ployz_core::SubsystemHealth::Wedged {
                    since_unix_seconds,
                    command,
                }
            }),
            _ => None,
        },
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use ployz_core::{ContainerId, ContainerObservation, CopyRole, DockerVolume, DockerVolumeName};
    use serde_json::json;

    use super::{observe_copies, redacted_container};
    use ployz_core::VolumeInventory;

    #[test]
    fn publication_redacts_service_and_hook_environment_values() {
        let observation: ContainerObservation = serde_json::from_value(json!({
            "container_id": "a".repeat(64),
            "display_name": "api-test",
            "labels": {(ployz_core::labels::SEALED_ENV): "private-record"},
            "machine_id": "b".repeat(32),
            "namespace": "app",
            "kind": "service_container",
            "runtime": { "state": "created" },
            "resolved_spec": {
                "service_id": "c".repeat(32),
                "name": "api",
                "mode": { "mode": "replicated", "replicas": 1 },
                "container": {
                    "image": "alpine:3.23.3",
                    "environment": { "TOKEN": "service-secret", "CADDY_ADMIN": "private" },
                    "pull_policy": "missing"
                },
                "pre_deploy": {
                    "command": ["true"],
                    "environment": { "TOKEN": "hook-secret" }
                }
            }
        }))
        .unwrap();

        let redacted = redacted_container(&observation);
        assert!(redacted.resolved_spec.container.environment.is_empty());
        assert!(!redacted.labels.contains_key(ployz_core::labels::SEALED_ENV));
        assert!(
            redacted
                .resolved_spec
                .pre_deploy
                .as_ref()
                .unwrap()
                .environment
                .is_empty()
        );
        assert_eq!(
            observation
                .resolved_spec
                .container
                .environment
                .get("TOKEN")
                .and_then(ployz_core::EnvValue::text),
            Some("service-secret")
        );
    }

    #[test]
    fn publication_redacts_config_content() {
        let observation: ContainerObservation = serde_json::from_value(json!({
            "container_id": "a".repeat(64),
            "display_name": "api-test",
            "machine_id": "b".repeat(32),
            "namespace": "app",
            "kind": "service_container",
            "runtime": { "state": "created" },
            "resolved_spec": {
                "service_id": "c".repeat(32),
                "name": "api",
                "mode": { "mode": "replicated", "replicas": 1 },
                "container": {
                    "image": "alpine:3.23.3",
                    "pull_policy": "missing",
                    "config_mounts": [{ "config_name": "settings", "target": "/etc/settings.conf" }]
                },
                "configs": [{ "name": "settings", "content": b"token=config-secret".to_vec() }]
            }
        }))
        .unwrap();

        let redacted = redacted_container(&observation);

        assert_eq!(
            redacted.resolved_spec.configs(),
            [ployz_core::ConfigSpec {
                name: "settings".into(),
                content: Vec::new(),
            }]
        );
        assert_eq!(
            redacted.resolved_spec.config_mounts(),
            observation.resolved_spec.config_mounts()
        );
        assert_eq!(
            serde_json::to_value(&redacted)
                .unwrap()
                .pointer("/resolved_spec/configs"),
            Some(&json!([{ "name": "settings", "content": [] }]))
        );
        assert_eq!(
            observation.resolved_spec.configs(),
            [ployz_core::ConfigSpec {
                name: "settings".into(),
                content: b"token=config-secret".to_vec(),
            }]
        );
    }

    #[test]
    fn publication_keeps_caddy_admin_so_redacted_caddy_stays_valid() {
        let mut spec = crate::images::legacy_caddy_for_tests("caddy:test")
            .to_resolved(
                ployz_core::ServiceId::parse("c".repeat(32)).unwrap(),
                ployz_core::ResolvedUpdateConfig::default(),
            )
            .expect("volume graph is scoped");
        spec.container
            .environment
            .insert("TOKEN".into(), "service-secret".into());
        let observation =
            ployz_core::ContainerObservation::try_from(ployz_core::ContainerObservationParts {
                rotation: None,
                r#gen: None,
                container_id: ContainerId::parse("a".repeat(64)).unwrap(),
                display_name: "ingress-test".into(),
                created_at_unix_nanos: 1,
                machine_id: ployz_core::MachineId::parse("b".repeat(32)).unwrap(),
                namespace: ployz_core::Namespace::system(),
                kind: ployz_core::ContainerKind::ServiceContainer,
                runtime: ployz_core::ContainerRuntimeObservation::Created,
                effective_healthcheck: None,
                resolved_spec: spec,
                address: None,
                labels: Default::default(),
                stopped: false,
                run: None,
                log_driver: None,
                admission: None,
                replaced_by: None,
                handed_off: None,
            })
            .unwrap();

        let redacted = redacted_container(&observation);

        assert_eq!(
            redacted
                .resolved_spec
                .container
                .environment
                .get("CADDY_ADMIN")
                .and_then(ployz_core::EnvValue::text),
            Some("unix//run/ingress/caddy/admin.sock")
        );
        assert!(
            !redacted
                .resolved_spec
                .container
                .environment
                .contains_key("TOKEN")
        );
        assert!(ployz_core::validate_ingress_service_spec(&redacted.resolved_spec).is_ok());
    }

    #[test]
    fn a_slots_recorded_role_reaches_its_observation_listed_or_not() {
        use ployz_core::{CopyPlace, DockerVolumeStorageObservation::Provisioned, SlotRole};
        let machine_id = ployz_core::MachineId::parse("b".repeat(32)).unwrap();
        let name = |name: &str| DockerVolumeName::parse(name).unwrap();
        let maximum_bytes = ployz_core::ProvisionedVolumeMaximumBytes::new(
            std::num::NonZeroU64::new(1024).unwrap(),
        );
        let listed = |volume: &str| DockerVolume {
            id: ployz_core::DockerVolumeId {
                machine_id,
                name: name(volume),
            },
            options: BTreeMap::new(),
            labels: BTreeMap::new(),
            storage: Provisioned {
                mountpoint: ployz_core::MachinePath::parse(format!(
                    "/var/lib/ployz-volumes/{volume}"
                ))
                .unwrap(),
                bound_bytes: std::num::NonZeroU64::new(1024).unwrap(),
                used_bytes: 0,
                role: None,
                slot_role: None,
            },
        };
        let copy =
            |place, used_bytes| ployz_core::ProvisionedCopy::new(place, maximum_bytes, used_bytes);
        let copies = BTreeMap::from([
            (name("kept"), copy(CopyPlace::Writer, 5)),
            (
                name("old"),
                copy(CopyPlace::Slot(Some(SlotRole::OldCopy)), 0),
            ),
            (
                name("mirrored"),
                copy(CopyPlace::Slot(Some(SlotRole::Mirror)), 3),
            ),
            (name("unmarked"), copy(CopyPlace::Slot(None), 4)),
        ]);
        let mut inventory = VolumeInventory {
            volumes: vec![listed("kept"), listed("old")],
            ..Default::default()
        };

        observe_copies(&machine_id, &mut inventory, copies).unwrap();

        let pair = |volume: &DockerVolume| match &volume.storage {
            Provisioned {
                role,
                slot_role,
                used_bytes,
                ..
            } => (*role, *slot_role, *used_bytes),
            other => panic!("not provisioned: {other:?}"),
        };
        let seen: Vec<_> = inventory
            .volumes
            .iter()
            .map(|volume| (volume.id.name.to_string(), pair(volume)))
            .collect();
        assert_eq!(
            seen,
            vec![
                ("kept".to_owned(), (Some(CopyRole::Writer), None, 0)),
                (
                    "old".to_owned(),
                    (Some(CopyRole::Slot), Some(SlotRole::OldCopy), 0)
                ),
                (
                    "mirrored".to_owned(),
                    (Some(CopyRole::Slot), Some(SlotRole::Mirror), 3)
                ),
                ("unmarked".to_owned(), (Some(CopyRole::Slot), None, 4)),
            ]
        );
    }

    #[test]
    fn a_stray_slot_role_on_a_writer_or_switching_copy_reaches_its_observation_as_received() {
        use ployz_core::DockerVolumeStorageObservation::Provisioned;
        let machine_id = ployz_core::MachineId::parse("b".repeat(32)).unwrap();
        let name = DockerVolumeName::parse("stray").unwrap();
        let mut inventory = VolumeInventory {
            volumes: vec![DockerVolume {
                id: ployz_core::DockerVolumeId {
                    machine_id,
                    name: name.clone(),
                },
                options: BTreeMap::new(),
                labels: BTreeMap::new(),
                storage: Provisioned {
                    mountpoint: ployz_core::MachinePath::parse("/var/lib/ployz-volumes/stray")
                        .unwrap(),
                    bound_bytes: std::num::NonZeroU64::new(1024).unwrap(),
                    used_bytes: 0,
                    role: None,
                    slot_role: None,
                },
            }],
            ..Default::default()
        };
        for (role, slot_role) in [
            ("writer", "mirror"),
            ("writer", "old_copy"),
            ("switching", "mirror"),
            ("switching", "old_copy"),
        ] {
            let copy: ployz_core::ProvisionedCopy = serde_json::from_str(&format!(
                r#"{{"role":"{role}","maximum_bytes":1024,"used_bytes":0,"slot_role":"{slot_role}"}}"#
            ))
            .unwrap();
            observe_copies(
                &machine_id,
                &mut inventory,
                BTreeMap::from([(name.clone(), copy)]),
            )
            .unwrap();
            let Provisioned {
                role: seen_role,
                slot_role: seen_slot_role,
                ..
            } = &inventory.volumes.first().unwrap().storage
            else {
                panic!("not provisioned");
            };
            assert_eq!(
                serde_json::to_string(&(seen_role, seen_slot_role)).unwrap(),
                format!(r#"["{role}","{slot_role}"]"#)
            );
        }
    }

    #[test]
    fn copies_give_docker_volumes_their_role_and_add_each_unlisted_slot() {
        use ployz_core::CopyPlace;
        let machine_id = ployz_core::MachineId::parse("b".repeat(32)).unwrap();
        let name = |name: &str| DockerVolumeName::parse(name).unwrap();
        let provisioned = |volume: &str, role| DockerVolume {
            id: ployz_core::DockerVolumeId {
                machine_id,
                name: name(volume),
            },
            options: BTreeMap::new(),
            labels: BTreeMap::new(),
            storage: ployz_core::DockerVolumeStorageObservation::Provisioned {
                mountpoint: ployz_core::MachinePath::parse(format!(
                    "/var/lib/ployz-volumes/{volume}"
                ))
                .unwrap(),
                bound_bytes: std::num::NonZeroU64::new(1024).unwrap(),
                used_bytes: 512,
                role,
                slot_role: None,
            },
        };
        let plain = DockerVolume {
            id: ployz_core::DockerVolumeId {
                machine_id,
                name: name("plain"),
            },
            options: BTreeMap::new(),
            labels: BTreeMap::new(),
            storage: ployz_core::DockerVolumeStorageObservation::Plain {
                driver: "local".into(),
            },
        };
        let copy = |place, used_bytes| {
            ployz_core::ProvisionedCopy::new(
                place,
                ployz_core::ProvisionedVolumeMaximumBytes::new(
                    std::num::NonZeroU64::new(1024).unwrap(),
                ),
                used_bytes,
            )
        };
        let copies = BTreeMap::from([
            (name("data"), copy(CopyPlace::Switching, 512)),
            (name("mirror"), copy(CopyPlace::Slot(None), 300)),
        ]);
        let mut inventory = VolumeInventory {
            volumes: vec![provisioned("data", None), plain.clone()],
            ..Default::default()
        };

        observe_copies(&machine_id, &mut inventory, copies.clone()).unwrap();

        let mut slot = provisioned("mirror", Some(CopyRole::Slot));
        slot.storage = ployz_core::DockerVolumeStorageObservation::Provisioned {
            mountpoint: ployz_core::MachinePath::parse("/var/lib/ployz-mirror/mirror/fs").unwrap(),
            bound_bytes: std::num::NonZeroU64::new(1024).unwrap(),
            used_bytes: 300,
            role: Some(CopyRole::Slot),
            slot_role: None,
        };
        assert_eq!(
            inventory.volumes,
            vec![provisioned("data", Some(CopyRole::Switching)), plain, slot]
        );

        observe_copies(&machine_id, &mut inventory, copies).unwrap();
        assert_eq!(
            inventory.volumes.len(),
            3,
            "a listed slot is not added twice"
        );
    }

    async fn observing(
        plugin: crate::storage::Plugin,
    ) -> (
        super::ContainerRuntime,
        ployz_core::MachineId,
        ContainerId,
        crate::test_dir::TestDir,
    ) {
        use ployz_core::{AdvertisedEndpoint, MachineName};

        use crate::docker::test_support::runtime_with_running_container;
        use crate::machine::{LocalMachineStore, RecordOwner};

        let data_dir = crate::test_dir::TestDir::new("ployzd-observe");
        let mut store = LocalMachineStore::open(&data_dir.0).unwrap();
        store
            .enroll(ployz_core::EnrollRequest {
                role: ployz_core::EnrollAs::Founder {
                    initial_policy: Default::default(),
                    name: MachineName::parse("local").unwrap(),
                    cluster_network: "10.210.0.0/16".parse().unwrap(),
                    public_ip: None,
                    advertised_endpoints: vec![AdvertisedEndpoint(
                        "192.0.2.1:51820".parse().unwrap(),
                    )],
                    grant: None,
                },
                wireguard_mtu: None,
                pinned: Default::default(),
            })
            .unwrap();
        let machine_id = store.record().id();
        let owner = RecordOwner::spawn(store).unwrap();
        let (runtime, _fake, container_id) = runtime_with_running_container().await;
        (
            runtime.observing(owner, plugin),
            machine_id,
            container_id,
            data_dir,
        )
    }

    #[tokio::test]
    async fn direct_read_sees_rotation_without_a_docker_event() {
        use ployz_core::CopyRotation;
        let (runtime, machine, id, _dir) = observing(crate::storage::Plugin::default()).await;
        let read = async || {
            let containers = runtime.list_containers(&machine).await.unwrap();
            assert_eq!(containers.len(), 1);
            let observed = containers.first().unwrap();
            assert_eq!(observed.container_id, id);
            observed.rotation().clone()
        };
        assert_eq!(read().await, CopyRotation::Pending);
        runtime
            .lifecycle()
            .rotation_turn(&id)
            .await
            .unwrap()
            .write(&CopyRotation::In, None)
            .await
            .unwrap();
        assert_eq!(read().await, CopyRotation::In);
    }

    #[tokio::test]
    async fn a_missing_spec_blocks_inventory_and_readiness() {
        let (runtime, machine, id, _dir) = observing(crate::storage::Plugin::default()).await;
        runtime.specs.remove(&id).await.unwrap();
        let error = runtime.list_containers(&machine).await.unwrap_err();
        assert_eq!(error.rpc_code(), ployz_core::RpcErrorCode::Unavailable);
        assert!(
            matches!(error, super::Error::ContainerUnread { id: missing, .. } if missing == id)
        );
        runtime
            .sync_observations(runtime.settings.sink.as_ref().unwrap())
            .await
            .unwrap();
        assert!(!*runtime.first_synced().borrow());
    }

    #[tokio::test]
    async fn direct_volumes_include_storage_only_copies_and_keep_failed_inspections() {
        use crate::volume_copy::STORAGE_INSPECT_ROUTE;
        let plugin = crate::storage::test_support::FakePlugin::default();
        let directory = tempfile::tempdir().unwrap();
        let (served, server) = plugin.serve(directory.path());
        let (runtime, machine, _, _dir) = observing(served).await;
        assert!(matches!(
            runtime.list_volumes(&machine).await,
            Err(super::Error::VolumeCopiesUnread(_))
        ));
        let mut reply = json!({"Ok": {
            "backing": {"type":"fixed","pool_size_bytes":4294967296_u64},
            "unmanaged_used_bytes":0,
            "volumes":{"healthy":1073741824,"unavailable":1024,"root":2048},
            "copies":{
                "healthy":{"role":"writer","maximum_bytes":1073741824,"used_bytes":4096},
                "unavailable":{"role":"writer","maximum_bytes":1024,"used_bytes":0},
                "root":{"role":"switching","maximum_bytes":2048,"used_bytes":12},
                "mirror":{"role":"slot","slot_role":"mirror","maximum_bytes":2048,"used_bytes":11}
            },
            "slot_bound_bytes":2048
        }});
        plugin.reply(STORAGE_INSPECT_ROUTE, reply.clone());
        let inventory = runtime.list_volumes(&machine).await.unwrap();
        let find = |name: &str| {
            inventory
                .volumes
                .iter()
                .find(|volume| volume.id.name.as_str() == name)
        };
        assert!(
            inventory
                .failures
                .iter()
                .any(|failure| failure.id.name.as_str() == "unavailable")
        );
        assert!(find("unavailable").is_none());
        assert_eq!(
            find("root").unwrap().storage.copy_place(),
            Some(ployz_core::CopyPlace::Switching)
        );
        assert_eq!(
            find("mirror").unwrap().storage.copy_place(),
            Some(ployz_core::CopyPlace::Slot(Some(
                ployz_core::SlotRole::Mirror
            )))
        );
        assert_eq!(
            find("healthy").unwrap().storage.copy_place(),
            Some(ployz_core::CopyPlace::Writer)
        );
        assert!(
            inventory
                .incarnations
                .iter()
                .any(|entry| entry.name.as_str() == "healthy")
        );
        *reply
            .pointer_mut("/Ok/slot_bound_bytes")
            .expect("slot in storage report") = json!(4096);
        plugin.reply(STORAGE_INSPECT_ROUTE, reply);
        assert!(matches!(
            runtime.list_volumes(&machine).await,
            Err(super::Error::StorageUnobservable)
        ));
        server.abort();
    }

    #[tokio::test]
    async fn first_sync_signals_once() {
        let (runtime, _, _, _dir) = observing(crate::storage::Plugin::default()).await;
        let sink = runtime.settings.sink.as_ref().unwrap();
        let mut synced = runtime.first_synced();
        runtime.sync_volume_observations(sink).await.unwrap();
        assert!(!*synced.borrow_and_update());
        let shutdown = tokio_util::sync::CancellationToken::new();
        let observer = tokio::spawn({
            let (runtime, shutdown) = (runtime.clone(), shutdown.clone());
            async move { runtime.publish_observations(shutdown).await }
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), synced.changed())
            .await
            .unwrap()
            .unwrap();
        assert!(*synced.borrow_and_update());
        shutdown.cancel();
        observer.await.unwrap().unwrap();
        runtime.sync_observations(sink).await.unwrap();
        assert!(!synced.has_changed().unwrap());
    }
}
