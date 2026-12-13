//! The images a new Machine needs first, pulled while the install's slower host steps run.

pub(super) fn spawn_first_pulls() {
    if !super::command_exists("dockerd") {
        return;
    }
    let docker = match crate::docker::LocalDocker::connect() {
        Ok(docker) => docker,
        Err(error) => {
            println!(
                "Left Ployz's images to the daemon: {}",
                ployz_core::error_chain::inline(&error)
            );
            return;
        }
    };
    tokio::spawn(async move {
        for image in [crate::images::PAUSE, crate::images::CADDY] {
            let _ = crate::docker_image::prepare_image(
                docker.client(),
                docker.flights(),
                image,
                ployz_core::PullPolicy::Missing,
                None,
            )
            .await;
        }
    });
}
