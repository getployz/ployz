#![expect(
    clippy::indexing_slicing,
    reason = "Fixed test fixtures use indexing; missing entries must fail the test."
)]
//! Git automation through `system`, on SQLite and on Postgres (see `backend`): pushes
//! and check suites admit auto-deploys of Saved State, idempotently.

use ployz_core::{RpcErrorCode, ServiceName};
use ployz_store::testing::backend::PinAs;
use ployz_store::{
    Actor, Automated, Change, Command, ConfigStore, Edit, EnvironmentRef, GithubCohort, Publish,
    SettingPath, SystemEvent, Trusted, Written,
};
use serde_json::json;

use ployz_store::testing::backend;

use ployz_store::testing::shop::*;

#[test]
fn discarded_mount_reversal_affects_automatic_deploy_only_after_save() {
    let (store, who) = shop();
    store
        .write(
            &who,
            &ployz_store::CreateConfig {
                id: ployz_store::ConfigId::parse("00000000-0000-4000-8000-000000000009").unwrap(),
                environment: EnvironmentRef::default(),
                name: ployz_core::ConfigName::parse("sentry").unwrap(),
                mounts: vec![ployz_store::ConfigMountAt {
                    service: ServiceName::parse("web").unwrap(),
                    dir: "/old".into(),
                }],
            },
        )
        .unwrap();
    store
        .write(
            &who,
            &ployz_store::PutConfigFile {
                environment: EnvironmentRef::default(),
                config: ployz_core::ConfigName::parse("sentry").unwrap(),
                file: ployz_core::ConfigFileName::parse("config.yml").unwrap(),
                content: "value: old".into(),
                mode: None,
                uid: None,
                gid: None,
            },
        )
        .unwrap();
    backend::deploy(&store, &who, "production", 1);
    store
        .write(
            &who,
            &ployz_store::AttachConfig {
                environment: EnvironmentRef::default(),
                service: ServiceName::parse("web").unwrap(),
                config: ployz_core::ConfigName::parse("sentry").unwrap(),
                dir: "/new".into(),
            },
        )
        .unwrap();
    publish(&store, &who);
    let history = store
        .read(&who, &ployz_store::HistoryQuery::default())
        .unwrap()
        .revisions;
    store
        .write(
            &who,
            &ployz_store::RenameConfig {
                environment: EnvironmentRef::default(),
                config: ployz_core::ConfigName::parse("sentry").unwrap(),
                name: ployz_core::ConfigName::parse("errors").unwrap(),
            },
        )
        .unwrap();
    store
        .write(
            &who,
            &ployz_store::Discard {
                paths: Vec::new(),
                environment: EnvironmentRef::default(),
                target: Some(ployz_store::DiscardTarget::Head),
                path: Some(SettingPath::parse("web.configs.errors").unwrap()),
                version: None,
            },
        )
        .unwrap();
    let working = store
        .read(
            &who,
            &ployz_store::ServiceQuery {
                environment: EnvironmentRef::default(),
                service: ServiceName::parse("web").unwrap(),
            },
        )
        .unwrap();
    assert_eq!(
        working.values.get("configs"),
        Some(&json!({"errors": "/old"}))
    );
    let automated = system(&store, &push(None, Some(H1), None));
    let claimed = store
        .claim(
            &automated.admitted[0].deployment.id,
            &ployz_store::RunnerId::parse("runner").unwrap(),
        )
        .unwrap();
    let web = claimed
        .intent
        .target
        .iter()
        .find(|service| service.name.as_str() == "web")
        .unwrap();
    assert_eq!(
        json!(web.config_mounts()),
        json!([{
            "config_name": "sentry/config.yml", "target": "/new/config.yml",
            "mode": 0o444, "uid": 0, "gid": 0
        }])
    );
    let configs = store
        .read(&who, &ployz_store::ConfigsQuery::default())
        .unwrap();
    assert_eq!(configs.configs[0].config.name.as_str(), "errors");
    assert_eq!(
        store
            .read(&who, &ployz_store::HistoryQuery::default())
            .unwrap()
            .revisions,
        history
    );
    let after_push = store
        .read(
            &who,
            &ployz_store::ServiceQuery {
                environment: EnvironmentRef::default(),
                service: ServiceName::parse("web").unwrap(),
            },
        )
        .unwrap();
    assert_eq!(after_push.values, working.values);
    publish(&store, &who);
    let automated = system(&store, &push(Some(H1), Some(H2), None));
    let claimed = store
        .claim(
            &automated.admitted.first().unwrap().deployment.id,
            &ployz_store::RunnerId::parse("runner").unwrap(),
        )
        .unwrap();
    let web = claimed
        .intent
        .target
        .iter()
        .find(|service| service.name.as_str() == "web")
        .unwrap();
    assert_eq!(
        json!(web.config_mounts()),
        json!([{
            "config_name": "errors/config.yml", "target": "/old/config.yml",
            "mode": 0o444, "uid": 0, "gid": 0,
        }])
    );
}

const DOCKER_VOLUME: &str = "shop-production_vol-00000000-0000-4000-8000-000000000005";

/// The Servers answered, and Server `a` holds Volume `data`.
fn held_on_a() -> ployz_store::VolumeObservation {
    let name = ployz_core::DockerVolumeName::parse(DOCKER_VOLUME).unwrap();
    ployz_store::VolumeObservation {
        sought: vec![name.clone()],
        held: vec![ployz_core::DockerVolumeId {
            machine_id: ployz_core::MachineId::parse("a".repeat(32)).unwrap(),
            name,
        }],
        unanswered: Vec::new(),
        failure: None,
    }
}

/// Deploy Volume `data` on `web`, then remove it and Save, accepting its loss
/// while Server `a` holds it.
fn saved_volume_loss() -> (ConfigStore, Actor) {
    saved_loss_of(false)
}

/// [`saved_volume_loss`], where `orphaned` unmounts `data` from `web` and
/// deploys that before the removal, so no Applied Service mounts it.
fn saved_loss_of(orphaned: bool) -> (ConfigStore, Actor) {
    let (store, who) = shop();
    let data = || ployz_store::VolumeName::parse("data").unwrap();
    store
        .write(
            &who,
            &ployz_store::CreateVolume {
                shared_writes: false,
                storage_locked: false,
                restored_from: None,
                storage: ployz_core::config::VolumeKind::Docker {},
                id: ployz_store::VolumeId::parse("00000000-0000-4000-8000-000000000005").unwrap(),
                environment: EnvironmentRef::default(),
                name: data(),
                mounts: vec![ployz_store::Mount {
                    service: ServiceName::parse("web").unwrap(),
                    path: "/data".into(),
                }],
            },
        )
        .unwrap();
    backend::deploy(&store, &who, "production", 1);
    if orphaned {
        store
            .write(
                &who,
                &Command::Edit(Edit {
                    environment: EnvironmentRef::default(),
                    expect: None,
                    changes: vec![Change::Unset {
                        path: SettingPath::parse("web.mounts.data").unwrap(),
                    }],
                }),
            )
            .unwrap();
        backend::deploy(&store, &who, "production", 2);
    }
    store
        .write(
            &who,
            &ployz_store::RemoveVolume {
                environment: EnvironmentRef::default(),
                volume: data(),
            },
        )
        .unwrap();
    let save = |version: Option<String>| {
        store.write_trusted(
            &who,
            &Publish {
                id: None,
                environment: EnvironmentRef::default(),
                version,
                message: None,
                accept_volume_loss: vec![data()],
                rule: None,
            },
            &Trusted {
                volumes: Some(held_on_a()),
                ..Trusted::default()
            },
        )
    };
    let refused = save(None).unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::ConfirmationRequired);
    save(Some(
        refused.details["version"].as_str().unwrap().to_owned(),
    ))
    .unwrap();
    (store, who)
}

/// What the push's Deployment deletes, as `machine:docker volume`.
fn pushed_deletes(
    store: &ConfigStore,
    volumes: Option<ployz_store::VolumeObservation>,
) -> Vec<String> {
    deletes_of(store, &push(None, Some(H1), None), volumes)
}

/// What the Deployment `event` admits deletes, as `machine:docker volume`.
fn deletes_of(
    store: &ConfigStore,
    event: &SystemEvent,
    volumes: Option<ployz_store::VolumeObservation>,
) -> Vec<String> {
    let Written::Automated(automated) = store
        .system(
            &org(),
            event,
            &Trusted {
                volumes,
                ..Trusted::default()
            },
        )
        .unwrap()
    else {
        panic!("a system event writes Automated")
    };
    store
        .claim(
            &automated.admitted[0].deployment.id,
            &ployz_store::RunnerId::parse("runner").unwrap(),
        )
        .unwrap()
        .deletes
        .iter()
        .map(|volume| format!("{}:{}", volume.machine_id, volume.name))
        .collect()
}

#[test]
fn a_push_after_a_save_that_accepted_a_loss_deletes_the_data() {
    let (store, who) = saved_volume_loss();
    let consented = store
        .read(&who, &ployz_store::ConsentedQuery::default())
        .unwrap();
    assert_eq!(texts(&consented.volumes), [DOCKER_VOLUME]);
    assert_eq!(
        pushed_deletes(&store, Some(held_on_a())),
        [format!("{}:{DOCKER_VOLUME}", "a".repeat(32))]
    );
}

#[test]
fn a_push_keeps_saved_loss_data_without_the_same_evidence() {
    let (store, _) = saved_volume_loss();
    assert!(pushed_deletes(&store, None).is_empty());
    let (store, _) = saved_volume_loss();
    let mut more = held_on_a();
    more.held.push(ployz_core::DockerVolumeId {
        machine_id: ployz_core::MachineId::parse("b".repeat(32)).unwrap(),
        name: ployz_core::DockerVolumeName::parse(DOCKER_VOLUME).unwrap(),
    });
    assert!(pushed_deletes(&store, Some(more)).is_empty());
}

#[test]
fn a_push_keeps_saved_loss_data_while_a_server_is_unanswered_or_unsought() {
    let (store, _) = saved_volume_loss();
    let mut unanswered = held_on_a();
    unanswered
        .unanswered
        .push(ployz_core::MachineId::parse("b".repeat(32)).unwrap());
    assert!(pushed_deletes(&store, Some(unanswered)).is_empty());
    let (store, _) = saved_volume_loss();
    let mut unsought = held_on_a();
    unsought.sought.clear();
    assert!(pushed_deletes(&store, Some(unsought)).is_empty());
}

#[test]
fn a_push_that_builds_another_service_still_deletes_the_accepted_data() {
    let (store, who) = saved_volume_loss();
    set(&store, &who, "web.watchPaths", json!(["web/**"]));
    system(&store, &push(None, Some(H1), Some(&["web/main.rs"])));
    let narrow = push(Some(H1), Some(H2), Some(&["api/main.rs"]));
    assert_eq!(
        deletes_of(&store, &narrow, Some(held_on_a())),
        [format!("{}:{DOCKER_VOLUME}", "a".repeat(32))]
    );
}

/// A push that builds only `api` deploys beside `web`'s Volume, saved with shared
/// writes on before the pause: only a Volume a Service it ships mounts can refuse it.
#[test]
fn a_push_deploys_beside_a_shared_volume_only_another_service_mounts() {
    let dir = tempfile::tempdir().unwrap();
    let url = backend::fresh_url(&dir);
    let (store, who) = shop_on(ConfigStore::open(&url, backend::key()).unwrap());
    store
        .write(
            &who,
            &ployz_store::CreateVolume {
                shared_writes: false,
                storage_locked: false,
                restored_from: None,
                storage: ployz_core::config::VolumeKind::Docker {},
                id: ployz_store::VolumeId::parse("00000000-0000-4000-8000-000000000005").unwrap(),
                environment: EnvironmentRef::default(),
                name: ployz_store::VolumeName::parse("data").unwrap(),
                mounts: vec![ployz_store::Mount {
                    service: ServiceName::parse("web").unwrap(),
                    path: "/data".into(),
                }],
            },
        )
        .unwrap();
    set(&store, &who, "web.watchPaths", json!(["web/**"]));
    set(&store, &who, "api.watchPaths", json!(["api/**"]));
    publish(&store, &who);
    let first = system(&store, &push(None, Some(H1), Some(&["web/main.rs"])));
    // How a Volume saved and deployed before the pause looks.
    backend::execute(
        &url,
        "UPDATE config_saved SET intent = \
         replace(intent, '\"name\":\"data\"', '\"name\":\"data\",\"sharedWrites\":true')",
    );
    backend::run(&store, &first.admitted[0].deployment.id);
    let narrow = system(&store, &push(Some(H1), Some(H2), Some(&["api/main.rs"])));
    let shipped: Vec<Vec<String>> = deployed(&store, &who, &narrow)
        .into_iter()
        .map(|(services, _)| services)
        .collect();
    assert_eq!(shipped, [["api"]]);
}

#[test]
fn a_push_never_deletes_data_no_save_accepted() {
    let (store, who) = shop();
    let data = || ployz_store::VolumeName::parse("data").unwrap();
    store
        .write(
            &who,
            &ployz_store::CreateVolume {
                restored_from: None,
                shared_writes: false,
                storage_locked: false,
                storage: ployz_core::config::VolumeKind::Docker {},
                id: ployz_store::VolumeId::parse("00000000-0000-4000-8000-000000000005").unwrap(),
                environment: EnvironmentRef::default(),
                name: data(),
                mounts: vec![ployz_store::Mount {
                    service: ServiceName::parse("web").unwrap(),
                    path: "/data".into(),
                }],
            },
        )
        .unwrap();
    backend::deploy(&store, &who, "production", 1);
    store
        .write(
            &who,
            &ployz_store::RemoveVolume {
                environment: EnvironmentRef::default(),
                volume: data(),
            },
        )
        .unwrap();
    // No Server held it at Save, so the Save asked nothing and accepted no loss.
    let mut empty = held_on_a();
    empty.held.clear();
    store
        .write_trusted(
            &who,
            &Publish {
                id: None,
                environment: EnvironmentRef::default(),
                version: None,
                message: None,
                accept_volume_loss: Vec::new(),
                rule: None,
            },
            &Trusted {
                volumes: Some(empty),
                ..Trusted::default()
            },
        )
        .unwrap();
    assert!(pushed_deletes(&store, Some(held_on_a())).is_empty());
}

#[test]
fn a_push_removes_a_volume_the_servers_still_show_empty() {
    let (store, who) = shop();
    let data = || ployz_store::VolumeName::parse("data").unwrap();
    store
        .write(
            &who,
            &ployz_store::CreateVolume {
                restored_from: None,
                shared_writes: false,
                storage_locked: false,
                storage: ployz_core::config::VolumeKind::Docker {},
                id: ployz_store::VolumeId::parse("00000000-0000-4000-8000-000000000005").unwrap(),
                environment: EnvironmentRef::default(),
                name: data(),
                mounts: vec![ployz_store::Mount {
                    service: ServiceName::parse("web").unwrap(),
                    path: "/data".into(),
                }],
            },
        )
        .unwrap();
    backend::deploy(&store, &who, "production", 1);
    store
        .write(
            &who,
            &ployz_store::RemoveVolume {
                environment: EnvironmentRef::default(),
                volume: data(),
            },
        )
        .unwrap();
    let mut empty = held_on_a();
    empty.held.clear();
    store
        .write_trusted(
            &who,
            &Publish {
                id: None,
                environment: EnvironmentRef::default(),
                version: None,
                message: None,
                accept_volume_loss: Vec::new(),
                rule: None,
            },
            &Trusted {
                volumes: Some(empty.clone()),
                ..Trusted::default()
            },
        )
        .unwrap();

    let Written::Automated(automated) = store
        .system(
            &org(),
            &push(None, Some(H1), None),
            &Trusted {
                volumes: Some(empty),
                ..Trusted::default()
            },
        )
        .unwrap()
    else {
        panic!("a system event writes Automated")
    };
    let nodes = store
        .read(
            &who,
            &ployz_store::DeploymentQuery {
                id: automated.admitted[0].deployment.id.clone(),
            },
        )
        .unwrap()
        .nodes;
    assert!(
        nodes.iter().any(
            |node| matches!(node.node, ployz_store::DeployedNode::Volume { .. })
                && node.node.name() == "data"
        ),
        "{nodes:?}"
    );
}

/// Deploy production, then add Volume `data` on `web` and admit a Deploy that
/// creates it, left in flight, then remove `data` from Working State.
fn volume_in_flight() -> (ConfigStore, Actor) {
    let (store, who) = shop();
    backend::deploy(&store, &who, "production", 1);
    store
        .write(
            &who,
            &ployz_store::CreateVolume {
                restored_from: None,
                shared_writes: false,
                storage_locked: false,
                storage: ployz_core::config::VolumeKind::Docker {},
                id: ployz_store::VolumeId::parse("00000000-0000-4000-8000-000000000005").unwrap(),
                environment: EnvironmentRef::default(),
                name: ployz_store::VolumeName::parse("data").unwrap(),
                mounts: vec![ployz_store::Mount {
                    service: ServiceName::parse("web").unwrap(),
                    path: "/data".into(),
                }],
            },
        )
        .unwrap();
    backend::admit(&store, &who, "production", 2);
    store
        .write(
            &who,
            &ployz_store::RemoveVolume {
                environment: EnvironmentRef::default(),
                volume: ployz_store::VolumeName::parse("data").unwrap(),
            },
        )
        .unwrap();
    (store, who)
}

fn save_dropping_data(
    store: &ConfigStore,
    who: &Actor,
    version: Option<String>,
) -> Result<ployz_store::Published, ployz_core::RpcError> {
    store.write_trusted(
        who,
        &Publish {
            id: None,
            environment: EnvironmentRef::default(),
            version,
            message: None,
            accept_volume_loss: vec![ployz_store::VolumeName::parse("data").unwrap()],
            rule: None,
        },
        &Trusted {
            volumes: Some(held_on_a()),
            ..Trusted::default()
        },
    )
}

#[test]
fn a_save_asks_to_delete_a_volume_a_deploy_in_flight_creates() {
    let (store, who) = volume_in_flight();
    let removals = store
        .read(&who, &ployz_store::RemovalsQuery::default())
        .unwrap();
    assert_eq!(
        texts(
            &removals
                .volumes
                .iter()
                .map(|volume| &volume.name)
                .collect::<Vec<_>>()
        ),
        ["data"]
    );
    let refused = save_dropping_data(&store, &who, None).unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::ConfirmationRequired);
    assert!(pushed_deletes(&store, Some(held_on_a())).is_empty());

    let (store, who) = volume_in_flight();
    let refused = save_dropping_data(&store, &who, None).unwrap_err();
    save_dropping_data(
        &store,
        &who,
        Some(refused.details["version"].as_str().unwrap().to_owned()),
    )
    .unwrap();
    assert_eq!(
        pushed_deletes(&store, Some(held_on_a())),
        [format!("{}:{DOCKER_VOLUME}", "a".repeat(32))]
    );
}

#[test]
fn the_diff_marks_deleted_a_volume_a_deploy_in_flight_creates() {
    let (store, who) = volume_in_flight();
    let diff = store
        .read(&who, &ployz_store::DiffQuery::default())
        .unwrap();
    let data = diff
        .changes
        .iter()
        .find(|change| change.name == "data")
        .unwrap();
    assert_eq!(
        data.lifecycle,
        ployz_core::config::ReviewLifecycleKind::Delete
    );
    assert_eq!(data.data, Some(ployz_store::DataEffect::Deleted));
}

#[test]
fn the_diff_does_not_say_a_volume_it_deletes_keeps_its_data() {
    let (store, who) = volume_in_flight();
    store
        .write(
            &who,
            &ployz_store::RemoveService {
                environment: EnvironmentRef::default(),
                service: ServiceName::parse("web").unwrap(),
            },
        )
        .unwrap();
    let diff = store
        .read(&who, &ployz_store::DiffQuery::default())
        .unwrap();
    let data = |name: &str| {
        diff.changes
            .iter()
            .find(|change| change.name == name)
            .unwrap()
            .data
    };
    assert_eq!(data("data"), Some(ployz_store::DataEffect::Deleted));
    assert_eq!(data("web"), None);
}

#[test]
fn the_diff_does_not_say_a_volume_replaced_by_one_of_its_name_is_kept() {
    let (store, who) = volume_in_flight();
    store
        .write(
            &who,
            &ployz_store::CreateVolume {
                restored_from: None,
                shared_writes: false,
                storage_locked: false,
                storage: ployz_core::config::VolumeKind::Docker {},
                id: ployz_store::VolumeId::parse("00000000-0000-4000-8000-000000000006").unwrap(),
                environment: EnvironmentRef::default(),
                name: ployz_store::VolumeName::parse("data").unwrap(),
                mounts: Vec::new(),
            },
        )
        .unwrap();
    let diff = store
        .read(&who, &ployz_store::DiffQuery::default())
        .unwrap();
    let web = diff
        .changes
        .iter()
        .find(|change| change.name == "web")
        .unwrap();
    assert_eq!(web.data, None);
}

#[test]
fn the_diff_restarts_a_service_a_deploy_in_flight_creates() {
    let (store, who) = shop();
    let sentry = || ployz_core::ConfigName::parse("sentry").unwrap();
    let put = |content: &str| {
        store
            .write(
                &who,
                &ployz_store::PutConfigFile {
                    environment: EnvironmentRef::default(),
                    config: sentry(),
                    file: ployz_core::ConfigFileName::parse("config.yml").unwrap(),
                    content: content.into(),
                    mode: None,
                    uid: None,
                    gid: None,
                },
            )
            .unwrap();
    };
    store
        .write(
            &who,
            &ployz_store::CreateConfig {
                id: ployz_store::ConfigId::parse("00000000-0000-4000-8000-000000000009").unwrap(),
                environment: EnvironmentRef::default(),
                name: sentry(),
                mounts: vec![ployz_store::ConfigMountAt {
                    service: ServiceName::parse("web").unwrap(),
                    dir: "/etc/sentry".into(),
                }],
            },
        )
        .unwrap();
    put("value: old");
    backend::deploy(&store, &who, "production", 1);
    store
        .write(
            &who,
            &ployz_store::CreateService {
                id: ployz_store::ServiceLineageId::parse("00000000-0000-4000-8000-000000000007")
                    .unwrap(),
                environment: EnvironmentRef::default(),
                name: ServiceName::parse("worker").unwrap(),
                image: Some("nginx:1".into()),
                template: None,
            },
        )
        .unwrap();
    store
        .write(
            &who,
            &ployz_store::AttachConfig {
                environment: EnvironmentRef::default(),
                service: ServiceName::parse("worker").unwrap(),
                config: sentry(),
                dir: "/etc/sentry".into(),
            },
        )
        .unwrap();
    backend::admit(&store, &who, "production", 2);
    put("value: new");
    let diff = store
        .read(&who, &ployz_store::DiffQuery::default())
        .unwrap();
    let restarts = &diff
        .changes
        .iter()
        .find(|change| change.name == "sentry")
        .unwrap()
        .restarts;
    assert_eq!(
        restarts.iter().map(ServiceName::as_str).collect::<Vec<_>>(),
        ["web", "worker"]
    );
}

#[test]
fn a_deploy_asks_to_delete_a_volume_a_deploy_in_flight_creates() {
    let (store, who) = volume_in_flight();
    let deploy = |version: Option<String>| {
        store.write_trusted(
            &who,
            &ployz_store::Admit::Deploy(ployz_store::Deploy {
                id: ployz_store::DeploymentId::parse("00000000-0000-4000-8000-000000000103")
                    .unwrap(),
                environment: EnvironmentRef::default(),
                services: Vec::new(),
                version,
                upload: None,
                accept_volume_loss: vec![ployz_store::VolumeName::parse("data").unwrap()],
                message: None,
                prune: false,
                no_prune: false,
                versions: Vec::new(),
                copies: Vec::new(),
                recreate: Vec::new(),
                rule: None,
                at: Default::default(),
                selected: Vec::new(),
            }),
            &Trusted {
                volumes: Some(held_on_a()),
                ..Trusted::default()
            },
        )
    };
    let refused = deploy(None).unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::ConfirmationRequired);
    deploy(Some(
        refused.details["version"].as_str().unwrap().to_owned(),
    ))
    .unwrap();
    let deletes: Vec<String> = store
        .claim(
            &ployz_store::DeploymentId::parse("00000000-0000-4000-8000-000000000103").unwrap(),
            &ployz_store::RunnerId::parse("runner").unwrap(),
        )
        .unwrap()
        .deletes
        .iter()
        .map(|volume| format!("{}:{}", volume.machine_id, volume.name))
        .collect();
    assert_eq!(deletes, [format!("{}:{DOCKER_VOLUME}", "a".repeat(32))]);
}

#[test]
fn a_narrow_push_deletes_saved_loss_data_no_service_mounts() {
    let (store, who) = saved_loss_of(true);
    set(&store, &who, "web.watchPaths", json!(["web/**"]));
    system(&store, &push(None, Some(H1), None));
    let narrow = push(Some(H1), Some(H2), Some(&["api/main.rs"]));
    assert_eq!(
        deletes_of(&store, &narrow, Some(held_on_a())),
        [format!("{}:{DOCKER_VOLUME}", "a".repeat(32))]
    );
}

fn reasons(automated: &Automated) -> Vec<&str> {
    automated
        .skipped
        .iter()
        .map(|skipped| skipped.reason.as_str())
        .collect()
}

fn pin_web(
    store: &ConfigStore,
    id: &ployz_store::DeploymentId,
    head: &str,
    trusted: &Trusted,
) -> Result<Vec<ployz_store::GitSource>, ployz_core::RpcError> {
    store.pin_as(
        id,
        &std::collections::BTreeMap::from([(
            ServiceName::parse("web").unwrap(),
            backend::sha(head),
        )]),
        trusted,
        "runner",
    )
}

fn texts<T: ToString>(items: &[T]) -> Vec<String> {
    items.iter().map(ToString::to_string).collect()
}

#[test]
fn a_push_deploys_saved_state_only_and_a_replay_changes_nothing() {
    let (store, who) = shop();
    // Nothing Saved yet: a push deploys nothing, yet the head counts.
    assert_eq!(
        system(&store, &push(None, Some(H1), None)),
        Automated::default()
    );
    publish(&store, &who);
    // Working State moves on; the push ships Saved revision 1.
    set(&store, &who, "web.replicas", json!(3));

    let automated = system(&store, &push(Some(H1), Some(H2), None));
    assert_eq!(
        deployed(&store, &who, &automated),
        vec![(vec!["web".to_owned(), "api".to_owned()], 1)]
    );
    assert_eq!(pinned(&store, &automated, "web").as_deref(), Some(H2));

    // A replay, or a delivery that read the same head, is a no-op.
    assert_eq!(
        system(&store, &push(Some(H1), Some(H2), None)),
        Automated::default()
    );
    // A compare from a stale head is refused, so an older head never comes back.
    let error = store
        .system(&org(), &push(Some(H1), Some(H3), None), &Trusted::default())
        .unwrap_err();
    assert_eq!(error.code, RpcErrorCode::Conflict);
    assert_eq!(error.details["head"], H2);
    assert_eq!(
        store
            .branch_head(&org(), backend::repo_id(11), &backend::git_branch("main"))
            .unwrap(),
        Some(backend::sha(H2))
    );

    // Deleting the branch forgets its head: the next push deploys everything.
    assert_eq!(
        system(&store, &push(Some(H2), None, None)),
        Automated::default()
    );
    assert_eq!(
        store
            .branch_head(&org(), backend::repo_id(11), &backend::git_branch("main"))
            .unwrap(),
        None
    );
    let automated = system(&store, &push(None, Some(H3), Some(&["nothing.md"])));
    assert_eq!(automated.admitted.len(), 1);
    assert_eq!(automated.admitted[0].deployment.services.len(), 2);

    // Malformed observations are refused without echoing them: a commit isn't one
    // unless it parses, and a changed path must be the repository's.
    let error = serde_json::from_value::<SystemEvent>(serde_json::json!({
        "event": "branch_head", "repository_id": 11, "branch": "main", "head": "nope",
    }))
    .unwrap_err();
    assert!(!error.to_string().contains("nope"), "{error}");
    let error = store
        .system(
            &org(),
            &push(Some(H3), Some(H1), Some(&["../etc"])),
            &Trusted::default(),
        )
        .unwrap_err();
    assert_eq!(error.code, RpcErrorCode::InvalidArgument);
}

#[test]
fn a_push_ships_every_saved_change_and_builds_only_what_it_selects() {
    let (store, who) = shop();
    set(&store, &who, "web.watchPaths", json!(["web/**"]));
    set(&store, &who, "api.watchPaths", json!(["api/**"]));
    publish(&store, &who);
    let first = system(&store, &push(None, Some(H1), None));
    let first = &first.admitted[0].deployment.id;
    let runner = ployz_store::RunnerId::parse("runner").unwrap();
    store.claim(first, &runner).unwrap();
    store
        .record(
            first,
            &runner,
            ployz_store::RunEvidence::Build(ployz_store::BuildReport {
                service: ServiceName::parse("api").unwrap(),
                status: ployz_store::BuildStatus::Built,
                message: None,
                log: String::new(),
                server: None,
            }),
        )
        .unwrap();
    set(&store, &who, "api.replicas", json!(3));
    publish(&store, &who);

    let automated = system(
        &store,
        &push(Some(H1), Some(H2), Some(&["web/src/main.rs"])),
    );
    // api's Saved change ships too, on the commit it last built.
    assert_eq!(
        deployed(&store, &who, &automated),
        vec![(vec!["web".to_owned(), "api".to_owned()], 2)]
    );
    assert_eq!(pinned(&store, &automated, "web").as_deref(), Some(H2));
    assert_eq!(pinned(&store, &automated, "api").as_deref(), Some(H1));
}

#[test]
fn a_push_tears_down_a_service_a_save_removed() {
    let (store, who) = shop();
    set(&store, &who, "web.watchPaths", json!(["web/**"]));
    publish(&store, &who);
    system(&store, &push(None, Some(H1), None));
    backend::deploy(&store, &who, "production", 1);
    store
        .write(
            &who,
            &ployz_store::RemoveService {
                environment: EnvironmentRef::default(),
                service: ServiceName::parse("api").unwrap(),
            },
        )
        .unwrap();
    publish(&store, &who);

    let automated = system(
        &store,
        &push(Some(H1), Some(H2), Some(&["web/src/main.rs"])),
    );
    assert_eq!(
        deployed(&store, &who, &automated),
        vec![(vec!["web".to_owned(), "api".to_owned()], 2)]
    );
}

#[test]
fn a_push_tears_down_a_service_a_save_removed_while_its_first_deploy_ran() {
    let (store, who) = shop();
    set(&store, &who, "web.watchPaths", json!(["web/**"]));
    publish(&store, &who);
    let first = system(&store, &push(None, Some(H1), None));
    let runner = ployz_store::RunnerId::parse("runner").unwrap();
    store
        .claim(&first.admitted[0].deployment.id, &runner)
        .unwrap();
    store
        .write(
            &who,
            &ployz_store::RemoveService {
                environment: EnvironmentRef::default(),
                service: ServiceName::parse("api").unwrap(),
            },
        )
        .unwrap();
    publish(&store, &who);

    let automated = system(
        &store,
        &push(Some(H1), Some(H2), Some(&["web/src/main.rs"])),
    );
    assert_eq!(
        deployed(&store, &who, &automated),
        vec![(vec!["web".to_owned(), "api".to_owned()], 2)]
    );
}

#[test]
fn a_push_ships_a_saved_config_nothing_mounts() {
    let (store, who) = shop();
    set(&store, &who, "web.watchPaths", json!(["web/**"]));
    backend::deploy(&store, &who, "production", 1);
    system(&store, &push(None, Some(H1), None));
    store
        .write(
            &who,
            &ployz_store::CreateConfig {
                id: ployz_store::ConfigId::parse("00000000-0000-4000-8000-000000000025").unwrap(),
                environment: EnvironmentRef::default(),
                name: ployz_core::ConfigName::parse("extra").unwrap(),
                mounts: Vec::new(),
            },
        )
        .unwrap();
    publish(&store, &who);

    let automated = system(
        &store,
        &push(Some(H1), Some(H2), Some(&["web/src/main.rs"])),
    );
    let nodes: Vec<String> = store
        .read(
            &who,
            &ployz_store::DeploymentQuery {
                id: automated.admitted[0].deployment.id.clone(),
            },
        )
        .unwrap()
        .nodes
        .into_iter()
        .map(|node| node.node.name().to_owned())
        .collect();
    assert!(nodes.contains(&"extra".to_owned()), "{nodes:?}");
}

#[test]
fn a_push_removes_a_config_a_save_deleted_while_a_deploy_shipped_it() {
    let (store, who) = shop();
    set(&store, &who, "web.watchPaths", json!(["web/**"]));
    backend::deploy(&store, &who, "production", 1);
    system(&store, &push(None, Some(H1), None));
    store
        .write(
            &who,
            &ployz_store::CreateConfig {
                id: ployz_store::ConfigId::parse("00000000-0000-4000-8000-000000000025").unwrap(),
                environment: EnvironmentRef::default(),
                name: ployz_core::ConfigName::parse("extra").unwrap(),
                mounts: Vec::new(),
            },
        )
        .unwrap();
    publish(&store, &who);
    let shipping = system(
        &store,
        &push(Some(H1), Some(H2), Some(&["web/src/main.rs"])),
    );
    let runner = ployz_store::RunnerId::parse("runner").unwrap();
    store
        .claim(&shipping.admitted[0].deployment.id, &runner)
        .unwrap();
    store
        .write(
            &who,
            &ployz_store::DeleteConfig {
                environment: EnvironmentRef::default(),
                config: ployz_core::ConfigName::parse("extra").unwrap(),
            },
        )
        .unwrap();
    publish(&store, &who);

    let automated = system(
        &store,
        &push(Some(H2), Some(H3), Some(&["web/src/main.rs"])),
    );
    let nodes: Vec<String> = store
        .read(
            &who,
            &ployz_store::DeploymentQuery {
                id: automated.admitted[0].deployment.id.clone(),
            },
        )
        .unwrap()
        .nodes
        .into_iter()
        .map(|node| node.node.name().to_owned())
        .collect();
    assert!(nodes.contains(&"extra".to_owned()), "{nodes:?}");
}

#[test]
fn a_push_ships_a_config_a_save_restored_while_a_deploy_removed_it() {
    let (store, who) = shop();
    set(&store, &who, "web.watchPaths", json!(["web/**"]));
    let extra = || ployz_core::ConfigName::parse("extra").unwrap();
    store
        .write(
            &who,
            &ployz_store::CreateConfig {
                id: ployz_store::ConfigId::parse("00000000-0000-4000-8000-000000000025").unwrap(),
                environment: EnvironmentRef::default(),
                name: extra(),
                mounts: Vec::new(),
            },
        )
        .unwrap();
    backend::deploy(&store, &who, "production", 1);
    let with_extra = store
        .read(
            &who,
            &ployz_store::DeploymentQuery {
                id: ployz_store::DeploymentId::parse("00000000-0000-4000-8000-000000000101")
                    .unwrap(),
            },
        )
        .unwrap()
        .deployment
        .saved;
    for admitted in system(&store, &push(None, Some(H1), None)).admitted {
        backend::run(&store, &admitted.deployment.id);
    }
    store
        .write(
            &who,
            &ployz_store::DeleteConfig {
                environment: EnvironmentRef::default(),
                config: extra(),
            },
        )
        .unwrap();
    publish(&store, &who);
    let removing = system(
        &store,
        &push(Some(H1), Some(H2), Some(&["web/src/main.rs"])),
    );
    let removing = removing.admitted[0].deployment.id.clone();
    let runner = ployz_store::RunnerId::parse("runner").unwrap();
    let claimed = store.claim(&removing, &runner).unwrap();
    // While the removal runs, a Save brings the Config back.
    let preview = store
        .read(
            &who,
            &ployz_store::HistoryPreviewQuery {
                environment: EnvironmentRef::default(),
                revision: with_extra,
                action: ployz_store::HistoryAction::Restore,
                change: None,
            },
        )
        .unwrap();
    store
        .write(
            &who,
            &ployz_store::StageHistory {
                environment: EnvironmentRef::default(),
                revision: with_extra,
                action: ployz_store::HistoryAction::Restore,
                change: None,
                version: preview.version,
                accept_overwrite: true,
            },
        )
        .unwrap();
    publish(&store, &who);
    let restoring = system(
        &store,
        &push(Some(H2), Some(H3), Some(&["web/src/main.rs"])),
    );
    let restoring = restoring.admitted[0].deployment.id.clone();
    backend::finish(&store, &removing, claimed);
    backend::run(&store, &restoring);

    let nodes: Vec<String> = store
        .read(&who, &ployz_store::DeploymentQuery { id: restoring })
        .unwrap()
        .nodes
        .into_iter()
        .map(|node| node.node.name().to_owned())
        .collect();
    assert!(nodes.contains(&"extra".to_owned()), "{nodes:?}");
    let configs = store
        .read(&who, &ployz_store::ConfigsQuery::default())
        .unwrap()
        .configs;
    let listed = configs
        .iter()
        .find(|listed| listed.config.name == extra())
        .expect("Saved holds extra");
    assert!(listed.deployed, "{listed:?}");
    assert_eq!(listed.change, None, "{listed:?}");
}

#[test]
fn policy_settings_apply_at_once_and_select_by_watch_paths() {
    let (store, who) = shop();
    publish(&store, &who);
    let Written::Edited(edited) = set(
        &store,
        &who,
        "web.watchPaths",
        json!(["web/**", "!**/*.md"]),
    ) else {
        panic!("an edit")
    };
    assert_eq!(edited.immediate.len(), 1);
    assert!(edited.staged.is_empty());
    set(&store, &who, "api.autoDeploy", json!("false"));
    let error = store
        .write(
            &who,
            &Command::Edit(Edit {
                environment: EnvironmentRef::default(),
                expect: None,
                changes: vec![Change::Set {
                    path: SettingPath::parse("web.watchPaths").unwrap(),
                    value: json!(["../up"]),
                }],
            }),
        )
        .unwrap_err();
    assert_eq!(error.code, RpcErrorCode::InvalidArgument);
    backend::deploy(&store, &who, "production", 1);

    system(&store, &push(None, Some(H1), None));
    // Only docs changed: web doesn't watch them, and api doesn't auto-deploy.
    let automated = system(&store, &push(Some(H1), Some(H2), Some(&["web/README.md"])));
    assert!(automated.admitted.is_empty(), "{automated:?}");
    let automated = system(
        &store,
        &push(Some(H2), Some(H3), Some(&["web/src/main.rs"])),
    );
    assert_eq!(
        deployed(&store, &who, &automated),
        vec![(vec!["web".to_owned()], 1)]
    );
    // A force-push (no changed paths) deploys whatever follows the branch.
    let automated = system(&store, &push(Some(H3), Some(H1), None));
    assert_eq!(
        deployed(&store, &who, &automated),
        vec![(vec!["web".to_owned()], 1)]
    );
    assert_eq!(pinned(&store, &automated, "web").as_deref(), Some(H1));
}

#[test]
fn wait_for_ci_holds_a_deploy_until_every_suite_passes() {
    let (store, who) = shop();
    set(&store, &who, "web.waitForCi", json!(true));
    publish(&store, &who);
    system(&store, &push(None, Some(H1), None));
    let automated = system(&store, &push(Some(H1), Some(H2), None));
    assert!(automated.admitted.is_empty());
    assert_eq!(held(&store, &who).len(), 1);

    assert_eq!(
        system(&store, &suite(1, H2, "in_progress", None, 10))
            .admitted
            .len(),
        0
    );
    assert_eq!(
        system(&store, &suite(2, H2, "completed", Some("success"), 11))
            .admitted
            .len(),
        0
    );
    assert_eq!(
        system(&store, &suite(1, H2, "completed", Some("failure"), 20))
            .admitted
            .len(),
        0
    );
    // A late delivery of an older result never restores it.
    assert_eq!(
        system(&store, &suite(1, H2, "in_progress", None, 15))
            .admitted
            .len(),
        0
    );
    // CI reran and passed: the deploy goes, pinned to the pushed commit.
    let automated = system(&store, &suite(1, H2, "completed", Some("success"), 30));
    assert_eq!(
        deployed(&store, &who, &automated),
        vec![(vec!["web".to_owned(), "api".to_owned()], 1)]
    );
    assert_eq!(pinned(&store, &automated, "api").as_deref(), Some(H2));
    // A replay deploys nothing more.
    assert_eq!(
        system(&store, &suite(1, H2, "completed", Some("success"), 30)),
        Automated::default()
    );

    // A newer head replaces the one still waiting, whose CI then deploys nothing.
    system(&store, &push(Some(H2), Some(H3), None));
    system(&store, &push(Some(H3), Some(H1), None));
    assert_eq!(
        system(&store, &suite(3, H3, "completed", Some("success"), 40)),
        Automated::default()
    );
    // CI that already passed before the push lets it deploy at once.
    let automated = system(&store, &suite(4, H1, "completed", Some("success"), 50));
    assert_eq!(automated.admitted.len(), 1);
    system(&store, &suite(5, H2, "completed", Some("neutral"), 60));
    let automated = system(&store, &push(Some(H1), Some(H2), None));
    assert_eq!(automated.admitted.len(), 1, "{automated:?}");
}

#[test]
fn a_push_deploy_refuses_a_hostname_another_namespace_publishes() {
    let (store, who) = shop();
    let trusted = Trusted::default();
    let hostname = ployz_store::Hostname::parse("shop.example.com").unwrap();
    store
        .write_trusted(
            &who,
            &ployz_store::AddDomain {
                environment: EnvironmentRef::default(),
                service: ServiceName::parse("web").unwrap(),
                hostname: Some(hostname.clone()),
                prefix: None,
                port: None,
                login: None,
                only_add: false,
            },
            &trusted,
        )
        .unwrap();
    publish(&store, &who);
    let mut published = Trusted::default();
    published
        .domains
        .published
        .push(ployz_store::PublishedHostname {
            hostname,
            namespace: ployz_core::Namespace::parse("gone-production").unwrap(),
            service: ServiceName::parse("web").unwrap(),
        });
    let Written::Automated(automated) = store
        .system(&org(), &push(None, Some(H1), None), &published)
        .unwrap()
    else {
        panic!("a system event writes Automated")
    };
    assert!(automated.admitted.is_empty());
    assert_eq!(automated.skipped.len(), 1, "{automated:?}");
    assert!(automated.skipped[0].reason.contains("shop.example.com"));
}

#[test]
fn a_status_or_conclusion_github_adds_later_reads_other() {
    let status: ployz_store::CheckStatus = serde_json::from_value(json!("requested")).unwrap();
    assert_eq!(status, ployz_store::CheckStatus::Other);
    let conclusion: ployz_store::CheckConclusion =
        serde_json::from_value(json!("brand_new")).unwrap();
    assert_eq!(conclusion, ployz_store::CheckConclusion::Other);
}

fn approve_rule(
    store: &ConfigStore,
    who: &Actor,
    generation: u64,
) -> Result<Written, ployz_core::RpcError> {
    let prior = kept_rule(store, who).map(|(id, generation, _)| (id, generation));
    let rule = signed_rule(store, who, (9, generation, "main"), true);
    save_with_rule(store, who, &staged_version(store, who), (rule, prior))
}

/// Save what is staged at review `version` with `rule`, which the Save's tap signed
/// when `prior` was kept.
fn save_with_rule(
    store: &ConfigStore,
    who: &Actor,
    version: &str,
    rule: (SignedRule, Option<(u8, u64)>),
) -> Result<Written, ployz_core::RpcError> {
    save_with_rule_as(store, who, Some(version), rule, &Trusted::default())
}

/// As [`save_with_rule`], at review `version` if any, by a caller `trusted` describes.
fn save_with_rule_as(
    store: &ConfigStore,
    who: &Actor,
    version: Option<&str>,
    (rule, prior): (SignedRule, Option<(u8, u64)>),
    trusted: &Trusted,
) -> Result<Written, ployz_core::RpcError> {
    store.write_trusted(
        who,
        &Command::Publish(Publish {
            id: None,
            environment: EnvironmentRef::default(),
            version: version.map(str::to_owned),
            message: None,
            accept_volume_loss: Vec::new(),
            rule: Some(ployz_store::SavedRule {
                rule,
                withdrawals: Vec::new(),
                births: Default::default(),
                prior: prior.map(|(id, generation)| ployz_store::RulePrior {
                    rule: ployz_core::authority::RuleId::from_bytes([id; 16]),
                    generation,
                }),
            }),
        }),
        trusted,
    )
}

fn staged_version(store: &ConfigStore, who: &Actor) -> String {
    let view: ployz_store::RuleView = store
        .read(
            who,
            &ployz_store::RuleQuery {
                environment: EnvironmentRef::default(),
                staged: true,
            },
        )
        .unwrap();
    view.version.unwrap()
}

/// The rule the Environment keeps: its ID's first byte, generation and branch.
fn kept_rule(store: &ConfigStore, who: &Actor) -> Option<(u8, u64, String)> {
    let view: ployz_store::RuleView = store
        .read(
            who,
            &ployz_store::RuleQuery {
                environment: EnvironmentRef::default(),
                staged: false,
            },
        )
        .unwrap();
    let rule = view.rules.into_iter().next()?.open().unwrap();
    Some((
        rule.rule.as_bytes()[0],
        rule.generation,
        rule.source.github().unwrap().branch.clone(),
    ))
}

#[test]
fn of_two_saves_from_one_review_only_the_first_keeps_its_rule_and_its_push_deploys() {
    let (store, who) = shop();
    set(&store, &who, "web.env.GREETING", json!("hello"));
    let version = staged_version(&store, &who);
    let main = signed_rule(&store, &who, (9, 1, "main"), true);
    let dev = signed_rule(&store, &who, (8, 1, "dev"), true);

    save_with_rule(&store, &who, &version, (main, None)).unwrap();
    let late = save_with_rule(&store, &who, &version, (dev, None)).unwrap_err();

    assert_eq!(late.code, RpcErrorCode::Conflict, "{late:?}");
    assert_eq!(kept_rule(&store, &who), Some((9, 1, "main".to_owned())));
    let pushed = system(&store, &push(None, Some(H1), None));
    assert_eq!(pushed.admitted.len(), 1, "{pushed:?}");
}

#[test]
fn a_save_whose_rule_moved_since_its_tap_saves_nothing() {
    let (store, who) = shop();
    publish(&store, &who);
    // Another tab turned automatic deploys on while this one's tap read none kept.
    approve_rule(&store, &who, 1).unwrap();
    set(&store, &who, "web.env.GREETING", json!("hello"));
    let version = staged_version(&store, &who);
    let tapped = signed_rule(&store, &who, (8, 1, "main"), true);

    let refused = save_with_rule(&store, &who, &version, (tapped, None)).unwrap_err();

    assert_eq!(refused.code, RpcErrorCode::Conflict, "{refused:?}");
    assert_eq!(kept_rule(&store, &who), Some((9, 1, "main".to_owned())));
    assert_eq!(
        staged_version(&store, &who),
        version,
        "the staged change is still waiting to be saved"
    );
}

#[test]
fn a_saver_who_cant_deploy_keeps_no_rule_and_saves_nothing() {
    let (store, who) = shop();
    set(&store, &who, "web.env.GREETING", json!("hello"));
    let version = staged_version(&store, &who);
    let rule = signed_rule(&store, &who, (9, 1, "main"), true);
    let no_deploy = Trusted {
        permissions: Some(
            (ployz_store::Permission::ALL.iter().copied())
                .filter(|held| *held != ployz_store::Permission::ChangesDeploy)
                .collect(),
        ),
        ..Trusted::default()
    };

    let refused =
        save_with_rule_as(&store, &who, Some(&version), (rule, None), &no_deploy).unwrap_err();

    assert_eq!(
        refused.code,
        RpcErrorCode::from(ployz_core::FORBIDDEN_CODE),
        "{refused:?}"
    );
    assert_eq!(kept_rule(&store, &who), None);
    assert_eq!(staged_version(&store, &who), version, "nothing was saved");
}

#[test]
fn a_save_that_keeps_a_rule_without_its_review_saves_nothing_staged_after_the_tap() {
    let (store, who) = shop();
    set(&store, &who, "web.env.GREETING", json!("hello"));
    let rule = signed_rule(&store, &who, (9, 1, "main"), true);
    set(&store, &who, "web.env.GREETING", json!("goodbye"));
    let moved = staged_version(&store, &who);

    let refused =
        save_with_rule_as(&store, &who, None, (rule, None), &Trusted::default()).unwrap_err();

    assert_eq!(refused.code, RpcErrorCode::InvalidArgument, "{refused:?}");
    assert_eq!(kept_rule(&store, &who), None);
    assert_eq!(staged_version(&store, &who), moved, "nothing was saved");
}

fn end_rule(store: &ConfigStore, who: &Actor, generation: u64) {
    use ployz_core::authority::{Signed, Signer};
    let mut rule = signed_rule(store, who, (9, generation, "main"), false)
        .open()
        .unwrap();
    rule.ended = true;
    store
        .write(
            who,
            &ployz_store::ApproveRule {
                environment: EnvironmentRef::default(),
                rule: Box::new(Signed::sign(&rule, &Signer::from_seed(&[7; 32])).unwrap()),
                births: Default::default(),
            },
        )
        .unwrap();
}

/// Deploy what is staged at review `version` with `rule`, which the Deploy's tap signed
/// when `prior` was kept.
fn deploy_with_rule(
    store: &ConfigStore,
    who: &Actor,
    version: &str,
    (rule, prior): (SignedRule, Option<(u8, u64)>),
) -> Result<ployz_store::DeploymentSummary, ployz_core::RpcError> {
    let saved = ployz_store::SavedRule {
        rule,
        withdrawals: Vec::new(),
        births: Default::default(),
        prior: prior.map(|(id, generation)| ployz_store::RulePrior {
            rule: ployz_core::authority::RuleId::from_bytes([id; 16]),
            generation,
        }),
    };
    deploy_at(store, who, version, Some(saved))
}

/// Deploy what is staged at review `version`, signing `rule` with it, if any.
fn deploy_at(
    store: &ConfigStore,
    who: &Actor,
    version: &str,
    rule: Option<ployz_store::SavedRule>,
) -> Result<ployz_store::DeploymentSummary, ployz_core::RpcError> {
    store.write_trusted(
        who,
        &ployz_store::Admit::Deploy(ployz_store::Deploy {
            id: ployz_store::DeploymentId::parse("00000000-0000-4000-8000-000000000141").unwrap(),
            environment: EnvironmentRef::default(),
            services: Vec::new(),
            version: Some(version.to_owned()),
            upload: None,
            accept_volume_loss: Vec::new(),
            message: None,
            prune: false,
            no_prune: false,
            versions: Vec::new(),
            copies: Vec::new(),
            recreate: Vec::new(),
            rule: rule.map(Box::new),
            at: Default::default(),
            selected: Vec::new(),
        }),
        &permitted(),
    )
}

#[test]
fn a_deploy_keeps_the_rule_its_tap_signed_and_the_next_push_deploys() {
    let (store, who) = shop();
    set(&store, &who, "web.env.GREETING", json!("hello"));
    let version = staged_version(&store, &who);
    let rule = signed_rule(&store, &who, (9, 1, "main"), true);

    deploy_with_rule(&store, &who, &version, (rule, None)).unwrap();

    assert_eq!(kept_rule(&store, &who), Some((9, 1, "main".to_owned())));
    let pushed = system(&store, &push(None, Some(H1), None));
    assert_eq!(pushed.admitted.len(), 1, "{pushed:?}");
}

#[test]
fn a_persons_deploy_builds_under_the_rule_on_a_run_cloud_dispatches_until_the_rule_ends() {
    use ployz_store::GithubRule;
    let (store, who) = shop();
    set(&store, &who, "web.env.GREETING", json!("hello"));
    let version = staged_version(&store, &who);
    let rule = signed_rule(&store, &who, (9, 1, "main"), true);
    let deployed = deploy_with_rule(&store, &person(), &version, (rule, None)).unwrap();
    let pushed = system(&store, &push(None, Some(H1), None));
    let (deployed, pushed) = (
        build_id(&deployed.id, "web"),
        build_id(&pushed.admitted[0].deployment.id, "web"),
    );

    assert!(
        matches!(
            store.github_rule(&deployed).unwrap(),
            Some(GithubRule::Dispatch(_))
        ),
        "a person's Deploy builds under the rule it signed"
    );
    assert!(matches!(
        store.github_rule(&pushed).unwrap(),
        Some(GithubRule::Push(_))
    ));

    end_rule(&store, &who, 2);
    assert_eq!(store.github_rule(&deployed).unwrap(), None);
    assert!(
        matches!(
            store.github_rule(&pushed).unwrap(),
            Some(GithubRule::Push(_))
        ),
        "a push's build still names the rule, which the grant Machine refuses once ended"
    );
}

/// Build on the Servers first, then GitHub.
fn servers_first(store: &ConfigStore, who: &Actor) {
    store
        .write(
            who,
            &ployz_store::SetBuildOrder {
                build_order: Some(ployz_store::BuildOrder::ServersThenGithub),
            },
        )
        .unwrap();
}

#[test]
fn a_persons_deploy_builds_under_the_rule_only_while_it_approves_the_service_as_frozen() {
    let (store, who) = shop();
    servers_first(&store, &who);
    publish(&store, &who);
    approve_rule(&store, &who, 1).unwrap();
    // web's build args changed, and the Deploy signed no rule over them.
    set(&store, &who, "web.env.GREETING", json!("hello"));
    let version = staged_version(&store, &who);
    let deployed = deploy_at(&store, &person(), &version, None).unwrap();
    let id = build_id(&deployed.id, "web");

    assert_eq!(
        store.github_rule(&id).unwrap(),
        None,
        "the rule names web, but not what this Deploy builds"
    );
    assert_eq!(
        store.sources(&deployed.id).unwrap()[0].builders[0],
        ployz_store::Builder::Servers,
        "a build under no rule keeps its walk"
    );
}

#[test]
fn a_persons_deploy_reuses_an_image_under_the_rule_only_with_proof_of_its_generation() {
    let (store, who) = shop();
    servers_first(&store, &who);
    set(&store, &who, "web.env.GREETING", json!("hello"));
    let version = staged_version(&store, &who);
    let rule = signed_rule(&store, &who, (9, 1, "main"), true);
    let deployed = deploy_with_rule(&store, &person(), &version, (rule, None)).unwrap();
    pin_web(&store, &deployed.id, H1, &permitted()).unwrap();
    let deployed = build_id(&deployed.id, "web");
    // A push under the same generation builds web, and a Server verifies it.
    let pushed = system(&store, &push(None, Some(H1), None)).admitted[0]
        .deployment
        .id
        .clone();
    let image = format!("sha256:{}", "d".repeat(64));
    built_on_github(&store, &build_id(&pushed, "web"), 41, "token-1", &image);
    let runner = ployz_store::RunnerId::parse("runner").unwrap();
    let claimed = store.claim(&pushed, &runner).unwrap();
    let web = ServiceName::parse("web").unwrap();
    store
        .keep_verified(&pushed, &runner, &[(web, verified_web(1))].into())
        .unwrap();
    backend::finish(&store, &pushed, claimed);

    assert!(store.github_proven(&deployed, &image).unwrap());
    assert_eq!(
        store.sources(&deployed.deployment).unwrap()[0].builders,
        [ployz_store::Builder::Servers, ployz_store::Builder::Github],
        "a build under the rule follows the Build Order"
    );
    // A new generation refuses the proof kept under the last one: the Deploy builds again.
    approve_rule(&store, &who, 2).unwrap();
    assert!(!store.github_proven(&deployed, &image).unwrap());
}

#[test]
fn a_build_under_the_rule_runs_on_the_servers_when_the_build_order_leaves_github_out() {
    let (store, who) = shop();
    store
        .write(
            &who,
            &ployz_store::SetBuildOrder {
                build_order: Some(ployz_store::BuildOrder::ServersOnly),
            },
        )
        .unwrap();
    set(&store, &who, "web.env.GREETING", json!("hello"));
    let version = staged_version(&store, &who);
    let rule = signed_rule(&store, &who, (9, 1, "main"), true);
    let deployed = deploy_with_rule(&store, &person(), &version, (rule, None)).unwrap();

    let web = &store.sources(&deployed.id).unwrap()[0];
    assert_eq!(web.builders, [ployz_store::Builder::Servers], "{web:?}");
    assert_eq!(web.message, None);
}

/// A push under the rule builds web's image `image` with a token, and its Deployment
/// ends before any Server verified it; a person retries it.
fn retried_unverified(store: &ConfigStore, who: &Actor, image: &str) -> ployz_store::GithubBuildId {
    publish(store, who);
    approve_rule(store, who, 1).unwrap();
    let pushed = system(store, &push(None, Some(H1), None)).admitted[0]
        .deployment
        .id
        .clone();
    built_on_github(store, &build_id(&pushed, "web"), 41, "token-1", image);
    backend::run(store, &pushed);
    let again = redeploy(5, &pushed);
    store
        .write_trusted(
            &person(),
            &ployz_store::Admit::Retry(again.clone()),
            &permitted(),
        )
        .unwrap();
    build_id(&again.id, "web")
}

#[test]
fn a_persons_retry_under_the_rule_never_reuses_an_image_only_its_token_proves() {
    let (store, who) = shop();
    let image = format!("ployz-build/web@sha256:{}", "d".repeat(64));
    let again = retried_unverified(&store, &who, &image);
    assert!(
        store.github_input(&again).unwrap().image_token.is_some(),
        "the retry copied its source's token"
    );

    assert!(
        !store.github_proven(&again, &image).unwrap(),
        "a token expires, so no Server may take it by the time the retry runs"
    );
}

#[test]
fn a_verified_build_from_an_earlier_generation_rides_no_claim_under_the_renewed_rule() {
    let (store, who) = shop();
    let image = format!("ployz-build/web@sha256:{}", "d".repeat(64));
    publish(&store, &who);
    approve_rule(&store, &who, 1).unwrap();
    let pushed = system(&store, &push(None, Some(H1), None)).admitted[0]
        .deployment
        .id
        .clone();
    built_on_github(&store, &build_id(&pushed, "web"), 41, "token-1", &image);
    let runner = ployz_store::RunnerId::parse("runner").unwrap();
    let claimed = store.claim(&pushed, &runner).unwrap();
    let web = ServiceName::parse("web").unwrap();
    store
        .keep_verified(&pushed, &runner, &[(web.clone(), verified_web(1))].into())
        .unwrap();
    backend::finish(&store, &pushed, claimed);
    // The rule is approved again over the same commit, and the retry builds afresh to
    // the same digest.
    approve_rule(&store, &who, 2).unwrap();
    let again = redeploy(6, &pushed);
    store
        .write_trusted(
            &person(),
            &ployz_store::Admit::Retry(again.clone()),
            &permitted(),
        )
        .unwrap();
    built_on_github(&store, &build_id(&again.id, "web"), 42, "token-2", &image);

    let claimed = store.claim(&again.id, &runner).unwrap();
    assert_eq!(
        claimed.verified.get(&web),
        None,
        "a Server refuses generation 1's claim beside generation 2's rule"
    );
    assert_eq!(claimed.image_tokens[&web].generation, 2);
}

#[test]
fn a_deploy_whose_rule_was_ended_since_its_tap_deploys_nothing_and_leaves_it_ended() {
    let (store, who) = shop();
    publish(&store, &who);
    approve_rule(&store, &who, 1).unwrap();
    set(&store, &who, "web.env.GREETING", json!("hello"));
    let version = staged_version(&store, &who);
    let tapped = signed_rule(&store, &who, (9, 2, "main"), true);
    end_rule(&store, &who, 2);

    let refused = deploy_with_rule(&store, &who, &version, (tapped, Some((9, 1)))).unwrap_err();

    assert_eq!(refused.code, RpcErrorCode::Conflict, "{refused:?}");
    assert_eq!(
        refused.message,
        "Automatic deploys were revoked for api, web. Deploy again to approve them."
    );
    assert_eq!(staged_version(&store, &who), version, "nothing was saved");
    let kept: ployz_store::RuleView = store
        .read(
            &who,
            &ployz_store::RuleQuery {
                environment: EnvironmentRef::default(),
                staged: false,
            },
        )
        .unwrap();
    let kept = kept.rules.into_iter().next().unwrap().open().unwrap();
    assert!(kept.ended && kept.generation == 2, "{kept:?}");
}

#[test]
fn the_rule_list_says_whether_each_rule_is_on_waiting_or_revoked() {
    let (store, who) = shop();
    publish(&store, &who);
    approve_rule(&store, &who, 1).unwrap();
    let listed = |store: &ConfigStore| {
        let view: ployz_store::RuleView = store
            .read(
                &who,
                &ployz_store::RuleQuery {
                    environment: EnvironmentRef::default(),
                    staged: false,
                },
            )
            .unwrap();
        view.listed()
            .into_iter()
            .map(|rule| (rule.from, rule.state))
            .collect::<Vec<_>>()
    };
    let [(from, ployz_store::RuleState::On)] = &listed(&store)[..] else {
        panic!("one rule, on: {:?}", listed(&store));
    };
    assert!(
        from.starts_with("pushes to ") && from.ends_with(":main"),
        "{from}"
    );

    add_git_service(&store, &who, 5, "worker");
    publish(&store, &who);
    assert_eq!(listed(&store)[0].1, ployz_store::RuleState::WaitsForDeploy);

    end_rule(&store, &who, 2);
    assert_eq!(listed(&store)[0].1, ployz_store::RuleState::Revoked);
}

/// What the plan says a person's Deploy needs for each built Service that reaches data.
fn plan(store: &ConfigStore, who: &Actor) -> ployz_store::PlanView {
    store
        .read(
            who,
            &ployz_store::PlanQuery {
                reapply: Vec::new(),
                environment: EnvironmentRef::default(),
                services: Vec::new(),
                target: true,
                deployment: None,
                at: Default::default(),
            },
        )
        .unwrap()
}

fn unsigned(store: &ConfigStore, who: &Actor) -> Vec<(String, ployz_store::Needs)> {
    plan(store, who)
        .unsigned
        .into_iter()
        .map(|entry| (entry.service.as_str().to_owned(), entry.needs))
        .collect()
}

/// The Services a Deploy of `services` ships that only a Source step signed with it builds.
fn sources(store: &ConfigStore, who: &Actor, services: &[&str]) -> Vec<String> {
    store
        .read(
            who,
            &ployz_store::PlanQuery {
                reapply: Vec::new(),
                services: services
                    .iter()
                    .map(|service| ServiceName::parse(*service).unwrap())
                    .collect(),
                target: true,
                ..ployz_store::PlanQuery::default()
            },
        )
        .unwrap()
        .sources
        .iter()
        .map(|service| service.as_str().to_owned())
        .collect()
}

/// Mounts a new Docker Volume on `service`, so it reaches data.
fn mount(store: &ConfigStore, who: &Actor, service: &str, id: u8) {
    store
        .write(
            who,
            &ployz_store::CreateVolume {
                restored_from: None,
                shared_writes: false,
                storage_locked: false,
                storage: ployz_core::config::VolumeKind::Docker {},
                id: ployz_store::VolumeId::parse(format!(
                    "00000000-0000-4000-8000-0000000000{id:02}"
                ))
                .unwrap(),
                environment: EnvironmentRef::default(),
                name: ployz_store::VolumeName::parse(format!("data-{service}")).unwrap(),
                mounts: vec![ployz_store::Mount {
                    service: ServiceName::parse(service).unwrap(),
                    path: "/data".into(),
                }],
            },
        )
        .unwrap();
}

#[test]
fn a_git_service_that_reaches_no_data_needs_the_rule() {
    use ployz_store::Needs;
    let (store, who) = shop();
    assert_eq!(
        unsigned(&store, &who),
        [
            ("web".to_owned(), Needs::Rule),
            ("api".to_owned(), Needs::Rule)
        ]
    );
    assert_eq!(sources(&store, &who, &[]), ["web", "api"]);
}

/// Cloud takes a Deploy's Source step only when it names each of these, so a Service
/// renamed since its Private DNS name was fixed is never left for its build to refuse.
#[test]
fn a_plan_names_each_git_service_only_a_source_builds_by_the_name_it_runs_under() {
    let (store, who) = shop();
    mount(&store, &who, "web", 21);
    mount(&store, &who, "api", 22);
    assert_eq!(sources(&store, &who, &[]), ["web", "api"]);
    // A Deploy of api alone ships no web, so it needs no Source step for it.
    assert_eq!(sources(&store, &who, &["api"]), ["api"]);
    store
        .write(
            &who,
            &ployz_store::Command::RenameService(ployz_store::RenameService {
                environment: EnvironmentRef::default(),
                service: ServiceName::parse("web").unwrap(),
                name: ServiceName::parse("frontend").unwrap(),
            }),
        )
        .unwrap();
    assert_eq!(sources(&store, &who, &["frontend"]), ["web"]);
    publish(&store, &who);
    approve_rule(&store, &who, 1).unwrap();
    assert_eq!(sources(&store, &who, &[]), Vec::<String>::new());
}

#[test]
fn a_built_service_that_reaches_data_needs_a_build_its_rule_vouches_for() {
    use ployz_store::Needs;
    let (store, who) = shop();
    store
        .write(
            &who,
            &ployz_store::CreateVolume {
                restored_from: None,
                shared_writes: false,
                storage_locked: false,
                storage: ployz_core::config::VolumeKind::Docker {},
                id: ployz_store::VolumeId::parse("00000000-0000-4000-8000-000000000005").unwrap(),
                environment: EnvironmentRef::default(),
                name: ployz_store::VolumeName::parse("data").unwrap(),
                mounts: vec![ployz_store::Mount {
                    service: ServiceName::parse("web").unwrap(),
                    path: "/data".into(),
                }],
            },
        )
        .unwrap();
    assert_eq!(
        unsigned(&store, &who),
        [
            ("web".to_owned(), Needs::Rule),
            ("api".to_owned(), Needs::Rule)
        ]
    );
    publish(&store, &who);
    approve_rule(&store, &who, 1).unwrap();
    // The rule approves web as it stands, but a person's Deploy builds nothing under it.
    // It lists api too, which then runs only from its builds.
    assert_eq!(
        unsigned(&store, &who),
        [
            ("web".to_owned(), Needs::Rebuild),
            ("api".to_owned(), Needs::Rebuild)
        ]
    );
    // Once a push built and deployed it, a person's Deploy of the same settings reuses
    // that build, and its Servers take the build's proof.
    let pushed = system(&store, &push(None, Some(H1), None)).admitted[0]
        .deployment
        .id
        .clone();
    // A receipt names its image by its bare content digest.
    let image = format!("sha256:{}", "d".repeat(64));
    built_on_github(&store, &build_id(&pushed, "web"), 41, "token-1", &image);
    let runner = ployz_store::RunnerId::parse("runner").unwrap();
    let claimed = store.claim(&pushed, &runner).unwrap();
    let web = ServiceName::parse("web").unwrap();
    store
        .keep_verified(&pushed, &runner, &[(web, verified_web(1))].into())
        .unwrap();
    backend::finish(&store, &pushed, claimed);
    // No Server verified a build of api.
    assert_eq!(unsigned(&store, &who), [("api".to_owned(), Needs::Rebuild)]);
    // A new generation of the rule refuses the proof the build kept under the last one.
    approve_rule(&store, &who, 2).unwrap();
    assert_eq!(
        unsigned(&store, &who),
        [
            ("web".to_owned(), Needs::Rebuild),
            ("api".to_owned(), Needs::Rebuild)
        ]
    );
    set(&store, &who, "web.env.GREETING", json!("hello"));
    assert_eq!(
        unsigned(&store, &who),
        [
            ("web".to_owned(), Needs::Rule),
            ("api".to_owned(), Needs::Rebuild)
        ]
    );
    end_rule(&store, &who, 3);
    assert_eq!(
        unsigned(&store, &who),
        [
            ("web".to_owned(), Needs::Rule),
            ("api".to_owned(), Needs::Rule)
        ]
    );
    assert_eq!(sources(&store, &who, &[]), ["web", "api"]);
}

#[test]
fn a_deploy_signs_a_revoked_rule_again_only_with_its_own_source_step() {
    let (store, who) = shop();
    publish(&store, &who);
    approve_rule(&store, &who, 1).unwrap();
    end_rule(&store, &who, 2);
    assert_eq!(sources(&store, &who, &[]), ["web", "api"]);

    set(&store, &who, "web.env.GREETING", json!("hello"));
    publish(&store, &who);
    assert_eq!(kept_rule(&store, &who), Some((9, 2, "main".to_owned())));
    let ended = store
        .read(
            &who,
            &ployz_store::RuleQuery {
                environment: EnvironmentRef::default(),
                staged: false,
            },
        )
        .unwrap()
        .rules
        .into_iter()
        .next()
        .unwrap()
        .open()
        .unwrap();
    assert!(ended.ended, "a Save with no Source step leaves it revoked");

    set(&store, &who, "web.env.GREETING", json!("again"));
    let version = staged_version(&store, &who);
    let signed = signed_rule(&store, &who, (9, 3, "main"), true);
    deploy_with_rule(&store, &who, &version, (signed, Some((9, 2)))).unwrap();
    assert_eq!(kept_rule(&store, &who), Some((9, 3, "main".to_owned())));
    assert_eq!(sources(&store, &who, &[]), Vec::<String>::new());
}

#[test]
fn turning_auto_deploy_off_keeps_the_service_in_the_rule_a_tap_drafts() {
    let (store, who) = shop();
    publish(&store, &who);
    approve_rule(&store, &who, 1).unwrap();
    set(&store, &who, "web.autoDeploy", json!("false"));

    let view = store
        .read(
            &who,
            &ployz_store::RuleQuery {
                environment: EnvironmentRef::default(),
                staged: true,
            },
        )
        .unwrap();

    let services = view.basis().branch_services();
    let names: Vec<&str> = services.iter().map(ServiceName::as_str).collect();
    assert!(
        names.contains(&"web") && names.contains(&"api"),
        "{names:?}"
    );
}

#[test]
fn a_push_under_a_rule_deploys_when_only_the_commit_changed() {
    let (store, who) = shop();
    publish(&store, &who);
    approve_rule(&store, &who, 1).unwrap();
    let automated = system(&store, &push(None, Some(H1), None));
    assert_eq!(automated.skipped, Vec::new());
    assert_eq!(automated.admitted.len(), 1);
    let claimed = store
        .claim(
            &automated.admitted[0].deployment.id,
            &ployz_store::RunnerId::parse("runner").unwrap(),
        )
        .unwrap();
    assert!(!claimed.rules.is_empty(), "the runner relays the rule");
    // A policy setting no Server reads changes nothing the rule approves.
    set(&store, &who, "web.waitForCi", json!(false));
    publish(&store, &who);
    let automated = system(&store, &push(Some(H1), Some(H2), None));
    assert_eq!(automated.skipped, Vec::new());
}

#[test]
fn a_push_under_a_rule_waits_for_approval_again_once_a_setting_changed() {
    let (store, who) = shop();
    publish(&store, &who);
    approve_rule(&store, &who, 1).unwrap();
    // A replica count isn't part of any one Container's settings, so it changes nothing.
    set(&store, &who, "web.replicas", json!(3));
    publish(&store, &who);
    assert_eq!(
        system(&store, &push(None, Some(H3), None)).admitted.len(),
        1
    );
    set(&store, &who, "web.env.NEW", json!("1"));
    publish(&store, &who);
    let automated = system(&store, &push(Some(H3), Some(H1), None));
    assert!(automated.admitted.is_empty());
    assert_eq!(
        reasons(&automated),
        vec!["web changed. Pushes wait for your next deploy."]
    );
    // Approved again over the new settings, the next push deploys.
    approve_rule(&store, &who, 2).unwrap();
    let automated = system(&store, &push(Some(H1), Some(H2), None));
    assert_eq!(automated.admitted.len(), 1);
    // A build setting is in the rule's policy rather than its template, and holds too.
    set(&store, &who, "web.buildMethod", json!("dockerfile"));
    publish(&store, &who);
    let automated = system(&store, &push(Some(H2), Some(H3), None));
    assert!(automated.admitted.is_empty());
    assert_eq!(
        reasons(&automated),
        vec!["web changed. Pushes wait for your next deploy."]
    );
}

#[test]
fn a_new_service_on_the_rules_branch_holds_the_push_and_shows_in_the_rule_view() {
    let (store, who) = shop();
    publish(&store, &who);
    approve_rule(&store, &who, 1).unwrap();
    add_git_service(&store, &who, 5, "worker");
    publish(&store, &who);
    let automated = system(&store, &push(None, Some(H1), None));
    assert!(automated.admitted.is_empty());
    assert_eq!(
        reasons(&automated),
        vec!["worker changed. Pushes wait for your next deploy."]
    );
    // The view the dashboard reads names what holds the push, so it can be approved.
    let view = store
        .read(
            &who,
            &ployz_store::RuleQuery {
                environment: EnvironmentRef::default(),
                staged: false,
            },
        )
        .unwrap();
    assert_eq!(view.changed, [ServiceName::parse("worker").unwrap()]);
}

// Catches an older CLI's `ployz github rule approve` keeping a rule beside the one way to
// sign one, a Save or a Deploy.
#[test]
fn a_rule_approved_on_its_own_is_refused_and_says_where_to_turn_it_on() {
    let (store, who) = shop();
    publish(&store, &who);

    let refused = store
        .write(
            &who,
            &ployz_store::ApproveRule {
                environment: EnvironmentRef::default(),
                rule: signed_rule(&store, &who, (9, 1, "main"), false),
                births: Default::default(),
            },
        )
        .unwrap_err();

    assert_eq!(refused.code, RpcErrorCode::InvalidArgument, "{refused:?}");
    assert_eq!(
        refused.message,
        ployz_store::RULE_APPROVE_GONE,
        "{refused:?}"
    );
    assert_eq!(kept_rule(&store, &who), None);
    // Turning automatic deploys off still works as an older CLI's `rule end` sends it.
    approve_rule(&store, &who, 1).unwrap();
    end_rule(&store, &who, 2);
    assert_eq!(kept_rule(&store, &who), Some((9, 2, "main".to_owned())));
}

// Catches an Off a page drafted before the rule moved to another branch ending the new rule.
#[test]
fn services_moving_to_another_branch_come_off_the_old_rule_in_the_same_save() {
    let (store, who) = shop();
    publish(&store, &who);
    approve_rule(&store, &who, 1).unwrap();
    let dev = signed_rule(&store, &who, (8, 1, "dev"), true);
    let twice =
        save_with_rule(&store, &who, &staged_version(&store, &who), (dev, None)).unwrap_err();
    assert_eq!(twice.code, RpcErrorCode::Conflict, "{twice:?}");
    assert!(
        twice
            .message
            .contains("approved under two automatic deploy rules"),
        "{twice:?}"
    );

    let dev = signed_rule(&store, &who, (8, 1, "dev"), true);
    let main = ended(&signed_rule(&store, &who, (9, 2, "main"), true));
    save_withdrawing(&store, &who, &staged_version(&store, &who), dev, vec![main]).unwrap();
    assert_eq!(
        kept_rules(&store, &who),
        vec![
            (8, 1, "dev".to_owned(), false),
            (9, 2, "main".to_owned(), true)
        ]
    );

    let stale = store
        .write(
            &who,
            &ployz_store::ApproveRule {
                environment: EnvironmentRef::default(),
                rule: ended(&signed_rule(&store, &who, (9, 2, "main"), false)),
                births: Default::default(),
            },
        )
        .unwrap_err();
    assert_eq!(stale.code, RpcErrorCode::Conflict, "{stale:?}");
}

fn ended(rule: &SignedRule) -> SignedRule {
    use ployz_core::authority::{Signed, Signer};
    let mut rule = rule.open().unwrap();
    rule.ended = true;
    rule.services.clear();
    Box::new(Signed::sign(&rule, &Signer::from_seed(&[7; 32])).unwrap())
}

fn save_withdrawing(
    store: &ConfigStore,
    who: &Actor,
    version: &str,
    rule: SignedRule,
    withdrawals: Vec<SignedRule>,
) -> Result<Written, ployz_core::RpcError> {
    store.write_trusted(
        who,
        &Command::Publish(Publish {
            id: None,
            environment: EnvironmentRef::default(),
            version: Some(version.to_owned()),
            message: None,
            accept_volume_loss: Vec::new(),
            rule: Some(ployz_store::SavedRule {
                rule,
                withdrawals: withdrawals.into_iter().map(|rule| *rule).collect(),
                births: Default::default(),
                prior: None,
            }),
        }),
        &Trusted::default(),
    )
}

fn kept_rules(store: &ConfigStore, who: &Actor) -> Vec<(u8, u64, String, bool)> {
    let view: ployz_store::RuleView = store
        .read(
            who,
            &ployz_store::RuleQuery {
                environment: EnvironmentRef::default(),
                staged: false,
            },
        )
        .unwrap();
    let mut rules: Vec<_> = (view.rules.into_iter())
        .map(|rule| {
            let rule = rule.open().unwrap();
            (
                rule.rule.as_bytes()[0],
                rule.generation,
                rule.source.github().unwrap().branch.clone(),
                rule.ended,
            )
        })
        .collect();
    rules.sort();
    rules
}

#[test]
fn a_rule_that_does_not_supersede_the_kept_one_is_refused() {
    let (store, who) = shop();
    publish(&store, &who);
    approve_rule(&store, &who, 2).unwrap();
    let refused = approve_rule(&store, &who, 2).unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::Conflict);
}

/// Run `run` of GitHub build `id` to its end, reporting `token` and the image `image`.
fn built_on_github(
    store: &ConfigStore,
    id: &ployz_store::GithubBuildId,
    run: u64,
    token: &str,
    image: &str,
) {
    store.github_begin(&id.deployment, ATTEMPT).unwrap();
    store
        .github_dispatched(
            id,
            &ployz_store::GithubRun {
                run_id: run,
                run_url: format!("https://github.com/acme/web/actions/runs/{run}"),
                workflow_ref: "acme/build/.github/workflows/build.yml@refs/heads/main".into(),
                repository: backend::repo_name("acme/web"),
                installation_id: 7,
                push: Some(false),
                attempt: Some(ATTEMPT.into()),
            },
        )
        .unwrap();
    let grant = ployz_store::GithubGrant {
        id: "grant".into(),
        machine: ployz_core::MachineId::parse("0123456789abcdef0123456789abcdef").unwrap(),
        fingerprint: "f".repeat(64),
    };
    store.github_check_in(id, run, &grant).unwrap();
    let ended = ployz_store::RunEnd::Built {
        platforms: vec!["linux/amd64".into()],
        image_token: Some(token.into()),
    };
    store
        .github_report(
            id,
            run,
            &ployz_store::GithubReport {
                from: 0,
                lines: Vec::new(),
                ended: Some(ended),
            },
        )
        .unwrap();
    let receipt = json!({"fingerprint": "f".repeat(64), "image": {"reference": image}});
    store
        .github_settle(
            id,
            run,
            &ployz_store::GithubEnd::Built { receipt },
            ATTEMPT,
            false,
        )
        .unwrap();
}

/// The worker attempt that runs a Deployment's GitHub builds in these tests.
const ATTEMPT: &str = "runner";

/// End GitHub build `id` without a run, on the image `image` a Machine still holds.
fn reused(store: &ConfigStore, id: &ployz_store::GithubBuildId, image: &str) {
    let receipt = json!({"fingerprint": "f".repeat(64), "image": {"reference": image}});
    store.github_begin(&id.deployment, ATTEMPT).unwrap();
    store
        .github_pass_on(
            id,
            &ployz_store::GithubEnd::Built { receipt },
            None,
            ATTEMPT,
        )
        .unwrap();
}

/// What Cloud trusts a person with every permission to do.
fn permitted() -> Trusted {
    Trusted {
        permissions: Some(ployz_store::Permission::ALL.iter().copied().collect()),
        ..Trusted::default()
    }
}

fn person() -> Actor {
    Actor {
        principal: Some(ployz_store::Principal::parse("ada").unwrap()),
        ..Actor::system(org())
    }
}

fn build_id(deployment: &ployz_store::DeploymentId, service: &str) -> ployz_store::GithubBuildId {
    ployz_store::GithubBuildId::parse(&format!("{deployment}.{service}")).unwrap()
}

/// A push of [`H1`] under rule generation 1, built on GitHub with `token` and `image`.
fn pushed_and_built(
    store: &ConfigStore,
    who: &Actor,
    token: &str,
    image: &str,
) -> ployz_store::DeploymentId {
    publish(store, who);
    approve_rule(store, who, 1).unwrap();
    let pushed = system(store, &push(None, Some(H1), None)).admitted[0]
        .deployment
        .id
        .clone();
    built_on_github(store, &build_id(&pushed, "web"), 41, token, image);
    backend::run(store, &pushed);
    pushed
}

fn redeploy(n: u8, source: &ployz_store::DeploymentId) -> ployz_store::Retry {
    ployz_store::Retry {
        id: ployz_store::DeploymentId::parse(format!("00000000-0000-4000-8000-0000000009{n:02}"))
            .unwrap(),
        deployment: source.clone(),
        rolls_back: None,
        version: None,
        accept_volume_loss: Vec::new(),
        versions: Vec::new(),
        copies: Vec::new(),
    }
}

/// A Server admits a rule-built image only with the rule and the build's token, so the
/// runner of a redeploy a person asked for gets both.
#[test]
fn a_persons_redeploy_of_a_rule_built_image_carries_the_rule_and_its_token() {
    let (store, system_actor) = shop();
    let first = format!("ployz-build/web@sha256:{}", "d".repeat(64));
    let pushed = pushed_and_built(&store, &system_actor, "token-1", &first);
    let again = redeploy(3, &pushed);
    store
        .write_trusted(
            &person(),
            &ployz_store::Admit::Retry(again.clone()),
            &permitted(),
        )
        .unwrap();
    reused(&store, &build_id(&again.id, "web"), &first);
    let claimed = store
        .claim(&again.id, &ployz_store::RunnerId::parse("runner").unwrap())
        .unwrap();
    assert!(!claimed.rules.is_empty());
    assert_eq!(
        claimed
            .image_tokens
            .values()
            .map(|token| token.token.as_str())
            .collect::<Vec<_>>(),
        ["token-1"]
    );
}

/// What a Server issued for a rule-built image outlives the build's token: a rollback
/// carries its source's, and a drain finds the newest for a copy's own image under the
/// Environment's rule, and none for another image.
#[test]
fn a_verified_build_rides_a_rollback_and_a_drain_of_its_image() {
    use ployz_core::authority::{BuiltImageDigest, PayloadDigest, RuleEvidence};
    let (store, who) = shop();
    let image = format!("ployz-build/web@sha256:{}", "d".repeat(64));
    publish(&store, &who);
    approve_rule(&store, &who, 1).unwrap();
    let pushed = system(&store, &push(None, Some(H1), None)).admitted[0]
        .deployment
        .id
        .clone();
    built_on_github(&store, &build_id(&pushed, "web"), 41, "token-1", &image);
    let runner = ployz_store::RunnerId::parse("runner").unwrap();
    let claimed = store.claim(&pushed, &runner).unwrap();
    let namespace = claimed.rules.first().unwrap().open().unwrap().namespace;
    let web = ServiceName::parse("web").unwrap();
    let kept = verified_web(1);
    store
        .keep_verified(&pushed, &runner, &[(web.clone(), kept.clone())].into())
        .unwrap();
    backend::finish(&store, &pushed, claimed);

    let back = redeploy(3, &pushed);
    store
        .write_trusted(
            &person(),
            &ployz_store::Admit::Retry(back.clone()),
            &permitted(),
        )
        .unwrap();
    reused(&store, &build_id(&back.id, "web"), &image);
    let claimed = store.claim(&back.id, &runner).unwrap();
    assert_eq!(claimed.verified.get(&web), Some(&kept));

    let drained = |image: &str| {
        store
            .read(
                &who,
                &ployz_store::VersionsQuery {
                    namespace: namespace.clone(),
                    service: web.clone(),
                    digest: PayloadDigest::from_bytes([0; 32]),
                    image: Some(BuiltImageDigest::parse(&format!("sha256:{image}")).unwrap()),
                },
            )
            .unwrap()
            .rule
    };
    let proof = drained(&"d".repeat(64)).expect("the copy's image has a verified build");
    assert_eq!(proof.proof.evidence, RuleEvidence::Verified(kept.verified));
    assert_eq!(proof.proof.claim, Some(kept.claim));
    assert_eq!(drained(&"c".repeat(64)), None);
    // Under the rule's next generation the kept proof proves nothing, so a build's
    // fresh token for the same image goes in its place.
    approve_rule(&store, &who, 2).unwrap();
    assert_eq!(drained(&"d".repeat(64)), None);
}

/// What a Server issued for web's image `sha256:dd…` under generation `generation` of
/// [`approve_rule`]'s rule.
fn verified_web(generation: u64) -> ployz_store::VerifiedClaim {
    use ployz_core::authority::{
        AttestKey, BuildClaim, BuildStage, BuiltImageDigest, CommitAuthority, CommitSha,
        PolicyDigest, RuleId, VerifiedBuild,
    };
    ployz_store::VerifiedClaim {
        claim: BuildClaim {
            cluster: ployz_core::SealingPublicKey::from_bytes([3; 32]),
            rule: RuleId::from_bytes([9; 16]),
            generation,
            service: ServiceName::parse("web").unwrap(),
            policy: PolicyDigest::from_bytes([1; 32]),
            commit: CommitSha::parse(H1).unwrap(),
            authority: CommitAuthority::Head,
            stage: BuildStage::Built {
                image: BuiltImageDigest::parse(&format!("sha256:{}", "d".repeat(64))).unwrap(),
                attest: AttestKey::from_bytes([5; 32]),
            },
        },
        verified: VerifiedBuild::from_bytes([0x5a; 32]),
    }
}

#[test]
fn a_redeploy_reusing_its_sources_image_keeps_that_images_token() {
    use ployz_core::authority::CommitAuthority;
    let (store, system_actor) = shop();
    let first = format!("ployz-build/web@sha256:{}", "d".repeat(64));
    let pushed = pushed_and_built(&store, &system_actor, "token-1", &first);
    let again = redeploy(3, &pushed);
    store
        .write_trusted(
            &person(),
            &ployz_store::Admit::Retry(again.clone()),
            &permitted(),
        )
        .unwrap();
    let web = build_id(&again.id, "web");
    reused(&store, &web, &first);
    let token = store.github_input(&web).unwrap().image_token.unwrap();
    assert_eq!(
        (token.token.as_str(), token.authority),
        ("token-1", CommitAuthority::Head)
    );
    // Another image keeps no token: none names it.
    let other = redeploy(4, &pushed);
    store
        .write_trusted(
            &person(),
            &ployz_store::Admit::Retry(other.clone()),
            &permitted(),
        )
        .unwrap();
    let web = build_id(&other.id, "web");
    reused(
        &store,
        &web,
        &format!("ployz-build/web@sha256:{}", "c".repeat(64)),
    );
    assert_eq!(store.github_input(&web).unwrap().image_token, None);
}

/// Sign `generation` of a registry rule for `ghcr.io/acme/worker` over worker's settings
/// as they are Saved.
fn signed_registry_rule(store: &ConfigStore, who: &Actor, generation: u64) -> SignedRule {
    signed_registry_rule_on(store, who, (5, generation), "ghcr.io")
}

// Catches a registry rule that leaves every Deploy of a new digest waiting for a tap, or
// one that stands for a tag or another repository's image.
#[test]
fn a_registry_rule_covers_each_digest_of_its_repository_and_nothing_else() {
    let (store, who) = shop();
    let digest = |n: char| format!("sha256:{}", n.to_string().repeat(64));
    store
        .write(
            &who,
            &ployz_store::CreateService {
                id: ployz_store::ServiceLineageId::parse("00000000-0000-4000-8000-000000000006")
                    .unwrap(),
                environment: EnvironmentRef::default(),
                name: ServiceName::parse("worker").unwrap(),
                image: Some(format!("ghcr.io/acme/worker@{}", digest('a'))),
                template: None,
            },
        )
        .unwrap();
    store
        .write(
            &who,
            &ployz_store::CreateVolume {
                restored_from: None,
                shared_writes: false,
                storage_locked: false,
                storage: ployz_core::config::VolumeKind::Docker {},
                id: ployz_store::VolumeId::parse("00000000-0000-4000-8000-000000000007").unwrap(),
                environment: EnvironmentRef::default(),
                name: ployz_store::VolumeName::parse("jobs").unwrap(),
                mounts: vec![ployz_store::Mount {
                    service: ServiceName::parse("worker").unwrap(),
                    path: "/jobs".into(),
                }],
            },
        )
        .unwrap();
    publish(&store, &who);
    let worker = |store: &ConfigStore| {
        unsigned(store, &who)
            .into_iter()
            .any(|(service, _)| service == "worker")
    };
    assert!(worker(&store), "worker reaches data, so it needs a tap");
    let rule = signed_registry_rule(&store, &who, 1);
    save_with_rule(&store, &who, &staged_version(&store, &who), (rule, None)).unwrap();
    assert!(
        !worker(&store),
        "the rule approves the digest it was signed beside"
    );
    // A new image pushed to the repository deploys with no tap.
    set(
        &store,
        &who,
        "worker.image",
        json!(format!("ghcr.io/acme/worker@{}", digest('b'))),
    );
    publish(&store, &who);
    assert!(!worker(&store), "a new digest of the repository deploys");
    for image in [
        "ghcr.io/acme/worker:1".to_owned(),
        format!("ghcr.io/acme/worker-x@{}", digest('b')),
        format!("docker.io/acme/worker@{}", digest('b')),
    ] {
        set(&store, &who, "worker.image", json!(image));
        publish(&store, &who);
        assert!(worker(&store), "{image} needs a tap");
    }
}

// Catches a moved Volume's start taking the login an older Deploy froze for a registry the
// Service has left, which its Server refuses as one for another host.
#[test]
fn a_registry_rules_proof_comes_with_no_login_once_the_newest_deploy_froze_none() {
    let (store, who) = shop();
    let digest = format!("sha256:{}", "a".repeat(64));
    store
        .write(
            &who,
            &ployz_store::CreateService {
                id: ployz_store::ServiceLineageId::parse("00000000-0000-4000-8000-000000000006")
                    .unwrap(),
                environment: EnvironmentRef::default(),
                name: ServiceName::parse("worker").unwrap(),
                image: Some(format!("ghcr.io/acme/worker@{digest}")),
                template: None,
            },
        )
        .unwrap();
    set(
        &store,
        &who,
        "worker.registryCredential",
        ployz_store::testing::sealed_login_for("ghcr.io", "worker"),
    );
    publish(&store, &who);
    let rule = signed_registry_rule(&store, &who, 1);
    save_with_rule(&store, &who, &staged_version(&store, &who), (rule, None)).unwrap();
    deploy(&store, &who, "00000000-0000-4000-8000-000000000108");
    run(&store, "00000000-0000-4000-8000-000000000108");
    // The Service moves to a public repository and pulls with no login.
    let public = format!("docker.io/acme/worker@{digest}");
    set(&store, &who, "worker.image", json!(public));
    store
        .write(
            &who,
            &Command::Edit(Edit {
                environment: EnvironmentRef::default(),
                expect: None,
                changes: vec![Change::Unset {
                    path: SettingPath::parse("worker.registryCredential").unwrap(),
                }],
            }),
        )
        .unwrap();
    publish(&store, &who);
    let rule = signed_registry_rule_on(&store, &who, (6, 1), "docker.io");
    let old = ended(&signed_registry_rule_on(&store, &who, (5, 2), "ghcr.io"));
    save_withdrawing(&store, &who, &staged_version(&store, &who), rule, vec![old]).unwrap();
    deploy(&store, &who, "00000000-0000-4000-8000-000000000109");
    run(&store, "00000000-0000-4000-8000-000000000109");

    let view: ployz_store::RuleView = store
        .read(
            &who,
            &ployz_store::RuleQuery {
                environment: EnvironmentRef::default(),
                staged: false,
            },
        )
        .unwrap();
    let kept = store
        .versions(
            &who.organization,
            &ployz_store::VersionsQuery {
                namespace: view.namespace,
                service: ServiceName::parse("worker").unwrap(),
                digest: ployz_core::authority::PayloadDigest::parse(&"0".repeat(64)).unwrap(),
                image: ployz_core::authority::BuiltImageDigest::named_by(&public),
            },
        )
        .unwrap();
    assert!(kept.rule.is_some(), "the registry rule covers worker");
    assert_eq!(kept.rule.as_ref().and_then(|rule| rule.login.clone()), None);
}

/// Run Deployment `id` to success.
fn run(store: &ConfigStore, id: &str) {
    let id = ployz_store::DeploymentId::parse(id).unwrap();
    let claimed = store
        .claim(&id, &ployz_store::RunnerId::parse("runner").unwrap())
        .unwrap();
    backend::finish(store, &id, claimed);
}

fn deploy(store: &ConfigStore, who: &Actor, id: &str) {
    store
        .write_trusted(
            who,
            &ployz_store::Admit::Deploy(ployz_store::Deploy {
                id: ployz_store::DeploymentId::parse(id).unwrap(),
                environment: EnvironmentRef::default(),
                services: Vec::new(),
                version: None,
                upload: None,
                accept_volume_loss: Vec::new(),
                message: None,
                prune: false,
                no_prune: false,
                versions: Vec::new(),
                copies: Vec::new(),
                recreate: Vec::new(),
                rule: None,
                at: Default::default(),
                selected: Vec::new(),
            }),
            &Trusted::default(),
        )
        .unwrap();
}

// Catches a moved Volume's start, or any copy a registry rule admits away from its Deploy,
// reaching its Server with no login, so the Server's own pull of a private image fails.
#[test]
fn a_registry_rules_proof_comes_with_the_login_the_services_deploy_froze() {
    let (store, who) = shop();
    let image = registry_worker(&store, &who);
    let view: ployz_store::RuleView = store
        .read(
            &who,
            &ployz_store::RuleQuery {
                environment: EnvironmentRef::default(),
                staged: false,
            },
        )
        .unwrap();
    let kept = store
        .versions(
            &who.organization,
            &ployz_store::VersionsQuery {
                namespace: view.namespace,
                service: ServiceName::parse("worker").unwrap(),
                digest: ployz_core::authority::PayloadDigest::parse(&"0".repeat(64)).unwrap(),
                image: ployz_core::authority::BuiltImageDigest::named_by(&image),
            },
        )
        .unwrap();
    assert!(kept.rule.is_some(), "the registry rule covers worker");
    let login = ployz_store::testing::login_for("ghcr.io", "worker");
    assert_eq!(
        kept.rule.as_ref().and_then(|rule| rule.login.clone()),
        Some(login.clone())
    );
    // A CLI reads it over HTTPS, so the login crosses JSON beside the rule.
    let wire = serde_json::to_value(ployz_store::View::Versions(kept.clone())).unwrap();
    assert_eq!(
        wire["registry_login"],
        serde_json::to_value(&login).unwrap()
    );
    assert_eq!(
        serde_json::from_value::<ployz_store::View>(wire).unwrap(),
        ployz_store::View::Versions(kept)
    );
}

// Catches a moved Volume's start taking the login of a Deploy that never ran: one queued
// with no login and cancelled leaves the private image's Service running with its login.
#[test]
fn a_registry_rules_proof_keeps_the_login_of_the_deploy_that_ran_past_a_cancelled_one() {
    let (store, who) = shop();
    let image = format!("ghcr.io/acme/worker@sha256:{}", "a".repeat(64));
    store
        .write(
            &who,
            &ployz_store::CreateService {
                id: ployz_store::ServiceLineageId::parse("00000000-0000-4000-8000-000000000006")
                    .unwrap(),
                environment: EnvironmentRef::default(),
                name: ServiceName::parse("worker").unwrap(),
                image: Some(image.clone()),
                template: None,
            },
        )
        .unwrap();
    set(
        &store,
        &who,
        "worker.registryCredential",
        ployz_store::testing::sealed_login_for("ghcr.io", "worker"),
    );
    publish(&store, &who);
    let rule = signed_registry_rule(&store, &who, 1);
    save_with_rule(&store, &who, &staged_version(&store, &who), (rule, None)).unwrap();
    deploy(&store, &who, "00000000-0000-4000-8000-000000000108");
    run(&store, "00000000-0000-4000-8000-000000000108");
    store
        .write(
            &who,
            &Command::Edit(Edit {
                environment: EnvironmentRef::default(),
                expect: None,
                changes: vec![Change::Unset {
                    path: SettingPath::parse("worker.registryCredential").unwrap(),
                }],
            }),
        )
        .unwrap();
    publish(&store, &who);
    deploy(&store, &who, "00000000-0000-4000-8000-000000000109");
    store
        .write(
            &who,
            &ployz_store::Cancel {
                deployment: ployz_store::DeploymentId::parse(
                    "00000000-0000-4000-8000-000000000109",
                )
                .unwrap(),
            },
        )
        .unwrap();

    let view: ployz_store::RuleView = store
        .read(
            &who,
            &ployz_store::RuleQuery {
                environment: EnvironmentRef::default(),
                staged: false,
            },
        )
        .unwrap();
    let kept = store
        .versions(
            &who.organization,
            &ployz_store::VersionsQuery {
                namespace: view.namespace,
                service: ServiceName::parse("worker").unwrap(),
                digest: ployz_core::authority::PayloadDigest::parse(&"0".repeat(64)).unwrap(),
                image: ployz_core::authority::BuiltImageDigest::named_by(&image),
            },
        )
        .unwrap();
    assert!(kept.rule.is_some(), "the registry rule covers worker");
    assert_eq!(
        kept.rule.as_ref().and_then(|rule| rule.login.clone()),
        Some(ployz_store::testing::login_for("ghcr.io", "worker"))
    );
}

// Catches the login of what's applied read from the newest Deployment that marked the
// Service deployed: a late report after a runner takeover marks it so without advancing
// Applied State, and that Deployment froze no login.
#[test]
fn a_registry_rules_proof_keeps_the_applied_login_past_a_late_report_after_a_takeover() {
    let (store, who) = shop();
    let image = format!("ghcr.io/acme/worker@sha256:{}", "a".repeat(64));
    store
        .write(
            &who,
            &ployz_store::CreateService {
                id: ployz_store::ServiceLineageId::parse("00000000-0000-4000-8000-000000000006")
                    .unwrap(),
                environment: EnvironmentRef::default(),
                name: ServiceName::parse("worker").unwrap(),
                image: Some(image.clone()),
                template: None,
            },
        )
        .unwrap();
    set(
        &store,
        &who,
        "worker.registryCredential",
        ployz_store::testing::sealed_login_for("ghcr.io", "worker"),
    );
    publish(&store, &who);
    let rule = signed_registry_rule(&store, &who, 1);
    save_with_rule(&store, &who, &staged_version(&store, &who), (rule, None)).unwrap();
    deploy(&store, &who, "00000000-0000-4000-8000-000000000108");
    run(&store, "00000000-0000-4000-8000-000000000108");
    store
        .write(
            &who,
            &Command::Edit(Edit {
                environment: EnvironmentRef::default(),
                expect: None,
                changes: vec![Change::Unset {
                    path: SettingPath::parse("worker.registryCredential").unwrap(),
                }],
            }),
        )
        .unwrap();
    publish(&store, &who);
    deploy(&store, &who, "00000000-0000-4000-8000-000000000109");
    let id = ployz_store::DeploymentId::parse("00000000-0000-4000-8000-000000000109").unwrap();
    let runner = ployz_store::RunnerId::parse("runner").unwrap();
    let claimed = store.claim(&id, &runner).unwrap();
    let n = backend::confirm(&store, &id, &claimed, &[], 0);
    deploy(&store, &who, "00000000-0000-4000-8000-000000000110");
    let next = ployz_store::DeploymentId::parse("00000000-0000-4000-8000-000000000110").unwrap();
    let other = ployz_store::RunnerId::parse("runner-b").unwrap();
    store.claim(&next, &other).unwrap();
    let completed = (0..n).map(|i| json!({"type":"remove_container","machine_id":"a".repeat(32),"container_id":format!("{i:064x}")})).collect::<Vec<_>>();
    store
        .record(
            &id,
            &runner,
            ployz_store::RunEvidence::Executed {
                progress: vec![],
                removed: vec![],
                outcome: Box::new(
                    serde_json::from_value(
                        json!({"type":"interrupted","completed":completed,"unexecuted":[]}),
                    )
                    .unwrap(),
                ),
            },
        )
        .unwrap();
    store
        .record(
            &next,
            &other,
            ployz_store::RunEvidence::NotExecuted("stopped".into()),
        )
        .unwrap();
    let view: ployz_store::RuleView = store
        .read(
            &who,
            &ployz_store::RuleQuery {
                environment: EnvironmentRef::default(),
                staged: false,
            },
        )
        .unwrap();
    let kept = store
        .versions(
            &who.organization,
            &ployz_store::VersionsQuery {
                namespace: view.namespace,
                service: ServiceName::parse("worker").unwrap(),
                digest: ployz_core::authority::PayloadDigest::parse(&"0".repeat(64)).unwrap(),
                image: ployz_core::authority::BuiltImageDigest::named_by(&image),
            },
        )
        .unwrap();
    assert!(kept.rule.is_some(), "the registry rule covers worker");
    assert_eq!(
        kept.rule.as_ref().and_then(|rule| rule.login.clone()),
        Some(ployz_store::testing::login_for("ghcr.io", "worker"))
    );
}

#[test]
fn a_push_under_a_rule_ships_the_service_running_its_image_once_the_rule_covers_it() {
    ships_the_service_running_its_image_under_a_rule("web");
}

#[test]
fn a_build_verified_for_the_service_running_its_image_is_kept_for_the_one_it_builds() {
    ships_the_service_running_its_image_under_a_rule("worker");
}

fn ships_the_service_running_its_image_under_a_rule(verified_for: &str) {
    use ployz_core::authority::rule::Builder;
    use ployz_core::authority::rule_draft::RuleTerms;
    use ployz_core::authority::{AutoDeployRule, RuleId, Signed, Signer, SignerKey};
    let (store, who) = shop();
    store
        .write(
            &who,
            &ployz_store::CreateService {
                id: ployz_store::ServiceLineageId::parse("00000000-0000-4000-8000-000000000007")
                    .unwrap(),
                environment: EnvironmentRef::default(),
                name: ServiceName::parse("worker").unwrap(),
                image: None,
                template: None,
            },
        )
        .unwrap();
    set(&store, &who, "worker.imageFrom", json!("web"));
    publish(&store, &who);
    approve_rule(&store, &who, 1).unwrap();
    let automated = system(&store, &push(None, Some(H1), None));
    assert!(automated.admitted.is_empty());
    assert_eq!(
        reasons(&automated),
        vec!["worker changed. Pushes wait for your next deploy."]
    );
    let view: ployz_store::RuleView = store
        .read(
            &who,
            &ployz_store::RuleQuery {
                environment: EnvironmentRef::default(),
                staged: true,
            },
        )
        .unwrap();
    let signer = Signer::from_seed(&[7; 32]);
    let rule = AutoDeployRule::draft(
        &mut view.basis(),
        &[
            ServiceName::parse("api").unwrap(),
            ServiceName::parse("web").unwrap(),
        ],
        RuleTerms {
            cluster: ployz_core::SealingPublicKey::from_bytes([3; 32]),
            machines: Vec::new(),
            owner_id: 1,
            builder: Builder::pinned(),
            platform: "linux/amd64".to_owned(),
            new_rule: RuleId::from_bytes([8; 16]),
            issued_at: ployz_core::authority::Timestamp::from_millis(1_800_000_000_000).unwrap(),
            signer: SignerKey::Device(ployz_core::DeviceKey::from_bytes(
                *signer.public().as_bytes(),
            )),
        },
    )
    .unwrap();
    let worker = rule
        .service(&ServiceName::parse("worker").unwrap())
        .unwrap();
    assert_eq!(worker.image_from, Some(ServiceName::parse("web").unwrap()));
    let prior = kept_rule(&store, &who).map(|(id, generation, _)| (id, generation));
    let signed = Box::new(Signed::sign(&rule, &signer).unwrap());
    save_with_rule(&store, &who, &staged_version(&store, &who), (signed, prior)).unwrap();
    let automated = system(&store, &push(Some(H1), Some(H2), None));
    assert_eq!(automated.skipped, Vec::new());
    let shipped: Vec<&str> = automated.admitted[0]
        .deployment
        .services
        .iter()
        .map(ServiceName::as_str)
        .collect();
    assert!(shipped.contains(&"worker"), "{shipped:?}");
    let pushed = automated.admitted[0].deployment.id.clone();
    let image = format!("sha256:{}", "d".repeat(64));
    built_on_github(&store, &build_id(&pushed, "web"), 41, "token-1", &image);
    let runner = ployz_store::RunnerId::parse("runner").unwrap();
    let claimed = store.claim(&pushed, &runner).unwrap();
    store
        .keep_verified(
            &pushed,
            &runner,
            &[(ServiceName::parse(verified_for).unwrap(), verified_web(2))].into(),
        )
        .unwrap();
    let proof = store
        .verified_proof(
            &pushed,
            (
                &claimed.intent.namespace,
                &ServiceName::parse("worker").unwrap(),
            ),
            ployz_core::authority::BuiltImageDigest::parse(&image).unwrap(),
        )
        .unwrap();
    assert!(proof.is_some(), "worker runs web's verified build");
    backend::finish(&store, &pushed, claimed);
    assert_eq!(
        unsigned(&store, &who),
        [("api".to_owned(), ployz_store::Needs::Rebuild)]
    );
}

fn push_run(run_id: u64) -> ployz_store::GithubRun {
    ployz_store::GithubRun {
        run_id,
        run_url: format!("https://github.com/acme/web/actions/runs/{run_id}"),
        workflow_ref: "getployz/build/.github/workflows/build.yml@refs/tags/v1".into(),
        repository: backend::repo_name("acme/web"),
        installation_id: 7,
        push: Some(true),
        attempt: Some(ATTEMPT.into()),
    }
}

fn push_claims(run_id: u64) -> ployz_store::GithubClaims {
    ployz_store::GithubClaims {
        repository_id: "11".into(),
        workflow_ref: "acme/web/.github/workflows/ployz-build.yml@refs/heads/main".into(),
        job_workflow_ref: "getployz/build/.github/workflows/build.yml@refs/tags/v1".into(),
        run_id: run_id.to_string(),
        event_name: "push".into(),
    }
}

#[test]
fn a_push_after_its_rule_ended_deploys_nothing_and_its_run_is_told_why() {
    let (store, who) = shop();
    publish(&store, &who);
    approve_rule(&store, &who, 1).unwrap();
    end_rule(&store, &who, 2);

    let automated = system(&store, &push(None, Some(H1), None));

    assert!(automated.admitted.is_empty(), "{automated:?}");
    let reasons = reasons(&automated);
    assert_eq!(reasons.len(), 1, "{reasons:?}");
    assert!(
        reasons[0].starts_with("Automatic deploys from main were revoked on ")
            && reasons[0].ends_with("Your next deploy signs a new rule."),
        "{reasons:?}"
    );
    let refused = store
        .github_close_cohort(&push_claims(79), H1, true)
        .unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::NotFound);
    assert_eq!(refused.details.get("reason"), Some(&json!("rule_ended")));
}

#[test]
fn a_push_s_run_takes_every_build_it_holds_in_its_one_check_in_and_none_after() {
    let (store, who) = shop();
    publish(&store, &who);
    approve_rule(&store, &who, 1).unwrap();
    let pushed = system(&store, &push(None, Some(H1), None)).admitted[0]
        .deployment
        .id
        .clone();
    let (api, web) = (build_id(&pushed, "api"), build_id(&pushed, "web"));
    store.github_begin(&pushed, ATTEMPT).unwrap();
    let close = |commit, late| store.github_close_cohort(&push_claims(77), commit, late);
    assert_eq!(close(H1, false).unwrap(), GithubCohort::Waiting);
    let run = push_run(77);
    store.github_dispatched(&web, &run).unwrap();
    store.github_dispatched(&api, &run).unwrap();
    assert_eq!(close(H1, false).unwrap(), GithubCohort::Waiting);
    store.github_starts_recorded(&pushed, ATTEMPT).unwrap();

    assert_eq!(close(H2, false).unwrap(), GithubCohort::Waiting);
    let other = close(H2, true).unwrap_err();
    assert_eq!(other.code, RpcErrorCode::Conflict);
    assert_eq!(other.details.get("reason"), Some(&json!("other_commit")));
    assert_eq!(
        close(H1, false).unwrap(),
        GithubCohort::Closed {
            builds: vec![api.clone(), web.clone()],
            timed_out: false,
        }
    );
    assert!(store.github_cohort_closed(77).unwrap());
    for id in [&api, &web] {
        let build = match store.github_build(id).unwrap() {
            ployz_store::GithubHandOff::Held(build) => *build,
            ployz_store::GithubHandOff::PassedOn { why } => panic!("passed on: {why}"),
        };
        assert!(build.accepted, "{id} is accepted");
    }
    assert_eq!(close(H1, true).unwrap_err().code, RpcErrorCode::Conflict);
}

#[test]
fn a_build_handed_to_a_run_while_it_checks_in_is_taken_by_that_check_in() {
    if std::env::var_os("PLOYZ_STORE_TEST_POSTGRES").is_none() {
        return;
    }
    let url = backend::fresh_url(&tempfile::tempdir().unwrap());
    let (store, who) = shop_on(ConfigStore::open(&url, backend::key()).unwrap());
    publish(&store, &who);
    approve_rule(&store, &who, 1).unwrap();
    let pushed = system(&store, &push(None, Some(H1), None)).admitted[0]
        .deployment
        .id
        .clone();
    let (api, web) = (build_id(&pushed, "api"), build_id(&pushed, "web"));
    store.github_begin(&pushed, ATTEMPT).unwrap();
    let run = push_run(77);
    store.github_dispatched(&web, &run).unwrap();
    store.github_starts_recorded(&pushed, ATTEMPT).unwrap();

    let mut other = postgres::Client::connect(&url, postgres::NoTls).unwrap();
    let mut held = other.transaction().unwrap();
    held.execute(
        "UPDATE config_environment SET working_revision = working_revision WHERE id = $1",
        &[&"00000000-0000-4000-8000-000000000002"],
    )
    .unwrap();
    let queued = |writes: i64| {
        let waiting = "SELECT COUNT(*) FROM pg_stat_activity \
                       WHERE datname = current_database() AND wait_event_type = 'Lock'";
        while backend::count(&url, waiting) < writes {}
    };
    let (handed, closed) = std::thread::scope(|threads| {
        let handed = threads.spawn(|| store.github_dispatched(&api, &run));
        queued(1);
        let closed = threads.spawn(|| store.github_close_cohort(&push_claims(77), H1, true));
        queued(2);
        held.rollback().unwrap();
        (handed.join().unwrap(), closed.join().unwrap())
    });

    assert_eq!(handed.unwrap(), ployz_store::GithubRecorded::Held);
    assert_eq!(
        closed.unwrap(),
        GithubCohort::Closed {
            builds: vec![api, web],
            timed_out: false,
        }
    );
}

#[test]
fn only_the_first_deployment_to_find_a_run_ended_reruns_it_and_only_once() {
    let (store, _) = shop();
    let first = store.github_claim_rerun(77, 1).unwrap();
    assert_eq!(first, ployz_store::GithubRerun { won: true, from: 1 });
    assert_eq!(
        store.github_claim_rerun(77, 1).unwrap(),
        ployz_store::GithubRerun {
            won: false,
            from: 1
        }
    );
    assert_eq!(
        store.github_claim_rerun(77, 2).unwrap(),
        ployz_store::GithubRerun {
            won: false,
            from: 1
        },
        "the rerun's own attempt ending is not run again"
    );
}

#[test]
fn a_run_that_checks_in_late_with_no_build_is_told_none_is_coming() {
    let (store, who) = shop();
    publish(&store, &who);
    approve_rule(&store, &who, 1).unwrap();
    let refused = store
        .github_close_cohort(&push_claims(78), H1, true)
        .expect_err("no build follows run 78");
    assert_eq!(refused.code, ployz_core::RpcErrorCode::NotFound);
    assert_eq!(
        refused.details.get("reason"),
        Some(&serde_json::json!("no_build"))
    );

    let pushed = system(&store, &push(None, Some(H1), None)).admitted[0]
        .deployment
        .id
        .clone();
    store.github_begin(&pushed, ATTEMPT).unwrap();
    let late = store
        .github_close_cohort(&push_claims(78), H1, true)
        .expect_err("its builds were still starting");
    assert_eq!(late.code, RpcErrorCode::Unavailable);
    assert_eq!(late.details.get("reason"), Some(&json!("starting")));
}

#[test]
fn a_build_that_follows_a_run_after_its_check_in_is_skipped_to_deploy_again() {
    let (store, who) = shop();
    publish(&store, &who);
    approve_rule(&store, &who, 1).unwrap();
    let pushed = system(&store, &push(None, Some(H1), None)).admitted[0]
        .deployment
        .id
        .clone();
    let (api, web) = (build_id(&pushed, "api"), build_id(&pushed, "web"));
    store.github_begin(&pushed, ATTEMPT).unwrap();
    let run = push_run(77);
    store.github_dispatched(&web, &run).unwrap();
    assert_eq!(
        store
            .github_close_cohort(&push_claims(77), H1, true)
            .unwrap(),
        GithubCohort::Closed {
            builds: vec![web],
            timed_out: true,
        }
    );
    assert_eq!(
        store.github_dispatched(&api, &run).unwrap(),
        ployz_store::GithubRecorded::Refused
    );
    let ployz_store::View::BuildLog(log) = store
        .read(
            &who,
            &ployz_store::Query::BuildLog(ployz_store::BuildLogQuery {
                deployment: pushed,
                service: ServiceName::parse("api").unwrap(),
            }),
        )
        .unwrap()
    else {
        panic!("a build log")
    };
    assert_eq!(log.build.status, ployz_store::BuildStatus::Pending);
    assert_eq!(
        log.build.message.as_deref(),
        Some(ployz_store::COHORT_CLOSED)
    );
}

fn plan_pick(store: &ConfigStore, who: &Actor, commit: &str) -> ployz_store::Pick {
    let web = ServiceName::parse("web").unwrap();
    let plan: ployz_store::PlanView = store
        .read_trusted(
            who,
            &ployz_store::PlanQuery {
                reapply: Vec::new(),
                services: vec![web.clone()],
                target: true,
                at: [(web, ployz_store::CommitSha::parse(commit).unwrap())].into(),
                ..ployz_store::PlanQuery::default()
            },
            &permitted(),
        )
        .unwrap();
    let [pick] = plan.picks.as_slice() else {
        panic!("one pick: {plan:?}");
    };
    pick.clone()
}

fn picked(
    store: &ConfigStore,
    who: &Actor,
    commit: &str,
) -> ployz_core::authority::Signed<ployz_core::authority::SelectedCommit> {
    use ployz_core::authority::{
        CommitSha, RuleBodyDigest, SelectedCommit, Signed, Signer, SignerKey, Timestamp,
    };
    let view: ployz_store::RuleView = store
        .read(
            who,
            &ployz_store::RuleQuery {
                environment: EnvironmentRef::default(),
                staged: false,
            },
        )
        .unwrap();
    let kept = view
        .rules
        .into_iter()
        .find(|rule| rule.open().is_ok_and(|rule| !rule.ended))
        .unwrap();
    let rule = kept.open().unwrap();
    let signer = Signer::from_seed(&[7; 32]);
    let web = ServiceName::parse("web").unwrap();
    let selected = SelectedCommit {
        cluster: rule.cluster,
        namespace: rule.namespace.clone(),
        rule: rule.rule,
        generation: rule.generation,
        rule_body_sha256: RuleBodyDigest::of(&kept),
        repository_id: 11,
        commit: CommitSha::parse(commit).unwrap(),
        builder_service: web.clone(),
        run_services: vec![web],
        issued_at: Timestamp::from_millis(1_800_000_000_000).unwrap(),
        signer: SignerKey::Device(ployz_core::DeviceKey::from_bytes(
            *signer.public().as_bytes(),
        )),
        proposal: None,
    };
    Signed::sign(&selected, &signer).unwrap()
}

fn deploy_pick(
    store: &ConfigStore,
    commit: &str,
    n: u8,
    selected: Vec<ployz_core::authority::Signed<ployz_core::authority::SelectedCommit>>,
) -> Result<ployz_store::DeploymentSummary, ployz_core::RpcError> {
    let web = ServiceName::parse("web").unwrap();
    store.write_trusted(
        &person(),
        &ployz_store::Admit::Deploy(ployz_store::Deploy {
            id: ployz_store::DeploymentId::parse(format!(
                "00000000-0000-4000-8000-0000000007{n:02}"
            ))
            .unwrap(),
            environment: EnvironmentRef::default(),
            services: vec![web.clone()],
            version: None,
            upload: None,
            accept_volume_loss: Vec::new(),
            message: None,
            prune: false,
            no_prune: false,
            versions: Vec::new(),
            copies: Vec::new(),
            recreate: Vec::new(),
            rule: None,
            at: [(web, ployz_store::CommitSha::parse(commit).unwrap())].into(),
            selected,
        }),
        &permitted(),
    )
}

#[test]
fn a_picked_commit_builds_under_its_signed_pick_on_the_rules_branch_and_leaves_auto_deploy_on() {
    use ployz_core::authority::CommitAuthority;
    let (store, who) = shop();
    publish(&store, &who);
    approve_rule(&store, &who, 1).unwrap();

    let pick = plan_pick(&store, &who, H2);
    assert!(pick.signs && !pick.refresh && pick.auto_deploy, "{pick:?}");
    assert_eq!(pick.run_services, [ServiceName::parse("web").unwrap()]);

    let statement = picked(&store, &who, H2);
    let deployed = deploy_pick(&store, H2, 1, vec![statement.clone()]).unwrap();
    let web = build_id(&deployed.id, "web");

    let built = store.github_input(&web).unwrap();
    assert_eq!(built.commit.as_str(), H2, "the Deployment froze the pick");
    assert_eq!(built.selected, Some(statement.clone()));
    assert!(matches!(
        store.github_rule(&web).unwrap(),
        Some(ployz_store::GithubRule::Dispatch(_))
    ));
    built_on_github(
        &store,
        &web,
        41,
        "token-1",
        &format!("ployz-build/web@sha256:{}", "e".repeat(64)),
    );
    let token = store.github_input(&web).unwrap().image_token.unwrap();
    assert_eq!(token.authority, CommitAuthority::Selected(statement));
    let pushed = system(&store, &push(None, Some(H3), None));
    assert_eq!(pushed.admitted.len(), 1, "{pushed:?}");
}

#[test]
fn a_picked_commit_runs_the_services_running_its_image_with_it() {
    let (store, who) = shop();
    store
        .write(
            &who,
            &ployz_store::CreateService {
                id: ployz_store::ServiceLineageId::parse("00000000-0000-4000-8000-000000000007")
                    .unwrap(),
                environment: EnvironmentRef::default(),
                name: ServiceName::parse("worker").unwrap(),
                image: None,
                template: None,
            },
        )
        .unwrap();
    set(&store, &who, "worker.imageFrom", json!("web"));
    publish(&store, &who);

    let pick = plan_pick(&store, &who, H2);
    assert_eq!(
        pick.run_services,
        [
            ServiceName::parse("web").unwrap(),
            ServiceName::parse("worker").unwrap()
        ]
    );
}

#[test]
fn a_pick_that_signs_is_refused_without_its_statement_or_with_one_under_another_generation() {
    let (store, who) = shop();
    publish(&store, &who);
    approve_rule(&store, &who, 1).unwrap();
    let stale = picked(&store, &who, H2);
    approve_rule(&store, &who, 2).unwrap();

    for selected in [Vec::new(), vec![stale], vec![picked(&store, &who, H3)]] {
        let refused = deploy_pick(&store, H2, 1, selected).unwrap_err();
        assert_eq!(refused.code, RpcErrorCode::InvalidArgument, "{refused:?}");
    }
}

#[test]
fn a_staged_commit_update_is_the_pick_a_deploy_signs_and_builds() {
    let (store, who) = shop();
    publish(&store, &who);
    approve_rule(&store, &who, 1).unwrap();
    set(&store, &who, "web.autoDeploy", json!(false));
    set(&store, &who, "web.update", json!(H2));
    let plan: ployz_store::PlanView = store
        .read_trusted(
            &who,
            &ployz_store::PlanQuery {
                target: true,
                ..ployz_store::PlanQuery::default()
            },
            &permitted(),
        )
        .unwrap();
    let [pick] = plan.picks.as_slice() else {
        panic!("one pick: {plan:?}");
    };
    assert_eq!(pick.commit.as_str(), H2);
    assert!(pick.signs);

    let deploy = |n: u8, selected| {
        store.write_trusted(
            &person(),
            &ployz_store::Admit::Deploy(ployz_store::Deploy {
                id: ployz_store::DeploymentId::parse(format!(
                    "00000000-0000-4000-8000-0000000007{n:02}"
                ))
                .unwrap(),
                environment: EnvironmentRef::default(),
                services: Vec::new(),
                version: None,
                upload: None,
                accept_volume_loss: Vec::new(),
                message: None,
                prune: false,
                no_prune: false,
                versions: Vec::new(),
                copies: Vec::new(),
                recreate: Vec::new(),
                rule: None,
                at: Default::default(),
                selected,
            }),
            &permitted(),
        )
    };
    let refused = deploy(1, Vec::new()).unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::InvalidArgument, "{refused:?}");
    let deployed = deploy(2, vec![picked(&store, &who, H2)]).unwrap();
    let built = store.github_input(&build_id(&deployed.id, "web")).unwrap();
    assert_eq!(built.commit.as_str(), H2);
}

#[test]
fn a_pick_a_verified_head_build_covers_asks_nothing_and_never_builds_again() {
    let (store, who) = shop();
    publish(&store, &who);
    approve_rule(&store, &who, 1).unwrap();
    let image = format!("ployz-build/web@sha256:{}", "d".repeat(64));
    let pushed = system(&store, &push(None, Some(H1), None)).admitted[0]
        .deployment
        .id
        .clone();
    built_on_github(&store, &build_id(&pushed, "web"), 41, "token-1", &image);
    let runner = ployz_store::RunnerId::parse("runner").unwrap();
    let claimed = store.claim(&pushed, &runner).unwrap();
    let web = ServiceName::parse("web").unwrap();
    store
        .keep_verified(&pushed, &runner, &[(web, verified_web(1))].into())
        .unwrap();
    backend::finish(&store, &pushed, claimed);

    assert!(
        !plan_pick(&store, &who, H1).signs,
        "the verified head build covers web"
    );
    assert!(plan_pick(&store, &who, H2).signs, "nothing verified H2");

    let deployed = deploy_pick(&store, H1, 1, Vec::new()).unwrap();
    let id = build_id(&deployed.id, "web");
    let built = store.github_input(&id).unwrap();
    assert_eq!(built.commit.as_str(), H1);
    assert!(
        built.reuses_only,
        "with its image gone it fails, never rebuilds"
    );
    assert_eq!(built.selected, None);

    store.github_begin(&id.deployment, ATTEMPT).unwrap();
    store
        .github_pass_on(
            &id,
            &ployz_store::GithubEnd::Failed {
                message: ployz_store::IMAGE_GONE.to_owned(),
            },
            None,
            ATTEMPT,
        )
        .unwrap();
    assert!(plan_pick(&store, &who, H1).signs);

    let (store, who) = (store, who);
    approve_rule(&store, &who, 2).unwrap();
    assert!(plan_pick(&store, &who, H1).signs);
}

#[test]
fn a_pick_whose_reused_image_a_server_refused_asks_again() {
    let (store, who) = shop();
    publish(&store, &who);
    approve_rule(&store, &who, 1).unwrap();
    let image = format!("ployz-build/web@sha256:{}", "d".repeat(64));
    let pushed = system(&store, &push(None, Some(H1), None)).admitted[0]
        .deployment
        .id
        .clone();
    built_on_github(&store, &build_id(&pushed, "web"), 41, "token-1", &image);
    let runner = ployz_store::RunnerId::parse("runner").unwrap();
    let claimed = store.claim(&pushed, &runner).unwrap();
    let web = ServiceName::parse("web").unwrap();
    store
        .keep_verified(&pushed, &runner, &[(web, verified_web(1))].into())
        .unwrap();
    backend::finish(&store, &pushed, claimed);
    assert!(!plan_pick(&store, &who, H1).signs);

    let reused = deploy_pick(&store, H1, 1, Vec::new()).unwrap();
    let claimed = store.claim(&reused.id, &runner).unwrap();
    backend::confirm(&store, &reused.id, &claimed, &[], 0);
    let op = serde_json::json!({"type": "remove_container", "machine_id": "a".repeat(32),
                                "container_id": format!("{:064x}", 0)});
    let outcome = serde_json::json!({
        "type": "failed", "completed": [],
        "failed": {"type": "operation", "operation": op, "error": {"type": "cancelled"}},
        "unexecuted": []
    });
    store
        .record(
            &reused.id,
            &runner,
            ployz_store::RunEvidence::Executed {
                progress: Vec::new(),
                outcome: Box::new(serde_json::from_value(outcome).unwrap()),
                removed: Vec::new(),
            },
        )
        .unwrap();
    assert!(
        plan_pick(&store, &who, H1).signs,
        "a refused reuse asks for a fresh pick"
    );
}

#[test]
fn an_ended_rule_takes_a_pick_only_with_a_new_generation() {
    let (store, who) = shop();
    publish(&store, &who);
    approve_rule(&store, &who, 1).unwrap();
    end_rule(&store, &who, 2);

    let pick = plan_pick(&store, &who, H2);
    assert!(pick.signs && pick.refresh, "{pick:?}");
}
