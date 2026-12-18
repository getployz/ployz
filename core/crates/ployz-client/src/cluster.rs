use std::collections::{BTreeMap, BTreeSet, HashMap};

use futures_util::future::join_all;
use ployz_core::{
    BridgeEndpointCapacity, ContainerAction, ContainerId, ContainerObservation, CopyRole,
    DeploymentLogId, DockerVolumeId, DockerVolumeName, EnvironmentValues, MachineFailure,
    MachineId, MachineObservation, MachineSuccess, PartialResult, QualifiedService, RpcError,
    StopOptions, VolumeInventory,
};
use serde_json::{Value, json};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

pub mod name;
#[cfg(test)]
mod routing_tests;

pub use crate::deploy::cleanup::HandedBack;
pub use ployz_connect::cluster::*;

use crate::connect::ConnectError;
use crate::deploy::{
    CopyLifecycle, DeploySnapshot, VolumeSnapshot,
    cleanup::{self, ServiceStarted, UserStarted},
};

pub trait ClientInternalExt {
    fn image_naming(&self, dest: &MachineId) -> crate::image::Naming;
}

impl ClientInternalExt for Client {
    fn image_naming(&self, dest: &MachineId) -> crate::image::Naming {
        let full = self.entry_machine() == Some(*dest)
            && self
                .connection_source()
                .own_full_access(self.connection().transport());
        if full {
            crate::image::Naming::UserTags
        } else {
            crate::image::Naming::Retention
        }
    }
}

#[expect(
    async_fn_in_trait,
    reason = "extension trait on ployz_connect::cluster::Client"
)]
pub trait ClientExt {
    async fn observe_volumes(
        &mut self,
        sought: Vec<DockerVolumeName>,
    ) -> Result<ployz_store::VolumeObservation, RpcError>;

    async fn observe_running(&mut self) -> Result<ployz_store::RunningObservation, RpcError>;

    async fn observe_copies(&mut self) -> Result<crate::sdk::CopyObservation, RpcError>;

    async fn change_observed_service(
        &self,
        service: &ployz_core::ServiceObservation,
        action: ContainerAction,
        signal: Option<String>,
        grace_period_seconds: Option<u16>,
        cancellation: &CancellationToken,
    ) -> PartialResult<ChangedCopy, ContainerOperationFailure>;

    async fn deploy_snapshot(
        &self,
        machines: Vec<MachineObservation>,
    ) -> Result<DeploySnapshot, ConnectError>;
}

impl ClientExt for Client {
    /// Which Machines hold each of the Docker Volumes `sought`, as the Docker Volume
    /// or as a mirror slot: the evidence a Deploy that deletes Volume data is reviewed
    /// against. Every Machine that did not answer, or could not read one of them, is
    /// named in `unanswered`.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] when listing Machines fails.
    async fn observe_volumes(
        &mut self,
        sought: Vec<DockerVolumeName>,
    ) -> Result<ployz_store::VolumeObservation, RpcError> {
        let machines = self.machines_uncapped().await.map_err(RpcError::from)?;
        let inspector = self.clone();
        // Seeking nothing asks only who answers: storage holds nothing sought.
        let storage: &[MachineObservation] = match sought.is_empty() {
            true => &[],
            false => &machines,
        };
        let (listed, inspected) = tokio::join!(
            self.list_volumes(&machines),
            inspector.inspect_storage(storage)
        );
        if let Some(missing) = inspected
            .failures
            .iter()
            .find(|failure| ployz_core::StorageCapacityError::pool_missing(&failure.error))
        {
            let id = missing.machine_id;
            let name = machines
                .iter()
                .find(|machine| machine.machine.id == id)
                .map_or_else(
                    || id.to_string(),
                    |machine| machine.machine.name.to_string(),
                );
            return Ok(ployz_store::VolumeObservation::failed(
                sought,
                vec![id],
                ployz_store::ObservationFailure::answered(
                    Some(id),
                    RpcError::unavailable(format!(
                        "The storage pool on {name} is missing, so whether it holds this data is unknown. Reconnect its disk, then deploy again"
                    )),
                ),
            ));
        }
        let mut unanswered: BTreeSet<MachineId> = listed
            .failures
            .iter()
            .chain(&inspected.failures)
            .map(|failure| failure.machine_id)
            .chain(listed.omissions.iter().copied())
            .collect();
        let mut held = BTreeSet::new();
        for success in listed.successes {
            for failure in &success.value.failures {
                if sought.contains(&failure.id.name) {
                    unanswered.insert(failure.id.machine_id);
                }
            }
            held.extend(
                success
                    .value
                    .volumes
                    .into_iter()
                    .map(|volume| volume.id)
                    .filter(|id| sought.contains(&id.name)),
            );
        }
        for success in inspected.successes {
            held.extend(
                success
                    .value
                    .roles()
                    .filter(|(name, role)| *role == CopyRole::Slot && sought.contains(name))
                    .map(|(name, _)| DockerVolumeId {
                        machine_id: success.machine_id,
                        name: name.clone(),
                    }),
            );
        }
        Ok(ployz_store::VolumeObservation {
            sought,
            held: held.into_iter().collect(),
            unanswered: unanswered.into_iter().collect(),
            failure: None,
        })
    }

    /// Every Service with a Container on a Machine that answered, by Namespace: what a
    /// full Deploy's prune may remove. Every Machine that should answer and did not is
    /// named in `unanswered`.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] when listing Machines fails.
    async fn observe_running(&mut self) -> Result<ployz_store::RunningObservation, RpcError> {
        let machines = self.machines_uncapped().await.map_err(RpcError::from)?;
        let live = self
            .live_services_from(&machines, EnvironmentValues::Redacted)
            .await
            .map_err(RpcError::from)?;
        let services: BTreeSet<_> = live
            .containers
            .successes
            .iter()
            .flat_map(|success| &success.value)
            .map(ContainerObservation::identity)
            .collect();
        // A Machine already marked down is left out, as the Deploy's prune leaves it.
        let unanswered: BTreeSet<MachineId> = live
            .containers
            .failures
            .iter()
            .map(|failure| failure.machine_id)
            .collect();
        // The entry's own path to a Server that didn't answer says why, when large
        // packets to it are dropped (#3490). A failed dial sends only small packets, so
        // a Server the entry couldn't reach is left out, as the router leaves it.
        let dropped = machines
            .iter()
            .filter(|machine| {
                machine
                    .path
                    .is_some_and(|path| path.large_packets == ployz_core::LargePackets::Dropped)
                    && live.containers.failures.iter().any(|failure| {
                        failure.machine_id == machine.machine.id
                            && failure.error.target_unanswered()
                            && !failure.error.undialed()
                    })
            })
            .map(|machine| machine.machine.name.clone())
            .collect();
        Ok(ployz_store::RunningObservation {
            services: services.into_iter().collect(),
            unanswered: unanswered.into_iter().collect(),
            failure: None,
            dropped,
        })
    }

    /// Every copy of every Volume on every Machine, by role, slots included. Every
    /// Machine that did not answer is named in `unanswered`, never assumed empty.
    ///
    /// # Errors
    ///
    /// Returns a generated [`RpcError`] when listing Machines fails.
    async fn observe_copies(&mut self) -> Result<crate::sdk::CopyObservation, RpcError> {
        let machines = self.machines_uncapped().await.map_err(RpcError::from)?;
        let inspected = self.inspect_storage(&machines).await;
        let unanswered: BTreeSet<MachineId> = inspected
            .failures
            .iter()
            .map(|failure| failure.machine_id)
            .chain(inspected.omissions.iter().copied())
            .collect();
        let copies = inspected
            .successes
            .iter()
            .flat_map(|success| {
                success
                    .value
                    .roles()
                    .map(|(name, role)| crate::sdk::ObservedCopy {
                        machine_id: success.machine_id,
                        name: name.clone(),
                        role,
                    })
            })
            .collect();
        Ok(crate::sdk::CopyObservation {
            copies,
            unanswered: unanswered.into_iter().collect(),
        })
    }

    async fn change_observed_service(
        &self,
        service: &ployz_core::ServiceObservation,
        action: ContainerAction,
        signal: Option<String>,
        grace_period_seconds: Option<u16>,
        cancellation: &CancellationToken,
    ) -> PartialResult<ChangedCopy, ContainerOperationFailure> {
        let copies = service
            .containers_for(action)
            .map(|container| container.as_observation())
            .collect::<Vec<_>>();
        let handoffs = match action {
            ContainerAction::Start => cleanup::Handoffs::of(copies.iter().copied()),
            ContainerAction::Stop | ContainerAction::Restart | ContainerAction::Remove => {
                cleanup::Handoffs::default()
            }
        };
        let mut tasks = JoinSet::new();
        let mut task_targets = HashMap::new();
        for copy in copies {
            if handoffs.holds(copy) || handoffs.awaits_restore(copy) {
                continue;
            }
            let (machine_id, container_id) = (copy.machine_id, copy.container_id);
            let handle = tasks.spawn(change_on_machine(
                self.clone(),
                machine_id,
                container_id,
                action,
                StopOptions {
                    signal: signal.clone(),
                    grace_period_seconds,
                },
                cancellation.clone(),
            ));
            task_targets.insert(handle.id(), vec![(machine_id, container_id)]);
        }
        for ((machine_id, run), olds) in handoffs {
            let targets = olds.iter().map(|old| (machine_id, *old)).collect();
            let handle = tasks.spawn(hand_back(
                self.clone(),
                machine_id,
                run,
                service.identity.clone(),
                olds,
            ));
            task_targets.insert(handle.id(), targets);
        }
        let mut outcomes = PartialResult {
            successes: Vec::new(),
            failures: Vec::new(),
            omissions: Vec::new(),
        };
        while let Some(joined) = tasks.join_next_with_id().await {
            match joined {
                Ok((id, changed)) => {
                    task_targets.remove(&id);
                    for Changed {
                        machine_id,
                        container_id,
                        handed_back,
                    } in changed
                    {
                        match handed_back {
                            Ok(handed_back) => outcomes.successes.push(MachineSuccess {
                                machine_id,
                                value: ChangedCopy {
                                    container_id,
                                    handed_back,
                                },
                            }),
                            Err(error) => outcomes.failures.push(MachineFailure {
                                machine_id,
                                error: ContainerOperationFailure {
                                    container_id,
                                    error,
                                },
                            }),
                        }
                    }
                }
                Err(error) => {
                    for (machine_id, container_id) in
                        task_targets.remove(&error.id()).unwrap_or_default()
                    {
                        outcomes.failures.push(MachineFailure {
                            machine_id,
                            error: ContainerOperationFailure {
                                container_id,
                                error: RpcError::unavailable(error.to_string()),
                            },
                        });
                    }
                }
            }
        }
        outcomes
    }

    /// Gather an observer-relative Deploy Snapshot from the given Machines.
    /// Target-specific Container and Docker Volume failures and omissions stay
    /// on the snapshot so planning can derive observer-relative completeness.
    async fn deploy_snapshot(
        &self,
        machines: Vec<MachineObservation>,
    ) -> Result<DeploySnapshot, ConnectError> {
        let (live, volumes, capacity) = tokio::join!(
            self.live_services_from(&machines, EnvironmentValues::Included),
            self.list_volumes(&machines),
            capacity::observe(self, &machines),
        );
        snapshot_from_partial(machines, live?.containers, volumes, capacity)
            .map_err(ConnectError::Remote)
    }
}

/// The ID of the one Machine the entry lists that `target` names, its Machine ID or else
/// its name. A call routes by that ID alone, so a name two Machines share never picks one.
///
/// # Errors
/// Returns the listing's error, or NotFound or Ambiguous when `target` names no single
/// listed Machine.
pub async fn exact_machine(
    client: &Client,
    target: &ployz_core::MachineTarget,
) -> Result<MachineId, RpcError> {
    let machines = client.clone().machines().await?;
    Ok(visible_machine(target, &machines)?.machine.id)
}

pub fn snapshot_from_partial(
    machines: Vec<MachineObservation>,
    containers: PartialResult<Vec<ContainerObservation>, RpcError>,
    volumes: PartialResult<VolumeInventory, RpcError>,
    capacity: BTreeMap<MachineId, BridgeEndpointCapacity>,
) -> Result<DeploySnapshot, RpcError> {
    let PartialResult {
        successes: container_successes,
        failures: container_failures,
        omissions: container_omissions,
    } = containers;
    Ok(DeploySnapshot {
        storage_capacity: Default::default(),
        machines,
        containers: container_successes
            .into_iter()
            .flat_map(|success| success.value)
            .collect(),
        volume_snapshot: VolumeSnapshot::from_partial(volumes)?,
        container_failures,
        container_omissions,
        capacity: Some(capacity),
        known_namespace_holders: None,
        unasked: BTreeSet::new(),
        census: None,
        prune_unread: BTreeMap::new(),
        down_with_full_disk: BTreeSet::new(),
        failover_holds: BTreeMap::new(),
    })
}

struct Changed {
    machine_id: MachineId,
    container_id: ContainerId,
    handed_back: Result<Option<HandedBack>, RpcError>,
}

async fn change_on_machine(
    client: Client,
    machine_id: MachineId,
    container_id: ContainerId,
    action: ContainerAction,
    stop: StopOptions,
    cancellation: CancellationToken,
) -> Vec<Changed> {
    let changed = change_container_rpc(
        &client,
        &machine_id,
        &container_id,
        action,
        stop,
        &cancellation,
    )
    .await;
    vec![Changed {
        machine_id,
        container_id,
        handed_back: changed,
    }]
}

async fn hand_back(
    client: Client,
    machine_id: MachineId,
    run: DeploymentLogId,
    service: QualifiedService,
    olds: Vec<ContainerId>,
) -> Vec<Changed> {
    let restored = client
        .restore_and_fence_handoff(&machine_id, &run, &service)
        .await;
    join_all(olds.into_iter().map(|old| {
        let (client, restored) = (&client, &restored);
        async move {
            Changed {
                machine_id,
                container_id: old,
                handed_back: cleanup::after_restore(client, &machine_id, &old, restored)
                    .await
                    .and_then(handed_back),
            }
        }
    }))
    .await
}

async fn change_container_rpc(
    client: &Client,
    machine_id: &MachineId,
    container_id: &ContainerId,
    action: ContainerAction,
    stop: StopOptions,
    cancellation: &CancellationToken,
) -> Result<Option<HandedBack>, RpcError> {
    match action {
        ContainerAction::Start => {
            cleanup::start_or_take_back_handoff(client, machine_id, container_id)
                .await
                .and_then(handed_back)
        }
        ContainerAction::Restart => {
            cleanup::user_restart(client, machine_id, container_id, stop, cancellation)
                .await
                .and_then(admitted)
                .map(|()| None)
        }
        ContainerAction::Stop => {
            cleanup::user_stop(client, machine_id, container_id, stop, cancellation)
                .await
                .map(|()| None)
        }
        ContainerAction::Remove => {
            cleanup::user_remove(client, machine_id, container_id, cancellation)
                .await
                .map(|()| None)
        }
    }
}

fn handed_back(started: ServiceStarted) -> Result<Option<HandedBack>, RpcError> {
    match started {
        ServiceStarted::Started(started) => admitted(started).map(|()| None),
        ServiceStarted::HandedBack(handed_back) => Ok(Some(handed_back)),
    }
}

fn admitted(started: UserStarted) -> Result<(), RpcError> {
    match started {
        UserStarted::In | UserStarted::Running => Ok(()),
        UserStarted::NotIn(health) => Err(RpcError::unavailable("The Container started but did not pass its healthcheck, so proxies do not route to it.").with_details(health
                .and_then(ployz_core::HealthVerdict::into_failure)
                .map_or(Value::Null, |failure| json!(failure)))),
    }
}

#[cfg(test)]
#[path = "cluster_tests.rs"]
mod tests;

#[derive(Clone, Debug)]
pub struct ChangedCopy {
    pub container_id: ContainerId,
    pub handed_back: Option<HandedBack>,
}

#[derive(Clone, Debug)]
pub struct ContainerOperationFailure {
    pub container_id: ContainerId,
    pub error: RpcError,
}
