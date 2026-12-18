//! `ployz schema`: the command tree, with every command at the root.

use clap::{Arg, ArgAction, ArgMatches, Command};
use serde::Serialize;

use super::verbs::{self, Approval, Json, KeepsRunning, Stdin, Surface, Verb};
use super::{Error, leaf_matches};
use crate::cli::positional;
use crate::ui::{self};

/// Where agents find the catalog, stated as a fact at the end of `ployz --help`.
pub(crate) const SIGNPOST: &str = "Command catalog: `ployz schema --json` lists every command.";

pub(super) fn schema_command(command: Command) -> Command {
    command
        .about("Print every command as JSON")
        .arg(positional("path", false).help("SERVICE or SERVICE.SETTING"))
}

pub(super) fn explain_command(command: Command) -> Command {
    command
        .about("Describe one Setting with an example")
        .arg(positional("path", true).help(
        "SERVICE.SETTING, for example web.replicas, or a Setting's name alone, such as memLimit",
    ))
}

pub(super) fn schema(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    if leaf_matches(root).get_one::<String>("path").is_some() {
        return Err(super::unavailable::feature("The settings catalog"));
    }
    let commands = serde_json::to_value(commands())?;
    out.show(&serde_json::json!({ "x-ployz-commands": commands }))
        .map_err(Into::into)
}

/// Who owns a command: this binary, or the Ployz Cloud it is signed in to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Origin {
    Compiled,
    Cloud,
}

/// One runnable command, read from the command tree itself.
#[derive(Serialize)]
pub(crate) struct CommandEntry {
    pub command: String,
    pub about: String,
    /// Whether it prints a `--json` result.
    pub json: bool,
    pub approval: Approval,
    pub surface: Surface,
    pub origin: Origin,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub keeps_running: bool,
    pub output: crate::ui::Output,
    pub args: Vec<ArgEntry>,
}

/// One argument: `--flag` or a positional `NAME`.
#[derive(Serialize)]
pub(crate) struct ArgEntry {
    pub name: String,
    pub required: bool,
    /// Whether it takes a value; a flag without one is a switch.
    pub value: bool,
    #[serde(rename = "type")]
    pub kind: ArgType,
    pub multiple: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub short: Option<char>,
    /// A positional's place, from 1.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub index: Option<usize>,
    /// Takes every remaining word, `--flags` included.
    pub trailing: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub help: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub values: Vec<String>,
    /// Arguments it cannot be given with.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub conflicts: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stdin: Option<Stdin>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub keeps_running: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ArgType {
    Boolean,
    Integer,
    String,
}

/// Every visible command with a handler, compiled or published by the Cloud whose
/// manifest is cached, in path order, with its own arguments; the root's global
/// connection flags every command shares are left out.
pub(crate) fn commands() -> Vec<CommandEntry> {
    let published = crate::published::Setup::from_env().cached();
    let mut root = crate::cli::compiled();
    if let Some(published) = &published {
        root = crate::published::attach(root, published);
    }
    root.build();
    let shared: Vec<&str> = root
        .get_arguments()
        .filter(|arg| arg.is_global_set())
        .map(|arg| arg.get_id().as_str())
        .collect();
    let mut out = Vec::new();
    walk(&root, "", &shared, published.as_ref(), &mut out);
    out.sort_by(|a, b| a.command.cmp(&b.command));
    out
}

fn walk(
    command: &Command,
    parent: &str,
    shared: &[&str],
    published: Option<&crate::published::Published>,
    out: &mut Vec<CommandEntry>,
) {
    for child in command
        .get_subcommands()
        .filter(|child| !child.is_hide_set() && child.get_name() != "help")
    {
        let path = format!("{parent}{}", child.get_name());
        let verb = verbs::find(&path);
        let classified = match verb {
            Some(verb) => Some((verb.approval, verb.surface, Origin::Compiled)),
            None => published
                .and_then(|published| published.find(&path))
                .map(|entry| {
                    let approval = if entry.asks() {
                        Approval::Always
                    } else {
                        Approval::Never
                    };
                    (approval, Surface::Cloud, Origin::Cloud)
                }),
        };
        if let Some((approval, surface, origin)) = classified {
            out.push(CommandEntry {
                json: verb.is_none_or(|verb| verb.json == Json::Result),
                about: child
                    .get_about()
                    .map(ToString::to_string)
                    .unwrap_or_default(),
                approval,
                surface,
                origin,
                keeps_running: verb.is_some_and(|verb| verb.keeps_running == KeepsRunning::Always),
                output: verb.map_or(crate::ui::Output::Result, Verb::output),
                args: args(verb, child, shared),
                command: path.clone(),
            });
        }
        walk(child, &format!("{path} "), shared, published, out);
    }
}

fn args(verb: Option<&Verb>, command: &Command, shared: &[&str]) -> Vec<ArgEntry> {
    let visible = |arg: &&Arg| {
        (!shared.contains(&arg.get_id().as_str()) || !arg.is_global_set())
            && !arg.is_hide_set()
            && !matches!(
                arg.get_action(),
                ArgAction::Help | ArgAction::HelpShort | ArgAction::HelpLong | ArgAction::Version
            )
    };
    let name = |arg: &Arg| {
        arg.get_long().map_or_else(
            || arg.get_id().as_str().to_uppercase(),
            |long| format!("--{long}"),
        )
    };
    let mut entries: Vec<ArgEntry> = command
        .get_arguments()
        .filter(visible)
        .map(|arg| {
            let value = arg.get_action().takes_values();
            let own = name(arg);
            ArgEntry {
                stdin: verb.and_then(|verb| {
                    verb.stdin
                        .iter()
                        .find(|(arg, _)| *arg == own)
                        .map(|(_, stdin)| *stdin)
                }),
                keeps_running: verb.is_some_and(
                    |verb| matches!(verb.keeps_running, KeepsRunning::With(arg) if arg == own),
                ),
                name: own,
                required: arg.is_required_set(),
                value,
                kind: arg_type(arg),
                multiple: value
                    && (matches!(arg.get_action(), ArgAction::Append)
                        || arg.get_num_args().is_some_and(|n| n.max_values() > 1)),
                default: value
                    .then(|| arg.get_default_values().first())
                    .flatten()
                    .map(|default| default.to_string_lossy().into_owned()),
                short: arg.get_short(),
                index: arg.get_index(),
                trailing: arg.is_trailing_var_arg_set(),
                help: arg.get_help().map(ToString::to_string),
                values: arg
                    .get_possible_values()
                    .iter()
                    .filter(|value| !value.is_hide_set())
                    .map(|value| value.get_name().to_owned())
                    .collect(),
                conflicts: command
                    .get_arg_conflicts_with(arg)
                    .into_iter()
                    .filter(visible)
                    .map(name)
                    .collect(),
            }
        })
        .collect();
    // clap records a conflict on one side; either side refuses the other.
    let pairs: Vec<(String, String)> = entries
        .iter()
        .flat_map(|entry| {
            entry
                .conflicts
                .iter()
                .map(|other| (other.clone(), entry.name.clone()))
        })
        .collect();
    for (of, with) in pairs {
        if let Some(entry) = entries.iter_mut().find(|entry| entry.name == of)
            && !entry.conflicts.contains(&with)
        {
            entry.conflicts.push(with);
        }
    }
    entries
}

fn arg_type(arg: &Arg) -> ArgType {
    use std::any::TypeId;
    if !arg.get_action().takes_values() {
        return if matches!(arg.get_action(), ArgAction::Count) {
            ArgType::Integer
        } else {
            ArgType::Boolean
        };
    }
    let parser = arg.get_value_parser().type_id();
    let integers = [
        TypeId::of::<u8>(),
        TypeId::of::<u16>(),
        TypeId::of::<u32>(),
        TypeId::of::<u64>(),
        TypeId::of::<usize>(),
        TypeId::of::<i32>(),
        TypeId::of::<i64>(),
    ];
    if parser == TypeId::of::<bool>() {
        ArgType::Boolean
    } else if integers.iter().any(|id| parser == *id) {
        ArgType::Integer
    } else {
        ArgType::String
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_stays_in_the_catalog_only_for_commands_that_accept_it() {
        let entries = commands();
        for (command, accepts) in [
            ("server ls", true),
            ("ps", true),
            ("deploy", true),
            ("status", true),
            ("config ls", false),
            ("org ls", false),
        ] {
            let entry = entries
                .iter()
                .find(|entry| entry.command == command)
                .unwrap();
            assert_eq!(
                entry.args.iter().any(|arg| arg.name == "--context"),
                accepts,
                "{command}"
            );
        }
    }

    #[test]
    fn a_command_that_asks_for_confirmation_is_not_never() {
        let confirming = commands()
            .into_iter()
            .filter(|entry| {
                entry
                    .args
                    .iter()
                    .any(|arg| matches!(arg.name.as_str(), "--confirm" | "--yes"))
            })
            .filter(|entry| entry.approval == Approval::Never)
            .map(|entry| entry.command)
            .collect::<Vec<_>>();
        assert!(
            confirming.is_empty(),
            "these ask for confirmation but are classified Never: {confirming:?}"
        );
    }

    #[test]
    fn every_argument_that_reads_stdin_is_marked() {
        let unmarked: Vec<String> = commands()
            .into_iter()
            .flat_map(|entry| {
                entry
                    .args
                    .into_iter()
                    .filter(|arg| {
                        arg.stdin.is_none()
                            && arg
                                .help
                                .as_deref()
                                .is_some_and(|help| help.contains("stdin"))
                    })
                    .map(move |arg| format!("{} {}", entry.command, arg.name))
            })
            .collect();
        assert!(
            unmarked.is_empty(),
            "these read stdin unmarked: {unmarked:?}"
        );
    }
}
