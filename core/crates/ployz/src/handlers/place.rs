//! The arguments authoring commands share: the `--project`/`--env` scope and the
//! Service names they take.

use clap::Arg;

use crate::cli::value;
use crate::env;

/// `--project`: which Project a command addresses.
pub(crate) fn project_arg() -> Arg {
    value("project", None)
        .env(env::PROJECT)
        .hide_env_values(true)
        .help("Project [default: the only Project]")
}

/// `--project` and `--env`, which every Environment-scoped command takes.
pub(crate) fn scoped(command: clap::Command) -> clap::Command {
    command.arg(project_arg()).arg(
        value("env", None)
            .env(env::ENVIRONMENT)
            .hide_env_values(true)
            .help("Environment [default: the Project's Default Environment]"),
    )
}
