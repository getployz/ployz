//! `ployz schema` and `ployz explain`: the command tree and the settings catalog,
//! which need no Store, and completion of Setting paths.

use clap::{Arg, ArgAction, ArgMatches, Command};
use clap_complete::engine::{ArgValueCompleter, CompletionCandidate};
use ployz_core::ServiceName;
use ployz_core::error_chain;
use ployz_store::catalog::{self, Explained};
use ployz_store::{EnvironmentQuery, SettingPath};
use serde::Serialize;
use serde_json::Value;

use super::verbs::{self, Approval, Json, KeepsRunning, Stdin, Surface, Verb};
use super::{Error, leaf_matches};
use crate::cli::positional;
use crate::ui::{self, Fields};

/// Where agents find the catalog, stated as a fact at the end of `ployz --help`.
pub(crate) const SIGNPOST: &str = "Settings catalog: `ployz schema --json` lists every command and Setting; `ployz explain SERVICE.SETTING` describes one Setting.";

pub(super) fn schema_command(command: Command) -> Command {
    command
        .about("Print the settings catalog as JSON Schema, with every command at the root: all of it, one Service, or one Setting")
        .arg(
            positional("path", false)
                .help("SERVICE or SERVICE.SETTING")
                .add(setting_paths()),
        )
}

pub(super) fn explain_command(command: Command) -> Command {
    command
        .about("Describe one Setting with an example")
        .arg(
            positional("path", true)
                .help("SERVICE.SETTING, for example web.replicas, or a Setting's name alone, such as memLimit")
                .add(setting_paths()),
        )
}

pub(super) fn schema(root: &ArgMatches) -> Result<(), Error> {
    let path = leaf_matches(root).get_one::<String>("path");
    let mut schema = catalog::schema(path.map(String::as_str)).map_err(|mut error| {
        // The Service as typed, when it is one; output never repeats other typed text.
        let service = path
            .and_then(|path| path.split('.').next())
            .and_then(|service| ServiceName::parse(service).ok())
            .map_or_else(|| "<SERVICE>".to_owned(), |service| service.to_string());
        error.message = error_chain::then_sentence(
            &error.message,
            &format!(
                "`ployz schema` takes SERVICE or SERVICE.SETTING; `ployz schema {service}` lists its Settings"
            ),
        );
        error
    })?;
    if let (None, Some(object)) = (path, schema.as_object_mut()) {
        object.insert("x-ployz-commands".into(), serde_json::to_value(commands())?);
    }
    crate::ui::show(&schema)?;
    Ok(())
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
    /// The kind of output it has: `result`, `events`, `lines` or `raw`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<crate::ui::Output>,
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
                output: verb.and_then(Verb::output),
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

/// One Setting with a command that sets it.
#[derive(Serialize)]
struct Explanation {
    path: String,
    schema: Value,
    example: String,
}

/// The Service a Setting named alone is explained on; output says `SERVICE` instead.
const ANY_SERVICE: &str = "service";

pub(super) fn explain(root: &ArgMatches) -> Result<(), Error> {
    let typed = leaf_matches(root)
        .get_one::<String>("path")
        .expect("path is required");
    let path = in_catalog_case(typed);
    let Explained { path, schema } = if path.contains('.') {
        catalog::explain(&path)?
    } else {
        let generic = format!("{ANY_SERVICE}.{path}");
        catalog::explain(&generic).map_err(|refused| {
            // A Setting that needs an entry, such as `mounts`: the catalog says how to name one.
            if SettingPath::parse(&format!("{generic}.entry")).is_ok() {
                return Error::from(refused);
            }
            Error::usage(format!(
                "{typed:?} is no Setting. Explain one as SERVICE.SETTING, such as web.memLimit; `ployz get SERVICE` lists a Service's Settings"
            ))
        })?
    };
    let named_alone = !typed.contains('.');
    let shown = |path: &SettingPath| {
        let path = path.to_string();
        match path.strip_prefix(&format!("{ANY_SERVICE}.")) {
            Some(setting) if named_alone => format!("SERVICE.{setting}"),
            _ => path,
        }
    };
    let example = match schema.pointer("/examples/0") {
        Some(Value::String(text)) => text.clone(),
        Some(value) => value.to_string(),
        None => String::new(),
    };
    let example = match path.domains_of() {
        Some(_) if named_alone => "ployz domain add SERVICE".to_owned(),
        Some(service) => shell_words::join(["ployz", "domain", "add", service.as_str()]),
        None => shell_words::join(["ployz", "set", &format!("{}={example}", shown(&path))]),
    };
    let explanation = Explanation {
        path: shown(&path),
        schema,
        example,
    };
    let schema = &explanation.schema;
    let text = |key: &str| schema.get(key).and_then(Value::as_str).unwrap_or_default();
    let mut record = Fields::new()
        .field("setting", &explanation.path)
        .field("title", text("title"))
        .field("description", text("description"))
        .field("type", type_of(schema));
    if let Some(values) = schema.get("enum") {
        record.push("allowed", values);
    }
    // The bounds the Store enforces, so a refused value needs no second read: the
    // schema's own, or its number alternative's (a memory limit also takes a size).
    let bounded = schema
        .get("anyOf")
        .and_then(Value::as_array)
        .and_then(|options| options.iter().find(|one| one.get("maximum").is_some()))
        .unwrap_or(schema);
    let low = bounded
        .get("minimum")
        .map(|low| format!("at least {low}"))
        .or_else(|| {
            bounded
                .get("exclusiveMinimum")
                .map(|low| format!("above {low}"))
        });
    let high = bounded.get("maximum").map(|high| format!("at most {high}"));
    match (low, high) {
        (Some(low), Some(high)) => record.push("range", format_args!("{low}, {high}")),
        (Some(bound), None) | (None, Some(bound)) => record.push("range", bound),
        (None, None) => {}
    }
    if let Some(default) = schema.get("default") {
        record.push("default", default);
    }
    record.push("applies", text("x-ployz-apply"));
    record.push("example", &explanation.example);
    ui::fields(&explanation, &record)
}

/// `path` with its Setting's name in the catalog's case, so `web.memlimit` and `MEMLIMIT`
/// name `memLimit`. Paths into volumes, configs and setup are left as typed.
fn in_catalog_case(path: &str) -> String {
    let (service, rest) = match path.split_once('.') {
        Some((service, rest)) => (Some(service), rest),
        None => (None, path),
    };
    if matches!(service, Some("setup" | "volumes" | "configs")) || path.starts_with('@') {
        return path.to_owned();
    }
    let (name, tail) = rest
        .split_once('.')
        .map_or((rest, None), |(name, tail)| (name, Some(tail)));
    let Some(known) = catalog::complete(&format!("{ANY_SERVICE}."))
        .into_iter()
        .filter_map(|setting| Some(setting.split_once('.')?.1.to_owned()))
        .find(|setting| setting.eq_ignore_ascii_case(name))
    else {
        return path.to_owned();
    };
    [service, Some(known.as_str()), tail]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(".")
}

/// A schema's type, or its alternatives' (`string or object`) when it has several.
fn type_of(schema: &Value) -> String {
    if let Some(kind) = schema.get("type").and_then(Value::as_str) {
        return kind.to_owned();
    }
    let mut kinds: Vec<&str> = schema
        .get("anyOf")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|alternative| alternative.get("type")?.as_str())
        .collect();
    kinds.dedup();
    kinds.join(" or ")
}

/// Completes `SERVICE.SETTING`: Service names from the Store when it is reachable,
/// then the catalog's Settings once a Service is typed, and the Environment's own
/// variables (`SERVICE.env.KEY`) and mounts (`SERVICE.mounts.VOLUME`).
pub(crate) fn setting_paths() -> ArgValueCompleter {
    ArgValueCompleter::new(|current: &std::ffi::OsStr| {
        let current = current.to_string_lossy();
        let stored = stored_paths();
        let paths = if current.contains('.') {
            let mut paths = catalog::complete(&current);
            paths.extend(
                stored
                    .into_iter()
                    .filter(|path| path.starts_with(current.as_ref())),
            );
            paths.sort();
            paths.dedup();
            paths
        } else {
            let mut services: Vec<String> = stored
                .iter()
                .filter_map(|path| path.split('.').next())
                .filter(|service| service.starts_with(current.as_ref()))
                .map(|service| format!("{service}."))
                .collect();
            services.dedup();
            services
        };
        paths.into_iter().map(CompletionCandidate::new).collect()
    })
}

/// Every Setting path of the scoped Environment, or none when the Store is out of
/// reach. Completion sees no flags, so scope comes from `PLOYZ_PROJECT`, `PLOYZ_ENV`
/// and the directory link.
fn stored_paths() -> Vec<String> {
    let scope = || -> Option<Vec<String>> {
        let config = std::env::var(crate::env::CONFIG)
            .unwrap_or_else(|_| crate::context::default_config_path());
        let config = crate::context::expand_home(std::path::Path::new(&config));
        let store = super::store::backend_at(&config).ok()??;
        let environment = super::link::scope_from_env(&config).ok()?.at();
        let query = EnvironmentQuery {
            environment,
            path: None,
            all: true,
        };
        let view = store.read(&query).ok()?;
        Some(
            view.region_row()
                .into_iter()
                .chain(view.settings)
                .map(|row| row.path.to_string())
                .collect(),
        )
    };
    scope().unwrap_or_default()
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

    #[test]
    fn a_variable_reads_as_its_alternatives() {
        let variable = catalog::explain("web.env.KEY").unwrap().schema;
        assert_eq!(type_of(&variable), "string or object");
        let replicas = catalog::explain("web.replicas").unwrap().schema;
        assert_eq!(type_of(&replicas), "integer or object or array");
        let domains = catalog::explain("web.domains").unwrap().schema;
        assert_eq!(type_of(&domains), "array");
    }

    #[test]
    fn auto_deploy_promises_a_deploy_only_for_pushes_the_app_delivers() {
        let auto_deploy = catalog::explain("web.autoDeploy").unwrap().schema;
        assert_eq!(
            auto_deploy
                .get("description")
                .and_then(Value::as_str)
                .unwrap(),
            "Deploy the Environment's Saved State on each GitHub App push to its branch. Takes effect at once."
        );
    }
}
