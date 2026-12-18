//! Tests for the Machine RPC boundary.

use super::{MachineService, local_failure, store_error, withhold_opened};
use ployz_core::labels::CREATION_KEY;
use ployz_core::{
    ContainerId, ContainerKind, ContainerObservation, ContainerRuntimeObservation, ForgetRequest,
    MachineId, MachineRelease, MachineRpc, MachineUpgradeAttemptId, MachineVersion, Namespace,
    RequestMachineUpgradeRequest, ResolvedServiceSpec, RpcErrorCode, RpcResponseBody,
    RuntimeChangesRequest, ServiceId, op,
};
use ployzd_core::machine::local_machine::names_content;
use ployzd_core::machine::{LocalMachineStore, RecordOwner, StoreError};
use ployzd_core::progress::Answered as _;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
};
use tonic::{Code, Request};

/// An Operator's peer copy may write only the retention name its own content certifies: a
/// drain's user tag, a tag reference, or a retention name of other content would leave a
/// name a Full creation runs.
#[test]
fn an_operator_copies_only_under_the_retention_name_of_its_content() {
    use ployz_core::{ImageDigestReference, PeerImagePull};
    let hex = "a".repeat(64);
    let pinned = ImageDigestReference::parse(format!("app@sha256:{hex}")).unwrap();
    let publish = |tag: String| PeerImagePull::Publish {
        image: pinned.clone(),
        tag,
    };
    let reference = |image: String| PeerImagePull::Reference { image };
    for allowed in [
        reference(format!("app@sha256:{hex}")),
        reference(format!("app:v1@sha256:{hex}")),
        publish(format!("app:ployz-sha256-{hex}")),
    ] {
        assert!(names_content(&allowed), "{allowed:?}");
    }
    for refused in [
        reference("app:v1".into()),
        reference("app".into()),
        publish("app:v1".into()),
        publish(format!("app:ployz-sha256-{}", "b".repeat(64))),
        publish("app:ployz-sha256-staging".into()),
    ] {
        assert!(!names_content(&refused), "{refused:?}");
    }
}

#[test]
fn an_operator_reads_every_env_key_but_the_opened_ones() {
    let opened = BTreeSet::from(["DATABASE_URL".to_owned()]);
    let mut environment = Some(BTreeMap::from([
        ("DATABASE_URL".to_owned(), "postgres://secret".to_owned()),
        ("PORT".to_owned(), "8080".to_owned()),
    ]));
    withhold_opened(&mut environment, &opened);
    assert_eq!(
        environment,
        Some(BTreeMap::from([("PORT".to_owned(), "8080".to_owned())]))
    );

    let mut unknown = None;
    withhold_opened(&mut unknown, &opened);
    assert_eq!(unknown, None);
}

#[test]
fn out_of_order_machine_transitions_are_conflicts() {
    for error in [
        StoreError::NotParticipating,
        StoreError::NotResetting,
        StoreError::NotJoining,
        StoreError::AlreadyRunning("/var/lib/ployz".into()),
    ] {
        assert_eq!(store_error(error).code, RpcErrorCode::Conflict);
    }
}

#[tokio::test]
async fn image_ingest_answers_while_admitted_work_runs() {
    let data_dir =
        std::env::temp_dir().join(format!("ployzd-ingest-admission-{}", MachineId::random()));
    let store = RecordOwner::spawn(LocalMachineStore::open(&data_dir).unwrap()).unwrap();
    let local = MachineService::new(store).local();
    let lock = local.owner().admission_lock();
    // A running image transfer, and exclusive work queued behind it (a Deploy's
    // container change) that would hold back any new admission.
    let _transfer = Arc::clone(&lock).read_owned().await;
    let queued = Arc::clone(&lock).write_owned();
    tokio::pin!(queued);
    assert!(futures_util::poll!(&mut queued).is_pending());

    // Ingest still answers (this Machine is not participating, so it refuses).
    let opened = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        local.ensure_image_ingest(ployzd_core::docker::ImageIngest::new(None, None)),
    )
    .await
    .expect("image ingest waited for its turn in Machine admission");
    assert!(opened.is_err());
    std::fs::remove_dir_all(data_dir).ok();
}

#[tokio::test]
async fn upgrade_and_machine_mutations_refuse_each_other_at_the_rpc_boundary() {
    let data_dir = std::env::temp_dir().join(format!(
        "ployzd-upgrade-rpc-admission-{}",
        MachineId::random()
    ));
    let store = RecordOwner::spawn(LocalMachineStore::open(&data_dir).unwrap()).unwrap();
    let service = MachineService::new(store);
    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let mutation = tokio::spawn({
        let local = service.local();
        let started = Arc::clone(&started);
        let release = Arc::clone(&release);
        async move { local.hold_mutation_for_test(started, release).await }
    });
    started.notified().await;

    let response = service
        .request_machine_upgrade(Request::new(
            op::RequestMachineUpgrade::into_request(RequestMachineUpgradeRequest {
                attempt_id: MachineUpgradeAttemptId::parse("a".repeat(32)).unwrap(),
                release: MachineRelease::parse(env!("CARGO_PKG_VERSION")).unwrap(),
            })
            .encode()
            .unwrap(),
        ))
        .await
        .unwrap()
        .into_inner()
        .decode_response()
        .unwrap();
    assert!(matches!(
        response.body,
        RpcResponseBody::Error(error) if error.code == RpcErrorCode::Conflict
    ));
    release.notify_one();
    mutation.await.unwrap().unwrap();

    std::fs::write(data_dir.join(".upgrade-active"), "attempt").unwrap();
    let response = service
        .forget(Request::new(
            op::Forget::into_request(ForgetRequest {
                machine_id: MachineId::random(),
                approval: None,
            })
            .encode()
            .unwrap(),
        ))
        .await
        .unwrap()
        .into_inner()
        .decode_response()
        .unwrap();
    assert!(matches!(
        response.body,
        RpcResponseBody::Error(error) if error.code == RpcErrorCode::Conflict
    ));

    drop(service);
    std::fs::remove_dir_all(data_dir).unwrap();
}

#[tokio::test]
async fn upgrade_rpc_rejects_nonstandard_machine_paths_before_acceptance() {
    let data_dir =
        std::env::temp_dir().join(format!("ployzd-upgrade-rpc-paths-{}", MachineId::random()));
    let store = RecordOwner::spawn(LocalMachineStore::open(&data_dir).unwrap()).unwrap();
    let service = MachineService::new(store);

    let response = service
        .request_machine_upgrade(Request::new(
            op::RequestMachineUpgrade::into_request(RequestMachineUpgradeRequest {
                attempt_id: MachineUpgradeAttemptId::parse("b".repeat(32)).unwrap(),
                release: MachineRelease::parse(env!("CARGO_PKG_VERSION")).unwrap(),
            })
            .encode()
            .unwrap(),
        ))
        .await
        .unwrap()
        .into_inner()
        .decode_response()
        .unwrap();

    assert!(matches!(
        response.body,
        RpcResponseBody::Error(error)
            if error.code == RpcErrorCode::InvalidArgument
                && error.message.contains("system installation requires --data-dir")
    ));
    assert!(!data_dir.join("upgrade-attempt.json").exists());
    assert!(!data_dir.join(".upgrade-active").exists());

    drop(service);
    std::fs::remove_dir_all(data_dir).unwrap();
}

#[test]
fn an_off_channel_upgrade_refusal_names_its_capability() {
    let status = super::upgrade_error(ployzd_core::installer::upgrade::Error::OffChannel {
        target: MachineVersion::parse("0.3.17-beta.1").unwrap(),
    })
    .unwrap_err();

    assert_eq!(status.code(), Code::PermissionDenied);
    assert!(
        status.message().contains("needs Full access"),
        "{}",
        status.message()
    );
    let details = ployz_core::status_details(status.details()).unwrap();
    assert_eq!(
        details
            .get("capability")
            .and_then(serde_json::Value::as_str),
        Some(ployz_core::UPGRADE_EXACT_CAPABILITY),
        "{details}"
    );
}

async fn create_service_container(
    service: &MachineService,
    spec: ResolvedServiceSpec,
) -> ployzd_core::docker::ContainerCreated {
    service
        .local
        .create_container(
            ContainerKind::ServiceContainer,
            &Namespace::parse("app").unwrap(),
            &spec,
            None,
            None,
            None,
        )
        .await
        .unwrap()
}

#[tokio::test]
async fn runtime_changes_outside_a_cluster_is_unavailable() {
    let data_dir = std::env::temp_dir().join(format!(
        "ployzd-runtime-changes-{}",
        ployz_core::MachineId::random()
    ));
    let store = RecordOwner::spawn(LocalMachineStore::open(&data_dir).unwrap()).unwrap();
    let service = MachineService::new(store);
    let error = service
        .runtime_changes(Request::new(
            op::RuntimeChanges::into_request(RuntimeChangesRequest::default())
                .encode()
                .unwrap(),
        ))
        .await
        .err()
        .expect("runtime changes outside a Cluster must fail");
    assert_eq!(error.code(), Code::Unavailable);
    let _ = std::fs::remove_dir_all(data_dir);
}

#[tokio::test]
async fn tail_logs_reads_each_target_from_its_live_source_without_the_observer() {
    use ployz_core::{LiveLogTarget, LogsOptions, MachineLogService, TailLogsRequest};
    let tail = |target| {
        Request::new(
            op::TailLogs::into_request(TailLogsRequest {
                target,
                options: LogsOptions {
                    follow: false,
                    tail: 10,
                    since_nanos: None,
                    until_unix_seconds: None,
                },
            })
            .encode()
            .unwrap(),
        )
    };
    let missing = ContainerId::parse("d".repeat(64)).unwrap();

    let outside_dir =
        std::env::temp_dir().join(format!("ployzd-tail-outside-{}", MachineId::random()));
    let outside = MachineService::new(
        RecordOwner::spawn(LocalMachineStore::open(&outside_dir).unwrap()).unwrap(),
    );
    for target in [
        LiveLogTarget::Container(missing),
        LiveLogTarget::Machine(MachineLogService::Ployz),
    ] {
        let error = outside
            .tail_logs(tail(target))
            .await
            .expect_err("a Machine outside the cluster has no live logs");
        assert_eq!(error.code(), Code::Unavailable);
        assert_eq!(error.message(), "Machine is not participating");
    }

    let (data_dir, _store, service, fake) = fake_docker_service("ployzd-tail-logs").await;
    let error = service
        .tail_logs(tail(LiveLogTarget::Container(missing)))
        .await
        .expect_err("an unknown Container has no live logs");
    assert_eq!(error.code(), Code::NotFound);
    let paths: Vec<String> = fake
        .requests
        .lock()
        .unwrap()
        .iter()
        .map(|(_, path)| path.clone())
        .collect();
    assert!(
        paths
            .iter()
            .any(|path| path.ends_with(&format!("/containers/{missing}/json"))),
        "{paths:?}"
    );
    assert!(
        !paths
            .iter()
            .any(|path| path.ends_with(&format!("/containers/{missing}/logs"))),
        "{paths:?}"
    );
    let _ = std::fs::remove_dir_all(outside_dir);
    let _ = std::fs::remove_dir_all(data_dir);
}

#[tokio::test]
async fn keyed_creation_replays_conflicts_and_obeys_new_work_admission() {
    use serde_json::json;
    #[derive(Clone)]
    struct Creation {
        creation_key: Option<String>,
        kind: ContainerKind,
        namespace: Namespace,
        resolved_spec: ployz_core::ResolvedServiceSpec,
    }
    let (data_dir, store, service, fake) = fake_docker_service("ployzd-keyed").await;
    let containers = fake.named_containers.clone().unwrap();
    let request = Creation {
        creation_key: Some("retry/1".into()),
        kind: ContainerKind::ServiceContainer,
        namespace: Namespace::parse("app").unwrap(),
        resolved_spec: serde_json::from_value(json!({
            "service_id": ServiceId::parse("a".repeat(32)).unwrap(), "name":"api",
            "mode":{"mode":"replicated", "replicas":1},
            "container":{"image":"example.test/api", "pull_policy":"missing"},
            "pre_deploy":{"command":["true"]}
        }))
        .unwrap(),
    };
    async fn create(
        service: &MachineService,
        request: Creation,
    ) -> Result<ployzd_core::docker::ContainerCreated, ployz_core::RpcError> {
        let created = service
            .local
            .create_container(
                request.kind,
                &request.namespace,
                &request.resolved_spec,
                request.creation_key,
                None,
                None,
            )
            .await;
        created.map_err(|error| {
            let response = super::local_error(error)
                .unwrap()
                .into_inner()
                .decode_response()
                .unwrap();
            let RpcResponseBody::Error(error) = response.body else {
                panic!("a failed creation must answer an error");
            };
            error
        })
    }
    let (first, simultaneous) = tokio::join!(
        create(&service, request.clone()),
        create(&service, request.clone())
    );
    let first = first.unwrap();
    assert_eq!(first, simultaneous.unwrap());
    assert_eq!(first, create(&service, request.clone()).await.unwrap());
    assert_eq!(containers.lock().unwrap().len(), 1);
    let original = containers.lock().unwrap().clone();
    let mut mismatch = request.clone();
    mismatch.resolved_spec.mode = ployz_core::ServiceMode::Replicated {
        replicas: 2.try_into().unwrap(),
    };
    assert_eq!(
        mismatch.resolved_spec.serving_shape(),
        request.resolved_spec.serving_shape()
    );
    assert_eq!(
        create(&service, mismatch).await.unwrap_err().code,
        RpcErrorCode::Conflict
    );
    let mut mismatch = request.clone();
    mismatch.resolved_spec.service_id =
        ServiceId::parse(format!("{}{}", "a".repeat(8), "b".repeat(24))).unwrap();
    assert_eq!(
        create(&service, mismatch).await.unwrap_err().code,
        RpcErrorCode::Conflict
    );
    assert_eq!(*containers.lock().unwrap(), original);
    let mut other_namespace = request.clone();
    other_namespace.namespace = Namespace::parse("other").unwrap();
    let mut hook = request.clone();
    hook.kind = ContainerKind::PreDeployHook;
    let mut unkeyed = request.clone();
    unkeyed.creation_key = None;
    for independent in [other_namespace, hook, unkeyed.clone(), unkeyed] {
        let count = containers.lock().unwrap().len();
        assert_ne!(
            first.container_id,
            create(&service, independent).await.unwrap().container_id
        );
        assert_eq!(containers.lock().unwrap().len(), count + 1);
    }
    let mut contender = request.clone();
    contender.creation_key = Some("contended".into());
    let mut incompatible = contender.clone();
    incompatible.resolved_spec.container.image = "example.test/other".into();
    let (left, right) = tokio::join!(
        create(&service, contender.clone()),
        create(&service, incompatible.clone())
    );
    let (winner, loser, retry) = match (left, right) {
        (Ok(winner), Err(loser)) => (winner, loser, contender),
        (Err(loser), Ok(winner)) => (winner, loser, incompatible),
        other => panic!("one conflicting creation must win: {other:?}"),
    };
    assert_eq!(loser.code, RpcErrorCode::Conflict);
    assert_eq!(winner, create(&service, retry).await.unwrap());
    store
        .mutate(|store| {
            store.update(
                serde_json::from_value(json!({"accepts_services":false})).unwrap(),
                &[],
            )
        })
        .await
        .unwrap()
        .unwrap();
    assert_eq!(first, create(&service, request.clone()).await.unwrap());
    let mut new_request = request.clone();
    new_request.creation_key = Some("new".into());
    assert_eq!(
        create(&service, new_request).await.unwrap_err().code,
        RpcErrorCode::Conflict
    );
    service
        .local
        .remove_container(
            first.container_id,
            ployzd_core::docker::VolumeDisposal::Keep,
            false,
        )
        .await
        .unwrap();
    assert_eq!(
        create(&service, request.clone()).await.unwrap_err().code,
        RpcErrorCode::Conflict
    );
    store
        .mutate(|store| {
            store.update(
                serde_json::from_value(json!({"accepts_services":true})).unwrap(),
                &[],
            )
        })
        .await
        .unwrap()
        .unwrap();
    assert_ne!(
        first.container_id,
        create(&service, request.clone())
            .await
            .unwrap()
            .container_id
    );
    let mut unsafe_request = request.clone();
    unsafe_request.creation_key = Some("unsafe".into());
    unsafe_request.resolved_spec.placement = ployz_core::Placement {
        constraints: ["node.labels.target==other".parse().unwrap()].into(),
    };
    assert_eq!(
        create(&service, unsafe_request).await.unwrap_err().code,
        RpcErrorCode::Conflict
    );
    for source in [
        ployzd_core::docker::test_support::ordinary_source("unsafe"),
        ployzd_core::docker::test_support::provisioned_source("bounded", 1_073_741_824),
    ] {
        let mut unsafe_request = request.clone();
        unsafe_request.creation_key = Some("unsafe-storage".into());
        unsafe_request.resolved_spec =
            ployzd_core::docker::test_support::spec_with_sources(vec![source]);
        fake.volumes.lock().unwrap().insert(
            "app_unsafe".into(),
            json!({"Name":"app_unsafe", "Driver":"local", "Mountpoint":"/volumes/app_unsafe"}),
        );
        fake.volumes.lock().unwrap().insert(
            "app_bounded".into(),
            json!({"Name":"app_bounded", "Driver":"local", "Mountpoint":"/volumes/app_bounded"}),
        );
        let error = create(&service, unsafe_request).await.unwrap_err();
        assert!(
            matches!(
                error.code,
                RpcErrorCode::Conflict | RpcErrorCode::Unavailable | RpcErrorCode::Unsupported
            ),
            "{error}"
        );
    }
    assert!(
        fake.requests
            .lock()
            .unwrap()
            .iter()
            .all(|(_, path)| !path.ends_with("/start") && !path.ends_with("/stop"))
    );
    std::fs::remove_dir_all(data_dir).unwrap();
}

#[tokio::test]
async fn volume_copy_inspect_refuses_a_machine_outside_the_cluster() {
    let data_dir = std::env::temp_dir().join(format!(
        "ployzd-switch-gate-{}",
        ployz_core::MachineId::random()
    ));
    let store = RecordOwner::spawn(LocalMachineStore::open(&data_dir).unwrap()).unwrap();
    let service = MachineService::new(store);
    let name: ployz_core::DockerVolumeName = "data".parse().unwrap();
    let inspect = op::InspectVolumeCopy::into_request(ployz_core::InspectVolumeCopyRequest {
        name,
        prove: false,
    });
    let response = service
        .inspect_volume_copy(Request::new(inspect.encode().unwrap()))
        .await
        .unwrap()
        .into_inner()
        .decode_response()
        .unwrap();
    let ployz_core::RpcResponseBody::Error(error) = response.body else {
        panic!("InspectVolumeCopy on an uninitialized Machine must refuse: {response:?}");
    };
    assert_eq!(error.code, ployz_core::RpcErrorCode::Unavailable);
    assert_eq!(error.message, "Machine is not participating");
    let _ = std::fs::remove_dir_all(data_dir);
}

#[tokio::test]
async fn image_pruning_without_docker_reports_an_error() {
    let data_dir = std::env::temp_dir().join(format!(
        "ployzd-prune-images-{}",
        ployz_core::MachineId::random()
    ));
    let store = RecordOwner::spawn(LocalMachineStore::open(&data_dir).unwrap()).unwrap();
    let service = MachineService::new(store);
    let response = service
        .prune_images(Request::new(
            op::PruneImages::into_request(ployz_core::PruneImagesRequest {
                repositories: vec!["ployz-build/web".into()],
            })
            .encode()
            .unwrap(),
        ))
        .await
        .unwrap()
        .into_inner()
        .decode_response()
        .unwrap();
    let ployz_core::RpcResponseBody::Error(error) = response.body else {
        panic!("pruning without Docker must fail: {response:?}");
    };
    assert_eq!(error.code, ployz_core::RpcErrorCode::Unavailable);
    let _ = std::fs::remove_dir_all(data_dir);
}

#[tokio::test]
async fn inspecting_an_unknown_build_grant_is_not_found() {
    let data_dir = std::env::temp_dir().join(format!(
        "ployzd-build-grant-{}",
        ployz_core::MachineId::random()
    ));
    let store = RecordOwner::spawn(LocalMachineStore::open(&data_dir).unwrap()).unwrap();
    let service = MachineService::new(store);
    let code = |body: RpcResponseBody| {
        let RpcResponseBody::Error(error) = body else {
            panic!("expected a refusal: {body:?}");
        };
        error.code
    };
    let response = service
        .inspect_build_grant(Request::new(
            op::InspectBuildGrant::into_request(ployz_core::InspectBuildGrantRequest {
                id: ployz_core::BuildGrantId::parse("a".repeat(64)).unwrap(),
            })
            .encode()
            .unwrap(),
        ))
        .await
        .unwrap()
        .into_inner()
        .decode_response()
        .unwrap();
    assert_eq!(code(response.body), RpcErrorCode::NotFound);
    let _ = std::fs::remove_dir_all(data_dir);
}

#[tokio::test]
async fn listed_containers_redact_values_unless_requested() {
    use ployz_core::{ConfigSpec, EnvironmentValues, ListContainersRequest};
    use serde_json::json;
    use std::os::unix::fs::MetadataExt;
    let (data_dir, _store, service, fake) = fake_docker_service("ployzd-list-env").await;
    let owner = std::fs::metadata(&data_dir).unwrap();
    let created = create_service_container(&service, serde_json::from_value(json!({
                    "service_id": ServiceId::parse("a".repeat(32)).unwrap(), "name":"api",
                    "mode":{"mode":"replicated", "replicas":1},
                    "container":{
                        "image":"example.test/api", "pull_policy":"missing",
                        "environment":{"CADDY_ADMIN":"localhost:2019", "TOKEN":"secret"},
                        "config_mounts":[{
                            "config_name":"settings", "target":"/etc/api/settings",
                            "uid":owner.uid(), "gid":owner.gid()
                        }]
                    },
                    "pre_deploy":{"command":["migrate"], "environment":{"DATABASE_URL":"postgres://secret"}},
                    "configs":[{"name":"settings", "content":b"token=config-secret".to_vec()}]
                }))
                .unwrap()).await;
    *fake.existing_container.lock().unwrap() = Some(json!({"Id": created.container_id}));
    let list = |request: ListContainersRequest| {
        let service = &service;
        async move {
            let listed = service
                .list_containers(Request::new(
                    op::ListContainers::into_request(request).encode().unwrap(),
                ))
                .await
                .unwrap()
                .into_inner()
                .decode_response()
                .unwrap()
                .decode::<op::ListContainers>()
                .unwrap();
            let [observed] = listed.containers.try_into().unwrap();
            let spec = observed.resolved_spec.clone();
            let configs = spec.mount_graph.config_graph();
            let mounted = configs
                .mounts()
                .iter()
                .map(|mount| {
                    (
                        mount.config_name.clone(),
                        mount.target.clone().unwrap().to_string(),
                    )
                })
                .collect::<Vec<_>>();
            assert_eq!(
                mounted,
                [("settings".to_owned(), "/etc/api/settings".to_owned())]
            );
            (
                spec.container.environment.clone(),
                spec.pre_deploy.clone().unwrap().environment,
                configs.configs().to_vec(),
            )
        }
    };

    assert_eq!(
        list(ListContainersRequest::default()).await,
        (
            BTreeMap::from([
                ("CADDY_ADMIN".into(), "<redacted>".into()),
                ("TOKEN".into(), "<redacted>".into()),
            ]),
            BTreeMap::from([("DATABASE_URL".into(), "<redacted>".into())]),
            vec![ConfigSpec {
                name: "settings".into(),
                content: Vec::new(),
            }],
        )
    );
    assert_eq!(
        list(ListContainersRequest {
            observed: None,
            environment: EnvironmentValues::Included,
            namespace: None,
        })
        .await,
        (
            BTreeMap::from([
                ("CADDY_ADMIN".into(), "localhost:2019".into()),
                ("TOKEN".into(), "secret".into()),
            ]),
            BTreeMap::from([("DATABASE_URL".into(), "postgres://secret".into())]),
            vec![ConfigSpec {
                name: "settings".into(),
                content: b"token=config-secret".to_vec(),
            }],
        )
    );
    let _ = std::fs::remove_dir_all(data_dir);
}

#[tokio::test]
async fn listed_containers_keep_only_the_asked_namespace() {
    use ployz_core::ListContainersRequest;
    use serde_json::json;
    let (data_dir, _store, service, fake) = fake_docker_service("ployzd-list-namespace").await;
    let created = create_service_container(
        &service,
        serde_json::from_value(json!({
            "service_id": ServiceId::parse("a".repeat(32)).unwrap(), "name":"api",
            "mode":{"mode":"replicated", "replicas":1},
            "container":{"image":"example.test/api", "pull_policy":"missing"}
        }))
        .unwrap(),
    )
    .await;
    *fake.existing_container.lock().unwrap() = Some(json!({"Id": created.container_id}));
    let listed = |namespace: &str| {
        let service = &service;
        let request = ListContainersRequest {
            namespace: Some(Namespace::parse(namespace).unwrap()),
            ..ListContainersRequest::default()
        };
        async move {
            service
                .list_containers(Request::new(
                    op::ListContainers::into_request(request).encode().unwrap(),
                ))
                .await
                .unwrap()
                .into_inner()
                .decode_response()
                .unwrap()
                .decode::<op::ListContainers>()
                .unwrap()
                .containers
                .into_iter()
                .map(|observed| observed.container_id)
                .collect::<Vec<_>>()
        }
    };
    assert_eq!(listed("app").await, [created.container_id]);
    assert_eq!(listed("shop").await, []);
    let _ = std::fs::remove_dir_all(data_dir);
}

/// A Machine service on an initialized store, backed by a fake Docker that keeps named Containers.
async fn fake_docker_service(
    prefix: &str,
) -> (
    std::path::PathBuf,
    RecordOwner,
    MachineService,
    ployzd_core::docker::test_support::FakeDocker,
) {
    let (data_dir, store, service, fake, _) = fake_docker_service_keeping_runtime(prefix).await;
    (data_dir, store, service, fake)
}

/// The same, with the runtime whose spec store the service reads, so a service built again
/// over it finds the same specs.
async fn fake_docker_service_keeping_runtime(
    prefix: &str,
) -> (
    std::path::PathBuf,
    RecordOwner,
    MachineService,
    ployzd_core::docker::test_support::FakeDocker,
    ployzd_core::docker::ContainerRuntime,
) {
    let (data_dir, store, service, fake, runtime) =
        fake_docker_service_built(prefix, None, None).await;
    (data_dir, store, service, fake, runtime)
}

/// [`fake_docker_service_keeping_runtime`] on a Machine that holds a Cluster's Sealing
/// Key and resolves Machine paths under `<data_dir>/root`.
async fn fake_docker_service_sealing(
    prefix: &str,
) -> (
    std::path::PathBuf,
    RecordOwner,
    MachineService,
    ployzd_core::docker::test_support::FakeDocker,
    ployzd_core::docker::ContainerRuntime,
    ployzd_core::sealed_env::test_support::Cluster,
) {
    let cluster = ployzd_core::sealed_env::test_support::Cluster::new();
    let (data_dir, store, service, fake, runtime) =
        fake_docker_service_built(prefix, Some(cluster.dir.0.clone()), None).await;
    (data_dir, store, service, fake, runtime, cluster)
}

/// With `start_barrier`, every start waits there twice: once to announce it began, once
/// to be released.
async fn fake_docker_service_built(
    prefix: &str,
    sealing_key_dir: Option<std::path::PathBuf>,
    start_barrier: Option<Arc<tokio::sync::Barrier>>,
) -> (
    std::path::PathBuf,
    RecordOwner,
    MachineService,
    ployzd_core::docker::test_support::FakeDocker,
    ployzd_core::docker::ContainerRuntime,
) {
    use ployz_core::MachineName;
    use ployzd_core::docker::test_support::{FakeDocker, fake_runtime_with};
    let data_dir = std::env::temp_dir().join(format!("{prefix}-{}", MachineId::random()));
    let mut store = LocalMachineStore::open(&data_dir).unwrap();
    store
        .enroll(ployz_core::EnrollRequest {
            role: ployz_core::EnrollAs::Founder {
                initial_policy: Default::default(),
                name: MachineName::parse("local").unwrap(),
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
    let store = RecordOwner::spawn(store).unwrap();
    let (runtime, fake) = fake_runtime_with(FakeDocker {
        named_containers: Some(Arc::new(Mutex::new(BTreeMap::new()))),
        list_named: true,
        start_barrier,
        ..Default::default()
    })
    .await;
    let runtime = match sealing_key_dir {
        Some(dir) => runtime
            .with_sealing_key(dir)
            .with_machine_root(data_dir.join("root")),
        None => runtime,
    };
    // A Legacy root under every name, so a create reads the origin its spec expects.
    let plugin = ployzd_core::storage::test_support::FakePlugin::default();
    let copy = serde_json::json!({"kind":"root", "readonly":false, "newest":null, "epoch":1,
        "seed":false});
    plugin.reply(
        ployzd_core::volume_copy::VOLUME_INSPECT_ROUTE,
        serde_json::json!({"Ok": {"copy": copy}}),
    );
    let default_plugin = data_dir.join("default-plugin");
    std::fs::create_dir_all(&default_plugin).unwrap();
    let (plugin, _server) = plugin.serve(&default_plugin);
    let mut service = MachineService::new(store.clone())
        .with_optional_containers(Some(runtime.clone()))
        .with_volume_plugin(plugin);
    // `true` lists no pools, which reads as ZFS ready whatever the host has.
    service.local =
        service
            .local
            .with_zpool("true")
            .with_pacing(ployzd_core::machine::local_machine::Pacing {
                router_settle: std::time::Duration::from_millis(300),
                router_poll: std::time::Duration::from_millis(200),
            });
    (data_dir, store, service, fake, runtime)
}

fn assert_unavailable(answer: tonic::Response<ployz_core::OpaquePayload>) {
    let response = answer.into_inner().decode_response().unwrap();
    let RpcResponseBody::Error(error) = response.body else {
        panic!("expected a refusal, got {response:?}");
    };
    assert_eq!(error.code, RpcErrorCode::Unavailable, "{}", error.message);
}

mod ingress_doors {
    use super::*;
    use axum::http::Method;
    use ployz_core::{
        DoorChange, IngressDoors, IngressDoorsSet, OPERATOR_SCOPE_HEADER, PlatformPurpose,
        QualifiedService, RpcError, SetClusterDoorsRequest, authority::Signer,
    };
    use ployzd_core::images::DoorSpecs;
    use serde_json::{Value, json};
    use tonic::Status;

    fn proxy_id() -> ServiceId {
        ServiceId::parse("c".repeat(32)).unwrap()
    }

    fn doors_request() -> Value {
        json!({"doors": ["public"], "proxy_service": proxy_id()})
    }

    /// The route's answer: a `Status` fails the call, an `RpcError` answers it.
    async fn set_doors(
        service: &MachineService,
        body: Value,
        operator: bool,
    ) -> Result<Result<IngressDoorsSet, RpcError>, Status> {
        let mut request = Request::new(
            op::SetIngressDoors::into_request(serde_json::from_value(body).unwrap())
                .encode()
                .unwrap(),
        );
        if operator {
            request
                .metadata_mut()
                .insert(OPERATOR_SCOPE_HEADER, "1".parse().unwrap());
        }
        let response = service
            .set_ingress_doors(request)
            .await?
            .into_inner()
            .decode_response()
            .unwrap();
        if let RpcResponseBody::Error(error) = response.body {
            return Ok(Err(error));
        }
        let shown = format!("{response:?}");
        Ok(Ok(response
            .decode::<op::SetIngressDoors>()
            .unwrap_or_else(|error| panic!("{error}: {shown}"))))
    }

    fn docker_calls(fake: &ployzd_core::docker::test_support::FakeDocker) -> usize {
        fake.requests.lock().unwrap().len()
    }

    async fn no_ingress(store: &RecordOwner) {
        store
            .mutate(|store| {
                store.update(
                    serde_json::from_value(json!({"accepts_ingress": false})).unwrap(),
                    &[],
                )
            })
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn the_route_places_both_doors_and_then_changes_nothing() {
        let (data_dir, _store, service, fake, runtime) =
            fake_docker_service_keeping_runtime("ployzd-doors-place").await;
        let set = set_doors(&service, doors_request(), false)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(set.failure, None, "{set:?}");
        let holder = set.holder.unwrap();
        let proxy = set.proxy.unwrap();
        assert_eq!(holder.change, DoorChange::Created);
        assert_eq!(proxy.change, DoorChange::Created);
        assert_eq!(
            holder.now.identity(),
            QualifiedService::system_ingress_holder()
        );
        assert_eq!(proxy.now.identity(), QualifiedService::system_ingress());
        assert!(matches!(
            holder.now.runtime,
            ContainerRuntimeObservation::Running { .. }
        ));
        assert!(matches!(
            proxy.now.runtime,
            ContainerRuntimeObservation::Running { .. }
        ));
        let specs = DoorSpecs::public(proxy_id());
        assert_eq!(proxy.now.resolved_spec, specs.proxy);
        assert_eq!(holder.now.resolved_spec, specs.holder);
        let inventory = runtime
            .doors()
            .door_inventory(&service.local.record().id())
            .await
            .unwrap();
        assert_eq!(inventory.len(), 2);
        let caddy = inventory
            .iter()
            .find(|entry| entry.facts.door == ployzd_core::docker::Door::Proxy)
            .unwrap();
        assert_eq!(caddy.facts.joined_to, Some(holder.now.container_id));

        let seen = docker_calls(&fake);
        let again = set_doors(&service, doors_request(), false)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(again.failure, None, "{again:?}");
        assert_eq!(again.holder.unwrap().change, DoorChange::Unchanged);
        assert_eq!(again.proxy.unwrap().change, DoorChange::Unchanged);
        assert!(again.retired.is_empty());
        let since = fake.requests.lock().unwrap().split_off(seen);
        assert!(
            since.iter().all(|(method, _)| *method == Method::GET),
            "a converged Machine is only read: {since:?}"
        );
        std::fs::remove_dir_all(data_dir).unwrap();
    }

    #[tokio::test]
    async fn an_operator_under_enforcement_places_the_pinned_doors() {
        let (data_dir, store, service, fake) = fake_docker_service("ployzd-doors-enforced").await;
        store
            .mutate(|store| store.trust_members(Vec::new()).unwrap())
            .await
            .unwrap();
        let set = set_doors(&service, doors_request(), true)
            .await
            .unwrap()
            .unwrap();
        assert!(set.failure.is_none(), "{set:?}");
        let specs = DoorSpecs::public(proxy_id());
        assert_eq!(set.proxy.unwrap().now.resolved_spec, specs.proxy);
        let images: Vec<String> = fake
            .request_bodies
            .lock()
            .unwrap()
            .iter()
            .filter(|(path, _)| path.ends_with("/containers/create"))
            .map(|(_, body)| body["Image"].as_str().unwrap_or_default().to_owned())
            .collect();
        assert_eq!(
            images,
            [ployzd_core::images::PAUSE, ployzd_core::images::CADDY],
            "the doors run the daemon's pins and nothing else"
        );
        std::fs::remove_dir_all(data_dir).unwrap();
    }

    #[tokio::test]
    async fn a_machine_without_the_ingress_role_refuses_the_route() {
        let (data_dir, store, service, fake) = fake_docker_service("ployzd-doors-role").await;
        no_ingress(&store).await;
        let seen = docker_calls(&fake);
        let error = set_doors(&service, doors_request(), false)
            .await
            .unwrap()
            .unwrap_err();
        assert_eq!(error.code, RpcErrorCode::Conflict, "{}", error.message);
        assert!(error.message.contains("role"), "{}", error.message);
        assert_eq!(docker_calls(&fake), seen);
        std::fs::remove_dir_all(data_dir).unwrap();
    }

    async fn declare(service: &MachineService, doors: IngressDoors) -> Result<(), Status> {
        let request = op::SetClusterDoors::into_request(SetClusterDoorsRequest { doors });
        let response = service
            .set_cluster_doors(Request::new(request.encode().unwrap()))
            .await?
            .into_inner()
            .decode_response()
            .unwrap();
        assert!(
            !matches!(response.body, RpcResponseBody::Error(_)),
            "{response:?}"
        );
        Ok(())
    }

    /// The Docker requests since `seen` that change something.
    fn changes_since(
        fake: &ployzd_core::docker::test_support::FakeDocker,
        seen: usize,
    ) -> Vec<String> {
        fake.requests
            .lock()
            .unwrap()
            .iter()
            .skip(seen)
            .filter(|(method, _)| *method != Method::GET)
            .map(|(method, path)| format!("{method} {path}"))
            .collect()
    }

    // Catches a Door opened that the retained declaration doesn't name, a stray token
    // written beside the Public Door, and a removed Device that still opens a Door or
    // withdraws the declaration.
    #[tokio::test]
    async fn a_door_the_declaration_does_not_name_or_a_removed_device_asks_for_opens_nothing() {
        let (data_dir, store, service, fake, runtime, cluster) =
            fake_docker_service_sealing("ployzd-doors").await;
        let token = data_dir.join("root/run/ployz/tunnel/token");
        let placed = async || {
            runtime
                .doors()
                .door_inventory(&service.local.record().id())
                .await
                .unwrap()
                .into_iter()
                .map(|entry| entry.facts.door)
                .collect::<Vec<_>>()
        };
        let sealed = cluster.seal_platform(PlatformPurpose::IngressTunnel, b"cf-token");
        let tunnel =
            json!({"doors": ["tunnel"], "proxy_service": proxy_id(), "sealed_token": sealed});
        let both = json!({
            "doors": ["public", "tunnel"], "proxy_service": proxy_id(), "sealed_token": sealed,
        });

        // Nothing declared opens only the Public Door, and a Public declaration names no Tunnel.
        for declared in [None, Some(IngressDoors::public())] {
            if let Some(doors) = declared {
                declare(&service, doors).await.unwrap();
            }
            for body in [&tunnel, &both] {
                let refused = set_doors(&service, body.clone(), false)
                    .await
                    .unwrap()
                    .unwrap_err();
                assert_eq!(
                    refused.code,
                    RpcErrorCode::Unavailable,
                    "{}",
                    refused.message
                );
                assert!(!token.exists());
                assert_eq!(changes_since(&fake, 0), Vec::<String>::new());
                assert!(placed().await.is_empty());
            }
        }

        let foreign = ployzd_core::sealed_env::test_support::Cluster::new()
            .seal_platform(PlatformPurpose::IngressTunnel, b"other-token");
        let public = set_doors(
            &service,
            json!({"doors": ["public"], "proxy_service": proxy_id(), "sealed_token": foreign}),
            false,
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(public.failure, None, "{public:?}");
        assert!(!token.exists(), "a Public Door writes no token");
        let mut doors = placed().await;
        doors.sort_by_key(|door| format!("{door:?}"));
        assert_eq!(
            doors,
            [
                ployzd_core::docker::Door::Holder,
                ployzd_core::docker::Door::Proxy
            ]
        );

        let device = ployz_core::DeviceKey::from(Signer::from_seed(&[7; 32]).public());
        let kept = ployz_core::DeviceKey::from(Signer::from_seed(&[9; 32]).public());
        store
            .mutate(move |store| {
                store.approve_device(device).unwrap();
                store.approve_device(kept).unwrap();
            })
            .await
            .unwrap();
        let caller = service.clone().with_management_client(device.into());
        declare(&service, IngressDoors::tunnel()).await.unwrap();
        store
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
        let seen = docker_calls(&fake);
        let refused = set_doors(&caller, tunnel.clone(), false).await.unwrap_err();
        assert_eq!(refused.code(), Code::Unauthenticated, "{refused:?}");
        let refused = declare(&caller, IngressDoors::closed()).await.unwrap_err();
        assert_eq!(refused.code(), Code::Unauthenticated, "{refused:?}");
        assert!(!token.exists());
        assert_eq!(changes_since(&fake, seen), Vec::<String>::new());

        // The Tunnel declaration the removed Device couldn't withdraw still opens the Door.
        let opened = set_doors(&service, tunnel, false).await.unwrap().unwrap();
        assert_eq!(opened.failure, None, "{opened:?}");
        assert_eq!(std::fs::read(&token).unwrap(), b"cf-token");
        let closed = set_doors(
            &service,
            json!({"doors": [], "proxy_service": proxy_id()}),
            false,
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(closed.failure, None, "{closed:?}");
        assert!(!token.exists(), "closing the Tunnel Door takes its token");

        // The Public Door this Server held before is closed now, and the Tunnel declaration
        // doesn't name it.
        let seen = docker_calls(&fake);
        let stale = set_doors(&service, doors_request(), false)
            .await
            .unwrap()
            .unwrap_err();
        assert_eq!(stale.code, RpcErrorCode::Unavailable, "{}", stale.message);
        assert_eq!(changes_since(&fake, seen), Vec::<String>::new());
        std::fs::remove_dir_all(data_dir).unwrap();
    }

    #[tokio::test]
    async fn ensure_container_cannot_place_legacy_caddy_or_reserved_doors() {
        let (data_dir, _store, service, fake, _runtime, cluster) =
            fake_docker_service_sealing("ployzd-doors-ensure").await;
        let proxy = ServiceId::random();
        let legacy = ployzd_core::images::legacy_caddy_for_tests("caddy:2")
            .to_resolved(proxy, Default::default())
            .unwrap();
        let sealed = cluster.seal_platform(PlatformPurpose::IngressTunnel, b"cf-token");
        let specs = DoorSpecs::new(proxy, ployz_core::IngressPorts::Closed, Some(&sealed));
        let tunnel = specs.tunnel.unwrap();
        for spec in [
            legacy,
            specs.holder,
            specs.proxy,
            tunnel.origin,
            tunnel.connector,
        ] {
            let body = json!({"want":{"state":"running", "rotation":"pending", "container":{"new":{
                "slot": {"namespace":"ployz-system", "service": spec.name, "kind":"service_container",
                         "creation_key": ployz_core::global_creation_key(&spec)},
                "resolved_spec": spec, "gen":1}}}});
            let request = op::EnsureContainer::into_request(serde_json::from_value(body).unwrap());
            assert_unavailable(
                service
                    .ensure_container(Request::new(request.encode().unwrap()))
                    .answered()
                    .await
                    .unwrap(),
            );
        }
        assert!(fake.requests.lock().unwrap().is_empty());
        assert!(!data_dir.join("root/run/ployz/tunnel/token").exists());
        std::fs::remove_dir_all(data_dir).unwrap();
    }
}

mod private_access {
    //! The Private Access route against the fake Docker: who it answers, what it
    //! places, and what it leaves on the Machine.

    use ployz_core::{
        DoorChange, PlatformPurpose, PrivateAccessSet, QualifiedService, RpcError,
        SET_PRIVATE_ACCESS_CAPABILITY,
    };
    use serde_json::{Value, json};
    use tonic::Status;

    use super::*;
    use ployzd_core::images::private_access_router;

    async fn set_access(
        service: &MachineService,
        body: Value,
    ) -> Result<Result<PrivateAccessSet, RpcError>, Status> {
        let request = Request::new(
            op::SetPrivateAccess::into_request(serde_json::from_value(body).unwrap())
                .encode()
                .unwrap(),
        );
        let response = service
            .set_private_access(request)
            .await?
            .into_inner()
            .decode_response()
            .unwrap();
        if let RpcResponseBody::Error(error) = response.body {
            return Ok(Err(error));
        }
        let shown = format!("{response:?}");
        Ok(Ok(response
            .decode::<op::SetPrivateAccess>()
            .unwrap_or_else(|error| panic!("{error}: {shown}"))))
    }

    fn key_file(data_dir: &std::path::Path) -> std::path::PathBuf {
        data_dir.join("root/run/ployz/tailscale/auth-key")
    }

    fn node_state(data_dir: &std::path::Path) -> std::path::PathBuf {
        data_dir.join("root/var/lib/ployz/tailscale")
    }

    #[tokio::test]
    async fn on_places_the_router_on_the_opened_key_and_off_removes_both() {
        let (data_dir, _store, service, _fake, runtime, cluster) =
            fake_docker_service_sealing("ployzd-access-on-off").await;
        let machine = service.local.record().id();
        let sealed = cluster.seal_platform(PlatformPurpose::PrivateAccess, b"tskey-auth-test");
        let on = json!({"enabled": true, "sealed_auth_key": sealed});

        let set = set_access(&service, on.clone()).await.unwrap().unwrap();
        assert_eq!(set.failure, None, "{set:?}");
        let router = set.router.unwrap();
        assert_eq!(router.change, DoorChange::Created);
        assert_eq!(router.now.identity(), QualifiedService::system_tailscale());
        let network = service.local.cluster_network().unwrap();
        assert_eq!(
            router.now.resolved_spec,
            private_access_router(
                network,
                &sealed,
                runtime.machine_files().keep_private_access_state().unwrap()
            )
        );
        assert_eq!(
            std::fs::read(key_file(&data_dir)).unwrap(),
            b"tskey-auth-test"
        );
        assert!(
            node_state(&data_dir).is_dir(),
            "the node state directory is there before the router starts"
        );

        let again = set_access(&service, on).await.unwrap().unwrap();
        assert_eq!(again.router.unwrap().change, DoorChange::Unchanged);
        assert_eq!(runtime.routers(&machine).await.unwrap().len(), 1);

        let off = set_access(&service, json!({"enabled": false}))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(off.router, None);
        assert_eq!(off.retired.len(), 1, "{off:?}");
        assert!(runtime.routers(&machine).await.unwrap().is_empty());
        assert!(
            !key_file(&data_dir).exists(),
            "the key leaves with the router"
        );
        assert!(
            !node_state(&data_dir).exists(),
            "off forgets the node, so a later on registers a new one"
        );

        let off_again = set_access(&service, json!({"enabled": false}))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(off_again, PrivateAccessSet::default());
        std::fs::remove_dir_all(data_dir).unwrap();
    }

    /// A Device's turn on, sent at Full access with no approval, whose Device slot goes
    /// while it waits for its turn. The key keeps Cloud's slot, an Operator's, so the turn
    /// on needs the approval an Operator's does: no router is placed and the unapproved key
    /// never reaches the router's file.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_turn_on_queued_while_its_device_slot_goes_needs_an_operators_approval() {
        use ployz_core::authority::Signer;
        let (data_dir, store, service, _fake, runtime, cluster) =
            fake_docker_service_sealing("ployzd-access-downgraded").await;
        let device = ployz_core::DeviceKey::from(Signer::from_seed(&[7; 32]).public());
        let kept = ployz_core::DeviceKey::from(Signer::from_seed(&[9; 32]).public());
        store
            .mutate(move |store| {
                store.approve_device(device).unwrap();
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
        let sealed = cluster.seal_platform(PlatformPurpose::PrivateAccess, b"tskey-auth-planted");
        let caller = service.clone().with_management_client(device.into());
        let turn = store.admission_lock().write_owned().await;
        let call = set_access(&caller, json!({"enabled": true, "sealed_auth_key": sealed}));
        tokio::pin!(call);
        if let std::task::Poll::Ready(answered) = futures_util::poll!(&mut call) {
            panic!("answered before its turn: {answered:?}");
        }
        store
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
        assert!(store.record().accepts_management_client(&device.into()));
        drop(turn);
        let answer = call.await;
        let machine = service.local.record().id();
        assert!(
            runtime.routers(&machine).await.unwrap().is_empty(),
            "{answer:?}"
        );
        assert!(!key_file(&data_dir).exists(), "{answer:?}");
        assert!(!node_state(&data_dir).exists(), "{answer:?}");
        let refused = answer.unwrap_err();
        assert_eq!(refused.code(), Code::PermissionDenied, "{refused:?}");
        std::fs::remove_dir_all(data_dir).unwrap();
    }

    #[tokio::test]
    async fn a_reboot_leaves_the_router_at_rest_and_the_router_held_starts_again() {
        let (data_dir, _store, service, _fake, runtime, cluster) =
            fake_docker_service_sealing("ployzd-access-reboot").await;
        let machine = service.local.record().id();
        let running = || async {
            runtime
                .routers(&machine)
                .await
                .unwrap()
                .iter()
                .all(|router| matches!(router.runtime, ContainerRuntimeObservation::Running { .. }))
        };
        assert!(
            service
                .local
                .restore_private_access()
                .await
                .unwrap()
                .is_none(),
            "a Machine with Private Access off places no router"
        );
        assert!(runtime.routers(&machine).await.unwrap().is_empty());
        assert!(!key_file(&data_dir).exists());

        let sealed = cluster.seal_platform(PlatformPurpose::PrivateAccess, b"tskey-auth-test");
        let on = json!({"enabled": true, "sealed_auth_key": sealed});
        let placed = set_access(&service, on).await.unwrap().unwrap();
        let router = placed.router.unwrap().now.container_id;

        let untouched = service
            .local
            .restore_private_access()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(untouched.failure, None, "{untouched:?}");
        assert_eq!(
            untouched.router.unwrap().change,
            DoorChange::Unchanged,
            "a daemon restart leaves the running router alone"
        );

        runtime.lifecycle().stop(&router, None, None).await.unwrap();
        runtime.machine_files().remove_private_access_key().unwrap();
        assert!(!running().await && !key_file(&data_dir).exists());
        std::fs::write(node_state(&data_dir).join("tailscaled.state"), b"node").unwrap();

        let restored = service
            .local
            .restore_private_access()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(restored.failure, None, "{restored:?}");
        let started = restored.router.unwrap();
        assert_eq!(started.change, DoorChange::Started);
        assert_eq!(started.now.container_id, router);
        assert!(restored.retired.is_empty());
        assert_eq!(
            std::fs::read(key_file(&data_dir)).unwrap(),
            b"tskey-auth-test"
        );
        assert_eq!(
            std::fs::read(node_state(&data_dir).join("tailscaled.state")).unwrap(),
            b"node",
            "the node the router registered comes back with it"
        );
        assert!(running().await);

        set_access(&service, json!({"enabled": false}))
            .await
            .unwrap()
            .unwrap();
        assert!(
            service
                .local
                .restore_private_access()
                .await
                .unwrap()
                .is_none(),
            "a Machine turned off stays off after a reboot"
        );
        assert!(runtime.routers(&machine).await.unwrap().is_empty());
        assert!(!key_file(&data_dir).exists());
        assert!(!node_state(&data_dir).exists());
        std::fs::remove_dir_all(data_dir).unwrap();
    }

    // Catches `off` answering success while Docker kept the stopped router, which the
    // next boot restore would start again, with the key its label carries.
    #[tokio::test]
    async fn off_that_cannot_remove_the_router_fails_and_a_reboot_finishes_it() {
        let (data_dir, _store, service, fake, runtime, cluster) =
            fake_docker_service_sealing("ployzd-access-off-stays").await;
        let machine = service.local.record().id();
        let sealed = cluster.seal_platform(PlatformPurpose::PrivateAccess, b"tskey-auth-test");
        let router = set_access(
            &service,
            json!({"enabled": true, "sealed_auth_key": sealed}),
        )
        .await
        .unwrap()
        .unwrap()
        .router
        .unwrap()
        .now
        .container_id;
        let service_name = QualifiedService::system_tailscale().name.to_string();
        fake.refuse_remove_of
            .lock()
            .unwrap()
            .insert(service_name.clone());

        let refused = set_access(&service, json!({"enabled": false}))
            .await
            .unwrap()
            .unwrap_err();
        assert_eq!(refused.code, RpcErrorCode::Internal, "{refused:?}");
        assert!(
            refused.message.contains("not off yet"),
            "the answer says the Server is not off: {}",
            refused.message
        );
        let stays = || async {
            let routers = runtime.routers(&machine).await.unwrap();
            let [stayed] = routers.as_slice() else {
                panic!("the router Docker refused to remove stays: {routers:?}");
            };
            assert_eq!(stayed.container_id, router);
            assert!(
                !matches!(stayed.runtime, ContainerRuntimeObservation::Running { .. }),
                "the router is stopped, never started: {:?}",
                stayed.runtime
            );
        };
        stays().await;
        assert!(
            !key_file(&data_dir).exists(),
            "the key is gone before the router"
        );
        assert!(
            !node_state(&data_dir).exists(),
            "the node is forgotten before the router"
        );

        service.local.restore_private_access().await.unwrap_err();
        stays().await;
        assert!(
            !key_file(&data_dir).exists(),
            "a reboot writes no key for a router turned off"
        );

        fake.refuse_remove_of.lock().unwrap().remove(&service_name);
        let finished = service
            .local
            .restore_private_access()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(finished.router, None);
        assert_eq!(finished.retired, vec![router]);
        assert!(runtime.routers(&machine).await.unwrap().is_empty());
        assert!(
            service
                .local
                .restore_private_access()
                .await
                .unwrap()
                .is_none()
        );
        std::fs::remove_dir_all(data_dir).unwrap();
    }

    // Catches an `off` cut short before it forgets the node, which a reboot read as
    // `on` and so started the router again.
    #[tokio::test]
    async fn off_cut_short_before_the_router_stops_is_still_off_after_a_reboot() {
        let (data_dir, _store, service, fake, runtime, cluster) =
            fake_docker_service_sealing("ployzd-access-off-cut").await;
        let machine = service.local.record().id();
        let sealed = cluster.seal_platform(PlatformPurpose::PrivateAccess, b"tskey-auth-test");
        let router = set_access(
            &service,
            json!({"enabled": true, "sealed_auth_key": sealed}),
        )
        .await
        .unwrap()
        .unwrap()
        .router
        .unwrap()
        .now
        .container_id;
        fake.refuse_stop
            .store(true, std::sync::atomic::Ordering::SeqCst);

        set_access(&service, json!({"enabled": false}))
            .await
            .unwrap()
            .unwrap_err();
        assert!(
            !node_state(&data_dir).exists(),
            "the node is forgotten before the router is touched"
        );

        fake.refuse_stop
            .store(false, std::sync::atomic::Ordering::SeqCst);
        let finished = service
            .local
            .restore_private_access()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(finished.router, None, "a reboot never starts the router");
        assert_eq!(finished.retired, vec![router]);
        assert!(runtime.routers(&machine).await.unwrap().is_empty());
        assert!(!key_file(&data_dir).exists());
        std::fs::remove_dir_all(data_dir).unwrap();
    }

    fn refuse_stop(fake: &ployzd_core::docker::test_support::FakeDocker, refused: bool) {
        fake.refuse_stop
            .store(refused, std::sync::atomic::Ordering::SeqCst);
    }

    /// A router an `off` could not stop, and an `on` that could not stop it either, so
    /// the router still mounts the node state `off` deleted while a new one is kept.
    async fn strand_router(
        service: &MachineService,
        fake: &ployzd_core::docker::test_support::FakeDocker,
        on: &Value,
    ) -> ContainerId {
        let stranded = set_access(service, on.clone())
            .await
            .unwrap()
            .unwrap()
            .router
            .unwrap()
            .now
            .container_id;
        refuse_stop(fake, true);
        set_access(service, json!({"enabled": false}))
            .await
            .unwrap()
            .unwrap_err();
        set_access(service, on.clone()).await.unwrap().unwrap_err();
        refuse_stop(fake, false);
        stranded
    }

    // Catches `on` keeping a router an `off` could not stop, once an `on` that could
    // not stop it either had kept new node state. That router still mounts the state
    // `off` deleted, so its next restart would register a new node.
    #[tokio::test]
    async fn on_after_an_off_that_could_not_stop_the_router_replaces_it() {
        let (data_dir, _store, service, fake, runtime, cluster) =
            fake_docker_service_sealing("ployzd-access-off-then-on").await;
        let machine = service.local.record().id();
        let sealed = cluster.seal_platform(PlatformPurpose::PrivateAccess, b"tskey-auth-test");
        let on = json!({"enabled": true, "sealed_auth_key": sealed});
        let stranded = strand_router(&service, &fake, &on).await;

        let again = set_access(&service, on).await.unwrap().unwrap();
        let placed = again.router.unwrap();
        assert_eq!(placed.change, DoorChange::Created, "{placed:?}");
        assert_eq!(
            ployz_core::private_access_state(&placed.now.resolved_spec.container.labels),
            Some(runtime.machine_files().keep_private_access_state().unwrap()),
            "the new router mounts the node state on disk now"
        );
        assert_eq!(again.retired, vec![stranded]);
        let routers = runtime.routers(&machine).await.unwrap();
        assert_eq!(
            routers
                .iter()
                .map(|router| router.container_id)
                .collect::<Vec<_>>(),
            vec![placed.now.container_id]
        );
        set_access(&service, json!({"enabled": false}))
            .await
            .unwrap()
            .unwrap();
        std::fs::remove_dir_all(data_dir).unwrap();
    }

    // Catches a reboot keeping or starting a router that mounts node state `off`
    // deleted, after an `on` that could not stop it kept new state.
    #[tokio::test]
    async fn a_reboot_after_a_stranded_router_replaces_it() {
        let (data_dir, _store, service, fake, runtime, cluster) =
            fake_docker_service_sealing("ployzd-access-stranded-reboot").await;
        let machine = service.local.record().id();
        let sealed = cluster.seal_platform(PlatformPurpose::PrivateAccess, b"tskey-auth-test");
        let on = json!({"enabled": true, "sealed_auth_key": sealed});
        let stranded = strand_router(&service, &fake, &on).await;

        let restored = service
            .local
            .restore_private_access()
            .await
            .unwrap()
            .unwrap();
        let placed = restored.router.unwrap();
        assert_eq!(placed.change, DoorChange::Created, "{placed:?}");
        assert_eq!(
            ployz_core::private_access_state(&placed.now.resolved_spec.container.labels),
            Some(runtime.machine_files().keep_private_access_state().unwrap()),
            "the new router mounts the node state on disk now"
        );
        assert_eq!(restored.retired, vec![stranded]);
        let routers = runtime.routers(&machine).await.unwrap();
        assert_eq!(
            routers
                .iter()
                .map(|router| router.container_id)
                .collect::<Vec<_>>(),
            vec![placed.now.container_id]
        );
        assert_eq!(
            std::fs::read(key_file(&data_dir)).unwrap(),
            b"tskey-auth-test"
        );
        set_access(&service, json!({"enabled": false}))
            .await
            .unwrap()
            .unwrap();
        std::fs::remove_dir_all(data_dir).unwrap();
    }

    #[tokio::test]
    async fn a_new_key_replaces_the_router() {
        let (data_dir, _store, service, _fake, runtime, cluster) =
            fake_docker_service_sealing("ployzd-access-rekey").await;
        let machine = service.local.record().id();
        let first = cluster.seal_platform(PlatformPurpose::PrivateAccess, b"first");
        let second = cluster.seal_platform(PlatformPurpose::PrivateAccess, b"second");
        let before = set_access(&service, json!({"enabled": true, "sealed_auth_key": first}))
            .await
            .unwrap()
            .unwrap()
            .router
            .unwrap();
        let after = set_access(
            &service,
            json!({"enabled": true, "sealed_auth_key": second}),
        )
        .await
        .unwrap()
        .unwrap();
        let router = after.router.unwrap();
        assert_eq!(router.change, DoorChange::Created);
        assert_ne!(router.now.container_id, before.now.container_id);
        assert_eq!(after.retired, vec![before.now.container_id]);
        assert_eq!(runtime.routers(&machine).await.unwrap().len(), 1);
        assert_eq!(std::fs::read(key_file(&data_dir)).unwrap(), b"second");
        runtime.machine_files().remove_private_access_key().unwrap();
        std::fs::remove_dir_all(data_dir).unwrap();
    }

    #[tokio::test]
    async fn on_needs_a_key_this_cluster_opens_and_reaches_no_docker_without_one() {
        let (data_dir, _store, service, fake, _runtime, _cluster) =
            fake_docker_service_sealing("ployzd-access-key").await;
        let seen = fake.requests.lock().unwrap().len();
        let missing = set_access(&service, json!({"enabled": true}))
            .await
            .unwrap()
            .unwrap_err();
        assert_eq!(
            missing.code,
            RpcErrorCode::InvalidArgument,
            "{}",
            missing.message
        );
        assert_eq!(
            missing.details.get("capability"),
            Some(&json!(SET_PRIVATE_ACCESS_CAPABILITY))
        );

        let other = ployzd_core::sealed_env::test_support::Cluster::new();
        let foreign = other.seal_platform(PlatformPurpose::PrivateAccess, b"tskey-auth-test");
        let unopenable = set_access(
            &service,
            json!({"enabled": true, "sealed_auth_key": foreign}),
        )
        .await
        .unwrap()
        .unwrap_err();
        assert_eq!(unopenable.code, RpcErrorCode::InvalidArgument);
        assert_eq!(unopenable.details.get("capability"), None);

        let tunnel = other.seal_platform(PlatformPurpose::IngressTunnel, b"cf-token");
        assert!(
            set_access(
                &service,
                json!({"enabled": true, "sealed_auth_key": tunnel})
            )
            .await
            .unwrap()
            .is_err(),
            "a tunnel token's purpose does not open as an auth key"
        );
        assert_eq!(
            fake.requests.lock().unwrap().len(),
            seen,
            "nothing reaches Docker without a key"
        );
        assert!(!key_file(&data_dir).exists());
        std::fs::remove_dir_all(data_dir).unwrap();
    }

    #[tokio::test]
    async fn the_router_runs_on_a_machine_that_accepts_only_ingress() {
        let (data_dir, store, service, _fake, runtime, cluster) =
            fake_docker_service_sealing("ployzd-access-ingress-only").await;
        store
            .mutate(|store| {
                store.update(
                    serde_json::from_value(json!({"accepts_services": false})).unwrap(),
                    &[],
                )
            })
            .await
            .unwrap()
            .unwrap();
        let sealed = cluster.seal_platform(PlatformPurpose::PrivateAccess, b"tskey-auth-test");
        let set = set_access(
            &service,
            json!({"enabled": true, "sealed_auth_key": sealed}),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(set.failure, None, "{set:?}");
        assert_eq!(
            runtime
                .routers(&service.local.record().id())
                .await
                .unwrap()
                .len(),
            1
        );
        runtime.machine_files().remove_private_access_key().unwrap();
        std::fs::remove_dir_all(data_dir).unwrap();
    }
}

mod ensure_container {
    use std::time::Duration;

    use axum::http::Method;
    use ployz_core::{
        ContainerNow, ContainerRefusalReason, EnsuredContainer, ExecConfig, ExecOptions,
        ExecRequestFrame, MachineRpcClient,
    };
    use serde_json::{Value, json};

    use super::*;
    use ployzd_core::docker::test_support::{FakeDocker, ordinary_source, spec_with_sources};

    async fn device_service(prefix: &str) -> (std::path::PathBuf, MachineService, FakeDocker) {
        let fixture = device_enforcement::enforced(prefix).await;
        let service = fixture.as_device();
        (fixture.data_dir, service, fixture.fake)
    }

    fn spec(image: &str) -> Value {
        spec_with(image, vec![])
    }

    #[expect(clippy::indexing_slicing, reason = "JSON fixture assertions")]
    fn spec_with(image: &str, sources: Vec<ployz_core::VolumeSource>) -> Value {
        let mut spec = serde_json::to_value(spec_with_sources(sources)).unwrap();
        spec["container"]["image"] = json!(image);
        spec
    }

    fn slot(key: &str) -> Value {
        json!({"namespace":"app", "service":"api", "kind":"service_container", "creation_key":key})
    }

    fn run_new(key: &str, spec: Value) -> Value {
        json!({"want":{"state":"running", "rotation":"pending", "container":{"new":{"slot":slot(key), "resolved_spec":spec, "gen":1}}}})
    }

    async fn ensure(service: &MachineService, request: Value) -> EnsuredContainer {
        let response = service
            .ensure_container(Request::new(
                op::EnsureContainer::into_request(serde_json::from_value(request).unwrap())
                    .encode()
                    .unwrap(),
            ))
            .answered()
            .await
            .unwrap()
            .into_inner()
            .decode_response()
            .unwrap();
        response
            .clone()
            .decode::<op::EnsureContainer>()
            .unwrap_or_else(|error| panic!("{error}: {response:?}"))
    }

    fn present(reply: &EnsuredContainer) -> &ContainerObservation {
        let EnsuredContainer::Ensured {
            now: ContainerNow::Present(observed),
            ..
        } = reply
        else {
            panic!("expected an ensured present Container, got {reply:?}");
        };
        observed
    }

    fn requests(fake: &ployzd_core::docker::test_support::FakeDocker) -> Vec<(Method, String)> {
        fake.requests.lock().unwrap().clone()
    }

    fn requests_since(
        fake: &ployzd_core::docker::test_support::FakeDocker,
        seen: usize,
    ) -> Vec<(Method, String)> {
        requests(fake).split_off(seen)
    }

    fn ends_with<'a>(
        requests: &'a [(Method, String)],
        method: Method,
        suffix: &'a str,
    ) -> impl Iterator<Item = &'a (Method, String)> + 'a {
        requests
            .iter()
            .filter(move |(seen, path)| *seen == method && path.ends_with(suffix))
    }

    fn set_state(
        fake: &ployzd_core::docker::test_support::FakeDocker,
        id: &ContainerId,
        state: Value,
    ) {
        for container in fake
            .named_containers
            .as_ref()
            .unwrap()
            .lock()
            .unwrap()
            .values_mut()
        {
            if container["Id"] == id.as_str() {
                container["State"] = state.clone();
            }
        }
    }

    #[tokio::test]
    async fn a_running_want_creates_in_the_slot_once_and_resends_change_nothing() {
        let (data_dir, service, fake) = device_service("ployzd-ensure-run").await;
        let spec = spec("example.test/api:1");

        let first = ensure(&service, run_new("k1", spec.clone())).await;
        let observed = present(&first);
        assert!(matches!(
            observed.runtime,
            ContainerRuntimeObservation::Running { .. }
        ));
        assert_eq!(
            observed.labels.get(CREATION_KEY).map(String::as_str),
            Some("k1")
        );
        let seen = requests(&fake);
        assert_eq!(
            ends_with(&seen, Method::POST, "/containers/create").count(),
            1
        );
        assert_eq!(ends_with(&seen, Method::POST, "/start").count(), 1);

        let again = ensure(&service, run_new("k1", spec)).await;
        assert_eq!(again, first);
        let later = requests_since(&fake, seen.len());
        assert!(
            later.iter().all(|(method, _)| *method == Method::GET),
            "a resend only observes: {later:?}"
        );
        std::fs::remove_dir_all(data_dir).unwrap();
    }

    #[tokio::test]
    #[expect(clippy::indexing_slicing, reason = "JSON fixture edits")]
    async fn a_prepared_image_is_never_pulled_again_at_creation() {
        let (data_dir, service, fake) = device_service("ployzd-ensure-prepared").await;
        let mut spec = spec("example.test/api:1");
        spec["container"]["pull_policy"] = json!("always");
        let pulls = |fake: &ployzd_core::docker::test_support::FakeDocker| {
            ends_with(&requests(fake), Method::POST, "/images/create").count()
        };

        let mut prepared = run_new("k1", spec.clone());
        prepared["want"]["container"]["new"]["image_prepared"] = json!(true);
        present(&ensure(&service, prepared).await);
        assert_eq!(pulls(&fake), 0);

        present(&ensure(&service, run_new("k2", spec)).await);
        assert_eq!(
            pulls(&fake),
            1,
            "an unprepared image pulls under its policy"
        );
        std::fs::remove_dir_all(data_dir).unwrap();
    }

    #[tokio::test]
    async fn a_slot_holding_another_spec_refuses_and_shows_the_occupant() {
        let (data_dir, service, fake) = device_service("ployzd-ensure-occupied").await;
        let first = ensure(&service, run_new("k1", spec("example.test/api:1"))).await;
        let occupant = present(&first).container_id;
        let seen = requests(&fake).len();

        let reply = ensure(&service, run_new("k1", spec("example.test/api:2"))).await;
        let EnsuredContainer::Refused {
            now: ContainerNow::Present(observed),
            refusal,
        } = reply
        else {
            panic!("expected a refusal naming the occupant, got {reply:?}");
        };
        assert_eq!(refusal.reason, ContainerRefusalReason::SlotOccupied);
        assert_eq!(observed.container_id, occupant);
        assert!(
            requests_since(&fake, seen)
                .iter()
                .all(|(method, _)| *method == Method::GET),
            "a refusal has no effect"
        );
        std::fs::remove_dir_all(data_dir).unwrap();
    }

    #[tokio::test]
    async fn a_running_want_for_an_existing_container_starts_it() {
        let (data_dir, service, fake) = device_service("ployzd-ensure-start").await;
        let id = present(&ensure(&service, run_new("k1", spec("example.test/api:1"))).await)
            .container_id;
        set_state(&fake, &id, json!({"Status":"exited", "ExitCode":0}));
        let seen = requests(&fake).len();

        let reply = ensure(
            &service,
            json!({"want":{"state":"running", "rotation":"pending", "container":{"existing":{"id":id}}}}),
        )
        .await;
        assert!(matches!(
            present(&reply).runtime,
            ContainerRuntimeObservation::Running { .. }
        ));
        assert_eq!(
            ends_with(&requests_since(&fake, seen), Method::POST, "/start").count(),
            1
        );
        std::fs::remove_dir_all(data_dir).unwrap();
    }

    #[tokio::test]
    async fn a_stopped_want_stops_a_running_container_and_holds_a_stopped_one_without_a_drain() {
        let (data_dir, service, fake) = device_service("ployzd-ensure-stop").await;
        let id = present(&ensure(&service, run_new("k1", spec("example.test/api:1"))).await)
            .container_id;
        let seen = requests(&fake).len();

        let stopped = json!({"want":{"state":"stopped", "container":{"id":id}, "drain":0,
            "stop":{"signal":"SIGINT"}}});
        let reply = ensure(&service, stopped).await;
        assert!(matches!(
            present(&reply).runtime,
            ContainerRuntimeObservation::Exited { .. }
        ));
        let later = requests_since(&fake, seen);
        assert_eq!(ends_with(&later, Method::POST, "/stop").count(), 1);
        let seen = requests(&fake).len();

        let slow = json!({"want":{"state":"stopped", "container":{"id":id}, "drain":30000}});
        let again = tokio::time::timeout(Duration::from_secs(5), ensure(&service, slow))
            .await
            .expect("an already stopped Container waits no drain");
        assert_eq!(again, reply);
        let held = requests_since(&fake, seen);
        assert_eq!(ends_with(&held, Method::POST, "/stop").count(), 1);
        assert!(held.iter().all(|(method, path)| *method == Method::GET
            || path.ends_with("/stop")
            || path.ends_with("/update")));
        std::fs::remove_dir_all(data_dir).unwrap();
    }

    /// The floor of one admission turn: a Stopped want on an exited Container takes the
    /// exclusive turn through `finish_mutation` for a Docker stop that changes nothing.
    #[tokio::test]
    #[ignore = "perf probe: prints the p95 of 200 admitted stops"]
    async fn admission_turn_floor() {
        let (data_dir, service, fake) = device_service("ployzd-turn-floor").await;
        let id = present(&ensure(&service, run_new("k1", spec("example.test/api:1"))).await)
            .container_id;
        set_state(&fake, &id, json!({"Status":"exited", "ExitCode":0}));
        let stopped = json!({"want":{"state":"stopped", "container":{"id":id}, "drain":0}});
        let mut took = Vec::with_capacity(200);
        for _ in 0..200 {
            let started = std::time::Instant::now();
            present(&ensure(&service, stopped.clone()).await);
            took.push(started.elapsed());
        }
        took.sort_unstable();
        let p95 = *took.get(took.len() * 95 / 100 - 1).unwrap();
        println!("admission_turn_floor p95 {:.3} ms", p95.as_secs_f64() * 1e3);
        std::fs::remove_dir_all(data_dir).unwrap();
    }

    #[tokio::test]
    async fn a_gone_want_stops_then_removes_and_a_resend_reads_absent() {
        let (data_dir, service, fake) = device_service("ployzd-ensure-gone").await;
        let spec = spec_with("example.test/api:1", vec![ordinary_source("data")]);
        fake.volumes.lock().unwrap().insert(
            "data".into(),
            json!({"Name":"data", "Driver":"example-driver", "Mountpoint":"/volumes/data"}),
        );
        let id = present(&ensure(&service, run_new("k1", spec)).await).container_id;
        let seen = requests(&fake).len();

        let gone = json!({"want":{"state":"gone", "container":{"key":slot("k1")}, "drain":0}});
        let reply = ensure(&service, gone.clone()).await;
        assert_eq!(
            reply,
            EnsuredContainer::Ensured {
                now: ContainerNow::Absent {
                    of: serde_json::from_value(json!({"key":slot("k1")})).unwrap(),
                },
                health: None,
                verified: None,
                rotation_written: false,
            }
        );
        let later = requests_since(&fake, seen);
        assert_eq!(ends_with(&later, Method::POST, "/stop").count(), 1);
        assert_eq!(
            ends_with(&later, Method::DELETE, &format!("/containers/{id}")).count(),
            1
        );
        assert!(
            !later
                .iter()
                .any(|(method, path)| *method == Method::DELETE && path.contains("/volumes/")),
            "a remove never touches a named Volume: {later:?}"
        );
        assert!(fake.volumes.lock().unwrap().contains_key("data"));
        let seen = requests(&fake).len();

        let again = ensure(&service, gone).await;
        assert_eq!(again, reply);
        assert!(
            requests_since(&fake, seen)
                .iter()
                .all(|(method, _)| *method == Method::GET),
            "a resend of a Gone only observes"
        );
        std::fs::remove_dir_all(data_dir).unwrap();
    }

    #[tokio::test]
    async fn a_resent_hook_want_after_the_hook_exited_runs_it_once_and_returns_its_exit() {
        let (data_dir, service, fake) = device_service("ployzd-ensure-hook").await;
        let hook = json!({"want":{"state":"running", "rotation":"pending", "container":{"new":{
            "slot":{"namespace":"app", "service":"api", "kind":"pre_deploy_hook", "creation_key":"h1"},
            "resolved_spec":spec("example.test/api:1"), "gen":1}}}});
        let id = present(&ensure(&service, hook.clone()).await).container_id;
        // The hook ran and exited, and the reply was lost.
        set_state(&fake, &id, json!({"Status":"exited", "ExitCode":3}));
        let seen = requests(&fake).len();

        let reply = ensure(&service, hook).await;
        assert_eq!(present(&reply).container_id, id);
        assert_eq!(
            present(&reply).runtime,
            ContainerRuntimeObservation::Exited { code: 3 }
        );
        let later = requests_since(&fake, seen);
        assert_eq!(
            ends_with(&later, Method::POST, "/start").count(),
            0,
            "a hook runs once: {later:?}"
        );
        assert_eq!(
            ends_with(&requests(&fake), Method::POST, "/start").count(),
            1
        );
        std::fs::remove_dir_all(data_dir).unwrap();
    }

    #[tokio::test]
    async fn replies_redact_env_and_config_values_even_on_a_refusal() {
        use std::os::unix::fs::MetadataExt;
        let (data_dir, service, _fake) = device_service("ployzd-ensure-redact").await;
        let owner = std::fs::metadata(&data_dir).unwrap();
        let secret_spec = |image: &str| {
            json!({
                "service_id": ServiceId::parse("a".repeat(32)).unwrap(), "name":"api",
                "mode":{"mode":"replicated", "replicas":1},
                "container":{
                    "image":image, "pull_policy":"missing",
                    "environment":{"TOKEN":"secret"},
                    "config_mounts":[{"config_name":"settings", "target":"/etc/api/settings",
                        "uid":owner.uid(), "gid":owner.gid()}]
                },
                "pre_deploy":{"command":["migrate"], "environment":{"DATABASE_URL":"postgres://secret"}},
                "configs":[{"name":"settings", "content":b"token=config-secret".to_vec()}]
            })
        };
        let redacted = |observed: &ContainerObservation| {
            let spec = &observed.resolved_spec;
            assert_eq!(
                spec.container
                    .environment
                    .get("TOKEN")
                    .and_then(ployz_core::EnvValue::text),
                Some("<redacted>")
            );
            assert_eq!(
                spec.pre_deploy
                    .as_ref()
                    .unwrap()
                    .environment
                    .get("DATABASE_URL")
                    .and_then(ployz_core::EnvValue::text),
                Some("<redacted>")
            );
            let graph = spec.mount_graph.config_graph();
            assert!(
                graph
                    .configs()
                    .iter()
                    .all(|config| config.content.is_empty())
            );
            assert!(!serde_json::to_string(observed).unwrap().contains("secret"));
        };

        let created = ensure(&service, run_new("k1", secret_spec("example.test/api:1"))).await;
        redacted(present(&created));
        let EnsuredContainer::Refused {
            now: ContainerNow::Present(occupant),
            ..
        } = ensure(&service, run_new("k1", secret_spec("example.test/api:2"))).await
        else {
            panic!("expected a refusal naming the occupant");
        };
        redacted(&occupant);
        std::fs::remove_dir_all(data_dir).unwrap();
    }

    #[tokio::test]
    async fn a_gone_want_by_id_for_a_container_docker_lost_deletes_its_spec() {
        let (data_dir, service, fake) = device_service("ployzd-ensure-gone-lost").await;
        let id = present(&ensure(&service, run_new("k1", spec("example.test/api:1"))).await)
            .container_id;
        let (name, container) = {
            let mut containers = fake.named_containers.as_ref().unwrap().lock().unwrap();
            let name = containers
                .iter()
                .find(|(_, container)| container["Id"] == id.as_str())
                .map(|(name, _)| name.clone())
                .unwrap();
            let container = containers.remove(&name).unwrap();
            (name, container)
        };

        let reply = ensure(
            &service,
            json!({"want":{"state":"gone", "container":{"id":id}, "drain":0}}),
        )
        .await;
        assert_eq!(
            reply,
            EnsuredContainer::Ensured {
                now: ContainerNow::Absent {
                    of: serde_json::from_value(json!({"id":id})).unwrap(),
                },
                health: None,
                verified: None,
                rotation_written: false,
            }
        );

        // Put the Docker object back: with its spec row gone it is no longer managed.
        fake.named_containers
            .as_ref()
            .unwrap()
            .lock()
            .unwrap()
            .insert(name, container);
        let local = service.local();
        let inspected = local
            .containers()
            .unwrap()
            .observation()
            .inspect_managed(&id, &local.record().id())
            .await;
        assert!(
            matches!(inspected, Err(ployzd_core::docker::Error::SpecNotFound(lost)) if lost == id),
            "the spec row outlived Gone: {inspected:?}"
        );
        std::fs::remove_dir_all(data_dir).unwrap();
    }

    #[tokio::test]
    #[expect(clippy::indexing_slicing, reason = "JSON fixture edits")]
    async fn a_request_past_tonic_s_default_4_mib_still_creates_the_container() {
        use std::os::unix::fs::MetadataExt;
        let fixture = device_enforcement::enforced("ployzd-ensure-large").await;
        let owner = std::fs::metadata(&fixture.data_dir).unwrap();
        let mut spec = spec(device_enforcement::PINNED);
        spec["configs"] = json!([{"name":"bulk/a", "content":vec![b'x'; 2 * 1024 * 1024]}]);
        spec["container"]["config_mounts"] = json!([{
            "config_name":"bulk/a", "target":"/etc/bulk/a", "uid":owner.uid(), "gid":owner.gid()
        }]);
        let version = fixture.version(&spec);
        let mut body = run_new("k1", spec);
        body["versions"] = json!([version]);
        let request = op::EnsureContainer::into_request(serde_json::from_value(body).unwrap())
            .encode()
            .unwrap();
        assert!(request.json.len() > 4 * 1024 * 1024);
        let (client, server) = crate::machine_api::test_socket::served(
            crate::machine_api::MachineApi::from_local(fixture.service),
            &crate::machine_api::test_socket::socket_in(&fixture.data_dir),
        )
        .await;

        let mut frames = client
            .max_decoding_message_size(ployz_core::MACHINE_RPC_MESSAGE_SIZE_LIMIT)
            .ensure_container(Request::new(request))
            .await
            .unwrap()
            .into_inner();
        let reply = loop {
            let frame = frames.message().await.unwrap().expect("an answer");
            if let ployz_core::ProgressFrame::Answer(response) =
                ployz_core::ProgressFrame::decode(&frame).unwrap()
            {
                break response.decode::<op::EnsureContainer>().unwrap();
            }
        };

        present(&reply);
        server.abort();
        std::fs::remove_dir_all(fixture.data_dir).unwrap();
    }

    #[tokio::test]
    async fn exec_refuses_a_container_this_machine_does_not_manage() {
        let (data_dir, _store, service, fake) = fake_docker_service("ployzd-ensure-exec").await;
        let stray = ContainerId::parse("b".repeat(64)).unwrap();
        fake.named_containers
            .as_ref()
            .unwrap()
            .lock()
            .unwrap()
            .insert(
                "stray".into(),
                json!({"Id": stray, "Name":"/stray", "Config":{}, "State":{"Status":"running"}}),
            );
        let (mut client, server) = crate::machine_api::test_socket::served(
            crate::machine_api::MachineApi::from_local(service),
            &crate::machine_api::test_socket::socket_in(&data_dir),
        )
        .await;

        let unknown = ContainerId::parse("a".repeat(64)).unwrap();
        for (id, from_operator, code) in [
            (unknown, false, Code::NotFound),
            (stray, false, Code::InvalidArgument),
            (unknown, true, Code::PermissionDenied),
        ] {
            let config = ExecRequestFrame::Config(ExecConfig {
                container_id: id,
                options: ExecOptions {
                    command: vec!["sh".into()],
                    attach_stdin: false,
                    attach_stdout: true,
                    attach_stderr: true,
                    tty: false,
                    detach: false,
                },
            })
            .encode()
            .unwrap();
            let mut request = Request::new(tokio_stream::iter([config]));
            if from_operator {
                request
                    .metadata_mut()
                    .insert(ployz_core::OPERATOR_SCOPE_HEADER, "1".parse().unwrap());
            }
            let status = client
                .exec(request)
                .await
                .expect_err("exec must refuse before any Docker exec is created");
            assert_eq!(status.code(), code, "{id}");
        }
        assert!(
            !requests(&fake)
                .iter()
                .any(|(_, path)| path.ends_with("/exec")),
            "no exec reached Docker"
        );
        server.abort();
        std::fs::remove_dir_all(data_dir).unwrap();
    }

    mod device_enforcement {
        //! The Operator gate: a build an Operator may not start, and a new Container that
        //! runs only the spec an approved Device signed.

        use ployz_core::{
            DeviceKey, Namespace, OPERATOR_SCOPE_HEADER, SIGNED_VERSION_CAPABILITY,
            SealingPublicKey,
            authority::{PayloadDigest, ServiceVersion, Signed, Signer, Timestamp},
            status_details,
        };
        use tonic::Status;

        use super::*;

        pub(super) struct Enforced {
            pub(super) data_dir: std::path::PathBuf,
            store: RecordOwner,
            pub(super) service: MachineService,
            pub(super) fake: FakeDocker,
            runtime: ployzd_core::docker::ContainerRuntime,
            signer: Signer,
            cluster: SealingPublicKey,
        }

        pub(super) async fn enforced(prefix: &str) -> Enforced {
            enforce(fake_docker_service_keeping_runtime(prefix).await).await
        }

        /// An enforcing Machine whose runtime opens what its test Cluster seals.
        async fn enforced_sealing(prefix: &str) -> Enforced {
            let (data_dir, store, service, fake, runtime, _) =
                fake_docker_service_sealing(prefix).await;
            enforce((data_dir, store, service, fake, runtime)).await
        }

        async fn enforce(
            (data_dir, store, service, fake, runtime): (
                std::path::PathBuf,
                RecordOwner,
                MachineService,
                FakeDocker,
                ployzd_core::docker::ContainerRuntime,
            ),
        ) -> Enforced {
            let signer = Signer::from_seed(&[7; 32]);
            let device = DeviceKey::from(signer.public());
            store
                .mutate(move |store| {
                    store.approve_device(device).unwrap();
                    // A second key, so removing the signer never leaves the Machine keyless.
                    store
                        .approve_device(DeviceKey::from(Signer::from_seed(&[8; 32]).public()))
                        .unwrap();
                })
                .await
                .unwrap();
            let cluster = ployzd_core::sealing_key::SealingKey::load(&data_dir)
                .unwrap()
                .unwrap()
                .public_key();
            Enforced {
                data_dir,
                store,
                service,
                fake,
                runtime,
                signer,
                cluster,
            }
        }

        impl Enforced {
            pub(super) fn as_device(&self) -> MachineService {
                let key = DeviceKey::from(self.signer.public());
                self.service.clone().with_management_client(key.into())
            }

            /// The service a restarted daemon builds over the same record and Docker.
            fn restarted(&self) -> MachineService {
                let mut service = MachineService::new(self.store.clone())
                    .with_optional_containers(Some(self.runtime.clone()));
                service.local = service.local.with_zpool("true");
                service
            }
        }

        fn started(id: &ContainerId) -> Value {
            json!({"state":"running", "rotation":"pending", "container":{"existing":{"id":id}}})
        }

        use crate::machine_api::test_socket::socket_in;

        /// A Machine's gRPC front over its local socket. A request with no Operator header
        /// reaches it as a Full caller, even under enforcement, and one with it as Cloud does.
        async fn served(
            service: &MachineService,
            socket: &std::path::Path,
        ) -> (
            MachineRpcClient<tonic::transport::Channel>,
            tokio::task::JoinHandle<Result<(), tonic::transport::Error>>,
        ) {
            crate::machine_api::test_socket::served(
                crate::machine_api::MachineApi::from_local(service.clone()),
                socket,
            )
            .await
        }

        fn as_operator<T>(mut request: Request<T>, operator: bool) -> Request<T> {
            if operator {
                request
                    .metadata_mut()
                    .insert(OPERATOR_SCOPE_HEADER, "1".parse().unwrap());
            }
            request
        }

        /// What a Build whose start frame is not one says, when it was admitted at all.
        async fn build_answer(
            service: &MachineService,
            dir: &std::path::Path,
            operator: bool,
        ) -> Result<String, Status> {
            let (mut client, server) = served(service, &socket_in(dir)).await;
            let garbage = ployz_core::OpaquePayload::new(b"{}".to_vec());
            let request = as_operator(Request::new(tokio_stream::iter([garbage])), operator);
            let answer = async {
                let mut events = client.build(request).await?.into_inner();
                let payload = events.message().await?.expect("a terminal event");
                match ployz_build::remote::decode::<ployz_build::remote::Event>(&payload).unwrap() {
                    ployz_build::remote::Event::Finished(
                        ployz_build::remote::Outcome::Failed { message, .. },
                    ) => Ok(message),
                    other @ (ployz_build::remote::Event::Admitted { .. }
                    | ployz_build::remote::Event::Progress(_)
                    | ployz_build::remote::Event::Finished(_)) => {
                        panic!("expected a failed start, got {other:?}")
                    }
                }
            }
            .await;
            server.abort();
            answer
        }

        /// A Sealed record this Machine's Sealing Key cannot open: any attempt to open it
        /// answers a Conflict, so an open shows as a different error than a refusal.
        fn foreign_sealed() -> ployz_core::SealedRecord {
            let other = ployzd_core::sealed_env::test_support::Cluster::new();
            let env = BTreeMap::from([(
                "NPM_TOKEN".to_owned(),
                ployz_core::EnvValue::Sealed(other.seal(
                    "NPM_TOKEN",
                    ployz_core::SealedScope::Shared,
                    "marker-sealed-0123456789",
                )),
            )]);
            other.open(env).unwrap().record.unwrap()
        }

        async fn mint(
            service: &MachineService,
            operator: bool,
        ) -> Result<ployz_core::RpcResponse, Status> {
            let holder = hex::encode([3u8; 32]);
            let request = op::MintBuildGrant::into_request(ployz_core::MintBuildGrantRequest {
                repository: ployz_core::BuildGrantRepository::parse("ployz-build/web").unwrap(),
                holder: Some(ployz_core::BuildGrantId::parse(holder).unwrap()),
                sealed: Some(foreign_sealed()),
                rule: None,
            })
            .encode()
            .unwrap();
            Ok(service
                .mint_build_grant(as_operator(Request::new(request), operator))
                .await?
                .into_inner()
                .decode_response()
                .unwrap())
        }

        /// The Conflict `Mint::check` answers once it tries to open the record.
        #[track_caller]
        fn opened_and_failed(response: &ployz_core::RpcResponse) {
            let RpcResponseBody::Error(error) = &response.body else {
                panic!("the open must fail: {response:?}");
            };
            assert_eq!(error.code, RpcErrorCode::Conflict, "{error:?}");
            assert!(error.departure().is_none(), "{error:?}");
        }

        #[track_caller]
        #[expect(clippy::indexing_slicing, reason = "JSON fixture assertions")]
        fn refused_build(status: &Status, capability: &str) {
            assert_eq!(
                status.code(),
                Code::PermissionDenied,
                "{}",
                status.message()
            );
            assert_eq!(
                status.message(),
                "This server runs only builds an approved device starts."
            );
            let details = status_details(status.details()).unwrap();
            assert_eq!(details["capability"], json!(capability));
        }

        #[tokio::test]
        async fn an_operator_mint_is_refused_under_enforcement_before_the_sealed_record_opens() {
            let fixture = enforced_sealing("ployzd-enforce-mint").await;

            let status = mint(&fixture.service, true)
                .await
                .expect_err("an Operator's mint must be refused");
            refused_build(&status, ployz_core::MINT_BUILD_GRANT_CAPABILITY);

            // The same request from a Full caller does reach the record and fails to open it,
            // so the refusal above came from the gate and not from the open.
            opened_and_failed(&mint(&fixture.service, false).await.unwrap());
            std::fs::remove_dir_all(&fixture.data_dir).unwrap();
        }

        /// An Operator's mint under a rule: the rule's checks run before the record opens.
        async fn mint_under_rule(
            fixture: &Enforced,
            record: &ployz_core::SealedRecord,
            jti: &str,
        ) -> Result<ployz_core::RpcResponse, Status> {
            use ployzd_core::machine::local_machine::rule_grant::tests as rule;
            let machine = fixture.service.local.record().id();
            let signed = rule::rule_for(fixture.cluster, machine, &fixture.signer, record);
            let token = rule::token_for(&rule::claim_for(fixture.cluster, &signed), jti);
            let request = op::MintBuildGrant::into_request(ployz_core::MintBuildGrantRequest {
                repository: ployz_core::BuildGrantRepository::parse("ployz-build/web").unwrap(),
                holder: Some(rule::holder()),
                sealed: Some(record.clone()),
                rule: Some(rule::grant_for(&signed, &fixture.signer, token)),
            })
            .encode()
            .unwrap();
            Ok(fixture
                .service
                .mint_build_grant(as_operator(Request::new(request), true))
                .await?
                .into_inner()
                .decode_response()
                .unwrap())
        }

        #[tokio::test]
        async fn a_leaving_machine_refuses_every_mint_before_it_spends_the_proof() {
            use ployzd_core::machine::local_machine::rule_grant::tests as rule;
            let mut fixture = enforced_sealing("ployzd-leaving-mint").await;
            fixture.service.github = Some(Arc::new(rule::github(rule::commit())));
            let record = foreign_sealed();

            fixture
                .runtime
                .lifecycle()
                .remove_all_managed()
                .await
                .unwrap();
            for response in [
                mint(&fixture.service, false).await.unwrap(),
                mint_under_rule(&fixture, &record, "leaving").await.unwrap(),
            ] {
                let RpcResponseBody::Error(error) = &response.body else {
                    panic!("a leaving Machine mints nothing: {response:?}");
                };
                assert_eq!(error.code, RpcErrorCode::Conflict, "{error:?}");
                assert!(error.departure().is_some(), "{error:?}");
            }

            fixture.runtime.lifecycle().departure_failed();
            opened_and_failed(&mint_under_rule(&fixture, &record, "leaving").await.unwrap());
            std::fs::remove_dir_all(&fixture.data_dir).unwrap();
        }

        #[tokio::test]
        #[expect(clippy::indexing_slicing, reason = "JSON fixture assertions")]
        async fn a_rule_mint_refuses_a_moved_head_before_the_sealed_record_opens() {
            use ployzd_core::machine::local_machine::rule_grant::tests as rule;
            let mut fixture = enforced_sealing("ployzd-enforce-rule-mint").await;
            let record = foreign_sealed();

            fixture.service.github = Some(Arc::new(rule::github(
                ployz_core::authority::CommitSha::from_bytes([9; 20]),
            )));
            let status = mint_under_rule(&fixture, &record, "moved")
                .await
                .expect_err("a head that moved must be refused");
            assert_eq!(
                status.code(),
                Code::PermissionDenied,
                "{}",
                status.message()
            );
            assert!(
                status.message().contains("a commit"),
                "{}",
                status.message()
            );
            let details = status_details(status.details()).unwrap();
            assert_eq!(
                details["capability"],
                json!(ployz_core::BUILD_GRANT_RULE_CAPABILITY)
            );

            // With the head where the token says, every check passes, the Operator's mint
            // gets through enforcement, and only then does the record fail to open.
            fixture.service.github = Some(Arc::new(rule::github(rule::commit())));
            opened_and_failed(&mint_under_rule(&fixture, &record, "at-head").await.unwrap());
            std::fs::remove_dir_all(&fixture.data_dir).unwrap();
        }

        #[tokio::test]
        async fn an_operator_build_is_refused_under_enforcement_before_its_stream_is_read() {
            let fixture = enforced("ployzd-enforce-build").await;
            let (mut client, server) =
                served(&fixture.service, &socket_in(&fixture.data_dir)).await;

            // A request stream that never yields: only a refusal that does not read it answers.
            let silent = tokio_stream::pending::<ployz_core::OpaquePayload>();
            let status = tokio::time::timeout(
                Duration::from_secs(5),
                client.build(as_operator(Request::new(silent), true)),
            )
            .await
            .expect("the refusal does not wait for a start frame")
            .expect_err("an Operator's build must be refused");
            refused_build(&status, ployz_core::BUILD_CAPABILITY);

            assert_eq!(
                build_answer(&fixture.service, &fixture.data_dir, true)
                    .await
                    .expect_err("an Operator's build is refused whatever it sends")
                    .code(),
                Code::PermissionDenied
            );
            server.abort();
            std::fs::remove_dir_all(&fixture.data_dir).unwrap();
        }

        #[tokio::test]
        async fn a_full_build_is_admitted_under_enforcement() {
            let fixture = enforced("ployzd-enforce-build-full").await;

            assert_eq!(
                build_answer(&fixture.service, &fixture.data_dir, false)
                    .await
                    .unwrap(),
                "expected a valid Build start frame"
            );
            std::fs::remove_dir_all(&fixture.data_dir).unwrap();
        }

        pub(super) const PINNED: &str = "example.test/api@sha256:00000000000000000000000000000000000000000000000000000000000000aa";

        impl Enforced {
            /// A version of `spec` for its Service in Namespace `app`, signed by this
            /// Machine's Device.
            pub(super) fn version(&self, spec: &Value) -> Signed<ServiceVersion> {
                self.version_at(spec, Timestamp::now(), false)
            }

            /// [`Self::version`] signed at `signed_at`, marked to forget older ones or not.
            fn version_at(
                &self,
                spec: &Value,
                signed_at: Timestamp,
                forget_older: bool,
            ) -> Signed<ServiceVersion> {
                let namespace = Namespace::parse("app").unwrap();
                let resolved: ployz_core::ResolvedServiceSpec =
                    serde_json::from_value(spec.clone()).unwrap();
                let body = ServiceVersion {
                    forget_older,
                    cluster: self.cluster,
                    digest: PayloadDigest::of(&resolved.to_requested(), &namespace).unwrap(),
                    namespace,
                    service: resolved.name,
                    signed_at,
                    signer: ployz_core::authority::SignerKey::Device(self.signer.public().into()),
                    proposal: None,
                    parent: None,
                    from: None,
                };
                Signed::sign(&body, &self.signer).unwrap()
            }

            /// What this Machine answers an Operator's forget of `version`.
            async fn forget(
                &self,
                version: &Signed<ServiceVersion>,
            ) -> Vec<ployz_core::ForgetOutcome> {
                let mut request = Request::new(
                    op::ForgetVersions::into_request(ployz_core::ForgetVersionsRequest {
                        versions: vec![version.clone()],
                    })
                    .encode()
                    .unwrap(),
                );
                request
                    .metadata_mut()
                    .insert(OPERATOR_SCOPE_HEADER, "1".parse().unwrap());
                let response = self
                    .service
                    .forget_versions(request)
                    .await
                    .unwrap()
                    .into_inner()
                    .decode_response()
                    .unwrap();
                response.decode::<op::ForgetVersions>().unwrap().outcomes
            }
        }

        fn minutes_from_now(minutes: i64) -> Timestamp {
            let millis = Timestamp::now().as_millis().cast_signed() + minutes * 60_000;
            Timestamp::from_millis(millis.cast_unsigned()).unwrap()
        }

        #[tokio::test]
        async fn a_version_signed_before_a_forget_is_refused_and_the_forget_itself_runs() {
            let fixture = enforced("ployzd-forgotten-version").await;
            let approved = reaching(PINNED);
            let older = fixture.version_at(&approved, minutes_from_now(-1), false);
            let forget = fixture.version_at(&approved, Timestamp::now(), true);
            let seen = requests(&fixture.fake).len();

            deploy_ensure(
                &fixture.service,
                new_want("service_container", "k1", &approved),
                Some(&older),
            )
            .await
            .unwrap();
            assert!(matches!(
                fixture.forget(&forget).await.as_slice(),
                [ployz_core::ForgetOutcome::Raised { .. }]
            ));
            // The floor outlives the daemon, and holds on a Server the older one never ran on.
            let restarted = fixture.restarted();
            for (service, key) in [(&fixture.service, "k2"), (&restarted, "k3")] {
                deploy_refused(
                    deploy_ensure(
                        service,
                        new_want("service_container", key, &approved),
                        Some(&older),
                    )
                    .await,
                    "older versions were forgotten",
                );
            }
            deploy_ensure(
                &restarted,
                new_want("service_container", "k4", &approved),
                Some(&forget),
            )
            .await
            .unwrap();
            assert_eq!(creates(&fixture.fake, seen), 2);
            std::fs::remove_dir_all(&fixture.data_dir).unwrap();
        }

        #[tokio::test]
        async fn a_deploy_marked_to_forget_raises_the_floor_before_the_forget_call_arrives() {
            let fixture = enforced("ployzd-forget-on-deploy").await;
            let approved = reaching(PINNED);
            let older = fixture.version_at(&approved, minutes_from_now(-1), false);
            let forget = fixture.version_at(&approved, Timestamp::now(), true);

            deploy_ensure(
                &fixture.service,
                new_want("service_container", "k1", &approved),
                Some(&forget),
            )
            .await
            .unwrap();
            deploy_refused(
                deploy_ensure(
                    &fixture.service,
                    new_want("service_container", "k2", &approved),
                    Some(&older),
                )
                .await,
                "older versions were forgotten",
            );
            std::fs::remove_dir_all(&fixture.data_dir).unwrap();
        }

        /// A creation at Full access would hide that the forget it carried was refused.
        #[tokio::test]
        async fn a_full_creation_whose_forget_is_refused_creates_nothing() {
            let fixture = enforced("ployzd-full-forget-refused").await;
            let approved = reaching(PINNED);
            let ahead = fixture.version_at(&approved, minutes_from_now(11), true);
            let seen = requests(&fixture.fake).len();

            deploy_refused(
                deploy_versions(
                    &fixture.service,
                    new_want("service_container", "k1", &approved),
                    &[ahead],
                    false,
                )
                .await,
                "ahead of this server's clock",
            );
            assert_eq!(creates(&fixture.fake, seen), 0);
            std::fs::remove_dir_all(&fixture.data_dir).unwrap();
        }

        /// A removed Device's old forget, still in the Config Store, never blocks a Full
        /// creation.
        #[tokio::test]
        async fn a_full_creation_beside_a_forget_no_trusted_key_signed_creates() {
            let fixture = enforced("ployzd-full-stranger-forget").await;
            let approved = reaching(PINNED);
            let stranger = Signer::from_seed(&[42; 32]);
            let mut body = fixture
                .version_at(&approved, Timestamp::now(), true)
                .open()
                .unwrap();
            body.signer = ployz_core::authority::SignerKey::Device(stranger.public().into());
            let forget = Signed::sign(&body, &stranger).unwrap();
            let seen = requests(&fixture.fake).len();

            deploy_versions(
                &fixture.as_device(),
                new_want("service_container", "k1", &approved),
                &[forget],
                false,
            )
            .await
            .unwrap();
            assert_eq!(creates(&fixture.fake, seen), 1);
            std::fs::remove_dir_all(&fixture.data_dir).unwrap();
        }

        #[tokio::test]
        async fn a_version_signed_ahead_never_hides_one_the_same_key_signed_on_time() {
            let fixture = enforced("ployzd-ahead-beside-honest").await;
            let approved = reaching(PINNED);
            let honest = fixture.version_at(&approved, Timestamp::now(), false);
            let ahead = fixture.version_at(&approved, minutes_from_now(11), false);

            deploy_versions(
                &fixture.service,
                new_want("service_container", "k1", &approved),
                &[honest, ahead],
                true,
            )
            .await
            .unwrap();
            std::fs::remove_dir_all(&fixture.data_dir).unwrap();
        }

        /// Floors are kept by Cluster, so a Server that can't read its Sealing Key file
        /// refuses an Operator's start rather than read no floor.
        #[tokio::test]
        async fn an_operator_start_is_refused_while_the_sealing_key_file_is_unreadable() {
            let fixture = enforced("ployzd-floor-without-key").await;
            let service = &fixture.service;
            let approved = reaching(PINNED);
            let older = fixture.version_at(&approved, minutes_from_now(-1), false);
            let created = deploy_ensure(
                service,
                new_want("service_container", "k1", &approved),
                Some(&older),
            )
            .await
            .unwrap();
            let id = present(&created).container_id;
            let stopped = json!({"state":"stopped", "container":{"id":id}, "drain":0});
            deploy_ensure(service, stopped, None).await.unwrap();
            let forget = fixture.version_at(&approved, Timestamp::now(), true);
            assert!(matches!(
                fixture.forget(&forget).await.as_slice(),
                [ployz_core::ForgetOutcome::Raised { .. }]
            ));

            std::fs::write(fixture.data_dir.join("sealing.key"), b"bad").unwrap();
            deploy_refused(
                deploy_ensure(service, started(&id), None).await,
                "can't check the deploy's approval",
            );
            std::fs::remove_dir_all(&fixture.data_dir).unwrap();
        }

        #[tokio::test]
        async fn a_forget_signed_eleven_minutes_ahead_is_refused_and_leaves_the_floor() {
            let fixture = enforced("ployzd-forget-ahead").await;
            let approved = reaching(PINNED);
            let ahead = fixture.version_at(&approved, minutes_from_now(11), true);

            match fixture.forget(&ahead).await.as_slice() {
                [ployz_core::ForgetOutcome::Refused { reason }] => {
                    assert!(reason.contains("ahead of this server's clock"), "{reason}");
                }
                other => panic!("a forget past the guard was taken: {other:?}"),
            }
            deploy_ensure(
                &fixture.service,
                new_want("service_container", "k1", &approved),
                Some(&fixture.version(&approved)),
            )
            .await
            .unwrap();
            std::fs::remove_dir_all(&fixture.data_dir).unwrap();
        }

        async fn deploy_ensure(
            service: &MachineService,
            want: Value,
            version: Option<&Signed<ServiceVersion>>,
        ) -> Result<EnsuredContainer, Status> {
            let versions = version.map_or(&[][..], std::slice::from_ref);
            deploy_versions(service, want, versions, true).await
        }

        /// Ensure `want` with `versions`, as an Operator or as a Full caller.
        #[expect(clippy::indexing_slicing, reason = "JSON fixture")]
        async fn deploy_versions(
            service: &MachineService,
            want: Value,
            versions: &[Signed<ServiceVersion>],
            operator: bool,
        ) -> Result<EnsuredContainer, Status> {
            let mut body = json!({"want": want});
            if !versions.is_empty() {
                body["versions"] = json!(versions);
            }
            let request = Request::new(
                op::EnsureContainer::into_request(serde_json::from_value(body).unwrap())
                    .encode()
                    .unwrap(),
            );
            let response = service
                .ensure_container(as_operator(request, operator))
                .answered()
                .await?
                .into_inner()
                .decode_response()
                .unwrap();
            Ok(response.decode::<op::EnsureContainer>().unwrap())
        }

        #[track_caller]
        #[expect(clippy::indexing_slicing, reason = "JSON fixture assertions")]
        fn deploy_refused(result: Result<EnsuredContainer, Status>, reason: &str) {
            let status = result.expect_err("the creation must be refused");
            assert_eq!(
                status.code(),
                Code::PermissionDenied,
                "{}",
                status.message()
            );
            assert!(status.message().contains(reason), "{}", status.message());
            assert_eq!(
                status_details(status.details()).unwrap()["capability"],
                json!(SIGNED_VERSION_CAPABILITY)
            );
        }

        fn new_want(kind: &str, key: &str, spec: &Value) -> Value {
            json!({"state":"running", "rotation":"pending", "container":{"new":{
                "slot":{"namespace":"app", "service":spec["name"], "kind":kind, "creation_key":key},
                "resolved_spec":spec, "gen":1}}})
        }

        fn creates(fake: &ployzd_core::docker::test_support::FakeDocker, since: usize) -> usize {
            ends_with(
                &requests_since(fake, since),
                Method::POST,
                "/containers/create",
            )
            .count()
        }

        /// A pinned image on a registry at a public address. A Machine pulls the image of
        /// a creation nothing signed itself, and only from such an address.
        const PUBLIC: &str =
            "8.8.8.8/api@sha256:00000000000000000000000000000000000000000000000000000000000000bb";

        fn pulls(fake: &ployzd_core::docker::test_support::FakeDocker, since: usize) -> usize {
            ends_with(&requests_since(fake, since), Method::POST, "/images/create").count()
        }

        /// `image`'s spec, privileged, so it reaches its Machine.
        fn reaching(image: &str) -> Value {
            let mut spec = spec(image);
            *spec
                .pointer_mut("/container/privileged")
                .expect("the fixture names privileged") = json!(true);
            spec
        }

        #[tokio::test]
        #[expect(clippy::indexing_slicing, reason = "JSON fixture")]
        async fn an_operator_spec_is_refused_with_no_signature() {
            let fixture = enforced("ployzd-data-spec").await;
            let service = &fixture.service;
            let cluster = ployzd_core::sealed_env::test_support::Cluster::new();
            let mut sealed = spec(PUBLIC);
            sealed["container"]["environment"] = json!({
                "TOKEN": ployz_core::EnvValue::Sealed(cluster.seal(
                    "TOKEN",
                    ployz_core::SealedScope::Shared,
                    "t0ken",
                )),
            });
            let volume = spec_with(
                PUBLIC,
                vec![ployzd_core::docker::test_support::provisioned_source(
                    "data",
                    1_073_741_824,
                )],
            );
            let seen = requests(&fixture.fake).len();

            let mut login = new_want("service_container", "k1", &spec(PUBLIC));
            login["container"]["new"]["registry_auth"] = json!({"password": "p"});
            let mut prepared = new_want("service_container", "k1", &spec(PUBLIC));
            prepared["container"]["new"]["image_prepared"] = json!(true);
            for want in [
                new_want("service_container", "k1", &spec(PUBLIC)),
                prepared,
                new_want("service_container", "k1", &sealed),
                new_want("service_container", "k1", &volume),
                new_want("service_container", "k1", &reaching(PUBLIC)),
                login,
            ] {
                deploy_refused(
                    deploy_ensure(service, want, None).await,
                    "Nothing signed this deploy",
                );
            }
            assert_eq!(creates(&fixture.fake, seen), 0, "nothing reached Docker");
            assert_eq!(pulls(&fixture.fake, seen), 0, "nothing reached Docker");
            std::fs::remove_dir_all(fixture.data_dir).unwrap();
        }

        #[tokio::test]
        async fn a_signed_spec_runs_for_an_operator_only_with_its_version_until_the_device_is_removed()
         {
            let fixture = enforced("ployzd-signed-spec").await;
            let service = &fixture.service;
            let approved = reaching(PINNED);
            let signed = fixture.version(&approved);
            let seen = requests(&fixture.fake).len();

            deploy_refused(
                deploy_ensure(
                    service,
                    new_want("service_container", "k1", &reaching(PUBLIC)),
                    Some(&signed),
                )
                .await,
                "settings differ from what the device approved",
            );
            let tagged = reaching("example.test/api:1");
            deploy_refused(
                deploy_ensure(
                    service,
                    new_want("service_container", "k1", &tagged),
                    Some(&fixture.version(&tagged)),
                )
                .await,
                "runs only images pinned by digest",
            );
            assert_eq!(creates(&fixture.fake, seen), 0, "nothing reached Docker");

            // A scale and a restarted daemon each carry the version again.
            let restarted = fixture.restarted();
            for (service, key) in [(service, "k1"), (service, "k2"), (&restarted, "k3")] {
                deploy_ensure(
                    service,
                    new_want("service_container", key, &approved),
                    Some(&signed),
                )
                .await
                .unwrap();
            }
            assert_eq!(creates(&fixture.fake, seen), 3);
            // What it admitted before admits nothing more: no Server keeps a version.
            for service in [service, &restarted] {
                deploy_refused(
                    deploy_ensure(
                        service,
                        new_want("service_container", "k4", &approved),
                        None,
                    )
                    .await,
                    "Nothing signed this deploy",
                );
            }

            let code = DeviceKey::from(fixture.signer.public()).code();
            fixture
                .store
                .mutate(move |store| {
                    store
                        .remove_by_code(&ployzd_core::machine::KeyChangeHeld::for_test(), code)
                        .unwrap();
                })
                .await
                .unwrap();
            deploy_refused(
                deploy_ensure(
                    service,
                    new_want("service_container", "k5", &approved),
                    Some(&signed),
                )
                .await,
                "doesn't trust the key that approved",
            );
            std::fs::remove_dir_all(fixture.data_dir).unwrap();
        }

        /// A Full caller, such as `ployz deploy` over SSH, that carries a Device's version
        /// keeps that Device behind the Container, so an Operator start stops once it is
        /// removed, as for a Container an Operator created.
        #[tokio::test]
        async fn a_full_creation_that_carries_a_version_starts_for_an_operator_only_while_its_signer_is_trusted()
         {
            let fixture = enforced("ployzd-full-signed-spec").await;
            let service = &fixture.service;
            let approved = reaching(PINNED);
            let created = ensure(
                service,
                json!({
                    "want": new_want("service_container", "k1", &approved),
                    "versions": [fixture.version(&approved)],
                }),
            )
            .await;
            let id = present(&created).container_id;
            let stopped = json!({"state":"stopped", "container":{"id":id}, "drain":0});
            deploy_ensure(service, stopped.clone(), None).await.unwrap();
            deploy_ensure(service, started(&id), None).await.unwrap();

            let code = DeviceKey::from(fixture.signer.public()).code();
            fixture
                .store
                .mutate(move |store| {
                    store
                        .remove_by_code(&ployzd_core::machine::KeyChangeHeld::for_test(), code)
                        .unwrap();
                })
                .await
                .unwrap();
            deploy_ensure(service, stopped, None).await.unwrap();
            deploy_refused(
                deploy_ensure(service, started(&id), None).await,
                "was rotated or removed",
            );
            std::fs::remove_dir_all(fixture.data_dir).unwrap();
        }

        #[tokio::test]
        async fn a_device_removed_after_its_call_arrived_creates_nothing_on_its_own_connection() {
            let fixture = enforced("ployzd-device-connection-spec").await;
            let pinned = reaching(PINNED);
            let device = DeviceKey::from(fixture.signer.public());
            let direct = fixture.as_device();

            ensure(&direct, run_new("k1", pinned.clone())).await;
            fixture
                .store
                .mutate(move |store| {
                    store
                        .remove_by_code(
                            &ployzd_core::machine::KeyChangeHeld::for_test(),
                            device.code(),
                        )
                        .unwrap();
                })
                .await
                .unwrap();
            // A call the Device sent before it was removed is answered as a removed key's.
            let late = direct
                .ensure_container(Request::new(
                    op::EnsureContainer::into_request(
                        serde_json::from_value(run_new("k3", pinned.clone())).unwrap(),
                    )
                    .encode()
                    .unwrap(),
                ))
                .answered()
                .await;
            assert_eq!(late.unwrap_err().code(), Code::Unauthenticated);
            std::fs::remove_dir_all(fixture.data_dir).unwrap();
        }

        #[tokio::test]
        #[expect(clippy::indexing_slicing, reason = "JSON fixture")]
        async fn full_local_access_refuses_a_spec_no_key_can_sign() {
            let fixture = enforced("ployzd-unsignable-spec").await;
            // A negative number, Docker's "no limit", has no place in a signed body.
            let mut unlimited = spec(PINNED);
            unlimited["container"]["resources"]["ulimits"] =
                json!({"nofile": {"soft": -1, "hard": -1}});

            let seen = requests(&fixture.fake).len();
            let want = new_want("service_container", "k1", &unlimited);
            deploy_refused(
                deploy_versions(&fixture.service, want, &[], false).await,
                "Nothing signed this deploy",
            );
            assert_eq!(pulls(&fixture.fake, seen), 0);
            assert_eq!(creates(&fixture.fake, seen), 0);
            std::fs::remove_dir_all(fixture.data_dir).unwrap();
        }

        #[tokio::test]
        async fn a_signed_hook_never_starts_again_but_adopts_a_resent_one() {
            let fixture = enforced("ployzd-deploy-hook-start").await;
            let approved = spec(PINNED);
            let signed = fixture.version(&approved);
            let hook = deploy_ensure(
                &fixture.service,
                new_want("pre_deploy_hook", "h1", &approved),
                Some(&signed),
            )
            .await
            .unwrap();
            let hook = present(&hook).container_id;
            let seen = requests(&fixture.fake).len();
            // A reply lost on the way back: the same slot again adopts the hook that ran.
            for service in [&fixture.service, &fixture.restarted()] {
                let again = deploy_ensure(
                    service,
                    new_want("pre_deploy_hook", "h1", &approved),
                    Some(&signed),
                )
                .await
                .unwrap();
                assert_eq!(present(&again).container_id, hook);
            }
            assert_eq!(creates(&fixture.fake, seen), 0);
            deploy_refused(
                deploy_ensure(&fixture.service, started(&hook), Some(&signed)).await,
                "already ran its pre-deploy command",
            );
            assert_eq!(
                ends_with(&requests_since(&fixture.fake, seen), Method::POST, "/start").count(),
                0
            );
            std::fs::remove_dir_all(fixture.data_dir).unwrap();
        }
    }
}

mod read_live_routes {
    use std::collections::{BTreeMap, BTreeSet};
    use std::net::{IpAddr, SocketAddr};
    use std::path::Path;
    use std::sync::Arc;

    use super::*;
    use ployz_core::{
        Asked, ContainerId, LiveRoutesRead, Machine, QualifiedService, ReadLiveRoutesRequest,
        RouteQuestion, Routed, RpcError,
    };
    use ployz_decide::caddy_load::RouteEvidence;
    use ployzd_core::ingress::PublishedRoutes;
    use ployzd_core::live_routes::{LiveRoutes, Published, Waits};
    use ployzd_core::owners::{MachineView, ViewedMachines};
    use serde_json::json;
    use tokio::sync::watch;

    fn row(id: char, subnet: u8) -> Machine {
        serde_json::from_value(json!({
            "id": id.to_string().repeat(32),
            "name": format!("machine-{subnet}"),
            "subnet": format!("10.210.{subnet}.0/24"),
            "labels": {}, "accepts_builds": true, "accepts_services": true, "accepts_ingress": true,
            "public_key": ployzd_core::network::WireGuardPrivateKey::from_bytes([subnet; 32]).public_key(),
            "waypost_key": vec![subnet; 32],
            "advertised_endpoints": [format!("192.0.2.{subnet}:51820")],
        }))
        .unwrap()
    }

    fn enrolled(dir: &Path) -> LocalMachineStore {
        let mut local = LocalMachineStore::open(dir.join(MachineId::random().as_str())).unwrap();
        local
            .enroll(ployz_core::EnrollRequest {
                role: ployz_core::EnrollAs::Founder {
                    initial_policy: Default::default(),
                    name: ployz_core::MachineName::parse("local").unwrap(),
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
        local
    }

    pub(super) fn serve(dir: &Path, rows: &[Machine]) -> MachineService {
        let mut local = enrolled(dir);
        let mut machines = rows.to_vec();
        machines.push(local.record().machine().unwrap().clone());
        local.set_assignments_for_test(machines.clone());
        MachineService::new(RecordOwner::spawn(local).unwrap()).with_machines(MachineView::fixed(
            ViewedMachines::new(machines, Vec::new()),
        ))
    }

    fn api() -> QualifiedService {
        QualifiedService::parse("app/api").unwrap()
    }

    fn reading(
        mut service: MachineService,
        answering: BTreeMap<SocketAddr, (MachineId, watch::Receiver<PublishedRoutes>)>,
    ) -> MachineService {
        let live = LiveRoutes::new(
            service.local().record().id(),
            service.published_routes.clone(),
            Arc::new(Published(answering)),
        );
        service.local = service.local.clone().with_route_waits(Waits::new(live));
        service
    }

    async fn read(service: &MachineService) -> Result<LiveRoutesRead, RpcError> {
        let request = op::ReadLiveRoutes::into_request(ReadLiveRoutesRequest {
            questions: vec![RouteQuestion {
                token: None,
                service: api(),
                asked: Asked::Every,
                satisfied: BTreeSet::new(),
                budget_ms: 5_000,
                proxies: BTreeSet::new(),
            }],
            within_ms: 5_000,
        });
        let response = service
            .read_live_routes(Request::new(request.encode().unwrap()))
            .await
            .unwrap()
            .into_inner()
            .decode_response()
            .unwrap();
        if let ployz_core::RpcResponseBody::Error(error) = &response.body {
            return Err(error.clone());
        }
        Ok(response.decode::<op::ReadLiveRoutes>().unwrap())
    }

    #[tokio::test]
    async fn certificate_changes_are_refused_before_reaching_docker() {
        use ployz_core::{
            CertificateHost, CertificateMaterialChange, PublishCertificateMaterialRequest,
        };

        let (data_dir, _store, service, fake) = fake_docker_service("ployzd-publication").await;
        let request =
            op::PublishCertificateMaterial::into_request(PublishCertificateMaterialRequest {
                hostname: CertificateHost::parse("api.example.com").unwrap(),
                change: CertificateMaterialChange::Clear,
            });
        assert_unavailable(
            service
                .publish_certificate_material(Request::new(request.encode().unwrap()))
                .await
                .unwrap(),
        );
        assert!(fake.requests.lock().unwrap().is_empty());
        std::fs::remove_dir_all(data_dir).unwrap();
    }

    #[tokio::test]
    async fn without_a_publisher_routes_are_unavailable_even_with_route_waits() {
        let dir = tempfile::tempdir().unwrap();
        let service = reading(serve(dir.path(), &[]), BTreeMap::new());
        assert_eq!(
            read(&service).await.unwrap_err().code,
            RpcErrorCode::Unavailable
        );
        let addresses =
            op::ReadRoutedAddresses::into_request(ployz_core::ReadRoutedAddressesRequest {});
        assert_unavailable(
            service
                .read_routed_addresses(Request::new(addresses.encode().unwrap()))
                .await
                .unwrap(),
        );
        let copies = op::ReadRoutedCopies::into_request(ployz_core::ReadRoutedCopiesRequest {
            asked: BTreeMap::from([(api(), Asked::Every)]),
            wait_for_change_ms: None,
            after_revision: None,
        });
        assert_unavailable(
            service
                .read_routed_copies(Request::new(copies.encode().unwrap()))
                .await
                .unwrap(),
        );
    }

    #[tokio::test]
    async fn a_batch_read_without_route_waits_is_unavailable() {
        let dir = tempfile::tempdir().unwrap();
        let (_publisher, published_routes) = watch::channel(PublishedRoutes::default());
        let service = MachineService {
            published_routes: published_routes.into(),
            ..serve(dir.path(), &[])
        };
        assert_eq!(
            read(&service).await.unwrap_err().code,
            RpcErrorCode::Unavailable
        );
    }

    #[tokio::test]
    async fn each_listed_machine_answers_from_its_own_proxy() {
        let dir = std::env::temp_dir().join(format!("ployzd-routes-{}", MachineId::random()));
        std::fs::create_dir_all(&dir).unwrap();
        let (first, second) = (row('1', 11), row('2', 12));
        let (_publisher, published_routes) = watch::channel(PublishedRoutes::default());
        let service = MachineService {
            published_routes: published_routes.into(),
            ..serve(&dir, &[first.clone(), second.clone()])
        };
        let third = service.local().record().machine().unwrap().clone();
        let web = QualifiedService::parse("app/web").unwrap();
        let (routed, other) = (
            ContainerId::parse("a".repeat(64)).unwrap(),
            ContainerId::parse("b".repeat(64)).unwrap(),
        );
        let published = |routes: BTreeMap<QualifiedService, BTreeSet<ContainerId>>| {
            watch::channel(PublishedRoutes {
                evidence: RouteEvidence::settled(&routes),
                ..PublishedRoutes::default()
            })
            .1
        };
        let at = |machine: &Machine| {
            SocketAddr::new(
                IpAddr::V6(machine.management_address().0),
                ployzd_core::network::MACHINE_API_PORT,
            )
        };
        let service = reading(
            service,
            BTreeMap::from([
                (
                    at(&first),
                    (
                        first.id,
                        published(BTreeMap::from([
                            (api(), BTreeSet::from([routed])),
                            (web.clone(), BTreeSet::from([other])),
                        ])),
                    ),
                ),
                (
                    at(&second),
                    (
                        second.id,
                        published(BTreeMap::from([(web, BTreeSet::from([other]))])),
                    ),
                ),
            ]),
        );

        let read = read(&service).await.unwrap().read(0).unwrap();

        assert_eq!(
            read.routes,
            BTreeMap::from([
                (first.id, Some(BTreeMap::from([(routed, Routed::In)]))),
                (second.id, Some(BTreeMap::new())),
                (third.id, None),
            ]),
            "a proxy that can't bound what it serves is unknown, not empty: {read:?}"
        );
        assert!(read.complete, "{read:?}");
        std::fs::remove_dir_all(dir).ok();
    }
}

async fn select_endpoint(
    service: &MachineService,
    peer: MachineId,
) -> Result<ployz_core::EndpointSelected, ployz_core::RpcError> {
    let response = service
        .select_endpoint(Request::new(
            op::SelectEndpoint::into_request(ployz_core::SelectEndpointRequest {
                peer,
                endpoint: ployz_core::SelectedEndpoint("198.51.100.7:51820".parse().unwrap()),
            })
            .encode()
            .unwrap(),
        ))
        .await
        .unwrap()
        .into_inner()
        .decode_response()
        .unwrap();
    if let RpcResponseBody::EndpointSelected(selected) = response.body {
        return Ok(selected);
    }
    let RpcResponseBody::Error(error) = response.body else {
        panic!("unexpected response {:?}", response.body);
    };
    Err(error)
}

#[tokio::test]
async fn an_operator_endpoint_reaches_this_machines_wireguard_and_never_names_itself() {
    let data_dir =
        std::env::temp_dir().join(format!("ployzd-select-endpoint-{}", MachineId::random()));
    let store = RecordOwner::spawn(LocalMachineStore::open(&data_dir).unwrap()).unwrap();
    let own_id = store.record().id();
    let without_mesh = MachineService::new(store.clone());
    assert_eq!(
        select_endpoint(&without_mesh, MachineId::random())
            .await
            .unwrap_err()
            .code,
        RpcErrorCode::Unavailable
    );

    let (chooser, mut choices) = tokio::sync::mpsc::channel(1);
    let mut service = MachineService::new(store);
    service.endpoint_chooser = Some(chooser);
    let known = MachineId::random();
    let plane = tokio::spawn(async move {
        let mut taken = Vec::new();
        while let Some(choice) = choices.recv().await {
            let ployzd_core::network::EndpointChoice {
                peer,
                endpoint,
                applied,
            } = choice;
            let outcome = if peer == known {
                taken.push((peer, endpoint));
                Ok(())
            } else {
                Err(ployzd_core::network::ChoiceRefused::UnknownPeer(peer))
            };
            applied.send(outcome).unwrap();
        }
        taken
    });

    assert_eq!(
        select_endpoint(&service, own_id).await.unwrap_err().code,
        RpcErrorCode::InvalidArgument
    );
    let selected = select_endpoint(&service, known).await.unwrap();
    assert_eq!(selected.peer, known);
    assert_eq!(
        select_endpoint(&service, MachineId::random())
            .await
            .unwrap_err()
            .code,
        RpcErrorCode::NotFound
    );
    drop(service);
    assert_eq!(plane.await.unwrap(), [(known, selected.endpoint)]);
    std::fs::remove_dir_all(data_dir).ok();
}

mod read_routed_addresses {
    use ployz_core::{
        ContainerAddress, QualifiedService, ReadRoutedAddressesRequest, RoutedAddresses,
    };
    use tokio::sync::watch;

    use super::*;
    use ployzd_core::ingress::PublishedRoutes;

    pub(super) fn service() -> MachineService {
        let dir = std::env::temp_dir().join(format!("ployzd-routed-{}", MachineId::random()));
        let store = RecordOwner::spawn(LocalMachineStore::open(&dir).unwrap()).unwrap();
        MachineService::new(store)
    }

    async fn read(service: &MachineService) -> RoutedAddresses {
        let request = op::ReadRoutedAddresses::into_request(ReadRoutedAddressesRequest {});
        service
            .read_routed_addresses(Request::new(request.encode().unwrap()))
            .await
            .unwrap()
            .into_inner()
            .decode_response()
            .unwrap()
            .decode::<op::ReadRoutedAddresses>()
            .unwrap()
    }

    #[tokio::test]
    async fn read_answers_the_addresses_the_proxy_last_applied() {
        let web = QualifiedService::parse("app/web").unwrap();
        let copy = ContainerId::parse("a".repeat(64)).unwrap();
        let (publishes, published) = watch::channel(PublishedRoutes::default());
        let service = MachineService {
            published_routes: published.into(),
            ..service()
        };
        let routed = |octet: u8| {
            BTreeMap::from([(
                web.clone(),
                BTreeMap::from([(copy, ContainerAddress([10, 210, 2, octet].into()))]),
            )])
        };
        for octet in [2, 3] {
            publishes.send_modify(|published| published.addresses = Some(routed(octet)));
        }

        assert_eq!(read(&service).await.routes, Some(routed(3)));
    }
}

mod read_routed_copies {
    use std::time::Duration;

    use ployz_core::{QualifiedService, ReadRoutedCopiesRequest, Routed, RoutedCopies};
    use ployz_decide::caddy_load::RouteEvidence;
    use tokio::sync::watch;

    use super::*;
    use ployzd_core::ingress::PublishedRoutes;

    async fn read(
        service: &MachineService,
        asked: BTreeMap<QualifiedService, BTreeSet<ContainerId>>,
    ) -> RoutedCopies {
        read_with_wait(service, asked, None, None).await
    }

    async fn read_with_wait(
        service: &MachineService,
        asked: BTreeMap<QualifiedService, BTreeSet<ContainerId>>,
        wait_for_change_ms: Option<u64>,
        after_revision: Option<u64>,
    ) -> RoutedCopies {
        let asked = asked
            .into_iter()
            .map(|(service, copies)| (service, ployz_core::Asked::Copies(copies)))
            .collect();
        let request = op::ReadRoutedCopies::into_request(ReadRoutedCopiesRequest {
            asked,
            wait_for_change_ms,
            after_revision,
        });
        service
            .read_routed_copies(Request::new(request.encode().unwrap()))
            .await
            .unwrap()
            .into_inner()
            .decode_response()
            .unwrap()
            .decode::<op::ReadRoutedCopies>()
            .unwrap()
    }

    #[tokio::test]
    async fn a_proxy_answers_from_what_it_applied_and_says_who_it_is() {
        let web = QualifiedService::parse("app/web").unwrap();
        let [old, new, other] = ["a", "b", "c"].map(|c| ContainerId::parse(c.repeat(64)).unwrap());
        let asked = BTreeMap::from([(web.clone(), BTreeSet::from([old, new, other]))]);
        let (publishes, published) = watch::channel(PublishedRoutes::default());
        let service = MachineService {
            published_routes: published.into(),
            ..super::read_routed_addresses::service()
        };
        let machine = service.local.record().id();

        let answer = read(&service, asked.clone()).await;
        assert_eq!(answer.machine, machine);
        assert_eq!(
            answer.routes, None,
            "before its first confirmed load a proxy says it doesn't know, never that it routes nothing"
        );
        assert_eq!(answer.revision, Some(0));

        let applied = BTreeMap::from([(web.clone(), BTreeSet::from([old]))]);
        publishes.send_modify(|published| {
            published.evidence = RouteEvidence::settled(&applied)
                .widened(&BTreeMap::from([(web.clone(), BTreeSet::from([old, new]))]));
        });
        assert_eq!(
            read(&service, asked).await.routes,
            Some(BTreeMap::from([(
                web,
                BTreeMap::from([(old, Routed::In), (new, Routed::PossiblyIn)])
            )])),
            "a load in doubt leaves the new copy possibly in, and an asked copy no config routes out"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn long_poll_wakes_immediately_when_published_routes_update() {
        let web = QualifiedService::parse("app/web").unwrap();
        let new = ContainerId::parse("b".repeat(64)).unwrap();
        let asked = BTreeMap::from([(web.clone(), BTreeSet::from([new]))]);
        let (publishes, published) = watch::channel(PublishedRoutes::default());
        let service = MachineService {
            published_routes: published.into(),
            ..super::read_routed_addresses::service()
        };

        let first = read(&service, asked.clone()).await;
        assert_eq!(first.routes, None);
        assert_eq!(first.revision, Some(0));

        let start = tokio::time::Instant::now();
        let publisher = async {
            tokio::time::sleep(Duration::from_millis(25)).await;
            let applied = BTreeMap::from([(web.clone(), BTreeSet::from([new]))]);
            publishes.send_modify(|published| {
                published.evidence = RouteEvidence::settled(&applied);
                published.count += 1;
            });
        };
        let (updated, ()) = tokio::join!(
            read_with_wait(&service, asked.clone(), Some(1000), first.revision),
            publisher,
        );
        assert_eq!(
            tokio::time::Instant::now() - start,
            Duration::from_millis(25),
            "long-poll must wake when routes publish instead of waiting for the full timeout"
        );
        assert_eq!(updated.revision, Some(1));
        assert_eq!(
            updated.routes,
            Some(BTreeMap::from([(
                web.clone(),
                BTreeMap::from([(new, Routed::In)])
            )]))
        );

        let immediate_start = tokio::time::Instant::now();
        let already_newer = read_with_wait(&service, asked, Some(1000), first.revision).await;
        assert_eq!(
            tokio::time::Instant::now() - immediate_start,
            Duration::ZERO,
            "when the proxy already moved past after_revision it must answer immediately"
        );
        assert_eq!(already_newer.revision, Some(1));
    }

    #[test]
    fn read_routed_copies_request_without_wait_field_deserializes_compatibly() {
        let id = ContainerId::parse("a".repeat(64)).unwrap();
        let legacy: ReadRoutedCopiesRequest = serde_json::from_value(serde_json::json!({
            "asked": { "app/web": { "copies": [id] } }
        }))
        .unwrap();
        assert_eq!(legacy.wait_for_change_ms, None);
        assert_eq!(legacy.after_revision, None);
        let serialized = serde_json::to_value(&legacy).unwrap();
        assert!(serialized.get("wait_for_change_ms").is_none());
        assert!(serialized.get("after_revision").is_none());
    }
}

mod cluster_name {
    use ployz_core::{
        ClusterName, ClusterNamed, OpaquePayload, ReadClusterNameRequest, Rpc, RpcResponse,
        SetClusterNameRequest,
    };
    use tonic::Response;

    use super::*;

    fn named<R: Rpc<Response = ClusterNamed>>(response: Response<OpaquePayload>) -> ClusterNamed {
        response
            .into_inner()
            .decode_response()
            .unwrap()
            .decode::<R>()
            .unwrap()
    }

    async fn read(service: &MachineService) -> ClusterNamed {
        let request = op::ReadClusterName::into_request(ReadClusterNameRequest {});
        named::<op::ReadClusterName>(
            service
                .read_cluster_name(Request::new(request.encode().unwrap()))
                .await
                .unwrap(),
        )
    }

    #[tokio::test]
    async fn a_refused_write_leaves_the_cluster_unnamed_and_a_signed_name_reads_back() {
        let dir = tempfile::tempdir().unwrap();
        let service = super::read_live_routes::serve(dir.path(), &[]);
        assert_eq!(read(&service).await.name, None);
        let mut request = op::SetClusterName::into_request(SetClusterNameRequest {
            name: ClusterName::parse("acme").unwrap(),
        });
        request.protocol_major = 1;
        let error = service
            .set_cluster_name(Request::new(request.encode().unwrap()))
            .await
            .unwrap_err();
        assert_eq!(error.code(), Code::InvalidArgument);
        request.protocol_major = ployz_core::PROTOCOL_MAJOR;
        let response = service
            .set_cluster_name(Request::new(request.encode().unwrap()))
            .await
            .unwrap();
        let acme = Some(ClusterName::parse("acme").unwrap());
        assert_eq!(named::<op::SetClusterName>(response).name, acme);
        assert_eq!(read(&service).await.name, acme);
    }

    #[tokio::test]
    async fn a_machine_outside_a_cluster_refuses_the_name() {
        let dir = std::env::temp_dir().join(format!("ployzd-name-{}", MachineId::random()));
        let store = RecordOwner::spawn(LocalMachineStore::open(&dir).unwrap()).unwrap();
        let service = MachineService::new(store);
        let request = op::SetClusterName::into_request(SetClusterNameRequest {
            name: ClusterName::parse("acme").unwrap(),
        });
        let response: RpcResponse = service
            .set_cluster_name(Request::new(request.encode().unwrap()))
            .await
            .unwrap()
            .into_inner()
            .decode_response()
            .unwrap();
        let ployz_core::RpcResponseBody::Error(error) = response.body else {
            panic!("expected a refusal, got {response:?}");
        };
        assert_eq!(error.code, RpcErrorCode::Unavailable);
        std::fs::remove_dir_all(dir).ok();
    }
}

mod cluster_doors {
    use ployz_core::{
        ClusterDoorsDeclared, IngressDoors, ListMachinesRequest, ListedProjection, RpcResponse,
        RpcResponseBody, SetClusterDoorsRequest,
    };

    use super::*;

    /// The Doors a joiner's enrollment snapshot carries.
    async fn enrolled(service: &MachineService) -> Option<IngressDoors> {
        let request = ListMachinesRequest::projected(ListedProjection::Doors);
        let listed = service.local().list_machines(None, request).await.unwrap();
        listed.enrollment.unwrap().doors
    }

    async fn declare(service: &MachineService, doors: IngressDoors) -> RpcResponse {
        let request = op::SetClusterDoors::into_request(SetClusterDoorsRequest { doors });
        service
            .set_cluster_doors(Request::new(request.encode().unwrap()))
            .await
            .unwrap()
            .into_inner()
            .decode_response()
            .unwrap()
    }

    #[tokio::test]
    async fn a_declaration_reaches_enrollment_and_an_explicit_empty_set_stays_declared() {
        let dir = std::env::temp_dir().join(format!("ployzd-doors-{}", MachineId::random()));
        std::fs::create_dir_all(&dir).unwrap();
        let service = super::read_live_routes::serve(&dir, &[]);
        assert_eq!(enrolled(&service).await, None);

        for doors in [IngressDoors::tunnel(), IngressDoors::closed()] {
            let response = declare(&service, doors.clone()).await;
            let shown = format!("{response:?}");
            let declared = response
                .decode::<op::SetClusterDoors>()
                .unwrap_or_else(|error| panic!("{error:?}: {shown}"));
            assert_eq!(
                declared,
                ClusterDoorsDeclared {
                    doors: doors.clone()
                }
            );
            assert_eq!(enrolled(&service).await, Some(doors));
        }
        std::fs::remove_dir_all(dir).ok();
    }

    #[tokio::test]
    async fn a_door_this_release_does_not_know_is_refused_and_nothing_is_declared() {
        let dir = std::env::temp_dir().join(format!("ployzd-doors-{}", MachineId::random()));
        std::fs::create_dir_all(&dir).unwrap();
        let service = super::read_live_routes::serve(&dir, &[]);
        let unknown: IngressDoors = serde_json::from_str(r#"["tunnel","warp"]"#).unwrap();

        let response = declare(&service, unknown).await;

        let RpcResponseBody::Error(error) = response.body else {
            panic!("expected a refusal, got {response:?}");
        };
        assert_eq!(error.code, RpcErrorCode::InvalidArgument);
        assert_eq!(
            error.details.get("capability"),
            Some(&serde_json::json!(ployz_core::SET_CLUSTER_DOORS_CAPABILITY))
        );
        assert_eq!(enrolled(&service).await, None);
        std::fs::remove_dir_all(dir).ok();
    }
}

#[test]
fn a_machine_database_out_of_room_answers_as_the_full_disk() {
    let full =
        rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_FULL), None);
    let error = ployzd_core::machine::LocalMachineError::Docker(
        ployzd_core::docker::Error::SpecStore(ployzd_core::docker::SpecStoreError::Sqlite(full)),
    );
    let answered = local_failure(error).expect("a full disk answers the call");
    let disk = answered
        .disk_full()
        .expect("the answer names the full disk");
    assert!(
        ployz_core::MachineLayout::production()
            .data_dir()
            .starts_with(&disk.dir),
        "{}",
        disk.dir
    );
}

#[tokio::test]
async fn served_capabilities_match_a_contract_with_every_group() {
    use ployz_core::{MachineRpc, op};

    let root = std::env::temp_dir().join(format!(
        "ployzd-served-capabilities-{}",
        ployz_core::MachineId::random()
    ));
    let store = RecordOwner::spawn(LocalMachineStore::open(root.join("data")).unwrap()).unwrap();
    let (containers, _) =
        ployzd_core::docker::test_support::fake_runtime_with(Default::default()).await;
    let contract = MachineService::new(store)
        .with_machines(ployzd_core::owners::MachineView::fixed(
            ployzd_core::owners::ViewedMachines::new(vec![], vec![]),
        ))
        .with_optional_containers(Some(containers))
        .describe_contract(tonic::Request::new(
            op::DescribeContract::into_request(ployz_core::DescribeContractRequest {})
                .encode()
                .unwrap(),
        ))
        .await
        .unwrap()
        .into_inner()
        .decode_response()
        .unwrap()
        .decode::<op::DescribeContract>()
        .unwrap();
    let _ = std::fs::remove_dir_all(root);

    let advertised: std::collections::BTreeSet<String> = contract
        .capabilities
        .iter()
        .map(|name| name.as_str().to_owned())
        .collect();
    assert_eq!(ployz_core::served_capabilities(), advertised);
}

#[tokio::test]
async fn a_machine_that_left_registers_no_build_grant_and_says_it_is_leaving() {
    use ployz_core::{
        EnrollAs, EnrollRequest, LeaveRequest, MachineName, MachineRpc as _, RpcResponseBody, op,
    };
    use ployzd_core::machine::LocalMachine;

    let dir = tempfile::tempdir().unwrap();
    let mut store = LocalMachineStore::open(dir.path()).unwrap();
    store
        .enroll(EnrollRequest {
            role: EnrollAs::Founder {
                initial_policy: Default::default(),
                name: MachineName::parse("local").unwrap(),
                cluster_network: "10.210.0.0/16".parse().unwrap(),
                public_ip: Some("203.0.113.10".parse().unwrap()),
                advertised_endpoints: vec![ployz_core::AdvertisedEndpoint(
                    "203.0.113.10:51820".parse().unwrap(),
                )],
                grant: None,
            },
            wireguard_mtu: None,
            pinned: ployz_core::PinnedAddresses::default(),
        })
        .unwrap();
    let owner = RecordOwner::spawn(store).unwrap();
    let (containers, _) =
        ployzd_core::docker::test_support::fake_runtime_with(Default::default()).await;
    let plugin = ployzd_core::storage::test_support::FakePlugin::default();
    for route in ["Storage.Demote", "Storage.Seal"] {
        plugin.reply(
            route,
            serde_json::json!({"Ok": {"demoted": [], "stuck": [], "failed": []}}),
        );
    }
    let (plugin, _plugin_server) = plugin.serve(dir.path());
    let local = LocalMachine::new(owner)
        .with_containers(Some(containers))
        .with_plugin(plugin);
    local.leave(LeaveRequest::default()).await.unwrap();

    let service = MachineService::over(local);
    let request = op::MintBuildGrant::into_request(ployz_core::MintBuildGrantRequest {
        repository: ployz_core::BuildGrantRepository::parse("ployz-build/web").unwrap(),
        holder: None,
        sealed: None,
        rule: None,
    })
    .encode()
    .unwrap();
    let response = service
        .mint_build_grant(tonic::Request::new(request))
        .await
        .unwrap()
        .into_inner()
        .decode_response()
        .unwrap();
    let RpcResponseBody::Error(error) = response.body else {
        panic!("a Machine that left mints nothing: {response:?}");
    };
    assert_eq!(error.code, RpcErrorCode::Conflict, "{error:?}");
    assert_eq!(
        error.departure().map(|departure| departure.server),
        Some(MachineName::parse("local").unwrap())
    );
}
