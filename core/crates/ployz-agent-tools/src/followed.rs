//! Where a Deployment or a Volume run stands for an agent following it after the call
//! that started it answered: still going with what it does now, or ended with what it
//! did.

use ployz_store::{BuildStatus, DeploymentStatus, DeploymentView, RowState};
use serde_json::{Value, json};

use super::cloud::Operation;
use super::deployment::show;

#[derive(Clone, Debug, PartialEq)]
pub enum Followed {
    /// Still going; what it does now, in words.
    Working(String),
    /// Ended; what a read of it answers.
    Ended(Value),
    Cancelled,
}

/// A Deployment read by its ID.
#[must_use]
pub fn deployment(view: &DeploymentView) -> Followed {
    let deployment = &view.deployment;
    if deployment.status == DeploymentStatus::Cancelled {
        return Followed::Cancelled;
    }
    if !deployment.in_flight {
        return Followed::Ended(show(view));
    }
    Followed::Working(match deployment.status {
        DeploymentStatus::WaitingForCi => "Waiting for CI".to_owned(),
        DeploymentStatus::Queued => "Queued".to_owned(),
        DeploymentStatus::Cancelling => "Cancelling".to_owned(),
        DeploymentStatus::Running
        | DeploymentStatus::Superseded
        | DeploymentStatus::Applied
        | DeploymentStatus::Failed
        | DeploymentStatus::Unknown
        | DeploymentStatus::Cancelled
        | DeploymentStatus::Unrecognized => match view
            .builds
            .iter()
            .find(|build| build.status == BuildStatus::Building)
        {
            Some(build) if deployment.preparing => format!("Building {}", build.service),
            None if deployment.preparing => "Preparing".to_owned(),
            _ => step(view),
        },
    })
}

/// The phase its first busy row is in, and how many of its Servers finished.
fn step(view: &DeploymentView) -> String {
    let rows = || view.nodes.iter().flat_map(|node| &node.rows);
    let phase = rows().find_map(|row| match &row.state {
        RowState::Running { phase, .. } => serde_json::to_value(phase)
            .ok()
            .and_then(|phase| phase.as_str().map(|phase| phase.replace('_', " "))),
        RowState::Pending
        | RowState::Completed
        | RowState::Failed { .. }
        | RowState::NotAttempted
        | RowState::Unknown
        | RowState::Unrecognized => None,
    });
    let mut servers = std::collections::BTreeMap::new();
    for row in rows() {
        let done = servers.entry(&row.machine_id).or_insert(true);
        *done &= row.state.finished();
    }
    let done = servers.values().filter(|done| **done).count();
    let doing = phase.map_or_else(
        || "Deploying".to_owned(),
        |phase| format!("Deploying: {phase}"),
    );
    format!("{doing} ({done} of {} Servers done)", servers.len())
}

/// A Volume run read by its attempt.
#[must_use]
pub fn volume_run(operation: &Operation) -> Followed {
    let state = json!(operation.state);
    if !operation.state.ended() {
        return Followed::Working(format!(
            "{}: {}",
            operation.run,
            state.as_str().unwrap_or_default()
        ));
    }
    Followed::Ended(json!({
        "run": operation.run,
        "state": state,
        "end": operation.end,
        "reason": operation.reason,
        "requested_at": operation.requested_at,
        "ended_at": operation.ended_at,
        "servers": operation.servers,
        "kept": operation.kept,
        "unanswered": operation.unanswered,
    }))
}
