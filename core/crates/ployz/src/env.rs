//! The environment variables Ployz reads, and the one parser of a test-mode duration.

pub(crate) use ployz_connect::env::seconds;
pub use ployz_connect::env::{BUILD_GRANT, CONFIG, CONNECT, CONTEXT, TARGET_READ_TIMEOUT_SECONDS};

/// `deploy --approve`: `link` waits on a link a person approves when the deploy needs their yes.
pub const APPROVE: &str = "PLOYZ_APPROVE";
pub const CLOUD_URL: &str = "PLOYZ_CLOUD_URL";
/// Set by the shell hook `ployz completion SHELL` prints, to ask for completions.
pub const COMPLETE: &str = "PLOYZ_COMPLETE";
pub const DAEMON_VERSION: &str = "PLOYZ_DAEMON_VERSION";
/// The enrollment token for `server add`, kept out of argv.
pub const ENROLL_TOKEN: &str = "PLOYZ_ENROLL_TOKEN";
/// A CI key as 64 hex digits: `ployz deploy` signs with it, with no person to ask, in
/// place of this computer's Device key, and every Cloud call acts with the token it
/// derives. Or a Cloud token (`ployz_…`), such as an Agent sandbox's, which only acts in
/// Cloud.
pub const KEY: &str = "PLOYZ_KEY";
pub const TOKEN: &str = "PLOYZ_TOKEN";
/// `agent` acts as this computer's agent login, as `ployz mcp` does.
pub const LOGIN: &str = "PLOYZ_LOGIN";
/// The Environment authoring commands address, as `--env`.
pub const ENVIRONMENT: &str = "PLOYZ_ENV";
/// The Project authoring commands address, as `--project`.
pub const PROJECT: &str = "PLOYZ_PROJECT";
/// Hidden test mode: host the Config Store in-process (`sqlite:PATH`). Not for users.
pub const STORE: &str = "PLOYZ_STORE";
/// Hidden test mode: seconds a followed Deployment sits queued before the follow says why.
pub const DEPLOY_UNCLAIMED_SECONDS: &str = "PLOYZ_DEPLOY_UNCLAIMED_SECONDS";
