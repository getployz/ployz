//! Tools on what a Service or Server used over a range, and what Docker did to
//! its containers: the table `ployz metrics` prints.

use std::collections::BTreeMap;

use ployz_core::ServiceName;
use ployz_core::metrics::MarkerKind;
use serde_json::{Map, Value, json};

use super::ToolId;
use super::act::{resolve, roster, servers};
use super::cloud::{MetricEvent, MetricsAnswer};
use super::input::tool_input;
use super::machine::{Cx, Effect, Reach, Stop, Tool, store};
use super::refusal::Refusal;
use super::runtime::deployed;
use super::step::{
    Ask, CloudQuery, MetricsQuery, MetricsSince, MetricsSubject, Moment, ServerName, Timestamp,
};
use ployz_store::catalog::NODE_NAME;
use ployz_store::did_you_mean;
use ployz_store::{
    DeploymentId, DeploymentsQuery, NamespaceQuery, NamespacesQuery, NumberedDeploymentQuery,
};

const DEFAULT_MINUTES: u32 = 60;

fn until(since_minutes: Option<u32>, until_minutes: Option<u32>) -> Result<Option<Moment>, Stop> {
    let Some(minutes) = until_minutes else {
        return Ok(None);
    };
    if since_minutes.is_some_and(|since| since <= minutes) {
        return Err(Refusal::invalid(
            "until_minutes must be fewer minutes back than since_minutes, or the range is empty",
            "until_minutes",
        )
        .into());
    }
    Ok(Some(Moment::MinutesAgo { minutes }))
}

fn ask(cx: &mut Cx<'_>, query: MetricsQuery) -> Result<MetricsAnswer, Stop> {
    let mut answers = cx
        .read(vec![Ask::Cloud(CloudQuery::Metrics(query))])?
        .into_iter();
    cx.cloud::<MetricsAnswer>(answers.next())
}

/// `event` as a tool shows it: when, where, and the kind with its exit code.
/// An exit's OOM and stop evidence stays out, as in every other reader: the
/// OOM kill is its own event.
fn event(event: &MetricEvent) -> Map<String, Value> {
    let mut shown = Map::new();
    shown.insert("at".into(), json!(event.at));
    shown.insert("server".into(), json!(event.server.as_str()));
    match event.kind {
        MarkerKind::Oom => {
            shown.insert("kind".into(), json!("oom"));
        }
        MarkerKind::Restart => {
            shown.insert("kind".into(), json!("restart"));
        }
        MarkerKind::Exit { exit_code, .. } => {
            shown.insert("kind".into(), json!("exit"));
            if let Some(code) = exit_code {
                shown.insert("exit_code".into(), json!(code));
            }
        }
        MarkerKind::Health { health } => {
            shown.insert("kind".into(), json!("health"));
            shown.insert("health".into(), json!(health.as_str()));
        }
    }
    shown
}

fn shown(answer: MetricsAnswer, events: Vec<Map<String, Value>>) -> Map<String, Value> {
    let Value::Object(shown) = json!({
        "since": answer.since,
        "until": answer.until,
        "metrics": answer.metrics,
        "oom_kills": answer.oom_kills,
        "exits": answer.exits,
        "events": events,
        "notes": answer.notes,
        "seen": answer.seen,
        "services": answer.services,
        "by_server": answer.by_server,
    }) else {
        unreachable!("json! of an object literal is an object")
    };
    shown
}

tool_input! {
    pub(crate) struct Metrics {
        /// Service name, e.g. `web`. It must be deployed, or deployed by the Deployment named. Give this or `server`.
        #[serde(default)]
        #[schemars(with = "Option<String>", pattern(NODE_NAME))]
        service: Option<ServiceName>,
        /// Server name, e.g. `web-1`. Give this or `service`.
        #[serde(default)]
        #[schemars(with = "Option<String>", pattern(NODE_NAME))]
        server: Option<ServerName>,
        /// With `service`, the Deployment number from the Deployment list, e.g. `12`. Counts only its OOM kills and exits, and starts the range when it started.
        #[serde(default)]
        #[schemars(range(min = 1))]
        deployment: Option<u64>,
        /// How many minutes back the range starts (default 60, or the Deployment's start when one is named).
        #[serde(default)]
        #[schemars(range(min = 1, max = 43200))]
        since_minutes: Option<u32>,
        /// How many minutes back the range ends (default now).
        #[serde(default)]
        #[schemars(range(min = 1, max = 43200))]
        until_minutes: Option<u32>,
        /// With `service`, also each Server's own rows.
        #[serde(default)]
        by_server: bool,
        @place,
    }
}

impl Tool for Metrics {
    const NAME: &'static str = "metrics";
    const STATUS: ToolId = ToolId::ServiceShow;
    const TITLE: &'static str = "Show metrics";
    const DESCRIPTION: &'static str = "Show what a Service or a Server used over a time range: CPU, memory, network and disk, each as `now` (at the range's end), average and peak. Also counts OOM kills and exits, and lists the newest. For a Server, each Service's CPU and memory there at the range's end.";
    const EFFECT: Effect = Effect::Read;
    const REACH: Reach = Reach::CloudOnly {
        local_next: Some(ToolId::DeploymentShow),
    };

    fn example() -> Value {
        json!({ "service": "web", "deployment": 12 })
    }

    fn plan(self, cx: &mut Cx<'_>) -> Result<Value, Stop> {
        match (self.service.clone(), self.server.clone()) {
            (Some(service), None) => self.service(cx, service),
            (None, Some(server)) => {
                if self.deployment.is_some() {
                    return Err(Refusal::invalid(
                        "deployment narrows a Service's metrics; give service instead of server",
                        "deployment",
                    )
                    .into());
                }
                if self.by_server {
                    return Err(Refusal::invalid(
                        "by_server splits a Service's metrics; give service instead of server",
                        "by_server",
                    )
                    .into());
                }
                self.server(cx, server)
            }
            _ => Err(Refusal::invalid("give exactly one of service or server", "service").into()),
        }
    }
}

impl Metrics {
    fn service(self, cx: &mut Cx<'_>, service: ServiceName) -> Result<Value, Stop> {
        let scope = cx.scope(&self);
        let mut asks = vec![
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
        let numbered = self.deployment.map(|number| NumberedDeploymentQuery {
            environment: scope,
            number: Some(number),
        });
        if let Some(query) = &numbered {
            asks.push(store(query)?);
        }
        let mut answers = cx.read(asks)?.into_iter();
        let namespace = cx.view::<NamespaceQuery>(answers.next())?;
        let page = cx.view::<DeploymentsQuery>(answers.next())?;
        let deployment = match numbered {
            Some(_) => Some(cx.view::<NumberedDeploymentQuery>(answers.next())?),
            None => None,
        };
        // A Deployment's containers carry the name it ran them under. Its events say nothing
        // about a Service it did not deploy.
        let carried = match &deployment {
            Some(view) => view.runtime_names.get(&service).cloned().ok_or_else(|| {
                let names = || view.runtime_names.keys().map(ServiceName::as_str);
                Stop::from(
                    Refusal::not_found("That Deployment did not deploy this Service")
                        .with_did_you_mean(did_you_mean(service.as_str(), names()))
                        .with_valid(names()),
                )
            })?,
            None => deployed(&namespace, &service).cloned()?,
        };
        let since = match (self.since_minutes, &deployment) {
            (Some(minutes), _) => MetricsSince::MinutesAgo { minutes },
            (None, Some(view)) => MetricsSince::At {
                at: Timestamp(
                    view.deployment
                        .started_at
                        .unwrap_or(view.deployment.admitted_at),
                ),
            },
            (None, None) => MetricsSince::MinutesAgo {
                minutes: DEFAULT_MINUTES,
            },
        };
        let answer = ask(
            cx,
            MetricsQuery {
                subject: MetricsSubject::Service {
                    namespace: namespace.namespace.clone(),
                    service: carried,
                },
                since,
                deployment: deployment.map(|view| view.deployment.id),
                until: until(self.since_minutes, self.until_minutes)?,
                by_server: self.by_server,
            },
        )?;
        let numbers: BTreeMap<&DeploymentId, u64> = page
            .deployments
            .iter()
            .filter_map(|deployment| Some((&deployment.id, deployment.number?)))
            .collect();
        let events = answer
            .events
            .iter()
            .map(|marker| {
                let mut shown = event(marker);
                shown.insert(
                    "deployment".into(),
                    json!(marker.deployment.as_ref().and_then(|id| numbers.get(id))),
                );
                shown
            })
            .collect();
        let mut shown = shown(answer, events);
        shown.insert("at".into(), json!(namespace.environment.to_string()));
        Ok(Value::Object(shown))
    }
    fn server(self, cx: &mut Cx<'_>, server: ServerName) -> Result<Value, Stop> {
        let mut answers = cx
            .read(vec![store(&NamespacesQuery {})?, servers()])?
            .into_iter();
        let owned = cx.view::<NamespacesQuery>(answers.next())?;
        let listed = roster(cx, answers.next())?;
        let server = resolve(&listed, &server, "server", false)?.reference();
        let answer = ask(
            cx,
            MetricsQuery {
                subject: MetricsSubject::Server { server },
                since: MetricsSince::MinutesAgo {
                    minutes: self.since_minutes.unwrap_or(DEFAULT_MINUTES),
                },
                deployment: None,
                until: until(
                    Some(self.since_minutes.unwrap_or(DEFAULT_MINUTES)),
                    self.until_minutes,
                )?,
                by_server: false,
            },
        )?;
        let owners: BTreeMap<_, _> = owned
            .namespaces
            .iter()
            .map(|owned| (&owned.namespace, owned))
            .collect();
        let events = answer
            .events
            .iter()
            .map(|marker| {
                let mut shown = event(marker);
                shown.insert("service".into(), json!(marker.service.as_str()));
                match owners.get(&marker.namespace) {
                    Some(owned) => {
                        shown.insert("project".into(), json!(owned.project));
                        shown.insert("environment".into(), json!(owned.environment));
                    }
                    None => {
                        shown.insert("leftover".into(), json!(marker.namespace.as_str()));
                    }
                }
                shown
            })
            .collect();
        Ok(Value::Object(shown(answer, events)))
    }
}
