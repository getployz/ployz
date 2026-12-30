use ployz_client::deploy::VolumeSnapshot;
use ployz_core::{
    DockerVolume, DockerVolumeName, Hint, MachineId, ProvisionedVolumeMaximumBytes, RpcError,
    RpcErrorCode, ServiceName, VolumeName, VolumeObservationFailure,
};
use serde_json::json;

use super::super::located::{Located, Mount};
use super::{copies, refusal};

const DATA: &str = "shop--production_data";

fn data(mounted_by: &[&str]) -> Located {
    Located {
        name: VolumeName::parse("data").unwrap(),
        docker: DockerVolumeName::parse(DATA).unwrap(),
        mounts: (mounted_by.iter())
            .map(|service| Mount {
                service: ServiceName::parse(*service).unwrap(),
                maximum_bytes: Some(ProvisionedVolumeMaximumBytes::parse_gb("5GB").unwrap()),
                origin: None,
                global: false,
            })
            .collect(),
    }
}

fn machine(n: u8) -> MachineId {
    MachineId::parse(format!("{n:032x}")).unwrap()
}

fn managed(on: MachineId, name: &str) -> DockerVolume {
    serde_json::from_value(json!({
        "id": { "machine_id": on, "name": name },
        "storage": {
            "kind": "provisioned",
            "mountpoint": format!("/var/lib/ployz-volumes/{name}"),
            "bound_bytes": 5_000_000_000u64,
            "used_bytes": 0,
        },
    }))
    .unwrap()
}

fn plain(on: MachineId, name: &str) -> DockerVolume {
    serde_json::from_value(json!({
        "id": { "machine_id": on, "name": name },
        "storage": { "kind": "plain", "driver": "local" },
    }))
    .unwrap()
}

fn named(id: MachineId) -> String {
    format!("web-{}", id.as_str().trim_start_matches('0'))
}

#[test]
fn only_managed_copies_of_the_volume_are_deleted() {
    let snapshot = VolumeSnapshot::try_from_observations([
        managed(machine(1), DATA),
        managed(machine(2), "shop--production_logs"),
        plain(machine(2), "other--production_data"),
    ])
    .unwrap();
    let picked = copies(&data(&[]), &snapshot, named).unwrap();
    let on: Vec<_> = (picked.delete.iter())
        .map(|copy| copy.observed.id.machine_id)
        .collect();
    assert_eq!(on, [machine(1)]);
    assert!(picked.unread.is_empty());
}

#[test]
fn a_docker_storage_copy_is_refused_and_nothing_is_picked() {
    let snapshot =
        VolumeSnapshot::try_from_observations([managed(machine(1), DATA), plain(machine(2), DATA)])
            .unwrap();
    let error = copies(&data(&[]), &snapshot, named).unwrap_err();
    assert_eq!(error.report().code, RpcErrorCode::Conflict);
}

#[test]
fn a_server_that_failed_to_list_the_volume_is_named_as_unread() {
    let failure = VolumeObservationFailure {
        id: serde_json::from_value(json!({ "machine_id": machine(2), "name": DATA })).unwrap(),
        error: RpcError::unavailable("plugin down"),
    };
    let snapshot = VolumeSnapshot::try_from_parts(
        vec![managed(machine(1), DATA)],
        vec![failure],
        Vec::new(),
        vec![machine(3)],
    )
    .unwrap();
    let picked = copies(&data(&[]), &snapshot, named).unwrap();
    assert_eq!(picked.delete.len(), 1);
    assert_eq!(picked.unread, [machine(2), machine(3)]);
}

#[test]
fn a_volume_a_running_service_mounts_or_a_mirror_copies_is_kept() {
    let error = refusal(&data(&["web"]), &[]).unwrap_err();
    assert_eq!(error.report().code, RpcErrorCode::Conflict);
    assert!(matches!(error.hints().as_slice(), [Hint::Next(_)]));

    let error = refusal(&data(&[]), &["web-2".into()]).unwrap_err();
    assert_eq!(error.report().code, RpcErrorCode::Conflict);
    assert!(matches!(error.hints().as_slice(), [Hint::Next(_)]));

    refusal(&data(&[]), &[]).unwrap();
}
