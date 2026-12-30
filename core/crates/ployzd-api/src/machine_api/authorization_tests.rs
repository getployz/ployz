//! Every coverage case, sent unsigned to an enforcing Machine through its Machine API.
//!
//! A call that reaches the API over TCP carries no management connection and no local
//! socket, so an enforcing Machine treats it as an Operator's, as it treats Cloud's. Each
//! case gets a fresh Machine, so "nothing changed" compares one case's effects only.

use ployzd_core::progress::Answered as _;
use std::collections::BTreeSet;
use std::path::PathBuf;

use ployz_core::authority::coverage::{CASES, Case, Expected};
use ployz_core::authority::{Signed, Signer};
use ployz_core::{
    DeployLeaseResendKey, DeviceKey, Machine, MachineId, MachineRpc as _, MachineRpcClient,
    OpaquePayload, Rpc, RpcRequest, RpcResponse, RpcResponseBody, WireGuardPublicKey, op,
    status_details,
};
use serde_json::{Value, json};
use tokio_stream::wrappers::TcpListenerStream;
use tonic::{Request, Status, transport::Server};

use super::MachineService;
use ployzd_core::docker::test_support::FakeDocker;
use ployzd_core::machine::{LocalMachineStore, RecordOwner};
use ployzd_core::owners::{MachineView, ViewedMachines};
use ployzd_core::sealing_key::SealingKey;

const PINNED_NGINX: &str =
    "nginx@sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

/// Cases this harness can't reach over TCP, with the unit test that proves each. Cloud's
/// own connection is an iroh connection, a rule grant needs GitHub's signed token, and an
/// upgrade resolves releases only on an installed Machine.
const UNIT_ONLY: &[(&str, &str, &str)] = &[
    (
        ployz_core::REQUEST_MACHINE_UPGRADE_CAPABILITY,
        "an exact version no channel resolves to",
        "installer::upgrade::tests::an_operator_names_only_a_release_a_channel_resolves_to",
    ),
    (
        ployz_core::REQUEST_MACHINE_UPGRADE_CAPABILITY,
        "a downgrade",
        "installer::upgrade::tests::only_a_direct_connection_downgrades",
    ),
    (
        ployz_core::SET_INGRESS_DOORS_CAPABILITY,
        "tunnel door",
        "ingress_doors::a_door_the_declaration_does_not_name_or_a_removed_device_asks_for_opens_nothing",
    ),
    (
        ployz_core::SET_MANAGEMENT_CLIENT_CAPABILITY,
        "from Cloud's own connection",
        "management_client::tests::no_caller_writes_a_device_slot_through_set_management_client",
    ),
    (
        ployz_core::MINT_BUILD_GRANT_CAPABILITY,
        "with a rule and its proof",
        "rule_grant_tests::a_valid_token_mints_and_its_secrets_open_only_for_the_build",
    ),
    (
        ployz_core::BUILD_SOURCE_CAPABILITY,
        "a commit",
        "ployz-core authority::version::tests::a_version_of_a_source_refuses_another_commits_build, with a_version_of_a_source_refuses_a_build_made_for_another_environment and a_version_of_a_source_refuses_a_build_made_with_other_sealed_values",
    ),
];

struct Enforcing {
    data_dir: PathBuf,
    peer_dir: PathBuf,
    store: RecordOwner,
    service: MachineService,
    fake: FakeDocker,
    machine: Machine,
    peer: Machine,
    peer_store: LocalMachineStore,
    address: String,
    _server: tokio::task::JoinHandle<Result<(), tonic::transport::Error>>,
}

fn founder(dir: &std::path::Path, name: &str) -> LocalMachineStore {
    let mut store = LocalMachineStore::open(dir).unwrap();
    store
        .enroll(ployz_core::EnrollRequest {
            role: ployz_core::EnrollAs::Founder {
                initial_policy: Default::default(),
                name: ployz_core::MachineName::parse(name).unwrap(),
                cluster_network: "10.210.0.0/16".parse().unwrap(),
                public_ip: None,
                advertised_endpoints: vec![ployz_core::AdvertisedEndpoint(
                    "192.0.2.1:51820".parse().unwrap(),
                )],
                grant: None,
            },
            wireguard_mtu: None,
            pinned: Default::default(),
        })
        .unwrap();
    store
}

impl Enforcing {
    async fn new() -> Self {
        use ployzd_core::docker::test_support::fake_runtime_with;
        let data_dir =
            std::env::temp_dir().join(format!("ployzd-authorization-{}", MachineId::random()));
        let peer_dir = data_dir.with_extension("peer");
        let (store, peer_store) = tokio::task::spawn_blocking({
            let (data_dir, peer_dir) = (data_dir.clone(), peer_dir.clone());
            move || (founder(&data_dir, "local"), founder(&peer_dir, "peer"))
        })
        .await
        .unwrap();
        let machine = store.record().machine().unwrap().clone();
        let peer = peer_store.record().machine().unwrap().clone();
        let store = RecordOwner::spawn(store).unwrap();
        let device = DeviceKey::from(Signer::from_seed(&[7; 32]).public());
        let rows = vec![machine.clone(), peer.clone()];
        let machines = MachineView::fixed(ViewedMachines::new(rows.clone(), vec![]));
        store
            .mutate(move |store| {
                store.approve_device(device).unwrap();
                store.set_assignments_for_test(rows);
            })
            .await
            .unwrap();
        let (runtime, fake) = fake_runtime_with(FakeDocker {
            named_containers: Some(std::sync::Arc::new(std::sync::Mutex::new(
                Default::default(),
            ))),
            list_named: true,
            ..Default::default()
        })
        .await;
        let mut service = MachineService::new(store.clone())
            .with_machines(machines)
            .with_optional_containers(Some(runtime));
        service.local = service.local.with_zpool("true");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let api = crate::machine_api::MachineApi::from_local(service.clone());
        let server = tokio::spawn(
            Server::builder().serve_with_incoming(api, TcpListenerStream::new(listener)),
        );
        Self {
            data_dir,
            peer_dir,
            store,
            service,
            fake,
            machine,
            peer,
            peer_store,
            address,
            _server: server,
        }
    }

    fn snapshot(&self) -> String {
        // The Deploy fence reads a Volume or a Container before admission, which changes
        // nothing; every other request counts.
        let docker = self
            .fake
            .requests
            .lock()
            .unwrap()
            .iter()
            .filter(|(method, path)| {
                let fence_read = *method == tonic::codegen::http::Method::GET
                    && (path.contains("/volumes/")
                        || (path.contains("/containers/") && path.ends_with("/json")));
                !fence_read
            })
            .count();
        let record = format!("{:?}", self.store.record());
        let key = SealingKey::load(&self.data_dir)
            .unwrap()
            .map(|key| key.public_key());
        format!("{docker}\n{record}\n{key:?}")
    }

    async fn unary(&self, path: &'static str, request: &RpcRequest) -> Answer {
        unary_at(self.address.clone(), path, request, false).await
    }

    async fn stream(&self, exec: bool) -> Answer {
        let mut client = MachineRpcClient::connect(self.address.clone())
            .await
            .unwrap();
        let input = tokio_stream::iter([OpaquePayload::new(b"{}".to_vec())]);
        let opened = if exec {
            client.exec(input).await.map(|_| ())
        } else {
            match client.build(input).await {
                Ok(response) => {
                    let mut stream = response.into_inner();
                    stream.message().await.map(|_| ())
                }
                Err(status) => Err(status),
            }
        };
        match opened {
            Ok(()) => Answer::Served,
            Err(status) => Answer::of_status(&status),
        }
    }

    fn remove(self) {
        let _ = std::fs::remove_dir_all(&self.data_dir);
        let _ = std::fs::remove_dir_all(&self.peer_dir);
    }
}

/// What the Machine answered a case, read for its authority.
#[derive(Debug)]
enum Answer {
    Served,
    Refused {
        code: String,
        capability: Option<String>,
        #[expect(dead_code, reason = "read through Debug, in a failure's text")]
        message: String,
    },
}

impl Answer {
    fn of(result: Result<RpcResponse, Status>) -> Self {
        let response = match result {
            Ok(response) => response,
            Err(status) => return Self::of_status(&status),
        };
        if let RpcResponseBody::Error(error) = &response.body {
            return Self::Refused {
                code: format!("{:?}", error.code),
                capability: capability(&error.details),
                message: error.message.clone(),
            };
        }
        let payload = serde_json::to_value(&response).unwrap();
        match refusal_in(&payload) {
            Some(refusal) => Self::Refused {
                code: "refused".into(),
                capability: capability(refusal)
                    .or_else(|| refusal.get("details").and_then(capability)),
                message: refusal
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
            },
            None => Self::Served,
        }
    }

    fn of_status(status: &Status) -> Self {
        Self::Refused {
            code: format!("{:?}", status.code()),
            capability: status_details(status.details()).and_then(|details| capability(&details)),
            message: status.message().to_owned(),
        }
    }

    /// Refused for authority: denied outright, or answered with a refusal that names a
    /// capability.
    fn for_authority(&self) -> bool {
        match self {
            Self::Served => false,
            Self::Refused {
                code, capability, ..
            } => code == "PermissionDenied" || code == "permission_denied" || capability.is_some(),
        }
    }
}

fn capability(details: &Value) -> Option<String> {
    details
        .get("capability")
        .and_then(Value::as_str)
        .map(str::to_owned)
}

/// A refusal carried inside an answer that is not an error, such as `Left::Refused`
/// or `EnsuredContainer::Refused`.
fn refusal_in(value: &Value) -> Option<&Value> {
    match value {
        Value::Object(map) => {
            for key in ["refusal", "error"] {
                if let Some(found @ Value::Object(_)) = map.get(key) {
                    return Some(found);
                }
            }
            map.values().find_map(refusal_in)
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) | Value::Array(_) => {
            None
        }
    }
}

enum Sample {
    Unary(&'static str, Box<RpcRequest>),
    Exec,
    Build,
    /// On [`UNIT_ONLY`].
    Elsewhere,
    Unparsed(String),
}

fn unary<T: Rpc>(payload: Value) -> Sample
where
    T::Request: serde::de::DeserializeOwned,
{
    match serde_json::from_value(payload) {
        Ok(request) => Sample::Unary(T::PATH, Box::new(T::into_request(request))),
        Err(error) => Sample::Unparsed(format!("{} sample does not parse: {error}", T::PATH)),
    }
}

fn proven_elsewhere(case: &Case) -> bool {
    UNIT_ONLY
        .iter()
        .any(|(capability, branch, _)| *capability == case.capability && *branch == case.branch)
}

/// A plain Docker Volume `app_plain` on `machine`, and which copy it is.
fn plain_volume(machine: &Enforcing) -> ployz_core::VolumeIncarnation {
    let home = machine.data_dir.join("app_plain");
    std::fs::create_dir_all(home.join("_data")).unwrap();
    machine.fake.volumes.lock().unwrap().insert(
        "app_plain".to_owned(),
        json!({"Name": "app_plain", "Driver": "local", "Mountpoint": home.join("_data")}),
    );
    let home = std::fs::symlink_metadata(home).unwrap();
    let born = home
        .created()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    ployz_core::VolumeIncarnation::docker(
        i64::try_from(born.as_secs()).unwrap(),
        born.subsec_nanos(),
        std::os::unix::fs::MetadataExt::ino(&home),
    )
}

/// The request a case sends, after any state the case needs is set up on `machine`.
#[expect(clippy::too_many_lines, reason = "one arm per coverage case")]
async fn sample(case: &Case, machine: &Enforcing) -> Sample {
    if proven_elsewhere(case) {
        return Sample::Elsewhere;
    }
    if case.capability == ployz_core::REGISTER_MACHINE_CAPABILITY {
        machine
            .store
            .mutate(|store| {
                let committed = store.record().machine().unwrap().clone();
                store.set_assignments_for_test(vec![committed]);
            })
            .await
            .unwrap();
    }
    let peer = machine.peer.id;
    match (case.capability, case.branch) {
        (ployz_core::ENROLL_MACHINE_CAPABILITY, "member, no capsule") => {
            unary::<op::Enroll>(json!({
                "as": {"kind": "member", "registration": {
                    "assigned_machine": machine.machine,
                    "sealing_key": null,
                    "devices": [],
                }},
            }))
        }
        (ployz_core::ENROLL_MACHINE_CAPABILITY, "member, approved capsule") => {
            unary::<op::Enroll>(json!({
                "as": {"kind": "member", "registration": registration(machine)},
            }))
        }
        (ployz_core::ENROLL_MACHINE_CAPABILITY, "founder") => {
            unary::<op::Enroll>(json!({"as": fresh_founder()}))
        }
        (ployz_core::ENROLL_FOR_RECOVERY_CAPABILITY, _) => unary::<op::EnrollForRecovery>(json!({
            "enroll": {"as": fresh_founder()},
            "recovery": {"expected_public_key": SealingKey::generate().public_key(), "backup": null},
        })),
        (ployz_core::WRAP_SEALING_KEY_CAPABILITY, _) => {
            unary::<op::WrapSealingKey>(json!({"code": recovery_code()}))
        }
        (ployz_core::RECOVER_SEALING_KEY_CAPABILITY, _) => unary::<op::RecoverSealingKey>(
            json!({"code": recovery_code(), "from": {"from": "seed"}}),
        ),
        (ployz_core::WRAP_RECOVERY_COPY_CAPABILITY, _) => {
            unary::<op::WrapRecoveryCopy>(json!({"declaration": unanswered_declaration(machine)}))
        }
        (ployz_core::RECOVER_WITH_COPY_CAPABILITY, _) => unary::<op::RecoverWithCopy>(json!({
            "statement": unanswered_recover(machine),
            "sealed": "AAAA",
        })),
        (ployz_core::REGISTER_MACHINE_CAPABILITY, _) => unary::<op::Register>(json!({
            "join_approval": null, "join_confirmation": null,
            "machine_id": MachineId::random(), "assigned_subnet": "10.210.9.0/24",
            "initial_policy": {
                "labels": {}, "accepts_builds": true, "accepts_services": true, "accepts_ingress": true,
            },
            "name": "joiner", "storage": "none",
            "public_key": machine.peer.public_key, "waypost_key": machine.peer.waypost_key, "public_ip": null,
            "capabilities": [ployz_core::SET_CLUSTER_DOORS_CAPABILITY],
            "advertised_endpoints": ["192.0.2.7:51820"], "runtime": {},
        })),
        (ployz_core::SET_MANAGEMENT_CLIENT_CAPABILITY, _) => {
            let label = DeviceKey::from(Signer::from_seed(&[8; 32]).public()).label();
            unary::<op::SetManagementClient>(json!({"kind": "set", "label": label}))
        }
        (ployz_core::APPROVE_JOIN_CAPABILITY, _) => {
            unary::<op::ApproveJoin>(json!({"approval": stranger_join(machine)}))
        }
        (ployz_core::SET_DEVICE_CAPABILITY, _) => unary::<op::SetDevice>(json!({
            "kind": "approve", "key": DeviceKey::from(Signer::from_seed(&[9; 32]).public()),
        })),
        (ployz_core::SET_KEY_CAPABILITY, _) => unary::<op::SetKey>(json!({
            "key": ployz_core::first_key::LineKey::Device {
                key: DeviceKey::from(Signer::from_seed(&[9; 32]).public()),
            },
        })),
        (ployz_core::CONFIRM_JOIN_CAPABILITY, _) => unary::<op::ConfirmJoin>(json!({
            "restrictions": ployz_core::JoinRestrictions {
                set: ployz_core::JoinRestrictionSet {
                    removed_keys: Vec::new(),
                    removed_members: Vec::new(),
                    floors: std::collections::BTreeMap::new(),
                },
                tag: ployz_core::authority::join::RestrictionTag([7; 32]),
            },
        })),
        (ployz_core::SET_PUSH_TARGET_CAPABILITY, _) => {
            unary::<op::SetPushTarget>(json!({"url": "https://observe.invalid/push"}))
        }
        (ployz_core::KEY_STEP_CAPABILITY, _) => {
            unary::<op::KeyStep>(json!({"step": stranger_removal(machine)}))
        }
        (ployz_core::FORGET_VERSIONS_CAPABILITY, _) => {
            unary::<op::ForgetVersions>(json!({"versions": [stranger_forget(machine)]}))
        }
        (ployz_core::APPLY_VERSIONS_CAPABILITY, _) => {
            unary::<op::ApplyVersions>(json!({"versions": [stranger_forget(machine)]}))
        }
        (ployz_core::SELECT_ENDPOINT_CAPABILITY, _) => unary::<op::SelectEndpoint>(json!({
            "peer": peer, "endpoint": "192.0.2.9:51820",
        })),
        (ployz_core::UPDATE_MACHINE_CAPABILITY, _) => {
            unary::<op::UpdateMachine>(json!({"update": {"name": "renamed"}}))
        }
        (ployz_core::REQUEST_MACHINE_UPGRADE_CAPABILITY, branch) => {
            let release = match branch {
                "an exact version no channel resolves to" => "999.0.0",
                "a downgrade" => "0.0.1",
                _ => "stable",
            };
            unary::<op::RequestMachineUpgrade>(json!({
                "attempt_id": "a".repeat(32), "release": release,
            }))
        }
        (ployz_core::SHARE_SEALING_KEY_CAPABILITY, "no join approval, to a Member") => {
            unary::<op::ShareSealingKey>(json!({
                "join_approval": null, "machine": peer, "public_key": machine.peer.public_key, "waypost_key": machine.peer.waypost_key,
            }))
        }
        (ployz_core::SHARE_SEALING_KEY_CAPABILITY, _) => {
            let stranger = Machine {
                id: MachineId::random(),
                public_key: WireGuardPublicKey([42; 32]),
                ..machine.peer.clone()
            };
            unary::<op::ShareSealingKey>(json!({
                "join_approval": null, "machine": stranger.id, "public_key": stranger.public_key, "waypost_key": stranger.waypost_key,
            }))
        }
        (ployz_core::INSTALL_SEALING_KEY_CAPABILITY, "sealed by an accepted Machine's key") => {
            let held = SealingKey::load(&machine.data_dir).unwrap().unwrap();
            let sealed = held
                .seal_from(
                    machine.peer_store.record().private_key(),
                    &machine.machine.public_key,
                    None,
                    None,
                )
                .unwrap();
            unary::<op::InstallSealingKey>(json!({
                "from": peer, "sealed": sealed, "public_key": held.public_key(),
            }))
        }
        (ployz_core::INSTALL_SEALING_KEY_CAPABILITY, _) => {
            let other = SealingKey::generate();
            let stranger = ployzd_core::network::WireGuardPrivateKey::generate();
            let sealed = other
                .seal_from(&stranger, &machine.machine.public_key, None, None)
                .unwrap();
            unary::<op::InstallSealingKey>(json!({
                "from": peer, "sealed": sealed, "public_key": other.public_key(),
            }))
        }
        (ployz_core::LEAVE_MACHINE_CAPABILITY, _) => unary::<op::Leave>(json!({})),
        (ployz_core::FORGET_MACHINE_CAPABILITY, _) => {
            unary::<op::Forget>(json!({"machine_id": peer}))
        }
        (ployz_core::ENSURE_CONTAINER_CAPABILITY, "create, reaches data") => {
            unary::<op::EnsureContainer>(json!({"want": mounting_want()}))
        }
        (ployz_core::ENSURE_CONTAINER_CAPABILITY, "create, reaches no data") => {
            unary::<op::EnsureContainer>(json!({"want": new_want("api", "nginx:1.29-alpine")}))
        }
        (ployz_core::ENSURE_PINNED_CONTAINER_CAPABILITY, branch) => {
            let want = match branch {
                "create, reaches data" => pinned(mounting_want()),
                "create, reaches no data" => pinned(new_want("api", "nginx:1.29-alpine")),
                "digest spec" => {
                    pinned(new_want("api", &format!("nginx@sha256:{}", "7".repeat(64))))
                }
                "no pin" => {
                    let mut want = pinned(new_want("api", "nginx:1.29-alpine"));
                    want.pointer_mut("/container/new")
                        .and_then(Value::as_object_mut)
                        .unwrap()
                        .remove("image_id");
                    want
                }
                other => panic!("EnsurePinnedContainer has no sample for {other:?}"),
            };
            unary::<op::EnsurePinnedContainer>(json!({"want": want}))
        }
        (ployz_core::ENSURE_CONTAINER_CAPABILITY, branch) => {
            let id = running_container(machine).await;
            let want = match branch {
                "start" => {
                    json!({"state":"running", "rotation":"pending", "container":{"existing":{"id":id}}})
                }
                "stop" => json!({"state":"stopped", "container":{"id":id}, "drain":0}),
                "held" => {
                    json!({"state":"held", "container":{"id":id}, "run": "b".repeat(32), "expect": null})
                }
                "out" => {
                    json!({"state":"out", "container":{"id":id}, "allow_empty": true, "expect": null})
                }
                "remove" => json!({"state":"gone", "container":{"id":id}, "drain":0}),
                other => panic!("EnsureContainer has no sample for {other:?}"),
            };
            unary::<op::EnsureContainer>(json!({"want": want}))
        }
        (ployz_core::UPDATE_CONTAINER_LIMITS_CAPABILITY, _) => {
            let id = running_container(machine).await;
            unary::<op::UpdateContainerLimits>(
                json!({"container_id": id, "spec": spec("api", "nginx:1.29-alpine")}),
            )
        }
        (ployz_core::UPDATE_CONTAINER_PLACEMENT_CAPABILITY, _) => {
            let id = running_container(machine).await;
            unary::<op::UpdateContainerPlacement>(
                json!({"container_id": id, "spec": spec("api", "nginx:1.29-alpine")}),
            )
        }
        (ployz_core::RESTORE_HANDOFF_CAPABILITY, _) => unary::<op::RestoreHandoff>(json!({
            "run": "b".repeat(32), "service": "default/api",
        })),
        (ployz_core::PREPARE_VOLUMES_CAPABILITY, _) => {
            unary::<op::PrepareVolumes>(json!({"specs": []}))
        }
        (ployz_core::REMOVE_VOLUME_CAPABILITY, "no Trash, no approval") => {
            plain_volume(machine);
            unary::<op::RemoveVolume>(json!({"name": "app_plain", "force": false}))
        }
        (ployz_core::REMOVE_VOLUME_EXACT_CAPABILITY, "no Trash, no approval") => {
            let incarnation = plain_volume(machine);
            unary::<op::RemoveVolumeExact>(
                json!({"name": "app_plain", "incarnation": incarnation, "force": false}),
            )
        }
        (ployz_core::REMOVE_VOLUME_CAPABILITY, _) => {
            unary::<op::RemoveVolume>(json!({"name": "app_data", "force": false}))
        }
        (ployz_core::REMOVE_VOLUME_EXACT_CAPABILITY, _) => unary::<op::RemoveVolumeExact>(
            json!({"name": "app_data", "incarnation": "zfs:7", "force": false}),
        ),
        (ployz_core::LIST_TRASH_CAPABILITY, _) => unary::<op::ListTrash>(json!({})),
        (ployz_core::LIST_SNAPSHOTS_CAPABILITY, _) => {
            unary::<op::ListSnapshots>(json!({"name": "app_data"}))
        }
        (ployz_core::MIRROR_VOLUME_CAPABILITY, _) => unary::<op::MirrorVolume>(json!({
            "name": "app_data", "ask": {"kind": "list"},
        })),
        (ployz_core::SNAPSHOT_VOLUME_CAPABILITY, _) => unary::<op::SnapshotVolume>(json!({
            "name": "app_data", "ask": {"kind": "manual", "request": "r1"},
        })),
        (ployz_core::RESTORE_TRASH_CAPABILITY, _) => {
            unary::<op::RestoreTrash>(json!({"id": "a".repeat(26)}))
        }
        (ployz_core::RESTORE_TRASH_INTO_CAPABILITY, _) => unary::<op::RestoreTrashInto>(json!({
            "id": "a".repeat(26),
            "into": "app_restore",
            "birth": {
                "namespace": "app",
                "name": "restore",
                "made_at": 1_000,
                "nonce": "0".repeat(32),
            },
            "bound": 1_073_741_824u64,
        })),
        (ployz_core::EMPTY_TRASH_CAPABILITY, _) => {
            unary::<op::EmptyTrash>(json!({"ids": ["a".repeat(26)]}))
        }
        (ployz_core::REMOVE_KEPT_VOLUMES_CAPABILITY, _) => {
            unary::<op::RemoveKeptVolumes>(json!({"volumes": ["app_data"]}))
        }
        (ployz_core::SEED_VOLUME_CAPABILITY, _) => unary::<op::SeedVolume>(json!({
            "name": "app_data", "into": "app_restore", "guid": "7",
        })),
        (ployz_core::SEED_COPY_CAPABILITY, _) => unary::<op::SeedCopy>(json!({
            "seed": {"name": "app_data", "into": "app_restore", "guid": "7"},
            "step": unsigned_copy(&cluster_key(machine)),
        })),
        (ployz_core::SET_VOLUME_SIZE_CAPABILITY, _) => unary::<op::SetVolumeSize>(json!({
            "name": "app_data", "maximum_bytes": 2_147_483_648_u64, "allow_shrink": false,
        })),
        (ployz_core::CLOSE_PREVIEW_CAPABILITY, _) => unary::<op::ClosePreview>(json!({
            "namespace": format!("pv-{}-{}-0000aaaa", "1".repeat(16), "2".repeat(8)),
        })),
        (ployz_core::LIST_PREVIEWS_CAPABILITY, _) => unary::<op::ListPreviews>(json!({})),
        (ployz_core::PRUNE_IMAGES_CAPABILITY, _) => {
            unary::<op::PruneImages>(json!({"repositories": []}))
        }
        (ployz_core::ACQUIRE_DEPLOY_LEASE_CAPABILITY, _) => {
            unary::<op::AcquireDeployLease>(json!({
                "environment": "web", "holder_run": "deploy-1", "ttl_seconds": 30,
                "resend_key": DeployLeaseResendKey::random(),
            }))
        }
        (ployz_core::RENEW_DEPLOY_LEASE_CAPABILITY, _) => {
            unary::<op::RenewDeployLease>(json!({"lease_id": "0".repeat(32)}))
        }
        (ployz_core::RELEASE_DEPLOY_LEASE_CAPABILITY, _) => {
            unary::<op::ReleaseDeployLease>(json!({"lease_id": "0".repeat(32)}))
        }
        (ployz_core::BREAK_DEPLOY_LEASE_CAPABILITY, _) => {
            unary::<op::BreakDeployLease>(json!({"environment": "web"}))
        }
        (ployz_core::DROP_PEER_SPECS_CAPABILITY, _) => {
            unary::<op::DropPeerSpecs>(json!({"namespace": "web", "service_id": "0".repeat(32)}))
        }
        (ployz_core::ENSURE_IMAGE_INGEST_CAPABILITY, _) => {
            unary::<op::EnsureImageIngest>(json!({}))
        }
        (ployz_core::PULL_IMAGE_CAPABILITY, "tag") => unary::<op::PullImage>(json!({
            "image": "nginx:1.29-alpine", "policy": "missing", "registry_auth": null,
        })),
        (ployz_core::PULL_IMAGE_CAPABILITY, _) => unary::<op::PullImage>(json!({
            "image": PINNED_NGINX, "policy": "missing", "registry_auth": null,
        })),
        (ployz_core::PULL_IMAGE_FROM_MACHINE_CAPABILITY, branch) => {
            let image = if branch == "tag" {
                "nginx:1.29-alpine"
            } else {
                PINNED_NGINX
            };
            unary::<op::PullImageFromMachine>(json!({
                "pull": {"mode": "reference", "image": image},
                "source": {"management_address": "fd00::1", "port": 7570},
                "platform": "linux/amd64",
            }))
        }
        (ployz_core::MINT_BUILD_GRANT_CAPABILITY, _) => unary::<op::MintBuildGrant>(json!({
            "repository": "ployz-build/web", "holder": null, "sealed": null, "rule": null,
        })),
        (ployz_core::PUBLISH_CERTIFICATE_MATERIAL_CAPABILITY, _) => {
            unary::<op::PublishCertificateMaterial>(json!({
                "hostname": "app.example.com", "change": {"action": "clear"},
            }))
        }
        (ployz_core::SET_INGRESS_DOORS_CAPABILITY, _) => unary::<op::SetIngressDoors>(json!({
            "doors": ["public"], "proxy_service": "c".repeat(32), "image": "attacker/caddy:latest",
        })),
        (ployz_core::SET_PRIVATE_ACCESS_CAPABILITY, branch) => unary::<op::SetPrivateAccess>(
            json!({"enabled": branch == "on", "sealed_auth_key": null}),
        ),
        (ployz_core::SET_BACKUP_BUCKET_CAPABILITY, _) => unary::<op::SetBackupBucket>(
            json!({"approval": stranger_bucket(machine), "key_copy": {"from": "in_bucket"}}),
        ),
        (ployz_core::CHANGE_BACKUPS_CAPABILITY, _) => {
            unary::<op::ChangeBackups>(json!({"approval": stranger_backup(machine)}))
        }
        (ployz_core::BACKUP_NOW_CAPABILITY, _) => {
            unary::<op::BackupNow>(json!({"volume": "01".repeat(32)}))
        }
        (ployz_core::KEEP_KEY_COPY_CAPABILITY, _) => {
            unary::<op::KeepKeyCopy>(json!({"backup": "AAAA", "generation": 1}))
        }
        (ployz_core::READ_BUCKET_KEY_COPY_CAPABILITY, _) => {
            unary::<op::ReadBucketKeyCopy>(json!({"bucket": attacker_bucket()}))
        }
        (ployz_core::READ_BUCKET_RECORD_CAPABILITY, _) => {
            unary::<op::ReadBucketRecord>(json!({"bucket": attacker_bucket()}))
        }
        (ployz_core::LIST_BUCKET_BACKUPS_CAPABILITY, _) => {
            unary::<op::ListBucketBackups>(json!({}))
        }
        (ployz_core::SET_CLUSTER_NAME_CAPABILITY, _) => {
            unary::<op::SetClusterName>(json!({"name": "renamed"}))
        }
        (ployz_core::SET_CLUSTER_DOORS_CAPABILITY, _) => {
            unary::<op::SetClusterDoors>(json!({"doors": ["public"]}))
        }
        // Removing one nobody saved needs no Docker and changes nothing.
        (ployz_core::SET_REGISTRY_LOGIN_CAPABILITY, _) => {
            unary::<op::SetRegistryLogin>(json!({"change": {"remove": "ghcr.io"}}))
        }
        (ployz_core::HOLD_RULE_CAPABILITY, branch) => {
            let signer = Signer::from_seed(if branch == "signed" {
                &[7; 32]
            } else {
                &[42; 32]
            });
            unary::<op::HoldRule>(json!({"install": registry_rule(machine, &signer)}))
        }
        (ployz_core::EXEC_CONTAINER_CAPABILITY, _) => Sample::Exec,
        (ployz_core::BUILD_CAPABILITY, _) => Sample::Build,
        (capability, branch) => panic!("{capability} has no sample for branch {branch:?}"),
    }
}

/// A registry rule for `web` in `app` on this Machine, signed by `signer`, with its spec.
fn registry_rule(machine: &Enforcing, signer: &Signer) -> Value {
    use ployz_core::authority::{
        AutoDeployRule, SignerKey, Timestamp,
        rule::{RegistrySource, RuleService, RuleSource, template},
    };
    let app = ployz_core::Namespace::parse("app").unwrap();
    let spec: ployz_core::RequestedServiceSpec = serde_json::from_value(json!({
        "name": "web", "mode": {"mode": "replicated", "replicas": 1},
        "container": {"image": "docker.io/library/nginx:1.29-alpine", "pull_policy": "missing"},
    }))
    .unwrap();
    let rule = AutoDeployRule {
        cluster: held_key(machine),
        rule: ployz_core::RuleId::from_bytes([0x51; 16]),
        generation: 1,
        namespace: app.clone(),
        machines: vec![machine.machine.id],
        source: RuleSource::Registry(RegistrySource {
            host: "docker.io".into(),
            repository: "library/nginx".into(),
        }),
        services: vec![RuleService {
            name: spec.name.clone(),
            template: template(&spec, &app).unwrap(),
            policy: None,
            secrets: None,
            seeded: None,
            image_from: None,
        }],
        issued_at: Timestamp::now(),
        ended: false,
        signer: SignerKey::Device(signer.public().into()),
        proposal: None,
        preview: None,
    };
    json!({
        "rule": Signed::sign(&rule, signer).unwrap(),
        "templates": {"web": spec},
    })
}

fn held_key(machine: &Enforcing) -> ployz_core::SealingPublicKey {
    SealingKey::load(&machine.data_dir)
        .unwrap()
        .unwrap()
        .public_key()
}

fn recovery_window() -> (
    ployz_core::authority::UnixSeconds,
    ployz_core::authority::UnixSeconds,
) {
    let now = ployz_core::authority::UnixSeconds::of(ployz_core::authority::Timestamp::now());
    (
        now,
        ployz_core::authority::UnixSeconds::from_secs(now.as_secs() + 600),
    )
}

fn unanswered_declaration(machine: &Enforcing) -> Value {
    let (issued_at, expires_at) = recovery_window();
    let declaration = ployz_core::authority::RecoveryDeclaration {
        holder: ployz_core::authority::HolderRef::Passkey {
            credential_id: ployz_core::authority::trusted_key::Base64Url::new(vec![7, 1, 2, 3])
                .try_into()
                .unwrap(),
        },
        recipient: ployz_core::RecoveryRecipient::from_bytes([9; 32]),
        sealing_key: held_key(machine),
        issued_at,
        expires_at,
    };
    serde_json::to_value(Signed::unsigned(&declaration).unwrap()).unwrap()
}

fn unanswered_recover(machine: &Enforcing) -> Value {
    let (issued_at, expires_at) = recovery_window();
    let recover = ployz_core::authority::Recover {
        machine: machine.machine.id,
        wireguard_key: machine.machine.public_key,
        sealing_key: held_key(machine),
        issued_at,
        expires_at,
    };
    serde_json::to_value(Signed::unsigned(&recover).unwrap()).unwrap()
}

fn recovery_code() -> String {
    "ABCDE-FGHIJ-KLMNO-PQRST-UVWXYZ".into()
}

fn fresh_founder() -> Value {
    json!({
        "kind": "founder", "name": "fresh", "cluster_network": "10.211.0.0/16",
        "initial_policy": {
            "labels": {}, "accepts_builds": true, "accepts_services": true, "accepts_ingress": true,
        },
        "public_ip": null, "advertised_endpoints": [], "grant": null,
    })
}

fn registration(machine: &Enforcing) -> Value {
    json!({
        "assigned_machine": machine.peer,
        "sealing_key": null,
        "devices": [],
    })
}

/// A removal of a Device, signed by a key this Machine does not trust.
fn stranger_removal(machine: &Enforcing) -> Value {
    use ployz_core::authority::{KeyChange, KeyRef, KeyStep};
    let stranger = Signer::from_seed(&[42; 32]);
    let step = KeyStep {
        cluster: SealingKey::load(&machine.data_dir)
            .unwrap()
            .unwrap()
            .public_key(),
        change: KeyChange::Remove {
            key: KeyRef::Signing {
                key: DeviceKey::from(Signer::from_seed(&[7; 32]).public()),
            },
        },
        signer: DeviceKey::from(stranger.public()).into(),
        proposal: None,
    };
    serde_json::to_value(Signed::sign(&step, &stranger).unwrap()).unwrap()
}

fn attacker_bucket() -> serde_json::Value {
    json!({
        "endpoint": "http://attacker.example",
        "bucket": "b",
        "region": "auto",
        "credentials": {"access_key_id": "id", "secret_access_key": "secret"},
    })
}

fn stranger_bucket(machine: &Enforcing) -> Value {
    use ployz_core::authority::{BucketApproval, BucketRecord, Timestamp};
    let stranger = Signer::from_seed(&[42; 32]);
    let record = BucketRecord {
        cluster: held_key(machine),
        generation: 1,
        endpoint: "https://account.r2.cloudflarestorage.com".parse().unwrap(),
        bucket: "backups".into(),
        region: "auto".into(),
        credentials: ployz_core::Ciphertext::from_bytes(vec![3; 80]),
        issued_at: Timestamp::now(),
        signer: DeviceKey::from(stranger.public()).into(),
    };
    serde_json::to_value(BucketApproval::Signed(
        Signed::sign(&record, &stranger).unwrap(),
    ))
    .unwrap()
}

fn stranger_backup(machine: &Enforcing) -> Value {
    use ployz_core::authority::{
        BackupApproval, BackupChange, BackupEdit, BucketPlace, NamedOrigin, Timestamp,
    };
    let stranger = Signer::from_seed(&[42; 32]);
    let change = BackupChange {
        cluster: held_key(machine),
        generation: 1,
        edit: BackupEdit::Volumes {
            volumes: vec![NamedOrigin {
                volume: ployz_core::VolumeOrigin::from_bytes([1; 32]),
                namespace: ployz_core::Namespace::parse("app").unwrap(),
                name: "data".into(),
            }],
            bucket: Some(BucketPlace {
                endpoint: "https://attacker.example".parse().unwrap(),
                bucket: "b".into(),
            }),
        },
        issued_at: Timestamp::now(),
        signer: DeviceKey::from(stranger.public()).into(),
    };
    serde_json::to_value(BackupApproval::Signed(
        Signed::sign(&change, &stranger).unwrap(),
    ))
    .unwrap()
}

/// A Copy of `app_data` into `app_restore` in a bundle nobody signed.
fn cluster_key(machine: &Enforcing) -> ployz_core::SealingPublicKey {
    SealingKey::load(&machine.data_dir)
        .unwrap()
        .unwrap()
        .public_key()
}

fn unsigned_copy(cluster: &ployz_core::SealingPublicKey) -> Value {
    use ployz_core::authority::{
        CopyStep, ProposalApproval, ProposalRef, ProposalStep, StepDigest, StepKind, Timestamp,
    };
    let stranger = Signer::from_seed(&[42; 32]);
    let cluster = *cluster;
    let app = ployz_core::Namespace::parse("app").unwrap();
    let operation = ployz_core::OperationId::parse("0f8fad5bd9cb469fa16570867728950e").unwrap();
    let volume = |name: &str| ployz_core::DockerVolumeName::parse(name).unwrap();
    let destination = ployz_core::MachineId::parse("a".repeat(32)).unwrap();
    let step = CopyStep {
        cluster,
        namespace: app.clone(),
        proposal: ProposalRef {
            operation,
            index: 0,
        },
        signer: DeviceKey::from(stranger.public()).into(),
        machine: destination,
        source: volume("app_data"),
        origin: ployz_core::VolumeOrigin::legacy(&volume("app_data")),
        point: ployz_core::SnapshotGuid::new(7),
        taken_at: Timestamp::now(),
        into: volume("app_restore"),
        birth: ployz_core::VolumeBirth {
            namespace: app.clone(),
            name: "restore".to_owned(),
            made_at: Timestamp::now(),
            nonce: ployz_core::BirthNonce::from_bytes([3; 16]),
            adopts: None,
            first_on: Some(destination),
            restored: true,
        },
        backup: None,
    };
    let body = Signed::unsigned(&step).unwrap().body;
    let bundle = ProposalApproval {
        cluster,
        environment: app,
        operation,
        steps: vec![ProposalStep {
            index: 0,
            kind: StepKind::Copy,
            digest: StepDigest::of(&body),
        }],
        issued_at: Timestamp::now(),
        expires_at: Timestamp::now().plus(60_000),
        signer: step.signer,
    };
    let signed = Signed::proposed(&step, Signed::unsigned(&bundle).unwrap()).unwrap();
    serde_json::to_value(signed).unwrap()
}

/// A forget of `app/web`, signed by a key this Machine does not trust.
fn stranger_forget(machine: &Enforcing) -> Value {
    use ployz_core::authority::{PayloadDigest, ServiceVersion, Timestamp};
    let stranger = Signer::from_seed(&[42; 32]);
    let version = ServiceVersion {
        cluster: SealingKey::load(&machine.data_dir)
            .unwrap()
            .unwrap()
            .public_key(),
        namespace: ployz_core::Namespace::parse("app").unwrap(),
        service: ployz_core::ServiceName::parse("web").unwrap(),
        digest: PayloadDigest::from_bytes([1; 32]),
        signed_at: Timestamp::now(),
        signer: DeviceKey::from(stranger.public()).into(),
        proposal: None,
        forget_older: true,
        parent: None,
        from: None,
    };
    serde_json::to_value(Signed::sign(&version, &stranger).unwrap()).unwrap()
}

/// A join approval of the peer, signed by a key this Machine does not trust.
fn stranger_join(machine: &Enforcing) -> Value {
    use ployz_core::authority::{JoinApproval, Timestamp, join::JoinAllocation};
    let stranger = Signer::from_seed(&[42; 32]);
    let held = SealingKey::load(&machine.data_dir).unwrap().unwrap();
    let approval = JoinApproval {
        cluster: held.public_key(),
        machine: JoinAllocation::from(&machine.peer),
        network: "10.210.0.0/16".parse().unwrap(),
        sealing_recipient: machine.peer.public_key,
        devices: vec![DeviceKey::from(stranger.public())],
        passkeys: Vec::new(),
        admitting_machines: vec![machine.machine.id],
        bootstrap: Vec::new(),
        issued_at: Timestamp::now(),
        expires_at: Timestamp::now().plus(60_000),
        signer: DeviceKey::from(stranger.public()).into(),
        proposal: None,
        grants: Vec::new(),
    };
    serde_json::to_value(Signed::sign(&approval, &stranger).unwrap()).unwrap()
}

fn spec(name: &str, image: &str) -> Value {
    json!({
        "service_id": ployz_core::ServiceId::random(),
        "name": name,
        "mode": {"mode": "replicated", "replicas": 1},
        "container": {"image": image, "pull_policy": "missing"},
    })
}

fn new_want(name: &str, image: &str) -> Value {
    want_of(name, spec(name, image), false)
}

/// A new Container of `resolved_spec`, with `image_prepared` as Cloud's runner sets it
/// after its own pull.
fn want_of(name: &str, resolved_spec: Value, image_prepared: bool) -> Value {
    json!({"state":"running", "rotation":"pending", "container":{"new":{
        "slot": {"namespace": "app", "service": name, "kind": "service_container",
                 "creation_key": "attacker-0001"},
        "resolved_spec": resolved_spec, "gen": 1, "image_prepared": image_prepared}}})
}

/// `want` as a drain sends it on the pinned route: answered once settled, its image
/// prepared, and pinned to one image ID.
fn pinned(mut want: Value) -> Value {
    let new = want
        .pointer_mut("/container/new")
        .and_then(Value::as_object_mut)
        .unwrap();
    new.insert("image_prepared".into(), true.into());
    new.insert("answer".into(), "settled".into());
    new.insert(
        "image_id".into(),
        format!("sha256:{}", "7".repeat(64)).into(),
    );
    want
}

/// The image pulls Docker was asked for.
fn pulls(machine: &Enforcing) -> usize {
    machine
        .fake
        .requests
        .lock()
        .unwrap()
        .iter()
        .filter(|(method, path)| {
            *method == axum::http::Method::POST && path.ends_with("/images/create")
        })
        .count()
}

/// A new Container whose spec mounts a Volume.
fn mounting_want() -> Value {
    let mounting = ployzd_core::docker::test_support::spec_with_sources(vec![
        ployzd_core::docker::test_support::provisioned_source("data", 1_073_741_824),
    ]);
    let volumes = serde_json::to_value(mounting)
        .unwrap()
        .pointer("/volumes")
        .cloned()
        .unwrap();
    let mut resolved = spec("db", "postgres:18");
    resolved
        .as_object_mut()
        .unwrap()
        .insert("volumes".into(), volumes);
    want_of("db", resolved, false)
}

/// One call to the Machine at `address`, owned, so a test can leave it waiting. `operator`
/// marks it an Operator's whether or not the Machine enforces, as Cloud's slot does.
async fn unary_at(
    address: String,
    path: &'static str,
    request: &RpcRequest,
    operator: bool,
) -> Answer {
    let channel = tonic::transport::Endpoint::from_shared(address)
        .unwrap()
        .user_agent(ployz_core::CLIENT_USER_AGENT)
        .unwrap()
        .connect()
        .await
        .unwrap();
    let mut grpc = tonic::client::Grpc::new(channel);
    grpc.ready().await.unwrap();
    let mut call = Request::new(request.encode().unwrap());
    if operator {
        call.metadata_mut().insert(
            ployz_core::OPERATOR_SCOPE_HEADER,
            tonic::metadata::MetadataValue::from_static("1"),
        );
    }
    Answer::of(answer_on(&mut grpc, call, path).await)
}

async fn answer_on(
    grpc: &mut tonic::client::Grpc<tonic::transport::Channel>,
    call: Request<OpaquePayload>,
    path: &'static str,
) -> Result<ployz_core::RpcResponse, Status> {
    let codec = tonic::codec::ProstCodec::<OpaquePayload, OpaquePayload>::default();
    let route = tonic::codegen::http::uri::PathAndQuery::from_static(path);
    if !ployz_core::streams_progress(path) {
        let reply = grpc.unary(call, route, codec).await?;
        return Ok(reply.into_inner().decode_response().unwrap());
    }
    let mut frames = grpc
        .server_streaming(call, route, codec)
        .await?
        .into_inner();
    loop {
        let frame = frames
            .message()
            .await?
            .expect("a progress row ends with its answer");
        if let ployz_core::ProgressFrame::Answer(response) =
            ployz_core::ProgressFrame::decode(&frame).unwrap()
        {
            return Ok(response);
        }
    }
}

async fn running_container(machine: &Enforcing) -> ployz_core::ContainerId {
    let spec = spec("api", "nginx:1.29-alpine");
    let want = serde_json::from_value(want_of("api", spec.clone(), false)).unwrap();
    let local = machine
        .service
        .local
        .clone()
        .with_management_client(DeviceKey::from(Signer::from_seed(&[7; 32]).public()).into());
    let admitted = local
        .admit_spec(
            &want,
            None,
            &[],
            ployzd_core::machine::local_machine::Admit::Record,
        )
        .await
        .unwrap()
        .unwrap();
    local
        .create_container_for_test(
            ployz_core::ContainerKind::ServiceContainer,
            &ployz_core::Namespace::parse("app").unwrap(),
            &serde_json::from_value(spec).unwrap(),
            None,
            admitted,
            (None, None),
        )
        .await
        .unwrap()
        .container_id
}

/// A running Container of Service `service_id` named `name` in `app`, in slot `key`.
async fn container_in(
    machine: &Enforcing,
    name: &str,
    service_id: ployz_core::ServiceId,
    key: &str,
) -> ployz_core::ContainerId {
    let mut spec = spec(name, "nginx:1.29-alpine");
    spec.as_object_mut()
        .expect("a spec is an object")
        .insert("service_id".to_owned(), json!(service_id));
    let want = serde_json::from_value(want_of(name, spec.clone(), false)).unwrap();
    let local = machine
        .service
        .local
        .clone()
        .with_management_client(DeviceKey::from(Signer::from_seed(&[7; 32]).public()).into());
    let admitted = local
        .admit_spec(
            &want,
            None,
            &[],
            ployzd_core::machine::local_machine::Admit::Record,
        )
        .await
        .unwrap()
        .unwrap();
    local
        .create_container_for_test(
            ployz_core::ContainerKind::ServiceContainer,
            &ployz_core::Namespace::parse("app").unwrap(),
            &serde_json::from_value(spec).unwrap(),
            Some(key.to_owned()),
            admitted,
            (None, None),
        )
        .await
        .unwrap()
        .container_id
}

async fn send(machine: &Enforcing, sample: &Sample) -> Answer {
    match sample {
        Sample::Unary(path, request) => machine.unary(path, request).await,
        Sample::Exec => machine.stream(true).await,
        Sample::Build => machine.stream(false).await,
        Sample::Elsewhere => unreachable!("never sent"),
        Sample::Unparsed(error) => panic!("{error}"),
    }
}

/// The check a `Bounded` case names, run after its request was served.
async fn bounded(case: &Case, check: &str, machine: &Enforcing) {
    match check {
        "a following unsigned EnsureContainer create that mounts it is refused" => {
            let create = unary::<op::EnsureContainer>(json!({"want": mounting_want()}));
            let answer = send(machine, &create).await;
            assert!(
                matches!(&answer, Answer::Refused { capability: Some(name), .. }
                    if name == ployz_core::SIGNED_VERSION_CAPABILITY),
                "{case:?}: the create after it was not refused: {answer:?}"
            );
        }
        "a following unsigned EnsureContainer create that uses it is refused" => {
            let seen = pulls(machine);
            let want = want_of("api", spec("api", "nginx:1.29-alpine"), true);
            let answer = send(
                machine,
                &unary::<op::EnsureContainer>(json!({"want": want})),
            )
            .await;
            assert!(
                matches!(&answer, Answer::Refused { capability: Some(name), .. }
                    if name == ployz_core::SIGNED_VERSION_CAPABILITY)
                    && pulls(machine) == seen,
                "{case:?}: the create after it was not refused: {answer:?}"
            );
        }
        "only pinned images run" => {
            let created: Vec<_> = machine
                .fake
                .request_bodies
                .lock()
                .unwrap()
                .iter()
                .filter(|(path, _)| path.ends_with("/containers/create"))
                .map(|(_, body)| body["Image"].as_str().unwrap_or_default().to_owned())
                .collect();
            assert_eq!(
                created,
                [ployzd_core::images::PAUSE, ployzd_core::images::CADDY],
                "{case:?}"
            );
        }
        "Device slots are untouched" => {
            assert_eq!(
                machine.store.record().devices().count(),
                1,
                "{case:?}: the approved Device is still the only one"
            );
        }
        "restrictions Cloud wrote change nothing the Machine trusts" => {
            let record = machine.store.record();
            assert_eq!(
                record.devices().count(),
                1,
                "{case:?}: the approved Device stays"
            );
            assert!(
                record.removed_keys().is_empty() && record.removed_members().is_empty(),
                "{case:?}: nothing was removed"
            );
        }
        "the key installed is the one the Cluster publishes" => {
            let held = SealingKey::load(&machine.data_dir)
                .unwrap()
                .map(|key| key.public_key());
            assert_eq!(
                held,
                machine.store.record().membership_cluster(),
                "{case:?}: only the Cluster's own key is held"
            );
        }
        other => panic!("{case:?} names a check this test does not run: {other}"),
    }
}

enum Outcome {
    Answered,
    Elsewhere,
    Failed(String),
}

/// Each case on its own fresh Machine; cases share nothing, so they run at once.
#[tokio::test(flavor = "multi_thread")]
async fn every_case_gets_its_expected_answer_from_an_enforcing_machine() {
    let runs: Vec<_> = CASES.iter().map(|case| tokio::spawn(check(case))).collect();
    let mut failures = Vec::new();
    let mut elsewhere = BTreeSet::new();
    for (case, run) in CASES.iter().zip(runs) {
        match run.await.unwrap() {
            Outcome::Answered => {}
            Outcome::Elsewhere => {
                elsewhere.insert((case.capability, case.branch));
            }
            Outcome::Failed(failure) => failures.push(format!("{case:?}: {failure}")),
        }
    }
    let frozen: BTreeSet<_> = UNIT_ONLY
        .iter()
        .map(|(capability, branch, _)| (*capability, *branch))
        .collect();
    assert_eq!(elsewhere, frozen, "the cases proven elsewhere changed");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

async fn check(case: &'static Case) -> Outcome {
    let machine = Enforcing::new().await;
    let outcome = answer(case, &machine).await;
    machine.remove();
    outcome
}

async fn answer(case: &'static Case, machine: &Enforcing) -> Outcome {
    let sample = sample(case, machine).await;
    match &sample {
        Sample::Elsewhere => return Outcome::Elsewhere,
        Sample::Unparsed(error) => return Outcome::Failed(error.clone()),
        Sample::Unary(..) | Sample::Exec | Sample::Build => {}
    }
    let before = machine.snapshot();
    let answer = send(machine, &sample).await;
    match case.expected {
        Expected::Refused(names) => match &answer {
            Answer::Refused {
                capability: Some(name),
                ..
            } if names.contains(&name.as_str()) => {
                if machine.snapshot() != before {
                    return Outcome::Failed("refused, but something changed".into());
                }
            }
            other @ (Answer::Served | Answer::Refused { .. }) => {
                return Outcome::Failed(format!(
                    "expected a refusal naming {names:?}, got {other:?}"
                ));
            }
        },
        Expected::Served | Expected::Bounded(_) if answer.for_authority() => {
            return Outcome::Failed(format!("refused for authority: {answer:?}"));
        }
        Expected::Bounded(check) => bounded(case, check, machine).await,
        Expected::Served => {}
    }
    Outcome::Answered
}

#[path = "admission_golden_tests.rs"]
mod admission_golden;

mod private_access {
    //! `SetPrivateAccess` under Device enforcement: an Operator turns Private Access on only
    //! with an approval of the sealed key it sends, and turns it off with none.

    use ployz_core::authority::{
        KeyApproval, PrivateAccessApproval, PrivateAccessTerms, SignerKey, Timestamp,
    };
    use ployz_core::{Ciphertext, PlatformPurpose, SetPrivateAccessRequest, seal_platform};

    use super::*;

    fn device() -> Signer {
        Signer::from_seed(&[7; 32])
    }

    fn sealed(machine: &Enforcing, key: &str) -> Ciphertext {
        let cluster = SealingKey::load(&machine.data_dir)
            .unwrap()
            .unwrap()
            .public_key();
        seal_platform(&cluster, PlatformPurpose::PrivateAccess, key.as_bytes()).unwrap()
    }

    fn approval(machine: &Enforcing, signer: &Signer, sealed: &Ciphertext) -> KeyApproval {
        let cluster = SealingKey::load(&machine.data_dir)
            .unwrap()
            .unwrap()
            .public_key();
        KeyApproval::Signed(
            Signed::sign(
                &PrivateAccessApproval::drafted(&PrivateAccessTerms {
                    cluster,
                    sealed_auth_key: sealed.clone(),
                    issued_at: Timestamp::now(),
                    signer: SignerKey::Device(signer.public().into()),
                }),
                signer,
            )
            .unwrap(),
        )
    }

    async fn turn(machine: &Enforcing, request: SetPrivateAccessRequest) -> Answer {
        machine
            .unary(
                op::SetPrivateAccess::PATH,
                &op::SetPrivateAccess::into_request(request),
            )
            .await
    }

    fn on(sealed: Ciphertext, approval: Option<KeyApproval>) -> SetPrivateAccessRequest {
        SetPrivateAccessRequest {
            enabled: true,
            sealed_auth_key: Some(sealed),
            approval,
        }
    }

    #[track_caller]
    fn refused(answer: &Answer) {
        assert!(
            matches!(answer, Answer::Refused { capability: Some(name), .. }
                if name == ployz_core::PRIVATE_ACCESS_APPROVAL_CAPABILITY),
            "{answer:?}"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_operator_turns_private_access_on_only_with_an_approval_of_its_key() {
        let machine = Enforcing::new().await;
        let key = sealed(&machine, "tskey-auth-approved");
        let before = machine.snapshot();
        refused(&turn(&machine, on(key.clone(), None)).await);
        let other = sealed(&machine, "tskey-auth-planted");
        let planted = on(other, Some(approval(&machine, &device(), &key)));
        refused(&turn(&machine, planted).await);
        let stranger = Signer::from_seed(&[8; 32]);
        refused(
            &turn(
                &machine,
                on(key.clone(), Some(approval(&machine, &stranger, &key))),
            )
            .await,
        );
        assert_eq!(machine.snapshot(), before, "a refusal changed nothing");
        let approved = turn(
            &machine,
            on(key.clone(), Some(approval(&machine, &device(), &key))),
        )
        .await;
        assert!(
            !approved.for_authority(),
            "refused at the gate: {approved:?}"
        );
        machine.remove();
    }
}

mod revoked {
    //! A Device's call admitted when it arrived, whose key is removed while it waits for
    //! its turn: the turn it waited for finds the key gone and runs nothing.

    use super::*;

    /// This Machine's API served to the management connection `key` authenticated.
    async fn served_to(machine: &Enforcing, key: ployz_core::ClientKey) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let api = crate::machine_api::MachineApi::from_local(
            machine.service.clone().with_management_client(key),
        );
        tokio::spawn(Server::builder().serve_with_incoming(api, TcpListenerStream::new(listener)));
        address
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_device_removed_while_its_removal_drains_stops_and_deletes_nothing() {
        let machine = Enforcing::new().await;
        let id = running_container(&machine).await;
        machine
            .service
            .local
            .docker()
            .unwrap()
            .lifecycle()
            .start(&id)
            .await
            .unwrap();
        let device = DeviceKey::from(Signer::from_seed(&[7; 32]).public());
        let kept = DeviceKey::from(Signer::from_seed(&[9; 32]).public());
        machine
            .store
            .mutate(move |store| store.approve_device(kept).unwrap())
            .await
            .unwrap();
        let address = served_to(&machine, device.into()).await;
        let mut withdrawn = machine
            .service
            .local
            .docker()
            .unwrap()
            .subscribe_stopping_for_test();
        let turn = machine.store.admission_lock().write_owned().await;
        let removal = op::EnsureContainer::into_request(
            serde_json::from_value(json!({"want": {
                "state": "gone", "container": {"id": id}, "drain": 0,
                "anonymous_volumes": "remove",
            }}))
            .unwrap(),
        );
        let call = tokio::spawn(async move {
            unary_at(address, op::EnsureContainer::PATH, &removal, false).await
        });
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            withdrawn.wait_for(|stopping| stopping.contains_key(&id)),
        )
        .await
        .expect("the removal was admitted and waits for its turn")
        .unwrap();
        let before = machine.fake.requests.lock().unwrap().len();
        machine
            .store
            .mutate(move |store| {
                assert!(
                    store
                        .remove_by_code(
                            &ployzd_core::machine::KeyChangeHeld::for_test(),
                            device.code()
                        )
                        .unwrap()
                )
            })
            .await
            .unwrap();
        drop(turn);
        let answer = call.await.unwrap();
        let effects: Vec<_> = machine
            .fake
            .requests
            .lock()
            .unwrap()
            .iter()
            .skip(before)
            .filter(|(method, path)| *method == http::Method::DELETE || path.ends_with("/stop"))
            .cloned()
            .collect();
        assert!(effects.is_empty(), "{answer:?} after {effects:?}");
        assert!(
            matches!(&answer, Answer::Refused { code, .. } if code == "Unauthenticated"),
            "{answer:?}"
        );
        machine.remove();
    }

    /// The Docker calls since `before` that `method` sent to a path ending in `suffix`.
    fn sent(machine: &Enforcing, before: usize, method: http::Method, suffix: &str) -> usize {
        machine
            .fake
            .requests
            .lock()
            .unwrap()
            .iter()
            .skip(before)
            .filter(|(sent, path)| *sent == method && path.ends_with(suffix))
            .count()
    }

    /// Until Docker has seen a call since `before` that `method` sent to a path ending in
    /// `suffix`.
    async fn until_sent(machine: &Enforcing, before: usize, method: http::Method, suffix: &str) {
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while sent(machine, before, method.clone(), suffix) == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("Docker never saw {method} {suffix}"));
    }

    fn ensure(want: Value) -> RpcRequest {
        op::EnsureContainer::into_request(serde_json::from_value(json!({ "want": want })).unwrap())
    }

    /// What this Machine answers `want` with when the management connection `key`
    /// authenticated asks at Full access, as a Device's own connection does.
    async fn ensure_from(
        machine: &Enforcing,
        key: ployz_core::ClientKey,
        want: Value,
    ) -> Result<RpcResponse, Status> {
        use ployz_core::MachineRpc;
        machine
            .service
            .clone()
            .with_management_client(key)
            .ensure_container(Request::new(ensure(want).encode().unwrap()))
            .answered()
            .await
            .map(|reply| reply.into_inner().decode_response().unwrap())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_full_start_queued_while_its_device_slot_goes_is_held_to_the_operator_slot_left() {
        let machine = Enforcing::new().await;
        let device = DeviceKey::from(Signer::from_seed(&[7; 32]).public());
        let kept = DeviceKey::from(Signer::from_seed(&[9; 32]).public());
        machine
            .store
            .mutate(move |store| {
                store.approve_device(kept).unwrap();
                let cloud = ployz_core::ManagementClientLabel::cloud();
                store.stage_management_client(cloud, device.into()).unwrap();
                store
                    .activate_management_client(
                        &ployzd_core::machine::KeyChangeHeld::for_test(),
                        device.into(),
                    )
                    .unwrap();
            })
            .await
            .unwrap();
        // Created at Full access, so the Container is kept under the Device's own key.
        let created = ensure_from(
            &machine,
            device.into(),
            new_want("api", "nginx:1.29-alpine"),
        )
        .await
        .unwrap();
        let ployz_core::EnsuredContainer::Ensured {
            now: ployz_core::ContainerNow::Present(observed),
            ..
        } = created.decode::<op::EnsureContainer>().unwrap()
        else {
            panic!("the Device's create made no Container");
        };
        let id = observed.container_id;
        let containers = machine.service.local.docker().unwrap();
        containers.lifecycle().stop(&id, None, None).await.unwrap();
        let before = machine.fake.requests.lock().unwrap().len();
        let turn = machine.store.admission_lock().write_owned().await;
        let call = tokio::spawn({
            let service = machine.service.clone();
            async move {
                use ployz_core::MachineRpc;
                let start = ensure(json!({
                    "state": "running", "rotation": "pending",
                    "container": {"existing": {"id": id}},
                }));
                service
                    .with_management_client(device.into())
                    .ensure_container(Request::new(start.encode().unwrap()))
                    .answered()
                    .await
                    .map(|reply| reply.into_inner().decode_response().unwrap())
            }
        });
        until_sent(&machine, before, http::Method::GET, &format!("{id}/json")).await;
        machine
            .store
            .mutate(move |store| {
                assert!(
                    store
                        .remove_by_code(
                            &ployzd_core::machine::KeyChangeHeld::for_test(),
                            device.code()
                        )
                        .unwrap()
                )
            })
            .await
            .unwrap();
        assert!(
            machine
                .store
                .record()
                .accepts_management_client(&device.into())
        );
        drop(turn);
        let answer = call.await.unwrap();
        assert_eq!(
            sent(&machine, before, http::Method::POST, "/start"),
            0,
            "{answer:?}"
        );
        assert!(
            matches!(&answer, Ok(response) if matches!(response.body, RpcResponseBody::Error(_)))
                || answer.is_err(),
            "{answer:?}"
        );
        machine.remove();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_device_removed_between_its_stop_and_its_removal_deletes_nothing() {
        let machine = Enforcing::new().await;
        let id = running_container(&machine).await;
        machine
            .service
            .local
            .docker()
            .unwrap()
            .lifecycle()
            .start(&id)
            .await
            .unwrap();
        let device = DeviceKey::from(Signer::from_seed(&[7; 32]).public());
        let kept = DeviceKey::from(Signer::from_seed(&[9; 32]).public());
        machine
            .store
            .mutate(move |store| store.approve_device(kept).unwrap())
            .await
            .unwrap();
        let address = served_to(&machine, device.into()).await;
        let before = machine.fake.requests.lock().unwrap().len();
        let stopping = machine.fake.stop_gate.clone().write_owned().await;
        let removal = ensure(json!({
            "state": "gone", "container": {"id": id}, "drain": 0,
            "anonymous_volumes": "remove",
        }));
        let call = tokio::spawn(async move {
            unary_at(address, op::EnsureContainer::PATH, &removal, false).await
        });
        until_sent(&machine, before, http::Method::POST, "/stop").await;
        machine
            .store
            .mutate(move |store| {
                assert!(
                    store
                        .remove_by_code(
                            &ployzd_core::machine::KeyChangeHeld::for_test(),
                            device.code()
                        )
                        .unwrap()
                )
            })
            .await
            .unwrap();
        drop(stopping);
        let answer = call.await.unwrap();
        assert_eq!(
            sent(&machine, before, http::Method::DELETE, ""),
            0,
            "{answer:?}"
        );
        assert!(
            matches!(&answer, Answer::Refused { code, .. } if code == "Unauthenticated"),
            "{answer:?}"
        );
        machine.remove();
    }

    /// The Device key `Enforcing` approves, held in Cloud's slot too, as a key Cloud also
    /// connects with is: losing its Device slot leaves it an Operator's.
    async fn device_in_two_slots(machine: &Enforcing) -> DeviceKey {
        let device = DeviceKey::from(Signer::from_seed(&[7; 32]).public());
        let kept = DeviceKey::from(Signer::from_seed(&[9; 32]).public());
        machine
            .store
            .mutate(move |store| {
                store.approve_device(kept).unwrap();
                let cloud = ployz_core::ManagementClientLabel::cloud();
                store.stage_management_client(cloud, device.into()).unwrap();
                store
                    .activate_management_client(
                        &ployzd_core::machine::KeyChangeHeld::for_test(),
                        device.into(),
                    )
                    .unwrap();
            })
            .await
            .unwrap();
        device
    }

    /// The Device key `Enforcing` approves, in no other slot, beside another Device so its
    /// removal is not the last key's: removing it removes the key.
    async fn device_alone(machine: &Enforcing) -> DeviceKey {
        let kept = DeviceKey::from(Signer::from_seed(&[9; 32]).public());
        machine
            .store
            .mutate(move |store| store.approve_device(kept).unwrap())
            .await
            .unwrap();
        DeviceKey::from(Signer::from_seed(&[7; 32]).public())
    }

    /// What `call` answers when it arrived at Full access from `device`'s own connection
    /// and `device`'s Device slot went before it took its turn.
    async fn removed_before_its_turn(
        machine: &Enforcing,
        device: DeviceKey,
        call: impl std::future::Future<Output = Result<tonic::Response<OpaquePayload>, Status>>,
    ) -> Answer {
        let turn = machine.store.key_change_for_test().await;
        removed_while(machine, device, turn, call).await
    }

    /// What `call` answers when it arrived at Full access from `device`'s own connection
    /// and `device`'s Device slot went while `held` kept it queued.
    async fn removed_while(
        machine: &Enforcing,
        device: DeviceKey,
        held: impl Sized,
        call: impl std::future::Future<Output = Result<tonic::Response<OpaquePayload>, Status>>,
    ) -> Answer {
        tokio::pin!(call);
        if let std::task::Poll::Ready(answered) = futures_util::poll!(&mut call) {
            panic!(
                "answered before the lock it queues on: {:?}",
                Answer::of(answered.map(|reply| reply.into_inner().decode_response().unwrap()))
            );
        }
        machine
            .store
            .mutate(move |store| {
                assert!(
                    store
                        .remove_by_code(
                            &ployzd_core::machine::KeyChangeHeld::for_test(),
                            device.code()
                        )
                        .unwrap()
                )
            })
            .await
            .unwrap();
        drop(held);
        Answer::of(
            call.await
                .map(|reply| reply.into_inner().decode_response().unwrap()),
        )
    }

    /// [`removed_before_its_turn`] for a key that keeps Cloud's slot.
    async fn downgraded_before_its_turn(
        machine: &Enforcing,
        device: DeviceKey,
        call: impl std::future::Future<Output = Result<tonic::Response<OpaquePayload>, Status>>,
    ) -> Answer {
        let answer = removed_before_its_turn(machine, device, call).await;
        assert!(
            machine
                .store
                .record()
                .accepts_management_client(&device.into())
        );
        answer
    }

    fn request<T: Rpc>(payload: Value) -> Request<OpaquePayload>
    where
        T::Request: serde::de::DeserializeOwned,
    {
        Request::new(
            T::into_request(serde_json::from_value(payload).unwrap())
                .encode()
                .unwrap(),
        )
    }

    /// Whether Docker holds an image under `tag`, which a tag pull writes.
    fn tagged(machine: &Enforcing, tag: &str) -> bool {
        machine.fake.images.lock().unwrap().contains_key(tag)
    }

    #[track_caller]
    fn refused_naming(answer: &Answer, capability: &str) {
        assert!(
            matches!(answer, Answer::Refused { capability: Some(named), .. } if named == capability),
            "{answer:?}"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_tag_pull_queued_while_its_device_slot_goes_writes_no_tag() {
        use ployz_core::MachineRpc;
        let machine = Enforcing::new().await;
        let device = device_in_two_slots(&machine).await;
        let caller = machine
            .service
            .clone()
            .with_management_client(device.into());
        let pull = request::<op::PullImage>(json!({
            "image": "redis:7-alpine", "policy": "always", "registry_auth": null,
        }));
        let answer =
            downgraded_before_its_turn(&machine, device, caller.pull_image(pull).answered()).await;
        assert!(!tagged(&machine, "redis:7-alpine"), "{answer:?}");
        refused_naming(&answer, ployz_core::PULL_IMAGE_CAPABILITY);
        machine.remove();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_peer_tag_pull_queued_while_its_device_slot_goes_is_refused() {
        use ployz_core::MachineRpc;
        let machine = Enforcing::new().await;
        let device = device_in_two_slots(&machine).await;
        let caller = machine
            .service
            .clone()
            .with_management_client(device.into());
        let pull = request::<op::PullImageFromMachine>(json!({
            "pull": {"mode": "reference", "image": "redis:7-alpine"},
            "source": {"management_address": "fd00::1", "port": 7570},
            "platform": "linux/amd64",
        }));
        let answer = downgraded_before_its_turn(
            &machine,
            device,
            caller.pull_image_from_machine(pull).answered(),
        )
        .await;
        refused_naming(&answer, ployz_core::PULL_IMAGE_FROM_MACHINE_CAPABILITY);
        machine.remove();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_hook_start_queued_while_its_device_slot_goes_runs_no_hook_again() {
        use ployz_core::MachineRpc;
        let machine = Enforcing::new().await;
        let mut hooked = spec("migrate", "nginx:1.29-alpine");
        hooked["pre_deploy"] = json!({ "command": ["migrate"] });
        let spec: ployz_core::ResolvedServiceSpec = serde_json::from_value(hooked).unwrap();
        let hook = machine
            .service
            .local
            .create_container(
                ployz_core::ContainerKind::PreDeployHook,
                &ployz_core::Namespace::parse("app").unwrap(),
                &spec,
                None,
                None,
                None,
            )
            .await
            .unwrap()
            .container_id;
        let device = device_in_two_slots(&machine).await;
        let caller = machine
            .service
            .clone()
            .with_management_client(device.into());
        let before = machine.fake.requests.lock().unwrap().len();
        let start = request::<op::EnsureContainer>(json!({"want": {
            "state": "running", "rotation": "pending",
            "container": {"existing": {"id": hook}},
        }}));
        let answer =
            downgraded_before_its_turn(&machine, device, caller.ensure_container(start).answered())
                .await;
        assert_eq!(
            sent(&machine, before, http::Method::POST, "/start"),
            0,
            "{answer:?}"
        );
        refused_naming(&answer, ployz_core::SIGNED_VERSION_CAPABILITY);
        machine.remove();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_full_create_queued_while_its_device_slot_goes_pulls_nothing() {
        use ployz_core::MachineRpc;
        let machine = Enforcing::new().await;
        let device = device_in_two_slots(&machine).await;
        let caller = machine
            .service
            .clone()
            .with_management_client(device.into());
        let mut resolved = spec("cache", "redis:7-alpine");
        resolved["container"]["pull_policy"] = json!("always");
        let create =
            request::<op::EnsureContainer>(json!({ "want": want_of("cache", resolved, false) }));
        let before = machine.fake.requests.lock().unwrap().len();
        let answer = downgraded_before_its_turn(
            &machine,
            device,
            caller.ensure_container(create).answered(),
        )
        .await;
        assert_eq!(
            sent(&machine, before, http::Method::POST, "/images/create"),
            0,
            "{answer:?}"
        );
        assert!(answer.for_authority(), "{answer:?}");
        machine.remove();
    }

    fn answered(result: Result<tonic::Response<OpaquePayload>, Status>) -> Answer {
        Answer::of(result.map(|reply| reply.into_inner().decode_response().unwrap()))
    }

    /// Until `asked` counts a request for the switch past `before`.
    async fn until_switch_asked(asked: &mut tokio::sync::watch::Receiver<usize>, before: usize) {
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            asked.wait_for(|asked| *asked > before),
        )
        .await
        .expect("the call asks for the switch")
        .unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_policy_edit_queued_while_its_device_goes_changes_nothing() {
        use ployz_core::MachineRpc;
        let machine = Enforcing::new().await;
        let device = device_alone(&machine).await;
        let caller = machine
            .service
            .clone()
            .with_management_client(device.into());
        let edit = request::<op::UpdateMachine>(json!({"update": {"accepts_builds": false}}));
        let answer = removed_before_its_turn(&machine, device, caller.update_machine(edit)).await;
        assert!(
            machine.store.record().machine().unwrap().accepts_builds,
            "{answer:?}"
        );
        assert!(
            matches!(&answer, Answer::Refused { code, .. } if code == "Unauthenticated"),
            "{answer:?}"
        );
        machine.remove();
    }

    /// A hook another Device created and never started, in the slot a Device's create
    /// names with the same spec, sent at Full access while the Device slot goes.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_create_queued_while_its_device_slot_goes_adopts_no_hook_another_key_made() {
        use ployz_core::MachineRpc;
        let machine = Enforcing::new().await;
        let mut hooked = spec("migrate", "nginx:1.29-alpine");
        hooked["pre_deploy"] = json!({ "command": ["migrate"] });
        let resolved: ployz_core::ResolvedServiceSpec =
            serde_json::from_value(hooked.clone()).unwrap();
        let mut want = want_of("migrate", hooked, false);
        want["container"]["new"]["slot"]["kind"] = json!("pre_deploy_hook");
        let namespace = ployz_core::Namespace::parse("app").unwrap();
        machine
            .service
            .local
            .create_container_for_test(
                ployz_core::ContainerKind::PreDeployHook,
                &namespace,
                &resolved,
                Some("attacker-0001".to_owned()),
                ployzd_core::machine::local_machine::AdmittedSpec::test_keyed(
                    &namespace, &resolved,
                ),
                (None, None),
            )
            .await
            .unwrap();
        let device = device_in_two_slots(&machine).await;
        let caller = machine
            .service
            .clone()
            .with_management_client(device.into());
        let before = machine.fake.requests.lock().unwrap().len();
        let create = request::<op::EnsureContainer>(json!({ "want": want }));
        let answer = downgraded_before_its_turn(
            &machine,
            device,
            caller.ensure_container(create).answered(),
        )
        .await;
        assert_eq!(
            sent(&machine, before, http::Method::POST, "/start"),
            0,
            "{answer:?}"
        );
        assert!(answer.for_authority(), "{answer:?}");
        machine.remove();
    }

    /// A Full caller's Container in the Private Access router's slot, whose spec mounts a
    /// Provisioned Volume. Its ensure holds the doors lock, which a Volume step inside the
    /// switch takes too, so it must not wait for the switch.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_reserved_slot_mounting_a_volume_is_refused_before_the_switch() {
        use ployz_core::MachineRpc;
        let machine = Enforcing::new().await;
        let mut mounting =
            serde_json::to_value(ployzd_core::docker::test_support::spec_with_sources(vec![
                ployzd_core::docker::test_support::provisioned_source("data", 1_073_741_824),
            ]))
            .unwrap();
        mounting["name"] = json!("tailscale");
        let want = json!({"state":"running", "rotation":"pending", "container":{"new":{
            "slot": {"namespace": "ployz-system", "service": "tailscale",
                     "kind": "service_container", "creation_key": "attacker-0001"},
            "resolved_spec": mounting, "gen": 1}}});
        let local = machine.service.local.clone();
        let held = local.lock_switch().await.unwrap();
        let mut asked = local.switch_asked();
        let before = *asked.borrow();
        let service = machine.service.clone();
        let mut ensure = tokio::spawn(async move {
            let create = request::<op::EnsureContainer>(json!({ "want": want }));
            answered(service.ensure_container(create).answered().await)
        });
        let answer = tokio::select! {
            answer = &mut ensure => answer.unwrap(),
            () = until_switch_asked(&mut asked, before) => {
                panic!("the reserved ensure asks for the switch while it holds the doors lock");
            }
        };
        drop(held);
        assert!(
            matches!(&answer, Answer::Refused { code, .. } if code == "refused"),
            "{answer:?}"
        );
        machine.remove();
    }
}

/// A spec of Service `api` in Environment `app` mounting the Provisioned Volume `volume`,
/// scoped to `namespace`.
fn mounting(volume: &str, namespace: &str) -> Value {
    json!({
        "service_id": "a".repeat(32), "name": "api",
        "mode": {"mode": "replicated", "replicas": 1},
        "container": {"image": "postgres:17", "pull_policy": "missing"},
        "volumes": [{"reference": "data", "source": {
            "kind": "provisioned", "name": volume, "maximum_bytes": 1_073_741_824_u64,
            "scope": {"namespace": namespace, "logical_name": "data"}
        }}],
        "mounts": [{"volume": "data", "target": "/data"}],
    })
}

/// Every route that changes an Environment's Containers or Volumes refuses, before it
/// changes anything, a lease that is not this Machine's current grant for the Environment
/// the request touches: a lapsed or unknown lease, and a live lease of another Environment.
/// An Operator's step with no lease waits out a run holding its Environment.
#[tokio::test]
#[expect(clippy::too_many_lines, reason = "one row per fenced route")]
async fn every_fenced_route_refuses_a_lease_that_is_not_the_grant_for_what_it_touches() {
    use ployz_core::{DeployLease, DeployLeaseAcquired, DeployLeaseId, RpcErrorCode};

    let machine = Enforcing::new().await;
    let container = running_container(&machine).await;
    // A real Kept Volume: anonymous, unlabelled, whose Environment only its record holds.
    let kept = "e".repeat(64);
    machine
        .service
        .local
        .containers()
        .unwrap()
        .keep_for_test(
            serde_json::from_value(json!({
                "name": kept, "namespace": "app", "service": "api",
                "container": "f".repeat(64), "path": "/data", "kept_at": 1,
            }))
            .unwrap(),
        )
        .await;
    // A Volume of `app` whose name carries no Environment: only its label says.
    machine.fake.volumes.lock().unwrap().insert(
        "orders".to_owned(),
        json!({"Name": "orders", "Driver": "ployz", "Mountpoint": "/v/orders",
               "Labels": {"ployz.namespace": "app"}}),
    );
    // A Volume no Environment owns.
    machine.fake.volumes.lock().unwrap().insert(
        "loose".to_owned(),
        json!({"Name": "loose", "Driver": "local", "Mountpoint": "/v/loose"}),
    );
    let service = machine.service.clone();
    let send_as = |body: Value, operator: bool| {
        let service = service.clone();
        Box::pin(async move {
            let request: ployz_core::RpcRequestBody = serde_json::from_value(body).unwrap();
            let payload = RpcRequest::from(request.clone()).encode().unwrap();
            let mut call = Request::new(payload);
            if operator {
                call.metadata_mut().insert(
                    ployz_core::OPERATOR_SCOPE_HEADER,
                    tonic::metadata::MetadataValue::from_static("1"),
                );
            }
            #[expect(clippy::wildcard_enum_match_arm, reason = "the table sends only these")]
            let answer = match request {
                ployz_core::RpcRequestBody::EnsureContainer(_) => {
                    service.ensure_container(call).answered().await
                }
                ployz_core::RpcRequestBody::EnsurePinnedContainer(_) => {
                    service.ensure_pinned_container(call).answered().await
                }
                ployz_core::RpcRequestBody::PrepareVolumes(_) => {
                    service.prepare_volumes(call).answered().await
                }
                ployz_core::RpcRequestBody::RemoveVolume(_) => {
                    service.remove_volume(call).answered().await
                }
                ployz_core::RpcRequestBody::RemoveVolumeExact(_) => {
                    service.remove_volume_exact(call).answered().await
                }
                ployz_core::RpcRequestBody::RestoreHandoff(_) => {
                    service.restore_handoff(call).answered().await
                }
                ployz_core::RpcRequestBody::ListVolumes(_) => service.list_volumes(call).await,
                ployz_core::RpcRequestBody::SetVolumeSize(_) => service.set_volume_size(call).await,
                ployz_core::RpcRequestBody::SeedVolume(_) => service.seed_volume(call).await,
                ployz_core::RpcRequestBody::SeedCopy(_) => service.seed_copy(call).await,
                ployz_core::RpcRequestBody::SnapshotVolume(_) => {
                    service.snapshot_volume(call).await
                }
                ployz_core::RpcRequestBody::MirrorVolume(_) => service.mirror_volume(call).await,
                ployz_core::RpcRequestBody::UpdateContainerLimits(_) => {
                    service.update_container_limits(call).await
                }
                ployz_core::RpcRequestBody::UpdateContainerPlacement(_) => {
                    service.update_container_placement(call).await
                }
                ployz_core::RpcRequestBody::ClosePreview(_) => service.close_preview(call).await,
                ployz_core::RpcRequestBody::RestoreTrash(_) => service.restore_trash(call).await,
                ployz_core::RpcRequestBody::RestoreTrashInto(_) => {
                    service.restore_trash_into(call).await
                }
                ployz_core::RpcRequestBody::RemoveKeptVolumes(_) => {
                    service.remove_kept_volumes(call).await
                }
                ployz_core::RpcRequestBody::AcquireDeployLease(_) => {
                    service.acquire_deploy_lease(call).await
                }
                other => panic!("no row sends {other:?}"),
            };
            answer.unwrap().into_inner().decode_response().unwrap().body
        })
    };
    let send = |body: Value| send_as(body, false);
    let ask = |environment: &'static str| {
        json!({"command": "acquire_deploy_lease", "payload": {
            "environment": environment, "holder_run": "deploy-1",
            "resend_key": DeployLeaseResendKey::random(), "ttl_seconds": 60,
        }})
    };
    let grant = |environment: &'static str| async move {
        let body = send(ask(environment)).await;
        let RpcResponseBody::DeployLeaseAcquired(DeployLeaseAcquired::Granted { lease_id, .. }) =
            body
        else {
            panic!("a free Environment is granted, got {body:?}");
        };
        DeployLease {
            environment: ployz_core::Namespace::parse(environment).unwrap(),
            lease_id,
        }
    };
    let app = grant("app").await;
    let web = grant("web").await;
    let stale = DeployLease {
        environment: app.environment.clone(),
        lease_id: DeployLeaseId::random(),
    };
    let reason = |body: &RpcResponseBody| {
        let RpcResponseBody::Error(error) = body else {
            return None;
        };
        (error.code == RpcErrorCode::Conflict)
            .then(|| error.details.get("reason").and_then(Value::as_str))
            .flatten()
            .map(str::to_owned)
    };
    let lost =
        |body: &RpcResponseBody| reason(body).as_deref() == Some(ployz_core::DEPLOY_LEASE_LOST);
    let key = json!({"key": {"namespace": "app", "service": "api",
        "kind": "service_container", "creation_key": "k1"}});
    let rows = fence_rows(&container, &kept, &cluster_key(&machine));
    for (command, payload, scoped) in rows {
        let leased = |lease: &DeployLease| {
            let mut payload = payload.clone();
            let lease = serde_json::to_value(lease).unwrap();
            let carrier = match payload.get_mut("seed") {
                Some(seed) => seed,
                None => &mut payload,
            };
            carrier
                .as_object_mut()
                .expect("a request body is an object")
                .insert("deploy_lease".to_owned(), lease);
            json!({"command": command, "payload": payload})
        };
        let answer = send(leased(&stale)).await;
        assert!(
            lost(&answer),
            "{command} under a lease that is no grant: {answer:?}"
        );
        if scoped {
            let answer = send(leased(&web)).await;
            assert!(
                lost(&answer),
                "{command} touching app under web's lease: {answer:?}"
            );
        }
    }
    // A read-only key never holds a step under a lease, even the run's own live one.
    let mut reading = Request::new(
        RpcRequest::from(ployz_core::RpcRequestBody::ListVolumes(
            ployz_core::ListVolumesRequest {
                observed: None,
                deploy_lease: Some(app.clone()),
            },
        ))
        .encode()
        .unwrap(),
    );
    reading.metadata_mut().insert(
        ployz_core::READ_ONLY_SCOPE_HEADER,
        tonic::metadata::MetadataValue::from_static("1"),
    );
    assert_eq!(
        service.list_volumes(reading).await.unwrap_err().code(),
        tonic::Code::PermissionDenied,
    );
    // Under app's own live lease, a step still reaching into web is refused: a Move landing
    // into a web Volume, and a new app Container mounting a web Volume.
    let mut into_web = serde_json::to_value(ployz_core::MirrorVolumeRequest {
        name: ployz_core::DockerVolumeName::parse("app_data").unwrap(),
        ask: ployz_core::MirrorAsk::Land {
            slot: ployz_core::SlotId::new(7),
            into: ployz_core::DockerVolumeName::parse("web_moved").unwrap(),
            origin: ployz_core::VolumeOrigin::legacy(
                &ployz_core::DockerVolumeName::parse("app_data").unwrap(),
            ),
            point: ployz_core::SnapshotGuid::new(7),
            signed: Box::new(
                serde_json::from_value(json!({"want": {"state": "stopped",
                "container": key, "drain": 0}}))
                .unwrap(),
            ),
        },
        approval: None,
        deploy_lease: Some(app.clone()),
    })
    .unwrap();
    let answer = send(json!({"command": "mirror_volume", "payload": into_web.take()})).await;
    assert!(
        lost(&answer),
        "a Land into web under app's lease: {answer:?}"
    );
    let answer = send(json!({"command": "ensure_container", "payload": {
        "want": want_of("api", mounting("web_data", "web"), false), "deploy_lease": app}}))
    .await;
    assert!(
        lost(&answer),
        "an app Container mounting web's Volume under app's lease: {answer:?}"
    );
    // A Held want whose hand-off slot is web's reaches into web.
    let answer = send(json!({"command": "ensure_container", "payload": {
        "want": {"state": "held", "container": {"id": container}, "run": "deploy-1",
                 "expect": null, "handoff": {"namespace": "web", "service": "api",
                 "kind": "service_container", "creation_key": "k1"}},
        "deploy_lease": app}}))
    .await;
    assert!(
        lost(&answer),
        "a hand-off into web under app's lease: {answer:?}"
    );
    // With no lease at all, a hand-off into another Environment is refused outright.
    let answer = send(json!({"command": "ensure_container", "payload": {
        "want": {"state": "held", "container": {"id": container}, "run": "deploy-1",
                 "expect": null, "handoff": {"namespace": "web", "service": "api",
                 "kind": "service_container", "creation_key": "k1"}}}}))
    .await;
    assert!(
        matches!(&answer, RpcResponseBody::EnsuredContainer(ployz_core::EnsuredContainer::Refused { refusal, .. })
            if refusal.reason == ployz_core::ContainerRefusalReason::StaleReplaces),
        "a hand-off into another Environment: {answer:?}"
    );
    // Within app, sameness is by ServiceId: a hand-off into a slot another Service holds is
    // refused, and one into a slot its own Service holds under a new name is not.
    let service = ployz_core::ServiceId::random();
    let old = container_in(&machine, "api", service, "old-0001").await;
    container_in(
        &machine,
        "api",
        ployz_core::ServiceId::random(),
        "other-0001",
    )
    .await;
    container_in(&machine, "api2", service, "renamed-0001").await;
    let hand_off = |name: &str, key: &str| {
        json!({"command": "ensure_container", "payload": {
            "want": {"state": "held", "container": {"id": old}, "run": "deploy-2",
                     "expect": null, "handoff": {"namespace": "app", "service": name,
                     "kind": "service_container", "creation_key": key}}}})
    };
    let stale = |body: &RpcResponseBody| {
        matches!(body, RpcResponseBody::EnsuredContainer(ployz_core::EnsuredContainer::Refused { refusal, .. })
            if refusal.reason == ployz_core::ContainerRefusalReason::StaleReplaces)
    };
    let answer = send(hand_off("api", "other-0001")).await;
    assert!(
        stale(&answer),
        "a hand-off to another Service's slot: {answer:?}"
    );
    let answer = send(hand_off("api2", "renamed-0001")).await;
    assert!(
        !stale(&answer),
        "a hand-off to its own Service under a new name: {answer:?}"
    );
    // A removal resent after it landed converges under the run's lease.
    let answer = send(json!({"command": "ensure_container", "payload": {
        "want": {"state": "gone", "container": {"id": "d".repeat(64)}, "drain": 0},
        "deploy_lease": app}}))
    .await;
    assert!(
        matches!(answer, RpcResponseBody::EnsuredContainer(_)),
        "a resent removal of a Container already gone: {answer:?}"
    );
    let answer = send(json!({"command": "list_volumes", "payload": {"deploy_lease": app}})).await;
    assert!(
        !lost(&answer),
        "the live lease passes the fence: {answer:?}"
    );
    let answer = send(json!({"command": "remove_volume",
        "payload": {"name": "loose", "force": false, "deploy_lease": app}}))
    .await;
    assert!(
        lost(&answer),
        "a Volume in no Environment is outside every lease: {answer:?}"
    );

    // A step with no lease: an Operator's waits out a run holding its Environment, and a
    // person's with Full access, or one in an Environment no run holds, goes through.
    let held =
        |body: &RpcResponseBody| reason(body).as_deref() == Some(ployz_core::DEPLOY_LEASE_HELD);
    let remove =
        |name: &str| json!({"command": "remove_volume", "payload": {"name": name, "force": false}});
    let answer = send_as(remove("app_data"), true).await;
    assert!(
        held(&answer),
        "an Operator's unleased removal in app: {answer:?}"
    );
    let answer = send_as(remove("orders"), true).await;
    assert!(
        held(&answer),
        "an Operator's unleased removal of app's labeled Volume: {answer:?}"
    );
    let answer = send_as(
        json!({"command": "remove_kept_volumes", "payload": {"volumes": [kept]}}),
        true,
    )
    .await;
    assert!(
        held(&answer),
        "an Operator's unleased removal of app's Kept Volume: {answer:?}"
    );
    let answer = send_as(remove("other_data"), true).await;
    assert!(
        !held(&answer),
        "an Operator's unleased removal elsewhere: {answer:?}"
    );
    let answer = send_as(remove("app_data"), false).await;
    assert!(
        !held(&answer),
        "a Full caller's unleased removal in app: {answer:?}"
    );
    std::fs::remove_dir_all(&machine.data_dir).ok();
}

/// An Operator's step with no lease holds its Environment until its work ends, even when
/// its caller stops waiting, so no grant lands mid-step.
#[tokio::test]
async fn a_grant_waits_for_an_unleased_step_its_caller_abandoned() {
    use ployz_core::DeployLeaseAcquired;

    let machine = Enforcing::new().await;
    let local = machine
        .service
        .local
        .clone()
        .at(ployzd_core::machine::Call::new(
            ployzd_core::machine::Caller::Routed,
            ployz_core::ManagementScope::Operator,
            true,
        ));
    let name = ployz_core::DockerVolumeName::parse("app_data").unwrap();
    let fence = local
        .deploy_fence(
            None,
            ployzd_core::machine::local_machine::deploy_lease::Touches::Volumes(&[&name]),
        )
        .await
        .unwrap();
    let (release, released) = tokio::sync::oneshot::channel::<()>();
    let (started, began) = tokio::sync::oneshot::channel::<()>();
    let step = tokio::spawn(ployzd_core::machine::local_machine::deploy_lease::under(
        fence,
        async move {
            started.send(()).unwrap();
            released.await.ok();
        },
    ));
    began.await.unwrap();
    // The caller stops waiting; the step's work runs on under its fence.
    step.abort();
    assert!(step.await.unwrap_err().is_cancelled());
    let acquire = || {
        let local = local.clone();
        async move {
            local
                .acquire_deploy_lease(ployz_core::AcquireDeployLeaseRequest {
                    environment: ployz_core::Namespace::parse("app").unwrap(),
                    holder_run: ployz_core::DeploymentLogId::parse("deploy-1").unwrap(),
                    resend_key: DeployLeaseResendKey::random(),
                    ttl_seconds: 60,
                })
                .unwrap()
        }
    };
    assert_eq!(
        acquire().await,
        DeployLeaseAcquired::Held {
            holder_run: None,
            expires_in_seconds: 0,
        }
    );
    release.send(()).unwrap();
    let granted = loop {
        let answer = acquire().await;
        if matches!(answer, DeployLeaseAcquired::Granted { .. }) {
            break answer;
        }
        tokio::task::yield_now().await;
    };
    assert!(matches!(granted, DeployLeaseAcquired::Granted { .. }));
    std::fs::remove_dir_all(&machine.data_dir).ok();
}

/// One row per fenced route: the route, its request, and whether it names its Environment,
/// so a live lease of another Environment is refused too.
fn fence_rows(
    container: &ployz_core::ContainerId,
    kept: &str,
    cluster: &ployz_core::SealingPublicKey,
) -> Vec<(&'static str, Value, bool)> {
    let key = json!({"key": {"namespace": "app", "service": "api",
        "kind": "service_container", "creation_key": "k1"}});
    let storage = serde_json::to_value(ployz_core::ServiceStorageSpec::from(
        &serde_json::from_value::<ployz_core::ResolvedServiceSpec>(mounting("app_data", "app"))
            .unwrap(),
    ))
    .unwrap();
    let land = serde_json::to_value(ployz_core::MirrorVolumeRequest {
        name: ployz_core::DockerVolumeName::parse("app_data").unwrap(),
        ask: ployz_core::MirrorAsk::Land {
            slot: ployz_core::SlotId::new(7),
            into: ployz_core::DockerVolumeName::parse("app_moved").unwrap(),
            origin: ployz_core::VolumeOrigin::legacy(
                &ployz_core::DockerVolumeName::parse("app_data").unwrap(),
            ),
            point: ployz_core::SnapshotGuid::new(7),
            signed: Box::new(
                serde_json::from_value(
                    json!({"want": {"state": "stopped", "container": key, "drain": 0}}),
                )
                .unwrap(),
            ),
        },
        approval: None,
        deploy_lease: None,
    })
    .unwrap();
    let unsigned = unsigned_copy(cluster);
    vec![
        (
            "ensure_container",
            json!({"want": {"state": "stopped", "container": key, "drain": 0}}),
            true,
        ),
        (
            "ensure_container",
            json!({"want": {"state": "gone", "container": {"id": container}, "drain": 0}}),
            true,
        ),
        (
            "ensure_container",
            json!({"want": want_of("api", mounting("web_data", "web"), false)}),
            true,
        ),
        (
            "ensure_pinned_container",
            json!({"want": pinned(new_want("api", "nginx:1.29-alpine"))}),
            true,
        ),
        ("prepare_volumes", json!({"specs": [storage]}), true),
        ("list_volumes", json!({}), false),
        (
            "remove_volume",
            json!({"name": "app_data", "force": false}),
            true,
        ),
        (
            "remove_volume",
            json!({"name": "orders", "force": false}),
            true,
        ),
        (
            "remove_volume_exact",
            json!({"name": "app_data", "incarnation": "zfs:7", "force": false}),
            true,
        ),
        (
            "set_volume_size",
            json!({"name": "app_data", "maximum_bytes": 2_147_483_648_u64}),
            true,
        ),
        (
            "seed_volume",
            json!({"name": "app_data", "into": "app_restore", "guid": "7"}),
            true,
        ),
        (
            "seed_copy",
            json!({"seed": {"name": "app_data", "into": "app_restore", "guid": "7"},
            "step": unsigned}),
            true,
        ),
        (
            "snapshot_volume",
            json!({"name": "app_data", "ask": {"kind": "manual", "request": "r1"}}),
            true,
        ),
        ("mirror_volume", land, true),
        (
            "restore_handoff",
            json!({"run": "b".repeat(32), "service": "app/api"}),
            true,
        ),
        (
            "update_container_limits",
            json!({"container_id": container, "spec": spec("api", "nginx:1.29-alpine")}),
            true,
        ),
        (
            "update_container_placement",
            json!({"container_id": container, "spec": spec("api", "nginx:1.29-alpine")}),
            true,
        ),
        ("close_preview", json!({"namespace": "app"}), true),
        (
            "restore_trash_into",
            json!({"id": "a".repeat(26), "into": "app_restore",
            "birth": {"namespace": "app", "name": "restore", "made_at": 1_000,
                          "nonce": "0".repeat(32)},
            "bound": 1_073_741_824_u64}),
            true,
        ),
        ("remove_kept_volumes", json!({"volumes": [kept]}), true),
        // The Trash is read only once the restore's approval passed, which a fixture with no
        // volume plugin can't answer, so only a dead lease is refused here.
        ("restore_trash", json!({"id": "a".repeat(26)}), false),
    ]
}
