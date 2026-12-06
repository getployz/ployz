//! Tools on a Service's containers: their state, their logs, and restarting,
//! starting or stopping them.

use std::collections::BTreeMap;
use std::time::Duration;

use ployz_core::{RpcErrorCode, ServiceName};
use serde_json::{Value, json};

use super::LineCap;
use super::ToolId;
use super::act::{Run, latest, operate, operations, resolve, roster, servers};
use super::cloud::{
    ContainerReport, ContainerState, ContainersAnswer, Health, LogsAnswer, OperationsAnswer,
};
use super::input::tool_input;
use super::machine::{Cx, Effect, Reach, Stop, Tool, place_of, store};
use super::refusal::{Call, Refusal};
use super::service::inspect;
use super::status::{Container, ServiceFacts, Watch, service_status};
use super::step::{
    Action, Ask, CloudQuery, Gate, LogsQuery, RequestKey, ServerName, ServiceVerb, Subject,
};
use ployz_store::catalog::NODE_NAME;
use ployz_store::did_you_mean;
use ployz_store::{
    DeploymentsQuery, DomainsQuery, EnvironmentName, NamespaceQuery, NamespaceView,
    NumberedDeploymentQuery, ProjectName, ServiceQuery, ServicesQuery, SourceKind,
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
        let watch = match (
            seen.servers.is_empty(),
            seen.servers.len() == seen.seen.unanswered.len(),
        ) {
            (true, _) => Watch::NoServers,
            (false, true) => Watch::Unreachable,
            (false, false) => Watch::Observed {
                whole: seen.seen.unanswered.is_empty(),
            },
        };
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
                let carried = runtime(name);
                let reports = seen
                    .containers
                    .iter()
                    .filter(|report| carried.as_ref() == Some(&report.service))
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

tool_input! {
    pub(crate) struct ServiceLogs {
        /// Service to read, e.g. `web`, as deployed now or in the Deployment given.
        #[schemars(with = "String", pattern(NODE_NAME))]
        service: ServiceName,
        /// Deployment number, e.g. `12`, to read only the containers that Deployment created. Leave out for every container of the Service.
        #[serde(default)]
        #[schemars(range(min = 1))]
        deployment: Option<u64>,
        /// Server name, to read only its containers. Leave out for every Server.
        #[serde(default)]
        #[schemars(with = "Option<String>", pattern(NODE_NAME))]
        server: Option<ServerName>,
        /// How many of the newest lines to keep from each Server (default 100).
        #[serde(default)]
        #[schemars(with = "u16", range(min = 1, max = 200))]
        lines: LineCap,
        /// Only lines from the last this many minutes, e.g. `60`. Leave out for no time limit.
        #[serde(default)]
        #[schemars(range(min = 1, max = 10080))]
        since_minutes: Option<u32>,
        @place,
    }
}

impl Tool for ServiceLogs {
    const NAME: &'static str = "service_logs";
    const TITLE: &'static str = "Show Service logs";
    const STATUS: ToolId = ToolId::ServiceShow;
    const DESCRIPTION: &'static str = "Show a Service's recent log lines from each Server, including containers that were removed. Each Server returns its newest lines, up to 16 KB in total and 500 B a line. Secrets are replaced by their names or [redacted].";
    const EFFECT: Effect = Effect::Read;
    const REACH: Reach = Reach::CloudOnly {
        local_next: Some(ToolId::DeploymentShow),
    };

    fn example() -> Value {
        json!({ "service": "web", "deployment": 12, "lines": 50 })
    }

    fn plan(self, cx: &mut Cx<'_>) -> Result<Value, Stop> {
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
        let carried = deployment
            .as_ref()
            .and_then(|view| view.runtime_names.get(&self.service))
            .map_or_else(
                || deployed(&namespace, &self.service).cloned(),
                |name| Ok(name.clone()),
            )?;
        let query = LogsQuery {
            namespace: namespace.namespace.clone(),
            service: carried,
            deployment: deployment.map(|view| view.deployment.id),
            server: only,
            lines: self.lines,
            since: self
                .since_minutes
                .map(|minutes| Duration::from_secs(u64::from(minutes) * 60)),
        };
        let mut answers = cx
            .read(vec![Ask::Cloud(CloudQuery::Logs(query))])?
            .into_iter();
        let logs = cx.cloud::<LogsAnswer>(answers.next())?;
        Ok(json!({
            "at": namespace.environment.to_string(),
            "untrusted": { "servers": logs.servers },
            "seen": logs.seen,
            "notes": logs.notes,
        }))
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
