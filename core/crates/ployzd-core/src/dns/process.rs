use std::{
    fs, io,
    net::SocketAddrV4,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use futures_util::StreamExt;
use hickory_server::Server;
use ployz_core::MachineId;
use tokio::{
    signal::unix::{SignalKind, signal},
    time::Instant,
};
use tokio_stream::wrappers::IntervalStream;
use tokio_util::sync::CancellationToken;

use super::{
    forward::{Handler, Upstreams, run_server},
    listeners::{Keeper, Listeners, SystemdKeeper, adopt, names},
    machines::MachineAddresses,
    projection::{Answers, ProjectionInputs, Snapshot},
    service::{Probe, Successor},
    spec::{CorrosionEndpoint, DnsSpec, FileStamp, SpecFile},
};
use crate::{
    backoff::Doubling,
    corrosion::{
        AdminClient, ApiClient, Error as CorrosionError, REFRESH_INTERVAL, ReplicatedStore,
        Subscription,
    },
    runtime_unit::process_identity::{Identity, InstalledExe},
};

/// Exit status for "the installed binary cannot serve DNS; port 53 was handed
/// back". The unit has `RestartPreventExitStatus=78` and `SuccessExitStatus=78`,
/// so systemd neither restarts the process nor reports a failure.
pub const ABDICATED: u8 = 78;

/// How often membership is sampled, which is how soon a Down peer leaves the answers.
const MEMBERSHIP_TICK: Duration = Duration::from_secs(3);
/// How often the spec, the token, the installed binary and resolv.conf are stat'ed.
const FILES_TICK: Duration = Duration::from_secs(5);
const BATCH_QUIET: Duration = Duration::from_millis(50);
const BATCH_LIMIT: Duration = Duration::from_millis(500);
const BACKOFF_MIN: Duration = Duration::from_millis(250);
const BACKOFF_MAX: Duration = Duration::from_secs(2);

/// Why the process ended. `main.rs` maps it to an exit status.
#[derive(Debug, PartialEq, Eq)]
pub enum DnsExit {
    /// SIGTERM or SIGINT. The sockets stay in the fd store.
    Stopped,
    /// The published spec differs from the one this process serves, or vanished.
    SpecChanged,
    /// The binary installed at this process's path fails `dns --probe`. The
    /// sockets were forgotten so the next owner of port 53 can bind.
    Abdicated,
}

/// Serve Internal DNS for whatever `{run_dir}/dns.json` says until a signal
/// arrives or the spec changes.
///
/// # Errors
///
/// Returns an I/O error only for failures a restart can fix: inherited-fd
/// classification, an unreadable spec, a poisoned lock, or the DNS server
/// itself failing. Corrosion being down, the token being missing, and port 53
/// being busy are retried in-process with a status line.
pub async fn serve(run_dir: &Path) -> io::Result<DnsExit> {
    let shutdown = CancellationToken::new();
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    let signalled = shutdown.clone();
    tokio::spawn(async move {
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = terminate.recv() => {}
        }
        signalled.cancel();
    });
    serve_with(
        Fixture {
            spec: SpecFile::in_run_dir(run_dir),
            keeper: &SystemdKeeper,
            resolv_conf: PathBuf::from("/etc/resolv.conf"),
            exe: InstalledExe::current()?,
            membership: MEMBERSHIP_TICK,
            files: FILES_TICK,
            refresh: REFRESH_INTERVAL,
            backoff: Doubling::between(BACKOFF_MIN, BACKOFF_MAX),
        },
        shutdown,
    )
    .await
}

pub(crate) struct Fixture<'a> {
    pub(crate) spec: SpecFile,
    pub(crate) keeper: &'a dyn Keeper,
    pub(crate) resolv_conf: PathBuf,
    pub(crate) exe: InstalledExe,
    pub(crate) membership: Duration,
    pub(crate) files: Duration,
    pub(crate) refresh: Duration,
    pub(crate) backoff: Doubling,
}

pub(crate) async fn serve_with(
    fixture: Fixture<'_>,
    shutdown: CancellationToken,
) -> io::Result<DnsExit> {
    let inherited = fixture.keeper.inherited()?;
    let spec = fixture.spec.read().unwrap_or_else(|error| {
        eprintln!("Internal DNS stays idle until its spec is readable: {error}");
        None
    });
    let Some(spec) = spec else {
        fixture.keeper.forget(&names(&inherited))?;
        drop(inherited);
        fixture.keeper.ready("idle")?;
        return idle_until_spec(&fixture, &shutdown).await;
    };
    let spec_stamp = fixture.spec.stamp();
    let adopted = adopt(inherited, spec.listen);
    fixture.keeper.forget(&names(&adopted.stale))?;
    // A rejected half pair still holds the address; the rebind below needs it released.
    drop(adopted.stale);
    let listeners = match adopted.listeners {
        Some(listeners) => listeners,
        None => match bind_until_free(spec.listen, &fixture, &shutdown).await? {
            Some(listeners) => listeners,
            None => return Ok(DnsExit::Stopped),
        },
    };
    fixture.keeper.keep(&listeners)?;
    fixture.keeper.ready("loading")?;

    let upstreams = Upstreams::of(&spec.upstreams, &fixture.resolv_conf, *spec.listen.ip());
    let tick = Tick {
        files: Arc::new(Mutex::new(Files {
            spec: fixture.spec.clone(),
            spec_stamp,
            current: spec.clone(),
            exe: fixture.exe,
            upstreams: upstreams.clone(),
        })),
        every: fixture.files,
    };
    let mut session = Session::new(
        spec.machine,
        spec.corrosion.clone(),
        fixture.backoff,
        fixture.refresh,
    );
    let (answers, connection) = tokio::select! {
        loaded = session.first_load(spec.local_subnet, fixture.keeper, &shutdown) => match loaded? {
            Some(loaded) => loaded,
            None => return Ok(DnsExit::Stopped),
        },
        exit = tick.until_exit(fixture.keeper, &listeners) => return Ok(exit),
    };

    let handler = Handler::new(answers.clone(), upstreams);
    let in_flight = handler.in_flight();
    let mut server = Server::new(handler);
    listeners.register(&mut server)?;
    fixture.keeper.status(&format!("serving {}", spec.listen))?;

    let serving = shutdown.child_token();
    let server = run_server(
        server,
        in_flight,
        listeners.listen().into(),
        serving.clone(),
    );
    tokio::pin!(server);
    let exit = tokio::select! {
        served = &mut server => return served.map(|()| DnsExit::Stopped),
        followed = session.follow(&answers, connection, (fixture.membership, fixture.files), fixture.keeper, &shutdown) => {
            followed?;
            DnsExit::Stopped
        }
        exit = tick.until_exit(fixture.keeper, &listeners) => exit,
    };
    serving.cancel();
    server.await?;
    Ok(exit)
}

struct Session {
    endpoint: CorrosionEndpoint,
    inputs: ProjectionInputs,
    backoff: Doubling,
    refresh: Duration,
}

struct Connection {
    replicated: ReplicatedStore,
    changes: Subscription,
    /// Names kept signed, which can arrive with no Container change: a name whose
    /// signed copy was made and removed between two of its Machine's scans.
    kept: Subscription,
    machines: MachineAddresses,
    admin: AdminClient,
    token: String,
    /// The token file's stamp when `token` was read; the file is re-read only once it moves.
    token_stamp: Option<FileStamp>,
    view_shutdown: CancellationToken,
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.view_shutdown.cancel();
    }
}

enum Attempt {
    NoToken,
    Corrosion(CorrosionError),
}

impl From<CorrosionError> for Attempt {
    fn from(error: CorrosionError) -> Self {
        Self::Corrosion(error)
    }
}

impl Session {
    fn new(
        machine: MachineId,
        endpoint: CorrosionEndpoint,
        backoff: Doubling,
        refresh: Duration,
    ) -> Self {
        Self {
            endpoint,
            inputs: ProjectionInputs::new(machine),
            backoff,
            refresh,
        }
    }

    async fn first_load(
        &mut self,
        local_subnet: ipnet::Ipv4Net,
        keeper: &dyn Keeper,
        shutdown: &CancellationToken,
    ) -> io::Result<Option<(Answers, Connection)>> {
        loop {
            match self.connect().await {
                Ok((connection, snapshot)) => {
                    self.inputs.load(snapshot);
                    let answers = Answers::loaded(self.inputs.build(), local_subnet);
                    return Ok(Some((answers, connection)));
                }
                Err(Attempt::NoToken) => keeper.status("waiting for the Corrosion token")?,
                Err(Attempt::Corrosion(error)) => {
                    keeper.status("loading: Corrosion unavailable")?;
                    eprintln!(
                        "Internal DNS cannot load from Corrosion yet: {error}",
                        error = ployz_core::error_chain::inline(&error),
                    );
                }
            }
            if !self.pause(shutdown).await {
                return Ok(None);
            }
        }
    }

    async fn follow(
        &mut self,
        answers: &Answers,
        mut connection: Connection,
        ticks: (Duration, Duration),
        keeper: &dyn Keeper,
        shutdown: &CancellationToken,
    ) -> io::Result<()> {
        loop {
            match watch_projection(
                &mut connection,
                answers,
                &mut self.inputs,
                &self.endpoint.token_file,
                ticks,
                self.refresh,
                shutdown,
            )
            .await?
            {
                Watched::Shutdown => return Ok(()),
                Watched::Lost(lost) => {
                    keeper.status("reconnecting to Corrosion")?;
                    eprintln!("Internal DNS keeps its last answers while reconnecting: {lost}");
                }
            }
            drop(connection);
            connection = loop {
                if !self.pause(shutdown).await {
                    return Ok(());
                }
                match self.connect().await {
                    Ok((connection, snapshot)) => {
                        self.inputs.load(snapshot);
                        answers.replace(self.inputs.build())?;
                        keeper.status("serving after reconnecting to Corrosion")?;
                        self.backoff.reset();
                        break connection;
                    }
                    Err(Attempt::NoToken) => {
                        keeper.status("reconnecting: waiting for the Corrosion token")?;
                    }
                    Err(Attempt::Corrosion(_)) => {}
                }
            };
        }
    }

    async fn connect(&self) -> Result<(Connection, Snapshot), Attempt> {
        let token_stamp = FileStamp::of(&self.endpoint.token_file);
        let token = read_token(&self.endpoint.token_file).map_err(|_| Attempt::NoToken)?;
        let replicated = ReplicatedStore::new(ApiClient::new(self.endpoint.api, &token)?);
        let (changes, kept, snapshot) = subscribe_then_snapshot(&replicated).await?;
        let view_shutdown = CancellationToken::new();
        let machines =
            MachineAddresses::start(replicated.clone(), self.refresh, view_shutdown.clone());
        let admin = AdminClient::new(&self.endpoint.admin_socket);
        Ok((
            Connection {
                replicated,
                changes,
                kept,
                machines,
                admin,
                token,
                token_stamp,
                view_shutdown,
            },
            snapshot,
        ))
    }

    async fn pause(&mut self, shutdown: &CancellationToken) -> bool {
        tokio::select! {
            () = tokio::time::sleep(self.backoff.take()) => true,
            () = shutdown.cancelled() => false,
        }
    }
}

async fn subscribe_then_snapshot(
    replicated: &ReplicatedStore,
) -> Result<(Subscription, Subscription, Snapshot), CorrosionError> {
    let changes = replicated.subscribe_container_changes().await?;
    let kept = replicated.subscribe_signed_service_changes().await?;
    let snapshot = load_snapshot(replicated).await?;
    Ok((changes, kept, snapshot))
}

async fn load_snapshot(replicated: &ReplicatedStore) -> Result<Snapshot, CorrosionError> {
    // Names first: a signed copy that arrives after them is kept by its own observation.
    let kept = replicated.signed_services().await?;
    let containers = replicated.containers().await?;
    let cluster = replicated.cluster_name().await.unwrap_or_else(|error| {
        eprintln!(
            "Internal DNS answers no Cluster alias: {error}",
            error = ployz_core::error_chain::inline(&error),
        );
        None
    });
    Ok(Snapshot {
        observations: containers.observations,
        incomplete: containers.incomplete_ids.into_iter().collect(),
        cluster,
        kept,
    })
}

fn read_token(path: &Path) -> io::Result<String> {
    Ok(fs::read_to_string(path)?.trim().to_owned())
}

enum Watched {
    Shutdown,
    Lost(Lost),
}

#[derive(Debug, thiserror::Error)]
enum Lost {
    #[error("subscription ended: {0}")]
    Stream(CorrosionError),
    #[error("the Corrosion token changed")]
    TokenRotated,
}

async fn watch_projection(
    connection: &mut Connection,
    answers: &Answers,
    inputs: &mut ProjectionInputs,
    token_file: &Path,
    (membership_every, files_every): (Duration, Duration),
    refresh_every: Duration,
    shutdown: &CancellationToken,
) -> io::Result<Watched> {
    let Connection {
        replicated,
        changes,
        kept,
        machines,
        admin,
        token,
        token_stamp,
        ..
    } = connection;
    let local_id = inputs.reach.local_id();
    let mut files =
        tokio::time::interval_at(tokio::time::Instant::now() + files_every, files_every);
    files.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut interval = tokio::time::interval_at(
        tokio::time::Instant::now() + membership_every,
        membership_every,
    );
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    // `Then` retains an in-flight membership read when another select branch wins, so slow
    // membership I/O never delays Container-change withdrawal.
    let machines: &MachineAddresses = machines;
    let membership = IntervalStream::new(interval).then(|_| machines.load_down(admin, &local_id));
    tokio::pin!(membership);
    let replicated: &ReplicatedStore = replicated;
    // A quiet subscription and a stalled one look alike, so the snapshot is
    // re-read even without a change, and a re-snapshot still open is a lost stream.
    // Like membership, the re-read stays in flight while other branches run, so it
    // may land after newer facts. `epoch` advances on every change notification
    // and every applied reload; a re-read applies only if it hasn't moved since the
    // re-read started, so it can never undo a newer reload or clear a newer retry.
    let epoch = AtomicU64::new(0);
    let mut refresh =
        tokio::time::interval_at(tokio::time::Instant::now() + refresh_every, refresh_every);
    refresh.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let refreshes = IntervalStream::new(refresh).then(|_| {
        let started = epoch.load(Ordering::Relaxed);
        async move { (started, load_snapshot(replicated).await) }
    });
    tokio::pin!(refreshes);
    let mut reread = Reread::Nothing;
    loop {
        let due = match reread {
            Reread::Batch { due, .. } => Some(due),
            Reread::Nothing | Reread::Retry => None,
        };
        let rebuild = tokio::select! {
            biased;
            () = shutdown.cancelled() => return Ok(Watched::Shutdown),
            () = tokio::time::sleep_until(due.unwrap_or_else(Instant::now)), if due.is_some() => {
                let reloaded = reload_snapshot(replicated, inputs, &epoch).await;
                reread = if reloaded { Reread::Nothing } else { Reread::Retry };
                reloaded
            }
            Some((started, loaded)) = refreshes.next() => {
                if changes.stalled() || kept.stalled() {
                    return Ok(Watched::Lost(Lost::Stream(CorrosionError::SnapshotStalled)));
                }
                match loaded {
                    // An unchanged re-read keeps the answers, and their rotation, as they are.
                    Ok(snapshot) if started == epoch.load(Ordering::Relaxed) => {
                        reread = Reread::Nothing;
                        inputs.load(snapshot)
                    }
                    Ok(_) => false,
                    // A failed re-read waits for the next one rather than for every tick.
                    Err(error) => {
                        eprintln!(
                            "failed to re-read the DNS projection: {error}",
                            error = ployz_core::error_chain::inline(&error),
                        );
                        false
                    }
                }
            }
            _ = files.tick() => {
                let (path, seen, token) = (token_file.to_owned(), *token_stamp, token.clone());
                let (stamp, rotated) = blocking(move || {
                    let stamp = FileStamp::of(&path);
                    let rotated = stamp != seen
                        && read_token(&path).is_ok_and(|current| current != token);
                    (stamp, rotated)
                })
                .await;
                if rotated {
                    return Ok(Watched::Lost(Lost::TokenRotated));
                }
                *token_stamp = stamp;
                false
            }
            Some(result) = membership.next() => {
                let membership = inputs.reach.update_down(result);
                let retried = matches!(reread, Reread::Retry)
                    && reload_snapshot(replicated, inputs, &epoch).await;
                if retried {
                    reread = Reread::Nothing;
                }
                membership || retried
            }
            changed = kept.changed() => {
                if let Err(error) = changed {
                    return Ok(Watched::Lost(Lost::Stream(error)));
                }
                epoch.fetch_add(1, Ordering::Relaxed);
                let reloaded = reload_snapshot(replicated, inputs, &epoch).await;
                reread = if reloaded { Reread::Nothing } else { Reread::Retry };
                reloaded
            }
            changed = changes.changed() => {
                if let Err(error) = changed {
                    return Ok(Watched::Lost(Lost::Stream(error)));
                }
                epoch.fetch_add(1, Ordering::Relaxed);
                let now = Instant::now();
                let limit = match reread {
                    Reread::Batch { limit, .. } => limit,
                    Reread::Nothing | Reread::Retry => now + BATCH_LIMIT,
                };
                reread = Reread::Batch {
                    due: (now + BATCH_QUIET).min(limit),
                    limit,
                };
                false
            }
        };
        if rebuild {
            answers.replace(inputs.build())?;
        }
    }
}

#[derive(Clone, Copy)]
enum Reread {
    Nothing,
    Batch { due: Instant, limit: Instant },
    Retry,
}

async fn reload_snapshot(
    replicated: &ReplicatedStore,
    inputs: &mut ProjectionInputs,
    epoch: &AtomicU64,
) -> bool {
    match load_snapshot(replicated).await {
        Ok(snapshot) => {
            inputs.load(snapshot);
            epoch.fetch_add(1, Ordering::Relaxed);
            true
        }
        Err(error) => {
            eprintln!(
                "failed to rebuild the DNS projection; retrying on the next tick: {error}",
                error = ployz_core::error_chain::inline(&error),
            );
            false
        }
    }
}

/// The files the process follows. They are stat'ed off the runtime, and read only when
/// their stamp moved.
struct Files {
    spec: SpecFile,
    /// The stamp of the last spec read that succeeded.
    spec_stamp: Option<FileStamp>,
    current: DnsSpec,
    exe: InstalledExe,
    upstreams: Upstreams,
}

enum Checked {
    Same,
    SpecChanged,
    ExeChanged(Identity),
}

impl Files {
    fn check(&mut self) -> Checked {
        let stamp = self.spec.stamp();
        if stamp != self.spec_stamp
            && let Ok(next) = self.spec.read()
        {
            if next.as_ref() != Some(&self.current) {
                return Checked::SpecChanged;
            }
            self.spec_stamp = stamp;
        }
        self.upstreams.reload_if_changed();
        self.exe
            .changed()
            .map_or(Checked::Same, Checked::ExeChanged)
    }
}

/// Shared so a check cut short by another select branch still lands for the next one.
struct Tick {
    files: Arc<Mutex<Files>>,
    every: Duration,
}

impl Tick {
    async fn until_exit(&self, keeper: &dyn Keeper, listeners: &Listeners) -> DnsExit {
        loop {
            tokio::time::sleep(self.every).await;
            let files = Arc::clone(&self.files);
            let checked = blocking(move || lock(&files).check()).await;
            match checked {
                Checked::Same => {}
                Checked::SpecChanged => return DnsExit::SpecChanged,
                Checked::ExeChanged(identity) => {
                    let exe = lock(&self.files).exe.path().to_owned();
                    match Successor::at(&exe).probe().await {
                        Probe::CannotServe => {
                            if let Err(error) = keeper.forget(&listeners.names()) {
                                eprintln!(
                                    "failed to forget the Internal DNS sockets while abdicating: {error}"
                                );
                            }
                            return DnsExit::Abdicated;
                        }
                        Probe::Serves => lock(&self.files).exe.adopt(identity),
                        Probe::Unknown => {}
                    }
                }
            }
            keeper.ticked();
        }
    }
}

fn lock(files: &Mutex<Files>) -> std::sync::MutexGuard<'_, Files> {
    files
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Runs file work on a blocking thread, so a slow disk never holds a runtime worker.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    match tokio::task::spawn_blocking(work).await {
        Ok(done) => done,
        Err(joined) => std::panic::resume_unwind(joined.into_panic()),
    }
}

async fn idle_until_spec(
    fixture: &Fixture<'_>,
    shutdown: &CancellationToken,
) -> io::Result<DnsExit> {
    loop {
        tokio::select! {
            () = tokio::time::sleep(fixture.files) => {}
            () = shutdown.cancelled() => return Ok(DnsExit::Stopped),
        }
        let spec = fixture.spec.clone();
        if let Ok(Some(_)) = blocking(move || spec.read()).await {
            return Ok(DnsExit::SpecChanged);
        }
        fixture.keeper.ticked();
    }
}

async fn bind_until_free(
    listen: SocketAddrV4,
    fixture: &Fixture<'_>,
    shutdown: &CancellationToken,
) -> io::Result<Option<Listeners>> {
    let mut backoff = fixture.backoff;
    loop {
        match Listeners::bind(listen) {
            Ok(listeners) => return Ok(Some(listeners)),
            Err(error) if error.kind() == io::ErrorKind::AddrInUse => {
                fixture.keeper.status(&format!(
                    "waiting for port {} on {}",
                    listen.port(),
                    listen.ip()
                ))?;
            }
            Err(error) => return Err(error),
        }
        tokio::select! {
            () = tokio::time::sleep(backoff.take()) => {}
            () = shutdown.cancelled() => return Ok(None),
        }
    }
}

#[cfg(test)]
mod tests;
