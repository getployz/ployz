use ployz_core::{
    DockerVolumeName, Hint, ProvisionedVolumeMaximumBytes, RpcError, RpcErrorCode, ServiceName,
    SetVolumeSizeRefused, SizeRefusal, VolumeName,
};

use super::located::{Located, Mount};
use super::{size_refusal, size_refused};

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
            })
            .collect(),
    }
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
