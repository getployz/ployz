//! Browse and install application templates from the online catalog or a local JSON file.

use clap::{ArgAction, Command};

use super::place;
use crate::cli::{base, positional, value};

pub(super) fn group(command: Command) -> Command {
    base(command, "Browse and install application templates").arg_required_else_help(true)
}

pub(super) fn list_command(command: Command) -> Command {
    command.about("List application templates").arg(
        value("kind", None)
            .value_parser(["template", "database"])
            .help("List only templates or only databases"),
    )
}

pub(super) fn show_command(command: Command) -> Command {
    command
        .about("Show a template's services, volumes, public routes, and inputs")
        .arg(positional("template", true).help("Template ID, such as n8n or postgres"))
        .arg(variant_arg())
}

fn variant_arg() -> clap::Arg {
    value("variant", None)
        .value_name("VARIANT")
        .help("Which variant of the template, such as queue for n8n; the default when omitted")
}

pub(super) fn install_command(command: Command) -> Command {
    place::scoped(command.about("Stage an application template into an Environment"))
        .arg(
            positional("template", false)
                .conflicts_with("file")
                .help("Template ID, such as n8n or postgres"),
        )
        .arg(
            value("file", None)
                .value_name("PATH")
                .conflicts_with("template")
                .help("Install a TemplateSpec JSON file from PATH, or - for stdin"),
        )
        .arg(variant_arg().conflicts_with("file"))
        .arg(
            value("name", None)
                .value_name("PREFIX")
                .help("Prefix for staged Service, Volume, and Config names"),
        )
        .arg(
            value("set", None)
                .action(ArgAction::Append)
                .value_name("KEY=VALUE")
                .help("Set a non-secret template input; repeatable (refuses secret inputs)"),
        )
        .arg(
            value("secret-file", None)
                .action(ArgAction::Append)
                .value_name("KEY=PATH")
                .help("Read a secret template input from PATH (- for stdin); repeatable"),
        )
        .arg(
            value("domain", None)
                .action(ArgAction::Append)
                .value_name("MEMBER=generated|HOST|none")
                .help("Override a public member's domain; repeatable"),
        )
}
