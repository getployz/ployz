//! `ployz diff` and `discard`: review what is staged for an Environment against what its
//! Servers run, or drop it.

use clap::{ArgMatches, Command};
use ployz_core::patch::{
    Base, Conflict, ConflictKind, Edit, Overlay, Patch, ServiceChange, confirm, overlay,
};
use ployz_core::{EnvValue, Hint, PreDeployHook, RpcErrorCode, ServiceId, ServiceName};
use serde::Serialize;
use serde_json::{Value, json};

use super::authoring::Authoring;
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
    scoped(base(
        command,
        "Show the versions each Service's Servers keep, to roll back to",
    ))
    .mut_arg("project", |arg| arg.global(true))
    .mut_arg("env", |arg| arg.global(true))
    .subcommand_required(false)
    .arg(
        value("service", None)
            .value_name("SERVICE")
            .help("Only this Service's versions [default: every Service's]"),
    )
    .arg(
        value("limit", None)
            .value_parser(clap::value_parser!(u32).range(1..))
            .help(
                "How many of each Service's newest versions to show [default: all kept, up to 10]",
            ),
    )
}

pub(super) fn restore_command(command: Command) -> Command {
    base(
        command,
        "Stage a rollback of a Service to a version its Servers keep; ployz deploy ships it",
    )
    .arg(positional("service", true).help("The Service, by name or Service ID"))
    .arg(positional("version", true).help("The version, or the start of it, from ployz history"))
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
    pub(super) shown: Vec<confirm::Leaf>,
}

pub(super) use ployz_core::patch::confirm::{Secret, said};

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
            if let Some(conflict) =
                (landed.conflicts.iter()).find(|conflict| conflict.kind != ConflictKind::Unread)
            {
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
                ui::escaped(&from.to_string()),
                ui::escaped(&to.to_string()),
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
            edits: {
                // A new Service's rows are what it sets beyond what every new one runs.
                let plain = setting::draft(&draft.name, &draft.container.image);
                setting::every(draft)
                    .into_iter()
                    .filter(|(setting, value)| {
                        !value.is_null()
                            && value.as_array().is_none_or(|words| !words.is_empty())
                            && (*value != setting.shown(&plain)
                                || matches!(
                                    setting,
                                    setting::Setting::Image
                                        | setting::Setting::Replicas
                                        | setting::Setting::Var(_)
                                ))
                    })
                    .map(|(setting, value)| {
                        let shown = if let setting::Setting::Var(key) = &setting {
                            let to = (draft.container.environment.get(key))
                                .map_or_else(confirm::Said::unset, |value| said(value, &masked));
                            vec![(setting.to_string(), confirm::Said::unset(), to)]
                        } else {
                            confirm::changed(&setting.to_string(), &Value::Null, &value, &masked)
                        };
                        Side {
                            setting: setting.to_string(),
                            from: Value::Null,
                            to: value,
                            shown,
                        }
                    })
                    .collect()
            },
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
        Edit::Replicas(change) => pair(json!(change.from), json!(change.to)),
        Edit::Placement(change) => pair(json!(change.from), json!(change.to)),
        Edit::Ports(change) => pair(json!(change.from), json!(change.to)),
        Edit::PreDeploy(change) => pair(hook(change.from.as_ref()), hook(change.to.as_ref())),
        Edit::Update(change) => pair(json!(change.from), json!(change.to)),
        Edit::Config { from, to, .. } => pair(
            json!(from.as_deref().map(config)),
            json!(to.as_deref().map(config)),
        ),
        Edit::ConfigMounts(change) => pair(json!(change.from), json!(change.to)),
        Edit::Volume { from, to, .. } => pair(json!(from), json!(to)),
    };
    let setting = confirm::setting_of(edit);
    let shown = confirm::edit_shown(edit, secret);
    Side {
        setting,
        from,
        to,
        shown,
    }
}

/// A variable's value as `diff` shows it: its text, each Sealed part masked.
fn masked(value: &EnvValue) -> String {
    confirm::rendered(value, &|_| "(secret)".to_owned())
}

fn config(content: &[u8]) -> String {
    confirm::config_shown(content).to_string()
}

/// A pre-deploy command as JSON, each variable as [`setting::shown_var`] shows it.
fn hook(hook: Option<&PreDeployHook>) -> Value {
    let mut value = json!(hook);
    let environment = hook.into_iter().flat_map(|hook| &hook.environment);
    if let Some(shown) = value.get_mut("environment").and_then(Value::as_object_mut) {
        for (key, held) in environment {
            shown.insert(key.clone(), setting::shown_var(held));
        }
    }
    value
}

fn var(value: Option<&EnvValue>) -> Value {
    value.map_or(Value::Null, setting::shown_var)
}

/// Refuse a deploy whose staged changes can't land, with each Service's reason.
pub(super) fn refuse_conflicts(conflicts: &[Conflict]) -> Result<(), Error> {
    if conflicts.is_empty() {
        return Ok(());
    }
    let reasons: Vec<String> = (conflicts.iter())
        .map(|conflict| format!("{}: {}.", conflict.service, why(conflict)))
        .collect();
    Err(Error::detailed(
        RpcErrorCode::Conflict,
        format!("{} Nothing was deployed.", reasons.join(" ")),
        json!({ "conflicts": conflicts }),
    ))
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
        ConflictKind::OneWriter { volume } => format!(
            "its volume {volume} takes one writer, so it runs one replica; set its replicas to 1"
        ),
        ConflictKind::InUse { volume, by } => {
            format!("{by} uses volume {volume}, and only one service can")
        }
        ConflictKind::InvalidConfigs { why } => {
            format!("its config files and mounts don't agree: {why}")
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
    fn a_refused_deploy_says_why() {
        let refused = refuse_conflicts(&[Conflict {
            service: ServiceName::parse("db").unwrap(),
            service_id: None,
            kind: ConflictKind::OneWriter {
                volume: "data".into(),
            },
        }]);
        assert_eq!(
            refused.unwrap_err().to_string(),
            "db: its volume data takes one writer, so it runs one replica; set its replicas to 1. Nothing was deployed."
        );
        assert!(refuse_conflicts(&[]).is_ok());
    }

    #[test]
    fn diff_json_masks_a_pre_deploy_commands_secrets() {
        let hook: PreDeployHook = serde_json::from_value(json!({
            "command": ["migrate"],
            "environment": {"PLAIN": "debug", "TOKEN": {
                "sealed": "z7QJ4VRAYMR0etAxYmsX3+2WND0SrLVGJpHiLBji4nlCfuMgG1UTXTd02w4AgUUlZEL2HPzjG6mw7ZSVPlQ=",
                "scope": {"service": "621528c5-d2da-43af-9deb-969bf3347fa4"},
                "key": "TOKEN",
            }},
        }))
        .unwrap();
        let edit = Edit::PreDeploy(ployz_core::patch::Change {
            from: Some(hook.clone()),
            to: Some(hook),
        });
        let side = json!(side(&edit, &masked));
        for hook in [side.get("from").unwrap(), side.get("to").unwrap()] {
            assert_eq!(
                hook.get("environment"),
                Some(&json!({"PLAIN": "debug", "TOKEN": {"secret": true}})),
                "{side}"
            );
        }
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
