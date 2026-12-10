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

use clap::ArgMatches;
use serde::Serialize;

pub use super::result::Output;
use super::{Gaps, UiError, UiErrorJson};

#[derive(Debug)]
pub struct Done(());

pub enum Run<E> {
    Result(fn(&ArgMatches, Answer) -> Result<Done, E>),
    Events(fn(&ArgMatches, Follow) -> Result<Done, E>),
    Lines(fn(&ArgMatches, Lines) -> Result<Done, E>),
    Raw(fn(&ArgMatches, Raw) -> Result<Done, E>),
}

impl<E> Clone for Run<E> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<E> Copy for Run<E> {}

impl<E> Run<E> {
    #[must_use]
    pub const fn output(&self) -> Output {
        match self {
            Self::Result(_) => Output::Result,
            Self::Events(_) => Output::Events,
            Self::Lines(_) => Output::Lines,
            Self::Raw(_) => Output::Raw,
        }
    }

    pub fn call(&self, matches: &ArgMatches) -> Result<(), E> {
        super::result::set_kind(self.output());
        match self {
            Self::Result(run) => run(matches, Answer(())).map(drop),
            Self::Events(run) => run(matches, Follow(())).map(drop),
            Self::Lines(run) => run(matches, Lines(())).map(drop),
            Self::Raw(run) => run(matches, Raw(())).map(drop),
        }
    }
}

#[derive(Debug)]
pub struct Answer(());

impl Answer {
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub const fn granted() -> Self {
        Self(())
    }

    #[must_use]
    pub const fn unlisted() -> Self {
        Self(())
    }

    pub fn reply<T: Serialize + ?Sized>(
        self,
        value: &T,
        human: impl FnOnce(),
    ) -> Result<Done, UiError> {
        super::finish(value, human).map(|()| Done(()))
    }

    pub fn done<T: Serialize + ?Sized>(
        self,
        value: &T,
        sentence: impl Display,
    ) -> Result<Done, UiError> {
        self.reply(value, || super::stream(sentence))
    }

    pub fn list<T: Serialize + ?Sized>(
        self,
        value: &T,
        table: &super::Table,
    ) -> Result<Done, UiError> {
        self.reply(value, || super::rows(table))
    }

    pub fn fields<T: Serialize + ?Sized>(
        self,
        value: &T,
        fields: &super::Fields,
    ) -> Result<Done, UiError> {
        self.reply(value, || super::record(fields))
    }

    pub fn json_only<T: Serialize + ?Sized>(self, value: &T) -> Result<Done, UiError> {
        super::emit(value).map(|()| Done(()))
    }

    pub fn show<T: Serialize + ?Sized>(self, value: &T) -> Result<Done, UiError> {
        super::show(value).map(|()| Done(()))
    }

    pub fn committed<E: UiErrorJson + From<UiError>>(
        self,
        result: serde_json::Value,
        follow_up: Result<(), E>,
    ) -> Result<Done, E> {
        super::emit_committed(result, follow_up).map(|()| Done(()))
    }

    #[must_use]
    pub fn failed_after<E: UiErrorJson + From<UiError>>(
        self,
        committed: serde_json::Value,
        error: E,
    ) -> E {
        super::emit_committed(committed, Err(error))
            .expect_err("a failed follow-up comes back as the failure")
    }

    pub fn fanout(
        self,
        key: &str,
        value: &impl Serialize,
        gaps: &Gaps,
        human: impl FnOnce(),
    ) -> Result<Done, UiError> {
        super::finish_fanout(key, value, gaps, human).map(|()| Done(()))
    }
}

#[derive(Debug)]
pub struct Follow(());

impl Follow {
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub const fn granted() -> Self {
        Self(())
    }

    #[must_use]
    pub const fn past_dispatch() -> Self {
        Self(())
    }

    pub fn event(&self, name: &str, fields: serde_json::Value) {
        super::event(name, fields);
    }

    #[must_use]
    pub const fn answer(self) -> Answer {
        Answer(())
    }

    #[must_use]
    pub const fn failing(&self) -> Answer {
        Answer(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Std {
    Out,
    Err,
}

pub trait Item {
    fn value(&self) -> Option<serde_json::Value>;
    fn text(&self) -> Option<(Vec<u8>, Std)>;
}

#[derive(Clone, Copy, Debug)]
pub struct Lines(());

impl Lines {
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub const fn granted() -> Self {
        Self(())
    }

    pub fn put(self, item: &impl Item) -> Result<(), UiError> {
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

    pub fn stopped(self, gaps: &Gaps) -> Result<(), UiError> {
        if super::json() {
            super::emit_line(gaps)?;
        }
        Ok(())
    }

    #[must_use]
    pub const fn one_object(self) -> Answer {
        Answer(())
    }

    #[must_use]
    pub const fn end(self) -> Done {
        Done(())
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Raw(());

impl Raw {
    #[expect(
        clippy::disallowed_methods,
        reason = "what another program wrote, relayed byte for byte"
    )]
    #[must_use]
    pub fn stdout(self) -> impl std::io::Write {
        super::relayed_stdout()
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "what another program wrote, relayed byte for byte"
    )]
    #[must_use]
    pub fn stderr(self) -> impl std::io::Write {
        super::relayed_stderr()
    }

    #[must_use]
    pub const fn end(self) -> Done {
        Done(())
    }
}
