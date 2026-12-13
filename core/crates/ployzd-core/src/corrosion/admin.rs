//! Membership is a short-lived sample of direct WireGuard paths.
//! The catalog remains readable while the independent mesh process restarts.
use super::Error;
use ployz_core::{ManagementAddress, MembershipEvidence, RttObservation};
use ployz_mesh_lab::replication::Paths;
use std::{collections::BTreeMap, path::PathBuf, time::Duration};

pub(crate) type MembershipStates = BTreeMap<ManagementAddress, MembershipEvidence>;

#[derive(Clone, Debug)]
pub struct AdminClient(PathBuf);

impl AdminClient {
    #[must_use]
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self(path.into())
    }

    async fn read(&self) -> Result<Paths, Error> {
        let path = self.0.clone();
        tokio::task::spawn_blocking(move || Paths::read(&path))
            .await
            .map_err(|e| Error::Api(e.to_string()))?
            .map_err(|e| Error::Api(e.to_string()))
    }

    pub(crate) async fn sample_membership(&self) -> Result<MembershipStates, Error> {
        self.membership(Duration::from_secs(1)).await
    }

    pub(crate) async fn membership(&self, bound: Duration) -> Result<MembershipStates, Error> {
        Ok(super::within(bound, self.read()).await?.membership)
    }

    pub async fn member_rtts(&self) -> Result<Vec<RttObservation>, Error> {
        Ok(super::within_io_timeout(self.read()).await?.rtts)
    }
}
