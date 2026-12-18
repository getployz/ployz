//! A repository's PR plan, and shutting an Environment down.

use clap::ArgMatches;
use std::num::NonZeroU8;

use ployz_store::{DeploymentStatus, EnvironmentName, PrPlansQuery, PreviewsQuery};
use serde_json::json;

use super::super::deploy;
use super::super::store::{self, named_environment, project, store};
use super::super::{Error, leaf_matches};
use crate::handlers::shared::accepted::{take_off, unfinished};

/// Take an Environment off the Servers and keep everything else of it.
pub(crate) fn shutdown(
    root: &ArgMatches,
    out: crate::ui::Follow,
) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let (name, at) = named_environment(matches, "name")?;
    let store = store(root)?;
    let again = store.again();
    let events = deploy::open_events(matches)?;
    let version = matches.get_one::<String>("expect-version").cloned();
    let (view, ran) = take_off(matches, &store, &at, version, events, &out)?;
    if view.deployment.status != DeploymentStatus::Applied {
        return unfinished(matches, &view, ran, &again, out.answer());
    }
    let on = store::next(matches, &["deploy", "--env", name.as_str()]);
    out.answer()
        .reply(&crate::ui::Next::new(&view, Some(on)), || {
            deploy::say_view(&view)
        })
        .map_err(Into::into)
}

pub(crate) fn pr(root: &ArgMatches, out: crate::ui::Answer) -> Result<crate::ui::Done, Error> {
    let matches = leaf_matches(root);
    let start_from = matches
        .get_one::<String>("from")
        .map(|from| EnvironmentName::parse(from.as_str()))
        .transpose()?;
    let repository = matches
        .get_one::<String>("repository")
        .map(|name| ployz_store::RepositoryName::parse(name.as_str()))
        .transpose()?;
    let servers = matches.get_many::<String>("servers").is_some();
    let limit = matches
        .get_one::<u8>("limit")
        .map(|limit| NonZeroU8::new(*limit).expect("--limit is at least 2"));
    let project = project(matches)?;
    let store = store(root)?;
    let query = PrPlansQuery {
        project: project.clone(),
    };
    let changing = start_from.is_some() || servers || limit.is_some();
    let view = if changing {
        let repository = match repository {
            Some(repository) => repository,
            None => super::super::preview::only(&store.read(&query)?)?,
        };
        let on = (servers || start_from.is_some())
            && store
                .read(&PreviewsQuery {
                    project: project.clone(),
                    repository: repository.clone(),
                    number: None,
                })?
                .settings
                .is_some();
        if servers && !on {
            return Err(Error::usage(format!(
                "Previews are off for {repository}: turn them on with {}",
                store::next(matches, &["preview", "on", "--repo", repository.as_str()])
            )));
        }
        if on {
            super::super::preview::sign_and_keep(root, &store, (project, repository))?
        } else {
            store.write(&ployz_store::SetPrPlan {
                project,
                repository,
                start_from,
                preview_rule: None,
                preview_cap: limit,
            })?
        }
    } else {
        store.read(&query)?
    };
    let mut json = serde_json::to_value(&view).expect("PR plans are JSON");
    if let (true, Some(fields)) = (changing, json.as_object_mut()) {
        fields.insert("immediate".to_owned(), json!(true));
    }
    let mut table = crate::ui::Table::new(
        ["REPOSITORY", "PREVIEWS", "FROM"],
        format!(
            "No Service in {} deploys from a GitHub repository through the GitHub App.",
            view.project.name
        ),
    );
    for plan in &view.plans {
        table.row([
            crate::ui::Cell::from(plan.repository.to_string()),
            if plan.preview.is_some() {
                crate::ui::Cell::status("on", crate::ui::Tone::Good)
            } else {
                crate::ui::Cell::from("off")
            },
            crate::ui::Cell::from(
                plan.start_from
                    .as_ref()
                    .map(ToString::to_string)
                    .unwrap_or_default(),
            ),
        ]);
    }
    out.list(&json, &table).map_err(Into::into)
}
