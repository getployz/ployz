use ployz_core::{
    ClusterBackups, DeployOperation, DockerVolumeName, ExecutionError, FailedOperation, Hint,
    MachineAction, MachineId, Namespace, ProvisionedVolumeMaximumBytes, RpcError, RpcErrorCode,
    ServiceName, SetVolumeSizeRefused, SizeRefusal, VolumeName,
};

use super::located::{Located, Mount};
use super::{Backup, first_copy_refused, size_refusal, size_refused};

fn gb(size: &str) -> ProvisionedVolumeMaximumBytes {
    ProvisionedVolumeMaximumBytes::parse_gb(size).unwrap()
}

fn data(mounted_by: &[(&str, &str)]) -> Located {
    Located {
        name: VolumeName::parse("data").unwrap(),
        docker: DockerVolumeName::parse("shop--production_data").unwrap(),
        mounts: (mounted_by.iter())
            .map(|(service, size)| Mount {
                service: ServiceName::parse(*service).unwrap(),
                maximum_bytes: Some(gb(size)),
                origin: None,
                global: false,
            })
            .collect(),
    }
}

#[test]
fn a_volume_no_service_mounts_still_shows_the_bucket_chosen_for_it() {
    let listed: ClusterBackups = serde_json::from_value(serde_json::json!({
        "buckets": [],
        "backed_up": [{
            "of": { "volume": "ab".repeat(32), "namespace": "shop--production", "name": "data" },
            "bucket": { "endpoint": "https://s3.example.com/", "bucket": "archive" },
        }],
        "named": [],
        "generation": 1,
    }))
    .unwrap();
    let said = |namespace: &str| {
        let namespace = Namespace::parse(namespace).unwrap();
        Backup::of(&namespace, &data(&[]), &Ok(listed.clone())).said()
    };
    assert_eq!(said("shop--production"), "archive");
    assert_eq!(said("shop--staging"), "none");
}

#[test]
fn a_volume_shrinks_no_lower_than_a_running_service_declares() {
    let mounted = data(&[("web", "10GB"), ("worker", "20GB")]);
    let error = size_refusal(&mounted, gb("15GB")).unwrap_err();
    assert_eq!(error.report().code, RpcErrorCode::Conflict);
    assert!(suggested(&error) >= gb("20GB"));
    size_refusal(&mounted, gb("20GB")).unwrap();
    size_refusal(&mounted, gb("50GB")).unwrap();
    size_refusal(&data(&[]), gb("1GB")).unwrap();
}

#[test]
fn a_shrink_below_the_data_is_refused_with_the_floor_the_server_sent() {
    let name = VolumeName::parse("data").unwrap();
    let floor =
        ProvisionedVolumeMaximumBytes::new(std::num::NonZeroU64::new(5_668_493_824).unwrap());
    let refused = SetVolumeSizeRefused {
        reason: SizeRefusal::BelowFloor,
        bound_bytes: Some(gb("40GB")),
        capacity: None,
        floor_bytes: Some(floor),
    }
    .rpc_error("below the floor");
    let error = size_refused(&name, "web-1", refused);
    assert_eq!(error.report().code, RpcErrorCode::Conflict);
    assert!(suggested(&error) >= floor);

    let other = size_refused(&name, "web-1", RpcError::unavailable("down"));
    assert_eq!(other.report().code, RpcErrorCode::Unavailable);
}

/// The size a refusal's hint suggests, as `--size` parses it.
fn suggested(error: &crate::handlers::Error) -> ProvisionedVolumeMaximumBytes {
    let hints = error.hints();
    let [Hint::Next(command)] = hints.as_slice() else {
        panic!("one next command: {:?}", error.hints());
    };
    let size = command.split_whitespace().last().unwrap();
    ProvisionedVolumeMaximumBytes::parse_gb(size).unwrap()
}

#[test]
fn a_refused_first_copy_says_why_and_how_to_clear_the_trash_in_its_way() {
    let id = MachineId::parse("0123456789abcdef0123456789abcdef").unwrap();
    let refused = |reason: &str| {
        let failed = FailedOperation::Operation {
            operation: DeployOperation::PrepareVolumes {
                machine_id: id,
                specs: Vec::new(),
            },
            error: ExecutionError::Machine {
                action: MachineAction::PrepareVolumes,
                error: RpcError::new(RpcErrorCode::Conflict, reason),
            },
        };
        first_copy_refused(&failed, |_| Some("web-1".to_owned())).unwrap()
    };
    let full = "No room. 1.3 GB is in this Server's Trash, kept until you delete it. Run `sudo ployz volume trash empty` on this Server to free it.";
    let error = refused(full);
    assert!(error.to_string().contains(full), "{error}");
    assert_eq!(
        error.hints(),
        [Hint::Next("ployz volume trash empty --server web-1".into())]
    );
    let error = refused("Docker isn't running.");
    assert!(
        error.to_string().contains("Docker isn't running."),
        "{error}"
    );
    assert!(error.hints().is_empty());
}
