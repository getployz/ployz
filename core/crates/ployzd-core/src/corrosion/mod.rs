//! Local catalog and live path samples from the independent mesh process.

mod admin;
mod api;
mod certificate;
mod link;
mod machine_view;
mod publisher;
mod store;
mod watch;

#[cfg(any(test, feature = "test-support"))]
pub mod fake_cluster;
#[cfg(test)]
mod integration_tests;
#[cfg(test)]
pub(crate) mod store_tests;

pub use admin::AdminClient;
pub(crate) use admin::MembershipStates;
pub use api::ApiClient;
use api::Statement;
pub use certificate::{
    CertificateChallenge, CertificateChallengeError, CertificateMaterial, CertificateMaterialError,
    CertificateRow, published_cover,
};
pub use link::{ClusterContext, ClusterLink};
pub use machine_view::{MachineView, MachinesSnapshot, ViewedMachines};
pub use publisher::{LiveRuntime, run_machine_publisher, wait_for_catch_up};
pub(crate) use store::{
    AcmeWrite, DeclaredDoors, LocalContainerSnapshot, LocalVolumeSnapshot, MachinePublicationGuard,
    RuntimeSnapshot,
};
pub use store::{ClusterSealing, ProxyState};
pub use store::{ReplicatedObservations, ReplicatedStore};
pub use watch::Subscription;
pub(crate) use watch::{ChangeWatch, Wake};

use std::time::Duration;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    #[error("catalog I/O failed")]
    Io(#[from] std::io::Error),
    #[error("catalog storage failed")]
    Storage(#[from] rusqlite::Error),
    #[error("catalog JSON failed")]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Value(#[from] ployz_core::ValueError),
    #[error("catalog API error: {0}")]
    Api(String),
    #[error("invalid catch-up target: {0}")]
    InvalidCatchUpTarget(&'static str),
    #[error("invalid catalog protocol response: {0}")]
    Protocol(String),
}

impl Error {
    #[must_use]
    pub fn out_of_room(&self) -> bool {
        matches!(self, Self::Storage(e) if e.sqlite_error_code() == Some(rusqlite::ErrorCode::DiskFull))
    }

    #[must_use]
    pub fn transient(&self) -> bool {
        match self {
            Self::Io(error) => error.kind() == std::io::ErrorKind::TimedOut,
            Self::Storage(e) => matches!(
                e.sqlite_error_code(),
                Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked)
            ),
            Self::Json(_)
            | Self::Value(_)
            | Self::Api(_)
            | Self::InvalidCatchUpTarget(_)
            | Self::Protocol(_) => false,
        }
    }
}

pub(crate) const IO_TIMEOUT: Duration = Duration::from_secs(10);

/// Periodic re-evaluation includes time-dependent state outside the catalog.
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
            "catalog I/O timed out",
        )))
    })
}
