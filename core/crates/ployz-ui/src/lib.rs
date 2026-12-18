//! Every byte a person sees goes through here: the mode, the palette, hints,
//! errors and exit codes. Handlers pass values and typed parts, never layout.
//! The `stream` module masks URL user info in all of it, `--json` included.

pub mod agent;
pub mod error;
pub mod exit;
mod mode;
#[cfg(feature = "cli")]
pub mod out;
pub mod progress;
pub mod prompt;
pub mod result;
pub mod stream;
mod table;
mod tone;
mod tree;

pub use agent::{acting_as_agent_login, coding_agent, serving_mcp, set_agent_login};
pub use error::{UiError, UiErrorJson, VALID_SHOWN};
pub use exit::{
    APPROVAL_EXIT, CANCELLED_EXIT, CHANGES_EXIT, DENIED_EXIT, ExitError, PARTIAL_EXIT, exit,
    exit_code,
};
#[cfg(any(test, feature = "test-support"))]
pub use exit::{after_result, plain};
pub use mode::{Mode, Surroundings, mode, unattended};
#[cfg(feature = "cli")]
pub use out::{Answer, Done, Follow, Item, Lines, Output, Raw, Run, Std};
pub use ployz_core::userinfo::mask;
pub use prompt::{
    ALLOWED_NEEDS_CONFIRM, CHOICE_REQUIRED, PromptError, SECRET_REQUIRED, Unasked, agree,
    can_prompt, confirm, input, secret, select, set_prompt_guard, unasked,
};
use result::event;
pub use result::{
    DeadLinkNote, FULL_DISK_REMEDY, Gaps, Next, REPORTED_FULL_REMEDY, captured, emitted,
    forget_unarrived, hint, interactive, json, note, note_inline, printed, record, record_warning,
    router_not_serving, rows, stream, unanswered, warn, warn_cause, write_fields,
};
#[cfg(feature = "cli")]
use result::{emit, emit_committed, emit_line, finish, finish_fanout, show};
pub use stream::{
    Json, async_stdout, child_stderr, mask_panics, relayed_stderr, relayed_stdout, stderr,
    stderr_bytes, stderr_is_terminal, stdout, stdout_bytes, stdout_is_terminal,
};
pub use table::{
    Cell, Fields, Table, ago, escaped, escaped_lines, pasteable, printable, short_id,
    short_image_digest, unprintable,
};
#[cfg(feature = "cli")]
pub use tone::clap_styles;
pub use tone::{Painted, Tone};
pub use tree::Tree;

/// `--color`: when output carries color.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Color {
    /// On a color terminal, unless `NO_COLOR`, `CLICOLOR=0` or `TERM=dumb` says no.
    Auto,
    Always,
    Never,
}

impl Color {
    /// The last `--color` in `args`, read before clap parses so clap's own
    /// errors and help obey it. Stops at `--` and at a trailing command such
    /// as `exec`'s. Like clap, an option whose value is optional, such as
    /// `env sync --to`, never takes a following flag as its value.
    ///
    /// Only clap's own output depends on this scan: once clap has parsed,
    /// [`init`] applies the `--color` clap saw.
    #[cfg(feature = "cli")]
    pub fn requested<I: IntoIterator<Item = S>, S: AsRef<std::ffi::OsStr>>(
        command: &clap::Command,
        args: I,
    ) -> Self {
        let mut color = Self::Auto;
        let mut path = vec![command];
        let mut positionals = 0;
        let mut args = args
            .into_iter()
            .map(|arg| arg.as_ref().to_str().unwrap_or("").to_owned())
            .peekable();
        while let Some(arg) = args.next() {
            let current = path.last().copied().unwrap_or(command);
            if arg == "--" {
                break;
            }
            let option = |found: &dyn Fn(&clap::Arg) -> bool| {
                path.iter()
                    .rev()
                    .flat_map(|command| command.get_arguments())
                    .find(|arg| found(arg))
                    .filter(|arg| arg.get_action().takes_values())
                    .map(|arg| arg.get_num_args().is_some_and(|n| n.min_values() == 0))
            };
            let value_follows = |optional: bool, next: Option<&String>| {
                !optional || next.is_some_and(|next| !next.starts_with('-'))
            };
            if let Some(long) = arg.strip_prefix("--") {
                let (name, inline) = long.split_once('=').unzip();
                let name = name.unwrap_or(long);
                if name == "color" {
                    let value = inline.map(str::to_owned).or_else(|| args.next());
                    color = Self::named(value.as_deref().unwrap_or(""));
                } else if inline.is_none()
                    && option(&|arg| arg.get_long() == Some(name))
                        .is_some_and(|optional| value_follows(optional, args.peek()))
                {
                    args.next();
                }
            } else if let Some(shorts) = arg.strip_prefix('-').filter(|shorts| !shorts.is_empty()) {
                let valued = shorts.char_indices().find_map(|(at, short)| {
                    option(&|arg| arg.get_short() == Some(short))
                        .map(|optional| (at + short.len_utf8() == shorts.len(), optional))
                });
                if valued
                    .is_some_and(|(last, optional)| last && value_follows(optional, args.peek()))
                {
                    args.next();
                }
            } else if let Some(subcommand) = current.find_subcommand(&arg) {
                path.push(subcommand);
                positionals = 0;
            } else {
                let trailing = current
                    .get_positionals()
                    .position(clap::Arg::is_trailing_var_arg_set);
                if trailing == Some(positionals) {
                    break;
                }
                positionals += 1;
            }
        }
        color
    }

    #[must_use]
    pub fn named(value: &str) -> Self {
        match value {
            "always" => Self::Always,
            "never" => Self::Never,
            _ => Self::Auto,
        }
    }

    /// Make every `anstream` writer, clap's included, obey this choice in `mode`.
    pub fn apply(self, mode: Mode) {
        self.choice(mode, clicolor_force()).write_global();
    }

    /// Only Interactive output is colored on its own; Plain and Json carry
    /// color only when `--color always` or `CLICOLOR_FORCE` asks for it.
    /// anstream alone would also color when `CI` is set.
    const fn choice(self, mode: Mode, forced: bool) -> anstream::ColorChoice {
        match self {
            Self::Always => anstream::ColorChoice::Always,
            Self::Never => anstream::ColorChoice::Never,
            Self::Auto if forced || matches!(mode, Mode::Interactive) => {
                anstream::ColorChoice::Auto
            }
            Self::Auto => anstream::ColorChoice::Never,
        }
    }
}

fn clicolor_force() -> bool {
    std::env::var_os("CLICOLOR_FORCE").is_some_and(|value| !value.is_empty() && value != "0")
}

/// Decide this run's mode from `--json` and where stderr goes, color from `--color` and
/// that mode, and whether it can ask.
pub fn init(json: bool, color: Color) {
    render(json, color);
    prompt::settle();
}

fn render(json: bool, color: Color) {
    let mode = Mode::resolve(Surroundings::of_process(json));
    mode::set(mode);
    result::reset_stream();
    color.apply(mode);
}

/// The process's mode for one test. The mode is process-wide, so tests that set it take
/// turns, and it is plain again when the guard drops.
#[cfg(any(test, feature = "test-support"))]
#[must_use]
pub fn test_mode(json: bool) -> impl Drop {
    static TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());
    struct Turn {
        _held: std::sync::MutexGuard<'static, ()>,
    }
    impl Drop for Turn {
        fn drop(&mut self) {
            render(false, Color::Never);
        }
    }
    let held = TURN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    render(json, Color::Never);
    Turn { _held: held }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_interactive_output_is_colored_unless_asked() {
        use anstream::ColorChoice;
        assert_eq!(
            Color::Auto.choice(Mode::Interactive, false),
            ColorChoice::Auto
        );
        assert_eq!(Color::Auto.choice(Mode::Plain, false), ColorChoice::Never);
        assert_eq!(Color::Auto.choice(Mode::Json, false), ColorChoice::Never);
        assert_eq!(Color::Auto.choice(Mode::Plain, true), ColorChoice::Auto);
        assert_eq!(
            Color::Always.choice(Mode::Plain, false),
            ColorChoice::Always
        );
        assert_eq!(
            Color::Never.choice(Mode::Interactive, true),
            ColorChoice::Never
        );
    }
}
