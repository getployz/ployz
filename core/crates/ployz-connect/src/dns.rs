//! Temporary DNS failure classification for std I/O errors.

/// Std discards EAI_AGAIN's code when wrapping getaddrinfo failures.
#[must_use]
pub fn temporary_dns(error: &std::io::Error) -> bool {
    // ponytail: recognize glibc/BSD and musl English messages; use a typed resolver if localized errors need support.
    matches!(
        error.to_string().as_str(),
        "failed to lookup address information: Temporary failure in name resolution"
            | "failed to lookup address information: Try again"
    )
}
