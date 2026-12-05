//! `proposal_status`: where a Proposal this agent login asked for stands, followed to the
//! Deployment it started and that Deployment's end.

use std::sync::Arc;
use std::time::Duration;

use ployz_agent_tools::followed::{self, Followed};
use ployz_agent_tools::{Call, Held, HeldOn, Refusal, Standing, WAIT_CAP_SECONDS};
use ployz_core::RpcErrorCode;
use ployz_store::{DeploymentId, DeploymentQuery, DeploymentView, Trusted};
use reqwest::Method;
use rmcp::model::{Tool, ToolAnnotations};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tokio::time::Instant;

use super::{Error, object};
use crate::agent_call;
use crate::cloud;
use crate::cloud::account::{Credential, StoreCallError, StoreClient};

pub(super) const PROPOSAL_STATUS: &str = "proposal_status";
const POLL: Duration = Duration::from_secs(2);
const FOLLOW_WAIT_SECONDS: u32 = 120;

#[derive(Deserialize)]
struct Asked {
    proposal: Proposal,
}

/// A Proposal as `GET proposals/{id}` answers the credential that asked for it.
#[derive(Deserialize)]
pub(super) struct Proposal {
    status: String,
    reason: Option<String>,
    pub(super) deployment_id: Option<DeploymentId>,
    pub(super) url: String,
}

impl Proposal {
    pub(super) fn standing(&self) -> Option<Standing> {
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

pub(super) async fn read(credential: &Credential, id: &str) -> Result<Proposal, StoreCallError> {
    let path = format!("proposals/{id}");
    cloud::account::refusable::<Asked>(credential, Method::GET, &path, None)
        .await
        .map(|asked| asked.proposal)
}

pub(super) fn tool() -> Tool {
    let mut input = object(json!({
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "proposal": {
                "type": "string",
                "format": "uuid",
                "description": "The proposal's ID, from `details.proposal_id` of the call that asked for it.",
            },
            "wait_seconds": {
                "type": "integer",
                "minimum": 0,
                "maximum": WAIT_CAP_SECONDS,
                "description": "Seconds to wait for a person to decide and for what they approved to end, e.g. `120`. By default it answers at once.",
            },
        },
        "required": ["proposal"],
    }));
    agent_call::mcp::with_intent(&mut input);
    Tool::new(
        PROPOSAL_STATUS,
        "Show where a proposal you asked for stands: waiting on a human, denied with their reason, or approved with the Deployment it started and how that went. It can wait for it.",
        Arc::new(input),
    )
    .with_title("Show a proposal's status")
    .annotate(
        ToolAnnotations::new()
            .read_only(true)
            .destructive(false)
            .idempotent(true)
            .open_world(false),
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    proposal: String,
    #[serde(default)]
    wait_seconds: u32,
}

pub(super) async fn status(credential: &Credential, input: Value) -> Result<Value, String> {
    let unread = || {
        "proposal_status takes `proposal`, a proposal's ID like \
         6f1c2b9e-4a7d-4c1e-9a55-0b8f1e2d3c4a, and optional `wait_seconds`."
            .to_owned()
    };
    let Input {
        proposal,
        wait_seconds,
    } = serde_json::from_value(input).map_err(|_| unread())?;
    let proposal = uuid::Uuid::parse_str(&proposal).map_err(|_| unread())?;
    followed(credential, &proposal.to_string(), wait_seconds)
        .await
        .map(|shown| shown.value)
}

pub(super) struct Shown {
    pub(super) value: Value,
    /// A person approved or denied it.
    pub(super) decided: bool,
    /// Still moving: waiting on a person, or its Deployment not ended.
    going: bool,
}

/// Read Proposal `id` until it ends or `wait_seconds` pass: the person's answer, then the
/// Deployment it started.
pub(super) async fn followed(
    credential: &Credential,
    id: &str,
    wait_seconds: u32,
) -> Result<Shown, String> {
    let until = Instant::now() + Duration::from_secs(wait_seconds.min(WAIT_CAP_SECONDS).into());
    let unread =
        |error: StoreCallError| format!("Couldn't read proposal {id}: {}", Error::from(error));
    loop {
        let proposal = read(credential, id).await.map_err(unread)?;
        let view = match (proposal.standing(), &proposal.deployment_id) {
            (Some(Standing::Approved), Some(deployment)) => {
                started(credential, deployment).await.map_err(unread)?
            }
            _ => None,
        };
        let shown = shown(id, &proposal, view.as_ref());
        if !shown.going || Instant::now() + POLL > until {
            return Ok(shown);
        }
        tokio::time::sleep(POLL).await;
    }
}

/// Deployment `id`, `None` until the Store admits it.
async fn started(
    credential: &Credential,
    id: &DeploymentId,
) -> Result<Option<DeploymentView>, StoreCallError> {
    let read = StoreClient::Cloud(credential)
        .read(&DeploymentQuery { id: id.clone() }, &Trusted::default())
        .await;
    match read {
        Ok(view) => Ok(Some(view)),
        Err(StoreCallError::Refused(refusal)) if refusal.code == RpcErrorCode::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Where Proposal `id` stands, with the Deployment it started when `view` has it.
pub(super) fn shown(id: &str, proposal: &Proposal, view: Option<&DeploymentView>) -> Shown {
    let url = &proposal.url;
    let again = || vec![follow_call(id)];
    let named = |view: &DeploymentView| {
        view.deployment.number.map_or_else(
            || "the deploy".to_owned(),
            |number| format!("Deployment {number}"),
        )
    };
    let mut value = Map::new();
    value.insert("id".into(), json!(id));
    value.insert("status".into(), json!(proposal.status));
    value.insert("url".into(), json!(url));
    value.insert("reason".into(), json!(proposal.reason));
    value.insert(
        "deployment".into(),
        json!(view.and_then(|view| view.deployment.number)),
    );
    let (message, next, decided, going) = match (proposal.standing(), view) {
        (Some(Standing::Presented), _) => (
            format!("Waiting for approval at {url}. Nothing ran yet."),
            again(),
            false,
            true,
        ),
        (Some(Standing::Denied { reason }), _) => {
            (denied(url, reason.as_deref()), Vec::new(), true, false)
        }
        (Some(Standing::Approved), None) if proposal.deployment_id.is_some() => (
            "Approved. Ployz Cloud is starting the deploy.".to_owned(),
            again(),
            true,
            true,
        ),
        (Some(Standing::Approved), None) => (
            format!("Approved at {url}. Ployz Cloud runs it."),
            Vec::new(),
            true,
            false,
        ),
        (Some(Standing::Approved), Some(view)) => match followed::deployment(view) {
            Followed::Working(doing) => {
                let next = followed::show_call(view).map_or_else(again, |call| vec![call]);
                let message = format!("Approved. {}: {doing}.", named(view));
                value.insert("progress".into(), json!(doing));
                (message, next, true, true)
            }
            Followed::Ended(mut result) => {
                let next = result
                    .as_object_mut()
                    .and_then(|result| result.remove("next"))
                    .and_then(|next| serde_json::from_value::<Vec<Call>>(next).ok())
                    .unwrap_or_default();
                value.insert("result".into(), result);
                (
                    format!("Approved. {} ended.", named(view)),
                    next,
                    true,
                    false,
                )
            }
            Followed::Cancelled => (
                format!("Approved, then someone cancelled {}.", named(view)),
                Vec::new(),
                true,
                false,
            ),
        },
        (None, _) => (format!("See {url}."), Vec::new(), false, false),
    };
    value.insert("message".into(), json!(message));
    value.insert("next".into(), json!(next));
    Shown {
        value: Value::Object(value),
        decided,
        going,
    }
}

fn denied(url: &str, reason: Option<&str>) -> String {
    match reason.map(str::trim) {
        Some(reason) if !reason.is_empty() => {
            let stop = if reason.ends_with('.') { "" } else { "." };
            format!("Denied at {url}: {reason}{stop} Nothing ran.")
        }
        _ => format!("Denied at {url}. Nothing ran."),
    }
}

fn follow_call(id: &str) -> Call {
    Call::new(
        PROPOSAL_STATUS,
        json!({ "proposal": id, "wait_seconds": FOLLOW_WAIT_SECONDS }),
    )
}

/// A held call's answer, naming `proposal_status` to follow its Proposal.
pub(super) fn followed_by(held: Held) -> Refusal {
    let mut refusal = held.fallback;
    if let HeldOn::Proposal { proposal_id, .. } = held.on {
        refusal.next.push(follow_call(&proposal_id));
    }
    refusal
}
