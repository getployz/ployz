use std::fmt;
use std::fs::File;
use std::io;
use std::os::fd::{AsFd as _, BorrowedFd};
use std::sync::OnceLock;

use console::Term;
use dialoguer::{Confirm, Input, Select};
use rustix::termios::{self, LocalModes, OptionalActions, SpecialCodeIndex, Termios};

use super::mask;

#[derive(Debug, thiserror::Error)]
pub enum PromptError {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("What you typed isn't UTF-8 text.")]
    InvalidUtf8,
    #[error(
        "That paste held more than one line, and only one is read here; nothing was \
         kept. Pipe a value of several lines in instead."
    )]
    MultilinePaste,
    #[error("Cancelled.")]
    Declined,
}

type PromptGuard = fn(&mut dyn FnMut()) -> io::Result<()>;

static PROMPT_GUARD: OnceLock<PromptGuard> = OnceLock::new();

pub fn set_prompt_guard(guard: PromptGuard) {
    let _ = PROMPT_GUARD.set(guard);
}

fn while_prompting<T>(ask: impl FnOnce() -> T) -> io::Result<T> {
    let mut ask = Some(ask);
    let mut out = None;
    if let Some(guard) = PROMPT_GUARD.get() {
        guard(&mut || {
            if let Some(ask) = ask.take() {
                out = Some(ask());
            }
        })?;
    } else if let Some(ask) = ask.take() {
        out = Some(ask());
    }
    Ok(out.expect("prompt guard runs its closure once"))
}

/// Why this run asks nobody, as the clause each refusal that wanted to ask names it by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unasked {
    /// `/dev/tty` didn't open, or this run is a background job on it.
    NoTerminal,
    Ci,
    /// This run acts as the agent login, which answers no question itself.
    AgentLogin,
    /// A coding agent drives this run, by the name it was detected by.
    Agent(&'static str),
    Json,
    Ended,
}

impl Unasked {
    fn of(
        agent_login: bool,
        ci: bool,
        agent: Option<&'static str>,
        json: bool,
        terminal: impl FnOnce() -> bool,
    ) -> Option<Self> {
        if agent_login {
            Some(Self::AgentLogin)
        } else if ci {
            Some(Self::Ci)
        } else if let Some(agent) = agent {
            Some(Self::Agent(agent))
        } else if json {
            Some(Self::Json)
        } else if terminal() {
            None
        } else {
            Some(Self::NoTerminal)
        }
    }
}

impl fmt::Display for Unasked {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoTerminal => f.write_str("there's no terminal to ask in"),
            Self::Ci => f.write_str("nothing prompts while CI is set"),
            Self::AgentLogin => f.write_str("an agent login can't answer it"),
            Self::Agent(agent) => write!(f, "nothing prompts under a coding agent ({agent})"),
            Self::Json => f.write_str("nothing prompts under --json"),
            Self::Ended => f.write_str("the terminal's input has ended"),
        }
    }
}

// Process config: decided before dispatch. Until then, and in tests, nothing asks.
static UNASKED: OnceLock<Option<Unasked>> = OnceLock::new();

/// Decide once, before dispatch, whether this run can ask.
pub(super) fn settle() {
    let _ = UNASKED.set(Unasked::of(
        super::agent::acting_as_agent_login(),
        std::env::var_os("CI").is_some(),
        super::agent::coding_agent(),
        super::json(),
        || tty().is_ok(),
    ));
}

/// Why nobody can answer this run, or `None` when a person can.
#[must_use]
pub fn unasked() -> Option<Unasked> {
    UNASKED.get().copied().unwrap_or(Some(Unasked::NoTerminal))
}

/// The terminal this run belongs to, when it runs in the terminal's foreground: a
/// background job reading it would only stop.
fn tty() -> io::Result<File> {
    let tty = File::options().read(true).write(true).open("/dev/tty")?;
    if termios::tcgetpgrp(&tty)? != rustix::process::getpgrp() {
        return Err(io::Error::other(
            "this run is in the background of its terminal",
        ));
    }
    Ok(tty)
}

pub const CHOICE_REQUIRED: &str = "choice_required";
pub const SECRET_REQUIRED: &str = "secret_required";
pub const ALLOWED_NEEDS_CONFIRM: &str = "allowed_needs_confirm";

/// The terminal to ask on, or the refusal naming why this run can't ask.
fn asking<E: From<PromptError>>(refusal: impl FnOnce(Unasked) -> E) -> Result<File, E> {
    if let Some(why) = unasked() {
        return Err(refusal(why));
    }
    let tty = tty().map_err(PromptError::from)?;
    if ended(&tty) {
        return Err(refusal(Unasked::Ended));
    }
    Ok(tty)
}

/// Whether `tty` holds an end of input and nothing before it: it is ready to read, with
/// no bytes to give. A prompt reads keys raw, where that end is a key it ignores. Only
/// Linux counts no bytes for a waiting end of input.
fn ended(tty: &File) -> bool {
    if !cfg!(target_os = "linux") {
        return false;
    }
    let mut ready = [rustix::event::PollFd::new(
        tty,
        rustix::event::PollFlags::IN,
    )];
    rustix::event::poll(&mut ready, Some(&rustix::event::Timespec::default())).is_ok()
        && ready[0].revents() == rustix::event::PollFlags::IN
        && rustix::io::ioctl_fionread(tty).is_ok_and(|waiting| waiting == 0)
}

/// `tty` as dialoguer's terminal. It reads keys from stdin when that is a terminal, and
/// from `/dev/tty` otherwise.
fn terminal(tty: File) -> io::Result<Term> {
    Ok(Term::read_write_pair(tty.try_clone()?, tty))
}

/// Ask a yes/no question that defaults to no.
pub fn confirm<E: From<PromptError>>(
    question: &str,
    refusal: impl FnOnce(Unasked) -> E,
    declined: &str,
) -> Result<(), E> {
    match yes_or_no(question, false, refusal)? {
        Some(true) => Ok(()),
        Some(false) | None => Err(decline(declined)),
    }
}

/// Ask a yes/no question that defaults to yes. Esc or Ctrl-C declines.
pub fn agree<E: From<PromptError>>(
    question: &str,
    refusal: impl FnOnce(Unasked) -> E,
    declined: &str,
) -> Result<bool, E> {
    yes_or_no(question, true, refusal)?.ok_or_else(|| decline(declined))
}

/// Ask a yes/no question that defaults to no, where the command goes on without it. Esc or
/// Ctrl-C declines.
pub fn offer<E: From<PromptError>>(
    question: &str,
    refusal: impl FnOnce(Unasked) -> E,
    declined: &str,
) -> Result<bool, E> {
    yes_or_no(question, false, refusal)?.ok_or_else(|| decline(declined))
}

fn yes_or_no<E: From<PromptError>>(
    question: &str,
    default: bool,
    refusal: impl FnOnce(Unasked) -> E,
) -> Result<Option<bool>, E> {
    let term = terminal(asking(refusal)?).map_err(PromptError::from)?;
    ask(&term, |term| {
        Confirm::new()
            .with_prompt(mask(question))
            .default(default)
            .interact_on_opt(term)
    })
}

pub fn input<T, ParseErr: std::fmt::Display, E: From<PromptError>>(
    question: &str,
    parse: impl Fn(&str) -> Result<T, ParseErr>,
    refusal: impl FnOnce(Unasked) -> E,
    declined: &str,
) -> Result<T, E> {
    let term = terminal(asking(refusal)?).map_err(PromptError::from)?;
    let typed = ask(&term, |term| {
        Input::<String>::new()
            .with_prompt(mask(question))
            .validate_with(|typed: &String| {
                parse(typed.trim())
                    .map(drop)
                    .map_err(|error| mask(&error.to_string()).into_owned())
            })
            .interact_text_on(term)
            .map(Some)
    })?
    .ok_or_else(|| decline(declined))?;
    Ok(parse(typed.trim())
        .ok()
        .expect("the prompt accepts only what parse takes"))
}

/// Pick one of `items`, starting on `default`. Esc or Ctrl-C declines.
pub fn select<T: ToString, E: From<PromptError>>(
    title: &str,
    items: &[T],
    default: usize,
    refusal: impl FnOnce(Unasked) -> E,
    declined: &str,
) -> Result<usize, E> {
    let term = terminal(asking(refusal)?).map_err(PromptError::from)?;
    ask(&term, |term| {
        Select::new()
            .with_prompt(mask(title))
            .items(
                items
                    .iter()
                    .map(|item| mask(&item.to_string()).into_owned()),
            )
            .default(default)
            .interact_on_opt(term)
    })?
    .ok_or_else(|| decline(declined))
}

/// Ask for a secret without echoing it. Ctrl-C, or Ctrl-D on an empty line,
/// declines; an empty line asks again, and a paste of more than one line is refused, never cut short.
pub fn secret<E: From<PromptError>>(
    question: &str,
    refusal: impl FnOnce(Unasked) -> E,
    declined: &str,
) -> Result<String, E> {
    let tty = asking(refusal)?;
    loop {
        match while_prompting(|| hidden_line(&tty, question))
            .map_err(PromptError::from)?
            .map_err(PromptError::from)?
        {
            Typed::Line(line) if line.is_empty() => {}
            Typed::Line(line) => {
                return String::from_utf8(line).map_err(|_| E::from(PromptError::InvalidUtf8));
            }
            Typed::Lines => {
                return Err(E::from(PromptError::MultilinePaste));
            }
            Typed::Cancelled => return Err(decline(declined)),
        }
    }
}

const CTRL_C: u8 = 0x03;
const CTRL_D: u8 = 0x04;
const BACKSPACE: u8 = 0x08;
const CTRL_U: u8 = 0x15;
const CTRL_W: u8 = 0x17;
const ESC: u8 = 0x1b;
const DELETE: u8 = 0x7f;

/// How a line typed with echo off ended.
#[derive(Debug, PartialEq, Eq)]
enum Typed {
    Line(Vec<u8>),
    /// Enter came with more of a paste behind it.
    Lines,
    Cancelled,
}

/// Prompt on `tty` and read one line from it with echo off.
/// Signals are off too, so Ctrl-C arrives as a key rather than a SIGINT that
/// the read would restart through. Bracketed paste is on meanwhile, so a
/// paste's end is marked rather than guessed from a pause.
fn hidden_line(tty: &File, question: &str) -> io::Result<Typed> {
    let term = terminal(tty.try_clone()?)?;
    term.write_str(&mask(&format!("{question}: ")))?;
    let typed = {
        let quiet = Quiet::on(tty.as_fd())?;
        term.write_str("\x1b[?2004h")?;
        let typed = quiet.read_line();
        term.write_str("\x1b[?2004l")?;
        typed?
    };
    term.write_line("")?;
    Ok(typed)
}

/// The terminal with echo, line editing and signals off, restored on drop.
struct Quiet<'fd> {
    tty: BorrowedFd<'fd>,
    quiet: Termios,
    original: Termios,
}

impl<'fd> Quiet<'fd> {
    fn on(tty: BorrowedFd<'fd>) -> io::Result<Self> {
        let original = termios::tcgetattr(tty)?;
        let mut quiet = original.clone();
        quiet.local_modes -= LocalModes::ECHO | LocalModes::ICANON | LocalModes::ISIG;
        quiet.local_modes -= LocalModes::IEXTEN;
        quiet.special_codes[SpecialCodeIndex::VMIN] = 1;
        quiet.special_codes[SpecialCodeIndex::VTIME] = 0;
        termios::tcsetattr(tty, OptionalActions::Now, &quiet)?;
        Ok(Self {
            tty,
            quiet,
            original,
        })
    }

    fn read_line(&self) -> io::Result<Typed> {
        let mut typed = Keys::default();
        let mut keys = [0; 4096];
        loop {
            let read = match rustix::io::read(self.tty, &mut keys) {
                Ok(0) => return Ok(Typed::Cancelled),
                Ok(read) => read,
                Err(rustix::io::Errno::INTR) => continue,
                Err(error) => return Err(error.into()),
            };
            match typed.feed(keys.get(..read).unwrap_or_default()) {
                None => {}
                Some(Typed::Line(line)) => {
                    return Ok(if self.settle()? {
                        Typed::Lines
                    } else {
                        Typed::Line(line)
                    });
                }
                Some(typed) => {
                    self.settle()?;
                    return Ok(typed);
                }
            }
        }
    }

    /// Read on, echo still off, until nothing arrives for 200ms, for a terminal
    /// that doesn't bracket a paste: a paste can come in pieces, and none of it
    /// may be taken as the whole value or reach the shell. Whether anything but
    /// line endings came.
    fn settle(&self) -> io::Result<bool> {
        let mut waiting = self.quiet.clone();
        waiting.special_codes[SpecialCodeIndex::VMIN] = 0;
        waiting.special_codes[SpecialCodeIndex::VTIME] = 2;
        termios::tcsetattr(self.tty, OptionalActions::Now, &waiting)?;
        let mut more = false;
        let mut keys = [0; 4096];
        loop {
            match rustix::io::read(self.tty, &mut keys) {
                Ok(0) => return Ok(more),
                Ok(read) => {
                    more |= keys
                        .get(..read)
                        .unwrap_or_default()
                        .iter()
                        .any(|key| !matches!(key, b'\r' | b'\n'));
                }
                Err(rustix::io::Errno::INTR) => {}
                Err(error) => return Err(error.into()),
            }
        }
    }
}

impl Drop for Quiet<'_> {
    fn drop(&mut self) {
        // Flush, so nothing typed with echo off reaches the shell.
        let _ = termios::tcsetattr(self.tty, OptionalActions::Flush, &self.original);
    }
}

const PASTE_START: &[u8] = b"[200~";
const PASTE_END: &[u8] = b"[201~";

/// The line typed so far, and where it stands in an escape sequence or a
/// bracketed paste.
#[derive(Default)]
struct Keys {
    line: Vec<u8>,
    /// Bytes after an ESC, while they may still be a paste marker.
    escape: Option<Vec<u8>>,
    pasting: bool,
    /// A newline came inside the paste.
    pasted_end: bool,
    /// Something other than a newline came after one inside the paste.
    pasted_lines: bool,
}

impl Keys {
    /// Apply `keys`, or `None` while the line goes on. Enter ends it; newlines
    /// right after it are one pasted line's ending, anything else is a further
    /// line. A bracketed paste is read to its end marker however slowly it
    /// arrives, and ends the line if it held a newline.
    fn feed(&mut self, keys: &[u8]) -> Option<Typed> {
        let mut keys = keys.iter();
        while let Some(&key) = keys.next() {
            // Ctrl-C cancels anywhere, even inside a paste that never ends.
            if key == CTRL_C {
                return Some(Typed::Cancelled);
            }
            if let Some(escape) = &mut self.escape {
                escape.push(key);
                if escape == PASTE_START {
                    self.escape = None;
                    self.pasting = true;
                } else if escape == PASTE_END {
                    self.escape = None;
                    self.pasting = false;
                    if self.pasted_lines {
                        return Some(Typed::Lines);
                    }
                    if self.pasted_end {
                        return Some(self.end(&mut keys));
                    }
                } else if !PASTE_START.starts_with(escape) && !PASTE_END.starts_with(escape) {
                    // Another sequence, such as an arrow key: no part of the value.
                    self.escape = None;
                }
                continue;
            }
            if key == ESC {
                self.escape = Some(Vec::new());
            } else if self.pasting {
                match key {
                    b'\r' | b'\n' => self.pasted_end = true,
                    _ if self.pasted_end => self.pasted_lines = true,
                    b'\t' => self.line.push(key),
                    key if key < 0x20 => {}
                    key => self.line.push(key),
                }
            } else {
                match key {
                    CTRL_D if self.line.is_empty() => return Some(Typed::Cancelled),
                    // Ctrl-D after some text ends the line, as a terminal's own reading does.
                    b'\r' | b'\n' | CTRL_D => return Some(self.end(&mut keys)),
                    BACKSPACE | DELETE => {
                        // Drop one character: its UTF-8 continuation bytes, then its lead.
                        while self.line.pop().is_some_and(|byte| byte & 0xc0 == 0x80) {}
                    }
                    CTRL_U => self.line.clear(),
                    CTRL_W => {
                        // Drop the word before the cursor and the blanks after it.
                        while self.line.last().is_some_and(u8::is_ascii_whitespace) {
                            self.line.pop();
                        }
                        while self
                            .line
                            .last()
                            .is_some_and(|byte| !byte.is_ascii_whitespace())
                        {
                            self.line.pop();
                        }
                    }
                    b'\t' => self.line.push(key),
                    key if key < 0x20 => {}
                    key => self.line.push(key),
                }
            }
        }
        None
    }

    fn end<'k>(&mut self, rest: &mut impl Iterator<Item = &'k u8>) -> Typed {
        if rest.all(|key| matches!(key, b'\r' | b'\n')) {
            Typed::Line(std::mem::take(&mut self.line))
        } else {
            Typed::Lines
        }
    }
}

/// Ctrl-C reaches the prompt as `Interrupted`: that is a no, and the cursor a
/// select hid comes back.
fn ask<T, E: From<PromptError>>(
    term: &Term,
    prompt: impl FnOnce(&Term) -> dialoguer::Result<Option<T>>,
) -> Result<Option<T>, E> {
    match while_prompting(|| prompt(term)).map_err(PromptError::from)? {
        Ok(answer) => Ok(answer),
        Err(dialoguer::Error::IO(error)) => {
            let _ = term.show_cursor();
            if error.kind() == io::ErrorKind::Interrupted {
                let _ = term.write_line("");
                Ok(None)
            } else {
                Err(E::from(PromptError::from(error)))
            }
        }
    }
}

fn decline<E: From<PromptError>>(declined: &str) -> E {
    super::note(declined);
    E::from(PromptError::Declined)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ployz_core::RpcErrorCode;

    #[derive(Debug)]
    struct TestRefusal(RpcErrorCode);

    impl From<PromptError> for TestRefusal {
        fn from(_: PromptError) -> Self {
            Self(RpcErrorCode::Internal)
        }
    }

    fn refusal(_why: Unasked) -> TestRefusal {
        TestRefusal(RpcErrorCode::ConfirmationRequired)
    }

    #[test]
    fn a_hidden_line_ends_at_enter_and_never_keeps_part_of_a_paste() {
        let typed = |keys: &[&[u8]]| {
            let mut typed = Keys::default();
            keys.iter().find_map(|keys| typed.feed(keys))
        };
        let line = |text: &str| Some(Typed::Line(text.as_bytes().to_vec()));
        assert_eq!(typed(&[b"dummy-", b"value\r"]), line("dummy-value"));
        assert_eq!(typed(&[b"dummy\r\n"]), line("dummy"));
        assert_eq!(typed(&[b"dummx\x7fy\n"]), line("dummy"));
        assert_eq!(typed(&["dummy\u{e9}\x7f\n".as_bytes()]), line("dummy"));
        assert_eq!(typed(&[b"wrong\x15dummy\n"]), line("dummy"));
        assert_eq!(typed(&[b"dummy wrong \x17\n"]), line("dummy "));
        assert_eq!(typed(&[b"dum\x1b[Dmy\n"]), line("dummy"));
        assert_eq!(typed(&[b"\n"]), line(""));
        assert_eq!(typed(&[b"dummy"]), None);
        assert_eq!(typed(&[b"-----BEGIN-----\nabc\n"]), Some(Typed::Lines));
        assert_eq!(typed(&[b"dum\x03"]), Some(Typed::Cancelled));
        assert_eq!(typed(&[b"\x04"]), Some(Typed::Cancelled));
        assert_eq!(typed(&[b"dummy\x04"]), line("dummy"));

        // A bracketed paste is read to its end marker, however it is split.
        assert_eq!(typed(&[b"\x1b[200~dummy\x1b[201~", b"\r"]), line("dummy"));
        assert_eq!(typed(&[b"\x1b[200~dummy\n\x1b[201~"]), line("dummy"));
        assert_eq!(
            typed(&[b"\x1b[2", b"00~line1\n", b"line2", b"\n\x1b[20", b"1~"]),
            Some(Typed::Lines)
        );
        assert_eq!(typed(&[b"\x1b[200~line1\n", b"line2"]), None);
        assert_eq!(typed(&[b"\x1b[200~line1", b"\x03"]), Some(Typed::Cancelled));
        assert_eq!(typed(&[b"\x1b[20", b"\x03"]), Some(Typed::Cancelled));
    }

    #[test]
    fn every_prompt_refuses_without_an_interactive_terminal() {
        // Tests never settle, so nothing asks.
        let refused = |result: Result<(), TestRefusal>| {
            let error = result.unwrap_err();
            assert_eq!(error.0, RpcErrorCode::ConfirmationRequired);
            assert_eq!(crate::exit_code(&error.0), 4);
        };
        refused(confirm("Reset?", refusal, "Cancelled."));
        refused(select("Pick", &["a", "b"], 0, refusal, "Cancelled.").map(drop));
        refused(secret("Token", refusal, "Cancelled.").map(drop));
    }

    /// Catches an unattended run asking because a terminal opened, or a refusal naming
    /// the terminal when an unattended marker stopped the question.
    #[test]
    fn a_question_stops_for_an_unattended_run_first_then_for_no_terminal() {
        let opens = || true;
        assert_eq!(Unasked::of(false, false, None, false, opens), None);
        assert_eq!(
            Unasked::of(false, false, None, true, opens),
            Some(Unasked::Json),
            "--json asks nothing, even where a terminal opens"
        );
        assert_eq!(
            Unasked::of(false, false, None, false, || false),
            Some(Unasked::NoTerminal)
        );
        assert_eq!(
            Unasked::of(false, true, Some("claude-code"), true, opens),
            Some(Unasked::Ci)
        );
        assert_eq!(
            Unasked::of(false, false, Some("codex"), false, || false),
            Some(Unasked::Agent("codex"))
        );
        assert_eq!(
            Unasked::of(true, false, None, false, opens),
            Some(Unasked::AgentLogin),
            "an agent login never answers, even where a terminal opens"
        );
    }
}
