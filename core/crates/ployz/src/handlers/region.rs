//! `ployz region`: the regions Servers are in, and their names. A Server's region is its
//! `region` label; a name is only what people see, so renaming restarts nothing.

use clap::Command;

use crate::cli::positional;

pub(super) fn group(command: Command) -> Command {
    command.about("List and rename regions")
}

pub(super) fn ls_command(command: Command) -> Command {
    command.about("List regions and their Servers")
}

pub(super) fn rename_command(command: Command) -> Command {
    command
        .about("Rename a region; nothing restarts")
        .arg(positional("region", true).help("The region's key, such as default"))
        .arg(positional("name", true).help("Its new name, up to 40 characters"))
}
