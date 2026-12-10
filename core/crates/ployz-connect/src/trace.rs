//! Optional traceparent lookup hook so `ployz-connect` does not depend on OpenTelemetry.

use std::sync::OnceLock;

static TRACEPARENT_HOOK: OnceLock<fn() -> Option<String>> = OnceLock::new();

/// Register a callback that returns the current span's `traceparent` header value, if any.
pub fn set_traceparent_hook(hook: fn() -> Option<String>) {
    let _ = TRACEPARENT_HOOK.set(hook);
}

pub(crate) fn traceparent() -> Option<String> {
    TRACEPARENT_HOOK.get().and_then(|hook| hook())
}
