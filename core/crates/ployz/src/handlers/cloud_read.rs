//! `logs`, `metrics` and `ps` for a credential Cloud refuses Server access: Cloud reads
//! the Servers instead, under the read permission each needs and the credential's
//! Environment ceiling.

use std::collections::BTreeSet;

use ployz_agent_tools::{
    CloudQuery, MetricsQuery, MetricsSince, MetricsSubject, Moment, Timestamp,
    cloud::{MetricEvent, MetricRow, MetricsAnswer, ServersAnswer},
};
use ployz_core::metrics::MarkerKind;
use ployz_core::{MachineName, QualifiedService, RpcErrorCode, ServiceName};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::json;

use super::Error;
use crate::cloud;
use crate::{
    cloud::account::{Credential, StoreCallError},
    cloud::login::LoginError,
    ui::{self, Table},
};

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

/// `metrics` for Services, by their runtime names, or a Server, by name.
pub(super) enum MetricsAsked {
    Services(Vec<AskedService>),
    Server(String),
}

pub(super) struct AskedService {
    pub(super) service: QualifiedService,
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
    Ok(CloudMetrics::Shown(done))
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
