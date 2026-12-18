use super::place::scoped;

use clap::{Command, ValueHint};

use crate::cli::{base, value};

pub(super) fn command(command: Command) -> Command {
    super::deploy::following(scoped(base(command, "Deploy this directory: create and link its Project if needed, upload, build and deploy it",
    )))
    .hide(true)
    .arg(
        value("server", None)
            .value_name("USER@HOST")
            .value_hint(ValueHint::Hostname)
            .help("First add this Server over SSH, as `ployz server add` does; the first founds the Cluster"),
    )
    .arg(
        crate::cli::switch("reset", None)
            .requires("server")
            .help("Reset the --server if it already runs Ployz, before adding it"),
    )
    .arg(
        crate::cli::switch("no-prune", None).help(
            "Keep Services running in the Environment that it doesn't hold. Deploying removes \
             them by default",
        ),
    )
    .arg(crate::cli::yes(
        "Sign without asking, as deploy --yes does, and delete the data of any Volume this \
         deploy deletes",
    ))
    .arg(crate::cli::reviewed_version().hide(true))
    .arg(crate::cli::approve())
    .arg(crate::cli::no_wait())
}
