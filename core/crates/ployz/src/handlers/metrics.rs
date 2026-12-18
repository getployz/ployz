//! `ployz metrics`: what Services or a Server use now, or their history through Cloud.

use chrono::Utc;
use clap::{Arg, ArgAction, ArgGroup, ArgMatches, Command};
use futures_util::future::join_all;
use ployz_core::{MachineTarget, QualifiedService, ServiceSelector};
use serde::Serialize;

use super::{
    Error,
    cloud_read::{self, AskedService, CloudMetrics, MetricsAsked},
    leaf_matches,
    operator::{in_scope, scope},
    route,
    store::scoped,
    with_lister,
};
use report::{HISTORY_NOTE, NOT_ENABLED_NOTE, report, reports, services};

pub(super) mod report;

use crate::{
    cli::{base, switch, value},
    operator::input::TIME_FORMATS,
    sdk::{LiveMetrics, MetricSubject, metrics_live},
    ui::{self, Gaps},
};

pub(super) fn command(command: Command) -> Command {
    scoped(base(
        command,
        "Show CPU, memory, network and disk for Services or a Server",
    ))
    .arg(
        Arg::new("service")
            .num_args(1..)
            .action(ArgAction::Append)
            .help("Service names"),
    )
    .arg(
        value("server", None)
            .value_name("NAME")
            .help("A Server's totals and each Service on it"),
    )
    .arg(value("since", None).default_value("1h").help(format!(
        "Range start, for history in Ployz Cloud: {TIME_FORMATS}"
    )))
    .arg(value("until", None).help(format!(
        "Range end, for history in Ployz Cloud [default: now]: {TIME_FORMATS}"
    )))
    .arg(
        switch("by-server", None)
            .conflicts_with("server")
            .help("Also split each Service's history by Server, from Ployz Cloud"),
    )
    .group(
        ArgGroup::new("subject")
            .args(["service", "server"])
            .required(true),
    )
}

/// Print the subject's history from Cloud: its newest values and the range's average and
/// peak. Without a Cloud connection, or on a Cloud that keeps no metrics, print what it
/// uses now, read from the Servers.
pub fn metrics(root: &ArgMatches, out: ui::Answer) -> Result<ui::Done, Error> {
    let leaf = leaf_matches(root);
    let since = leaf
        .get_one::<String>("since")
        .expect("since has a default")
        .clone();
    let now = Utc::now();
    let since_seconds = crate::operator::input::parse_log_time("since", &since, now.timestamp())?
        .ok_or_else(|| Error::usage("--since needs a time, such as 1h"))?;
    if since_seconds >= now.timestamp() {
        return Err(Error::usage(
            "--since is in the future; use 1h or an earlier time",
        ));
    }
    let until = leaf
        .get_one::<String>("until")
        .map(|until| crate::operator::input::parse_log_time("until", until, now.timestamp()))
        .transpose()?
        .flatten();
    if until.is_some_and(|until| until <= since_seconds) {
        return Err(Error::usage(
            "--until is at or before --since, so the range is empty; swap them",
        ));
    }
    let range = cloud_read::MetricsRange {
        since: since_seconds,
        until,
        by_server: leaf.get_flag("by-server"),
    };
    let (asked, fallback) = match leaf.get_one::<String>("server") {
        Some(server) => (
            Asked::Server(MachineTarget::parse(server.as_str())?),
            MetricsAsked::Server(server.clone()),
        ),
        None => {
            let mut asked = Vec::new();
            let mut fallback = Vec::<AskedService>::new();
            for named in leaf
                .get_many::<String>("service")
                .expect("the subject group requires a Service or a Server")
            {
                let (service, refusal) = qualified(root, named)?;
                if fallback.iter().any(|asked| asked.service == service) {
                    continue;
                }
                asked.push(NamedService {
                    service: service.clone(),
                    named: named.clone(),
                    unknown: refusal(),
                });
                fallback.push(AskedService {
                    service,
                    unknown: refusal(),
                });
            }
            (Asked::Services(asked), MetricsAsked::Services(fallback))
        }
    };
    let (unread, out) = match route::cloud_runs(&super::runtime()?, leaf)? {
        Some(credential) => match cloud_read::metrics(&credential, fallback, range, out)? {
            CloudMetrics::Shown(done) => return Ok(done),
            CloudMetrics::NotEnabled(refusal, out) => (Unread::NotEnabled(refusal), out),
        },
        None => (Unread::Ask(fallback), out),
    };
    if range.until.is_some() || range.by_server {
        return Err(match unread {
            Unread::NotEnabled(refusal) => refusal,
            Unread::Ask(_) => Error::usage(
                "--until and --by-server read history in Ployz Cloud; sign in with ployz login",
            ),
        });
    }
    let note = match unread {
        Unread::Ask(_) => HISTORY_NOTE,
        Unread::NotEnabled(_) => NOT_ENABLED_NOTE,
    };
    let none = |_| Err(route::no_servers());
    let read = with_lister(root, out, none, |client, out| {
        Box::pin(async move {
            let machines = client.machines().await?;
            let mut gaps = Gaps::default().observed(&machines);
            let asked = match asked {
                Asked::Server(target) => {
                    let machine = &crate::cluster::visible_machine(&target, &machines)?.machine;
                    let name = machine.name.to_string();
                    let subject = MetricSubject::Machine {
                        machine_id: machine.id,
                    };
                    let live = metrics_live(client, subject, &machines).await;
                    gaps.extend(&live.unanswered, &[]);
                    let table = report(&live, &name);
                    let services = services(&live);
                    return out
                        .fanout("metrics", &live, &gaps, || {
                            ui::stream(&name);
                            ui::rows(&table);
                            if !services.is_empty() {
                                ui::stream("");
                                ui::rows(&services);
                            }
                            ui::note(note);
                        })
                        .map_err(Into::into);
                }
                Asked::Services(asked) => asked,
            };
            let client = &*client;
            let mut read = join_all(asked.into_iter().map(|asked| async {
                let subject = MetricSubject::Service {
                    service: asked.service.clone(),
                };
                (asked, metrics_live(client, subject, &machines).await)
            }))
            .await;
            for (_, live) in &read {
                gaps.extend(&live.unanswered, &[]);
            }
            let mut refusals = Vec::new();
            for (asked, live) in &mut read {
                if gaps.outcome().is_ok()
                    && live
                        .machines
                        .iter()
                        .all(|machine| machine.value.containers.is_empty())
                    && let Some(refusal) = asked.unknown.take()
                {
                    refusals.push(refusal);
                }
            }
            let mut refusals = refusals.into_iter();
            if let [(asked, live)] = read.as_slice() {
                if let Some(refusal) = refusals.next() {
                    return Err(refusal);
                }
                let table = report(live, &asked.named);
                return out
                    .fanout("metrics", live, &gaps, || {
                        ui::stream(&asked.named);
                        ui::rows(&table);
                        ui::note(note);
                    })
                    .map_err(Into::into);
            }
            if refusals.len() == read.len()
                && let Some(refusal) = refusals.next()
            {
                return Err(refusal);
            }
            let table = reports(
                read.iter()
                    .map(|(asked, live)| (asked.named.as_str(), live)),
            );
            let shown: Vec<ServiceLive<'_>> = read
                .iter()
                .map(|(asked, live)| ServiceLive {
                    service: &asked.named,
                    metrics: live,
                })
                .collect();
            let done = out.fanout("metrics", &shown, &gaps, || {
                ui::rows(&table);
                ui::note(note);
            })?;
            refusals.next().map_or(Ok(done), Err)
        })
    })?;
    let (credential, out) = match read {
        Ok(done) => return Ok(done),
        Err(asked) => asked,
    };
    match unread {
        Unread::Ask(asked) => match cloud_read::metrics(&credential, asked, range, out)? {
            CloudMetrics::Shown(done) => Ok(done),
            CloudMetrics::NotEnabled(refusal, _) => Err(refusal),
        },
        Unread::NotEnabled(refusal) => Err(refusal),
    }
}

/// One of several Services' live numbers, as `--json` lists them.
#[derive(Serialize)]
struct ServiceLive<'a> {
    service: &'a str,
    #[serde(flatten)]
    metrics: &'a LiveMetrics,
}

/// Why the history was not shown before the Servers were read.
enum Unread {
    /// Cloud was not asked yet.
    Ask(MetricsAsked),
    NotEnabled(Error),
}

/// What the user selected, by name.
enum Asked {
    Services(Vec<NamedService>),
    Server(MachineTarget),
}

struct NamedService {
    named: String,
    service: QualifiedService,
    /// The refusal to give when nothing answers for a Service the Environment does not
    /// have now.
    unknown: Option<Error>,
}

/// The Service `named` selects in the addressed Environment, and what gives the
/// refusal for it if the Environment does not have it now.
pub(super) fn qualified(
    root: &ArgMatches,
    named: &str,
) -> Result<(QualifiedService, impl Fn() -> Option<Error>), Error> {
    let scoped = scope(root)?;
    let selector = ServiceSelector::parse(named)?;
    let resolved = in_scope(selector.clone(), scoped.as_ref())?;
    let unknown = move || {
        scoped.as_ref().and_then(|scoped| {
            scoped
                .unknown(&selector)
                .map(|name| scoped.no_service(&name))
        })
    };
    let selector = resolved;
    let service = QualifiedService::parse(selector.as_str()).map_err(|_| {
        Error::usage(format!(
            "No Environment is linked, so {named:?} names no Service; add --project and --env"
        ))
    })?;
    Ok((service, unknown))
}
