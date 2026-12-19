//! `ployz diff` and `discard`: review what is staged for an Environment against what its
//! Servers run, or drop it.

use clap::{ArgMatches, Command};
use ployz_core::patch::{
    Base, Conflict, ConflictKind, Edit, Overlay, Patch, ServiceChange, overlay,
};
use ployz_core::{EnvValue, Hint, ServiceId, ServiceName};
use serde::Serialize;
use serde_json::{Value, json};

use super::authoring::Authoring;
use super::hosts;
use super::place::scoped;
use super::{Error, leaf_matches, runtime, setting};
use crate::cli::{base, positional, value};
use crate::ui::{self, Answer, Cell, Done, Table, Tone};

pub(super) fn diff_command(command: Command) -> Command {
    scoped(base(
        command,
        "Show what is staged against what the Servers run, and what no longer lands",
    ))
}

pub(super) fn history_command(command: Command) -> Command {
    // Global, so `--project`/`--env` reach the action before or after its name.
    scoped(command.about("Show earlier versions to undo or roll back to"))
        .mut_arg("project", |arg| arg.global(true))
        .mut_arg("env", |arg| arg.global(true))
        .subcommand_required(false)
        .arg(
            value("limit", None)
                .value_parser(clap::value_parser!(u32).range(1..))
                .help("How many of the newest versions to show [default: 50]"),
        )
}

pub(super) fn restore_command(command: Command) -> Command {
    history_action(
        command,
        "Roll back to an earlier version's settings. Deploy to apply.",
    )
}

pub(super) fn undo_command(command: Command) -> Command {
    history_action(
        command,
        "Undo one earlier version's changes. Deploy to apply.",
    )
    .arg(
        value("change", None)
            .help("Undo only this change, by its path in ployz history, e.g. web.env.LOG_LEVEL"),
    )
}

fn history_action(command: Command, about: &'static str) -> Command {
    command
        .about(about)
        .arg(
            positional("revision", true)
                .value_parser(clap::value_parser!(u64))
                .help("The version's number, from ployz history"),
        )
        .arg(
            value("version", None)
                .help("Refuse unless this is still the latest `ployz diff` version"),
        )
        .arg(
            crate::cli::switch("preview", None)
                .help("Show changes and overwritten draft fields without writing"),
        )
        .arg(
            crate::cli::switch("accept-overwrite", None)
                .help("Accept the reviewed draft fields being overwritten"),
        )
}

pub(super) fn discard_command(command: Command) -> Command {
    scoped(base(
        command,
        "Drop staged changes: everything, or one Service's",
    ))
    .arg(positional("service", false).help(
        "The Service whose staged changes to drop, by name or Service ID [default: everything]",
    ))
    .arg(super::unavailable::unbuilt_value("target", "TARGET"))
}

/// One Service's staged change, as `diff` shows it.
#[derive(Serialize)]
pub(super) struct Row {
    pub(super) service: ServiceName,
    pub(super) service_id: Option<ServiceId>,
    pub(super) change: &'static str,
    pub(super) edits: Vec<Side>,
}

/// One Setting's staged change, from what it was staged against to its new value.
#[derive(Serialize)]
pub(super) struct Side {
    pub(super) setting: String,
    pub(super) from: Value,
    pub(super) to: Value,
    /// Each leaf that changed, as `(path, from, to)` a person reads, each Sealed part
    /// masked and no value as JSON text.
    #[serde(skip)]
    pub(super) shown: Vec<(String, String, String)>,
}

/// Renders a variable's value as a person reads it.
pub(super) type Secret<'a> = &'a dyn Fn(&EnvValue) -> String;

/// Each leaf of `value` under `path` as a person reads it: a variable of an `environment`
/// map through `secret` as its typed value, any other string as itself, a list of strings
/// as one shell line, and nothing as JSON text.
pub(super) fn leaves(
    path: &str,
    value: &Value,
    secret: Secret<'_>,
    into: &mut std::collections::BTreeMap<String, String>,
) {
    let child = |key: &str| match path.is_empty() {
        true => key.to_owned(),
        false => format!("{path}.{key}"),
    };
    match value {
        Value::Null => {
            into.insert(path.to_owned(), "-".to_owned());
        }
        Value::Bool(_) | Value::Number(_) => {
            into.insert(path.to_owned(), value.to_string());
        }
        Value::String(text) => {
            into.insert(path.to_owned(), format!("{text}{}", hosts::note(text)));
        }
        Value::Array(items) if items.iter().all(Value::is_string) => {
            let words: Vec<&str> = items.iter().filter_map(Value::as_str).collect();
            // Each host from its element as an app gets it, never from the quoted line.
            let notes: String = words.iter().map(|word| hosts::note(word)).collect();
            into.insert(
                path.to_owned(),
                format!("{}{notes}", shell_words::join(&words)),
            );
        }
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                leaves(&child(&index.to_string()), item, secret, into);
            }
        }
        Value::Object(fields) => {
            let environment = path == "environment" || path.ends_with(".environment");
            for (key, value) in fields {
                match serde_json::from_value::<EnvValue>(value.clone()) {
                    Ok(variable) if environment => {
                        into.insert(child(key), said(&variable, secret));
                    }
                    _ => leaves(&child(key), value, secret, into),
                }
            }
        }
    }
}

/// A variable as `secret` renders it, with the host of each URL in its raw text named.
pub(super) fn said(value: &EnvValue, secret: Secret<'_>) -> String {
    let raw = setting::rendered(value, &|_| "\u{E000}".to_owned());
    format!("{}{}", secret(value), hosts::note(&raw))
}

/// Each leaf of `field` that differs between `from` and `to`, as `(path, from, to)`.
pub(super) fn changed(
    field: &str,
    from: &Value,
    to: &Value,
    secret: Secret<'_>,
) -> Vec<(String, String, String)> {
    let (mut was, mut now) = (
        std::collections::BTreeMap::new(),
        std::collections::BTreeMap::new(),
    );
    leaves(field, from, secret, &mut was);
    leaves(field, to, secret, &mut now);
    let paths: std::collections::BTreeSet<&String> = was.keys().chain(now.keys()).collect();
    paths
        .into_iter()
        .filter(|path| was.get(*path) != now.get(*path))
        .map(|path| {
            let said = |leaves: &std::collections::BTreeMap<String, String>| {
                leaves.get(path).cloned().unwrap_or_else(|| "-".to_owned())
            };
            (path.clone(), said(&was), said(&now))
        })
        .collect()
}

pub(super) fn diff(root: &ArgMatches, out: Answer) -> Result<Done, Error> {
    runtime()?.block_on(async {
        let authoring = Authoring::open(root).await?;
        let patch = authoring.staged().await?;
        let base = authoring.base();
        let landed = overlay(&patch, &base);
        let rows = rows(&patch, &landed, &base);
        let gaps = authoring.gaps();
        let namespace = &authoring.namespace;
        let table = table(
            &rows,
            &landed.conflicts,
            format!("Nothing is staged in {namespace}."),
        );
        let answer = json!({
            "namespace": namespace,
            "changes": rows,
            "conflicts": landed.conflicts,
        });
        Ok(out.fanout("diff", &answer, &gaps, || {
            ui::rows(&table);
            if let Some(conflict) = landed.conflicts.first() {
                ui::hint(&Hint::Next(format!("ployz discard {}", conflict.service)));
            }
        })?)
    })
}

/// The rows as a table, each conflict after them, or `empty` when there are none.
pub(super) fn table(rows: &[Row], conflicts: &[Conflict], empty: String) -> Table {
    let mut table = Table::new(["SERVICE", "CHANGE", "FROM", "TO"], empty);
    for row in rows {
        if row.edits.is_empty() {
            table.row([
                ui::escaped(row.service.as_str()),
                row.change.into(),
                String::new(),
                String::new(),
            ]);
        }
        // Staged text can hold escapes that move the cursor or fake a row.
        for (path, from, to) in row.edits.iter().flat_map(|side| &side.shown) {
            table.row([
                ui::escaped(&format!("{}.{path}", row.service)),
                row.change.into(),
                ui::escaped(from),
                ui::escaped(to),
            ]);
        }
    }
    for conflict in conflicts {
        table.row([
            Cell::from(ui::escaped(conflict.service.as_str())),
            Cell::status("conflict", Tone::Bad),
            Cell::from(ui::escaped(&why(conflict))),
            Cell::from(String::new()),
        ]);
    }
    table
}

/// The rows of `patch`, each Service named as the Servers in `base` run it under its ID.
pub(super) fn rows(patch: &Patch, landed: &Overlay, base: &Base) -> Vec<Row> {
    let mut rows: Vec<Row> = (patch.services().iter())
        .map(|(id, change)| {
            let service = (base.services())
                .find(|(running, ..)| running == id)
                .map_or_else(|| change.name().clone(), |(_, name, _)| name.clone());
            match change {
                ServiceChange::Edit { edits, .. } => Row {
                    service,
                    service_id: Some(*id),
                    change: "edit",
                    edits: edits.iter().map(|edit| side(edit, &masked)).collect(),
                },
                ServiceChange::Remove { .. } => Row {
                    service,
                    service_id: Some(*id),
                    change: "remove",
                    edits: Vec::new(),
                },
            }
        })
        .collect();
    rows.extend(patch.new_services().iter().map(|draft| {
        Row {
            service: draft.name.clone(),
            service_id: None,
            change: "new",
            edits: setting::every(draft)
                .into_iter()
                .filter(|(_, value)| {
                    !value.is_null() && value.as_array().is_none_or(|words| !words.is_empty())
                })
                .map(|(setting, value)| {
                    let to = match &setting {
                        setting::Setting::Var(key) => draft
                            .container
                            .environment
                            .get(key)
                            .map_or_else(|| "-".to_owned(), |value| said(value, &masked)),
                        setting::Setting::Image
                        | setting::Setting::Command
                        | setting::Setting::Entrypoint
                        | setting::Setting::Replicas => {
                            let mut leaf = std::collections::BTreeMap::new();
                            leaves("", &value, &masked, &mut leaf);
                            leaf.into_values().next().unwrap_or_default()
                        }
                    };
                    Side {
                        setting: setting.to_string(),
                        from: Value::Null,
                        to: value,
                        shown: vec![(setting.to_string(), "-".to_owned(), to)],
                    }
                })
                .collect(),
        }
    }));
    // A settled change already runs: a Deploy of it stopped before the staged copy was dropped.
    for target in landed.targets.iter().filter(|target| target.settled) {
        if let Some(row) = (rows.iter_mut()).find(|row| row.service == target.spec.name) {
            row.change = "deployed";
        }
    }
    rows.sort_by(|left, right| left.service.cmp(&right.service));
    rows
}

/// `edit` as JSON for `--json` and leaf by leaf for a person, each variable through `secret`.
pub(super) fn side(edit: &Edit, secret: Secret<'_>) -> Side {
    let pair = |from: Value, to: Value| (from, to);
    let (from, to) = match edit {
        Edit::Var { from, to, .. } => pair(var(from.as_ref()), var(to.as_ref())),
        Edit::Image(change) => pair(json!(change.from), json!(change.to)),
        Edit::Command(change) | Edit::Entrypoint(change) => {
            pair(json!(change.from), json!(change.to))
        }
        Edit::SealedIdentity(change) => pair(json!(change.from), json!(change.to)),
        Edit::Healthcheck(change) => pair(json!(change.from), json!(change.to)),
        Edit::Resources(change) => pair(json!(change.from), json!(change.to)),
        Edit::Restart(change) => pair(json!(change.from), json!(change.to)),
        Edit::StopTimeout(change) => pair(json!(change.from), json!(change.to)),
        Edit::StopSignal(change) => pair(json!(change.from), json!(change.to)),
        Edit::Replicas(change) => pair(json!(change.from.mode), json!(change.to.mode)),
        Edit::Placement(change) => pair(json!(change.from), json!(change.to)),
        Edit::Ports(change) => pair(json!(change.from), json!(change.to)),
        Edit::PreDeploy(change) => pair(json!(change.from), json!(change.to)),
        Edit::Update(change) => pair(json!(change.from), json!(change.to)),
    };
    let setting = match edit {
        Edit::Var { key, .. } => format!("env.{key}"),
        Edit::Image(_)
        | Edit::Command(_)
        | Edit::Entrypoint(_)
        | Edit::SealedIdentity(_)
        | Edit::Healthcheck(_)
        | Edit::Resources(_)
        | Edit::Restart(_)
        | Edit::StopTimeout(_)
        | Edit::StopSignal(_)
        | Edit::Replicas(_)
        | Edit::Placement(_)
        | Edit::Ports(_)
        | Edit::PreDeploy(_)
        | Edit::Update(_) => edit.field().to_string(),
    };
    let shown = match edit {
        Edit::Var {
            from: was, to: now, ..
        } => vec![(
            setting.clone(),
            was.as_ref()
                .map_or_else(|| "-".to_owned(), |value| said(value, secret)),
            now.as_ref()
                .map_or_else(|| "-".to_owned(), |value| said(value, secret)),
        )],
        Edit::Image(_)
        | Edit::Command(_)
        | Edit::Entrypoint(_)
        | Edit::SealedIdentity(_)
        | Edit::Healthcheck(_)
        | Edit::Resources(_)
        | Edit::Restart(_)
        | Edit::StopTimeout(_)
        | Edit::StopSignal(_)
        | Edit::Replicas(_)
        | Edit::Placement(_)
        | Edit::Ports(_)
        | Edit::PreDeploy(_)
        | Edit::Update(_) => changed(&setting, &from, &to, secret),
    };
    Side {
        setting,
        from,
        to,
        shown,
    }
}

/// A variable's value as `diff` shows it: its text, each Sealed part masked.
fn masked(value: &EnvValue) -> String {
    setting::rendered(value, &|_| "(secret)".to_owned())
}

fn var(value: Option<&EnvValue>) -> Value {
    value.map_or(Value::Null, setting::shown_var)
}

fn why(conflict: &Conflict) -> String {
    match &conflict.kind {
        ConflictKind::Moved { field } => format!("its {field} changed since this was staged"),
        ConflictKind::Mixed { versions } => format!("its copies run {versions} different specs"),
        ConflictKind::Gone => "no Server runs it any longer".into(),
        ConflictKind::Unread => "no Server that answered runs it".into(),
        ConflictKind::Taken => "a running Service already has this name".into(),
        ConflictKind::UpdateOnly => {
            "only its update settings changed, which take effect with a new copy".into()
        }
        ConflictKind::Renamed { staged } => {
            format!("it was staged as {staged}, but its Service ID runs this Service")
        }
    }
}

pub(super) fn discard(root: &ArgMatches, out: Answer) -> Result<Done, Error> {
    super::unavailable::refuse_unbuilt(root, &["target"])?;
    let service = leaf_matches(root).get_one::<String>("service").cloned();
    runtime()?.block_on(async {
        let authoring = Authoring::open(root).await?;
        let namespace = &authoring.namespace;
        let Some(service) = service else {
            let dropped = authoring.staging.discard(namespace).await?;
            let sentence = match dropped {
                true => format!("Dropped everything staged in {namespace}."),
                false => format!("Nothing was staged in {namespace}."),
            };
            return Ok(out.done(
                &json!({ "namespace": namespace, "discarded": dropped }),
                sentence,
            )?);
        };
        let mut dropped = false;
        authoring
            .staging
            .update(namespace, |patch| {
                let ids: Vec<ServiceId> = (patch.services().iter())
                    .filter(|(id, change)| {
                        id.as_str() == service || change.name().as_str() == service
                    })
                    .map(|(id, _)| *id)
                    .collect();
                for id in &ids {
                    patch.unstage(id);
                }
                let drafts = patch.new_services().len();
                if let Ok(name) = ServiceName::parse(&service) {
                    patch.drop_new(&name);
                }
                dropped = !ids.is_empty() || patch.new_services().len() != drafts;
                Ok::<_, Error>(())
            })
            .await?;
        let sentence = match dropped {
            true => format!("Dropped what was staged for {service} in {namespace}."),
            false => format!("Nothing was staged for {service} in {namespace}."),
        };
        Ok(out.done(
            &json!({ "namespace": namespace, "service": service, "discarded": dropped }),
            sentence,
        )?)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_structured_edit_shows_each_value_as_itself_with_its_real_host() {
        let mut hook: ployz_core::PreDeployHook =
            serde_json::from_value(serde_json::json!({ "command": ["migrate"] })).unwrap();
        hook.environment.insert(
            "CALLBACK".into(),
            EnvValue::Text("https://api.stripe.com\n.evil.example/v1".into()),
        );
        let mut patch = Patch::empty(ployz_core::Namespace::parse("shop--production").unwrap());
        patch.stage(
            ServiceId::parse("0123456789abcdef0123456789abcdef").unwrap(),
            ServiceName::parse("web").unwrap(),
            Edit::PreDeploy(ployz_core::patch::Change {
                from: None,
                to: Some(hook),
            }),
        );
        let base = Base::default();
        let landed = overlay(&patch, &base);
        let mut out = Vec::new();
        table(&rows(&patch, &landed, &base), &[], String::new())
            .write(&mut out, false)
            .unwrap();
        let out = String::from_utf8(out).unwrap();
        let line = out
            .lines()
            .find(|line| line.contains("CALLBACK"))
            .unwrap_or_default();
        assert!(line.contains("host: api.stripe.com.evil.example"), "{out}");
        assert!(!out.contains("{\""), "{out}");
    }

    #[test]
    fn no_staged_text_reaches_the_diff_table_unescaped() {
        let mut patch = Patch::empty(ployz_core::Namespace::parse("shop--production").unwrap());
        patch.stage(
            ServiceId::parse("0123456789abcdef0123456789abcdef").unwrap(),
            ServiceName::parse("web").unwrap(),
            Edit::Var {
                key: "NOTE\u{202E}".into(),
                from: None,
                to: Some(EnvValue::Text("x\u{1b}[3A\r\nforged".into())),
            },
        );
        let base = Base::default();
        let landed = overlay(&patch, &base);
        let rows = rows(&patch, &landed, &base);
        let mut out = Vec::new();
        table(&rows, &landed.conflicts, String::new())
            .write(&mut out, false)
            .unwrap();
        let out = String::from_utf8(out).unwrap();
        assert!(!out.contains(['\u{1b}', '\r', '\u{202E}']), "{out:?}");
        // The header, the edit, and the conflict of a Service no Server runs: nothing forged.
        assert_eq!(out.lines().count(), 3, "{out:?}");
    }
}
