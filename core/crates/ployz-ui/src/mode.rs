//! How this run renders, decided once before dispatch.

use std::sync::atomic::{AtomicU8, Ordering};

/// The rendering every output obeys for this process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// A person at a terminal: color and live redraw.
    Interactive,
    /// A pipe, a log, CI or `TERM=dumb`: the same lines, nothing redrawn.
    Plain,
    /// `--json`: one object on stdout.
    Json,
}

/// What the mode is decided from, read once from the process.
#[derive(Clone, Copy, Debug)]
pub struct Surroundings {
    pub json: bool,
    pub stderr_is_terminal: bool,
    pub term_is_dumb: bool,
    pub ci: bool,
    pub unattended: bool,
}

impl Surroundings {
    #[must_use]
    pub fn of_process(json: bool) -> Self {
        Self {
            json,
            stderr_is_terminal: super::stream::stderr_is_terminal(),
            term_is_dumb: std::env::var_os("TERM").is_some_and(|term| term == "dumb"),
            ci: std::env::var_os("CI").is_some(),
            unattended: unattended(),
        }
    }
}

/// Whether an agent issues this run's commands: the agent login or a coding agent. It
/// decides what a run may do on its own authority, never whether a person can answer or
/// be waited on: that is [`unasked`](crate::unasked), which counts CI, `--json` and a
/// missing terminal too.
#[must_use]
pub fn unattended() -> bool {
    super::agent::acting_as_agent_login() || super::agent::coding_agent().is_some()
}

impl Mode {
    #[must_use]
    pub const fn resolve(around: Surroundings) -> Self {
        if around.json {
            Self::Json
        } else if around.stderr_is_terminal
            && !around.term_is_dumb
            && !around.ci
            && !around.unattended
        {
            Self::Interactive
        } else {
            Self::Plain
        }
    }

    const fn to_u8(self) -> u8 {
        match self {
            Self::Interactive => 0,
            Self::Plain => 1,
            Self::Json => 2,
        }
    }

    const fn from_u8(value: u8) -> Self {
        match value {
            0 => Self::Interactive,
            2 => Self::Json,
            _ => Self::Plain,
        }
    }
}

// Process config: set before dispatch, read from any thread (the deploy renderer too).
static MODE: AtomicU8 = AtomicU8::new(Mode::Plain.to_u8());

pub(crate) fn set(mode: Mode) {
    MODE.store(mode.to_u8(), Ordering::Relaxed);
}

/// The process's output mode, set before dispatch and readable from any thread;
/// `Mode::Plain` until then. It decides rendering only: whether a person can answer or be
/// waited on is [`unasked`](crate::unasked).
#[must_use]
pub fn mode() -> Mode {
    Mode::from_u8(MODE.load(Ordering::Relaxed))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PERSON: Surroundings = Surroundings {
        json: false,
        stderr_is_terminal: true,
        term_is_dumb: false,
        ci: false,
        unattended: false,
    };

    #[test]
    fn json_wins_then_a_real_terminal_is_interactive() {
        let resolve = Mode::resolve;
        assert_eq!(
            resolve(Surroundings {
                json: true,
                ..PERSON
            }),
            Mode::Json
        );
        assert_eq!(resolve(PERSON), Mode::Interactive);
        let piped = Surroundings {
            stderr_is_terminal: false,
            ..PERSON
        };
        assert_eq!(resolve(piped), Mode::Plain);
        let dumb = Surroundings {
            term_is_dumb: true,
            ..PERSON
        };
        assert_eq!(resolve(dumb), Mode::Plain);
        assert_eq!(resolve(Surroundings { ci: true, ..PERSON }), Mode::Plain);
        let agent = Surroundings {
            unattended: true,
            ..PERSON
        };
        assert_eq!(resolve(agent), Mode::Plain);
    }
}
