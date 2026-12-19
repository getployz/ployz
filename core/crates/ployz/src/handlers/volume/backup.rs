use super::super::place;

use crate::cli::{positional, value};

pub(in crate::handlers) fn now_command(command: clap::Command) -> clap::Command {
    place::scoped(command.about("Back up a Volume to the bucket now"))
        .arg(positional("volume", true).help("Volume name"))
}

pub(in crate::handlers) fn restore_command(command: clap::Command) -> clap::Command {
    place::scoped(command.about("Restore a backup from the Cluster's bucket into a new Volume"))
        .arg(
            value("backup", None)
                .value_name("DIGEST")
                .required(true)
                .help("Restore this backup into a new Volume, Not in use, by the digest `ployz backup list` prints"),
        )
        .arg(
            value("into", None)
                .value_name("NAME")
                .required(true)
                .help("The new Volume's name"),
        )
}
