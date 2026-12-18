//! Spans of a `server add` and of a Deploy's run, sent over OTLP to the endpoint the
//! standard `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT` or `OTEL_EXPORTER_OTLP_ENDPOINT` names.
//! Without one nothing is recorded. A call to a Server or to Cloud made under one of these
//! spans carries its `traceparent`, so the entry's, the joiner's and Cloud's spans join the
//! trace. The CLI exports a `server add`; Cloud's runner, through the SDK, exports each Deploy
//! it runs.

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::OnceLock;

use opentelemetry::propagation::TextMapPropagator as _;
use opentelemetry::trace::{SpanId, TraceContextExt as _, TraceId, TracerProvider as _};
use opentelemetry_otlp::{Protocol, WithExportConfig as _};
use opentelemetry_sdk::trace::{IdGenerator, RandomIdGenerator};
use opentelemetry_sdk::{Resource, propagation::TraceContextPropagator, trace::SdkTracerProvider};
use tracing::Span;
use tracing_opentelemetry::OpenTelemetrySpanExt as _;
use tracing_subscriber::{
    Layer, filter::filter_fn, layer::SubscriberExt as _, registry::LookupSpan,
};

/// The target of every span this module exports; no other span leaves the process.
pub const TARGET: &str = "ployz_trace";

/// `span`, when the current span is exported, else a disabled one, so a step nobody
/// traces records nothing.
pub fn under_current(span: impl FnOnce() -> Span) -> Span {
    if Span::current().is_none() {
        return Span::none();
    }
    span()
}

const ENDPOINT_ENV: [&str; 2] = [
    "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT",
    "OTEL_EXPORTER_OTLP_ENDPOINT",
];

/// The exporter's provider, once a layer was built.
static PROVIDER: OnceLock<SdkTracerProvider> = OnceLock::new();

/// Spans going out until dropped, which sends the ones still buffered.
pub struct Exporting(SdkTracerProvider);

impl Drop for Exporting {
    fn drop(&mut self) {
        let _ = self.0.shutdown();
    }
}

/// Start exporting this process's spans, when the environment names an endpoint. Call it
/// outside an async runtime: the exporter's blocking client panics when built on one.
pub fn export() -> Option<Exporting> {
    let Some(layer) = layer("ployz") else {
        if configured() {
            crate::ui::warn(
                "No trace is exported: OTEL_EXPORTER_OTLP_ENDPOINT or OTEL_EXPORTER_OTLP_TRACES_ENDPOINT isn't a usable endpoint.",
            );
        }
        return None;
    };
    tracing::subscriber::set_global_default(tracing_subscriber::registry().with(layer)).ok()?;
    PROVIDER.get().cloned().map(Exporting)
}

/// The layer exporting this module's spans as `service`, when the environment names an
/// endpoint that parses. Builds one exporter per process.
pub fn layer<S>(service: &'static str) -> Option<impl Layer<S> + Send + Sync>
where
    S: tracing::Subscriber + for<'span> LookupSpan<'span> + Send + Sync,
{
    if !configured() {
        return None;
    }
    ployz_connect::trace::set_traceparent_hook(traceparent);
    let provider = match PROVIDER.get() {
        Some(provider) => provider.clone(),
        None => {
            // The blocking client panics when built on an async runtime's thread.
            let built = std::thread::spawn(|| {
                ployz_core::ensure_tls_provider();
                opentelemetry_otlp::SpanExporter::builder()
                    .with_http()
                    .with_protocol(Protocol::HttpBinary)
                    .build()
            })
            .join()
            .ok()?;
            let exporter = built.ok()?;
            let provider = SdkTracerProvider::builder()
                .with_batch_exporter(exporter)
                .with_id_generator(Ids::default())
                .with_resource(Resource::builder_empty().with_service_name(service).build())
                .build();
            PROVIDER.get_or_init(|| provider).clone()
        }
    };
    Some(
        tracing_opentelemetry::layer()
            .with_tracer(provider.tracer("ployz"))
            .with_location(false)
            .with_threads(false)
            .with_target(false)
            .with_tracked_inactivity(false)
            .with_filter(filter_fn(|metadata| metadata.target() == TARGET)),
    )
}

/// Whether the environment names an OTLP endpoint.
fn configured() -> bool {
    ENDPOINT_ENV
        .iter()
        .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()))
}

/// One step of a `server add`'s trace, under the current span.
pub fn phase(name: &'static str) -> Span {
    tracing::info_span!(
        target: TARGET,
        "phase",
        otel.name = name,
        ployz.server = tracing::field::Empty,
    )
}

/// The current span's W3C `traceparent`, or None outside an exported span.
#[must_use]
pub fn traceparent() -> Option<String> {
    let context = Span::current().context();
    if !context.span().span_context().is_sampled() {
        return None;
    }
    let mut carrier = HashMap::new();
    TraceContextPropagator::new().inject_context(&context, &mut carrier);
    carrier.remove("traceparent")
}

thread_local! {
    /// The ids the next span started on this thread takes, set only while [`run`] starts
    /// its root.
    static ROOT: Cell<Option<(TraceId, SpanId)>> = const { Cell::new(None) };
}

/// Random ids, except for a Deploy run's root, which takes its Deployment's trace id.
#[derive(Debug, Default)]
struct Ids(RandomIdGenerator);

impl IdGenerator for Ids {
    fn new_trace_id(&self) -> TraceId {
        ROOT.get()
            .map_or_else(|| self.0.new_trace_id(), |(trace, _)| trace)
    }

    fn new_span_id(&self) -> SpanId {
        ROOT.get()
            .map_or_else(|| self.0.new_span_id(), |(_, span)| span)
    }
}

/// The root of one runner's attempt at a Deployment.
pub struct Run {
    pub span: Span,
    /// The root's `traceparent`, which a call made outside any exported span carries, so
    /// a Server's span of the run hangs off the root even when nothing here exports.
    pub traceparent: String,
}

/// The root span of a runner's attempt at the Deployment whose trace id is `trace_id`: 32
/// lowercase hex digits. Every attempt has its own root span id.
pub fn run(trace_id: &str, deployment: &str) -> Run {
    ployz_connect::trace::set_traceparent_hook(traceparent);
    let root = RandomIdGenerator::default().new_span_id();
    let span = tracing::info_span!(
        target: TARGET,
        parent: None,
        "deploy",
        ployz.deployment = deployment,
    );
    if let Ok(trace) = TraceId::from_hex(trace_id) {
        ROOT.set(Some((trace, root)));
        // Starts the span now, on this thread, so it takes the ids just set.
        let _ = span.context();
        ROOT.set(None);
    }
    Run {
        span,
        traceparent: format!("00-{trace_id}-{root}-01"),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use opentelemetry_sdk::error::OTelSdkResult;
    use opentelemetry_sdk::trace::{SpanData, SpanExporter};

    use super::*;

    #[derive(Clone, Debug, Default)]
    struct Kept(Arc<Mutex<Vec<SpanData>>>);

    impl SpanExporter for Kept {
        async fn export(&self, batch: Vec<SpanData>) -> OTelSdkResult {
            self.0.lock().unwrap().extend(batch);
            Ok(())
        }
    }

    #[test]
    fn a_run_roots_its_deployments_trace_and_calls_hang_off_it() {
        let kept = Kept::default();
        let provider = SdkTracerProvider::builder()
            .with_simple_exporter(kept.clone())
            .with_id_generator(Ids::default())
            .build();
        let layer = tracing_opentelemetry::layer()
            .with_tracer(provider.tracer("test"))
            .with_filter(filter_fn(|metadata| metadata.target() == TARGET));
        let trace = "0123456789abcdef0123456789abcdef";
        let (root_id, call) =
            tracing::subscriber::with_default(tracing_subscriber::registry().with(layer), || {
                let run = run(trace, "deployment");
                let call = run.span.in_scope(|| {
                    tracing::info_span!(target: TARGET, "deploy.connect").in_scope(traceparent)
                });
                (run.traceparent, call)
            });
        let spans = kept.0.lock().unwrap().clone();
        let root = spans.iter().find(|span| span.name == "deploy").unwrap();
        let connect = spans
            .iter()
            .find(|span| span.name == "deploy.connect")
            .unwrap();
        assert_eq!(root.span_context.trace_id().to_string(), trace);
        assert_eq!(root.parent_span_id, SpanId::INVALID);
        assert_eq!(
            root_id,
            format!("00-{trace}-{}-01", root.span_context.span_id())
        );
        assert_eq!(connect.parent_span_id, root.span_context.span_id());
        assert_eq!(
            call,
            Some(format!("00-{trace}-{}-01", connect.span_context.span_id()))
        );
    }
}
