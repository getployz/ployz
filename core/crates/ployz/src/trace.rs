//! Spans of one `server add`, sent over OTLP to the endpoint the standard
//! `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT` or `OTEL_EXPORTER_OTLP_ENDPOINT` names. Without one
//! the CLI records nothing. A call to a Server or to Cloud made under one of these spans
//! carries its `traceparent`, so the entry's, the joiner's and Cloud's spans join the trace.

use std::collections::HashMap;

use opentelemetry::trace::TracerProvider as _;
use opentelemetry::{propagation::TextMapPropagator as _, trace::TraceContextExt as _};
use opentelemetry_otlp::{Protocol, WithExportConfig as _};
use opentelemetry_sdk::{Resource, propagation::TraceContextPropagator, trace::SdkTracerProvider};
use tracing::Span;
use tracing_opentelemetry::OpenTelemetrySpanExt as _;
use tracing_subscriber::{Layer as _, filter::filter_fn, layer::SubscriberExt as _};

/// The target of every span this module exports; no other span leaves the CLI.
pub(crate) const TARGET: &str = "ployz_trace";

const ENDPOINT_ENV: [&str; 2] = [
    "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT",
    "OTEL_EXPORTER_OTLP_ENDPOINT",
];

/// Spans going out until dropped, which sends the ones still buffered.
pub(crate) struct Exporting(SdkTracerProvider);

impl Drop for Exporting {
    fn drop(&mut self) {
        let _ = self.0.shutdown();
    }
}

/// Start exporting this process's spans, when the environment names an endpoint. Call it
/// outside an async runtime: the exporter's blocking client panics when built on one.
pub(crate) fn export() -> Option<Exporting> {
    if !ENDPOINT_ENV
        .iter()
        .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()))
    {
        return None;
    }
    let exporter = match opentelemetry_otlp::SpanExporter::builder()
        .with_http()
        .with_protocol(Protocol::HttpBinary)
        .build()
    {
        Ok(exporter) => exporter,
        Err(_) => {
            crate::ui::warn(
                "No trace is exported: OTEL_EXPORTER_OTLP_ENDPOINT or OTEL_EXPORTER_OTLP_TRACES_ENDPOINT isn't a usable endpoint.",
            );
            return None;
        }
    };
    let provider = SdkTracerProvider::builder()
        .with_batch_exporter(exporter)
        .with_resource(Resource::builder_empty().with_service_name("ployz").build())
        .build();
    let layer = tracing_opentelemetry::layer()
        .with_tracer(provider.tracer("ployz"))
        .with_filter(filter_fn(|metadata| metadata.target() == TARGET));
    tracing::subscriber::set_global_default(tracing_subscriber::registry().with(layer)).ok()?;
    Some(Exporting(provider))
}

/// One step of a `server add`'s trace, under the current span.
pub(crate) fn phase(name: &'static str) -> Span {
    tracing::info_span!(
        target: TARGET,
        "phase",
        otel.name = name,
        ployz.server = tracing::field::Empty,
    )
}

/// The current span's W3C `traceparent`, or None outside an exported span.
pub(crate) fn traceparent() -> Option<String> {
    let context = Span::current().context();
    if !context.span().span_context().is_sampled() {
        return None;
    }
    let mut carrier = HashMap::new();
    TraceContextPropagator::new().inject_context(&context, &mut carrier);
    carrier.remove("traceparent")
}
