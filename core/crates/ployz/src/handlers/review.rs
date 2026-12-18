//! `ployz diff` and `discard`: review staged changes in the Config Store, or undo
//! them.

use super::place::scoped;
use clap::Command;

use crate::cli::{positional, switch, value};

pub(super) fn diff_command(command: Command) -> Command {
    scoped(command.about("Show staged Service, Volume and Config changes"))
}

pub(super) fn history_command(command: Command) -> Command {
    // Global, so `--project`/`--env` reach the action before or after its name.
    scoped(command.about("Show saved versions to undo or roll back to"))
        .mut_arg("project", |arg| arg.global(true))
        .mut_arg("env", |arg| arg.global(true))
        .subcommand_required(false)
        .arg(
            value("limit", None)
                .value_parser(clap::value_parser!(u32).range(1..))
                .help("How many of the newest versions to show [default: 50]"),
        )
}

pub(super) fn restore_command(command: Command) -> Command {
    history_action(
        command,
        "Roll back to a saved version's settings. Deploy to apply.",
    )
}

pub(super) fn undo_command(command: Command) -> Command {
    history_action(
        command,
        "Undo one saved version's changes. Deploy to apply.",
    )
    .arg(
        value("change", None)
            .help("Undo only this change, by its path in ployz history, e.g. web.env.LOG_LEVEL"),
    )
}

fn history_action(command: Command, about: &'static str) -> Command {
    command
        .about(about)
        .arg(
            positional("revision", true)
                .value_parser(clap::value_parser!(u64))
                .help("The version's number, from ployz history"),
        )
        .arg(version())
        .arg(
            switch("preview", None)
                .help("Show changes and overwritten draft fields without writing"),
        )
        .arg(
            switch("accept-overwrite", None)
                .help("Accept the reviewed draft fields being overwritten"),
        )
}

pub(super) fn discard_command(command: Command) -> Command {
    scoped(command.about("Undo staged Service, Volume, Config or Setting changes"))
        .arg(
            positional("path", false)
                .help("SERVICE, SERVICE.SETTING, volumes.VOLUME, configs.CONFIG or a `ployz diff` row [default: everything]"),
        )
        .arg(version())
        .arg(value("target", None).value_parser(["head", "saved", "review"])
            .help("Head resets deploy changes; saved abandons draft reversals; review returns everything to the latest save [default: head, or saved for a path only saved lists]"))
}

fn version() -> clap::Arg {
    value("version", None).help("Refuse unless this is still the latest `ployz diff` version")
}
