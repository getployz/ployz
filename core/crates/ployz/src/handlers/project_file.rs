//! `ployz plan` and `ployz apply`: a project's `ployz.ts`, evaluated on this computer,
//! staged as the changes it makes to an Environment.

use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};

use clap::{ArgMatches, Command};
use ployz_core::{Hint, RpcErrorCode};
use ployz_project::{EvalError, Evaluation, Modules};
use ployz_store::{
    AppliedQuery, AppliedView, EnvironmentName, EnvironmentRef, EnvironmentSummary, ProjectChange,
    ProjectChangeKind, ProjectName, ProjectNode, ProjectPlanQuery, ProjectPlanView, Revision,
    TemplateSpec,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::store::{self, Store};
use super::{Error, leaf_matches};
use crate::cli::{Rerun, value, yes};
use crate::template_catalog::Catalog;
use crate::ui::{self, Next};

const FILE: &str = "ployz.ts";
const PLAN_VERSION: u32 = 1;
const KEY_PREFIXES: &[&str] = &[
    "sk_live_",
    "sk_test_",
    "rk_live_",
    "ghp_",
    "gho_",
    "github_pat_",
    "xoxb-",
    "xoxp-",
    "-----BEGIN",
];

pub(super) fn plan_command(command: Command) -> Command {
    store::scoped(command.about("Show what ployz.ts changes in an Environment"))
        .arg(file_arg())
        .arg(
            value("out", None)
                .value_name("PATH")
                .value_parser(clap::value_parser!(PathBuf))
                .help("Save the plan to PATH for ployz apply --plan"),
        )
}

pub(super) fn apply_command(command: Command) -> Command {
    store::scoped(command.about("Stage what ployz.ts changes in an Environment"))
        .arg(file_arg())
        .arg(
            value("plan", None)
                .value_name("PATH")
                .value_parser(clap::value_parser!(PathBuf))
                .help("Apply the plan ployz plan --out saved, if nothing moved since"),
        )
        .arg(yes("Remove without asking"))
}

fn file_arg() -> clap::Arg {
    value("file", None)
        .value_name("PATH")
        .value_parser(clap::value_parser!(PathBuf))
        .help("ployz.ts to read [default: the nearest one]")
}

/// What `ployz plan --out` saves and `ployz apply --plan` stages.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Saved {
    version: u32,
    project: ProjectName,
    environment: EnvironmentName,
    revision: Revision,
    source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    commit: Option<String>,
    digest: String,
    spec: TemplateSpec,
    changes: Vec<ProjectChange>,
}

/// The file as read, and the spec it declares for one Environment.
struct Read {
    modules: Modules,
    source: String,
    commit: Option<String>,
}

#[derive(Serialize)]
struct Planned<'a> {
    environment: &'a EnvironmentSummary,
    source: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    commit: Option<&'a str>,
    changes: &'a [ProjectChange],
    not_set: Vec<NotSet<'a>>,
}

#[derive(Serialize)]
struct NotSet<'a> {
    service: &'a str,
    key: &'a str,
}

pub(super) fn plan(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    let matches = leaf_matches(root);
    let read = read(matches)?;
    let store = store::store(root)?;
    let applied = store.read(&AppliedQuery {
        environment: store::environment(matches)?,
    })?;
    let spec = evaluate(&read, &applied.environment)?;
    let view = plan_spec(&store, &applied.environment, &read, spec.clone())?;
    if let Some(path) = matches.get_one::<PathBuf>("out") {
        let saved = Saved {
            version: PLAN_VERSION,
            project: view.environment.project.clone(),
            environment: view.environment.name.clone(),
            revision: view.environment.revision,
            source: read.source.clone(),
            commit: read.commit.clone(),
            digest: read.modules.digest(),
            spec,
            changes: view.changes.clone(),
        };
        let bytes = serde_json::to_vec_pretty(&saved)
            .map_err(|err| Error::coded(RpcErrorCode::Internal, err.to_string()))?;
        std::fs::write(path, bytes).map_err(|err| {
            Error::caused(
                RpcErrorCode::InvalidArgument,
                format!("Can't write {}", path.display()),
                err,
            )
        })?;
    }
    let shown = planned(&view, &read);
    let next = (!view.is_empty()).then(|| apply_hint(matches));
    let followed = Next::new(&shown, next);
    out.reply(&followed, || {
        rows_out(&view, &read, &applied);
        followed.say();
    })
}

pub(super) fn apply(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    let matches = leaf_matches(root);
    let read = read(matches)?;
    let store = store::store(root)?;
    let view = match matches.get_one::<PathBuf>("plan") {
        Some(path) => saved_plan(&store, &read, path)?,
        None => {
            let applied = store.read(&AppliedQuery {
                environment: store::environment(matches)?,
            })?;
            let spec = evaluate(&read, &applied.environment)?;
            plan_spec(&store, &applied.environment, &read, spec)?
        }
    };
    let removing: Vec<&ProjectChange> = view
        .changes
        .iter()
        .filter(|change| change.destructive)
        .collect();
    if !removing.is_empty() {
        let lines = removing
            .iter()
            .map(|change| format!("  - {} {}", node(change.node), change.name))
            .collect::<Vec<_>>();
        crate::yes::ask(
            matches,
            &lines,
            &format!(
                "Remove {} and {} data from {}?",
                if removing.len() == 1 { "it" } else { "them" },
                if removing.len() == 1 { "its" } else { "their" },
                view.environment.name
            ),
            "Nothing staged.",
            Rerun::again(root),
        )?;
    }
    let mut view = view;
    view.apply_user_secrets(&BTreeMap::new())?;
    let batch = store.seal_batch(view.batch.clone(), |err| store.fail(err))?;
    store.write(&batch)?;
    for domain in &view.post_batch_domains {
        store.write(domain)?;
    }
    let shown = planned(&view, &read);
    let next = (!view.is_empty()).then(|| store::next(matches, &["deploy"]));
    let followed = Next::new(&shown, next);
    out.reply(&followed, || {
        if view.is_empty() {
            ui::stream(format_args!(
                "{} already matches {}. Nothing to stage.",
                view.environment.name, read.source
            ));
        } else {
            ui::stream(format_args!(
                "Staged {} in {} / {}.",
                count(view.changes.len()),
                view.environment.project,
                view.environment.name
            ));
        }
        not_set_out(&view);
        followed.say();
    })
}

/// `--plan PATH`: the saved spec, planned again, refused if the file or the
/// Environment moved since it was saved.
fn saved_plan(store: &Store<'_>, read: &Read, path: &Path) -> Result<ProjectPlanView, Error> {
    let bytes = std::fs::read(path).map_err(|err| {
        Error::caused(
            RpcErrorCode::InvalidArgument,
            format!("Can't read {}", path.display()),
            err,
        )
    })?;
    let saved: Saved = serde_json::from_slice(&bytes)
        .ok()
        .filter(|saved: &Saved| saved.version == PLAN_VERSION)
        .ok_or_else(|| {
            Error::usage(format!(
                "{} isn't a plan this ployz can apply.",
                path.display()
            ))
            .hint(Hint::Next("Save one with ployz plan --out PATH".to_owned()))
        })?;
    if saved.digest != read.modules.digest() {
        return Err(Error::conflict(format!(
            "{} changed since this plan was saved. Nothing staged.",
            read.source
        ))
        .hint(Hint::Next(format!(
            "Run ployz plan --out {} again",
            path.display()
        ))));
    }
    let environment = EnvironmentRef {
        project: Some(saved.project.clone()),
        environment: Some(saved.environment.clone()),
    };
    let applied = store.read(&AppliedQuery { environment })?;
    let read = Read {
        modules: read.modules.clone(),
        source: saved.source,
        commit: saved.commit,
    };
    let view = plan_spec(store, &applied.environment, &read, saved.spec)?;
    if view.environment.revision != saved.revision || view.changes != saved.changes {
        return Err(Error::conflict(format!(
            "{} changed since this plan was saved. Nothing staged.",
            view.environment.name
        ))
        .hint(Hint::Next(format!(
            "Run ployz plan --out {} again",
            path.display()
        ))));
    }
    Ok(view)
}

/// `--file`, else the nearest `ployz.ts` from here up, read with every module it
/// imports from its repository.
fn read(matches: &ArgMatches) -> Result<Read, Error> {
    let file = match matches.get_one::<PathBuf>("file") {
        Some(file) => std::path::absolute(file)?,
        None => nearest()?,
    };
    let dir = file.parent().unwrap_or(Path::new("/")).to_owned();
    let root =
        git(&dir, &["rev-parse", "--show-toplevel"]).map_or_else(|| dir.clone(), PathBuf::from);
    let commit = git(&dir, &["rev-parse", "--short", "HEAD"]);
    let relative = file.strip_prefix(&root).unwrap_or(&file).to_owned();
    let modules = Modules::read(&root, &relative).map_err(eval_error)?;
    Ok(Read {
        modules,
        source: relative.display().to_string(),
        commit,
    })
}

fn nearest() -> Result<PathBuf, Error> {
    let here = std::env::current_dir()?;
    here.ancestors()
        .map(|dir| dir.join(FILE))
        .find(|path| path.is_file())
        .ok_or_else(|| {
            Error::not_found(format!("No {FILE} here or in any folder above."))
                .hint(Hint::Next("Pass one with --file PATH".to_owned()))
        })
}

fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
        .filter(|out| !out.is_empty())
}

/// The spec the file declares for `environment`, with each `use()` fetched first.
fn evaluate(read: &Read, environment: &EnvironmentSummary) -> Result<TemplateSpec, Error> {
    let uses = read.modules.uses();
    let mut catalog = BTreeMap::new();
    if !uses.is_empty() {
        let source = Catalog::from_env()?;
        let runtime = super::runtime()?;
        for used in uses {
            let (id, version) = match used.split_once('@') {
                Some((id, version)) => (id, Some(version.parse::<NonZeroU32>().map_err(|_| {
                    Error::usage(format!("use(\"{used}\"): the version after @ must be a whole number, like postgres@2."))
                })?)),
                None => (used.as_str(), None),
            };
            let spec = runtime.block_on(source.spec_at(id, version))?;
            let spec = serde_json::to_value(spec)
                .map_err(|err| Error::coded(RpcErrorCode::Internal, err.to_string()))?;
            catalog.insert(used, spec);
        }
    }
    let declared = ployz_project::evaluate(&Evaluation {
        modules: &read.modules,
        env: json!({ "name": environment.name }),
        catalog,
    })
    .map_err(eval_error)?;
    let spec: TemplateSpec = serde_json::from_value(declared).map_err(|err| {
        Error::caused(
            RpcErrorCode::InvalidArgument,
            format!("{} declares a project Ployz can't read", read.source),
            err,
        )
    })?;
    refuse_keys(&spec, &read.source)?;
    Ok(spec)
}

fn eval_error(error: EvalError) -> Error {
    Error::caused(RpcErrorCode::InvalidArgument, "ployz.ts didn't run", error)
}

/// A literal that looks like an API key or private key: it would sit in git.
fn refuse_keys(spec: &TemplateSpec, file: &str) -> Result<(), Error> {
    for service in &spec.services {
        for (key, entry) in &service.env {
            if looks_like_key(&entry.value) {
                return Err(Error::usage(format!(
                    "{file}: {}'s {key} looks like a key, which would sit in git. Nothing staged.",
                    service.key
                ))
                .hint(Hint::Next(format!(
                    "Use secret.elsewhere() for it, then: ployz set {}.env.{key} --secret",
                    service.key
                ))));
            }
        }
    }
    Ok(())
}

fn looks_like_key(value: &str) -> bool {
    KEY_PREFIXES.iter().any(|prefix| value.contains(prefix))
        || value.match_indices("AKIA").any(|(at, _)| {
            value.get(at.saturating_add(4)..).is_some_and(|rest| {
                rest.chars()
                    .take(16)
                    .filter(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
                    .count()
                    == 16
            })
        })
}

fn plan_spec(
    store: &Store<'_>,
    environment: &EnvironmentSummary,
    read: &Read,
    spec: TemplateSpec,
) -> Result<ProjectPlanView, Error> {
    store.read(&ProjectPlanQuery {
        environment: EnvironmentRef {
            project: Some(environment.project.clone()),
            environment: Some(environment.name.clone()),
        },
        spec: Box::new(spec),
        source: read.source.clone(),
        commit: read.commit.clone(),
        secret_inputs_provided: std::collections::BTreeSet::new(),
    })
}

fn planned<'a>(view: &'a ProjectPlanView, read: &'a Read) -> Planned<'a> {
    Planned {
        environment: &view.environment,
        source: &read.source,
        commit: read.commit.as_deref(),
        changes: &view.changes,
        not_set: view
            .missing_secrets
            .iter()
            .map(|missing| NotSet {
                service: missing.service_name.as_str(),
                key: &missing.env_key,
            })
            .collect(),
    }
}

fn apply_hint(matches: &ArgMatches) -> String {
    let mut words = vec!["apply".to_owned()];
    if let Some(file) = matches.get_one::<PathBuf>("file") {
        words.extend(["--file".to_owned(), file.display().to_string()]);
    }
    if let Some(out) = matches.get_one::<PathBuf>("out") {
        words.extend(["--plan".to_owned(), out.display().to_string()]);
    }
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    store::next(matches, &words)
}

/// One line per change, as `+ worker  New Service`.
fn rows_out(view: &ProjectPlanView, read: &Read, applied: &AppliedView) {
    ui::stream(format_args!(
        "{} → {} / {}",
        read.source, view.environment.project, view.environment.name
    ));
    let since = applied
        .applied
        .as_ref()
        .and_then(|applied| applied.commit.clone())
        .unwrap_or_else(|| "the last apply".to_owned());
    let mut lines: Vec<(char, String, String)> = Vec::new();
    for change in &view.changes {
        match change.kind {
            ProjectChangeKind::Create => lines.push((
                '+',
                change.name.clone(),
                format!("New {}", node(change.node)),
            )),
            ProjectChangeKind::Remove => lines.push((
                '-',
                change.name.clone(),
                if change.destructive {
                    format!("Removed from {}, with its data", read.source)
                } else {
                    format!("Removed from {}", read.source)
                },
            )),
            ProjectChangeKind::Change => {
                let mut plain = Vec::new();
                for field in &change.fields {
                    let from = shown(field.from.as_ref());
                    let to = shown(field.to.as_ref());
                    if field.changed_since_applied {
                        lines.push((
                            '!',
                            format!("{}.{}", change.name, field.field),
                            format!("changed in the dashboard since {since} ({from}); applying sets {to}"),
                        ));
                    } else if field.from.is_none() {
                        plain.push(format!("{} {to}", field.field));
                    } else {
                        plain.push(format!("{} {from} → {to}", field.field));
                    }
                }
                if !plain.is_empty() {
                    lines.push(('~', change.name.clone(), plain.join(" · ")));
                }
            }
        }
    }
    for missing in &view.missing_secrets {
        lines.push((
            '·',
            missing.env_key.clone(),
            format!(
                "not set: ployz set {}.env.{} --secret",
                missing.service_name, missing.env_key
            ),
        ));
    }
    let width = lines
        .iter()
        .map(|(_, name, _)| name.chars().count())
        .max()
        .unwrap_or(0);
    for (sigil, name, text) in &lines {
        ui::stream(ui::escaped(&format!("  {sigil} {name:<width$}  {text}")));
    }
    if view.is_empty() {
        ui::stream(format_args!(
            "{} already matches {}.",
            view.environment.name, read.source
        ));
    } else {
        ui::stream(format_args!("{}.", count(view.changes.len())));
    }
}

fn not_set_out(view: &ProjectPlanView) {
    for missing in &view.missing_secrets {
        ui::stream(ui::escaped(&format!(
            "  · {} not set: ployz set {}.env.{} --secret",
            missing.env_key, missing.service_name, missing.env_key
        )));
    }
}

fn shown(value: Option<&Value>) -> String {
    let text = match value {
        None | Some(Value::Null) => "none".to_owned(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Object(object)) if object.get("secret") == Some(&Value::Bool(true)) => {
            "secret".to_owned()
        }
        Some(other) => other.to_string(),
    };
    if text.chars().count() > 60 {
        format!("{}…", text.chars().take(59).collect::<String>())
    } else {
        text
    }
}

const fn node(node: ProjectNode) -> &'static str {
    match node {
        ProjectNode::Service => "Service",
        ProjectNode::Volume => "Volume",
        ProjectNode::Config => "Config",
    }
}

fn count(changes: usize) -> String {
    match changes {
        1 => "1 change".to_owned(),
        changes => format!("{changes} changes"),
    }
}

#[cfg(test)]
mod tests {
    use super::looks_like_key;

    #[test]
    fn keys_are_told_from_ordinary_values() {
        for key in [
            "sk_live_51H8xYz",
            "Bearer ghp_abcdefghijklmnopqrstuvwxyz0123456789",
            "AKIAIOSFODNN7EXAMPLE",
            "-----BEGIN OPENSSH PRIVATE KEY-----",
        ] {
            assert!(looks_like_key(key), "{key}");
        }
        for plain in [
            "https://shop.acme.com",
            "AKIA",
            "${{ inputs.STRIPE_KEY }}",
            "production",
        ] {
            assert!(!looks_like_key(plain), "{plain}");
        }
    }
}
