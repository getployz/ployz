//! The public trace page at `/.well-known/ployz/trace` and the `ployz-*` response headers.
//!
//! Caddy answers the page itself. Facts known at render time are written into the page;
//! everything about the request stays a Caddy placeholder, so a request never reloads Caddy.

use ployz_core::{CLOUDFLARE_RANGES, MachineId};
use serde_json::{Value, json};

use super::{headers_response, static_response, subroute};
use crate::ingress::{
    error_page::ErrorPage, projection::IngressEndpoint, publication_trace::PublicationTrace,
};

/// Path the trace page answers on every routed hostname.
pub(crate) const TRACE_PATH: &str = "/.well-known/ployz/trace";

/// One line of the page. Keys are only ever appended, so readers can rely on the order.
struct TraceField {
    key: &'static str,
    value: Fact,
    cloudflare_only: bool,
}

/// Where a line's value comes from: a fact the projection knows, or a Caddy placeholder.
enum Fact {
    Server,
    Deploy,
    Replicas,
    Status,
    Placeholder(&'static str),
}

const fn field(key: &'static str, value: Fact) -> TraceField {
    TraceField {
        key,
        value,
        cloudflare_only: false,
    }
}

const fn cloudflare(key: &'static str, value: Fact) -> TraceField {
    TraceField {
        key,
        value,
        cloudflare_only: true,
    }
}

/// The page's schema. Both the direct and the Cloudflare body walk it.
const TRACE_FIELDS: &[TraceField] = &[
    field("server", Fact::Server),
    field("deploy", Fact::Deploy),
    field("replicas", Fact::Replicas),
    field("status", Fact::Status),
    field("ip", Fact::Placeholder("{http.request.remote.host}")),
    field("http", Fact::Placeholder("{http.request.proto}")),
    field("tls", Fact::Placeholder("{ployz_trace_tls}")),
    field("sni", Fact::Placeholder("{ployz_trace_sni}")),
    field("request_id", Fact::Placeholder("{http.request.uuid}")),
    field("ts", Fact::Placeholder("{time.now.unix}")),
    cloudflare("via", Fact::Placeholder("cloudflare")),
    cloudflare("cf_ray", Fact::Placeholder("{ployz_trace_ray}")),
    cloudflare("client_ip", Fact::Placeholder("{http.vars.client_ip}")),
];

/// What a routed hostname's trace page reports as `status`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum TraceStatus {
    /// This Server's Caddy has at least one endpoint for the hostname.
    Ok,
    /// The page the hostname answers with: NOT_RUNNING when it is published here but has no
    /// endpoint to proxy to, NOT_DEPLOYED when nothing is published for it on this Server.
    Failing(ErrorPage),
}

impl TraceStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Failing(page) => page.as_str(),
        }
    }
}

/// The facts one site's trace page reports.
pub(super) struct Trace<'a> {
    machine: &'a MachineId,
    deploy: String,
    replicas: String,
    status: TraceStatus,
}

impl<'a> Trace<'a> {
    /// The page of a site that answers nothing published.
    pub(super) fn unpublished(machine: &'a MachineId) -> Self {
        Self {
            machine,
            deploy: String::new(),
            replicas: String::new(),
            status: TraceStatus::Failing(ErrorPage::NotDeployed),
        }
    }

    /// The page of a published site proxying to `endpoints`.
    pub(super) fn published(
        machine: &'a MachineId,
        trace: &PublicationTrace,
        endpoints: &[IngressEndpoint],
    ) -> Self {
        Self {
            machine,
            deploy: trace
                .deploy
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_default(),
            replicas: trace
                .placement
                .iter()
                .map(|(machine, count)| format!("{machine}:{count}"))
                .collect::<Vec<_>>()
                .join(","),
            status: if endpoints.is_empty() {
                TraceStatus::Failing(ErrorPage::NotRunning)
            } else {
                TraceStatus::Ok
            },
        }
    }

    /// The `handle` route that answers the page.
    pub(super) fn route(&self) -> Value {
        // Values that reach the page from the request are matched whole, or left empty.
        let prepare = [
            map(
                "http.request.tls.version",
                "ployz_trace_tls",
                "tls[0-9]+[.][0-9]+",
            ),
            map(
                "http.request.tls.server_name",
                "ployz_trace_sni",
                "[A-Za-z0-9._:-]+",
            ),
            map(
                "http.request.header.Cf-Ray",
                "ployz_trace_ray",
                "[0-9A-Fa-f]{16,32}-[A-Z]{3}",
            ),
            headers_response(
                json!({"Content-Type": ["text/plain; charset=utf-8"]}),
                false,
            ),
            headers_response(json!({"Cache-Control": ["no-store"]}), false),
        ];
        let body = |cloudflare| {
            subroute(vec![
                json!({"handle": [static_response(&self.body(cloudflare), json!(200))]}),
            ])
        };
        json!({
            "match": [{"method": ["GET"], "path": [TRACE_PATH]}],
            "handle": [subroute(vec![
                json!({"handle": prepare}),
                json!({
                    "group": "trace",
                    "match": [{"remote_ip": {"ranges": CLOUDFLARE_RANGES}}],
                    "handle": [body(true)],
                }),
                json!({"group": "trace", "handle": [body(false)]}),
            ])],
        })
    }

    /// One body: a line per field, each ending in a newline.
    fn body(&self, cloudflare: bool) -> String {
        TRACE_FIELDS
            .iter()
            .filter(|field| cloudflare || !field.cloudflare_only)
            .map(|field| {
                let value = match field.value {
                    Fact::Server => self.machine.as_str(),
                    Fact::Deploy => &self.deploy,
                    Fact::Replicas => &self.replicas,
                    Fact::Status => self.status.as_str(),
                    Fact::Placeholder(placeholder) => placeholder,
                };
                format!("{}={value}\n", field.key)
            })
            .collect()
    }
}

fn map(source: &str, destination: &str, pattern: &str) -> Value {
    json!({
        "handler": "map",
        "source": format!("{{{source}}}"),
        "destinations": [format!("{{{destination}}}")],
        "mappings": [{"input_regexp": format!("^({pattern})$"), "outputs": ["${1}"]}],
        "defaults": [""],
    })
}

/// The handlers of a site's first route: the `ployz-server` and `ployz-request-id`
/// headers, deferred so they replace any same-named header an app sends, after the
/// access log's `request_id`.
pub(super) fn header_handlers(machine: &MachineId, appends: Vec<Value>) -> Vec<Value> {
    let mut handlers = vec![super::log_append("request_id", "{http.request.uuid}")];
    handlers.extend(appends);
    handlers.push(ployz_headers(machine));
    handlers
}

pub(in crate::ingress) fn ployz_headers(machine: &MachineId) -> Value {
    headers_response(
        json!({
            "Ployz-Server": [machine.as_str()],
            "Ployz-Request-Id": ["{http.request.uuid}"],
        }),
        true,
    )
}

/// Cloudflare refuses a request that already carries CF-Connecting-IP, so an app that
/// forwards its headers to a site behind Cloudflare would fail. Only a trusted peer's
/// header goes through.
pub(super) fn client_ip_route() -> Value {
    json!({
        "match": [{"not": [{"vars": {"trusted_proxy": ["true"]}}]}],
        "handle": [{"handler": "headers", "request": {"delete": ["CF-Connecting-IP"]}}],
    })
}
