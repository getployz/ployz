//! What this Machine reads of its mesh peers: a peer's store versions, and a
//! peer's own answer for a Container. A peer's replicated
//! row counts only when its owner answers In at the row's gen, so the replicated
//! observation narrows what this Machine does and never authorizes it. This
//! module imports neither the Machine nor the boot pass, so both import it.

use std::{
    collections::BTreeMap,
    net::{IpAddr, SocketAddr},
    time::Duration,
};

use ployz_core::{
    CodecError, ContainerDetails, ContainerId, ContainerObservation, CopyRotation,
    InspectContainerRequest, ListMachinesRequest, ListedProjection, MACHINE_API_PORT,
    MACHINE_RPC_MESSAGE_SIZE_LIMIT, MachineName, MachineRpcClient, ManagementAddress,
    RequestedServiceSpec, ResolvedServiceSpec, SpecChange, compare_specs, op,
};
use tonic::transport::Endpoint;

#[derive(Debug, thiserror::Error)]
pub(crate) enum PeerError {
    #[error("could not reach the peer")]
    Connect(#[from] tonic::transport::Error),
    #[error("the peer refused the request")]
    Rpc(#[from] tonic::Status),
    #[error("the peer's answer did not decode")]
    Codec(#[from] CodecError),
    #[error("the peer's answer carried no store versions")]
    NoEnrollment,
}

/// A request with no iroh connection skips the Machine API's credential check.
pub(crate) async fn target_versions(
    address: SocketAddr,
) -> Result<BTreeMap<String, i64>, PeerError> {
    crate::progress::remote(versions_on(address)).await
}

async fn versions_on(address: SocketAddr) -> Result<BTreeMap<String, i64>, PeerError> {
    let channel = Endpoint::from_shared(format!("http://{address}"))?
        .connect()
        .await?;
    MachineRpcClient::new(channel)
        .list_machines(
            op::ListMachines::into_request(ListMachinesRequest::projected(
                ListedProjection::Versions,
            ))
            .encode()?,
        )
        .await?
        .into_inner()
        .decode_response()?
        .decode::<op::ListMachines>()?
        .enrollment
        .map(|enrollment| enrollment.target_versions)
        .ok_or(PeerError::NoEnrollment)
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

/// Like [`target_versions`], over the mesh with no iroh connection. The answer
/// keeps the environment and Config content.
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
        Ok(_) | Err(PeerError::Codec(_) | PeerError::NoEnrollment) => true,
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
/// comes from the row's owner and still identifies this In copy at this gen.
pub(crate) fn confirmed_row(
    row: &ContainerObservation,
    answer: ContainerObservation,
) -> Option<ResolvedServiceSpec> {
    (answer.machine_id == row.machine_id
        && answer.container_id == row.container_id
        && answer.kind == row.kind
        && answer.namespace == row.namespace
        && answer.service_name() == row.service_name()
        && answer.service_id() == row.service_id()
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
/// copies, so they are not superseded. A replicated row has no environment or
/// Config content, so `current` is compared as published against one.
pub(crate) fn supersedes(newer: &ResolvedServiceSpec, current: &ResolvedServiceSpec) -> bool {
    recreates(&deploy_input(newer), current)
}

#[cfg(test)]
mod answer_tests {
    use super::{PeerError, answered};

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
