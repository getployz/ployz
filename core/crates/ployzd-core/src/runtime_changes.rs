//! Serve `ployz.runtime.changes.v1`: one snapshot of the entry's runtime rows, then keyed
//! row changes, built from Corrosion's change events, the Machine view, the admin
//! telemetry sample and the prober.
//!
//! One producer serves every open stream and keeps one [`RuntimeRows`]. It runs while at
//! least one stream is open. Each stream has a [`RuntimeOutbox`] that holds the newest op
//! per key while the stream is busy sending, so a slow reader skips no change.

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
    corrosion::{
        Error, MachineView, MachinesSnapshot, ReplicatedObservations, ReplicatedStore, RowTable,
        TableChange, TableRows,
    },
    machine::{LocalMachine, RuntimeTelemetry},
    runtime_probe,
};

/// How often the producer samples membership from the local admin socket.
const TELEMETRY_SAMPLE_INTERVAL: Duration = Duration::from_secs(1);
/// How long a table waits before it reopens a subscription that failed or ended.
const REOPEN_RETRY: Duration = Duration::from_secs(1);
/// How long a table keeps trying to reopen before every stream ends Unavailable. A
/// Corrosion restart reopens well within it.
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
    /// Returns when a table's subscription cannot be opened.
    pub async fn subscribe(
        &self,
        store: ReplicatedStore,
        machines: Option<MachineView>,
        local: LocalMachine,
        entry: MachineId,
        request: RuntimeChangesRequest,
    ) -> Result<RuntimeChangesStream, Error> {
        self.subscribe_with(request, async || {
            let stop = CancellationToken::new();
            let machines = machines
                .unwrap_or_else(|| MachineView::start(store.clone(), stop.child_token()))
                .watch();
            let dialer = Arc::new(runtime_probe::Dialer::new(ployz_core::MACHINE_API_PORT));
            Producer::start(
                Sources {
                    entry,
                    store,
                    machines,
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
                stop,
            )
            .await
        })
        .await
    }

    async fn subscribe_with(
        &self,
        request: RuntimeChangesRequest,
        start: impl AsyncFnOnce() -> Result<Arc<Producer>, Error>,
    ) -> Result<RuntimeChangesStream, Error> {
        let mut current = self.current.lock().await;
        let producer = match current
            .upgrade()
            .filter(|producer| !matches!(*producer.phase.borrow(), Phase::Failed(_)))
        {
            Some(producer) => producer,
            None => {
                let producer = start().await?;
                *current = Arc::downgrade(&producer);
                producer
            }
        };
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
    pub(crate) machines: watch::Receiver<MachinesSnapshot>,
    /// Membership from the admin socket; `None` when it cannot be read.
    pub(crate) sample: S,
    /// When to sample again.
    pub(crate) ticks: T,
    pub(crate) probe_interval: Duration,
    /// How long a table keeps trying to reopen before every stream ends Unavailable.
    pub(crate) reopen_patience: Duration,
    /// Whether the daemon at an address answers a probe.
    pub(crate) answers: P,
}

#[derive(Clone, Debug)]
enum Phase {
    Starting,
    Ready,
    Failed(Status),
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
            outbox
                .waiting
                .lock()
                .expect("outbox lock")
                .push(changed.iter().cloned());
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
    phase: watch::Receiver<Phase>,
    stop: CancellationToken,
}

impl Drop for Producer {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

impl Producer {
    /// Open every table's subscription and start producing. Stops when `stop` is
    /// cancelled, which dropping the producer does.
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
        let mut tables = Vec::new();
        for table in RowTable::ALL {
            tables.push(sources.store.subscribe_rows(table).await?);
        }
        let shared = Arc::new(Mutex::new(Shared {
            entry: sources.entry,
            rows: RuntimeRows::new(),
            at: now(),
            outboxes: Vec::new(),
        }));
        let (phase_tx, phase) = watch::channel(Phase::Starting);
        let produce = produce(sources, tables, shared.clone(), phase_tx);
        let stopped = stop.clone();
        tokio::spawn(async move {
            tokio::select! {
                biased;
                () = stopped.cancelled() => {}
                () = produce => {}
            }
        });
        Ok(Arc::new(Self {
            shared,
            phase,
            stop,
        }))
    }
}

/// Follow one table, reopening its subscription in place when it fails or ends. The
/// reopened subscription's snapshot is the re-snapshot that sweeps the table. A table
/// that cannot reopen within `patience` sends its error and stops.
async fn follow_table(
    store: ReplicatedStore,
    mut rows: TableRows,
    patience: Duration,
    changes: mpsc::Sender<Result<(RowKind, TableChange), Error>>,
) {
    let table = rows.table();
    loop {
        match rows.next().await {
            Ok(change) => {
                if changes.send(Ok((table.kind(), change))).await.is_err() {
                    return;
                }
            }
            Err(error) => {
                tracing::warn!(
                    ?table,
                    error = %ployz_core::error_chain::inline(&error),
                    "runtime rows subscription dropped; reopening"
                );
                let deadline = tokio::time::Instant::now() + patience;
                rows = loop {
                    tokio::time::sleep(REOPEN_RETRY).await;
                    match store.subscribe_rows(table).await {
                        Ok(rows) => break rows,
                        Err(error) if tokio::time::Instant::now() >= deadline => {
                            let _ = changes.send(Err(error)).await;
                            return;
                        }
                        Err(error) => tracing::warn!(
                            ?table,
                            error = %ployz_core::error_chain::inline(&error),
                            "could not reopen runtime rows subscription"
                        ),
                    }
                };
            }
        }
    }
}

/// Feed the shared rows: each source's first rows, `Ready` once every source has them,
/// then each change. Runs until the producer is stopped.
async fn produce<S, SFut, T, P, PFut>(
    sources: Sources<S, T, P>,
    tables: Vec<TableRows>,
    shared: Arc<Mutex<Shared>>,
    phase: watch::Sender<Phase>,
) where
    S: Fn() -> SFut + Send + 'static,
    SFut: Future<Output = Option<RuntimeTelemetry>> + Send + 'static,
    T: Stream<Item = ()> + Send + 'static,
    P: Fn(ManagementAddress) -> PFut + Send + 'static,
    PFut: Future<Output = bool> + Send + 'static,
{
    let Sources {
        entry,
        store,
        mut machines,
        sample,
        ticks,
        probe_interval,
        reopen_patience,
        answers,
    } = sources;
    let (changes_tx, mut changes) = mpsc::channel(64);
    let mut followers = tokio::task::JoinSet::new();
    for rows in tables {
        followers.spawn(follow_table(
            store.clone(),
            rows,
            reopen_patience,
            changes_tx.clone(),
        ));
    }
    drop(changes_tx);
    let (peers_tx, peers) = watch::channel(Vec::new());
    let (heard_tx, mut heard) = watch::channel(runtime_probe::Heard::default());
    let prober = runtime_probe::probe_peers(peers, heard_tx, probe_interval, answers);
    let mut prober = std::pin::pin!(prober);
    let mut ticks = std::pin::pin!(ticks);
    let mut telemetry = sample().await;
    let mut snapshot = machines.borrow_and_update().clone();
    // Each source's rows until every source has its first, so the first snapshot is whole.
    let mut first: BTreeMap<RowKind, Vec<RowOp>> = BTreeMap::new();
    let mut ready = false;
    loop {
        let mut ops = Vec::new();
        let mut kind = None;
        tokio::select! {
            biased;
            () = &mut prober => return,
            Some(()) = ticks.next() => {
                let sampled = sample().await;
                if sampled == telemetry {
                    continue;
                }
                telemetry = sampled;
                kind = Some(RowKind::Machine);
            }
            Ok(()) = heard.changed() => kind = Some(RowKind::Machine),
            changed = machines.changed() => {
                if changed.is_err() {
                    phase.send_replace(Phase::Failed(Status::unavailable(
                        "the Machine view stopped",
                    )));
                    return;
                }
                snapshot = machines.borrow_and_update().clone();
                kind = Some(RowKind::Machine);
            }
            change = changes.recv() => {
                let (table, change) = match change {
                    Some(Ok(change)) => change,
                    Some(Err(error)) => {
                        phase.send_replace(Phase::Failed(ployz_core::caused_status(
                            tonic::Code::Unavailable,
                            &error,
                        )));
                        return;
                    }
                    None => {
                        phase.send_replace(Phase::Failed(Status::unavailable(
                            "Runtime changes store subscriptions ended",
                        )));
                        return;
                    }
                };
                if ready {
                    let shared = shared.lock().expect("runtime rows lock");
                    ops = table_ops(shared.rows.view(), table, change);
                } else {
                    match change {
                        TableChange::Snapshot(rows) => {
                            first.insert(table, rows);
                        }
                        TableChange::Row(op) => first.entry(table).or_default().push(op),
                    }
                }
            }
        }
        if (kind == Some(RowKind::Machine) || !ready)
            && let Some(snapshot) = &snapshot
        {
            let heard = heard.borrow_and_update().clone();
            let opened = if ready {
                opened_approvals(
                    shared
                        .lock()
                        .expect("runtime rows lock")
                        .rows
                        .view()
                        .machines(),
                )
            } else {
                opened_approvals(
                    first
                        .get(&RowKind::Machine)
                        .into_iter()
                        .flatten()
                        .filter_map(|op| {
                            if let RowOp::Put(Row::Machine(row)) = op {
                                Some(row)
                            } else {
                                None
                            }
                        }),
                )
            };
            let (rows, probed) =
                machine_rows(snapshot, &entry, telemetry.as_ref(), &heard, &opened);
            peers_tx.send_if_modified(|current| {
                let changed = *current != probed;
                if changed {
                    *current = probed;
                }
                changed
            });
            if ready {
                let shared = shared.lock().expect("runtime rows lock");
                let listed = TableChange::listed(&rows);
                ops.extend(rows);
                ops.extend(shared.rows.view().unlisted(RowKind::Machine, &listed));
            } else {
                first.insert(RowKind::Machine, rows);
            }
        }
        let mut shared = shared.lock().expect("runtime rows lock");
        if ready {
            shared.publish(ops);
            continue;
        }
        if first.len() == RowTable::ALL.len() + 1 {
            let at = now();
            let entry = shared.entry;
            let opened = [
                RuntimeChange::Snapshot { entry },
                RuntimeChange::Rows {
                    ops: std::mem::take(&mut first).into_values().flatten().collect(),
                    at: at.clone(),
                },
                RuntimeChange::Ready,
            ]
            .into_iter()
            .try_for_each(|change| shared.rows.apply(change).map(drop));
            if let Err(error) = opened {
                phase.send_replace(Phase::Failed(Status::internal(error.to_string())));
                return;
            }
            shared.at = at;
            ready = true;
            phase.send_replace(Phase::Ready);
        }
    }
}

/// The ops one table's change makes to `view`: a snapshot's rows and a delete for each
/// key of the table it no longer lists, or the one row's op.
fn table_ops(view: &ployz_core::RuntimeView, kind: RowKind, change: TableChange) -> Vec<RowOp> {
    match change {
        TableChange::Snapshot(mut rows) => {
            let listed = TableChange::listed(&rows);
            rows.extend(view.unlisted(kind, &listed));
            rows
        }
        TableChange::Row(op) => vec![op],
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
    let mut phase = producer.phase.clone();
    let started = phase
        .wait_for(|phase| !matches!(phase, Phase::Starting))
        .await
        .map(|phase| phase.clone());
    match started {
        Ok(Phase::Ready) => {}
        Ok(Phase::Failed(status)) => {
            let _ = sender.send(Err(status)).await;
            return;
        }
        Ok(Phase::Starting) | Err(_) => {
            let _ = sender
                .send(Err(Status::unavailable("Runtime changes stopped")))
                .await;
            return;
        }
    }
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
            changed = phase.changed() => {
                let failed = match changed {
                    Ok(()) => match &*phase.borrow_and_update() {
                        Phase::Failed(status) => Some(status.clone()),
                        Phase::Starting | Phase::Ready => None,
                    },
                    Err(_) => Some(Status::unavailable("Runtime changes stopped")),
                };
                if let Some(status) = failed {
                    let _ = sender.send(Err(status)).await;
                    return;
                }
            }
            () = outbox.wake.notified() => {}
        }
        let ops = outbox.waiting.lock().expect("outbox lock").take();
        if ops.is_empty() {
            continue;
        }
        let at = producer
            .shared
            .lock()
            .expect("runtime rows lock")
            .at
            .clone();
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

/// A stream on a fresh producer whose Machine view holds `machines` for as long as the
/// returned sender lives, with no telemetry and no probes.
#[cfg(test)]
pub(crate) async fn open_fixed(
    store: ReplicatedStore,
    entry: MachineId,
    machines: Vec<Machine>,
) -> Result<(RuntimeChangesStream, watch::Sender<MachinesSnapshot>), Error> {
    let (view, machines) = watch::channel(Some(Arc::new(crate::corrosion::ViewedMachines::new(
        ReplicatedObservations {
            observations: machines,
            incomplete_ids: Vec::new(),
        },
    ))));
    let producer = Producer::start(
        Sources {
            entry,
            store,
            machines,
            sample: || async { None },
            ticks: futures_util::stream::pending(),
            probe_interval: Duration::from_secs(3600),
            reopen_patience: REOPEN_PATIENCE,
            answers: |_| async { true },
        },
        CancellationToken::new(),
    )
    .await?;
    Ok((serve(producer, RuntimeChangesRequest::default()), view))
}

fn now() -> String {
    DateTime::<Utc>::from(SystemTime::now()).to_rfc3339_opts(SecondsFormat::Secs, true)
}

#[cfg(test)]
#[path = "runtime_changes_tests.rs"]
mod tests;
