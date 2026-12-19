use super::super::place;

use clap::Command;

use crate::cli::{positional, switch, value};

pub(in crate::handlers) fn add_command(command: Command) -> Command {
    place::scoped(command
            .about("Copy a Volume read-only onto another Server; `mirror ls` lists them, `mirror rm` deletes one")
            .args_conflicts_with_subcommands(true)
            .subcommand_negates_reqs(true),
    )
    .arg(positional("volume", true).help("Volume name"))
    .arg(
        value("to", None)
            .value_name("SERVER")
            .required(true)
            .help("The Server that gets the Mirror; it shows as VOLUME-SERVER"),
    )
    .arg(switch("wait", None).help("Wait until the Mirror holds its first copy"))
}

pub(in crate::handlers) fn remove_command(command: Command) -> Command {
    place::scoped(command.about("Delete a Volume's Mirror"))
        .arg(positional("mirror", true).value_name("VOLUME-SERVER").help(
            "The Mirror, named by its Volume and Server, like data-web-2; or the Volume, with --on",
        ))
        .arg(
            value("on", None)
                .value_name("SERVER")
                .help("The Server that holds the Mirror"),
        )
        .arg(crate::cli::yes("Delete without asking"))
}

pub(in crate::handlers) fn list_command(command: Command) -> Command {
    place::scoped(command.about("List a Volume's Mirrors and how far behind each is"))
        .arg(positional("volume", true).help("Volume name"))
}
