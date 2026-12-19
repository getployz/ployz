//! Configs in the Config Store: named folders of small text files that Services
//! mount read-only. Create one, put and remove its files, mount it into Services,
//! rename and delete it. Every change is staged in Working State until a Deploy.
//! A file reads Service variables as `${{ SERVICE.KEY }}`.

use clap::{ArgAction, Command};
use ployz_core::config::FileMode;

use super::place;
use crate::cli::{base, positional, switch, value};

pub(super) fn group(command: Command) -> Command {
    base(
        command,
        "Manage Configs: folders of text files Services mount",
    )
    .arg_required_else_help(true)
}

pub(super) fn create_command(command: Command) -> Command {
    place::scoped(command.about("Add a Config; staged until you deploy"))
        .arg(positional("name", true).help("Config name, unique in the Environment"))
        .arg(
            value("mount", None)
                .action(ArgAction::Append)
                .value_name("SERVICE:/DIR")
                .help("Mount it into a Service at an absolute directory; repeatable"),
        )
}

pub(super) fn put_command(command: Command) -> Command {
    place::scoped(command.about("Write one file into a Config, from --from or stdin; staged"))
        .arg(positional("config", true).help("Config name"))
        .arg(
            positional("file", true)
                .help("Path inside the Config, like nginx.conf or conf.d/site.conf"),
        )
        .arg(
            value("from", None)
                .value_name("PATH")
                .help("Read the file from PATH instead of stdin; - is stdin"),
        )
        .arg(
            value("mode", None)
                .value_name("OCTAL")
                .value_parser(|mode: &str| {
                    FileMode::parse(mode)
                        .map_err(|_| "Use an octal mode from 0000 to 0777, like 0644")
                })
                .help("Permission bits [default: 0444, or the file's current mode]"),
        )
        .arg(
            switch("executable", None)
                .conflicts_with("mode")
                .help("Shorthand for --mode 0555"),
        )
        .arg(id_flag(
            "uid",
            "Owning user ID [default: 0, or the file's current owner]",
        ))
        .arg(id_flag(
            "gid",
            "Owning group ID [default: 0, or the file's current group]",
        ))
}

pub(super) fn remove_file_command(command: Command) -> Command {
    place::scoped(command.about("Remove one file from a Config; staged"))
        .arg(positional("config", true).help("Config name"))
        .arg(positional("file", true).help("Path of the file inside the Config"))
}

pub(super) fn inspect_command(command: Command) -> Command {
    place::scoped(command.about("Show a Config, its files' text and its mounts"))
        .arg(positional("config", true).help("Config name"))
}

pub(super) fn list_command(command: Command) -> Command {
    place::scoped(command.about("List Configs and what the next Deploy does to them"))
}

pub(super) fn rename_command(command: Command) -> Command {
    place::scoped(command.about("Rename a Config; its files and mounts stay"))
        .arg(positional("config", true).help("Config name"))
        .arg(positional("name", true).help("Its new name, unique in the Environment"))
}

pub(super) fn delete_command(command: Command) -> Command {
    place::scoped(command.about("Remove a Config and unmount it everywhere"))
        .arg(positional("config", true).help("Config name"))
}

pub(super) fn mount_command(command: Command) -> Command {
    place::scoped(command.about("Mount a Config into a Service at a directory"))
        .arg(positional("service", true).help("Service name"))
        .arg(positional("config", true).help("Config name"))
        .arg(positional("dir", false).help("Absolute directory, like /etc/nginx/conf.d"))
        .override_usage("ployz config mount [OPTIONS] <SERVICE> <CONFIG> <DIR>")
}

pub(super) fn unmount_command(command: Command) -> Command {
    place::scoped(command.about("Unmount a Config from a Service"))
        .arg(positional("service", true).help("Service name"))
        .arg(positional("config", true).help("Config name"))
}

fn id_flag(name: &'static str, help: &'static str) -> clap::Arg {
    value(name, None)
        .value_name("ID")
        .value_parser(clap::value_parser!(u32))
        .help(help)
}
