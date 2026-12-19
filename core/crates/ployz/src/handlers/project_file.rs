use super::place;
use std::path::PathBuf;

use clap::Command;

use crate::cli::{switch, value, yes};

pub(super) fn plan_command(command: Command) -> Command {
    place::scoped(command.about("Show what ployz.ts changes in an Environment"))
        .arg(file_arg())
        .arg(
            value("out", None)
                .value_name("PATH")
                .value_parser(clap::value_parser!(PathBuf))
                .help("Save the plan to PATH for ployz apply --plan"),
        )
        .arg(show_values_arg())
        .arg(
            switch("detailed-exit-code", None)
                .help("Exit 6 when the plan has changes and 0 when it has none"),
        )
}

pub(super) fn apply_command(command: Command) -> Command {
    place::scoped(command.about("Stage what ployz.ts changes in an Environment"))
        .arg(file_arg())
        .arg(
            value("plan", None)
                .value_name("PATH")
                .value_parser(clap::value_parser!(PathBuf))
                .help("Apply the plan ployz plan --out saved, if nothing moved since"),
        )
        .arg(yes(
            "Don't ask. A plan that removes something also needs --confirm-destructive",
        ))
        .arg(
            switch("confirm-destructive", None)
                .help("With --yes, remove what the plan removes, and its data, without asking"),
        )
        .arg(show_values_arg())
}

fn show_values_arg() -> clap::Arg {
    switch("show-values", None)
        .help("Show variable values and Config file contents instead of hiding them")
}

fn file_arg() -> clap::Arg {
    value("file", None)
        .value_name("PATH")
        .value_parser(clap::value_parser!(PathBuf))
        .help("ployz.ts to read [default: the nearest one]")
}
