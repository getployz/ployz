//! Machine Target checks applied by [`super::MachineApi`]: a Machine serves only itself.

use std::future::poll_fn;

use ployz_core::{MachineId, RoutingMetadataError, RoutingRequest, routing_from_metadata};
use tonic::{
    body::Body,
    codegen::{Service, http},
    metadata::MetadataMap,
    service::Routes,
};

use super::provenance::Provenance;

#[derive(Debug, thiserror::Error)]
#[error("This call names another Server. Connect to that Server directly.")]
struct OtherTarget;

/// The refusal of a call whose Machine Target is anything but `own`'s exact ID, given before
/// the call has any effect here.
pub(super) fn refuse_target(
    request: &http::Request<Body>,
    own: MachineId,
) -> Option<http::Response<Body>> {
    match routing_of(request) {
        Ok(RoutingRequest::Local) => None,
        Ok(RoutingRequest::One(target)) if target.as_str() == own.as_str() => None,
        Ok(RoutingRequest::One(_)) => Some(
            ployz_core::caused_status(tonic::Code::FailedPrecondition, &OtherTarget).into_http(),
        ),
        Err(error) => Some(invalid_routing(&error)),
    }
}

/// `request` served by this Machine's `local` routes.
pub(super) async fn serve(local: Routes, request: http::Request<Body>) -> http::Response<Body> {
    if let Some(refused) = refuse_operator(&request) {
        return refused;
    }
    let mut local = local;
    poll_fn(|context| Service::<http::Request<Body>>::poll_ready(&mut local, context))
        .await
        .unwrap();
    Service::<http::Request<Body>>::call(&mut local, request)
        .await
        .unwrap()
}

/// The routing `request`'s metadata asks for.
fn routing_of(request: &http::Request<Body>) -> Result<RoutingRequest, RoutingMetadataError> {
    routing_from_metadata(&MetadataMap::from_headers(request.headers().clone()))
}

fn invalid_routing(error: &RoutingMetadataError) -> http::Response<Body> {
    ployz_core::caused_status(tonic::Code::InvalidArgument, error).into_http()
}

/// An Operator's call to a route the coverage table says no statement admits, refused before
/// its request stream is read, so no source or recipe is taken. Only `Build` is one today,
/// and a test holds the table to that, since the refusal below is `Build`'s.
fn refuse_operator(request: &http::Request<Body>) -> Option<http::Response<Body>> {
    if Provenance::of_headers(request.headers()).scope() == ployz_core::ManagementScope::Full {
        return None;
    }
    // No route here accepts a compressed request, so tonic answers any other encoding
    // `Unimplemented` before a handler runs; that answer comes first, as it always did.
    if request
        .headers()
        .get("grpc-encoding")
        .is_some_and(|encoding| encoding.as_bytes() != b"identity")
    {
        return None;
    }
    let capability = ployz_core::capability_of(request.uri().path())?;
    if !ployz_core::authority::coverage::refuses_operator(capability) {
        return None;
    }
    let error = ployzd_core::machine::LocalMachineError::BuildRefused { capability };
    Some(super::local::build_refused(&error, capability).into_http())
}

#[cfg(test)]
#[path = "routing_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "../../../ployzd/tests/echo_service/mod.rs"]
mod echo_service;
