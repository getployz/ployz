//! Spans of a call that arrived with a W3C `traceparent`, as a Deploy's runner sends on
//! every call, exported to this Server's Collector, which ships them to Cloud beside logs
//! and metrics. A call without one records nothing: the sampler keeps only spans under a
//! sampled remote parent, so a Server spends nothing on work no Deploy traced.
//!
//! The Collector runs only on a Machine connected to Cloud, so elsewhere an export is
//! refused and the spans are dropped. The standard `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT` or
//! `OTEL_EXPORTER_OTLP_ENDPOINT` in the daemon's environment sends them elsewhere instead.

use std::{future::Future, path::Path, pin::Pin, sync::OnceLock, time::Duration};

use opentelemetry::{Context, propagation::TextMapPropagator, trace::TracerProvider as _};
use opentelemetry_http::{HeaderExtractor, HeaderInjector};
use opentelemetry_otlp::{Protocol, WithExportConfig as _};
use opentelemetry_sdk::{
    Resource,
    propagation::TraceContextPropagator,
    trace::{Sampler, SdkTracerProvider},
};
use tracing::{Instrument as _, Span};
use tracing_opentelemetry::OpenTelemetrySpanExt as _;
use tracing_subscriber::{Layer, filter::filter_fn, registry::LookupSpan};

/// The target of every span this module exports; no other span leaves the Server.
pub(crate) const TARGET: &str = "ployz_trace";

const ENDPOINT: &str = "http://127.0.0.1:4320/v1/traces";
const EXPORT_TIMEOUT: Duration = Duration::from_secs(2);
const ENDPOINT_ENV: [&str; 2] = [
    "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT",
    "OTEL_EXPORTER_OTLP_ENDPOINT",
];

/// The exporter's provider, so the daemon can send what it still holds before it exits.
static PROVIDER: OnceLock<SdkTracerProvider> = OnceLock::new();

/// Send the spans still buffered, as the daemon exits: an enroll's span would otherwise be
/// lost to the restart it asks for, leaving the joiner's spans after it without a parent.
pub fn flush() {
    if let Some(provider) = PROVIDER.get() {
        let _ = provider.force_flush();
    }
}

/// The layer exporting this module's spans, or none when an `OTEL_*` endpoint the daemon
/// was given doesn't parse, which the journal says once.
pub fn layer<S>() -> Option<impl Layer<S> + Send + Sync>
where
    S: tracing::Subscriber + for<'span> LookupSpan<'span> + Send + Sync,
{
    let configured = ENDPOINT_ENV
        .iter()
        .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()));
    // The blocking client panics when built on an async runtime's thread.
    let built = std::thread::spawn(move || {
        ployz_core::ensure_tls_provider();
        let builder = opentelemetry_otlp::SpanExporter::builder()
            .with_http()
            .with_protocol(Protocol::HttpBinary)
            .with_timeout(EXPORT_TIMEOUT);
        if configured {
            builder.build()
        } else {
            builder.with_endpoint(ENDPOINT).build()
        }
    })
    .join()
    .expect("the exporter thread does not panic");
    let exporter = match built {
        Ok(exporter) => exporter,
        Err(error) => {
            eprintln!("ployzd exports no spans: {error}");
            return None;
        }
    };
    let provider = SdkTracerProvider::builder()
        .with_batch_exporter(exporter)
        .with_sampler(Sampler::ParentBased(Box::new(Sampler::AlwaysOff)))
        .with_resource(
            Resource::builder_empty()
                .with_service_name("ployzd")
                .build(),
        )
        .build();
    let tracer = provider.tracer("ployzd");
    let _ = PROVIDER.set(provider);
    Some(
        tracing_opentelemetry::layer()
            .with_tracer(tracer)
            .with_location(false)
            .with_threads(false)
            .with_target(false)
            .with_tracked_inactivity(false)
            .with_filter(filter_fn(|metadata| metadata.target() == TARGET)),
    )
}

/// Whether `metadata` is one of this module's spans, which the journal never prints.
pub(crate) fn exported(metadata: &tracing::Metadata<'_>) -> bool {
    metadata.target() == TARGET
}

/// The trace `headers` carry, or an empty context when they carry none.
fn extract(headers: &http::HeaderMap) -> Context {
    TraceContextPropagator::new().extract(&HeaderExtractor(headers))
}

/// Replaces `headers`' `traceparent` with the current span's, so the next hop is its child.
pub(crate) fn inject(headers: &mut http::HeaderMap) {
    TraceContextPropagator::new()
        .inject_context(&Span::current().context(), &mut HeaderInjector(headers));
}

/// The span of one RPC on this Server, under the caller's trace. Untraced when the call
/// carries no `traceparent`.
pub(crate) fn rpc(headers: &http::HeaderMap, path: &str, server: ployz_core::MachineId) -> Span {
    let span = tracing::info_span!(
        target: TARGET,
        "rpc",
        otel.name = path.rsplit('/').next().unwrap_or(path),
        rpc.path = path,
        ployz.server = %server,
    );
    let parent = extract(headers);
    // A context without a remote span leaves the span a root, which the sampler drops.
    let _ = span.set_parent(parent);
    span
}

/// Where an enroll keeps its caller's trace for the join that runs after the restart.
const JOIN_TRACE: &str = "join.traceparent";

/// Keep the current span's trace for the join this Machine starts, so the catch-up that
/// runs after enroll restarts the daemon joins the trace of the add that enrolled it. An
/// untraced enroll keeps none.
pub(crate) fn keep_join_trace(data_dir: &Path) {
    let mut headers = http::HeaderMap::new();
    inject(&mut headers);
    match headers
        .get("traceparent")
        .and_then(|parent| parent.to_str().ok())
    {
        Some(parent) => {
            if let Err(error) = std::fs::write(data_dir.join(JOIN_TRACE), parent) {
                tracing::warn!(%error, "the join's trace was not kept");
            }
        }
        None => forget_join_trace(data_dir),
    }
}

/// The span of this Machine's join after its enroll, under the trace the enroll kept, and
/// untraced when it kept none. A finished join forgets the trace.
pub(crate) fn join(data_dir: &Path) -> Span {
    let span = tracing::info_span!(target: TARGET, "join");
    if let Ok(parent) = std::fs::read_to_string(data_dir.join(JOIN_TRACE))
        && let Ok(parent) = parent.trim().parse()
    {
        let mut headers = http::HeaderMap::new();
        headers.insert("traceparent", parent);
        let _ = span.set_parent(extract(&headers));
    }
    span
}

/// Forget the trace a finished join kept.
pub(crate) fn forget_join_trace(data_dir: &Path) {
    let _ = std::fs::remove_file(data_dir.join(JOIN_TRACE));
}

/// One Docker Engine call, timed under the current span. Boxed at once, so a container
/// change's deep futures hold a pointer rather than another copy of the call.
pub(crate) fn docker<'call, T: 'call>(
    operation: &'static str,
    call: impl Future<Output = T> + Send + 'call,
) -> Pin<Box<dyn Future<Output = T> + Send + 'call>> {
    let span = tracing::info_span!(
        target: TARGET,
        "docker",
        otel.name = format!("docker.{operation}"),
        docker.operation = operation,
    );
    Box::pin(
        async move {
            crate::faults::slow(crate::faults::Slow::Docker).await;
            call.await
        }
        .instrument(span),
    )
}
