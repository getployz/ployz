//! `ployz get`, `set` and `unset`: read and edit Settings in the Config Store.
//!
//! Variables are `SERVICE.env.KEY`; a secret's value comes only from stdin
//! (`--secret`) or an env file, and reads show it as `{"secret": true}`.
//!
//! `get` narrows by depth: the whole Environment shows what differs from a default
//! (`--all` adds the rest), `get SERVICE` shows every Setting and its domains plus
//! the `values` object that `set SERVICE --patch` takes back.

use super::place::scoped;
use clap::{Arg, ArgAction, Command};

use crate::cli::{positional, switch, value};

pub(super) fn get_command(command: Command) -> Command {
    scoped(command.about("Show Settings: every Service, one Service, or one Setting"))
        .arg(positional("path", false).help("SERVICE, SERVICE.SETTING or SERVICE.env.KEY"))
        .arg(switch("all", None).help("Include Settings at their default across the Environment"))
}

pub(super) fn set_command(command: Command) -> Command {
    scoped(command.about("Stage Setting values"))
        .arg(
            positional("assignment", true)
                .action(ArgAction::Append)
                .value_name("PATH=VALUE")
                .help("For example web.replicas=3 or web.env.LOG_LEVEL=info; the SERVICE a --patch or --from-env-file applies to; web.env.KEY or web.registryCredential for --secret"),
        )
        .arg(
            value("patch", None)
                .conflicts_with_all(["secret", "from-env-file"])
                .value_name("JSON")
                .help("Set a Service's Settings from an object shaped like `get SERVICE --json` values; omitted Settings stay; - reads stdin"),
        )
        .arg(
            switch("secret", None)
                .help("Seal a value read from stdin: set web.env.KEY --secret, or set web.registryCredential --secret --username octo for a private image's token. With --from-env-file, seal every value"),
        )
        .arg(
            value("registry", None)
                .value_name("HOST")
                .help("Registry the credentials are for, like ghcr.io"),
        )
        .arg(
            value("username", None)
                .value_name("NAME")
                .requires("secret")
                .conflicts_with("from-env-file")
                .help("Registry username for the token, like octo"),
        )
        .arg(
            value("from-env-file", None)
                .value_name("FILE")
                .help("Set a Service's variables from a .env file; - reads stdin. Variables that are secret stay secret"),
        )
        .arg(
            value("rename", None)
                .value_name("NAME")
                .conflicts_with_all(["patch", "secret", "from-env-file"])
                .help("Rename the variable SERVICE.env.KEY to NAME; its value moves with it, and a secret stays sealed"),
        )
        .arg(
            switch("update-references", None)
                .requires("rename")
                .help("With --rename: switch the variables that reference it to the new name too"),
        )
        .arg(expect())
}

pub(super) fn unset_command(command: Command) -> Command {
    scoped(command.about("Return Settings to their defaults"))
        .arg(
            positional("path", true)
                .action(ArgAction::Append)
                .help("SERVICE.SETTING, or SERVICE.env.KEY to delete a variable"),
        )
        .arg(expect())
}

// Parsed by the handler, not clap: clap's error would echo the rejected value.
pub(super) fn expect() -> Arg {
    value("expect", None)
        .value_name("REVISION")
        .help("Refuse unless Working State is still at this revision")
}

pub(super) fn update_command(command: Command) -> Command {
    scoped(command.about("Stage a Service's update to its newest image or commit"))
        .arg(positional("service", true).help("The Service to update"))
        .arg(expect())
}
