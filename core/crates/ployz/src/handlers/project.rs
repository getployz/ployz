//! `ployz project`: Projects in the Config Store. `rm` removes a Project through
//! the same teardown path as `env rm`, one Environment at a time.

use clap::Command;

use super::deploy;
use crate::cli::{base, positional};

pub(super) fn group(command: Command) -> Command {
    command.about("Manage Projects")
}

pub(super) fn new_command(command: Command) -> Command {
    command
        .about("Create a Project with its Default Environment, production")
        .arg(positional("name", true).help("The new Project's name, unique in the Organization"))
}

pub(super) fn ls_command(command: Command) -> Command {
    command.about("List the Organization's Projects")
}

pub(super) fn rename_command(command: Command) -> Command {
    command
        .about("Rename a Project; its running Environments keep their Namespaces")
        .arg(positional("project", true).help("The Project to rename"))
        .arg(positional("name", true).help("Its new name, unique in the Organization"))
}

pub(super) fn rm_command(command: Command) -> Command {
    deploy::following(
        base(
            command,
            "Remove a Project: every Environment from the Servers first, then from Ployz",
        )
        .long_about(
            "Remove a Project. Each Environment that ran is taken off the Servers by \
                 a removal Deployment, Branches before their Parents and the Default \
                 Environment last, deleting their deployed Volumes; then the Project \
                 waits in Trash, where ployz project restore brings it back, until its \
                 configuration and history go for good. It lists what goes and asks \
                 first; without a terminal, pass --yes. If a removal doesn't apply, the \
                 same command finishes it.",
        )
        .arg(positional("name", true).help("The Project to remove"))
        .arg(crate::cli::yes("Remove without asking"))
        .arg(crate::cli::reviewed_version()),
    )
}

pub(super) fn restore_command(command: Command) -> Command {
    command
        .about("Restore a Project from Trash")
        .long_about(
            "Restore a Project someone removed, while it is in Trash, with every \
             Environment it had. Deploy them to run their Services again.",
        )
        .arg(positional("name", true).help("The Project to restore"))
}
