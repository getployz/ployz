//! Machine Target routing applied by [`super::MachineApi`] at construction.

use std::{
    collections::HashMap,
    convert::Infallible,
    future::poll_fn,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use bytes::{Bytes, BytesMut};
use http_body_util::{BodyExt, Full, StreamBody};
use ployz_core::{
    FanoutFailure, FanoutResponse, FramingError, Machine, MachineId, MachineName,
    ManagementAddress, NameMatches, clear_routing_headers, grpc_frame_length, grpc_frames,
    resolve_machine_selectors, routing_from_metadata,
};
use thiserror::Error;
use tokio::sync::mpsc;
use tokio_stream::{StreamExt, wrappers::ReceiverStream};
use tonic::{
    Status,
    body::Body,
    codegen::{Service, http},
    metadata::MetadataMap,
    service::Routes,
    transport::{Channel, Endpoint},
};
use tracing::Instrument as _;

use super::provenance::Provenance;
use ployzd_core::corrosion::{MachineView, ReplicatedStore};

#[derive(Debug, Error)]
enum BackendError {
    #[error("remote backend cache lock poisoned")]
    Poisoned,
    #[error(transparent)]
    Endpoint(#[from] tonic::transport::Error),
}

use ployz_core::MachineSelectorError as TargetResolutionError;
use ployz_core::{RoutingMetadataError, RoutingRequest};

/// What a forwarded call needs of its target: where to send it, and how to name it in a
/// fan-out envelope or a silent target's status. The full Machine record stays in the
/// shared snapshot, so a call in flight pins none of it.
#[derive(Clone, Debug, Eq, PartialEq)]
struct RouteTarget {
    id: MachineId,
    name: MachineName,
    address: ManagementAddress,
}

impl From<&Machine> for RouteTarget {
    fn from(machine: &Machine) -> Self {
        Self {
            id: machine.id,
            name: machine.name.clone(),
            address: machine.management_address(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum ProxyRoute {
    Local,
    One(RouteTarget),
    Many(Vec<RouteTarget>),
}

fn resolve_route(
    request: &RoutingRequest,
    visible: &[Machine],
) -> Result<ProxyRoute, TargetResolutionError> {
    match request {
        RoutingRequest::Local => Ok(ProxyRoute::Local),
        RoutingRequest::One(target) => match target.resolve(visible) {
            NameMatches::One(machine) => Ok(ProxyRoute::One(machine.into())),
            NameMatches::None => Err(TargetResolutionError::NotFound(vec![target.clone()])),
            matches @ NameMatches::Ambiguous { .. } => Err(TargetResolutionError::Ambiguous {
                selector: target.clone(),
                matches: matches.iter().map(|machine| machine.id).collect(),
            }),
        },
        RoutingRequest::Many(selectors) => resolve_machine_selectors(visible, selectors)
            .map(|targets| ProxyRoute::Many(targets.iter().map(RouteTarget::from).collect())),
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

/// How long a cached channel to a target may sit unused before the next lookup drops it.
/// An idle connection sends no keepalive pings, so a peer that vanished silently is found
/// only by a call; this keeps a call off a connection idle longer than the 5s ping plus
/// 10s timeout that an active call takes to notice the same.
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
    remote_backends: Arc<Mutex<HashMap<ManagementAddress, Backend>>>,
    paths: ployzd_core::network::PathBook,
}

impl MachineProxy {
    #[must_use]
    pub fn new(
        local: Routes,
        local_id: MachineId,
        remote_port: u16,
        replicated: Option<ReplicatedStore>,
    ) -> Self {
        Self {
            local,
            local_id,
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

    /// Where the router finds its targets: the daemon's shared Machines view, so a
    /// fan-out through this Machine costs no store read per target.
    #[must_use]
    pub(crate) fn with_machines(mut self, machines: MachineView) -> Self {
        self.machines = Some(machines);
        self
    }

    /// Where `routing` goes, resolved among the shared view when it names every target,
    /// else among a fresh read of the store, so a Machine that joined since the view's
    /// last read is still found.
    async fn route(&self, routing: &RoutingRequest) -> Result<ProxyRoute, Status> {
        if routing == &RoutingRequest::Local {
            return Ok(ProxyRoute::Local);
        }
        let visible = match &self.replicated {
            None => Vec::new(),
            Some(store) => {
                if let Some(viewed) = self.machines.as_ref().and_then(MachineView::current) {
                    if let RoutingRequest::One(target) = routing
                        && let Ok(id) = MachineId::parse(target.as_str())
                        && let Some(machine) = viewed.get(&id)
                    {
                        return Ok(ProxyRoute::One(machine.into()));
                    }
                    if let Ok(route) = resolve_route(routing, &viewed.observations) {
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
        resolve_route(routing, &visible).map_err(|error| route_status(&error, &visible))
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
        if let Some(refused) = refuse_fanout(&request, &routing) {
            return refused;
        }
        match resolve_route(&routing, visible) {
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
            ProxyRoute::Many(targets) => self.call_many(request, targets).await,
        }
    }

    async fn call_target(
        &self,
        mut request: http::Request<Body>,
        target: &RouteTarget,
    ) -> http::Response<Body> {
        clear_routing_headers(request.headers_mut());
        clear_router_marks(request.headers_mut());
        if target.id == self.local_id {
            return self.call_local(request).await;
        }
        let span = tracing::info_span!(
            target: ployzd_core::trace::TARGET,
            "forward",
            ployz.target = %target.name,
        );
        async {
            ployzd_core::trace::inject(request.headers_mut());
            match self.call_remote(request, target.address).await {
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
            .get(&target.id)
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

    async fn call_many(
        &self,
        request: http::Request<Body>,
        targets: Vec<RouteTarget>,
    ) -> http::Response<Body> {
        let (parts, body) = request.into_parts();
        // ponytail: fan-out requests are bounded control messages; tee the body if a
        // client-streaming fan-out command is ever added.
        let request_body = match body.collect().await {
            Ok(body) => body.to_bytes(),
            Err(error) => {
                return ployz_core::caused_status(tonic::Code::InvalidArgument, &error).into_http();
            }
        };
        let (sender, receiver) = mpsc::channel(targets.len().max(1));
        for target in targets {
            let request = request_from_parts(&parts, request_body.clone());
            let proxy = self.clone();
            let sender = sender.clone();
            tokio::spawn(
                async move {
                    let response = proxy.call_target(request, &target).await;
                    stream_target(response, target, sender).await;
                }
                .in_current_span(),
            );
        }
        drop(sender);
        grpc_response(receiver)
    }

    async fn call_local(&self, request: http::Request<Body>) -> http::Response<Body> {
        if let Some(refused) = refuse_withdrawn(&request) {
            return refused;
        }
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
        address: ManagementAddress,
    ) -> Result<http::Response<Body>, Status> {
        let mut channel = self
            .remote_backend(address)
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

    fn remote_backend(&self, address: ManagementAddress) -> Result<Channel, BackendError> {
        let mut backends = self
            .remote_backends
            .lock()
            .map_err(|_| BackendError::Poisoned)?;
        let now = Instant::now();
        backends.retain(|_, backend| now.duration_since(backend.used) < BACKEND_IDLE);
        if let Some(backend) = backends.get_mut(&address) {
            backend.used = now;
            return Ok(backend.channel.clone());
        }
        let endpoint =
            Endpoint::from_shared(format!("http://[{}]:{}", address.0, self.remote_port))?
                .connect_timeout(Duration::from_secs(10))
                // A peer that vanishes without closing the connection fails its calls
                // within 15s instead of waiting out TCP retransmission.
                .http2_keep_alive_interval(Duration::from_secs(5))
                .keep_alive_timeout(Duration::from_secs(10));
        let channel = endpoint.connect_lazy();
        backends.insert(
            address,
            Backend {
                channel: channel.clone(),
                used: now,
            },
        );
        Ok(channel)
    }

    /// Sends calls for `address` over `channel` until it sits idle past [`BACKEND_IDLE`].
    #[cfg(test)]
    fn insert_backend(&self, address: ManagementAddress, channel: Channel) {
        self.remote_backends.lock().unwrap().insert(
            address,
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

fn request_from_parts(parts: &http::request::Parts, body: Bytes) -> http::Request<Body> {
    let mut request = http::Request::new(Body::new(Full::new(body)));
    *request.method_mut() = parts.method.clone();
    *request.uri_mut() = parts.uri.clone();
    *request.version_mut() = parts.version;
    *request.headers_mut() = parts.headers.clone();
    request
}

async fn stream_target(
    response: http::Response<Body>,
    target: RouteTarget,
    sender: mpsc::Sender<Bytes>,
) {
    let (parts, body) = response.into_parts();
    if let Some(status) = Status::from_header_map(&parts.headers)
        && status.code() != tonic::Code::Ok
    {
        send_failure(&sender, &target, status).await;
        return;
    }
    let mut body = std::pin::pin!(body);
    let mut buffered = BytesMut::new();
    let mut sent_payload = false;
    while let Some(frame) = body.frame().await {
        let frame = match frame {
            Ok(frame) => frame,
            Err(error) => {
                send_failure(&sender, &target, error).await;
                return;
            }
        };
        match frame.into_data() {
            Ok(data) => {
                buffered.extend_from_slice(&data);
                loop {
                    match take_grpc_frame(&mut buffered) {
                        Ok(Some(frame)) => {
                            sent_payload = true;
                            let envelope =
                                FanoutResponse::success(&target.id, &target.name, frame.to_vec())
                                    .expect("the extracted bytes are one complete gRPC frame");
                            if sender
                                .send(Bytes::from(envelope.encode_grpc_frame()))
                                .await
                                .is_err()
                            {
                                return;
                            }
                        }
                        Ok(None) => break,
                        Err(error) => {
                            send_failure(
                                &sender,
                                &target,
                                ployz_core::caused_status(tonic::Code::Internal, &error),
                            )
                            .await;
                            return;
                        }
                    }
                }
            }
            Err(frame) => {
                if let Ok(trailers) = frame.into_trailers()
                    && let Some(status) = Status::from_header_map(&trailers)
                    && status.code() != tonic::Code::Ok
                {
                    send_failure(&sender, &target, status).await;
                    return;
                }
            }
        }
    }
    if !buffered.is_empty() {
        let error = grpc_frames(&buffered).expect_err("an incomplete buffered frame must fail");
        send_failure(
            &sender,
            &target,
            ployz_core::caused_status(tonic::Code::Internal, &error),
        )
        .await;
    } else if !sent_payload {
        let _ = sender
            .send(Bytes::from(
                FanoutResponse::omission(&target.id, &target.name).encode_grpc_frame(),
            ))
            .await;
    }
}

fn take_grpc_frame(buffered: &mut BytesMut) -> Result<Option<Bytes>, ployz_core::FramingError> {
    let length = match grpc_frame_length(buffered) {
        Ok(length) => length,
        Err(FramingError::TruncatedHeader | FramingError::TruncatedMessage { .. }) => {
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    Ok(Some(buffered.split_to(length).freeze()))
}

async fn send_failure(sender: &mpsc::Sender<Bytes>, target: &RouteTarget, status: Status) {
    let _ = sender
        .send(Bytes::from(
            FanoutResponse::failure(&target.id, &target.name, status_failure(status))
                .encode_grpc_frame(),
        ))
        .await;
}

fn status_failure(status: Status) -> FanoutFailure {
    FanoutFailure {
        code: status.code() as u32,
        message: status.message().to_owned(),
        details: status.details().to_vec(),
    }
}

fn grpc_response(receiver: mpsc::Receiver<Bytes>) -> http::Response<Body> {
    let stream = ReceiverStream::new(receiver)
        .map(|bytes| Ok::<_, Infallible>(http_body::Frame::data(bytes)));
    let mut response = http::Response::new(Body::new(StreamBody::new(stream)));
    response.headers_mut().insert(
        http::header::CONTENT_TYPE,
        http::HeaderValue::from_static("application/grpc"),
    );
    response
        .headers_mut()
        .insert("grpc-status", http::HeaderValue::from_static("0"));
    response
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
            if let Some(refused) = refuse_fanout(&request, &routing) {
                return Ok(refused);
            }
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

fn refuse_fanout(
    request: &http::Request<Body>,
    routing: &RoutingRequest,
) -> Option<http::Response<Body>> {
    if !matches!(routing, RoutingRequest::Many(_))
        || ployz_core::rpc::supports_fanout(request.uri().path())
    {
        return None;
    }
    Some(
        Status::invalid_argument("this RPC requires one selected Machine; fan-out is unsupported")
            .into_http(),
    )
}

/// A call to a withdrawn route, refused naming its capability. An older CLI shows this
/// message as it is, so it says what to do.
fn refuse_withdrawn(request: &http::Request<Body>) -> Option<http::Response<Body>> {
    let path = request.uri().path();
    let (_, capability) = ployz_core::WITHDRAWN_ROUTES
        .iter()
        .find(|(withdrawn, _)| *withdrawn == path)?;
    Some(
        Status::unimplemented(format!(
            "this Server no longer serves {capability}: upgrade your Ployz CLI"
        ))
        .into_http(),
    )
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
mod tests {
    use std::net::Ipv6Addr;

    use ployz_core::{MACHINE_API_PORT, MachineId, ManagementAddress};
    use tonic::service::Routes;

    use super::MachineProxy;

    #[tokio::test]
    async fn remote_backend_survives_disappearance_from_later_snapshots() {
        let proxy = MachineProxy::new(
            Routes::default(),
            MachineId::random(),
            MACHINE_API_PORT,
            None,
        );
        proxy
            .remote_backend(ManagementAddress(Ipv6Addr::LOCALHOST))
            .unwrap();
        assert_eq!(proxy.remote_backends.lock().unwrap().len(), 1);

        let request = tonic::codegen::http::Request::builder()
            .header("machine", MachineId::random().as_str())
            .body(tonic::body::Body::empty())
            .unwrap();
        let response = proxy.dispatch_with_snapshot(request, &[]).await;
        assert_eq!(
            tonic::Status::from_header_map(response.headers())
                .unwrap()
                .code(),
            tonic::Code::InvalidArgument
        );
        assert_eq!(proxy.remote_backends.lock().unwrap().len(), 1);
    }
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
