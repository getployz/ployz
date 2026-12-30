//! Pins the Machine RPC catalog's names: each route, its JSON command, its capability,
//! how it is advertised, the scope it needs and its shape are frozen values.

use super::*;
use serde_json::json;

/// `(route, command, capability, advertisement, scope, shape)`, in catalog order.
const ROWS: &[(&str, &str, &str, &str, &str, &str)] = &[
    (
        "DescribeContract",
        "describe_contract",
        "ployz.rpc.describe-contract.v1",
        "Always",
        "ReadOnly",
        "Unary",
    ),
    (
        "Inspect",
        "inspect",
        "ployz.machine.inspect.v1",
        "Always",
        "ReadOnly",
        "Unary",
    ),
    (
        "Enroll",
        "enroll",
        "ployz.machine.enroll.v1",
        "Always",
        "Operator",
        "Unary",
    ),
    (
        "EnrollForRecovery",
        "enroll_for_recovery",
        "ployz.machine.enroll-for-recovery.v1",
        "Always",
        "Full",
        "Unary",
    ),
    (
        "WrapSealingKey",
        "wrap_sealing_key",
        "ployz.sealing.wrap.v1",
        "Always",
        "Full",
        "Unary",
    ),
    (
        "RecoverSealingKey",
        "recover_sealing_key",
        "ployz.sealing.recover.v1",
        "Always",
        "Full",
        "Unary",
    ),
    (
        "WrapRecoveryCopy",
        "wrap_recovery_copy",
        "ployz.sealing.passkey-wrap.v1",
        "Always",
        "Operator",
        "Unary",
    ),
    (
        "RecoverWithCopy",
        "recover_with_copy",
        "ployz.sealing.passkey-recover.v1",
        "Always",
        "Operator",
        "Unary",
    ),
    (
        "Register",
        "register",
        "ployz.machine.register.v1",
        "Always",
        "Operator",
        "Unary",
    ),
    (
        "SetManagementClient",
        "set_management_client",
        "ployz.machine.set-management-client.v1",
        "Always",
        "Operator",
        "Unary",
    ),
    (
        "PendingJoins",
        "pending_joins",
        "ployz.machine.join.pending.v1",
        "Always",
        "Operator",
        "Unary",
    ),
    (
        "ApproveJoin",
        "approve_join",
        "ployz.machine.join.approve.v1",
        "Always",
        "Operator",
        "Unary",
    ),
    (
        "SetDevice",
        "set_device",
        "ployz.machine.set-device.v1",
        "Always",
        "Full",
        "Unary",
    ),
    (
        "SetKey",
        "set_key",
        "ployz.machine.set-key.v1",
        "Always",
        "Full",
        "Unary",
    ),
    (
        "ConfirmJoin",
        "confirm_join",
        "ployz.machine.join.confirm.v1",
        "Always",
        "Operator",
        "Unary",
    ),
    (
        "SetPushTarget",
        "set_push_target",
        "ployz.machine.set-push-target.v1",
        "Always",
        "Operator",
        "Unary",
    ),
    (
        "KeyStep",
        "key_step",
        "ployz.machine.key-step.v1",
        "Always",
        "Operator",
        "Unary",
    ),
    (
        "ForgetVersions",
        "forget_versions",
        "ployz.machine.forget-versions.v1",
        "Always",
        "Operator",
        "Unary",
    ),
    (
        "SelectEndpoint",
        "select_endpoint",
        "ployz.network.select-endpoint.v1",
        "Always",
        "Operator",
        "Unary",
    ),
    (
        "ListMachines",
        "list_machines",
        "ployz.machine.list.v1",
        "Always",
        "ReadOnly",
        "Unary",
    ),
    (
        "ProveCluster",
        "prove_cluster",
        "ployz.cluster.prove.v1",
        "Always",
        "ReadOnly",
        "Unary",
    ),
    (
        "UpdateMachine",
        "update_machine",
        "ployz.machine.update.v1",
        "Always",
        "Operator",
        "Unary",
    ),
    (
        "RequestMachineUpgrade",
        "request_machine_upgrade",
        "ployz.machine.upgrade.request.v1",
        "Always",
        "Operator",
        "Unary",
    ),
    (
        "ShareSealingKey",
        "share_sealing_key",
        "ployz.sealing.share.v1",
        "Always",
        "Operator",
        "Unary",
    ),
    (
        "InstallSealingKey",
        "install_sealing_key",
        "ployz.sealing.install.v1",
        "Always",
        "Operator",
        "Unary",
    ),
    (
        "Leave",
        "leave",
        "ployz.machine.leave.v1",
        "Always",
        "Full",
        "Unary",
    ),
    (
        "Forget",
        "forget",
        "ployz.machine.forget.v1",
        "Always",
        "Operator",
        "Unary",
    ),
    (
        "ListContainers",
        "list_containers",
        "ployz.container.list.v1",
        "Container",
        "ReadOnly",
        "Unary",
    ),
    (
        "InspectContainer",
        "inspect_container",
        "ployz.container.inspect.v1",
        "Container",
        "ReadOnly",
        "Unary",
    ),
    (
        "UpdateContainerLimits",
        "update_container_limits",
        "ployz.container.limits.update.v1",
        "Container",
        "Operator",
        "Unary",
    ),
    (
        "UpdateContainerPlacement",
        "update_container_placement",
        "ployz.container.placement.update.v1",
        "Container",
        "Operator",
        "Unary",
    ),
    (
        "InspectStorage",
        "inspect_storage",
        "ployz.storage.inspect.v1",
        "Container",
        "ReadOnly",
        "Unary",
    ),
    (
        "ListVolumes",
        "list_volumes",
        "ployz.volume.list.v1",
        "Container",
        "ReadOnly",
        "Unary",
    ),
    (
        "ListKeptVolumes",
        "list_kept_volumes",
        "ployz.volume.kept.list.v1",
        "Container",
        "ReadOnly",
        "Unary",
    ),
    (
        "RemoveKeptVolumes",
        "remove_kept_volumes",
        "ployz.volume.kept.remove.v1",
        "Container",
        "Operator",
        "Unary",
    ),
    (
        "InspectVolumeCopy",
        "inspect_volume_copy",
        "ployz.volume.copy.inspect.v1",
        "Container",
        "ReadOnly",
        "Unary",
    ),
    (
        "SeedVolume",
        "seed_volume",
        "ployz.volume.seed.v1",
        "Container",
        "Full",
        "Unary",
    ),
    (
        "SeedCopy",
        "seed_copy",
        "ployz.volume.seed-copy.v1",
        "Container",
        "Operator",
        "Unary",
    ),
    (
        "SetVolumeSize",
        "set_volume_size",
        "ployz.volume.size.set.v1",
        "Container",
        "Operator",
        "Unary",
    ),
    (
        "ListTrash",
        "list_trash",
        "ployz.volume.trash.v1",
        "Container",
        "ReadOnly",
        "Unary",
    ),
    (
        "RestoreTrash",
        "restore_trash",
        "ployz.volume.trash-restore.v1",
        "Container",
        "Operator",
        "Unary",
    ),
    (
        "RestoreTrashInto",
        "restore_trash_into",
        "ployz.volume.trash-restore-into.v1",
        "Container",
        "Operator",
        "Unary",
    ),
    (
        "EmptyTrash",
        "empty_trash",
        "ployz.volume.trash-empty.v1",
        "Container",
        "Operator",
        "Unary",
    ),
    (
        "SnapshotVolume",
        "snapshot_volume",
        "ployz.volume.snapshot.v1",
        "Container",
        "Operator",
        "Unary",
    ),
    (
        "ListSnapshots",
        "list_snapshots",
        "ployz.volume.snapshot.list.v1",
        "Container",
        "ReadOnly",
        "Unary",
    ),
    (
        "MirrorVolume",
        "mirror_volume",
        "ployz.volume.mirror.v1",
        "Container",
        "Operator",
        "Unary",
    ),
    (
        "ClosePreview",
        "close_preview",
        "ployz.preview.close.v1",
        "Container",
        "Operator",
        "Unary",
    ),
    (
        "ListPreviews",
        "list_previews",
        "ployz.preview.list.v1",
        "Container",
        "ReadOnly",
        "Unary",
    ),
    (
        "ListImages",
        "list_images",
        "ployz.image.list.v1",
        "Container",
        "ReadOnly",
        "Unary",
    ),
    (
        "PruneImages",
        "prune_images",
        "ployz.image.prune.v1",
        "Container",
        "Operator",
        "Unary",
    ),
    (
        "EnsureImageIngest",
        "ensure_image_ingest",
        "ployz.image.ingest.ensure.v1",
        "Container",
        "Operator",
        "Unary",
    ),
    (
        "AwaitPeerPullSent",
        "await_peer_pull_sent",
        "ployz.image.pull-from-machine.sent.v1",
        "Container",
        "Operator",
        "Unary",
    ),
    (
        "MintBuildGrant",
        "mint_build_grant",
        "ployz.build.grant.mint.v1",
        "Container",
        "Operator",
        "Unary",
    ),
    (
        "InspectBuildGrant",
        "inspect_build_grant",
        "ployz.build.grant.inspect.v1",
        "Container",
        "Operator",
        "Unary",
    ),
    (
        "AcquireDeployLease",
        "acquire_deploy_lease",
        "ployz.deploy.lease.acquire.v1",
        "Container",
        "Operator",
        "Unary",
    ),
    (
        "RenewDeployLease",
        "renew_deploy_lease",
        "ployz.deploy.lease.renew.v1",
        "Container",
        "Operator",
        "Unary",
    ),
    (
        "ReleaseDeployLease",
        "release_deploy_lease",
        "ployz.deploy.lease.release.v1",
        "Container",
        "Operator",
        "Unary",
    ),
    (
        "BreakDeployLease",
        "break_deploy_lease",
        "ployz.deploy.lease.break.v1",
        "Container",
        "Full",
        "Unary",
    ),
    (
        "ListServiceVersions",
        "list_service_versions",
        "ployz.service.versions.v1",
        "Container",
        "Operator",
        "Unary",
    ),
    (
        "RecallVersions",
        "recall_versions",
        "ployz.service.versions.recall.v1",
        "Container",
        "Operator",
        "Unary",
    ),
    (
        "ApplyVersions",
        "apply_versions",
        "ployz.service.versions.apply.v1",
        "Container",
        "Operator",
        "Unary",
    ),
    (
        "ListDeployHistory",
        "list_deploy_history",
        "ployz.service.deploy-history.v1",
        "Container",
        "ReadOnly",
        "Unary",
    ),
    (
        "ListPeerSpecs",
        "list_peer_specs",
        "ployz.service.peer-specs.v1",
        "Container",
        "Operator",
        "Unary",
    ),
    (
        "DropPeerSpecs",
        "drop_peer_specs",
        "ployz.service.peer-specs.drop.v1",
        "Container",
        "Full",
        "Unary",
    ),
    (
        "ListRules",
        "list_rules",
        "ployz.rule.list.v1",
        "Always",
        "Operator",
        "Unary",
    ),
    (
        "HoldRule",
        "hold_rule",
        "ployz.rule.hold.v1",
        "Always",
        "Operator",
        "Unary",
    ),
    (
        "FindRuleCopy",
        "find_rule_copy",
        "ployz.rule.copy.v1",
        "Container",
        "Operator",
        "Unary",
    ),
    (
        "PublishCertificateMaterial",
        "publish_certificate_material",
        "ployz.certificates.publish.v1",
        "Cluster",
        "Operator",
        "Unary",
    ),
    (
        "ReadLiveRoutes",
        "read_live_routes",
        "ployz.serving.routes.live.v1",
        "Cluster",
        "ReadOnly",
        "Unary",
    ),
    (
        "ReadRoutedAddresses",
        "read_routed_addresses",
        "ployz.serving.routed-addresses.v1",
        "Cluster",
        "ReadOnly",
        "Unary",
    ),
    (
        "ReadRoutedCopies",
        "read_routed_copies",
        "ployz.serving.routed.v1",
        "Cluster",
        "ReadOnly",
        "Unary",
    ),
    (
        "SetIngressDoors",
        "set_ingress_doors",
        "ployz.ingress.doors.v1",
        "Cluster",
        "Operator",
        "Unary",
    ),
    (
        "SetPrivateAccess",
        "set_private_access",
        "ployz.private-access.v1",
        "Cluster",
        "Operator",
        "Unary",
    ),
    (
        "SetBackupBucket",
        "set_backup_bucket",
        "ployz.backup.bucket.v1",
        "Cluster",
        "Operator",
        "Unary",
    ),
    (
        "ChangeBackups",
        "change_backups",
        "ployz.backup.change.v1",
        "Cluster",
        "Operator",
        "Unary",
    ),
    (
        "BackupNow",
        "backup_now",
        "ployz.backup.now.v1",
        "Container",
        "Operator",
        "Unary",
    ),
    (
        "KeepKeyCopy",
        "keep_key_copy",
        "ployz.backup.key-copy.v1",
        "Cluster",
        "Full",
        "Unary",
    ),
    (
        "ReadBucketKeyCopy",
        "read_bucket_key_copy",
        "ployz.backup.key-copy.read.v1",
        "Always",
        "Full",
        "Unary",
    ),
    (
        "ReadBucketRecord",
        "read_bucket_record",
        "ployz.backup.record.read.v1",
        "Cluster",
        "Full",
        "Unary",
    ),
    (
        "ListBucketBackups",
        "list_bucket_backups",
        "ployz.backup.list.v1",
        "Cluster",
        "Operator",
        "Unary",
    ),
    (
        "ReadClusterName",
        "read_cluster_name",
        "ployz.cluster.name.read.v1",
        "Cluster",
        "ReadOnly",
        "Unary",
    ),
    (
        "SetClusterName",
        "set_cluster_name",
        "ployz.cluster.name.v1",
        "Cluster",
        "Operator",
        "Unary",
    ),
    (
        "SetClusterDoors",
        "set_cluster_doors",
        "ployz.cluster.doors.v1",
        "Cluster",
        "Operator",
        "Unary",
    ),
    (
        "SetRegistryLogin",
        "set_registry_login",
        "ployz.registry.login.v1",
        "Cluster",
        "Operator",
        "Unary",
    ),
    (
        "ListRegistryLogins",
        "list_registry_logins",
        "ployz.registry.list.v1",
        "Cluster",
        "ReadOnly",
        "Unary",
    ),
    (
        "ResolveImage",
        "resolve_image",
        "ployz.image.resolve.v1",
        "Cluster",
        "Operator",
        "Unary",
    ),
    (
        "MetricsLive",
        "metrics_live",
        "ployz.metrics.live.v1",
        "Container",
        "ReadOnly",
        "Unary",
    ),
    (
        "CheckContainer",
        "check_container",
        "ployz.container.check.v1",
        "Container",
        "Operator",
        "Unary",
    ),
    (
        "EnsureContainer",
        "ensure_container",
        "ployz.container.ensure.v1",
        "Container",
        "Operator",
        "Progress",
    ),
    (
        "EnsurePinnedContainer",
        "ensure_pinned_container",
        "ployz.container.ensure-pinned.v1",
        "Container",
        "Operator",
        "Progress",
    ),
    (
        "PrepareVolumes",
        "prepare_volumes",
        "ployz.storage.prepare.v1",
        "Container",
        "Operator",
        "Progress",
    ),
    (
        "RemoveVolume",
        "remove_volume",
        "ployz.volume.remove.v1",
        "Container",
        "Operator",
        "Progress",
    ),
    (
        "RemoveVolumeExact",
        "remove_volume_exact",
        "ployz.volume.remove-exact.v1",
        "Container",
        "Operator",
        "Progress",
    ),
    (
        "PullImage",
        "pull_image",
        "ployz.image.pull.v1",
        "Container",
        "Operator",
        "Progress",
    ),
    (
        "PullImageFromMachine",
        "pull_image_from_machine",
        "ployz.image.pull-from-machine.v1",
        "Container",
        "Operator",
        "Progress",
    ),
    (
        "RestoreHandoff",
        "restore_handoff",
        "ployz.container.restore-handoff.v1",
        "Container",
        "Operator",
        "Progress",
    ),
    (
        "TailLogs",
        "tail_logs",
        "ployz.logs.tail.v1",
        "Container",
        "ReadOnly",
        "ServerStreaming",
    ),
    (
        "RuntimeChanges",
        "runtime_changes",
        "ployz.runtime.changes.v1",
        "Cluster",
        "ReadOnly",
        "ServerStreaming",
    ),
    (
        "Exec",
        "exec",
        "ployz.container.exec.v1",
        "Container",
        "Full",
        "BidiStreaming",
    ),
    (
        "Build",
        "build",
        "ployz.build.v1",
        "Container",
        "Operator",
        "BidiStreaming",
    ),
    (
        "BuildSource",
        "build_source",
        "ployz.build.source.v1",
        "Container",
        "Operator",
        "BidiStreaming",
    ),
];

/// Capabilities that name no route, in catalog order: `(capability, advertisement)`.
const EXTRAS: &[(&str, &str)] = &[
    ("ployz.machine.join.device-approval.v1", "Always"),
    ("ployz.machine.join-trust.v1", "Always"),
    ("ployz.volume.size.shrink.v1", "Container"),
    ("ployz.volume.origin.v1", "Container"),
    ("ployz.preview.home.v1", "Container"),
    ("ployz.certificates.policy.v1", "Always"),
    ("ployz.machine.storage-observation.v1", "Always"),
    ("ployz.management.scope.v1", "Always"),
    ("ployz.machine.upgrade.exact.v1", "Always"),
    ("ployz.env.sealed.v1", "Always"),
    ("ployz.build.sealed.v1", "Always"),
    ("ployz.build.grant.holder.v1", "Always"),
    ("ployz.build.grant.rule.v1", "Always"),
    ("ployz.ingress.tunnel.v1", "Cluster"),
    ("ployz.private-access.approval.v1", "Cluster"),
    ("ployz.volume.trash.approval.v1", "Container"),
    ("ployz.volume.trash.waits.v1", "Container"),
    ("ployz.volume.delete.approval.v1", "Container"),
    ("ployz.container.signed-version.v1", "Always"),
    ("ployz.container.signed-version.proposal.v1", "Always"),
    ("ployz.container.deploy-rule.v1", "Always"),
    ("ployz.container.deploy-registry-rule.v1", "Always"),
    ("ployz.rule.passkey.v1", "Always"),
    ("ployz.container.preview-rule.v1", "Always"),
    ("ployz.container.selected-commit.v1", "Always"),
    ("ployz.authority.scoped-keys.v1", "Always"),
    ("ployz.authority.client-keys.v1", "Always"),
    ("ployz.authority.parent-versions.v1", "Always"),
    ("ployz.authority.key-prior.v1", "Always"),
    ("ployz.container.replaces.v1", "Container"),
    ("ployz.placement.rows.v1", "Container"),
    ("ployz.container.replicas.update.v1", "Container"),
    ("ployz.container.retired-fence.v1", "Always"),
    ("ployz.ingress.login.v1", "Always"),
    ("ployz.ingress.login.sites.v1", "Always"),
    ("ployz.service.command-modes.v1", "Always"),
    ("ployz.build.source.held-rule.v1", "Always"),
    ("ployz.rule.hold.end.v1", "Always"),
];

#[test]
fn the_table_holds_every_pinned_route_once_in_catalog_order() {
    let table: Vec<_> = ROUTES
        .iter()
        .map(|route| {
            (
                route.path.rsplit('/').next().unwrap(),
                route.command,
                route.capability,
                format!("{:?}", route.advertisement),
                format!("{:?}", route.scope),
                format!("{:?}", route.shape),
            )
        })
        .collect();
    let pinned: Vec<_> = ROWS
        .iter()
        .map(
            |(route, command, capability, advertisement, scope, shape)| {
                (
                    *route,
                    *command,
                    *capability,
                    (*advertisement).to_owned(),
                    (*scope).to_owned(),
                    (*shape).to_owned(),
                )
            },
        )
        .collect();
    assert_eq!(table, pinned);
    for route in ROUTES {
        assert!(route.path.starts_with("/ployz.rpc.v2.MachineRpc/"));
        assert_eq!(
            ROUTES
                .iter()
                .filter(|other| other.path == route.path)
                .count(),
            1,
            "{} is catalogued twice",
            route.path
        );
    }
}

#[test]
fn a_command_is_the_wire_tag_of_its_request_except_a_bidi_stream() {
    for (_, command, _, _, _, shape) in ROWS {
        let tag = serde_json::from_value::<RpcRequestBody>(json!({ "command": command }));
        let unknown = tag.unwrap_err().to_string().contains("unknown variant");
        assert_eq!(unknown, *shape == "BidiStreaming", "{command}");

        let header = OpaquePayload::new(
            serde_json::to_vec(&json!({ "protocol_major": PROTOCOL_MAJOR, "command": command }))
                .unwrap(),
        );
        let unsupported = matches!(
            header.decode_request(),
            Err(CodecError::UnsupportedCommand(_))
        );
        assert_eq!(unsupported, *shape == "BidiStreaming", "{command}");
    }
}

#[test]
fn the_path_scope_and_capability_of_every_route_read_from_its_row() {
    for (route, _, capability, _, scope, _) in ROWS {
        let path = format!("/ployz.rpc.v2.MachineRpc/{route}");
        assert_eq!(capability_of(&path), Some(*capability), "{route}");
        assert_eq!(
            scope_of(&path).map(|scope| format!("{scope:?}")),
            Some((*scope).to_owned()),
            "{route}"
        );
    }
    for path in [
        "/ployz.rpc.v2.MachineRpc/Nope",
        "/other.Service/Inspect",
        "",
    ] {
        assert_eq!(capability_of(path), None);
        assert_eq!(scope_of(path), None);
    }
}

#[test]
fn each_advertisement_lists_its_capabilities_in_catalog_order() {
    for class in [
        CapabilityAdvertisement::Always,
        CapabilityAdvertisement::Container,
        CapabilityAdvertisement::Cluster,
    ] {
        let expected: Vec<&str> = ROWS
            .iter()
            .map(|(_, _, capability, advertisement, _, _)| (*capability, *advertisement))
            .chain(EXTRAS.iter().copied())
            .filter(|(_, advertisement)| *advertisement == format!("{class:?}"))
            .map(|(capability, _)| capability)
            .collect();
        let listed: Vec<String> = class
            .capabilities()
            .map(|name| name.as_str().to_owned())
            .collect();
        assert_eq!(listed, expected, "{class:?}");
    }
    assert_eq!(served_capabilities().len(), ROWS.len() + EXTRAS.len());
}

#[test]
fn only_the_routes_that_change_a_slot_a_device_or_a_trusted_key_may_revoke_their_caller() {
    let revoking: Vec<&str> = ROUTES
        .iter()
        .filter(|route| revokes_caller(route.path))
        .map(|route| route.capability)
        .collect();
    assert_eq!(
        revoking,
        [
            "ployz.machine.set-management-client.v1",
            "ployz.machine.set-device.v1",
            "ployz.machine.key-step.v1",
        ]
    );
    assert!(!revokes_caller("/other.Service/SetDevice"));
}
