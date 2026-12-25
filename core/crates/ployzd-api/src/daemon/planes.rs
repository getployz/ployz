//! What the daemon's planes share: when they may start, and what they do without a Cluster.

use std::{future::Future, io, sync::Arc};

use ployz_core::LocalMachinePhase;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use ployzd_core::{
    docker::ContainerRuntime,
    machine::{LocalMachine, LocalMachineRecord, RecordOwner},
    owners::MachineView,
};

/// Planes that act on Cluster state wait for an undisputed local assignment
/// for it, and give up when the daemon shuts down.
#[derive(Clone)]
pub(super) struct Participation {
    records: watch::Receiver<Arc<LocalMachineRecord>>,
    shutdown: CancellationToken,
}

impl Participation {
    pub(super) fn new(
        records: watch::Receiver<Arc<LocalMachineRecord>>,
        shutdown: CancellationToken,
    ) -> Self {
        Self { records, shutdown }
    }

    /// Wait until the published record is participating.
    ///
    /// `Ok(false)` when shutdown wins or the record owner stopped; the daemon shuts
    /// down on the latter, so the gated plane simply never starts.
    pub(super) async fn wait(&self) -> io::Result<bool> {
        let mut records = self.records.clone();
        tokio::select! {
            biased;
            () = self.shutdown.cancelled() => Ok(false),
            changed = records.wait_for(|record| record.phase() == LocalMachinePhase::Participating && !record.assignments().is_empty()) => {
                Ok(changed.is_ok() && !self.shutdown.is_cancelled())
            }
        }
    }
}

/// A plane this Machine may lack: `make` runs it on `input` when there is one, and
/// without one the plane idles until the daemon shuts down. `make`, and whatever it
/// holds, is dropped before that wait.
pub(super) async fn optional_plane<T, Plane>(
    input: Option<T>,
    shutdown: &CancellationToken,
    make: impl FnOnce(T) -> Plane,
) -> io::Result<()>
where
    Plane: Future<Output = io::Result<()>>,
{
    match input {
        Some(input) => make(input).await,
        None => {
            drop(make);
            shutdown.cancelled().await;
            Ok(())
        }
    }
}

/// The Machine every serving plane is cloned from: Docker, the volume plugin and the
/// Cluster link applied once, so its clones share what a Machine keeps in memory, such as
/// the creations that settled.
pub(super) fn serving_local(
    owner: RecordOwner,
    containers: Option<ContainerRuntime>,
    plugin: ployzd_core::storage::Plugin,
    link: Option<&MachineView>,
) -> LocalMachine {
    LocalMachine::new(owner)
        .with_containers(containers)
        .with_plugin(plugin)
        .with_machine_view(link.cloned())
}

#[cfg(test)]
mod tests {
    use tokio_util::sync::CancellationToken;

    use super::{Participation, optional_plane, serving_local};
    use crate::{machine_api::MachineApi, test_dir::TestDir};

    fn gate_owner(name: &str) -> (TestDir, ployzd_core::machine::RecordOwner) {
        let root = TestDir::new(name);
        let owner = ployzd_core::machine::RecordOwner::spawn(
            ployzd_core::machine::LocalMachineStore::open(root.0.join("data")).unwrap(),
        )
        .unwrap();
        (root, owner)
    }

    async fn participate(owner: &ployzd_core::machine::RecordOwner) {
        owner
            .mutate(|store| {
                store.enroll(ployz_core::EnrollRequest {
                    role: ployz_core::EnrollAs::Founder {
                        initial_policy: Default::default(),
                        name: ployz_core::MachineName::parse("gate").unwrap(),
                        cluster_network: "10.210.0.0/16".parse().unwrap(),
                        public_ip: None,
                        advertised_endpoints: vec![ployz_core::AdvertisedEndpoint(
                            "192.0.2.1:51820".parse().unwrap(),
                        )],
                        grant: None,
                    },
                    wireguard_mtu: None,
                    pinned: Default::default(),
                })
            })
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn participation_gate_waits_for_catch_up_and_obeys_shutdown() {
        let (_root, owner) = gate_owner("ployzd-participation-gate");
        let shutdown = CancellationToken::new();
        let participation = Participation::new(owner.watch(), shutdown);
        let waiting = participation.wait();
        tokio::pin!(waiting);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(10), &mut waiting)
                .await
                .is_err()
        );
        participate(&owner).await;
        assert!(waiting.await.unwrap());

        let records = owner.watch();
        let shutdown = CancellationToken::new();
        shutdown.cancel();
        drop(owner);
        assert!(!Participation::new(records, shutdown).wait().await.unwrap());
    }

    #[tokio::test]
    async fn participation_gate_prefers_shutdown_over_a_participating_record() {
        let (_root, owner) = gate_owner("ployzd-participation-gate-shutdown");
        participate(&owner).await;
        let shutdown = CancellationToken::new();
        shutdown.cancel();
        assert!(
            !Participation::new(owner.watch(), shutdown)
                .wait()
                .await
                .unwrap()
        );
    }

    #[tokio::test]
    async fn participation_gate_answers_at_once_for_a_participating_record() {
        let (_root, owner) = gate_owner("ployzd-participation-gate-now");
        participate(&owner).await;
        let answer = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            Participation::new(owner.watch(), CancellationToken::new()).wait(),
        )
        .await
        .expect("a participating record needs no wait");
        assert!(answer.unwrap());
    }

    #[tokio::test]
    async fn participation_gate_ends_false_when_shutdown_arrives_while_waiting() {
        let (_root, owner) = gate_owner("ployzd-participation-gate-cancel");
        let shutdown = CancellationToken::new();
        let waiting = tokio::spawn({
            let participation = Participation::new(owner.watch(), shutdown.clone());
            async move { participation.wait().await }
        });
        tokio::task::yield_now().await;
        shutdown.cancel();
        let answer = tokio::time::timeout(std::time::Duration::from_secs(10), waiting)
            .await
            .expect("shutdown ends the wait")
            .unwrap();
        assert!(!answer.unwrap());
    }

    #[tokio::test]
    async fn participation_gate_ends_false_when_the_record_owner_stops() {
        let (_root, owner) = gate_owner("ployzd-participation-gate-owner");
        let records = owner.watch();
        drop(owner);
        let answer = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            Participation::new(records, CancellationToken::new()).wait(),
        )
        .await
        .expect("a stopped record owner ends the wait");
        assert!(!answer.unwrap());
    }

    #[tokio::test]
    async fn failure_to_restore_private_access_warns_and_leaves_boot_running() {
        let root = TestDir::new("ployzd-restore-held");
        let owner = ployzd_core::machine::RecordOwner::spawn(
            ployzd_core::machine::LocalMachineStore::open(root.0.join("data")).unwrap(),
        )
        .unwrap();
        let (capture, _logging) = ployzd_core::diag::test_support::capture();

        serving_local(owner, None, ployzd_core::storage::Plugin::default(), None)
            .restore_held_at_boot()
            .await;

        assert!(capture.text().contains("ployz private-access on"));
    }
}
