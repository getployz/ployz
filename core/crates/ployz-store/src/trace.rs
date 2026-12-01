//! Spans of the Config Store's slow paths, for a host that exports them: Cloud's runner and
//! admission, through the SDK. Each opens only under a span already exported, so a Store call
//! nobody traces records nothing.

use tracing::Span;

/// The target of every exported span; no other span leaves the process.
pub const TARGET: &str = "ployz_trace";

/// `span`, when the current span is exported, else a disabled one.
pub fn under_current(span: impl FnOnce() -> Span) -> Span {
    if Span::current().is_none() {
        return Span::none();
    }
    span()
}
