//! `logs`, `metrics` and `ps` for a credential Cloud refuses Server access: Cloud reads
//! the Servers instead, under the read permission each needs and the credential's
//! Environment ceiling.

use std::{collections::BTreeSet, time::Duration};

use chrono::Utc;
use ployz_agent_tools::{
    CloudQuery, LineCap, LogText, LogsQuery, MetricsQuery, MetricsSince, MetricsSubject, Moment,
    ServiceStatus, Timestamp, Withheld,
    cloud::{
        ContainerReport, ContainerState, ContainersAnswer, Health, LogsAnswer, MetricEvent,
        MetricRow, MetricsAnswer, ServersAnswer,
    },
};
use ployz_core::metrics::MarkerKind;
use ployz_core::{
    LogLevel, MachineId, MachineName, QualifiedService, RpcErrorCode, ServiceName, ServiceSelector,
    at_levels,
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::json;

use super::{Error, operator::Scoped};
use crate::cloud;
use crate::operator::history::{self, StoredLine, StoredPage};
use crate::{
    cloud::account::{Credential, StoreCallError},
    cloud::login::LoginError,
    ui::{self, Cell, Table, Tone},
};

const NO_SCOPE: &str = "This token reads through Cloud, which reads one Environment at a time; add --project and --env";

pub(super) fn ask<T: DeserializeOwned>(
    credential: &Credential,
    query: CloudQuery,
) -> Result<T, Error> {
    refusable(credential, query)?.map_err(Error::from)
}

/// Every Server of the credential's Organization, as Cloud last saw it.
///
/// # Errors
/// Returns Cloud's refusal, or a Cloud failure.
pub(super) fn servers(credential: &Credential) -> Result<ServersAnswer, Error> {
    ask(credential, CloudQuery::Servers { only: None })
}

/// [`ask`], keeping Cloud's refusal as Cloud sent it.
fn refusable<T: DeserializeOwned>(
    credential: &Credential,
    query: CloudQuery,
) -> Result<Result<T, StoreCallError>, Error> {
    Ok(super::runtime()?.block_on(cloud::account::agent_call(
        credential,
        &cloud::account::CloudCall::Ask(query),
    )))
}

/// Cloud's refusal when it holds the credential to Environments other than `scoped`'s.
/// With no Service, `logs` reads nothing and asks only for this. Any other answer leaves
/// the logs empty, since Cloud also refuses a credential its own Environment before a
/// Deployment fixes the Namespace, naming that Environment among those it holds.
fn held_elsewhere(credential: &Credential, scoped: &Scoped) -> Result<(), Error> {
    let asked = CloudQuery::Containers {
        namespace: scoped.namespace.clone(),
        service: None,
    };
    match refusable::<ContainersAnswer>(credential, asked)? {
        Err(StoreCallError::Refused(refused))
            if refused.code.as_str() == ployz_core::FORBIDDEN_CODE
                && refused
                    .details
                    .get("environments")
                    .and_then(serde_json::Value::as_array)
                    .is_some_and(|held| {
                        !held
                            .iter()
                            .any(|held| held.as_str() == Some(scoped.environment.as_str()))
                    }) =>
        {
            Err(StoreCallError::Refused(refused).into())
        }
        _ => Ok(()),
    }
}

/// What `logs` asked for, as Cloud can answer it.
pub(super) struct LogsAsked<'a> {
    pub(super) scoped: Option<Scoped>,
    pub(super) named: &'a [String],
    pub(super) deployment: Option<ployz_store::DeploymentId>,
    pub(super) tail: i32,
    pub(super) since_nanos: Option<i64>,
    pub(super) levels: Vec<LogLevel>,
    /// `--follow`, `--until`, `--machine` or a container selector: Cloud serves none.
    pub(super) unservable: bool,
}

/// The newest `tail` lines, held to what one Cloud read returns.
fn line_cap(tail: i32) -> LineCap {
    let lines = if tail < 0 {
        LineCap::MAX
    } else {
        u16::try_from(tail.clamp(1, i32::from(LineCap::MAX))).unwrap_or(LineCap::MAX)
    };
    LineCap::new(lines).unwrap_or_default()
}

pub(super) fn logs(
    credential: &Credential,
    asked: LogsAsked<'_>,
    out: ui::Answer,
) -> Result<ui::Done, Error> {
    if asked.unservable {
        return Err(Error::usage(
            "This token reads logs through Cloud, which serves the newest lines only; drop --follow, --until, --machine and container selectors",
        ));
    }
    let scoped = asked.scoped.ok_or_else(|| Error::usage(NO_SCOPE))?;
    let services = if asked.named.is_empty() {
        scoped.services.clone().into_iter().collect::<Vec<_>>()
    } else {
        asked
            .named
            .iter()
            .map(|named| {
                let name = match QualifiedService::parse(named.as_str()) {
                    Ok(qualified) if qualified.namespace == scoped.namespace => qualified.name,
                    Ok(qualified) => {
                        return Err(Error::usage(format!(
                            "{named} is in {}, and Cloud reads {} only. Add --project and --env for it.",
                            qualified.namespace, scoped.namespace
                        )));
                    }
                    Err(_) => ServiceName::parse(named.as_str())
                        .map_err(|refused| Error::usage(refused.to_string()))?,
                };
                let runtime = scoped.services.get(&name).cloned().unwrap_or(name.clone());
                Ok((name, runtime))
            })
            .collect::<Result<Vec<_>, Error>>()?
    };
    if services.is_empty() {
        held_elsewhere(credential, &scoped)?;
    }
    let unknown = |name: &ServiceName| {
        ServiceSelector::parse(name.as_str())
            .ok()
            .and_then(|selector| scoped.unknown(&selector))
    };
    let now = Utc::now().timestamp_nanos_opt().unwrap_or(i64::MAX);
    let since = asked
        .since_nanos
        .and_then(|since| u64::try_from(now.saturating_sub(since)).ok())
        .map(Duration::from_nanos);
    let mut read = Vec::new();
    for (name, runtime) in services {
        let answer: LogsAnswer = ask(
            credential,
            CloudQuery::Logs(LogsQuery {
                namespace: scoped.namespace.clone(),
                service: runtime,
                deployment: asked.deployment.clone(),
                server: None,
                lines: line_cap(asked.tail),
                since,
                levels: asked.levels.clone(),
            }),
        )?;
        read.push((name, answer));
    }
    // A name the Environment lacks that no Server answered for, when every Server answered.
    let refusal = read
        .iter()
        .find(|(name, answer)| {
            answer.servers.is_empty()
                && answer.seen.unanswered.is_empty()
                && unknown(name).is_some()
        })
        .map(|(name, _)| scoped.no_service(name));
    // A Server that did not answer may hold the lines, so it outranks the refusal, as
    // on the direct path.
    if read
        .iter()
        .all(|(_, answer)| answer.servers.is_empty() && answer.seen.unanswered.is_empty())
        && let Some(refusal) = refusal
    {
        return Err(refusal);
    }
    let shown = read
        .iter()
        .map(|(service, answer)| json!({ "service": service, "logs": answer }))
        .collect::<Vec<_>>();
    let done = out.reply(&json!({ "logs": shown }), || {
        for (service, answer) in &read {
            for log in &answer.servers {
                match &log.text {
                    LogText::Shown(excerpt) => {
                        for line in excerpt.lines() {
                            ui::stream(format_args!("{service}@{}  {line}", log.server));
                        }
                    }
                    LogText::Unrecognized => {
                        ui::note(format_args!(
                            "{service}@{}: logs withheld: {}.",
                            log.server,
                            Withheld::Unrecognized.reason()
                        ));
                    }
                    LogText::Withheld { why } => {
                        ui::note(format_args!(
                            "{service}@{}: logs withheld: {}.",
                            log.server,
                            why.reason()
                        ));
                    }
                }
            }
            for note in &answer.notes {
                ui::note(note);
            }
        }
    })?;
    ui::unanswered(
        read.iter()
            .flat_map(|(_, answer)| &answer.seen.unanswered)
            .collect::<BTreeSet<_>>(),
    )?;
    refusal.map_or(Ok(done), Err)
}

/// A read of the lines Cloud stored for an Environment.
pub(super) struct StoredAsked<'a> {
    /// These Services by runtime name; every Service of the Environment when empty.
    pub(super) services: &'a [ServiceName],
    /// Only these Servers; every Server when empty.
    pub(super) machines: &'a [MachineId],
    /// Only lines holding this, ignoring case.
    pub(super) search: Option<&'a str>,
    pub(super) want: usize,
    pub(super) since: Option<i64>,
    pub(super) until: Option<i64>,
    pub(super) levels: &'a [LogLevel],
}

/// The newest `want` stored lines `asked` selects, from `since` up to `until`, oldest
/// first.
pub(super) fn stored_logs(
    credential: &Credential,
    scoped: &Scoped,
    asked: &StoredAsked<'_>,
) -> Result<Stored, Error> {
    let runtime = super::runtime()?;
    let services = if asked.services.is_empty() {
        vec![None]
    } else {
        asked.services.iter().map(Some).collect()
    };
    let machines = if asked.machines.is_empty() {
        vec![None]
    } else {
        asked.machines.iter().map(Some).collect()
    };
    let mut lines = Vec::new();
    let mut missing = Vec::new();
    for name in services {
        let mut kept = Vec::new();
        for machine in &machines {
            let mut held = 0;
            let mut cursor = None::<String>;
            loop {
                let limit = asked.want.saturating_sub(held).clamp(1, history::PAGE);
                let mut read = json!({
                    "environment": {
                        "project": scoped.project.to_string(),
                        "environment": scoped.environment.to_string(),
                    },
                    "limit": limit,
                });
                if let Some(read) = read.as_object_mut() {
                    if let Some(name) = name {
                        read.insert("service".into(), json!(name));
                    }
                    if let Some(machine) = machine {
                        read.insert("machine".into(), json!(machine.to_string()));
                    }
                    if let Some(search) = asked.search {
                        read.insert("search".into(), json!(search));
                    }
                    if let Some(cursor) = &cursor {
                        read.insert("cursor".into(), json!(cursor));
                    }
                }
                let page: StoredPage = runtime
                    .block_on(cloud::account::read_answer(credential, "logs/read", &read))
                    .map_err(Error::from)?;
                let oldest = page.lines.last().map(|line| line.timestamp);
                let before = kept.len();
                kept.extend(
                    page.lines
                        .into_iter()
                        .filter(|line| asked.until.is_none_or(|until| line.timestamp < until))
                        .filter(|line| at_levels(asked.levels, line.message.as_bytes())),
                );
                held += kept.len() - before;
                let reached = asked
                    .since
                    .zip(oldest)
                    .is_some_and(|(since, oldest)| oldest < since);
                cursor = page.cursor;
                if reached || held >= asked.want || cursor.is_none() {
                    break;
                }
            }
        }
        if let Some(name) = name
            && kept.is_empty()
        {
            missing.push(name.clone());
        }
        lines.extend(kept);
    }
    Ok(Stored {
        lines: history::window(lines, asked.since, asked.until, asked.want),
        missing,
    })
}

/// What Cloud kept of the Services asked for.
pub(super) struct Stored {
    pub(super) lines: Vec<StoredLine>,
    /// The names it holds no line for.
    pub(super) missing: Vec<ServiceName>,
}

/// `metrics` for Services, by their runtime names, or a Server, by name.
pub(super) enum MetricsAsked {
    Services(Vec<AskedService>),
    Server(String),
}

pub(super) struct AskedService {
    pub(super) service: QualifiedService,
    /// The refusal to give when nothing answers for a Service the Environment does not
    /// have now.
    pub(super) unknown: Option<Error>,
}

/// A Cloud that answers no CLI route has no history to read, so the Servers answer instead.
fn offers_no_cli_access(error: &StoreCallError) -> bool {
    matches!(error, StoreCallError::Cloud(LoginError::Unsupported(_)))
}

/// What Cloud did with a `metrics` read.
pub(super) enum CloudMetrics {
    Shown(ui::Done),
    /// This Cloud keeps no metrics; its refusal, for when nothing else can answer.
    NotEnabled(Error, ui::Answer),
}

/// The newest OOM kills `metrics` lists under its table; --json has every one Cloud sent.
const OOMS_SHOWN: usize = 10;

/// Cloud's metrics answer, or the refusal of a Cloud that keeps none.
fn metrics_answer(
    answer: Result<MetricsAnswer, StoreCallError>,
) -> Result<Result<MetricsAnswer, Error>, Error> {
    match answer {
        Ok(answer) => Ok(Ok(answer)),
        Err(StoreCallError::Refused(refused)) if refused.code == RpcErrorCode::Conflict => {
            Ok(Err(StoreCallError::Refused(refused).into()))
        }
        Err(error) if offers_no_cli_access(&error) => Ok(Err(error.into())),
        Err(error) => Err(error.into()),
    }
}

#[derive(Clone, Copy)]
pub(super) struct MetricsRange {
    pub(super) since: i64,
    pub(super) until: Option<i64>,
    pub(super) by_server: bool,
}

impl MetricsRange {
    fn latest(self) -> &'static str {
        if self.until.is_some() {
            "AT END"
        } else {
            "NOW"
        }
    }
}

fn metrics_query(subject: MetricsSubject, range: MetricsRange) -> CloudQuery {
    CloudQuery::Metrics(MetricsQuery {
        subject,
        since: MetricsSince::At {
            at: Timestamp(range.since),
        },
        deployment: None,
        until: range.until.map(|at| Moment::At { at: Timestamp(at) }),
        by_server: range.by_server,
    })
}

fn by_server_table<'a>(
    read: impl Iterator<Item = (&'a ServiceName, &'a MetricsAnswer)>,
    range: MetricsRange,
) -> Table {
    let mut table = Table::new(
        ["SERVICE", "SERVER", "METRIC", range.latest(), "AVG", "PEAK"],
        "",
    );
    for (service, answer) in read {
        for server in answer.by_server.iter().flatten() {
            for row in &server.metrics {
                let [metric, now, avg, peak] = metric_cells(row);
                table.row([
                    service.to_string(),
                    server.server.to_string(),
                    metric,
                    now,
                    avg,
                    peak,
                ]);
            }
        }
    }
    table
}

/// The METRIC, NOW, AVG and PEAK of each row, `-` for a value Cloud has no reading of.
fn metric_cells(row: &MetricRow) -> [String; 4] {
    let dash = |value: &Option<String>| value.clone().unwrap_or_else(|| "-".to_owned());
    [
        row.metric.clone(),
        dash(&row.now),
        dash(&row.avg),
        dash(&row.peak),
    ]
}

pub(super) fn metrics(
    credential: &Credential,
    asked: MetricsAsked,
    range: MetricsRange,
    out: ui::Answer,
) -> Result<CloudMetrics, Error> {
    let named = match asked {
        MetricsAsked::Services(asked) => {
            return services_metrics(credential, asked, range, out);
        }
        MetricsAsked::Server(named) => named,
    };
    let only =
        MachineName::parse(named.as_str()).map_err(|refused| Error::usage(refused.to_string()))?;
    let servers: ServersAnswer = match refusable(
        credential,
        CloudQuery::Servers {
            only: Some(only.clone()),
        },
    )? {
        Ok(answer) => answer,
        Err(error) if offers_no_cli_access(&error) => {
            return Ok(CloudMetrics::NotEnabled(error.into(), out));
        }
        Err(error) => return Err(error.into()),
    };
    let server = match servers.servers.as_slice() {
        [] => return Err(Error::usage(format!("No Server is named {only}"))),
        [server] => server,
        [_, _, ..] => {
            return Err(Error::usage(format!(
                "More than one Server is named {only}"
            )));
        }
    };
    let subject = MetricsSubject::Server {
        server: server.reference(),
    };
    let answer = match metrics_answer(refusable(credential, metrics_query(subject, range))?)? {
        Ok(answer) => answer,
        Err(refusal) => return Ok(CloudMetrics::NotEnabled(refusal, out)),
    };
    let mut table = Table::new(
        ["METRIC", range.latest(), "AVG", "PEAK"],
        "No Server reported a reading in this range.",
    );
    for row in &answer.metrics {
        table.row(metric_cells(row));
    }
    let mut services = Table::new(["PROJECT/ENV", "SERVICE", "CPU", "MEM"], "");
    for used in answer.services.iter().flatten() {
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "display rounding of a byte count"
        )]
        let [cpu, memory] =
            super::metrics::report::use_cells(used.cpu, used.memory.map(|bytes| bytes as u64));
        let owner = used.owner.as_ref().map_or_else(
            || used.namespace.to_string(),
            |owner| format!("{}/{}", owner.project, owner.environment),
        );
        services.row([owner, used.service.to_string(), cpu, memory]);
    }
    let done = out.reply(&json!({ "metrics": answer }), || {
        ui::stream(&named);
        ui::rows(&table);
        if !services.is_empty() {
            ui::stream("");
            ui::rows(&services);
        }
        ui::note(format_args!(
            "{} OOM kills, {} exits",
            answer.oom_kills, answer.exits
        ));
        for line in oom_lines(&answer.events, false) {
            ui::note(line);
        }
        for note in &answer.notes {
            ui::note(note);
        }
    })?;
    ui::unanswered(&answer.seen.unanswered)
        .map(|()| CloudMetrics::Shown(done))
        .map_err(Into::into)
}

/// One of several Services' history, as `--json` lists them.
#[derive(Serialize)]
struct ServiceHistory<'a> {
    service: &'a ServiceName,
    #[serde(flatten)]
    metrics: &'a MetricsAnswer,
}

/// `metrics` for each of `asked`, read at once. One Service prints as it always has;
/// several print one table with a SERVICE column.
fn services_metrics(
    credential: &Credential,
    asked: Vec<AskedService>,
    range: MetricsRange,
    out: ui::Answer,
) -> Result<CloudMetrics, Error> {
    let queries: Vec<cloud::account::CloudCall> = asked
        .iter()
        .map(|asked| {
            cloud::account::CloudCall::Ask(metrics_query(
                MetricsSubject::Service {
                    namespace: asked.service.namespace.clone(),
                    service: asked.service.name.clone(),
                },
                range,
            ))
        })
        .collect();
    let answers = super::runtime()?.block_on(futures_util::future::join_all(
        queries
            .iter()
            .map(|call| cloud::account::agent_call::<MetricsAnswer>(credential, call)),
    ));
    let mut read = Vec::new();
    for (asked, answer) in asked.into_iter().zip(answers) {
        match metrics_answer(answer)? {
            Ok(answer) => read.push((asked, answer)),
            Err(refusal) => return Ok(CloudMetrics::NotEnabled(refusal, out)),
        }
    }
    let mut refusals = Vec::new();
    for (asked, answer) in &mut read {
        if answer.metrics.is_empty()
            && answer.seen.unanswered.is_empty()
            && let Some(refusal) = asked.unknown.take()
        {
            refusals.push(refusal);
        }
    }
    let mut refusals = refusals.into_iter();
    if refusals.len() == read.len()
        && let Some(refusal) = refusals.next()
    {
        return Err(refusal);
    }
    let unanswered: BTreeSet<&MachineName> = read
        .iter()
        .flat_map(|(_, answer)| &answer.seen.unanswered)
        .collect();
    if let [(asked, answer)] = read.as_slice() {
        let mut table = Table::new(
            ["METRIC", range.latest(), "AVG", "PEAK"],
            "No Server reported a reading in this range.",
        );
        for row in &answer.metrics {
            table.row(metric_cells(row));
        }
        let by_server = by_server_table(std::iter::once((&asked.service.name, answer)), range);
        let done = out.reply(&json!({ "metrics": answer }), || {
            ui::stream(&asked.service.name);
            ui::rows(&table);
            if range.by_server {
                ui::rows(&by_server);
            }
            ui::note(format_args!(
                "{} OOM kills, {} exits",
                answer.oom_kills, answer.exits
            ));
            for line in oom_lines(&answer.events, true) {
                ui::note(line);
            }
            for note in &answer.notes {
                ui::note(note);
            }
        })?;
        return ui::unanswered(unanswered)
            .map(|()| CloudMetrics::Shown(done))
            .map_err(Into::into);
    }
    let mut table = Table::new(["SERVICE", "METRIC", range.latest(), "AVG", "PEAK"], "");
    for (asked, answer) in &read {
        let service = asked.service.name.to_string();
        if answer.metrics.is_empty() {
            table.row([
                service.clone(),
                "-".to_owned(),
                "-".to_owned(),
                "-".to_owned(),
                "-".to_owned(),
            ]);
        }
        for row in &answer.metrics {
            let [metric, now, avg, peak] = metric_cells(row);
            table.row([service.clone(), metric, now, avg, peak]);
        }
    }
    let shown: Vec<ServiceHistory<'_>> = read
        .iter()
        .map(|(asked, answer)| ServiceHistory {
            service: &asked.service.name,
            metrics: answer,
        })
        .collect();
    let by_server = by_server_table(
        read.iter()
            .map(|(asked, answer)| (&asked.service.name, answer)),
        range,
    );
    let done = out.reply(&json!({ "metrics": shown }), || {
        ui::rows(&table);
        if range.by_server {
            ui::rows(&by_server);
        }
        let mut notes = Vec::new();
        for (asked, answer) in &read {
            ui::note(format_args!(
                "{}: {} OOM kills, {} exits",
                asked.service.name, answer.oom_kills, answer.exits
            ));
            for line in oom_lines(&answer.events, false) {
                ui::note(line);
            }
            for note in &answer.notes {
                if !notes.contains(&note) {
                    notes.push(note);
                }
            }
        }
        for note in notes {
            ui::note(note);
        }
    })?;
    ui::unanswered(unanswered)?;
    refusals.next().map_or(Ok(CloudMetrics::Shown(done)), Err)
}

/// The newest [`OOMS_SHOWN`] OOM kills, each with its Server and time, and how many older
/// ones `--json` holds. A Server's lines also name the Service killed.
fn oom_lines(events: &[MetricEvent], of_service: bool) -> Vec<String> {
    let ooms: Vec<&MetricEvent> = events
        .iter()
        .filter(|event| event.kind == MarkerKind::Oom)
        .collect();
    let mut lines: Vec<String> = ooms
        .iter()
        .take(OOMS_SHOWN)
        .map(|event| {
            let at = chrono::DateTime::from_timestamp(event.at.0, 0).map_or_else(
                || event.at.0.to_string(),
                |at| at.format("%Y-%m-%d %H:%M:%S UTC").to_string(),
            );
            if of_service {
                format!("OOM kill on {} at {at}", event.server)
            } else {
                format!("OOM kill of {} on {} at {at}", event.service, event.server)
            }
        })
        .collect();
    if ooms.len() > OOMS_SHOWN {
        lines.push(format!(
            "{} older OOM kills are in --json.",
            ooms.len() - OOMS_SHOWN
        ));
    }
    lines
}

pub(super) fn processes(
    root: &clap::ArgMatches,
    credential: &Credential,
    scoped: Option<Scoped>,
    sort: super::service::ProcessOrder,
    out: ui::Answer,
) -> Result<ui::Done, Error> {
    use super::service::ProcessOrder;
    let scoped = scoped.ok_or_else(|| Error::usage(NO_SCOPE))?;
    let mut answer: ContainersAnswer = ask(
        credential,
        CloudQuery::Containers {
            namespace: scoped.namespace.clone(),
            service: None,
        },
    )?;
    answer.containers.sort_by_cached_key(|container| {
        let service = scoped.service_name(&container.service).to_string();
        let server = container.server.to_string();
        match sort {
            ProcessOrder::Machine => (server, service, String::new()),
            ProcessOrder::Health => (word(&container.health), service, server),
            ProcessOrder::Service => (service, server, String::new()),
        }
    });
    let rows = answer
        .containers
        .iter()
        .map(|container| super::service::ProcessRow {
            service: scoped.service_name(&container.service).to_string(),
            server: container.server.to_string(),
            state: container_state(container),
            restarts: container.restarts.map(i64::from),
            up_since: container
                .started_at
                .and_then(|at| chrono::DateTime::from_timestamp(at.0, 0)),
            container: None,
        })
        .collect();
    let table = super::service::process_rows_table(
        rows,
        "No containers run in this Environment.",
        chrono::Utc::now(),
    );
    let done = out.reply(&json!({ "containers": answer }), || ui::rows(&table))?;
    say_not_running(root, &scoped, &answer, false);
    ui::unanswered(&answer.seen.unanswered)?;
    Ok(done)
}

pub(super) fn say_not_running(
    root: &clap::ArgMatches,
    scoped: &Scoped,
    answer: &ContainersAnswer,
    may_start: bool,
) {
    let then = |words: &[&str]| {
        ployz_core::Hint::Next(
            crate::cli::Rerun::then(root, words)
                .carrying(root, &["project", "env"])
                .line(),
        )
    };
    for runtime in not_running(answer) {
        let service = scoped.service_name(runtime);
        if !scoped.services.values().any(|deployed| deployed == runtime) {
            if may_start {
                ui::warn(format!(
                    "{service} isn't running: its first deploy didn't finish."
                ));
            } else {
                ui::warn(format!(
                    "{service} isn't running: its first deploy didn't finish. Deploying needs someone who can deploy."
                ));
            }
            ui::hint(&then(&["deploy"]));
        } else if may_start {
            ui::warn(format!("{service} isn't running."));
            ui::hint(&then(&["service", "start", service.as_str()]));
        } else {
            ui::warn(format!(
                "{service} isn't running. Starting it needs an owner or admin."
            ));
            ui::hint(&then(&["service", "start", service.as_str()]));
        }
    }
}

fn not_running(answer: &ContainersAnswer) -> Vec<&ServiceName> {
    ployz_agent_tools::service_statuses(answer)
        .into_iter()
        .filter(|(_, status)| matches!(status, ServiceStatus::Crashed | ServiceStatus::NotRunning))
        .map(|(service, _)| service)
        .collect()
}

/// A container's state in the words the Servers' `ps` uses: `running, unhealthy`,
/// `exited with code 137`, or `stopped` for a run its Server stopped on request.
fn container_state(container: &ContainerReport) -> Cell {
    let (state, tone) = match (container.state, container.health, container.exit_code) {
        (ContainerState::Running, Some(Health::Unhealthy), _) => {
            ("running, unhealthy".to_owned(), Tone::Bad)
        }
        (ContainerState::Running, Some(Health::Starting), _) => {
            ("running, starting".to_owned(), Tone::Change)
        }
        (ContainerState::Running, Some(Health::Healthy), _) => {
            ("running, healthy".to_owned(), Tone::Good)
        }
        (ContainerState::Running, None, _) => ("running".to_owned(), Tone::Good),
        (ContainerState::Exited, _, _) if container.stopped => ("stopped".to_owned(), Tone::Change),
        (ContainerState::Exited, _, Some(code)) => {
            (format!("exited with code {code}"), Tone::Change)
        }
        (ContainerState::Dead, _, _) => ("dead".to_owned(), Tone::Bad),
        (state, _, _) => (word(&state), Tone::Change),
    };
    Cell::status(state, tone)
}

/// A unit enum's wire word, such as `running`.
fn word<T: Serialize>(value: &T) -> String {
    match serde_json::to_value(value) {
        Ok(serde_json::Value::String(word)) => word,
        _ => "-".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ps_names_each_service_that_stopped_without_being_asked_and_how_to_start_it() {
        let report = |service: &str, state: &str, exit_code: Option<i64>, stopped: bool| {
            json!({
                "server": "db-1", "service": service, "state": state, "exit_code": exit_code,
                "stopped": stopped, "health": null, "restarts": null, "image": "postgres",
                "deployment": null,
            })
        };
        let answer: ContainersAnswer = serde_json::from_value(json!({
            "containers": [
                report("db", "exited", Some(130), false),
                report("web", "running", None, false),
                report("worker", "exited", Some(137), true),
            ],
            "servers": ["db-1"],
            "seen": {
                "seen_by": null, "observed_at": null, "read_at": 0, "age_seconds": null,
                "from": "server", "unanswered": [],
            },
        }))
        .unwrap();
        let services: Vec<&str> = not_running(&answer)
            .into_iter()
            .map(ServiceName::as_str)
            .collect();
        assert_eq!(services, ["db"]);
    }

    #[test]
    fn metrics_lists_each_oom_kill_with_its_server_and_time() {
        let event = |at: i64, kind: MarkerKind| MetricEvent {
            at: Timestamp(at),
            server: ployz_agent_tools::ServerName::parse("np1").unwrap(),
            namespace: ployz_core::Namespace::parse("shop-production").unwrap(),
            service: ServiceName::parse("mysql").unwrap(),
            deployment: None,
            kind,
        };
        let exit = MarkerKind::Exit {
            exit_code: Some(1),
            oom: false,
            stopped: false,
        };
        let events = [
            event(1_800_000_060, MarkerKind::Oom),
            event(1_800_000_030, exit),
            event(1_800_000_000, MarkerKind::Oom),
        ];
        assert_eq!(
            oom_lines(&events, true),
            [
                "OOM kill on np1 at 2027-01-15 08:01:00 UTC",
                "OOM kill on np1 at 2027-01-15 08:00:00 UTC"
            ]
        );
        assert_eq!(
            oom_lines(&events[..1], false),
            ["OOM kill of mysql on np1 at 2027-01-15 08:01:00 UTC"]
        );
        let many: Vec<MetricEvent> = (0..12)
            .map(|n| event(1_800_000_000 - n, MarkerKind::Oom))
            .collect();
        assert_eq!(
            oom_lines(&many, true).last().map(String::as_str),
            Some("2 older OOM kills are in --json.")
        );
    }

    #[test]
    fn a_tail_is_held_to_one_cloud_read() {
        let cap = |tail| line_cap(tail).get();
        assert_eq!(cap(-1), LineCap::MAX);
        assert_eq!(cap(0), 1);
        assert_eq!(cap(50), 50);
        assert_eq!(cap(5_000), LineCap::MAX);
    }
}
