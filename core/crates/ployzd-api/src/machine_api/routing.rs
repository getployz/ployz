//! Machine Target routing applied by [`super::MachineApi`] at construction.

use std::{
    collections::HashMap,
    convert::Infallible,
    future::poll_fn,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use http_body_util::BodyExt;
use ployz_core::{
    Machine, MachineId, MachineName, NameMatches, authority::Member, clear_routing_headers,
    management_address, routing_from_metadata,
};
use thiserror::Error;
use tonic::{
    Status,
    body::Body,
    codegen::{Service, http},
    metadata::MetadataMap,
    service::Routes,
    transport::Channel,
};
use tracing::Instrument as _;

use super::{mesh, provenance::Provenance};
use ployzd_core::{
    corrosion::{MachineView, ReplicatedStore},
    machine::{LocalMachineError, RecordOwner},
};

#[derive(Debug, Error)]
enum BackendError {
    #[error("remote backend cache lock poisoned")]
    Poisoned,
    #[error(transparent)]
    Endpoint(#[from] tonic::transport::Error),
}

use ployz_core::MachineSelectorError as TargetResolutionError;
use ployz_core::{RoutingMetadataError, RoutingRequest};

#[derive(Clone, Debug, Eq, PartialEq)]
struct RouteTarget {
    peer: Member,
    name: MachineName,
}

impl From<&Machine> for RouteTarget {
    fn from(machine: &Machine) -> Self {
        Self {
            peer: Member::from(machine),
            name: machine.name.clone(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum ProxyRoute {
    Local,
    One(RouteTarget),
}

fn resolve_route<'a>(
    request: &RoutingRequest,
    visible: &'a [Machine],
    disputed: impl IntoIterator<Item = &'a Machine>,
) -> Result<ProxyRoute, TargetResolutionError> {
    match request {
        RoutingRequest::Local => Ok(ProxyRoute::Local),
        RoutingRequest::One(target) => match target.resolve(visible.iter().chain(disputed)) {
            NameMatches::One(machine) if visible.iter().any(|row| row.id == machine.id) => {
                Ok(ProxyRoute::One(machine.into()))
            }
            NameMatches::One(_) | NameMatches::None => {
                Err(TargetResolutionError::NotFound(vec![target.clone()]))
            }
            matches @ NameMatches::Ambiguous { .. } => Err(TargetResolutionError::Ambiguous {
                selector: target.clone(),
                matches: matches.iter().map(|machine| machine.id).collect(),
            }),
        },
    }
}

fn route_status(error: &TargetResolutionError, visible: &[Machine]) -> Status {
    if let TargetResolutionError::NotFound(targets) = error
        && !visible.is_empty()
    {
        return ployz_core::hinted_status(
            tonic::Code::NotFound,
            error,
            serde_json::json!({
                "inspect": ["ployz server ls"],
                "reason": ployz_core::NO_SUCH_SERVER_REASON,
                "targets": targets.iter().map(|target| target.as_str()).collect::<Vec<_>>(),
            }),
        );
    }
    ployz_core::caused_status(tonic::Code::InvalidArgument, error)
}

/// How long a cached channel may sit unused before the next lookup drops it. An idle
/// connection sends no pings, so this is the 15s within which a ping would have found a
/// vanished peer.
const BACKEND_IDLE: Duration = Duration::from_secs(15);

struct Backend {
    channel: Channel,
    used: Instant,
}

#[derive(Clone)]
pub struct MachineProxy {
    local: Routes,
    local_id: MachineId,
    remote_port: u16,
    replicated: Option<ReplicatedStore>,
    machines: Option<MachineView>,
    owner: RecordOwner,
    remote_backends: Arc<Mutex<HashMap<Member, Backend>>>,
    paths: ployzd_core::network::PathBook,
}

impl MachineProxy {
    #[must_use]
    pub fn new(
        local: Routes,
        owner: &RecordOwner,
        remote_port: u16,
        replicated: Option<ReplicatedStore>,
    ) -> Self {
        Self {
            local,
            local_id: owner.record().id(),
            owner: owner.clone(),
            remote_port,
            replicated,
            machines: None,
            remote_backends: Arc::new(Mutex::new(HashMap::new())),
            paths: ployzd_core::network::PathBook::default(),
        }
    }

    /// Where the router reads this Machine's path to each target, to say why one is silent.
    #[must_use]
    pub(crate) fn with_paths(mut self, paths: ployzd_core::network::PathBook) -> Self {
        self.paths = paths;
        self
    }

    #[must_use]
    pub(crate) fn with_machines(mut self, machines: MachineView) -> Self {
        self.machines = Some(machines);
        self
    }

    async fn route(&self, routing: &RoutingRequest) -> Result<ProxyRoute, Status> {
        let RoutingRequest::One(target) = routing else {
            return Ok(ProxyRoute::Local);
        };
        let visible = match &self.replicated {
            None => Vec::new(),
            Some(store) => {
                if let Some(viewed) = self.machines.as_ref().and_then(MachineView::current) {
                    if let Ok(id) = MachineId::parse(target.as_str())
                        && let Some(machine) = viewed.get(&id)
                    {
                        return Ok(ProxyRoute::One(machine.into()));
                    }
                    if let Ok(route) = resolve_route(
                        routing,
                        &viewed.observations,
                        self.owner.record().conflicts(),
                    ) {
                        return Ok(route);
                    }
                }
                store
                    .machines()
                    .await
                    .map_err(|error| ployz_core::caused_status(tonic::Code::Unavailable, &error))?
                    .observations
            }
        };
        resolve_route(routing, &visible, self.owner.record().conflicts())
            .map_err(|error| route_status(&error, &visible))
    }

    pub(super) fn with_local(mut self, local: Routes) -> Self {
        self.local = local;
        self
    }

    /// Routes `request` as [`Service::call`] does, among `visible` instead of the
    /// replicated store's Machines.
    #[cfg(test)]
    async fn dispatch_with_snapshot(
        &self,
        request: http::Request<Body>,
        visible: &[Machine],
    ) -> http::Response<Body> {
        let routing = match routing_of(&request) {
            Ok(routing) => routing,
            Err(error) => return invalid_routing(&error),
        };
        match resolve_route(&routing, visible, self.owner.record().conflicts()) {
            Ok(route) => self.dispatch(request, route).await,
            Err(error) => route_status(&error, visible).into_http(),
        }
    }

    async fn dispatch(
        &self,
        request: http::Request<Body>,
        route: ProxyRoute,
    ) -> http::Response<Body> {
        match route {
            ProxyRoute::Local => self.call_local(request).await,
            ProxyRoute::One(target) => self.call_target(request, &target).await,
        }
    }

    async fn call_target(
        &self,
        mut request: http::Request<Body>,
        target: &RouteTarget,
    ) -> http::Response<Body> {
        clear_routing_headers(request.headers_mut());
        clear_router_marks(request.headers_mut());
        if target.peer.id == self.local_id {
            return self.call_local(request).await;
        }
        let record = self.owner.record();
        if !mesh::admitted(&target.peer, &record) {
            let member = &target.peer;
            let (code, error) = if record.removes_member(member.id, Some(member.public_key)) {
                (
                    tonic::Code::PermissionDenied,
                    LocalMachineError::MemberRemoved(member.id),
                )
            } else {
                (
                    tonic::Code::Unavailable,
                    LocalMachineError::DirectoryUnavailable,
                )
            };
            return ployz_core::hinted_status(
                code,
                &error,
                serde_json::json!({ "capability": ployz_core::capability_of(request.uri().path()) }),
            ).into_http();
        }
        let span = tracing::info_span!(
            target: ployzd_core::trace::TARGET,
            "forward",
            ployz.target = %target.name,
        );
        async {
            ployzd_core::trace::inject(request.headers_mut());
            match self.call_remote(request, target.peer.clone()).await {
                Ok(response) => without_router_marks(response),
                Err(status) => self.explained(status, target).into_http(),
            }
        }
        .instrument(span)
        .await
    }

    /// A silent target's status, naming a path this Machine's probes found dropping
    /// large packets: a reply larger than the path carries never arrives. A failed dial
    /// sends only small packets, and a backend error never reached the path, so both keep
    /// their own cause.
    fn explained(&self, status: Status, target: &RouteTarget) -> Status {
        let metadata = status.metadata();
        let unanswered = metadata.contains_key(ployz_core::TARGET_UNANSWERED_KEY)
            && !metadata.contains_key(ployz_core::TARGET_UNREACHED_KEY);
        let dropped = self
            .paths
            .get(&target.peer.id)
            .is_some_and(|path| path.large_packets == ployz_core::LargePackets::Dropped);
        if !unanswered || !dropped {
            return status;
        }
        ployz_core::large_packets_dropped_status(
            status,
            format!(
                "large packets to {} are dropped on the mesh path from the Server that routed this call",
                target.name
            ),
        )
    }

    async fn call_local(&self, request: http::Request<Body>) -> http::Response<Body> {
        if let Some(refused) = refuse_operator(&request) {
            return refused;
        }
        let mut local = self.local.clone();
        poll_fn(|context| Service::<http::Request<Body>>::poll_ready(&mut local, context))
            .await
            .unwrap();
        Service::<http::Request<Body>>::call(&mut local, request)
            .await
            .unwrap()
    }

    async fn call_remote(
        &self,
        request: http::Request<Body>,
        peer: Member,
    ) -> Result<http::Response<Body>, Status> {
        let mut channel = self
            .remote_backend(peer)
            .map_err(|error| ployz_core::caused_status(tonic::Code::Internal, &error))?;
        poll_fn(|context| channel.poll_ready(context))
            .await
            .map_err(|error| ployz_core::target_unreached_status(&error))?;
        channel.call(request).await.map_err(|error| {
            if dial_failed(&error) {
                ployz_core::target_unreached_status(&error)
            } else {
                ployz_core::target_unanswered_status(&error)
            }
        })
    }

    fn remote_backend(&self, peer: Member) -> Result<Channel, BackendError> {
        let mut backends = self
            .remote_backends
            .lock()
            .map_err(|_| BackendError::Poisoned)?;
        let now = Instant::now();
        backends.retain(|_, backend| now.duration_since(backend.used) < BACKEND_IDLE);
        if let Some(backend) = backends.get_mut(&peer) {
            backend.used = now;
            return Ok(backend.channel.clone());
        }
        let address =
            std::net::SocketAddr::from((management_address(peer.public_key).0, self.remote_port));
        let channel = mesh::channel(peer.clone(), address, self.owner.watch())?;
        backends.insert(
            peer,
            Backend {
                channel: channel.clone(),
                used: now,
            },
        );
        Ok(channel)
    }

    #[cfg(test)]
    fn fixture(
        local: Routes,
        local_id: MachineId,
        port: u16,
        replicated: Option<ReplicatedStore>,
        peers: &[&Machine],
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut store = ployzd_core::machine::test_support::founder(dir.path(), "entry");
        store
            .trust_members(peers.iter().copied().map(Member::from).collect())
            .unwrap();
        let owner = RecordOwner::spawn(store).unwrap();
        let replicated = replicated.map(|store| store.with_owner(&owner));
        Self {
            local_id,
            ..Self::new(local, &owner, port, replicated)
        }
    }

    #[cfg(test)]
    fn insert_backend(&self, peer: Member, channel: Channel) {
        self.remote_backends.lock().unwrap().insert(
            peer,
            Backend {
                channel,
                used: Instant::now(),
            },
        );
    }
}

/// Only this router may say a forwarded call went unanswered or never reached its target,
/// so the marks are stripped from whatever the target sends back.
fn without_router_marks(response: http::Response<Body>) -> http::Response<Body> {
    let (mut parts, body) = response.into_parts();
    clear_router_marks(&mut parts.headers);
    let body = body.map_frame(|frame| match frame.into_trailers() {
        Ok(mut trailers) => {
            clear_router_marks(&mut trailers);
            http_body::Frame::trailers(trailers)
        }
        Err(frame) => frame,
    });
    http::Response::from_parts(parts, Body::new(body))
}

fn clear_router_marks(headers: &mut http::HeaderMap) {
    headers.remove(ployz_core::TARGET_UNANSWERED_KEY);
    headers.remove(ployz_core::TARGET_UNREACHED_KEY);
}

/// Tonic wraps only its connector's failures in [`tonic::ConnectError`]: the connection to
/// the target never opened, so no byte of the call left this Machine.
fn dial_failed(error: &(dyn std::error::Error + 'static)) -> bool {
    std::iter::successors(Some(error), |error| error.source())
        .any(|error| error.is::<tonic::ConnectError>())
}

impl Service<http::Request<Body>> for MachineProxy {
    type Response = http::Response<Body>;
    type Error = Infallible;
    type Future = std::pin::Pin<
        Box<dyn Future<Output = Result<Self::Response, Self::Error>> + Send + 'static>,
    >;

    fn poll_ready(
        &mut self,
        _context: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Result<(), Self::Error>> {
        std::task::Poll::Ready(Ok(()))
    }

    fn call(&mut self, request: http::Request<Body>) -> Self::Future {
        let proxy = self.clone();
        Box::pin(async move {
            let routing = match routing_of(&request) {
                Ok(routing) => routing,
                Err(error) => return Ok(invalid_routing(&error)),
            };
            match proxy.route(&routing).await {
                Ok(route) => Ok(proxy.dispatch(request, route).await),
                Err(status) => Ok(status.into_http()),
            }
        })
    }
}

/// The routing `request`'s metadata asks for.
pub(super) fn routing_of(
    request: &http::Request<Body>,
) -> Result<RoutingRequest, RoutingMetadataError> {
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
mod proxy_tests;

#[cfg(test)]
#[path = "routing_cluster_tests.rs"]
mod cluster_tests;

#[cfg(test)]
#[path = "../../../ployzd/tests/echo_service/mod.rs"]
mod echo_service;
