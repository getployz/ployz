//! The signed lifetime and clock-skew limits shared by Device approvals.

use super::{AuthorityRefusal, Timestamp};
use crate::authority::MismatchField;

/// Maximum signed lifetime, excluding clock skew.
pub const MAX_LIFETIME_MILLIS: u64 = 15 * 60 * 1000;
/// Clock tolerance in milliseconds on either side of the signed interval.
pub const CLOCK_SKEW_MILLIS: u64 = 2 * 60 * 1000;

/// Check an approval's signed interval against the Machine's clock.
///
/// # Errors
/// Refuses an invalid lifetime, an issue time beyond clock skew, or an expired interval.
pub fn verify(
    issued_at: Timestamp,
    expires_at: Timestamp,
    now: Timestamp,
) -> Result<(), AuthorityRefusal> {
    verify_within(issued_at, expires_at, now, MAX_LIFETIME_MILLIS)
}

/// [`verify`] with a lifetime cap of `max_lifetime` milliseconds.
///
/// # Errors
/// As [`verify`].
pub fn verify_within(
    issued_at: Timestamp,
    expires_at: Timestamp,
    now: Timestamp,
    max_lifetime: u64,
) -> Result<(), AuthorityRefusal> {
    verify_with_grace(issued_at, expires_at, now, max_lifetime, CLOCK_SKEW_MILLIS)
}

/// [`verify`] with no tolerance on either side: refused when `issued_at` is past `now`
/// or `now` is past `expires_at`, so the interval never outlasts its lifetime on this
/// Machine's clock.
///
/// # Errors
/// As [`verify`].
pub fn verify_strict(
    issued_at: Timestamp,
    expires_at: Timestamp,
    now: Timestamp,
) -> Result<(), AuthorityRefusal> {
    verify_with_grace(issued_at, expires_at, now, MAX_LIFETIME_MILLIS, 0)?;
    if issued_at > now {
        return Err(AuthorityRefusal::Mismatch {
            field: MismatchField::IssueTime,
        });
    }
    Ok(())
}

fn verify_with_grace(
    issued_at: Timestamp,
    expires_at: Timestamp,
    now: Timestamp,
    max_lifetime: u64,
    grace: u64,
) -> Result<(), AuthorityRefusal> {
    if expires_at < issued_at || expires_at.as_millis() - issued_at.as_millis() > max_lifetime {
        return Err(AuthorityRefusal::Mismatch {
            field: MismatchField::Lifetime,
        });
    }
    if issued_at > now.plus(CLOCK_SKEW_MILLIS) {
        return Err(AuthorityRefusal::Mismatch {
            field: MismatchField::IssueTime,
        });
    }
    if now > expires_at.plus(grace) {
        return Err(AuthorityRefusal::Expired);
    }
    Ok(())
}
