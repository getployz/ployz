use ployz_core::labels;
use std::collections::BTreeMap;

use ployz_core::{CreateVolumeRequest, DockerVolumeName, MachineId};

use super::*;

#[tokio::test]
#[ignore = "requires Docker"]
async fn direct_docker_inventory_tracks_managed_and_external_volumes() {
    let root = TestDir::new("ployzd-docker-observer");
    let specs = MachineSpecStore::open(root.0.join("machine.db"))
        .await
        .unwrap();
    let docker = LocalDocker::connect().unwrap();
    let machine_id = MachineId::random();
    let runtime = ContainerRuntime::new(docker, specs);
    let external = runtime
        .volumes()
        .create_volume(
            &machine_id,
            CreateVolumeRequest {
                name: unique_volume("external"),
                driver: "local".into(),
                options: BTreeMap::new(),
                labels: BTreeMap::from([("source".into(), "operator".into())]),
            },
        )
        .await
        .unwrap()
        .into_observation()
        .unwrap();
    let managed = runtime
        .volumes()
        .create_volume(
            &machine_id,
            CreateVolumeRequest {
                name: unique_volume("managed"),
                driver: "local".into(),
                options: BTreeMap::new(),
                labels: BTreeMap::from([(labels::MANAGED.to_owned(), String::new())]),
            },
        )
        .await
        .unwrap()
        .into_observation()
        .unwrap();
    let listed = runtime.volumes().list_volumes(&machine_id).await.unwrap();
    assert!(listed.volumes.contains(&external));
    assert!(listed.volumes.contains(&managed));

    let created = runtime
        .volumes()
        .create_volume(
            &machine_id,
            CreateVolumeRequest {
                name: unique_volume("event"),
                driver: "local".into(),
                options: BTreeMap::new(),
                labels: BTreeMap::new(),
            },
        )
        .await
        .unwrap()
        .into_observation()
        .unwrap();
    let listed = runtime.volumes().list_volumes(&machine_id).await.unwrap();
    assert!(listed.volumes.contains(&created));
    runtime
        .volumes()
        .remove_volume(&created.id.name, false)
        .await
        .unwrap();
    let listed = runtime.volumes().list_volumes(&machine_id).await.unwrap();
    assert!(!listed.volumes.iter().any(|volume| volume.id == created.id));
    assert!(listed.volumes.contains(&external));
    assert!(listed.volumes.contains(&managed));

    runtime
        .volumes()
        .remove_volume(&external.id.name, true)
        .await
        .unwrap();
    runtime
        .volumes()
        .remove_volume(&managed.id.name, true)
        .await
        .unwrap();
}

fn unique_volume(prefix: &str) -> DockerVolumeName {
    DockerVolumeName::parse(format!("ployz-{prefix}-{}", MachineId::random())).unwrap()
}
