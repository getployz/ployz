use clap::Command;

use crate::cli::{base, positional};

pub(super) fn group(command: Command) -> Command {
    base(
        command,
        "List, restore and delete Projects and Environments in Trash",
    )
}

pub(super) fn rm_command(command: Command) -> Command {
    base(command, "Delete a Project or Environment in Trash for good")
        .long_about(
            "Delete a Project, or one of its Environments, that is in Trash for good now, \
             instead of when its time there is up. Wait until it is off the Servers: while it \
             is still coming off, this is refused. It can't be restored after this. It asks first; without a \
             terminal, pass --yes.",
        )
        .arg(positional("name", true).help(
            "What to delete, as ployz trash ls names it: a Project, as shop, or one of its \
             Environments, as shop/staging",
        ))
        .arg(crate::cli::yes("Delete without asking"))
}
