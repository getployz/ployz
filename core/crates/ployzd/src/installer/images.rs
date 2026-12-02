//! The images a new Machine needs first, pulled while the install's slower host steps run.

/// Starts pulling [`crate::images::FIRST`] through this host's Docker, before the storage
/// step. The install never waits on the pulls: the daemon's own prefetch joins any still in
/// flight when it starts, so enrollment overlaps them instead of queueing behind them.
pub(super) fn start() {
    if !super::command_exists("dockerd") {
        return;
    }
    let docker = match crate::docker::LocalDocker::connect() {
        Ok(docker) => docker.client().clone(),
        Err(error) => {
            println!(
                "Left Ployz's images to the daemon: {}",
                ployz_core::error_chain::inline(&error)
            );
            return;
        }
    };
    tokio::spawn(async move {
        for image in crate::images::FIRST {
            let _ = crate::docker_image::prepare_image(
                &docker,
                image,
                ployz_core::PullPolicy::Missing,
                None,
            )
            .await;
        }
    });
}
