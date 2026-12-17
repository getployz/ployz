use crate::certificates::peer::{Exchange, Public};
use crate::machine::{LocalMachineBody, LocalMachineRecord};
use crate::sealing_key::KeyFile;
use ployz_core::{Machine, Sealing, SealingPublicKey};
use tokio::sync::watch;

/// What this Machine observes of itself live: published in its profile, never held in
/// its record.
pub struct LiveRuntime {
    pub(super) scans: watch::Receiver<crate::docker::Scans>,
    building: watch::Receiver<bool>,
    storage: watch::Receiver<Option<ployz_core::StorageReading>>,
    docker_disk: watch::Receiver<Option<ployz_core::DockerDiskFlags>>,
    health: watch::Receiver<Option<ployz_core::MachineHealth>>,
    host_posture: watch::Receiver<Option<ployz_core::HostPosture>>,
    pub(super) certificates: Option<watch::Receiver<Public>>,
}

impl LiveRuntime {
    #[must_use]
    pub fn new(
        scans: watch::Receiver<crate::docker::Scans>,
        building: watch::Receiver<bool>,
        storage: watch::Receiver<Option<ployz_core::StorageReading>>,
        docker_disk: watch::Receiver<Option<ployz_core::DockerDiskFlags>>,
        health: watch::Receiver<Option<ployz_core::MachineHealth>>,
        host_posture: watch::Receiver<Option<ployz_core::HostPosture>>,
    ) -> Self {
        Self {
            scans,
            building,
            storage,
            docker_disk,
            health,
            host_posture,
            certificates: None,
        }
    }

    /// Publish this Machine's certificate hints in its owner report as they change.
    #[must_use]
    pub fn with_certificates(mut self, exchange: Option<&Exchange>) -> Self {
        self.certificates = exchange.map(Exchange::watch);
        self
    }

    pub(super) fn certificates(&mut self) -> Public {
        let Some(public) = self.certificates.as_mut() else {
            return Public::default();
        };
        let public = public.borrow_and_update().clone();
        super::bounded(public).unwrap_or_else(|| {
            tracing::warn!("certificate hints exceed the owner report bound; publishing none");
            Public::default()
        })
    }

    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn unobserved() -> Self {
        Self::new(
            watch::channel(Default::default()).1,
            watch::channel(false).1,
            watch::channel(None).1,
            watch::channel(None).1,
            watch::channel(None).1,
            watch::channel(None).1,
        )
    }

    pub(super) fn observe(
        &mut self,
        local: &LocalMachineRecord,
        sealing: Option<KeyFile<SealingPublicKey>>,
    ) -> Option<Machine> {
        let building = *self.building.borrow_and_update();
        let storage = *self.storage.borrow_and_update();
        let disk = *self.docker_disk.borrow_and_update();
        let health = self.health.borrow_and_update().clone();
        let posture = self.host_posture.borrow_and_update().clone();
        let LocalMachineBody::Participating { machine, .. } = local.body() else {
            return None;
        };
        if local.assignments().is_empty() {
            return None;
        }
        let mut machine = machine.without_join_approval();
        machine.runtime.building = Some(building);
        machine.runtime.storage = storage;
        machine.runtime.docker_disk_flags = disk.map(|disk| ployz_core::DockerDiskFlags {
            under_build_floor: disk.under_build_floor && machine.accepts_builds,
            ..disk
        });
        machine.runtime.sealing = match sealing {
            Some(KeyFile::Held(public_key)) => Some(Sealing::Held { public_key }),
            Some(KeyFile::Absent) => Some(Sealing::NeedsAccess),
            Some(KeyFile::Unusable) | None => None,
        };
        machine.runtime.health = health;
        machine.runtime.host_posture = posture.map(Box::new);
        machine.runtime.device_enforcement = Some(true);
        machine.runtime.management_identity = Some(local.management_secret().public_key());
        Some(machine)
    }

    pub(super) async fn changed(&mut self) {
        // A closed channel (no Build runner, no storage observer) never changes again.
        let certificates = self.certificates.as_mut();
        let certificates = async move {
            match certificates {
                Some(public) => public.changed().await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            Ok(()) = self.scans.changed() => {}
            Ok(()) = self.building.changed() => {}
            Ok(()) = self.storage.changed() => {}
            Ok(()) = self.docker_disk.changed() => {}
            Ok(()) = self.health.changed() => {}
            Ok(()) = self.host_posture.changed() => {}
            Ok(()) = certificates => {}
            else => std::future::pending().await,
        }
    }
}
