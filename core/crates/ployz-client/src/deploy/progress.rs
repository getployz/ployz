//! Pending operation rows and a progress sink for one Deploy.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

use ployz_core::deploy_steps::{StepName, now_ms};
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
    rows: Mutex<Vec<Arc<OperationRow>>>,
    tx: Option<UnboundedSender<DeployEvent>>,
    steps: Mutex<BTreeMap<StepKey, Running>>,
}

type StepKey = (StepName, Option<ServiceName>);

/// How many guards hold a step open, whether one of them failed, and its span while
/// it's open.
#[derive(Default)]
struct Running {
    open: usize,
    failed: bool,
    span: Option<tracing::Span>,
}

/// One piece of work or one wait inside a step, from [`Progress::step`]. The step ends
/// when its last guard calls [`StepGuard::done`]; a guard dropped without it leaves the
/// step open, so the Deployment shows where it stopped.
pub(super) struct StepGuard<'a> {
    progress: &'a Progress,
    key: StepKey,
    done: bool,
}

impl StepGuard<'_> {
    pub(super) fn done(mut self) {
        self.done = true;
    }
}

impl Drop for StepGuard<'_> {
    fn drop(&mut self) {
        self.progress.leave(&self.key, self.done);
    }
}

impl Progress {
    pub(super) fn new(rows: Vec<OperationRow>, tx: Option<UnboundedSender<DeployEvent>>) -> Self {
        Self {
            rows: Mutex::new(rows.into_iter().map(Arc::new).collect()),
            tx,
            steps: Mutex::default(),
        }
    }

    /// Enter step `name` for `service`, or for the whole Deploy. The step starts with
    /// its first guard, stamped now.
    pub(super) fn step(&self, name: StepName, service: Option<&ServiceName>) -> StepGuard<'_> {
        let key = (name, service.cloned());
        let mut steps = self
            .steps
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let running = steps.entry(key.clone()).or_default();
        running.open += 1;
        if running.open == 1 {
            running.span = Some(crate::trace::under_current(|| {
                tracing::info_span!(
                    target: crate::trace::TARGET,
                    "step",
                    otel.name = name.as_str(),
                    ployz.service = service.map(ServiceName::as_str),
                    otel.status_code = tracing::field::Empty,
                )
            }));
            if !running.failed {
                self.send_step(&key, false);
            }
        }
        drop(steps);
        StepGuard {
            progress: self,
            key,
            done: false,
        }
    }

    /// The name `container` routed under when the Deploy read it, which a rename leaves
    /// other than its Service's new one.
    pub(super) fn routed_name(&self, container: &ContainerId) -> Option<ServiceName> {
        self.rows()
            .iter()
            .find(|row| row.operation.container_id() == Some(*container))
            .and_then(|row| row.service_name.clone())
    }

    /// The Service planned operation `index` works on, as its row names it.
    pub(super) fn service_of(&self, index: usize) -> Option<ServiceName> {
        self.rows()
            .get(index)
            .and_then(|row| row.service_name.clone())
    }

    fn leave(&self, key: &StepKey, done: bool) {
        let mut steps = self
            .steps
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(running) = steps.get_mut(key) else {
            return;
        };
        running.open = running.open.saturating_sub(1);
        if !done && let Some(span) = &running.span {
            span.record("otel.status_code", "error");
        }
        running.failed |= !done;
        if running.open == 0 {
            running.span = None;
            if !running.failed {
                self.send_step(key, true);
            }
        }
    }

    fn send_step(&self, (name, service): &StepKey, ended: bool) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(DeployEvent::Step {
                name: *name,
                service: service.clone(),
                at: now_ms(),
                ended,
            });
        }
    }

    fn rows(&self) -> std::sync::MutexGuard<'_, Vec<Arc<OperationRow>>> {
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
        if let Some(row) = self.rows().get_mut(index).map(Arc::make_mut) {
            row.status = OperationStatus::Running { phase, work: None };
        }
        self.emit();
    }

    pub(super) fn showing<T>(
        &self,
        rows: Vec<usize>,
        call: impl Future<Output = T>,
    ) -> impl Future<Output = T> {
        self.hearing(rows, call, Self::set_work)
    }

    pub(super) fn showing_pull<T>(
        &self,
        rows: Vec<usize>,
        call: impl Future<Output = T>,
    ) -> impl Future<Output = T> {
        self.hearing(rows, call, Self::set_pull_work)
    }

    fn hearing<T>(
        &self,
        rows: Vec<usize>,
        call: impl Future<Output = T>,
        heard: fn(&Self, usize, ployz_core::ServerWork),
    ) -> impl Future<Output = T> {
        let (sent, mut reports) = tokio::sync::watch::channel(None);
        let mut call = Box::pin(crate::cluster::progress::reporting(sent, call));
        async move {
            loop {
                tokio::select! {
                    answer = &mut call => return answer,
                    Ok(()) = reports.changed() => {
                        if let Some(work) = reports.borrow_and_update().clone() {
                            for index in &rows {
                                heard(self, *index, work.clone());
                            }
                        }
                    }
                }
            }
        }
    }

    pub(super) fn set_pending_after_pull(&self, index: usize) {
        let changed = match self.rows().get_mut(index) {
            Some(row)
                if matches!(
                    row.status,
                    OperationStatus::Running {
                        phase: OperationPhase::Starting | OperationPhase::PullingImage,
                        ..
                    }
                ) =>
            {
                Arc::make_mut(row).status = OperationStatus::Pending;
                true
            }
            _ => false,
        };
        if changed {
            self.emit();
        }
    }

    pub(super) fn set_work(&self, index: usize, reported: ployz_core::ServerWork) {
        let changed = match self.rows().get_mut(index) {
            Some(row)
                if matches!(&row.status, OperationStatus::Running { work, .. }
                    if work.as_ref() != Some(&reported)) =>
            {
                if let OperationStatus::Running { work, .. } = &mut Arc::make_mut(row).status {
                    *work = Some(reported);
                }
                true
            }
            _ => false,
        };
        if changed {
            self.emit();
        }
    }

    fn set_pull_work(&self, index: usize, reported: ployz_core::ServerWork) {
        let changed = match self.rows().get_mut(index) {
            Some(row) => {
                let pulling = matches!(
                    row.status,
                    OperationStatus::Running {
                        phase: OperationPhase::PullingImage,
                        ..
                    }
                );
                let now = if pulling
                    || matches!(reported.phase, ployz_core::ServerPhase::Pulling { .. })
                {
                    OperationStatus::Running {
                        phase: OperationPhase::PullingImage,
                        work: Some(reported),
                    }
                } else if reported.waiting() {
                    OperationStatus::Running {
                        phase: OperationPhase::Starting,
                        work: Some(reported),
                    }
                } else {
                    OperationStatus::Pending
                };
                let changed = row.status != now;
                if changed {
                    Arc::make_mut(row).status = now;
                }
                changed
            }
            None => false,
        };
        if changed {
            self.emit();
        }
    }

    pub(super) fn set_display_name(&self, index: usize, display_name: String) {
        if let Some(row) = self.rows().get_mut(index).map(Arc::make_mut) {
            row.display_name = Some(display_name);
        }
    }

    pub(super) fn set_completed(&self, index: usize) {
        if let Some(row) = self.rows().get_mut(index).map(Arc::make_mut) {
            row.status = OperationStatus::Completed;
        }
        self.emit();
    }

    pub(super) fn fail(&self, index: usize, error: ExecutionError) {
        if let Some(row) = self.rows().get_mut(index).map(Arc::make_mut) {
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
                Arc::make_mut(row).status = OperationStatus::Unexecuted;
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
