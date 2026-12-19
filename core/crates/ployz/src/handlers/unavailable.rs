//! The refusal for every command, or part of one, that ran through the Config Store or a
//! removed part of Ployz Cloud.

use clap::ArgMatches;
use ployz_core::RpcError;

use super::Error;
use crate::ui::{Answer, Done, Follow};

/// `what` refused: `ployz deploy`, or a part of a command such as `--history`.
pub(super) fn feature(what: &str) -> Error {
    unavailable(
        what,
        format!(
            "{what} isn't available yet. It ran through the Config Store, which Ployz no longer has; a later release brings it back."
        ),
    )
}

/// `what` refused because the part of Ployz Cloud that ran it is gone.
pub(super) fn through_cloud(what: &str) -> Error {
    unavailable(
        what,
        format!("{what} isn't available. Ployz Cloud ran it, and Cloud no longer does."),
    )
}

fn unavailable(what: &str, message: String) -> Error {
    Error::from(
        RpcError::unsupported(message).with_details(serde_json::json!({ "unavailable": what })),
    )
}

/// Naming a Project or Environment, which only the Config Store resolved to what runs.
pub(super) fn place() -> Error {
    feature("Naming a Project or Environment")
}

fn refused(root: &ArgMatches) -> Error {
    feature(&format!("ployz {}", crate::cli::command_path(root)))
}

pub(super) fn result(root: &ArgMatches, _out: Answer) -> Result<Done, Error> {
    Err(refused(root))
}

pub(super) fn events(root: &ArgMatches, _out: Follow) -> Result<Done, Error> {
    Err(refused(root))
}

/// A flag of a command that runs natively now whose part isn't rebuilt yet: hidden, and
/// refused by [`refuse_unbuilt`] with the same sentence as a command that isn't.
pub(super) fn unbuilt_switch(name: &'static str) -> clap::Arg {
    crate::cli::switch(name, None).hide(true)
}

/// [`unbuilt_switch`] for a flag that takes a value, named `value_name` in usage.
pub(super) fn unbuilt_value(name: &'static str, value_name: &'static str) -> clap::Arg {
    crate::cli::value(name, None)
        .value_name(value_name)
        .hide(true)
}

/// Refuse the first of `ids` given on the command line.
pub(super) fn refuse_unbuilt(root: &ArgMatches, ids: &[&str]) -> Result<(), Error> {
    let leaf = super::leaf_matches(root);
    let given = ids
        .iter()
        .find(|id| leaf.value_source(id) == Some(clap::parser::ValueSource::CommandLine));
    match given {
        Some(id) => Err(feature(&format!(
            "ployz {} --{id}",
            crate::cli::command_path(root)
        ))),
        None => Ok(()),
    }
}
