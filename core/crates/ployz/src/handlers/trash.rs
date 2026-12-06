//! `ployz trash rm`: delete a Project or Environment in Trash for good, now. Listing and
//! restoring are Cloud's published `trash ls` and `trash restore`.

use clap::{ArgMatches, Command};
use ployz_core::RpcErrorCode;
use ployz_store::{DeleteNow, EnvironmentName, ProjectName};

use super::store::store;
use super::{Error, leaf_matches, required};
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
             instead of when its time there is up. Whatever of it is still on the Servers \
             comes off first. It can't be restored after this. It asks first; without a \
             terminal, pass --yes.",
        )
        .arg(positional("name", true).help(
            "What to delete, as ployz trash ls names it: a Project, as shop, or one of its \
             Environments, as shop/staging",
        ))
        .arg(crate::cli::yes("Delete without asking"))
}

pub(super) fn rm(root: &ArgMatches, out: crate::ui::Answer) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let place = required(matches, "name")?;
    let (project, environment) = match place.split_once('/') {
        Some((project, environment)) => (project, Some(EnvironmentName::parse(environment)?)),
        None => (place.as_str(), None),
    };
    let project = ProjectName::parse(project)?;
    if !crate::yes::said(matches) {
        crate::ui::confirm(
            &format!("Delete {place} for good? You can't restore it after this."),
            |why| {
                Error::coded(
                    RpcErrorCode::ConfirmationRequired,
                    format!(
                        "Deleting {place} for good needs your yes, and {why}. Nothing deleted."
                    ),
                )
                .hint(crate::cli::Rerun::again(root).switch("yes"))
            },
            "Nothing deleted.",
        )?;
    }
    let removal = store(root)?.write(&DeleteNow {
        project,
        environment,
    })?;
    out.done(&removal, format_args!("Deleted {place} for good."))
}
