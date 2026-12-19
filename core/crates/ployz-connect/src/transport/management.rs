//! Management transport endpoint ownership, authenticated dialing, and channel cleanup.

use super::{
    BoxProxyStream, ConnectError, connect_stream,
    diagnostics::{self, Stage, StageGuard},
};
use crate::context::ConnectionError;
use futures_util::future::{select_ok, try_join_all};
use iroh::{
    Endpoint as IrohEndpoint, EndpointAddr, PublicKey, RelayMode, RelayUrl, SecretKey,
    TransportAddr,
    endpoint::{QuicTransportConfig, TransportErrorCode, VarInt, presets},
    tls::CaTlsConfig,
};
use ployz_core::{
    CLIENT_CLEARED_CLOSE, CLIENT_REFUSED_CLOSE, DEFAULT_RELAY_URL, DescribeContractRequest,
    MANAGEMENT_ALPN, MANAGEMENT_PORT, MachineRpcClient, ManagementCapability, SEGMENTATION_OFFLOAD,
    TUNNEL_ALPN, TUNNEL_FAILED, TUNNEL_NEEDS_FULL, TUNNEL_OPEN, op, separation,
};
use std::{
    io,
    net::{IpAddr, SocketAddr},
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context as TaskContext, Poll},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _, ReadBuf},
    sync::OnceCell,
};
use tonic::transport::Channel;

/// Application close codes the daemon refuses an unadmitted key with: never admitted or
/// rotated away, and confirmed cleared.
const CLIENT_REFUSED: VarInt = VarInt::from_u32(CLIENT_REFUSED_CLOSE);
const CLIENT_CLEARED: VarInt = VarInt::from_u32(CLIENT_CLEARED_CLOSE);
const TUNNEL_CLOSE_GRACE: Duration = Duration::from_secs(2);

/// The relay the management transport dials through, and the port it dials a Machine's
/// public addresses at beside it. Production uses the compiled [`DEFAULT_RELAY_URL`] with
/// the embedded WebPKI roots and [`MANAGEMENT_PORT`]; tests point at an in-process relay
/// and a Machine on an ephemeral port.
///
/// Dials bind endpoints under keys minted for this process alone, so no other process
/// holding the same capability can take its relay traffic. A dial that starts while another
/// is still dialing, as a fan-out reaching several Servers at once does, shares its
/// endpoints; once any of them has connected or failed, the next dial binds its own. So no
/// dial waits on a held session's relay connection or path: one can go silent, and iroh
/// notices only at its next relay ping (#3309).
#[derive(Clone, Debug)]
pub struct ManagementRelay {
    pub(super) url: RelayUrl,
    pub(super) tls: CaTlsConfig,
    relay_only: bool,
    port: u16,
    batch: Arc<Mutex<Option<Arc<Shared>>>>,
}

/// One endpoint for every relay path and one for every first direct path, each bound by the
/// first dial that needs it. A dial's own paths stay on separate endpoints, each its own
/// handshake.
#[derive(Debug, Default)]
struct Shared {
    relay: OnceCell<Arc<ManagementEndpoint>>,
    direct: OnceCell<Arc<ManagementEndpoint>>,
}

/// A dial in the current batch. When it has connected or failed, the batch takes no more.
pub(super) struct Joined {
    batch: Arc<Mutex<Option<Arc<Shared>>>>,
    endpoints: Arc<Shared>,
}

impl Joined {
    fn new(relay: &ManagementRelay) -> Self {
        let endpoints = Arc::clone(lock(&relay.batch).get_or_insert_with(Arc::default));
        Self {
            batch: Arc::clone(&relay.batch),
            endpoints,
        }
    }
}

impl Drop for Joined {
    fn drop(&mut self) {
        let mut batch = lock(&self.batch);
        if batch
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, &self.endpoints))
        {
            *batch = None;
        }
    }
}

fn lock(batch: &Mutex<Option<Arc<Shared>>>) -> std::sync::MutexGuard<'_, Option<Arc<Shared>>> {
    batch
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Default for ManagementRelay {
    fn default() -> Self {
        Self {
            url: DEFAULT_RELAY_URL
                .parse()
                .expect("the compiled relay URL is valid"),
            tls: CaTlsConfig::default(),
            relay_only: false,
            port: MANAGEMENT_PORT,
            batch: Arc::default(),
        }
    }
}

impl ManagementRelay {
    /// Test hook: another relay and the trust roots that verify it, such as
    /// `iroh::test_utils::run_relay_server` with `CaTlsConfig::insecure_skip_verify()`
    /// (that constructor needs iroh's `test-utils` feature, so it stays in test crates).
    #[must_use]
    pub fn custom(url: RelayUrl, tls: CaTlsConfig) -> Self {
        Self {
            url,
            tls,
            relay_only: false,
            port: MANAGEMENT_PORT,
            batch: Arc::default(),
        }
    }

    /// Test hook: carry every packet through the relay, as a client behind NAT does,
    /// instead of finding a direct path to a Machine on the same host.
    #[must_use]
    pub fn relay_only(mut self) -> Self {
        self.relay_only = true;
        self.batch = Arc::default();
        self
    }

    /// Test hook: dial a Machine's public addresses at `port` instead of
    /// [`MANAGEMENT_PORT`], as a Machine bound to an ephemeral port listens.
    #[must_use]
    pub fn management_port(mut self, port: u16) -> Self {
        self.port = port;
        self
    }
}

pub(super) struct ManagementEndpoint {
    endpoint: IrohEndpoint,
    runtime: tokio::runtime::Handle,
}

impl std::fmt::Debug for ManagementEndpoint {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("ManagementEndpoint")
    }
}

impl Drop for ManagementEndpoint {
    fn drop(&mut self) {
        let endpoint = self.endpoint.clone();
        self.runtime.spawn(async move { endpoint.close().await });
    }
}

async fn management_endpoint(
    relay: &ManagementRelay,
) -> Result<Arc<ManagementEndpoint>, ConnectError> {
    let mut builder = endpoint(SecretKey::generate(), relay);
    if relay.relay_only {
        builder = builder.clear_ip_transports();
    }
    let endpoint = builder
        .bind()
        .await
        .map_err(|error| ConnectError::Attempt(format!("management bind: {error}").into()))?;
    Ok(Arc::new(ManagementEndpoint {
        endpoint,
        runtime: tokio::runtime::Handle::current(),
    }))
}

pub(super) fn endpoint(secret: SecretKey, relay: &ManagementRelay) -> iroh::endpoint::Builder {
    IrohEndpoint::builder(presets::Minimal)
        .secret_key(secret)
        .relay_mode(RelayMode::custom([relay.url.clone()]))
        .ca_tls_config(relay.tls.clone())
        .transport_config(transport())
}

/// Dial `machine` over the relay and, unless the relay is the only path, each of
/// `addresses` at its management port.
pub(super) async fn dial(
    endpoint: &IrohEndpoint,
    machine: PublicKey,
    addresses: &[IpAddr],
    relay: &ManagementRelay,
    alpn: &[u8],
) -> Result<iroh::endpoint::Connection, iroh::endpoint::ConnectError> {
    let direct = if relay.relay_only { &[][..] } else { addresses };
    endpoint
        .connect(
            EndpointAddr::new(machine)
                .with_relay_url(relay.url.clone())
                .with_addrs(
                    direct
                        .iter()
                        .map(|ip| TransportAddr::Ip(SocketAddr::new(*ip, relay.port))),
                ),
            alpn,
        )
        .await
}

pub(super) type Paths = Vec<(EndpointAddr, Arc<ManagementEndpoint>)>;

pub(super) async fn bind_paths(
    machine: PublicKey,
    addresses: &[IpAddr],
    relay: &ManagementRelay,
) -> Result<(Paths, Joined), ConnectError> {
    let joined = Joined::new(relay);
    let direct = if relay.relay_only { &[][..] } else { addresses };
    let shared = &joined.endpoints;
    let relayed = async {
        let endpoint = shared
            .relay
            .get_or_try_init(|| management_endpoint(relay))
            .await?;
        Ok::<_, ConnectError>((
            EndpointAddr::new(machine).with_relay_url(relay.url.clone()),
            Arc::clone(endpoint),
        ))
    };
    let direct = direct.iter().enumerate().map(|(index, ip)| async move {
        let endpoint = if index == 0 {
            Arc::clone(
                shared
                    .direct
                    .get_or_try_init(|| management_endpoint(relay))
                    .await?,
            )
        } else {
            management_endpoint(relay).await?
        };
        Ok::<_, ConnectError>((
            EndpointAddr::new(machine)
                .with_addrs([TransportAddr::Ip(SocketAddr::new(*ip, relay.port))]),
            endpoint,
        ))
    });
    let (relayed, direct) = tokio::try_join!(relayed, try_join_all(direct))?;
    let paths = std::iter::once(relayed).chain(direct).collect();
    Ok((paths, joined))
}

pub(super) async fn race(
    paths: Vec<(EndpointAddr, Arc<ManagementEndpoint>)>,
    alpn: &[u8],
    stage: &str,
) -> Result<(iroh::endpoint::Connection, Arc<ManagementEndpoint>), ConnectError> {
    select_ok(paths.into_iter().map(|(path, endpoint)| {
        Box::pin(async move {
            let connection = endpoint
                .endpoint
                .connect(path, alpn)
                .await
                .map_err(|error| dial_error(stage, &error))?;
            Ok::<_, ConnectError>((connection, endpoint))
        })
    }))
    .await
    .map(|(won, _)| won)
}

fn transport() -> QuicTransportConfig {
    QuicTransportConfig::builder()
        .enable_segmentation_offload(SEGMENTATION_OFFLOAD)
        .build()
}

/// TLS `no_application_protocol`: the Machine offers none of this release's ALPNs, which
/// only a daemon from before the management proof does.
const NO_APPLICATION_PROTOCOL: u8 = 120;

fn dial_error(stage: &str, error: &iroh::endpoint::ConnectError) -> ConnectError {
    let older = std::iter::successors(Some(error as &dyn std::error::Error), |error| {
        error.source()
    })
    .any(|error| {
        matches!(
            error.downcast_ref(),
            Some(iroh::endpoint::ConnectionError::ConnectionClosed(close))
                if close.error_code == TransportErrorCode::crypto(NO_APPLICATION_PROTOCOL)
        )
    });
    if older {
        return ConnectError::OlderMachine;
    }
    ConnectError::Attempt(format!("{stage}: {error}").into())
}

/// This process's proof that it holds `capability`'s client key on `connection`. It signs
/// keying material only this connection exports, so it cannot be replayed on another.
///
/// # Errors
///
/// Returns an error when the connection cannot export keying material.
pub fn management_proof(
    connection: &iroh::endpoint::Connection,
    capability: &ManagementCapability,
) -> io::Result<[u8; 96]> {
    let key = SecretKey::from_bytes(capability.client_secret());
    waypost_readers::Protocol(separation::MANAGEMENT_PROOF).proof(connection, &key)
}

/// Write [`management_proof`] as the first bytes of the connection's first stream.
async fn prove(
    connection: &iroh::endpoint::Connection,
    send: &mut iroh::endpoint::SendStream,
    capability: &ManagementCapability,
) -> io::Result<()> {
    let proof = management_proof(connection, capability)?;
    tokio::io::AsyncWriteExt::write_all(send, &proof).await
}

pub(super) async fn connect_management(
    capability: &ManagementCapability,
    addresses: &[IpAddr],
    relay: &ManagementRelay,
) -> Result<Channel, ConnectError> {
    let machine = PublicKey::from_bytes(capability.machine().as_bytes())
        .map_err(|_| ConnectionError::ManagementCapability)?;
    let mut stage = StageGuard::begin(Stage::EndpointBind);
    let paths = bind_paths(machine, addresses, relay).await;
    stage.finish(&paths);
    let (paths, joined) = paths?;
    let mut stage = StageGuard::begin(Stage::IrohConnect);
    let connection = race(paths, MANAGEMENT_ALPN, "management dial").await;
    drop(joined);
    stage.finish(&connection);
    let (connection, endpoint) = connection?;
    diagnostics::record(|timings| timings.selected_connection = Some(connection.clone()));
    let session = Arc::new(ManagementConnection {
        connection,
        _endpoint: endpoint,
    });
    let probe = async {
        let mut stage = StageGuard::begin(Stage::Proof);
        let opened =
            session.connection.open_bi().await.map_err(|error| {
                ConnectError::Attempt(format!("management stream: {error}").into())
            });
        if opened.is_err() {
            stage.finish(&opened);
        }
        let (mut send, receive) = opened?;
        let proof = prove(&session.connection, &mut send, capability)
            .await
            .map_err(|error| ConnectError::Attempt(format!("management stream: {error}").into()));
        stage.finish(&proof);
        proof?;
        let stream = ManagementIo {
            io: tokio::io::join(receive, send),
            _session: Arc::clone(&session),
        };
        let mut stage = StageGuard::begin(Stage::Http2Channel);
        let channel = connect_stream(stream, Duration::from_secs(15)).await;
        stage.finish(&channel);
        let channel = channel?;
        // The daemon refuses by identity right after the handshake, which the client only
        // observes once it reads. Probe before the channel is trusted so refusal is
        // distinguishable from an unreachable Machine.
        let mut stage = StageGuard::begin(Stage::ProbeDescribeContract);
        let described = MachineRpcClient::new(channel.clone())
            .describe_contract(
                op::DescribeContract::into_request(DescribeContractRequest {}).encode()?,
            )
            .await;
        stage.finish(&described);
        described?;
        Ok::<_, ConnectError>(channel)
    };
    probe
        .await
        .map_err(|error| match session.connection.close_reason() {
            Some(iroh::endpoint::ConnectionError::ApplicationClosed(close))
                if close.error_code == CLIENT_REFUSED =>
            {
                ConnectError::ClientRefused
            }
            Some(iroh::endpoint::ConnectionError::ApplicationClosed(close))
                if close.error_code == CLIENT_CLEARED =>
            {
                ConnectError::ClientCleared
            }
            _ => error,
        })
}

/// Open a port-forward tunnel to `address` (an `ip:port` in the Cluster network) through
/// the Machine the capability names. The stream owns its connection: dropping it ends
/// the tunnel on both sides.
pub(super) async fn dial_tunnel(
    capability: &ManagementCapability,
    addresses: &[IpAddr],
    relay: &ManagementRelay,
    address: &str,
) -> Result<BoxProxyStream, ConnectError> {
    let header = u8::try_from(address.len())
        .map_err(|_| ConnectError::Attempt(format!("tunnel target too long: {address}").into()))?;
    let machine = PublicKey::from_bytes(capability.machine().as_bytes())
        .map_err(|_| ConnectionError::ManagementCapability)?;
    let (paths, joined) = bind_paths(machine, addresses, relay).await?;
    let raced = race(paths, TUNNEL_ALPN, "tunnel dial").await;
    drop(joined);
    let (connection, endpoint) = raced?;
    let session = Arc::new(ManagementConnection {
        connection,
        _endpoint: endpoint,
    });
    let open = async {
        let (mut send, mut receive) = session.connection.open_bi().await?;
        prove(&session.connection, &mut send, capability).await?;
        send.write_u8(header).await?;
        send.write_all(address.as_bytes()).await?;
        match receive.read_u8().await? {
            TUNNEL_OPEN => Ok((send, receive)),
            other => Err(io::Error::other(format!("unexpected tunnel reply {other}"))),
        }
    };
    let opened = open.await;
    if opened.is_err() {
        // The Machine finishes the stream before its close carries the refusal; wait for it.
        let _ = tokio::time::timeout(TUNNEL_CLOSE_GRACE, session.connection.closed()).await;
    }
    let (send, receive) = opened.map_err(|error| {
        let Some(iroh::endpoint::ConnectionError::ApplicationClosed(close)) =
            session.connection.close_reason()
        else {
            return ConnectError::Attempt(format!("tunnel open: {error}").into());
        };
        if close.error_code == CLIENT_REFUSED {
            ConnectError::ClientRefused
        } else if close.error_code == CLIENT_CLEARED {
            ConnectError::ClientCleared
        } else if close.error_code == VarInt::from_u32(TUNNEL_FAILED)
            && close.reason == TUNNEL_NEEDS_FULL.as_bytes()
        {
            ConnectError::TunnelNeedsFull
        } else if close.error_code == VarInt::from_u32(TUNNEL_FAILED) {
            ConnectError::Attempt(String::from_utf8_lossy(&close.reason).into_owned().into())
        } else {
            ConnectError::Attempt(format!("tunnel open: {error}").into())
        }
    })?;
    Ok(Box::new(ManagementIo {
        io: tokio::io::join(receive, send),
        _session: session,
    }))
}

// The channel owns its endpoint. Dropping a session closes the QUIC connection
// promptly and releases its UDP sockets and relay connection after draining.
struct ManagementIo {
    io: tokio::io::Join<iroh::endpoint::RecvStream, iroh::endpoint::SendStream>,
    _session: Arc<ManagementConnection>,
}

struct ManagementConnection {
    connection: iroh::endpoint::Connection,
    _endpoint: Arc<ManagementEndpoint>,
}

impl Drop for ManagementConnection {
    fn drop(&mut self) {
        self.connection
            .close(VarInt::from_u32(0), b"session closed");
    }
}

impl AsyncRead for ManagementIo {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_read(cx, buf)
    }
}

impl AsyncWrite for ManagementIo {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.io).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_can_be_dropped_without_an_entered_runtime() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let endpoint = runtime.block_on(async {
            ManagementEndpoint {
                endpoint: IrohEndpoint::builder(presets::Minimal)
                    .relay_mode(RelayMode::Disabled)
                    .bind()
                    .await
                    .unwrap(),
                runtime: tokio::runtime::Handle::current(),
            }
        });
        std::thread::spawn(move || drop(endpoint)).join().unwrap();
    }
}
