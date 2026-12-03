use clap::ArgMatches;
use ployz_core::ServiceName;
use ployz_store::{Admit, Behind, DeploymentId, Latest, SourceCommit, SourceState, SourcesQuery};

use super::super::store::{Store, environment, mint};
use super::{Error, linked, open_events, ship};
use crate::ui;

pub(in crate::handlers) fn deploy(
    matches: &ArgMatches,
    store: &Store,
    services: Vec<ServiceName>,
    out: ui::Follow,
) -> Result<ui::Done, Error> {
    let environment = environment(matches)?;
    if let Ok(view) = store.try_read(&SourcesQuery {
        environment: environment.clone(),
    }) {
        for state in view
            .sources
            .iter()
            .filter(|state| services.contains(&state.service))
        {
            if let Some(line) = commit_move(state) {
                ui::note(format_args!(
                    "{}  {line}",
                    ui::escaped(state.service.as_str())
                ));
            }
        }
    }
    let events = open_events(matches)?;
    let id = DeploymentId::parse(mint())?;
    let approval = super::approval(matches);
    let admitted = store
        .admit(&Admit::Latest(Latest {
            id: id.clone(),
            environment,
            services,
            message: matches.get_one::<String>("message").cloned(),
        }))
        .or_else(|refused| linked::admitted(&out, store, refused, &id, approval))?;
    ship(matches, store, &admitted, events, out)
}

fn commit_move(state: &SourceState) -> Option<String> {
    let latest = state.latest.as_ref()?;
    let Some(running) = &state.running else {
        return Some(format!("Commit {}", short(latest)));
    };
    let count = match state.behind {
        Some(Behind::UpToDate) => return None,
        Some(Behind::Commits { count } | Behind::Older { count }) => {
            format!(" ({})", commits(count))
        }
        Some(Behind::Changed) | None => String::new(),
    };
    Some(format!(
        "Commit {} → {}{count}",
        short(running),
        short(latest)
    ))
}

pub(in crate::handlers) fn behind(state: &SourceState) -> Option<String> {
    let latest = state.latest.as_ref()?;
    let when = match &latest.at {
        Some(at) => match chrono::DateTime::parse_from_rfc3339(at) {
            Ok(at) => format!(", {}", ui::ago(at.to_utc(), chrono::Utc::now())),
            Err(_) => String::new(),
        },
        None => String::new(),
    };
    let branch = ui::escaped(state.branch.as_str());
    match state.behind? {
        Behind::UpToDate => None,
        Behind::Commits { count } => Some(format!(
            "{} behind {branch} ({}{when})",
            commits(count),
            short(latest)
        )),
        Behind::Older { .. } | Behind::Changed => Some(format!(
            "Branch changed: {branch} is at {}{when}",
            short(latest)
        )),
    }
}

fn short(commit: &SourceCommit) -> &str {
    commit.sha.as_str().get(..7).unwrap_or(commit.sha.as_str())
}

fn commits(count: u64) -> String {
    match count {
        1 => "1 commit".to_owned(),
        count => format!("{count} commits"),
    }
}
