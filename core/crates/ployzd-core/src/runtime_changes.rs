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
    Heard, MachineId, MachineRow, MembershipObservation, OpaquePayload, Row, RowKind, RowOp,
    RuntimeChange, RuntimeChangesRequest, RuntimeRows,
};
use tokio::sync::{mpsc, watch};
use tokio_stream::wrappers::ReceiverStream;
use tonic::Status;

use crate::{
    machine::{LocalMachine, LocalMachineRecord},
    owners::{MachineView, ViewedMachines},
    runtime_probe,
};

const BATCH_BYTES: usize = 1024 * 1024;
const INVENTORY_TIMEOUT: Duration = Duration::from_secs(5);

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
    machines: Vec<RowOp>,
    inventory: Option<Vec<Row>>,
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
    let mut records = local.owner().watch();
    loop {
        let record = records.borrow_and_update().clone();
        if record.assignments().is_empty() {
            return;
        }
        // A new binding invalidates even a probe of the same ID and address.
        let peers = record
            .assignments()
            .iter()
            .filter(|m| m.id != record.id())
            .map(|m| (m.id, m.management_address()))
            .collect();
        let (_hold, peers) = watch::channel(peers);
        let (answers, mut heard) = watch::channel(runtime_probe::Heard::default());
        let dialer = runtime_probe::Dialer::new(ployz_core::MACHINE_API_PORT);
        let probes =
            runtime_probe::probe_peers(peers, answers, runtime_probe::PROBE_INTERVAL, |address| {
                dialer.answers(address)
            });
        let rounds = async {
            while heard.changed().await.is_ok() {
                let inventory = tokio::time::timeout(INVENTORY_TIMEOUT, inventory(local, &record))
                    .await
                    .ok()
                    .flatten();
                let profiles = view.as_ref().and_then(MachineView::current);
                let machines =
                    machine_rows(&record, profiles.as_deref(), &heard.borrow_and_update());
                publish.send_replace(Some(Arc::new(Sample {
                    record: record.clone(),
                    machines,
                    inventory,
                    at: now(),
                })));
            }
        };
        tokio::select! {
            biased;
            changed = records.wait_for(|next| !same_roster(&record, next)) => {
                if changed.is_err() { return; }
                publish.send_replace(None);
            }
            () = probes => return,
            () = rounds => return,
        }
    }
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

async fn inventory(local: &LocalMachine, record: &LocalMachineRecord) -> Option<Vec<Row>> {
    if record.conflicts().next().is_some() {
        return None;
    }
    let docker = local.containers()?;
    let entry = record.id();
    let (here, volumes, peers, remote_volumes) = tokio::join!(
        docker.list_containers(&entry),
        docker.list_volumes(&entry),
        local.peer_containers(None),
        local.peer_volumes()
    );
    let volumes = volumes.ok()?;
    if !volumes.failures.is_empty() {
        return None;
    }
    let mut rows = Vec::new();
    let mut ids = std::collections::BTreeSet::new();
    for container in here.ok()?.into_iter().chain(peers.ok()?) {
        if !ids.insert(container.container_id) {
            return None;
        }
        rows.push(Row::Container(crate::docker::redacted_container(
            &container,
        )));
    }
    for mut volume in volumes.volumes.into_iter().chain(remote_volumes.ok()?) {
        volume.options.clear();
        volume.labels.clear();
        rows.push(Row::Volume(volume));
    }
    Some(rows)
}

impl Sample {
    fn changes(&self, rows: &mut RuntimeRows) -> Result<Vec<RowOp>, Box<Status>> {
        let mut ops = self.machines.clone();
        if let Some(inventory) = &self.inventory {
            ops.extend(inventory.iter().cloned().map(RowOp::Put));
        } else {
            // A new snapshot replaces the client's entire view. Without its old
            // keys there is no way to mark an unknown inventory incomplete.
            if !rows.ready() {
                return Err(Status::unavailable("Runtime inventory is incomplete").into());
            }
            for row in rows
                .view()
                .containers()
                .cloned()
                .map(Row::Container)
                .chain(rows.view().volumes().cloned().map(Row::Volume))
            {
                let mark = RowOp::Incomplete {
                    kind: row.kind(),
                    key: row.key(),
                };
                ops.push(RowOp::Put(row));
                ops.push(mark);
            }
            ops.extend(self.record.assignments().iter().map(|m| RowOp::Incomplete {
                kind: RowKind::Machine,
                key: m.id.to_string(),
            }));
        }
        let internal = |error: ployz_core::RowsError| Box::new(Status::internal(error.to_string()));
        rows.apply(RuntimeChange::Snapshot {
            entry: self.record.id(),
        })
        .map_err(internal)?;
        rows.apply(RuntimeChange::Rows {
            ops,
            at: self.at.clone(),
        })
        .map_err(internal)?;
        rows.apply(RuntimeChange::Ready).map_err(internal)
    }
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
            let first = !rows.ready();
            let ops = sample.changes(&mut rows).map_err(|status| *status)?;
            let mut messages = rows_messages(projected(ops, request), &sample.at);
            let replace = first || messages.len() > 1;
            if replace && !first {
                messages =
                    rows_messages(projected(rows.view().snapshot_ops(), request), &sample.at);
            }
            let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
            for message in replace
                .then_some(RuntimeChange::Snapshot {
                    entry: producer.entry,
                })
                .into_iter()
                .chain(messages)
                .chain(replace.then_some(RuntimeChange::Ready))
            {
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

fn projected(mut ops: Vec<RowOp>, request: RuntimeChangesRequest) -> Vec<RowOp> {
    if !request.compact_machines {
        return ops;
    }
    for op in &mut ops {
        if let RowOp::Put(Row::Machine(row)) = op {
            row.machine.join_approval = None;
        }
    }
    ops
}

/// `ops` cut into `Rows` messages of at most [`BATCH_BYTES`] of JSON each.
fn rows_messages(ops: Vec<RowOp>, at: &str) -> Vec<RuntimeChange> {
    let mut messages = Vec::new();
    let mut batch = Vec::new();
    let mut bytes = 0;
    for op in ops {
        let size = serde_json::to_vec(&op).map_or(0, |encoded| encoded.len()) + 1;
        if !batch.is_empty() && bytes + size > BATCH_BYTES {
            messages.push(RuntimeChange::Rows {
                ops: std::mem::take(&mut batch),
                at: at.to_owned(),
            });
            bytes = 0;
        }
        bytes += size;
        batch.push(op);
    }
    if !batch.is_empty() {
        messages.push(RuntimeChange::Rows {
            ops: batch,
            at: at.to_owned(),
        });
    }
    messages
}

fn now() -> String {
    DateTime::<Utc>::from(SystemTime::now()).to_rfc3339_opts(SecondsFormat::Secs, true)
}

#[cfg(test)]
#[path = "runtime_changes_tests.rs"]
mod tests;
