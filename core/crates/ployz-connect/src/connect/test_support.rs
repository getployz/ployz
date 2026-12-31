//! In-memory RPC transport for tests that advance Tokio time.

use std::{
    convert::Infallible,
    future::Future,
    sync::{Arc, Mutex},
};

use futures_util::{Stream, StreamExt};
use ployz_core::OpaquePayload;
use tonic::{
    Request, Response, Status,
    codec::ProstCodec,
    transport::{Channel, Server},
};

use super::{BoxProxyStream, Client, ConnectError, Connector};
use crate::context::{Connection, ConnectionSource};

struct Connected(Channel);

#[tonic::async_trait]
impl Connector for Connected {
    async fn connect(&self, _: &Connection) -> Result<Channel, ConnectError> {
        Ok(self.0.clone())
    }
    async fn dial_proxy(
        &self,
        _: &Connection,
        _: &str,
        _: &str,
    ) -> Result<BoxProxyStream, ConnectError> {
        unreachable!("this RPC fixture does not open a proxy")
    }
}

/// A connector whose every dial opens `channel`.
#[must_use]
pub fn connector(channel: Channel) -> Arc<dyn Connector> {
    Arc::new(Connected(channel))
}

pub async fn rpc_client<F, Fut>(
    rpc: F,
) -> (
    Client,
    tokio::task::JoinHandle<Result<(), tonic::transport::Error>>,
)
where
    F: Fn(Request<OpaquePayload>) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = Result<Response<OpaquePayload>, Status>> + Send + 'static,
{
    connected_client(unary_service(rpc), false).await
}

/// [`rpc_client`] whose entry is reached by `connection`, as a client that dialled it.
pub async fn rpc_client_over<F, Fut>(
    connection: Connection,
    rpc: F,
) -> (
    Client,
    tokio::task::JoinHandle<Result<(), tonic::transport::Error>>,
)
where
    F: Fn(Request<OpaquePayload>) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = Result<Response<OpaquePayload>, Status>> + Send + 'static,
{
    let (channel, server) = memory_channel(unary_service(rpc), false).await;
    let client = Client::new(
        channel.clone(),
        connection,
        ConnectionSource::Direct,
        Arc::new(Connected(channel)),
    );
    (client, server)
}

/// A channel to [`rpc_client`]'s daemon that takes one call at a time and connects only
/// once `connect` is notified. A call sent first holds its one place, so the next call
/// waits to be ready until then.
pub fn waiting_channel<F, Fut>(rpc: F, connect: Arc<tokio::sync::Notify>) -> Channel
where
    F: Fn(Request<OpaquePayload>) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = Result<Response<OpaquePayload>, Status>> + Send + 'static,
{
    let (client_io, _server) = serve_memory(unary_service(rpc), false);
    let client_io = Arc::new(Mutex::new(Some(client_io)));
    tonic::transport::Endpoint::from_static("http://memory.invalid")
        .buffer_size(1)
        .connect_with_connector_lazy(tower::service_fn(move |_| {
            let client_io = client_io.lock().unwrap().take().unwrap();
            let connect = connect.clone();
            async move {
                connect.notified().await;
                Ok::<_, std::io::Error>(hyper_util::rt::TokioIo::new(client_io))
            }
        }))
}

fn unary_service<F, Fut>(
    rpc: F,
) -> impl tower::Service<
    http::Request<tonic::body::Body>,
    Response = http::Response<tonic::body::Body>,
    Error = Infallible,
    Future: Send,
> + Clone
+ Send
+ 'static
where
    F: Fn(Request<OpaquePayload>) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = Result<Response<OpaquePayload>, Status>> + Send + 'static,
{
    let rpc = tower::service_fn(rpc);
    tower::service_fn(move |request: http::Request<tonic::body::Body>| {
        let rpc = rpc.clone();
        async move {
            Ok::<_, Infallible>(
                tonic::server::Grpc::new(ProstCodec::default())
                    .unary(rpc, request)
                    .await,
            )
        }
    })
}

pub async fn rpc_stream_client<F, Fut, S>(
    rpc: F,
) -> (
    Client,
    tokio::task::JoinHandle<Result<(), tonic::transport::Error>>,
)
where
    F: Fn(Request<OpaquePayload>) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = Result<Response<S>, Status>> + Send + 'static,
    S: Stream<Item = Result<OpaquePayload, Status>> + Send + 'static,
{
    let rpc = tower::service_fn(rpc);
    let service = tower::service_fn(move |request: http::Request<tonic::body::Body>| {
        let rpc = rpc.clone();
        async move {
            Ok::<_, Infallible>(
                tonic::server::Grpc::new(ProstCodec::default())
                    .server_streaming(rpc, request)
                    .await,
            )
        }
    });
    connected_client(service, false).await
}

pub async fn rpc_bidi_client<F, Fut, S>(
    rpc: F,
) -> (
    Client,
    tokio::task::JoinHandle<Result<(), tonic::transport::Error>>,
)
where
    F: Fn(Request<tonic::Streaming<OpaquePayload>>) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = Result<Response<S>, Status>> + Send + 'static,
    S: Stream<Item = Result<OpaquePayload, Status>> + Send + 'static,
{
    let rpc = tower::service_fn(rpc);
    let service = tower::service_fn(move |request: http::Request<tonic::body::Body>| {
        let rpc = rpc.clone();
        async move {
            Ok::<_, Infallible>(
                tonic::server::Grpc::new(ProstCodec::default())
                    .streaming(rpc, request)
                    .await,
            )
        }
    });
    connected_client(service, false).await
}

/// The log routes, served as streams.
pub const LOG_ROUTES: &[&str] = &[ployz_core::op::TailLogs::PATH];

/// One fake Machine answering the calls on `streams` with `stream`, and every
/// other call with `unary`. Aborting the returned task drops its connection.
pub async fn rpc_routes<U, UFut, F, Fut, S>(
    unary: U,
    streams: &'static [&'static str],
    stream: F,
) -> (
    Client,
    tokio::task::JoinHandle<Result<(), tonic::transport::Error>>,
)
where
    U: Fn(Request<OpaquePayload>) -> UFut + Clone + Send + Sync + 'static,
    UFut: Future<Output = Result<Response<OpaquePayload>, Status>> + Send + 'static,
    F: Fn(Request<tonic::Streaming<OpaquePayload>>) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = Result<Response<S>, Status>> + Send + 'static,
    S: Stream<Item = Result<OpaquePayload, Status>> + Send + 'static,
{
    let unary = tower::service_fn(unary);
    let stream = tower::service_fn(stream);
    let service = tower::service_fn(move |request: http::Request<tonic::body::Body>| {
        let unary = unary.clone();
        let stream = stream.clone();
        async move {
            let mut grpc = tonic::server::Grpc::new(ProstCodec::default());
            // A server stream is a bidi stream whose client sends one message.
            Ok::<_, Infallible>(if streams.contains(&request.uri().path()) {
                grpc.streaming(stream, request).await
            } else {
                grpc.unary(unary, request).await
            })
        }
    });
    connected_client(service, true).await
}

/// In-memory daemons a fleet client dials, each on its own channel by the Machine ID its
/// connection names. A connection that names no Machine is the entry's.
struct Fleet {
    entry: Channel,
    channels: std::collections::BTreeMap<ployz_core::MachineId, Channel>,
}

#[tonic::async_trait]
impl Connector for Fleet {
    async fn connect(&self, connection: &Connection) -> Result<Channel, ConnectError> {
        let Some(machine) = connection.machine_id() else {
            return Ok(self.entry.clone());
        };
        self.channels.get(machine).cloned().ok_or_else(|| {
            ConnectError::Io(std::io::Error::new(
                std::io::ErrorKind::ConnectionRefused,
                format!("{machine} refused the connection"),
            ))
        })
    }

    async fn dial_proxy(
        &self,
        _: &Connection,
        _: &str,
        _: &str,
    ) -> Result<BoxProxyStream, ConnectError> {
        unreachable!("this fleet opens no proxy")
    }
}

fn contract(machine_id: ployz_core::MachineId) -> ployz_core::RpcResponse {
    let builds = ployz_core::CapabilityName::parse(ployz_core::BUILD_SOURCE_HELD_RULE_CAPABILITY);
    ployz_core::RpcResponse::from(ployz_core::ContractDescription {
        attest: None,
        machine_id,
        protocol_major: ployz_core::PROTOCOL_MAJOR,
        daemon_version: "fixture".into(),
        capabilities: [builds.unwrap()].into(),
        sealing: None,
    })
}

/// A client entering at `machines[0]` over `entry` and holding a route to each other
/// Machine, every one an in-memory daemon on its own connection. Each confirms as its own
/// ID and answers every other call with `unary`, told which Machine it is; nothing
/// carries a call for another. Unary calls only: see [`fleet_routes`].
pub async fn fleet_client<U, UFut>(
    entry: Connection,
    machines: &[ployz_core::MachineId],
    unary: U,
) -> Client
where
    U: Fn(ployz_core::MachineId, Request<OpaquePayload>) -> UFut + Clone + Send + Sync + 'static,
    UFut: Future<Output = Result<Response<OpaquePayload>, Status>> + Send + 'static,
{
    fleet_routes(
        entry,
        machines,
        &[],
        unary,
        &[],
        |_, _: Request<tonic::Streaming<OpaquePayload>>| async {
            Err::<Response<futures_util::stream::Empty<Result<OpaquePayload, Status>>>, _>(
                Status::unimplemented("this fleet serves no stream"),
            )
        },
    )
    .await
}

/// [`fleet_client`] whose daemons answer the calls on `streams` with `stream`, and which
/// also holds a route to each of `undialable`, whose dial is refused.
/// A Machine confirms itself once; asked again, it answers only if `unary` does, so one whose
/// `unary` never returns goes quiet.
pub async fn fleet_routes<U, UFut, F, Fut, S>(
    entry: Connection,
    machines: &[ployz_core::MachineId],
    undialable: &[ployz_core::MachineId],
    unary: U,
    streams: &'static [&'static str],
    stream: F,
) -> Client
where
    U: Fn(ployz_core::MachineId, Request<OpaquePayload>) -> UFut + Clone + Send + Sync + 'static,
    UFut: Future<Output = Result<Response<OpaquePayload>, Status>> + Send + 'static,
    F: Fn(ployz_core::MachineId, Request<tonic::Streaming<OpaquePayload>>) -> Fut
        + Clone
        + Send
        + Sync
        + 'static,
    Fut: Future<Output = Result<Response<S>, Status>> + Send + 'static,
    S: Stream<Item = Result<OpaquePayload, Status>> + Send + 'static,
{
    let mut channels = std::collections::BTreeMap::new();
    for &machine in machines {
        let unary = unary.clone();
        let confirmed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let unary = tower::service_fn(move |request: Request<OpaquePayload>| {
            let unary = unary.clone();
            let confirmed = Arc::clone(&confirmed);
            async move {
                if let ployz_core::RpcRequestBody::DescribeContract(_) =
                    request.get_ref().decode_request().unwrap().body
                {
                    if confirmed.swap(true, std::sync::atomic::Ordering::Relaxed) {
                        let _ = unary(machine, request).await;
                    }
                    return Ok(Response::new(contract(machine).encode().unwrap()));
                }
                unary(machine, request).await
            }
        });
        let stream = stream.clone();
        let stream = tower::service_fn(move |request| stream(machine, request));
        let service = tower::service_fn(move |request: http::Request<tonic::body::Body>| {
            let (unary, stream) = (unary.clone(), stream.clone());
            async move {
                let mut grpc = tonic::server::Grpc::new(ProstCodec::default());
                Ok::<_, Infallible>(if streams.contains(&request.uri().path()) {
                    grpc.streaming(stream, request).await
                } else {
                    grpc.unary(unary, request).await
                })
            }
        });
        channels.insert(machine, memory_channel(service, false).await.0);
    }
    let (&entry_id, peers) = machines.split_first().expect("a fleet needs an entry");
    let routes = peers
        .iter()
        .chain(undialable)
        .map(|machine| {
            Connection::tcp(std::net::SocketAddr::from(([127, 0, 0, 1], 1)))
                .with_machine_id(*machine)
        })
        .collect();
    let fleet = Fleet {
        entry: channels
            .get(&entry_id)
            .expect("a channel for the entry")
            .clone(),
        channels,
    };
    let mut client = Client::new(
        fleet.entry.clone(),
        entry,
        ConnectionSource::Direct,
        Arc::new(fleet),
    )
    .with_routes(crate::cluster::Routes::chosen(routes, false));
    client.enter_at(entry_id);
    client
}

/// A channel to an in-memory daemon that answers only its own confirmation.
pub async fn confirming_channel() -> Channel {
    use ployz_core::{RpcRequestBody, RpcResponse};
    let rpc = tower::service_fn(|request: Request<OpaquePayload>| async move {
        let RpcRequestBody::DescribeContract(_) =
            request.into_inner().decode_request().unwrap().body
        else {
            panic!("connect asks only for confirmation")
        };
        let response = RpcResponse::from(ployz_core::ContractDescription {
            attest: None,
            machine_id: ployz_core::MachineId::random(),
            protocol_major: ployz_core::PROTOCOL_MAJOR,
            daemon_version: "fixture".into(),
            capabilities: Default::default(),
            sealing: None,
        });
        Ok::<_, Status>(Response::new(response.encode().unwrap()))
    });
    let service = tower::service_fn(
        move |request: http::Request<tonic::body::Body>| async move {
            Ok::<_, Infallible>(
                tonic::server::Grpc::new(ProstCodec::default())
                    .unary(rpc, request)
                    .await,
            )
        },
    );
    memory_channel(service, false).await.0
}

/// A channel to an in-memory daemon that confirms as Machine `id` and answers every other
/// call with `rpc`.
pub async fn machine_channel<F, Fut>(id: ployz_core::MachineId, rpc: F) -> Channel
where
    F: Fn(Request<OpaquePayload>) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = Result<Response<OpaquePayload>, Status>> + Send + 'static,
{
    let described = move |request: Request<OpaquePayload>| {
        let rpc = rpc.clone();
        async move {
            if let ployz_core::RpcRequestBody::DescribeContract(_) =
                request.get_ref().decode_request().unwrap().body
            {
                return Ok(Response::new(contract(id).encode().unwrap()));
            }
            rpc(request).await
        }
    };
    memory_channel(unary_service(described), false).await.0
}

/// How a scripted daemon tells a dial its Sealing.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Answers {
    /// Only through Inspect, as a daemon older than the confirmation's Sealing.
    Inspect,
    /// It confirms but never answers Inspect.
    Nothing,
    /// In its confirmation; it panics on Inspect.
    Confirmation,
}

/// A channel to Machine `id` that confirms, holding `sealing`, and tells it as `answers` says;
/// its Machine record names `daemon_version` when given.
pub async fn sealed_channel(
    id: ployz_core::MachineId,
    sealing: Option<ployz_core::Sealing>,
    daemon_version: Option<&'static str>,
    answers: Answers,
) -> Channel {
    use ployz_core::{RpcRequestBody, RpcResponse};
    let rpc = tower::service_fn(move |request: Request<OpaquePayload>| async move {
        let body = request.into_inner().decode_request().unwrap().body;
        let response = if let RpcRequestBody::DescribeContract(_) = body {
            RpcResponse::from(ployz_core::ContractDescription {
                attest: None,
                machine_id: id,
                protocol_major: ployz_core::PROTOCOL_MAJOR,
                daemon_version: "fixture".into(),
                capabilities: Default::default(),
                sealing: (answers == Answers::Confirmation)
                    .then_some(sealing)
                    .flatten(),
            })
        } else if let RpcRequestBody::Inspect(_) = body {
            match answers {
                Answers::Inspect => {}
                Answers::Nothing => std::future::pending::<()>().await,
                Answers::Confirmation => {
                    panic!("a confirmation carrying the Sealing needs no Inspect")
                }
            }
            RpcResponse::from(ployz_core::MachineDetails {
                devices: Vec::new(),
                removed_keys: Vec::new(),
                removed_grants: Vec::new(),
                id,
                phase: ployz_core::LocalMachinePhase::Participating,
                machine: daemon_version.map(|version| ployz_core::Machine {
                    id,
                    runtime: ployz_core::MachineRuntime {
                        daemon_version: version.into(),
                        ..Default::default()
                    },
                    ..test_machine('a', "machine-1")
                }),
                public_key: ployz_core::WireGuardPublicKey([0; 32]),
                advertised_endpoints: Vec::new(),
                rtts: Vec::new(),
                passkeys: Vec::new(),
                management_clients: Vec::new(),
                founding: Default::default(),
                telemetry: None,
                storage: None,
                upgrade: None,
                sealing,
                recovery_holders: None,
                token: None,
                grants: Vec::new(),
            })
        } else {
            panic!("a Cluster check asks only for confirmation and Inspect")
        };
        Ok::<_, Status>(Response::new(response.encode().unwrap()))
    });
    let service = tower::service_fn(
        move |request: http::Request<tonic::body::Body>| async move {
            Ok::<_, Infallible>(
                tonic::server::Grpc::new(ProstCodec::default())
                    .unary(rpc, request)
                    .await,
            )
        },
    );
    memory_channel(service, false).await.0
}

async fn memory_channel<S>(
    service: S,
    severable: bool,
) -> (
    Channel,
    tokio::task::JoinHandle<Result<(), tonic::transport::Error>>,
)
where
    S: tower::Service<
            http::Request<tonic::body::Body>,
            Response = http::Response<tonic::body::Body>,
            Error = Infallible,
        > + Clone
        + Send
        + 'static,
    S::Future: Send,
{
    let (client_io, server) = serve_memory(service, severable);
    let client_io = Arc::new(Mutex::new(Some(client_io)));
    let channel = Channel::from_static("http://memory.invalid")
        .connect_with_connector(tower::service_fn(move |_| {
            std::future::ready(Ok::<_, std::io::Error>(hyper_util::rt::TokioIo::new(
                client_io.lock().unwrap().take().unwrap(),
            )))
        }))
        .await
        .unwrap();
    (channel, server)
}

/// Serve `service` on one in-memory connection, returning the client's end.
fn serve_memory<S>(
    service: S,
    severable: bool,
) -> (
    tokio::io::DuplexStream,
    tokio::task::JoinHandle<Result<(), tonic::transport::Error>>,
)
where
    S: tower::Service<
            http::Request<tonic::body::Body>,
            Response = http::Response<tonic::body::Body>,
            Error = Infallible,
        > + Clone
        + Send
        + 'static,
    S::Future: Send,
{
    // Both peers run inside Tokio; clock advancement cannot outrun socket I/O.
    let (client_io, server_io) = tokio::io::duplex(64 * 1024);
    let (server_io, link) = if severable {
        // The returned task carries the bytes between the peers, so aborting it
        // drops the connection without an answer, as a lost network does.
        let (mut relayed, far) = tokio::io::duplex(64 * 1024);
        let mut near = server_io;
        let link = async move {
            let _ = tokio::io::copy_bidirectional(&mut near, &mut relayed).await;
        };
        (far, Some(link))
    } else {
        (server_io, None)
    };
    let incoming =
        tokio_stream::once(Ok::<_, std::io::Error>(server_io)).chain(tokio_stream::pending());
    let serve = Server::builder().serve_with_incoming(service, incoming);
    let server = tokio::spawn(async move {
        match link {
            Some(link) => tokio::join!(serve, link).0,
            None => serve.await,
        }
    });
    (client_io, server)
}

async fn connected_client<S>(
    service: S,
    severable: bool,
) -> (
    Client,
    tokio::task::JoinHandle<Result<(), tonic::transport::Error>>,
)
where
    S: tower::Service<
            http::Request<tonic::body::Body>,
            Response = http::Response<tonic::body::Body>,
            Error = Infallible,
        > + Clone
        + Send
        + 'static,
    S::Future: Send,
{
    let (channel, server) = memory_channel(service, severable).await;
    let client = Client::new(
        channel.clone(),
        Connection::tcp("127.0.0.1:1".parse().unwrap()),
        ConnectionSource::Direct,
        Arc::new(Connected(channel)),
    );
    (client, server)
}

/// One daemon generation on a real Unix socket. Its runtime stands in for the
/// process: shutting it down drops every connection without an answer.
/// Connection confirmation is answered here; `rpc` serves every other request.
pub fn unix_daemon<F, Fut>(path: &std::path::Path, rpc: F) -> tokio::runtime::Runtime
where
    F: Fn(ployz_core::RpcRequestBody) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = Result<ployz_core::RpcResponse, Status>> + Send + 'static,
{
    let contract = ployz_core::ContractDescription {
        attest: None,
        machine_id: ployz_core::MachineId::random(),
        protocol_major: ployz_core::PROTOCOL_MAJOR,
        daemon_version: "fixture".into(),
        capabilities: Default::default(),
        sealing: None,
    };
    unix_daemon_describing(path, contract, rpc)
}

/// [`unix_daemon`] answering confirmation with `contract`.
pub fn unix_daemon_describing<F, Fut>(
    path: &std::path::Path,
    contract: ployz_core::ContractDescription,
    rpc: F,
) -> tokio::runtime::Runtime
where
    F: Fn(ployz_core::RpcRequestBody) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = Result<ployz_core::RpcResponse, Status>> + Send + 'static,
{
    use ployz_core::{RpcRequestBody, RpcResponse};
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let listener = {
        let _entered = runtime.enter();
        tokio::net::UnixListener::bind(path).unwrap()
    };
    let rpc = tower::service_fn(move |request: Request<OpaquePayload>| {
        let rpc = rpc.clone();
        let contract = contract.clone();
        async move {
            #[expect(
                clippy::wildcard_enum_match_arm,
                reason = "the fixture answers confirmation and forwards every other request"
            )]
            let response = match request.into_inner().decode_request().unwrap().body {
                RpcRequestBody::DescribeContract(_) => RpcResponse::from(contract),
                body => rpc(body).await?,
            };
            Ok::<_, Status>(Response::new(response.encode().unwrap()))
        }
    });
    let service = tower::service_fn(move |request: http::Request<tonic::body::Body>| {
        let rpc = rpc.clone();
        async move {
            Ok::<_, Infallible>(
                tonic::server::Grpc::new(ProstCodec::default())
                    .unary(rpc, request)
                    .await,
            )
        }
    });
    runtime.spawn(Server::builder().serve_with_incoming(
        service,
        tokio_stream::wrappers::UnixListenerStream::new(listener),
    ));
    runtime
}

/// A client confirmed against the daemon at `path`.
pub async fn unix_client(path: &std::path::Path) -> Client {
    let selected = crate::context::SelectedConnections {
        source: ConnectionSource::Direct,
        connections: vec![Connection::unix(path).unwrap()],
    };
    super::connect_selected_with(selected, Arc::new(super::SystemConnector::default()))
        .await
        .unwrap()
}

#[must_use]
pub fn test_machine(hex: char, name: &str) -> ployz_core::Machine {
    ployz_core::Machine {
        labels: Default::default(),
        accepts_builds: true,
        accepts_services: true,
        accepts_ingress: true,
        id: ployz_core::MachineId::parse(hex.to_string().repeat(32)).unwrap(),
        name: ployz_core::MachineName::parse(name).unwrap(),
        subnet: format!("10.210.{}.0/24", hex.to_digit(16).unwrap())
            .parse()
            .unwrap(),
        public_key: ployz_core::WireGuardPublicKey([hex as u8; 32]),
        waypost_key: ployz_core::WaypostPublicKey([8; 32]),
        public_ip: None,
        advertised_endpoints: Vec::new(),
        runtime: Default::default(),
        join_approval: None,
        build_concurrency: None,
    }
}
