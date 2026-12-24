//! Departure runs on every path that resets this Machine or installs it afresh, and a
//! plain Deploy mounts a Volume only on its writer.

use ployz_core::{
    AdvertisedEndpoint, EnrollAs, EnrollRequest, Enrolled, LeaveRequest, LocalMachinePhase,
    MachineId, MachineName, RemovedMember, RpcErrorCode,
};
use serde_json::json;

use super::{Error, LocalMachine};
use crate::{
    docker::test_support::{FakeDocker, fake_runtime_with, provisioned_source, spec_with_sources},
    machine::{LocalMachineStore, RecordOwner},
    storage::test_support::FakePlugin,
};

struct Harness {
    local: LocalMachine,
    plugin: FakePlugin,
    docker: FakeDocker,
    data_dir: std::path::PathBuf,
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.data_dir);
    }
}

fn initialize_request() -> EnrollRequest {
    EnrollRequest {
        role: EnrollAs::Founder {
            initial_policy: Default::default(),
            name: MachineName::parse("local").unwrap(),
            cluster_network: "10.210.0.0/16".parse().unwrap(),
            public_ip: None,
            advertised_endpoints: vec![AdvertisedEndpoint("192.0.2.1:51820".parse().unwrap())],
            grant: None,
        },
        wireguard_mtu: None,
        pinned: Default::default(),
    }
}

async fn harness(initialized: bool) -> Harness {
    let data_dir = std::env::temp_dir().join(format!("ployzd-departure-{}", MachineId::random()));
    std::fs::create_dir_all(&data_dir).unwrap();
    let mut store = LocalMachineStore::open(&data_dir).unwrap();
    if initialized {
        store.enroll(initialize_request()).unwrap();
    }
    let plugin = FakePlugin::default();
    for route in ["Storage.Demote", "Storage.Seal"] {
        plugin.reply(
            route,
            json!({"Ok": {"demoted": ["data"], "stuck": [], "failed": []}}),
        );
    }
    let (client, _server) = plugin.serve(&data_dir);
    let (runtime, docker) = fake_runtime_with(FakeDocker {
        named_containers: Some(Default::default()),
        ..Default::default()
    })
    .await;
    let owner = RecordOwner::spawn(store).unwrap();
    let local = LocalMachine::new(owner)
        .with_containers(Some(runtime))
        .with_plugin(client)
        // `true` lists no pools, which reads as ZFS ready whatever the host has.
        .with_zpool("true");
    Harness {
        local,
        plugin,
        docker,
        data_dir,
    }
}

fn forgot_data(docker: &FakeDocker) -> bool {
    docker
        .requests
        .lock()
        .unwrap()
        .iter()
        .any(|(method, path)| method == "DELETE" && path.ends_with("/volumes/data"))
}

fn join_request(record: &crate::machine::LocalMachineRecord) -> EnrollRequest {
    crate::machine::test_support::ApprovingCluster::new(1).join(record)
}

#[tokio::test]
async fn leave_departs_storage_before_the_phase_commits() {
    let test = harness(true).await;
    test.local.leave(LeaveRequest::default()).await.unwrap();
    assert_eq!(test.plugin.routes_called(), ["Storage.Demote"]);
    assert!(forgot_data(&test.docker));
    assert_eq!(test.local.record().phase(), LocalMachinePhase::Resetting);
}

/// A Leave warns only while its own record lists other Servers: no withdrawal of it
/// arrived, so its old Cluster may still list it. Alone, or once withdrawn, it is quiet.
#[tokio::test]
async fn leave_warns_while_other_servers_still_list_this_one() {
    for (case, peer_listed, withdrawn, warned) in [
        ("alone", false, false, false),
        ("beside a peer", true, false, true),
        ("withdrawn", true, true, false),
    ] {
        let test = harness(true).await;
        let remote = LocalMachineStore::open(test.data_dir.join("peer")).unwrap();
        let peer = crate::machine::test_support::ApprovingCluster::new(1).assigned(remote.record());
        test.local
            .owner()
            .mutate(move |store| {
                let own = store.record().machine().unwrap().clone();
                let mut rows = vec![own.clone()];
                rows.extend(peer_listed.then_some(peer));
                store.set_assignments_for_test(rows);
                if withdrawn {
                    store
                        .remove_members(&[RemovedMember {
                            id: own.id,
                            public_key: Some(own.public_key),
                        }])
                        .unwrap();
                }
            })
            .await
            .unwrap();

        let left = test.local.leave(LeaveRequest::default()).await.unwrap();
        let ployz_core::Left::Left { reset_warning, .. } = left else {
            panic!("{case}: Leave refused: {left:?}");
        };
        assert_eq!(reset_warning.is_some(), warned, "{case}: {reset_warning:?}");
        if let Some(warning) = reset_warning {
            assert!(warning.contains("joining"), "{case}: {warning}");
        }
        assert_eq!(test.local.record().phase(), LocalMachinePhase::Resetting);
    }
}

#[tokio::test]
async fn initialize_departs_storage_a_prior_identity_left_behind_keeping_every_copy() {
    let test = harness(false).await;
    test.local.enroll(initialize_request()).await.unwrap();
    assert_eq!(test.plugin.routes_called(), ["Storage.Seal"]);
    assert!(forgot_data(&test.docker));
}

/// A forgotten Server keeps its mirrors, and one may be a Volume's last copy. Joining it
/// again must not destroy them (#3591): the join departs through the seal, never through
/// the demote that destroys pulled mirrors.
#[tokio::test]
async fn join_departs_storage_a_prior_identity_left_behind_keeping_every_mirror() {
    let test = harness(false).await;
    let request = join_request(&test.local.record());
    test.local.enroll(request).await.unwrap();
    assert_eq!(test.plugin.routes_called(), ["Storage.Seal"]);
    assert!(forgot_data(&test.docker));
}

#[tokio::test]
async fn a_failed_departure_keeps_the_machine_in_place() {
    let test = harness(true).await;
    let before = test.local.record();
    test.plugin.reply(
        "Storage.Demote",
        json!({"Err": {"code": "internal", "message": "zfs rename failed", "details": null}}),
    );
    let error = test.local.leave(LeaveRequest::default()).await.unwrap_err();
    assert!(
        matches!(&error, Error::Cleanup(message) if message.contains("zfs rename failed")),
        "{error}"
    );
    assert_eq!(
        test.local.record().phase(),
        LocalMachinePhase::Participating
    );
    assert!(!forgot_data(&test.docker));
    assert_eq!(test.local.record().assignments(), before.assignments());
    test.local.unless_departing().await.unwrap();
}

#[tokio::test]
async fn a_leave_without_docker_refuses_and_keeps_the_machine_in_place() {
    let test = harness(true).await;
    let local = test.local.clone().with_containers(None);
    let error = local.leave(LeaveRequest::default()).await.unwrap_err();
    assert!(
        matches!(&error, Error::Cleanup(message) if message.contains("start Docker")),
        "{error}"
    );
    assert!(test.plugin.routes_called().is_empty());
    assert_eq!(local.record().phase(), LocalMachinePhase::Participating);
}

#[tokio::test]
async fn an_enroll_without_docker_refuses_and_stays_uninitialized() {
    let test = harness(false).await;
    let local = test.local.clone().with_containers(None);
    let error = local.enroll(initialize_request()).await.unwrap_err();
    assert!(
        matches!(&error, Error::Cleanup(message) if message.contains("start Docker")),
        "{error}"
    );
    assert!(test.plugin.routes_called().is_empty());
    assert_eq!(local.record().phase(), LocalMachinePhase::Uninitialized);
}

#[tokio::test]
async fn a_departure_with_a_stuck_copy_forgets_the_demoted_and_fails_naming_it() {
    let test = harness(true).await;
    test.plugin.reply(
        "Storage.Demote",
        json!({"Ok": {"demoted": ["data"], "stuck": ["seed"], "failed": []}}),
    );
    let error = test.local.leave(LeaveRequest::default()).await.unwrap_err();
    assert!(
        matches!(&error, Error::Cleanup(message) if message.contains("seed")),
        "{error}"
    );
    assert!(forgot_data(&test.docker));
    assert_eq!(
        test.local.record().phase(),
        LocalMachinePhase::Participating
    );
}

#[tokio::test]
async fn a_name_docker_keeps_still_forgets_the_rest_and_reports_beside_the_stuck() {
    let test = harness(true).await;
    test.plugin.reply(
        "Storage.Demote",
        json!({"Ok": {"demoted": ["held", "data"], "stuck": ["seed"], "failed": []}}),
    );
    test.docker.volume_users.lock().unwrap().insert(
        "held".into(),
        vec![json!({"Id": "a".repeat(64), "Labels": {}})],
    );
    let error = test.local.leave(LeaveRequest::default()).await.unwrap_err();
    let Error::Cleanup(message) = &error else {
        panic!("{error}");
    };
    assert!(message.contains("Docker kept Volume held"), "{message}");
    assert!(message.contains("seed did not stop"), "{message}");
    assert!(forgot_data(&test.docker));
    assert_eq!(
        test.local.record().phase(),
        LocalMachinePhase::Participating
    );
}

#[tokio::test]
async fn a_departure_with_a_failed_volume_forgets_the_demoted_and_fails_with_its_reason() {
    let test = harness(true).await;
    test.plugin.reply(
        "Storage.Demote",
        json!({"Ok": {
            "demoted": ["data"],
            "stuck": ["web"],
            "failed": [{"name": "seed", "reason": "zfs rename failed: dataset is busy"}],
        }}),
    );
    let error = test.local.leave(LeaveRequest::default()).await.unwrap_err();
    let Error::Cleanup(message) = &error else {
        panic!("{error}");
    };
    assert!(message.contains("web did not stop"), "{message}");
    assert!(
        message.contains("seed did not depart: zfs rename failed: dataset is busy"),
        "{message}"
    );
    assert!(!message.contains("seed did not stop"), "{message}");
    assert!(forgot_data(&test.docker));
    assert_eq!(
        test.local.record().phase(),
        LocalMachinePhase::Participating
    );
}

fn fresh_data(first_on: Option<MachineId>) -> ployz_core::VolumeSource {
    born_data(first_on, false)
}

fn born_data(first_on: Option<MachineId>, restored: bool) -> ployz_core::VolumeSource {
    data_from(None, first_on, restored)
}

fn data_from(
    adopts: Option<MachineId>,
    first_on: Option<MachineId>,
    restored: bool,
) -> ployz_core::VolumeSource {
    ployz_core::RawVolumeSource::Provisioned {
        name: "data".parse().unwrap(),
        maximum_bytes: ployz_core::ProvisionedVolumeMaximumBytes::new(
            std::num::NonZeroU64::new(1_073_741_824).unwrap(),
        ),
        labels: Default::default(),
        birth: Some(ployz_core::VolumeBirth {
            namespace: ployz_core::Namespace::parse("app").unwrap(),
            name: "data".into(),
            made_at: ployz_core::authority::Timestamp::now(),
            nonce: ployz_core::BirthNonce::from_bytes([1; 16]),
            adopts,
            first_on,
            restored,
        }),
    }
    .admit()
    .unwrap()
}

fn inspection(copy: serde_json::Value) -> serde_json::Value {
    json!({"Ok": {
        "copy": copy,
        "read": {"kind": "pool", "name": "ployz", "health": "ONLINE", "by": "file"},
        "pinned": [],
    }})
}

#[tokio::test]
async fn a_plain_deploy_mounts_only_on_the_writer() {
    let root = |readonly: bool| json!({"kind": "root", "readonly": readonly, "newest": null});
    let slot = json!({"kind": "slot", "slot": "1", "readonly": true, "newest": null});
    let legacy = || provisioned_source("data", 1_073_741_824);
    for (case, source, copy, refusal) in [
        ("fresh name", fresh_data(None), json!(null), None),
        ("writable root", legacy(), root(false), None),
        (
            "slot held",
            legacy(),
            slot,
            Some("Volume data has no writer; local holds its only copy"),
        ),
        ("read-only root", legacy(), root(true), Some("mid-run")),
    ] {
        let test = harness(true).await;
        test.plugin
            .reply("Storage.Prepare", json!({"Ok": ["app_data"]}));
        test.plugin.reply("Volume.Inspect", inspection(copy));
        let spec = spec_with_sources(vec![source]);
        let result = test
            .local
            .prepare_volumes(vec![ployz_core::ServiceStorageSpec::from(&spec)])
            .await;
        assert!(
            !test
                .docker
                .requests
                .lock()
                .unwrap()
                .iter()
                .any(|(method, path)| method == "POST" && path.ends_with("/volumes/create")),
            "{case}: checking capacity created a writable root without an authorized Create"
        );
        let prepared = test
            .plugin
            .routes_called()
            .contains(&"Storage.Prepare".to_owned());
        match refusal {
            None => {
                assert!(result.is_ok(), "{case}: {result:?}");
                assert!(prepared, "{case}: the plugin prepares an admitted mount");
            }
            Some(text) => {
                let Err(Error::StoragePreparation(error)) = result else {
                    panic!("{case}: {result:?}");
                };
                assert_eq!(error.code, RpcErrorCode::Conflict, "{case}: {error:?}");
                assert!(error.message.contains(text), "{case}: {}", error.message);
                assert!(
                    !error.message.contains("restore"),
                    "{case}: {}",
                    error.message
                );
                assert!(!prepared, "{case}: a refused mount is never prepared");
            }
        }
    }
}

#[tokio::test]
async fn only_the_first_server_can_make_the_exclusive_root() {
    let namespace = ployz_core::Namespace::parse("app").unwrap();
    let test = harness(true).await;
    let here = test.local.record().id();
    test.plugin.reply("Volume.Inspect", inspection(json!(null)));
    for target in [None, Some(MachineId::random()), Some(here)] {
        let spec = spec_with_sources(vec![fresh_data(target)]);
        let result = test
            .local
            .create_container(
                ployz_core::ContainerKind::ServiceContainer,
                &namespace,
                &spec,
                None,
                None,
                None,
            )
            .await;
        let created = test
            .docker
            .requests
            .lock()
            .unwrap()
            .iter()
            .any(|(method, path)| method == "POST" && path.ends_with("/volumes/create"));
        assert_eq!(
            created,
            target == Some(here),
            "target {target:?}: {result:?}"
        );
        if target != Some(here) {
            assert!(matches!(result, Err(Error::Unavailable(_))), "{result:?}");
        }
    }
}

#[tokio::test]
async fn a_silent_peer_holds_back_every_mount_but_the_writer_s() {
    let writer = json!({"kind": "root", "readonly": false, "newest": null});
    let adopted = |here| data_from(Some(here), None, false);
    let legacy = |_| provisioned_source("data", 1_073_741_824);
    silent_peer_mount("a first copy", |_| fresh_data(None), json!(null), false).await;
    silent_peer_mount("an unstamped root", adopted, writer.clone(), false).await;
    silent_peer_mount("the writer", legacy, writer, true).await;
}

/// Prepares `source` on a Server that holds `copy` while its one peer doesn't answer.
async fn silent_peer_mount(
    case: &str,
    source: impl FnOnce(MachineId) -> ployz_core::VolumeSource,
    copy: serde_json::Value,
    mounts: bool,
) {
    let test = harness(true).await;
    let remote = LocalMachineStore::open(test.data_dir.join("peer")).unwrap();
    let peer = crate::machine::test_support::ApprovingCluster::new(1).assigned(remote.record());
    let name = peer.name.clone();
    test.local
        .owner()
        .mutate(move |store| {
            let own = store.record().machine().unwrap().clone();
            store.set_assignments_for_test(vec![own, peer]);
        })
        .await
        .unwrap();
    test.plugin.reply("Volume.Inspect", inspection(copy));
    test.plugin
        .reply("Storage.Prepare", json!({"Ok": ["app_data"]}));
    let spec = spec_with_sources(vec![source(test.local.record().id())]);
    let result = test
        .local
        .prepare_volumes(vec![ployz_core::ServiceStorageSpec::from(&spec)])
        .await;
    match result {
        Ok(_) => assert!(mounts, "{case} mounted"),
        Err(Error::ServersSilent(silent)) => {
            assert!(!mounts, "{case} waited for {silent:?}");
            assert_eq!(silent, [name], "{case}");
        }
        Err(error) => panic!("{case}: {error:?}"),
    }
    assert_eq!(
        test.plugin
            .routes_called()
            .contains(&"Storage.Prepare".to_owned()),
        mounts,
        "{case}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn every_mount_is_inspected_before_admitting_a_fresh_volume() {
    let slot = json!({"kind": "slot", "slot": "1", "readonly": true, "newest": null});
    let root = json!({"kind": "root", "readonly": false, "newest": null});
    for (source, first, second, refusal) in [
        (
            fresh_data(None),
            json!(null),
            Some(root.clone()),
            "membership changed during peer inspection",
        ),
        (
            provisioned_source("data", 1_073_741_824),
            slot,
            None,
            "Volume data has no writer; local holds its only copy",
        ),
        (
            provisioned_source("data", 1_073_741_824),
            root,
            None,
            "zpool unreadable",
        ),
    ] {
        let test = harness(true).await;
        let spec = spec_with_sources(vec![source, provisioned_source("logs", 1_073_741_824)]);
        test.plugin.reply("Volume.Inspect", inspection(first));
        let owner = test.local.owner().clone();
        let calls = test.plugin.calls.clone();
        let replies = test.plugin.replies.clone();
        test.plugin.on("Volume.Inspect", move || {
            if calls
                .lock()
                .unwrap()
                .last()
                .unwrap()
                .1
                .get("name")
                .and_then(serde_json::Value::as_str)
                != Some("app_logs")
            {
                return;
            }
            let reply = if let Some(copy) = &second {
                // A withdrawal during the last inspection invalidates apparent absence
                // on the first mount. Its former peer may still hold the data.
                tokio::task::block_in_place(|| {
                    owner.mutate_blocking(|store| {
                        store.remove_members(&[RemovedMember {
                            id: MachineId::random(),
                            public_key: None,
                        }])
                    })
                })
                .unwrap()
                .unwrap();
                inspection(copy.clone())
            } else {
                json!({"Err": {"code": "internal", "message": "zpool unreadable", "details": null}})
            };
            replies
                .lock()
                .unwrap()
                .insert("Volume.Inspect".into(), reply);
        });
        let result = test
            .local
            .prepare_volumes(vec![ployz_core::ServiceStorageSpec::from(&spec)])
            .await;
        let message = match result {
            Err(Error::StoragePreparation(error)) => error.message,
            Err(error) => ployz_core::error_chain::inline(&error).to_string(),
            Ok(prepared) => panic!("{prepared:?}"),
        };
        assert!(message.contains(refusal), "{message}");
        assert!(
            test.plugin
                .calls
                .lock()
                .unwrap()
                .iter()
                .any(|(route, request)| route == "Volume.Inspect" && request["name"] == "app_logs")
        );
        assert!(
            !test
                .plugin
                .routes_called()
                .contains(&"Storage.Prepare".to_owned())
        );
    }
}

#[tokio::test]
async fn a_resumed_join_does_not_depart_again() {
    let test = harness(false).await;
    let request = join_request(&test.local.record());
    let first = test.local.enroll(request.clone()).await.unwrap();
    let again = test.local.enroll(request).await.unwrap();
    assert_eq!(again, first);
    assert_eq!(test.plugin.routes_called(), ["Storage.Seal"]);
}

#[tokio::test]
async fn a_refused_enroll_does_not_depart() {
    let test = harness(true).await;
    let mut request = initialize_request();
    if let EnrollAs::Founder { name, .. } = &mut request.role {
        *name = MachineName::parse("other").unwrap();
    }
    let refused = test.local.enroll(request).await.unwrap();
    assert!(matches!(refused, Enrolled::Refused { .. }), "{refused:?}");
    assert!(test.plugin.routes_called().is_empty());
    assert!(!forgot_data(&test.docker));
}

/// A Server wiped and enrolled again over the bridge its earlier enrollment left, with
/// that enrollment's containers on it, refuses before it departs or installs (#3405).
#[tokio::test]
async fn an_enroll_over_an_earlier_enrollments_bridge_refuses_naming_its_containers() {
    let test = harness(false).await;
    *test.docker.network.lock().unwrap() = Some(json!({
        "Id": "earlier",
        "Name": "ployz",
        "Labels": {"ployzd.managed": ""},
        "IPAM": {"Config": [{"Subnet": "10.210.9.0/24", "Gateway": "10.210.9.1"}]},
        "Containers": {"a1": {"Name": "ployz-ingress"}, "b2": {"Name": "ployz-workspace"}},
    }));
    let refused = test.local.enroll(initialize_request()).await.unwrap();
    let Enrolled::Refused { error, now } = refused else {
        panic!("{refused:?}");
    };
    assert_eq!(error.code, RpcErrorCode::Conflict);
    assert!(
        error
            .message
            .contains("run `docker rm -f ployz-ingress ployz-workspace`"),
        "{}",
        error.message
    );
    assert_eq!(now.phase, LocalMachinePhase::Uninitialized);
    assert_eq!(
        test.local.record().phase(),
        LocalMachinePhase::Uninitialized
    );
    assert!(test.plugin.routes_called().is_empty());
    assert!(!forgot_data(&test.docker));
}

#[tokio::test]
async fn a_join_whose_departure_fails_stays_uninitialized_and_retries() {
    let test = harness(false).await;
    let request = join_request(&test.local.record());
    test.plugin.reply(
        "Storage.Seal",
        json!({"Err": {"code": "internal", "message": "zfs rename failed", "details": null}}),
    );
    let error = test.local.enroll(request.clone()).await.unwrap_err();
    assert!(matches!(error, Error::Cleanup(_)), "{error}");
    assert_eq!(
        test.local.record().phase(),
        LocalMachinePhase::Uninitialized
    );

    test.plugin.reply(
        "Storage.Seal",
        json!({"Ok": {"demoted": ["data"], "stuck": [], "failed": []}}),
    );
    test.local.enroll(request).await.unwrap();
    assert_eq!(
        test.plugin.routes_called(),
        ["Storage.Seal", "Storage.Seal"]
    );
    assert_eq!(test.local.record().phase(), LocalMachinePhase::Joining);
}

#[tokio::test(flavor = "multi_thread")]
async fn leave_cannot_overwrite_a_withdrawal_during_storage_departure() {
    let test = harness(true).await;
    let owner = test.local.owner().clone();
    let restart = owner.restart_requested();
    let id = MachineId::random();
    test.plugin.on("Storage.Demote", move || {
        tokio::task::block_in_place(|| {
            owner.mutate_blocking(move |store| {
                store.remove_members(&[RemovedMember {
                    id,
                    public_key: None,
                }])
            })
        })
        .unwrap()
        .unwrap();
    });
    let error = test.local.leave(LeaveRequest::default()).await.unwrap_err();
    assert!(
        matches!(
            error,
            Error::Store(crate::machine::StoreError::ResetPreparationLost(_))
        ),
        "{error}"
    );
    assert!(test.local.record().removes_member(id, None));
    assert_eq!(
        test.local.record().phase(),
        LocalMachinePhase::Participating
    );
    assert!(!*restart.borrow());
    test.local.unless_departing().await.unwrap();

    let left = test.local.leave(LeaveRequest::default()).await.unwrap();
    assert!(matches!(
        left,
        ployz_core::Left::Left {
            phase: ployz_core::LeftPhase::Resetting,
            reset_warning: None
        }
    ));
    assert_eq!(test.local.record().phase(), LocalMachinePhase::Resetting);
    assert!(*restart.borrow());
}

#[tokio::test]
async fn a_grant_arriving_after_a_leave_began_registers_only_once_the_leave_failed() {
    let test = harness(true).await;
    let lifecycle = test.local.containers().unwrap().lifecycle();
    let leave = test.local.claim_whole().await;

    let registering = test.local.unless_departing();
    tokio::pin!(registering);
    assert!(futures_util::poll!(&mut registering).is_pending());
    lifecycle.remove_all_managed().await.unwrap();
    drop(leave);
    let Err(Error::Departing { server, .. }) = registering.await else {
        panic!("a grant registered while this Machine was leaving");
    };
    assert_eq!(server, MachineName::parse("local").unwrap());

    lifecycle.departure_failed();
    test.local.unless_departing().await.unwrap();
}
