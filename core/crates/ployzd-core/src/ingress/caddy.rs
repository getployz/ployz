//! Deterministic Caddy configuration rendering and application.

use ployz_core::{
    ACME_CHALLENGE_PREFIX, CLOUDFLARE_RANGES, HOSTNAME_VERIFY_PATH, HttpProtocol,
    INGRESS_RUNTIME_MOUNT, INGRESS_VERIFY_PATH, Machine, MachineId, ingress_certs_dir,
    ingress_upstream, tunnel_origin_listener,
};
use reqwest::{Client, StatusCode, header};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    future::Future,
    io,
    path::{Path, PathBuf},
    time::Duration,
};
use thiserror::Error;
use tokio::net::UnixStream;
use tokio_util::sync::CancellationToken;

use crate::{
    corrosion::{Error as CorrosionError, ReplicatedStore},
    docker::LocalDocker,
    filesystem::{atomic_write, set_ployz_group},
    ingress::{
        certificates::certificate_file_stem,
        error_page::{ErrorPage, errors_route},
        projection::{
            IngressEndpoint, IngressProjection, IngressSite, Serve, Unrouted, prepare_directory,
        },
    },
};

mod login;
mod trace;

use login::{LoginSite, strip_user_headers};
pub(super) use trace::ployz_headers;
use trace::{Trace, client_ip_route, prepare_trace, stamp_requests};

/// The JSON config a starting Caddy reads, beside the Caddyfile an older daemon wrote.
pub const CONFIG_FILE: &str = "caddy.json";
/// Request fields that name the visitor. Every header goes, since any of them can carry an address.
const VISITOR_FIELDS: [&str; 3] = ["request>remote_ip", "request>client_ip", "request>headers"];
/// Fields Caddy's debug logs put the client address in outside any request, as TLS handshakes do.
/// `http.stdlib` and `events` put it in a message or nested payload no filter reaches, so the
/// default log drops those two loggers.
const CONNECTION_FIELDS: [&str; 3] = ["remote_ip", "remote", "client_ip"];
const ADMIN_TIMEOUT: Duration = Duration::from_secs(5);
/// Set to any value to turn on Caddy's debug log: every upstream selection, failure and retry.
pub(crate) const DEBUG_ENV: &str = "PLOYZ_INGRESS_DEBUG";

/// Failure while rendering or applying Caddy configuration.
#[derive(Debug, Error)]
pub(crate) enum Error {
    /// Local filesystem operation failed.
    #[error(transparent)]
    Io(#[from] io::Error),
    /// Caddy administration request failed.
    #[error(transparent)]
    Http(#[from] reqwest::Error),
    /// Caddy administration response was malformed.
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    /// Caddy rejected or omitted an administration result.
    #[error("{0}")]
    Admin(String),
    #[error("Caddy's config changed while the load was sent")]
    Superseded,
    #[error("{0}")]
    Unconfirmed(&'static str),
}

/// The `@id` one load carries in Caddy's HTTP app. Caddy keeps it in the config it runs,
/// so reading it back names the load Caddy serves.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Marker(String);

impl Marker {
    pub(crate) fn fresh() -> Self {
        Self(format!("ployz-load-{:016x}", fastrand::u64(..)))
    }

    #[cfg(test)]
    pub(crate) fn of(config: &str) -> Option<Self> {
        let config = serde_json::from_str::<Value>(config).ok()?;
        Some(Self(config.pointer("/apps/http/@id")?.as_str()?.to_owned()))
    }
}

const MARKER_PATH: &str = "/config/apps/http/@id";

/// Caddy's concrete acknowledged-load interface.
pub(crate) trait CaddyAdmin: Send + Sync {
    fn load(&self, json: &str) -> impl Future<Output = Result<(), Error>> + Send;
    fn marker(&self) -> impl Future<Output = Result<Option<Marker>, Error>> + Send;
    /// File stems of the certificates the running config loads.
    fn loaded_certificates(&self) -> impl Future<Output = Result<BTreeSet<String>, Error>> + Send;
}

struct AdminClient {
    client: Client,
}

impl AdminClient {
    /// One client for the watcher's life; a clone shares it.
    fn client(socket: &Path) -> Result<Client, Error> {
        Ok(ployz_core::http_client_builder()
            .timeout(ADMIN_TIMEOUT)
            // Caddy shuts down its previous admin HTTP server asynchronously after
            // `POST /config/`, closing idle keep-alive sockets; dial fresh on the local
            // unix socket so the post-load marker check does not hit a closed pool socket.
            .pool_max_idle_per_host(0)
            .unix_socket(socket)
            .build()?)
    }

    async fn connect_if_available(socket: &Path, client: Client) -> Result<Option<Self>, Error> {
        if !matches!(
            tokio::time::timeout(Duration::from_secs(1), UnixStream::connect(socket)).await,
            Ok(Ok(_))
        ) {
            return Ok(None);
        }
        Ok(Some(Self { client }))
    }

    async fn get(&self, path: &str) -> Result<String, Error> {
        Self::body(
            self.client
                .get(format!("http://localhost{path}"))
                .send()
                .await?,
        )
        .await
    }

    async fn body(response: reqwest::Response) -> Result<String, Error> {
        let status = response.status();
        let body = response.text().await?;
        if status != StatusCode::OK {
            return Err(Error::Admin(if body.is_empty() {
                format!("Caddy admin returned {status}")
            } else {
                body
            }));
        }
        Ok(body)
    }
}

impl CaddyAdmin for AdminClient {
    /// Posts to `/config/` with the config's ETag in `If-Match`, which Caddy checks under its
    /// config lock. A load whose answer was lost and lands after a newer one is refused, where
    /// `/load` takes no precondition.
    async fn load(&self, json: &str) -> Result<(), Error> {
        let current = self.client.get("http://localhost/config/").send().await?;
        let etag = current.headers().get(header::ETAG).cloned();
        Self::body(current).await?;
        let etag = etag.ok_or(Error::Unconfirmed(
            "Caddy's admin gave no ETag for its config",
        ))?;
        let response = self
            .client
            .post("http://localhost/config/")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::IF_MATCH, etag)
            .body(json.to_owned())
            .send()
            .await?;
        if response.status() == StatusCode::PRECONDITION_FAILED {
            return Err(Error::Superseded);
        }
        Self::body(response).await?;
        Ok(())
    }

    async fn marker(&self) -> Result<Option<Marker>, Error> {
        let response = self
            .client
            .get(format!("http://localhost{MARKER_PATH}"))
            .send()
            .await?;
        // Caddy answers 400 for a path its config lacks.
        if response.status() == StatusCode::BAD_REQUEST {
            return Ok(None);
        }
        Ok(serde_json::from_str::<Option<String>>(&Self::body(response).await?)?.map(Marker))
    }

    async fn loaded_certificates(&self) -> Result<BTreeSet<String>, Error> {
        // Caddy refuses the path when the running config has no TLS app, so it loads nothing.
        let files = match self.get("/config/apps/tls/certificates/load_files").await {
            Ok(files) => files,
            Err(Error::Admin(_)) => return Ok(BTreeSet::new()),
            Err(error) => return Err(error),
        };
        let prefix = format!("{}/", ingress_certs_dir());
        Ok(serde_json::from_str::<Option<Vec<Value>>>(&files)?
            .unwrap_or_default()
            .iter()
            .filter_map(|file| {
                let path = file.get("certificate")?.as_str()?;
                Some(path.strip_prefix(&prefix)?.strip_suffix(".crt")?.to_owned())
            })
            .collect())
    }
}

/// Make the directory Caddy binds the origin socket in, since Caddy makes no parent
/// directory of a socket. The Tunnel Origin mounts it alone, and other users may enter
/// it to reach the socket but list nothing.
///
/// # Errors
///
/// Returns when the directory can't be made or its mode set.
pub(crate) fn prepare_origin_directory(path: &Path) -> io::Result<()> {
    std::fs::create_dir_all(path)?;
    std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o711))
}

#[must_use]
/// Return the Caddy configuration path beneath the shared ingress data root.
pub(crate) fn config_path(data_dir: &Path) -> PathBuf {
    data_dir.join("ingress").join("caddy").join(CONFIG_FILE)
}

#[expect(
    clippy::too_many_arguments,
    reason = "each input comes from a separate daemon plane"
)]
pub async fn run<LoadDown, DownFuture>(
    machine: Machine,
    replicated: ReplicatedStore,
    load_down: LoadDown,
    config_file: PathBuf,
    admin_socket: PathBuf,
    host: CaddyHost,
    route_publishes: tokio::sync::watch::Sender<super::PublishedRoutes>,
    route_hints: super::RouteHints,
    shutdown: CancellationToken,
) -> io::Result<()>
where
    LoadDown: FnMut() -> DownFuture,
    DownFuture: Future<Output = Result<BTreeSet<MachineId>, CorrosionError>>,
{
    let machines = crate::corrosion::MachineView::start(replicated.clone(), shutdown.child_token());
    run_with_view(
        machine,
        replicated,
        machines,
        load_down,
        config_file,
        admin_socket,
        host,
        route_publishes,
        route_hints,
        shutdown,
    )
    .await
}

/// [`run`] over a Machines view the daemon already holds.
#[expect(
    clippy::too_many_arguments,
    reason = "each input comes from a separate daemon plane"
)]
pub(crate) async fn run_with_view<LoadDown, DownFuture>(
    machine: Machine,
    replicated: ReplicatedStore,
    machines: crate::corrosion::MachineView,
    load_down: LoadDown,
    config_file: PathBuf,
    admin_socket: PathBuf,
    host: CaddyHost,
    route_publishes: tokio::sync::watch::Sender<super::PublishedRoutes>,
    route_hints: super::RouteHints,
    shutdown: CancellationToken,
) -> io::Result<()>
where
    LoadDown: FnMut() -> DownFuture,
    DownFuture: Future<Output = Result<BTreeSet<MachineId>, CorrosionError>>,
{
    prepare_directory(
        admin_socket
            .parent()
            .ok_or_else(|| io::Error::other("Caddy admin socket has no parent"))?,
    )?;
    let client = AdminClient::client(&admin_socket).map_err(io::Error::other)?;
    Box::pin(super::watch_caddy_with_hints(
        machine,
        replicated,
        machines,
        load_down,
        config_file,
        route_publishes,
        route_hints,
        shutdown,
        move || {
            let (admin_socket, host, client) = (admin_socket.clone(), host.clone(), client.clone());
            async move {
                if let Some(admin) =
                    AdminClient::connect_if_available(&admin_socket, client).await?
                {
                    return Ok(Some(admin));
                }
                match host {
                    CaddyHost::NoContainers => Ok(None),
                    CaddyHost::Docker(docker) => {
                        if docker.runs_ingress_proxy().await.unwrap_or(true) {
                            Err(Error::Unconfirmed(
                                "Caddy runs but its admin does not answer",
                            ))
                        } else {
                            Ok(None)
                        }
                    }
                    CaddyHost::DockerUnavailable => Err(Error::Unconfirmed(
                        "Docker is unavailable, so a silent admin may be a running Caddy",
                    )),
                }
            }
        },
    ))
    .await
}

/// What tells a silent Caddy admin from no Caddy at all.
#[derive(Clone)]
pub enum CaddyHost {
    Docker(LocalDocker),
    /// The daemon runs Containers, but Docker didn't attach.
    DockerUnavailable,
    /// The daemon runs no Containers by its configuration.
    NoContainers,
}

/// Render one already-derived projection and load it when Caddy runs, returning the
/// config to persist.
///
/// # Errors
///
/// Returns an acknowledged-load error.
pub(crate) async fn load<A: CaddyAdmin>(
    projection: &IngressProjection,
    marker: &Marker,
    admin: Option<&A>,
) -> Result<String, Error> {
    let mut config = config(projection);
    if let Some(http) = config
        .pointer_mut("/apps/http")
        .and_then(Value::as_object_mut)
    {
        http.insert("@id".to_owned(), json!(marker.0));
    }
    let config = config.to_string();
    tracing::info!(routes = %route_summary(projection), "ingress config");
    if let Some(admin) = admin {
        admin.load(&config).await?;
    }
    Ok(config)
}

/// Write the config a starting Caddy reads. A Caddy restarted before the first write
/// reads the Caddyfile an older daemon left, so the two never disagree once this lands.
pub(crate) fn write_config(path: &Path, config: &str) -> Result<(), Error> {
    let directory = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "config file has no parent"))?;
    prepare_directory(directory)?;
    atomic_write(path, config.as_bytes(), 0o640)?;
    set_ployz_group(path)?;
    Ok(())
}

pub(crate) fn closed_config(machine: &Machine) -> String {
    let mut config = config(&IngressProjection {
        machine: machine.clone(),
        sites: Vec::new(),
        traces: BTreeMap::new(),
    });
    if let Some(config) = config.as_object_mut() {
        config.remove("apps");
    }
    config.to_string()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Closed {
    Yes,
    No,
    Unreadable,
}

pub(crate) fn read_closed(path: &Path) -> Closed {
    match std::fs::read(path) {
        Ok(bytes) => {
            if serde_json::from_slice::<Value>(&bytes)
                .is_ok_and(|config| config.pointer("/apps/http").is_none())
            {
                Closed::Yes
            } else {
                Closed::No
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Closed::No,
        Err(_) => Closed::Unreadable,
    }
}

/// Caddy's JSON config for one projection: the public HTTP and HTTPS listeners and the
/// origin socket the Tunnel door reaches.
#[cfg(test)]
pub(super) fn render(projection: &IngressProjection) -> String {
    serde_json::to_string(&config(projection)).expect("JSON serialization cannot fail")
}

const REQUESTS_LOGGER: &str = "ployz_requests";

fn config(projection: &IngressProjection) -> Value {
    let machine = &projection.machine.id;
    // Most specific hostname first, as Caddy's Caddyfile adapter ordered sites.
    let mut sites: Vec<&IngressSite> = projection.sites.iter().collect();
    sites.sort_by_key(|site| std::cmp::Reverse(site.hostname.as_str().len()));

    let mut http = Listener::new(machine, Door::Public);
    let mut https = Listener::new(machine, Door::Public);
    let mut tunnel = Listener::new(machine, Door::Tunnel);
    let mut load_files = Vec::new();
    let mut tls_policies = Vec::new();
    let hostname_verify = verify_handle(HOSTNAME_VERIFY_PATH, machine);
    for site in &sites {
        let host = site.hostname.as_str();
        if let Some(serve) = site.http() {
            // The hostname's own site shadows the catch-all, so it answers the verify probe too.
            let mut handles = Vec::new();
            if let Some(challenge) = site.challenge() {
                handles.push(json!({
                    "match": [{"path": [format!("{ACME_CHALLENGE_PREFIX}{}", challenge.token())]}],
                    "handle": [subroute(vec![json!({"handle": [static_response(challenge.response(), json!(200))]})])],
                }));
            }
            handles.push(hostname_verify.clone());
            http.site(
                Some(host),
                answer(projection, site, serve, handles, Door::Public),
            );
        }
        if let Some((material, serve)) = site.https() {
            let stem = certificate_file_stem(&site.hostname, material);
            let certs = ingress_certs_dir();
            let tag = stem.clone();
            load_files.push(json!({
                "certificate": format!("{certs}/{stem}.crt"),
                "key": format!("{certs}/{stem}.key"),
                "tags": [tag],
            }));
            tls_policies.push(json!({
                "match": {"sni": [host]},
                "certificate_selection": {"any_tag": [tag]},
            }));
            https.site(
                Some(host),
                answer(projection, site, serve, Vec::new(), Door::Public),
            );
        }
        if let Some(endpoints) = site.door() {
            let site_answer = SiteAnswer::proxied(projection, site, endpoints, Door::Tunnel);
            tunnel.site(Some(host), site_answer.with(vec![hostname_verify.clone()]));
        }
    }
    let unpublished = Trace::unpublished(machine);
    let not_deployed = || ErrorPage::NotDeployed.route();
    http.site(
        None,
        SiteRoutes {
            log_fields: Vec::new(),
            handles: vec![
                verify_handle(INGRESS_VERIFY_PATH, machine),
                hostname_verify.clone(),
                unpublished.route(),
            ],
            answer: vec![not_deployed()],
            logger: Logger::Default,
        },
    );
    // Unknown hostnames over HTTPS: a wildcard certificate another site pins may cover them,
    // and Caddy would answer an unmatched request 200 with an empty body.
    https.site(
        None,
        SiteRoutes {
            log_fields: Vec::new(),
            handles: vec![unpublished.route()],
            answer: vec![not_deployed()],
            logger: Logger::Default,
        },
    );
    // Unknown hostnames through the Tunnel door. The socket serves nothing else, so a Host
    // header a tunnel's route sets reaches only a route the public listeners serve.
    tunnel.site(
        None,
        SiteRoutes {
            log_fields: Vec::new(),
            handles: vec![hostname_verify, unpublished.route()],
            answer: vec![not_deployed()],
            logger: Logger::Default,
        },
    );
    // The catch-all policy makes :443 speak TLS even with no certificate pinned.
    tls_policies.push(json!({}));

    let errors = json!({"routes": [errors_route(machine)]});
    // Caddy never issues certificates. The daemon pins material when it has any.
    let cloudflare = json!({"source": "static", "ranges": CLOUDFLARE_RANGES});
    // Named as Caddy's Caddyfile adapter named them, so logs and metrics keep their labels.
    let (https_log, http_log, tunnel_log) = ("log1", "log0", "log2");
    let requests_logged = [&http, &https, &tunnel]
        .iter()
        .any(|listener| !listener.requests.is_empty());
    let https_server = json!({
        "listen": [":443"],
        "routes": https.routes(),
        "errors": errors,
        "automatic_https": {"disable": true},
        "trusted_proxies": cloudflare,
        "client_ip_headers": ["CF-Connecting-IP"],
        "logs": https.logs(https_log),
        "tls_connection_policies": tls_policies,
    });
    let tunnel_automatic = if tunnel.hosts.is_empty() {
        json!({"disable": true})
    } else {
        json!({"disable": true, "skip": tunnel.hosts})
    };
    let servers = json!({
        "srv0": https_server,
        "srv1": {
            "listen": [":80"],
            "routes": http.routes(),
            "errors": errors,
            "automatic_https": {"disable": true},
            "trusted_proxies": cloudflare,
            "client_ip_headers": ["CF-Connecting-IP"],
            "logs": http.logs(http_log),
        },
        // The origin socket's only peer is the Tunnel door, which reports the visitor.
        "srv2": {
            "listen": [tunnel_origin_listener()],
            "routes": tunnel.routes(),
            "errors": errors,
            "automatic_https": tunnel_automatic,
            "trusted_proxies_unix": true,
            "client_ip_headers": ["CF-Connecting-IP", "X-Forwarded-For"],
            "logs": tunnel.logs(tunnel_log),
        },
    });

    let mut logs = serde_json::Map::new();
    let mut excluded = vec!["events".to_owned(), "http.stdlib".to_owned()];
    let mut default = serde_json::Map::new();
    default.insert(
        "encoder".to_owned(),
        visitor_filter(&[&VISITOR_FIELDS[..], &CONNECTION_FIELDS[..]].concat()),
    );
    if std::env::var_os(DEBUG_ENV).is_some() {
        default.insert("level".to_owned(), json!("DEBUG"));
    }
    for log in [http_log, https_log, tunnel_log] {
        let logger = format!("http.log.access.{log}");
        excluded.push(logger.clone());
        logs.insert(
            log.to_owned(),
            json!({"encoder": visitor_filter(&VISITOR_FIELDS), "include": [logger]}),
        );
    }
    if requests_logged {
        let logger = format!("http.log.access.{REQUESTS_LOGGER}");
        excluded.push(logger.clone());
        logs.insert(
            REQUESTS_LOGGER.to_owned(),
            json!({
                "writer": {
                    "output": "file",
                    "filename": format!("{INGRESS_RUNTIME_MOUNT}/{}", super::ACCESS_LOG),
                    "roll_size_mb": 10,
                    "roll_keep": 1,
                    "roll_gzip": false,
                    "mode": "0600",
                },
                "include": [logger],
            }),
        );
    }
    excluded.sort();
    default.insert("exclude".to_owned(), json!(excluded));
    logs.insert("default".to_owned(), default.into());

    let mut apps = serde_json::Map::new();
    apps.insert("http".to_owned(), json!({"servers": servers}));
    if !load_files.is_empty() {
        apps.insert(
            "tls".to_owned(),
            json!({"certificates": {"load_files": load_files}}),
        );
    }
    json!({
        // The daemon's own file is what a restart reads, so Caddy saves nothing itself.
        "admin": {"config": {"persist": false}},
        "logging": {"logs": logs},
        "apps": apps,
    })
}

/// Which listener a site serves on, which decides how it reads the visitor's scheme.
#[derive(Clone, Copy, Eq, PartialEq)]
enum Door {
    Public,
    /// The Tunnel door reaches this Machine's public routes on the origin socket and
    /// terminates TLS itself. It says what the visitor used in X-Forwarded-Proto, which
    /// defaults to https.
    Tunnel,
}

/// Where a site's access log goes.
enum Logger {
    /// The listener's own log, which leaves out who the visitor is.
    Default,
    /// The request file the daemon reads, which names the Service.
    Requests,
}

struct SiteRoutes {
    log_fields: Vec<Value>,
    /// Mutually exclusive `handle` routes, each matching one path.
    handles: Vec<Value>,
    answer: Vec<Value>,
    logger: Logger,
}

/// A site's answer and the facts its trace page reports, before its own `handle` routes.
struct SiteAnswer {
    log_fields: Vec<Value>,
    trace: Value,
    redirect: Option<Value>,
    login: Option<Value>,
    answer: Vec<Value>,
    logger: Logger,
}

impl SiteAnswer {
    /// A routed site that reports its Service and proxies to `endpoints`, or answers
    /// NOT_RUNNING when there are none.
    fn proxied(
        projection: &IngressProjection,
        site: &IngressSite,
        endpoints: &[IngressEndpoint],
        door: Door,
    ) -> Self {
        let mut answer = Self::published(projection, site, endpoints);
        if endpoints.is_empty() {
            answer.answer = vec![ErrorPage::NotRunning.route()];
        } else {
            answer.log_fields.push(log_append(
                "upstream",
                "{http.reverse_proxy.upstream.hostport}",
            ));
            answer.answer = strip_user_headers(site).into_iter().collect();
            if let Some(login) = site.login() {
                let login = LoginSite {
                    host: &site.hostname,
                    login,
                };
                answer.login = Some(login.reserved());
                answer.answer.push(json!({"handle": [login.check()]}));
            }
            answer
                .answer
                .push(json!({"handle": [reverse_proxy(endpoints, door)]}));
        }
        answer
    }

    fn published(
        projection: &IngressProjection,
        site: &IngressSite,
        endpoints: &[IngressEndpoint],
    ) -> Self {
        let owner = &site
            .publication
            .as_ref()
            .expect("a routed site has a publication")
            .owner;
        Self {
            log_fields: vec![
                log_append("namespace", owner.namespace.as_str()),
                log_append("service", owner.name.as_str()),
            ],
            trace: Trace::published(&projection.machine.id, projection.trace(owner), endpoints)
                .route(),
            redirect: None,
            login: None,
            answer: Vec::new(),
            logger: Logger::Requests,
        }
    }

    fn with(self, mut handles: Vec<Value>) -> SiteRoutes {
        handles.push(self.trace);
        handles.extend(self.redirect);
        handles.extend(self.login);
        SiteRoutes {
            log_fields: self.log_fields,
            handles,
            answer: self.answer,
            logger: self.logger,
        }
    }
}

/// The routes and the trace page of one public listener's site. The redirect's trace
/// reports the HTTPS route it sends visitors to, and an unrouted site publishes nothing, so
/// it answers like the catch-all.
fn answer(
    projection: &IngressProjection,
    site: &IngressSite,
    serve: Serve<'_>,
    handles: Vec<Value>,
    door: Door,
) -> SiteRoutes {
    let answer = match serve {
        Serve::Proxy(endpoints) => SiteAnswer::proxied(projection, site, endpoints, door),
        Serve::RedirectToHttps(endpoints) => {
            let mut answer = SiteAnswer::published(projection, site, endpoints);
            answer.redirect = Some(redirect_to_https());
            answer
        }
        Serve::Unrouted(Unrouted::NotDeployed) => SiteAnswer {
            log_fields: Vec::new(),
            trace: Trace::unpublished(&projection.machine.id).route(),
            redirect: None,
            login: None,
            answer: vec![ErrorPage::NotDeployed.route()],
            logger: Logger::Default,
        },
    };
    answer.with(handles)
}

fn plain_http_visitor() -> Value {
    json!({"header": {"X-Forwarded-Proto": ["http"]}})
}

/// The routes of one listener, and the hostnames that log to the request file.
struct Listener {
    door: Door,
    shared: Vec<Value>,
    sites: Vec<Value>,
    hosts: Vec<String>,
    requests: Vec<String>,
}

impl Listener {
    fn new(machine: &MachineId, door: Door) -> Self {
        let mut shared = vec![stamp_requests(machine), client_ip_route()];
        if door == Door::Tunnel {
            shared.push(json!({
                "match": [{"header": {"X-Forwarded-Proto": null}}],
                "handle": [{"handler": "headers", "request": {"set": {"X-Forwarded-Proto": ["https"]}}}],
            }));
        }
        shared.push(prepare_trace(
            (door == Door::Tunnel).then(plain_http_visitor),
        ));
        Self {
            door,
            shared,
            sites: Vec::new(),
            hosts: Vec::new(),
            requests: Vec::new(),
        }
    }

    fn routes(&self) -> Vec<Value> {
        [&self.shared[..], &self.sites[..]].concat()
    }

    /// Add a site for `host`, or the catch-all for `None`, which must come last.
    fn site(&mut self, host: Option<&str>, site: SiteRoutes) {
        let SiteRoutes {
            log_fields,
            mut handles,
            answer,
            logger,
        } = site;
        let mut routes = Vec::new();
        if !log_fields.is_empty() {
            routes.push(json!({"handle": log_fields}));
        }
        if self.door == Door::Tunnel {
            routes.push(json!({
                "match": [plain_http_visitor()],
                "handle": [redirect("https://{http.request.host}{http.request.uri}")],
            }));
        }
        // Caddy runs the first `handle` that matches, the longest path first.
        handles.sort_by_key(|handle| std::cmp::Reverse(handle_path_len(handle)));
        if handles.len() > 1 {
            for handle in handles.iter_mut().filter_map(Value::as_object_mut) {
                handle.insert("group".to_owned(), json!("handle"));
            }
        }
        routes.extend(handles);
        routes.extend(answer);
        let mut route = serde_json::Map::new();
        route.insert("handle".to_owned(), json!([subroute(routes)]));
        route.insert("terminal".to_owned(), json!(true));
        if let Some(host) = host {
            route.insert("match".to_owned(), json!([{"host": [host]}]));
            self.hosts.push(host.to_owned());
            if matches!(logger, Logger::Requests) {
                self.requests.push(host.to_owned());
            }
        }
        self.sites.push(route.into());
    }

    fn logs(&self, default: &str) -> Value {
        if self.requests.is_empty() {
            return json!({"default_logger_name": default});
        }
        let names = self
            .requests
            .iter()
            .map(|host| (host.clone(), json!([REQUESTS_LOGGER])))
            .collect::<serde_json::Map<_, _>>();
        json!({"default_logger_name": default, "logger_names": names})
    }
}

/// The length of a `handle` route's one path, 0 for a route matching any path.
fn handle_path_len(handle: &Value) -> usize {
    handle
        .pointer("/match/0/path/0")
        .and_then(Value::as_str)
        .map_or(0, str::len)
}

/// A `handle` route that answers `path` with this Machine's id.
fn verify_handle(path: &str, machine: &MachineId) -> Value {
    json!({
        "match": [{"path": [path]}],
        "handle": [subroute(vec![json!({"handle": [static_response(machine.as_str(), json!(200))]})])],
    })
}

/// Browsers cache a 308 forever by default; a short max-age lets a later http route take over.
fn redirect_to_https() -> Value {
    json!({"handle": [subroute(vec![json!({"handle": [
        headers_response(json!({"Cache-Control": ["max-age=300"]}), false),
        redirect("https://{http.request.host}{http.request.uri}"),
    ]})])]})
}

fn redirect(location: &str) -> Value {
    json!({"handler": "static_response", "status_code": 308, "headers": {"Location": [location]}})
}

/// Proxies to `endpoints`, which must not be empty.
fn reverse_proxy(endpoints: &[IngressEndpoint], door: Door) -> Value {
    // A trusted Cloudflare peer would pass its incoming X-Forwarded-* through; the app gets
    // only what Caddy vouches for, so trusting Cloudflare changes nothing but the client
    // address. Through the Tunnel door, the scheme is the one the door reported.
    let scheme = match door {
        Door::Public => "{http.request.scheme}",
        Door::Tunnel => "{http.request.header.X-Forwarded-Proto}",
    };
    json!({
        "handler": "reverse_proxy",
        "upstreams": endpoints
            .iter()
            .map(|endpoint| json!({"dial": ingress_upstream(endpoint.address, endpoint.port)}))
            .collect::<Vec<_>>(),
        "headers": {"request": {"set": {
            "X-Forwarded-For": ["{http.vars.client_ip}"],
            "X-Real-Ip": ["{http.vars.client_ip}"],
            "X-Forwarded-Host": ["{http.request.hostport}"],
            "X-Forwarded-Proto": [scheme],
        }}},
        // Prefer same-region upstreams when a Service spans Regions; otherwise a slow
        // upstream holds more requests open, so least_conn sends it fewer new ones.
        "load_balancing": {"selection_policy": selection_policy(endpoints), "retries": retries(endpoints.len())},
        // Passive health checking: an upstream failing max_fails requests within
        // fail_duration is skipped until they expire, so one stray error never ejects a
        // Service's only upstream.
        "health_checks": {"passive": {"fail_duration": nanos(Duration::from_secs(30)), "max_fails": MAX_FAILS}},
        // A powered-off upstream's Machine never answers the dial; give up fast and retry
        // another. A request sent on an idle kept-alive connection to it still waits about
        // 14s for retransmits. An upstream that accepts but never answers would keep its
        // share of traffic, since only an errored request counts toward max_fails. 60s
        // matches nginx and AWS ALB, under Cloudflare's 100s; SSE and websockets send their
        // headers at once, so streams outlive it.
        "transport": {
            "protocol": "http",
            "dial_timeout": nanos(Duration::from_millis(500)),
            "response_header_timeout": nanos(Duration::from_secs(60)),
        },
    })
}

const MAX_FAILS: usize = 2;
const LOCAL_REGION_WEIGHT: u32 = 100;
const REMOTE_REGION_WEIGHT: u32 = 1;

fn selection_policy(endpoints: &[IngressEndpoint]) -> Value {
    let has_local = endpoints.iter().any(|endpoint| endpoint.local_region);
    let has_remote = endpoints.iter().any(|endpoint| !endpoint.local_region);
    if has_local && has_remote {
        let weights: Vec<u32> = endpoints
            .iter()
            .map(|endpoint| {
                if endpoint.local_region {
                    LOCAL_REGION_WEIGHT
                } else {
                    REMOTE_REGION_WEIGHT
                }
            })
            .collect();
        json!({"policy": "weighted_round_robin", "weights": weights})
    } else {
        json!({"policy": "least_conn"})
    }
}

/// A fenced upstream refuses each dial at once and so holds no request, which `least_conn`
/// then prefers until passive health skips it after [`MAX_FAILS`] failures: `d` fenced
/// upstreams fail `MAX_FAILS·d` dials before one reaches a live copy.
fn retries(upstreams: usize) -> usize {
    (MAX_FAILS * upstreams.saturating_sub(1)).clamp(3, MAX_FAILS * ployz_core::FENCED_RETIREMENTS)
}

/// Caddy reads a bare number as nanoseconds.
fn nanos(duration: Duration) -> u64 {
    u64::try_from(duration.as_nanos()).expect("a timeout fits in u64 nanoseconds")
}

/// Each routed hostname with the upstreams it proxies to, e.g. `http://web.test=[10.0.0.1:8080]`.
fn route_summary(projection: &IngressProjection) -> String {
    let mut summary = String::new();
    for site in &projection.sites {
        for (protocol, scheme) in [(HttpProtocol::Http, "http"), (HttpProtocol::Https, "https")] {
            let Some(endpoints) = site.proxied(protocol) else {
                continue;
            };
            let upstreams = endpoints
                .iter()
                .map(|endpoint| ingress_upstream(endpoint.address, endpoint.port))
                .collect::<Vec<_>>()
                .join(" ");
            let _ = write!(summary, " {scheme}://{}=[{upstreams}]", site.hostname);
        }
    }
    summary
}

fn visitor_filter(fields: &[&str]) -> Value {
    json!({
        "format": "filter",
        "fields": fields
            .iter()
            .map(|field| ((*field).to_owned(), json!({"filter": "delete"})))
            .collect::<serde_json::Map<_, _>>(),
    })
}

pub(super) fn subroute(routes: Vec<Value>) -> Value {
    json!({"handler": "subroute", "routes": routes})
}

pub(super) fn static_response(body: &str, status: Value) -> Value {
    json!({"handler": "static_response", "status_code": status, "body": body})
}

pub(super) fn headers_response(set: Value, deferred: bool) -> Value {
    let response = if deferred {
        json!({"set": set, "deferred": true})
    } else {
        json!({"set": set})
    };
    json!({"handler": "headers", "response": response})
}

pub(super) fn log_append(key: &str, value: &str) -> Value {
    json!({"handler": "log_append", "key": key, "value": value})
}

#[cfg(test)]
#[expect(clippy::indexing_slicing, reason = "JSON fixture assertions")]
#[path = "../caddy_tests.rs"]
mod tests;
