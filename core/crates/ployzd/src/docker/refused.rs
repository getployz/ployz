use ployz_core::{ContainerId, PROVISIONED_VOLUME_DRIVER, QualifiedService, labels::ServiceLabels};

use super::{Lifecycle, inspect::Inspected};
use crate::mutation::{self, MutationGate};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct FailedStart {
    pub(crate) service: Option<QualifiedService>,
    pub(crate) error: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum RefusedStarts {
    InstallationActive,
    Tried,
}

impl Lifecycle {
    /// Docker never retries a start that its Volume's storage refused, so the daemon makes it
    /// again, holding off installations while it does.
    pub(crate) async fn start_refused(
        &self,
        gate: &MutationGate,
        candidates: &[ContainerId],
    ) -> Result<RefusedStarts, mutation::Error> {
        let _installation_held_off = match gate.try_mutation() {
            Ok(guard) => guard,
            Err(mutation::Error::Busy) => return Ok(RefusedStarts::InstallationActive),
            Err(error) => return Err(error),
        };
        for container_id in candidates {
            let _ = self
                .recovery
                .start_unasked(self, container_id, refused_by_storage)
                .await;
        }
        Ok(RefusedStarts::Tried)
    }

    /// Each of `candidates` Docker should run but whose last start failed.
    pub(crate) async fn failed_starts(&self, candidates: &[ContainerId]) -> Vec<FailedStart> {
        let mut failed = Vec::new();
        for container_id in candidates {
            let Ok(inspected) = self.observation.ensure_managed(container_id).await else {
                continue;
            };
            if inspected.never_restarts() {
                continue;
            }
            if let Some(error) = inspected.start_error() {
                failed.push(FailedStart {
                    service: inspected
                        .labels()
                        .and_then(|labels| ServiceLabels::parse(labels).ok())
                        .map(|service| service.identity),
                    error: error.to_owned(),
                });
            }
        }
        failed
    }

    /// Whether its Volume's storage refused `container_id`'s last start, whatever its restart
    /// policy: the Baton's supervisor starts a governed Container Docker's policy never would.
    pub(crate) async fn storage_refused(
        &self,
        container_id: &ContainerId,
    ) -> Result<bool, super::Error> {
        let inspected = self.observation.ensure_managed(container_id).await?;
        Ok(storage_refused(&inspected))
    }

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

fn refused_by_storage(inspected: &Inspected) -> bool {
    !inspected.never_restarts() && storage_refused(inspected)
}

fn storage_refused(inspected: &Inspected) -> bool {
    inspected.start_error().is_some_and(|error| {
        error.contains(&mutation::Error::Busy.to_string())
            || error.contains(crate::dataset_layout::MOUNT_ROOT)
            || (error.contains("/VolumeDriver.")
                && error.contains(&format!("driver \"{PROVISIONED_VOLUME_DRIVER}\"")))
    })
}
