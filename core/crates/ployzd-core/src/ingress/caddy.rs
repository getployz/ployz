//! Caddy's JSON config for one projection, and the admin that loads it.
//!
//! The HTTPS listener stays off until this Server holds certificates: a hostname published
//! over HTTPS answers nothing on 443 and is never proxied in plain HTTP. The Tunnel door
//! terminates TLS itself, so it still reaches the HTTPS route.

use ployz_core::{
    CLOUDFLARE_RANGES, HOSTNAME_VERIFY_PATH, INGRESS_RUNTIME_MOUNT, INGRESS_VERIFY_PATH, MachineId,
    ingress_upstream, tunnel_origin_listener,
};
use reqwest::{Client, StatusCode, header};
use serde_json::{Value, json};
use std::{io, path::Path, time::Duration};
use thiserror::Error;

use super::{
    error_page::{ErrorPage, errors_route},
    projection::{IngressEndpoint, IngressProjection, IngressSite, prepare_directory},
};
use crate::filesystem::{atomic_write, set_ployz_group};

mod login;
mod trace;

use login::{LoginSite, strip_user_headers};
pub(super) use trace::ployz_headers;
use trace::{Trace, client_ip_route, prepare_trace, stamp_requests};

/// Where a starting Caddy reads its config, under the daemon's `data_dir`.
pub(super) const CONFIG_FILE: &str = "ingress/caddy/caddy.json";
/// Caddy's admin socket, under the daemon's `run_dir`.
pub(super) const ADMIN_SOCKET: &str = "ingress/caddy/admin.sock";
/// Where the Tunnel door's origin socket lives, under the daemon's `run_dir`.
pub(super) const TUNNEL_DIR: &str = "ingress/tunnel";
/// Request fields that name the visitor. Every header goes, since any of them can carry an address.
const VISITOR_FIELDS: [&str; 3] = ["request>remote_ip", "request>client_ip", "request>headers"];
/// Fields Caddy's debug logs put the client address in outside any request.
const CONNECTION_FIELDS: [&str; 3] = ["remote_ip", "remote", "client_ip"];
const ADMIN_TIMEOUT: Duration = Duration::from_secs(5);
const MARKER_PATH: &str = "/config/apps/http/@id";
const REQUESTS_LOGGER: &str = "ployz_requests";

#[derive(Debug, Error)]
pub(crate) enum Error {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Http(#[from] reqwest::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    /// Caddy refused the load and still serves what it had.
    #[error("{0}")]
    Admin(String),
    #[error("Caddy's config changed while the load was sent")]
    Superseded,
    #[error("{0}")]
    Unconfirmed(&'static str),
}

/// The `@id` one load carries in Caddy's HTTP app. Caddy keeps it in the config it runs,
/// and the file a restart reads carries the same one, so reading it back names the load
/// Caddy serves.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Marker(String);

impl Marker {
    pub(crate) fn fresh() -> Self {
        Self(format!("ployz-load-{:016x}", fastrand::u64(..)))
    }
}

pub(super) struct Admin {
    client: Client,
    socket: std::path::PathBuf,
}

impl Admin {
    pub(super) fn new(socket: std::path::PathBuf) -> io::Result<Self> {
        let client = ployz_core::http_client_builder()
            .timeout(ADMIN_TIMEOUT)
            // Caddy closes its previous admin server after `POST /config/`, so dial fresh.
            .pool_max_idle_per_host(0)
            .unix_socket(socket.as_path())
            .build()
            .map_err(io::Error::other)?;
        Ok(Self { client, socket })
    }

    /// Whether anything listens on the admin socket.
    pub(super) async fn listening(&self) -> io::Result<bool> {
        let dial = tokio::net::UnixStream::connect(&self.socket);
        match tokio::time::timeout(Duration::from_secs(1), dial).await? {
            Ok(_) => Ok(true),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) =>
            {
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }

    /// Posts to `/config/` with the running config's ETag in `If-Match`, so a load whose
    /// answer was lost and lands after a newer one is refused.
    pub(super) async fn load(&self, config: &str) -> Result<(), Error> {
        let current = self.client.get("http://localhost/config/").send().await?;
        let etag = current.headers().get(header::ETAG).cloned();
        body(current).await?;
        let etag = etag.ok_or(Error::Unconfirmed(
            "Caddy's admin gave no ETag for its config",
        ))?;
        let response = self
            .client
            .post("http://localhost/config/")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::IF_MATCH, etag)
            .body(config.to_owned())
            .send()
            .await?;
        if response.status() == StatusCode::PRECONDITION_FAILED {
            return Err(Error::Superseded);
        }
        body(response).await?;
        Ok(())
    }

    pub(super) async fn marker(&self) -> Result<Option<Marker>, Error> {
        let response = self
            .client
            .get(format!("http://localhost{MARKER_PATH}"))
            .send()
            .await?;
        // Caddy answers 400 for a path its config lacks.
        if response.status() == StatusCode::BAD_REQUEST {
            return Ok(None);
        }
        Ok(serde_json::from_str::<Option<String>>(&body(response).await?)?.map(Marker))
    }

    /// The marker after a load. Caddy swaps its admin listener after `POST /config/`, so
    /// one transport error is read again.
    pub(super) async fn marker_after(&self) -> Option<Marker> {
        for attempt in 0..2 {
            match self.marker().await {
                Ok(marker) => return marker,
                Err(Error::Http(_)) if attempt == 0 => {}
                Err(_) => return None,
            }
        }
        None
    }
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

/// Write the config a starting Caddy reads, atomically, so a crash leaves the old one.
pub(super) fn write_config(path: &Path, config: &str) -> io::Result<()> {
    let directory = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "config file has no parent"))?;
    prepare_directory(directory)?;
    atomic_write(path, config.as_bytes(), 0o640)?;
    set_ployz_group(path)
}

/// The config for `projection` under `marker`, or a config that listens nowhere for `None`.
pub(super) fn render(projection: Option<&IngressProjection>, marker: &Marker) -> String {
    let mut config = projection.map_or_else(
        || json!({"admin": {"config": {"persist": false}}, "apps": {"http": {"servers": {}}}}),
        config,
    );
    if let Some(http) = config
        .pointer_mut("/apps/http")
        .and_then(Value::as_object_mut)
    {
        http.insert("@id".to_owned(), json!(marker.0));
    }
    config.to_string()
}

fn config(projection: &IngressProjection) -> Value {
    let machine = &projection.machine.id;
    // Most specific hostname first, as Caddy's Caddyfile adapter ordered sites.
    let mut sites: Vec<&IngressSite> = projection.sites.iter().collect();
    sites.sort_by_key(|site| std::cmp::Reverse(site.hostname.as_str().len()));

    let mut http = Listener::new(machine, Door::Public);
    let mut tunnel = Listener::new(machine, Door::Tunnel);
    let hostname_verify = verify_handle(HOSTNAME_VERIFY_PATH, machine);
    for site in &sites {
        let host = site.hostname.as_str();
        if let Some(endpoints) = site.http() {
            let answer = SiteAnswer::proxied(projection, site, endpoints, Door::Public);
            http.site(Some(host), answer.with(vec![hostname_verify.clone()]));
        }
        if let Some(endpoints) = site.door() {
            let answer = SiteAnswer::proxied(projection, site, endpoints, Door::Tunnel);
            tunnel.site(Some(host), answer.with(vec![hostname_verify.clone()]));
        }
    }
    let unpublished = Trace::unpublished(machine);
    http.site(
        None,
        SiteRoutes {
            log_fields: Vec::new(),
            handles: vec![
                verify_handle(INGRESS_VERIFY_PATH, machine),
                hostname_verify.clone(),
                unpublished.route(),
            ],
            answer: vec![ErrorPage::NotDeployed.route()],
            logger: Logger::Default,
        },
    );
    // The socket serves nothing else, so a Host header a tunnel's route sets reaches only a
    // route this Server publishes.
    tunnel.site(
        None,
        SiteRoutes {
            log_fields: Vec::new(),
            handles: vec![hostname_verify, unpublished.route()],
            answer: vec![ErrorPage::NotDeployed.route()],
            logger: Logger::Default,
        },
    );

    let errors = json!({"routes": [errors_route(machine)]});
    let cloudflare = json!({"source": "static", "ranges": CLOUDFLARE_RANGES});
    // Named as Caddy's Caddyfile adapter named them, so logs and metrics keep their labels.
    let (http_log, tunnel_log) = ("log0", "log2");
    let tunnel_automatic = if tunnel.hosts.is_empty() {
        json!({"disable": true})
    } else {
        json!({"disable": true, "skip": tunnel.hosts})
    };
    let servers = json!({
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
    logs.insert(
        "default".to_owned(),
        json!({"encoder": visitor_filter(&[&VISITOR_FIELDS[..], &CONNECTION_FIELDS[..]].concat())}),
    );
    for log in [http_log, tunnel_log] {
        let logger = format!("http.log.access.{log}");
        excluded.push(logger.clone());
        logs.insert(
            log.to_owned(),
            json!({"encoder": visitor_filter(&VISITOR_FIELDS), "include": [logger]}),
        );
    }
    if !(http.requests.is_empty() && tunnel.requests.is_empty()) {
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
    if let Some(default) = logs.get_mut("default").and_then(Value::as_object_mut) {
        default.insert("exclude".to_owned(), json!(excluded));
    }
    json!({
        // The daemon's own file is what a restart reads, so Caddy saves nothing itself.
        "admin": {"config": {"persist": false}},
        "logging": {"logs": logs},
        "apps": {"http": {"servers": servers}},
    })
}

/// Which listener a site serves on, which decides how it reads the visitor's scheme.
#[derive(Clone, Copy, Eq, PartialEq)]
enum Door {
    Public,
    /// The Tunnel door terminates TLS and says what the visitor used in X-Forwarded-Proto.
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

struct SiteAnswer {
    log_fields: Vec<Value>,
    trace: Value,
    login: Option<Value>,
    answer: Vec<Value>,
}

impl SiteAnswer {
    /// A routed site that proxies to `endpoints`, or answers NOT_RUNNING without any.
    fn proxied(
        projection: &IngressProjection,
        site: &IngressSite,
        endpoints: &[IngressEndpoint],
        door: Door,
    ) -> Self {
        let owner = &site
            .publication
            .as_ref()
            .expect("a routed site has a publication")
            .owner;
        let mut log_fields = vec![
            log_append("namespace", owner.namespace.as_str()),
            log_append("service", owner.name.as_str()),
        ];
        let trace =
            Trace::published(&projection.machine.id, projection.trace(owner), endpoints).route();
        if endpoints.is_empty() {
            return Self {
                log_fields,
                trace,
                login: None,
                answer: vec![ErrorPage::NotRunning.route()],
            };
        }
        log_fields.push(log_append(
            "upstream",
            "{http.reverse_proxy.upstream.hostport}",
        ));
        let mut answer: Vec<Value> = strip_user_headers(site).into_iter().collect();
        let mut login = None;
        if let Some(gate) = site.login() {
            let gate = LoginSite {
                host: &site.hostname,
                login: gate,
            };
            login = Some(gate.reserved());
            answer.push(json!({"handle": [gate.check()]}));
        }
        answer.push(json!({"handle": [reverse_proxy(endpoints, door)]}));
        Self {
            log_fields,
            trace,
            login,
            answer,
        }
    }

    fn with(self, mut handles: Vec<Value>) -> SiteRoutes {
        handles.push(self.trace);
        handles.extend(self.login);
        SiteRoutes {
            log_fields: self.log_fields,
            handles,
            answer: self.answer,
            logger: Logger::Requests,
        }
    }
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

fn redirect(location: &str) -> Value {
    json!({"handler": "static_response", "status_code": 308, "headers": {"Location": [location]}})
}

/// Proxies to `endpoints`, which must not be empty.
fn reverse_proxy(endpoints: &[IngressEndpoint], door: Door) -> Value {
    // The app gets only the X-Forwarded-* Caddy vouches for. Through the Tunnel door, the
    // scheme is the one the door reported.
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
        // Prefer same-region upstreams when a Service spans Regions; otherwise least_conn.
        "load_balancing": {"selection_policy": selection_policy(endpoints), "retries": retries(endpoints.len())},
        // An upstream failing max_fails requests within fail_duration is skipped until they
        // expire, so one stray error never ejects a Service's only upstream.
        "health_checks": {"passive": {"fail_duration": nanos(Duration::from_secs(30)), "max_fails": MAX_FAILS}},
        // A powered-off upstream never answers the dial; give up fast and retry another.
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

/// `d` fenced upstreams fail `MAX_FAILS·d` dials before one reaches a live copy.
fn retries(upstreams: usize) -> usize {
    (MAX_FAILS * upstreams.saturating_sub(1)).clamp(3, MAX_FAILS * ployz_core::FENCED_RETIREMENTS)
}

/// Caddy reads a bare number as nanoseconds.
fn nanos(duration: Duration) -> u64 {
    u64::try_from(duration.as_nanos()).expect("a timeout fits in u64 nanoseconds")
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
