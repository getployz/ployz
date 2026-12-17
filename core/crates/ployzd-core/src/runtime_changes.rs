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
    CertificateObservation, Heard, MachineId, MachineRow, MembershipObservation, OpaquePayload,
    ROWS_PAGE_BYTES, Row, RowKind, RowOp, RowsError, RuntimeChangesRequest, RuntimeRows,
};
use tokio::sync::{mpsc, watch};
use tokio_stream::wrappers::ReceiverStream;
use tonic::Status;

use crate::{
    machine::{LocalMachine, LocalMachineRecord},
    owners::{MachineView, ViewedMachines},
    runtime_probe,
};

/// How long one delivery, every message of it, may wait on its reader.
const DELIVERY_DEADLINE: Duration = Duration::from_secs(30);

pub type RuntimeChangesStream = Pin<Box<dyn Stream<Item = Result<OpaquePayload, Status>> + Send>>;

type Certificates = watch::Receiver<Vec<CertificateObservation>>;

#[derive(Default)]
pub struct RuntimeChanges {
    current: Mutex<Weak<Producer>>,
    /// The certificate service's redacted status. Without one, no certificate rows.
    certificates: Option<Certificates>,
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
    #[must_use]
    pub fn with_certificates(certificates: Certificates) -> Self {
        Self {
            current: Mutex::default(),
            certificates: Some(certificates),
        }
    }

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
                let certificates = self.certificates.clone();
                let producer = Arc::new(Producer { entry, samples });
                *current = Arc::downgrade(&producer);
                tokio::spawn(async move {
                    tokio::select! {
                        () = publish.closed() => {}
                        () = produce(&local, machines, certificates, &publish) => {}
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
                    // A reader that stopped taking messages must not hold this task, and
                    // the producer with it, past one more deadline.
                    if let Err(status) = result {
                        let _ = tokio::time::timeout(DELIVERY_DEADLINE, sender.send(Err(status)))
                            .await;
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
    mut certificates: Option<Certificates>,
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
        // Marked seen every turn, so a change before the first view can't spin the loop.
        let status = certificates
            .as_mut()
            .map(|status| status.borrow_and_update().clone());
        if let Some(view) = latest {
            let mut ops = machine_rows(&record, Some(&view), &view.heard);
            append_inventory(&mut ops, &record, &view);
            ops.extend(
                status
                    .into_iter()
                    .flatten()
                    .map(|row| RowOp::Put(Row::Certificate(row))),
            );
            publish.send_replace(Some(Arc::new(Sample {
                record: record.clone(),
                ops,
                at: now(),
            })));
        }
        tokio::select! {
            result = records.wait_for(|new| !same_roster(&record, new)) => if result.is_err() {return},
            result = updates.changed() => if result.is_err() {return},
            running = certificates_changed(certificates.as_mut()) => {
                // A stopped service answers nothing more, so its rows go.
                if !running {
                    certificates = None;
                }
            }
        }
    }
}

/// Whether the status changed, or `false` once the service stopped.
async fn certificates_changed(certificates: Option<&mut Certificates>) -> bool {
    match certificates {
        Some(status) => status.changed().await.is_ok(),
        None => std::future::pending().await,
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
    for machine in &view.observations {
        let id = machine.id;
        let local = id == record.id();
        let answer = if local || heard.answered.contains(&id) {
            Some(Heard::Answered)
        } else if heard.unanswered.contains(&id) {
            Some(Heard::Unanswered)
        } else {
            None
        };
        // The entry answers for itself; only its profile can hold it back.
        let up = view.up(&id, heard) || (local && !view.incomplete_ids.contains(&id));
        let membership = if up {
            MembershipObservation::Up
        } else {
            MembershipObservation::Unknown
        };
        ops.push(RowOp::Put(Row::Machine(MachineRow {
            joined_at: machine.joined_at(),
            machine: machine.clone(),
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
                .map_err(|error| match error {
                    RowsError::TooLarge { .. } => Status::resource_exhausted(error.to_string()),
                    RowsError::RowsBeforeSnapshot | RowsError::ReadyWithoutSnapshot => {
                        Status::internal(error.to_string())
                    }
                })?;
            // One deadline covers the whole delivery: it starts once the sample is cut
            // into messages and bounds the wait for channel room before each of them,
            // `Snapshot` through `Ready` included. Room comes only as the reader takes
            // messages, so a reader that stalls mid-delivery ends the stream within
            // DELIVERY_DEADLINE, and it keeps the rows it showed before the `Snapshot`.
            // Nothing else awaits inside a delivery: a newer sample waits for the next
            // one, and a roster change ends it at the next message.
            let deadline = tokio::time::Instant::now() + DELIVERY_DEADLINE;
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
