//! `ployz events`: Activity, the crashes, healthcheck changes, Deployments and Servers
//! joining or leaving that Ployz Cloud keeps, newest first.

use chrono::Utc;
use clap::{ArgMatches, Command};
use ployz_agent_tools::{
    EventsQuery, Timestamp,
    cloud::{ActivityKind, EventsAnswer},
};
use ployz_core::Hint;

use super::{
    Error, cloud_read, leaf_matches, metrics::qualified, operator::scope, route, store::scoped,
};
use crate::{
    cli::{base, positional, value},
    operator::input::TIME_FORMATS,
    ui::{self, Table},
};

/// Cloud's most rows in one answer.
const LIMIT: u8 = 200;

pub(super) fn command(command: Command) -> Command {
    scoped(base(
        command,
        "Show recent deploys, crashes, healthchecks and Servers joining or leaving",
    ))
    .arg(positional("service", false).help("Only this Service's crashes and healthchecks"))
    .arg(
        value("since", None)
            .default_value("1h")
            .help(format!("Range start: {TIME_FORMATS}")),
    )
    .arg(
        value("before", None)
            .value_name("CURSOR")
            .help("Only rows older than this, from the next: line of the page before"),
    )
}

/// Print Activity from Cloud. Servers keep none of it, so without Cloud it refuses.
pub fn events(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    let leaf = leaf_matches(root);
    let since = leaf
        .get_one::<String>("since")
        .expect("since has a default");
    let now = Utc::now().timestamp();
    let since = crate::operator::input::parse_log_time("since", since, now)?
        .ok_or_else(|| Error::usage("--since needs a time, such as 1h"))?;
    if since >= now {
        return Err(Error::usage(
            "--since is in the future; use 1h or an earlier time",
        ));
    }
    let Some(credential) = route::cloud_runs(&super::runtime()?, leaf)? else {
        return Err(Error::unavailable("Activity is in Ployz Cloud.")
            .hint(Hint::Next("ployz login".to_owned())));
    };
    let (namespace, service) = match leaf.get_one::<String>("service") {
        Some(named) => {
            let (service, _) = qualified(root, named)?;
            (Some(service.namespace), Some(service.name))
        }
        None => {
            let at = super::store::environment(leaf)?;
            let addressed = at.project.is_some() || at.environment.is_some();
            let scoped = if addressed { scope(root)? } else { None };
            (scoped.map(|scoped| scoped.namespace), None)
        }
    };
    let answer: EventsAnswer = cloud_read::ask(
        &credential,
        ployz_agent_tools::CloudQuery::Events(EventsQuery {
            namespace,
            service,
            since: Some(Timestamp(since)),
            before: leaf.get_one::<String>("before").cloned(),
            limit: LIMIT,
        }),
    )?;
    let mut table = Table::new(
        ["TIME (UTC)", "KIND", "WHERE", "WHAT"],
        "Nothing happened in this range.",
    );
    for event in &answer.events {
        let at = chrono::DateTime::from_timestamp(event.at.0, 0).map_or_else(
            || event.at.0.to_string(),
            |at| at.format("%Y-%m-%d %H:%M:%S").to_string(),
        );
        let kind = match event.kind {
            ActivityKind::Crash => "crash",
            ActivityKind::Health => "health",
            ActivityKind::Deployment => "deploy",
            ActivityKind::Server => "server",
        };
        let deployment = event.deployment.map(|number| format!("#{number}"));
        let place = [
            &event.server,
            &event.environment,
            &event.service,
            &deployment,
        ]
        .into_iter()
        .flatten()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(" · ");
        let mut what = match &event.actor {
            Some(actor) => format!("{} by {actor}", event.text),
            None => event.text.clone(),
        };
        if let Some(staged) = &event.staged_by {
            what = format!("{what} · staged by {staged}");
        }
        table.row([at, kind.to_owned(), place, what]);
    }
    out.reply(&answer, || {
        ui::rows(&table);
        if let Some(next) = &answer.next {
            ui::note(format_args!(
                "Showing the newest {LIMIT}. For older rows, run this again with --before {next}"
            ));
        }
    })
    .map_err(Into::into)
}
