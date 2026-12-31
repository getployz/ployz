/// The RPC catalog: one row per Machine RPC, read by every consumer that must stay
/// in step with it — the tonic service (build.rs), the request enum, typed `call`,
/// request extractors on `op` and `Rpc`, and capability advertisement.
///
/// A row names its RPC once, by its variant. The gRPC route is the variant, and the
/// JSON `command` is the method, which the request enum's snake-case tag is. Columns,
/// in order:
///
/// ```text
/// Variant: (method, request, response, CAPABILITY, "capability.v1", Advertisement, Scope, Resend, Answer)
/// ```
///
/// Progress rows take the same columns as unary rows up to `Resend`. Each is answered on a server stream:
/// zero or more [`ProgressFrame::Progress`](crate::ProgressFrame) frames while the Machine
/// works, then exactly one response, so a caller can tell a slow Machine from a stuck one.
///
/// Streaming rows have no single response and name none:
///
/// ```text
/// Variant: (method, request, CAPABILITY, "capability.v1", Advertisement, Scope, Resend)
/// ```
///
/// `request` is the caller-facing payload (`Rpc::Request`). `response` is the
/// envelope that RPC resolves to (`Rpc::Response`). Several requests may share
/// one envelope.
///
/// `CAPABILITY` is the stable advertised name for that RPC. `Advertisement` is
/// `Always`, `Container`, or `Cluster` — the group `describe_contract`
/// includes the name in. `Scope` is the least [`ManagementScope`](crate::ManagementScope)
/// a Management Client needs to call it: `ReadOnly`, `Operator` or `Full`. Only a route that
/// changes nothing and that a dashboard or agent reads names `ReadOnly`. `Resend` is how the Machine
/// tells a resend of the request from a new one, a `ployz_core::Resend`: `Read`,
/// `Keyed("field.path")` naming the caller-minted ID it dedupes by, `WantedState`,
/// `CompareAndSet` or `Once`. Every row states it, and it decides which call
/// constructors may send the route. `Answer` is `Bounded` when the Machine does about the same
/// work whatever the user keeps on it, or `Grows` when it does some for each backup, Trash entry,
/// image or Volume, and a call to a `Grows` route can't take a total time limit. `ListContainers`
/// inspects each container, but stays `Bounded` while readers of the whole Cluster share one limit.
///
/// `package` is the gRPC service package. It is stated here rather than at each consumer
/// so a service-version bump is one edit (plus the `include!` path in `rpc.rs`, which the
/// compiler requires to be a literal).
///
/// Bidirectional rows are schema-blind streams of `OpaquePayload`, so they name no
/// request either:
///
/// ```text
/// Variant: (method, CAPABILITY, "capability.v1", Advertisement, Scope, Resend)
/// ```
///
/// `capabilities` rows name a capability with no route of its own: a behaviour of a
/// route above that a caller may need to know a Machine has.
///
/// ```text
/// CAPABILITY: ("capability.v1", Advertisement)
/// ```
///
/// A new column is appended to the end of a row. A consumer that needs types or
/// idents (the request enum, the tonic build, the fixtures) ends its row pattern with
/// `$(, $($more:tt)*)?` and so ignores the columns it does not read; the one consumer
/// that reads the new column names it. `crate::rpc::ROUTES` is the table of every
/// name a consumer reads as data (path, command, capability, advertisement, scope, resend),
/// so a reader that needs no type reads that and never matches a row.
///
/// Removing a row removes the RPC with no shim: the daemon stops advertising its
/// capability and refuses the route, and a caller names the capability it lacks.
#[macro_export]
macro_rules! rpc_catalog {
    ($consumer:ident) => {
        $consumer! {
            package "ployz.rpc.v2"
            unary {
                DescribeContract: (describe_contract, DescribeContractRequest, ContractDescription, DESCRIBE_CONTRACT_CAPABILITY, "ployz.rpc.describe-contract.v1", Always, ReadOnly, Read, Bounded),
                Inspect: (inspect, InspectRequest, MachineDetails, INSPECT_MACHINE_CAPABILITY, "ployz.machine.inspect.v1", Always, ReadOnly, Read, Bounded),
                Enroll: (enroll, EnrollRequest, Enrolled, ENROLL_MACHINE_CAPABILITY, "ployz.machine.enroll.v1", Always, Operator, WantedState, Bounded),
                EnrollForRecovery: (enroll_for_recovery, EnrollForRecoveryRequest, Enrolled, ENROLL_FOR_RECOVERY_CAPABILITY, "ployz.machine.enroll-for-recovery.v1", Always, Full, WantedState, Bounded),
                WrapSealingKey: (wrap_sealing_key, WrapSealingKeyRequest, SealingKeyWrapped, WRAP_SEALING_KEY_CAPABILITY, "ployz.sealing.wrap.v1", Always, Full, Read, Bounded),
                RecoverSealingKey: (recover_sealing_key, RecoverSealingKeyRequest, SealingKeyRecovered, RECOVER_SEALING_KEY_CAPABILITY, "ployz.sealing.recover.v1", Always, Full, WantedState, Bounded),
                WrapRecoveryCopy: (wrap_recovery_copy, WrapRecoveryCopyRequest, WrapRecoveryCopyResponse, WRAP_RECOVERY_COPY_CAPABILITY, "ployz.sealing.passkey-wrap.v1", Always, Operator, WantedState, Bounded),
                RecoverWithCopy: (recover_with_copy, RecoverWithCopyRequest, SealingKeyRecovered, RECOVER_WITH_COPY_CAPABILITY, "ployz.sealing.passkey-recover.v1", Always, Operator, WantedState, Bounded),
                Register: (register, RegisterRequest, Registered, REGISTER_MACHINE_CAPABILITY, "ployz.machine.register.v1", Always, Operator, WantedState, Bounded),
                SetManagementClient: (set_management_client, SetManagementClientRequest, SetManagementClientResponse, SET_MANAGEMENT_CLIENT_CAPABILITY, "ployz.machine.set-management-client.v1", Always, Operator, WantedState, Bounded),
                PendingJoins: (pending_joins, PendingJoinsRequest, PendingJoins, PENDING_JOINS_CAPABILITY, "ployz.machine.join.pending.v1", Always, Operator, Read, Bounded),
                ApproveJoin: (approve_join, ApproveJoinRequest, JoinApproved, APPROVE_JOIN_CAPABILITY, "ployz.machine.join.approve.v1", Always, Operator, WantedState, Bounded),
                SetDevice: (set_device, SetDeviceRequest, DeviceSet, SET_DEVICE_CAPABILITY, "ployz.machine.set-device.v1", Always, Full, WantedState, Bounded),
                SetKey: (set_key, SetKeyRequest, DeviceSet, SET_KEY_CAPABILITY, "ployz.machine.set-key.v1", Always, Full, WantedState, Bounded),
                ConfirmJoin: (confirm_join, ConfirmJoinRequest, JoinConfirmed, CONFIRM_JOIN_CAPABILITY, "ployz.machine.join.confirm.v1", Always, Operator, WantedState, Bounded),
                SetPushTarget: (set_push_target, SetPushTargetRequest, PushTargetSet, SET_PUSH_TARGET_CAPABILITY, "ployz.machine.set-push-target.v1", Always, Operator, WantedState, Bounded),
                KeyStep: (key_step, KeyStepRequest, DeviceSet, KEY_STEP_CAPABILITY, "ployz.machine.key-step.v1", Always, Operator, WantedState, Bounded),
                ForgetVersions: (forget_versions, ForgetVersionsRequest, VersionsForgotten, FORGET_VERSIONS_CAPABILITY, "ployz.machine.forget-versions.v1", Always, Operator, WantedState, Bounded),
                SelectEndpoint: (select_endpoint, SelectEndpointRequest, EndpointSelected, SELECT_ENDPOINT_CAPABILITY, "ployz.network.select-endpoint.v1", Always, Operator, WantedState, Bounded),
                ListMachines: (list_machines, ListMachinesRequest, MachineList, LIST_MACHINES_CAPABILITY, "ployz.machine.list.v1", Always, ReadOnly, Read, Bounded),
                ProveCluster: (prove_cluster, ProveClusterRequest, ClusterProven, PROVE_CLUSTER_CAPABILITY, "ployz.cluster.prove.v1", Always, ReadOnly, Read, Bounded),
                UpdateMachine: (update_machine, UpdateMachineRequest, MachineUpdated, UPDATE_MACHINE_CAPABILITY, "ployz.machine.update.v1", Always, Operator, WantedState, Bounded),
                RequestMachineUpgrade: (request_machine_upgrade, RequestMachineUpgradeRequest, MachineUpgradeAttempt, REQUEST_MACHINE_UPGRADE_CAPABILITY, "ployz.machine.upgrade.request.v1", Always, Operator, Keyed("attempt_id"), Bounded),
                ShareSealingKey: (share_sealing_key, ShareSealingKeyRequest, SealingKeyShared, SHARE_SEALING_KEY_CAPABILITY, "ployz.sealing.share.v1", Always, Operator, WantedState, Bounded),
                InstallSealingKey: (install_sealing_key, InstallSealingKeyRequest, SealingKeyHeld, INSTALL_SEALING_KEY_CAPABILITY, "ployz.sealing.install.v1", Always, Operator, WantedState, Bounded),
                Leave: (leave, LeaveRequest, Left, LEAVE_MACHINE_CAPABILITY, "ployz.machine.leave.v1", Always, Full, WantedState, Bounded),
                Forget: (forget, ForgetRequest, Forgotten, FORGET_MACHINE_CAPABILITY, "ployz.machine.forget.v1", Always, Operator, WantedState, Bounded),
                ListContainers: (list_containers, ListContainersRequest, ContainerList, LIST_CONTAINERS_CAPABILITY, "ployz.container.list.v1", Container, ReadOnly, Read, Bounded),
                InspectContainer: (inspect_container, InspectContainerRequest, ContainerDetails, INSPECT_CONTAINER_CAPABILITY, "ployz.container.inspect.v1", Container, ReadOnly, Read, Bounded),
                UpdateContainerLimits: (update_container_limits, UpdateContainerLimitsRequest, ContainerLimitsUpdated, UPDATE_CONTAINER_LIMITS_CAPABILITY, "ployz.container.limits.update.v1", Container, Operator, WantedState, Bounded),
                UpdateContainerPlacement: (update_container_placement, UpdateContainerPlacementRequest, ContainerPlacementUpdated, UPDATE_CONTAINER_PLACEMENT_CAPABILITY, "ployz.container.placement.update.v1", Container, Operator, WantedState, Bounded),
                InspectStorage: (inspect_storage, InspectStorageRequest, StorageCapacity, INSPECT_STORAGE_CAPABILITY, "ployz.storage.inspect.v1", Container, ReadOnly, Read, Bounded),
                ListVolumes: (list_volumes, ListVolumesRequest, VolumeInventory, LIST_VOLUMES_CAPABILITY, "ployz.volume.list.v1", Container, ReadOnly, Read, Bounded),
                ListKeptVolumes: (list_kept_volumes, ListKeptVolumesRequest, KeptVolumes, LIST_KEPT_VOLUMES_CAPABILITY, "ployz.volume.kept.list.v1", Container, ReadOnly, Read, Grows),
                RemoveKeptVolumes: (remove_kept_volumes, RemoveKeptVolumesRequest, KeptVolumesRemoved, REMOVE_KEPT_VOLUMES_CAPABILITY, "ployz.volume.kept.remove.v1", Container, Operator, WantedState, Grows),
                InspectVolumeCopy: (inspect_volume_copy, InspectVolumeCopyRequest, VolumeCopyView, INSPECT_VOLUME_COPY_CAPABILITY, "ployz.volume.copy.inspect.v1", Container, ReadOnly, Read, Bounded),
                SeedVolume: (seed_volume, SeedVolumeRequest, VolumeCopyView, SEED_VOLUME_CAPABILITY, "ployz.volume.seed.v1", Container, Full, WantedState, Bounded),
                SeedCopy: (seed_copy, SeedCopyRequest, VolumeCopyView, SEED_COPY_CAPABILITY, "ployz.volume.seed-copy.v1", Container, Operator, Keyed("step"), Bounded),
                SetVolumeSize: (set_volume_size, SetVolumeSizeRequest, SetVolumeSizeReply, SET_VOLUME_SIZE_CAPABILITY, "ployz.volume.size.set.v1", Container, Operator, WantedState, Bounded),
                ListTrash: (list_trash, ListTrashRequest, TrashList, LIST_TRASH_CAPABILITY, "ployz.volume.trash.v1", Container, ReadOnly, Read, Grows),
                RestoreTrash: (restore_trash, RestoreTrashRequest, TrashRestored, RESTORE_TRASH_CAPABILITY, "ployz.volume.trash-restore.v1", Container, Operator, CompareAndSet, Grows),
                RestoreTrashInto: (restore_trash_into, RestoreTrashIntoRequest, TrashRestoredInto, RESTORE_TRASH_INTO_CAPABILITY, "ployz.volume.trash-restore-into.v1", Container, Operator, CompareAndSet, Grows),
                EmptyTrash: (empty_trash, EmptyTrashRequest, TrashEmptied, EMPTY_TRASH_CAPABILITY, "ployz.volume.trash-empty.v1", Container, Operator, WantedState, Grows),
                SnapshotVolume: (snapshot_volume, SnapshotVolumeRequest, VolumeSnapshotTaken, SNAPSHOT_VOLUME_CAPABILITY, "ployz.volume.snapshot.v1", Container, Operator, Keyed("ask"), Bounded),
                ListSnapshots: (list_snapshots, ListSnapshotsRequest, VolumeSnapshots, LIST_SNAPSHOTS_CAPABILITY, "ployz.volume.snapshot.list.v1", Container, ReadOnly, Read, Bounded),
                MirrorVolume: (mirror_volume, MirrorVolumeRequest, VolumeMirrors, MIRROR_VOLUME_CAPABILITY, "ployz.volume.mirror.v1", Container, Operator, Keyed("ask"), Bounded),
                ClosePreview: (close_preview, ClosePreviewRequest, PreviewClosed, CLOSE_PREVIEW_CAPABILITY, "ployz.preview.close.v1", Container, Operator, WantedState, Bounded),
                ListPreviews: (list_previews, ListPreviewsRequest, PreviewsHeld, LIST_PREVIEWS_CAPABILITY, "ployz.preview.list.v1", Container, ReadOnly, Read, Bounded),
                ListImages: (list_images, ListImagesRequest, MachineImages, LIST_IMAGES_CAPABILITY, "ployz.image.list.v1", Container, ReadOnly, Read, Grows),
                PruneImages: (prune_images, PruneImagesRequest, ImagesRemoved, PRUNE_IMAGES_CAPABILITY, "ployz.image.prune.v1", Container, Operator, WantedState, Grows),
                EnsureImageIngest: (ensure_image_ingest, EnsureImageIngestRequest, ImageIngestOpened, ENSURE_IMAGE_INGEST_CAPABILITY, "ployz.image.ingest.ensure.v1", Container, Operator, WantedState, Bounded),
                AwaitPeerPullSent: (await_peer_pull_sent, AwaitPeerPullSentRequest, PeerPullSent, AWAIT_PEER_PULL_SENT_CAPABILITY, "ployz.image.pull-from-machine.sent.v1", Container, Operator, Read, Bounded),
                MintBuildGrant: (mint_build_grant, MintBuildGrantRequest, BuildGrantMinted, MINT_BUILD_GRANT_CAPABILITY, "ployz.build.grant.mint.v1", Container, Operator, Once, Bounded),
                InspectBuildGrant: (inspect_build_grant, InspectBuildGrantRequest, BuildGrantInspected, INSPECT_BUILD_GRANT_CAPABILITY, "ployz.build.grant.inspect.v1", Container, Operator, Read, Bounded),
                AcquireDeployLease: (acquire_deploy_lease, AcquireDeployLeaseRequest, DeployLeaseAcquired, ACQUIRE_DEPLOY_LEASE_CAPABILITY, "ployz.deploy.lease.acquire.v1", Container, Operator, Keyed("resend_key"), Bounded),
                RenewDeployLease: (renew_deploy_lease, RenewDeployLeaseRequest, DeployLeaseRenewed, RENEW_DEPLOY_LEASE_CAPABILITY, "ployz.deploy.lease.renew.v1", Container, Operator, WantedState, Bounded),
                ReleaseDeployLease: (release_deploy_lease, ReleaseDeployLeaseRequest, DeployLeaseReleased, RELEASE_DEPLOY_LEASE_CAPABILITY, "ployz.deploy.lease.release.v1", Container, Operator, CompareAndSet, Bounded),
                BreakDeployLease: (break_deploy_lease, BreakDeployLeaseRequest, DeployLeaseBroken, BREAK_DEPLOY_LEASE_CAPABILITY, "ployz.deploy.lease.break.v1", Container, Full, WantedState, Bounded),
                ListServiceVersions: (list_service_versions, ListServiceVersionsRequest, ServiceVersions, LIST_SERVICE_VERSIONS_CAPABILITY, "ployz.service.versions.v1", Container, Operator, Read, Bounded),
                RecallVersions: (recall_versions, RecallVersionsRequest, VersionsRecalled, RECALL_VERSIONS_CAPABILITY, "ployz.service.versions.recall.v1", Container, Operator, Read, Bounded),
                ApplyVersions: (apply_versions, ApplyVersionsRequest, VersionsApplied, APPLY_VERSIONS_CAPABILITY, "ployz.service.versions.apply.v1", Container, Operator, WantedState, Bounded),
                ListDeployHistory: (list_deploy_history, ListDeployHistoryRequest, DeployHistory, LIST_DEPLOY_HISTORY_CAPABILITY, "ployz.service.deploy-history.v1", Container, ReadOnly, Read, Bounded),
                ListPeerSpecs: (list_peer_specs, ListPeerSpecsRequest, PeerSpecs, LIST_PEER_SPECS_CAPABILITY, "ployz.service.peer-specs.v1", Container, Operator, Read, Bounded),
                DropPeerSpecs: (drop_peer_specs, DropPeerSpecsRequest, PeerSpecsDropped, DROP_PEER_SPECS_CAPABILITY, "ployz.service.peer-specs.drop.v1", Container, Full, WantedState, Bounded),
                ListRules: (list_rules, ListRulesRequest, HeldRules, LIST_RULES_CAPABILITY, "ployz.rule.list.v1", Always, Operator, Read, Bounded),
                HoldRule: (hold_rule, HoldRuleRequest, RuleHeld, HOLD_RULE_CAPABILITY, "ployz.rule.hold.v1", Always, Operator, WantedState, Bounded),
                FindRuleCopy: (find_rule_copy, FindRuleCopyRequest, RuleCopyFound, FIND_RULE_COPY_CAPABILITY, "ployz.rule.copy.v1", Container, Operator, Read, Bounded),
                PublishCertificateMaterial: (publish_certificate_material, PublishCertificateMaterialRequest, CertificateMaterialPublished, PUBLISH_CERTIFICATE_MATERIAL_CAPABILITY, "ployz.certificates.publish.v1", Cluster, Operator, WantedState, Bounded),
                ReadLiveRoutes: (read_live_routes, ReadLiveRoutesRequest, LiveRoutesRead, READ_LIVE_ROUTES_CAPABILITY, "ployz.serving.routes.live.v1", Cluster, ReadOnly, Read, Bounded),
                ReadRoutedAddresses: (read_routed_addresses, ReadRoutedAddressesRequest, RoutedAddresses, READ_ROUTED_ADDRESSES_CAPABILITY, "ployz.serving.routed-addresses.v1", Cluster, ReadOnly, Read, Bounded),
                ReadRoutedCopies: (read_routed_copies, ReadRoutedCopiesRequest, RoutedCopies, READ_ROUTED_COPIES_CAPABILITY, "ployz.serving.routed.v1", Cluster, ReadOnly, Read, Bounded),
                SetIngressDoors: (set_ingress_doors, SetIngressDoorsRequest, IngressDoorsSet, SET_INGRESS_DOORS_CAPABILITY, "ployz.ingress.doors.v1", Cluster, Operator, WantedState, Bounded),
                SetPrivateAccess: (set_private_access, SetPrivateAccessRequest, PrivateAccessSet, SET_PRIVATE_ACCESS_CAPABILITY, "ployz.private-access.v1", Cluster, Operator, WantedState, Bounded),
                SetBackupBucket: (set_backup_bucket, SetBackupBucketRequest, BackupBucketSet, SET_BACKUP_BUCKET_CAPABILITY, "ployz.backup.bucket.v1", Cluster, Operator, WantedState, Bounded),
                ChangeBackups: (change_backups, ChangeBackupsRequest, BackupsChanged, CHANGE_BACKUPS_CAPABILITY, "ployz.backup.change.v1", Cluster, Operator, WantedState, Bounded),
                BackupNow: (backup_now, BackupNowRequest, BackupNowDone, BACKUP_NOW_CAPABILITY, "ployz.backup.now.v1", Container, Operator, Once, Grows),
                KeepKeyCopy: (keep_key_copy, KeepKeyCopyRequest, KeyCopyKept, KEEP_KEY_COPY_CAPABILITY, "ployz.backup.key-copy.v1", Cluster, Full, WantedState, Bounded),
                ReadBucketKeyCopy: (read_bucket_key_copy, ReadBucketKeyCopyRequest, BucketKeyCopyRead, READ_BUCKET_KEY_COPY_CAPABILITY, "ployz.backup.key-copy.read.v1", Always, Full, Read, Bounded),
                ReadBucketRecord: (read_bucket_record, ReadBucketRecordRequest, BucketRecordRead, READ_BUCKET_RECORD_CAPABILITY, "ployz.backup.record.read.v1", Cluster, Full, Read, Bounded),
                ListBucketBackups: (list_bucket_backups, ListBucketBackupsRequest, ClusterBackups, LIST_BUCKET_BACKUPS_CAPABILITY, "ployz.backup.list.v1", Cluster, Operator, Read, Grows),
                ReadClusterName: (read_cluster_name, ReadClusterNameRequest, ClusterNamed, READ_CLUSTER_NAME_CAPABILITY, "ployz.cluster.name.read.v1", Cluster, ReadOnly, Read, Bounded),
                SetClusterName: (set_cluster_name, SetClusterNameRequest, ClusterNamed, SET_CLUSTER_NAME_CAPABILITY, "ployz.cluster.name.v1", Cluster, Operator, WantedState, Bounded),
                SetClusterDoors: (set_cluster_doors, SetClusterDoorsRequest, ClusterDoorsDeclared, SET_CLUSTER_DOORS_CAPABILITY, "ployz.cluster.doors.v1", Cluster, Operator, WantedState, Bounded),
                SetRegistryLogin: (set_registry_login, SetRegistryLoginRequest, RegistryLoginSet, SET_REGISTRY_LOGIN_CAPABILITY, "ployz.registry.login.v1", Cluster, Operator, WantedState, Bounded),
                ListRegistryLogins: (list_registry_logins, ListRegistryLoginsRequest, RegistryLogins, LIST_REGISTRY_LOGINS_CAPABILITY, "ployz.registry.list.v1", Cluster, ReadOnly, Read, Bounded),
                ResolveImage: (resolve_image, ResolveImageRequest, ImageResolved, RESOLVE_IMAGE_CAPABILITY, "ployz.image.resolve.v1", Cluster, Operator, Read, Bounded),
                MetricsLive: (metrics_live, MetricsLiveRequest, MetricsLiveReply, METRICS_LIVE_CAPABILITY, "ployz.metrics.live.v1", Container, ReadOnly, Read, Bounded),
                CheckContainer: (check_container, EnsureContainerRequest, ContainerAdmitted, CHECK_CONTAINER_CAPABILITY, "ployz.container.check.v1", Container, Operator, Read, Bounded),
            }
            progress_streaming {
                EnsureContainer: (ensure_container, EnsureContainerRequest, EnsuredContainer, ENSURE_CONTAINER_CAPABILITY, "ployz.container.ensure.v1", Container, Operator, WantedState),
                EnsurePinnedContainer: (ensure_pinned_container, EnsureContainerRequest, EnsuredContainer, ENSURE_PINNED_CONTAINER_CAPABILITY, "ployz.container.ensure-pinned.v1", Container, Operator, WantedState),
                PrepareVolumes: (prepare_volumes, PrepareVolumesRequest, PreparedVolumes, PREPARE_VOLUMES_CAPABILITY, "ployz.storage.prepare.v1", Container, Operator, WantedState),
                RemoveVolume: (remove_volume, RemoveVolumeRequest, VolumeRemoved, REMOVE_VOLUME_CAPABILITY, "ployz.volume.remove.v1", Container, Operator, Once),
                RemoveVolumeExact: (remove_volume_exact, RemoveVolumeExactRequest, VolumeRemoved, REMOVE_VOLUME_EXACT_CAPABILITY, "ployz.volume.remove-exact.v1", Container, Operator, CompareAndSet),
                PullImage: (pull_image, PullImageRequest, ImagePulled, PULL_IMAGE_CAPABILITY, "ployz.image.pull.v1", Container, Operator, WantedState),
                PullImageFromMachine: (pull_image_from_machine, PullImageFromMachineRequest, ImagePulled, PULL_IMAGE_FROM_MACHINE_CAPABILITY, "ployz.image.pull-from-machine.v1", Container, Operator, WantedState),
                RestoreHandoff: (restore_handoff, RestoreHandoffRequest, HandoffsRestored, RESTORE_HANDOFF_CAPABILITY, "ployz.container.restore-handoff.v1", Container, Operator, WantedState),
            }
            server_streaming {
                TailLogs: (tail_logs, TailLogsRequest, TAIL_LOGS_CAPABILITY, "ployz.logs.tail.v1", Container, ReadOnly, Read),
                RuntimeChanges: (runtime_changes, RuntimeChangesRequest, RUNTIME_CHANGES_CAPABILITY, "ployz.runtime.changes.v1", Cluster, ReadOnly, Read),
            }
            bidi_streaming {
                Exec: (exec, EXEC_CONTAINER_CAPABILITY, "ployz.container.exec.v1", Container, Full, Once),
                Build: (build, BUILD_CAPABILITY, "ployz.build.v1", Container, Operator, Once),
                BuildSource: (build_source, BUILD_SOURCE_CAPABILITY, "ployz.build.source.v1", Container, Operator, Once),
            }
            capabilities {
                JOIN_APPROVAL_CAPABILITY: ("ployz.machine.join.device-approval.v1", Always),
                /// A joiner that claims it opens the trust an admitting Machine seals in its
                /// capsule, and takes that Machine's restrictions with `ConfirmJoin` before it
                /// participates. An admitting Machine that advertises it seals them.
                JOIN_TRUST_CAPABILITY: ("ployz.machine.join-trust.v1", Always),
                /// `SetVolumeSize` takes `allow_shrink` and lowers a bound down to its floor.
                VOLUME_SHRINK_CAPABILITY: ("ployz.volume.size.shrink.v1", Container),
                /// The Machine opens a Volume's data only for a Container whose spec expects the origin it carries, and its pulls take born data.
                VOLUME_ORIGIN_CAPABILITY: ("ployz.volume.origin.v1", Container),
                /// The Machine admits a create, start or data arrival in a preview Namespace only when the Namespace names it as home, and a preview Container only when it is signed and mounts only tmpfs and the preview's own Volumes.
                PREVIEW_HOME_CAPABILITY: ("ployz.preview.home.v1", Container),
                /// The daemon can take a Certificate Policy from cluster state.
                CERTIFICATE_POLICY_CAPABILITY: ("ployz.certificates.policy.v1", Always),
                /// `Inspect` can report requested current local Machine storage evidence.
                MACHINE_STORAGE_OBSERVATION_CAPABILITY: ("ployz.machine.storage-observation.v1", Always),
                /// The daemon refuses each RPC its caller's Management Scope does not reach.
                MANAGEMENT_SCOPE_CAPABILITY: ("ployz.management.scope.v1", Always),
                /// `RequestMachineUpgrade` takes an exact version no Release Channel resolves to only from a Full caller.
                UPGRADE_EXACT_CAPABILITY: ("ployz.machine.upgrade.exact.v1", Always),
                /// The daemon opens Sealed values and keeps them out of its own logs.
                ENV_SEALED_CAPABILITY: ("ployz.env.sealed.v1", Always),
                /// The daemon opens a Build's Sealed values as secret files and keeps them out of its output.
                BUILD_SEALED_CAPABILITY: ("ployz.build.sealed.v1", Always),
                /// The daemon mints a Build Grant for a holder's own key and returns no grant secret.
                BUILD_GRANT_HOLDER_CAPABILITY: ("ployz.build.grant.holder.v1", Always),
                BUILD_GRANT_RULE_CAPABILITY: ("ployz.build.grant.rule.v1", Always),
                /// `SetIngressDoors` takes the Tunnel Door with a `sealed_token`, and places the Tunnel Connector.
                SET_INGRESS_TUNNEL_CAPABILITY: ("ployz.ingress.tunnel.v1", Cluster),
                /// `SetPrivateAccess` takes a person's approval of its sealed auth key and turns Private Access on for an Operator only with one.
                PRIVATE_ACCESS_APPROVAL_CAPABILITY: ("ployz.private-access.approval.v1", Cluster),
                /// `ListTrash` serves an Operator, and `RestoreTrash` and `EmptyTrash` take a person's approval of the entries they name on this Machine and serve an Operator only with one.
                TRASH_APPROVAL_CAPABILITY: ("ployz.volume.trash.approval.v1", Container),
                /// A deleted Volume's own data stays in the Trash until a person deletes or restores it, unless a person signed for its delete. `ListTrash` and a delete's answer say which `waits`.
                TRASH_WAITS_CAPABILITY: ("ployz.volume.trash.waits.v1", Container),
                /// `RemoveVolume`, `RemoveVolumeExact` and `RemoveKeptVolumes` take a person's approval of the Volumes they name on this Machine, and delete one that has no Trash for an Operator only with one. `ListKeptVolumes` says which copy each is.
                VOLUME_DELETE_APPROVAL_CAPABILITY: ("ployz.volume.delete.approval.v1", Container),
                /// `EnsureContainer` takes signed versions and creates an Operator's Container only when one signs its spec's digest.
                SIGNED_VERSION_CAPABILITY: ("ployz.container.signed-version.v1", Always),
                /// A signed version may be an unsigned step of a signed proposal bundle that rides in its envelope.
                SIGNED_VERSION_PROPOSAL_CAPABILITY: ("ployz.container.signed-version.proposal.v1", Always),
                /// `EnsureContainer` takes an automatic deploy rule with its image token and creates an Operator's Container under it only for the head's image built under the rule.
                DEPLOY_RULE_CAPABILITY: ("ployz.container.deploy-rule.v1", Always),
                /// `EnsureContainer` takes a registry automatic deploy rule, and creates an Operator's Container under it only from the image this Machine pulled itself from the rule's repository, by the digest the spec names.
                DEPLOY_REGISTRY_RULE_CAPABILITY: ("ployz.container.deploy-registry-rule.v1", Always),
                /// An automatic deploy rule may be answered by a trusted passkey's own prompt, which rides in its envelope, in place of a Device's signature.
                RULE_PASSKEY_CAPABILITY: ("ployz.rule.passkey.v1", Always),
                /// A rule may be a preview rule: it creates a Container only in a preview Namespace carrying its ID, with the Parent's values, Volumes born for that preview and domains naming it, builds any branch its pushers push, runs the images it pins with no build, and runs a push's hook once per preview.
                PREVIEW_RULE_CAPABILITY: ("ployz.container.preview-rule.v1", Always),
                /// A rule grant and `EnsureContainer` take a person's pick of one commit under one exact body of an ordinary rule, for the producer it names and the Services it runs, with the build cache off.
                SELECTED_COMMIT_CAPABILITY: ("ployz.container.selected-commit.v1", Always),
                /// The daemon trusts CI and agent keys a person granted, each only for the Service versions its scope names, and admits a join approval carrying them.
                SCOPED_KEYS_CAPABILITY: ("ployz.authority.scoped-keys.v1", Always),
                /// A Key step may trust a browser's or visitor's key, which connects only at the scope it names until it expires, and signs nothing; a read-only caller reaches only `ReadOnly` routes.
                CLIENT_KEYS_CAPABILITY: ("ployz.authority.client-keys.v1", Always),
                /// A signed version may name the parentless version a person or full CLI signed that it edits, and a CI or agent key's version must.
                PARENT_VERSIONS_CAPABILITY: ("ployz.authority.parent-versions.v1", Always),
                /// A Key step's trust may name the grant it replaces and the key's name, and applies only over that grant. `SetDevice` takes `remove_grant`, which removes only a CI or agent key, and only over the grants a rotation read.
                KEY_PRIOR_CAPABILITY: ("ployz.authority.key-prior.v1", Always),
                /// A new Container may name the copy it replaces ([`NewContainer::replaces`](crate::NewContainer::replaces)), which the Machine records and reports on that copy (`replaced_by`); a Machine that refuses a copy gone or of another Service answers `stale_replaces`. A `Gone` takes a Container's anonymous Volumes only when it names the copy the Machine recorded as its replacement ([`AnonymousVolumes::replaced_by`](crate::AnonymousVolumes::replaced_by)) and that copy runs, routed and not stopping. Whatever the caller asked, it keeps them otherwise.
                CONTAINER_REPLACES_CAPABILITY: ("ployz.container.replaces.v1", Container),
                /// A Service spec may carry replica rows ([`RequestedServiceSpec::rows`](crate::RequestedServiceSpec::rows)), which the Machine reads and signs over.
                PLACEMENT_ROWS_CAPABILITY: ("ployz.placement.rows.v1", Container),
                /// `UpdateContainerPlacement` records a changed replica count too, so every copy a scale keeps says the Service's new count.
                UPDATE_CONTAINER_REPLICAS_CAPABILITY: ("ployz.container.replicas.update.v1", Container),
                /// A new TCP connection to a removed Container's bridge address gets a reset until the daemon hands that address to a new Container, which clears it first. A release that doesn't advertise this never clears one.
                RETIRED_FENCE_CAPABILITY: ("ployz.container.retired-fence.v1", Always),
                /// The Ingress Proxy reads a Service's `ingress_login` publications and serves those domains behind Ployz login.
                INGRESS_LOGIN_CAPABILITY: ("ployz.ingress.login.v1", Always),
                /// A Ployz login offers every site whose passkeys the Machine trusts, so those may come from more than one.
                INGRESS_LOGIN_SITES_CAPABILITY: ("ployz.ingress.login.sites.v1", Always),
                /// A source Build reads a Service's `after`, `replaceEntrypoint`, and commands given as a list of arguments.
                SERVICE_COMMAND_MODES_CAPABILITY: ("ployz.service.command-modes.v1", Always),
                /// `BuildSource` under an automatic deploy rule takes no deployment, and the Server builds the spec it holds for the rule's Service.
                BUILD_SOURCE_HELD_RULE_CAPABILITY: ("ployz.build.source.held-rule.v1", Always),
                /// `HoldRule` takes the signed generation that ends a rule, and the Server builds and deploys nothing under a generation older than one it holds.
                HOLD_RULE_END_CAPABILITY: ("ployz.rule.hold.end.v1", Always),
            }
        }
    };
}
