use clap::ArgMatches;
use ployz_core::ServiceName;
use ployz_store::{
    Admit, Behind, DeploymentId, ImageFreshness, Latest, SourceCommit, SourceState, SourcesQuery,
};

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

pub(in crate::handlers) fn new_image(image: &ImageFreshness) -> Option<String> {
    let latest = image.latest.as_ref()?;
    if image.running.as_deref()? == latest.digest {
        return None;
    }
    let since = chrono::DateTime::from_timestamp(latest.changed_at, 0)?;
    Some(format!(
        "New image for {} ({}, {})",
        ui::escaped(&image.tag),
        short_digest(&latest.digest),
        ui::ago(since, chrono::Utc::now())
    ))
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
