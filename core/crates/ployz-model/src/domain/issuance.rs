//! Certificate-authority failures and the backoff between attempts.

use std::time::Duration;

use super::Refusal;

/// Which failure an issuance attempt ended with.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IssuanceFailure {
    Refused(Refusal),
    Authority,
}

/// Delay after `failures` recorded attempts. `failures == 0` uses the base delay.
#[must_use]
pub fn issuance_backoff(failures: u32, base: Duration, cap: Duration) -> Duration {
    let shift = failures.saturating_sub(1).min(31);
    let seconds = base.as_secs().saturating_mul(1_u64 << shift);
    Duration::from_secs(seconds.min(cap.as_secs()))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::issuance_backoff;
    use crate::{DEFAULT_BACKOFF_BASE, DEFAULT_BACKOFF_CAP};

    #[test]
    fn backoff_doubles_until_the_cap_and_never_stops() {
        assert_eq!(delay(0), DEFAULT_BACKOFF_BASE);
        assert_eq!(delay(1), Duration::from_secs(60));
        assert_eq!(delay(2), Duration::from_secs(120));
        assert_eq!(delay(3), Duration::from_secs(240));
        assert_eq!(delay(6), Duration::from_secs(1920));
        assert_eq!(delay(7), DEFAULT_BACKOFF_CAP);
        assert_eq!(delay(11), DEFAULT_BACKOFF_CAP);
        assert_eq!(delay(u32::MAX), DEFAULT_BACKOFF_CAP);
        assert_eq!(
            issuance_backoff(3, Duration::from_secs(10), Duration::from_secs(30)),
            Duration::from_secs(30)
        );
    }

    fn delay(failures: u32) -> Duration {
        issuance_backoff(failures, DEFAULT_BACKOFF_BASE, DEFAULT_BACKOFF_CAP)
    }
}
