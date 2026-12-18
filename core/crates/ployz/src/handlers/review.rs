//! `ployz diff` and `discard`: review staged changes in the Config Store, or undo
//! them.

use crate::ui::Next;
use clap::{ArgMatches, Command};
use ployz_core::config::{EnvironmentNodeType, ReviewLifecycleKind};
use ployz_core::{Hint, RpcErrorCode, ServiceName};
use ployz_store::{
    DiffQuery, DiffView, Discard, DiscardTarget, Discarded, HistoryAction, SettingPath,
};
use serde::Serialize;

use super::store::{environment, next, scoped, store, with_next, with_refresh_hint};
use super::{Error, leaf_matches};
use crate::cli::{choice, positional, switch, value};
use crate::ui::Table;

pub(super) fn diff_command(command: Command) -> Command {
    scoped(command.about("Show staged Service, Volume and Config changes"))
}

pub(super) fn history_command(command: Command) -> Command {
    // Global, so `--project`/`--env` reach the action before or after its name.
    scoped(command.about("Show saved versions to undo or roll back to"))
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
        "Roll back to a saved version's settings. Deploy to apply.",
    )
}

pub(super) fn undo_command(command: Command) -> Command {
    history_action(
        command,
        "Undo one saved version's changes. Deploy to apply.",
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
        .arg(version())
        .arg(
            switch("preview", None)
                .help("Show changes and overwritten draft fields without writing"),
        )
        .arg(
            switch("accept-overwrite", None)
                .help("Accept the reviewed draft fields being overwritten"),
        )
}

const DISCARD_TARGETS: &[(&str, DiscardTarget)] = &[
    ("head", DiscardTarget::Head),
    ("saved", DiscardTarget::Saved),
    ("review", DiscardTarget::Review),
];

/// `history`'s actions, by subcommand name.
const HISTORY_ACTIONS: &[(&str, HistoryAction)] = &[
    ("restore", HistoryAction::Restore),
    ("undo", HistoryAction::Undo),
];

pub(super) fn discard_command(command: Command) -> Command {
    scoped(command.about("Undo staged Service, Volume, Config or Setting changes"))
        .arg(
            positional("path", false)
                .help("SERVICE, SERVICE.SETTING, volumes.VOLUME, configs.CONFIG or a `ployz diff` row [default: everything]"),
        )
        .arg(version())
        .arg(value("target", None).value_parser(choice(DISCARD_TARGETS))
            .help("Head resets deploy changes; saved abandons draft reversals; review returns everything to the latest save [default: head, or saved for a path only saved lists]"))
}

/// `ployz diff --json`: the review, plus each staged domain change as people read it.
#[derive(Serialize)]
struct Diffed<'v> {
    #[serde(flatten)]
    view: &'v DiffView,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    domain_changes: Vec<super::store::DomainLine>,
}

fn version() -> clap::Arg {
    value("version", None).help("Refuse unless this is still the latest `ployz diff` version")
}

pub(super) fn diff(root: &ArgMatches, out: crate::ui::Answer) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let query = DiffQuery {
        environment: environment(matches)?,
    };
    let view = store(root)?.read(&query)?;
    let changes = view.review_changes();
    // A draft reversal alone changes nothing on the Servers, so only a Save records it.
    let hint = if !view.is_empty() {
        Some(next(matches, &["deploy"]))
    } else {
        (view.draft_count > 0).then(|| next(matches, &["deploy", "--skip-deploy"]))
    };
    let shown = Diffed {
        domain_changes: super::store::domain_changes(
            changes.iter().flat_map(|change| &change.settings),
        ),
        view: &view,
    };
    let followed = Next::new(&shown, hint);
    out.reply(&followed, || {
        let where_ = view.environment.to_string();
        if changes.is_empty() && view.region.is_none() {
            crate::ui::note(format_args!("No staged changes in {where_}."));
        }
        if let Some(region) = &view.region {
            let [before, after] = region.sides();
            crate::ui::stream(format_args!("{}: {before} → {after}", SettingPath::REGION));
        }
        for change in &changes {
            crate::ui::stream(format_args!(
                "{} ({})",
                change.name,
                super::store::word(&change.lifecycle),
            ));
            for row in &change.settings {
                for line in super::store::changed(row, &change.settings) {
                    crate::ui::stream(format_args!("  {line}"));
                }
            }
            for domain in &change.public_domains {
                crate::ui::warn(format!("{domain} will be public, without Ployz login"));
            }
            restarts(change);
            match change.data {
                Some(ployz_store::DataEffect::Deleted) => crate::ui::stream(format_args!(
                    "  deletes this Volume's data on the Servers: deploy asks to accept it by name"
                )),
                Some(ployz_store::DataEffect::Kept) => {
                    crate::ui::stream(format_args!("  a detached Volume keeps its data"));
                }
                None => {}
            }
        }
        for reference in &view.broken {
            crate::ui::stream(format_args!(
                "{}",
                super::store::broken_line(matches, reference)
            ));
        }
        let saved = view.saved.map_or(0, |saved| saved.0);
        if view.published && !view.is_empty() {
            if view.saved_ran_nothing {
                crate::ui::stream(format_args!(
                    "Saved as version #{saved}. Its deploy ran nothing, so none of these changes reached a server."
                ));
            } else {
                crate::ui::stream(format_args!("Saved as version #{saved}. Not deployed."));
            }
        } else if view.saved_ran_nothing && !view.reversals().is_empty() {
            crate::ui::stream(format_args!(
                "Saved #{saved} holds changes above that its deploy never ran; a new save or deploy leaves them behind."
            ));
        }
        followed.say();
    }).map_err(Into::into)
}

/// The Services a Config change restarts, under its rows.
pub(super) fn restarts(change: &ployz_store::NodeChange) {
    if !change.restarts.is_empty() {
        let services: Vec<&str> = change.restarts.iter().map(ServiceName::as_str).collect();
        crate::ui::stream(format_args!("  restarts {}", services.join(", ")));
    }
}

pub(super) fn discard(root: &ArgMatches, out: crate::ui::Answer) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let path = matches
        .get_one::<String>("path")
        .map(|path| SettingPath::parse(path))
        .transpose()?;
    let discard = Discard {
        paths: Vec::new(),
        environment: environment(matches)?,
        target: matches.get_one::<DiscardTarget>("target").copied(),
        path: path.clone(),
        version: matches.get_one::<String>("version").cloned(),
    };
    let store = store(root)?;
    let staged = store
        .read(&DiffQuery {
            environment: discard.environment.clone(),
        })
        .map(|view| view.review_changes())
        .unwrap_or_default();
    let shown = |paths: &[String]| ployz_store::NodeChange::shown_paths(&staged, paths);
    let discarded = store
        .try_write(&discard)
        .map_err(|error| store.fail(with_refresh_hint(error, matches, "diff")))?;
    let where_ = format!(
        "{}/{}",
        discarded.environment.project, discarded.environment.name
    );
    let backs: Vec<Back> = if path.is_none() {
        discarded
            .reversed
            .iter()
            .map(|reversal| Back::new(matches, reversal))
            .collect()
    } else {
        Vec::new()
    };
    let saved = discarded.saved.map_or(0, |saved| saved.0);
    let result = DiscardResult {
        discarded: &discarded,
        comes_back: &backs,
    };
    if !discarded.changed {
        let runs = match &path {
            Some(path) if backs.is_empty() => source_of_create(&store, matches, path)?,
            _ => None,
        };
        let at = path.as_ref().map(|path| {
            let configs = store
                .read(&ployz_store::ConfigsQuery {
                    environment: discard.environment.clone(),
                })
                .map(|view| view.configs)
                .unwrap_or_default();
            ployz_store::NodeChange::shown_paths_by(&[path.to_string()], |id| {
                ployz_store::NodeChange::config_named(&staged, id).or_else(|| {
                    configs
                        .iter()
                        .find(|listing| listing.config.id.as_str() == id)
                        .map(|listing| listing.config.name.clone())
                })
            })
            .concat()
        });
        return out.reply(&Next::new(&result, None), || {
            if let (Some(path), Some(service)) = (&path, &runs) {
                crate::ui::stream(format_args!(
                    "{path} is what the new service {service} runs; it has no Discard of its own. Discard the service: {}",
                    next(matches, &["discard", service])
                ));
            } else if backs.is_empty() {
                crate::ui::stream(format_args!(
                    "Nothing staged{} in {where_}; nothing to discard.",
                    at.map_or_else(String::new, |at| format!(" at {at}"))
                ));
            } else {
                crate::ui::stream(format_args!(
                    "Nothing differs from what is deployed in {where_}."
                ));
            }
            comes_back(&backs, saved, discarded.saved_ran_nothing);
        }).map_err(Into::into);
    }
    let hint = next(matches, &["diff"]);
    out.reply(&Next::new(&result, Some(hint.clone())), || {
        match (&path, discarded.dropped.as_slice()) {
            (Some(path), _) => crate::ui::stream(format_args!(
                "Discarded {} in {where_}.",
                shown(&[path.to_string()]).concat()
            )),
            (None, []) => {
                crate::ui::stream(format_args!("Discarded every staged change in {where_}."))
            }
            (None, dropped) => crate::ui::stream(format_args!(
                "Discarded {} staged {} in {where_}: {}.",
                dropped.len(),
                if dropped.len() == 1 {
                    "change"
                } else {
                    "changes"
                },
                shown(dropped).join(", ")
            )),
        }
        comes_back(&backs, saved, discarded.saved_ran_nothing);
        crate::ui::hint(&Hint::Inspect(hint));
    })
    .map_err(Into::into)
}

/// The new Service whose source row `path` names: a create's image, repository or
/// branch row, which only discarding the Service takes.
fn source_of_create(
    store: &super::store::Store,
    matches: &ArgMatches,
    path: &SettingPath,
) -> Result<Option<String>, Error> {
    let view = store.read(&DiffQuery {
        environment: environment(matches)?,
    })?;
    let path = path.to_string();
    Ok(view
        .changes
        .iter()
        .find(|change| {
            change.lifecycle == ReviewLifecycleKind::Create
                && change.node.node_type == EnvironmentNodeType::Service
                && change
                    .settings
                    .iter()
                    .any(|row| row.path == path && !row.can_restore && row.before.is_null())
        })
        .map(|change| change.name.clone()))
}

#[derive(Serialize)]
struct DiscardResult<'a> {
    #[serde(flatten)]
    discarded: &'a Discarded,
    comes_back: &'a [Back<'a>],
}

/// A saved change the draft no longer holds, and the command that brings it back.
#[derive(Serialize)]
struct Back<'a> {
    #[serde(skip)]
    change: &'a ployz_store::NodeChange,
    name: &'a str,
    command: String,
    drops_unsaved: bool,
}

impl<'a> Back<'a> {
    fn new(matches: &ArgMatches, reversal: &'a ployz_store::Reversal) -> Self {
        let command = match &reversal.way_back.path {
            Some(path) => next(matches, &["discard", &path.to_string()]),
            None => next(matches, &["discard", "--target", "saved"]),
        };
        Self {
            change: &reversal.change,
            name: &reversal.change.name,
            command,
            drops_unsaved: reversal.way_back.drops_unsaved,
        }
    }
}

/// One line per saved change the draft no longer holds, with the discard that brings it back.
/// `ran_nothing`: every deploy of that save ran nothing, so say so rather than "never deployed".
fn comes_back(backs: &[Back<'_>], saved: u64, ran_nothing: bool) {
    for back in backs {
        let (name, command) = (back.name, &back.command);
        let (what, again) = match (back.change.lifecycle, ran_nothing) {
            (ReviewLifecycleKind::Delete, false) => (
                format!("is in saved #{saved} but was never deployed, so discarding removes it"),
                "Bring it back",
            ),
            (ReviewLifecycleKind::Delete, true) => (
                format!("is in saved #{saved}, whose deploy ran nothing, so discarding removes it"),
                "Bring it back",
            ),
            (ReviewLifecycleKind::Create, false) => (
                format!("is removed in saved #{saved} but still deployed, so discarding keeps it"),
                "Remove it again",
            ),
            (ReviewLifecycleKind::Create, true) => (
                format!(
                    "is removed in saved #{saved}, whose deploy ran nothing, so discarding keeps it"
                ),
                "Remove it again",
            ),
            (ReviewLifecycleKind::Update, false) => (
                format!(
                    "has changes in saved #{saved} that were never deployed, so discarding undoes them"
                ),
                "Bring them back",
            ),
            (ReviewLifecycleKind::Update, true) => (
                format!(
                    "has changes in saved #{saved}, whose deploy ran nothing, so discarding undoes them"
                ),
                "Bring them back",
            ),
        };
        if back.drops_unsaved {
            crate::ui::stream(format_args!(
                "{name} {what}. Another {kind} is named {name} too, so return everything to saved #{saved}, which also drops your unsaved changes: {command}",
                kind = match back.change.node.node_type {
                    EnvironmentNodeType::Service => "Service",
                    EnvironmentNodeType::Volume => "Volume",
                    EnvironmentNodeType::Config => "Config",
                }
            ));
        } else {
            crate::ui::stream(format_args!("{name} {what}. {again}: {command}"));
        }
    }
}

/// What a saved version changed, as a reader picks one: each changed Setting, or a
/// node made or removed, cut after a few.
fn summary(revision: &ployz_store::SavedRevision) -> String {
    const SHOWN: usize = 3;
    if revision.predecessor.is_none() {
        return "first version".to_owned();
    }
    let listed = |change: &ployz_store::NodeChange| {
        change.lifecycle == ReviewLifecycleKind::Update && !change.settings.is_empty()
    };
    let updated: Vec<_> = revision
        .changes
        .iter()
        .filter(|change| listed(change))
        .cloned()
        .collect();
    let labels = ployz_store::NodeChange::labels(&updated);
    let nodes: Vec<String> = revision
        .changes
        .iter()
        .map(ployz_store::NodeChange::path)
        .collect();
    let node_labels = ployz_store::NodeChange::shown_paths(&revision.changes, &nodes);
    let changed: Vec<String> = revision
        .changes
        .iter()
        .zip(&node_labels)
        .flat_map(|(change, node)| {
            if listed(change) {
                change
                    .settings
                    .iter()
                    .map(|row| crate::ui::escaped(labels.get(&row.path).unwrap_or(&row.path)))
                    .collect()
            } else {
                vec![format!(
                    "{} ({})",
                    crate::ui::escaped(node),
                    super::store::word(&change.lifecycle)
                )]
            }
        })
        .collect();
    match changed.get(..SHOWN) {
        _ if changed.is_empty() => "nothing".to_owned(),
        Some(shown) if changed.len() > SHOWN => {
            format!("{} +{} more", shown.join(", "), changed.len() - SHOWN)
        }
        Some(_) | None => changed.join(", "),
    }
}

pub(super) fn history(root: &ArgMatches, out: crate::ui::Answer) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let store = store(root)?;
    let environment = environment(matches)?;
    let action = root
        .subcommand()
        .and_then(|(_, history)| history.subcommand_name())
        .and_then(|name| {
            HISTORY_ACTIONS
                .iter()
                .find(|(word, _)| *word == name)
                .map(|(_, action)| *action)
        });
    let Some(action) = action else {
        let limit = matches.try_get_one::<u32>("limit").ok().flatten().copied();
        let view = store.read(&ployz_store::HistoryQuery { environment, limit })?;
        let mut table = Table::new(
            ["VERSION", "SAVED", "BY", "CHANGES", "MESSAGE"],
            "No saved versions.",
        );
        let now = chrono::Utc::now();
        for revision in &view.revisions {
            table.row([
                match view.live == Some(revision.revision) {
                    true => format!("#{} (live)", revision.revision),
                    false => format!("#{}", revision.revision),
                },
                revision
                    .saved_at
                    .and_then(|at| chrono::DateTime::from_timestamp(at, 0))
                    .map_or_else(|| "-".to_owned(), |at| crate::ui::ago(at, now)),
                revision
                    .saved_by
                    .as_ref()
                    .map_or("-", ployz_store::Principal::as_str)
                    .to_owned(),
                summary(revision),
                revision
                    .message
                    .as_deref()
                    .map_or_else(|| "-".to_owned(), crate::ui::escaped),
            ]);
        }
        return out
            .reply(&view, || {
                crate::ui::rows(&table);
                if view.more {
                    let shown = u32::try_from(view.revisions.len()).unwrap_or(u32::MAX);
                    crate::ui::note(format_args!(
                        "Older versions not shown. Show more: {}",
                        store
                            .again()
                            .set("limit", &shown.saturating_mul(2).to_string())
                            .line()
                    ));
                }
            })
            .map_err(Into::into);
    };
    let revision = ployz_store::Revision(
        *matches
            .get_one::<u64>("revision")
            .expect("revision is required"),
    );
    let change = matches
        .try_get_one::<String>("change")
        .ok()
        .flatten()
        .cloned();
    let preview = store.read(&ployz_store::HistoryPreviewQuery {
        environment: environment.clone(),
        revision,
        action,
        change: change.clone(),
    })?;
    if matches.get_flag("preview") {
        return out
            .reply(&preview, || {
                let labels = ployz_store::NodeChange::labels(&preview.changes);
                for change in &preview.changes {
                    crate::ui::stream(format_args!(
                        "{} ({})",
                        change.name,
                        super::store::word(&change.lifecycle)
                    ));
                    for row in &change.settings {
                        crate::ui::stream(format_args!(
                            "  {}: {} → {}",
                            crate::ui::escaped(labels.get(&row.path).unwrap_or(&row.path)),
                            super::store::shown(&row.before),
                            super::store::shown(&row.after)
                        ));
                    }
                }
                for path in
                    ployz_store::NodeChange::shown_paths(&preview.changes, &preview.overwritten)
                {
                    crate::ui::stream(format_args!(
                        "  overwrites draft {}",
                        crate::ui::escaped(&path.to_string())
                    ));
                }
                crate::ui::stream(format_args!("Review version: {}", preview.version));
            })
            .map_err(Into::into);
    }
    let staged = store
        .try_write(&ployz_store::StageHistory {
            environment,
            revision,
            action,
            change,
            version: matches
                .get_one::<String>("version")
                .cloned()
                .unwrap_or(preview.version),
            accept_overwrite: matches.get_flag("accept-overwrite"),
        })
        .map_err(|error| {
            let error = with_next(
                error,
                |refused| refused.code == RpcErrorCode::ConfirmationRequired,
                || store.again().switch("accept-overwrite").line(),
            );
            store.fail(with_refresh_hint(error, matches, "history"))
        })?;
    if !staged.changed {
        return out
            .done(
                &staged,
                format_args!(
                    "{} Nothing staged.",
                    if action == ployz_store::HistoryAction::Restore {
                        format!("Already matches #{revision}.")
                    } else {
                        format!("Nothing to undo in #{revision}.")
                    }
                ),
            )
            .map_err(Into::into);
    }
    out.reply(&staged, || {
        crate::ui::stream(format_args!(
            "Staged {} #{revision}. Deploy to apply.",
            if action == ployz_store::HistoryAction::Restore {
                "a rollback to"
            } else {
                "an undo of"
            }
        ));
        for variable in &staged.not_set {
            crate::ui::stream(format_args!(
                "  {}.env.{} came back Not set. Deploys leave it out until you set it.",
                variable.service, variable.key
            ));
        }
    })
    .map_err(Into::into)
}
