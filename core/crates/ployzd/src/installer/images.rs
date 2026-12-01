//! The images a new Machine needs first, pulled while the install's slower host steps run.

use std::time::{Duration, Instant};

use tokio::{task::JoinHandle, time::error::Elapsed};

use bollard::errors::Error;

/// How long the pulls may run, counted from their start. On a disk with slow syncs they
/// take tens of seconds, about as long as the storage packages they overlap. A pull still
/// running at the end is dropped, and the daemon pulls what is missing when it starts, as
/// it does on a host with no Docker to pull with during the install.
const BUDGET: Duration = Duration::from_secs(60);

/// The pulls of [`crate::images::FIRST`], started before the storage step so the daemon
/// finds the images present when it starts Corrosion and the Ingress Proxy.
pub(super) struct FirstImages {
    pulls: JoinHandle<Result<Result<(), Error>, Elapsed>>,
    started: Instant,
}

impl FirstImages {
    /// Starts the pulls through this host's Docker. `None` when there is no Docker yet,
    /// or no client for it.
    pub(super) fn start() -> Option<Self> {
        if !super::command_exists("dockerd") {
            return None;
        }
        let docker = crate::docker::LocalDocker::connect()
            .inspect_err(|error| {
                println!(
                    "Left Ployz's images to the daemon: {}",
                    ployz_core::error_chain::inline(error)
                );
            })
            .ok()?
            .client()
            .clone();
        let started = Instant::now();
        let pulls = tokio::spawn(tokio::time::timeout(BUDGET, async move {
            let mut failed = Ok(());
            for image in crate::images::FIRST {
                if let Err(error) = crate::docker_image::prepare_image(
                    &docker,
                    image,
                    ployz_core::PullPolicy::Missing,
                    None,
                )
                .await
                {
                    failed = Err(error);
                }
            }
            failed
        }));
        Some(Self { pulls, started })
    }

    /// Waits for the pulls, at most until [`BUDGET`] has passed since they started, and
    /// says how they ended. Never fails: whatever they left is the daemon's to pull.
    pub(super) async fn finish(self) {
        match self.pulls.await {
            Ok(Ok(Ok(()))) => super::finished("Pulled Ployz's images", self.started),
            Ok(Ok(Err(error))) => println!(
                "Left some of Ployz's images to the daemon, which pulls them when it starts: {}",
                ployz_core::error_chain::inline(&error)
            ),
            Ok(Err(_)) => println!(
                "Left Ployz's images to the daemon after {}s of pulling; it pulls the rest when it starts",
                BUDGET.as_secs()
            ),
            Err(error) => println!(
                "Left Ployz's images to the daemon: {}",
                ployz_core::error_chain::inline(&error)
            ),
        }
    }
}
