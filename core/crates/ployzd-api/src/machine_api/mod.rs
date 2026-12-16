//! This Machine's Machine API, with Machine Target routing applied by construction.

mod ends_on_shutdown;
mod local;
pub(crate) mod mesh;
mod provenance;
mod routing;

use std::{convert::Infallible, sync::Arc, task::Context};

use ployz_core::{
    MACHINE_RPC_MESSAGE_SIZE_LIMIT, MachineId, MachineRpcServer, ManagementScope, RoutingRequest,
    Rpc, op,
};
use tonic::{
    body::Body,
    codec::CompressionEncoding,
    codegen::{Service, http},
    service::Routes,
};

use provenance::Provenance;
use tracing::Instrument as _;

use ployzd_core::{
    docker::ImageIngest,
    machine::{LocalMachine, RecordOwner},
};

pub use ends_on_shutdown::EndsOnShutdown;
pub use routing::MachineProxy;

#[cfg(test)]
pub(crate) use local::MachineService;
#[cfg(test)]
pub(crate) mod test_socket;

/// A servable Machine API. Every request it serves is routed.
#[derive(Clone)]
pub struct MachineApi {
    proxy: MachineProxy,
    machine_id: MachineId,
    service: local::MachineService,
    listener: Listener,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Listener {
    Mesh,
    Open,
}

/// Configure this Machine's Machine API before it becomes servable.
pub struct MachineApiBuilder {
    service: local::MachineService,
    machines: Option<ployzd_core::corrosion::MachineView>,
}

impl MachineApi {
    /// A builder over the record `owner` holds, with no Cluster or Docker attached until
    /// `with_local` hands it a Machine that has them.
    #[must_use]
    pub fn builder(owner: RecordOwner) -> MachineApiBuilder {
        MachineApiBuilder {
            service: local::MachineService::over(LocalMachine::new(owner)),
            machines: None,
        }
    }

    /// Machine ID every dispatch treats as this Machine.
    #[must_use]
    pub fn machine_id(&self) -> MachineId {
        self.machine_id
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn from_local(service: MachineService) -> Self {
        wrap(service)
    }

    /// The Machine this API serves through.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn local_machine(&self) -> LocalMachine {
        self.service.local()
    }
}

impl MachineApiBuilder {
    pub(crate) fn with_builds(mut self, builds: Arc<ployzd_core::build::Runner>) -> Self {
        self.service.builds = builds;
        self
    }

    #[must_use]
    pub(crate) fn with_build_grants(
        mut self,
        grants: Arc<ployzd_core::management::BuildGrants>,
    ) -> Self {
        self.service.grants = grants;
        self
    }

    /// Serve through this Machine, the one the daemon's other planes are cloned from, so
    /// the state its clones share (settled creations among it) is one.
    #[must_use]
    pub(crate) fn with_local(mut self, local: LocalMachine) -> Self {
        self.service = self.service.with_local(local);
        self
    }

    /// Where an operator's Selected Endpoint goes: the running WireGuard mesh.
    #[must_use]
    pub(crate) fn with_endpoint_chooser(
        mut self,
        chooser: ployzd_core::network::EndpointChooser,
    ) -> Self {
        self.service.endpoint_chooser = Some(chooser);
        self
    }

    /// Where list and inspect answers read this Machine's path to each peer.
    #[must_use]
    pub(crate) fn with_paths(mut self, paths: ployzd_core::network::PathBook) -> Self {
        self.service.paths = paths;
        self
    }

    #[must_use]
    pub(crate) fn with_published_routes(
        mut self,
        published: tokio::sync::watch::Receiver<ployzd_core::ingress::PublishedRoutes>,
    ) -> Self {
        self.service.published_routes = published;
        self
    }

    #[must_use]
    pub(crate) fn with_route_hints(mut self, hints: ployzd_core::ingress::RouteHints) -> Self {
        self.service.route_hints = hints;
        self
    }

    /// Route calls to other Machines, and list them, by the daemon's shared Machines view.
    #[must_use]
    pub(crate) fn with_machines(mut self, machines: ployzd_core::corrosion::MachineView) -> Self {
        self.service.machines = Some(machines.clone());
        self.machines = Some(machines);
        self
    }

    #[must_use]
    pub(crate) fn with_image_ingest(mut self, ingest: Arc<ImageIngest>) -> Self {
        self.service = self.service.with_image_ingest(ingest);
        self
    }

    /// Apply routing and return a servable Machine API.
    #[must_use]
    pub fn build(self) -> MachineApi {
        let mut api = wrap(self.service);
        if let Some(machines) = self.machines {
            api.proxy = api.proxy.with_machines(machines);
        }
        api
    }
}

fn wrap(service: local::MachineService) -> MachineApi {
    let local = service.local();
    let machine_id = local.record().id();
    let port = service.machine_api_port();
    let replicated = local.replicated().ok().cloned();
    let proxy = MachineProxy::new(routes(service.clone()), local.owner(), port, replicated)
        .with_paths(service.paths.clone());
    MachineApi {
        proxy,
        machine_id,
        service,
        listener: Listener::Mesh,
    }
}

/// This Machine's API as a Device's own management connection reaches it once the edge let
/// a call through: from `key`, at Full scope unless the call carries the Operator mark.
#[cfg(test)]
pub(crate) fn device_routes(service: MachineService, key: ployz_core::ClientKey) -> Routes {
    routes(service.with_management_client(key))
}

fn routes(service: local::MachineService) -> Routes {
    Routes::new(
        MachineRpcServer::new(service)
            .send_compressed(CompressionEncoding::Gzip)
            .max_decoding_message_size(MACHINE_RPC_MESSAGE_SIZE_LIMIT)
            .max_encoding_message_size(MACHINE_RPC_MESSAGE_SIZE_LIMIT),
    )
}

impl Service<http::Request<Body>> for MachineApi {
    type Response = http::Response<Body>;
    type Error = Infallible;
    type Future = <MachineProxy as Service<http::Request<Body>>>::Future;

    fn poll_ready(
        &mut self,
        context: &mut Context<'_>,
    ) -> std::task::Poll<Result<(), Self::Error>> {
        self.proxy.poll_ready(context)
    }

    fn call(&mut self, request: http::Request<Body>) -> Self::Future {
        let path = request.uri().path();
        if !path.starts_with(ployz_core::MACHINE_RPC_PREFIX) {
            return Box::pin(async {
                Ok(ployz_core::hinted_status(
                    tonic::Code::Unimplemented,
                    &WrongRpcService,
                    serde_json::json!({ "protocol_major": ployz_core::PROTOCOL_MAJOR }),
                )
                .into_http())
            });
        }
        if path == op::ReadRoutedCopies::PATH {
            return self.serve(request);
        }
        let span = ployzd_core::trace::rpc(request.headers(), path, self.machine_id);
        Box::pin(self.serve(request).instrument(span))
    }
}

impl MachineApi {
    #[must_use]
    pub fn on_listener(mut self, listener: Listener) -> Self {
        self.listener = listener;
        self
    }

    fn serve(
        &mut self,
        mut request: http::Request<Body>,
    ) -> <MachineProxy as Service<http::Request<Body>>>::Future {
        let Some(connection) = request
            .extensions()
            .get::<iroh::endpoint::WeakConnectionHandle>()
        else {
            return match refuse_local(&mut request, self.listener) {
                None => self.proxy.call(request),
                Some(refused) => Box::pin(async { Ok(refused) }),
            };
        };
        let remote = connection
            .upgrade()
            .and(request.extensions().get::<ployz_core::ClientKey>().copied());
        let service = self.service.clone();
        let proxy = self.proxy.clone();
        Box::pin(async move {
            let Some(remote) = remote else {
                return Ok(
                    tonic::Status::unauthenticated("management connection closed").into_http(),
                );
            };
            if let Some(refused) = refuse_remote(&service, remote, &mut request).await {
                return Ok(refused);
            }
            // Carry the authenticated key into detached/queued local work as well.
            let mut proxy = proxy.with_local(routes(service.with_management_client(remote)));
            proxy.call(request).await
        })
    }
}

/// The refusal of a call that arrived over this Server's local socket or a mesh connection,
/// or else the call marked with the scope it is served at.
fn refuse_local(
    request: &mut http::Request<Body>,
    listener: Listener,
) -> Option<http::Response<Body>> {
    let local = request
        .extensions()
        .get::<tonic::transport::server::UdsConnectInfo>()
        .is_some();
    let set_device = request.uri().path() == op::SetDevice::PATH;
    let relayed = strip_relay_mark(request, local, listener);
    let headers = request.headers_mut();
    let full =
        relayed || (local && Provenance::of_headers(headers).scope() == ManagementScope::Full);
    if local && full && set_device {
        headers.insert(
            ployz_core::LOCAL_RELAY_HEADER,
            http::HeaderValue::from_static("1"),
        );
    }
    let provenance = if full {
        Provenance::new(ManagementScope::Full, false)
    } else {
        Provenance::new(ManagementScope::Operator, false)
    };
    if !local && request.uri().path() == op::SetManagementClient::PATH {
        return Some(
            ployz_core::hinted_status(
                tonic::Code::PermissionDenied,
                &NeedsManagementConnection,
                serde_json::json!({ "capability": ployz_core::SET_MANAGEMENT_CLIENT_CAPABILITY }),
            )
            .into_http(),
        );
    }
    provenance.stamp(request.headers_mut());
    if !local
        && !relayed
        && ployz_core::scope_of(request.uri().path()) == Some(ManagementScope::Full)
    {
        let capability =
            ployz_core::capability_of(request.uri().path()).expect("catalogued Full route");
        return Some(ployz_core::hinted_status(
            tonic::Code::PermissionDenied,
            &NeedsDirectDevice,
            serde_json::json!({ "capability": capability, "next": "Connect directly to the target Server as an approved Device, or over SSH." }),
        )
        .into_http());
    }
    refuse_scope(request.uri().path(), provenance.scope())
}

fn strip_relay_mark(request: &mut http::Request<Body>, local: bool, listener: Listener) -> bool {
    let set_device = request.uri().path() == op::SetDevice::PATH;
    let headers = request.headers_mut();
    let marked = headers.remove(ployz_core::LOCAL_RELAY_HEADER).is_some();
    marked
        && !local
        && listener == Listener::Mesh
        && set_device
        && !headers.contains_key(ployz_core::CLOUD_ROUTED_HEADER)
}

/// The refusal of a call over a Management connection that `remote` authenticated, or else
/// the call marked as Cloud routed at the scope its Device slot gives it.
async fn refuse_remote(
    service: &local::MachineService,
    remote: ployz_core::ClientKey,
    request: &mut http::Request<Body>,
) -> Option<http::Response<Body>> {
    request.headers_mut().remove(ployz_core::LOCAL_RELAY_HEADER);
    let local = service.local();
    let verification = request.uri().path() == op::DescribeContract::PATH;
    // Negotiation is read-only: Cloud must save a verified candidate before
    // any operational RPC can activate it and retire the previous credential.
    if !verification && local.record().pending_label(&remote).is_some() {
        if let Err(status) = verify_activation_envelope(request).await {
            return Some(status.into_http());
        }
        if let Err(error) = local.activate_management_client(remote).await {
            return Some(ployz_core::caused_status(tonic::Code::Unavailable, &error).into_http());
        }
    }
    let record = local.record();
    let allowed = if verification {
        record.admits_management_client(&remote)
    } else {
        record.accepts_management_client(&remote)
    };
    if !allowed {
        return Some(tonic::Status::unauthenticated("management credential revoked").into_http());
    }
    let scope = record
        .management_scope(&remote)
        .unwrap_or(ManagementScope::Operator);
    if let Some(refused) = refuse_scope(request.uri().path(), scope) {
        return Some(refused);
    }
    if request.uri().path() == op::SetManagementClient::PATH {
        if let Err(error) = ployzd_core::machine::LocalMachine::require_slot_authority(
            ployzd_core::machine::Caller::Management(remote),
            &record,
        ) {
            return Some(
                ployz_core::caused_status(tonic::Code::PermissionDenied, &error).into_http(),
            );
        }
        // Forwarding drops the client key, and only a Machine's own `cloud` slot
        // governs its slots, so a slot change is never routed to another Machine.
        match routing::routing_of(request) {
            Ok(RoutingRequest::Local) => {}
            Ok(RoutingRequest::One(_)) => {
                return Some(
                    tonic::Status::invalid_argument(
                        "slots change only on the Server that holds them",
                    )
                    .into_http(),
                );
            }
            Err(error) => return Some(local::invalid_request(error).into_http()),
        }
    }
    Provenance::new(scope, true).stamp(request.headers_mut());
    None
}

async fn verify_activation_envelope(
    request: &mut http::Request<Body>,
) -> Result<(), tonic::Status> {
    use http_body_util::{BodyExt as _, Full, Limited};
    use ployz_core::{GRPC_FRAME_HEADER_LEN, OpaquePayload, RouteShape};
    use prost::Message as _;
    use tonic::Status;

    let route = ployz_core::route_at(request.uri().path())
        .ok_or_else(|| Status::unimplemented("an unknown method cannot activate a client key"))?;
    routing::routing_of(request).map_err(local::invalid_request)?;
    if route.shape == RouteShape::BidiStreaming {
        return Ok(());
    }
    let body = std::mem::replace(request.body_mut(), Body::empty());
    let bytes = Limited::new(body, MACHINE_RPC_MESSAGE_SIZE_LIMIT + GRPC_FRAME_HEADER_LEN)
        .collect()
        .await
        .map_err(Status::from_error)?
        .to_bytes();
    let length = ployz_core::grpc_frame_length(&bytes).map_err(local::invalid_request)?;
    if length != bytes.len() || bytes.first() != Some(&0) {
        return Err(Status::invalid_argument(
            "expected one uncompressed request",
        ));
    }
    let payload = OpaquePayload::decode(bytes.slice(GRPC_FRAME_HEADER_LEN..))
        .map_err(local::invalid_request)?;
    if payload.checked_command().map_err(local::invalid_request)? != route.command {
        return Err(Status::invalid_argument(
            "command does not match the RPC method",
        ));
    }
    *request.body_mut() = Body::new(Full::new(bytes));
    Ok(())
}

const FULL_ACCESS_NEXT: &str = "run `ployz login` on your computer";

#[derive(Debug, thiserror::Error)]
#[error(
    "This Server runs Ployz {version}. Use a CLI from the same release line.",
    version = env!("CARGO_PKG_VERSION")
)]
struct WrongRpcService;

#[derive(Debug, thiserror::Error)]
#[error("{capability} needs Full access: {FULL_ACCESS_NEXT}")]
struct NeedsFullAccess {
    capability: &'static str,
}

#[derive(Debug, thiserror::Error)]
#[error("Management slots require a local or authenticated management connection")]
struct NeedsManagementConnection;

#[derive(Debug, thiserror::Error)]
#[error(
    "This Server takes this call only from an approved Device connected to it directly, or over SSH."
)]
struct NeedsDirectDevice;

/// A call `scope` may not make, refused naming its capability.
fn refuse_scope(path: &str, scope: ManagementScope) -> Option<http::Response<Body>> {
    if ployz_core::scope_of(path).is_none_or(|needed| scope >= needed) {
        return None;
    }
    let capability = ployz_core::capability_of(path)?;
    Some(
        ployz_core::hinted_status(
            tonic::Code::PermissionDenied,
            &NeedsFullAccess { capability },
            serde_json::json!({ "capability": capability, "next": "ployz login" }),
        )
        .into_http(),
    )
}

#[cfg(test)]
#[path = "relay_tests.rs"]
mod relay_tests;
