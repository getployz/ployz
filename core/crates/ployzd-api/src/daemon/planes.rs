use std::{future::Future, io};
use tokio_util::sync::CancellationToken;

use ployzd_core::{
    corrosion::ClusterLink,
    docker::{ContainerRuntime, ImageIngest},
    machine::{LocalMachine, RecordOwner},
};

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

pub(super) async fn prefetch_ingest(
    ingest: &ImageIngest,
    shutdown: &CancellationToken,
) -> io::Result<()> {
    if let Some(Err(error)) = shutdown.run_until_cancelled(ingest.prepare()).await {
        tracing::warn!(
            error = %ployz_core::error_chain::inline(&error),
            "could not pull the Image Ingest helper ahead of time; the first ingest pulls it"
        );
    }
    Ok(())
}

/// The Machine every serving plane is cloned from: Docker, the volume plugin and the
/// Cluster link applied once, so its clones share what a Machine keeps in memory, such as
/// the creations that settled.
pub(super) fn serving_local(
    owner: RecordOwner,
    containers: Option<ContainerRuntime>,
    plugin: ployzd_core::storage::Plugin,
    link: Option<&ClusterLink>,
) -> LocalMachine {
    LocalMachine::new(owner)
        .with_containers(containers)
        .with_plugin(plugin)
        .with_cluster_context(link.map(|link| link.context.clone()))
        .with_machine_view(link.map(|link| link.view.clone()))
}

#[cfg(test)]
mod tests {
    use tokio_util::sync::CancellationToken;

    use super::{optional_plane, serving_local};
    use crate::{machine_api::MachineApi, test_dir::TestDir};

    #[tokio::test]
    async fn every_plane_serves_through_one_machine_that_keeps_settled_creations_once() {
        let root = TestDir::new("ployzd-serving-local");
        let owner = ployzd_core::machine::RecordOwner::spawn(
            ployzd_core::machine::LocalMachineStore::open(root.0.join("data")).unwrap(),
        )
        .unwrap();
        let serving = serving_local(
            owner.clone(),
            None,
            ployzd_core::storage::Plugin::default(),
            None,
        );

        let management = serving.clone();
        let boot_pass = serving.clone();
        let machine_api = MachineApi::builder(owner)
            .with_local(serving.clone())
            .build();

        assert!(management.shares_settled_creations_with(&boot_pass));
        assert!(management.shares_settled_creations_with(&machine_api.local_machine()));
        assert!(serving.shares_settled_creations_with(&machine_api.local_machine()));
    }

    #[tokio::test]
    async fn a_plane_without_a_link_idles_until_shutdown_and_then_ends_well() {
        let shutdown = CancellationToken::new();
        let idle = optional_plane(None::<u8>, &shutdown, |_| async {
            panic!("a plane with no input has nothing to run");
        });
        tokio::pin!(idle);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(10), &mut idle)
                .await
                .is_err()
        );
        shutdown.cancel();
        idle.await.unwrap();
    }

    #[tokio::test]
    async fn a_plane_with_a_link_runs_on_it_and_answers_with_its_result() {
        let shutdown = CancellationToken::new();
        optional_plane(Some(7_u8), &shutdown, |input| async move {
            assert_eq!(input, 7);
            Ok(())
        })
        .await
        .unwrap();
        let failed = optional_plane(Some(()), &shutdown, |()| async {
            Err(std::io::Error::other("the plane failed"))
        })
        .await
        .unwrap_err();
        assert_eq!(failed.to_string(), "the plane failed");
        assert!(!shutdown.is_cancelled());
    }

    #[tokio::test]
    async fn a_machine_that_cannot_place_what_it_held_warns_of_each_and_carries_on() {
        let root = TestDir::new("ployzd-restore-held");
        let owner = ployzd_core::machine::RecordOwner::spawn(
            ployzd_core::machine::LocalMachineStore::open(root.0.join("data")).unwrap(),
        )
        .unwrap();
        let (capture, _logging) = ployzd_core::diag::test_support::capture();

        serving_local(owner, None, ployzd_core::storage::Plugin::default(), None)
            .restore_held_at_boot()
            .await;

        let log = capture.text();
        let router = log
            .find("could not place the Private Access router this Machine held again; it stays as it is until the next `ployz private-access on`")
            .expect("the router warning");
        let doors = log
            .find("could not place the Ingress doors this Machine held again; they stay as they are until the next `ployz ingress use`")
            .expect("the doors warning");
        assert!(
            router < doors,
            "the router is placed before the doors: {log}"
        );
    }
}
