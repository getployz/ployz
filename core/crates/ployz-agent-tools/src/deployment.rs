//! Tools on Deployments: list them, follow one to its end, retry, start or
//! cancel one.

use std::collections::BTreeMap;

use ployz_core::{MachineId, ServiceName};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::ToolId;
use super::cloud::EventsAnswer;
use super::input::tool_input;
use super::machine::{Cx, Effect, Stop, Tool, store};
use super::refusal::{Call, Refusal};
use super::runtime::deployed;
use super::step::{Ask, CloudQuery, EventsQuery, RequestKey};
use ployz_store::catalog::NODE_NAME;
use ployz_store::{
    Admit, Cancel, CiVerdict, CommitSha, DeployedNode, DeploymentId, DeploymentQuery,
    DeploymentStatus, DeploymentSummary, DeploymentView, DeploymentsQuery, DeploymentsView,
    EnvironmentRef, EnvironmentSummary, HistoryQuery, NamespaceQuery, NodeOutcome,
    NumberedDeploymentQuery, Outcome, Retry, RowState, Start, VolumeName,
};

/// The Deployment `number` names, or the latest numbered one when it names none,
/// with the query that reads it again by its number.
fn find(
    cx: &mut Cx<'_>,
    environment: EnvironmentRef,
    number: Option<u64>,
) -> Result<(NumberedDeploymentQuery, DeploymentView), Stop> {
    let view = cx.one(&NumberedDeploymentQuery {
        environment: environment.clone(),
        number,
    })?;
    let query = NumberedDeploymentQuery {
        environment,
        number: number.or(view.deployment.number),
    };
    Ok((query, view))
}

/// Why the Deployment ended as it did, when its runner said.
fn reason(outcome: Option<&Outcome>) -> Option<&str> {
    match outcome? {
        Outcome::Executed { reason, .. } => reason.as_deref(),
        Outcome::NotExecuted { reason, .. } => Some(reason),
        Outcome::NeverRan | Outcome::Forgotten | Outcome::Unrecognized => None,
    }
}

/// One node's outcome, with the first Server its work failed on.
fn node(node: &NodeOutcome) -> Value {
    let failed = node.rows.iter().find_map(|row| match &row.state {
        RowState::Failed {
            reason,
            step,
            log,
            stopped_by: ployz_store::StoppedBy::Nothing,
            ..
        } => Some((row.server.as_str(), reason, step, log)),
        RowState::Pending
        | RowState::Running { .. }
        | RowState::Completed
        | RowState::Failed { .. }
        | RowState::NotAttempted
        | RowState::Unknown
        | RowState::Unrecognized => None,
    });
    let mut shown = json!({ "name": node.node.name(), "outcome": node.label() });
    if let (Some((server, reason, step, log)), Value::Object(object)) = (failed, &mut shown) {
        object.insert("server".into(), server.into());
        object.insert("reason".into(), reason.as_str().into());
        object.insert("step".into(), json!(step));
        object.insert("untrusted".into(), json!({ "excerpt": log }));
    }
    shown
}

/// How far a running Deployment got: the phase its first busy row is in, and
/// how many of its Servers finished every row.
fn progress(view: &DeploymentView) -> Value {
    let rows = || view.nodes.iter().flat_map(|node| &node.rows);
    let phase = rows().find_map(|row| match &row.state {
        RowState::Running { phase, .. } => Some(*phase),
        RowState::Unrecognized => Some(ployz_store::RowPhase::Unrecognized),
        RowState::Pending
        | RowState::Completed
        | RowState::Failed { .. }
        | RowState::NotAttempted
        | RowState::Unknown => None,
    });
    let mut servers = BTreeMap::<&MachineId, bool>::new();
    for row in rows() {
        let done = servers.entry(&row.machine_id).or_insert(true);
        *done &= row.state.finished();
    }
    json!({
        "phase": phase,
        "servers_done": servers.values().filter(|done| **done).count(),
        "servers_total": servers.len(),
    })
}

fn diagnose(view: &DeploymentView, cx: &Cx<'_>) -> Option<[Call; 2]> {
    let service = view.nodes.iter().find_map(|node| match &node.node {
        DeployedNode::Service { name, .. }
            if node.rows.iter().any(|row| {
                matches!(
                    row.state,
                    RowState::Failed {
                        stopped_by: ployz_store::StoppedBy::Nothing,
                        ..
                    }
                )
            }) =>
        {
            Some(name)
        }
        DeployedNode::Service { .. }
        | DeployedNode::Volume { .. }
        | DeployedNode::Config { .. }
        | DeployedNode::Unrecognized => None,
    })?;
    let mut input = cx.place_args();
    input.insert("service".into(), json!(service));
    input.insert("deployment".into(), view.deployment.number.into());
    let input = Value::Object(input);
    Some([
        Call::to(ToolId::Logs, input.clone()),
        Call::to(ToolId::ServiceMetrics, input),
    ])
}

fn summary(deployment: &DeploymentSummary) -> Value {
    let mut summary = json!({
        "deployment": deployment.number,
        "commit": deployment.push.as_ref().map(|push| push.head.as_str()),
        "status": deployment.status,
        "in_flight": deployment.in_flight,
        "reason": reason(deployment.outcome.as_ref()),
        "untrusted": { "message": deployment.message },
        "saved_revision": deployment.saved.0,
        "started_at": deployment.started_at,
        "ended_at": deployment.ended_at,
    });
    if let Value::Object(object) = &mut summary {
        if deployment.preparing {
            object.insert("preparing".into(), true.into());
        }
        say_waiting(object, deployment);
    }
    summary
}

/// Add to `shown` the Services `deployment` left waiting: their names, and what
/// each waits on under `untrusted`, since the reason names what a Server reported.
/// `all_waiting` marks one that deployed or removed no Service.
pub(super) fn say_waiting(shown: &mut Map<String, Value>, deployment: &DeploymentSummary) {
    let Some(Outcome::Executed { waiting, .. }) = &deployment.outcome else {
        return;
    };
    if waiting.is_empty() {
        return;
    }
    let names: Vec<_> = waiting.iter().map(|waiting| &waiting.service).collect();
    shown.insert("waiting".into(), json!(names));
    if deployment.all_waiting {
        shown.insert("all_waiting".into(), true.into());
    }
    let untrusted = shown.entry("untrusted").or_insert_with(|| json!({}));
    if let Value::Object(untrusted) = untrusted {
        untrusted.insert("waiting".into(), json!(waiting));
    }
}

pub(crate) fn show(view: &DeploymentView) -> Value {
    let mut shown = summary(&view.deployment);
    if let Value::Object(object) = &mut shown {
        object.insert("at".into(), json!(view.environment.to_string()));
        object.insert(
            "nodes".into(),
            json!(view.nodes.iter().map(node).collect::<Vec<_>>()),
        );
        let (stored, reported): (Vec<_>, Vec<_>) = view
            .deployment
            .warnings
            .iter()
            .partition(|warning| warning.is_named());
        if !stored.is_empty() {
            object.insert("warnings".into(), json!(stored));
        }
        if let (false, Some(Value::Object(untrusted))) =
            (reported.is_empty(), object.get_mut("untrusted"))
        {
            untrusted.insert("warnings".into(), json!(reported));
        }
    }
    shown
}

/// How long a call that follows a Deployment waits for its outcome.
pub(crate) const FOLLOW_WAIT_SECONDS: u32 = 120;

/// The `deployment_show` call that follows a Deployment in `place`: the one `number`
/// names, or the latest when none.
pub(crate) fn follow_call(mut place: Map<String, Value>, number: Option<u64>) -> Call {
    if let Some(number) = number {
        place.insert("deployment".into(), number.into());
    }
    place.insert("wait_seconds".into(), FOLLOW_WAIT_SECONDS.into());
    Call::to(ToolId::DeploymentShow, Value::Object(place))
}

tool_input! {
    pub(crate) struct DeploymentList {
        /// How many to return (default 20).
        #[serde(default)]
        #[schemars(range(min = 1, max = 100))]
        limit: Option<u8>,
        /// The previous page's `next_cursor`.
        #[serde(default)]
        cursor: Option<String>,
        /// List Saved revisions instead, with each change's path.
        #[serde(default)]
        versions: bool,
        /// Only Deployments shipping this Service. With `activity`, its crashes and healthchecks with all Deployments.
        #[serde(default)]
        #[schemars(with = "Option<String>", pattern(NODE_NAME))]
        service: Option<ServiceName>,
        /// List Activity instead (Deployments, crashes, health): this `environment`'s, or the `organization`'s with Server joins and leaves.
        #[serde(default)]
        activity: Option<Activity>,
        @place(here),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum Activity {
    Environment,
    Organization,
}

impl Tool for DeploymentList {
    const NAME: &'static str = "deployment_list";
    const TITLE: &'static str = "List Deployments";
    const DESCRIPTION: &'static str = "List an Environment's Deployments, newest first: number, commit, status, in_flight, why it ended, what waits, message, Saved revision and times.";
    const EFFECT: Effect = Effect::Read;

    fn example() -> Value {
        json!({ "environment": "staging", "limit": 10 })
    }

    fn plan(self, cx: &mut Cx<'_>) -> Result<Value, Stop> {
        if self.versions
            && let Some(field) = [
                ("activity", self.activity.is_some()),
                ("service", self.service.is_some()),
            ]
            .into_iter()
            .find_map(|(field, set)| set.then_some(field))
        {
            return Err(Refusal::invalid(
                format!("versions lists Saved revisions, which have no {field}; leave out one"),
                field,
            )
            .into());
        }
        if let Some(activity) = self.activity {
            return self.activity(cx, activity);
        }
        let scope = cx.scope(&self);
        if self.versions {
            if self.cursor.is_some() {
                return Err(
                    Refusal::invalid("Versions page by limit; omit cursor", "cursor").into(),
                );
            }
            return versions(cx, scope, self.limit.map(usize::from));
        }
        let page = cx.one(&DeploymentsQuery {
            environment: scope,
            limit: self.limit.map(usize::from),
            cursor: self.cursor.clone(),
            service: self.service.clone(),
        })?;
        let mut listed = json!({
            "at": page.environment.to_string(),
            "deployments": page.deployments.iter().map(summary).collect::<Vec<_>>(),
            "next_cursor": page.next_cursor,
        });
        if let (Some(cursor), Value::Object(object)) = (&page.next_cursor, &mut listed) {
            object.insert("next".into(), json!([self.next(cx, cursor)]));
        }
        Ok(listed)
    }
}

fn versions(
    cx: &mut Cx<'_>,
    environment: EnvironmentRef,
    limit: Option<usize>,
) -> Result<Value, Stop> {
    let view = cx.one(&HistoryQuery {
        environment,
        limit: limit.and_then(|limit| u32::try_from(limit).ok()),
    })?;
    let revisions = view
        .revisions
        .iter()
        .map(|revision| {
            json!({
                "revision": revision.revision.0,
                "live": view.live == Some(revision.revision),
                "failed": view.failed == Some(revision.revision),
                "saved_by": revision.saved_by.as_ref().map(ployz_store::Principal::as_str),
                "saved_at": revision.saved_at,
                "message": revision.message,
                "changes": super::history::changes(revision),
            })
        })
        .collect::<Vec<_>>();
    Ok(json!({
        "at": view.environment.to_string(),
        "revisions": revisions,
        "more": view.more,
    }))
}

impl DeploymentList {
    fn next(&self, cx: &Cx<'_>, cursor: &str) -> Call {
        let mut input = cx.place_args();
        input.insert("cursor".into(), cursor.into());
        if let Some(limit) = self.limit {
            input.insert("limit".into(), limit.into());
        }
        if let Some(service) = &self.service {
            input.insert("service".into(), service.as_str().into());
        }
        if let Some(activity) = self.activity {
            input.insert("activity".into(), json!(activity));
        }
        Call::to(ToolId::DeploymentList, Value::Object(input))
    }

    fn activity(self, cx: &mut Cx<'_>, activity: Activity) -> Result<Value, Stop> {
        if activity == Activity::Organization && self.service.is_some() {
            return Err(Refusal::invalid(
                "A Service is in one Environment; set activity to environment or leave out service",
                "activity",
            )
            .into());
        }
        let (at, namespace, service) = if activity == Activity::Organization {
            (None, None, None)
        } else {
            let scope = cx.scope(&self);
            let namespace = cx.one(&NamespaceQuery { environment: scope })?;
            let service = match &self.service {
                Some(service) => Some(deployed(&namespace, service)?.clone()),
                None => None,
            };
            (
                Some(namespace.environment.to_string()),
                Some(namespace.namespace),
                service,
            )
        };
        let query = EventsQuery {
            namespace,
            service,
            since: None,
            before: self.cursor.clone(),
            limit: self.limit.unwrap_or(ACTIVITY_LIMIT),
        };
        let mut answers = cx
            .read(vec![Ask::Cloud(CloudQuery::Events(query))])?
            .into_iter();
        let answer = cx.cloud::<EventsAnswer>(answers.next())?;
        let next = answer.next.as_deref().map(|cursor| [self.next(cx, cursor)]);
        Ok(json!({ "at": at, "activity": answer.events, "next_cursor": answer.next, "next": next }))
    }
}

const ACTIVITY_LIMIT: u8 = 20;

tool_input! {
    pub(crate) struct DeploymentShow {
        /// Deployment number, e.g. `12`. Leave out for the latest numbered one.
        #[serde(default)]
        #[schemars(range(min = 1))]
        deployment: Option<u64>,
        /// A pushed commit's full SHA.
        #[serde(default)]
        commit: Option<String>,
        @wait["Seconds to wait, e.g. `120`. By default it answers at once."],
        @place(named),
    }
}

impl Tool for DeploymentShow {
    const NAME: &'static str = "deployment_show";
    const TITLE: &'static str = "Show a Deployment";
    const DESCRIPTION: &'static str = "Show one Deployment: the latest, a number's, or a pushed `commit`'s. Its status, each node's outcome and warnings like variables left out; `waiting` names Services left waiting and why, `all_waiting` that nothing deployed. A failure names its Server, step, reason and a scrubbed log excerpt. It can wait for one in flight to end, or for a push to start one.";
    const EFFECT: Effect = Effect::Read;

    fn example() -> Value {
        json!({ "deployment": 12, "wait_seconds": 120 })
    }

    fn plan(self, cx: &mut Cx<'_>) -> Result<Value, Stop> {
        let scope = cx.scope(&self);
        if let Some(commit) = self.commit {
            if self.deployment.is_some() {
                return Err(
                    Refusal::invalid("Give deployment or commit, not both", "commit").into(),
                );
            }
            let commit = CommitSha::parse(commit)
                .map_err(|_| Refusal::invalid("Expected the commit's full SHA", "commit"))?;
            return show_by_commit(cx, scope, &commit, self.wait_seconds);
        }
        let (query, view) = find(cx, scope, self.deployment)?;
        let view = cx.follow(
            self.wait_seconds,
            view,
            |view| view.deployment.in_flight.then(|| store(&query)).transpose(),
            |cx, _, answer| cx.view::<NumberedDeploymentQuery>(answer),
        )?;
        let mut shown = show(&view);
        let Value::Object(object) = &mut shown else {
            return Ok(shown);
        };
        if view.deployment.in_flight {
            object.insert("progress".into(), progress(&view));
            object.insert(
                "next".into(),
                json!(
                    view.deployment
                        .number
                        .map(|number| follow_call(cx.place_args(), Some(number)))
                        .into_iter()
                        .collect::<Vec<_>>()
                ),
            );
        } else if let Some(calls) = diagnose(&view, cx) {
            object.insert("next".into(), json!(calls));
        }
        Ok(shown)
    }
}

fn may_still_deploy(deployment: &DeploymentSummary) -> bool {
    deployment.in_flight
        || (deployment.status == DeploymentStatus::WaitingForCi
            && deployment.ci != Some(CiVerdict::Failed))
}

fn started_by(
    cx: &mut Cx<'_>,
    page: &DeploymentsView,
    commit: &CommitSha,
) -> Result<Option<DeploymentView>, Stop> {
    page.deployments
        .iter()
        .find(|deployment| {
            deployment
                .push
                .as_ref()
                .is_some_and(|push| push.head == *commit)
        })
        .map(|deployment| {
            cx.one(&DeploymentQuery {
                id: deployment.id.clone(),
            })
        })
        .transpose()
}

fn show_by_commit(
    cx: &mut Cx<'_>,
    environment: EnvironmentRef,
    commit: &CommitSha,
    wait_seconds: u32,
) -> Result<Value, Stop> {
    let listed = DeploymentsQuery {
        environment,
        limit: None,
        cursor: None,
        service: None,
    };
    let page = cx.one(&listed)?;
    let found = started_by(cx, &page, commit)?;
    let found = cx.follow(
        wait_seconds,
        found,
        |found| match found {
            None => store(&listed).map(Some),
            Some(view) if may_still_deploy(&view.deployment) => store(&DeploymentQuery {
                id: view.deployment.id.clone(),
            })
            .map(Some),
            Some(_) => Ok(None),
        },
        |cx, found, answer| match found {
            None => {
                let page = cx.view::<DeploymentsQuery>(answer)?;
                started_by(cx, &page, commit)
            }
            Some(_) => cx.view::<DeploymentQuery>(answer).map(Some),
        },
    )?;
    let mut again = cx.place_args();
    again.insert("commit".into(), commit.as_str().into());
    again.insert("wait_seconds".into(), FOLLOW_WAIT_SECONDS.into());
    let again = Call::to(ToolId::DeploymentShow, Value::Object(again));
    let Some(view) = found else {
        return Ok(json!({
            "at": page.environment.to_string(),
            "commit": commit,
            "deployment": null,
            "started": false,
            "note": "No Deployment started for this commit yet. A push deploys nothing when no rule deploys its branch or Auto-deploy is off, when it changed no watched path, or when the deploy needs a person's approval.",
            "next": [again],
        }));
    };
    let mut shown = show(&view);
    if let Value::Object(object) = &mut shown {
        if let Some(ci) = view.deployment.ci {
            object.insert("ci".into(), json!(ci));
        }
        if view.deployment.in_flight {
            object.insert("progress".into(), progress(&view));
        }
        if may_still_deploy(&view.deployment) {
            object.insert("next".into(), json!([again]));
        } else if let Some(calls) = diagnose(&view, cx) {
            object.insert("next".into(), json!(calls));
        }
    }
    Ok(shown)
}

tool_input! {
    pub(crate) struct DeploymentCancel {
        /// Deployment number, e.g. `12`. Leave out for the latest numbered one.
        #[serde(default)]
        #[schemars(range(min = 1))]
        deployment: Option<u64>,
        @place(named),
    }
}

impl Tool for DeploymentCancel {
    const NAME: &'static str = "deployment_cancel";
    const TITLE: &'static str = "Cancel a Deployment";
    const DESCRIPTION: &'static str = "Cancel a queued or running Deployment, the latest unless you give a number. A queued one never runs. A running one stops, but what it already changed on Servers stays. Fails if it already ended.";
    // Sent again, one still stopping comes back unchanged and one that ended is refused.
    const EFFECT: Effect = Effect::Change { idempotent: true };
    // On Cloud, a committed cancel also cancels the GitHub Actions runs the
    // Deployment's builds were dispatched to, through GitHub's API.
    const OPEN_WORLD: bool = true;

    fn example() -> Value {
        json!({ "deployment": 12 })
    }

    fn plan(self, cx: &mut Cx<'_>) -> Result<Value, Stop> {
        let scope = cx.scope(&self);
        let (_, view) = find(cx, scope, self.deployment)?;
        if !view.deployment.in_flight {
            return Err(Refusal::conflict("That Deployment already ended").into());
        }
        let cancelled = cx.write(&Cancel {
            deployment: view.deployment.id.clone(),
        })?;
        Ok(json!({
            "at": view.environment.to_string(),
            "deployment": cancelled.number,
            "status": cancelled.status,
        }))
    }
}

pub(crate) fn redeploy(
    cx: &mut Cx<'_>,
    scope: EnvironmentRef,
    number: u64,
    request_key: Option<RequestKey>,
    version: Option<String>,
    accept_volume_loss: Vec<VolumeName>,
) -> Result<Value, Stop> {
    let id: DeploymentId = cx.mint(request_key)?;
    let source = cx.one(&NumberedDeploymentQuery {
        environment: scope,
        number: Some(number),
    })?;
    let retry = Admit::Retry(Retry {
        id,
        deployment: source.deployment.id.clone(),
        rolls_back: None,
        version,
        accept_volume_loss,
        versions: Vec::new(),
        copies: Vec::new(),
    });
    let summary = cx.write(&retry)?;
    let rolls_back = runs_before(&source.rolls_back, summary.number);
    Ok(retried(
        cx,
        &source.environment,
        &summary,
        source.deployment.number,
        &rolls_back,
    ))
}

fn runs_before(newer: &[u64], redeploy: Option<u64>) -> Vec<u64> {
    newer
        .iter()
        .copied()
        .filter(|run| redeploy.is_some_and(|redeploy| *run < redeploy))
        .collect()
}

fn retried(
    cx: &Cx<'_>,
    environment: &EnvironmentSummary,
    retried: &DeploymentSummary,
    retries: Option<u64>,
    rolls_back: &[u64],
) -> Value {
    json!({
        "at": environment.to_string(),
        "deployment": retried.number,
        "retries": retries,
        "rolls_back": rolls_back,
        "status": retried.status,
        "saved_revision": retried.saved.0,
        "next": retried.number.map(|number| follow_call(cx.place_args(), Some(number))),
    })
}

tool_input! {
    pub(crate) struct DeploymentStart {
        /// Deployment number, e.g. `12`. Leave out for the latest numbered one.
        #[serde(default)]
        #[schemars(range(min = 1))]
        deployment: Option<u64>,
        @place(here),
    }
}

impl Tool for DeploymentStart {
    const NAME: &'static str = "deployment_start";
    const TITLE: &'static str = "Start a queued Deployment";
    const DESCRIPTION: &'static str = "Hand a queued Deployment to a runner now, the latest unless you give a number. Nothing stored changes. Fails if it is already running or has ended.";
    // Start stores nothing: sent again it hands over the same queued Deployment,
    // or is refused once that runs.
    const EFFECT: Effect = Effect::Remove { idempotent: true };
    // The Deployment it queues builds on GitHub Actions and pulls images from
    // public registries.
    const OPEN_WORLD: bool = true;

    fn example() -> Value {
        json!({ "deployment": 12 })
    }

    fn plan(self, cx: &mut Cx<'_>) -> Result<Value, Stop> {
        let scope = cx.scope(&self);
        let (_, queued) = find(cx, scope, self.deployment)?;
        let started = cx.write(&Start {
            deployment: queued.deployment.id.clone(),
        })?;
        Ok(json!({
            "at": queued.environment.to_string(),
            "deployment": started.number,
            "status": started.status,
            "next": started.number.map(|number| follow_call(cx.place_args(), Some(number))),
        }))
    }
}
