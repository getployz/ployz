use std::{
    collections::HashMap,
    net::{Ipv6Addr, SocketAddr},
    os::unix::fs::FileTypeExt,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use bollard::models::{ContainerCreateBody, HostConfig, Mount, MountType};
use ployz_core::{
    ImageIngestDestination, ImageIngestOpened, ImageIngestReason, ManagementAddress, PinnedImage,
    RpcError, labels,
};
use tokio::{net::TcpStream, sync::Mutex};

use crate::network::UNREGISTRY_PORT;

use super::{DesiredContainer, Error, LocalDocker, ManagedService};

/// The helper runs with host networking and the containerd socket, and any image route
/// can write the tag, so only the index digest names it.
pub const IMAGE: PinnedImage = PinnedImage::new(
    "ghcr.io/psviderski/unregistry:0.4.1@sha256:7297f3bb6f503515991e81e249dab81c23d2c350323fc209e3eaa8507a5970b1",
);
const NAME: &str = "ployz-unregistry";
const CONTAINER_SOCKET_PARENT: &str = "/run/ployz-containerd";
const READY_RETRY: Duration = Duration::from_millis(10);
const READY_TIMEOUT: Duration = Duration::from_secs(5);
const SOCKETS: &[&str] = &[
    "/run/containerd/containerd.sock",
    "/run/docker/containerd/containerd.sock",
    "/var/run/containerd/containerd.sock",
    "/var/run/docker/containerd/containerd.sock",
];

/// Store and socket gates for image ingest on this Machine.
pub(crate) enum ImageIngestPrerequisite {
    Ready(PathBuf),
    UnsupportedStore,
    MissingSocket,
}

impl ImageIngestPrerequisite {
    fn socket(self) -> Result<PathBuf, RpcError> {
        match self {
            Self::Ready(socket) => Ok(socket),
            Self::UnsupportedStore => Err(ImageIngestReason::UnsupportedContainerdStore
                .rpc_error("Docker is not using the containerd image store")),
            Self::MissingSocket => Err(ImageIngestReason::ContainerdSocketMissing
                .rpc_error("no containerd socket was detected")),
        }
    }
}

/// Disposable Direct Image Transfer helper for one Machine.
pub struct ImageIngest {
    configured_socket: Option<PathBuf>,
    docker: Option<LocalDocker>,
    reconciliation: Mutex<()>,
}

impl ImageIngest {
    /// Image ingest that reconciles the helper on every `open`.
    #[must_use]
    pub fn new(configured_socket: Option<PathBuf>, docker: Option<LocalDocker>) -> Arc<Self> {
        Arc::new(Self {
            configured_socket,
            docker,
            reconciliation: Mutex::new(()),
        })
    }

    /// Start the helper if needed and return the Management Address TCP destination.
    ///
    /// # Errors
    ///
    /// Returns a named ingest RPC error when the Machine cannot ingest, or when
    /// the helper fails to start.
    pub async fn open(
        &self,
        management_address: ManagementAddress,
    ) -> Result<ImageIngestOpened, RpcError> {
        let opened = ImageIngestOpened {
            destination: ImageIngestDestination {
                management_address,
                port: UNREGISTRY_PORT,
            },
        };
        let Some(docker) = &self.docker else {
            return Err(ImageIngestReason::DockerUnavailable.rpc_error("Docker is not available"));
        };
        let socket = match docker
            .image_ingest_prerequisite(self.configured_socket.as_deref())
            .await
        {
            Ok(prerequisite) => prerequisite.socket()?,
            Err(error) => {
                return Err(ImageIngestReason::DockerUnavailable
                    .rpc_error(ployz_core::error_chain::inline(&error)));
            }
        };
        let _reconciliation = self.reconciliation.lock().await;
        docker
            .reconcile_unregistry(management_address.0, &socket)
            .await
            .map_err(|error| {
                ImageIngestReason::StartFailed.rpc_error(ployz_core::error_chain::inline(&error))
            })?;
        wait_for_unregistry(SocketAddr::from((management_address.0, UNREGISTRY_PORT)))
            .await
            .map_err(|error| {
                ImageIngestReason::StartFailed.rpc_error(ployz_core::error_chain::inline(&error))
            })?;
        Ok(opened)
    }

    /// Pull the helper's pinned image when Docker lacks it, so the first `open` on this
    /// Machine, on a Deploy's critical path, starts the helper without fetching it.
    /// Nothing waits for this: a pull that fails leaves `open` to pull it as before.
    /// Holding the reconciliation lock makes an `open` that arrives meanwhile wait for
    /// this pull rather than start a second one.
    ///
    /// # Errors
    ///
    /// Returns when Docker can't say whether it holds the image, or the pull fails.
    pub async fn prepare(&self) -> Result<(), Error> {
        let Some(docker) = &self.docker else {
            return Ok(());
        };
        if !matches!(
            docker
                .image_ingest_prerequisite(self.configured_socket.as_deref())
                .await?,
            ImageIngestPrerequisite::Ready(_)
        ) {
            return Ok(());
        }
        let _reconciliation = self.reconciliation.lock().await;
        crate::docker_image::prepare_image(
            docker.client(),
            IMAGE.as_str(),
            ployz_core::PullPolicy::Missing,
            None,
        )
        .await
        .map_err(Error::ImagePull)
    }

    /// Remove the disposable helper, including one left by a previous process.
    ///
    /// # Errors
    ///
    /// Returns when Docker cannot remove the helper.
    pub async fn shutdown(&self) -> Result<(), Error> {
        let Some(docker) = &self.docker else {
            return Ok(());
        };
        let _reconciliation = self.reconciliation.lock().await;
        ManagedService::new(docker.clone(), NAME)
            .remove()
            .await
            .map_err(Into::into)
    }

    /// Which process of the helper runs now, as its Container's ID and start time, or
    /// `None` when none runs. A request one process took ends with that process.
    ///
    /// # Errors
    /// Docker isn't available, didn't answer, or named no process for a running helper.
    pub async fn process(&self) -> Result<Option<String>, ProcessUnread> {
        let Some(docker) = &self.docker else {
            return Err(ProcessUnread::NoDocker);
        };
        match super::inspect::inspect(docker.client(), NAME).await {
            Ok(None) => Ok(None),
            Ok(Some(helper)) if helper.has_no_process() => Ok(None),
            Ok(Some(helper)) => helper.process().map(Some).ok_or(ProcessUnread::Unnamed),
            Err(error) => Err(ProcessUnread::Docker(error)),
        }
    }
}

/// Docker couldn't say which process of Image Ingest runs.
#[derive(Debug, thiserror::Error)]
pub enum ProcessUnread {
    #[error("Docker is not available to say which Image Ingest process runs")]
    NoDocker,
    #[error("Docker didn't say which Image Ingest process runs")]
    Docker(#[source] bollard::errors::Error),
    #[error("Docker reports Image Ingest running without naming its process")]
    Unnamed,
}

async fn wait_for_unregistry(address: SocketAddr) -> Result<(), Error> {
    tokio::time::timeout(READY_TIMEOUT, async {
        loop {
            if TcpStream::connect(address).await.is_ok() {
                return;
            }
            tokio::time::sleep(READY_RETRY).await;
        }
    })
    .await
    .map_err(|_| Error::UnregistryNotReady {
        address,
        timeout: READY_TIMEOUT,
    })
}

impl LocalDocker {
    /// Whether Docker's image store and a containerd socket are ready for ingest.
    ///
    /// # Errors
    ///
    /// Returns when Docker info cannot be read.
    pub(crate) async fn image_ingest_prerequisite(
        &self,
        configured_socket: Option<&Path>,
    ) -> Result<ImageIngestPrerequisite, Error> {
        if !self.uses_containerd_store().await? {
            return Ok(ImageIngestPrerequisite::UnsupportedStore);
        }
        Ok(match detect_socket(configured_socket) {
            Some(socket) => ImageIngestPrerequisite::Ready(socket),
            None => ImageIngestPrerequisite::MissingSocket,
        })
    }

    /// Reconcile the image-ingest helper against observed Docker state.
    ///
    /// # Errors
    ///
    /// Returns when the helper cannot be created or started.
    pub(crate) async fn reconcile_unregistry(
        &self,
        management_address: Ipv6Addr,
        socket: &Path,
    ) -> Result<(), Error> {
        ManagedService::new(self.clone(), NAME)
            .ensure(DesiredContainer::new(
                IMAGE,
                unregistry_config(socket, management_address),
                &[],
            ))
            .await?;
        Ok(())
    }
}

fn unregistry_config(socket: &Path, management_address: Ipv6Addr) -> ContainerCreateBody {
    let parent = socket_parent(socket).expect("validated containerd socket parent");
    let socket_name = socket
        .file_name()
        .expect("validated containerd socket filename")
        .to_string_lossy();
    let container_socket = format!("{CONTAINER_SOCKET_PARENT}/{socket_name}");
    ContainerCreateBody {
        env: Some(vec![
            format!("UNREGISTRY_ADDR=[{management_address}]:{UNREGISTRY_PORT}"),
            "UNREGISTRY_CONTAINERD_NAMESPACE=moby".into(),
            format!("UNREGISTRY_CONTAINERD_SOCK={container_socket}"),
        ]),
        labels: Some(HashMap::from([(labels::MANAGED.into(), String::new())])),
        host_config: Some(HostConfig {
            mounts: Some(vec![Mount {
                typ: Some(MountType::BIND),
                source: Some(parent.to_string_lossy().into_owned()),
                target: Some(CONTAINER_SOCKET_PARENT.into()),
                read_only: Some(true),
                ..Default::default()
            }]),
            network_mode: Some("host".into()),
            log_config: Some(super::container_log_config()),
            ..Default::default()
        }),
        ..Default::default()
    }
}

fn detect_socket(configured: Option<&Path>) -> Option<PathBuf> {
    if let Some(path) = configured {
        return path
            .canonicalize()
            .ok()
            .filter(|path| is_socket(path) && socket_parent(path).is_some());
    }
    SOCKETS.iter().map(Path::new).find_map(|path| {
        path.canonicalize()
            .ok()
            .filter(|path| is_socket(path) && socket_parent(path).is_some())
    })
}

fn socket_parent(socket: &Path) -> Option<&Path> {
    socket.file_name()?;
    socket.parent().filter(|parent| *parent != Path::new("/"))
}

fn is_socket(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|metadata| metadata.file_type().is_socket())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ployz_core::{
        AdvertisedEndpoint, LocalMachinePhase, MACHINE_API_PORT, Machine, MachineId, MachineName,
        WireGuardPublicKey,
    };

    /// Management address unregistry would bind when this Machine is active.
    fn unregistry_management_address(
        phase: &LocalMachinePhase,
        machine: Option<&Machine>,
    ) -> Option<Ipv6Addr> {
        match phase {
            LocalMachinePhase::Joining | LocalMachinePhase::Participating => {
                machine.map(|machine| machine.management_address().0)
            }
            LocalMachinePhase::Uninitialized
            | LocalMachinePhase::Resetting
            | LocalMachinePhase::Unrecognized(_) => None,
        }
    }

    fn machine() -> Machine {
        Machine {
            labels: Default::default(),
            accepts_builds: true,
            accepts_services: true,
            accepts_ingress: true,
            id: MachineId::parse("a".repeat(32)).unwrap(),
            name: MachineName::parse("machine-2").unwrap(),
            subnet: "10.210.2.0/24".parse().unwrap(),
            public_key: WireGuardPublicKey([2; 32]),
            public_ip: None,
            advertised_endpoints: vec![AdvertisedEndpoint(
                format!("192.0.2.2:{MACHINE_API_PORT}").parse().unwrap(),
            )],
            runtime: Default::default(),
            join_approval: None,
            build_concurrency: None,
        }
    }

    #[test]
    fn joining_machine_exposes_an_unregistry_management_address() {
        let machine = machine();
        assert_eq!(
            unregistry_management_address(&LocalMachinePhase::Joining, Some(&machine)),
            Some("fdcc:202:202:202:202:202:202:202".parse().unwrap())
        );
        assert_eq!(
            unregistry_management_address(&LocalMachinePhase::Participating, Some(&machine)),
            Some("fdcc:202:202:202:202:202:202:202".parse().unwrap())
        );
        assert_eq!(
            unregistry_management_address(&LocalMachinePhase::Uninitialized, Some(&machine)),
            None
        );
        assert_eq!(
            unregistry_management_address(&LocalMachinePhase::Resetting, Some(&machine)),
            None
        );
        assert_eq!(
            unregistry_management_address(&LocalMachinePhase::Joining, None),
            None
        );
    }

    #[test]
    fn the_unregistry_container_is_marked_managed_without_a_namespace() {
        let config = unregistry_config(
            Path::new("/run/containerd/containerd.sock"),
            "fdcc:202:202:202:202:202:202:202".parse().unwrap(),
        );
        assert_eq!(
            config.labels,
            Some(HashMap::from([(labels::MANAGED.to_owned(), String::new())]))
        );
    }

    #[test]
    fn ingest_prerequisites_map_to_named_reasons() {
        let unsupported = ImageIngestPrerequisite::UnsupportedStore
            .socket()
            .unwrap_err();
        assert_eq!(
            unsupported.evidence::<ImageIngestReason>(),
            Some(ImageIngestReason::UnsupportedContainerdStore)
        );
        let missing = ImageIngestPrerequisite::MissingSocket.socket().unwrap_err();
        assert_eq!(
            missing.evidence::<ImageIngestReason>(),
            Some(ImageIngestReason::ContainerdSocketMissing)
        );
        let socket = PathBuf::from("/run/containerd/containerd.sock");
        assert_eq!(
            ImageIngestPrerequisite::Ready(socket.clone())
                .socket()
                .unwrap(),
            socket
        );
    }

    #[test]
    fn configured_containerd_socket_wins_and_regular_files_are_rejected() {
        let root = std::env::temp_dir().join(format!("ployz-unregistry-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let regular = root.join("regular");
        std::fs::write(&regular, "not a socket").unwrap();
        assert_ne!(detect_socket(Some(&regular)), Some(regular));
        let socket = root.join("containerd.sock");
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        assert_eq!(detect_socket(Some(&socket)), Some(socket.clone()));
        let alias = root.join("configured.sock");
        std::os::unix::fs::symlink(&socket, &alias).unwrap();
        assert_eq!(detect_socket(Some(&alias)), Some(socket));
        drop(listener);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn socket_mount_rejects_a_root_parent_and_requires_a_filename() {
        assert_eq!(socket_parent(Path::new("/containerd.sock")), None);
        assert_eq!(socket_parent(Path::new("/")), None);
        assert_eq!(
            socket_parent(Path::new("/run/containerd/containerd.sock")),
            Some(Path::new("/run/containerd"))
        );
    }

    #[test]
    fn unregistry_uses_host_network_and_a_read_only_socket_parent_mount() {
        let root = temp_root("config");
        let socket = root.join("containerd.sock");
        let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let config = unregistry_config(&socket, "fdcc::2".parse().unwrap());

        assert_eq!(
            config.env,
            Some(vec![
                format!("UNREGISTRY_ADDR=[fdcc::2]:{UNREGISTRY_PORT}"),
                "UNREGISTRY_CONTAINERD_NAMESPACE=moby".into(),
                format!("UNREGISTRY_CONTAINERD_SOCK={CONTAINER_SOCKET_PARENT}/containerd.sock"),
            ])
        );
        assert_eq!(config.exposed_ports, None);
        let host = config.host_config.unwrap();
        assert_eq!(host.network_mode.as_deref(), Some("host"));
        assert_eq!(host.port_bindings, None);
        assert_eq!(host.restart_policy, None);
        assert_eq!(host.log_config, Some(crate::docker::container_log_config()));
        assert_eq!(
            host.mounts,
            Some(vec![Mount {
                typ: Some(MountType::BIND),
                source: Some(root.to_string_lossy().into_owned()),
                target: Some(CONTAINER_SOCKET_PARENT.into()),
                read_only: Some(true),
                ..Default::default()
            }])
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn readiness_waits_until_the_endpoint_accepts_tcp() {
        let reservation = std::net::TcpListener::bind((Ipv6Addr::LOCALHOST, 0)).unwrap();
        let address = reservation.local_addr().unwrap();
        drop(reservation);

        let waiting = tokio::spawn(wait_for_unregistry(address));
        tokio::task::yield_now().await;
        assert!(!waiting.is_finished());

        let _listener = tokio::net::TcpListener::bind(address).await.unwrap();
        tokio::time::advance(std::time::Duration::from_millis(10)).await;
        assert!(waiting.await.unwrap().is_ok());
    }

    fn temp_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "ployz-unregistry-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        root
    }
}
