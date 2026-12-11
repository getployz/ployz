//! Machine-local Docker Volume observation and Ensure tests.

use std::{collections::BTreeMap, sync::atomic::Ordering};

use axum::http::Method;

use super::*;
use crate::docker::test_support::*;

#[tokio::test]
async fn duplicate_compatible_aliases_ensure_one_volume() {
    let (runtime, fake) = fake_runtime().await;
    let name = DockerVolumeName::parse("aliases").unwrap();
    let managed = spec_with_sources(vec![
        ployz_core::RawVolumeSource::Ordinary {
            name: name.clone(),
            driver: ployz_core::VolumeDriver::parse("local", BTreeMap::new()).unwrap(),
            labels: BTreeMap::new(),
            birth: None,
        }
        .admit()
        .expect("valid volume declaration"),
        ployz_core::RawVolumeSource::Ordinary {
            name: name.clone(),
            driver: ployz_core::VolumeDriver::parse("local", BTreeMap::new()).unwrap(),
            labels: BTreeMap::new(),
            birth: None,
        }
        .admit()
        .expect("valid volume declaration"),
    ]);

    runtime
        .volumes()
        .ensure_mounted_volumes(&MachineId::random(), &managed)
        .await
        .unwrap();
    assert_eq!(
        fake.requests
            .lock()
            .unwrap()
            .iter()
            .filter(|(method, path)| method == Method::POST && path.ends_with("/volumes/create"))
            .count(),
        1
    );

    fake.volumes.lock().unwrap().insert(
        name.to_string(),
        serde_json::json!({"Name":name,"Driver":"anything","Mountpoint":""}),
    );
    let external = spec_with_sources(vec![
        ployz_core::RawVolumeSource::External { name: name.clone() }
            .admit()
            .expect("valid volume declaration"),
        ployz_core::RawVolumeSource::External { name }
            .admit()
            .unwrap(),
    ]);
    runtime
        .volumes()
        .ensure_mounted_volumes(&MachineId::random(), &external)
        .await
        .unwrap();
}

#[tokio::test]
async fn storage_admission_rejects_unknown_and_stateless_before_mutation() {
    let (runtime, fake) = fake_runtime().await;
    let spec = spec_with_sources(vec![provisioned_source("guarded", 1_073_741_824)]);
    let namespace = ployz_core::Namespace::parse("app").unwrap();

    assert!(matches!(
        runtime
            .lifecycle()
            .create_with_admission(
                &machine(),
                container_request(
                    ployz_core::ContainerKind::ServiceContainer,
                    &namespace,
                    &spec,
                    std::future::ready(None),
                ),
            )
            .await,
        Err(Error::StorageUnobservable)
    ));
    assert!(matches!(
        runtime
            .lifecycle()
            .create_with_admission(
                &machine(),
                container_request(
                    ployz_core::ContainerKind::ServiceContainer,
                    &namespace,
                    &spec,
                    std::future::ready(Some(ployz_core::MachineStorageObservation::Stateless,)),
                ),
            )
            .await,
        Err(Error::ProvisionedStorageUnsupported)
    ));
    let requests = fake.requests.lock().unwrap();
    assert!(requests.iter().all(|(method, path)| {
        !path.contains("/images/")
            && !path.contains("/volumes/")
            && !(method == Method::POST && path.contains("/containers/"))
    }));
}

#[tokio::test]
async fn inventory_reads_provisioned_details_and_keeps_healthy_siblings() {
    let (runtime, fake) = fake_runtime().await;
    let machine_id = MachineId::random();

    let inventory = runtime.volumes().list_volumes(&machine_id).await.unwrap();

    assert_eq!(
        inventory
            .volumes
            .iter()
            .map(|volume| volume.id.name.as_str())
            .collect::<Vec<_>>(),
        ["plain", "healthy"]
    );
    assert_eq!(
        inventory
            .failures
            .iter()
            .map(|failure| failure.id.name.as_str())
            .collect::<Vec<_>>(),
        ["malformed", "unavailable", "mismatched"]
    );
    assert_eq!(
        inventory
            .incarnations
            .iter()
            .map(|entry| (entry.name.as_str(), entry.incarnation.to_string()))
            .collect::<Vec<_>>(),
        [("healthy", "zfs:7:1".to_owned())]
    );
    let requests = fake.requests.lock().unwrap();
    assert!(
        requests
            .iter()
            .any(|(method, path)| method == Method::GET && path.ends_with("/volumes/healthy"))
    );
    assert!(
        !requests
            .iter()
            .any(|(method, path)| method == Method::GET && path.ends_with("/volumes/plain"))
    );
}

/// The plugin's one answer for its Volumes stands in for Docker's Get of each; a Volume it
/// doesn't answer for is still inspected through Docker, failures and all.
#[tokio::test]
async fn inventory_reads_the_plugins_volumes_in_one_call_and_inspects_the_rest() {
    let (runtime, fake) = fake_runtime().await;
    let plugin = crate::storage::test_support::FakePlugin::default();
    let status = |guid: u64| serde_json::json!({"bound_bytes":2147483648_u64,"used_bytes":8192,"incarnation":format!("zfs:{guid}:2")});
    plugin.reply(
        crate::volume_copy::VOLUME_STATUSES_ROUTE,
        serde_json::json!({"Ok":[
            {"Name":"healthy","Mountpoint":"/var/lib/ployz-volumes/healthy","Status":status(9)},
            {"Name":"unavailable","Mountpoint":"/var/lib/ployz-volumes/unavailable","Status":status(5)},
        ]}),
    );
    let directory = tempfile::tempdir().unwrap();
    let (served, server) = plugin.serve(directory.path());
    let mut volumes = runtime.volumes().clone();
    volumes.plugin = served;

    let inventory = volumes.list_volumes(&MachineId::random()).await.unwrap();

    assert_eq!(
        inventory
            .volumes
            .iter()
            .map(|volume| volume.id.name.as_str())
            .collect::<Vec<_>>(),
        ["plain", "healthy", "unavailable"]
    );
    assert_eq!(
        inventory
            .incarnations
            .iter()
            .map(|entry| (entry.name.as_str(), entry.incarnation.to_string()))
            .collect::<Vec<_>>(),
        [
            ("healthy", "zfs:9:2".to_owned()),
            ("unavailable", "zfs:5:2".to_owned())
        ]
    );
    assert_eq!(
        inventory
            .failures
            .iter()
            .map(|failure| failure.id.name.as_str())
            .collect::<Vec<_>>(),
        ["malformed", "mismatched"]
    );
    let requests = fake.requests.lock().unwrap();
    let inspected = |name: &str| {
        requests.iter().any(|(method, path)| {
            method == Method::GET && path.ends_with(&format!("/volumes/{name}"))
        })
    };
    assert!(!inspected("healthy") && !inspected("unavailable"));
    assert!(inspected("malformed") && inspected("mismatched"));
    server.abort();
}

#[tokio::test]
async fn a_provisioned_volume_whose_copy_is_unread_is_an_observation_failure() {
    let (runtime, fake) = fake_runtime().await;
    fake.volumes.lock().unwrap().insert(
        "healthy".into(),
        serde_json::json!({
            "Name":"healthy",
            "Driver":"ployz",
            "Mountpoint":"/var/lib/ployz-volumes/healthy",
            "Status":{"bound_bytes":1073741824,"used_bytes":4096,"incarnation_error":"zfs get guid failed"}
        }),
    );

    let inventory = runtime
        .volumes()
        .list_volumes(&MachineId::random())
        .await
        .unwrap();

    let failure = inventory
        .failures
        .iter()
        .find(|failure| failure.id.name.as_str() == "healthy")
        .unwrap();
    assert!(
        failure.error.message.contains("zfs get guid failed"),
        "{}",
        failure.error.message
    );
    assert!(
        inventory
            .incarnations
            .iter()
            .all(|entry| entry.name.as_str() != "healthy")
    );
}

#[tokio::test]
async fn failed_ployz_listing_reports_its_volumes_without_inspecting_them() {
    let (runtime, fake) = fake_runtime().await;
    fake.list_warnings.lock().unwrap().push(
        "list ployz: ZFS dataset ployz/ployz is read-only; make it writable before retrying".into(),
    );
    let machine_id = MachineId::random();

    let inventory = runtime.volumes().list_volumes(&machine_id).await.unwrap();

    assert_eq!(
        inventory
            .volumes
            .iter()
            .map(|volume| volume.id.name.as_str())
            .collect::<Vec<_>>(),
        ["plain"]
    );
    assert_eq!(
        inventory
            .failures
            .iter()
            .map(|failure| failure.id.name.as_str())
            .collect::<Vec<_>>(),
        ["healthy", "malformed", "unavailable", "mismatched"]
    );
    for failure in &inventory.failures {
        assert_eq!(failure.id.machine_id, machine_id);
        assert_eq!(failure.error.code, ployz_core::RpcErrorCode::Unavailable);
        assert!(
            failure
                .error
                .message
                .contains("ZFS dataset ployz/ployz is read-only; make it writable before retrying"),
            "{}",
            failure.error.message
        );
    }
    let requests = fake.requests.lock().unwrap();
    assert!(
        !requests
            .iter()
            .any(|(method, path)| method == Method::GET && path.contains("/volumes/")),
        "{requests:?}"
    );
}

#[tokio::test]
async fn direct_lookup_does_not_enumerate_unrelated_volumes() {
    let (runtime, fake) = fake_runtime().await;
    let machine_id = MachineId::random();

    let volume = runtime
        .volumes()
        .inspect_volume(&machine_id, &DockerVolumeName::parse("healthy").unwrap())
        .await
        .unwrap();

    assert_eq!(volume.id.name.as_str(), "healthy");
    let requests = fake.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert!(
        requests.first().is_some_and(
            |(method, path)| method == Method::GET && path.ends_with("/volumes/healthy")
        )
    );
}

#[tokio::test]
async fn existence_accepts_integer_status_for_multiple_volumes() {
    let (runtime, _) = fake_runtime().await;

    ensure_volume_exists(&runtime.docker.client, "data")
        .await
        .unwrap();
    ensure_volume_exists(&runtime.docker.client, "cache")
        .await
        .unwrap();
}

#[tokio::test]
async fn existence_rejects_a_missing_volume() {
    let (runtime, _) = fake_runtime().await;

    let error = ensure_volume_exists(&runtime.docker.client, "missing")
        .await
        .unwrap_err();

    assert!(matches!(
        error,
        Error::Docker(bollard::errors::Error::DockerResponseServerError {
            status_code: 404,
            ..
        })
    ));
}

#[tokio::test]
async fn external_volume_is_checked_for_existence_only() {
    let (runtime, fake) = fake_runtime().await;
    let source = ployz_core::RawVolumeSource::External {
        name: DockerVolumeName::parse("malformed").unwrap(),
    }
    .admit()
    .expect("valid volume declaration");

    runtime
        .volumes()
        .ensure_volume_source(&MachineId::random(), &source)
        .await
        .unwrap();

    assert!(
        fake.requests.lock().unwrap().iter().all(|(method, path)| {
            method == Method::GET && path.ends_with("/volumes/malformed")
        })
    );
}

#[tokio::test]
async fn missing_ordinary_volume_uses_exact_declared_shape() {
    let (runtime, fake) = fake_runtime().await;
    let mut source = ployz_core::RawVolumeSource::Ordinary {
        name: DockerVolumeName::parse("ordinary").unwrap(),
        driver: ployz_core::VolumeDriver::parse(
            "example-driver",
            BTreeMap::from([("mode".into(), "safe".into())]),
        )
        .unwrap(),
        labels: BTreeMap::from([("backup".into(), "daily".into())]),
        birth: None,
    }
    .admit()
    .expect("valid volume declaration");
    source.scope_to_namespace(&ployz_core::Namespace::parse("app").unwrap());

    runtime
        .volumes()
        .ensure_volume_source(&MachineId::random(), &source)
        .await
        .unwrap();

    let bodies = fake.request_bodies.lock().unwrap();
    let (_, request) = bodies
        .iter()
        .find(|(path, _)| path.ends_with("/volumes/create"))
        .unwrap();
    assert_eq!(
        request,
        &serde_json::json!({
            "Name":"app_ordinary",
            "Driver":"example-driver",
            "DriverOpts":{"mode":"safe"},
            "Labels":{"backup":"daily","ployz.managed":"","ployz.namespace":"app"}
        })
    );
}

#[tokio::test]
async fn normalized_local_driver_uses_no_options() {
    let (runtime, fake) = fake_runtime().await;
    let mut source = ployz_core::RawVolumeSource::Ordinary {
        name: DockerVolumeName::parse("default-driver").unwrap(),
        driver: ployz_core::VolumeDriver::parse("local", BTreeMap::new()).unwrap(),
        labels: BTreeMap::new(),
        birth: None,
    }
    .admit()
    .expect("valid volume declaration");
    source.scope_to_namespace(&ployz_core::Namespace::parse("app").unwrap());

    runtime
        .volumes()
        .ensure_volume_source(&MachineId::random(), &source)
        .await
        .unwrap();

    let bodies = fake.request_bodies.lock().unwrap();
    let (_, request) = bodies
        .iter()
        .find(|(path, _)| path.ends_with("/volumes/create"))
        .unwrap();
    assert_eq!(request.get("Driver").unwrap(), "local");
    assert!(request.get("DriverOpts").is_none());
}

#[tokio::test]
async fn missing_provisioned_volume_uses_ployz_driver_bound_and_labels() {
    let (runtime, fake) = fake_runtime().await;
    let source = provisioned_source("bounded", 2_147_483_648);

    runtime
        .volumes()
        .ensure_volume_source(&MachineId::random(), &source)
        .await
        .unwrap();

    let bodies = fake.request_bodies.lock().unwrap();
    let (_, request) = bodies
        .iter()
        .find(|(path, _)| path.ends_with("/volumes/create"))
        .unwrap();
    assert_eq!(
        request,
        &serde_json::json!({
            "Name":"app_bounded",
            "Driver":"ployz",
            "DriverOpts":{"size":"2147483648b"},
            "Labels":{"backup":"daily","ployz.managed":"","ployz.namespace":"app"}
        })
    );
}

#[tokio::test]
async fn existing_managed_volume_allows_extra_labels() {
    let (runtime, fake) = fake_runtime().await;
    fake.volumes.lock().unwrap().insert(
        "app_ordinary".into(),
        serde_json::json!({
            "Name":"app_ordinary",
            "Driver":"example-driver",
            "Mountpoint":"/volumes/app_ordinary",
            "Options":{"mode":"safe"},
            "Labels":{"backup":"daily","unrelated":"kept","ployz.managed":"","ployz.namespace":"app"}
        }),
    );

    runtime
        .volumes()
        .ensure_volume_source(&MachineId::random(), &ordinary_source("ordinary"))
        .await
        .unwrap();

    assert!(fake.requests.lock().unwrap().iter().all(|(method, path)| {
        method == Method::GET && path.ends_with("/volumes/app_ordinary")
    }));
}

#[tokio::test]
async fn existing_managed_volume_refuses_every_unsafe_shape_mismatch() {
    let (runtime, fake) = fake_runtime().await;
    let cases = [
        (
            ordinary_source("wrong-driver"),
            serde_json::json!({
                "Name":"app_wrong-driver","Driver":"local","Mountpoint":"/volumes/app_wrong-driver",
                "Options":{"mode":"safe"},"Labels":{"backup":"daily","ployz.managed":"","ployz.namespace":"app"}
            }),
        ),
        (
            ordinary_source("wrong-options"),
            serde_json::json!({
                "Name":"app_wrong-options","Driver":"example-driver","Mountpoint":"/volumes/app_wrong-options",
                "Options":{"mode":"unsafe"},"Labels":{"backup":"daily","ployz.managed":"","ployz.namespace":"app"}
            }),
        ),
        (
            ordinary_source("wrong-label"),
            serde_json::json!({
                "Name":"app_wrong-label","Driver":"example-driver","Mountpoint":"/volumes/app_wrong-label",
                "Options":{"mode":"safe"},"Labels":{"backup":"never","ployz.managed":"","ployz.namespace":"app"}
            }),
        ),
        (
            provisioned_source("wrong-kind", 2_147_483_648),
            serde_json::json!({
                "Name":"app_wrong-kind","Driver":"local","Mountpoint":"/volumes/app_wrong-kind",
                "Options":{"size":"2147483648b"},"Labels":{"backup":"daily","ployz.managed":"","ployz.namespace":"app"}
            }),
        ),
        (
            provisioned_source("wrong-maximum", 2_147_483_648),
            serde_json::json!({
                "Name":"app_wrong-maximum","Driver":"ployz","Mountpoint":"/volumes/app_wrong-maximum",
                "Options":{"size":"2147483648b"},"Labels":{"backup":"daily","ployz.managed":"","ployz.namespace":"app"},
                "Status":{"bound_bytes":1073741824,"used_bytes":0}
            }),
        ),
        (
            provisioned_source("missing-metadata", 2_147_483_648),
            serde_json::json!({
                "Name":"app_missing-metadata","Driver":"ployz","Mountpoint":"/var/lib/ployz-volumes/app_missing-metadata",
                "Options":null,"Labels":null,
                "Status":{"bound_bytes":2147483648_u64,"used_bytes":0}
            }),
        ),
    ];
    for (source, observed) in cases {
        let name = source.docker_volume_name().unwrap().to_string();
        fake.volumes.lock().unwrap().insert(name, observed);
        assert!(matches!(
            runtime
                .volumes()
                .ensure_volume_source(&MachineId::random(), &source)
                .await,
            Err(Error::VolumeShapeMismatch { .. })
        ));
    }
    assert!(
        fake.requests
            .lock()
            .unwrap()
            .iter()
            .all(|(method, _)| { method != Method::POST && method != Method::DELETE })
    );
}

#[tokio::test]
async fn missing_external_volume_fails_without_create() {
    let (runtime, fake) = fake_runtime().await;
    let source = ployz_core::RawVolumeSource::External {
        name: DockerVolumeName::parse("external-missing").unwrap(),
    }
    .admit()
    .expect("valid volume declaration");

    assert!(matches!(
            runtime.volumes()
    .ensure_volume_source(&MachineId::random(), &source).await,
            Err(Error::ExternalVolumeNotFound(name)) if name.as_str() == "external-missing"
        ));
    assert!(
        fake.requests
            .lock()
            .unwrap()
            .iter()
            .all(|(method, _)| { method != Method::POST && method != Method::DELETE })
    );
}

#[tokio::test]
async fn created_but_unverified_error_keeps_identity_and_retry_inspects_without_recreate() {
    let (runtime, fake) = fake_runtime().await;
    fake.fail_after_create
        .lock()
        .unwrap()
        .insert("app_retry-volume".into());
    let machine_id = MachineId::random();
    let source = ordinary_source("retry-volume");

    let error = runtime
        .volumes()
        .ensure_volume_source(&machine_id, &source)
        .await
        .unwrap_err();
    let Error::VolumeCreatedButUnverified { id, .. } = &error else {
        panic!("expected created-but-unverified error, got {error}")
    };
    assert_eq!(id.machine_id, machine_id);
    assert_eq!(id.name.as_str(), "app_retry-volume");
    let rpc = ployz_core::RpcError::from(&error);
    assert_eq!(rpc.code, ployz_core::RpcErrorCode::Unavailable);
    assert_eq!(
        rpc.details
            .get("created_volume")
            .and_then(|created| created.get("name"))
            .unwrap(),
        "app_retry-volume"
    );

    runtime
        .volumes()
        .ensure_volume_source(&machine_id, &source)
        .await
        .unwrap();
    assert_eq!(
        fake.requests
            .lock()
            .unwrap()
            .iter()
            .filter(|(method, path)| {
                method == Method::POST && path.ends_with("/volumes/create")
            })
            .count(),
        1
    );
}

#[tokio::test]
async fn a_later_volume_failure_does_not_roll_back_an_earlier_create() {
    let (runtime, fake) = fake_runtime().await;
    fake.volumes.lock().unwrap().insert(
        "app_z-mismatch".into(),
        serde_json::json!({
            "Name":"app_z-mismatch","Driver":"local","Mountpoint":"/volumes/app_z-mismatch"
        }),
    );
    let spec = spec_with_sources(vec![
        ployz_core::RawVolumeSource::Ordinary {
            name: DockerVolumeName::parse("a-created").unwrap(),
            driver: ployz_core::VolumeDriver::parse("local", BTreeMap::new()).unwrap(),
            labels: BTreeMap::new(),
            birth: None,
        }
        .admit()
        .expect("valid volume declaration"),
        ordinary_source("z-mismatch"),
    ]);

    assert!(matches!(
        runtime
            .volumes()
            .ensure_mounted_volumes(&MachineId::random(), &spec)
            .await,
        Err(Error::VolumeShapeMismatch { .. })
    ));
    assert!(fake.volumes.lock().unwrap().contains_key("app_a-created"));
    assert!(
        fake.requests
            .lock()
            .unwrap()
            .iter()
            .all(|(method, _)| { method != Method::DELETE })
    );
}

#[tokio::test]
async fn a_volume_created_before_container_creation_failure_is_left_for_retry() {
    let (runtime, fake) = fake_runtime().await;
    let spec = spec_with_sources(vec![
        ployz_core::RawVolumeSource::Ordinary {
            name: DockerVolumeName::parse("created-before-container-failure").unwrap(),
            driver: ployz_core::VolumeDriver::parse("local", BTreeMap::new()).unwrap(),
            labels: BTreeMap::new(),
            birth: None,
        }
        .admit()
        .expect("valid volume declaration"),
    ]);
    let namespace = ployz_core::Namespace::parse("app").unwrap();

    assert!(
        runtime
            .lifecycle()
            .create_with_admission(
                &machine(),
                container_request(
                    ployz_core::ContainerKind::ServiceContainer,
                    &namespace,
                    &spec,
                    std::future::ready(None),
                ),
            )
            .await
            .is_err()
    );
    assert!(
        fake.volumes
            .lock()
            .unwrap()
            .contains_key("app_created-before-container-failure")
    );
    assert!(
        fake.requests
            .lock()
            .unwrap()
            .iter()
            .all(|(method, _)| { method != Method::DELETE })
    );
    let requests = fake.requests.lock().unwrap();
    let image = requests
        .iter()
        .position(|(method, path)| method == Method::GET && path.contains("/images/"))
        .unwrap();
    let volume = requests
        .iter()
        .position(|(method, path)| method == Method::POST && path.ends_with("/volumes/create"))
        .unwrap();
    let container = requests
        .iter()
        .position(|(method, path)| method == Method::POST && path.contains("/containers/"))
        .unwrap();
    assert!(volume < image && image < container);
}

#[tokio::test]
async fn inspect_rejects_a_mismatched_volume_identity() {
    let (runtime, _) = fake_runtime().await;
    let machine_id = MachineId::random();

    let error = runtime
        .volumes()
        .inspect_volume(&machine_id, &DockerVolumeName::parse("mismatched").unwrap())
        .await
        .unwrap_err();

    assert!(matches!(
        error,
        Error::UnexpectedVolumeName { requested, actual }
            if requested.as_str() == "mismatched" && actual == "other"
    ));
}

#[tokio::test]
async fn list_reports_a_mismatched_detail_under_the_requested_name() {
    let (runtime, _) = fake_runtime().await;
    let machine_id = MachineId::random();

    let inventory = runtime.volumes().list_volumes(&machine_id).await.unwrap();

    let failure = inventory
        .failures
        .iter()
        .find(|failure| failure.id.name.as_str() == "mismatched")
        .expect("mismatched detail is retained as a named failure");
    assert_eq!(failure.id.machine_id, machine_id);
    assert!(failure.error.message.contains("returned Volume 'other'"));
}

#[tokio::test]
async fn list_returns_a_top_level_collection_error() {
    let (runtime, fake) = fake_runtime().await;
    fake.reject_list.store(true, Ordering::Relaxed);

    let error = runtime
        .volumes()
        .list_volumes(&MachineId::random())
        .await
        .unwrap_err();

    assert!(ployz_core::error_chain::inline(&error).contains("collection unavailable"));
}

#[tokio::test]
async fn create_reports_mutation_success_separately_from_failed_verification() {
    let (runtime, fake) = fake_runtime().await;
    let machine_id = MachineId::random();

    let report = runtime
        .volumes()
        .create_volume(
            &machine_id,
            CreateVolumeRequest {
                name: DockerVolumeName::parse("unavailable").unwrap(),
                driver: "ployz".into(),
                options: Default::default(),
                labels: Default::default(),
            },
        )
        .await
        .unwrap();

    let CreateVolumeReport::Unverified { id, error } = report else {
        panic!("expected created-but-unverified report")
    };
    assert_eq!(id.machine_id, machine_id);
    assert_eq!(id.name.as_str(), "unavailable");
    assert!(
        ployz_core::error_chain::inline(&error).contains("detail unavailable"),
        "{error:?}"
    );
    let requests = fake.requests.lock().unwrap();
    assert!(
        requests
            .iter()
            .any(|(method, path)| method == Method::POST && path.ends_with("/volumes/create"))
    );
    assert!(
        requests
            .iter()
            .any(|(method, path)| method == Method::GET && path.ends_with("/volumes/unavailable"))
    );
}

#[tokio::test]
async fn create_returns_docker_rejection_as_an_error() {
    let (runtime, _) = fake_runtime().await;

    let error = runtime
        .volumes()
        .create_volume(
            &MachineId::random(),
            CreateVolumeRequest {
                name: DockerVolumeName::parse("rejected").unwrap(),
                driver: "ployz".into(),
                options: Default::default(),
                labels: Default::default(),
            },
        )
        .await
        .unwrap_err();

    assert!(ployz_core::error_chain::inline(&error).contains("create rejected"));
}

#[tokio::test]
async fn in_use_volume_names_the_service_that_mounts_it() {
    let name = "busy";
    let fake = FakeDocker::default();
    fake.volumes.lock().unwrap().insert(
        name.into(),
        serde_json::json!({"Name":name,"Driver":"local","Mountpoint":"/volumes/busy"}),
    );
    fake.volume_users.lock().unwrap().insert(
        name.into(),
        vec![
            serde_json::json!({
                "Id": "a".repeat(64),
                "Labels": {
                    "ployz.namespace": "cashdash",
                    "ployz.service.name": "cashdash-singlestore"
                }
            }),
            serde_json::json!({
                "Id": "b".repeat(64),
                "Labels": {
                    "ployz.namespace": "cashdash",
                    "ployz.service.name": "cashdash-singlestore"
                }
            }),
        ],
    );
    let (runtime, _) = fake_runtime_with(fake).await;
    let volume = DockerVolumeName::parse(name).unwrap();

    let error = runtime
        .volumes()
        .remove_volume(&volume, false)
        .await
        .unwrap_err();
    let rpc = ployz_core::RpcError::from(&error);

    assert!(matches!(error, Error::VolumeInUse { .. }), "{error}");
    assert_eq!(rpc.code, ployz_core::RpcErrorCode::Conflict);
    assert!(
        error
            .to_string()
            .contains("volume is in use by cashdash/cashdash-singlestore (2 containers)"),
        "{error}"
    );
    assert_eq!(
        rpc.details.get("in_use_by"),
        Some(&serde_json::json!(["cashdash/cashdash-singlestore"]))
    );

    let forced = runtime
        .volumes()
        .remove_volume(&volume, true)
        .await
        .unwrap_err();
    assert!(matches!(forced, Error::VolumeInUse { .. }), "{forced}");
    assert!(
        forced
            .to_string()
            .contains("volume is in use by cashdash/cashdash-singlestore"),
        "Docker --force must still name the Service: {forced}"
    );

    let unlabeled = FakeDocker::default();
    unlabeled.volumes.lock().unwrap().insert(
        name.into(),
        serde_json::json!({"Name":name,"Driver":"local","Mountpoint":"/volumes/busy"}),
    );
    unlabeled
        .volume_users
        .lock()
        .unwrap()
        .insert(name.into(), vec![serde_json::json!({"Id": "c".repeat(64)})]);
    let (runtime, _) = fake_runtime_with(unlabeled).await;
    let error = runtime
        .volumes()
        .remove_volume(&volume, true)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("volume is in use"), "{error}");
    assert!(
        !error.to_string().contains("cashdash/"),
        "Docker --force must not invent a Service teardown: {error}"
    );
}

#[test]
fn volume_list_decoding_keeps_driver_warnings() {
    let warning = "list ployz: ZFS dataset ployz/ployz is read-only";
    let typed = Ok(bollard::models::VolumeListResponse {
        volumes: Some(Vec::new()),
        warnings: Some(vec![warning.into()]),
    });
    let recovered = Err(bollard::errors::Error::JsonDataError {
        message: "generated Volume status cannot represent numeric values".into(),
        contents: serde_json::json!({"Volumes":[],"Warnings":[warning]}).to_string(),
        column: 0,
    });

    for response in [typed, recovered] {
        assert_eq!(
            decode_volume_list(response).unwrap().warnings.unwrap(),
            [warning]
        );
    }
}

#[test]
fn docker_volume_preserves_provisioned_usage_at_alert_threshold() {
    let contents = serde_json::json!({"Volumes":[{
        "Name":"data",
        "Driver":"ployz",
        "Mountpoint":"/var/lib/ployz-volumes/data",
        "Status":{"bound_bytes":1073741824,"used_bytes":966367642},
        "Options":{"size":"1g"}
    }]})
    .to_string();
    let mut volumes = decode_volume_list(Err(bollard::errors::Error::JsonDataError {
        message: "generated Volume status cannot represent numeric values".into(),
        contents,
        column: 0,
    }))
    .unwrap()
    .volumes
    .unwrap();
    let observed = docker_volume(&MachineId::random(), volumes.remove(0)).unwrap();

    assert_eq!(
        observed.storage,
        DockerVolumeStorageObservation::Provisioned {
            mountpoint: ployz_core::MachinePath::parse("/var/lib/ployz-volumes/data").unwrap(),
            bound_bytes: std::num::NonZeroU64::new(1_073_741_824).unwrap(),
            used_bytes: 966_367_642,
            role: None,
            slot_role: None,
        }
    );
}

#[test]
fn provisioned_volume_without_complete_plugin_evidence_is_an_error() {
    let error = docker_volume(
        &MachineId::random(),
        serde_json::from_value(serde_json::json!({
            "Name":"data",
            "Driver":"ployz",
            "Mountpoint":"/var/lib/ployz-volumes/data"
        }))
        .unwrap(),
    )
    .unwrap_err();

    assert!(error.to_string().contains("Provisioned Volume status"));
}

#[test]
fn provisioned_volume_rejects_a_relative_mountpoint() {
    let error = docker_volume(
        &MachineId::random(),
        serde_json::from_value(serde_json::json!({
            "Name":"data",
            "Driver":"ployz",
            "Mountpoint":"relative/data",
            "Status":{"bound_bytes":1073741824,"used_bytes":0}
        }))
        .unwrap(),
    )
    .unwrap_err();

    assert!(error.to_string().contains("invalid mountpoint"));
}

#[tokio::test]
async fn preparation_rejects_conflicting_definitions_without_creating_a_volume() {
    let (runtime, fake) = fake_runtime().await;
    let specs = [
        spec_with_sources(vec![provisioned_source("data", 1073741824)]),
        spec_with_sources(vec![provisioned_source("data", 2147483648)]),
    ]
    .iter()
    .map(ployz_core::ServiceStorageSpec::from)
    .collect::<Vec<_>>();
    assert!(matches!(
        runtime
            .volumes()
            .validate_provisioned_volumes(&MachineId::random(), &specs)
            .await,
        Err(Error::VolumeShapeMismatch { .. })
    ));
    assert!(fake.volumes.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_volume_planted_under_an_approved_name_is_refused_at_use() {
    let (runtime, fake) = fake_runtime().await;
    let approved = ordinary_source("data");
    fake.volumes.lock().unwrap().insert(
        "app_data".into(),
        serde_json::json!({
            "Name":"app_data","Driver":"local","Mountpoint":"/volumes/app_data",
            "Options":{"type":"none","o":"bind","device":"/"},
            "Labels":{"backup":"daily","ployz.managed":"","ployz.namespace":"app"}
        }),
    );
    assert!(matches!(
        runtime
            .volumes()
            .ensure_volume_source(&MachineId::random(), &approved)
            .await,
        Err(Error::VolumeShapeMismatch { .. })
    ));

    let name = DockerVolumeName::parse("shared").unwrap();
    let external = spec_with_sources(vec![
        ployz_core::RawVolumeSource::External { name: name.clone() }
            .admit()
            .unwrap(),
    ]);
    fake.volumes.lock().unwrap().insert(
        name.to_string(),
        serde_json::json!({"Name":"shared","Driver":"local","Mountpoint":"/volumes/shared",
            "Options":{"type":"none","o":"bind","device":"/"},
            "Labels":{"ployz.managed":"","ployz.namespace":"other"}}),
    );
    assert!(matches!(
            runtime
                .volumes()
    .refuse_managed_external(&MachineId::random(), &external)
                .await,
            Err(Error::VolumeShapeMismatch { name: refused, .. }) if refused == name
        ));
    fake.volumes.lock().unwrap().insert(
        name.to_string(),
        serde_json::json!({"Name":"shared","Driver":"local","Mountpoint":"/volumes/shared"}),
    );
    runtime
        .volumes()
        .refuse_managed_external(&MachineId::random(), &external)
        .await
        .unwrap();
    // A missing External Volume passes here, so the mount check names it as it always did.
    fake.volumes.lock().unwrap().remove(name.as_str());
    runtime
        .volumes()
        .refuse_managed_external(&MachineId::random(), &external)
        .await
        .unwrap();
    assert!(matches!(
            runtime
                .volumes()
    .ensure_mounted_volumes(&MachineId::random(), &external)
                .await,
            Err(Error::ExternalVolumeNotFound(missing)) if missing == name
        ));
}

#[test]
fn unverified_create_returns_named_observation_failure() {
    let id = DockerVolumeId {
        machine_id: MachineId::random(),
        name: DockerVolumeName::parse("data").unwrap(),
    };
    let error = RpcError::unavailable("inspect failed");

    let failure = CreateVolumeReport::Unverified {
        id: id.clone(),
        error: error.clone(),
    }
    .into_observation()
    .unwrap_err();
    let message = failure.to_string();
    for hint in [
        "data",
        &id.machine_id.to_string(),
        "inspect failed",
        "resolve the reported Docker or storage error",
        "inspect the Volume again",
    ] {
        assert!(message.contains(hint), "{message}");
    }
    let encoded = serde_json::to_value(&failure).unwrap();
    assert_eq!(
        serde_json::from_value::<VolumeObservationFailure>(encoded).unwrap(),
        failure
    );
    assert_eq!(failure, VolumeObservationFailure { id, error });
}

#[tokio::test]
async fn a_plain_volume_keeps_its_copy_under_a_mount_over_its_data_and_a_new_create_changes_it() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("vol").join("_data");
    std::fs::create_dir_all(&data).unwrap();
    let first = local_incarnation("vol", &data).await;
    assert!(matches!(first, Copy::Known(_)), "{first:?}");

    std::fs::remove_dir(&data).unwrap();
    std::fs::create_dir(&data).unwrap();
    assert_eq!(local_incarnation("vol", &data).await, first);

    std::fs::rename(dir.path().join("vol"), dir.path().join("removed")).unwrap();
    std::fs::create_dir_all(&data).unwrap();
    assert_ne!(local_incarnation("vol", &data).await, first);
    assert_eq!(local_incarnation("other", &data).await, Copy::Untold);
}
