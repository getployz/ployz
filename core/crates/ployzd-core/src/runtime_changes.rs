//! One on-demand sample per entry, shared by every subscriber. A reader that
//! falls behind diffs the newest sample against the rows it actually received.

use std::{
    pin::Pin,
    sync::{Arc, Mutex, Weak},
    time::{Duration, SystemTime},
};

use chrono::{DateTime, SecondsFormat, Utc};
use futures_util::Stream;
use ployz_core::{
    Heard, MachineId, MachineRow, MembershipObservation, OpaquePayload, ROWS_PAGE_BYTES, Row,
    RowKind, RowOp, RuntimeChangesRequest, RuntimeRows,
};
use tokio::sync::{mpsc, watch};
use tokio_stream::wrappers::ReceiverStream;
use tonic::Status;

use crate::{
    machine::{LocalMachine, LocalMachineRecord},
    owners::{MachineView, ViewedMachines},
    runtime_probe,
};

pub type RuntimeChangesStream = Pin<Box<dyn Stream<Item = Result<OpaquePayload, Status>> + Send>>;

#[derive(Default)]
pub struct RuntimeChanges {
    current: Mutex<Weak<Producer>>,
}

struct Producer {
    entry: MachineId,
    samples: watch::Receiver<Option<Arc<Sample>>>,
}

struct Sample {
    record: Arc<LocalMachineRecord>,
    ops: Vec<RowOp>,
    at: String,
}

impl RuntimeChanges {
    /// # Errors
    /// Refuses an entry without a current local assignment.
    pub async fn subscribe(
        &self,
        machines: Option<MachineView>,
        local: LocalMachine,
        entry: MachineId,
        request: RuntimeChangesRequest,
    ) -> Result<RuntimeChangesStream, Status> {
        let record = local.record();
        if record.id() != entry || record.assignments().is_empty() {
            return Err(Status::unavailable("Entry has no active assignment"));
        }
        let records = local.owner().watch();
        let mut current = self.current.lock().expect("runtime producer lock");
        let producer = match current.upgrade() {
            Some(producer) if producer.entry == entry && producer.samples.has_changed().is_ok() => {
                producer
            }
            _ => {
                let (publish, samples) = watch::channel(None);
                let producer = Arc::new(Producer { entry, samples });
                *current = Arc::downgrade(&producer);
                tokio::spawn(async move {
                    tokio::select! {
                        () = publish.closed() => {}
                        () = produce(&local, machines, &publish) => {}
                    }
                });
                producer
            }
        };
        let (sender, receiver) = mpsc::channel(1);
        tokio::spawn(async move {
            tokio::select! {
                () = sender.closed() => {}
                result = feed(&producer, records, request, &sender) => {
                    if let Err(status) = result {
                        let _ = sender.send(Err(status)).await;
                    }
                }
            }
        });
        Ok(Box::pin(ReceiverStream::new(receiver)))
    }
}

fn same_roster(a: &LocalMachineRecord, b: &LocalMachineRecord) -> bool {
    a.assignments() == b.assignments() && a.conflicts().eq(b.conflicts())
}

async fn produce(
    local: &LocalMachine,
    view: Option<MachineView>,
    publish: &watch::Sender<Option<Arc<Sample>>>,
) {
    let Some(view) = view else { return };
    let mut updates = view.watch();
    let mut records = local.owner().watch();
    loop {
        let record = records.borrow_and_update().clone();
        if record.assignments().is_empty() {
            return;
        }
        let latest = updates.borrow_and_update().clone();
        if let Some(view) = latest {
            let mut ops = machine_rows(&record, Some(&view), &view.heard);
            append_inventory(&mut ops, &record, &view);
            publish.send_replace(Some(Arc::new(Sample {
                record: record.clone(),
                ops,
                at: now(),
            })));
        }
        tokio::select! {
            result = records.wait_for(|new| !same_roster(&record, new)) => if result.is_err() {return},
            result = updates.changed() => if result.is_err() {return},
        }
    }
}

fn append_inventory(ops: &mut Vec<RowOp>, record: &LocalMachineRecord, view: &ViewedMachines) {
    let collisions = view.collisions(record);
    for machine in record.assignments() {
        let (containers, current) = view.containers(machine);
        let (volumes, known) = view.volumes(machine);
        let mut complete = current && known;
        for container in containers {
            if collisions.contains(&container.container_id) {
                complete = false;
                continue;
            }
            append(ops, Row::Container(container.clone()), current);
        }
        for volume in volumes {
            append(ops, Row::Volume(volume.clone()), known);
        }
        if !complete {
            ops.push(RowOp::Incomplete {
                kind: RowKind::Machine,
                key: machine.id.to_string(),
            });
        }
    }
}

fn append(ops: &mut Vec<RowOp>, row: Row, current: bool) {
    let incomplete = (!current).then(|| RowOp::Incomplete {
        kind: row.kind(),
        key: row.key(),
    });
    ops.push(RowOp::Put(row));
    ops.extend(incomplete);
}

fn machine_rows(
    record: &LocalMachineRecord,
    profiles: Option<&ViewedMachines>,
    heard: &runtime_probe::Heard,
) -> Vec<RowOp> {
    let view = ViewedMachines::reproject(record, profiles);
    let mut ops = Vec::new();
    for machine in view.observations {
        let id = machine.id;
        let complete = !view.incomplete_ids.contains(&id);
        let answer = if id == record.id() || heard.answered.contains(&id) {
            Some(Heard::Answered)
        } else if heard.unanswered.contains(&id) {
            Some(Heard::Unanswered)
        } else {
            None
        };
        let membership = if answer == Some(Heard::Answered) && complete {
            MembershipObservation::Up
        } else {
            MembershipObservation::Unknown
        };
        ops.push(RowOp::Put(Row::Machine(MachineRow {
            joined_at: machine.joined_at(),
            machine,
            membership,
            membership_evidence: None,
            heard: answer,
        })));
    }
    for conflict in view.conflicts {
        ops.push(RowOp::Put(Row::Machine(MachineRow {
            machine: conflict.machine,
            membership: MembershipObservation::Conflict,
            membership_evidence: None,
            joined_at: None,
            heard: None,
        })));
    }
    ops.extend(view.incomplete_ids.into_iter().map(|id| RowOp::Incomplete {
        kind: RowKind::Machine,
        key: id.to_string(),
    }));
    ops
}

async fn feed(
    producer: &Producer,
    records: watch::Receiver<Arc<LocalMachineRecord>>,
    request: RuntimeChangesRequest,
    sender: &mpsc::Sender<Result<OpaquePayload, Status>>,
) -> Result<(), Status> {
    let mut samples = producer.samples.clone();
    let mut rows = RuntimeRows::new();
    loop {
        let sample = samples.borrow_and_update().clone();
        if let Some(sample) = sample {
            let messages = rows
                .publish(
                    producer.entry,
                    sample.ops.clone(),
                    &sample.at,
                    request,
                    ROWS_PAGE_BYTES,
                )
                .map_err(|error| Status::internal(error.to_string()))?;
            let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
            for message in messages {
                let payload = OpaquePayload::from_json(&message)
                    .map_err(|error| ployz_core::caused_status(tonic::Code::Internal, &error))?;
                let Ok(permit) = tokio::time::timeout_at(deadline, sender.reserve())
                    .await
                    .map_err(|_| Status::deadline_exceeded("Runtime reader fell behind"))?
                else {
                    return Ok(());
                };
                // A slow reader can span a withdrawal. Never finish that snapshot.
                if records.has_changed().is_err() || !same_roster(&sample.record, &records.borrow())
                {
                    return Err(Status::unavailable(
                        "Runtime membership changed during delivery",
                    ));
                }
                permit.send(Ok(payload));
            }
        }
        samples
            .changed()
            .await
            .map_err(|_| Status::unavailable("Runtime changes stopped"))?;
    }
}

fn now() -> String {
    DateTime::<Utc>::from(SystemTime::now()).to_rfc3339_opts(SecondsFormat::Secs, true)
}

#[cfg(test)]
#[path = "runtime_changes_tests.rs"]
mod tests;
