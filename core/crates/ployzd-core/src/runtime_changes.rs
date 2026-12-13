//! One SQLite read supplies every table of the runtime view. Live telemetry
//! overlays Machine rows between catalog updates.
//!
//! One producer serves every open stream and keeps one [`RuntimeRows`]. It runs while at
//! least one stream is open. Each stream has a [`RuntimeOutbox`] that tracks keys changed
//! while the stream is busy sending.

use std::{
    collections::BTreeMap,
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex, Weak},
    time::{Duration, SystemTime},
};

use chrono::{DateTime, SecondsFormat, Utc};
use futures_util::{Stream, StreamExt};
use ployz_core::authority::{Signed, Timestamp, join::JoinApproval};
use ployz_core::{
    Heard, Machine, MachineId, MachineObservation, MachineRow, ManagementAddress,
    MembershipObservation, OpaquePayload, Row, RowKind, RowOp, RuntimeChange,
    RuntimeChangesRequest, RuntimeOutbox, RuntimeRows,
};
use tokio::sync::{Notify, mpsc, watch};
use tokio_stream::wrappers::ReceiverStream;
use tokio_util::sync::CancellationToken;
use tonic::Status;

use crate::{
    corrosion::{Error, ReplicatedObservations, ReplicatedStore, RuntimeSnapshot, Subscription},
    machine::{LocalMachine, RuntimeTelemetry},
    runtime_probe,
};

/// How often the producer reads the local mesh sample.
const TELEMETRY_SAMPLE_INTERVAL: Duration = Duration::from_secs(1);
const REOPEN_RETRY: Duration = Duration::from_secs(1);
const REOPEN_PATIENCE: Duration = Duration::from_secs(30);
/// The most row ops one `Rows` message carries, by their JSON size. One op larger than
/// this goes alone.
const BATCH_BYTES: usize = 1024 * 1024;

/// One client's runtime changes, encoded as JSON payloads.
pub type RuntimeChangesStream = Pin<Box<dyn Stream<Item = Result<OpaquePayload, Status>> + Send>>;

/// Shares one producer while streams are open; the last stream to close stops it, and a
/// producer that failed is replaced by the next subscriber.
#[derive(Default)]
pub struct RuntimeChanges {
    current: tokio::sync::Mutex<Weak<Producer>>,
}

impl RuntimeChanges {
    /// Join the shared producer, starting one if none runs.
    ///
    /// # Errors
    ///
    /// Returns when the first snapshot cannot be read.
    pub async fn subscribe(
        &self,
        store: ReplicatedStore,
        local: LocalMachine,
        entry: MachineId,
        request: RuntimeChangesRequest,
    ) -> Result<RuntimeChangesStream, Error> {
        let mut current = self.current.lock().await;
        if let Some(producer) = current.upgrade()
            && matches!(producer.failure.has_changed(), Ok(false))
        {
            return Ok(serve(producer, request));
        }
        let dialer = Arc::new(runtime_probe::Dialer::new(ployz_core::MACHINE_API_PORT));
        let producer = Producer::start(
            Sources {
                entry,
                store,
                sample: move || {
                    let local = local.clone();
                    async move { local.runtime_telemetry().await }
                },
                ticks: telemetry_ticks(),
                probe_interval: runtime_probe::PROBE_INTERVAL,
                reopen_patience: REOPEN_PATIENCE,
                answers: move |address| {
                    let dialer = dialer.clone();
                    async move { dialer.answers(address).await }
                },
            },
            CancellationToken::new(),
        )
        .await?;
        *current = Arc::downgrade(&producer);
        Ok(serve(producer, request))
    }
}

fn telemetry_ticks() -> impl Stream<Item = ()> + Send + 'static {
    let mut interval = tokio::time::interval_at(
        tokio::time::Instant::now() + TELEMETRY_SAMPLE_INTERVAL,
        TELEMETRY_SAMPLE_INTERVAL,
    );
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    futures_util::stream::unfold(interval, |mut interval| async move {
        interval.tick().await;
        Some(((), interval))
    })
}

/// Where the producer reads its rows from.
pub(crate) struct Sources<S, T, P> {
    pub(crate) entry: MachineId,
    pub(crate) store: ReplicatedStore,
    /// Membership from the mesh; `None` when it cannot be read.
    pub(crate) sample: S,
    /// When to sample again.
    pub(crate) ticks: T,
    pub(crate) probe_interval: Duration,
    /// How long to retry a catalog read before every stream ends Unavailable.
    pub(crate) reopen_patience: Duration,
    /// Whether the daemon at an address answers a probe.
    pub(crate) answers: P,
}

/// The rows every open stream shares, and each stream's outbox.
struct Shared {
    entry: MachineId,
    rows: RuntimeRows,
    /// When the producer applied the newest op that changed a row.
    at: String,
    outboxes: Vec<Weak<Outbox>>,
}

impl Shared {
    /// Apply `ops` and hand the ones that changed a row to every open stream.
    fn publish(&mut self, ops: Vec<RowOp>) {
        if ops.is_empty() {
            return;
        }
        let at = now();
        let changed = match self.rows.apply(RuntimeChange::Rows {
            ops,
            at: at.clone(),
        }) {
            Ok(changed) => changed,
            Err(error) => {
                tracing::error!(%error, "runtime rows refused the producer's own ops");
                return;
            }
        };
        if changed.is_empty() {
            return;
        }
        self.at = at;
        self.outboxes.retain(|outbox| {
            let Some(outbox) = outbox.upgrade() else {
                return false;
            };
            outbox.waiting.lock().expect("outbox lock").push(&changed);
            outbox.wake.notify_one();
            true
        });
    }
}

#[derive(Default)]
struct Outbox {
    waiting: Mutex<RuntimeOutbox>,
    wake: Notify,
}

struct Producer {
    shared: Arc<Mutex<Shared>>,
    failure: watch::Receiver<Option<Status>>,
    stop: CancellationToken,
}

impl Drop for Producer {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

impl Producer {
    /// Arm the watch before reading. A concurrent commit causes at most one extra read.
    async fn start<S, SFut, T, P, PFut>(
        sources: Sources<S, T, P>,
        stop: CancellationToken,
    ) -> Result<Arc<Self>, Error>
    where
        S: Fn() -> SFut + Send + 'static,
        SFut: Future<Output = Option<RuntimeTelemetry>> + Send + 'static,
        T: Stream<Item = ()> + Send + 'static,
        P: Fn(ManagementAddress) -> PFut + Send + 'static,
        PFut: Future<Output = bool> + Send + 'static,
    {
        let mut updates = sources.store.subscribe();
        updates.changed().await?;
        let RuntimeSnapshot {
            mut machines,
            tables,
        } = sources.store.runtime_snapshot().await?;
        let mut telemetry = (sources.sample)().await;
        let (peers_tx, peers) = watch::channel(Vec::new());
        let (heard_tx, mut heard) = watch::channel(runtime_probe::Heard::default());
        let mut rows = RuntimeRows::new();
        for change in [
            RuntimeChange::Snapshot {
                entry: sources.entry,
            },
            RuntimeChange::Ready,
        ] {
            rows.apply(change)
                .map_err(|error| Error::Protocol(error.to_string()))?;
        }
        let mut shared = Shared {
            entry: sources.entry,
            rows,
            at: now(),
            outboxes: Vec::new(),
        };
        shared.refresh(
            &machines,
            tables,
            telemetry.as_ref(),
            &heard.borrow(),
            &peers_tx,
        );
        let shared = Arc::new(Mutex::new(shared));
        let (failed, failure) = watch::channel(None);
        let producer = Arc::new(Self {
            shared: shared.clone(),
            failure,
            stop: stop.clone(),
        });
        tokio::spawn(async move {
            let Sources {
                store,
                sample,
                ticks,
                probe_interval,
                reopen_patience,
                answers,
                ..
            } = sources;
            let mut prober = std::pin::pin!(runtime_probe::probe_peers(
                peers,
                heard_tx,
                probe_interval,
                answers
            ));
            let mut ticks = std::pin::pin!(ticks);
            let mut snapshots = std::pin::pin!(futures_util::stream::unfold(
                (store, updates),
                move |(store, mut updates)| async move {
                    let read = next_snapshot(&store, &mut updates, reopen_patience).await;
                    Some((read, (store, updates)))
                }
            ));
            loop {
                let mut tables = BTreeMap::new();
                tokio::select! {
                    biased;
                    () = stop.cancelled() => return,
                    () = &mut prober => return,
                    Some(read) = snapshots.next() => match read {
                        Ok(next) => {
                            machines = next.machines;
                            tables = next.tables;
                        }
                        Err(error) => {
                            let status = ployz_core::caused_status(tonic::Code::Unavailable, &error);
                            failed.send_replace(Some(status));
                            return;
                        }
                    },
                    Some(()) = ticks.next() => {
                        let sampled = sample().await;
                        if sampled == telemetry { continue; }
                        telemetry = sampled;
                    }
                    Ok(()) = heard.changed() => {}
                }
                shared.lock().expect("runtime rows lock").refresh(
                    &machines,
                    tables,
                    telemetry.as_ref(),
                    &heard.borrow_and_update(),
                    &peers_tx,
                );
            }
        });
        Ok(producer)
    }
}

async fn next_snapshot(
    store: &ReplicatedStore,
    updates: &mut Subscription,
    patience: Duration,
) -> Result<RuntimeSnapshot, Error> {
    let mut read = match updates.changed().await {
        Ok(()) => store.runtime_snapshot().await,
        Err(error) => Err(error),
    };
    let deadline = tokio::time::Instant::now() + patience;
    while let Err(error) = read {
        if tokio::time::Instant::now() >= deadline {
            return Err(error);
        }
        tracing::warn!(%error, "retrying the runtime snapshot");
        tokio::time::sleep(REOPEN_RETRY).await;
        read = store.runtime_snapshot().await;
    }
    read
}

impl Shared {
    fn refresh(
        &mut self,
        machines: &ReplicatedObservations<Machine, MachineId>,
        mut tables: BTreeMap<RowKind, Vec<RowOp>>,
        telemetry: Option<&RuntimeTelemetry>,
        heard: &runtime_probe::Heard,
        peers: &watch::Sender<Vec<(MachineId, ManagementAddress)>>,
    ) {
        let opened = opened_approvals(self.rows.view().machines());
        let (observations, probed) = machine_rows(machines, &self.entry, telemetry, heard, &opened);
        peers.send_if_modified(|current| {
            if *current == probed {
                return false;
            }
            *current = probed;
            true
        });
        tables.insert(RowKind::Machine, observations);
        let mut ops = Vec::new();
        for (kind, rows) in tables {
            let listed = rows
                .iter()
                .filter_map(|op| match op {
                    RowOp::Put(row) => Some(row.key()),
                    RowOp::Del { key, .. } | RowOp::Incomplete { key, .. } => Some(key.clone()),
                    RowOp::Unrecognized => None,
                })
                .collect();
            ops.extend(rows);
            ops.extend(self.rows.view().unlisted(kind, &listed));
        }
        self.publish(ops);
    }
}

struct OpenedApproval {
    approval: Option<Signed<JoinApproval>>,
    joined_at: Option<Timestamp>,
}

fn opened_approvals<'a>(
    rows: impl Iterator<Item = &'a MachineRow>,
) -> BTreeMap<MachineId, OpenedApproval> {
    rows.map(|row| {
        let opened = OpenedApproval {
            approval: row.machine.join_approval.clone(),
            joined_at: row.joined_at,
        };
        (row.machine.id, opened)
    })
    .collect()
}

/// Each Machine's row, an incomplete mark for each Machine whose row won't decode, and the
/// peers the entry would call, which the prober asks.
fn machine_rows(
    snapshot: &ReplicatedObservations<Machine, MachineId>,
    entry: &MachineId,
    telemetry: Option<&RuntimeTelemetry>,
    heard: &runtime_probe::Heard,
    opened: &BTreeMap<MachineId, OpenedApproval>,
) -> (Vec<RowOp>, Vec<(MachineId, ManagementAddress)>) {
    let machines = snapshot.observations.clone();
    let observed = match telemetry {
        Some(telemetry) => telemetry.overlay(machines, entry),
        None => unavailable_machine_observations(machines, entry),
    };
    let mut ops = Vec::with_capacity(observed.len() + snapshot.incomplete_ids.len());
    let mut probed = Vec::new();
    for observation in observed {
        let id = observation.machine.id;
        let is_probed = id != *entry && observation.invites_rpc();
        if is_probed {
            probed.push((id, observation.machine.management_address()));
        }
        let heard = if id == *entry {
            Some(Heard::Answered)
        } else if !is_probed {
            None
        } else if heard.unanswered.contains(&id) {
            Some(Heard::Unanswered)
        } else if heard.answered.contains(&id) {
            Some(Heard::Answered)
        } else {
            None
        };
        let joined_at = match opened.get(&id) {
            Some(opened) if opened.approval == observation.machine.join_approval => {
                opened.joined_at
            }
            _ => observation.machine.joined_at(),
        };
        ops.push(RowOp::Put(Row::Machine(MachineRow {
            machine: observation.machine,
            membership: observation.membership,
            membership_evidence: observation.membership_evidence,
            heard,
            joined_at,
        })));
    }
    ops.extend(snapshot.incomplete_ids.iter().map(|id| RowOp::Incomplete {
        kind: RowKind::Machine,
        key: id.to_string(),
    }));
    (ops, probed)
}

/// The Machines with no admin sample: the entry is Up and every other Machine Unknown.
fn unavailable_machine_observations(
    machines: Vec<Machine>,
    entry: &MachineId,
) -> Vec<MachineObservation> {
    machines
        .into_iter()
        .map(|machine| {
            let membership = if &machine.id == entry {
                MembershipObservation::Up
            } else {
                MembershipObservation::Unknown
            };
            MachineObservation::new(machine, membership)
        })
        .collect()
}

/// One stream on `producer`: its snapshot, then its outbox as fast as the client takes it.
fn serve(producer: Arc<Producer>, request: RuntimeChangesRequest) -> RuntimeChangesStream {
    let (sender, receiver) = mpsc::channel(1);
    tokio::spawn(async move {
        tokio::select! {
            biased;
            () = sender.closed() => {}
            () = feed(&producer, request, &sender) => {}
        }
    });
    Box::pin(ReceiverStream::new(receiver))
}

async fn feed(
    producer: &Producer,
    request: RuntimeChangesRequest,
    sender: &mpsc::Sender<Result<OpaquePayload, Status>>,
) {
    let mut failure = producer.failure.clone();
    let outbox = Arc::new(Outbox::default());
    let (entry, ops, at) = {
        let mut shared = producer.shared.lock().expect("runtime rows lock");
        shared.outboxes.push(Arc::downgrade(&outbox));
        (
            shared.entry,
            shared.rows.view().snapshot_ops(),
            shared.at.clone(),
        )
    };
    let mut messages = vec![RuntimeChange::Snapshot { entry }];
    messages.extend(rows_messages(projected(ops, request), &at));
    messages.push(RuntimeChange::Ready);
    for message in messages {
        if !send(sender, &message).await {
            return;
        }
    }
    loop {
        tokio::select! {
            biased;
            _ = failure.changed() => {
                let status = failure.borrow().clone()
                    .unwrap_or_else(|| Status::unavailable("Runtime changes stopped"));
                let _ = sender.send(Err(status)).await;
                return;
            }
            () = outbox.wake.notified() => {}
        }
        let (ops, at) = {
            let shared = producer.shared.lock().expect("runtime rows lock");
            let ops = outbox
                .waiting
                .lock()
                .expect("outbox lock")
                .take(shared.rows.view());
            (ops, shared.at.clone())
        };
        for message in rows_messages(projected(ops, request), &at) {
            if !send(sender, &message).await {
                return;
            }
        }
    }
}

async fn send(
    sender: &mpsc::Sender<Result<OpaquePayload, Status>>,
    change: &RuntimeChange,
) -> bool {
    let payload = OpaquePayload::from_json(change)
        .map_err(|error| ployz_core::caused_status(tonic::Code::Internal, &error));
    let failed = payload.is_err();
    sender.send(payload).await.is_ok() && !failed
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

#[cfg(test)]
pub(crate) async fn open_fixed(
    store: ReplicatedStore,
    entry: MachineId,
    machines: Vec<Machine>,
) -> Result<RuntimeChangesStream, Error> {
    for machine in machines {
        store.publish_local_machine(&machine).await?;
    }
    let producer = Producer::start(
        Sources {
            entry,
            store,
            sample: || async { None },
            ticks: futures_util::stream::pending(),
            probe_interval: Duration::from_secs(3600),
            reopen_patience: REOPEN_PATIENCE,
            answers: |_| async { true },
        },
        CancellationToken::new(),
    )
    .await?;
    Ok(serve(producer, RuntimeChangesRequest::default()))
}

fn now() -> String {
    DateTime::<Utc>::from(SystemTime::now()).to_rfc3339_opts(SecondsFormat::Secs, true)
}

#[cfg(test)]
#[path = "runtime_changes_tests.rs"]
mod tests;
