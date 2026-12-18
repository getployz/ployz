use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};

use clap::{ArgMatches, Command};
use ployz_core::{Hint, RpcErrorCode};
use ployz_project::{EvalError, Evaluation, Modules};
use ployz_store::{
    AddDomain, AppliedQuery, AppliedView, EnvironmentName, EnvironmentRef, EnvironmentSummary,
    ProjectChange, ProjectChangeKind, ProjectName, ProjectNode, ProjectPlanQuery, ProjectPlanView,
    Revision, TemplateSpec,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::store::{self, Store};
use super::{Error, leaf_matches};
use crate::cli::{Rerun, switch, value, yes};
use crate::template_catalog::Catalog;
use crate::ui::{self, Next};

const FILE: &str = "ployz.ts";
const PLAN_VERSION: u32 = 2;
const KEYS: &[(&str, usize, usize)] = &[
    ("sk_live_", 1, usize::MAX),
    ("sk_test_", 1, usize::MAX),
    ("rk_live_", 1, usize::MAX),
    ("rk_test_", 1, usize::MAX),
    ("whsec_", 20, usize::MAX),
    ("sk-", 48, 48),
    ("sk-proj-", 20, usize::MAX),
    ("sk-svcacct-", 20, usize::MAX),
    ("sk-admin-", 20, usize::MAX),
    ("sk-ant-", 20, usize::MAX),
    ("sk-or-v1-", 20, usize::MAX),
    ("ghp_", 20, usize::MAX),
    ("gho_", 20, usize::MAX),
    ("ghu_", 20, usize::MAX),
    ("ghs_", 20, usize::MAX),
    ("ghr_", 20, usize::MAX),
    ("github_pat_", 20, usize::MAX),
    ("glpat-", 20, usize::MAX),
    ("xoxb-", 10, usize::MAX),
    ("xoxp-", 10, usize::MAX),
    ("xoxa-", 10, usize::MAX),
    ("xoxe-", 10, usize::MAX),
    ("AKIA", 16, 16),
    ("ASIA", 16, 16),
    ("AIza", 35, 35),
    ("hf_", 30, usize::MAX),
    ("gsk_", 40, usize::MAX),
    ("xai-", 40, usize::MAX),
    ("r8_", 30, usize::MAX),
    ("npm_", 30, usize::MAX),
    ("pypi-AgEIcHlwaS5vcmc", 1, usize::MAX),
    ("SG.", 20, usize::MAX),
    ("dop_v1_", 40, usize::MAX),
    ("shpat_", 20, usize::MAX),
    ("shpss_", 20, usize::MAX),
    ("lin_api_", 20, usize::MAX),
    ("sbp_", 30, usize::MAX),
    ("pplx-", 30, usize::MAX),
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
        .arg(show_values_arg())
        .arg(
            switch("detailed-exit-code", None)
                .help("Exit 6 when the plan has changes and 0 when it has none"),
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

fn values_hidden(matches: &ArgMatches, changes: &[ProjectChange]) -> Vec<ProjectChange> {
    if matches.get_flag("show-values") {
        return changes.to_vec();
    }
    hide_values(changes)
}

fn hide_values(changes: &[ProjectChange]) -> Vec<ProjectChange> {
    let mut changes = changes.to_vec();
    for field in changes
        .iter_mut()
        .flat_map(|change| change.fields.iter_mut())
    {
        if carries_values(&field.field) {
            for value in [&mut field.from, &mut field.to].into_iter().flatten() {
                if !value.is_null() {
                    *value = Value::String(HIDDEN.to_owned());
                }
            }
        }
    }
    changes
}

fn hide_spec(mut spec: TemplateSpec) -> TemplateSpec {
    for entry in spec
        .services
        .iter_mut()
        .flat_map(|service| service.env.values_mut())
    {
        entry.value = HIDDEN.to_owned();
    }
    for file in spec
        .configs
        .iter_mut()
        .flat_map(|config| config.files.iter_mut())
    {
        file.content = HIDDEN.to_owned();
    }
    for input in &mut spec.inputs {
        if let Some(default) = &mut input.default {
            *default = Value::String(HIDDEN.to_owned());
        }
    }
    spec
}

const HIDDEN: &str = "«hidden»";

fn file_arg() -> clap::Arg {
    value("file", None)
        .value_name("PATH")
        .value_parser(clap::value_parser!(PathBuf))
        .help("ployz.ts to read [default: the nearest one]")
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SavedPlan {
    version: u32,
    project: ProjectName,
    environment: EnvironmentName,
    revision: Revision,
    source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    commit: Option<String>,
    digest: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    templates: BTreeMap<String, NonZeroU32>,
    spec: TemplateSpec,
    changes: Vec<ProjectChange>,
    domains: Vec<AddDomain>,
}

struct ProjectFile {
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
    domains: &'a [AddDomain],
    not_set: Vec<NotSet<'a>>,
}

#[derive(Serialize)]
struct NotSet<'a> {
    service: &'a str,
    key: &'a str,
}

pub(super) fn plan(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    let matches = leaf_matches(root);
    let project = project_file(matches)?;
    let store = store::store(root)?;
    let applied = store.read(&AppliedQuery {
        environment: store::environment(matches)?,
    })?;
    let (spec, templates) = evaluate(&project, &applied.environment, &BTreeMap::new())?;
    let saved_spec = hide_spec(spec.clone());
    let view = plan_spec(&store, &applied.environment, &project, spec)?;
    if let Some(path) = matches.get_one::<PathBuf>("out") {
        let saved = SavedPlan {
            version: PLAN_VERSION,
            project: view.environment.project.clone(),
            environment: view.environment.name.clone(),
            revision: view.environment.revision,
            source: project.source.clone(),
            commit: project.commit.clone(),
            digest: project.modules.digest(),
            templates,
            spec: saved_spec,
            changes: hide_values(&view.changes),
            domains: view.post_batch_domains.clone(),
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
    let changes = values_hidden(matches, &view.changes);
    let shown = planned(&view, &project, &changes);
    let next = (!view.is_empty()).then(|| apply_hint(matches));
    let followed = Next::new(&shown, next);
    let done = out.reply(&followed, || {
        rows_out(&view, &project, &applied, &changes);
        followed.say();
    })?;
    if !view.is_empty() && matches.get_flag("detailed-exit-code") {
        return Err(Error::exit(ui::CHANGES_EXIT));
    }
    Ok(done)
}

pub(super) fn apply(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    let matches = leaf_matches(root);
    let project = project_file(matches)?;
    let store = store::store(root)?;
    let view = match matches.get_one::<PathBuf>("plan") {
        Some(path) => saved_plan(matches, &store, &project, path)?,
        None => {
            let applied = store.read(&AppliedQuery {
                environment: store::environment(matches)?,
            })?;
            let (spec, _) = evaluate(&project, &applied.environment, &BTreeMap::new())?;
            plan_spec(&store, &applied.environment, &project, spec)?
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
            .flat_map(|change| match change.kind {
                ProjectChangeKind::Remove => {
                    vec![format!("  - {} {}", node(change.node), change.name)]
                }
                ProjectChangeKind::Create | ProjectChangeKind::Change => change
                    .fields
                    .iter()
                    .filter(|field| field.to.is_none() && carries_values(&field.field))
                    .map(|field| {
                        format!("  - {} {}: {}", node(change.node), change.name, field.field)
                    })
                    .collect(),
            })
            .collect::<Vec<_>>();
        confirm_removal(
            root,
            &lines,
            &format!(
                "Delete {} from {}?",
                if lines.len() == 1 { "it" } else { "them" },
                view.environment.name
            ),
        )?;
    }
    let mut view = view;
    view.apply_user_secrets(&BTreeMap::new())?;
    let batch = store.seal_batch(view.batch.clone(), |err| store.fail(err))?;
    store.write(&batch)?;
    for domain in &view.post_batch_domains {
        store.write(domain)?;
    }
    let changes = values_hidden(matches, &view.changes);
    let shown = planned(&view, &project, &changes);
    let next = (!view.is_empty()).then(|| store::next(matches, &["deploy"]));
    let followed = Next::new(&shown, next);
    out.reply(&followed, || {
        if view.is_empty() {
            ui::stream(format_args!(
                "{} already matches {}. Nothing to stage.",
                view.environment.name, project.source
            ));
        } else {
            ui::stream(format_args!(
                "Staged {} in {} / {}.",
                count(view.changes.len() + view.post_batch_domains.len()),
                view.environment.project,
                view.environment.name
            ));
        }
        not_set_out(&view);
        followed.say();
    })
    .map_err(Into::into)
}

fn carries_values(field: &str) -> bool {
    field.starts_with("env.") || field.starts_with("files.")
}

fn confirm_removal(root: &ArgMatches, lines: &[String], question: &str) -> Result<(), Error> {
    let matches = leaf_matches(root);
    let yes = crate::yes::said(matches);
    if yes && matches.get_flag("confirm-destructive") {
        return Ok(());
    }
    let retry = Rerun::again(root)
        .switch("yes")
        .switch("confirm-destructive");
    let details = json!({ "asked": question, "does": lines });
    if yes && ui::unasked().is_some() {
        return Err(Error::detailed(
            RpcErrorCode::ConfirmationRequired,
            "Removing needs --confirm-destructive as well as --yes. Nothing staged.",
            details,
        )
        .hint(retry));
    }
    if ui::unasked().is_none() || !ui::json() {
        for line in lines {
            ui::note(line);
        }
    }
    ui::confirm(
        question,
        |why| {
            Error::detailed(
                RpcErrorCode::ConfirmationRequired,
                format!(
                    "{} needs your yes, and {why}. Nothing staged.",
                    question.trim_end_matches('?')
                ),
                details,
            )
            .hint(retry)
        },
        "Nothing staged.",
    )
}

fn saved_plan(
    matches: &ArgMatches,
    store: &Store<'_>,
    project: &ProjectFile,
    path: &Path,
) -> Result<ProjectPlanView, Error> {
    let bytes = std::fs::read(path).map_err(|err| {
        Error::caused(
            RpcErrorCode::InvalidArgument,
            format!("Can't read {}", path.display()),
            err,
        )
    })?;
    let saved: SavedPlan = serde_json::from_slice(&bytes)
        .ok()
        .filter(|saved: &SavedPlan| saved.version == PLAN_VERSION)
        .ok_or_else(|| {
            Error::usage(format!(
                "{} isn't a plan this ployz can apply.",
                path.display()
            ))
            .hint(Hint::Next("Save one with ployz plan --out PATH".to_owned()))
        })?;
    if saved.digest != project.modules.digest() {
        return Err(Error::conflict(format!(
            "{} changed since this plan was saved. Nothing staged.",
            project.source
        ))
        .hint(Hint::Next(format!(
            "Run ployz plan --out {} again",
            path.display()
        ))));
    }
    let asked = store::environment(matches)?;
    if asked
        .project
        .as_ref()
        .is_some_and(|asked| *asked != saved.project)
        || asked
            .environment
            .as_ref()
            .is_some_and(|asked| *asked != saved.environment)
    {
        return Err(Error::conflict(format!(
            "{} is a plan for {} / {}, not the Environment asked for. Nothing staged.",
            path.display(),
            saved.project,
            saved.environment
        )));
    }
    let environment = EnvironmentRef {
        project: Some(saved.project.clone()),
        environment: Some(saved.environment.clone()),
    };
    let applied = store.read(&AppliedQuery { environment })?;
    let (spec, _) = evaluate(project, &applied.environment, &saved.templates)?;
    if hide_spec(spec.clone()) != saved.spec {
        return Err(Error::conflict(format!(
            "{} doesn't declare what this plan holds. Nothing staged.",
            project.source
        ))
        .hint(Hint::Next(format!(
            "Run ployz plan --out {} again",
            path.display()
        ))));
    }
    let project = ProjectFile {
        modules: project.modules.clone(),
        source: saved.source,
        commit: saved.commit,
    };
    let view = plan_spec(store, &applied.environment, &project, spec)?;
    if view.environment.revision != saved.revision
        || hide_values(&view.changes) != saved.changes
        || view.post_batch_domains != saved.domains
    {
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

fn project_file(matches: &ArgMatches) -> Result<ProjectFile, Error> {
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
    Ok(ProjectFile {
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

fn evaluate(
    project: &ProjectFile,
    environment: &EnvironmentSummary,
    pinned: &BTreeMap<String, NonZeroU32>,
) -> Result<(TemplateSpec, BTreeMap<String, NonZeroU32>), Error> {
    let uses = project.modules.uses();
    let mut catalog = BTreeMap::new();
    let mut templates = BTreeMap::new();
    if !uses.is_empty() {
        let source = Catalog::from_env()?;
        let runtime = super::runtime()?;
        for used in uses {
            let (id, version) = match used.split_once('@') {
                Some((id, version)) => (id, Some(version.parse::<NonZeroU32>().map_err(|_| {
                    Error::usage(format!("use(\"{used}\"): the version after @ must be a whole number, like postgres@2."))
                })?)),
                None => (used.as_str(), pinned.get(&used).copied()),
            };
            let spec = match version {
                Some(version) => runtime.block_on(source.spec_at(id, version))?,
                None => runtime.block_on(source.spec(id, None))?,
            };
            if let Some(version) = spec.version {
                templates.insert(used.clone(), version);
            }
            let spec = serde_json::to_value(spec)
                .map_err(|err| Error::coded(RpcErrorCode::Internal, err.to_string()))?;
            catalog.insert(used, spec);
        }
    }
    let declared = ployz_project::evaluate(&Evaluation {
        modules: &project.modules,
        env: json!({ "name": environment.name }),
        catalog,
    })
    .map_err(eval_error)?;
    let spec: TemplateSpec = serde_json::from_value(declared).map_err(|err| {
        Error::caused(
            RpcErrorCode::InvalidArgument,
            format!("{} declares a project Ployz can't read", project.source),
            err,
        )
    })?;
    refuse_keys(&spec, &project.source)?;
    Ok((spec, templates))
}

fn eval_error(error: EvalError) -> Error {
    Error::caused(RpcErrorCode::InvalidArgument, "ployz.ts didn't run", error)
}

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
    value.contains("-----BEGIN")
        || KEYS.iter().any(|&(prefix, shortest, longest)| {
            value.match_indices(prefix).any(|(at, _)| {
                let before = value
                    .get(..at)
                    .and_then(|before| before.chars().next_back());
                let body = value
                    .get(at.saturating_add(prefix.len())..)
                    .unwrap_or_default()
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
                    .count();
                !before.is_some_and(|c| c.is_ascii_alphanumeric())
                    && (shortest..=longest).contains(&body)
            })
        })
}

pub(super) fn plan_unwritten(
    store: &Store<'_>,
    environment: &EnvironmentSummary,
    modules: Modules,
) -> Result<ProjectPlanView, Error> {
    let project = ProjectFile {
        modules,
        source: FILE.to_owned(),
        commit: None,
    };
    let (spec, _) = evaluate(&project, environment, &BTreeMap::new())?;
    plan_spec(store, environment, &project, spec)
}

fn plan_spec(
    store: &Store<'_>,
    environment: &EnvironmentSummary,
    project: &ProjectFile,
    spec: TemplateSpec,
) -> Result<ProjectPlanView, Error> {
    store.read(&ProjectPlanQuery {
        environment: EnvironmentRef {
            project: Some(environment.project.clone()),
            environment: Some(environment.name.clone()),
        },
        spec: Box::new(spec),
        source: project.source.clone(),
        commit: project.commit.clone(),
        secret_inputs_provided: std::collections::BTreeSet::new(),
    })
}

fn planned<'a>(
    view: &'a ProjectPlanView,
    project: &'a ProjectFile,
    changes: &'a [ProjectChange],
) -> Planned<'a> {
    Planned {
        environment: &view.environment,
        source: &project.source,
        commit: project.commit.as_deref(),
        changes,
        domains: &view.post_batch_domains,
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

fn rows_out(
    view: &ProjectPlanView,
    project: &ProjectFile,
    applied: &AppliedView,
    changes: &[ProjectChange],
) {
    ui::stream(format_args!(
        "{} → {} / {}",
        project.source, view.environment.project, view.environment.name
    ));
    let since = applied
        .applied
        .as_ref()
        .and_then(|applied| applied.commit.clone())
        .unwrap_or_else(|| "the last apply".to_owned());
    let mut lines: Vec<(char, String, String)> = Vec::new();
    for change in changes {
        match change.kind {
            ProjectChangeKind::Create => lines.push((
                '+',
                change.name.clone(),
                format!("New {}", node(change.node)),
            )),
            ProjectChangeKind::Remove => lines.push((
                '-',
                change.name.clone(),
                if change.node == ProjectNode::Volume {
                    format!("Not in {}, deleted with its data", project.source)
                } else {
                    format!("Not in {}", project.source)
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
                            if field.to.is_none() {
                                format!("changed in the dashboard since {since} ({from}); applying removes it")
                            } else {
                                format!("changed in the dashboard since {since} ({from}); applying sets {to}")
                            },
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
    for domain in &view.post_batch_domains {
        let mut shown = domain.hostname.as_ref().map_or_else(
            || "generated domain".to_owned(),
            |hostname| format!("domain {hostname}"),
        );
        if let Some(Some(port)) = domain.port {
            shown = format!("{shown} on port {port}");
        }
        lines.push(('~', domain.service.to_string(), shown));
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
            view.environment.name, project.source
        ));
    } else {
        ui::stream(format_args!(
            "{}.",
            count(view.changes.len() + view.post_batch_domains.len())
        ));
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

    #[test]
    fn current_ai_and_cloud_keys_are_refused() {
        let body = "Xa9Kq2Lm7Rt4Vw1Zb8Nc5Pd3Fg6Hj0Ks".repeat(3);
        for key in [
            format!("sk-proj-{body}T3BlbkFJ{body}"),
            format!("sk-proj-{body}"),
            format!("sk-svcacct-{body}"),
            format!("sk-{}T3BlbkFJ{}", &body[..20], &body[..20]),
            format!("sk-ant-api03-{body}-AA"),
            format!("sk-ant-admin01-{body}"),
            format!("sk-or-v1-{body}"),
            format!("Bearer ghs_{body}"),
            format!("glpat-{}", &body[..20]),
            format!("xoxe-1-{body}"),
            format!("whsec_{body}"),
            format!("ASIA{}", body[..16].to_ascii_uppercase()),
            format!("AIza{}", &body[..35]),
            format!("hf_{}", &body[..34]),
            format!("gsk_{}", &body[..52]),
            format!("xai-{}", &body[..80]),
            format!("r8_{}", &body[..37]),
            format!("npm_{}", &body[..36]),
            format!("SG.{}.{}", &body[..22], &body[..43]),
            format!("KEY={}", format_args!("sk-ant-api03-{body}")),
        ] {
            assert!(looks_like_key(&key), "{key}");
        }
    }

    #[test]
    fn ordinary_values_that_share_a_prefix_are_kept() {
        for plain in [
            "sk-SK",
            "task-runner-queue",
            "ask-anything",
            "sk-proj-name",
            "sk-ant-placeholder",
            "hf_cache",
            "/root/.cache/hf_home",
            "npm_config_cache",
            "gsk_fast",
            "xai-grok-4",
            "Asia/Makassar",
            "ASIAPACIFICREGION1234",
            "AIzaWrongLength",
            "SG.default",
            "postgres://app:app@db:5432/app",
            "redis://redis:6379/0",
            "us-east-1",
            "ghcr.io/acme/web:sha-3f2a91c",
            "3f2a91c8e4b7d6a5c9f0e1d2b3a4c5d6e7f8a9b0",
            "T3BlbkFJ",
        ] {
            assert!(!looks_like_key(plain), "{plain}");
        }
    }
}
