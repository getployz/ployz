//! The MCP Tasks extension (SEP-2663) for a client that declares it: a call whose write
//! started a Deployment or a Volume run, or that a Proposal holds, answers with a task
//! named for that row, and each task request reads the row again with the caller's own
//! credential. Nothing here approves: a held task asks the person to open the Proposal,
//! as a held call does, and only their passkey on that page decides it.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Mutex;

use chrono::{DateTime, Utc};
use ployz_agent_tools::cloud::{OperationsAnswer, RunState};
use ployz_agent_tools::followed::{self, Followed};
use ployz_agent_tools::{
    Action, AttemptId, CloudQuery, HeldOn, OperationsQuery, Standing, Subject, ToolResult, Write,
};
use ployz_core::RpcErrorCode;
use ployz_store::{Admit, Cancel, Command, DeploymentId, DeploymentQuery, Trusted, VolumeId};
use reqwest::Method;
use rmcp::model::{
    CallToolResult, CreateTaskResult, DetailedTask, ElicitRequest, ElicitRequestParams,
    ElicitResult, ElicitationAction, GetTaskResult, InputRequest, InputResponses, JsonObject, Task,
    TaskPayload, TaskStatus,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData as McpError, RoleServer};
use serde::Deserialize;

use super::{APPROVE, Backend, Cloud, Error, approve, rendered};
use crate::cloud;
use crate::cloud::account::{CloudCall, StoreCallError};

const POLL_INTERVAL_MS: u64 = 2000;

/// Whether this request declared the extension, so it may get a task back.
pub(super) fn declared(context: &RequestContext<RoleServer>) -> bool {
    context
        .client_capabilities()
        .is_some_and(|capabilities| capabilities.supports_tasks())
}

/// The row a task follows, named in its `taskId` with its kind so any `ployz mcp` reads
/// it again with no state of its own.
#[derive(Clone, Debug, PartialEq, Eq)]
enum TaskId {
    Deployment(DeploymentId),
    /// A held call's Proposal, and the tool held, which the approval prompt names.
    Proposal {
        id: uuid::Uuid,
        tool: String,
    },
    /// Cloud reads a run by the Volume it ran on.
    VolumeRun {
        volume: VolumeId,
        attempt: AttemptId,
    },
}

impl fmt::Display for TaskId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Deployment(id) => write!(f, "deployment:{id}"),
            Self::Proposal { id, tool } => write!(f, "proposal:{id}:{tool}"),
            Self::VolumeRun { volume, attempt } => write!(f, "volume-run:{volume}:{attempt}"),
        }
    }
}

impl TaskId {
    fn parse(task: &str) -> Result<Self, McpError> {
        let parsed = match task.split(':').collect::<Vec<_>>()[..] {
            ["deployment", id] => DeploymentId::parse(id).ok().map(Self::Deployment),
            ["proposal", id, tool] => uuid::Uuid::parse_str(id).ok().map(|id| Self::Proposal {
                id,
                tool: tool.to_owned(),
            }),
            ["volume-run", volume, attempt] => VolumeId::parse(volume)
                .ok()
                .zip(serde_json::from_value(attempt.into()).ok())
                .map(|(volume, attempt)| Self::VolumeRun { volume, attempt }),
            _ => None,
        };
        parsed.ok_or_else(|| unknown(task))
    }
}

/// The task a call's answer starts, `None` when it keeps today's answer: nothing landed,
/// or what landed already ended.
pub(super) fn begun(
    context: &RequestContext<RoleServer>,
    tool: &str,
    wrote: Option<&Write>,
    result: &ToolResult,
) -> Option<CreateTaskResult> {
    if !declared(context) {
        return None;
    }
    let (task, message) = match (result, wrote) {
        (ToolResult::Held(held), _) => {
            let HeldOn::Proposal { proposal_id, .. } = &held.on else {
                return None;
            };
            let id = uuid::Uuid::parse_str(proposal_id).ok()?;
            let task = TaskId::Proposal {
                id,
                tool: tool.to_owned(),
            };
            (task, "Waiting for approval")
        }
        (ToolResult::Ok(value), Some(write)) => {
            let task = match write {
                Write::Store(Command::Admit(Admit::Deploy(deploy))) => {
                    TaskId::Deployment(deploy.id.clone())
                }
                Write::Store(Command::Admit(Admit::Retry(retry))) => {
                    TaskId::Deployment(retry.id.clone())
                }
                Write::Store(Command::Start(start)) => TaskId::Deployment(start.deployment.clone()),
                Write::Act(act) => {
                    let Action::Volume { volume, .. } = &act.action else {
                        return None;
                    };
                    let state = serde_json::from_value::<RunState>(value.get("state")?.clone());
                    if state.ok()?.ended() {
                        return None;
                    }
                    TaskId::VolumeRun {
                        volume: volume.clone(),
                        attempt: act.attempt,
                    }
                }
                Write::Store(_) | Write::Command(_) => return None,
            };
            (task, "Started")
        }
        (ToolResult::Ok(_) | ToolResult::Refused(_), _) => return None,
    };
    let now = Utc::now().to_rfc3339();
    Some(CreateTaskResult::new(
        Task::new(task.to_string(), TaskStatus::Working, now.clone(), now)
            .with_status_message(message)
            .with_poll_interval_ms(POLL_INTERVAL_MS),
    ))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Answer {
    Accepted,
    Declined,
}

/// What each held task's client answered to its one prompt, so it is never asked twice.
/// Kept only while this `ployz mcp` runs: after a restart the prompt is offered again
/// under the same key, which a client already answered and skips.
#[derive(Default)]
pub(super) struct Tasks {
    answered: Mutex<BTreeMap<uuid::Uuid, Answer>>,
}

/// A Proposal as `GET proposals/<id>` answers its asker.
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

/// When a row started and last changed, in the task's ISO 8601.
struct Times {
    created: String,
    updated: String,
}

impl Times {
    fn now() -> Self {
        let now = Utc::now().to_rfc3339();
        Self {
            created: now.clone(),
            updated: now,
        }
    }

    fn of(created: i64, updated: Option<i64>) -> Self {
        let at = |seconds: i64| {
            DateTime::<Utc>::from_timestamp(seconds, 0)
                .unwrap_or_default()
                .to_rfc3339()
        };
        Self {
            created: at(created),
            updated: at(updated.unwrap_or(created)),
        }
    }
}

impl Tasks {
    pub(super) async fn get(
        &self,
        backend: &Backend<'_>,
        task: &str,
    ) -> Result<GetTaskResult, McpError> {
        let id = TaskId::parse(task)?;
        let (times, payload, message) = match &id {
            TaskId::Deployment(deployment) => deployment_task(backend, deployment, task)
                .await?
                .ok_or_else(|| unknown(task))?,
            TaskId::VolumeRun { volume, attempt } => {
                let (times, followed) =
                    volume_run(cloud_of(backend, task)?, volume, *attempt, task).await?;
                let (payload, message) = payload(followed);
                (times, payload, message)
            }
            TaskId::Proposal { id, tool } => {
                let cloud = cloud_of(backend, task)?;
                let proposal = proposal(cloud, *id, task).await?;
                self.held(backend, task, *id, tool, &proposal).await?
            }
        };
        let mut seed = Task::new(task, TaskStatus::Working, times.created, times.updated)
            .with_poll_interval_ms(POLL_INTERVAL_MS);
        seed.status_message = message;
        Ok(GetTaskResult::new(DetailedTask::new(seed, payload)))
    }

    async fn held(
        &self,
        backend: &Backend<'_>,
        task: &str,
        id: uuid::Uuid,
        tool: &str,
        proposal: &Proposal,
    ) -> Result<(Times, TaskPayload, Option<String>), McpError> {
        let standing = proposal.standing();
        let answered = self.answered(id);
        let held = |standing: Option<&Standing>| {
            let result = rendered(ToolResult::held_at(
                &id.to_string(),
                &proposal.url,
                standing,
            ));
            (Times::now(), completed(result), None)
        };
        Ok(match (&standing, answered) {
            (Some(Standing::Presented), None) => {
                let page = ElicitRequest::new(ElicitRequestParams::UrlElicitationParams {
                    meta: None,
                    message: approve(tool),
                    url: proposal.url.clone(),
                    elicitation_id: id.to_string(),
                });
                let input_requests = [(APPROVE.to_owned(), InputRequest::Elicitation(page))].into();
                (
                    Times::now(),
                    TaskPayload::InputRequired { input_requests },
                    Some(format!("Waiting for approval at {}", proposal.url)),
                )
            }
            (Some(Standing::Presented), Some(Answer::Accepted)) => (
                Times::now(),
                TaskPayload::Working,
                Some(format!("Waiting for approval at {}", proposal.url)),
            ),
            (Some(Standing::Approved), _) => match &proposal.deployment_id {
                Some(deployment) => match deployment_task(backend, deployment, task).await? {
                    Some(followed) => followed,
                    None => (
                        Times::now(),
                        TaskPayload::Working,
                        Some("Approved; waiting for Ployz Cloud to start it".to_owned()),
                    ),
                },
                None => held(standing.as_ref()),
            },
            _ => held(standing.as_ref()),
        })
    }

    fn answered(&self, id: uuid::Uuid) -> Option<Answer> {
        self.held_answers().get(&id).copied()
    }

    fn held_answers(&self) -> std::sync::MutexGuard<'_, BTreeMap<uuid::Uuid, Answer>> {
        self.answered
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Note the client's answer to a held task's prompt. Accepting opens the page;
    /// it approves nothing and writes nothing.
    pub(super) async fn update(
        &self,
        backend: &Backend<'_>,
        task: &str,
        responses: &InputResponses,
    ) -> Result<(), McpError> {
        let id = TaskId::parse(task)?;
        let TaskId::Proposal { id, .. } = id else {
            return Ok(());
        };
        let proposal = proposal(cloud_of(backend, task)?, id, task).await?;
        let Some(response) = responses.get(APPROVE) else {
            return Ok(());
        };
        let Ok(answer) = serde_json::from_value::<ElicitResult>(response.clone()) else {
            return Ok(());
        };
        if proposal.standing() == Some(Standing::Presented) {
            let answer = match answer.action {
                ElicitationAction::Accept => Answer::Accepted,
                ElicitationAction::Decline | ElicitationAction::Cancel | _ => Answer::Declined,
            };
            self.held_answers().entry(id).or_insert(answer);
        }
        Ok(())
    }

    /// Cancel what the task follows, as `deployment_cancel` would with this caller's
    /// credential.
    pub(super) async fn cancel(&self, backend: &Backend<'_>, task: &str) -> Result<(), McpError> {
        let deployment = match TaskId::parse(task)? {
            TaskId::Deployment(deployment) => deployment,
            TaskId::Proposal { id, .. } => {
                let proposal = proposal(cloud_of(backend, task)?, id, task).await?;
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
            TaskId::VolumeRun { .. } => {
                return Err(McpError::invalid_request(
                    "A Volume run can't be cancelled; it ends on its own",
                    None,
                ));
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

/// Where Deployment `id` stands, `None` when no Deployment has that ID yet.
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
    let (payload, message) = payload(followed::deployment(&view));
    Ok(Some((times, payload, message)))
}

async fn volume_run(
    cloud: &Cloud,
    volume: &VolumeId,
    attempt: AttemptId,
    task: &str,
) -> Result<(Times, Followed), McpError> {
    let ask = CloudCall::Ask(CloudQuery::Operations(OperationsQuery {
        subject: Subject::Volume {
            volume: volume.clone(),
        },
        attempt: Some(attempt),
        limit: 1,
    }));
    let page: OperationsAnswer = cloud::account::agent_call(&cloud.credential, &ask)
        .await
        .map_err(|error| refused(task, error))?;
    let operation = page
        .operations
        .into_iter()
        .find(|operation| operation.attempt == attempt)
        .ok_or_else(|| unknown(task))?;
    let times = Times::of(
        operation.requested_at.0,
        operation.ended_at.map(|ended| ended.0),
    );
    Ok((times, followed::volume_run(&operation)))
}

async fn proposal(cloud: &Cloud, id: uuid::Uuid, task: &str) -> Result<Proposal, McpError> {
    let path = format!("proposals/{id}");
    cloud::account::refusable::<Asked>(&cloud.credential, Method::GET, &path, None)
        .await
        .map(|asked| asked.proposal)
        .map_err(|error| refused(task, error))
}

fn payload(followed: Followed) -> (TaskPayload, Option<String>) {
    match followed {
        Followed::Working(message) => (TaskPayload::Working, Some(message)),
        Followed::Ended(value) => (completed(rendered(ToolResult::Ok(value))), None),
        Followed::Cancelled => (TaskPayload::Cancelled, None),
    }
}

fn completed(result: CallToolResult) -> TaskPayload {
    let result = match serde_json::to_value(result) {
        Ok(serde_json::Value::Object(result)) => result,
        _ => JsonObject::new(),
    };
    TaskPayload::Completed { result }
}

/// Proposals and Volume runs live only in Ployz Cloud.
fn cloud_of<'a>(backend: &'a Backend<'_>, task: &str) -> Result<&'a Cloud, McpError> {
    match backend {
        Backend::Cloud(cloud) => Ok(cloud),
        Backend::Local(..) => Err(unknown(task)),
    }
}

/// A row the caller can't read is no task of theirs.
fn refused(task: &str, error: StoreCallError) -> McpError {
    match error {
        StoreCallError::Refused(refusal)
            if refusal.code == RpcErrorCode::NotFound || refusal.code.as_str() == "forbidden" =>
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
