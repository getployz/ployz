use clap::ArgMatches;
use ployz_core::ServiceName;
use ployz_store::{Admit, Behind, DeploymentId, Latest, SourceCommit, SourceState, SourcesQuery};

use super::super::store::{Store, environment, mint};
use super::{Error, linked, open_events, ship};
use crate::ui;

pub(in crate::handlers) fn deploy(
    matches: &ArgMatches,
    store: &Store,
    (services, at): (
        Vec<ServiceName>,
        std::collections::BTreeMap<ServiceName, ployz_core::ImageDigest>,
    ),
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
        for image in view
            .images
            .iter()
            .filter(|image| services.contains(&image.service))
        {
            let to = match at.get(&image.service) {
                Some(picked) => Some(picked.as_str()),
                None => image.latest.as_ref().map(|latest| latest.digest.as_str()),
            };
            if let (Some(from), Some(to)) = (image.running.as_deref(), to)
                && from != to
            {
                ui::note(format_args!(
                    "{}  Image {} → {}",
                    ui::escaped(image.service.as_str()),
                    short_digest(from),
                    short_digest(to)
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
            at,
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

/// A newer version than what a Service runs, while Auto-deploy or Auto-update doesn't
/// ship it on its own: what `ployz update` stages, and the line `ployz status` shows.
pub(in crate::handlers) struct Available {
    pub(in crate::handlers) to: String,
    pub(in crate::handlers) from: String,
    pub(in crate::handlers) line: String,
}

pub(in crate::handlers) fn available(
    view: &ployz_store::SourcesView,
    service: &ServiceName,
) -> Option<Available> {
    if let Some(state) = view.sources.iter().find(|state| state.service == *service) {
        let (running, latest) = (state.running.as_ref()?, state.latest.as_ref()?);
        if state.auto_deploy || running.sha == latest.sha {
            return None;
        }
        let count = match state.behind {
            Some(Behind::Commits { count }) => format!(" ({})", commits(count)),
            _ => String::new(),
        };
        return Some(Available {
            to: latest.sha.as_str().to_owned(),
            from: running.sha.as_str().to_owned(),
            line: format!(
                "Update available: {} → {}{count}",
                short(running),
                short(latest)
            ),
        });
    }
    let image = view.images.iter().find(|image| image.service == *service)?;
    let (running, latest) = (image.running.as_deref()?, image.latest.as_ref()?);
    if image.auto_update || running == latest.digest {
        return None;
    }
    Some(Available {
        to: latest.digest.clone(),
        from: running.to_owned(),
        line: format!(
            "Update available: {} → {}",
            short_digest(running),
            short_digest(&latest.digest)
        ),
    })
}

fn short_digest(digest: &str) -> &str {
    let hex = digest.strip_prefix("sha256:").unwrap_or(digest);
    hex.get(..7).unwrap_or(hex)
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
