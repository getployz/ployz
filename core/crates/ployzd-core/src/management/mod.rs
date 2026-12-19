//! In-process iroh management transport: serves the Machine API to the client keys
//! of the Management Client slots, reachable through the Ployz Relay by Management Identity.

use std::{
    convert::Infallible,
    future::Future,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};

use bytes::Bytes;
use http_body::Frame;
use hyper::server::conn::http2;
use hyper_util::{
    rt::{TokioExecutor, TokioIo},
    service::TowerToHyperService,
};
use iroh::{
    Endpoint, RelayMode, RelayUrl, SecretKey,
    endpoint::{
        BindError, Connection, IdleTimeout, Incoming, QuicTransportConfig, RecvStream, SendStream,
        VarInt, presets,
    },
    tls::CaTlsConfig,
};
use ployz_core::{
    BUILD_GRANT_ALPN, ClientKey, DEFAULT_RELAY_URL, MANAGEMENT_ALPN, MANAGEMENT_PORT,
    RULE_RUNNER_ALPN, TUNNEL_ALPN, separation,
};
use serde::{Deserialize, Serialize};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};
use tokio_util::sync::{CancellationToken, WaitForCancellationFutureOwned};
use tonic::{
    body::Body,
    codegen::{Service, http},
};

use crate::machine::{LocalMachine, LocalMachineRecord};

pub mod build_grant;
pub mod rule_runner;
mod tunnel;
pub use build_grant::{BuildGrants, IngestAt, IngestProcess, Mint};
pub use rule_runner::Builds;

/// Application close code sent when the remote key is not admitted and no tombstone holds it.
pub const CLIENT_REFUSED: VarInt = VarInt::from_u32(ployz_core::CLIENT_REFUSED_CLOSE);
/// Application close code sent to a live connection whose key no slot holds any more.
pub const REVOKED: VarInt = VarInt::from_u32(ployz_core::REVOKED_CLOSE);
/// Authenticated confirmation that the dialing key was cleared: a Cleared tombstone holds it.
pub const CLIENT_CLEARED: VarInt = VarInt::from_u32(ployz_core::CLIENT_CLEARED_CLOSE);

const MAX_CONCURRENT_HANDSHAKES: usize = 64;
const IDLE_TIMEOUT: Duration = Duration::from_secs(60);
/// How long a client may take to open its first stream and prove its key.
const PROOF_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a revoked or shut-down connection may take to drain and acknowledge before it closes.
const DELIVERY_TIMEOUT: Duration = Duration::from_secs(5);

/// Where the management endpoint binds and which relay it uses.
///
/// Production uses the defaults; tests override the port (`0`) and either disable the
/// relay or point at an in-process one, whose self-signed certificate needs a `relay_tls`
/// of `CaTlsConfig::insecure_skip_verify()` (iroh `test-utils` feature).
#[derive(Clone, Debug)]
pub struct ManagementConfig {
    pub relay: Relay,
    /// UDP listen port; zero asks the OS for an ephemeral port.
    pub port: u16,
    /// How the relay's HTTPS certificate is verified.
    pub relay_tls: CaTlsConfig,
}

impl Default for ManagementConfig {
    fn default() -> Self {
        Self {
            relay: Relay::Only(
                DEFAULT_RELAY_URL
                    .parse()
                    .expect("DEFAULT_RELAY_URL is a valid relay URL"),
            ),
            port: MANAGEMENT_PORT,
            relay_tls: CaTlsConfig::default(),
        }
    }
}

/// The relay management traffic may use.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Relay {
    /// This relay and no other.
    Only(RelayUrl),
    /// No relay: the endpoint dials nothing, and a client reaches it only on a direct
    /// path. The testkit runs this way so a test Cluster never dials the Ployz Relay.
    Disabled,
}

impl Relay {
    const DISABLED: &str = "none";

    fn mode(&self) -> RelayMode {
        match self {
            Self::Only(url) => RelayMode::custom([url.clone()]),
            Self::Disabled => RelayMode::Disabled,
        }
    }
}

impl std::fmt::Display for Relay {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Only(url) => write!(formatter, "{url}"),
            Self::Disabled => formatter.write_str(Self::DISABLED),
        }
    }
}

impl std::str::FromStr for Relay {
    type Err = <RelayUrl as std::str::FromStr>::Err;

    /// `none`, or the relay's URL.
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        if value == Self::DISABLED {
            Ok(Self::Disabled)
        } else {
            value.parse().map(Self::Only)
        }
    }
}

/// The Machine's iroh secret key; its public half is the Management Identity.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ManagementSecret([u8; 32]);

impl ManagementSecret {
    /// Mint a Machine management identity using the OS random source.
    #[must_use]
    pub fn generate() -> Self {
        Self(SecretKey::generate().to_bytes())
    }

    /// Management Identity: the public key clients dial.
    #[must_use]
    pub fn public_key(&self) -> ployz_core::ManagementIdentity {
        ployz_core::ManagementIdentity::from_bytes(*self.secret_key().public().as_bytes())
    }

    /// Ed25519 signature over `message` with the Management Identity's key.
    #[must_use]
    pub fn sign(&self, message: &[u8]) -> [u8; 64] {
        self.secret_key().sign(message).to_bytes()
    }

    fn secret_key(&self) -> SecretKey {
        SecretKey::from_bytes(&self.0)
    }
}

impl std::fmt::Debug for ManagementSecret {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("ManagementSecret(REDACTED)")
    }
}

/// Bind the management endpoint: the Machine RPC, tunnel, Build Grant and rule runner ALPNs, no address lookup, only the configured relay.
///
/// # Errors
/// Returns the iroh bind error when the UDP port or crypto provider is unavailable.
pub async fn bind(
    secret: &ManagementSecret,
    config: &ManagementConfig,
) -> Result<Endpoint, BindError> {
    Endpoint::builder(presets::Minimal)
        .secret_key(secret.secret_key())
        .alpns(vec![
            MANAGEMENT_ALPN.to_vec(),
            TUNNEL_ALPN.to_vec(),
            BUILD_GRANT_ALPN.to_vec(),
            RULE_RUNNER_ALPN.to_vec(),
        ])
        .relay_mode(config.relay.mode())
        .ca_tls_config(config.relay_tls.clone())
        .transport_config(transport())
        .bind_addr(format!("0.0.0.0:{}", config.port))
        .expect("literal IPv4 socket address")
        .bind_addr(format!("[::]:{}", config.port))
        .expect("literal IPv6 socket address")
        .bind()
        .await
}

const RELAY_RERESOLVE: Duration = Duration::from_secs(30);

/// iroh redials the relay on its own, but its resolver keeps the hosts file and DNS
/// settings it read at start, so a relay it first resolved wrong stays unreachable.
pub async fn reresolve_relay(endpoint: Endpoint, shutdown: CancellationToken) {
    use iroh::Watcher as _;

    let mut status = endpoint.home_relay_status();
    let mut checks = tokio::time::interval(RELAY_RERESOLVE);
    checks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut was_away = false;
    loop {
        tokio::select! {
            () = shutdown.cancelled() => return,
            _ = checks.tick() => {}
        }
        let away = !status
            .get()
            .iter()
            .any(iroh::endpoint::RelayStatus::is_connected);
        if was_away && away {
            let Ok(resolver) = endpoint.dns_resolver() else {
                return;
            };
            tracing::info!("the relay is still unreachable; looking its name up again");
            resolver.reset();
            resolver.clear_cache();
        }
        was_away = away;
    }
}

/// Sends without segmentation offload. A NIC without UDP checksum offload refuses a
/// segmented send, and the socket only learns that by dropping one: the first large
/// reply a restarted daemon sends on a direct path, which stalled a read past its
/// budget (#3567).
fn transport() -> QuicTransportConfig {
    QuicTransportConfig::builder()
        .max_idle_timeout(Some(
            IdleTimeout::try_from(IDLE_TIMEOUT).expect("60s is within the idle timeout bounds"),
        ))
        .enable_segmentation_offload(ployz_core::SEGMENTATION_OFFLOAD)
        .build()
}

/// Serve `api` over `endpoint` until `shutdown`, then drain every connection.
///
/// A connection must prove its Management Client key first. Without a valid proof,
/// the Machine closes the connection with [`CLIENT_REFUSED`]. Proven keys
/// other than a Management Client slot's accepted or pending key are closed with
/// [`CLIENT_CLEARED`] when a Cleared tombstone holds them, otherwise [`CLIENT_REFUSED`].
/// Authenticating with a pending key permits read-only identity negotiation. Its first
/// operational RPC activates it. A record change that removes a key from every slot
/// revokes only that key's connections: in-flight `SetManagementClient` responses, such
/// as the caller's own Clear, are delivered and acknowledged, every other stream ends at
/// once, and the connection then closes with [`REVOKED`].
///
/// Connections on the Build Grant ALPN are served by [`build_grant`] alone: only a live
/// grant's key is admitted there, and no Management Client key reaches it.
///
/// Connections on the tunnel ALPN each relay one port-forward TCP stream into the
/// Cluster network for a slot's accepted key.
///
/// Connections on the rule runner ALPN prove no key: [`rule_runner`] serves a GitHub
/// Actions runner whose every request a rule a person signed must admit.
pub async fn serve<S>(
    endpoint: Endpoint,
    local: LocalMachine,
    api: S,
    builds: Arc<Builds>,
    shutdown: CancellationToken,
) where
    S: Service<http::Request<Body>, Response = http::Response<Body>, Error = Infallible>
        + Clone
        + Send
        + 'static,
    S::Future: Send,
{
    let handshakes = Arc::new(Semaphore::new(MAX_CONCURRENT_HANDSHAKES));
    let runners = rule_runner::runners();
    let mut connections = tokio::task::JoinSet::new();
    loop {
        let incoming = tokio::select! {
            () = shutdown.cancelled() => break,
            _ = connections.join_next(), if !connections.is_empty() => continue,
            incoming = endpoint.accept() => match incoming {
                Some(incoming) => incoming,
                None => break,
            },
        };
        let Ok(permit) = Arc::clone(&handshakes).acquire_owned().await else {
            break;
        };
        connections.spawn(serve_connection(
            incoming,
            permit,
            local.clone(),
            api.clone(),
            (Arc::clone(&builds), Arc::clone(&runners)),
            shutdown.clone(),
        ));
    }
    while connections.join_next().await.is_some() {}
    endpoint.close().await;
}

async fn serve_connection<S>(
    incoming: Incoming,
    permit: OwnedSemaphorePermit,
    local: LocalMachine,
    api: S,
    (builds, runners): (Arc<Builds>, Arc<Semaphore>),
    shutdown: CancellationToken,
) where
    S: Service<http::Request<Body>, Response = http::Response<Body>, Error = Infallible>
        + Clone
        + Send
        + 'static,
    S::Future: Send,
{
    let mut records = local.owner().watch();
    let connection = match incoming.await {
        Ok(connection) => connection,
        Err(error) => {
            tracing::debug!(error = %ployz_core::error_chain::inline(&error), "management handshake failed");
            return;
        }
    };
    if connection.alpn() == BUILD_GRANT_ALPN {
        drop(permit);
        build_grant::serve(connection, &builds.grants, shutdown).await;
        return;
    }
    if connection.alpn() == RULE_RUNNER_ALPN {
        drop(permit);
        rule_runner::serve(connection, runners, local, builds, shutdown).await;
        return;
    }
    if connection.alpn() == TUNNEL_ALPN {
        drop(permit);
        tunnel::serve(connection, local, records, shutdown).await;
        return;
    }
    let Some((remote, streams)) = (tokio::select! {
        () = shutdown.cancelled() => return,
        proven = authenticate(&connection) => proven,
    }) else {
        connection.close(CLIENT_REFUSED, b"management access refused");
        return;
    };
    drop(permit);
    // Marking this version seen before serving means any later change wakes `revoked`.
    let refused = match local.refuse_lapsed_client(&remote).await {
        Ok(()) => refusal(&records.borrow_and_update(), &remote),
        Err(_) => Some(CLIENT_REFUSED),
    };
    if let Some(code) = refused {
        connection.close(code, b"management access refused");
        return;
    }
    match serve_admitted(
        &connection,
        remote,
        streams,
        revoked(records, remote),
        api,
        shutdown,
    )
    .await
    {
        Ended::Closed => {}
        Ended::Revoked => connection.close(REVOKED, b"revoked"),
    }
}

/// Accept the connection's first stream and read the client's proof from its head.
/// Returns the client key it proves with the stream, or `None` when the proof is missing,
/// late, malformed, or signed for another connection.
async fn authenticate(connection: &Connection) -> Option<(ClientKey, (SendStream, RecvStream))> {
    let (key, send, recv) = waypost_readers::Protocol(separation::MANAGEMENT_PROOF)
        .accept(connection, PROOF_TIMEOUT)
        .await?;
    Some((ClientKey::from_bytes(*key.as_bytes()), (send, recv)))
}

/// The close code refusing `remote`, or `None` when a slot admits it.
fn refusal(record: &LocalMachineRecord, remote: &ClientKey) -> Option<VarInt> {
    if record.admits_management_client(remote) {
        None
    } else if record.clears_management_client(remote) {
        Some(CLIENT_CLEARED)
    } else {
        Some(CLIENT_REFUSED)
    }
}

/// Why an admitted connection stopped being served.
enum Ended {
    /// The peer closed, the connection failed, or the transport shut down; on shutdown,
    /// delivery of the bytes already sent was awaited for up to `DELIVERY_TIMEOUT`.
    Closed,
    /// A record change revoked the key; delivery of the bytes already sent was awaited
    /// for up to `DELIVERY_TIMEOUT`.
    Revoked,
}

async fn serve_admitted<S>(
    connection: &Connection,
    client: ClientKey,
    (send, recv): (SendStream, RecvStream),
    revoked: impl Future<Output = ()>,
    api: S,
    shutdown: CancellationToken,
) -> Ended
where
    S: Service<http::Request<Body>, Response = http::Response<Body>, Error = Infallible>
        + Clone
        + Send
        + 'static,
    S::Future: Send,
{
    tokio::pin!(revoked);
    // Created before serving so the acknowledgement of the final bytes cannot be missed.
    let acknowledged = send.stopped();
    let drain = CancellationToken::new();
    let service = ConnectionApi {
        api,
        connection: connection.clone(),
        client,
        drain: drain.clone(),
    };
    let serving = http2::Builder::new(TokioExecutor::new())
        .initial_stream_window_size(ployz_core::RPC_STREAM_WINDOW_BYTES)
        .initial_connection_window_size(ployz_core::RPC_CONNECTION_WINDOW_BYTES)
        .max_concurrent_streams(1024)
        .serve_connection(
            TokioIo::new(tokio::io::join(recv, send)),
            TowerToHyperService::new(service),
        );
    tokio::pin!(serving);
    let ended = tokio::select! {
        served = serving.as_mut() => {
            if let Err(error) = served {
                tracing::debug!(error = %ployz_core::error_chain::inline(&error), "management connection ended");
            }
            return Ended::Closed;
        }
        () = &mut revoked => {
            drain.cancel();
            Ended::Revoked
        }
        () = shutdown.cancelled() => Ended::Closed,
    };
    // GOAWAY; once the remaining streams end, hyper finishes the QUIC stream.
    serving.as_mut().graceful_shutdown();
    let drained = async {
        if let Err(error) = serving.await {
            tracing::debug!(error = %ployz_core::error_chain::inline(&error), "management connection failed while draining");
        }
    };
    // Dropping the connection discards unacknowledged data, so wait until the peer holds
    // every byte: the caller's own Clear response, or the Leave reply whose reset is
    // shutting the daemon down. The bound keeps revocation and shutdown prompt when a
    // peer never acknowledges.
    let delivered = async {
        drained.await;
        let outcome = acknowledged.await;
        tracing::debug!(?outcome, "management stream delivery settled");
    };
    if tokio::time::timeout(DELIVERY_TIMEOUT, delivered)
        .await
        .is_err()
    {
        tracing::debug!("management client did not acknowledge in time");
    }
    ended
}

/// Completes once a published record no longer admits `remote`, or once its browser or
/// visitor key expires. Each expiry is timed once on the monotonic clock, so a wall clock
/// turned back never extends an open connection.
async fn revoked(mut records: watch::Receiver<Arc<LocalMachineRecord>>, remote: ClientKey) {
    let mut deadline: Option<(ployz_core::authority::Timestamp, tokio::time::Instant)> = None;
    loop {
        let (admitted, expires_at) = {
            let record = records.borrow_and_update();
            (
                record.admits_management_client(&remote),
                record.client_expires_at(&remote),
            )
        };
        if !admitted {
            return;
        }
        deadline = expires_at.map(|at| match deadline {
            Some((held, instant)) if held == at => (held, instant),
            _ => {
                let left = at
                    .as_millis()
                    .saturating_sub(ployz_core::authority::Timestamp::now().as_millis());
                (
                    at,
                    tokio::time::Instant::now() + Duration::from_millis(left),
                )
            }
        });
        let expiry = async {
            match deadline {
                Some((_, instant)) => tokio::time::sleep_until(instant).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            changed = records.changed() => if changed.is_err() {
                // The record owner stopped; shutdown ends this connection.
                return std::future::pending().await;
            },
            // A renewal lands as a record change, so an expiry that fires first is final.
            () = expiry => return,
        }
    }
}

/// The Machine API as one management connection serves it: each request carries its
/// connection, and once the connection drains every stream ends but the ones that can
/// revoke their own caller: `SetManagementClient`, `SetDevice` and `KeyStep`.
#[derive(Clone)]
struct ConnectionApi<S> {
    api: S,
    connection: Connection,
    client: ClientKey,
    drain: CancellationToken,
}

impl<S> Service<http::Request<hyper::body::Incoming>> for ConnectionApi<S>
where
    S: Service<http::Request<Body>, Response = http::Response<Body>, Error = Infallible>
        + Send
        + 'static,
    S::Future: Send,
{
    type Response = http::Response<Body>;
    type Error = Infallible;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Response, Infallible>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Infallible>> {
        self.api.poll_ready(cx)
    }

    fn call(&mut self, request: http::Request<hyper::body::Incoming>) -> Self::Future {
        let may_revoke_caller = ployz_core::rpc::revokes_caller(request.uri().path());
        let mut request = request.map(Body::new);
        request
            .extensions_mut()
            .insert(self.connection.weak_handle());
        request.extensions_mut().insert(self.client);
        let response = self.api.call(request);
        if may_revoke_caller {
            return Box::pin(response);
        }
        let drain = self.drain.clone();
        Box::pin(async move {
            tokio::select! {
                response = response => Ok(response?.map(|body| {
                    Body::new(Drained {
                        body,
                        drained: Box::pin(drain.cancelled_owned()),
                    })
                })),
                () = drain.cancelled() => Ok(revoked_status().into_http()),
            }
        })
    }
}

fn revoked_status() -> tonic::Status {
    tonic::Status::unauthenticated("management credential revoked")
}

/// A response body that fails once its connection drains.
struct Drained {
    body: Body,
    drained: Pin<Box<WaitForCancellationFutureOwned>>,
}

impl http_body::Body for Drained {
    type Data = Bytes;
    type Error = tonic::Status;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        if self.drained.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Some(Err(revoked_status())));
        }
        Pin::new(&mut self.body).poll_frame(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An open connection of a browser's or visitor's key ends when its approval does,
    /// though no record changes then, and not a moment before.
    #[tokio::test(start_paused = true)]
    async fn a_client_connection_is_revoked_at_its_expiry_without_a_record_change() {
        use ployz_core::authority::{ClientAccess, PasskeyApprover, Timestamp, TrustedClient};
        let dir = tempfile::tempdir().unwrap();
        let mut store = crate::machine::LocalMachineStore::open(dir.path()).unwrap();
        let remote = ClientKey::from_bytes([4; 32]);
        store
            .approve_client(
                &crate::machine::KeyChangeHeld::for_test(),
                TrustedClient {
                    key: remote,
                    access: ClientAccess::Visitor,
                    issued_at: Timestamp::now(),
                    expires_at: Timestamp::now().plus(60_000),
                    approved_by: PasskeyApprover::Server,
                },
            )
            .unwrap();
        let (_records, watched) = watch::channel(Arc::new(store.record().clone()));
        let connection = tokio::spawn(revoked(watched, remote));
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_secs(58)).await;
        assert!(!connection.is_finished());
        tokio::time::advance(Duration::from_secs(3)).await;
        tokio::task::yield_now().await;
        assert!(connection.is_finished());
    }

    #[derive(Debug, Clone, Default)]
    struct Unanswered(Arc<std::sync::atomic::AtomicUsize>);

    impl iroh::dns::Resolver for Unanswered {
        fn lookup_ipv4(
            &self,
            _host: String,
        ) -> futures_util::future::BoxFuture<
            'static,
            Result<iroh::dns::BoxIter<std::net::Ipv4Addr>, iroh::dns::DnsError>,
        > {
            Box::pin(async { Ok(Box::new(std::iter::empty()) as iroh::dns::BoxIter<_>) })
        }

        fn lookup_ipv6(
            &self,
            _host: String,
        ) -> futures_util::future::BoxFuture<
            'static,
            Result<iroh::dns::BoxIter<std::net::Ipv6Addr>, iroh::dns::DnsError>,
        > {
            Box::pin(async { Ok(Box::new(std::iter::empty()) as iroh::dns::BoxIter<_>) })
        }

        fn lookup_txt(
            &self,
            _host: String,
        ) -> futures_util::future::BoxFuture<
            'static,
            Result<iroh::dns::BoxIter<iroh::dns::TxtRecordData>, iroh::dns::DnsError>,
        > {
            Box::pin(async { Ok(Box::new(std::iter::empty()) as iroh::dns::BoxIter<_>) })
        }

        fn clear_cache(&self) {}

        fn reset(&self) -> Box<dyn iroh::dns::Resolver> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Box::new(self.clone())
        }
    }

    #[tokio::test(start_paused = true)]
    async fn an_unreachable_relay_is_looked_up_again_until_it_answers() {
        let resolver = Unanswered::default();
        let endpoint = Endpoint::builder(presets::Minimal)
            .relay_mode(RelayMode::custom(["https://relay.invalid"
                .parse::<RelayUrl>()
                .unwrap()]))
            .dns_resolver(iroh::dns::DnsResolver::custom(resolver.clone()))
            .bind_addr("127.0.0.1:0")
            .unwrap()
            .bind()
            .await
            .unwrap();
        let shutdown = CancellationToken::new();
        let watching = tokio::spawn(reresolve_relay(endpoint.clone(), shutdown.clone()));
        tokio::time::sleep(RELAY_RERESOLVE * 4).await;
        shutdown.cancel();
        watching.await.unwrap();
        assert!(resolver.0.load(std::sync::atomic::Ordering::SeqCst) >= 2);
        endpoint.close().await;
    }

    #[test]
    fn management_secret_is_redacted_and_its_public_key_is_stable() {
        let secret = ManagementSecret::generate();
        assert_eq!(format!("{secret:?}"), "ManagementSecret(REDACTED)");
        let reloaded: ManagementSecret =
            serde_json::from_value(serde_json::to_value(&secret).unwrap()).unwrap();
        assert_eq!(reloaded.public_key(), secret.public_key());
    }
}
