//! Assemble and stream complete Runtime Watch frames from replicated observations
//! plus entry-local membership and RTT samples.

use std::{
    future::Future,
    pin::Pin,
    sync::{Arc, Weak},
    time::{Duration, SystemTime},
};

use chrono::{DateTime, SecondsFormat, Utc};
use futures_util::{Stream, StreamExt};
use ployz_core::{
    CertificateAvailability, CertificateBackoff, CertificateHost, CertificateObservation,
    ClusterRoute, ContainerId, ContainerObservation, DockerVolume, DockerVolumeId, IssuanceClock,
    Machine, MachineId, MachineObservation, ManagementAddress, MembershipObservation,
    OpaquePayload, RttStatistics, RuntimeWatchFrame, RuntimeWatchIncompleteIds,
    RuntimeWatchPayloadError, encode_runtime_watch_frame,
};
use tokio::sync::{Mutex, mpsc, watch};
use tokio_stream::wrappers::ReceiverStream;
use tonic::Status;

use crate::{
    corrosion::{CertificateRow, Error, ReplicatedObservations, ReplicatedStore, RuntimeTable},
    logs::RpcStream,
    machine::{LocalMachine, RuntimeWatchTelemetry},
    network::PathBook,
};

/// How often Watch samples membership and RTT from the local admin socket.
const TELEMETRY_SAMPLE_INTERVAL: Duration = Duration::from_secs(1);
/// An RTT median that moves by no more than this, or by no more than a fifth of the one
/// last sent, is the same observation: the samples jitter every second.
const RTT_JITTER_NS: u64 = 1_000_000;

/// A client's complete observations, with subscription lifetime owned by the stream.
pub type RuntimeWatchStream = Pin<Box<dyn Stream<Item = Result<OpaquePayload, Status>> + Send>>;

type WatchUpdates = watch::Receiver<Option<Arc<Result<OpaquePayload, Status>>>>;

/// Shares acquisition while clients are connected; failure or the last disconnect
/// releases it so the next subscriber starts with fresh observations.
#[derive(Default)]
pub(crate) struct RuntimeWatch {
    current: Mutex<Weak<WatchUpdates>>,
}

impl RuntimeWatch {
    /// Join the shared producer, starting acquisition if none is active.
    /// Slow clients may skip superseded complete frames; each stream retains its
    /// own cancellation and receives terminal acquisition failures.
    ///
    /// # Errors
    /// Returns when the initial Corrosion subscriptions cannot be opened.
    pub(crate) async fn subscribe(
        &self,
        store: ReplicatedStore,
        local: LocalMachine,
        paths: PathBook,
        entry_id: MachineId,
    ) -> Result<RuntimeWatchStream, Error> {
        self.subscribe_with(async || {
            serve_replicated_runtime_watch(store, local, paths, entry_id).await
        })
        .await
    }

    async fn subscribe_with(
        &self,
        start: impl AsyncFnOnce() -> Result<RpcStream, Error>,
    ) -> Result<RuntimeWatchStream, Error> {
        let mut current = self.current.lock().await;
        let updates = match current.upgrade().filter(|updates| {
            // The terminal value is stored before wakeups, even while its sender lives.
            updates.has_changed().is_ok() && !matches!(updates.borrow().as_deref(), Some(Err(_)))
        }) {
            Some(updates) => updates,
            None => {
                let updates = share_watch(start().await?);
                *current = Arc::downgrade(&updates);
                updates
            }
        };
        Ok(stream_watch(updates))
    }
}

fn share_watch(mut source: RpcStream) -> Arc<WatchUpdates> {
    let (latest, updates) = watch::channel(None);
    tokio::spawn(async move {
        loop {
            let item = tokio::select! {
                biased;
                () = latest.closed() => return,
                item = source.next() => item,
            };
            let Some(item) = item else { return };
            let failed = item.is_err();
            latest.send_replace(Some(Arc::new(item)));
            if failed {
                return;
            }
        }
    });
    Arc::new(updates)
}

fn stream_watch(updates: Arc<WatchUpdates>) -> RuntimeWatchStream {
    let mut changes = updates.as_ref().clone();
    changes.mark_changed();
    Box::pin(futures_util::stream::unfold(
        (updates, changes),
        |(updates, mut changes)| async move {
            while changes.changed().await.is_ok() {
                let item = changes.borrow_and_update().clone();
                if let Some(item) = item {
                    return Some((item.as_ref().clone(), (updates, changes)));
                }
            }
            None
        },
    ))
}

/// Replicated observations used to assemble one Runtime Watch frame.
///
/// Loaded from the store. Never from live Machine RPC or Docker fan-out.
#[derive(Clone)]
pub(crate) struct RuntimeWatchSnapshot {
    pub machines: ReplicatedObservations<Machine, MachineId>,
    pub containers: ReplicatedObservations<ContainerObservation, ContainerId>,
    pub volumes: ReplicatedObservations<DockerVolume, DockerVolumeId>,
    pub certificates: ReplicatedObservations<(CertificateHost, CertificateRow), CertificateHost>,
}

/// One table's rows, re-read after its subscription woke.
pub(crate) enum TableRows {
    Machines(ReplicatedObservations<Machine, MachineId>),
    Containers(ReplicatedObservations<ContainerObservation, ContainerId>),
    Volumes(ReplicatedObservations<DockerVolume, DockerVolumeId>),
    Certificates(ReplicatedObservations<(CertificateHost, CertificateRow), CertificateHost>),
}

/// Latest entry-local membership/RTT sample used to assemble a frame.
#[derive(Clone)]
struct LatestSample {
    telemetry: Option<RuntimeWatchTelemetry>,
    observed_at: String,
}

impl RuntimeWatchSnapshot {
    /// Read Machines, Containers, Docker Volumes, and certificates from the store.
    ///
    /// # Errors
    ///
    /// Returns when a replicated row cannot be read or decoded.
    pub(crate) async fn from_store(store: &ReplicatedStore) -> Result<Self, Error> {
        Ok(Self {
            machines: store.machines().await?,
            containers: store.containers().await?,
            volumes: store.volumes().await?,
            certificates: store.certificate_rows().await?,
        })
    }

    /// Read one table from the store.
    ///
    /// # Errors
    ///
    /// Returns when a replicated row cannot be read or decoded.
    pub(crate) async fn read(
        store: &ReplicatedStore,
        table: RuntimeTable,
    ) -> Result<TableRows, Error> {
        Ok(match table {
            RuntimeTable::Machines => TableRows::Machines(store.machines().await?),
            RuntimeTable::Containers => TableRows::Containers(store.containers().await?),
            RuntimeTable::Volumes => TableRows::Volumes(store.volumes().await?),
            RuntimeTable::Certificates => TableRows::Certificates(store.certificate_rows().await?),
        })
    }

    fn replace(&mut self, rows: TableRows) {
        match rows {
            TableRows::Machines(rows) => self.machines = rows,
            TableRows::Containers(rows) => self.containers = rows,
            TableRows::Volumes(rows) => self.volumes = rows,
            TableRows::Certificates(rows) => self.certificates = rows,
        }
    }
}

/// Serve complete Runtime Watch frames from the replicated store.
///
/// Subscribes first, then yields one complete frame immediately. Later frames
/// are assembled when a table changes (after a 50 ms quiet window, re-reading only
/// that table), on each table's re-read every 30s that catches a subscription gone
/// quiet, or when a once-per-second membership/RTT sample from the local admin
/// source and the mesh echo moves. While it runs, one prober asks each
/// peer that invites RPC for a cheap read and names those that miss in a row in
/// `unanswered` and those that answered in `answered`, beside the entry itself; a
/// change in either list yields too. The first frame comes before any probe, so it
/// names every peer in neither. The notification payload is not
/// the observation. Unchanged observations do not yield, including when only
/// `observed_at` advances or an RTT only jitters. A dropped store subscription
/// reopens in place and rereads its table; a failed store read ends the stream.
/// Admin telemetry failure keeps replicated rows.
///
/// # Errors
///
/// Returns if store subscriptions cannot be opened.
pub(crate) async fn serve_replicated_runtime_watch(
    store: ReplicatedStore,
    local: LocalMachine,
    paths: PathBook,
    entry_id: MachineId,
) -> Result<RpcStream, Error> {
    let changes = store.subscribe_runtime_watch_changes().await?;
    let mut interval = tokio::time::interval_at(
        tokio::time::Instant::now() + TELEMETRY_SAMPLE_INTERVAL,
        TELEMETRY_SAMPLE_INTERVAL,
    );
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let dialer = std::sync::Arc::new(crate::runtime_watch_probe::Dialer::new(
        ployz_core::MACHINE_API_PORT,
    ));
    let reader = store.clone();
    Ok(serve_runtime_watch(
        entry_id,
        move || {
            let store = store.clone();
            async move { RuntimeWatchSnapshot::from_store(&store).await }
        },
        move |table| {
            let store = reader.clone();
            async move { RuntimeWatchSnapshot::read(&store, table).await }
        },
        move || {
            let local = local.clone();
            let paths = paths.clone();
            async move {
                LatestSample {
                    telemetry: local.runtime_watch_telemetry(&paths).await,
                    observed_at: rfc3339(SystemTime::now()),
                }
            }
        },
        changes,
        futures_util::stream::unfold(interval, |mut interval| async move {
            interval.tick().await;
            Some(((), interval))
        }),
        crate::runtime_watch_probe::PROBE_INTERVAL,
        move |address| {
            let dialer = dialer.clone();
            async move { dialer.answers(address).await }
        },
    ))
}

/// Serve complete Runtime Watch frames from replicated store reads.
///
/// Yields one complete frame immediately, then another when a store
/// notification, probe result, or telemetry sample wakes assembly and the
/// assembled observation changed. Ticks resample membership/RTT only, and
/// assemble only when the sample moved. A store wake re-reads only the table it
/// names. `observed_at` is the time of the latest membership/RTT sample and is
/// ignored when deciding whether the observation changed.
#[expect(
    clippy::too_many_arguments,
    reason = "each source is a seam the tests replace"
)]
fn serve_runtime_watch<L, Fut, R, RFut, S, SFut, C, T, P, PFut>(
    entry_id: MachineId,
    load: L,
    reload: R,
    sample: S,
    changes: C,
    ticks: T,
    probe_interval: Duration,
    answers: P,
) -> RpcStream
where
    P: Fn(ManagementAddress) -> PFut + Send + 'static,
    PFut: Future<Output = bool> + Send + 'static,
    L: Fn() -> Fut + Send + 'static,
    Fut: Future<Output = Result<RuntimeWatchSnapshot, Error>> + Send,
    R: Fn(RuntimeTable) -> RFut + Send + 'static,
    RFut: Future<Output = Result<TableRows, Error>> + Send,
    S: Fn() -> SFut + Send + 'static,
    SFut: Future<Output = LatestSample> + Send,
    C: Stream<Item = Result<RuntimeTable, Error>> + Send + 'static,
    T: Stream<Item = ()> + Send + 'static,
{
    let (sender, receiver) = mpsc::channel(8);
    let disconnected = sender.clone();
    let (peers_tx, peers) = watch::channel(Vec::new());
    let (heard_tx, mut heard) = watch::channel(crate::runtime_watch_probe::Heard::default());
    // One prober for every stream on this producer, so open watches don't multiply probes.
    let prober = crate::runtime_watch_probe::probe_peers(peers, heard_tx, probe_interval, answers);
    let producer = async move {
        let mut changes = std::pin::pin!(changes);
        let mut ticks = std::pin::pin!(ticks);
        let mut last = None;
        // The sample the last sent frame was assembled from, so a tick that only jitters
        // assembles nothing.
        let mut sent_telemetry = None;
        let (loaded, mut latest) = tokio::join!(load(), sample());
        let mut snapshot = match loaded {
            Ok(snapshot) => snapshot,
            Err(error) => {
                let _ = sender
                    .send(Err(ployz_core::rpc::caused_status(
                        tonic::Code::Unavailable,
                        &error,
                    )))
                    .await;
                return;
            }
        };
        let mut moved = true;
        loop {
            if moved {
                let mut frame = assemble_runtime_watch_frame(
                    &snapshot,
                    &entry_id,
                    latest.telemetry.as_ref(),
                    latest.observed_at.clone(),
                );
                let probed = probed_peers(&frame, &entry_id);
                let is_probed = |machine: &&MachineId| probed.iter().any(|(id, _)| id == *machine);
                {
                    let heard = heard.borrow_and_update();
                    frame.unanswered = heard.unanswered.iter().filter(is_probed).copied().collect();
                    let mut answered: Vec<MachineId> =
                        heard.answered.iter().filter(is_probed).copied().collect();
                    answered.push(entry_id);
                    answered.sort_unstable();
                    frame.answered = Some(answered);
                }
                peers_tx.send_if_modified(|current| {
                    let changed = *current != probed;
                    if changed {
                        *current = probed;
                    }
                    changed
                });
                if last
                    .as_ref()
                    .is_none_or(|previous| observation_changed(previous, &frame))
                {
                    let payload = match encode_runtime_watch_frame(&frame) {
                        Ok(payload) => payload,
                        Err(error @ RuntimeWatchPayloadError::MessageTooLarge { .. }) => {
                            let _ = sender
                                .send(Err(ployz_core::rpc::caused_status(
                                    tonic::Code::OutOfRange,
                                    &error,
                                )))
                                .await;
                            return;
                        }
                        Err(error) => {
                            let _ = sender
                                .send(Err(ployz_core::rpc::caused_status(
                                    tonic::Code::Internal,
                                    &error,
                                )))
                                .await;
                            return;
                        }
                    };
                    if sender.send(Ok(payload)).await.is_err() {
                        return;
                    }
                    last = Some(frame);
                    sent_telemetry.clone_from(&latest.telemetry);
                }
            }
            moved = tokio::select! {
                biased;
                Some(()) = ticks.next() => {
                    latest = sample().await;
                    telemetry_moved(
                        sent_telemetry.as_ref(),
                        latest.telemetry.as_ref(),
                        &snapshot.machines.observations,
                    )
                }
                Ok(()) = heard.changed() => true,
                changed = changes.next() => match changed {
                    Some(Ok(table)) => match reload(table).await {
                        Ok(rows) => {
                            snapshot.replace(rows);
                            true
                        }
                        Err(error) => {
                            let _ = sender
                                .send(Err(ployz_core::rpc::caused_status(tonic::Code::Unavailable, &error)))
                                .await;
                            return;
                        }
                    },
                    Some(Err(error)) => {
                        let _ = sender
                            .send(Err(ployz_core::rpc::caused_status(tonic::Code::Unavailable, &error)))
                            .await;
                        return;
                    }
                    None => {
                        let _ = sender
                            .send(Err(Status::unavailable(
                                "Runtime Watch store subscription ended",
                            )))
                            .await;
                        return;
                    }
                },
            };
        }
    };
    tokio::spawn(async move {
        // Dropping the last subscriber also cancels an in-flight store or telemetry read.
        tokio::select! {
            biased;
            () = disconnected.closed() => {}
            () = producer => {}
            () = prober => {}
        }
    });
    ReceiverStream::new(receiver)
}

fn observation_changed(previous: &RuntimeWatchFrame, next: &RuntimeWatchFrame) -> bool {
    let RuntimeWatchFrame {
        machines,
        containers,
        volumes,
        certificates,
        incomplete_ids,
        unanswered,
        answered,
        observed_at: _,
    } = previous;
    let RuntimeWatchFrame {
        machines: next_machines,
        containers: next_containers,
        volumes: next_volumes,
        certificates: next_certificates,
        incomplete_ids: next_incomplete_ids,
        unanswered: next_unanswered,
        answered: next_answered,
        observed_at: _,
    } = next;
    machines.len() != next_machines.len()
        || machines
            .iter()
            .zip(next_machines)
            .any(|(machine, next)| machine_changed(machine, next))
        || containers != next_containers
        || volumes != next_volumes
        || certificates != next_certificates
        || incomplete_ids != next_incomplete_ids
        || unanswered != next_unanswered
        || answered != next_answered
}

fn machine_changed(previous: &MachineObservation, next: &MachineObservation) -> bool {
    let MachineObservation {
        machine,
        membership,
        membership_evidence,
        storage,
        selected_endpoint,
        rtt,
        path,
        wireguard,
    } = previous;
    machine != &next.machine
        || membership != &next.membership
        || membership_evidence != &next.membership_evidence
        || storage != &next.storage
        || selected_endpoint != &next.selected_endpoint
        || path != &next.path
        || wireguard != &next.wireguard
        || rtt_moved(rtt.as_ref(), next.rtt.as_ref())
}

/// Whether a new sample would assemble Machines that differ from the last sent frame's.
fn telemetry_moved(
    sent: Option<&RuntimeWatchTelemetry>,
    next: Option<&RuntimeWatchTelemetry>,
    machines: &[Machine],
) -> bool {
    let (Some(sent), Some(next)) = (sent, next) else {
        return sent.is_some() != next.is_some();
    };
    if sent.states != next.states || sent.selected_endpoints != next.selected_endpoints {
        return true;
    }
    let (sent, next) = (sent.rtts(machines), next.rtts(machines));
    machines
        .iter()
        .any(|machine| rtt_moved(sent.get(&machine.id), next.get(&machine.id)))
}

fn rtt_moved(sent: Option<&RttStatistics>, next: Option<&RttStatistics>) -> bool {
    match (sent, next) {
        (Some(sent), Some(next)) => {
            sent.median_ns.abs_diff(next.median_ns) > RTT_JITTER_NS.max(sent.median_ns / 5)
        }
        (sent, next) => sent.is_some() != next.is_some(),
    }
}

/// The peers the entry would call: every Machine but itself whose membership invites RPC.
/// One that doesn't already reads down, so it needs no probe.
fn probed_peers(
    frame: &RuntimeWatchFrame,
    entry_id: &MachineId,
) -> Vec<(MachineId, ManagementAddress)> {
    frame
        .machines
        .iter()
        .filter(|observed| &observed.machine.id != entry_id && observed.invites_rpc())
        .map(|observed| (observed.machine.id, observed.machine.management_address()))
        .collect()
}

/// Assemble one complete Runtime Watch frame.
///
/// Services can be derived from the replicated Containers. Certificate Material,
/// HTTP-01 challenge bytes, Management Capabilities, and Pairing
/// credentials are not copied onto the frame. Incomplete IDs are preserved as IDs.
///
/// When `telemetry` is `None`, replicated Machine rows stay and membership is unknown
/// except the entry Machine, which is Up, with no selected endpoint or RTT.
#[must_use]
pub(crate) fn assemble_runtime_watch_frame(
    snapshot: &RuntimeWatchSnapshot,
    entry_id: &MachineId,
    telemetry: Option<&RuntimeWatchTelemetry>,
    observed_at: String,
) -> RuntimeWatchFrame {
    let machines = snapshot.machines.observations.clone();
    let machines = match telemetry {
        Some(telemetry) => telemetry.overlay(machines, entry_id),
        None => unavailable_machine_observations(machines, entry_id),
    };
    let mut containers = snapshot.containers.observations.clone();
    containers.sort_by_key(|container| container.container_id);
    let certificates = snapshot
        .certificates
        .observations
        .iter()
        .map(|(hostname, row)| redact_certificate(hostname.clone(), row))
        .collect();
    RuntimeWatchFrame {
        machines,
        containers,
        volumes: snapshot.volumes.observations.clone(),
        certificates,
        incomplete_ids: RuntimeWatchIncompleteIds {
            machines: snapshot.machines.incomplete_ids.clone(),
            containers: snapshot.containers.incomplete_ids.clone(),
            volumes: snapshot.volumes.incomplete_ids.clone(),
            certificates: snapshot.certificates.incomplete_ids.clone(),
        },
        unanswered: Vec::new(),
        answered: None,
        observed_at,
    }
}

fn unavailable_machine_observations(
    machines: Vec<Machine>,
    entry_id: &MachineId,
) -> Vec<MachineObservation> {
    machines
        .into_iter()
        .map(|machine| {
            let membership = if &machine.id == entry_id {
                MembershipObservation::Up
            } else {
                MembershipObservation::Unknown
            };
            MachineObservation::new(machine, membership)
        })
        .collect()
}

fn redact_certificate(hostname: CertificateHost, row: &CertificateRow) -> CertificateObservation {
    let backoff = row.clock().map(certificate_backoff);
    let status = if row.material().is_some() {
        CertificateAvailability::Available
    } else if row.challenge().is_some() {
        CertificateAvailability::Pending
    } else if backoff.is_some() || row.last_error().is_some() {
        CertificateAvailability::Failure
    } else {
        CertificateAvailability::Unknown
    };
    CertificateObservation {
        hostname,
        status,
        last_error: row.last_error().map(str::to_owned),
        backoff,
        via_proxy: row.route() == Some(ClusterRoute::ViaProxy),
    }
}

fn certificate_backoff(clock: IssuanceClock) -> CertificateBackoff {
    CertificateBackoff {
        failure_kind: clock.last_failure().into(),
        next_attempt_at: rfc3339(clock.next_attempt_at()),
        failures: clock.failures(),
    }
}

fn rfc3339(time: SystemTime) -> String {
    DateTime::<Utc>::from(time).to_rfc3339_opts(SecondsFormat::Secs, true)
}

#[cfg(test)]
#[path = "runtime_watch_tests.rs"]
mod tests;
