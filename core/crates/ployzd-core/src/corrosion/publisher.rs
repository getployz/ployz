use std::{io, sync::Arc, time::Duration};

use tokio_util::sync::CancellationToken;

use super::{
    ReplicatedStore,
    store::{RuntimeOverlay, publishable_machine},
};
use crate::machine::{LocalMachineRecord, RecordOwner};
use crate::sealing_key::KeyFile;

/// What this Machine observes of itself live: published on its row, never held in
/// its record.
pub struct LiveRuntime {
    building: tokio::sync::watch::Receiver<bool>,
    storage: tokio::sync::watch::Receiver<Option<ployz_core::StorageReading>>,
    docker_disk: tokio::sync::watch::Receiver<Option<ployz_core::DockerDiskFlags>>,
    health: tokio::sync::watch::Receiver<Option<ployz_core::MachineHealth>>,
    host_posture: tokio::sync::watch::Receiver<Option<ployz_core::HostPosture>>,
}

impl LiveRuntime {
    #[must_use]
    pub fn new(
        building: tokio::sync::watch::Receiver<bool>,
        storage: tokio::sync::watch::Receiver<Option<ployz_core::StorageReading>>,
        docker_disk: tokio::sync::watch::Receiver<Option<ployz_core::DockerDiskFlags>>,
        health: tokio::sync::watch::Receiver<Option<ployz_core::MachineHealth>>,
        host_posture: tokio::sync::watch::Receiver<Option<ployz_core::HostPosture>>,
    ) -> Self {
        Self {
            building,
            storage,
            docker_disk,
            health,
            host_posture,
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn unobserved() -> Self {
        Self::new(
            tokio::sync::watch::channel(false).1,
            tokio::sync::watch::channel(None).1,
            tokio::sync::watch::channel(None).1,
            tokio::sync::watch::channel(None).1,
            tokio::sync::watch::channel(None).1,
        )
    }

    fn mark_seen(&mut self, sealing: Option<ployz_core::Sealing>) -> RuntimeOverlay {
        RuntimeOverlay {
            building: *self.building.borrow_and_update(),
            storage: *self.storage.borrow_and_update(),
            docker_disk: *self.docker_disk.borrow_and_update(),
            health: self.health.borrow_and_update().clone(),
            host_posture: self.host_posture.borrow_and_update().clone(),
            sealing,
        }
    }

    async fn changed(&mut self) {
        // A closed channel (no Build runner, no storage observer) never changes again.
        tokio::select! {
            Ok(()) = self.building.changed() => {}
            Ok(()) = self.storage.changed() => {}
            Ok(()) = self.docker_disk.changed() => {}
            Ok(()) = self.health.changed() => {}
            Ok(()) = self.host_posture.changed() => {}
            else => std::future::pending().await,
        }
    }
}

/// Publish this Machine on startup, every minute and on local changes.
pub async fn run_machine_publisher(
    replicated: ReplicatedStore,
    local: RecordOwner,
    mut live: LiveRuntime,
    shutdown: CancellationToken,
) -> io::Result<()> {
    let mut records = local.watch();
    let mut sealing = local.sealing();
    loop {
        let record = Arc::clone(&records.borrow_and_update());
        let observed = *sealing.borrow_and_update();
        let key = awaiting_recovery(&replicated, observed, &record).await;
        let overlay = live.mark_seen(key);
        if let Some(machine) = publishable_machine(&record, overlay)
            && let Err(error) = replicated
                .machine_publication()
                .await
                .publish(&machine)
                .await
        {
            eprintln!(
                "failed to publish local Machine: {error}",
                error = ployz_core::error_chain::inline(&error),
            );
        }
        tokio::select! {
            () = tokio::time::sleep(Duration::from_secs(60)) => {}
            () = live.changed() => {}
            Ok(()) = sealing.changed() => {}
            Ok(()) = records.changed() => {}
            () = shutdown.cancelled() => return Ok(()),
        }
    }
}

/// This Machine's Sealing from the key file it observed: the key it holds, or,
/// when it holds none, the key a recovery awaits as it reads its Cluster's
/// Sealing, so Cloud can tell a lost key from a missing grant. `None` when the
/// file or the Cluster's Sealing could not be read.
async fn awaiting_recovery(
    replicated: &ReplicatedStore,
    observed: Option<KeyFile<ployz_core::SealingPublicKey>>,
    record: &LocalMachineRecord,
) -> Option<ployz_core::Sealing> {
    observed?
        .sealing(async {
            replicated
                .cluster_sealing(record.recovery_seed())
                .await
                .map(Some)
        })
        .await
        .inspect_err(|error| {
            eprintln!(
                "failed to read whether the Cluster awaits recovery: {error}",
                error = ployz_core::error_chain::inline(error),
            );
        })
        .ok()
}
