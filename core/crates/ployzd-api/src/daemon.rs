//! Local Machine daemon lifecycle.

use std::{fs::File, io, net::SocketAddr, path::PathBuf, sync::Arc, time::Duration};

use ployz_core::{
    LocalMachinePhase, MachineLayout, VOLUME_SEND_PORT, startup_refusal::StartupRefusal,
};
use sd_notify::NotifyState;
use thiserror::Error;
use tokio::{
    net::{TcpListener, UnixListener},
    signal::unix::{SignalKind, signal},
    sync::watch,
    task::JoinHandle,
};
use tokio_stream::{StreamExt as _, wrappers::UnixListenerStream};
use tokio_util::sync::CancellationToken;
use tonic::transport::Server;

use crate::{
    machine_api::{EndsOnShutdown, MachineApi, mesh::MeshIo},
    machine_api_socket::MachineApiSocket,
};
use ployzd_core::{
    docker::{ContainerRuntime, ImageIngest, LocalDocker, MachineSpecStore, SpecStoreError},
    ingress,
    machine::waypost::Embedded,
    machine::{
        InterruptedReset, LocalMachineStore, Opened, RecordOwner, RecordOwnerStopped, StoreError,
    },
    management::{self, ManagementConfig},
    network::{NetworkError, NetworkPlane},
    owners::{LiveRuntime, MachineView},
    runtime_unit::UnitSupervision,
    units::Unit,
};

mod planes;

use planes::{Participation, optional_plane};

/// How the daemon attaches a Container Runtime.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ContainerMode {
    /// Connect to local Docker; on failure warn and continue without a Container Runtime.
    Auto,
    /// Do not attach a Container Runtime.
    Absent,
}

/// Inputs the daemon needs to start. Local Machine Phase decides which planes run.
pub struct DaemonConfig {
    pub data_dir: PathBuf,
    pub socket: PathBuf,
    pub units: UnitSupervision,
    pub machine_api_address: Option<SocketAddr>,
    pub containerd_socket: Option<PathBuf>,
    /// Volume plugin socket; None uses the Docker plugin socket.
    pub volume_plugin_socket: Option<PathBuf>,
    pub containers: ContainerMode,
    /// Management transport bind port and relay; defaults are production values.
    pub management: ManagementConfig,
}

/// Running Local Machine daemon. Callers do not choose which planes start.
pub struct Daemon {
    stop: CancellationToken,
    shutdown: CancellationToken,
    local: RecordOwner,
    waiting_for_membership: bool,
    dns: ployzd_core::dns::DnsService,
    ingest: Arc<ImageIngest>,
    restart_requested: watch::Receiver<bool>,
    servers: JoinHandle<io::Result<()>>,
    /// Closed after the server drain even when the drain aborted the server that owns
    /// it, so peers hear the close instead of waiting out their idle timeout (#3699).
    endpoint: iroh::Endpoint,
    observe: Option<JoinHandle<()>>,
    /// systemd runs this daemon, so a restart can ask it for one.
    supervised: bool,
    _socket_lock: File,
    #[cfg(test)]
    builds_cleaned: watch::Receiver<bool>,
}

/// Failures while starting or waiting for the daemon.
#[derive(Debug, Error)]
pub enum Error {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Network(#[from] NetworkError),
    #[error(transparent)]
    SpecStore(#[from] SpecStoreError),
    #[error(transparent)]
    Transport(#[from] tonic::transport::Error),
    #[error(transparent)]
    RecordOwner(#[from] RecordOwnerStopped),
}

impl Error {
    /// Startup refused a conflict only the operator can resolve, so starting
    /// again fails the same way until they act.
    #[must_use]
    pub fn needs_operator(&self) -> bool {
        matches!(
            self,
            Self::Network(
                NetworkError::DockerNetworkConflict { .. } | NetworkError::WireGuardConflict { .. }
            )
        )
    }
}

fn record_refusal(refusal: &StartupRefusal, error: &Error) {
    if error.needs_operator() {
        refusal.record(&ployz_core::error_chain::inline(error));
    }
}

/// Closes every connection queued on the nonblocking `listener` when startup
/// refused a conflict. Left queued, each would have `ployz.socket` start the
/// daemon again at once, only for it to refuse again until systemd's start limit.
fn close_queued_if_refused(listener: &std::os::unix::net::UnixListener, error: &Error) {
    if error.needs_operator() {
        while listener.accept().is_ok() {}
    }
}

impl Daemon {
    /// Start serving Machine RPC on the configured unix socket.
    ///
    /// Returns once the listener is held and every plane is spawned. Local Machine Phase
    /// decides which planes start, degrade, or wait for catch-up.
    ///
    /// # Errors
    ///
    /// If construction, binding, or required planes fail.
    pub async fn start(config: DaemonConfig) -> Result<Self, Error> {
        LocalMachineStore::check_data_dir(&config.data_dir)?;
        // The Observe Store outlives the daemon, so it starts before anything
        // here can fail, and the daemon does not exit before it has started.
        let observe = (config.units == UnitSupervision::Systemd).then(|| {
            let (data_dir, socket) = (config.data_dir.clone(), config.socket.clone());
            tokio::spawn(async move {
                if let Err(error) = ployzd_core::observe::unit::converge(&data_dir, &socket).await {
                    eprintln!("WARNING: the Observe Store did not start: {error}");
                }
            })
        });
        let started: Result<Self, Error> = async {
            ployzd_core::faults::check()?;
            let socket = MachineApiSocket::claim(&config.socket)?;
            let run_dir = MachineLayout::run_dir_of(&config.socket);
            ployzd_core::installer::upgrade::reconcile(&config.data_dir, &run_dir)
                .await
                .map_err(io::Error::other)?;
            let build_policy = ployz_build::HostPolicy {
                fence: Some(ployzd_core::network::fence_builder),
                ..ployz_build::HostPolicy::from_environment()
                    .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?
            };
            Self::start_with_build_policy(config, socket, build_policy, run_dir).await
        }
        .await;
        match started {
            Ok(mut daemon) => {
                daemon.observe = observe;
                Ok(daemon)
            }
            Err(error) => {
                if let Some(observe) = observe {
                    let _ = observe.await;
                }
                Err(error)
            }
        }
    }

    async fn start_with_build_policy(
        config: DaemonConfig,
        socket: MachineApiSocket,
        build_policy: ployz_build::HostPolicy,
        run_dir: PathBuf,
    ) -> Result<Self, Error> {
        let queued = socket.listener.try_clone()?;
        let refusal = StartupRefusal::new(&run_dir);
        let started = Self::start_planes(config, socket, build_policy, run_dir).await;
        if let Err(error) = &started {
            // Recorded before the close, so a client it closes finds the line.
            record_refusal(&refusal, error);
            close_queued_if_refused(&queued, error);
        }
        started
    }

    async fn start_planes(
        config: DaemonConfig,
        socket: MachineApiSocket,
        build_policy: ployz_build::HostPolicy,
        run_dir: PathBuf,
    ) -> Result<Self, Error> {
        let store = match LocalMachineStore::open_with_admission(&config.data_dir, &run_dir)? {
            Opened::Ready(store) => store,
            Opened::Resetting(interrupted) => {
                let record = interrupted.record().clone();
                // Removing the network waits on Docker, which IO load slows
                // past TimeoutStartSec, and each timed-out start begins it again.
                let _extend = ployzd_core::systemd_timeout::extend_systemd_start_timeout(
                    "finishing the interrupted reset",
                );
                finish_interrupted_reset(interrupted, NetworkPlane::cleanup_retained(&record))
                    .await?
            }
        };
        let local = RecordOwner::spawn(store)?;
        let local_record = local.record();
        let local_id = local_record.id();
        let local_phase = local_record.phase();
        let local_machine = local_record.machine().cloned();
        let mut network = NetworkPlane::start(&local_record, &config.data_dir).await?;
        let machine_api_listener = match config
            .machine_api_address
            .or_else(|| network.as_ref().map(NetworkPlane::machine_api_address))
        {
            Some(address) => Some(TcpListener::bind(address).await?),
            None => None,
        };
        let volume_send_listener = match network.as_ref().map(NetworkPlane::machine_api_address) {
            Some(address) => {
                Some(TcpListener::bind(SocketAddr::new(address.ip(), VOLUME_SEND_PORT)).await?)
            }
            None => None,
        };
        let containers = match config.containers {
            ContainerMode::Absent => None,
            ContainerMode::Auto => {
                let specs =
                    MachineSpecStore::open(config.data_dir.join(MachineSpecStore::FILE)).await?;
                match LocalDocker::connect() {
                    Ok(docker) => Some(
                        ContainerRuntime::new(
                            match network.as_ref() {
                                Some(network) => docker.with_retired(network.retired()),
                                None => docker,
                            }
                            .with_staging_ledger(config.data_dir.join("peer-pull-staging")),
                            specs,
                        )
                        .with_sealing_key(config.data_dir.clone())
                        .with_collector(config.data_dir.clone()),
                    ),
                    Err(error) => {
                        eprintln!(
                            "WARNING: local Docker is unavailable: {error}",
                            error = ployz_core::error_chain::inline(&error),
                        );
                        None
                    }
                }
            }
        };
        let shutdown = CancellationToken::new();
        let membership =
            Embedded::start(ployzd_core::machine::LocalMachine::new(local.clone())).await?;
        let waiting_for_membership = membership.is_none();
        let exchange = membership.as_ref().map(Embedded::exchange);
        let plugin_socket = config
            .volume_plugin_socket
            .clone()
            .unwrap_or_else(|| PathBuf::from(ployzd_core::VOLUME_PLUGIN_SOCKET));
        let plugin = ployzd_core::storage::Plugin::at(plugin_socket.clone());
        let containers = containers.map(|runtime| {
            runtime
                .observing(local.clone(), plugin.clone())
                .with_build_policy(build_policy.clone())
        });
        let builds = ployzd_core::build::Runner::new(build_policy, shutdown.clone())
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
        let building = builds.building();
        // Stopping workers can outlast systemd's start timeout, so it never
        // holds back READY; Builds wait for it instead.
        builds.clean_up_abandoned();
        #[cfg(test)]
        let builds_cleaned = builds.cleaned();
        builds.follow(local.watch());
        let link = membership.as_ref().map(|embedded| {
            MachineView::start(
                embedded.node(),
                local.clone(),
                LiveRuntime::new(
                    containers.as_ref().map_or_else(
                        || tokio::sync::watch::channel(Default::default()).1,
                        ContainerRuntime::scans,
                    ),
                    building,
                    containers.as_ref().map_or_else(
                        || tokio::sync::watch::channel(None).1,
                        ContainerRuntime::storage_reading,
                    ),
                    containers.as_ref().map_or_else(
                        || tokio::sync::watch::channel(None).1,
                        ContainerRuntime::docker_disk_flags,
                    ),
                    containers.as_ref().map_or_else(
                        || tokio::sync::watch::channel(None).1,
                        ContainerRuntime::health,
                    ),
                    ployzd_core::host_posture::watch(shutdown.clone()),
                )
                .with_certificates(exchange.as_ref()),
                shutdown.clone(),
            )
        });
        let dns = ployzd_core::dns::DnsService::start(
            config.units,
            &run_dir,
            &config.socket,
            Vec::new(),
            &local.record(),
        )
        .await?;
        let publisher = ingress::Publisher::new(
            &config.data_dir,
            &run_dir,
            containers.as_ref().map(ContainerRuntime::local_docker),
        )?;
        // What Caddy confirmed serving, read before route acks gate it, so a pass whose
        // routes are still incomplete keeps certificate offers current.
        let served = publisher.subscribe();
        let (certificate_service, certificates) = ployzd_core::certificates::service::Service::new(
            ployzd_core::certificates::service::Config::from_env(config.data_dir.clone())?,
        )?;
        let (serving, published_routes) =
            ployzd_core::serving::Serving::new(dns.clone(), publisher);
        let serving = serving.with_certificates(certificates.clone());
        let serving_local = planes::serving_local(
            local.clone(),
            containers.clone(),
            plugin.clone(),
            link.as_ref(),
        );
        let serving_local = match config.containers {
            ContainerMode::Absent => serving_local.without_docker_or_volume_plugin(),
            ContainerMode::Auto => serving_local,
        }
        .with_published_routes(published_routes.clone());
        let ingest = ImageIngest::new(
            config.containerd_socket.clone(),
            containers.as_ref().map(ContainerRuntime::local_docker),
        );
        if let Some(docker) = containers.as_ref().map(ContainerRuntime::local_docker) {
            docker.sweep_staging();
        }
        let records = local.watch();
        let participation = Participation::new(records.clone(), shutdown.clone());
        let restart_requested = local.restart_requested();
        let login_gate_socket = run_dir.join("ingress").join(ingress::login::SOCKET);
        let grants = Arc::new(management::BuildGrants::default());
        let (endpoint_chooser, endpoint_choices) = tokio::sync::mpsc::channel(8);
        let paths = network
            .as_ref()
            .map(NetworkPlane::paths)
            .unwrap_or_default();
        let mut machine_api = MachineApi::builder(local.clone())
            .with_endpoint_chooser(endpoint_chooser)
            .with_paths(paths)
            .with_build_grants(Arc::clone(&grants))
            .with_builds(builds)
            .with_local(serving_local.clone())
            .with_image_ingest(Arc::clone(&ingest))
            .with_published_routes(published_routes.clone())
            .with_certificates(certificates);
        if let Some(link) = &link {
            machine_api = machine_api.with_machines(link.clone());
        }
        let machine_api = machine_api.build();
        let tcp_machine_api = EndsOnShutdown::new(machine_api.clone(), shutdown.clone());
        let machine_api = EndsOnShutdown::new(machine_api, shutdown.clone());

        let rpc = rpc_server().serve_with_incoming_shutdown(
            machine_api.clone(),
            UnixListenerStream::new(UnixListener::from_std(socket.listener)?),
            shutdown.clone().cancelled_owned(),
        );
        let rediscovery = ployzd_core::machine::LocalMachine::new(local.clone());
        let rediscovery_shutdown = shutdown.clone();
        tokio::spawn(async move { rediscovery.rediscover_addresses(rediscovery_shutdown).await });
        let closes = serving_local.clone();
        tokio::spawn(async move { closes.resume_preview_closes().await });
        tokio::spawn(serving_local.clone().sweep_images_hourly(shutdown.clone()));
        let (boot_passed, boot_wait) = ployzd_core::boot_pass::boot_pass_signal();
        if !matches!(config.containers, ContainerMode::Absent) {
            tokio::spawn(
                serving_local
                    .clone()
                    .watch_batons(shutdown.clone(), boot_wait),
            );
            tokio::spawn(serving_local.clone().snapshot_hourly(shutdown.clone()));
            tokio::spawn(serving_local.clone().mirror_pulls(shutdown.clone()));
        }
        tokio::spawn(ployzd_core::storage::sweep_trash_hourly(
            plugin.clone(),
            shutdown.clone(),
        ));
        let management_endpoint =
            management::bind(local_record.management_secret(), &config.management)
                .await
                .map_err(io::Error::other)?;
        tracing::info!(relay = %config.management.relay, "management endpoint bound");
        if config.management.relay != management::Relay::Disabled {
            tokio::spawn(management::reresolve_relay(
                management_endpoint.clone(),
                shutdown.clone(),
            ));
        }
        let endpoint = management_endpoint.clone();
        let socket_path = config.socket.clone();
        let prepulled_ingest = Arc::clone(&ingest);
        let local_for_servers = local.clone();
        let shutdown_for_servers = shutdown.clone();
        let serving_dns = dns.clone();
        let servers = tokio::spawn(async move {
            let local = local_for_servers;
            let shutdown = shutdown_for_servers;
            let network_rpc = async {
                tokio::try_join!(
                    optional_plane(machine_api_listener, &shutdown, |listener| async {
                        rpc_server()
                            .serve_with_incoming_shutdown(
                                tcp_machine_api.clone(),
                                tonic::transport::server::TcpIncoming::from(listener)
                                    .with_nodelay(Some(true))
                                    .map(|stream| {
                                        let stream = stream?;
                                        let peer = stream.peer_addr()?.ip();
                                        Ok::<_, io::Error>(MeshIo::incoming(
                                            stream,
                                            peer,
                                            local.watch(),
                                        ))
                                    }),
                                shutdown.clone().cancelled_owned(),
                            )
                            .await
                            .map_err(io::Error::other)
                    }),
                    // The send stream asks this Machine's own signed assignments
                    // whom it may serve.
                    optional_plane(volume_send_listener, &shutdown, |listener| {
                        ployzd_core::volume_send::serve(
                            listener,
                            (PathBuf::from("zfs"), PathBuf::from("zpool")),
                            plugin_socket.clone(),
                            serving_local.clone(),
                            shutdown.clone(),
                        )
                    }),
                    async {
                        management::serve(
                            management_endpoint,
                            serving_local.clone(),
                            machine_api.clone(),
                            grants,
                            shutdown.clone(),
                        )
                        .await;
                        Ok(())
                    },
                )
                .map(|_| ())
            };
            let network_runner = optional_plane(network.as_mut(), &shutdown, |network| {
                network.run(
                    link.clone(),
                    local.clone(),
                    endpoint_choices,
                    shutdown.clone(),
                )
            });
            let observer = optional_plane(containers.clone(), &shutdown, |runtime| {
                let shutdown = shutdown.clone();
                async move {
                    runtime
                        .publish_observations(shutdown)
                        .await
                        .map_err(io::Error::other)
                }
            });
            let collector = async {
                if shutdown.is_cancelled() {
                    return Ok(());
                }
                optional_plane(containers.clone(), &shutdown, |runtime| {
                    let shutdown = shutdown.clone();
                    async move { runtime.collector().run(shutdown).await }
                })
                .await
            };
            let owners = optional_plane(membership, &shutdown, |embedded| {
                embedded.run(shutdown.clone())
            });
            let publishing = optional_plane(
                link.as_ref().zip(containers.as_ref()),
                &shutdown,
                |(machines, runtime)| {
                    serving.run(
                        records.clone(),
                        machines.watch(),
                        runtime.scans(),
                        shutdown.clone(),
                    )
                },
            );
            let certifying = optional_plane(
                link.as_ref().zip(containers.as_ref()).zip(exchange),
                &shutdown,
                |((machines, _), exchange)| {
                    let inputs = ployzd_core::certificates::service::Inputs {
                        records: records.clone(),
                        views: machines.watch(),
                        served,
                        exchange,
                    };
                    let run = certificate_service.run(inputs, shutdown.clone());
                    async move {
                        run.await;
                        Ok(())
                    }
                },
            );
            let login_gate = async {
                if !participation.wait().await? {
                    return Ok(());
                }
                optional_plane(local_machine.as_ref().and(link.as_ref()), &shutdown, |_| {
                    ingress::login::run(login_gate_socket, serving_local.clone(), shutdown.clone())
                })
                .await
            };
            let boot_pass = async {
                let passed = boot_passed;
                if !participation.wait().await? {
                    return Ok(());
                }
                optional_plane(link.clone(), &shutdown, |link| async {
                    let Some(runtime) = containers.clone() else {
                        return Ok(());
                    };
                    let first_synced = runtime.first_synced();
                    let machine = serving_local.clone();
                    machine.restore_held_at_boot().await;
                    let boot = ployzd_core::boot_pass::DaemonHost {
                        machine_id: local_id,
                        machine,
                        machines: link,
                    };
                    let restores = serving_local.resume_restores();
                    tokio::select! {
                        () = shutdown.cancelled() => {}
                        ((), ()) = async {
                            tokio::join!(
                                async {
                                    ployzd_core::boot_pass::run(boot, first_synced)
                                        .await;
                                    passed.pass();
                                },
                                restores,
                            )
                        } => {}
                    }
                    Ok(())
                })
                .await
            };
            // One pull, bounded by Docker's answer, that nothing waits on: a failure leaves
            // the first ingest open to pull the helper as it always could.
            let helper_image = async {
                if !participation.wait().await? {
                    return Ok(());
                }
                tokio::select! {
                    () = shutdown.cancelled() => {}
                    prepared = prepulled_ingest.prepare() => {
                        if let Err(error) = prepared {
                            tracing::warn!(
                                error = %ployz_core::error_chain::inline(&error),
                                "could not pull the Image Ingest helper ahead of time; the first ingest pulls it"
                            );
                        }
                    }
                }
                Ok(())
            };
            tokio::try_join!(
                async { rpc.await.map_err(io::Error::other) },
                owners,
                network_rpc,
                network_runner,
                observer,
                collector,
                login_gate,
                publishing,
                certifying,
                serving_dns.run(records.clone(), shutdown.clone()),
                boot_pass,
                helper_image,
            )
            .map(|_| ())
        });
        tracing::info!(
            phase = local_phase.as_str(),
            version = env!("CARGO_PKG_VERSION"),
            "started"
        );
        tracing::debug!(socket = %socket_path.display(), "listening");
        Ok(Self {
            stop: CancellationToken::new(),
            shutdown,
            local,
            waiting_for_membership,
            dns,
            ingest,
            restart_requested,
            servers,
            endpoint,
            observe: None,
            supervised: config.units == UnitSupervision::Systemd,
            _socket_lock: socket.lock,
            #[cfg(test)]
            builds_cleaned,
        })
    }

    /// Ask a running daemon to exit. [`wait`](Self::wait) still has to be called.
    #[cfg(test)]
    pub fn request_stop(&self) {
        self.stop.cancel();
    }

    /// Wait until a signal, `request_stop`, or restart-request
    /// finishes shutdown or reset.
    ///
    /// systemd READY is advertised only after SIGINT/SIGTERM are catchable, so a
    /// stop that races with READY cannot hit the default terminate action.
    ///
    /// # Errors
    ///
    /// If a plane or cleanup step fails.
    pub async fn wait(mut self) -> Result<(), Error> {
        let mut interrupt = signal(SignalKind::interrupt())?;
        let mut terminate = signal(SignalKind::terminate())?;
        notify(NotifyState::Ready);
        let mut servers = self.servers;
        let mut completed_servers = None;
        let mut errors = Vec::new();
        let mut records = self.local.watch();
        // The record watch closes only when the owner thread stopped, which before
        // shutdown means a mutation panicked: crash out and let systemd restart us.
        let waiting = self.waiting_for_membership;
        let owner_change = async move {
            if records
                .wait_for(|record| waiting && Embedded::eligible(record))
                .await
                .is_ok()
            {
                StopKind::Restart
            } else {
                StopKind::RecordOwner
            }
        };
        let stop = tokio::select! {
            result = &mut servers => {
                completed_servers = Some(join_servers(result));
                StopKind::Plane
            },
            _ = interrupt.recv() => StopKind::Signal("SIGINT"),
            _ = terminate.recv() => StopKind::Signal("SIGTERM"),
            () = self.stop.cancelled() => StopKind::Stop,
            change = owner_change => change,
            changed = self.restart_requested.changed() => match changed {
                Ok(()) => StopKind::Restart,
                Err(error) => {
                    errors.push(ployz_core::error_chain::inline(&error));
                    StopKind::WatchFailed("restart")
                }
            },
        };
        notify(NotifyState::Stopping);
        let resetting = self.local.record().phase() == LocalMachinePhase::Resetting;
        let reason = match stop {
            StopKind::Plane => "a plane exited".to_owned(),
            StopKind::Signal(signal) => format!("received {signal}"),
            StopKind::Stop => "stop requested".to_owned(),
            StopKind::Restart if resetting => "local Machine reset".to_owned(),
            StopKind::Restart => "restart requested".to_owned(),
            StopKind::RecordOwner => "local Machine record owner stopped".to_owned(),
            StopKind::WatchFailed(what) => format!("{what} wait failed"),
        };
        tracing::info!(reason = reason.as_str(), "shutting down");
        self.shutdown.cancel();
        // A reset drains too: the Leave that asked for it is still sending its reply, the
        // caller's only proof of the reset. The bound keeps a held connection from holding
        // the reset; CLI wait_phase has 60s to see Uninitialized after systemd restarts us.
        let server_result = stop_servers(completed_servers, &mut servers, SERVER_DRAIN).await;
        self.dns.stopping(resetting).await;
        if let Err(error) = server_result {
            errors.push(ployz_core::error_chain::inline(&error));
        }
        if tokio::time::timeout(ENDPOINT_CLOSE, self.endpoint.close())
            .await
            .is_err()
        {
            tracing::debug!("management endpoint did not finish closing in time");
        }

        if let Err(error) = self.ingest.shutdown().await {
            errors.push(ployz_core::error_chain::inline(&error));
        }
        if resetting {
            let record = self.local.record();
            if let Err(error) =
                finish_reset(&self.local, NetworkPlane::cleanup_retained(&record)).await
            {
                errors.push(ployz_core::error_chain::inline(&error));
            }
        }
        // Admitted work is detached from its RPC and outlives the server drain, so it
        // gets the same grace before the next daemon may claim the data directory.
        match ployzd_core::machine::LocalMachine::new(self.local.clone())
            .close_when_idle(SERVER_DRAIN)
            .await
        {
            Some(Ok(())) => {}
            Some(Err(error)) => errors.push(ployz_core::error_chain::inline(&error)),
            None => tracing::warn!(
                "admitted Machine work is still running; the record stays claimed until exit"
            ),
        }
        if let Some(observe) = self.observe {
            let _ = observe.await;
        }
        if matches!(stop, StopKind::Restart) && self.supervised {
            request_restart_job().await;
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(io::Error::other(errors.join("; ")).into())
        }
    }
}

/// Ask systemd for a restart job, which starts the daemon as soon as this one exits; an exit
/// alone waits out the unit's RestartSec, which a joiner's enrollment waits on. The job fails
/// rather than replace an operator's pending stop. Sent once the drain is done, so the stop
/// the job begins with interrupts nothing; that stop may take systemctl with this daemon's
/// cgroup, so only a systemctl that never ran or never returned is reported: the job may then
/// be missing, and RestartSec restarts the daemon instead.
async fn request_restart_job() {
    #[expect(
        clippy::disallowed_methods,
        reason = "systemctl --no-block returns at once, and SYSTEMCTL_BOUND kills one that doesn't"
    )]
    let submit = tokio::process::Command::new("systemctl")
        .args([
            "--no-block",
            "--job-mode=fail",
            "restart",
            Unit::Ployz.name(),
        ])
        .env_remove("NOTIFY_SOCKET")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .status();
    match tokio::time::timeout(ployzd_core::runtime_unit::SYSTEMCTL_BOUND, submit).await {
        Ok(Ok(_)) => {}
        Ok(Err(error)) => eprintln!("systemctl could not ask for a restart: {error}"),
        Err(_) => eprintln!("systemctl did not confirm the restart request in time"),
    }
}

const SERVER_DRAIN: Duration = Duration::from_secs(5);
/// How long closed management connections get to tell their peers before exit.
const ENDPOINT_CLOSE: Duration = Duration::from_secs(1);

async fn stop_servers(
    completed: Option<io::Result<()>>,
    servers: &mut JoinHandle<io::Result<()>>,
    drain: Duration,
) -> io::Result<()> {
    if let Some(result) = completed {
        return result;
    }
    if let Ok(result) = tokio::time::timeout(drain, &mut *servers).await {
        return join_servers(result);
    }
    servers.abort();
    join_servers(servers.await)
}

fn join_servers(result: Result<io::Result<()>, tokio::task::JoinError>) -> io::Result<()> {
    match result {
        Ok(result) => result,
        Err(error) if error.is_cancelled() => Ok(()),
        Err(error) => Err(io::Error::other(error)),
    }
}

fn rpc_server() -> Server {
    Server::builder()
        .initial_stream_window_size(ployz_core::RPC_STREAM_WINDOW_BYTES)
        .initial_connection_window_size(ployz_core::RPC_CONNECTION_WINDOW_BYTES)
        .max_concurrent_streams(1024)
}

async fn finish_interrupted_reset(
    interrupted: InterruptedReset,
    remove_network: impl Future<Output = Result<(), NetworkError>>,
) -> Result<LocalMachineStore, Error> {
    remove_network.await?;
    Ok(interrupted.complete()?)
}

async fn finish_reset(
    local: &RecordOwner,
    remove_network: impl Future<Output = Result<(), NetworkError>>,
) -> Result<(), Error> {
    remove_network.await?;
    Ok(local.complete_reset().await??)
}

enum StopKind {
    Plane,
    Signal(&'static str),
    Stop,
    Restart,
    RecordOwner,
    WatchFailed(&'static str),
}

fn notify(state: NotifyState<'_>) {
    if let Err(error) = sd_notify::notify(&[state]) {
        eprintln!(
            "systemd notification failed: {error}",
            error = ployz_core::error_chain::inline(&error),
        );
    }
}

#[cfg(test)]
mod tests {
    use std::{
        fs, io,
        path::{Path, PathBuf},
    };

    use ployz_core::{
        CERTIFICATE_POLICY_CAPABILITY, DESCRIBE_CONTRACT_CAPABILITY, DescribeContractRequest,
        LIST_CONTAINERS_CAPABILITY, LeaveRequest, MachineRpcClient, op,
        startup_refusal::StartupRefusal,
    };
    use ployzd_core::runtime_unit::UnitSupervision;
    use tonic::transport::Endpoint;

    use super::{
        ContainerMode, Daemon, DaemonConfig, Error, InterruptedReset, LocalMachineStore,
        MachineApiSocket, ManagementConfig, NetworkError, Opened, StoreError,
        close_queued_if_refused, finish_interrupted_reset, finish_reset, record_refusal,
    };
    use crate::test_dir::TestDir;

    fn test_config(root: &Path, containers: ContainerMode) -> (DaemonConfig, PathBuf) {
        fs::create_dir_all(root).unwrap();
        let socket = root.join("run/ployz.sock");
        (
            DaemonConfig {
                data_dir: root.join("data"),
                socket: socket.clone(),
                units: UnitSupervision::External,
                machine_api_address: None,
                containerd_socket: None,
                volume_plugin_socket: None,
                containers,
                management: test_management(),
            },
            socket,
        )
    }

    /// Ephemeral management port so parallel daemons never contend for the fixed one.
    fn test_management() -> ManagementConfig {
        ManagementConfig {
            relay: ployzd_core::management::Relay::Disabled,
            port: 0,
            ..ManagementConfig::default()
        }
    }

    async fn describe(path: &Path) -> ployz_core::ContractDescription {
        let channel = Endpoint::from_shared(format!("unix:{}", path.display()))
            .unwrap()
            .connect()
            .await
            .unwrap();
        MachineRpcClient::new(channel)
            .describe_contract(
                op::DescribeContract::into_request(DescribeContractRequest {})
                    .encode()
                    .unwrap(),
            )
            .await
            .unwrap()
            .into_inner()
            .decode_response()
            .unwrap()
            .decode::<op::DescribeContract>()
            .unwrap()
    }

    async fn leave(path: &Path) -> ployz_core::Left {
        let channel = Endpoint::from_shared(format!("unix:{}", path.display()))
            .unwrap()
            .connect()
            .await
            .unwrap();
        let response = MachineRpcClient::new(channel)
            .leave(
                op::Leave::into_request(LeaveRequest::default())
                    .encode()
                    .unwrap(),
            )
            .await
            .unwrap()
            .into_inner()
            .decode_response()
            .unwrap();
        response.decode::<op::Leave>().unwrap()
    }

    async fn reset(daemon: &Daemon) {
        daemon
            .local
            .mutate(LocalMachineStore::begin_reset)
            .await
            .unwrap()
            .unwrap();
        daemon.local.request_restart();
    }

    #[tokio::test]
    async fn startup_recovers_an_abandoned_builder_without_a_build_request() {
        use std::os::unix::fs::PermissionsExt as _;
        let _host_builder = ployz_build::test_support::hold_host_builder();
        let root = TestDir::new("ployzd-builder-restart");
        let (config, socket) = test_config(&root.0, ContainerMode::Absent);
        fs::set_permissions(&root.0, fs::Permissions::from_mode(0o700)).unwrap();
        let policy = ployz_build::HostPolicy {
            state_directory: root.0.clone(),
            docker: root.0.join("docker"),
            ..Default::default()
        };
        let isolated_slot = u8::MAX;
        let builder = format!("{}-{isolated_slot}", ployz_build::builder_name());
        let marker = root.0.join(format!("{builder}.lock"));
        fs::write(&marker, "termination unconfirmed\n").unwrap();
        // Docker reports the abandoned worker as one Ployz made.
        fs::write(
            &policy.docker,
            format!(
                r#"#!/bin/sh
printf '%s\n' "$*" >> cleaned
[ "$1 $2" = 'inspect --type' ] && case "$6" in buildx_buildkit_*) printf '%s\n' '{{"Id":"abandoned","Config":{{"Image":"{}","Env":["PLOYZ_BUILD_OWNER={}"]}}}}' ;; esac
exit 0
"#,
                ployz_build::BUILDKIT_IMAGE,
                rustix::process::getuid().as_raw()
            ),
        )
        .unwrap();
        fs::set_permissions(&policy.docker, fs::Permissions::from_mode(0o700)).unwrap();
        let run_dir = config.socket.parent().unwrap().to_owned();
        let claimed = MachineApiSocket::claim(&config.socket).unwrap();
        let mut daemon = Daemon::start_with_build_policy(config, claimed, policy, run_dir)
            .await
            .unwrap();
        daemon
            .builds_cleaned
            .wait_for(|cleaned| *cleaned)
            .await
            .unwrap();
        assert!(
            fs::read_to_string(root.0.join("cleaned"))
                .unwrap()
                .lines()
                .any(|line| line == "rm --force abandoned")
        );
        assert!(fs::read_to_string(marker).unwrap().is_empty());
        assert!(
            describe(&socket)
                .await
                .supports(DESCRIBE_CONTRACT_CAPABILITY)
        );
        daemon.request_stop();
        daemon.wait().await.unwrap();
    }

    /// Workers that take long to stop never hold back the daemon's start,
    /// and so its READY: startup cleans them up in the background.
    #[tokio::test]
    async fn startup_reports_ready_without_waiting_for_workers_to_stop() {
        use std::os::unix::fs::PermissionsExt as _;
        let _host_builder = ployz_build::test_support::hold_host_builder();
        let root = TestDir::new("ployzd-builder-slow-stop");
        let (config, _socket) = test_config(&root.0, ContainerMode::Absent);
        fs::set_permissions(&root.0, fs::Permissions::from_mode(0o700)).unwrap();
        let policy = ployz_build::HostPolicy {
            state_directory: root.0.clone(),
            docker: root.0.join("docker"),
            ..Default::default()
        };
        let builder = ployz_build::builder_name();
        // Builder names are this user's on the whole host, and a slot whose
        // builder another test's Buildx process names stays quarantined. Slots
        // 250 and 251 are this test's alone.
        let workers = [
            format!("buildx_buildkit_{builder}-2500"),
            format!("buildx_buildkit_{builder}-2510"),
        ];
        // Each worker takes 11s to stop while `slow` exists.
        fs::write(root.0.join("slow"), "").unwrap();
        fs::write(
            &policy.docker,
            format!(
                r#"#!/bin/sh
root=$(dirname "$0")
printf '%s\n' "$*" >> "$root/calls"
case "$1 $2" in
  'ps --all') printf '%s\n' {first} {second} ;;
  'inspect --type') case "$6" in {first}|{second}) printf '%s\n' '{{"Id":"id-'"$6"'","Config":{{"Image":"{image}","Env":["PLOYZ_BUILD_OWNER={uid}"]}}}}' ;; esac ;;
  'stop --time') waited=0; while [ -f "$root/slow" ] && [ $waited -lt 110 ]; do sleep 0.1; waited=$((waited + 1)); done ;;
esac
exit 0
"#,
                first = workers[0],
                second = workers[1],
                image = ployz_build::BUILDKIT_IMAGE,
                uid = rustix::process::getuid().as_raw()
            ),
        )
        .unwrap();
        fs::set_permissions(&policy.docker, fs::Permissions::from_mode(0o700)).unwrap();
        let run_dir = config.socket.parent().unwrap().to_owned();
        let claimed = MachineApiSocket::claim(&config.socket).unwrap();
        let started = std::time::Instant::now();
        let mut daemon = Daemon::start_with_build_policy(config, claimed, policy, run_dir)
            .await
            .unwrap();
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "start waited on the workers' stop: {:?}",
            started.elapsed()
        );
        assert!(!*daemon.builds_cleaned.borrow());
        fs::remove_file(root.0.join("slow")).unwrap();
        daemon
            .builds_cleaned
            .wait_for(|cleaned| *cleaned)
            .await
            .unwrap();
        let calls = fs::read_to_string(root.0.join("calls")).unwrap();
        assert_eq!(
            calls
                .lines()
                .filter(|call| call.starts_with("stop "))
                .count(),
            2,
            "{calls}"
        );
        for worker in &workers {
            assert!(
                calls.contains(&format!("rm --force id-{worker}")),
                "{calls}"
            );
        }
        daemon.request_stop();
        daemon.wait().await.unwrap();
    }

    #[test]
    fn a_refused_start_leaves_its_refusal_and_a_failed_one_leaves_none() {
        let root = TestDir::new("ployzd-daemon-refusal-file");
        fs::create_dir_all(&root.0).unwrap();
        let refusal = StartupRefusal::new(&root.0);

        record_refusal(&refusal, &Error::Io(io::Error::other("transient")));
        assert_eq!(refusal.read(), None);

        record_refusal(
            &refusal,
            &Error::Network(NetworkError::WireGuardConflict {
                reason: "the existing device listen port differs from the mesh port",
                recovery: "delete ployz-wg",
            }),
        );
        assert_eq!(
            refusal.read().map(|read| read.to_string()).as_deref(),
            Some(
                "ployzd refused to start: refusing to change the retained WireGuard interface: the existing device listen port differs from the mesh port; safe recovery: delete ployz-wg"
            )
        );
    }

    #[test]
    fn a_refused_start_closes_queued_connections_and_a_failed_one_keeps_them() {
        use std::{io::Read as _, os::unix::net::UnixStream, time::Duration};

        let root = TestDir::new("ployzd-daemon-refused");
        let (config, socket) = test_config(&root.0, ContainerMode::Absent);
        let claimed = MachineApiSocket::claim(&config.socket).unwrap();
        let queue = || {
            let client = UnixStream::connect(&socket).unwrap();
            client
                .set_read_timeout(Some(Duration::from_millis(200)))
                .unwrap();
            client
        };
        let refusals = [
            NetworkError::WireGuardConflict {
                reason: "unrelated identity",
                recovery: "recovery",
            },
            NetworkError::DockerNetworkConflict {
                expected: String::new(),
                observed: String::new(),
                reason: "containers are attached".to_owned(),
                recovery: "recovery",
            },
        ];

        let mut kept = queue();
        close_queued_if_refused(&claimed.listener, &Error::Io(io::Error::other("transient")));
        assert!(
            kept.read(&mut [0; 1]).is_err(),
            "a transient failure leaves the connection for the next start"
        );
        for refusal in refusals {
            let mut refused = queue();
            close_queued_if_refused(&claimed.listener, &Error::Network(refusal));
            assert_eq!(refused.read(&mut [0; 1]).unwrap(), 0);
        }
        assert_eq!(kept.read(&mut [0; 1]).unwrap(), 0);
    }

    #[tokio::test]
    async fn absent_containers_start_without_container_capabilities() {
        let root = TestDir::new("ployzd-daemon-absent");
        let (config, socket) = test_config(&root.0, ContainerMode::Absent);
        let daemon = Daemon::start(config).await.unwrap();
        let description = describe(&socket).await;
        assert!(description.supports(DESCRIBE_CONTRACT_CAPABILITY));
        assert!(description.supports(CERTIFICATE_POLICY_CAPABILITY));
        assert!(!description.supports(LIST_CONTAINERS_CAPABILITY));
        daemon.request_stop();
        daemon.wait().await.unwrap();
    }

    /// A daemon start runs again the Close of a preview its record left Closing. This one
    /// has no Docker, so the Close stays Closing and the daemon says so.
    #[tokio::test]
    async fn a_daemon_start_resumes_a_close_its_record_left_closing() {
        let root = TestDir::new("ployzd-daemon-resume-close");
        let (config, _) = test_config(&root.0, ContainerMode::Absent);
        let machine = LocalMachineStore::open(&config.data_dir)
            .unwrap()
            .record()
            .id();
        let home = ployz_core::PreviewHome::of(&machine);
        let preview =
            ployz_core::Namespace::parse(format!("pv-0123456789abcdef-{home}-00c0ffee")).unwrap();
        let approvals =
            ployzd_core::machine::local_machine::ConsumptionLog::spawn(&config.data_dir).unwrap();
        approvals.open_preview(&preview).await.unwrap().unwrap();
        approvals.begin_close(&preview).await.unwrap().unwrap();
        approvals.close();
        let (capture, _logging) = ployzd_core::diag::test_support::capture();

        let daemon = Daemon::start(config).await.unwrap();
        let resumed = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while !capture.text().contains("preview stays closing") {
                tokio::task::yield_now().await;
            }
        })
        .await;
        daemon.request_stop();
        daemon.wait().await.unwrap();

        assert!(resumed.is_ok(), "{}", capture.text());
        assert!(
            capture.text().contains(preview.as_str()),
            "{}",
            capture.text()
        );
    }

    #[tokio::test]
    async fn second_start_on_same_socket_fails() {
        let root = TestDir::new("ployzd-daemon-bind");
        fs::create_dir_all(&root.0).unwrap();
        let socket = root.0.join("run/ployz.sock");
        let first = Daemon::start(DaemonConfig {
            data_dir: root.0.join("data-a"),
            socket: socket.clone(),
            units: UnitSupervision::External,
            machine_api_address: None,
            containerd_socket: None,
            volume_plugin_socket: None,
            containers: ContainerMode::Absent,
            management: test_management(),
        })
        .await
        .unwrap();
        let second = Daemon::start(DaemonConfig {
            data_dir: root.0.join("data-b"),
            socket,
            units: UnitSupervision::External,
            machine_api_address: None,
            containerd_socket: None,
            volume_plugin_socket: None,
            containers: ContainerMode::Absent,
            management: test_management(),
        })
        .await;
        assert!(second.is_err());
        first.request_stop();
        first.wait().await.unwrap();
    }

    #[tokio::test]
    async fn incompatible_state_refuses_start_before_claiming_the_socket() {
        let root = TestDir::new("ployzd-incompatible");
        let (config, socket) = test_config(&root.0, ContainerMode::Absent);
        fs::create_dir(&config.data_dir).unwrap();
        fs::write(config.data_dir.join("machine.json"), b"{}").unwrap();
        fs::write(config.data_dir.join("upgrade-attempt.json"), b"unreadable").unwrap();
        assert!(matches!(
            Daemon::start(config).await,
            Err(Error::Store(StoreError::IncompatibleRecord))
        ));
        assert!(!socket.parent().unwrap().exists());
    }

    #[tokio::test]
    async fn restart_keeps_machine_id_and_leave_leaves_an_uninitialized_machine_alone() {
        let root = TestDir::new("ployzd-daemon-reset");
        let (config, socket) = test_config(&root.0, ContainerMode::Absent);
        let data_dir = config.data_dir.clone();
        let daemon = Daemon::start(config).await.unwrap();
        let first = describe(&socket).await;
        daemon.request_stop();
        daemon.wait().await.unwrap();

        let (config, socket) = test_config(&root.0, ContainerMode::Absent);
        let daemon = Daemon::start(config).await.unwrap();
        assert_eq!(describe(&socket).await.machine_id, first.machine_id);
        assert_eq!(
            leave(&socket).await,
            ployz_core::Left::Left {
                phase: ployz_core::LeftPhase::Uninitialized,
                reset_warning: None,
            }
        );
        assert_eq!(describe(&socket).await.machine_id, first.machine_id);
        daemon.request_stop();
        daemon.wait().await.unwrap();
        assert!(data_dir.exists());
    }

    #[tokio::test]
    async fn a_panicking_record_mutation_shuts_the_daemon_down() {
        let root = TestDir::new("ployzd-daemon-owner-panic");
        let (config, _socket) = test_config(&root.0, ContainerMode::Absent);
        let daemon = Daemon::start(config).await.unwrap();
        let owner = daemon.local.clone();
        let waiting = tokio::spawn(daemon.wait());

        assert!(
            owner
                .mutate(|_| -> () { panic!("store invariant violated") })
                .await
                .is_err()
        );

        let error = tokio::time::timeout(std::time::Duration::from_secs(10), waiting)
            .await
            .expect("the daemon exits after its record owner stops")
            .unwrap()
            .unwrap_err();
        assert!(
            error.to_string().contains("record owner stopped"),
            "unexpected shutdown error: {error}"
        );
    }

    #[tokio::test]
    async fn reset_completes_while_a_client_holds_the_socket() {
        let root = TestDir::new("ployzd-daemon-reset-held");
        let (config, socket) = test_config(&root.0, ContainerMode::Absent);
        let data_dir = config.data_dir.clone();
        let daemon = Daemon::start(config).await.unwrap();
        let _held = tokio::net::UnixStream::connect(&socket).await.unwrap();
        reset(&daemon).await;
        tokio::time::timeout(std::time::Duration::from_secs(10), daemon.wait())
            .await
            .expect("reset shutdown must not wait on a held Machine API connection")
            .unwrap();
        assert!(!data_dir.exists());
    }

    /// Cloud sends Leave over the management transport, and its reply is Cloud's only
    /// proof of the reset: for the last Server nothing is left to ask afterwards.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_leave_over_management_gets_its_reply_through_the_reset() {
        use ployz_connect::connect::{Connector as _, ManagementRelay, SystemConnector};

        let (_relays, relay_url, _relay) = iroh::test_utils::run_relay_server().await.unwrap();
        let root = TestDir::new("ployzd-daemon-leave-reply");
        let (mut config, _) = test_config(&root.0, ContainerMode::Absent);
        config.management = ManagementConfig {
            relay: ployzd_core::management::Relay::Only(relay_url.clone()),
            port: 0,
            relay_tls: iroh::tls::CaTlsConfig::insecure_skip_verify(),
        };
        let daemon = Daemon::start(config).await.unwrap();
        // An approved Device's own connection, the Full caller a Leave over management needs.
        let client = iroh::SecretKey::generate();
        let device = ployz_core::DeviceKey::from_bytes(*client.public().as_bytes());
        let machine = daemon
            .local
            .mutate(move |store| {
                store
                    .approve_device(device)
                    .map(|_| store.record().management_secret().public_key())
            })
            .await
            .unwrap()
            .unwrap();
        let capability = ployz_core::ManagementCapability::new(machine, client.to_bytes());
        let channel = SystemConnector::new("/ployz-missing-ssh-client")
            .with_management_relay(ManagementRelay::custom(
                relay_url,
                iroh::tls::CaTlsConfig::insecure_skip_verify(),
            ))
            .connect(
                &ployz_connect::context::Connection::management(capability.to_secret_string())
                    .unwrap(),
            )
            .await
            .unwrap();
        daemon
            .local
            .mutate(LocalMachineStore::begin_reset)
            .await
            .unwrap()
            .unwrap();
        let waiting = tokio::spawn(daemon.wait());

        let left = tokio::time::timeout(
            std::time::Duration::from_secs(20),
            MachineRpcClient::new(channel).leave(
                op::Leave::into_request(LeaveRequest::default())
                    .encode()
                    .unwrap(),
            ),
        )
        .await
        .expect("the Leave reply must not wait out the connection's idle timeout")
        .expect("the reset must not drop the Leave reply")
        .into_inner()
        .decode_response()
        .unwrap();
        assert_eq!(
            left.decode::<op::Leave>().unwrap(),
            ployz_core::Left::Left {
                phase: ployz_core::LeftPhase::Resetting,
                reset_warning: None,
            }
        );
        waiting.await.unwrap().unwrap();
    }

    fn interrupted_reset(data_dir: &Path) -> (ployz_core::MachineId, InterruptedReset) {
        let mut store = LocalMachineStore::open(data_dir).unwrap();
        let id = store.record().id();
        store.begin_reset().unwrap();
        drop(store);
        match LocalMachineStore::open_with_admission(data_dir, data_dir.join(".run")).unwrap() {
            Opened::Resetting(interrupted) => (id, interrupted),
            Opened::Ready(_) => panic!("a begun reset must reopen as Resetting"),
        }
    }

    #[tokio::test]
    async fn interrupted_reset_removes_network_before_clearing_the_data_dir() {
        let root = TestDir::new("ployzd-interrupted-reset");
        let data_dir = root.0.join("data");
        let (old_id, interrupted) = interrupted_reset(&data_dir);
        let machine_json = data_dir.join("machine.json");

        let store = finish_interrupted_reset(interrupted, async {
            assert!(
                machine_json.exists(),
                "networking is removed before the record"
            );
            Ok(())
        })
        .await
        .unwrap();

        assert_ne!(store.record().id(), old_id);
        assert_eq!(
            store.record().phase(),
            ployz_core::LocalMachinePhase::Uninitialized
        );
    }

    /// A reset killed while it clears the data directory, as systemd does when
    /// the reset outlives the unit's stop timeout, must leave a directory the
    /// next start still recognises as a reset to finish.
    #[tokio::test]
    async fn data_dir_cleanup_that_stops_partway_keeps_the_reset_for_retry() {
        use std::os::unix::fs::PermissionsExt as _;

        let root = TestDir::new("ployzd-partial-reset-cleanup");
        let data_dir = root.0.join("data");
        let mut store = LocalMachineStore::open(&data_dir).unwrap();
        let old_id = store.record().id();
        for n in 0..8 {
            let dir = data_dir.join(format!("state-{n}"));
            fs::create_dir(&dir).unwrap();
            fs::write(dir.join("rows"), b"rows").unwrap();
        }
        store.begin_reset().unwrap();
        drop(store);
        let Opened::Resetting(interrupted) =
            LocalMachineStore::open_with_admission(&data_dir, data_dir.join(".run")).unwrap()
        else {
            panic!("a begun reset must reopen as Resetting");
        };
        // Stop the cleanup at an entry the directory lists after the record where
        // there is one: a cleanup in listing order would already have removed the
        // record there.
        let listed: Vec<_> = fs::read_dir(&data_dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        let state = |name: &&std::ffi::OsString| name.to_string_lossy().starts_with("state-");
        let stuck = listed
            .iter()
            .skip_while(|name| *name != "machine.json")
            .find(state)
            .or_else(|| listed.iter().find(state))
            .map(|name| data_dir.join(name))
            .unwrap();
        fs::set_permissions(&stuck, fs::Permissions::from_mode(0o500)).unwrap();
        if fs::write(stuck.join("probe"), b"").is_ok() {
            eprintln!(
                "skipped: root ignores directory permissions, so nothing can stop the cleanup"
            );
            fs::set_permissions(&stuck, fs::Permissions::from_mode(0o700)).unwrap();
            return;
        }

        let result = finish_interrupted_reset(interrupted, async { Ok(()) }).await;

        assert!(
            result.is_err(),
            "the cleanup stopped at {}",
            stuck.display()
        );
        let Opened::Resetting(interrupted) =
            LocalMachineStore::open_with_admission(&data_dir, data_dir.join(".run")).unwrap()
        else {
            panic!("a partly cleared data directory must reopen as Resetting");
        };
        assert_eq!(interrupted.record().id(), old_id);
        fs::set_permissions(&stuck, fs::Permissions::from_mode(0o700)).unwrap();
        let store = finish_interrupted_reset(interrupted, async { Ok(()) })
            .await
            .unwrap();
        assert_ne!(store.record().id(), old_id);
        assert_eq!(
            store.record().phase(),
            ployz_core::LocalMachinePhase::Uninitialized
        );
    }

    #[tokio::test]
    async fn failed_network_removal_keeps_interrupted_reset_identity_for_retry() {
        let root = TestDir::new("ployzd-interrupted-network-reset-retry");
        let data_dir = root.0.join("data");
        let (old_id, interrupted) = interrupted_reset(&data_dir);
        let result = finish_interrupted_reset(interrupted, async {
            Err(NetworkError::WireGuardConflict {
                reason: "unrelated identity",
                recovery: "recovery",
            })
        })
        .await;
        assert!(matches!(result, Err(Error::Network(_))));
        let record: ployzd_core::machine::LocalMachineRecord =
            serde_json::from_slice(&fs::read(data_dir.join("machine.json")).unwrap()).unwrap();
        assert_eq!(record.id(), old_id);
        assert_eq!(record.phase(), ployz_core::LocalMachinePhase::Resetting);
        let Opened::Resetting(interrupted) =
            LocalMachineStore::open_with_admission(&data_dir, data_dir.join(".run")).unwrap()
        else {
            panic!("network cleanup failure must remain retryable");
        };
        let store = finish_interrupted_reset(interrupted, async {
            assert!(data_dir.join("machine.json").exists());
            Ok(())
        })
        .await
        .unwrap();
        assert_ne!(store.record().id(), old_id);
        assert_eq!(
            store.record().phase(),
            ployz_core::LocalMachinePhase::Uninitialized
        );
    }

    #[tokio::test]
    async fn failed_network_removal_keeps_live_reset_identity_for_retry() {
        let root = TestDir::new("ployzd-live-network-reset-retry");
        let data_dir = root.0.join("data");
        let mut store = LocalMachineStore::open(&data_dir).unwrap();
        let old_id = store.record().id();
        store.begin_reset().unwrap();
        let owner = ployzd_core::machine::RecordOwner::spawn(store).unwrap();
        let result = finish_reset(&owner, async {
            Err(NetworkError::Io(io::Error::other(
                "Docker network still attached",
            )))
        })
        .await;
        assert!(matches!(result, Err(Error::Network(_))));
        let record: ployzd_core::machine::LocalMachineRecord =
            serde_json::from_slice(&fs::read(data_dir.join("machine.json")).unwrap()).unwrap();
        assert_eq!(record.id(), old_id);
        assert_eq!(record.phase(), ployz_core::LocalMachinePhase::Resetting);
    }
}
