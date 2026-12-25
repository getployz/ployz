use ployz_core::labels;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::Arc,
    time::{Duration, SystemTime},
};

use bollard::{models::EventMessage, query_parameters::EventsOptionsBuilder};
use futures_util::{StreamExt, TryStreamExt};
use ployz_core::{
    CADDY_ADMIN_ENV, ContainerId, ContainerKind, ContainerObservation, ContainerRuntimeObservation,
    CopyPlace, DockerVolume, DockerVolumeName, DockerVolumeStorageObservation, HealthObservation,
    LocalMachinePhase, MachineId, ResolvedServiceSpec, VolumeInventory,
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

/// This Machine's last local scans, redacted for publication. A side is `None` while its
/// last scan failed or missed anything.
#[derive(Clone, Debug, Default)]
pub struct Scans {
    pub containers: Option<Arc<Vec<ContainerObservation>>>,
    pub volumes: Option<Arc<Vec<DockerVolume>>>,
}

/// Which of the two watches a stream of Docker events feeds.
#[derive(Clone, Copy)]
enum Side {
    Containers,
    Volumes,
}

/// The Containers a scan inspects.
#[derive(Debug, Eq, PartialEq)]
enum Scope {
    All,
    /// These, and any other whose state may have changed with no event naming it.
    Named(BTreeSet<ContainerId>),
}

impl Default for Scope {
    fn default() -> Self {
        Self::Named(BTreeSet::new())
    }
}

impl Scope {
    /// An event that names no Container could be about any of them.
    fn add(&mut self, event: &EventMessage) {
        let named = event
            .actor
            .as_ref()
            .and_then(|actor| ContainerId::parse(actor.id.as_deref()?).ok());
        match (self, named) {
            (Self::All, _) => {}
            (Self::Named(ids), Some(id)) => {
                ids.insert(id);
            }
            (all @ Self::Named(_), None) => *all = Self::All,
        }
    }
}

/// Every managed Container as last inspected. One exists only after a complete scan, and
/// only while the event stream that has followed it since is open, so a reconnect starts
/// from a full scan.
struct Held {
    machine_id: MachineId,
    containers: BTreeMap<ContainerId, Seen>,
}

/// One inspected Container, redacted for publication.
struct Seen {
    observation: ContainerObservation,
    door: Option<DoorFacts>,
    /// Read while this Machine was changing it, so it shows how it stood before. Checked
    /// before the inspect: a change that starts later sends events that scan has not read.
    mid_change: bool,
}

impl Seen {
    /// Whether it can differ now with no event left to name it: it was read mid-change, a
    /// door's failed start announces nothing, an HTTP check is probed by the inspect
    /// itself, and a check fails once its deadline passes.
    fn unsettled(&self) -> bool {
        self.mid_change
            || self.door.as_ref().is_some_and(DoorFacts::at_rest)
            || matches!(
                &self.observation.runtime,
                ContainerRuntimeObservation::Running { health }
                    if !matches!(
                        health,
                        HealthObservation::Healthy | HealthObservation::NotConfigured
                    )
            )
    }
}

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

    /// Changes only when a side's scan does.
    #[must_use]
    pub fn scans(&self) -> tokio::sync::watch::Receiver<Scans> {
        self.scans.subscribe()
    }

    fn publish<T: PartialEq>(
        &self,
        side: impl FnOnce(&mut Scans) -> &mut Option<Arc<Vec<T>>>,
        scan: Option<Vec<T>>,
    ) {
        self.scans.send_if_modified(|scans| {
            let published = side(scans);
            if published.as_deref() == scan.as_ref() {
                return false;
            }
            *published = scan.map(Arc::new);
            true
        });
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
        let watched = self
            .watch_docker_events(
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
                            "rename",
                        ],
                    ),
                ]),
                Side::Containers,
            )
            .await;
        if watched.is_err() {
            self.publish(|scans| &mut scans.containers, None);
        }
        watched
    }

    async fn watch_volume_observations(
        &self,
        sink: &ObservationSink,
        shutdown: &CancellationToken,
    ) -> Result<(), Error> {
        let watched = self
            .watch_docker_events(
                sink,
                shutdown,
                HashMap::from([
                    ("type", vec!["volume"]),
                    ("event", vec!["create", "destroy"]),
                ]),
                Side::Volumes,
            )
            .await;
        if watched.is_err() {
            self.publish(|scans| &mut scans.volumes, None);
        }
        watched
    }

    async fn watch_docker_events(
        &self,
        sink: &ObservationSink,
        shutdown: &CancellationToken,
        filters: HashMap<&str, Vec<&str>>,
        side: Side,
    ) -> Result<(), Error> {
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
        let on_local_marks = matches!(side, Side::Containers);
        let mut held = None;
        let mut sync = async |scope| match side {
            Side::Containers => self.sync_observations(sink, scope, &mut held).await,
            Side::Volumes => self.sync_volume_observations(sink).await,
        };
        sync(Scope::All).await?;

        let mut rescans = tokio::time::interval(sink.rescan_interval);
        rescans.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        rescans.tick().await;
        let mut scan_at = None;
        let mut scope = Scope::default();
        loop {
            tokio::select! {
                event = events.next() => match event {
                    Some(Ok(event)) => {
                        scope.add(&event);
                        scan_at = Some(tokio::time::Instant::now() + EVENT_DEBOUNCE);
                    }
                    Some(Err(error)) => return Err(error.into()),
                    None => return Err(Error::EventStreamClosed),
                },
                _ = rescans.tick() => sync(Scope::All).await?,
                // Stopping marks and rotation writes change no Docker state, so no event announces them.
                Ok(()) = stopping.changed(), if on_local_marks => sync(Scope::All).await?,
                Ok(()) = rotations.changed(), if on_local_marks => sync(Scope::All).await?,
                () = async {
                    match scan_at {
                        Some(deadline) => tokio::time::sleep_until(deadline).await,
                        None => std::future::pending().await,
                    }
                } => {
                    scan_at = None;
                    sync(std::mem::take(&mut scope)).await?;
                }
                () = shutdown.cancelled() => return Ok(()),
            }
        }
    }

    /// Publishes every managed Container, inspecting those in `scope` and taking the rest
    /// from `held`. With nothing held it inspects them all, so `held` is taken before the
    /// first await and given back only by a complete scan.
    async fn sync_observations(
        &self,
        sink: &ObservationSink,
        scope: Scope,
        held: &mut Option<Held>,
    ) -> Result<(), Error> {
        let machine_id = sink.local.record().id();
        let creates = self.docker.creates();
        let held_before = held.take().filter(|held| held.machine_id == machine_id);
        let (named, mut containers) = match (scope, held_before) {
            (Scope::Named(named), Some(held)) => (named, held.containers),
            (Scope::All, _) | (Scope::Named(_), None) => Default::default(),
        };
        let listed: BTreeSet<_> = self
            .observation()
            .managed_inventory()
            .await?
            .into_iter()
            .collect();
        containers.retain(|id, _| listed.contains(id));
        let mut complete = true;
        let mut unread = false;
        let scans: Vec<_> = listed
            .iter()
            .filter(|id| named.contains(id) || containers.get(id).is_none_or(Seen::unsettled))
            .map(|container_id| self.scan_one(container_id, &machine_id))
            .collect();
        let mut scanned = futures_util::stream::iter(scans).buffered(INSPECTS_AT_ONCE);
        while let Some((container_id, mid_change, observation, door)) = scanned.next().await {
            match observation {
                Ok(observation) => {
                    let door = match door {
                        Some(Ok(facts)) => facts,
                        None => None,
                        Some(Err(error)) => {
                            complete = false;
                            eprintln!(
                                "failed to inspect Ingress door {container_id}: {error}",
                                error = ployz_core::error_chain::inline(&error),
                            );
                            None
                        }
                    };
                    containers.insert(
                        *container_id,
                        Seen {
                            observation: redacted_container(&observation),
                            door,
                            mid_change,
                        },
                    );
                }
                Err(error) => {
                    complete = false;
                    unread = true;
                    eprintln!(
                        "failed to inspect managed container {container_id}: {error}",
                        error = ployz_core::error_chain::inline(&error),
                    );
                }
            }
        }
        let local = sink.local.record();
        if local.phase() != LocalMachinePhase::Participating || local.id() != machine_id {
            self.publish(|scans| &mut scans.containers, None);
            return Ok(());
        }
        self.publish(
            |scans| &mut scans.containers,
            (!unread).then(|| {
                containers
                    .values()
                    .map(|seen| seen.observation.clone())
                    .collect()
            }),
        );
        if complete {
            self.first_synced
                .send_if_modified(|synced| !std::mem::replace(synced, true));
        }
        let doors: Vec<_> = containers
            .values()
            .filter_map(|seen| seen.door.clone())
            .collect();
        if local
            .machine()
            .is_some_and(|machine| machine.accepts_ingress)
            && let Some(repair) = recovery::plan(&doors, complete)
        {
            // Off the event loop, so a slow Docker start never delays later scans.
            let runtime = self.clone();
            tokio::spawn(async move { runtime.lifecycle().recover(repair, creates).await });
        }
        let at_rest: Vec<_> = containers
            .iter()
            .filter(|(_, seen)| {
                matches!(
                    seen.observation.runtime,
                    ContainerRuntimeObservation::Exited { .. }
                        | ContainerRuntimeObservation::Created
                )
            })
            .map(|(id, _)| *id)
            .collect();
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
        *held = complete.then_some(Held {
            machine_id,
            containers,
        });
        Ok(())
    }

    async fn scan_one<'a>(
        &self,
        container_id: &'a ContainerId,
        machine_id: &MachineId,
    ) -> (
        &'a ContainerId,
        bool,
        Result<ContainerObservation, Error>,
        Option<Result<Option<DoorFacts>, Error>>,
    ) {
        let mid_change = self
            .observation
            .standing
            .before_change(container_id)
            .is_some();
        let observation = self
            .observation()
            .inspect_managed(container_id, machine_id)
            .await;
        let door = match &observation {
            Ok(observation) => Some(self.door_facts_of(observation).await),
            Err(_) => None,
        };
        (container_id, mid_change, observation, door)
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
        let local = sink.local.record();
        let participating = (local.phase() == LocalMachinePhase::Participating).then(|| local.id());
        let listed = match &participating {
            Some(machine_id) => Some(self.volumes().list_volumes(machine_id).await),
            None => None,
        };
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
        let scan = match (participating, listed, inspected) {
            (Some(machine_id), Some(Ok(inventory)), Ok(capacity)) => {
                census(&machine_id, inventory, capacity)
                    .inspect_err(|error| {
                        eprintln!(
                            "could not account for this Machine's Volume copies: {error}",
                            error = ployz_core::error_chain::inline(error),
                        );
                    })
                    .ok()
                    .and_then(volume_scan)
            }
            _ => None,
        };
        self.publish(|scans| &mut scans.volumes, scan);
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
        let inventory = self.volumes().list_volumes(machine_id).await?;
        let capacity = sink
            .plugin
            .call::<ployz_core::StorageCapacity>(crate::volume_copy::STORAGE_INSPECT_ROUTE, &())
            .await
            .map_err(|error| Error::VolumeCopiesUnread(Box::new(error)))?;
        census(machine_id, inventory, capacity)
    }
}

/// Docker's Volumes with the storage plugin's copies, which Docker cannot see as mirror
/// slots or roots that lost their Docker metadata. Lists Docker before reading the plugin,
/// so a copy created between the two reads joins as storage-only instead of failing.
fn census(
    machine_id: &MachineId,
    mut inventory: VolumeInventory,
    capacity: ployz_core::StorageCapacity,
) -> Result<VolumeInventory, Error> {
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

/// A complete census as published: sorted, with Docker's options and labels dropped, as
/// they can carry driver credentials. `None` while any Volume went unread.
fn volume_scan(inventory: VolumeInventory) -> Option<Vec<DockerVolume>> {
    if !inventory.failures.is_empty() {
        return None;
    }
    let mut volumes = inventory.volumes;
    for volume in &mut volumes {
        volume.options.clear();
        volume.labels.clear();
    }
    volumes.sort_by(|a, b| a.id.name.as_str().cmp(b.id.name.as_str()));
    Some(volumes)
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

    use super::{Scope, observe_copies, redacted_container};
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

    fn enrolled() -> (
        crate::machine::RecordOwner,
        ployz_core::MachineId,
        crate::test_dir::TestDir,
    ) {
        use ployz_core::{AdvertisedEndpoint, MachineName};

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
        (RecordOwner::spawn(store).unwrap(), machine_id, data_dir)
    }

    async fn observing(
        plugin: crate::storage::Plugin,
    ) -> (
        super::ContainerRuntime,
        ployz_core::MachineId,
        ContainerId,
        crate::test_dir::TestDir,
    ) {
        let (owner, machine_id, data_dir) = enrolled();
        let (runtime, _fake, container_id) =
            crate::docker::test_support::runtime_with_running_container().await;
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
            .sync_observations(
                runtime.settings.sink.as_ref().unwrap(),
                Scope::All,
                &mut None,
            )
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
        runtime
            .sync_observations(sink, Scope::All, &mut None)
            .await
            .unwrap();
        assert!(!synced.has_changed().unwrap());
    }

    #[tokio::test]
    async fn a_rotation_reaches_the_container_scan_without_a_docker_event() {
        use ployz_core::CopyRotation;
        let (runtime, machine, id, _dir) = observing(crate::storage::Plugin::default()).await;
        let mut scans = runtime.scans();
        let shutdown = tokio_util::sync::CancellationToken::new();
        let observer = tokio::spawn({
            let (runtime, shutdown) = (runtime.clone(), shutdown.clone());
            async move { runtime.publish_observations(shutdown).await }
        });
        let rotation = async |scans: &mut tokio::sync::watch::Receiver<super::Scans>| {
            let scan = tokio::time::timeout(
                std::time::Duration::from_secs(5),
                scans.wait_for(|scans| scans.containers.is_some()),
            )
            .await
            .unwrap()
            .unwrap()
            .containers
            .clone()
            .unwrap();
            assert_eq!(scan.len(), 1);
            scan.first().unwrap().rotation().clone()
        };
        assert_eq!(rotation(&mut scans).await, CopyRotation::Pending);
        scans.mark_unchanged();
        runtime
            .lifecycle()
            .rotation_turn(&id)
            .await
            .unwrap()
            .write(&CopyRotation::In, None)
            .await
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), scans.changed())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(rotation(&mut scans).await, CopyRotation::In);
        shutdown.cancel();
        observer.await.unwrap().unwrap();
        let direct = runtime.list_containers(&machine).await.unwrap();
        assert_eq!(
            runtime.scans().borrow().containers.as_deref(),
            Some(&direct.iter().map(redacted_container).collect::<Vec<_>>())
        );
    }

    /// A Machine whose Docker the fake plays, watched as the daemon watches it. The
    /// 30-second full scan never runs in these tests.
    struct Watched {
        runtime: super::ContainerRuntime,
        fake: crate::docker::test_support::FakeDocker,
        containers: std::sync::Arc<std::sync::Mutex<BTreeMap<String, serde_json::Value>>>,
        spec: ployz_core::ResolvedServiceSpec,
        _shutdown: tokio_util::sync::DropGuard,
        _dir: crate::test_dir::TestDir,
    }

    impl Watched {
        async fn new() -> Self {
            use crate::docker::test_support::{FakeDocker, fake_runtime_with, spec_with_sources};

            let containers = std::sync::Arc::default();
            let (runtime, fake) = fake_runtime_with(FakeDocker {
                named_containers: Some(std::sync::Arc::clone(&containers)),
                list_named: true,
                ..Default::default()
            })
            .await;
            let (owner, _, _dir) = enrolled();
            let runtime = runtime.observing(owner, crate::storage::Plugin::default());
            let shutdown = tokio_util::sync::CancellationToken::new();
            tokio::spawn({
                let (runtime, shutdown) = (runtime.clone(), shutdown.clone());
                async move { runtime.publish_observations(shutdown).await }
            });
            Self {
                runtime,
                fake,
                containers,
                spec: spec_with_sources(Vec::new()),
                _shutdown: shutdown.drop_guard(),
                _dir,
            }
        }

        /// A running Container, created and started as Docker announces it.
        async fn run(&self, creation_key: &str, replaces: Option<&ContainerId>) -> ContainerId {
            let app = ployz_core::Namespace::parse("app").unwrap();
            self.run_spec(&app, &self.spec, creation_key, replaces)
                .await
        }

        async fn run_spec(
            &self,
            namespace: &ployz_core::Namespace,
            spec: &ployz_core::ResolvedServiceSpec,
            creation_key: &str,
            replaces: Option<&ContainerId>,
        ) -> ContainerId {
            use crate::docker::test_support::{container_request, machine};

            let request = crate::docker::ContainerRequest {
                creation_key,
                replaces,
                ..container_request(
                    ployz_core::ContainerKind::ServiceContainer,
                    namespace,
                    spec,
                    std::future::ready(None),
                )
            };
            let id = self
                .runtime
                .lifecycle()
                .create_with_admission::<_, _, super::Error>(&machine(), request)
                .await
                .unwrap()
                .container_id;
            self.set(id, "running");
            self.event("start", Some(id)).await;
            self.published("a started Container", |rows| running(rows, id))
                .await;
            id
        }

        fn edit(&self, id: ContainerId, edit: impl FnOnce(&mut serde_json::Value)) {
            edit(
                self.containers
                    .lock()
                    .unwrap()
                    .values_mut()
                    .find(|container| container["Id"] == id.as_str())
                    .unwrap(),
            );
        }

        fn set(&self, id: ContainerId, status: &str) {
            self.edit(id, |container| {
                container["State"] =
                    json!({ "Status": status, "Running": status == "running", "ExitCode": 0 });
            });
        }

        async fn event(&self, action: &str, about: Option<ContainerId>) {
            let mut event = json!({"Type": "container", "Action": action});
            if let Some(id) = about {
                event["Actor"] = json!({"ID": id});
            }
            let line = axum::body::Bytes::from(format!("{event}\n"));
            while !self
                .fake
                .container_events
                .lock()
                .unwrap()
                .iter()
                .any(|stream| stream.send(line.clone()).is_ok())
            {
                tokio::task::yield_now().await;
            }
        }

        async fn published(
            &self,
            case: &str,
            shows: impl Fn(&BTreeMap<ContainerId, ployz_core::ContainerObservation>) -> bool,
        ) {
            self.scanned(case, |scans| {
                scans.containers.as_ref().is_some_and(|rows| {
                    shows(
                        &rows
                            .iter()
                            .map(|row| (row.container_id, row.clone()))
                            .collect(),
                    )
                })
            })
            .await;
        }

        async fn scanned(&self, case: &str, shows: impl Fn(&super::Scans) -> bool) {
            tokio::time::timeout(
                std::time::Duration::from_secs(5),
                self.runtime.scans().wait_for(|scans| shows(scans)),
            )
            .await
            .unwrap_or_else(|_| panic!("{case}: never published"))
            .unwrap();
        }
    }

    fn running(
        rows: &BTreeMap<ContainerId, ployz_core::ContainerObservation>,
        id: ContainerId,
    ) -> bool {
        rows.get(&id).is_some_and(|row| row.runtime.is_running())
    }

    /// What each case leaves for a scan of only the Containers its events named to miss.
    #[tokio::test]
    async fn a_change_no_event_named_is_published_without_waiting_for_the_full_scan() {
        let host = Watched::new().await;
        let first = host.run("plan:0", None).await;
        let second = host.run("plan:1", None).await;
        let third = host.run("plan:2", None).await;

        host.containers
            .lock()
            .unwrap()
            .retain(|_, container| container["Id"] != first.as_str());
        host.event("start", Some(second)).await;
        host.published("missed removal", |rows| !rows.contains_key(&first))
            .await;

        host.set(third, "exited");
        host.event("start", None).await;
        host.published("event names nothing", |rows| !running(rows, third))
            .await;

        host.set(third, "running");
        host.fake
            .fail_inspect_once
            .lock()
            .unwrap()
            .insert(second.to_string());
        host.event("start", Some(second)).await;
        host.scanned("an unread Container withdraws the list", |scans| {
            scans.containers.is_none()
        })
        .await;
        host.event("start", Some(second)).await;
        host.published("after a failed inspect", |rows| running(rows, third))
            .await;

        host.set(second, "exited");
        host.fake.container_events.lock().unwrap().clear();
        host.published("stream reconnects", |rows| !running(rows, second))
            .await;

        host.edit(third, |container| container["Name"] = json!("/renamed"));
        host.event("rename", Some(third)).await;
        host.published("rename", |rows| {
            rows.get(&third)
                .is_some_and(|row| row.display_name.as_str() == "renamed")
        })
        .await;
    }

    /// Each write changes a row whose Container no Docker event names.
    #[tokio::test]
    async fn a_record_that_changes_another_containers_row_is_published_at_once() {
        use ployz_core::{ContainerKind, CopyRotation, DeploymentLogId, Namespace, ServiceKey};

        let host = Watched::new().await;
        let old = host.run("plan:0", None).await;
        let run = DeploymentLogId::parse("d1").unwrap();
        let app = Namespace::parse("app").unwrap();
        let handoff = crate::docker::Handoff {
            old,
            run: run.clone(),
            service: ServiceKey::new(app.clone(), host.spec.service_id),
            slot: ployz_core::SlotKey {
                namespace: app,
                service: host.spec.name.clone(),
                kind: ContainerKind::ServiceContainer,
                creation_key: ployz_core::CreationKey::try_from("plan:1".to_owned()).unwrap(),
            },
        };
        let handed_off = async |case: &str, expected: Option<&DeploymentLogId>| {
            host.published(case, |rows| {
                rows.get(&old)
                    .is_some_and(|row| row.handed_off.as_ref() == expected)
            })
            .await;
        };
        let hand_off = async || {
            host.runtime
                .lifecycle()
                .rotation_turn(&old)
                .await
                .unwrap()
                .write(&CopyRotation::Held(run.clone()), Some(&handoff))
                .await
                .unwrap();
            handed_off("handed off", Some(&run)).await;
        };
        hand_off().await;
        host.runtime.specs.release_handoff(&old).await.unwrap();
        handed_off("release_handoff", None).await;
        hand_off().await;
        host.runtime.specs.end_handoff(&old, &run).await.unwrap();
        handed_off("end_handoff", None).await;

        let replaced_by = async |case: &str, expected: Option<ContainerId>| {
            host.published(case, |rows| {
                rows.get(&old)
                    .is_some_and(|row| row.replaced_by == expected)
            })
            .await;
        };
        let new = host.run("plan:1", Some(&old)).await;
        replaced_by("put_created", Some(new)).await;

        let restored = ContainerId::parse("f".repeat(64)).unwrap();
        host.edit(new, |container| {
            container["Id"] = json!(restored);
        });
        host.event("create", Some(restored)).await;
        replaced_by("adopt_restored", Some(restored)).await;

        host.runtime
            .lifecycle()
            .remove(&restored, crate::docker::VolumeDisposal::Keep, true)
            .await
            .unwrap();
        host.event("destroy", Some(restored)).await;
        replaced_by("remove_keeping", None).await;
    }

    /// Docker announces none of these, so each is read again by the next scan of any other
    /// Container.
    #[tokio::test]
    async fn a_row_that_can_change_unannounced_is_read_again_with_the_next_event() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let host = Watched::new().await;
        let other = host.run("plan:0", None).await;
        let stopped = host.run("plan:1", None).await;

        let gate = std::sync::Arc::clone(&host.fake.stop_gate);
        let held = gate.write().await;
        let stop = tokio::spawn({
            let runtime = host.runtime.clone();
            async move { runtime.lifecycle().stop(&stopped, None, None).await }
        });
        while !(host.fake.requests.lock().unwrap().iter()).any(|(_, path)| path.ends_with("/stop"))
        {
            tokio::task::yield_now().await;
        }
        host.event("die", Some(stopped)).await;
        host.set(other, "exited");
        host.event("die", Some(other)).await;
        host.published("read while it stops", |rows| {
            !running(rows, other) && running(rows, stopped)
        })
        .await;
        drop(held);
        stop.await.unwrap().unwrap();
        host.set(other, "running");
        host.event("start", Some(other)).await;
        host.published("mid-change", |rows| {
            running(rows, other) && !running(rows, stopped)
        })
        .await;

        let healthy = std::sync::Arc::new(AtomicBool::new(false));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let app = axum::Router::new().fallback({
            let healthy = std::sync::Arc::clone(&healthy);
            async move || {
                if healthy.load(Ordering::SeqCst) {
                    axum::http::StatusCode::OK
                } else {
                    axum::http::StatusCode::SERVICE_UNAVAILABLE
                }
            }
        });
        tokio::spawn(axum::serve(listener, app).into_future());
        let mut spec = host.spec.clone();
        spec.container.healthcheck = Some(
            serde_json::from_value(
                json!({"state": "http", "path": "/", "port": port, "timeout_seconds": 600}),
            )
            .unwrap(),
        );
        let app = ployz_core::Namespace::parse("app").unwrap();
        let checked = host.run_spec(&app, &spec, "plan:2", None).await;
        host.edit(checked, |container| {
            container["NetworkSettings"] =
                json!({"Networks": {super::super::DOCKER_NETWORK_NAME: {"IPAddress": "127.0.0.1"}}});
        });
        let health = async |case: &str, expected: ployz_core::HealthObservation| {
            host.published(case, |rows| {
                rows.get(&checked).is_some_and(|row| {
                    row.runtime
                        == ployz_core::ContainerRuntimeObservation::Running {
                            health: expected.clone(),
                        }
                })
            })
            .await;
        };
        host.event("start", Some(checked)).await;
        health("unhealthy yet", ployz_core::HealthObservation::Starting).await;
        healthy.store(true, Ordering::SeqCst);
        host.event("start", Some(other)).await;
        health("HTTP check", ployz_core::HealthObservation::Healthy).await;

        let doors = crate::images::DoorSpecs::public(ployz_core::ServiceId::random());
        let system = ployz_core::Namespace::system();
        let door = host.run_spec(&system, &doors.holder, "holder", None).await;
        host.set(door, "exited");
        host.event("die", Some(door)).await;
        host.published("a door at rest", |rows| !running(rows, door))
            .await;
        host.edit(door, |container| {
            container["State"]["Error"] = json!("address already in use");
        });
        host.event("start", Some(other)).await;
        let started = async {
            while !host.containers.lock().unwrap().values().any(|container| {
                container["Id"] == door.as_str() && container["State"]["Status"] == "running"
            }) {
                tokio::task::yield_now().await;
            }
        };
        let _ = tokio::time::timeout(std::time::Duration::from_secs(5), started).await;
        host.event("start", Some(door)).await;
        host.published("a door whose start failed", |rows| running(rows, door))
            .await;
    }

    #[tokio::test]
    async fn an_unread_container_withdraws_only_the_container_scan() {
        let (runtime, _, id, _dir) = observing(crate::storage::Plugin::default()).await;
        let sink = runtime.settings.sink.as_ref().unwrap();
        let mut scans = runtime.scans();
        runtime
            .sync_observations(sink, Scope::All, &mut None)
            .await
            .unwrap();
        assert!(scans.borrow_and_update().containers.is_some());
        runtime
            .sync_observations(sink, Scope::All, &mut None)
            .await
            .unwrap();
        assert!(
            !scans.has_changed().unwrap(),
            "an unchanged rescan is quiet"
        );
        runtime
            .scans
            .send_modify(|scans| scans.volumes = Some(Default::default()));
        scans.mark_unchanged();
        runtime.specs.remove(&id).await.unwrap();
        runtime
            .sync_observations(sink, Scope::All, &mut None)
            .await
            .unwrap();
        assert!(scans.has_changed().unwrap());
        let withdrawn = scans.borrow_and_update().clone();
        assert!(withdrawn.containers.is_none());
        assert!(withdrawn.volumes.is_some());
    }

    #[tokio::test]
    async fn an_unread_volume_withdraws_the_volume_scan_but_not_health() {
        use crate::volume_copy::STORAGE_INSPECT_ROUTE;
        let plugin = crate::storage::test_support::FakePlugin::default();
        let directory = tempfile::tempdir().unwrap();
        let (served, server) = plugin.serve(directory.path());
        let (runtime, _, _, _dir) = observing(served).await;
        let sink = runtime.settings.sink.as_ref().unwrap();
        plugin.reply(
            STORAGE_INSPECT_ROUTE,
            json!({"Ok": {
                "backing": {"type":"fixed","pool_size_bytes":4294967296_u64},
                "unmanaged_used_bytes":0,
                "volumes":{"healthy":1073741824},
                "copies":{"healthy":{"role":"writer","maximum_bytes":1073741824,"used_bytes":4096}},
                "slot_bound_bytes":0
            }}),
        );
        runtime
            .scans
            .send_modify(|scans| scans.volumes = Some(Default::default()));
        runtime.sync_volume_observations(sink).await.unwrap();
        assert!(runtime.scans().borrow().volumes.is_none());
        assert_eq!(
            *runtime.health().borrow(),
            Some(ployz_core::MachineHealth {
                storage: Some(ployz_core::SubsystemHealth::Ok)
            })
        );
        server.abort();
    }

    #[test]
    fn a_volume_scan_is_sorted_drops_options_and_labels_and_needs_every_volume() {
        let machine_id = ployz_core::MachineId::parse("b".repeat(32)).unwrap();
        let volume = |name: &str| DockerVolume {
            id: ployz_core::DockerVolumeId {
                machine_id,
                name: DockerVolumeName::parse(name).unwrap(),
            },
            options: BTreeMap::from([("password".to_owned(), "driver-secret".to_owned())]),
            labels: BTreeMap::from([("owner".to_owned(), "label-secret".to_owned())]),
            storage: ployz_core::DockerVolumeStorageObservation::Plain {
                driver: "local".into(),
            },
        };
        let inventory = VolumeInventory {
            volumes: vec![volume("b"), volume("a")],
            ..Default::default()
        };
        let scan = super::volume_scan(inventory.clone()).unwrap();
        assert_eq!(
            scan.iter().map(|v| v.id.name.as_str()).collect::<Vec<_>>(),
            ["a", "b"]
        );
        assert!(!serde_json::to_string(&scan).unwrap().contains("secret"));
        let failed = ployz_core::VolumeObservationFailure {
            id: volume("c").id,
            error: ployz_core::RpcError::new(ployz_core::RpcErrorCode::Unavailable, "unread"),
        };
        let incomplete = VolumeInventory {
            failures: vec![failed],
            ..inventory
        };
        assert_eq!(super::volume_scan(incomplete), None);
    }
}
