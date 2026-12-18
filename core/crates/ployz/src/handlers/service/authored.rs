//! Authored Services in the Config Store: add, list, inspect, rename and remove.
//! Every change is staged in Working State until a Deploy ships it.

use clap::Command;

use super::super::place;
use crate::cli::{positional, value};

pub(crate) fn add_command(command: Command) -> Command {
    place::scoped(command.about("Add a Service; it is staged until a Deploy"))
        .arg(positional("name", true).help("Service name, also its Private DNS name"))
        .arg(
            value("image", None)
                .value_name("REF")
                .help("Container image to run [default: none, an empty Service]"),
        )
        .arg(
            value("repo", None)
                .value_name("OWNER/REPO[@BRANCH]")
                .conflicts_with("image")
                .help("GitHub repository to build; Ployz checks it and the branch (default: its default branch)"),
        )
        .arg(
            value("template", None)
                .value_name("DATABASE")
                .conflicts_with_all(["image", "repo"])
                .help("Template to add as this Service, such as postgres or redis"),
        )
}

pub(crate) fn list_command(command: Command) -> Command {
    place::scoped(command.about("List Services and what the next Deploy does to them"))
}

pub(crate) fn inspect_command(command: Command) -> Command {
    place::scoped(command.about("Show a Service, its Settings and staged changes"))
        .arg(positional("service", true).help("Service name"))
}

pub(crate) fn rename_command(command: Command) -> Command {
    place::scoped(
        command.about("Rename a Service; its Private DNS name and references stay the same"),
    )
    .arg(positional("service", true).help("Service name"))
    .arg(positional("name", true).help("The new name"))
}

pub(crate) fn remove_command(command: Command) -> Command {
    place::scoped(command.about("Remove a Service; it keeps running until a Deploy removes it"))
        .arg(positional("service", true).help("Service name"))
}
