//! Containers whose start failed because their Volume's storage was unavailable: the Volume
//! plugin refused the mount while a Ployz installation was active, or answered nothing while
//! the Machine Pool was missing. Docker never retries such a start, so the daemon makes it
//! again once no installation is active, and keeps trying until the storage is back.

use bollard::models::RestartPolicyNameEnum;
use ployz_core::{ContainerId, QualifiedService, labels::ServiceLabels};

use super::{Lifecycle, inspect::Inspected};
use crate::mutation::{self, MutationGate};

/// A Container whose start storage refused, and that still didn't start.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct StillDown {
    pub(crate) service: Option<QualifiedService>,
    pub(crate) error: String,
    /// Its refused start was an installation's, not a missing Machine Pool's.
    pub(crate) by_installation: bool,
}

impl Lifecycle {
    /// Start each of `candidates` whose last start failed on its Volume's storage, holding
    /// off installations meanwhile. `None` while an installation is still active.
    ///
    /// # Errors
    /// When the installation evidence can't be read.
    pub(crate) async fn start_refused(
        &self,
        gate: &MutationGate,
        candidates: &[ContainerId],
    ) -> Result<Option<Vec<StillDown>>, mutation::Error> {
        let _installation_held_off = match gate.try_mutation() {
            Ok(guard) => guard,
            Err(mutation::Error::Busy) => return Ok(None),
            Err(error) => return Err(error),
        };
        let mut down = Vec::new();
        for container_id in candidates {
            let Ok(inspected) = self.observation.ensure_managed(container_id).await else {
                continue;
            };
            let Some(refusal) = storage_refusal(&inspected) else {
                continue;
            };
            let by_installation = refusal.contains(&mutation::Error::Busy.to_string());
            if let Err(error) = self.start(container_id).await {
                down.push(StillDown {
                    service: inspected
                        .labels()
                        .and_then(|labels| ServiceLabels::parse(labels).ok())
                        .map(|service| service.identity),
                    error: ployz_core::error_chain::inline(&error),
                    by_installation,
                });
            }
        }
        Ok(Some(down))
    }

    /// Every managed Container here that is at rest, for [`Self::start_refused`].
    ///
    /// # Errors
    /// When Docker can't list them.
    pub(crate) async fn managed_at_rest(&self) -> Result<Vec<ContainerId>, super::Error> {
        Ok(self
            .docker
            .managed_at_rest()
            .await?
            .into_iter()
            .map(|(id, _)| id)
            .collect())
    }
}

/// Why storage refused the Container's last start. Docker keeps a failed start's error until
/// a start succeeds, and a stop Ployz makes clears the restart policy first, so a Container
/// someone stopped since has none.
fn storage_refusal(inspected: &Inspected) -> Option<&str> {
    if inspected.restart_policy() == Some(RestartPolicyNameEnum::NO) {
        return None;
    }
    inspected.start_error().filter(|error| {
        error.contains(crate::dataset_layout::MOUNT_ROOT) || error.contains("/VolumeDriver.")
    })
}
