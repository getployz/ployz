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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Output {
    Result,
    Events,
    Lines,
    Raw,
}

#[derive(Debug)]
pub(crate) struct Done(());

#[derive(Debug)]
pub(crate) struct Answer(());

impl Answer {
    pub(crate) const fn granted() -> Self {
        Self(())
    }

    pub(crate) fn reply<T: Serialize + ?Sized>(
        self,
        value: &T,
        human: impl FnOnce(),
    ) -> Result<Done, Failure> {
        super::finish(value, human).map(|()| Done(()))
    }

    pub(crate) fn done<T: Serialize + ?Sized>(
        self,
        value: &T,
        sentence: impl Display,
    ) -> Result<Done, Failure> {
        self.reply(value, || super::stream(sentence))
    }

    pub(crate) fn list<T: Serialize + ?Sized>(
        self,
        value: &T,
        table: &super::Table,
    ) -> Result<Done, Failure> {
        self.reply(value, || super::rows(table))
    }

    pub(crate) fn fields<T: Serialize + ?Sized>(
        self,
        value: &T,
        fields: &super::Fields,
    ) -> Result<Done, Failure> {
        self.reply(value, || super::record(fields))
    }

    pub(crate) fn json_only<T: Serialize + ?Sized>(self, value: &T) -> Result<Done, Failure> {
        super::emit(value).map(|()| Done(()))
    }

    #[cfg(feature = "verify-faults")]
    pub(crate) fn show<T: Serialize + ?Sized>(self, value: &T) -> Result<Done, Failure> {
        super::show(value).map(|()| Done(()))
    }

    pub(crate) fn committed(
        self,
        result: serde_json::Value,
        follow_up: Result<(), Failure>,
    ) -> Result<Done, Failure> {
        super::emit_committed(result, follow_up).map(|()| Done(()))
    }

    pub(crate) fn failed_after(self, committed: serde_json::Value, error: Failure) -> Failure {
        super::emit_committed(committed, Err(error))
            .expect_err("a failed follow-up comes back as the failure")
    }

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

#[derive(Debug)]
pub(crate) struct Follow(());

impl Follow {
    pub(crate) const fn granted() -> Self {
        Self(())
    }

    pub(crate) fn event(&self, name: &str, fields: serde_json::Value) {
        super::event(name, fields);
    }

    pub(crate) const fn answer(self) -> Answer {
        Answer(())
    }

    pub(crate) const fn failing(&self) -> Answer {
        Answer(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Std {
    Out,
    Err,
}

pub(crate) trait Item {
    fn value(&self) -> Option<serde_json::Value>;
    fn text(&self) -> Option<(Vec<u8>, Std)>;
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Lines(());

impl Lines {
    pub(crate) const fn granted() -> Self {
        Self(())
    }

    pub(crate) fn put(self, item: &impl Item) -> Result<(), Failure> {
        if super::json() {
            if let Some(value) = item.value() {
                super::emit_line(&value)?;
            }
            return Ok(());
        }
        let Some((text, onto)) = item.text() else {
            return Ok(());
        };
        match onto {
            Std::Out => super::stdout_bytes().write_all(&text)?,
            Std::Err => super::stderr_bytes().write_all(&text)?,
        }
        super::printed();
        Ok(())
    }

    pub(crate) fn stopped(self, gaps: &Gaps) -> Result<(), Failure> {
        if super::json() {
            super::emit_line(gaps)?;
        }
        Ok(())
    }

    pub(crate) const fn end(self) -> Done {
        Done(())
    }

    pub(crate) const fn breach(self, _why: &'static str) -> Answer {
        Answer(())
    }
}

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

    pub(crate) const fn end(self) -> Done {
        Done(())
    }

    pub(crate) const fn breach(self, _why: &'static str) -> Answer {
        Answer(())
    }
}
