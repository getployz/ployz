use super::place;

use clap::Command;

use crate::cli::switch;

pub(super) fn init_command(command: Command) -> Command {
    place::scoped(command.about("Write ployz.ts from an Environment as it stands"))
        .arg(switch("types", None).help("Only refresh the editor types in .ployz/"))
}
