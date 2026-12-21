use std::collections::BTreeSet;

use ployz_client::cluster_teardown::SeenNamespaces;
use ployz_core::{
    DockerVolumeId, DockerVolumeName, MachineId, Namespace, NamespaceObservation, QualifiedService,
    RpcErrorCode, ServiceName,
};

use super::judge;
use crate::ui::Gaps;

fn namespace(name: &str) -> Namespace {
    Namespace::parse(name).unwrap()
}

fn volume(name: &str) -> DockerVolumeId {
    DockerVolumeId {
        machine_id: MachineId::parse("1".repeat(32)).unwrap(),
        name: DockerVolumeName::parse(name).unwrap(),
    }
}

/// The Servers hold `left` with Volume `left-data`, and `shop--prod` with `shop-data`;
/// `plain` holds a plain Docker volume, and `hook` a container beside `hook-data`.
fn seen() -> SeenNamespaces {
    let held = |name: &str, volume_name: &str| NamespaceObservation {
        name: namespace(name),
        services: Vec::new(),
        volumes: vec![volume(volume_name)],
    };
    SeenNamespaces {
        namespaces: vec![
            held("left", "left-data"),
            held("shop--prod", "shop-data"),
            held("plain", "plain-data"),
            NamespaceObservation {
                services: vec![QualifiedService::new(
                    namespace("hook"),
                    ServiceName::parse("migrate").unwrap(),
                )],
                ..held("hook", "hook-data")
            },
        ],
        untrashed: BTreeSet::from([volume("plain-data")]),
        gaps: Gaps::default(),
    }
}

#[test]
fn judge_removes_only_a_stray_namespace_every_server_saw() {
    let seen = seen();
    let held = BTreeSet::from([namespace("shop--prod")]);
    let refused = |name: &str, complete: bool| {
        judge(&namespace(name), &seen, &held, complete)
            .unwrap_err()
            .report()
            .code
    };

    let found = judge(&namespace("left"), &seen, &held, true).unwrap();
    assert_eq!(found.volumes, vec![volume("left-data")]);

    for (name, complete, code) in [
        // Ployz's own.
        ("ployz-system", true, RpcErrorCode::InvalidArgument),
        // An Environment runs it, or a Patch stages it.
        ("shop--prod", true, RpcErrorCode::Conflict),
        // A container runs in it.
        ("hook", true, RpcErrorCode::Conflict),
        // A Server that didn't answer could run a Service in it.
        ("left", false, RpcErrorCode::Unavailable),
        ("gone", false, RpcErrorCode::Unavailable),
        ("gone", true, RpcErrorCode::NotFound),
        // Deleting a plain Docker volume skips the Trash.
        ("plain", true, RpcErrorCode::Conflict),
    ] {
        assert_eq!(
            refused(name, complete),
            code,
            "{name}, complete: {complete}"
        );
    }
}
