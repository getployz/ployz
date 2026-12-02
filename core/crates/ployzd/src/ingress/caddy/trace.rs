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

    /// The `handle` route that answers the page. Its listener's [`prelude`] has already
    /// read the request.
    pub(super) fn route(&self) -> Value {
        json!({
            "match": [{"method": ["GET"], "path": [TRACE_PATH]}],
            "handle": [static_response(&self.body(), json!(200))],
        })
    }

    /// The facts, then each request line, then the Cloudflare lines the prelude filled in.
    fn body(&self) -> String {
        let body: String = TRACE_FIELDS
            .iter()
            .filter(|field| !field.cloudflare_only)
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
            .collect();
        body + "{http.vars." + CLOUDFLARE_LINES + "}"
    }
}

/// The variable a trace page's last lines come from: empty, or the Cloudflare lines.
pub(super) const CLOUDFLARE_LINES: &str = "ployz_trace_cloudflare";

/// What every trace page on a listener shares, run once ahead of its sites: request values
/// matched whole or left empty, the page's headers, and the Cloudflare lines for a
/// Cloudflare peer. Per site this cost a reload a regex compile and a range parse each.
pub(super) fn prelude() -> Value {
    let cloudflare_lines: String = TRACE_FIELDS
        .iter()
        .filter(|field| field.cloudflare_only)
        .map(|field| {
            let Fact::Placeholder(value) = field.value else {
                unreachable!("Cloudflare lines are request values")
            };
            format!("{}={value}\n", field.key)
        })
        .collect();
    json!({
        "match": [{"method": ["GET"], "path": [TRACE_PATH]}],
        "handle": [
            map("http.request.tls.version", "ployz_trace_tls", "tls[0-9]+[.][0-9]+"),
            map("http.request.tls.server_name", "ployz_trace_sni", "[A-Za-z0-9._:-]+"),
            map("http.request.header.Cf-Ray", "ployz_trace_ray", "[0-9A-Fa-f]{16,32}-[A-Z]{3}"),
            headers_response(json!({"Content-Type": ["text/plain; charset=utf-8"]}), false),
            headers_response(json!({"Cache-Control": ["no-store"]}), false),
            {"handler": "vars", CLOUDFLARE_LINES: ""},
            subroute(vec![json!({
                "match": [{"remote_ip": {"ranges": CLOUDFLARE_RANGES}}],
                "handle": [{"handler": "vars", CLOUDFLARE_LINES: cloudflare_lines}],
            })]),
        ],
    })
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

/// A listener's first route: the access log's `request_id`, then the `ployz-server` and
/// `ployz-request-id` headers, deferred so they replace any same-named header an app sends.
pub(super) fn shared_handlers(machine: &MachineId) -> Value {
    json!({"handle": [super::log_append("request_id", "{http.request.uuid}"), ployz_headers(machine)]})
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
