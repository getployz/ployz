use crate::test_dir;

use std::{
    collections::BTreeMap,
    fs,
    net::SocketAddr,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

use ployz_core::{
    AdvertisedEndpoint, ClientKey, EnrollAs, EnrollRequest, Enrolled, InspectRequest, LeaveRequest,
    Left, LeftPhase, LocalMachinePhase, Machine, MachineId, MachineName, MachineRuntime,
    MachineUpdate, ManagementClientLabel, PublicIpUpdate, Registered, SelectedEndpoint,
    SetManagementClientRequest,
};
use ployzd::machine::{
    LocalMachine, LocalMachineBody, LocalMachineError, LocalMachinePrior, LocalMachineRecord,
    LocalMachineStore, ParticipationOrigin, RecordOwner, StoreError,
};
use ployzd::management::ManagementSecret;
use ployzd::network::WireGuardPrivateKey;

use test_dir::TestDir;

#[test]
fn machine_record_is_created_once_and_reopened_with_private_permissions() {
    let dir = TestDir::new("ployzd-state");
    let created = LocalMachineStore::open(&dir.0).unwrap();
    let machine_id = created.record().id();

    assert_eq!(created.record().phase(), LocalMachinePhase::Uninitialized);
    assert!(created.record().min_store_version().is_empty());
    assert_eq!(
        fs::metadata(&dir.0).unwrap().permissions().mode() & 0o777,
        0o711
    );
    assert_eq!(
        fs::metadata(dir.0.join("machine.json"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    drop(created);

    let links = tempfile::tempdir().unwrap();
    let link = links.path().join("disk");
    std::os::unix::fs::symlink(&dir.0, &link).unwrap();
    let reopened = LocalMachineStore::open(&link).unwrap();
    assert_eq!(reopened.record().id(), machine_id);
    assert_eq!(reopened.record().phase(), LocalMachinePhase::Uninitialized);
}

#[tokio::test]
async fn initialize_commits_policy_in_the_first_participating_record() {
    let dir = TestDir::new("ployzd-initialize-policy");
    let local =
        LocalMachine::new(RecordOwner::spawn(LocalMachineStore::open(&dir.0).unwrap()).unwrap())
            .without_docker_or_volume_plugin();
    let request = serde_json::from_value(serde_json::json!({
        "as": {
            "kind": "founder",
            "name": "builder",
            "cluster_network": "10.210.0.0/16",
            "advertised_endpoints": ["192.0.2.1:51820"],
            "initial_policy": {
                "labels": {"pool": "build"},
                "accepts_builds": true,
                "accepts_services": false,
                "accepts_ingress": false
            }
        }
    }))
    .unwrap();
    let Enrolled::Enrolled {
        machine: initialized,
        ..
    } = local.enroll(request).await.unwrap()
    else {
        panic!("a fresh Machine enrolls");
    };
    assert!(
        !initialized.accepts_services,
        "initial durable record must refuse Services"
    );
    assert!(!initialized.accepts_ingress);
    assert!(initialized.accepts_builds);
    assert_eq!(initialized.labels.get("pool").unwrap().as_str(), "build");
    drop(local);
    let reopened = LocalMachineStore::open(&dir.0).unwrap();
    assert_eq!(reopened.record().phase(), LocalMachinePhase::Participating);
    assert_eq!(reopened.record().machine(), Some(&initialized));
}

#[tokio::test]
async fn initialize_and_join_persist_the_only_supported_transitions() {
    let first_dir = TestDir::new("ployzd-initialize");
    let first = LocalMachine::new(
        RecordOwner::spawn(LocalMachineStore::open(&first_dir.0).unwrap()).unwrap(),
    )
    .without_docker_or_volume_plugin();
    first
        .enroll(EnrollRequest {
            role: EnrollAs::Founder {
                initial_policy: Default::default(),
                name: MachineName::parse("first").unwrap(),
                cluster_network: "10.210.0.0/16".parse().unwrap(),
                public_ip: Some("203.0.113.1".parse().unwrap()),
                advertised_endpoints: vec![AdvertisedEndpoint("192.0.2.1:51820".parse().unwrap())],
                grant: None,
            },
            wireguard_mtu: Some(1400),
            pinned: Default::default(),
        })
        .await
        .unwrap();
    let initialized = first.record().machine().unwrap().clone();
    assert_eq!(first.record().phase(), LocalMachinePhase::Participating);
    assert_eq!(first.record().machine(), Some(&initialized));
    assert_eq!(initialized.public_ip, Some("203.0.113.1".parse().unwrap()));
    assert_eq!(
        first.record().cluster_network().unwrap().to_string(),
        "10.210.0.0/16"
    );
    let LocalMachineBody::Participating {
        origin: ParticipationOrigin::Founder { cluster: _ },
        ..
    } = first.record().body()
    else {
        panic!("initialized Machine must retain its founding Cluster seed");
    };
    assert!(!first.record().has_management_clients());
    assert!(matches!(
        first
            .enroll(EnrollRequest {
                role: EnrollAs::Founder {
                    initial_policy: Default::default(),
                    name: MachineName::parse("again").unwrap(),
                    cluster_network: "10.210.0.0/16".parse().unwrap(),
                    public_ip: None,
                    advertised_endpoints: vec![AdvertisedEndpoint(
                        "192.0.2.2:51820".parse().unwrap()
                    )],
                    grant: None,
                },
                wireguard_mtu: None,
                pinned: Default::default(),
            })
            .await,
        Ok(Enrolled::Refused { .. })
    ));

    let second_dir = TestDir::new("ployzd-join");
    let second = LocalMachine::new(
        RecordOwner::spawn(LocalMachineStore::open(&second_dir.0).unwrap()).unwrap(),
    )
    .without_docker_or_volume_plugin();
    let original = second.record().clone();
    let assigned = sample_machine(original.id(), original.private_key().public_key());
    assert!(matches!(
        second
            .enroll(EnrollRequest {
                role: EnrollAs::Member {
                    pin: None,
                    registration: Registered {
                        assigned_machine: assigned,
                        visible_peers: vec![initialized],
                        target_versions: BTreeMap::from([("actor".into(), 4)]),
                        sealing_key: None,
                        devices: Vec::new(),
                        grants: Vec::new(),
                        restrictions: None,
                    },
                },
                wireguard_mtu: None,
                pinned: Default::default(),
            })
            .await,
        // Neither a pin nor a First Key names a key that may approve this join.
        Err(LocalMachineError::Store(StoreError::JoinUnanchored))
    ));
    assert_eq!(second.record(), original);
}

fn cloud() -> ManagementClientLabel {
    ManagementClientLabel::parse("cloud").unwrap()
}

async fn participating(dir: &TestDir) -> LocalMachine {
    let local =
        LocalMachine::new(RecordOwner::spawn(LocalMachineStore::open(&dir.0).unwrap()).unwrap())
            .without_docker_or_volume_plugin();
    local
        .enroll(EnrollRequest {
            role: EnrollAs::Founder {
                initial_policy: Default::default(),
                name: MachineName::parse("first").unwrap(),
                cluster_network: "10.210.0.0/16".parse().unwrap(),
                public_ip: None,
                advertised_endpoints: vec![AdvertisedEndpoint("192.0.2.1:51820".parse().unwrap())],
                grant: None,
            },
            wireguard_mtu: None,
            pinned: Default::default(),
        })
        .await
        .unwrap();
    local
}

#[tokio::test]
async fn set_management_client_persists_only_public_client_keys() {
    let dir = TestDir::new("ployzd-set-management-client");
    let local = participating(&dir).await;
    assert!(!local.record().has_management_clients());

    let capability = local
        .set_management_client(SetManagementClientRequest::Set { label: cloud() })
        .await
        .unwrap()
        .capability
        .unwrap();
    drop(local);

    let reopened = LocalMachineStore::open(&dir.0).unwrap();
    assert_eq!(
        reopened.record().management_clients().collect::<Vec<_>>(),
        [&cloud()]
    );
    let persisted: serde_json::Value =
        serde_json::from_slice(&fs::read(dir.0.join("machine.json")).unwrap()).unwrap();
    let access = persisted.pointer("/management_clients/cloud").unwrap();
    let mut fields = access.as_object().unwrap().keys().collect::<Vec<_>>();
    fields.sort();
    assert_eq!(fields, ["pending", "state"], "{access}");
    let text = persisted.to_string();
    assert!(!text.contains(&capability.to_secret_string()));
    assert!(!text.contains(&serde_json::to_string(capability.client_secret()).unwrap()));
}

/// A later daemon may add optional fields anywhere in the record; this reader
/// must reopen it without losing a known value.
#[tokio::test]
async fn record_written_by_a_later_daemon_reopens_with_every_known_value() {
    let dir = TestDir::new("ployzd-record-unknown-fields");
    let local = participating(&dir).await;
    local
        .set_management_client(SetManagementClientRequest::Set { label: cloud() })
        .await
        .unwrap();
    drop(local);
    let known = LocalMachineStore::open(&dir.0).unwrap().record().clone();

    let path = dir.0.join("machine.json");
    let mut persisted: serde_json::Value =
        serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    for pointer in ["/body_v1/machine", ""] {
        persisted
            .pointer_mut(pointer)
            .and_then(serde_json::Value::as_object_mut)
            .unwrap()
            .insert("added_by_a_later_daemon".into(), serde_json::json!(1));
    }
    fs::write(&path, persisted.to_string()).unwrap();

    assert_eq!(LocalMachineStore::open(&dir.0).unwrap().record(), &known);
}

#[tokio::test]
async fn clear_persists_a_tombstone_of_public_keys_only() {
    let dir = TestDir::new("ployzd-clear-management-client");
    let local = participating(&dir).await;
    let set = |label: &'static str| {
        let local = local.clone();
        async move {
            let capability = local
                .set_management_client(SetManagementClientRequest::Set {
                    label: ManagementClientLabel::parse(label).unwrap(),
                })
                .await
                .unwrap()
                .capability
                .unwrap();
            let public = ClientKey::from_bytes(
                *iroh::SecretKey::from_bytes(capability.client_secret())
                    .public()
                    .as_bytes(),
            );
            (capability, public)
        }
    };
    let clear = |label: &'static str| {
        let local = local.clone();
        async move {
            local
                .set_management_client(SetManagementClientRequest::Clear {
                    label: ManagementClientLabel::parse(label).unwrap(),
                })
                .await
                .unwrap()
        }
    };
    // One slot in each live state: pending, active and rotating.
    let (pending, pending_key) = set("pending").await;
    let (active, active_key) = set("active").await;
    local.activate_management_client(active_key).await.unwrap();
    let (rotated, rotated_key) = set("rotating").await;
    local.activate_management_client(rotated_key).await.unwrap();
    let (rotating, rotating_key) = set("rotating").await;
    for label in ["pending", "active", "rotating"] {
        clear(label).await;
    }
    assert!(!local.record().has_management_clients());
    let cleared = local.record();
    // Clear is idempotent: a tombstone stays unchanged and an absent label stays absent.
    clear("rotating").await;
    clear("cli").await;
    assert_eq!(local.record(), cleared);
    drop(local);

    let reopened = LocalMachineStore::open(&dir.0).unwrap();
    assert_eq!(reopened.record(), &*cleared);
    assert_eq!(reopened.record().management_clients().count(), 0);
    let persisted: serde_json::Value =
        serde_json::from_slice(&fs::read(dir.0.join("machine.json")).unwrap()).unwrap();
    assert_eq!(
        persisted.get("management_clients"),
        Some(&serde_json::json!({
            "pending": {
                "state": "cleared",
                "was": { "state": "pending", "pending": pending_key },
            },
            "active": {
                "state": "cleared",
                "was": { "state": "active", "accepted": active_key },
            },
            "rotating": {
                "state": "cleared",
                "was": {
                    "state": "rotating",
                    "accepted": rotated_key,
                    "pending": rotating_key,
                },
            },
        }))
    );
    let text = persisted.to_string();
    for capability in [pending, active, rotated, rotating] {
        assert!(!text.contains(&serde_json::to_string(capability.client_secret()).unwrap()));
    }
}

#[tokio::test]
async fn set_management_client_before_initialize_is_not_participating() {
    let dir = TestDir::new("ployzd-set-management-client-uninitialized");
    let store = LocalMachineStore::open(&dir.0).unwrap();
    let local = LocalMachine::new(RecordOwner::spawn(store).unwrap());
    for request in [
        SetManagementClientRequest::Set { label: cloud() },
        SetManagementClientRequest::Clear { label: cloud() },
    ] {
        let error = local.set_management_client(request).await.unwrap_err();
        assert!(matches!(error, LocalMachineError::NotParticipating));
    }
}

#[tokio::test]
async fn reopening_a_participating_machine_refreshes_runtime_metadata() {
    let dir = TestDir::new("ployzd-runtime-refresh");
    let local =
        LocalMachine::new(RecordOwner::spawn(LocalMachineStore::open(&dir.0).unwrap()).unwrap())
            .without_docker_or_volume_plugin();
    local
        .enroll(EnrollRequest {
            role: EnrollAs::Founder {
                initial_policy: Default::default(),
                name: MachineName::parse("machine").unwrap(),
                cluster_network: "10.210.0.0/16".parse().unwrap(),
                public_ip: None,
                advertised_endpoints: vec![AdvertisedEndpoint("192.0.2.1:51820".parse().unwrap())],
                grant: None,
            },
            wireguard_mtu: None,
            pinned: Default::default(),
        })
        .await
        .unwrap();
    drop(local);

    let path = dir.0.join("machine.json");
    let mut stale: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    *stale.pointer_mut("/body_v1/machine/runtime").unwrap() =
        serde_json::to_value(MachineRuntime {
            daemon_version: "stale".into(),
            docker_version: "stale".into(),
            hostname: "stale".into(),
            architecture: "stale".into(),
            os_pretty_name: "stale".into(),
            kernel_version: "stale".into(),
            memory_total_bytes: None,
            building: None,
            legacy_running_builds: 0,
            sealing: None,
            store_filesystem: None,
            store_syncs_commits: None,
            capabilities: Default::default(),
            device_enforcement: None,
            management_identity: None,
            leaving: false,
            storage: None,
            docker_disk_flags: None,
            legacy_docker_disk: None,
            health: None,
            host_posture: None,
        })
        .unwrap();
    fs::write(&path, serde_json::to_vec_pretty(&stale).unwrap()).unwrap();

    let reopened = LocalMachineStore::open(&dir.0).unwrap();
    let expected = ployzd::host_facts::local_runtime_blocking(&dir.0);
    assert_eq!(reopened.record().machine().unwrap().runtime, expected);
    let persisted: LocalMachineRecord = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(persisted.machine().unwrap().runtime, expected);
}

#[tokio::test]
async fn machine_update_is_atomic_and_durable() {
    let dir = TestDir::new("ployzd-update");
    let local =
        LocalMachine::new(RecordOwner::spawn(LocalMachineStore::open(&dir.0).unwrap()).unwrap())
            .without_docker_or_volume_plugin();
    local
        .enroll(EnrollRequest {
            role: EnrollAs::Founder {
                initial_policy: Default::default(),
                name: MachineName::parse("before").unwrap(),
                cluster_network: "10.210.0.0/16".parse().unwrap(),
                public_ip: None,
                advertised_endpoints: vec![AdvertisedEndpoint("192.0.2.1:51820".parse().unwrap())],
                grant: None,
            },
            wireguard_mtu: None,
            pinned: Default::default(),
        })
        .await
        .unwrap();
    drop(local);
    let mut store = LocalMachineStore::open(&dir.0).unwrap();
    let original = store.record().machine().unwrap().clone();
    let endpoints = vec![AdvertisedEndpoint("198.51.100.2:6000".parse().unwrap())];
    let updated = store
        .update(
            MachineUpdate {
                label_changes: std::collections::BTreeMap::from([(
                    "zone".parse().unwrap(),
                    Some("west".parse().unwrap()),
                )]),
                accepts_services: Some(false),
                name: Some(MachineName::parse("after").unwrap()),
                public_ip: PublicIpUpdate::Set("203.0.113.7".parse().unwrap()),
                advertised_endpoints: Some(endpoints.clone()),
                build_concurrency: ployz_core::BuildConcurrencyUpdate::Set("3".parse().unwrap()),
                ..Default::default()
            },
            std::slice::from_ref(&original),
        )
        .unwrap();

    assert_eq!(updated.id, original.id);
    assert_eq!(updated.subnet, original.subnet);
    assert_eq!(updated.management_address(), original.management_address());
    assert_eq!(updated.public_key, original.public_key);
    assert_eq!(updated.advertised_endpoints, endpoints);
    assert_eq!(
        updated
            .labels
            .get("zone")
            .map(ployz_core::MachineLabelValue::as_str),
        Some("west")
    );
    assert!(!updated.accepts_services);
    assert!(updated.accepts_builds && updated.accepts_ingress);
    assert_eq!(updated.build_concurrency, Some("3".parse().unwrap()));
    drop(store);

    let mut reopened = LocalMachineStore::open(&dir.0).unwrap();
    assert_eq!(reopened.record().machine(), Some(&updated));
    reopened.begin_reset().unwrap();
    assert!(matches!(
        reopened.update(
            MachineUpdate {
                name: Some(MachineName::parse("too-late").unwrap()),
                ..Default::default()
            },
            &[updated],
        ),
        Err(StoreError::NotParticipating)
    ));
}

#[test]
fn resetting_state_is_durable_and_kept_by_a_plain_open() {
    let dir = TestDir::new("ployzd-state");
    let mut store = LocalMachineStore::open(&dir.0).unwrap();
    let old_machine_id = store.record().id();

    assert!(store.complete_reset().is_err());
    assert!(dir.0.exists());
    store.begin_reset().unwrap();
    assert_eq!(store.record().phase(), LocalMachinePhase::Resetting);
    assert!(store.begin_reset().is_err());
    drop(store);

    let persisted: LocalMachineRecord =
        serde_json::from_slice(&fs::read(dir.0.join("machine.json")).unwrap()).unwrap();
    assert_eq!(persisted.id(), old_machine_id);
    assert_eq!(persisted.phase(), LocalMachinePhase::Resetting);

    assert!(matches!(
        LocalMachineStore::open(&dir.0),
        Err(StoreError::ResetInterrupted(path)) if path == dir.0
    ));
    let persisted: LocalMachineRecord =
        serde_json::from_slice(&fs::read(dir.0.join("machine.json")).unwrap()).unwrap();
    assert_eq!(persisted.id(), old_machine_id);
    assert_eq!(persisted.phase(), LocalMachinePhase::Resetting);
}

#[tokio::test]
async fn inspect_keeps_the_v1_key_and_endpoint_payload() {
    let dir = TestDir::new("ployzd-state");
    let store = LocalMachineStore::open(&dir.0).unwrap();
    let public_key = store.record().private_key().public_key();
    let endpoint = AdvertisedEndpoint("192.0.2.8:51820".parse().unwrap());
    let local = LocalMachine::new(RecordOwner::spawn(store).unwrap());

    let details = local
        .inspect(InspectRequest {
            advertised_endpoints: vec![endpoint],
            ..Default::default()
        })
        .await
        .unwrap();

    assert_eq!(details.public_key, public_key);
    assert_eq!(details.advertised_endpoints, [endpoint]);
    assert!(details.management_clients.is_empty());
    assert_eq!(details.storage, None);
}

#[tokio::test]
async fn inspect_lists_management_clients_holding_keys() {
    let dir = TestDir::new("ployzd-inspect-management-clients");
    let local = participating(&dir).await;
    let details = local.inspect(InspectRequest::default()).await.unwrap();
    assert!(details.management_clients.is_empty());
    local
        .set_management_client(SetManagementClientRequest::Set { label: cloud() })
        .await
        .unwrap();

    let details = local.inspect(InspectRequest::default()).await.unwrap();
    assert_eq!(details.management_clients, [cloud()]);
    let encoded = serde_json::to_value(&details).unwrap();
    assert_eq!(
        encoded.get("management_clients"),
        Some(&serde_json::json!(["cloud"]))
    );
    assert!(!encoded.to_string().contains("cloud_pair"));
    assert!(encoded.get("secret").is_none());

    // A Cleared tombstone holds no key the Machine serves, so Inspect does not list it.
    local
        .set_management_client(SetManagementClientRequest::Clear { label: cloud() })
        .await
        .unwrap();
    let details = local.inspect(InspectRequest::default()).await.unwrap();
    assert!(details.management_clients.is_empty());
}

#[tokio::test]
async fn leave_resent_to_a_resetting_machine_answers_left() {
    let dir = TestDir::new("ployzd-state");
    let mut store = LocalMachineStore::open(&dir.0).unwrap();
    store.begin_reset().unwrap();
    let local =
        LocalMachine::new(RecordOwner::spawn(store).unwrap()).without_docker_or_volume_plugin();

    let left = local.leave(LeaveRequest::default()).await.unwrap();

    assert_eq!(
        left,
        Left::Left {
            phase: LeftPhase::Resetting,
            reset_warning: None,
        }
    );
}

#[test]
fn directory_holding_only_host_preparation_is_claimed() {
    let dir = TestDir::new("ployzd-state");
    let prepare = dir.0.join(ployz_core::PREPARE_DIR_NAME);
    fs::create_dir_all(&prepare).unwrap();
    fs::write(prepare.join("state.json"), b"{}").unwrap();

    LocalMachineStore::open(&dir.0).unwrap();
    assert_eq!(fs::read(prepare.join("state.json")).unwrap(), b"{}");
}

/// A container id as Docker writes one, for settled names.
const CONTAINER: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

#[test]
fn directory_holding_only_the_observe_store_is_claimed() {
    // The daemon starts `ployzd observe` before it opens its store, and observe makes its
    // store first on a fresh Machine.
    let dir = TestDir::new("ployzd-state");
    let observe = dir.0.join(ployz_core::OBSERVE_DIR_NAME);
    let (crash, settled) = (observe.join("v1/outbox/crash"), observe.join("v1/settled"));
    fs::create_dir_all(&crash).unwrap();
    fs::create_dir_all(&settled).unwrap();
    for (name, bytes) in [
        ("00000000000000000043.reserved", &b""[..]),
        ("00000000000000000043.tmp", b""),
        ("last_seq", b"43"),
        ("last_seq.tmp", b"4"),
        ("dropped", b"0"),
    ] {
        fs::write(crash.join(name), bytes).unwrap();
    }
    fs::write(settled.join(format!("{CONTAINER}-exit-7.tmp")), b"").unwrap();
    fs::write(observe.join("v1/resume-from"), b"1").unwrap();
    fs::write(observe.join("harvester.lock"), b"").unwrap();
    fs::create_dir_all(dir.0.join(ployz_core::PREPARE_DIR_NAME)).unwrap();

    LocalMachineStore::open(&dir.0).unwrap();
    assert_eq!(fs::read(observe.join("v1/resume-from")).unwrap(), b"1");
}

/// Opens a data directory whose `observe` entry `foreign` made, given the data directory
/// and a directory outside it, and checks the claim refused it and left the file `foreign`
/// returns as it was.
fn refuses_foreign_observe(foreign: impl FnOnce(&Path, &Path) -> PathBuf) {
    let (dir, outside) = (TestDir::new("ployzd-state"), TestDir::new("ployzd-outside"));
    fs::create_dir_all(&dir.0).unwrap();
    fs::create_dir_all(&outside.0).unwrap();
    let kept = foreign(&dir.0, &outside.0);
    let before = fs::read(&kept).unwrap();

    assert!(matches!(
        LocalMachineStore::open(&dir.0),
        Err(StoreError::UnownedDataDirectory(_))
    ));
    assert_eq!(fs::read(&kept).unwrap(), before);
}

#[test]
fn a_file_named_observe_is_not_claimed() {
    refuses_foreign_observe(|dir, _| {
        fs::write(dir.join("observe"), b"unrelated").unwrap();
        dir.join("observe")
    });
}

#[test]
fn an_observe_symlink_is_not_claimed() {
    refuses_foreign_observe(|dir, outside| {
        fs::create_dir_all(outside.join("v1")).unwrap();
        fs::write(outside.join("v1/resume-from"), b"1").unwrap();
        std::os::unix::fs::symlink(outside, dir.join("observe")).unwrap();
        outside.join("v1/resume-from")
    });
}

#[test]
fn an_observe_dir_holding_something_else_is_not_claimed() {
    refuses_foreign_observe(|dir, _| {
        fs::create_dir_all(dir.join("observe/v1")).unwrap();
        fs::write(dir.join("observe/notes.txt"), b"unrelated").unwrap();
        dir.join("observe/notes.txt")
    });
}

#[test]
fn an_observe_store_holding_something_else_is_not_claimed() {
    refuses_foreign_observe(|dir, _| {
        fs::create_dir_all(dir.join("observe/v1/settled")).unwrap();
        fs::write(dir.join("observe/v1/data.db"), b"unrelated").unwrap();
        dir.join("observe/v1/data.db")
    });
}

#[test]
fn a_store_file_holding_what_observe_never_writes_is_not_claimed() {
    refuses_foreign_observe(|dir, _| {
        let resume = dir.join("observe/v1/resume-from");
        fs::create_dir_all(resume.parent().unwrap()).unwrap();
        fs::write(&resume, b"user's only copy").unwrap();
        resume
    });
}

#[test]
fn reset_keeps_host_preparation() {
    let dir = TestDir::new("ployzd-state");
    let mut store = LocalMachineStore::open(&dir.0).unwrap();
    let prepare = dir.0.join(ployz_core::PREPARE_DIR_NAME);
    fs::create_dir_all(&prepare).unwrap();
    fs::write(prepare.join("state.json"), b"{}").unwrap();

    store.begin_reset().unwrap();
    store.complete_reset().unwrap();

    assert_eq!(fs::read(prepare.join("state.json")).unwrap(), b"{}");
    assert_eq!(
        fs::read_dir(&dir.0)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<Vec<_>>(),
        vec![std::ffi::OsString::from(ployz_core::PREPARE_DIR_NAME)]
    );
}

#[test]
fn nonempty_directory_without_a_machine_record_is_not_claimed() {
    let dir = TestDir::new("ployzd-state");
    fs::create_dir_all(&dir.0).unwrap();
    let existing = dir.0.join("keep-me");
    fs::write(&existing, b"unrelated").unwrap();

    assert!(matches!(
        LocalMachineStore::open(&dir.0),
        Err(StoreError::UnownedDataDirectory(_))
    ));
    assert_eq!(fs::read(existing).unwrap(), b"unrelated");
}

#[test]
fn reset_stops_if_the_machine_record_changes() {
    let dir = TestDir::new("ployzd-state");
    let mut store = LocalMachineStore::open(&dir.0).unwrap();
    store.begin_reset().unwrap();
    let replacement = LocalMachineRecord::parse(
        LocalMachineBody::Resetting {
            prior: Box::new(LocalMachinePrior::Uninitialized {
                id: ployz_core::MachineId::random(),
            }),
        },
        WireGuardPrivateKey::generate(),
    )
    .unwrap();
    fs::write(
        dir.0.join("machine.json"),
        serde_json::to_vec(&replacement).unwrap(),
    )
    .unwrap();

    assert!(store.complete_reset().is_err());
    assert!(dir.0.exists());
}

#[test]
fn machine_store_is_process_exclusive() {
    let dir = TestDir::new("ployzd-state");
    let store = LocalMachineStore::open(&dir.0).unwrap();

    assert!(matches!(
        LocalMachineStore::open(&dir.0),
        Err(StoreError::AlreadyRunning(_))
    ));
    drop(store);
    LocalMachineStore::open(&dir.0).unwrap();
}

/// What a Machine's first write stages: a new record, written whole.
fn new_record() -> Vec<u8> {
    let first = TestDir::new("ployzd-state");
    drop(LocalMachineStore::open(&first.0).unwrap());
    fs::read(first.0.join("machine.json")).unwrap()
}

/// Opens a data dir holding only `staged` in `.machine.json.tmp`, and returns what was kept
/// aside: `.machine.json.tmp.kept-1`, if anything was.
fn open_with_staged(staged: &[u8]) -> Option<Vec<u8>> {
    let dir = TestDir::new("ployzd-state");
    fs::create_dir_all(&dir.0).unwrap();
    fs::write(dir.0.join(".machine.json.tmp"), staged).unwrap();

    let store = LocalMachineStore::open(&dir.0).unwrap();
    assert_eq!(store.record().phase(), LocalMachinePhase::Uninitialized);
    assert!(!dir.0.join(".machine.json.tmp").exists());
    fs::read(dir.0.join(".machine.json.tmp.kept-1")).ok()
}

/// The `.machine.json.tmp.kept-<n>` files in `dir`, sorted by name, with their bytes.
fn kept_records(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut kept: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap())
        .filter_map(|entry| {
            let name = entry.file_name().into_string().unwrap();
            name.starts_with(".machine.json.tmp.kept-")
                .then(|| (name, fs::read(entry.path()).unwrap()))
        })
        .collect();
    kept.sort();
    kept
}

#[test]
fn a_record_kept_aside_takes_no_restart_down_and_is_kept_once() {
    let dir = TestDir::new("ployzd-state");
    fs::create_dir_all(&dir.0).unwrap();
    let written = new_record();
    let cut = written.get(..written.len() / 2).unwrap().to_vec();
    fs::write(dir.0.join(".machine.json.tmp.kept-1"), &cut).unwrap();
    fs::write(dir.0.join(".ployzd.lock"), b"").unwrap();

    drop(LocalMachineStore::open(&dir.0).unwrap());

    for _ in 0..3 {
        fs::remove_file(dir.0.join("machine.json")).unwrap();
        fs::write(dir.0.join(".machine.json.tmp"), &cut).unwrap();
        drop(LocalMachineStore::open(&dir.0).unwrap());
        assert!(!dir.0.join(".machine.json.tmp").exists());
        assert_eq!(
            kept_records(&dir.0),
            [(".machine.json.tmp.kept-1".to_owned(), cut.clone())]
        );
    }
}

#[test]
fn a_second_interrupted_write_is_kept_beside_the_first() {
    let dir = TestDir::new("ployzd-state");
    fs::create_dir_all(&dir.0).unwrap();
    let written = new_record();
    let first = written.get(..written.len() / 2).unwrap();
    let second = written.get(..written.len() / 3).unwrap();
    fs::write(dir.0.join(".machine.json.tmp.kept-1"), first).unwrap();
    fs::write(dir.0.join(".machine.json.tmp"), second).unwrap();

    drop(LocalMachineStore::open(&dir.0).unwrap());

    assert!(!dir.0.join(".machine.json.tmp").exists());
    assert_eq!(
        kept_records(&dir.0),
        [
            (".machine.json.tmp.kept-1".to_owned(), first.to_vec()),
            (".machine.json.tmp.kept-2".to_owned(), second.to_vec()),
        ]
    );
}

#[test]
fn incompatible_records_are_never_claimed_or_moved_aside() {
    let v1 = String::from_utf8(new_record()).unwrap();
    let old = v1.replacen("body_v1", "body", 1);
    let unknown = v1.replacen("body_v1", "body_v2", 1);
    let hybrid = v1.replacen('{', r#"{"body":{"phase":"uninitialized"},"#, 1);
    let malformed = v1.replace("uninitialized", "private-text");
    for name in ["machine.json", ".machine.json.tmp"] {
        for bytes in [
            &old,
            old.get(..old.len() / 2).unwrap(),
            &unknown,
            &hybrid,
            &malformed,
            "notes",
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join(name);
            fs::write(&path, bytes).unwrap();
            let Err(error) = LocalMachineStore::open(dir.path()) else {
                panic!("claimed {name}")
            };
            assert!(!error.to_string().contains("private-text"));
            assert_eq!(fs::read_to_string(path).unwrap(), bytes);
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        }
    }
}

#[test]
fn the_record_and_setup_directory_must_not_be_symlinks() {
    let root = tempfile::tempdir().unwrap();
    let outside = root.path().join("outside");
    fs::write(&outside, new_record()).unwrap();
    for name in [
        "machine.json",
        ".machine.json.tmp",
        "prepare",
        ".ployzd.lock",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join(name);
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        assert!(LocalMachineStore::open(dir.path()).is_err());
        assert_eq!(fs::read_link(link).unwrap(), outside);
    }
}

#[test]
fn interrupted_initial_write_is_recovered_and_kept_aside() {
    let written = new_record();
    for len in [1, 7, written.len() / 2, written.len() - 2] {
        let cut = written.get(..len).unwrap();
        assert!(open_with_staged(cut).as_deref() == Some(cut));
    }
}

#[test]
fn a_new_record_staged_whole_is_cleared() {
    let written = new_record();
    assert_eq!(open_with_staged(&written), None);
    assert_eq!(open_with_staged(written.strip_suffix(b"\n").unwrap()), None);
}

#[test]
fn completing_catch_up_persists_participation_and_clears_the_target() {
    let dir = TestDir::new("ployzd-state");
    fs::create_dir_all(&dir.0).unwrap();
    let key = WireGuardPrivateKey::generate();
    let assigned = sample_machine(MachineId::random(), key.public_key());
    let record = LocalMachineRecord::parse(
        LocalMachineBody::Joining {
            machine: assigned,
            bootstrap: vec![sample_machine(
                MachineId::random(),
                WireGuardPrivateKey::generate().public_key(),
            )],
            min_store_version: BTreeMap::from([("actor".to_owned(), 4)]),
            awaits_restrictions: false,
        },
        key,
    )
    .unwrap();
    fs::write(
        dir.0.join("machine.json"),
        serde_json::to_vec(&record).unwrap(),
    )
    .unwrap();

    let mut store = LocalMachineStore::open(&dir.0).unwrap();
    store.complete_catch_up().unwrap();
    drop(store);

    let reopened = LocalMachineStore::open(&dir.0).unwrap();
    assert_eq!(reopened.record().phase(), LocalMachinePhase::Participating);
    assert!(reopened.record().min_store_version().is_empty());
    assert!(reopened.record().cluster_network().is_none());
}

#[test]
fn complete_catch_up_requires_joining() {
    let dir = TestDir::new("ployzd-catch-up-not-joining");
    let mut store = LocalMachineStore::open(&dir.0).unwrap();
    assert!(matches!(
        store.complete_catch_up(),
        Err(StoreError::NotJoining)
    ));
}

#[test]
fn selected_endpoint_is_best_effort_local_state() {
    let dir = TestDir::new("ployzd-state");
    let mut store = LocalMachineStore::open(&dir.0).unwrap();
    let peer = MachineId::random();
    let endpoint = SelectedEndpoint(SocketAddr::from(([192, 0, 2, 4], 51820)));
    store
        .persist_selected_endpoints([(peer, endpoint)])
        .unwrap();
    drop(store);

    let reopened = LocalMachineStore::open(&dir.0).unwrap();
    assert_eq!(
        reopened.record().selected_endpoints.get(&peer),
        Some(&endpoint)
    );
}

#[test]
fn opening_joining_without_a_machine_or_key_fails() {
    let dir = TestDir::new("ployzd-joining-without-machine");
    fs::create_dir_all(&dir.0).unwrap();
    let key = serde_json::to_value(WireGuardPrivateKey::generate()).unwrap();
    fs::write(
        dir.0.join("machine.json"),
        serde_json::to_vec(&serde_json::json!({
            "body_v1": {
                "phase": "joining",
                "bootstrap": [],
                "min_store_version": { "actor": 1 }
            },
            "wireguard_private_key": key,
            "management_secret": ManagementSecret::generate(),
        }))
        .unwrap(),
    )
    .unwrap();
    assert!(LocalMachineStore::open(&dir.0).is_err());

    let dir = TestDir::new("ployzd-joining-without-key");
    fs::create_dir_all(&dir.0).unwrap();
    let assigned = sample_machine(
        MachineId::random(),
        WireGuardPrivateKey::generate().public_key(),
    );
    fs::write(
        dir.0.join("machine.json"),
        serde_json::to_vec(&serde_json::json!({
            "body_v1": {
                "phase": "joining",
                "machine": assigned,
                "bootstrap": [],
                "min_store_version": { "actor": 1 }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    assert!(LocalMachineStore::open(&dir.0).is_err());
}

#[test]
fn uninitialized_cannot_persist_a_machine() {
    let dir = TestDir::new("ployzd-uninitialized-no-machine");
    let store = LocalMachineStore::open(&dir.0).unwrap();
    assert!(store.record().machine().is_none());
    let persisted: serde_json::Value =
        serde_json::from_slice(&fs::read(dir.0.join("machine.json")).unwrap()).unwrap();
    let body = persisted.get("body_v1").expect("persisted body");
    assert_eq!(
        body.get("phase").and_then(serde_json::Value::as_str),
        Some("uninitialized")
    );
    assert!(body.get("machine").is_none());
}

#[test]
fn legal_bodies_round_trip() {
    let key = WireGuardPrivateKey::generate();
    let machine = sample_machine(MachineId::random(), key.public_key());
    let peer = sample_machine(
        MachineId::random(),
        WireGuardPrivateKey::generate().public_key(),
    );
    let records = [
        LocalMachineRecord::parse(
            LocalMachineBody::Uninitialized {
                id: MachineId::random(),
            },
            key.clone(),
        )
        .unwrap(),
        LocalMachineRecord::parse(
            LocalMachineBody::Joining {
                machine: machine.clone(),
                bootstrap: vec![peer.clone()],
                min_store_version: BTreeMap::from([("actor".into(), 4)]),
                awaits_restrictions: false,
            },
            key.clone(),
        )
        .unwrap(),
        {
            let mut record = LocalMachineRecord::parse(
                LocalMachineBody::Participating {
                    machine: machine.clone(),
                    origin: ParticipationOrigin::Founder {
                        cluster: ployzd::machine::FoundingCluster {
                            network: "10.210.0.0/16".parse().unwrap(),
                            recovery: None,
                            grant: None,
                        },
                    },
                },
                key.clone(),
            )
            .unwrap();
            record.wireguard_mtu = Some(1400);
            record
        },
        LocalMachineRecord::parse(
            LocalMachineBody::Participating {
                machine: machine.clone(),
                origin: ParticipationOrigin::Join {
                    bootstrap: vec![peer],
                },
            },
            key.clone(),
        )
        .unwrap(),
        LocalMachineRecord::parse(
            LocalMachineBody::Resetting {
                prior: Box::new(LocalMachinePrior::Participating {
                    machine,
                    origin: ParticipationOrigin::Join {
                        bootstrap: vec![sample_machine(
                            MachineId::random(),
                            WireGuardPrivateKey::generate().public_key(),
                        )],
                    },
                }),
            },
            key,
        )
        .unwrap(),
    ];
    let founder = serde_json::to_value(&records[2]).unwrap();
    let founder = founder.get("body_v1").unwrap().as_object().unwrap();
    assert_eq!(
        founder.get("origin").and_then(serde_json::Value::as_str),
        Some("founder")
    );
    assert!(founder.get("bootstrap").is_none());
    let join = serde_json::to_value(&records[3]).unwrap();
    let join = join.get("body_v1").unwrap().as_object().unwrap();
    assert_eq!(
        join.get("origin").and_then(serde_json::Value::as_str),
        Some("join")
    );
    assert!(join.get("cluster").is_none());
    for record in records {
        let loaded: LocalMachineRecord =
            serde_json::from_slice(&serde_json::to_vec(&record).unwrap()).unwrap();
        assert_eq!(loaded, record);
    }
}

#[test]
fn pre_616_participating_authority_shape_is_not_migrated() {
    let key = WireGuardPrivateKey::generate();
    let machine = sample_machine(MachineId::random(), key.public_key());
    let record = LocalMachineRecord::parse(
        LocalMachineBody::Participating {
            machine,
            origin: ParticipationOrigin::Join {
                bootstrap: vec![sample_machine(
                    MachineId::random(),
                    WireGuardPrivateKey::generate().public_key(),
                )],
            },
        },
        key,
    )
    .unwrap();
    let mut legacy = serde_json::to_value(record).unwrap();
    let body = legacy.get_mut("body_v1").unwrap().as_object_mut().unwrap();
    body.remove("origin");
    body.insert("founding_cluster".into(), serde_json::Value::Null);

    assert!(serde_json::from_value::<LocalMachineRecord>(legacy).is_err());
}

fn sample_machine(id: MachineId, public_key: ployz_core::WireGuardPublicKey) -> Machine {
    Machine {
        labels: Default::default(),
        accepts_builds: true,
        accepts_services: true,
        accepts_ingress: true,
        id,
        name: MachineName::parse("machine").unwrap(),
        subnet: "10.210.1.0/24".parse().unwrap(),
        public_key,
        public_ip: None,
        advertised_endpoints: vec![AdvertisedEndpoint("192.0.2.1:51820".parse().unwrap())],
        runtime: Default::default(),
        join_approval: None,
        build_concurrency: None,
    }
}

#[test]
fn local_record_decoding_rejects_incoherent_identity_and_empty_join_payloads() {
    let key = WireGuardPrivateKey::generate();
    let machine = sample_machine(MachineId::random(), key.public_key());
    let peer = sample_machine(
        MachineId::random(),
        WireGuardPrivateKey::generate().public_key(),
    );
    let valid = serde_json::json!({
        "body_v1": { "phase": "joining", "machine": machine, "bootstrap": [peer] },
        "wireguard_private_key": key,
        "management_secret": ManagementSecret::generate(),
        "management_clients": {},
        "pinned_addresses": {"public_ip":false,"advertised_endpoints":false},
    });
    assert!(serde_json::from_value::<LocalMachineRecord>(valid.clone()).is_ok());
    for (path, value) in [
        (
            "/body_v1/machine/public_key",
            serde_json::to_value(WireGuardPrivateKey::generate().public_key()).unwrap(),
        ),
        (
            "/body_v1/machine/advertised_endpoints",
            serde_json::json!([]),
        ),
        ("/body_v1/bootstrap", serde_json::json!([])),
    ] {
        let mut malformed = valid.clone();
        *malformed.pointer_mut(path).unwrap() = value;
        for phase in ["joining", "participating", "resetting"] {
            let mut record = malformed.clone();
            let body = record.get_mut("body_v1").unwrap();
            if phase == "participating" {
                *body.get_mut("phase").unwrap() = serde_json::json!(phase);
                body.as_object_mut()
                    .unwrap()
                    .insert("origin".into(), serde_json::json!("join"));
            } else if phase == "resetting" {
                let prior = body.take();
                *body = serde_json::json!({"phase": phase, "prior": prior});
            }
            let body = serde_json::from_value::<LocalMachineBody>(body.clone()).unwrap();
            assert!(
                LocalMachineRecord::parse(body, key.clone()).is_err(),
                "{phase} constructor accepted invalid {path}"
            );
            assert!(
                serde_json::from_value::<LocalMachineRecord>(record).is_err(),
                "{phase} accepted invalid {path}"
            );
        }
    }
}

#[tokio::test]
async fn join_rejects_empty_local_endpoints_without_changing_the_durable_record() {
    let dir = TestDir::new("ployzd-empty-join-endpoints");
    let local =
        LocalMachine::new(RecordOwner::spawn(LocalMachineStore::open(&dir.0).unwrap()).unwrap());
    let original = local.record();
    let mut assigned = sample_machine(original.id(), original.private_key().public_key());
    let peer = sample_machine(
        MachineId::random(),
        WireGuardPrivateKey::generate().public_key(),
    );
    assigned.advertised_endpoints.clear();
    assert!(matches!(
        local
            .enroll(EnrollRequest {
                role: EnrollAs::Member {
                    pin: None,
                    registration: Registered {
                        assigned_machine: assigned,
                        visible_peers: vec![peer],
                        target_versions: BTreeMap::new(),
                        sealing_key: None,
                        devices: Vec::new(),
                        grants: Vec::new(),
                        restrictions: None,
                    },
                },
                wireguard_mtu: None,
                pinned: Default::default(),
            })
            .await,
        Err(LocalMachineError::Store(StoreError::MissingEndpoints))
    ));
    assert_eq!(local.record(), original);
}

#[test]
fn data_directory_errors_render_paths_without_debug_quotes() {
    let path = std::path::PathBuf::from("/var/lib/café data\n\u{1b}[2J");
    for error in [
        StoreError::AlreadyRunning(path.clone()),
        StoreError::UnsafeDataDirectory(path.clone()),
        StoreError::UnownedDataDirectory(path.clone()),
        StoreError::OwnershipLost(path.clone()),
        StoreError::ResetPreparationLost(path),
    ] {
        let message = error.to_string();
        assert!(
            message.ends_with(r"/var/lib/café data\n\u{1b}[2J"),
            "{message}"
        );
        assert!(!message.contains('"'), "{message}");
    }
}

#[test]
fn data_directory_errors_preserve_non_utf8_bytes() {
    use std::os::unix::ffi::OsStringExt;
    for byte in [0xfe, 0xff] {
        let mut bytes = "/var/lib/café-".as_bytes().to_vec();
        bytes.push(byte);
        let path = std::path::PathBuf::from(std::ffi::OsString::from_vec(bytes));
        let error = StoreError::UnownedDataDirectory(path).to_string();
        assert!(
            error.ends_with(&format!(r"/var/lib/café-\x{byte:02x}")),
            "{error}"
        );
        assert!(!error.contains('\u{fffd}'), "{error}");
    }
}

#[test]
fn local_record_rejects_incomplete_management_client_slots() {
    let dir = TestDir::new("ployzd-invalid-management-clients");
    let store = LocalMachineStore::open(&dir.0).unwrap();
    let valid = serde_json::to_value(store.record()).unwrap();
    let key = serde_json::to_value([1_u8; 32]).unwrap();
    for clients in [
        serde_json::json!({"cloud": {"state": "active"}}),
        serde_json::json!({"cloud": {"state": "pending"}}),
        serde_json::json!({"cloud": {"state": "rotating", "accepted": key}}),
        serde_json::json!({"cloud": {"state": "enrolling", "accepted": key}}),
        serde_json::json!({"cloud": {"state": "cleared"}}),
        serde_json::json!({"cloud": {"state": "cleared", "was": {"state": "cleared"}}}),
        serde_json::json!({"cloud": {"state": "cleared", "was": {"state": "active"}}}),
        serde_json::json!({"cloud": {"state": "cleared", "was": {"state": "active", "accepted": key}, "secret": "s"}}),
        serde_json::json!({"cloud": {"state": "cleared", "was": {"state": "active", "accepted": key, "secret": "s"}}}),
        serde_json::json!({"Cloud": {"state": "active", "accepted": key}}),
    ] {
        let mut invalid = valid.clone();
        invalid
            .as_object_mut()
            .unwrap()
            .insert("management_clients".into(), clients);
        assert!(serde_json::from_value::<LocalMachineRecord>(invalid).is_err());
    }
}

#[test]
fn local_record_refuses_unknown_management_client_slot_fields() {
    let dir = TestDir::new("ployzd-strict-management-clients");
    let store = LocalMachineStore::open(&dir.0).unwrap();
    let valid = serde_json::to_value(store.record()).unwrap();
    let key = serde_json::to_value([1_u8; 32]).unwrap();
    let mut extended = valid.clone();
    extended.as_object_mut().unwrap().insert(
        "management_clients".into(),
        serde_json::json!({"cloud": {"state": "active", "accepted": key, "secret": "s"}}),
    );
    // Key material fails closed: an unknown slot field may be a secret.
    assert!(serde_json::from_value::<LocalMachineRecord>(extended).is_err());

    assert_eq!(
        valid.get("management_clients"),
        Some(&serde_json::json!({}))
    );
    serde_json::from_value::<LocalMachineRecord>(valid).unwrap();
}

/// A record from a build before Management Clients has no `management_clients`.
/// Reading it as "no slots" would silently forget the admitted Cloud key.
#[test]
fn local_record_without_management_clients_fails_to_load() {
    let dir = TestDir::new("ployzd-record-without-management-clients");
    let store = LocalMachineStore::open(&dir.0).unwrap();
    let mut earlier = serde_json::to_value(store.record()).unwrap();
    let record = earlier.as_object_mut().unwrap();
    record.remove("management_clients");
    record.insert(
        "cloud_access".into(),
        serde_json::json!({ "state": "active", "accepted": vec![1_u8; 32] }),
    );
    assert!(serde_json::from_value::<LocalMachineRecord>(earlier).is_err());
}

#[tokio::test]
async fn a_founding_keeps_what_granted_it_across_reopens() {
    let claim = ployz_core::FoundingClaim::of_pairing("ppair_fake");
    for (grant, expected) in [
        (
            Some(ployz_core::FoundingGrant::Claim { claim }),
            ployz_core::Founding::Claim { claim },
        ),
        (
            Some(ployz_core::FoundingGrant::Standalone),
            ployz_core::Founding::Standalone,
        ),
        // A client from before 0.3.15 doesn't say what granted its founding.
        (None, ployz_core::Founding::Unrecorded),
    ] {
        let dir = TestDir::new("ployzd-founding-grant");
        // A Cloud founding trusts only the key its install line armed.
        ployz_core::first_key::FirstKeyFile::beside(&dir.0)
            .lock()
            .unwrap()
            .arm(&ployz_core::first_key::LineKey::Device {
                key: ployz_core::DeviceKey::from_bytes([7; 32]),
            })
            .unwrap();
        let local = LocalMachine::new(
            RecordOwner::spawn(LocalMachineStore::open(&dir.0).unwrap()).unwrap(),
        )
        .without_docker_or_volume_plugin();
        local
            .enroll(EnrollRequest {
                role: EnrollAs::Founder {
                    initial_policy: Default::default(),
                    name: MachineName::parse("first").unwrap(),
                    cluster_network: "10.210.0.0/16".parse().unwrap(),
                    public_ip: None,
                    advertised_endpoints: vec![AdvertisedEndpoint(
                        "192.0.2.1:51820".parse().unwrap(),
                    )],
                    grant,
                },
                wireguard_mtu: None,
                pinned: Default::default(),
            })
            .await
            .unwrap();
        assert_eq!(local.record().founding(), expected);
        drop(local);
        assert_eq!(
            LocalMachineStore::open(&dir.0).unwrap().record().founding(),
            expected
        );

        // A record founded before the daemon kept its grant.
        let path = dir.0.join("machine.json");
        let mut persisted: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        let kept = persisted
            .pointer_mut("/body_v1/cluster")
            .and_then(serde_json::Value::as_object_mut)
            .unwrap()
            .remove("grant");
        assert_eq!(kept.is_some(), grant.is_some());
        fs::write(&path, persisted.to_string()).unwrap();
        assert_eq!(
            LocalMachineStore::open(&dir.0).unwrap().record().founding(),
            ployz_core::Founding::Unrecorded
        );
    }
}
