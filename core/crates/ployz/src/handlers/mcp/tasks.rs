//! The MCP Tasks extension (SEP-2663).

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};
use ployz_agent_tools::followed::{self, Followed};
use ployz_agent_tools::{HeldOn, Standing, ToolResult, Write};
use ployz_core::RpcErrorCode;
use ployz_store::{Admit, Cancel, Command, DeploymentId, DeploymentQuery, Trusted};
use reqwest::Method;
use rmcp::model::{
    CallToolResult, ClientCapabilities, CreateTaskResult, DetailedTask, ElicitRequest,
    ElicitRequestParams, ElicitResult, ElicitationAction, GetTaskResult, InputRequest,
    InputResponses, JsonObject, Task, TaskPayload, TaskStatus,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData as McpError, RoleServer};
use serde::Deserialize;
use tokio::time::Instant;
use uuid::Uuid;

use super::{APPROVE, Backend, Cloud, Error, approve, rendered};
use crate::cloud;
use crate::cloud::account::StoreCallError;

const POLL_INTERVAL_MS: u64 = 2000;

/// SEP-2663 counts only the request's own declaration, never one made at `initialize`.
fn declared(context: &RequestContext<RoleServer>) -> Option<ClientCapabilities> {
    context.meta.client_capabilities()
}

pub(super) fn takes_tasks(context: &RequestContext<RoleServer>) -> bool {
    declared(context).is_some_and(|capabilities| capabilities.supports_tasks())
}

/// rmcp lets a legacy session's `initialize` stand in for the request's declaration.
pub(super) fn require(context: &RequestContext<RoleServer>) -> Result<(), McpError> {
    if takes_tasks(context) {
        return Ok(());
    }
    Err(McpError::missing_required_client_capability(
        ClientCapabilities::builder().enable_tasks().build(),
    ))
}

pub(super) fn deadline(
    context: &RequestContext<RoleServer>,
    deadline: Duration,
) -> Option<Instant> {
    (!takes_tasks(context)).then(|| Instant::now() + deadline)
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum TaskId {
    Deployment(DeploymentId),
    /// `process` is the `ployz mcp` that registered it.
    Proposal {
        id: Uuid,
        process: Uuid,
    },
}

impl fmt::Display for TaskId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Deployment(id) => write!(f, "deployment:{id}"),
            Self::Proposal { id, process } => write!(f, "proposal:{id}:{process}"),
        }
    }
}

impl TaskId {
    fn parse(task: &str) -> Result<Self, McpError> {
        let parsed = match task.split_once(':') {
            Some(("deployment", id)) => DeploymentId::parse(id).ok().map(Self::Deployment),
            Some(("proposal", rest)) => rest.split_once(':').and_then(|(id, process)| {
                Some(Self::Proposal {
                    id: Uuid::parse_str(id).ok()?,
                    process: Uuid::parse_str(process).ok()?,
                })
            }),
            _ => None,
        };
        parsed.ok_or_else(|| unknown(task))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Answer {
    Accepted,
    Declined,
}

#[derive(Clone)]
struct Held {
    tool: String,
    created: DateTime<Utc>,
    answer: Option<Answer>,
}

/// Held calls' tasks live only in this process: after a restart their IDs are unknown,
/// and the client falls back to the held answer.
pub(super) struct Tasks {
    process: Uuid,
    held: Mutex<BTreeMap<Uuid, Held>>,
}

impl Default for Tasks {
    fn default() -> Self {
        Self {
            process: Uuid::new_v4(),
            held: Mutex::default(),
        }
    }
}

fn opens_pages(capabilities: Option<ClientCapabilities>) -> bool {
    capabilities
        .and_then(|capabilities| capabilities.elicitation)
        .is_some_and(|elicitation| elicitation.url.is_some())
}

#[derive(Deserialize)]
struct Asked {
    proposal: Proposal,
}

#[derive(Deserialize)]
struct Proposal {
    status: String,
    reason: Option<String>,
    deployment_id: Option<DeploymentId>,
    url: String,
}

impl Proposal {
    fn standing(&self) -> Option<Standing> {
        match self.status.as_str() {
            "presented" => Some(Standing::Presented),
            "approved" => Some(Standing::Approved),
            "denied" => Some(Standing::Denied {
                reason: self.reason.clone(),
            }),
            _ => None,
        }
    }
}

struct Times {
    created: DateTime<Utc>,
    updated: DateTime<Utc>,
}

impl Times {
    fn since(created: DateTime<Utc>) -> Self {
        Self {
            created,
            updated: Utc::now(),
        }
    }

    fn of(created: i64, updated: Option<i64>) -> Self {
        let at = |seconds: i64| DateTime::<Utc>::from_timestamp(seconds, 0).unwrap_or_default();
        Self {
            created: at(created),
            updated: at(updated.unwrap_or(created)),
        }
    }
}

impl Tasks {
    pub(super) async fn started_task(
        &self,
        context: &RequestContext<RoleServer>,
        backend: &Backend<'_>,
        tool: &str,
        wrote: Option<&Write>,
        result: &ToolResult,
    ) -> Option<CreateTaskResult> {
        let capabilities = declared(context).filter(ClientCapabilities::supports_tasks)?;
        let deployment = match (result, wrote) {
            (ToolResult::Held(held), _) => {
                let HeldOn::Proposal { proposal_id, url } = &held.on else {
                    return None;
                };
                if !opens_pages(Some(capabilities)) {
                    return None;
                }
                let id = Uuid::parse_str(proposal_id).ok()?;
                let created = self
                    .held_tasks()
                    .entry(id)
                    .or_insert_with(|| Held {
                        tool: tool.to_owned(),
                        created: Utc::now(),
                        answer: None,
                    })
                    .created;
                let task = TaskId::Proposal {
                    id,
                    process: self.process,
                };
                let times = Times {
                    created,
                    updated: created,
                };
                let message = Some(waiting_at(url));
                return Some(CreateTaskResult::new(seed(
                    &task.to_string(),
                    &times,
                    TaskStatus::Working,
                    message,
                )));
            }
            (ToolResult::Ok(_), Some(Write::Store(Command::Admit(Admit::Deploy(deploy))))) => {
                &deploy.id
            }
            (ToolResult::Ok(_), Some(Write::Store(Command::Admit(Admit::Retry(retry))))) => {
                &retry.id
            }
            (ToolResult::Ok(_), Some(Write::Store(Command::Start(start)))) => &start.deployment,
            (ToolResult::Ok(_) | ToolResult::Refused(_), _) => return None,
        };
        let task = TaskId::Deployment(deployment.clone()).to_string();
        let (times, payload, message) =
            deployment_task(backend, deployment, &task).await.ok()??;
        Some(CreateTaskResult::new(seed(
            &task,
            &times,
            payload.status(),
            message,
        )))
    }

    fn held_tasks(&self) -> MutexGuard<'_, BTreeMap<Uuid, Held>> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn held_task(&self, id: Uuid, process: Uuid, task: &str) -> Result<Held, McpError> {
        if process != self.process {
            return Err(unknown(task));
        }
        self.held_tasks()
            .get(&id)
            .cloned()
            .ok_or_else(|| unknown(task))
    }

    pub(super) async fn get(
        &self,
        context: &RequestContext<RoleServer>,
        backend: &Backend<'_>,
        task: &str,
    ) -> Result<GetTaskResult, McpError> {
        let (times, payload, message) = match TaskId::parse(task)? {
            TaskId::Deployment(deployment) => deployment_task(backend, &deployment, task)
                .await?
                .ok_or_else(|| unknown(task))?,
            TaskId::Proposal { id, process } => {
                self.held_task(id, process, task)?;
                let proposal = proposal(cloud_of(backend, task)?, id, task).await?;
                let held = self.held_task(id, process, task)?;
                let asks = opens_pages(declared(context));
                followed_held(backend, task, id, &held, &proposal, asks).await?
            }
        };
        let task = seed(task, &times, payload.status(), message);
        Ok(GetTaskResult::new(DetailedTask::new(task, payload)))
    }

    pub(super) async fn update(
        &self,
        backend: &Backend<'_>,
        task: &str,
        responses: &InputResponses,
    ) -> Result<(), McpError> {
        let TaskId::Proposal { id, process } = TaskId::parse(task)? else {
            return Ok(());
        };
        self.held_task(id, process, task)?;
        let proposal = proposal(cloud_of(backend, task)?, id, task).await?;
        let response = responses
            .get(APPROVE)
            .and_then(|response| serde_json::from_value::<ElicitResult>(response.clone()).ok());
        let (Some(response), Some(Standing::Presented)) = (response, proposal.standing()) else {
            return Ok(());
        };
        let answer = match response.action {
            ElicitationAction::Accept => Answer::Accepted,
            ElicitationAction::Decline | ElicitationAction::Cancel | _ => Answer::Declined,
        };
        if let Some(held) = self.held_tasks().get_mut(&id) {
            held.answer.get_or_insert(answer);
        }
        Ok(())
    }

    pub(super) async fn cancel(&self, backend: &Backend<'_>, task: &str) -> Result<(), McpError> {
        let deployment = match TaskId::parse(task)? {
            TaskId::Deployment(deployment) => deployment,
            TaskId::Proposal { id, process } => {
                self.held_task(id, process, task)?;
                let proposal = proposal(cloud_of(backend, task)?, id, task).await?;
                if self.held_task(id, process, task)?.answer == Some(Answer::Declined) {
                    return Err(McpError::invalid_request("It already ended", None));
                }
                match (proposal.standing(), proposal.deployment_id) {
                    (Some(Standing::Approved), Some(deployment)) => deployment,
                    (Some(Standing::Presented), _) => {
                        return Err(McpError::invalid_request(
                            format!(
                                "Nothing runs until a person approves it. Only they can withdraw it, at {}",
                                proposal.url
                            ),
                            None,
                        ));
                    }
                    _ => {
                        return Err(McpError::invalid_request("It already ended", None));
                    }
                }
            }
        };
        backend
            .client()
            .write(&Cancel { deployment }, &Trusted::default())
            .await
            .map(drop)
            .map_err(|error| match error {
                StoreCallError::Refused(refusal) => McpError::invalid_request(
                    refusal.message,
                    Some(serde_json::json!({ "code": refusal.code, "details": refusal.details })),
                ),
                error @ (StoreCallError::Cloud(_) | StoreCallError::Stopped(_)) => {
                    McpError::internal_error(Error::from(error).to_string(), None)
                }
            })
    }
}

async fn followed_held(
    backend: &Backend<'_>,
    task: &str,
    id: Uuid,
    held: &Held,
    proposal: &Proposal,
    opens_page: bool,
) -> Result<(Times, TaskPayload, Option<String>), McpError> {
    let standing = proposal.standing();
    let answered = |standing: Option<&Standing>| {
        let result = rendered(ToolResult::held_at(
            &id.to_string(),
            &proposal.url,
            standing,
        ));
        (Times::since(held.created), completed(result), None)
    };
    let waiting = || {
        (
            Times::since(held.created),
            TaskPayload::Working,
            Some(waiting_at(&proposal.url)),
        )
    };
    Ok(match (&standing, held.answer, opens_page) {
        (_, Some(Answer::Declined), _) => answered(Some(&Standing::Presented)),
        (Some(Standing::Presented), None, true) => {
            let page = ElicitRequest::new(ElicitRequestParams::UrlElicitationParams {
                meta: None,
                message: approve(&held.tool),
                url: proposal.url.clone(),
                elicitation_id: id.to_string(),
            });
            let input_requests = [(APPROVE.to_owned(), InputRequest::Elicitation(page))].into();
            let (times, _, message) = waiting();
            (
                times,
                TaskPayload::InputRequired { input_requests },
                message,
            )
        }
        (Some(Standing::Presented), _, _) => waiting(),
        (Some(Standing::Approved), _, _) => match &proposal.deployment_id {
            Some(deployment) => match deployment_task(backend, deployment, task).await? {
                Some((times, payload, message)) => (
                    Times {
                        created: held.created,
                        ..times
                    },
                    payload,
                    message,
                ),
                None => (
                    Times::since(held.created),
                    TaskPayload::Working,
                    Some("Approved; waiting for Ployz Cloud to start it".to_owned()),
                ),
            },
            None => answered(standing.as_ref()),
        },
        _ => answered(standing.as_ref()),
    })
}

/// `None` when no Deployment has that ID yet.
async fn deployment_task(
    backend: &Backend<'_>,
    id: &DeploymentId,
    task: &str,
) -> Result<Option<(Times, TaskPayload, Option<String>)>, McpError> {
    let read = backend
        .client()
        .read(&DeploymentQuery { id: id.clone() }, &Trusted::default())
        .await;
    let view = match read {
        Ok(view) => view,
        Err(StoreCallError::Refused(refusal)) if refusal.code == RpcErrorCode::NotFound => {
            return Ok(None);
        }
        Err(error) => return Err(refused(task, error)),
    };
    let deployment = &view.deployment;
    let times = Times::of(
        deployment.admitted_at,
        deployment.ended_at.or(deployment.started_at),
    );
    let (payload, message) = match followed::deployment(&view) {
        Followed::Working(message) => (TaskPayload::Working, Some(message)),
        Followed::Ended(value) => (completed(rendered(ToolResult::Ok(value))), None),
        Followed::Cancelled => (TaskPayload::Cancelled, None),
    };
    Ok(Some((times, payload, message)))
}

async fn proposal(cloud: &Cloud, id: Uuid, task: &str) -> Result<Proposal, McpError> {
    let path = format!("proposals/{id}");
    cloud::account::refusable::<Asked>(&cloud.credential, Method::GET, &path, None)
        .await
        .map(|asked| asked.proposal)
        .map_err(|error| refused(task, error))
}

fn seed(task: &str, times: &Times, status: TaskStatus, message: Option<String>) -> Task {
    let at = |time: &DateTime<Utc>| time.to_rfc3339_opts(SecondsFormat::Secs, true);
    let mut seed = Task::new(task, status, at(&times.created), at(&times.updated))
        .with_poll_interval_ms(POLL_INTERVAL_MS);
    seed.status_message = message;
    seed
}

fn waiting_at(url: &str) -> String {
    format!("Waiting for approval at {url}")
}

fn completed(result: CallToolResult) -> TaskPayload {
    let result = match serde_json::to_value(result) {
        Ok(serde_json::Value::Object(result)) => result,
        _ => JsonObject::new(),
    };
    TaskPayload::Completed { result }
}

fn cloud_of<'a>(backend: &'a Backend<'_>, task: &str) -> Result<&'a Cloud, McpError> {
    match backend {
        Backend::Cloud(cloud) => Ok(cloud),
        Backend::Local(..) => Err(unknown(task)),
    }
}

fn refused(task: &str, error: StoreCallError) -> McpError {
    match error {
        StoreCallError::Refused(refusal)
            if refusal.code == RpcErrorCode::NotFound
                || refusal.code.as_str() == ployz_core::FORBIDDEN_CODE =>
        {
            unknown(task)
        }
        error @ (StoreCallError::Refused(_)
        | StoreCallError::Cloud(_)
        | StoreCallError::Stopped(_)) => McpError::internal_error(
            format!("Couldn't read task {task}: {}", Error::from(error)),
            None,
        ),
    }
}

fn unknown(task: &str) -> McpError {
    McpError::invalid_params(format!("No task {task}"), None)
}
