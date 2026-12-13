use std::{
    io,
    net::SocketAddrV4,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use tokio::signal::unix::{SignalKind, signal};
use tokio_util::sync::CancellationToken;

use super::{
    forward::{Handler, Upstreams, run_server},
    listeners::{Keeper, Listeners, SystemdKeeper, adopt, names},
    projection::{Answers, ProjectionInputs, Snapshot},
    service::{Probe, Successor},
    spec::{DnsSpec, FileStamp, SpecFile},
};
use crate::{
    backoff::Doubling,
    corrosion::{AdminClient, ApiClient, Error as CorrosionError, ReplicatedStore},
    runtime_unit::process_identity::{Identity, InstalledExe},
};

/// Exit status for "the installed binary cannot serve DNS; port 53 was handed
/// back". The unit has `RestartPreventExitStatus = 78` and `SuccessExitStatus = 78`,
/// so systemd neither restarts the process nor reports a failure.
pub const ABDICATED: u8 = 78;

/// How soon a Down peer leaves the answers.
const MEMBERSHIP_TICK: Duration = Duration::from_secs(3);
const FILES_TICK: Duration = Duration::from_secs(5);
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
/// itself failing. Port 53 being busy is retried in-process.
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
            backoff: Doubling::between(BACKOFF_MIN, BACKOFF_MAX),
            #[cfg(test)]
            store: None,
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
    pub(crate) backoff: Doubling,
    #[cfg(test)]
    store: Option<ReplicatedStore>,
}

pub(crate) async fn serve_with(
    fixture: Fixture<'_>,
    shutdown: CancellationToken,
) -> io::Result<DnsExit> {
    let inherited = fixture.keeper.inherited()?;
    let spec_stamp = fixture.spec.stamp();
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

    let open = || ApiClient::open(&spec.mesh.dir, spec.machine).map(ReplicatedStore::new);
    #[cfg(test)]
    let open = || fixture.store.clone().map_or_else(open, Ok);
    let load = async {
        let store = open()?;
        let mut pause = fixture.backoff;
        loop {
            match Session::start(&spec, store.clone()).await {
                Err(error) if error.transient() => {
                    fixture
                        .keeper
                        .status("waiting for local catalog")
                        .map_err(CorrosionError::Io)?;
                    tokio::time::sleep(pause.take()).await;
                }
                result => return result,
            }
        }
    };
    let mut session = tokio::select! {
        result = load => result.map_err(io::Error::other)?,
        () = shutdown.cancelled() => return Ok(DnsExit::Stopped),
        exit = tick.until_exit(fixture.keeper,&listeners) => return Ok(exit),
    };
    let mesh = shutdown.child_token();
    let serving = CancellationToken::new();
    let answers = Answers::loaded(session.inputs.build(), spec.local_subnet);
    let handler = Handler::new(answers.clone(), upstreams);
    let (udp, tcp) = listeners.sockets()?;
    fixture.keeper.status(&format!("serving {}", spec.listen))?;

    let mut tasks = tokio::task::JoinSet::new();
    #[cfg(test)]
    let dedicated = fixture.store.is_none();
    #[cfg(not(test))]
    let dedicated = true;
    if dedicated {
        tasks.spawn(run_mesh(spec.mesh, mesh.clone()));
    }
    let watch = async {
        let reason = tokio::select! {
            result = session.follow(&answers,fixture.membership,&mesh) => result.map(|()| DnsExit::Stopped),
            exit = tick.until_exit(fixture.keeper, &listeners) => Ok(exit),
        };
        mesh.cancel();
        tasks.join_all().await;
        serving.cancel();
        reason
    };
    let serve = async {
        let result = run_server(handler, udp, tcp, serving.clone()).await;
        mesh.cancel();
        result
    };
    let (reason, served) = tokio::join!(watch, serve);
    served?;
    reason
}

async fn run_mesh(mesh: super::spec::MeshEndpoint, stop: CancellationToken) {
    while !stop.is_cancelled() {
        if let Err(error) =
            ployz_mesh_lab::replication::serve(&mesh.dir, &mesh.sample, stop.cancelled()).await
        {
            eprintln!("Mesh unavailable. Internal DNS keeps serving the catalog. {error}");
        }
        tokio::select! {
            () = stop.cancelled() => return,
            () = tokio::time::sleep(Duration::from_secs(2)) => {}
        }
    }
}

struct Session {
    store: ReplicatedStore,
    admin: AdminClient,
    inputs: ProjectionInputs,
    addresses: Vec<(ployz_core::MachineId, ployz_core::ManagementAddress)>,
    version: Option<Vec<i64>>,
}

impl Session {
    async fn start(spec: &DnsSpec, store: ReplicatedStore) -> Result<Self, CorrosionError> {
        let addresses = store
            .machines()
            .await?
            .observations
            .into_iter()
            .map(|m| (m.id, m.management_address()))
            .collect();
        let mut session = Self {
            admin: AdminClient::new(spec.mesh.sample.clone()),
            store,
            inputs: ProjectionInputs::new(spec.machine),
            addresses,
            version: None,
        };
        session.reload_paths().await?;
        Ok(session)
    }

    async fn reload_paths(&mut self) -> Result<bool, CorrosionError> {
        let local = self.inputs.reach.local_id();
        let mut down = self.admin.sample_membership().await.map(|states| {
            crate::route_acks::reported_down_at(self.addresses.iter().copied(), &local, &states)
        });
        let changed = match self.reload().await {
            Ok(changed) => changed,
            Err(error) if self.version.is_none() => return Err(error),
            Err(error) => {
                eprintln!("Internal DNS kept its last inventory. {error}");
                if let Ok(down) = &mut down {
                    down.extend(self.inputs.reach.down());
                }
                false
            }
        };
        Ok(self.inputs.reach.update_down(down) || changed)
    }

    async fn follow(
        &mut self,
        answers: &Answers,
        every: Duration,
        shutdown: &CancellationToken,
    ) -> io::Result<()> {
        let mut membership = tokio::time::interval(every);
        let mut refresh = tokio::time::interval(Duration::from_millis(100));
        loop {
            let rebuild = tokio::select! {
                () = shutdown.cancelled() => return Ok(()),
                _ = membership.tick() => self.reload_paths().await,
                _ = refresh.tick() => self.reload().await,
            };
            match rebuild {
                Ok(true) => answers.replace(self.inputs.build())?,
                Ok(false) => {}
                Err(error) => eprintln!("Internal DNS kept its last answers. {error}"),
            }
        }
    }

    async fn reload(&mut self) -> Result<bool, CorrosionError> {
        let version = self.store.stamp().await?;
        if self.version.as_ref() == Some(&version) {
            return Ok(false);
        }
        let first = self.store.dns_snapshot().await?;
        let observed = self.store.stamp().await?;
        let (kept, containers, cluster) = if version == observed {
            first
        } else {
            self.store.dns_snapshot().await?
        };
        self.version = Some(observed);
        Ok(self.inputs.load(Snapshot {
            observations: containers.observations,
            incomplete: containers.incomplete_ids.into_iter().collect(),
            cluster,
            kept,
        }))
    }
}

struct Files {
    spec: SpecFile,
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
