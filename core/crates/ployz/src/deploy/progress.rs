//! Pending operation rows and a progress sink for one Deploy.

use std::{collections::BTreeMap, sync::Mutex};

use ployz_core::{
    ContainerId, DeployEvent, DeployOperation, DeployOutcome, DeployWarning, ExecutionError,
    MachineId, MachineName, OperationPhase, OperationRow, OperationStatus, ServiceName,
};
use tokio::sync::mpsc::UnboundedSender;

use super::DeploySnapshot;

/// Pending rows for a planned operation list, with names from this snapshot when known.
#[must_use]
pub fn pending_rows(
    operations: &[DeployOperation],
    snapshot: &DeploySnapshot,
) -> Vec<OperationRow> {
    let machines = machine_names(snapshot);
    let containers = container_labels(snapshot);
    operations
        .iter()
        .enumerate()
        .map(|(index, operation)| {
            let machine_name = machines.get(&operation.machine_id()).cloned();
            let (display_name, service_name) = operation.container_id().map_or_else(
                || (None, operation.service_name().cloned()),
                |container_id| {
                    containers
                        .get(&container_id)
                        .cloned()
                        .unwrap_or_else(|| (None, operation.service_name().cloned()))
                },
            );
            OperationRow::pending(
                u32::try_from(index).unwrap_or(u32::MAX),
                operation.clone(),
                machine_name,
                display_name,
                service_name,
            )
        })
        .collect()
}

pub(super) fn machine_names(snapshot: &DeploySnapshot) -> BTreeMap<MachineId, MachineName> {
    snapshot
        .machines
        .iter()
        .map(|machine| (machine.machine.id, machine.machine.name.clone()))
        .collect()
}

fn container_labels(
    snapshot: &DeploySnapshot,
) -> BTreeMap<ContainerId, (Option<String>, Option<ServiceName>)> {
    snapshot
        .containers
        .iter()
        .map(|container| {
            (
                container.container_id,
                (
                    Some(container.display_name.clone()),
                    Some(container.resolved_spec.name.clone()),
                ),
            )
        })
        .collect()
}

pub(super) struct Progress {
    rows: Mutex<Vec<OperationRow>>,
    tx: Option<UnboundedSender<DeployEvent>>,
}

impl Progress {
    pub(super) fn new(rows: Vec<OperationRow>, tx: Option<UnboundedSender<DeployEvent>>) -> Self {
        Self {
            rows: Mutex::new(rows),
            tx,
        }
    }

    fn rows(&self) -> std::sync::MutexGuard<'_, Vec<OperationRow>> {
        self.rows
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn emit(&self) {
        self.emit_switch(None);
    }

    pub(super) fn emit_switch(&self, live_at: Option<i64>) {
        let Some(tx) = &self.tx else {
            return;
        };
        let rows = self.rows();
        let completed = rows
            .iter()
            .filter(|row| matches!(row.status, OperationStatus::Completed))
            .count();
        let _ = tx.send(DeployEvent::Progress {
            completed: u32::try_from(completed).unwrap_or(u32::MAX),
            total: u32::try_from(rows.len()).unwrap_or(u32::MAX),
            rows: rows.clone(),
            live_at,
            sent_ms: Some(ployz_core::deploy_steps::now_ms()),
        });
    }

    pub(super) fn set_running(&self, index: usize, phase: OperationPhase) {
        if let Some(row) = self.rows().get_mut(index) {
            row.status = OperationStatus::Running { phase };
        }
        self.emit();
    }

    pub(super) fn set_display_name(&self, index: usize, display_name: String) {
        if let Some(row) = self.rows().get_mut(index) {
            row.display_name = Some(display_name);
        }
    }

    pub(super) fn set_completed(&self, index: usize) {
        if let Some(row) = self.rows().get_mut(index) {
            row.status = OperationStatus::Completed;
        }
        self.emit();
    }

    pub(super) fn fail(&self, index: usize, error: ExecutionError) {
        if let Some(row) = self.rows().get_mut(index) {
            row.status = OperationStatus::Failed { error };
        }
        self.emit();
    }

    /// Pending rows never ran; a Running row at the end did its work for a
    /// flip that never landed, so neither has an effect.
    pub(super) fn settle_unexecuted(&self) {
        for row in self.rows().iter_mut() {
            if matches!(
                row.status,
                OperationStatus::Pending | OperationStatus::Running { .. }
            ) {
                row.status = OperationStatus::Unexecuted;
            }
        }
        self.emit();
    }

    pub(super) fn warn(&self, warning: DeployWarning) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(DeployEvent::Warning { warning });
        }
    }

    pub(super) fn retired(&self, service: ServiceName) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(DeployEvent::Retired { service });
        }
    }

    pub(super) fn outcome(&self, outcome: DeployOutcome<ExecutionError>, live_at: Option<i64>) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(DeployEvent::Outcome { outcome, live_at });
        }
    }
}
