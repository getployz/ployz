//! The daemon's side of Internal DNS: the `ployz-dns.service` unit and the
//! publications it serves.

use std::{
    collections::BTreeSet,
    io,
    net::{SocketAddr, SocketAddrV4},
    path::Path,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use ployz_core::{ClusterName, ContainerObservation, MachineId, ProxyRoutes};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use super::{
    forward::served_at,
    publication::{Binding, Publication, PublicationFile, Sources, Table},
};
use crate::{
    machine::LocalMachineRecord,
    runtime_unit::{
        ConvergeError, ServingUnit, UNIT_DIR, UnitSupervision, process_identity::InstalledExe,
    },
    units::Unit,
};

/// How long a read of the helper's loaded generation waits for its answer.
const EVIDENCE_BOUND: Duration = Duration::from_millis(500);
const STOP_BOUND: Duration = Duration::from_secs(5);

#[derive(Clone)]
pub struct DnsService {
    inner: Arc<Inner>,
}

struct Inner {
    supervision: UnitSupervision,
    socket: std::path::PathBuf,
    upstreams: Vec<SocketAddr>,
    exe: InstalledExe,
    file: PublicationFile,
    /// The helper's own copy of what it last admitted, which it alone writes.
    kept: PublicationFile,
    /// Where the helper listens, when not the Machine gateway. Tests only.
    listen: Option<SocketAddrV4>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    binding: Option<Binding>,
    /// The highest generation written or served for `binding`; the next is above it.
    floor: u64,
    published: Option<Publication>,
    previous: Option<Sources>,
}

impl DnsService {
    /// Converge the helper onto `record` once; idempotent. A publication left by
    /// an earlier daemon for this installation keeps serving until the next
    /// [`DnsService::publish`]; one for another installation is removed. A
    /// Machine without assignments, disputed or removed, withdraws every answer.
    ///
    /// # Errors
    ///
    /// Returns an error when the daemon's own binary cannot be identified or the
    /// publication or unit cannot be written.
    pub async fn start(
        supervision: UnitSupervision,
        run_dir: &Path,
        socket: &Path,
        upstreams: Vec<SocketAddr>,
        record: &LocalMachineRecord,
    ) -> io::Result<Self> {
        let service = Self::new(supervision, run_dir, socket, upstreams, None)?;
        service.follow(record).await?;
        Ok(service)
    }

    pub(super) fn new(
        supervision: UnitSupervision,
        run_dir: &Path,
        socket: &Path,
        upstreams: Vec<SocketAddr>,
        listen: Option<SocketAddrV4>,
    ) -> io::Result<Self> {
        Ok(Self {
            inner: Arc::new(Inner {
                supervision,
                socket: socket.to_path_buf(),
                upstreams,
                exe: InstalledExe::current()?,
                file: PublicationFile::in_run_dir(run_dir),
                kept: PublicationFile::kept_in(run_dir),
                listen,
                state: Mutex::new(State::default()),
            }),
        })
    }

    /// Follow the record until shutdown.
    ///
    /// # Errors
    ///
    /// Returns an error when a publication or unit write fails.
    pub async fn run(
        &self,
        mut records: watch::Receiver<Arc<LocalMachineRecord>>,
        shutdown: CancellationToken,
    ) -> io::Result<()> {
        loop {
            tokio::select! {
                changed = records.changed() => {
                    if changed.is_err() {
                        return Ok(());
                    }
                }
                () = shutdown.cancelled() => return Ok(()),
            }
            let record = records.borrow_and_update().clone();
            self.follow(&record).await?;
        }
    }

    /// Stop-time work, bounded to fit the daemon's stop budget. A plain stop leaves
    /// the helper serving its last publication; a reset removes both. Never fails.
    pub async fn stopping(&self, resetting: bool) {
        if !resetting {
            return;
        }
        match tokio::time::timeout(STOP_BOUND, self.converge(None)).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => eprintln!("Internal DNS did not retire: {error}"),
            Err(error) => eprintln!("Internal DNS did not retire within {STOP_BOUND:?}: {error}"),
        }
    }

    /// False while waiting for an owner from the helper's last verified generation.
    /// A known withdrawal or changed binding takes precedence over that wait.
    pub(crate) fn publish(
        &self,
        record: &LocalMachineRecord,
        observations: &[ContainerObservation],
        routes: &ProxyRoutes,
        cluster: Option<ClusterName>,
        pending: &BTreeSet<MachineId>,
    ) -> io::Result<bool> {
        let Some(binding) = Binding::of(record) else {
            return Ok(true);
        };
        let table = if record.assignments().is_empty() {
            Table::default()
        } else {
            let sources = Sources::of(record, routes)?;
            if self
                .state()
                .previous
                .as_ref()
                .is_some_and(|prior| prior.waiting(&sources, pending))
            {
                return Ok(false);
            }
            Table {
                sources: Some(sources),
                ..Table::of(observations, routes, cluster)
            }
        };
        self.publish_table(binding, table)?;
        Ok(true)
    }

    pub(super) fn publish_table(&self, binding: Binding, table: Table) -> io::Result<()> {
        let mut state = self.state();
        if state.binding != Some(binding) {
            return Err(io::Error::other(format!(
                "Internal DNS is not converged onto Machine {} on {}",
                binding.machine, binding.subnet
            )));
        }
        if let Some(published) = &state.published
            && published.table == table
        {
            return Ok(());
        }
        // A failed write may still have landed, so its generation is never reused.
        let generation = state.floor + 1;
        state.floor = generation;
        let publication = Publication {
            binding,
            generation,
            table,
        };
        self.inner.file.write(&publication)?;
        state.previous = None;
        state.published = Some(publication);
        Ok(())
    }

    /// Whether the helper answers from the last publication, read from its own
    /// listener. False before the first publication and while it is unreachable.
    pub async fn confirmed(&self) -> bool {
        let Some((listen, expected)) = ({
            let state = self.state();
            state.published.as_ref().map(|published| {
                (
                    self.listen(published.binding),
                    (published.binding, published.generation),
                )
            })
        }) else {
            return false;
        };
        served_at(listen.into(), EVIDENCE_BOUND).await == Some(expected)
    }

    pub(super) fn listen(&self, binding: Binding) -> SocketAddrV4 {
        self.inner.listen.unwrap_or_else(|| binding.listen())
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.inner
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Converge onto `record`, withdrawing every answer, a kept generation
    /// included, once it shows the Machine lost its assignments.
    pub(super) async fn follow(&self, record: &LocalMachineRecord) -> io::Result<()> {
        let binding = Binding::of(record);
        self.converge(binding).await?;
        match binding {
            Some(binding) if record.assignments().is_empty() => {
                self.publish_table(binding, Table::default())
            }
            _ => Ok(()),
        }
    }

    pub(super) async fn converge(&self, binding: Option<Binding>) -> io::Result<()> {
        let Some(binding) = binding else {
            if self.inner.supervision == UnitSupervision::Systemd {
                self.unit(None)?.retire().await?;
            }
            self.inner.file.remove()?;
            self.inner.kept.remove()?;
            *self.state() = State::default();
            return Ok(());
        };
        self.inner.kept.prepare_dir()?;
        if self.state().binding != Some(binding) {
            let (floor, previous) = self.floor(binding).await?;
            *self.state() = State {
                binding: Some(binding),
                floor,
                published: None,
                previous,
            };
        }
        if self.inner.supervision == UnitSupervision::Systemd {
            match self.unit(Some(binding))?.converge().await {
                Ok(()) => {}
                Err(ConvergeError::Install(error)) => return Err(error),
                // The next record or daemon start tries the unit again; refusing
                // here would stop the daemon.
                Err(refused @ ConvergeError::Refused { .. }) => {
                    tracing::warn!(error = %refused, "Internal DNS did not start");
                }
            }
        }
        Ok(())
    }

    /// The highest generation already published, kept or served for `binding`, so
    /// the next one is never refused as older. Another installation's file goes.
    async fn floor(&self, binding: Binding) -> io::Result<(u64, Option<Sources>)> {
        let written = match self.inner.file.read() {
            Ok(Some(publication)) if publication.binding == binding => publication.generation,
            Ok(Some(_)) => {
                self.inner.file.remove()?;
                0
            }
            Ok(None) => 0,
            Err(error) => {
                eprintln!("Internal DNS replaces an unreadable publication: {error}");
                0
            }
        };
        let (kept, previous) = match self.inner.kept.read() {
            Ok(Some(kept)) if kept.binding == binding => (kept.generation, kept.table.sources),
            Ok(_) => (0, None),
            Err(error) => {
                eprintln!("Internal DNS ignores the helper's unreadable answers: {error}");
                (0, None)
            }
        };
        let served = match served_at(self.listen(binding).into(), EVIDENCE_BOUND).await {
            Some((served_binding, generation)) if served_binding == binding => generation,
            _ => 0,
        };
        let floor = written.max(kept).max(served);
        Ok((floor, previous.filter(|_| kept == floor)))
    }

    /// The unit for `binding`, kept on the binary this daemon started from.
    fn unit(&self, binding: Option<Binding>) -> io::Result<ServingUnit> {
        let own = &self.inner.exe;
        let mut exe = InstalledExe::at(own.path().to_path_buf())?;
        if let Some(identity) = own.identity() {
            exe.adopt(identity);
        }
        let text = binding.map_or_else(String::new, |binding| {
            unit_text(
                own.path(),
                &self.inner.socket,
                self.inner.kept.dir(),
                binding,
                &self.inner.upstreams,
            )
        });
        Ok(ServingUnit::new(Path::new(UNIT_DIR), Unit::Dns, text, exe))
    }
}

/// `FileDescriptorStoreMax` holds the helper's port 53 pair across restarts; a
/// stop, reset included, flushes it. systemd 255 aborts when a reload lowers it
/// under a running unit (systemd/systemd#35288).
fn unit_text(
    exe: &Path,
    socket: &Path,
    kept: &Path,
    binding: Binding,
    upstreams: &[SocketAddr],
) -> String {
    let upstreams: String = upstreams
        .iter()
        .map(|upstream| format!(" --upstream {upstream}"))
        .collect();
    format!(
        "# Written by ployzd. Removed by reset, uninstall, and reboot.
[Unit]
Description=Ployz internal DNS
StartLimitIntervalSec=0

[Service]
Type=notify
ExecStart={exe} --socket {socket} dns --machine {machine} --subnet {subnet}{upstreams}
Restart=always
RestartSec=1
FileDescriptorStoreMax=4
TimeoutStopSec=10
NoNewPrivileges=true
ProtectSystem=strict
ReadWritePaths={kept}
ProtectHome=true
PrivateTmp=true
ProtectControlGroups=true
ProtectKernelTunables=true
RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX
RestrictNamespaces=true
CapabilityBoundingSet=CAP_NET_BIND_SERVICE CAP_DAC_OVERRIDE
",
        exe = exe.display(),
        socket = socket.display(),
        kept = kept.display(),
        machine = binding.machine,
        subnet = binding.subnet,
    )
}
