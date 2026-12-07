//! Tools on a Service's containers: their state, their logs, and restarting,
//! starting or stopping them.

use std::collections::BTreeMap;
use std::time::Duration;

use ployz_core::scrub::SealedValues;
use ployz_core::scrub::excerpt::{LineCap, LogExcerpt, TOTAL_BYTES};
use ployz_core::{LogLevel, MachineLogService, RpcErrorCode, ServiceName};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::ToolId;
use super::act::{Run, latest, operate, operations, resolve, roster, servers};
use super::cloud::{
    ContainerReport, ContainerState, ContainersAnswer, Health, LogsAnswer, OlderLines,
    OperationsAnswer, StoredLogsAnswer,
};
use super::input::tool_input;
use super::machine::{Cx, Effect, Reach, Stop, Tool, place_of, store};
use super::refusal::{Call, Refusal};
use super::service::inspect;
use super::status::{Container, ServiceFacts, ServiceStatus, Watch, service_status};
use super::step::{
    Action, Ask, CloudQuery, Gate, LogsQuery, Moment, RequestKey, ServerLogsQuery, ServerName,
    ServiceVerb, StoredLogsQuery, Subject,
};
use ployz_store::catalog::NODE_NAME;
use ployz_store::did_you_mean;
use ployz_store::{
    BuildLogQuery, DeploymentsQuery, DomainsQuery, EnvironmentName, NamespaceQuery, NamespaceView,
    NumberedDeploymentQuery, ProjectName, ServiceListing, ServiceQuery, ServicesQuery, SourceKind,
};

/// The deployed Service `service` names, by the runtime name its containers carry.
pub(super) fn deployed<'a>(
    namespace: &'a NamespaceView,
    service: &ServiceName,
) -> Result<&'a ServiceName, Stop> {
    namespace.services.get(service).ok_or_else(|| {
        let names = || namespace.services.keys().map(ServiceName::as_str);
        Refusal::not_found("No deployed Service by that name here")
            .with_did_you_mean(did_you_mean(service.as_str(), names()))
            .with_valid(names())
            .with_next(Call::to(
                ToolId::EnvironmentShow,
                place_of(&namespace.environment),
            ))
            .into()
    })
}

/// What the Runtime Watch says of the Servers a containers read asked.
pub(super) fn watch_of(seen: &ContainersAnswer) -> Watch {
    match (
        seen.servers.is_empty(),
        seen.servers.len() == seen.seen.unanswered.len(),
    ) {
        (true, _) => Watch::NoServers,
        (false, true) => Watch::Unreachable,
        (false, false) => Watch::Observed {
            whole: seen.seen.unanswered.is_empty(),
        },
    }
}

/// A listed Service's status and its containers in `seen`, by the runtime name its
/// containers carry, `None` before a Deploy created it.
pub(super) fn status_of<'a>(
    listing: &ServiceListing,
    carried: Option<&ServiceName>,
    seen: &'a ContainersAnswer,
    watch: Watch,
) -> (ServiceStatus, Vec<&'a ContainerReport>) {
    let reports = seen
        .containers
        .iter()
        .filter(|report| carried == Some(&report.service))
        .collect::<Vec<_>>();
    let counted = reports
        .iter()
        .map(|report| container(report))
        .collect::<Vec<_>>();
    let status = service_status(&ServiceFacts {
        new: carried.is_none(),
        empty_source: listing.source == SourceKind::Empty,
        watch,
        containers: (!counted.is_empty()).then_some(counted.as_slice()),
    });
    (status, reports)
}

/// Each Service with containers in `seen`, by the runtime name they carry, and its status.
#[must_use]
pub fn service_statuses(seen: &ContainersAnswer) -> Vec<(&ServiceName, ServiceStatus)> {
    let watch = watch_of(seen);
    let mut names = seen
        .containers
        .iter()
        .map(|report| &report.service)
        .collect::<Vec<_>>();
    names.sort();
    names.dedup();
    names
        .into_iter()
        .map(|name| {
            let counted = seen
                .containers
                .iter()
                .filter(|report| report.service == *name)
                .map(container)
                .collect::<Vec<_>>();
            let status = service_status(&ServiceFacts {
                new: false,
                empty_source: false,
                watch,
                containers: Some(&counted),
            });
            (name, status)
        })
        .collect()
}

/// A container as the canvas counts it.
const fn container(report: &ContainerReport) -> Container {
    match (report.state, report.health, report.exit_code) {
        (ContainerState::Running, None | Some(Health::Healthy), _) => Container::Serving,
        (ContainerState::Running, Some(Health::Starting | Health::Unhealthy), _) => {
            Container::Running
        }
        (ContainerState::Exited, _, _) if report.stopped => Container::Stopped,
        (ContainerState::Exited, _, Some(0))
        | (ContainerState::Created | ContainerState::Paused, _, _) => Container::Idle,
        (ContainerState::Exited | ContainerState::Restarting | ContainerState::Dead, _, _) => {
            Container::Down
        }
    }
}

tool_input! {
    pub(crate) struct ServiceShow {
        /// Service to show, e.g. `web`. Leave out to show how every Service in the Environment is running.
        #[serde(default)]
        #[schemars(with = "Option<String>", pattern(NODE_NAME))]
        service: Option<ServiceName>,
        @place,
    }
}

impl Tool for ServiceShow {
    const NAME: &'static str = "service_show";
    const TITLE: &'static str = "Show a Service";
    const STATUS: ToolId = ToolId::ServiceShow;
    const DESCRIPTION: &'static str = "Show how each Service is running, with the status the dashboard shows: each container by Server with its state, health, exit code, restarts, image and Deployment number. Naming one Service also shows it as saved (source, Private DNS name, Settings, variables, mounts, public domains with any DNS records still to create, what is staged, the Environment's revision) and its latest restart, start or stop. Secret values are never shown.";
    const EFFECT: Effect = Effect::Read;

    fn example() -> Value {
        json!({ "service": "web" })
    }

    fn plan(self, cx: &mut Cx<'_>) -> Result<Value, Stop> {
        let scope = cx.scope(&self);
        let mut asks = vec![
            store(&ServicesQuery {
                environment: scope.clone(),
            })?,
            store(&NamespaceQuery {
                environment: scope.clone(),
            })?,
            store(&DeploymentsQuery {
                environment: scope.clone(),
                limit: Some(20),
                cursor: None,
                service: None,
            })?,
        ];
        if let Some(service) = &self.service {
            asks.push(store(&ServiceQuery {
                environment: scope.clone(),
                service: service.clone(),
            })?);
            asks.push(store(&DomainsQuery {
                environment: scope,
                service: Some(service.clone()),
            })?);
        }
        let mut answers = cx.read(asks)?.into_iter();
        let mut listed = cx.view::<ServicesQuery>(answers.next())?;
        let namespace = cx.view::<NamespaceQuery>(answers.next())?;
        let page = cx.view::<DeploymentsQuery>(answers.next())?;
        let saved = match &self.service {
            None => None,
            Some(service) => {
                let names = listed
                    .services
                    .iter()
                    .map(|listing| listing.service.name.as_str().to_owned())
                    .collect::<Vec<_>>();
                if !names.iter().any(|name| name == service.as_str()) {
                    return Err(Refusal::not_found("No Service by that name here")
                        .with_did_you_mean(did_you_mean(
                            service.as_str(),
                            names.iter().map(String::as_str),
                        ))
                        .with_valid(names.iter().map(String::as_str))
                        .with_next(Call::to(
                            ToolId::EnvironmentShow,
                            place_of(&namespace.environment),
                        ))
                        .into());
                }
                listed
                    .services
                    .retain(|listing| listing.service.name == *service);
                let view = cx.view::<ServiceQuery>(answers.next());
                let domains = cx.view::<DomainsQuery>(answers.next());
                match (view, domains) {
                    (Ok(view), Ok(domains)) => Some(inspect(view, &domains)),
                    (Err(Stop::Refuse(refusal)), _) | (_, Err(Stop::Refuse(refusal)))
                        if refusal.code == RpcErrorCode::NotFound =>
                    {
                        None
                    }
                    (Err(stop), _) | (_, Err(stop)) => return Err(stop),
                }
            }
        };
        if cx.is_local() {
            return saved.ok_or_else(|| {
                Refusal::not_here(Some(Call::to(
                    ToolId::EnvironmentShow,
                    Value::Object(cx.place_args()),
                )))
                .into()
            });
        }
        let runtime = |name: &ServiceName| namespace.services.get(name).cloned();
        let mut asks = vec![Ask::Cloud(CloudQuery::Containers {
            namespace: namespace.namespace.clone(),
            service: self.service.as_ref().and_then(runtime),
        })];
        if let Some(service) = &self.service {
            asks.push(operations(
                Subject::Service {
                    environment: namespace.environment.id.clone(),
                    service: service.clone(),
                },
                1,
            ));
        }
        let mut answers = cx.read(asks)?.into_iter();
        let seen = match (cx.cloud::<ContainersAnswer>(answers.next()), saved) {
            (Ok(seen), saved) => (seen, saved),
            (Err(Stop::Refuse(refusal)), Some(Value::Object(mut saved)))
                if matches!(
                    refusal.code,
                    RpcErrorCode::Conflict | RpcErrorCode::Unavailable
                ) =>
            {
                saved.insert("note".into(), json!(refusal.message));
                return Ok(Value::Object(saved));
            }
            (Err(stop), _) => return Err(stop),
        };
        let (seen, saved) = seen;
        let last = answers
            .next()
            .map(|answer| cx.cloud::<OperationsAnswer>(Some(answer)))
            .transpose()?;
        let watch = watch_of(&seen);
        let numbers = page
            .deployments
            .iter()
            .filter_map(|deployment| Some((&deployment.id, deployment.number?)))
            .collect::<BTreeMap<_, _>>();
        let services = listed
            .services
            .iter()
            .map(|listing| {
                let name = &listing.service.name;
                let (status, reports) = status_of(listing, runtime(name).as_ref(), &seen, watch);
                json!({
                    "service": name,
                    "status": status,
                    "containers": reports
                        .iter()
                        .map(|report| json!({
                            "server": report.server.as_str(),
                            "state": report.state,
                            "health": report.health,
                            "exit_code": report.exit_code,
                            "restarts": report.restarts,
                            "image": report.image,
                            "deployment": report.deployment.as_ref().and_then(|id| numbers.get(id)),
                        }))
                        .collect::<Vec<_>>(),
                    "latest": last
                        .as_ref()
                        .and_then(|page| page.operations.first())
                        .map(latest),
                })
            })
            .collect::<Vec<_>>();
        let Some(Value::Object(mut saved)) = saved else {
            return Ok(
                json!({ "at": namespace.environment.to_string(), "services": services, "seen": seen.seen }),
            );
        };
        if let Some(Value::Object(running)) = services.into_iter().next() {
            saved.extend(running.into_iter().filter(|(key, _)| key != "service"));
        }
        saved.insert("seen".into(), json!(seen.seen));
        Ok(Value::Object(saved))
    }
}

/// A log line's level, as the dashboard's Levels filter names it.
#[derive(Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum Level {
    Error,
    Warn,
    Info,
    Debug,
}

impl From<Level> for LogLevel {
    fn from(level: Level) -> Self {
        match level {
            Level::Error => Self::Error,
            Level::Warn => Self::Warn,
            Level::Info => Self::Info,
            Level::Debug => Self::Debug,
        }
    }
}

#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum Process {
    Ployz,
    Docker,
    Corrosion,
}

impl From<Process> for MachineLogService {
    fn from(process: Process) -> Self {
        match process {
            Process::Ployz => Self::Ployz,
            Process::Docker => Self::Docker,
            Process::Corrosion => Self::Corrosion,
        }
    }
}

tool_input! {
    pub(crate) struct Logs {
        /// Service, e.g. `web`, as deployed now or in `deployment`. Omit for every Service.
        #[serde(default)]
        #[schemars(with = "Option<String>", pattern(NODE_NAME))]
        service: Option<ServiceName>,
        /// Deployment number, e.g. `12`: only its containers.
        #[serde(default)]
        #[schemars(range(min = 1))]
        deployment: Option<u64>,
        /// Server name: only its containers.
        #[serde(default)]
        #[schemars(with = "Option<String>", pattern(NODE_NAME))]
        server: Option<ServerName>,
        /// How many of the newest lines to keep from each Server, or in all with `history` (default 100).
        #[serde(default)]
        #[schemars(with = "u16", range(min = 1, max = 200))]
        lines: LineCap,
        /// Only lines from the last this many minutes.
        #[serde(default)]
        #[schemars(range(min = 1, max = 43200))]
        since_minutes: Option<u32>,
        /// Read what Ployz Cloud stored instead: up to 30 days, removed Services included.
        #[serde(default)]
        history: bool,
        /// With `history`, only lines holding this text, ignoring case.
        #[serde(default)]
        #[schemars(length(min = 1, max = 200))]
        grep: Option<String>,
        /// With `history`, only lines older than this many minutes.
        #[serde(default)]
        #[schemars(range(min = 1, max = 43200))]
        until_minutes: Option<u32>,
        /// With `history`, a `next` call's cursor.
        #[serde(default)]
        cursor: Option<String>,
        /// Only lines at these levels.
        #[serde(default)]
        levels: Vec<Level>,
        /// Show the `deployment`'s build output instead.
        #[serde(default)]
        build: bool,
        /// Read this Server process's own log instead.
        #[serde(default)]
        process: Option<Process>,
        @place,
    }
}

fn runtime_or_removed(namespace: &NamespaceView, service: &ServiceName) -> ServiceName {
    namespace
        .services
        .get(service)
        .cloned()
        .unwrap_or_else(|| service.clone())
}

impl Tool for Logs {
    const NAME: &'static str = "logs";
    const TITLE: &'static str = "Show logs";
    const STATUS: ToolId = ToolId::ServiceShow;
    const DESCRIPTION: &'static str = "Show a Service's recent log lines from each Server, including removed containers, or every Service's; `history`, `build` and `process` read other logs. Up to 16 KB, 500 B a line. Secrets are replaced by their names or [redacted].";
    const EFFECT: Effect = Effect::Read;
    const REACH: Reach = Reach::CloudOnly {
        local_next: Some(ToolId::DeploymentShow),
    };

    fn example() -> Value {
        json!({ "service": "web", "deployment": 12, "lines": 50 })
    }

    fn plan(self, cx: &mut Cx<'_>) -> Result<Value, Stop> {
        if let Some(process) = self.process {
            return self.process_log(cx, process);
        }
        if self.build {
            return self.builds(cx);
        }
        if self.history {
            return self.stored(cx);
        }
        if self.grep.is_some() {
            return Err(Refusal::invalid(
                "grep searches the lines Ployz Cloud stored; set history to true",
                "grep",
            )
            .into());
        }
        if self.until_minutes.is_some() {
            return Err(Refusal::invalid(
                "until_minutes reads the lines Ployz Cloud stored; set history to true",
                "until_minutes",
            )
            .into());
        }
        if self.cursor.is_some() {
            return Err(Refusal::invalid(
                "cursor reads on through the lines Ployz Cloud stored; set history to true",
                "cursor",
            )
            .into());
        }
        self.live(cx)
    }
}

impl Logs {
    fn process_log(self, cx: &mut Cx<'_>, process: Process) -> Result<Value, Stop> {
        let other = [
            ("service", self.service.is_some()),
            ("deployment", self.deployment.is_some()),
            ("history", self.history),
            ("build", self.build),
            ("levels", !self.levels.is_empty()),
            ("grep", self.grep.is_some()),
            ("until_minutes", self.until_minutes.is_some()),
            ("cursor", self.cursor.is_some()),
        ];
        if let Some((field, _)) = other.into_iter().find(|(_, set)| *set) {
            return Err(Refusal::invalid(
                format!("process reads a Server's own log, which has no {field}; leave out one"),
                field,
            )
            .into());
        }
        let server = match &self.server {
            Some(name) => {
                let mut answers = cx.read(vec![servers()])?.into_iter();
                let answer = roster(cx, answers.next())?;
                Some(resolve(&answer, name, "server", false)?.reference())
            }
            None => None,
        };
        let query = ServerLogsQuery {
            process: process.into(),
            server,
            lines: self.lines,
            since: self
                .since_minutes
                .map(|minutes| Duration::from_secs(u64::from(minutes) * 60)),
        };
        let mut answers = cx
            .read(vec![Ask::Cloud(CloudQuery::ServerLogs(query))])?
            .into_iter();
        let logs = cx.cloud::<LogsAnswer>(answers.next())?;
        Ok(json!({
            "untrusted": { "servers": logs.servers },
            "seen": logs.seen,
            "notes": logs.notes,
        }))
    }

    fn levels(&self) -> Vec<LogLevel> {
        self.levels.iter().copied().map(LogLevel::from).collect()
    }

    fn live(self, cx: &mut Cx<'_>) -> Result<Value, Stop> {
        let scope = cx.scope(&self);
        let mut asks = vec![store(&NamespaceQuery {
            environment: scope.clone(),
        })?];
        let numbered = self.deployment.map(|number| NumberedDeploymentQuery {
            environment: scope,
            number: Some(number),
        });
        if let Some(query) = &numbered {
            asks.push(store(query)?);
        }
        if self.server.is_some() {
            asks.push(servers());
        }
        let mut answers = cx.read(asks)?.into_iter();
        let namespace = cx.view::<NamespaceQuery>(answers.next())?;
        let deployment = match numbered {
            Some(_) => Some(cx.view::<NumberedDeploymentQuery>(answers.next())?),
            None => None,
        };
        let only = match &self.server {
            Some(name) => {
                let answer = roster(cx, answers.next())?;
                Some(resolve(&answer, name, "server", false)?.reference())
            }
            None => None,
        };
        // A Deployment's containers carry the name it ran them under.
        let carried = |service: &ServiceName| {
            deployment
                .as_ref()
                .and_then(|view| view.runtime_names.get(service))
                .map_or_else(
                    || deployed(&namespace, service).cloned(),
                    |name| Ok(name.clone()),
                )
        };
        let read: Vec<(ServiceName, ServiceName)> = match &self.service {
            Some(service) => vec![(service.clone(), carried(service)?)],
            None => match &deployment {
                Some(view) => view
                    .runtime_names
                    .iter()
                    .map(|(name, runtime)| (name.clone(), runtime.clone()))
                    .collect(),
                None => namespace
                    .services
                    .iter()
                    .map(|(name, runtime)| (name.clone(), runtime.clone()))
                    .collect(),
            },
        };
        let levels = self.levels();
        let asks = read
            .iter()
            .map(|(_, runtime)| {
                Ask::Cloud(CloudQuery::Logs(LogsQuery {
                    namespace: namespace.namespace.clone(),
                    service: runtime.clone(),
                    deployment: deployment.as_ref().map(|view| view.deployment.id.clone()),
                    server: only.clone(),
                    lines: self.lines,
                    since: self
                        .since_minutes
                        .map(|minutes| Duration::from_secs(u64::from(minutes) * 60)),
                    levels: levels.clone(),
                }))
            })
            .collect::<Vec<_>>();
        let at = namespace.environment.to_string();
        if asks.is_empty() {
            return Ok(json!({ "at": at, "services": [] }));
        }
        let answers = cx.read(asks)?;
        let mut shown = Vec::new();
        for ((name, _), answer) in read.iter().zip(answers) {
            let logs = cx.cloud::<LogsAnswer>(Some(answer))?;
            shown.push((name, logs));
        }
        if self.service.is_some()
            && let Some((_, logs)) = shown.pop()
        {
            return Ok(json!({
                "at": at,
                "untrusted": { "servers": logs.servers },
                "seen": logs.seen,
                "notes": logs.notes,
            }));
        }
        let services = shown
            .into_iter()
            .map(|(name, logs)| {
                json!({
                    "service": name,
                    "untrusted": { "servers": logs.servers },
                    "seen": logs.seen,
                    "notes": logs.notes,
                })
            })
            .collect::<Vec<_>>();
        Ok(json!({ "at": at, "services": services }))
    }

    fn stored(self, cx: &mut Cx<'_>) -> Result<Value, Stop> {
        if self.deployment.is_some() {
            return Err(Refusal::invalid(
                "Ployz Cloud stores lines by Service, not by Deployment; leave out deployment or history",
                "deployment",
            )
            .into());
        }
        let scope = cx.scope(&self);
        let mut asks = vec![store(&NamespaceQuery { environment: scope })?];
        if self.server.is_some() {
            asks.push(servers());
        }
        let mut answers = cx.read(asks)?.into_iter();
        let namespace = cx.view::<NamespaceQuery>(answers.next())?;
        let only = match &self.server {
            Some(name) => {
                let answer = roster(cx, answers.next())?;
                Some(resolve(&answer, name, "server", false)?.reference())
            }
            None => None,
        };
        let service = self
            .service
            .as_ref()
            .map(|service| runtime_or_removed(&namespace, service));
        let query = StoredLogsQuery {
            namespace: namespace.namespace.clone(),
            service,
            server: only,
            search: self.grep.clone(),
            levels: self.levels(),
            since: self
                .since_minutes
                .map(|minutes| Moment::MinutesAgo { minutes }),
            before: self
                .until_minutes
                .map(|minutes| Moment::MinutesAgo { minutes }),
            cursor: self.cursor.clone(),
            lines: self.lines,
        };
        let mut answers = cx
            .read(vec![Ask::Cloud(CloudQuery::StoredLogs(query))])?
            .into_iter();
        let stored = cx.cloud::<StoredLogsAnswer>(answers.next())?;
        let names = namespace
            .services
            .iter()
            .map(|(name, runtime)| (runtime, name))
            .collect::<BTreeMap<_, _>>();
        let mut lines = Vec::new();
        let mut cut = false;
        let mut redacted = 0_u32;
        let mut budget = TOTAL_BYTES;
        let mut shown_to = None;
        let mut dropped = false;
        for line in &stored.lines {
            let excerpt = LogExcerpt::scrub(
                [line.text.clone()],
                &SealedValues::none(),
                LineCap::default(),
            );
            redacted = redacted.saturating_add(excerpt.redacted());
            cut |= excerpt.cut();
            let text = excerpt.lines().join("\n");
            if text.len() > budget {
                cut = true;
                dropped = true;
                break;
            }
            budget -= text.len();
            shown_to = Some(line.cursor.as_str());
            lines.push(json!({
                "at": line.at,
                "server": line.server,
                "service": names.get(&line.service).copied().unwrap_or(&line.service),
                "text": text,
            }));
        }
        let (note, resume) = match (&stored.older, dropped) {
            (_, true) | (OlderLines::Matching, false) => (
                Some("More lines match; next reads on from the oldest shown."),
                if dropped {
                    shown_to
                } else {
                    stored.lines.last().map(|line| line.cursor.as_str())
                },
            ),
            (OlderLines::Unsearched { cursor }, false) => (
                Some(
                    "Older lines weren't searched for these levels yet; next reads on from there.",
                ),
                Some(cursor.as_str()),
            ),
            (OlderLines::None, false) => (None, None),
        };
        let notes = note.into_iter().collect::<Vec<_>>();
        let next = resume.map(|cursor| [self.stored_from(cx, cursor)]);
        Ok(json!({
            "at": namespace.environment.to_string(),
            "untrusted": { "lines": lines, "cut": cut, "redacted": redacted },
            "notes": notes,
            "next": next,
        }))
    }

    fn stored_from(&self, cx: &Cx<'_>, cursor: &str) -> Call {
        let mut input = cx.place_args();
        input.insert("history".into(), true.into());
        input.insert("cursor".into(), cursor.into());
        input.insert("lines".into(), u16::from(self.lines).into());
        input.insert("levels".into(), json!(self.levels));
        if let Some(service) = &self.service {
            input.insert("service".into(), service.as_str().into());
        }
        if let Some(server) = &self.server {
            input.insert("server".into(), server.as_str().into());
        }
        if let Some(grep) = &self.grep {
            input.insert("grep".into(), grep.as_str().into());
        }
        if let Some(minutes) = self.since_minutes {
            input.insert("since_minutes".into(), minutes.into());
        }
        if let Some(minutes) = self.until_minutes {
            input.insert("until_minutes".into(), minutes.into());
        }
        Call::to(ToolId::Logs, Value::Object(input))
    }

    fn builds(self, cx: &mut Cx<'_>) -> Result<Value, Stop> {
        let other = [
            ("server", self.server.is_some()),
            ("since_minutes", self.since_minutes.is_some()),
            ("history", self.history),
            ("grep", self.grep.is_some()),
            ("until_minutes", self.until_minutes.is_some()),
            ("cursor", self.cursor.is_some()),
            ("levels", !self.levels.is_empty()),
        ];
        if let Some((field, _)) = other.into_iter().find(|(_, set)| *set) {
            return Err(Refusal::invalid(
                format!("build shows a Deployment's whole build output, which has no {field}; leave out one"),
                field,
            )
            .into());
        }
        let Some(number) = self.deployment else {
            return Err(Refusal::invalid(
                "build shows one Deployment's build output; name its deployment",
                "deployment",
            )
            .into());
        };
        let scope = cx.scope(&self);
        let view = cx.one(&NumberedDeploymentQuery {
            environment: scope,
            number: Some(number),
        })?;
        let builds = view
            .builds
            .iter()
            .filter(|build| {
                self.service
                    .as_ref()
                    .is_none_or(|name| &build.service == name)
            })
            .collect::<Vec<_>>();
        if let Some(service) = &self.service
            && builds.is_empty()
        {
            return Err(Refusal::not_found(format!(
                "Deployment #{number} built no Service named {service}"
            ))
            .with_valid(view.builds.iter().map(|build| build.service.as_str()))
            .into());
        }
        let at = view.environment.to_string();
        if builds.is_empty() {
            return Ok(json!({ "at": at, "deployment": number, "builds": [] }));
        }
        let asks = builds
            .iter()
            .map(|build| {
                store(&BuildLogQuery {
                    deployment: view.deployment.id.clone(),
                    service: build.service.clone(),
                })
            })
            .collect::<Result<Vec<_>, Stop>>()?;
        let answers = cx.read(asks)?;
        let mut shown = Vec::new();
        for answer in answers {
            let log = cx.view::<BuildLogQuery>(Some(answer))?;
            let excerpt = LogExcerpt::scrub([log.log], &SealedValues::none(), self.lines);
            shown.push(json!({
                "service": log.build.service,
                "commit": log.build.commit,
                "status": log.build.status,
                "message": log.build.message,
                "untrusted": { "log": excerpt },
            }));
        }
        Ok(json!({ "at": at, "deployment": number, "builds": shown }))
    }
}

/// Restart, start or stop `service`'s containers, on one server or all.
#[expect(
    clippy::too_many_arguments,
    reason = "each argument is one field of the agent tool call"
)]
fn service_act(
    cx: &mut Cx<'_>,
    verb: ServiceVerb,
    service: ServiceName,
    server: Option<ServerName>,
    wait_seconds: u32,
    (key, approve): (Option<RequestKey>, Option<String>),
    project: Option<&ProjectName>,
    environment: Option<&EnvironmentName>,
) -> Result<Value, Stop> {
    let scope = cx.scope_in(project, environment);
    let mut asks = vec![store(&NamespaceQuery { environment: scope })?];
    if server.is_some() {
        asks.push(servers());
    }
    let mut answers = cx.read(asks)?.into_iter();
    let namespace = cx.view::<NamespaceQuery>(answers.next())?;
    deployed(&namespace, &service)?;
    let only = match &server {
        Some(name) => {
            let answer = roster(cx, answers.next())?;
            Some(resolve(&answer, name, "server", true)?.reference())
        }
        None => None,
    };
    let mut read = cx.place_args();
    read.insert("service".into(), service.as_str().into());
    let environment = namespace.environment.id.clone();
    let run = Run {
        at: namespace.environment.to_string(),
        subject: Subject::Service {
            environment: environment.clone(),
            service: service.clone(),
        },
        action: Action::Service {
            environment,
            service,
            only,
            verb,
        },
        read: Call::to(ToolId::ServiceShow, Value::Object(read)),
    };
    operate(cx, run, (key, approve), wait_seconds)
}

tool_input! {
    pub(crate) struct ServiceAction {
        /// Service to act on, e.g. `web`. It must be deployed in the Environment.
        #[schemars(with = "String", pattern(NODE_NAME))]
        service: ServiceName,
        /// `start` starts stopped containers and leaves running ones as they are. `stop` stops them; nothing is deleted, and they stay stopped until started again. `restart` restarts them one at a time, so the rest keep serving; if one does not serve again, the rest are left untouched.
        action: ServiceVerb,
        /// Server name, to act only on the containers there. Leave out for every Server.
        #[serde(default)]
        #[schemars(with = "Option<String>", pattern(NODE_NAME))]
        server: Option<ServerName>,
        @wait,
        @key,
        @approve,
        @place,
    }
}

impl Tool for ServiceAction {
    const NAME: &'static str = "service_action";
    const TITLE: &'static str = "Start, stop or restart a Service";
    const STATUS: ToolId = ToolId::ServiceShow;
    const DESCRIPTION: &'static str = "Start, stop or restart a Service's containers. A start runs without approval; a stop or restart may ask a human.";
    const EFFECT: Effect = Effect::Change { idempotent: false };
    const GATE: Gate = Gate::Cloud;
    const REACH: Reach = Reach::CloudOnly {
        local_next: Some(ToolId::EnvironmentShow),
    };

    fn example() -> Value {
        json!({ "service": "web", "action": "restart", "wait_seconds": 60 })
    }

    fn plan(self, cx: &mut Cx<'_>) -> Result<Value, Stop> {
        service_act(
            cx,
            self.action,
            self.service,
            self.server,
            self.wait_seconds,
            (self.request_key, self.approve),
            self.project.as_ref(),
            self.environment.as_ref(),
        )
    }
}

#[cfg(test)]
#[path = "runtime_tests.rs"]
mod tests;
