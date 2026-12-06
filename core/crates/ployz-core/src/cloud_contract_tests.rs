use super::*;

/// The Machine checks these without Cloud, so Cloud may only read them.
#[test]
fn machine_enforced_lifetimes_are_the_authority_values() {
    assert_eq!(MAX_LIFETIME_MILLIS, 15 * 60 * 1000);
    assert_eq!(CLOCK_SKEW_MILLIS, 2 * 60 * 1000);
}
