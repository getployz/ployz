//! Façade tests for Cloud session Data Loss reads on Machine removal.

use std::{collections::BTreeMap, time::Duration};

use ployz::sdk;
use ployz_core::{
    ContractDescription, DataLoss, DockerVolumeId, DockerVolumeName, MachineObservation,
    MembershipObservation, RpcErrorCode,
};
use tokio::time::timeout;

use super::support::{DiscoveryService, machine};
use super::support::{docker_volume as volume, machine_named};
use super::unix_session::{self, UnixSession};

#[tokio::test]
async fn data_loss_if_machine_removed_lists_volumes_and_empty_without_mutating() {
    let (client, loaded, empty, _session, _machine) = session_with_two_machines().await;

    let with_volumes = client
        .data_loss_if_machine_removed(loaded.name.as_str())
        .await
        .unwrap();
    assert_eq!(
        with_volumes.data_loss,
        [
            DataLoss::DockerVolume {
                id: DockerVolumeId {
                    machine_id: loaded.id,
                    name: DockerVolumeName::parse("data").unwrap(),
                }
                .into()
            },
            DataLoss::DockerVolume {
                id: DockerVolumeId {
                    machine_id: loaded.id,
                    name: DockerVolumeName::parse("logs").unwrap(),
                }
                .into()
            },
        ]
    );

    let none = client
        .data_loss_if_machine_removed(empty.name.as_str())
        .await
        .unwrap();
    assert_eq!(none.data_loss, Vec::<DataLoss>::new());

    let again = client
        .data_loss_if_machine_removed(loaded.id.as_str())
        .await
        .unwrap();
    assert_eq!(again, with_volumes);
    assert!(
        client.about().await.is_ok(),
        "the read must leave the session usable"
    );
}

/// Only a Volume no other Server holds is lost with the removed one: a copy elsewhere keeps
/// it off the list, and a Server that can't say what it holds keeps everything on it.
#[tokio::test]
async fn data_loss_if_machine_removed_lists_only_volumes_no_other_server_holds() {
    let (description, loaded, empty, mut service) = two_machine_cluster();
    let bytes = ployz_core::ProvisionedVolumeMaximumBytes::new(
        std::num::NonZeroU64::new(ployz_core::STORAGE_GIB).unwrap(),
    );
    service.storage_by_machine = BTreeMap::from([(
        empty.machine.id,
        ployz_core::StorageCapacity {
            backing: ployz_core::StorageBacking::Unallocated {
                host_total_bytes: 100 * ployz_core::STORAGE_GIB,
                host_available_bytes: 90 * ployz_core::STORAGE_GIB,
            },
            unmanaged_used_bytes: 0,
            slot_bound_bytes: 0,
            volumes: BTreeMap::new(),
            copies: BTreeMap::from([(
                DockerVolumeName::parse("data").unwrap(),
                ployz_core::ProvisionedCopy::new(ployz_core::CopyPlace::Slot(None), bytes, 0),
            )]),
        },
    )]);
    let session = UnixSession::start().await;
    let _spawned = session.spawn_machine(description.machine_id, service).await;
    let client = timeout(
        Duration::from_secs(5),
        unix_session::connect(&session.directory, description.machine_id.as_str()),
    )
    .await
    .expect("connect must not hang")
    .unwrap();

    let lost = client
        .data_loss_if_machine_removed(loaded.machine.name.as_str())
        .await
        .unwrap();
    assert_eq!(
        lost.data_loss,
        [DataLoss::DockerVolume {
            id: DockerVolumeId {
                machine_id: loaded.machine.id,
                name: DockerVolumeName::parse("logs").unwrap(),
            }
            .into()
        }]
    );
}

#[tokio::test]
async fn data_loss_if_machine_removed_is_observer_relative() {
    let (client, _loaded, _empty, _session, _machine) = session_with_two_machines().await;

    let error = client
        .data_loss_if_machine_removed("missing")
        .await
        .unwrap_err();
    assert_eq!(error.code, RpcErrorCode::NotFound);
    assert!(error.message.contains("was not found"));

    let invalid = client.data_loss_if_machine_removed("*").await.unwrap_err();
    assert_eq!(invalid.code, RpcErrorCode::InvalidArgument);
}

#[tokio::test]
async fn failed_volume_listing_is_not_empty_data_loss() {
    let description = super::sdk::advertised_description();
    let failed = machine('b', "broken");
    let session = UnixSession::start().await;
    let mut service = DiscoveryService::new(description.clone());
    service.machines = vec![failed];
    let _machine = session.spawn_machine(description.machine_id, service).await;
    let client = timeout(
        Duration::from_secs(5),
        unix_session::connect(&session.directory, description.machine_id.as_str()),
    )
    .await
    .expect("connect must not hang")
    .unwrap();

    let error = client
        .data_loss_if_machine_removed("broken")
        .await
        .unwrap_err();
    assert_eq!(error.code, RpcErrorCode::Unavailable);
    assert_eq!(error.message, "Server broken: target unavailable");
}

#[tokio::test]
async fn omitted_volume_listing_is_not_empty_data_loss() {
    let description = super::sdk::advertised_description();
    let mut down = machine('c', "gone");
    down.membership = MembershipObservation::Down;
    let session = UnixSession::start().await;
    let mut service = DiscoveryService::new(description.clone());
    service.machines = vec![down];
    let _machine = session.spawn_machine(description.machine_id, service).await;
    let client = timeout(
        Duration::from_secs(5),
        unix_session::connect(&session.directory, description.machine_id.as_str()),
    )
    .await
    .expect("connect must not hang")
    .unwrap();

    let error = client
        .data_loss_if_machine_removed("gone")
        .await
        .unwrap_err();
    assert_eq!(error.code, RpcErrorCode::Unavailable);
    assert_eq!(error.message, "Server gone did not respond");
}

#[tokio::test]
async fn node_data_loss_reads_a_machine_with_volumes_and_one_with_none() {
    let (description, loaded, empty, service) = two_machine_cluster();
    let session = UnixSession::start().await;
    let _machine = session.spawn_machine(description.machine_id, service).await;
    session
        .assert_sdk_script(
            "node_data_loss.js",
            description.machine_id,
            &[
                ("PLOYZ_LOADED_MACHINE", "loaded"),
                ("PLOYZ_LOADED_MACHINE_ID", loaded.machine.id.as_str()),
                ("PLOYZ_EMPTY_MACHINE", empty.machine.name.as_str()),
            ],
        )
        .await;
}

async fn session_with_two_machines() -> (
    sdk::Session,
    ployz_core::Machine,
    ployz_core::Machine,
    UnixSession,
    super::unix_session::FakeMachine,
) {
    let (description, loaded, empty, service) = two_machine_cluster();
    let session = UnixSession::start().await;
    let spawned = session.spawn_machine(description.machine_id, service).await;
    let client = timeout(
        Duration::from_secs(5),
        unix_session::connect(&session.directory, description.machine_id.as_str()),
    )
    .await
    .expect("connect must not hang")
    .unwrap();
    (client, loaded.machine, empty.machine, session, spawned)
}

fn two_machine_cluster() -> (
    ContractDescription,
    MachineObservation,
    MachineObservation,
    DiscoveryService,
) {
    let description = super::sdk::advertised_description();
    let loaded = machine_named(&description.machine_id, "loaded");
    let empty = machine('c', "empty");
    let mut service = DiscoveryService::new(description.clone());
    service.machines = vec![loaded.clone(), empty.clone()];
    *service.listed_volumes.lock().unwrap() = BTreeMap::from([
        (
            loaded.machine.id,
            vec![
                volume(loaded.machine.id, "data"),
                volume(loaded.machine.id, "logs"),
            ],
        ),
        (empty.machine.id, vec![]),
    ]);
    (description, loaded, empty, service)
}
