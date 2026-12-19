//! Environment variable names shared by connection/transport code, and test-mode duration parsing.

pub const BUILD_GRANT: &str = "PLOYZ_BUILD_GRANT";
pub const CLUSTER: &str = "PLOYZ_CLUSTER";
/// A token that reads a private repository's branch head on a rule build, such as the
/// run's `${{ github.token }}`.
pub const GITHUB_READER: &str = "PLOYZ_GITHUB_READER";
pub const CONFIG: &str = "PLOYZ_CONFIG";
pub const CONNECT: &str = "PLOYZ_CONNECT";
pub const CONTEXT: &str = "PLOYZ_CONTEXT";
/// Hidden test mode: seconds a read waits on a target Machine before calling it silent.
pub const TARGET_READ_TIMEOUT_SECONDS: &str = "PLOYZ_TARGET_READ_TIMEOUT_SECONDS";

/// A hidden test-mode duration in whole seconds, or `None` when unset or unparsable.
#[must_use]
pub fn seconds(name: &str) -> Option<std::time::Duration> {
    let seconds = std::env::var(name).ok()?.parse().ok()?;
    Some(std::time::Duration::from_secs(seconds))
}
