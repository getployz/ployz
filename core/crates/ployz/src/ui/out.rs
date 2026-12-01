//! What a command may print, by its kind. A handler gets its kind's writer from dispatch
//! and returns [`Done`], which only that writer makes: it can't finish without answering
//! through here, and it never asks which mode it runs in.
//!
//! ```text
//!           person or pipe                   --json
//! Result    table, record or sentence        one object
//! Events    progress, then the summary       one event per line, then the object
//! Lines     one text line per item           one object per line
//! Raw       the bytes another program wrote  the same bytes
//! ```

use std::fmt::Display;
use std::io::Write as _;

use serde::Serialize;

use super::Gaps;
use crate::failure::Failure;

/// Which of the four kinds a command is, as `ployz schema` names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Output {
    Result,
    Events,
    Lines,
    Raw,
}

/// Proof that a handler answered through its kind's writer.
#[derive(Debug)]
pub(crate) struct Done(());

/// Where a `Result` command answers, once.
#[derive(Debug)]
pub(crate) struct Answer(());

impl Answer {
    /// For dispatch, which hands one to a `Result` handler.
    pub(crate) const fn granted() -> Self {
        Self(())
    }

    /// For a caller whose own command still prints for itself. Each use is a command
    /// left to move to its kind.
    pub(crate) const fn unmigrated() -> Self {
        Self(())
    }

    /// `value` under `--json`, else what `human` prints.
    pub(crate) fn reply<T: Serialize + ?Sized>(
        self,
        value: &T,
        human: impl FnOnce(),
    ) -> Result<Done, Failure> {
        super::finish(value, human).map(|()| Done(()))
    }

    /// What the command did: `value` under `--json`, else `sentence`.
    pub(crate) fn done<T: Serialize + ?Sized>(
        self,
        value: &T,
        sentence: impl Display,
    ) -> Result<Done, Failure> {
        self.reply(value, || super::stream(sentence))
    }

    /// A fan-out: `{key: value, failures, omitted}` or `human`, then one warning per
    /// Machine that didn't answer, and the partial exit if any gap.
    pub(crate) fn fanout(
        self,
        key: &str,
        value: &impl Serialize,
        gaps: &Gaps,
        human: impl FnOnce(),
    ) -> Result<Done, Failure> {
        super::finish_fanout(key, value, gaps, human).map(|()| Done(()))
    }
}

/// Where an `Events` command says what happens as it happens, then answers once.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Follow(());

impl Follow {
    pub(crate) const fn granted() -> Self {
        Self(())
    }

    /// As [`Answer::unmigrated`].
    pub(crate) const fn unmigrated() -> Self {
        Self(())
    }

    /// Under `--json`, one `{"event": name, "at": now, ..fields}` line. A person sees the
    /// progress the command draws instead.
    pub(crate) fn event(self, name: &str, fields: serde_json::Value) {
        super::event(name, fields);
    }

    /// The command's one answer, after its last event.
    pub(crate) const fn answer(self) -> Answer {
        Answer(())
    }
}

/// One item of a `Lines` command: a log line, a forwarded port.
pub(crate) trait Item {
    /// The item under `--json`, or `None` when it carries nothing to show.
    fn value(&self) -> Option<serde_json::Value>;
    /// The item as a person reads it, newline included, and whether it goes to stderr.
    fn text(&self) -> Option<(Vec<u8>, bool)>;
}

/// Where a `Lines` command prints its items, one per line, for as long as it runs.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Lines(());

impl Lines {
    pub(crate) const fn granted() -> Self {
        Self(())
    }

    /// Print `item`: an object on stdout under `--json`, else its text on the stream
    /// the item names.
    pub(crate) fn put(self, item: &impl Item) -> Result<(), Failure> {
        if super::json() {
            if let Some(value) = item.value() {
                super::emit_line(&value)?;
            }
            return Ok(());
        }
        let Some((text, stderr)) = item.text() else {
            return Ok(());
        };
        if stderr {
            super::stderr_bytes().write_all(&text)?;
        } else {
            super::stdout_bytes().write_all(&text)?;
        }
        super::printed();
        Ok(())
    }

    /// Under `--json`, one line that isn't an item: the Servers that stopped answering.
    /// A person gets the warning at the end instead.
    pub(crate) fn aside(self, value: &impl Serialize) -> Result<(), Failure> {
        if super::json() {
            super::emit_line(value)?;
        }
        Ok(())
    }

    /// The stream ended.
    pub(crate) const fn end(self) -> Done {
        Done(())
    }

    /// The command answers one object here instead of lines. Each use is a place the
    /// command breaks its kind, named by `why`.
    pub(crate) const fn breach(self, _why: &'static str) -> Answer {
        Answer(())
    }
}

/// Where a `Raw` command passes on bytes another program wrote, unmasked.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Raw(());

impl Raw {
    pub(crate) const fn granted() -> Self {
        Self(())
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "what another program wrote, relayed byte for byte"
    )]
    pub(crate) fn stdout(self) -> impl std::io::Write {
        super::relayed_stdout()
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "what another program wrote, relayed byte for byte"
    )]
    pub(crate) fn stderr(self) -> impl std::io::Write {
        super::relayed_stderr()
    }

    /// The other program ended.
    pub(crate) const fn end(self) -> Done {
        Done(())
    }

    /// As [`Lines::breach`].
    pub(crate) const fn breach(self, _why: &'static str) -> Answer {
        Answer(())
    }
}
