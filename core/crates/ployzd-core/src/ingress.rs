//! Local ingress: the Caddy config this Server serves, its login gate, access logs and the
//! route evidence its acks rest on.
//!
//! Caddy runs on its own and reads the last config written here when it starts, so it keeps
//! serving while `ployzd` is stopped. A route counts as served only once the admin of the
//! one running local Caddy reports the marker of the load that carried it. A written file
//! alone never does.

use ployz_core::{
    ContainerAddress, ContainerId, ContainerObservation, Machine, MachineId, QualifiedService,
    Region,
};
use ployz_decide::caddy_load::{
    self as load, Applied, CaddyFile, Input, Probe, ProxyProof, ProxySeen, RouteEvidence, Through,
    proxy_proof,
};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, Read},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};
use tokio::sync::watch;

mod caddy;
mod error_page;
pub mod login;
mod projection;
mod publication_trace;

use caddy::{Admin, Marker};
use projection::{
    AckedCopies, IngressProjection, Listeners, RoutedAddresses, acked_copies, dials,
    prepare_directory,
};

/// The run dir's subdirectory the Ingress Proxy's runtime mount shows.
const RUNTIME_DIR: &str = "ingress";
/// Where the Ingress Proxy's runtime mount holds the access log, relative to that mount.
const ACCESS_LOG: &str = "requests/access.log";

/// The access log the Ingress Proxy writes, as the daemon sees it under its `run_dir`.
pub(crate) fn access_log_path(run_dir: &Path) -> PathBuf {
    run_dir.join(RUNTIME_DIR).join(ACCESS_LOG)
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PublishedRoutes {
    pub count: u64,
    pub evidence: RouteEvidence<QualifiedService, ContainerId>,
    /// `None` while this process can't confirm what Caddy serves.
    pub addresses: Option<BTreeMap<QualifiedService, BTreeMap<ContainerId, ContainerAddress>>>,
    pub with_door: Option<BTreeMap<QualifiedService, BTreeSet<ContainerId>>>,
}

/// One pass's config: the projection, or `None` for a Server that takes no ingress, which
/// listens nowhere. `caddy` is the one running local Caddy it is for.
#[derive(Eq, PartialEq)]
struct CaddyInput {
    projection: Option<IngressProjection>,
    caddy: Option<ContainerId>,
    marker: Marker,
}

impl Input for CaddyInput {
    type Caddy = ContainerId;
    type Marker = Marker;

    /// The trace page's values are left out: a reload for them alone would clear Caddy's
    /// passive health counts, so the page keeps its values until a route changes (#2522).
    fn serves_as(&self, other: &Self) -> bool {
        self.caddy == other.caddy
            && match (&self.projection, &other.projection) {
                (Some(this), Some(other)) => {
                    this.machine == other.machine && this.sites == other.sites
                }
                (None, None) => true,
                (Some(_), None) | (None, Some(_)) => false,
            }
    }

    fn caddy(&self) -> Option<&ContainerId> {
        self.caddy.as_ref()
    }

    fn marker(&self) -> &Marker {
        &self.marker
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct Served {
    public: RoutedAddresses,
    with_door: BTreeMap<QualifiedService, BTreeSet<ContainerId>>,
}

type CaddyLoad = load::CaddyLoad<CaddyInput, Served>;
type PassOutcome = load::PassOutcome<CaddyInput, Served>;

/// Which Caddy an admin answer can be pinned to.
enum Caddy {
    /// No local Caddy runs, so a restart reads the file.
    None,
    One(ContainerId),
    /// More than one runs, so an answer on the shared admin socket names neither.
    Ambiguous,
}

impl Caddy {
    fn of(local: &MachineId, caddies: &[ContainerObservation]) -> Self {
        let mut running = caddies.iter().filter(|caddy| {
            caddy.machine_id == *local && caddy.is_system_ingress() && caddy.runtime.is_running()
        });
        match (running.next(), running.next()) {
            (None, _) => Self::None,
            (Some(caddy), None) => Self::One(caddy.container_id),
            (Some(_), Some(_)) => Self::Ambiguous,
        }
    }
}

/// Renders this Server's ingress config and loads it into the local Caddy.
pub struct Publisher {
    config_file: PathBuf,
    docker: Option<crate::docker::LocalDocker>,
    saved: Option<(u64, [u8; 32])>,
    admin: Admin,
    load: CaddyLoad,
    routes: watch::Sender<PublishedRoutes>,
}

impl Publisher {
    /// The Caddy config under `data_dir` and its admin and Tunnel origin under `run_dir`,
    /// at the paths the system Caddy's mounts show it.
    ///
    /// # Errors
    ///
    /// Returns when a runtime directory can't be made.
    pub fn new(
        data_dir: &Path,
        run_dir: &Path,
        docker: Option<crate::docker::LocalDocker>,
    ) -> io::Result<Self> {
        let socket = run_dir.join(caddy::ADMIN_SOCKET);
        prepare_directory(
            socket
                .parent()
                .ok_or_else(|| io::Error::other("Caddy admin socket has no parent"))?,
        )?;
        // Caddy makes no parent of a socket. Others may enter to reach it but list nothing.
        let tunnel = run_dir.join(caddy::TUNNEL_DIR);
        std::fs::create_dir_all(&tunnel)?;
        std::fs::set_permissions(&tunnel, std::fs::Permissions::from_mode(0o711))?;
        let config_file = data_dir.join(caddy::CONFIG_FILE);
        if !config_file.try_exists()? {
            caddy::write_config(&config_file, &caddy::render(None, &Marker::fresh()))?;
        }
        Ok(Self {
            config_file,
            docker,
            saved: None,
            admin: Admin::new(socket)?,
            load: CaddyLoad::Unapplied,
            routes: watch::Sender::new(PublishedRoutes::default()),
        })
    }

    /// What this proxy routes, for acks and drains. Evidence widens before each load is
    /// sent, so an answer read during a load covers both configs.
    #[must_use]
    pub fn subscribe(&self) -> watch::Receiver<PublishedRoutes> {
        self.routes.subscribe()
    }

    /// Serve `pass` through the one running local Caddy in `caddies`, the system ingress
    /// Containers Docker reports on this Server.
    ///
    /// # Errors
    ///
    /// Returns when the pass left a running Caddy unconfirmed; call again after a backoff.
    /// The published routes stay bounded either way.
    pub async fn apply(
        &mut self,
        local: &Machine,
        pass: &ployz_core::reach::ReachPass,
        regions: &BTreeMap<MachineId, Region>,
        caddies: &[ContainerObservation],
    ) -> io::Result<PublishedRoutes> {
        let projection = local.accepts_ingress.then(|| {
            IngressProjection::derive_with_regions(local, &pass.view, &pass.reachable, regions)
        });
        let (acked, served) = projection
            .as_ref()
            .map_or_else(Default::default, |projection| {
                let with_door = dials(projection, &pass.routes, Listeners::WithDoor)
                    .into_iter()
                    .map(|(service, dialed)| (service, dialed.into_keys().collect()))
                    .collect();
                let public = dials(projection, &pass.routes, Listeners::Public);
                (
                    acked_copies(projection, &pass.routes),
                    Served { public, with_door },
                )
            });
        let caddy = Caddy::of(&local.id, caddies);
        let input = CaddyInput {
            projection,
            caddy: match caddy {
                Caddy::One(id) => Some(id),
                Caddy::None | Caddy::Ambiguous => None,
            },
            marker: Marker::fresh(),
        };
        let listener = self.admin.listening().await;
        let pinned = matches!(caddy, Caddy::One(_)) && matches!(listener, Ok(true));
        let retired =
            !local.accepts_ingress && matches!(listener, Ok(false)) && matches!(caddy, Caddy::None);
        let result = if pinned {
            self.through_admin(input, &acked, served).await
        } else {
            let written = self.through_file(input, &acked).await;
            written.and(match caddy {
                Caddy::None => Ok(()),
                Caddy::One(_) => Err(io::Error::other("Caddy runs but its admin does not answer")),
                Caddy::Ambiguous => Err(io::Error::other(
                    "more than one Caddy runs here, so no load can be confirmed",
                )),
            })
        };
        if retired && result.is_ok() {
            self.settle(&acked);
        }
        let (public, with_door) = self
            .load
            .claim(pinned, retired && result.is_ok())
            .map(|served| (Some(served.public), Some(served.with_door)))
            .unwrap_or_default();
        self.routes.send_if_modified(|routes| {
            let changed = routes.addresses != public || routes.with_door != with_door;
            routes.addresses = public;
            routes.with_door = with_door;
            changed
        });
        result?;
        self.routes.send_modify(|routes| routes.count += 1);
        Ok(self.routes.borrow().clone())
    }

    /// Confirm the restart file and either the live load or a retired listener.
    pub(crate) async fn recheck(
        &mut self,
        local: &MachineId,
        caddies: &[ContainerObservation],
    ) -> ProxyProof {
        let (role, seen) = match (&self.load, Caddy::of(local, caddies)) {
            (CaddyLoad::Loaded { input, .. }, Caddy::One(id))
                if input.caddy() == Some(&id)
                    && self.admin.marker().await.ok().flatten().as_ref()
                        == Some(input.marker()) =>
            {
                (input.projection.is_some(), ProxySeen::Loaded)
            }
            (CaddyLoad::Written { input }, Caddy::None)
                if input.projection.is_none()
                    && input.caddy.is_none()
                    && matches!(self.admin.listening().await, Ok(false))
                    && let Some(docker) = &self.docker
                    && matches!(docker.runs_ingress_proxy().await, Ok(false)) =>
            {
                (false, ProxySeen::Absent)
            }
            _ => (false, ProxySeen::Unknown),
        };
        if seen != ProxySeen::Unknown && self.restart_matches().await {
            let proof = proxy_proof(role, seen, !role);
            if proof != ProxyProof::Unknown {
                return proof;
            }
        }
        self.load = CaddyLoad::Unapplied;
        self.routes.send_modify(|routes| {
            routes.evidence = RouteEvidence::Unknown;
            routes.addresses = None;
            routes.with_door = None;
        });
        ProxyProof::Unknown
    }

    async fn save(&mut self, config: String) -> io::Result<()> {
        let path = self.config_file.clone();
        self.saved = None;
        let saved = off_runtime(move || {
            caddy::write_config(&path, &config)?;
            Ok((config.len() as u64, Sha256::digest(config).into()))
        })
        .await?;
        self.saved = Some(saved);
        Ok(())
    }

    async fn restart_matches(&self) -> bool {
        let Some((length, digest)) = self.saved else {
            return false;
        };
        let path = self.config_file.clone();
        off_runtime(move || {
            let file = std::fs::File::open(path)?;
            let mut bytes = Vec::new();
            file.take(length + 1).read_to_end(&mut bytes)?;
            Ok(bytes.len() as u64 == length && <[u8; 32]>::from(Sha256::digest(bytes)) == digest)
        })
        .await
        .unwrap_or(false)
    }

    /// Write the file a starting Caddy reads. No route counts as served from it.
    async fn through_file(&mut self, input: CaddyInput, acked: &AckedCopies) -> io::Result<()> {
        let routes_bounded = self.routes.borrow().evidence != RouteEvidence::Unknown;
        if self.load.skip(&input, Through::File { routes_bounded }) {
            return Ok(());
        }
        self.widen(acked);
        let config = caddy::render(input.projection.as_ref(), &input.marker);
        let written = self.save(config).await;
        let pass = match written {
            Ok(()) => PassOutcome::Written { input },
            Err(_) => PassOutcome::WriteFailed,
        };
        self.load = std::mem::replace(&mut self.load, CaddyLoad::Unapplied).after(pass);
        written
    }

    async fn through_admin(
        &mut self,
        input: CaddyInput,
        acked: &AckedCopies,
        served: Served,
    ) -> io::Result<()> {
        let live = match self.admin.marker().await {
            Ok(live) => live,
            Err(error) => {
                self.after(PassOutcome::Unanswered);
                return Err(io::Error::other(error));
            }
        };
        if self.load.skip(
            &input,
            Through::Admin {
                live: live.as_ref(),
            },
        ) {
            self.after(PassOutcome::Cached { addresses: served });
            self.settle(acked);
            return Ok(());
        }
        self.widen(acked);
        let config = caddy::render(input.projection.as_ref(), &input.marker);
        let (applied, result) = match self.admin.load(&config).await {
            Ok(()) => {
                let written = self.save(config).await;
                match written {
                    Ok(()) => (Applied::Ok, Ok(())),
                    Err(error) => (Applied::AfterServing(CaddyFile::Stale), Err(error)),
                }
            }
            Err(error @ (caddy::Error::Http(_) | caddy::Error::Superseded)) => {
                (Applied::MayHaveLanded, Err(io::Error::other(error)))
            }
            Err(
                error @ (caddy::Error::Admin(_)
                | caddy::Error::Io(_)
                | caddy::Error::Json(_)
                | caddy::Error::Unconfirmed(_)),
            ) => (
                Applied::BeforeServing(Probe::Unchanged),
                Err(io::Error::other(error)),
            ),
        };
        let marker_after = self.admin.marker_after().await;
        let confirmed = applied == Applied::Ok && marker_after.as_ref() == Some(&input.marker);
        self.after(PassOutcome::Loaded {
            input,
            addresses: served,
            applied,
            marker_after,
        });
        if confirmed {
            self.settle(acked);
            return Ok(());
        }
        result.and(Err(io::Error::other(
            "Caddy restarted or took another load before its config file was written",
        )))
    }

    fn after(&mut self, pass: PassOutcome) {
        self.load = std::mem::replace(&mut self.load, CaddyLoad::Unapplied).after(pass);
    }

    fn widen(&self, next: &AckedCopies) {
        self.routes.send_if_modified(|routes| {
            let widened = routes.evidence.clone().widened(next);
            let changed = widened != routes.evidence;
            routes.evidence = widened;
            changed
        });
    }

    /// Caddy and the file a restart reads both route exactly `acked`.
    fn settle(&self, acked: &AckedCopies) {
        let settled = RouteEvidence::settled(acked);
        self.routes.send_if_modified(|routes| {
            let changed = routes.evidence != settled;
            routes.evidence = settled;
            changed
        });
    }
}

/// File work that fsyncs runs on a blocking thread, so a slow disk never stalls the runtime.
async fn off_runtime<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(io::Error::other)?
}

#[cfg(test)]
#[path = "ingress_tests.rs"]
mod tests;
