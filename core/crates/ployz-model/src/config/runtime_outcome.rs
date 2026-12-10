//! Current SDK outcome admission and per-Service completion evidence.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use ts_rs::TS;

use super::ConfigError;
use crate::{
    DeployOperation, DeployOutcome, DeployPreview, ExecutionError, FailedOperation, ServiceName,
    ServiceOutcome, ServiceResult,
};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RuntimeOutcomeEvidence {
    version: u8,
    outcome: DeployOutcome<ExecutionError>,
}

/// Sanitized failure kinds; provider details remain inside encrypted evidence.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeFailureKind {
    /// A Machine request failed.
    Machine,
    /// A replacement or new container failed health monitoring.
    Health,
    /// A dependency did not become healthy.
    DependencyHealth,
    /// A lifecycle hook failed.
    Hook,
    /// Execution was cancelled.
    Cancelled,
    /// A newer Deploy already serves the Service.
    NewerServing,
    /// An earlier Deploy stopped partway, and this one put its copies back instead.
    StoppedPartway,
    /// A Restore brought the old version back while this Deploy ran.
    TakenBack,
    /// Another runner took over the environment.
    Interrupted,
    /// Sent by a newer Ployz than this one.
    #[serde(other)]
    Unrecognized,
}

/// Public counts contain no operation inputs or provider error messages.
#[derive(Clone, Debug, Deserialize, Serialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RuntimeOutcomeSummary {
    /// Every operation completed.
    Success {
        /// Number of completed operations.
        completed: usize,
    },
    /// Execution or preflight stopped before the whole plan completed.
    Failed {
        completed: usize,
        /// Number of operations never attempted, excluding the failed operation.
        unexecuted: usize,
        /// The failed operation's sanitized failure kind.
        reason: RuntimeFailureKind,
    },
}

/// Each planned Service by what this outcome did to it.
#[derive(Clone, Debug, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeOutcomeProjection {
    /// Sanitized whole-attempt counts and disposition.
    pub summary: RuntimeOutcomeSummary,
    /// Services whose every planned operation completed, or that switched to their
    /// new copies before a later failure left their old ones unremoved. Ordered by
    /// name.
    pub confirmed_services: Vec<ServiceName>,
    /// Services work started on but didn't finish: one of their operations
    /// completed or failed, and they did not switch. Ordered by name.
    pub failed_services: Vec<ServiceName>,
    /// Services with planned operations an earlier failure stopped before any ran.
    /// Ordered by name.
    pub unattempted_services: Vec<ServiceName>,
    /// Where each Service group ended, as the runner reported it.
    pub services: Vec<ServiceOutcome>,
}

fn invalid() -> ConfigError {
    ConfigError::at("runtimeOutcome", "Invalid current SDK deployment evidence")
}

// Serde owns the wire types. Reject keys it would otherwise silently discard,
// including nested operation fields, while allowing its documented defaults.
fn preserves_input(input: &Value, decoded: &Value) -> bool {
    match (input, decoded) {
        (Value::Object(input), Value::Object(decoded)) => input.iter().all(|(key, value)| {
            decoded
                .get(key)
                .is_some_and(|decoded| preserves_input(value, decoded))
        }),
        (Value::Array(input), Value::Array(decoded)) => {
            input.len() == decoded.len()
                && input
                    .iter()
                    .zip(decoded)
                    .all(|(input, decoded)| preserves_input(input, decoded))
        }
        _ => input == decoded,
    }
}

fn decode<T: DeserializeOwned + Serialize>(value: Value) -> Result<T, ConfigError> {
    let decoded: T = serde_json::from_value(value.clone()).map_err(|_| invalid())?;
    if !preserves_input(
        &value,
        &serde_json::to_value(&decoded).map_err(|_| invalid())?,
    ) {
        return Err(invalid());
    }
    Ok(decoded)
}

fn redact_operation(operation: &mut DeployOperation) {
    let spec = match operation {
        DeployOperation::RunContainer { spec, .. } | DeployOperation::RunHook { spec, .. } => spec,
        DeployOperation::ReplaceContainer(replacement) => &mut replacement.spec,
        DeployOperation::UpdateContainer(update) => &mut update.spec,
        DeployOperation::PrepareVolumes { .. }
        | DeployOperation::WaitHealthy { .. }
        | DeployOperation::StopContainer { .. }
        | DeployOperation::RemoveContainer { .. }
        | DeployOperation::StopHook { .. }
        | DeployOperation::RemoveVolume { .. } => return,
    };
    spec.container.environment.clear();
    if let Some(hook) = &mut spec.pre_deploy {
        hook.environment.clear();
    }
    spec.mount_graph.redact_config_content();
}

/// Validate the current SDK preview and remove resolved environment/config values.
///
/// # Errors
/// Rejects malformed SDK values and unknown fields without echoing their contents.
pub fn parse_runtime_preview(value: Value) -> Result<DeployPreview, ConfigError> {
    Ok(redacted_runtime_preview(decode(value)?))
}

/// Preview without resolved environment values or Config content, whatever
/// Store version recorded it.
#[must_use]
pub fn redacted_runtime_preview(mut preview: DeployPreview) -> DeployPreview {
    for row in &mut preview.operations {
        redact_operation(&mut row.operation);
    }
    preview
}

/// Validate one version-1 SDK outcome against its exact preview, as
/// [`parse_runtime_preview`] returned it, then identify Services whose every
/// planned operation completed, or that switched and only their old copies'
/// removals did not run. A partial replica update, failed replacement, or skipped
/// hook cannot advance a whole Service.
///
/// # Errors
/// Rejects unsupported versions, malformed evidence, missing Service identities,
/// outcomes whose operations do not match the preview, and per-Service
/// outcomes naming a Service outside the plan or one Service twice.
pub fn project_runtime_outcome(
    preview: &DeployPreview,
    value: Value,
) -> Result<RuntimeOutcomeProjection, ConfigError> {
    let evidence: RuntimeOutcomeEvidence = decode(value)?;
    if evidence.version != 1 {
        return Err(invalid());
    }
    let ended = evidence.outcome.services().to_vec();
    let (summary, completed, failed, pending) = match evidence.outcome {
        DeployOutcome::Success { completed, .. } => (
            RuntimeOutcomeSummary::Success {
                completed: completed.len(),
            },
            completed,
            None,
            Vec::new(),
        ),
        DeployOutcome::Failed {
            completed,
            failed,
            unexecuted,
            ..
        } => {
            let (operation, error) = match failed {
                FailedOperation::Operation { operation, error } => (operation, error),
                FailedOperation::Replacement {
                    operation, error, ..
                } => (DeployOperation::ReplaceContainer(operation), error),
            };
            let reason = match error {
                ExecutionError::Machine { .. } => RuntimeFailureKind::Machine,
                ExecutionError::Health { .. } => RuntimeFailureKind::Health,
                ExecutionError::DependencyHealth { .. } => RuntimeFailureKind::DependencyHealth,
                ExecutionError::Hook { .. } => RuntimeFailureKind::Hook,
                ExecutionError::NewerServing { .. } => RuntimeFailureKind::NewerServing,
                ExecutionError::StoppedPartway { .. } => RuntimeFailureKind::StoppedPartway,
                ExecutionError::TakenBack { .. } => RuntimeFailureKind::TakenBack,
                ExecutionError::Cancelled => RuntimeFailureKind::Cancelled,
                ExecutionError::Move { .. } => RuntimeFailureKind::Machine,
                ExecutionError::Unrecognized => RuntimeFailureKind::Unrecognized,
            };
            let summary = RuntimeOutcomeSummary::Failed {
                completed: completed.len(),
                unexecuted: unexecuted.len(),
                reason,
            };
            (summary, completed, Some(operation), unexecuted)
        }
        DeployOutcome::Interrupted {
            completed,
            unexecuted,
            ..
        } => (
            RuntimeOutcomeSummary::Failed {
                completed: completed.len(),
                unexecuted: unexecuted.len(),
                reason: RuntimeFailureKind::Interrupted,
            },
            completed,
            None,
            unexecuted,
        ),
    };
    if completed.len() + usize::from(failed.is_some()) + pending.len() != preview.operations.len() {
        return Err(invalid());
    }
    let preview = redacted_runtime_preview(preview.clone());
    let mut matched = vec![false; preview.operations.len()];
    let mut services: BTreeMap<ServiceName, Progress> = BTreeMap::new();
    // Per Service: whether a start completed, and whether one did not.
    let mut starts: BTreeMap<ServiceName, (bool, bool)> = BTreeMap::new();
    let mut failed_service = None;
    for (mut operation, progress) in completed
        .into_iter()
        .map(|operation| (operation, Progress::Completed))
        .chain(
            failed
                .into_iter()
                .map(|operation| (operation, Progress::Failed)),
        )
        .chain(
            pending
                .into_iter()
                .map(|operation| (operation, Progress::Unattempted)),
        )
    {
        redact_operation(&mut operation);
        // ponytail: quadratic matching for bounded plans; index operation identities if large plans make this measurable.
        let (index, row) = preview
            .operations
            .iter()
            .enumerate()
            .find(|(index, row)| {
                !matched.get(*index).copied().unwrap_or(true) && row.operation == operation
            })
            .ok_or_else(invalid)?;
        *matched.get_mut(index).ok_or_else(invalid)? = true;
        if row.machine_id != operation.machine_id() {
            return Err(invalid());
        }
        if let (Some(declared), Some(carried)) = (&row.service_name, operation.service_name())
            && declared != carried
        {
            return Err(invalid());
        }
        match row.service_name() {
            Some(service) => {
                let entry = services.entry(service.clone()).or_insert(progress);
                *entry = entry.merge(progress);
                if operation.serves_new_spec() {
                    let (completed, left) = starts.entry(service.clone()).or_default();
                    *completed |= progress == Progress::Completed;
                    *left |= progress != Progress::Completed;
                }
                if progress == Progress::Failed {
                    failed_service = Some(service.clone());
                }
            }
            None if matches!(
                operation,
                DeployOperation::PrepareVolumes { .. } | DeployOperation::RemoveVolume { .. }
            ) => {}
            None => return Err(invalid()),
        }
    }
    let mut seen = BTreeSet::new();
    if !ended
        .iter()
        .all(|ended| services.contains_key(&ended.service) && seen.insert(&ended.service))
    {
        return Err(invalid());
    }
    // A start completes only once its switch lands, and an in-place update once it
    // changed the serving copy. A Service whose every start completed, that the
    // runner says serves its new copies, and that a later failure only stopped
    // before removing its old ones, was deployed (#3696).
    for ServiceOutcome { service, result } in &ended {
        if matches!(
            result,
            ServiceResult::New | ServiceResult::Updated | ServiceResult::Unconfirmed
        ) && starts.get(service) == Some(&(true, false))
            && failed_service.as_ref() != Some(service)
            && let Some(progress) = services.get_mut(service)
        {
            *progress = Progress::Completed;
        }
    }
    let named = |wanted: Progress| {
        services
            .iter()
            .filter(|(_, progress)| **progress == wanted)
            .map(|(service, _)| service.clone())
            .collect()
    };
    Ok(RuntimeOutcomeProjection {
        summary,
        confirmed_services: named(Progress::Completed),
        failed_services: named(Progress::Failed),
        unattempted_services: named(Progress::Unattempted),
        services: ended,
    })
}

/// How far a Service's planned operations got.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Progress {
    Completed,
    /// Some ran, not all completed.
    Failed,
    Unattempted,
}

impl Progress {
    /// The Service's progress with one more operation's.
    const fn merge(self, other: Self) -> Self {
        match (self, other) {
            (Self::Completed, Self::Completed) => Self::Completed,
            (Self::Unattempted, Self::Unattempted) => Self::Unattempted,
            _ => Self::Failed,
        }
    }
}
