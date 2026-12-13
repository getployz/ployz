use std::{
    collections::BTreeSet,
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex, Weak},
    time::{Duration, SystemTime},
};

use chrono::{DateTime, SecondsFormat, Utc};
use futures_util::{Stream, StreamExt};
use ployz_core::{
    Heard, Machine, MachineId, MachineRow, ManagementAddress, OpaquePayload, Row, RowKind, RowOp,
    RuntimeChange, RuntimeChangesRequest, RuntimeOutbox, RuntimeView, synthesize_membership,
};
use tokio::sync::{Notify, mpsc, watch};
use tokio_stream::wrappers::ReceiverStream;
use tokio_util::sync::CancellationToken;
use tonic::Status;

use crate::{
    corrosion::{
        Error, MachineView, MachinesSnapshot, MembershipStates, ReplicatedObservations,
        ReplicatedStore, RowTable, TableChange, TableRows,
    },
    machine::LocalMachine,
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
                        async move { local.membership_states().await.unwrap_or_default() }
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

pub(crate) struct Sources<S, T, P> {
    pub(crate) entry: MachineId,
    pub(crate) store: ReplicatedStore,
    pub(crate) machines: watch::Receiver<MachinesSnapshot>,
    pub(crate) sample: S,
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

struct Shared {
    entry: MachineId,
    rows: RuntimeView,
    /// When the producer applied the newest op that changed a row.
    at: String,
    outboxes: Vec<Weak<Outbox>>,
}

impl Shared {
    fn accept(&mut self, kind: RowKind, change: TableChange, starting: bool) {
        let ops = match change {
            TableChange::Row(op) => vec![op],
            TableChange::Snapshot(mut rows) if starting => {
                let mut reset = self.rows.unlisted(kind, &BTreeSet::new());
                reset.append(&mut rows);
                reset
            }
            TableChange::Snapshot(mut rows) => {
                let listed = TableChange::listed(&rows);
                rows.extend(self.rows.unlisted(kind, &listed));
                rows
            }
        };
        let changed = self.rows.update(ops);
        if changed.is_empty() {
            return;
        }
        self.at = now();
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
        SFut: Future<Output = MembershipStates> + Send + 'static,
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
            rows: RuntimeView::default(),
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
    SFut: Future<Output = MembershipStates> + Send + 'static,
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
    let mut missing = BTreeSet::from([RowKind::Machine]);
    missing.extend(RowTable::ALL.map(RowTable::kind));
    loop {
        let change = tokio::select! {
            biased;
            () = &mut prober => return,
            Some(()) = ticks.next() => {
                let sampled = sample().await;
                if sampled == telemetry {
                    continue;
                }
                telemetry = sampled;
                None
            }
            Ok(()) = heard.changed() => None,
            changed = machines.changed() => {
                if changed.is_err() {
                    phase.send_replace(Phase::Failed(Status::unavailable(
                        "the Machine view stopped",
                    )));
                    return;
                }
                snapshot = machines.borrow_and_update().clone();
                None
            }
            change = changes.recv() => {
                match change {
                    Some(Ok(change)) => Some(change),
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
                }
            }
        };
        let mut shared = shared.lock().expect("runtime rows lock");
        let starting = !missing.is_empty();
        let refresh_machines = change.is_none() || starting;
        if let Some((kind, change)) = change {
            shared.accept(kind, change, starting);
            missing.remove(&kind);
        }
        if refresh_machines && let Some(snapshot) = &snapshot {
            let (rows, probed) = machine_rows(
                snapshot,
                &entry,
                &telemetry,
                &heard.borrow_and_update(),
                &shared.rows,
            );
            peers_tx.send_if_modified(|current| {
                if *current == probed {
                    return false;
                }
                *current = probed;
                true
            });
            shared.accept(RowKind::Machine, TableChange::Snapshot(rows), starting);
            missing.remove(&RowKind::Machine);
        }
        if starting && missing.is_empty() {
            shared.at = now();
            phase.send_replace(Phase::Ready);
        }
    }
}

fn machine_rows(
    snapshot: &ReplicatedObservations<Machine, MachineId>,
    entry: &MachineId,
    telemetry: &MembershipStates,
    heard: &runtime_probe::Heard,
    previous: &RuntimeView,
) -> (Vec<RowOp>, Vec<(MachineId, ManagementAddress)>) {
    let observed = synthesize_membership(snapshot.observations.clone(), entry, telemetry);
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
        let joined_at = match previous.machine(&id) {
            Some(row) if row.machine.join_approval == observation.machine.join_approval => {
                row.joined_at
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
        (shared.entry, shared.rows.snapshot_ops(), shared.at.clone())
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
        let (ops, at) = {
            let shared = producer.shared.lock().expect("runtime rows lock");
            let ops = outbox
                .waiting
                .lock()
                .expect("outbox lock")
                .take(&shared.rows);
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
            sample: || async { MembershipStates::new() },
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
