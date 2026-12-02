//! The images a new Machine needs first, pulled while the install's slower host steps run.

pub(super) fn spawn_first_pulls() {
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
            if let Err(error) = crate::docker_image::prepare_image(
                &docker,
                image,
                ployz_core::PullPolicy::Missing,
                None,
            )
            .await
            {
                tracing::debug!(image, error = %ployz_core::error_chain::inline(&error), "left the image to the daemon");
            }
        }
    });
}
