//! Direct, bounded reads from the owners on the private mesh.

use std::{
    net::{IpAddr, SocketAddr},
    time::Duration,
};

use crate::machine::{LocalMachine, LocalMachineError as Error};
use futures_util::future::try_join_all;
use ployz_core::{
    CodecError, ContainerDetails, ContainerId, ContainerObservation, CopyRotation, DockerVolume,
    DockerVolumeName, InspectContainerRequest, InspectVolumeCopyRequest, ListContainersRequest,
    ListVolumesRequest, MACHINE_API_PORT, MACHINE_RPC_MESSAGE_SIZE_LIMIT, MachineId, MachineName,
    MachineRpcClient, ManagementAddress, PoolRead, QualifiedService, RequestedServiceSpec,
    ResolvedServiceSpec, SpecChange, VolumeCopy, VolumeCopyView, compare_specs, op,
};
use tonic::transport::{Channel, Endpoint};

const INVENTORY_WAIT: Duration = Duration::from_secs(3);

#[derive(Debug, thiserror::Error)]
pub(crate) enum PeerError {
    #[error("could not reach the peer")]
    Connect(#[from] tonic::transport::Error),
    #[error("the peer refused the request")]
    Rpc(#[from] tonic::Status),
    #[error("the peer's answer did not decode")]
    Codec(#[from] CodecError),
    #[error("the peer returned incomplete or misowned inventory")]
    Inventory,
}

pub(crate) fn proven_copy(view: VolumeCopyView) -> Result<Option<VolumeCopy>, Error> {
    let proven = match view.read {
        Some(PoolRead::Unheld) => view.copy.is_none(),
        Some(PoolRead::Pool { health, .. }) => health == "ONLINE",
        Some(PoolRead::Unknown | PoolRead::Unproven { .. }) | None => false,
    };
    if !proven || view.pinned.as_deref() != Some(&[]) {
        return Err(Error::Unavailable(
            "Volume copy or restore status is unknown",
        ));
    }
    Ok(view.copy)
}

pub(crate) async fn containers_on(
    owner: MachineId,
    mut client: MachineRpcClient<Channel>,
    request: ListContainersRequest,
) -> Result<Vec<ContainerObservation>, PeerError> {
    let rows = client
        .list_containers(op::ListContainers::into_request(request).encode()?)
        .await?
        .into_inner()
        .decode_response()?
        .decode::<op::ListContainers>()?
        .containers;
    if rows.iter().any(|row| row.machine_id != owner) {
        return Err(PeerError::Inventory);
    }
    Ok(rows)
}

pub(crate) async fn volumes_on(
    owner: MachineId,
    mut client: MachineRpcClient<Channel>,
    observed: Option<[u8; 32]>,
) -> Result<Vec<DockerVolume>, PeerError> {
    let inventory = client
        .list_volumes(op::ListVolumes::into_request(ListVolumesRequest { observed }).encode()?)
        .await?
        .into_inner()
        .decode_response()?
        .decode::<op::ListVolumes>()?;
    if !inventory.failures.is_empty()
        || inventory
            .volumes
            .iter()
            .any(|volume| volume.id.machine_id != owner)
    {
        return Err(PeerError::Inventory);
    }
    Ok(inventory.volumes)
}

impl LocalMachine {
    pub(crate) async fn peer_containers(
        &self,
        service: Option<&QualifiedService>,
    ) -> Result<Vec<ContainerObservation>, Error> {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(read) = &self.inventory_for_test {
            let mut rows = read().await?;
            if let Some(service) = service {
                rows.retain(|row| row.identity() == *service);
            }
            return Ok(rows);
        }
        self.peer_inventory(|owner, client| async move {
            let mut rows = containers_on(
                owner,
                client,
                ListContainersRequest {
                    namespace: service.map(|service| service.namespace.clone()),
                    ..Default::default()
                },
            )
            .await?;
            if let Some(service) = service {
                rows.retain(|row| row.identity() == *service);
            }
            Ok(rows)
        })
        .await
    }

    pub(crate) async fn peer_volumes(&self) -> Result<Vec<DockerVolume>, Error> {
        self.peer_inventory(|owner, client| volumes_on(owner, client, None))
            .await
    }

    // Docker can omit a mirror slot or a writer that has not registered yet.
    pub(crate) async fn peer_copies(
        &self,
        name: &DockerVolumeName,
    ) -> Result<Vec<(MachineId, VolumeCopy)>, Error> {
        self.peer_inventory(|owner, mut client| async move {
            let request = InspectVolumeCopyRequest {
                name: name.clone(),
                prove: true,
            };
            let view = client
                .inspect_volume_copy(op::InspectVolumeCopy::into_request(request).encode()?)
                .await?
                .into_inner()
                .decode_response()?
                .decode::<op::InspectVolumeCopy>()?;
            let copy = proven_copy(view).map_err(|_| PeerError::Inventory)?;
            Ok(copy.into_iter().map(|copy| (owner, copy)).collect())
        })
        .await
    }

    async fn peer_inventory<T, F>(
        &self,
        read: impl Fn(MachineId, MachineRpcClient<Channel>) -> F,
    ) -> Result<Vec<T>, Error>
    where
        F: Future<Output = Result<Vec<T>, PeerError>>,
    {
        let record = self.inventory_record()?;
        let peers = record
            .assignments()
            .iter()
            .filter(|peer| peer.id != record.id());
        let read = &read;
        let record = &record;
        let asks = peers.map(|peer| async move {
            self.check_inventory_record(record)?;
            let address = SocketAddr::new(IpAddr::V6(peer.management_address().0), MACHINE_API_PORT);
            let channel = Endpoint::from_shared(format!("http://{address}"))
                .map_err(|_| Error::Unavailable("invalid peer address"))?
                .connect_lazy();
            let client = MachineRpcClient::new(channel)
                .max_decoding_message_size(MACHINE_RPC_MESSAGE_SIZE_LIMIT);
            let result = crate::progress::remote(tokio::time::timeout(
                INVENTORY_WAIT, read(peer.id, client),
            )).await;
            self.check_inventory_record(record)?;
            result.map_err(|_| Error::Unavailable("peer inventory timed out"))?
                .map_err(|error| {
                    tracing::debug!(peer = %peer.id, error = %ployz_core::error_chain::inline(&error), "could not read peer inventory");
                    Error::Unavailable("could not verify peer inventory")
                })
        });
        let answers = try_join_all(asks).await?;
        self.check_inventory_record(record)?;
        Ok(answers.into_iter().flatten().collect())
    }
}

/// `container` as the Machine `peer` at `address` observes it, asked over the mesh
/// within `bound`. The answer keeps the environment and Config content a store row
/// drops. `None` when it didn't answer.
pub(crate) async fn inspect_peer(
    peer: &MachineName,
    address: ManagementAddress,
    container: ContainerId,
    bound: Duration,
) -> Option<ContainerDetails> {
    let address = SocketAddr::new(IpAddr::V6(address.0), MACHINE_API_PORT);
    match crate::progress::remote(tokio::time::timeout(bound, inspect_on(address, container))).await
    {
        Ok(Ok(copy)) => Some(copy),
        Ok(Err(error)) => {
            tracing::debug!(error = %ployz_core::error_chain::inline(&error), "could not inspect {container} on {peer}");
            None
        }
        Err(_) => {
            tracing::debug!("timed out inspecting {container} on {peer}");
            None
        }
    }
}

/// Only a targeted inspection returns environment and Config content.
async fn inspect_on(
    address: SocketAddr,
    container_id: ContainerId,
) -> Result<ContainerDetails, PeerError> {
    let channel = Endpoint::from_shared(format!("http://{address}"))?
        .connect()
        .await?;
    let request = InspectContainerRequest { container_id };
    Ok(MachineRpcClient::new(channel)
        .max_decoding_message_size(MACHINE_RPC_MESSAGE_SIZE_LIMIT)
        .inspect_container(op::InspectContainer::into_request(request).encode()?)
        .await?
        .into_inner()
        .decode_response()?
        .decode::<op::InspectContainer>()?)
}

pub(crate) async fn baton_status(
    address: ManagementAddress,
    bound: Duration,
) -> Option<ployz_core::baton::BatonStatus> {
    let address = SocketAddr::new(IpAddr::V6(address.0), MACHINE_API_PORT);
    match crate::progress::remote(tokio::time::timeout(bound, baton_status_on(address))).await {
        Ok(Ok(status)) => Some(status),
        Ok(Err(error)) => {
            tracing::debug!(error = %ployz_core::error_chain::inline(&error), "could not read the Baton records at {address}");
            None
        }
        Err(_) => None,
    }
}

pub(crate) async fn answers(address: ManagementAddress, bound: Duration) -> bool {
    let address = SocketAddr::new(IpAddr::V6(address.0), MACHINE_API_PORT);
    match crate::progress::remote(tokio::time::timeout(bound, baton_status_on(address))).await {
        Ok(answer) => answered(&answer),
        Err(_) => false,
    }
}

fn answered<T>(answer: &Result<T, PeerError>) -> bool {
    match answer {
        Ok(_) | Err(PeerError::Codec(_) | PeerError::Inventory) => true,
        Err(PeerError::Rpc(status)) => status.code() != tonic::Code::Unavailable,
        Err(PeerError::Connect(_)) => false,
    }
}

async fn baton_status_on(address: SocketAddr) -> Result<ployz_core::baton::BatonStatus, PeerError> {
    let channel = Endpoint::from_shared(format!("http://{address}"))?
        .connect()
        .await?;
    Ok(MachineRpcClient::new(channel)
        .max_decoding_message_size(MACHINE_RPC_MESSAGE_SIZE_LIMIT)
        .baton_status(
            op::BatonStatus::into_request(ployz_core::baton::BatonStatusRequest::default())
                .encode()?,
        )
        .await?
        .into_inner()
        .decode_response()?
        .decode::<op::BatonStatus>()?)
}

/// `row`'s full spec as its owner `answer`s for it. `None` unless the answer
/// comes from the row's owner, which still reports the copy In at the gen the
/// row shows.
pub(crate) fn confirmed_row(
    row: &ContainerObservation,
    answer: ContainerObservation,
) -> Option<ResolvedServiceSpec> {
    (answer.machine_id == row.machine_id
        && answer.container_id == row.container_id
        && answer.identity() == row.identity()
        && answer.kind == row.kind
        && *answer.rotation() == CopyRotation::In
        && answer.copy_gen() == row.copy_gen())
    .then(|| answer.into_parts().resolved_spec)
}

/// What a Deploy asked of a copy. The planner resolves each copy's update order on
/// its own: a replacement whose predecessor holds a host port stops first, while a
/// new copy starts first. So copies one Deploy started can differ there alone.
pub(crate) fn deploy_input(spec: &ResolvedServiceSpec) -> RequestedServiceSpec {
    let mut requested = spec.to_requested();
    requested.update.order = None;
    requested
}

/// Whether a Deploy of `wanted` would make a new Container in place of `current`.
/// A copy that differs in placement alone is not one: a Deploy keeps it wherever
/// its Machine satisfies the new placement, and a copy the update missed serves
/// the same content as the ones it reached.
pub(crate) fn recreates(wanted: &RequestedServiceSpec, current: &ResolvedServiceSpec) -> bool {
    compare_specs(current, wanted) == SpecChange::NeedsRecreate
}

/// A newer copy supersedes `current` when a Deploy of the newer copy's spec would
/// make a new Container in its place. A Deploy that only scales up keeps the older
/// copies, so they are not superseded.
pub(crate) fn supersedes(newer: &ResolvedServiceSpec, current: &ResolvedServiceSpec) -> bool {
    recreates(&deploy_input(newer), current)
}

#[cfg(test)]
mod answer_tests {
    use super::{PeerError, answered, proven_copy};
    use ployz_core::{PoolBy, PoolRead, VolumeCopyView};

    #[test]
    fn absence_needs_a_proven_pool_and_no_restore_in_progress() {
        let empty = VolumeCopyView {
            read: Some(PoolRead::Unheld),
            pinned: Some(Vec::new()),
            copy: None,
        };
        assert_eq!(proven_copy(empty.clone()).unwrap(), None);
        assert!(proven_copy(VolumeCopyView::of(None)).is_err());
        assert!(
            proven_copy(VolumeCopyView {
                pinned: None,
                ..empty.clone()
            })
            .is_err()
        );
        let pool = |health: &str| VolumeCopyView {
            read: Some(PoolRead::Pool {
                name: "test".into(),
                health: health.into(),
                by: PoolBy::File,
            }),
            ..empty.clone()
        };
        assert_eq!(proven_copy(pool("ONLINE")).unwrap(), None);
        assert!(proven_copy(pool("FAULTED")).is_err());
    }

    #[test]
    fn a_peer_that_refuses_a_baton_read_still_answers() {
        assert!(answered::<()>(&Err(PeerError::Rpc(
            tonic::Status::internal("the store isn't open")
        ))));
        assert!(!answered::<()>(&Err(PeerError::Rpc(
            tonic::Status::unavailable("connection refused")
        ))));
        assert!(answered(&Ok(())));
    }
}
