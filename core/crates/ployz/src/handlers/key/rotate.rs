//! `ployz key rotate`: replace a CI or agent key with a new one holding the same grant.

use clap::Command;

use super::{LEAKED, code_arg};
use crate::cli::base;
use crate::handlers::deploy;

pub(crate) fn rotate_command(command: Command) -> Command {
    base(
        command,
        "Replace an agent key, and redeploy what it signed. Not available in this release",
    )
    .after_help(format!(
        "{LEAKED}\n\n\
         It follows each redeploy to the end, and removes the old key only once every \
         one applied. If it stops before that, run the same command again. Put the new \
         PLOYZ_KEY where CI deploys from as soon as it prints: a deploy with the old key \
         keeps the old key trusted.\n\n\
         Examples:\n  ployz key rotate mmg42klgyq"
    ))
    .arg(deploy::events_arg())
    .arg(code_arg())
}
