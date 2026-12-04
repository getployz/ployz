use ployz_core::{ContainerId, QualifiedService, labels::ServiceLabels};

use super::{Lifecycle, inspect::Inspected};
use crate::mutation::{self, MutationGate};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum StorageRefusal {
    InstallationActive,
    StorageUnavailable,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct StillDown {
    pub(crate) service: Option<QualifiedService>,
    pub(crate) error: String,
    pub(crate) refusal: StorageRefusal,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum RefusedStarts {
    InstallationActive,
    Started { still_down: Vec<StillDown> },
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
        let mut still_down = Vec::new();
        for container_id in candidates {
            let Ok(inspected) = self.observation.ensure_managed(container_id).await else {
                continue;
            };
            let Some(refusal) = storage_refusal(&inspected) else {
                continue;
            };
            if let Err(error) = self.start(container_id).await {
                still_down.push(StillDown {
                    service: inspected
                        .labels()
                        .and_then(|labels| ServiceLabels::parse(labels).ok())
                        .map(|service| service.identity),
                    error: ployz_core::error_chain::inline(&error),
                    refusal,
                });
            }
        }
        Ok(RefusedStarts::Started { still_down })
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

fn storage_refusal(inspected: &Inspected) -> Option<StorageRefusal> {
    if inspected.never_restarts() {
        return None;
    }
    let error = inspected.start_error()?;
    if error.contains(&mutation::Error::Busy.to_string()) {
        Some(StorageRefusal::InstallationActive)
    } else if error.contains(crate::dataset_layout::MOUNT_ROOT) || error.contains("/VolumeDriver.")
    {
        Some(StorageRefusal::StorageUnavailable)
    } else {
        None
    }
}
