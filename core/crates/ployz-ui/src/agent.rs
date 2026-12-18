//! Process-level agent state read by mode resolution, prompting, and output routing.

use std::sync::{
    OnceLock,
    atomic::{AtomicBool, Ordering},
};

const MAX_NAME: usize = 64;

static ACTING: AtomicBool = AtomicBool::new(false);
static SERVING_MCP: AtomicBool = AtomicBool::new(false);

pub fn set_agent_login(acting: bool, serving_mcp: bool) {
    SERVING_MCP.store(serving_mcp, Ordering::Relaxed);
    ACTING.store(acting, Ordering::Relaxed);
}

#[must_use]
pub fn acting_as_agent_login() -> bool {
    ACTING.load(Ordering::Relaxed)
}

#[must_use]
pub fn serving_mcp() -> bool {
    SERVING_MCP.load(Ordering::Relaxed)
}

/// Which coding agent is driving this process, read from the environment alone.
#[must_use]
pub fn coding_agent() -> Option<&'static str> {
    static AGENT: OnceLock<Option<String>> = OnceLock::new();
    let detected = AGENT
        .get_or_init(|| detect(|name| std::env::var(name).ok()))
        .as_deref();
    match serving_mcp() {
        true => detected.or(Some("mcp")),
        false => detected,
    }
}

fn detect(var: impl Fn(&str) -> Option<String>) -> Option<String> {
    if let Some(declared) = var("AI_AGENT") {
        let declared = declared.trim();
        if ["0", "false", "no", "off"]
            .iter()
            .any(|off| declared.eq_ignore_ascii_case(off))
        {
            return None;
        }
        let name: String = declared
            .chars()
            .filter(|char| !char.is_control())
            .take(MAX_NAME)
            .collect();
        if !name.is_empty() {
            return Some(name);
        }
    }
    // `AGENT` is too generic a name to trust, and the files the crate also checks are
    // not the environment.
    is_ai_agent::detect_with(|name| var(name).filter(|_| name != "AGENT"), |_| false)
        .map(|agent| agent.id.as_str().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn detected(pairs: &[(&str, &str)]) -> Option<String> {
        detect(|name| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| (*value).to_owned())
        })
    }

    #[test]
    fn ai_agent_names_the_agent_and_off_beats_every_marker() {
        assert_eq!(detected(&[]), None);
        assert_eq!(detected(&[("AI_AGENT", "pi")]).as_deref(), Some("pi"));
        assert_eq!(
            detected(&[("AI_AGENT", "my\u{1b}[31magent")]).as_deref(),
            Some("my[31magent")
        );
        assert_eq!(
            detected(&[("AI_AGENT", &"a".repeat(200))]).map(|name| name.len()),
            Some(MAX_NAME)
        );
        for off in ["0", "false", "No", " OFF "] {
            assert_eq!(detected(&[("AI_AGENT", off), ("CLAUDECODE", "1")]), None);
        }
    }

    #[test]
    fn the_crate_names_the_agents_harnesses_mark() {
        for (marker, agent) in [
            ("CLAUDECODE", "claude-code"),
            ("CURSOR_AGENT", "cursor"),
            ("CODEX_THREAD_ID", "codex"),
            ("GEMINI_CLI", "gemini-cli"),
            ("OPENCODE", "opencode"),
            ("AMP_CURRENT_THREAD_ID", "amp"),
        ] {
            assert_eq!(detected(&[(marker, "1")]).as_deref(), Some(agent));
        }
        assert_eq!(detected(&[("CLAUDECODE", "")]), None);
        assert_eq!(detected(&[("AGENT", "1")]), None);
    }
}
