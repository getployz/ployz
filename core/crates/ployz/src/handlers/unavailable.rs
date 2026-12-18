//! The answer of every command, and every part of one, that ran through the Config
//! Store or a part of Ployz Cloud this release removes.

use clap::ArgMatches;
use ployz_core::RpcError;

use super::Error;
use crate::ui::{Answer, Done, Follow, Raw};

/// `what` refused: `ployz deploy`, or a part of a command such as `--history`.
pub(super) fn feature(what: &str) -> Error {
    unavailable(
        what,
        format!(
            "{what} isn't available yet. It ran through the Config Store, which this release removes, and a later release brings it back."
        ),
    )
}

/// `what` refused because the part of Ployz Cloud that ran it is gone.
pub(super) fn through_cloud(what: &str) -> Error {
    unavailable(
        what,
        format!(
            "{what} isn't available in this release. Ployz Cloud ran it, and this release removes that part of Cloud."
        ),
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

pub(super) fn raw(root: &ArgMatches, _out: Raw) -> Result<Done, Error> {
    Err(refused(root))
}
