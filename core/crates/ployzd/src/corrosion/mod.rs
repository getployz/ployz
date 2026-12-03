//! Corrosion process, API, and replicated-store integration.

mod admin;
mod api;
mod certificate;
mod link;
mod machine_view;
mod publisher;
mod service;
mod store;
mod watch;

#[cfg(test)]
pub(crate) mod fake_cluster;
#[cfg(test)]
mod integration_tests;
#[cfg(test)]
pub(crate) mod store_tests;

pub(crate) use admin::MembershipStates;
pub use admin::{AdminClient, MembershipState};
use api::Statement;
pub(crate) use api::{ApiClient, RowEvent, Subscription};
pub use certificate::{
    CertificateChallenge, CertificateChallengeError, CertificateMaterial, CertificateMaterialError,
    CertificateRow, published_cover,
};
pub(crate) use link::{ClusterContext, ClusterLink};
pub use machine_view::{MachineView, MachinesSnapshot, ViewedMachines};
pub use publisher::{LiveRuntime, run_machine_publisher, wait_for_catch_up};
pub use service::{
    CorrosionConfig, CorrosionPaths, DEFAULT_CONTAINER_NAME, IMAGE, RunningCorrosion,
    remove_retained,
};
pub(crate) use store::{
    AcmeWrite, ClusterSealing, DeclaredDoors, IngressRouteAck, IngressRouteChange, IngressRouteRow,
    LocalContainerSnapshot, LocalVolumeSnapshot, MachinePublicationGuard, ProxyState, RowTable,
    TableChange, TableRows, decode_machine_row,
};
pub use store::{ReplicatedObservations, ReplicatedStore};
pub(crate) use watch::{ChangeWatch, Debounce, Wake, WatchPolicy};

use std::time::Duration;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    #[error("Corrosion I/O failed")]
    Io(#[from] std::io::Error),
    #[error("Corrosion HTTP request failed")]
    Http(#[from] reqwest::Error),
    #[error("Corrosion JSON failed")]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Value(#[from] ployz_core::ValueError),
    #[error("Corrosion TOML failed")]
    Toml(#[from] toml::ser::Error),
    #[error("Docker operation for Corrosion failed")]
    Docker(#[from] bollard::errors::Error),
    #[error("couldn't pull Corrosion's image from {}", ployz_core::image_registry(.image).unwrap_or("Docker Hub"))]
    ImagePull {
        image: &'static str,
        #[source]
        source: bollard::errors::Error,
    },
    #[error("Corrosion API error: {0}")]
    Api(String),
    #[error("invalid catch-up target: {0}")]
    InvalidCatchUpTarget(&'static str),
    #[error("invalid Corrosion protocol response: {0}")]
    Protocol(String),
    #[error("invalid Corrosion protocol response: subscription snapshot stalled")]
    SnapshotStalled,
}

impl Error {
    /// Whether Corrosion didn't answer in time or the connection to it failed, so the same
    /// request may go through later.
    pub(crate) fn transient(&self) -> bool {
        match self {
            Self::Io(error) => error.kind() == std::io::ErrorKind::TimedOut,
            Self::Http(error) => {
                error.is_timeout() || error.is_connect() || error.is_request() || error.is_body()
            }
            Self::Json(_)
            | Self::Value(_)
            | Self::Toml(_)
            | Self::Docker(_)
            | Self::ImagePull { .. }
            | Self::Api(_)
            | Self::InvalidCatchUpTarget(_)
            | Self::Protocol(_)
            | Self::SnapshotStalled => false,
        }
    }
}

pub(crate) const IO_TIMEOUT: Duration = Duration::from_secs(10);

/// How often a subscriber re-reads its tables even when no change was reported.
/// A quiet table sends nothing after its snapshot, so a stalled subscription looks
/// the same as an idle one, and only the re-read bounds how stale a reader gets.
/// A snapshot still in progress when it fires is a stuck stream, so the subscriber
/// resubscribes instead.
pub(crate) const REFRESH_INTERVAL: Duration = Duration::from_secs(30);

pub(crate) async fn within_io_timeout<T>(
    work: impl std::future::Future<Output = Result<T, Error>>,
) -> Result<T, Error> {
    within(IO_TIMEOUT, work).await
}

pub(crate) async fn within<T>(
    bound: Duration,
    work: impl std::future::Future<Output = Result<T, Error>>,
) -> Result<T, Error> {
    tokio::time::timeout(bound, work).await.unwrap_or_else(|_| {
        Err(Error::Io(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "Corrosion I/O timed out",
        )))
    })
}
