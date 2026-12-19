use super::super::place;
use clap::Command;

use crate::cli::{positional, value};

pub(in crate::handlers) fn command(command: Command) -> Command {
    place::scoped(command.about("Take a snapshot of a Volume that Ployz keeps until you delete it"))
        .arg(positional("volume", true).help("Volume name"))
}

pub(in crate::handlers) fn list_command(command: Command) -> Command {
    place::scoped(command.about("List a Volume's snapshots, newest first"))
        .arg(positional("volume", true).help("Volume name"))
}

pub(in crate::handlers) fn rollback_command(command: Command) -> Command {
    place::scoped(
        command.about(
            "Restore a Volume to one of its snapshots as a new Volume, mounted in its place",
        ),
    )
    .arg(positional("volume", true).help("Volume name"))
    .arg(
        value("to", None)
            .value_name("SNAPSHOT")
            .required(true)
            .help("The snapshot, as `ployz volume snapshot` prints it"),
    )
    .arg(crate::cli::yes("Roll back without asking"))
}
