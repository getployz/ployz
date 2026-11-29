//! Branches: create one, sync changes between two Environments of a Project, copy a
//! Live Node into it, keep it.

use crate::ui::Next;
use clap::ArgMatches;
use ployz_store::{
    Branched, CopyNode, CreateBranch, DeploymentId, EnvironmentId, EnvironmentName, EnvironmentRef,
    EnvironmentSummary, KeepBranch, NotSetVariable, ProjectName, ServicesQuery, SourceKind,
    SyncChanges, SyncQuery, SyncRow, SyncView, Synced,
};

use super::super::config::expected;
use super::super::input::{self, Source};
use super::super::store::{self, Store, mint, project, store};
use super::super::{Error, leaf_matches, required};
use crate::cloud::account::StoreCallError;

pub(crate) fn branch(root: &ArgMatches) -> Result<(), Error> {
    let matches = leaf_matches(root);
    let name = EnvironmentName::parse(required(matches, "name")?)?;
    let from = matches
        .get_one::<String>("from")
        .map(|from| EnvironmentName::parse(from.as_str()))
        .transpose()?;
    let nodes = |flag: &str| super::super::string_values(matches, flag);
    let fix = matches
        .get_one::<String>("fix")
        .map(|id| {
            DeploymentId::parse(id.as_str())
                .map_err(|_| Error::usage("Expected --fix DEPLOYMENT to be a Deployment ID"))
        })
        .transpose()?;
    let create = CreateBranch {
        id: EnvironmentId::parse(mint())?,
        from: EnvironmentRef {
            project: project(matches)?,
            environment: from,
        },
        name,
        copy: super::node_names(&nodes("copy"))?,
        live: super::node_names(&nodes("live"))?,
        keep: matches.get_flag("keep"),
        fix,
    };
    let store = store(root)?;
    let made = store.write(&create)?;
    let branch = &made.branch.environment;
    let ship = ship(&store, EnvironmentRef::of(branch));
    let deploy = store::next(matches, &[ship, "--env", create.name.as_str()]);
    finish(&made, Some(deploy), "Made Branch")
}

/// `deploy`, or `up` when a Service the next Deploy ships has no source, as a copy of
/// one `ployz up` uploaded has: only a new upload gives it something to run.
fn ship(store: &Store<'_>, environment: EnvironmentRef) -> &'static str {
    let sourceless = store
        .try_read(&ServicesQuery { environment })
        .is_ok_and(|view| {
            view.services
                .iter()
                .any(|listing| listing.source == SourceKind::Empty && listing.change.is_some())
        });
    if sourceless { "up" } else { "deploy" }
}

/// `env sync --from ENV`: compare ENV with this Environment, show the rows it would
/// bring in, and on a yes stage them here. `--only` and `--skip` narrow the rows;
/// `--plan` shows them and syncs nothing.
pub(crate) fn sync(root: &ArgMatches) -> Result<(), Error> {
    let matches = leaf_matches(root);
    let secrets = !super::super::string_values(matches, "value").is_empty();
    if secrets && matches.get_one::<String>("approval").is_some() {
        return Err(Error::usage(
            "Expected --approval without --value: a yes can't carry secrets given again on \
             stdin. Run the sync without --approval and without --json: it asks yes or no.",
        ));
    }
    let query = SyncQuery {
        from: EnvironmentRef {
            project: project(matches)?,
            environment: Some(EnvironmentName::parse(required(matches, "from")?)?),
        },
        into: store::environment(matches)?,
    };
    let store = store(root)?.reads_secrets(secrets);
    let view = store.read(&query)?;
    let rows = picked(matches, &view)?;
    if matches.get_flag("plan") || rows.is_empty() {
        return plan_out(&view, &rows);
    }
    if !matches.get_flag("yes") {
        if !crate::ui::json() {
            rows_out(&view, &rows);
        }
        let question = format!(
            "Sync {} from {} into {}?",
            count(rows.len()),
            view.from.name,
            view.into.name
        );
        crate::ui::confirm(
            &question,
            || {
                Error::detailed(
                    ployz_core::RpcErrorCode::ConfirmationRequired,
                    format!("{question} needs a yes. Nothing changed."),
                    serde_json::json!({ "rows": rows }),
                )
                .hint(crate::cli::Rerun::again(root).switch("yes"))
            },
            "Nothing synced.",
        )?;
    }
    let request = SyncChanges {
        from: query.from,
        into: query.into,
        rows: rows.iter().map(|row| row.pick()).collect(),
        values: secret_values(matches)?
            .into_iter()
            .map(|(asked, value)| (asked.as_str().into(), value.into()))
            .collect(),
    };
    let fail = |error: StoreCallError| store.fail(error);
    let request = store.seal_sync_values(request, fail)?;
    let synced = store.try_write(&request).map_err(fail)?;
    synced_out(matches, &synced)
}

/// The rows `--only` names (a row, or every row under a prefix such as `web` or
/// `web.env`), less those `--skip` names; every row when neither is given.
fn picked<'view>(
    matches: &ArgMatches,
    view: &'view SyncView,
) -> Result<Vec<&'view SyncRow>, Error> {
    let only = super::super::string_values(matches, "only");
    let skip = super::super::string_values(matches, "skip");
    let names = |row: &SyncRow, asked: &str| {
        let label = row.at.to_string();
        label == asked
            || label.starts_with(&format!("{asked}."))
            || row.at.row().to_string() == asked
    };
    for asked in only.iter().chain(&skip) {
        if !view.rows.iter().any(|row| names(row, asked)) {
            return Err(Error::usage(format!(
                "Nothing to sync is named {asked}. Run `ployz env sync --from {} --plan` to list the rows.",
                view.from.name
            )));
        }
    }
    Ok(view
        .rows
        .iter()
        .filter(|row| only.is_empty() || only.iter().any(|asked| names(row, asked)))
        .filter(|row| !skip.iter().any(|asked| names(row, asked)))
        .collect())
}

/// `--value ROW` names, each with its secret value: one line of stdin per name, in
/// order, as `set --secret` reads one.
// ponytail: a line per value, so a value can't hold a newline; read an env file if one must.
fn secret_values(matches: &ArgMatches) -> Result<Vec<(String, String)>, Error> {
    let rows = super::super::string_values(matches, "value");
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let input = input::read_text(Source::Stdin, "secret values")?;
    let mut lines = input.lines();
    rows.into_iter()
        .map(|row| match lines.next() {
            Some(value) => Ok((row, value.to_owned())),
            None => Err(Error::usage(format!(
                "Expected a line of stdin for each --value: none for {row}"
            ))),
        })
        .collect()
}

/// `1 change`, `3 changes`.
fn count(rows: usize) -> String {
    match rows {
        1 => "1 change".to_owned(),
        rows => format!("{rows} changes"),
    }
}

/// The rows as the Store words them, one a line, each under its row name.
fn rows_out(view: &SyncView, rows: &[&SyncRow]) {
    crate::ui::stream(format_args!(
        "From {} into {}:",
        view.from.name, view.into.name
    ));
    for row in rows {
        crate::ui::stream(crate::ui::escaped(&format!("  {}", row.text)));
    }
}

/// `--plan`, or nothing to sync: the rows, and the sync that brings them in.
fn plan_out(view: &SyncView, rows: &[&SyncRow]) -> Result<(), Error> {
    #[derive(serde::Serialize)]
    struct Plan<'a> {
        from: &'a EnvironmentSummary,
        into: &'a EnvironmentSummary,
        rows: &'a [&'a SyncRow],
    }
    let shown = Plan {
        from: &view.from,
        into: &view.into,
        rows,
    };
    crate::ui::finish(&shown, || {
        if rows.is_empty() {
            crate::ui::stream(format_args!(
                "{} already has everything {} has to sync.",
                view.into.name, view.from.name
            ));
            return;
        }
        rows_out(view, rows);
    })
}

/// What landed, what changed since it was shown, and `deploy` of where it landed.
fn synced_out(matches: &ArgMatches, synced: &Synced) -> Result<(), Error> {
    let into = &synced.into;
    let next = (!synced.landed.is_empty())
        .then(|| in_project(matches, &["deploy", "--env", into.name.as_str()]));
    let followed = Next::new(synced, next);
    crate::ui::finish(&followed, || {
        let from = &synced.from.name;
        if !synced.landed.is_empty() {
            crate::ui::stream(format_args!(
                "Synced {} from {from} into {into}. Nothing is deployed yet:",
                count(synced.landed.len())
            ));
            for row in &synced.landed {
                crate::ui::stream(crate::ui::escaped(&format!("  {}", row.text)));
            }
        }
        if !synced.clashed.is_empty() {
            crate::ui::stream(format_args!(
                "{} changed since you looked, so {} stayed as {} has {}:",
                count(synced.clashed.len()),
                if synced.clashed.len() == 1 {
                    "it"
                } else {
                    "they"
                },
                into.name,
                if synced.clashed.len() == 1 {
                    "it"
                } else {
                    "them"
                },
            ));
            for clash in &synced.clashed {
                let now = clash
                    .now
                    .as_ref()
                    .map_or_else(|| format!("{} (gone)", clash.row), |row| row.text.clone());
                crate::ui::stream(crate::ui::escaped(&format!("  {now}")));
            }
            crate::ui::stream(format_args!(
                "Run it again to see them as they are now: {}",
                in_project(
                    matches,
                    &[
                        "env",
                        "sync",
                        "--from",
                        from.as_str(),
                        "--env",
                        into.name.as_str()
                    ]
                )
            ));
        }
        followed.say();
    })
}

/// `ployz WORDS…` in the same Project as this command, whatever its Environment.
fn in_project(matches: &ArgMatches, words: &[&str]) -> String {
    let mut words: Vec<String> = words.iter().map(|word| (*word).to_owned()).collect();
    if let Ok(Some(project)) = matches.try_get_one::<String>("project") {
        words.extend(["--project".to_owned(), project.clone()]);
    }
    shell_words::join(std::iter::once("ployz".to_owned()).chain(words))
}

pub(crate) fn copy(root: &ArgMatches) -> Result<(), Error> {
    let matches = leaf_matches(root);
    let node = store::service_name(matches, "node")?;
    let copy = CopyNode {
        environment: store::environment(matches)?,
        node,
        expect: expected(matches)?,
    };
    let store = store(root)?;
    let copied = store
        .try_write(&copy)
        .map_err(|error| store.fail(stale(error, matches)))?;
    finish(
        &copied,
        Some(store::next(matches, &["deploy"])),
        "Copied into Branch",
    )
}

pub(crate) fn keep(root: &ArgMatches) -> Result<(), Error> {
    let matches = leaf_matches(root);
    let keep = KeepBranch {
        environment: store::environment(matches)?,
        kept: !matches.get_flag("off"),
    };
    let kept = store(root)?.write(&keep)?;
    let what = if keep.kept {
        "Keeping Branch"
    } else {
        "Not keeping Branch"
    };
    finish(&kept, None, what)
}

/// A refused `--expect` names the read that shows the fresh revision; other
/// conflicts keep the Store's own next step.
fn stale(error: StoreCallError, matches: &ArgMatches) -> store::Refusal {
    if matches.get_one::<String>("expect").is_some() {
        store::with_refresh_hint(error, matches, "get")
    } else {
        error.into()
    }
}

/// A Branch after a change, and `deploy` when it staged something.
fn finish(result: &Branched, deploy: Option<String>, what: &str) -> Result<(), Error> {
    let next = deploy.filter(|_| !result.staged.is_empty());
    let followed = Next::new(result, next);
    crate::ui::finish(&followed, || {
        let branch = &result.branch;
        crate::ui::stream(format_args!(
            "{what} {}/{} of {}.",
            branch.environment.project, branch.environment.name, branch.parent
        ));
        if !result.staged.is_empty() {
            crate::ui::stream(format_args!(
                "Staged: {}",
                crate::handlers::joined(&result.staged)
            ));
        }
        if let Some(note) = not_set_note(
            &branch.environment.project,
            &branch.environment.name,
            &result.not_set,
        ) {
            crate::ui::stream(crate::ui::escaped(&note));
        }
        for live in &branch.live {
            match &live.owner {
                Some(owner) => {
                    crate::ui::stream(format_args!("Uses {} live from {owner}.", live.name))
                }
                None => crate::ui::stream(format_args!(
                    "Uses {} live, but nothing runs it.",
                    live.name
                )),
            }
        }
        followed.say();
    })
}

/// How many secrets a Branch holds without a value, which they are, and how to set
/// one: a copy never carries a secret's value.
fn not_set_note(
    project: &ProjectName,
    branch: &EnvironmentName,
    not_set: &[NotSetVariable],
) -> Option<String> {
    let first = not_set.first()?;
    let path = |variable: &NotSetVariable| format!("{}.env.{}", variable.service, variable.key);
    let paths: Vec<String> = not_set.iter().map(path).collect();
    let (secrets, them, each) = match not_set.len() {
        1 => ("secret", "it", "it"),
        _ => ("secrets", "them", "each"),
    };
    let set = store::next_in(project, branch, &["set", &path(first), "--secret"]);
    Some(format!(
        "{} {secrets} not set in {branch}: {}. Deploys leave {them} out until you set {each}: \
         printf %s \"$VALUE\" | {set}",
        not_set.len(),
        paths.join(", "),
    ))
}

#[cfg(test)]
mod tests {
    use ployz_core::ServiceName;
    use ployz_store::{EnvironmentName, NotSetVariable, ProjectName};

    use super::not_set_note;

    fn secret(service: &str, key: &str) -> NotSetVariable {
        NotSetVariable {
            service: ServiceName::parse(service).unwrap(),
            key: key.to_owned(),
        }
    }

    #[test]
    fn a_branch_with_every_secret_set_says_nothing() {
        let shop = ProjectName::parse("shop").unwrap();
        let feat = EnvironmentName::parse("feat").unwrap();
        assert_eq!(not_set_note(&shop, &feat, &[]), None);
    }

    #[test]
    fn a_branch_counts_its_secrets_without_a_value_and_says_how_to_set_one() {
        let shop = ProjectName::parse("shop").unwrap();
        let feat = EnvironmentName::parse("feat").unwrap();
        assert_eq!(
            not_set_note(&shop, &feat, &[secret("web", "TOKEN")]).as_deref(),
            Some(
                "1 secret not set in feat: web.env.TOKEN. Deploys leave it out until you \
                 set it: printf %s \"$VALUE\" | ployz set web.env.TOKEN --secret --project shop \
                 --env feat"
            )
        );
        assert_eq!(
            not_set_note(
                &shop,
                &feat,
                &[secret("web", "TOKEN"), secret("worker", "API_KEY")]
            )
            .as_deref(),
            Some(
                "2 secrets not set in feat: web.env.TOKEN, worker.env.API_KEY. Deploys leave \
                 them out until you set each: printf %s \"$VALUE\" | ployz set web.env.TOKEN \
                 --secret --project shop --env feat"
            )
        );
    }
}
