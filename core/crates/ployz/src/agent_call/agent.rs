//! Which coding agent is driving this process, read from the environment alone.

use sha2::{Digest, Sha256};

pub(crate) fn name() -> Option<&'static str> {
    crate::ui::coding_agent()
}

/// `ses_` and 32 hex digits of SHA-256 over the agent's name and today's UTC date, so one
/// agent's commands in a day group together. Cloud adds the credential on its side.
pub(crate) fn cli_session(agent: &str) -> String {
    let day = chrono::Utc::now().format("%Y-%m-%d");
    let digest = Sha256::digest(format!("{agent}:{day}"));
    format!("ses_{}", &hex::encode(digest)[..32])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_is_stable_for_an_agent_and_differs_between_agents() {
        let session = cli_session("codex");
        assert!(session.starts_with("ses_"), "{session}");
        assert_eq!(session.len(), 36, "{session}");
        assert_eq!(session, cli_session("codex"));
        assert_ne!(session, cli_session("cursor"));
    }
}
