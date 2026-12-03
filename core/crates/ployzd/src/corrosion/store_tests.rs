use std::{
    collections::{BTreeMap, BTreeSet},
    net::TcpListener,
    sync::Arc,
    time::SystemTime,
};

use ployz_core::{
    CertificateHost, ContainerId, DockerVolume, DockerVolumeId, DockerVolumeName, IngressHost,
    IssuanceClock, IssuanceFailure, Machine, MachineId, QualifiedService, RowStanding,
};
use serde_json::json;

use super::fake_cluster::{
    QueryHold, corrosion_db, crsql_stand_ins, held_identity_store, identity_store,
};
use super::{
    IngressRouteAck, IngressRouteChange, IngressRouteRow, ReplicatedStore,
    store::{RuntimeOverlay, SERVICES_CONTAINERS, SERVICES_INGRESS_ROUTES, publishable_machine},
};
use crate::corrosion::{ApiClient, Statement};
use crate::machine::{
    LocalMachineBody, LocalMachinePrior, LocalMachineRecord, LocalMachineStore,
    ParticipationOrigin, RecordOwner,
};

#[tokio::test]
async fn catch_up_waits_for_removal_and_rechecks_phase() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let store = ReplicatedStore::new(
        ApiClient::new(listener.local_addr().unwrap(), &"a".repeat(64)).unwrap(),
    );
    let data_dir = std::env::temp_dir().join(format!(
        "ployzd-catch-up-reset-{}",
        ployz_core::MachineId::random()
    ));
    let mut local = LocalMachineStore::open(&data_dir).unwrap();
    local
        .enroll(crate::machine::test_support::ApprovingCluster::new(1).join(local.record()))
        .unwrap();
    let local = RecordOwner::spawn(local).unwrap();

    let first = store.machine_publication().await;
    let clone = store.clone();
    let task_local = local.clone();
    let (started, waiting) = tokio::sync::oneshot::channel();
    let second = tokio::spawn(async move {
        started.send(()).unwrap();
        let publication = clone.machine_publication().await;
        publication.complete_catch_up(&task_local).await
    });
    waiting.await.unwrap();
    tokio::task::yield_now().await;
    assert!(!second.is_finished());

    local
        .mutate(LocalMachineStore::begin_reset)
        .await
        .unwrap()
        .unwrap();
    drop(first);
    let completed = tokio::time::timeout(std::time::Duration::from_secs(1), second)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(!completed);
    drop(local);
    std::fs::remove_dir_all(data_dir).unwrap();
}

#[tokio::test]
async fn container_publication_waits_for_removal() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let store = ReplicatedStore::new(
        ApiClient::new(listener.local_addr().unwrap(), &"a".repeat(64)).unwrap(),
    );
    let (machine, _local) = participating_record();
    let machine_id = machine.id;
    let first = store.machine_publication().await;
    let clone = store.clone();
    let (started, waiting) = tokio::sync::oneshot::channel();
    let second = tokio::spawn(async move {
        started.send(()).unwrap();
        let publication = clone.machine_publication().await;
        publication
            .apply_container_rows(&machine_id, &[], &[])
            .await
    });
    waiting.await.unwrap();
    tokio::task::yield_now().await;
    assert!(!second.is_finished());

    drop(first);
    tokio::time::timeout(std::time::Duration::from_secs(1), second)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn volume_publication_waits_for_removal() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let store = ReplicatedStore::new(
        ApiClient::new(listener.local_addr().unwrap(), &"a".repeat(64)).unwrap(),
    );
    let (machine, _local) = participating_record();
    let machine_id = machine.id;
    let first = store.machine_publication().await;
    let clone = store.clone();
    let (started, waiting) = tokio::sync::oneshot::channel();
    let second = tokio::spawn(async move {
        started.send(()).unwrap();
        let publication = clone.machine_publication().await;
        publication
            .apply_volume_rows(&machine_id, &[], &[], &[])
            .await
    });
    waiting.await.unwrap();
    tokio::task::yield_now().await;
    assert!(!second.is_finished());

    drop(first);
    tokio::time::timeout(std::time::Duration::from_secs(1), second)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn volume_store_is_an_error_when_the_store_is_unreachable() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    let store = ReplicatedStore::new(ApiClient::new(address, &"a".repeat(64)).unwrap());
    let id = DockerVolumeId {
        machine_id: MachineId::random(),
        name: DockerVolumeName::parse("data").unwrap(),
    };
    let volume = DockerVolume {
        id: id.clone(),
        options: BTreeMap::new(),
        labels: BTreeMap::new(),
        storage: ployz_core::DockerVolumeStorageObservation::Plain {
            driver: "local".into(),
        },
    };
    assert!(store.publish_volume(&volume).await.is_err());
    assert!(store.volume(&id).await.is_err());
    assert!(store.volumes().await.is_err());
}

#[tokio::test]
async fn runtime_rows_are_an_error_when_the_store_is_unreachable() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    let store = ReplicatedStore::new(ApiClient::new(address, &"a".repeat(64)).unwrap());
    assert!(store.certificate_rows().await.is_err());
    for table in crate::corrosion::RowTable::ALL {
        assert!(store.subscribe_rows(table).await.is_err(), "{table:?}");
    }
}

#[tokio::test]
async fn record_order_failure_is_an_error_when_the_store_is_unreachable() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    let store = ReplicatedStore::new(ApiClient::new(address, &"a".repeat(64)).unwrap());
    let hostname = IngressHost::parse("app.example.com").unwrap();
    assert!(
        store
            .record_order_failure(
                &hostname,
                "does not resolve",
                IssuanceClock::new(
                    1,
                    SystemTime::UNIX_EPOCH,
                    IssuanceFailure::Refused(ployz_core::Refusal::DoesNotResolve),
                ),
            )
            .await
            .is_err()
    );
}

#[test]
fn a_machine_publishes_only_while_its_record_participates() {
    let (mut machine, local) = participating_record();
    machine.runtime.management_identity = Some(local.management_secret().public_key());
    machine.runtime.device_enforcement = Some(true);
    machine.runtime.building = Some(false);
    assert_eq!(
        publishable_machine(&local, RuntimeOverlay::default()),
        Some(machine.clone())
    );
    let mut observed = machine;
    observed.runtime.building = Some(true);
    assert_eq!(
        publishable_machine(
            &local,
            RuntimeOverlay {
                building: true,
                storage: None,
                docker_disk: None,
                sealing: None,
            }
        ),
        Some(observed)
    );
    assert!(matches!(
        local.body(),
        LocalMachineBody::Participating { machine, .. } if machine.runtime.building.is_none()
    ));

    let LocalMachineBody::Participating {
        machine: body_machine,
        origin,
    } = local.body().clone()
    else {
        panic!("fixture is participating");
    };
    let local = LocalMachineRecord::parse(
        LocalMachineBody::Resetting {
            prior: Box::new(LocalMachinePrior::Participating {
                machine: body_machine,
                origin,
            }),
        },
        local.private_key().clone(),
    )
    .unwrap();
    assert_eq!(publishable_machine(&local, RuntimeOverlay::default()), None);
}

#[test]
fn a_machine_that_stops_taking_builds_is_never_published_under_its_build_floor() {
    let (mut machine, local) = participating_record();
    machine.accepts_builds = false;
    let local = LocalMachineRecord::parse(
        LocalMachineBody::Participating {
            machine: machine.clone(),
            origin: ParticipationOrigin::Join {
                bootstrap: vec![machine],
            },
        },
        local.private_key().clone(),
    )
    .unwrap();
    let published = publishable_machine(
        &local,
        RuntimeOverlay {
            docker_disk: Some(ployz_core::DockerDiskFlags {
                nearly_full: true,
                under_build_floor: true,
            }),
            ..RuntimeOverlay::default()
        },
    )
    .unwrap();
    assert_eq!(
        published.runtime.docker_disk_flags,
        Some(ployz_core::DockerDiskFlags {
            nearly_full: true,
            under_build_floor: false,
        })
    );
}

#[tokio::test]
async fn publisher_republishes_when_a_build_starts() {
    use std::time::Duration;

    let (replicated, server) = crate::corrosion::fake_cluster::store_with_subscriptions().await;
    let data_dir = std::env::temp_dir().join(format!("ployzd-building-{}", MachineId::random()));
    let mut store = LocalMachineStore::open(&data_dir).unwrap();
    store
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
    let owner = RecordOwner::spawn(store).unwrap();
    let id = owner.record().id();
    let shutdown = tokio_util::sync::CancellationToken::new();
    let view = crate::corrosion::MachineView::start(replicated.clone(), shutdown.clone());
    let mut machines = view.watch();
    let (building, observed) = tokio::sync::watch::channel(false);
    let publisher = tokio::spawn(crate::corrosion::run_machine_publisher(
        Some((replicated.clone(), view)),
        owner,
        crate::corrosion::LiveRuntime::new(
            observed,
            tokio::sync::watch::channel(None).1,
            tokio::sync::watch::channel(None).1,
        ),
        shutdown.clone(),
    ));
    let mut published = async |expected: bool| {
        tokio::time::timeout(
            Duration::from_secs(5),
            machines.wait_for(|snapshot| {
                snapshot.as_ref().is_some_and(|snapshot| {
                    snapshot.observations.iter().any(|machine| {
                        machine.id == id && machine.runtime.is_building() == expected
                    })
                })
            }),
        )
        .await
        .unwrap_or_else(|_| panic!("{expected:?} was never published"))
        .unwrap();
    };

    published(false).await;
    building.send_replace(true);
    published(true).await;

    shutdown.cancel();
    publisher.await.unwrap().unwrap();
    server.abort();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[tokio::test]
async fn publisher_publishes_the_founders_sealing_public_key() {
    use std::time::Duration;

    let cluster = crate::corrosion::fake_cluster::FakeCluster::start();
    let replicated = cluster.store();
    let data_dir = std::env::temp_dir().join(format!("ployzd-sealing-{}", MachineId::random()));
    let mut store = LocalMachineStore::open(&data_dir).unwrap();
    store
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
    let held = crate::sealing_key::SealingKey::load(&data_dir)
        .unwrap()
        .expect("the founder holds a Sealing Key")
        .public_key();
    let owner = RecordOwner::spawn(store).unwrap();
    let shutdown = tokio_util::sync::CancellationToken::new();
    let view = crate::corrosion::MachineView::start(replicated.clone(), shutdown.clone());
    let publisher = tokio::spawn(crate::corrosion::run_machine_publisher(
        Some((replicated, view)),
        owner,
        crate::corrosion::LiveRuntime::unobserved(),
        shutdown.clone(),
    ));

    let published = tokio::time::timeout(Duration::from_secs(5), cluster.sealing_public_key())
        .await
        .expect("the founder's Sealing public key was never published");
    assert_eq!(published, held.to_string());

    shutdown.cancel();
    publisher.await.unwrap().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[tokio::test]
async fn a_founder_awaiting_recovery_names_its_key_before_the_network_and_holds_none() {
    use std::time::Duration;

    let cluster = crate::corrosion::fake_cluster::FakeCluster::start();
    cluster.clear_network();
    let replicated = cluster.store();
    let data_dir = std::env::temp_dir().join(format!("ployzd-awaits-{}", MachineId::random()));
    let expected = ployz_core::SealingPublicKey::from_bytes([4; 32]);
    let mut store = LocalMachineStore::open(&data_dir).unwrap();
    store
        .enroll_for_recovery(
            ployz_core::EnrollRequest {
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
            },
            ployz_core::RecoverySeed {
                expected_public_key: expected,
                backup: None,
            },
        )
        .unwrap();
    assert!(
        crate::sealing_key::SealingKey::load(&data_dir)
            .unwrap()
            .is_none()
    );
    let owner = RecordOwner::spawn(store).unwrap();
    let shutdown = tokio_util::sync::CancellationToken::new();
    let view = crate::corrosion::MachineView::start(replicated.clone(), shutdown.clone());
    let publisher = tokio::spawn(crate::corrosion::run_machine_publisher(
        Some((replicated.clone(), view)),
        owner,
        crate::corrosion::LiveRuntime::unobserved(),
        shutdown.clone(),
    ));

    let awaited = tokio::time::timeout(Duration::from_secs(5), cluster.awaited_key_at_network())
        .await
        .expect("the founder never published its Cluster network");

    assert_eq!(awaited, Some(expected.to_string()));
    assert_eq!(
        replicated.sealing_awaits_recovery().await.unwrap(),
        Some(expected)
    );
    assert_eq!(replicated.sealing_public_key().await.unwrap(), None);
    shutdown.cancel();
    publisher.await.unwrap().unwrap();
    let _ = std::fs::remove_dir_all(data_dir);
}

#[test]
fn only_a_founder_recovers_a_sealing_key() {
    let data_dir = std::env::temp_dir().join(format!("ployzd-member-seed-{}", MachineId::random()));
    let mut local = LocalMachineStore::open(&data_dir).unwrap();
    let machine: Machine = serde_json::from_value(json!({
        "id": local.record().id(),
        "name": "joining",
        "subnet": "10.210.1.0/24",
        "labels": {}, "accepts_builds": true, "accepts_services": true, "accepts_ingress": true,
        "public_key": local.record().private_key().public_key().0,
        "advertised_endpoints": ["192.0.2.1:51820"],
    }))
    .unwrap();

    let refused = local.enroll_for_recovery(
        ployz_core::EnrollRequest {
            role: ployz_core::EnrollAs::Member {
                pin: None,
                registration: ployz_core::Registered {
                    assigned_machine: machine.clone(),
                    visible_peers: vec![machine],
                    target_versions: BTreeMap::new(),
                    sealing_key: None,
                    devices: Vec::new(),
                    grants: Vec::new(),
                    restrictions: None,
                },
            },
            wireguard_mtu: None,
            pinned: Default::default(),
        },
        ployz_core::RecoverySeed {
            expected_public_key: ployz_core::SealingPublicKey::from_bytes([4; 32]),
            backup: None,
        },
    );

    assert!(matches!(
        refused,
        Err(crate::machine::StoreError::RecoveryWithoutFounding)
    ));
    assert_eq!(local.record().recovery_seed(), None);
    let _ = std::fs::remove_dir_all(data_dir);
}

#[tokio::test]
async fn the_first_sealing_key_awaiting_recovery_stays() {
    let (store, task) = identity_store(corrosion_db()).await;
    assert_eq!(store.sealing_awaits_recovery().await.unwrap(), None);
    let first = ployz_core::SealingPublicKey::from_bytes([1; 32]);
    store.publish_sealing_awaits_recovery(first).await.unwrap();
    store
        .publish_sealing_awaits_recovery(ployz_core::SealingPublicKey::from_bytes([2; 32]))
        .await
        .unwrap();

    assert_eq!(store.sealing_awaits_recovery().await.unwrap(), Some(first));
    task.abort();
}

#[tokio::test]
async fn the_last_cluster_name_written_is_the_one_read() {
    let (store, task) = identity_store(corrosion_db()).await;
    assert_eq!(store.cluster_name().await.unwrap(), None);
    for name in ["acme", "beta"] {
        let name = ployz_core::ClusterName::parse(name).unwrap();
        store.publish_cluster_name(&name).await.unwrap();
        assert_eq!(store.cluster_name().await.unwrap(), Some(name));
    }
    store
        .api()
        .execute([Statement::new(
            "UPDATE cluster SET value = 'Not A Label' WHERE key = 'name'",
            [],
        )])
        .await
        .unwrap();
    assert!(store.cluster_name().await.is_err());
    task.abort();
}

#[tokio::test]
async fn the_declared_doors_read_back_as_written_and_a_bad_value_reads_unreadable() {
    use super::DeclaredDoors;
    use ployz_core::IngressDoors;

    let (store, task) = identity_store(corrosion_db()).await;
    assert_eq!(
        store.cluster_doors().await.unwrap(),
        DeclaredDoors::Undeclared
    );
    for doors in [
        IngressDoors::closed(),
        IngressDoors::tunnel(),
        IngressDoors::both(),
        IngressDoors::public(),
    ] {
        store.publish_cluster_doors(&doors).await.unwrap();
        assert_eq!(
            store.cluster_doors().await.unwrap(),
            DeclaredDoors::Declared(doors)
        );
    }
    for stored in [r#"'["public","warp"]'"#, "'public'", "'{}'", "NULL"] {
        store
            .api()
            .execute([Statement::new(
                format!("UPDATE cluster SET value = {stored} WHERE key = 'doors'"),
                [],
            )])
            .await
            .unwrap();
        let read = store.cluster_doors().await.unwrap();
        assert_eq!(read, DeclaredDoors::Unreadable, "{stored}");
        assert_eq!(read.followed(), None);
    }
    task.abort();
}

#[tokio::test]
async fn publishing_a_sealing_public_key_never_replaces_the_clusters() {
    let (store, task) = identity_store(corrosion_db()).await;
    let first = ployz_core::SealingPublicKey::from_bytes([1; 32]);
    store.publish_sealing_public_key(first).await.unwrap();
    store
        .publish_sealing_public_key(ployz_core::SealingPublicKey::from_bytes([2; 32]))
        .await
        .unwrap();

    let rows = store
        .api()
        .query(Statement::new(
            "SELECT value FROM cluster WHERE key = 'sealing_public_key'",
            [],
        ))
        .await
        .unwrap()
        .rows(["value"])
        .unwrap();
    assert_eq!(rows, [[json!(first.to_string())]]);
    task.abort();
}

#[test]
fn the_cluster_sealing_decides_by_the_published_key_then_the_marker_then_the_seed() {
    use super::ClusterSealing::{AwaitsRecovery, Published, Unsealed};

    let p = ployz_core::SealingPublicKey::from_bytes([1; 32]);
    let m = ployz_core::SealingPublicKey::from_bytes([2; 32]);
    let s = ployz_core::SealingPublicKey::from_bytes([3; 32]);
    let row = |key: Option<ployz_core::SealingPublicKey>| {
        key.map_or(serde_json::Value::Null, |key| json!(key.to_string()))
    };
    let malformed = json!("not a key");
    let seed = |key| ployz_core::RecoverySeed {
        expected_public_key: key,
        backup: None,
    };

    // `None` expects `Error::Protocol`.
    for (published, marker, seeded, expected) in [
        (row(None), row(None), None, Some(Unsealed)),
        (row(None), row(None), Some(s), Some(AwaitsRecovery(s))),
        (row(None), row(Some(m)), None, Some(AwaitsRecovery(m))),
        (row(None), row(Some(m)), Some(m), Some(AwaitsRecovery(m))),
        (row(None), row(Some(m)), Some(s), Some(AwaitsRecovery(m))),
        (
            row(Some(p)),
            row(None),
            None,
            Some(Published {
                key: p,
                superseded: None,
            }),
        ),
        (
            row(Some(p)),
            row(Some(p)),
            Some(p),
            Some(Published {
                key: p,
                superseded: None,
            }),
        ),
        (
            row(Some(p)),
            row(Some(m)),
            None,
            Some(Published {
                key: p,
                superseded: Some(m),
            }),
        ),
        (
            row(Some(p)),
            row(Some(m)),
            Some(s),
            Some(Published {
                key: p,
                superseded: Some(m),
            }),
        ),
        (
            row(Some(p)),
            row(None),
            Some(s),
            Some(Published {
                key: p,
                superseded: None,
            }),
        ),
        (
            row(Some(p)),
            malformed.clone(),
            None,
            Some(Published {
                key: p,
                superseded: None,
            }),
        ),
        (
            row(Some(p)),
            malformed.clone(),
            Some(s),
            Some(Published {
                key: p,
                superseded: None,
            }),
        ),
        (malformed.clone(), row(None), None, None),
        (malformed.clone(), row(Some(m)), Some(s), None),
        (row(None), malformed.clone(), None, None),
        (row(None), malformed, Some(s), None),
    ] {
        let decided = super::ClusterSealing::decide(&published, &marker, seeded.map(seed).as_ref());
        match expected {
            Some(expected) => assert_eq!(
                decided.as_ref().ok(),
                Some(&expected),
                "published {published}, marker {marker}, seed {seeded:?}: {decided:?}",
            ),
            None => assert!(
                matches!(decided, Err(super::Error::Protocol(_))),
                "published {published}, marker {marker}, seed {seeded:?}: {decided:?}",
            ),
        }
    }
}

#[tokio::test]
async fn the_cluster_sealing_reads_both_rows_in_one_query() {
    use super::ClusterSealing::{AwaitsRecovery, Published, Unsealed};

    let p = ployz_core::SealingPublicKey::from_bytes([1; 32]);
    let m = ployz_core::SealingPublicKey::from_bytes([2; 32]);
    let s = ployz_core::SealingPublicKey::from_bytes([3; 32]);
    let seed = ployz_core::RecoverySeed {
        expected_public_key: s,
        backup: None,
    };
    let write_malformed = |store: &ReplicatedStore, key: &'static str| {
        let api = store.api().clone();
        async move {
            api.execute([Statement::new(
                "INSERT INTO cluster (key, value) VALUES (?, 'not a key')",
                [json!(key)],
            )])
            .await
            .unwrap();
        }
    };
    let refused = |read: Result<super::ClusterSealing, super::Error>, what: &str| {
        assert!(
            matches!(read, Err(super::Error::Protocol(_))),
            "{what} read as {read:?}",
        );
    };

    let (store, task) = identity_store(corrosion_db()).await;
    assert_eq!(store.cluster_sealing(None).await.unwrap(), Unsealed);
    assert_eq!(
        store.cluster_sealing(Some(&seed)).await.unwrap(),
        AwaitsRecovery(s)
    );
    store.publish_sealing_awaits_recovery(m).await.unwrap();
    assert_eq!(
        store.cluster_sealing(None).await.unwrap(),
        AwaitsRecovery(m)
    );
    assert_eq!(
        store.cluster_sealing(Some(&seed)).await.unwrap(),
        AwaitsRecovery(m)
    );
    store.publish_sealing_public_key(p).await.unwrap();
    assert_eq!(
        store.cluster_sealing(None).await.unwrap(),
        Published {
            key: p,
            superseded: Some(m)
        }
    );
    assert_eq!(
        store.cluster_sealing(Some(&seed)).await.unwrap(),
        Published {
            key: p,
            superseded: Some(m)
        }
    );
    task.abort();

    // A published key decides, so a malformed marker beside it is no error
    // and names no superseded key.
    let (store, task) = identity_store(corrosion_db()).await;
    store.publish_sealing_public_key(p).await.unwrap();
    assert_eq!(
        store.cluster_sealing(None).await.unwrap(),
        Published {
            key: p,
            superseded: None
        }
    );
    write_malformed(&store, "sealing_awaits_recovery").await;
    assert_eq!(
        store.cluster_sealing(None).await.unwrap(),
        Published {
            key: p,
            superseded: None
        }
    );
    assert_eq!(
        store.cluster_sealing(Some(&seed)).await.unwrap(),
        Published {
            key: p,
            superseded: None
        }
    );
    task.abort();

    let (store, task) = identity_store(corrosion_db()).await;
    write_malformed(&store, "sealing_awaits_recovery").await;
    refused(store.cluster_sealing(None).await, "a malformed marker");
    refused(
        store.cluster_sealing(Some(&seed)).await,
        "a malformed marker beside a seed",
    );
    task.abort();

    let (store, task) = identity_store(corrosion_db()).await;
    write_malformed(&store, "sealing_public_key").await;
    refused(
        store.cluster_sealing(None).await,
        "a malformed published key",
    );
    store.publish_sealing_awaits_recovery(m).await.unwrap();
    refused(
        store.cluster_sealing(Some(&seed)).await,
        "a malformed published key beside a marker and a seed",
    );
    task.abort();
}

#[tokio::test]
async fn the_sealing_readers_report_the_clusters_key_and_its_recovery_marker() {
    let (store, task) = identity_store(corrosion_db()).await;
    assert_eq!(store.sealing_public_key().await.unwrap(), None);
    assert_eq!(store.sealing_awaits_recovery().await.unwrap(), None);

    let published = ployz_core::SealingPublicKey::from_bytes([3; 32]);
    let awaited = ployz_core::SealingPublicKey::from_bytes([4; 32]);
    store.publish_sealing_public_key(published).await.unwrap();
    store
        .api()
        .execute([Statement::new(
            "INSERT INTO cluster (key, value) VALUES ('sealing_awaits_recovery', ?)",
            [json!(awaited.to_string())],
        )])
        .await
        .unwrap();

    assert_eq!(store.sealing_public_key().await.unwrap(), Some(published));
    assert_eq!(
        store.sealing_awaits_recovery().await.unwrap(),
        Some(awaited)
    );
    task.abort();
}

#[test]
fn the_cluster_sealing_awaits_another_key_only_while_none_is_published() {
    use super::ClusterSealing::{AwaitsRecovery, Unsealed};

    let k = ployz_core::SealingPublicKey::from_bytes([1; 32]);
    let other = ployz_core::SealingPublicKey::from_bytes([2; 32]);
    let third = ployz_core::SealingPublicKey::from_bytes([3; 32]);
    let published = |key, superseded| super::ClusterSealing::Published { key, superseded };

    for (sealing, expected) in [
        (Unsealed, None),
        (AwaitsRecovery(k), None),
        (AwaitsRecovery(other), Some(other)),
        (published(k, None), None),
        (published(other, None), None),
        (published(other, Some(k)), None),
        (published(other, Some(third)), None),
    ] {
        assert_eq!(
            sealing.awaits_another(k),
            expected,
            "{sealing:?} asked about {k}",
        );
    }
}

fn sealing_founder() -> ployz_core::EnrollRequest {
    ployz_core::EnrollRequest {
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
    }
}

/// A founder enrolled to recover `awaited`, reopened after `held` was written
/// to its key file, as a daemon start reads a key file put there by hand.
fn founder_awaiting_recovery_holding(
    awaited: ployz_core::SealingPublicKey,
    held: &crate::sealing_key::SealingKey,
) -> (std::path::PathBuf, LocalMachineStore) {
    let data_dir = std::env::temp_dir().join(format!("ployzd-awaits-held-{}", MachineId::random()));
    let mut store = LocalMachineStore::open(&data_dir).unwrap();
    store
        .enroll_for_recovery(
            sealing_founder(),
            ployz_core::RecoverySeed {
                expected_public_key: awaited,
                backup: None,
            },
        )
        .unwrap();
    drop(store);
    crate::sealing_key::SealingKey::set(&data_dir, Some(held)).unwrap();
    let store = LocalMachineStore::open(&data_dir).unwrap();
    (data_dir, store)
}

struct RunningPublisher {
    view: crate::corrosion::MachineView,
    shutdown: tokio_util::sync::CancellationToken,
    task: tokio::task::JoinHandle<std::io::Result<()>>,
}

impl RunningPublisher {
    fn spawn(replicated: &ReplicatedStore, store: LocalMachineStore) -> Self {
        let shutdown = tokio_util::sync::CancellationToken::new();
        let view = crate::corrosion::MachineView::start(replicated.clone(), shutdown.clone());
        let task = tokio::spawn(crate::corrosion::run_machine_publisher(
            Some((replicated.clone(), view.clone())),
            RecordOwner::spawn(store).unwrap(),
            crate::corrosion::LiveRuntime::unobserved(),
            shutdown.clone(),
        ));
        Self {
            view,
            shutdown,
            task,
        }
    }

    async fn stop(self) {
        self.shutdown.cancel();
        self.task.await.unwrap().unwrap();
    }
}

#[tokio::test]
async fn publisher_publishes_no_held_key_while_the_cluster_awaits_another() {
    use std::time::Duration;

    let cluster = crate::corrosion::fake_cluster::FakeCluster::start();
    let replicated = cluster.store();
    let awaited = crate::sealing_key::SealingKey::generate().public_key();
    let held = crate::sealing_key::SealingKey::generate();
    let (data_dir, store) = founder_awaiting_recovery_holding(awaited, &held);
    let id = store.record().id();
    let publisher = RunningPublisher::spawn(&replicated, store);

    // One pass sends the Held publish before it publishes this row.
    let expected = Some(ployz_core::Sealing::Held {
        public_key: held.public_key(),
    });
    let mut machines = publisher.view.watch();
    tokio::time::timeout(
        Duration::from_secs(5),
        machines.wait_for(|snapshot| {
            snapshot.as_ref().is_some_and(|snapshot| {
                snapshot
                    .observations
                    .iter()
                    .any(|machine| machine.id == id && machine.runtime.sealing == expected)
            })
        }),
    )
    .await
    .unwrap_or_else(|_| panic!("{expected:?} was never published"))
    .unwrap();

    assert_eq!(replicated.sealing_public_key().await.unwrap(), None);
    assert_eq!(
        replicated.sealing_awaits_recovery().await.unwrap(),
        Some(awaited)
    );
    publisher.stop().await;
    let _ = std::fs::remove_dir_all(data_dir);
}

#[tokio::test]
async fn publisher_publishes_a_held_key_the_cluster_awaits() {
    use std::time::Duration;

    let cluster = crate::corrosion::fake_cluster::FakeCluster::start();
    let replicated = cluster.store();
    let held = crate::sealing_key::SealingKey::generate();
    let (data_dir, store) = founder_awaiting_recovery_holding(held.public_key(), &held);
    let publisher = RunningPublisher::spawn(&replicated, store);

    let published = tokio::time::timeout(Duration::from_secs(5), cluster.sealing_public_key())
        .await
        .expect("the awaited Sealing public key was never published");

    assert_eq!(published, held.public_key().to_string());
    publisher.stop().await;
    let _ = std::fs::remove_dir_all(data_dir);
}

#[tokio::test]
async fn publisher_publishes_a_held_key_over_a_malformed_marker() {
    use std::time::Duration;

    let cluster = crate::corrosion::fake_cluster::FakeCluster::start();
    let replicated = cluster.store();
    let data_dir =
        std::env::temp_dir().join(format!("ployzd-held-malformed-{}", MachineId::random()));
    let mut store = LocalMachineStore::open(&data_dir).unwrap();
    store.enroll(sealing_founder()).unwrap();
    let held = crate::sealing_key::SealingKey::load(&data_dir)
        .unwrap()
        .expect("the founder holds a Sealing Key")
        .public_key();
    // With no key published, this marker decides, and it is not a key: any
    // read of the Cluster's Sealing fails.
    cluster.write_sealing_awaits_recovery("not a key");
    let publisher = RunningPublisher::spawn(&replicated, store);

    let published = tokio::time::timeout(Duration::from_secs(5), cluster.sealing_public_key())
        .await
        .expect("the held Sealing public key was never published");

    assert_eq!(published, held.to_string());
    publisher.stop().await;
    let _ = std::fs::remove_dir_all(data_dir);
}

pub(crate) fn participating_record() -> (Machine, LocalMachineRecord) {
    let machine: Machine = serde_json::from_value(json!({
        "id": "b".repeat(32),
        "name": "machine",
        "subnet": "10.210.1.0/24",
        "labels": {}, "accepts_builds": true, "accepts_services": true, "accepts_ingress": true,
        "public_key": crate::network::WireGuardPrivateKey::from_bytes([0; 32]).public_key(),
        "advertised_endpoints": ["192.0.2.1:51820"],
    }))
    .unwrap();
    let local = LocalMachineRecord::parse(
        LocalMachineBody::Participating {
            machine: machine.clone(),
            origin: ParticipationOrigin::Join {
                bootstrap: vec![machine.clone()],
            },
        },
        crate::network::WireGuardPrivateKey::from_bytes([0; 32]),
    )
    .unwrap();
    (machine, local)
}

#[tokio::test]
async fn catch_up_rejects_invalid_targets_without_retrying() {
    use super::wait_for_catch_up;
    use std::time::Duration;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let store = ReplicatedStore::new(
        ApiClient::new(listener.local_addr().unwrap(), &"a".repeat(64)).unwrap(),
    );
    for (actor, version) in [
        ("a".repeat(32), -1),
        ("invalid".into(), 0),
        ("ab".into(), 1),
    ] {
        tokio::time::timeout(
            Duration::from_millis(50),
            wait_for_catch_up(&store, &BTreeMap::from([(actor, version)])),
        )
        .await
        .expect("invalid targets must fail without retrying")
        .expect_err("invalid targets must not complete catch-up");
    }
}

/// #2930: a recreated `store.db` holds only this Machine's row until gossip reaches it,
/// while a removed Machine leaves its key behind.
#[tokio::test]
async fn a_store_has_held_another_machine_once_its_key_arrived() {
    let own = MachineId::random();
    let other = MachineId::random();
    let db = rusqlite::Connection::open_in_memory().unwrap();
    crsql_stand_ins(&db);
    db.execute(
        "INSERT INTO machines__crsql_pks (id) VALUES (?)",
        [own.to_string()],
    )
    .unwrap();
    let (store, server) = identity_store(db).await;
    assert!(!store.held_another_machine(&own).await.unwrap());
    store
        .api()
        .execute([Statement::new(
            "INSERT INTO machines__crsql_pks (id) VALUES (?)",
            [json!(other)],
        )])
        .await
        .unwrap();
    assert!(store.held_another_machine(&own).await.unwrap());
    server.abort();
}

/// `server rm` deletes the row and leaves its cr-sqlite key, while a row that has not
/// arrived leaves neither. Only the IDs asked about are answered.
#[tokio::test]
async fn a_deleted_machine_row_reads_as_removed() {
    let present = MachineId::random();
    let deleted = MachineId::random();
    let unasked = MachineId::random();
    let never_held = MachineId::random();
    let db = rusqlite::Connection::open_in_memory().unwrap();
    crsql_stand_ins(&db);
    db.execute_batch("CREATE TABLE machines (id PRIMARY KEY, info);")
        .unwrap();
    for id in [present, deleted, unasked] {
        db.execute(
            "INSERT INTO machines__crsql_pks (id) VALUES (?)",
            [id.to_string()],
        )
        .unwrap();
    }
    db.execute(
        "INSERT INTO machines (id, info) VALUES (?, '{}')",
        [present.to_string()],
    )
    .unwrap();
    let (store, server) = identity_store(db).await;
    assert_eq!(
        store
            .removed_machines(&[present, deleted, never_held])
            .await
            .unwrap(),
        std::collections::BTreeSet::from([deleted])
    );
    server.abort();
}

#[tokio::test]
async fn catch_up_waits_for_pending_target_transactions() {
    use super::{Statement, wait_for_catch_up};
    use std::time::Duration;

    let db = rusqlite::Connection::open_in_memory().unwrap();
    crsql_stand_ins(&db);
    db.execute_batch(
        "INSERT INTO crsql_db_versions VALUES (X'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', 5);
         INSERT INTO __corro_seq_bookkeeping VALUES (X'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', 5);",
    )
    .unwrap();
    let (store, server) = identity_store(db).await;
    let target = BTreeMap::from([("a".repeat(32), 5)]);
    assert!(!store.has_reached_version(&target).await.unwrap());
    assert!(
        tokio::time::timeout(
            Duration::from_millis(50),
            wait_for_catch_up(&store, &target)
        )
        .await
        .is_err()
    );

    store
        .api()
        .execute([
            Statement::new("DELETE FROM __corro_seq_bookkeeping", []),
            Statement::new(
                "INSERT INTO __corro_bookkeeping_gaps VALUES (?, 5, 5)",
                [json!(vec![0xaa; 16])],
            ),
        ])
        .await
        .unwrap();
    assert!(!store.has_reached_version(&target).await.unwrap());

    // Later gaps and pending transactions, including other actors, do not block this target.
    store
        .api()
        .execute([
            Statement::new("UPDATE __corro_bookkeeping_gaps SET start = 6, end = 6", []),
            Statement::new(
                "INSERT INTO __corro_seq_bookkeeping VALUES (?, 6)",
                [json!(vec![0xaa; 16])],
            ),
            Statement::new(
                "INSERT INTO __corro_bookkeeping_gaps VALUES (?, 1, 1)",
                [json!(vec![0xbb; 16])],
            ),
            Statement::new(
                "INSERT INTO __corro_seq_bookkeeping VALUES (?, 1)",
                [json!(vec![0xbb; 16])],
            ),
        ])
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(1), wait_for_catch_up(&store, &target))
        .await
        .unwrap()
        .unwrap();
    assert!(
        !store
            .has_reached_version(&BTreeMap::from([("a".repeat(32), 6)]))
            .await
            .unwrap()
    );
    assert!(
        !store
            .has_reached_version(&BTreeMap::from([("c".repeat(32), 1)]))
            .await
            .unwrap()
    );
    assert!(
        store
            .has_reached_version(&BTreeMap::from([("c".repeat(32), 0)]))
            .await
            .unwrap()
    );
    assert!(store.has_reached_version(&BTreeMap::new()).await.unwrap());
    assert!(
        store
            .has_reached_version(&BTreeMap::from([("invalid".into(), 1)]))
            .await
            .is_err()
    );
    assert!(
        store
            .has_reached_version(&BTreeMap::from([("a".repeat(32), -1)]))
            .await
            .is_err()
    );
    server.abort();
}

#[tokio::test]
async fn store_version_stops_below_each_actors_first_hole() {
    let db = rusqlite::Connection::open_in_memory().unwrap();
    crsql_stand_ins(&db);
    db.execute_batch(
        "INSERT INTO crsql_db_versions VALUES (X'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', 14);
         INSERT INTO __corro_bookkeeping_gaps VALUES (X'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', 10, 13);
         INSERT INTO crsql_db_versions VALUES (X'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb', 5);
         INSERT INTO __corro_seq_bookkeeping VALUES (X'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb', 4);
         INSERT INTO crsql_db_versions VALUES (X'cccccccccccccccccccccccccccccccc', 7);
         INSERT INTO crsql_db_versions VALUES (X'dddddddddddddddddddddddddddddddd', 3);
         INSERT INTO __corro_bookkeeping_gaps VALUES (X'dddddddddddddddddddddddddddddddd', 1, 2);",
    )
    .unwrap();
    let (store, server) = identity_store(db).await;
    let version = store.version().await.unwrap();
    assert_eq!(
        version,
        BTreeMap::from([
            ("a".repeat(32), 9),
            ("b".repeat(32), 3),
            ("c".repeat(32), 7)
        ])
    );
    // A joiner given this map as its target can finish while every live store keeps the
    // hole, as one does when the actor that wrote the missing versions is gone (#3611).
    assert!(store.has_reached_version(&version).await.unwrap());
    server.abort();
}

#[tokio::test]
async fn machine_reads_reject_document_identity_different_from_row_key() {
    let db = corrosion_db();
    let key = MachineId::parse("a".repeat(32)).unwrap();
    let document = json!({"id": "b".repeat(32), "name": "peer", "subnet": "10.210.1.0/24", "labels": {}, "accepts_builds": true, "accepts_services": true, "accepts_ingress": true,
        "public_key": vec![1; 32], "advertised_endpoints": []}).to_string();
    db.execute(
        "INSERT INTO machines (id, info) VALUES (?, ?)",
        rusqlite::params![key.as_str(), document],
    )
    .unwrap();
    let (store, task) = identity_store(db).await;
    assert!(store.machine(key.as_str()).await.is_err());
    assert!(store.machines().await.is_err());
    task.abort();
}

#[tokio::test]
async fn ingress_route_acks_upsert_and_delete_against_the_schema() {
    let db = rusqlite::Connection::open_in_memory().unwrap();
    db.execute_batch(include_str!("schema.sql")).unwrap();
    let (store, task) = identity_store(db).await;
    let machine = MachineId::parse("a".repeat(32)).unwrap();
    let api = QualifiedService::parse("app/api").unwrap();
    let web = QualifiedService::parse("app/web").unwrap();
    let ack = |containers: &[&str]| IngressRouteAck {
        containers: containers
            .iter()
            .map(|id| ContainerId::parse(id.repeat(64)).unwrap())
            .collect(),
    };
    let rows = || async {
        store
            .api()
            .query(Statement::new(
                "SELECT machine_id, service_id, containers FROM ingress_routes ORDER BY service_id",
                [],
            ))
            .await
            .unwrap()
            .rows(["machine_id", "service_id", "containers"])
            .unwrap()
            .into_iter()
            .map(|row| row.map(|value| value.as_str().unwrap().to_owned()))
            .collect::<Vec<_>>()
    };

    store
        .publish_ingress_routes(
            &machine,
            &BTreeMap::from([
                (api.clone(), IngressRouteChange::Upsert(ack(&["b", "a"]))),
                (web.clone(), IngressRouteChange::Upsert(ack(&[]))),
            ]),
        )
        .await
        .unwrap();
    store
        .publish_ingress_routes(
            &machine,
            &BTreeMap::from([
                (api, IngressRouteChange::Upsert(ack(&["c"]))),
                (web, IngressRouteChange::Delete),
            ]),
        )
        .await
        .unwrap();

    assert_eq!(
        rows().await,
        vec![[
            machine.to_string(),
            "app/api".to_owned(),
            format!("[\"{}\"]", "c".repeat(64)),
        ]]
    );
    assert_eq!(
        store.ingress_routes().await.unwrap(),
        BTreeMap::from([(
            (machine, QualifiedService::parse("app/api").unwrap()),
            IngressRouteRow::Acked(ack(&["c"]))
        )])
    );
    task.abort();
}

#[tokio::test]
async fn remove_machine_deletes_route_ack() {
    let db = rusqlite::Connection::open_in_memory().unwrap();
    db.execute_batch(include_str!("schema.sql")).unwrap();
    let (store, task) = identity_store(db).await;
    let gone = MachineId::parse("a".repeat(32)).unwrap();
    let kept = MachineId::parse("b".repeat(32)).unwrap();
    let api = QualifiedService::parse("app/api").unwrap();
    let ack = IngressRouteAck {
        containers: [ContainerId::parse("c".repeat(64)).unwrap()].into(),
    };
    for machine in [&gone, &kept] {
        store
            .publish_ingress_routes(
                machine,
                &BTreeMap::from([(api.clone(), IngressRouteChange::Upsert(ack.clone()))]),
            )
            .await
            .unwrap();
    }

    store.remove_machine(&gone).await.unwrap();

    assert_eq!(
        store.ingress_routes().await.unwrap(),
        BTreeMap::from([((kept, api), IngressRouteRow::Acked(ack))])
    );
    task.abort();
}

#[tokio::test]
async fn a_forgotten_machine_still_running_cannot_publish_itself_back() {
    let (store, task) = identity_store(corrosion_db()).await;
    let (machine, local) = participating_record();
    let publication = store.machine_publication().await;
    let published = publishable_machine(&local, RuntimeOverlay::default()).unwrap();
    publication.publish(&published).await.unwrap();
    let mut updated = published.clone();
    updated.runtime.building = Some(true);
    publication.publish(&updated).await.unwrap();
    assert_eq!(
        store.machine(machine.id.as_str()).await.unwrap(),
        Some(updated.clone())
    );
    drop(publication);

    store.forget_machine(&machine.id).await.unwrap();
    store
        .machine_publication()
        .await
        .publish(&updated)
        .await
        .unwrap();

    assert_eq!(store.machine(machine.id.as_str()).await.unwrap(), None);
    task.abort();
}

#[tokio::test]
async fn a_forgotten_id_stays_gone_when_published_without_an_identity() {
    let (store, task) = identity_store(corrosion_db()).await;
    let (machine, local) = participating_record();
    let publication = store.machine_publication().await;
    let published = publishable_machine(&local, RuntimeOverlay::default()).unwrap();
    publication.publish(&published).await.unwrap();
    drop(publication);
    store.forget_machine(&machine.id).await.unwrap();

    let mut registered = published;
    registered.runtime.management_identity = None;
    store.publish_local_machine(&registered).await.unwrap();

    assert_eq!(store.machine(machine.id.as_str()).await.unwrap(), None);
    task.abort();
}

/// `machine` as its own daemon publishes it once joined, with its Management Identity.
fn joined(mut machine: Machine) -> Machine {
    machine.runtime.management_identity =
        Some(crate::management::ManagementSecret::generate().public_key());
    machine
}

/// Another listed Machine, joined, whose daemon advertises nothing.
fn joined_peer() -> Machine {
    let (mut peer, _) = participating_record();
    peer.id = MachineId::parse("c".repeat(32)).unwrap();
    peer.name = ployz_core::MachineName::parse("peer").unwrap();
    peer.subnet = "10.210.2.0/24".parse().unwrap();
    joined(peer)
}

/// A Registered row as `ployz server add` writes it: its runtime is the joiner's
/// own, so it advertises what that daemon serves.
fn cli_registered() -> (Machine, LocalMachineRecord) {
    let (mut machine, local) = participating_record();
    machine.runtime.capabilities = ployz_core::served_capabilities();
    (machine, local)
}

#[tokio::test]
async fn forget_of_a_registered_row_keeps_its_id_gone() {
    // with no peers, or a peer advertising nothing
    for peers in [vec![], vec![joined_peer()]] {
        let (store, task) = identity_store(corrosion_db()).await;
        // A Registered row as Cloud writes it, advertising nothing.
        let (machine, local) = participating_record();
        for peer in &peers {
            store.publish_local_machine(peer).await.unwrap();
        }
        store.publish_local_machine(&machine).await.unwrap();

        store.forget_machine(&machine.id).await.unwrap();

        assert_eq!(store.machine(machine.id.as_str()).await.unwrap(), None);
        store.publish_local_machine(&machine).await.unwrap();
        assert_eq!(store.machine(machine.id.as_str()).await.unwrap(), None);
        let publication = store.machine_publication().await;
        let caught_up = publishable_machine(&local, RuntimeOverlay::default()).unwrap();
        publication.publish(&caught_up).await.unwrap();
        drop(publication);
        assert_eq!(store.machine(machine.id.as_str()).await.unwrap(), None);
        task.abort();
    }
}

/// The guarded upsert of v0.3.11 to v0.3.16, verbatim (store.rs:297-301 at v0.3.16).
const OLDER_GUARDED_UPSERT: &str = "INSERT INTO machines (id, info) SELECT ?1, ?2 \
     WHERE EXISTS (SELECT 1 FROM machines WHERE id = ?1) \
     OR NOT EXISTS (SELECT 1 FROM cluster \
                    WHERE key LIKE 'forgotten:%' AND value = ?1) \
     ON CONFLICT (id) DO UPDATE SET info = excluded.info";

/// Write `machine`'s row as v0.3.11 to v0.3.16 wrote both a self-publish and a
/// Register: with [`OLDER_GUARDED_UPSERT`], so without the `self_published` mark.
pub(crate) async fn store_as_an_older_daemon(store: &ReplicatedStore, machine: &Machine) {
    store
        .api()
        .execute([Statement::new(
            OLDER_GUARDED_UPSERT,
            [
                json!(machine.id),
                json!(serde_json::to_string(machine).unwrap()),
            ],
        )])
        .await
        .unwrap();
}

#[tokio::test]
async fn an_older_entry_still_lists_a_forgotten_registered_row() {
    let (store, task) = identity_store(corrosion_db()).await;
    let (machine, local) = cli_registered();
    store.publish_local_machine(&machine).await.unwrap();
    store.forget_machine(&machine.id).await.unwrap();

    store
        .api()
        .execute([Statement::new(
            OLDER_GUARDED_UPSERT,
            [
                json!(machine.id),
                json!(serde_json::to_string(&machine).unwrap()),
            ],
        )])
        .await
        .unwrap();

    assert_eq!(
        store.machine(machine.id.as_str()).await.unwrap(),
        Some(machine.clone())
    );
    let publication = store.machine_publication().await;
    let caught_up = publishable_machine(&local, RuntimeOverlay::default()).unwrap();
    publication.publish(&caught_up).await.unwrap();
    drop(publication);
    assert_eq!(
        store.machine(machine.id.as_str()).await.unwrap(),
        Some(caught_up)
    );
    task.abort();
}

#[tokio::test]
async fn a_forgotten_registered_id_keeps_only_itself_off_the_list() {
    let (store, task) = identity_store(corrosion_db()).await;
    let (mut forgotten, _) = cli_registered();
    forgotten.id = MachineId::parse("12345678901234567890123456789012").unwrap();
    let mut other = forgotten.clone();
    other.id = MachineId::parse("12345678901234567890123456789099").unwrap();
    other.name = ployz_core::MachineName::parse("other").unwrap();
    other.subnet = "10.210.2.0/24".parse().unwrap();
    store.publish_local_machine(&forgotten).await.unwrap();
    store.forget_machine(&forgotten.id).await.unwrap();

    store.publish_local_machine(&other).await.unwrap();
    assert_eq!(store.machine(other.id.as_str()).await.unwrap(), Some(other));
    store.publish_local_machine(&forgotten).await.unwrap();
    assert_eq!(store.machine(forgotten.id.as_str()).await.unwrap(), None);

    store
        .machine_publication()
        .await
        .register(forgotten.clone())
        .await
        .unwrap();
    assert_eq!(store.machine(forgotten.id.as_str()).await.unwrap(), None);
    let republished = joined(forgotten);
    store.publish_local_machine(&republished).await.unwrap();
    assert_eq!(store.machine(republished.id.as_str()).await.unwrap(), None);
    task.abort();
}

#[tokio::test]
async fn a_register_does_not_take_back_the_forget_of_a_joined_row() {
    let (store, task) = identity_store(corrosion_db()).await;
    let (machine, local) = participating_record();
    let publication = store.machine_publication().await;
    let published = publishable_machine(&local, RuntimeOverlay::default()).unwrap();
    publication.publish(&published).await.unwrap();
    drop(publication);
    store.forget_machine(&machine.id).await.unwrap();

    store
        .machine_publication()
        .await
        .register(machine.clone())
        .await
        .unwrap();

    assert_eq!(store.machine(machine.id.as_str()).await.unwrap(), None);
    task.abort();
}

#[tokio::test]
async fn leave_writes_no_tombstone() {
    let (store, task) = identity_store(corrosion_db()).await;
    let (machine, local) = participating_record();
    let publication = store.machine_publication().await;
    let published = publishable_machine(&local, RuntimeOverlay::default()).unwrap();
    publication.publish(&published).await.unwrap();
    drop(publication);

    store.remove_machine(&machine.id).await.unwrap();
    assert_eq!(store.machine(machine.id.as_str()).await.unwrap(), None);

    store
        .machine_publication()
        .await
        .publish(&published)
        .await
        .unwrap();
    assert_eq!(
        store.machine(machine.id.as_str()).await.unwrap(),
        Some(published)
    );
    task.abort();
}

fn identity_container(machine_id: MachineId) -> ployz_core::ContainerObservation {
    serde_json::from_value(json!({
        "container_id": "c".repeat(64),
        "display_name": "service-c",
        "machine_id": machine_id,
        "namespace": "app",
        "kind": "service_container",
        "runtime": { "state": "created" },
        "resolved_spec": {
            "service_id": "d".repeat(32),
            "name": "service",
            "mode": { "mode": "replicated", "replicas": 1 },
            "container": { "image": "busybox", "pull_policy": "missing" }
        }
    }))
    .unwrap()
}

#[tokio::test]
async fn container_reads_reject_row_identity_and_owner_mismatches() {
    let machine = MachineId::parse("a".repeat(32)).unwrap();
    let container = identity_container(machine);
    for (id, owner) in [
        ("b".repeat(64), machine.to_string()),
        (container.container_id.to_string(), "b".repeat(32)),
        ("b".repeat(64), String::new()),
    ] {
        let db = corrosion_db();
        db.execute(
            "INSERT INTO containers (id, machine_id, container) VALUES (?, ?, ?)",
            rusqlite::params![id, owner, serde_json::to_string(&container).unwrap()],
        )
        .unwrap();
        let (store, task) = identity_store(db).await;
        let id = ployz_core::ContainerId::parse(id).unwrap();
        assert!(
            store.container(&id).await.is_err(),
            "single row accepted {id}/{owner}"
        );
        assert!(
            store.containers().await.is_err(),
            "list accepted {id}/{owner}"
        );
        if let Ok(owner) = MachineId::parse(&owner) {
            assert!(
                store
                    .machine_publication()
                    .await
                    .local_containers(&owner)
                    .await
                    .is_err(),
                "local inventory accepted {id}/{owner}"
            );
        }
        task.abort();
    }
}

#[tokio::test]
async fn volume_reads_reject_machine_qualified_identity_mismatches() {
    let machine = MachineId::parse("a".repeat(32)).unwrap();
    let volume = DockerVolume {
        id: DockerVolumeId {
            machine_id: machine,
            name: DockerVolumeName::parse("data").unwrap(),
        },
        options: BTreeMap::new(),
        labels: BTreeMap::new(),
        storage: ployz_core::DockerVolumeStorageObservation::Plain {
            driver: "local".into(),
        },
    };
    for (owner, name) in [
        (machine, "other"),
        (MachineId::parse("b".repeat(32)).unwrap(), "data"),
    ] {
        let db = corrosion_db();
        db.execute(
            "INSERT INTO volumes (machine_id, name, volume) VALUES (?, ?, ?)",
            rusqlite::params![
                owner.as_str(),
                name,
                serde_json::to_string(&volume).unwrap()
            ],
        )
        .unwrap();
        let (store, task) = identity_store(db).await;
        let id = DockerVolumeId {
            machine_id: owner,
            name: DockerVolumeName::parse(name).unwrap(),
        };
        assert!(
            store.volume(&id).await.is_err(),
            "single row accepted {owner}/{name}"
        );
        assert!(
            store.volumes().await.is_err(),
            "list accepted {owner}/{name}"
        );
        assert!(
            store
                .machine_publication()
                .await
                .local_volumes(&owner)
                .await
                .is_err(),
            "local inventory accepted {owner}/{name}"
        );
        task.abort();
    }
}

#[tokio::test]
async fn store_preserves_published_identities_and_keyed_incomplete_rows() {
    let machine: Machine = serde_json::from_value(json!({
        "id": "a".repeat(32), "name": "peer", "subnet": "10.210.1.0/24",
        "labels": {}, "accepts_builds": true, "accepts_services": true, "accepts_ingress": true,
        "public_key": vec![1; 32], "advertised_endpoints": []
    }))
    .unwrap();
    let container = identity_container(machine.id);
    let volume = DockerVolume {
        id: DockerVolumeId {
            machine_id: machine.id,
            name: DockerVolumeName::parse("data").unwrap(),
        },
        options: BTreeMap::new(),
        labels: BTreeMap::new(),
        storage: ployz_core::DockerVolumeStorageObservation::Plain {
            driver: "local".into(),
        },
    };
    let incomplete_machine = MachineId::parse("b".repeat(32)).unwrap();
    let incomplete_container = ployz_core::ContainerId::parse("e".repeat(64)).unwrap();
    let unowned_container = ployz_core::ContainerId::parse("f".repeat(64)).unwrap();
    let incomplete_volume = DockerVolumeId {
        machine_id: machine.id,
        name: DockerVolumeName::parse("pending").unwrap(),
    };
    let db = corrosion_db();
    db.execute(
        "INSERT INTO machines (id) VALUES (?)",
        [incomplete_machine.as_str()],
    )
    .unwrap();
    db.execute(
        "INSERT INTO containers (id, machine_id) VALUES (?, ?)",
        rusqlite::params![incomplete_container.as_str(), machine.id.as_str()],
    )
    .unwrap();
    db.execute(
        "INSERT INTO containers (id) VALUES (?)",
        [unowned_container.as_str()],
    )
    .unwrap();
    let unplaced_container = ployz_core::ContainerId::parse("d".repeat(64)).unwrap();
    let mut documented = serde_json::to_value(identity_container(machine.id)).unwrap();
    documented
        .as_object_mut()
        .unwrap()
        .insert("container_id".into(), json!(unplaced_container));
    db.execute(
        "INSERT INTO containers (id, container) VALUES (?, ?)",
        rusqlite::params![unplaced_container.as_str(), documented.to_string()],
    )
    .unwrap();
    db.execute(
        "INSERT INTO volumes (machine_id, name) VALUES (?, ?)",
        rusqlite::params![machine.id.as_str(), incomplete_volume.name.as_str()],
    )
    .unwrap();
    let (store, task) = identity_store(db).await;
    store.publish_local_machine(&machine).await.unwrap();
    store.publish_container(&container).await.unwrap();
    store.publish_volume(&volume).await.unwrap();
    assert_eq!(
        store.machine(machine.id.as_str()).await.unwrap(),
        Some(machine.clone())
    );
    assert_eq!(
        store.container(&container.container_id).await.unwrap(),
        Some(container.clone())
    );
    assert_eq!(
        store.volume(&volume.id).await.unwrap(),
        Some(volume.clone())
    );
    assert_eq!(
        store.machine(incomplete_machine.as_str()).await.unwrap(),
        None
    );
    assert_eq!(store.container(&incomplete_container).await.unwrap(), None);
    assert_eq!(store.container(&unowned_container).await.unwrap(), None);
    assert_eq!(store.container(&unplaced_container).await.unwrap(), None);
    assert_eq!(store.volume(&incomplete_volume).await.unwrap(), None);
    assert_eq!(
        store.machines().await.unwrap(),
        super::ReplicatedObservations {
            observations: vec![machine.clone()],
            incomplete_ids: vec![incomplete_machine]
        }
    );
    assert_eq!(
        store.containers().await.unwrap(),
        super::ReplicatedObservations {
            observations: vec![container.clone()],
            incomplete_ids: vec![unplaced_container, incomplete_container, unowned_container]
        }
    );
    assert_eq!(
        store.volumes().await.unwrap(),
        super::ReplicatedObservations {
            observations: vec![volume.clone()],
            incomplete_ids: vec![incomplete_volume.clone()]
        }
    );
    let publication = store.machine_publication().await;
    let local_containers = publication.local_containers(&machine.id).await.unwrap();
    assert_eq!(
        local_containers.ids().copied().collect::<Vec<_>>(),
        vec![container.container_id, incomplete_container]
    );
    assert_eq!(
        local_containers.observations.get(&container.container_id),
        Some(&container)
    );
    let local_volumes = publication.local_volumes(&machine.id).await.unwrap();
    assert_eq!(local_volumes.get(&volume.id.name), Some(Some(&volume)));
    assert_eq!(local_volumes.get(&incomplete_volume.name), Some(None));
    let index = store
        .api()
        .query(super::Statement::new(
            "SELECT service_id, service_name FROM containers WHERE id = ?",
            [json!(container.container_id)],
        ))
        .await
        .unwrap();
    assert_eq!(
        index.rows(["service_id", "service_name"]).unwrap(),
        vec![[json!("d".repeat(32)), json!("service")]]
    );
    task.abort();
}

#[tokio::test]
async fn a_service_read_lists_only_the_rows_of_that_qualified_service() {
    let machine = MachineId::parse("a".repeat(32)).unwrap();
    let row = |id: char, namespace: &str, service_id: char| {
        let mut row = identity_container(machine).into_parts();
        row.container_id = ContainerId::parse(id.to_string().repeat(64)).unwrap();
        row.namespace = ployz_core::Namespace::parse(namespace).unwrap();
        row.resolved_spec.service_id =
            ployz_core::ServiceId::parse(service_id.to_string().repeat(32)).unwrap();
        serde_json::to_value(row).unwrap()
    };
    let insert = |db: &rusqlite::Connection, id: char, owner: &str, document: String| {
        db.execute(
            "INSERT INTO containers (id, machine_id, container) VALUES (?, ?, ?)",
            rusqlite::params![id.to_string().repeat(64), owner, document],
        )
        .unwrap();
    };
    let service = QualifiedService::parse("app/service").unwrap();
    let db = corrosion_db();
    insert(&db, '1', machine.as_str(), row('1', "app", 'd').to_string());
    insert(&db, '2', machine.as_str(), row('2', "app", 'e').to_string());
    insert(
        &db,
        '3',
        machine.as_str(),
        row('3', "other", 'd').to_string(),
    );
    insert(&db, '4', "", row('4', "app", 'd').to_string());
    insert(&db, '5', machine.as_str(), "{}".to_owned());
    insert(
        &db,
        '6',
        machine.as_str(),
        row('7', "other", 'd').to_string(),
    );
    let (store, task) = identity_store(db).await;
    let read = store.service_containers(&service).await.unwrap();
    let id = |id: char| ContainerId::parse(id.to_string().repeat(64)).unwrap();
    assert_eq!(
        read.observations
            .iter()
            .map(|observed| observed.container_id)
            .collect::<Vec<_>>(),
        vec![id('1'), id('2')]
    );
    assert_eq!(read.incomplete_ids, vec![id('4')]);
    assert!(store.containers().await.is_err());
    task.abort();

    let mut undecodable = row('8', "app", 'd');
    undecodable.as_object_mut().unwrap().remove("kind");
    for (id, owner, document) in [
        ('1', "b".repeat(32), row('1', "app", 'd')),
        ('8', machine.to_string(), undecodable),
    ] {
        let db = corrosion_db();
        insert(&db, id, &owner, document.to_string());
        let (store, task) = identity_store(db).await;
        assert!(store.service_containers(&service).await.is_err(), "{id}");
        task.abort();
    }
}

#[tokio::test]
async fn a_named_volume_read_lists_only_those_names() {
    let volume = |machine: char, name: &str| DockerVolume {
        id: DockerVolumeId {
            machine_id: MachineId::parse(machine.to_string().repeat(32)).unwrap(),
            name: DockerVolumeName::parse(name).unwrap(),
        },
        options: BTreeMap::new(),
        labels: BTreeMap::new(),
        storage: ployz_core::DockerVolumeStorageObservation::Plain {
            driver: "local".into(),
        },
    };
    let (store, task) = identity_store(corrosion_db()).await;
    for published in [
        volume('a', "data"),
        volume('b', "data"),
        volume('a', "logs"),
        volume('b', "cache"),
    ] {
        store.publish_volume(&published).await.unwrap();
    }
    let names = ["data", "cache", "absent"].map(|name| DockerVolumeName::parse(name).unwrap());
    let read = store
        .named_volumes(&names.iter().collect::<Vec<_>>())
        .await
        .unwrap();
    assert_eq!(
        read.observations,
        vec![
            volume('a', "data"),
            volume('b', "cache"),
            volume('b', "data")
        ]
    );
    assert!(
        store
            .named_volumes(&[])
            .await
            .unwrap()
            .observations
            .is_empty()
    );
    task.abort();

    let db = corrosion_db();
    db.execute(
        "INSERT INTO volumes (machine_id, name, volume) VALUES (?, ?, ?)",
        rusqlite::params![
            "b".repeat(32),
            "other",
            serde_json::to_string(&volume('b', "data")).unwrap()
        ],
    )
    .unwrap();
    let (store, task) = identity_store(db).await;
    assert!(store.named_volumes(&[&names[0]]).await.is_err());
    task.abort();
}

/// A newer Machine may add optional fields to any replicated body; this reader
/// must still recover every value it knows.
#[tokio::test]
async fn replicated_bodies_ignore_fields_from_newer_machines() {
    fn with_future_field(mut body: serde_json::Value) -> String {
        body.as_object_mut()
            .unwrap()
            .insert("added_by_a_newer_machine".into(), json!({"any": [1]}));
        body.to_string()
    }
    let machine: Machine = serde_json::from_value(json!({
        "id": "a".repeat(32), "name": "peer", "subnet": "10.210.1.0/24",
        "labels": {}, "accepts_builds": true, "accepts_services": true, "accepts_ingress": true,
        "public_key": vec![1; 32], "advertised_endpoints": []
    }))
    .unwrap();
    let container = identity_container(machine.id);
    let volume = DockerVolume {
        id: DockerVolumeId {
            machine_id: machine.id,
            name: DockerVolumeName::parse("data").unwrap(),
        },
        options: BTreeMap::new(),
        labels: BTreeMap::new(),
        storage: ployz_core::DockerVolumeStorageObservation::Plain {
            driver: "local".into(),
        },
    };
    let hostname = IngressHost::parse("app.example.com").unwrap();
    let mut container_body = serde_json::to_value(&container).unwrap();
    container_body
        .get_mut("resolved_spec")
        .and_then(serde_json::Value::as_object_mut)
        .unwrap()
        .insert("added_by_a_newer_machine".into(), json!(true));
    let db = corrosion_db();
    db.execute(
        "INSERT INTO machines (id, info) VALUES (?, ?)",
        rusqlite::params![
            machine.id.as_str(),
            with_future_field(serde_json::to_value(&machine).unwrap())
        ],
    )
    .unwrap();
    db.execute(
        "INSERT INTO containers (id, machine_id, container) VALUES (?, ?, ?)",
        rusqlite::params![
            container.container_id.as_str(),
            machine.id.as_str(),
            with_future_field(container_body)
        ],
    )
    .unwrap();
    db.execute(
        "INSERT INTO volumes (machine_id, name, volume) VALUES (?, ?, ?)",
        rusqlite::params![
            machine.id.as_str(),
            volume.id.name.as_str(),
            with_future_field(serde_json::to_value(&volume).unwrap())
        ],
    )
    .unwrap();
    db.execute(
        "INSERT INTO certificates (hostname, body) VALUES (?, ?)",
        rusqlite::params![
            hostname.as_str(),
            with_future_field(json!({"last_error": "refused"}))
        ],
    )
    .unwrap();
    let (store, task) = identity_store(db).await;
    assert_eq!(
        store.machine(machine.id.as_str()).await.unwrap(),
        Some(machine)
    );
    assert_eq!(
        store.container(&container.container_id).await.unwrap(),
        Some(container)
    );
    assert_eq!(store.volume(&volume.id).await.unwrap(), Some(volume));
    assert_eq!(
        store.certificate_row(&hostname).await.unwrap().last_error(),
        Some("refused")
    );
    task.abort();
}

#[tokio::test]
async fn certificate_rows_round_trip_material_and_refusal_through_the_store() {
    let db = corrosion_db();
    let (store, task) = identity_store(db).await;
    let hostname = IngressHost::parse("app.example.com").unwrap();
    let pair = rcgen::generate_simple_self_signed([hostname.as_str().to_owned()]).unwrap();
    let material =
        super::CertificateMaterial::parse(pair.cert.pem(), pair.signing_key.serialize_pem())
            .unwrap();
    store
        .publish_certificate(&hostname, &material, ployz_core::ClusterRoute::Direct)
        .await
        .unwrap();
    store
        .record_certificate_error(&hostname, "policy refused")
        .await
        .unwrap();
    let row = store.certificate_row(&hostname).await.unwrap();
    assert_eq!(row.material(), Some(&material));
    assert_eq!(row.last_error(), Some("policy refused"));
    assert_eq!(
        store.certificates().await.unwrap(),
        BTreeMap::from([(CertificateHost::from(hostname), material)])
    );
    task.abort();
}

#[tokio::test]
async fn a_failed_renewal_keeps_its_material_and_backs_off() {
    let db = corrosion_db();
    let (store, task) = identity_store(db).await;
    let hostname = IngressHost::parse("app.example.com").unwrap();
    let pair = rcgen::generate_simple_self_signed([hostname.as_str().to_owned()]).unwrap();
    let material =
        super::CertificateMaterial::parse(pair.cert.pem(), pair.signing_key.serialize_pem())
            .unwrap();
    store
        .publish_certificate(&hostname, &material, ployz_core::ClusterRoute::Direct)
        .await
        .unwrap();
    // Another Machine's renewal is presenting its challenge meanwhile.
    let challenge = super::CertificateChallenge::parse(
        "LoqXcYV8q5ONbJQxbmR7SCTNo3tiAXDfowyjxAjEuX0",
        "LoqXcYV8q5ONbJQxbmR7SCTNo3tiAXDfowyjxAjEuX0.AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
    )
    .unwrap();
    store
        .publish_certificate_challenge(&hostname, &challenge)
        .await
        .unwrap();
    let clock = IssuanceClock::new(1, SystemTime::UNIX_EPOCH, IssuanceFailure::Authority);
    store
        .record_renewal_failure(&hostname, &material, "ACME request failed", clock)
        .await
        .unwrap();
    let row = store.certificate_row(&hostname).await.unwrap();
    assert_eq!(row.material(), Some(&material));
    assert_eq!(row.challenge(), Some(&challenge));
    assert_eq!(row.last_error(), Some("ACME request failed"));
    assert_eq!(row.clock(), Some(clock));

    // Another Machine renewed meanwhile: its new material carries no stale failure.
    let pair = rcgen::generate_simple_self_signed([hostname.as_str().to_owned()]).unwrap();
    let renewed =
        super::CertificateMaterial::parse(pair.cert.pem(), pair.signing_key.serialize_pem())
            .unwrap();
    store
        .publish_certificate(&hostname, &renewed, ployz_core::ClusterRoute::Direct)
        .await
        .unwrap();
    store
        .record_renewal_failure(&hostname, &material, "ACME request failed", clock)
        .await
        .unwrap();
    let row = store.certificate_row(&hostname).await.unwrap();
    assert_eq!(row.material(), Some(&renewed));
    assert_eq!(row.last_error(), None);
    task.abort();
}

#[tokio::test]
async fn published_material_is_left_alone_by_acme_and_clear_hands_it_back() {
    let db = corrosion_db();
    let (store, task) = identity_store(db).await;
    let hostname = IngressHost::parse("app.example.com").unwrap();
    let published_name = CertificateHost::from(hostname.clone());
    let material = |name: &str| {
        let pair = rcgen::generate_simple_self_signed([name.to_owned()]).unwrap();
        super::CertificateMaterial::parse(pair.cert.pem(), pair.signing_key.serialize_pem())
            .unwrap()
    };
    let published = material("app.example.com");
    store
        .publish_certificate_material(&published_name, published.clone())
        .await
        .unwrap();

    store
        .publish_certificate(
            &hostname,
            &material("app.example.com"),
            ployz_core::ClusterRoute::Direct,
        )
        .await
        .unwrap();
    store
        .publish_certificate_challenge(
            &hostname,
            &super::CertificateChallenge::parse(
                "LoqXcYV8q5ONbJQxbmR7SCTNo3tiAXDfowyjxAjEuX0",
                "LoqXcYV8q5ONbJQxbmR7SCTNo3tiAXDfowyjxAjEuX0.AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            )
            .unwrap(),
        )
        .await
        .unwrap();
    store
        .record_certificate_error(&hostname, "policy refused")
        .await
        .unwrap();
    assert_eq!(
        store.certificate_row(&hostname).await.unwrap(),
        super::CertificateRow::Published(published)
    );

    let wildcard = CertificateHost::parse("*.example.com").unwrap();
    let wildcard_material = material("*.example.com");
    store
        .publish_certificate_material(&wildcard, wildcard_material.clone())
        .await
        .unwrap();
    assert_eq!(
        store.certificates().await.unwrap().get("*.example.com"),
        Some(&wildcard_material)
    );

    store
        .clear_published_certificate(&published_name)
        .await
        .unwrap();
    assert_eq!(store.certificate(&hostname).await.unwrap(), None);
    let issued = material("app.example.com");
    store
        .publish_certificate(&hostname, &issued, ployz_core::ClusterRoute::Direct)
        .await
        .unwrap();
    store
        .clear_published_certificate(&published_name)
        .await
        .unwrap();
    assert_eq!(store.certificate(&hostname).await.unwrap(), Some(issued));
    task.abort();
}

#[tokio::test]
async fn container_rows_expose_rotation_and_gen_against_the_schema() {
    let (store, task) = identity_store(corrosion_db()).await;
    let machine = MachineId::parse("a".repeat(32)).unwrap();
    let observation = |id: &str, extra: serde_json::Value| -> ployz_core::ContainerObservation {
        let mut parts = json!({
            "container_id": id.repeat(64),
            "display_name": "api-1",
            "machine_id": machine,
            "namespace": "app",
            "kind": "service_container",
            "runtime": {"state": "running", "health": "healthy"},
            "resolved_spec": crate::docker::test_support::spec_with_sources(vec![]),
        });
        parts
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        serde_json::from_value(parts).unwrap()
    };
    store
        .machine_publication()
        .await
        .apply_container_rows(
            &machine,
            &[],
            &[
                observation("b", json!({"rotation": "in", "gen": 2})),
                observation("c", json!({})),
            ],
        )
        .await
        .unwrap();

    let rows = store
        .api()
        .query(Statement::new(
            "SELECT rotation, gen FROM containers ORDER BY id",
            [],
        ))
        .await
        .unwrap()
        .rows(["rotation", "gen"])
        .unwrap();
    assert_eq!(
        rows,
        vec![
            [json!("in"), json!(2)],
            [serde_json::Value::Null, serde_json::Value::Null]
        ]
    );
    task.abort();
}

/// A signed copy's name outlives the copy: removing every row of it keeps the name, and an
/// unsigned copy keeps none.
#[tokio::test]
async fn a_published_signed_copy_keeps_its_name_after_it_is_removed() {
    let (store, task) = identity_store(corrosion_db()).await;
    let machine = MachineId::parse("a".repeat(32)).unwrap();
    let observation = |id: &str, name: &str, admission: &str| -> ployz_core::ContainerObservation {
        let mut spec = crate::docker::test_support::spec_with_sources(vec![]);
        spec.name = ployz_core::ServiceName::parse(name).unwrap();
        serde_json::from_value(json!({
            "container_id": id.repeat(64),
            "display_name": format!("{name}-1"),
            "machine_id": machine,
            "namespace": "app",
            "kind": "service_container",
            "runtime": {"state": "running", "health": "healthy"},
            "resolved_spec": spec,
            "admission": admission,
        }))
        .unwrap()
    };
    let (db, web) = (
        observation("b", "db", "signed"),
        observation("c", "web", "free"),
    );
    let publication = store.machine_publication().await;
    publication
        .apply_container_rows(&machine, &[], &[db.clone(), web.clone()])
        .await
        .unwrap();
    publication
        .apply_container_rows(&machine, &[db.container_id, web.container_id], &[])
        .await
        .unwrap();

    let kept = store.signed_services().await.unwrap();
    assert!(kept.contains(&db.identity()));
    assert!(!kept.contains(&web.identity()));
    task.abort();
}

/// A Server forgotten before it finished joining stays gone: a resent Register writes no
/// row, and neither does the Server's own publish once it catches up.
#[tokio::test]
async fn a_server_forgotten_while_joining_stays_gone_through_a_resent_register() {
    let (store, task) = identity_store(corrosion_db()).await;
    let (machine, local) = participating_record();
    let claimed = joined(machine.clone());
    store
        .machine_publication()
        .await
        .register(claimed.clone())
        .await
        .unwrap();
    assert_eq!(
        store.machine(machine.id.as_str()).await.unwrap(),
        Some(machine.clone())
    );
    store.forget_machine(&machine.id).await.unwrap();
    store
        .machine_publication()
        .await
        .register(claimed)
        .await
        .unwrap();
    assert_eq!(store.machine(machine.id.as_str()).await.unwrap(), None);
    let caught_up = publishable_machine(&local, RuntimeOverlay::default()).unwrap();
    store.publish_local_machine(&caught_up).await.unwrap();
    assert_eq!(store.machine(machine.id.as_str()).await.unwrap(), None);
    task.abort();
}

/// A leaving Machine marks its own row in place, so the row is still its own publish,
/// and a Register for it under its key leaves it, `leaving` included.
#[tokio::test]
async fn a_register_keeps_the_leaving_mark_of_a_row_its_machine_published() {
    let (store, task) = identity_store(corrosion_db()).await;
    let (machine, local) = participating_record();
    let publication = store.machine_publication().await;
    let mut published = publishable_machine(&local, RuntimeOverlay::default()).unwrap();
    publication.publish(&published).await.unwrap();
    publication.mark_leaving(&machine.id, true).await.unwrap();
    publication.register(machine.clone()).await.unwrap();
    drop(publication);
    published.runtime.leaving = true;
    assert_eq!(
        store.machine(machine.id.as_str()).await.unwrap(),
        Some(published)
    );
    task.abort();
}

/// `id`'s row as this store reads it back: whether it names no daemon version and
/// whether it is marked leaving, beside the standing it decodes to; `None` when there
/// is no row.
async fn read_back(store: &ReplicatedStore, id: &MachineId) -> Option<((bool, bool), RowStanding)> {
    store.machine(id.as_str()).await.unwrap().map(|row| {
        (
            (row.runtime.daemon_version.is_empty(), row.runtime.leaving),
            row.standing(),
        )
    })
}

/// Each row written through the store's own statements, and row 10 through an older
/// daemon's upsert, read back: whether it names no daemon version and whether it is
/// marked leaving, and the standing that decodes from them. Row 2 is a leaving row
/// that names no version.
#[tokio::test]
async fn each_written_machine_row_decodes_to_its_standing() {
    use RowStanding::{Leaving, Registered, Versioned};

    let (store, task) = identity_store(corrosion_db()).await;
    // Cloud's Register writes an empty runtime.
    let (cloud_shaped, local) = participating_record();
    let id = cloud_shaped.id;
    // The CLI's own Register, from `ployz server add --standalone`, writes the
    // joiner's runtime, version included.
    let mut cli_shaped = cloud_shaped.clone();
    cli_shaped.runtime.daemon_version = "0.3.17".into();
    let mut published = publishable_machine(&local, RuntimeOverlay::default()).unwrap();
    published.runtime.daemon_version = "0.3.17".into();
    let mut rekeyed = cloud_shaped.clone();
    rekeyed.public_key = crate::network::WireGuardPrivateKey::from_bytes([1; 32]).public_key();

    let publication = || store.machine_publication();
    let read = || read_back(&store, &id);

    publication()
        .await
        .register(cloud_shaped.clone())
        .await
        .unwrap();
    assert_eq!(
        read().await,
        Some(((true, false), Registered)),
        "row 1: Cloud's Register"
    );

    publication().await.mark_leaving(&id, true).await.unwrap();
    assert_eq!(
        read().await,
        Some(((true, true), Leaving { versioned: false })),
        "row 2: marked leaving"
    );

    publication().await.mark_leaving(&id, false).await.unwrap();
    assert_eq!(
        read().await,
        Some(((true, false), Registered)),
        "row 3: leaving mark removed"
    );

    publication()
        .await
        .register(cli_shaped.clone())
        .await
        .unwrap();
    assert_eq!(
        read().await,
        Some(((false, false), Versioned)),
        "row 4: the CLI's Register"
    );

    publication().await.publish(&published).await.unwrap();
    assert_eq!(
        read().await,
        Some(((false, false), Versioned)),
        "row 5: its own publish"
    );

    publication()
        .await
        .register(cloud_shaped.clone())
        .await
        .unwrap();
    assert_eq!(
        read().await,
        Some(((false, false), Versioned)),
        "row 6: Cloud's Register under its key keeps its own publish"
    );

    publication().await.mark_leaving(&id, true).await.unwrap();
    publication()
        .await
        .register(cloud_shaped.clone())
        .await
        .unwrap();
    assert_eq!(
        read().await,
        Some(((false, true), Leaving { versioned: true })),
        "row 7: Cloud's Register under its key keeps its own publish, marked leaving"
    );

    publication().await.mark_leaving(&id, false).await.unwrap();
    assert_eq!(
        read().await,
        Some(((false, false), Versioned)),
        "row 8: leaving mark removed"
    );

    publication().await.register(rekeyed).await.unwrap();
    assert_eq!(
        read().await,
        Some(((true, false), Registered)),
        "row 9: Cloud's Register under another key replaces its own publish"
    );

    store_as_an_older_daemon(&store, &cli_shaped).await;
    assert_eq!(
        read().await,
        Some(((false, false), Versioned)),
        "row 10: an older daemon's upsert, without the `self_published` mark"
    );

    publication()
        .await
        .register(cloud_shaped.clone())
        .await
        .unwrap();
    assert_eq!(
        read().await,
        Some(((true, false), Registered)),
        "row 11: Cloud's Register under its key replaces a row without the `self_published` mark"
    );

    store.forget_machine(&id).await.unwrap();
    assert_eq!(read().await, None, "row 12: forgotten");

    publication().await.register(cloud_shaped).await.unwrap();
    assert_eq!(
        read().await,
        None,
        "row 13: Cloud's Register leaves the forget standing"
    );
    task.abort();
}

/// `row`'s read, the one an ACME writer makes before it writes.
const CERTIFICATE_READ: &str = "SELECT body FROM certificates WHERE hostname = ?";

fn certificate_material(hostname: &IngressHost) -> super::CertificateMaterial {
    let pair = rcgen::generate_simple_self_signed([hostname.as_str().to_owned()]).unwrap();
    super::CertificateMaterial::parse(pair.cert.pem(), pair.signing_key.serialize_pem()).unwrap()
}

fn certificate_challenge() -> super::CertificateChallenge {
    super::CertificateChallenge::parse(
        "LoqXcYV8q5ONbJQxbmR7SCTNo3tiAXDfowyjxAjEuX0",
        "LoqXcYV8q5ONbJQxbmR7SCTNo3tiAXDfowyjxAjEuX0.AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
    )
    .unwrap()
}

/// Run `late` with its certificate read held, land `landing` between that read and its write,
/// then let `late` finish.
async fn certificate_race<Late, Landing>(
    store: &ReplicatedStore,
    hold: &QueryHold,
    late: impl FnOnce(ReplicatedStore) -> Late,
    landing: Landing,
) where
    Late: std::future::Future + Send + 'static,
    Late::Output: Send + 'static,
    Landing: std::future::Future,
{
    let gate = hold.hold(CERTIFICATE_READ, 1);
    let late = tokio::spawn(late(store.clone()));
    gate.wait().await;
    landing.await;
    gate.wait().await;
    late.await.unwrap();
}

#[tokio::test]
async fn a_late_acme_certificate_write_leaves_a_newer_publish() {
    let (store, hold, task) = held_identity_store(corrosion_db()).await;
    let hostname = IngressHost::parse("app.example.com").unwrap();
    let acme = certificate_material(&hostname);
    let published = certificate_material(&hostname);
    certificate_race(
        &store,
        &hold,
        {
            let hostname = hostname.clone();
            move |store| async move {
                store
                    .publish_certificate(&hostname, &acme, ployz_core::ClusterRoute::Direct)
                    .await
                    .unwrap();
            }
        },
        async {
            store
                .publish_certificate_material(
                    &CertificateHost::from(hostname.clone()),
                    published.clone(),
                )
                .await
                .unwrap();
        },
    )
    .await;
    assert_eq!(
        store.certificate_row(&hostname).await.unwrap(),
        super::CertificateRow::Published(published),
        "the late ACME write replaced the newer Publish"
    );
    task.abort();
}

#[tokio::test]
async fn a_late_certificate_challenge_leaves_a_newer_publish() {
    let (store, hold, task) = held_identity_store(corrosion_db()).await;
    let hostname = IngressHost::parse("app.example.com").unwrap();
    store
        .publish_certificate(
            &hostname,
            &certificate_material(&hostname),
            ployz_core::ClusterRoute::Direct,
        )
        .await
        .unwrap();
    let published = certificate_material(&hostname);
    certificate_race(
        &store,
        &hold,
        {
            let hostname = hostname.clone();
            move |store| async move {
                store
                    .publish_certificate_challenge(&hostname, &certificate_challenge())
                    .await
                    .unwrap();
            }
        },
        async {
            store
                .publish_certificate_material(
                    &CertificateHost::from(hostname.clone()),
                    published.clone(),
                )
                .await
                .unwrap();
        },
    )
    .await;
    assert_eq!(
        store.certificate_row(&hostname).await.unwrap(),
        super::CertificateRow::Published(published),
        "the late challenge replaced the newer Publish"
    );
    task.abort();
}

#[tokio::test]
async fn a_late_certificate_error_leaves_a_newer_publish() {
    let (store, hold, task) = held_identity_store(corrosion_db()).await;
    let hostname = IngressHost::parse("app.example.com").unwrap();
    store
        .publish_certificate(
            &hostname,
            &certificate_material(&hostname),
            ployz_core::ClusterRoute::Direct,
        )
        .await
        .unwrap();
    let published = certificate_material(&hostname);
    certificate_race(
        &store,
        &hold,
        {
            let hostname = hostname.clone();
            move |store| async move {
                store
                    .record_certificate_error(&hostname, "policy refused")
                    .await
                    .unwrap();
            }
        },
        async {
            store
                .publish_certificate_material(
                    &CertificateHost::from(hostname.clone()),
                    published.clone(),
                )
                .await
                .unwrap();
        },
    )
    .await;
    assert_eq!(
        store.certificate_row(&hostname).await.unwrap(),
        super::CertificateRow::Published(published),
        "the late policy refusal replaced the newer Publish"
    );
    task.abort();
}

// In this test and the next, this Machine's `publish_certificate` stands in for material another
// Machine issued and replication delivered. One daemon never races its own failure record or
// challenge against its own issue for one hostname.
#[tokio::test]
async fn a_late_certificate_failure_leaves_newly_issued_material() {
    let (store, hold, task) = held_identity_store(corrosion_db()).await;
    let hostname = IngressHost::parse("app.example.com").unwrap();
    let clock = IssuanceClock::new(1, SystemTime::UNIX_EPOCH, IssuanceFailure::Authority);
    store
        .record_order_failure(&hostname, "ACME request failed", clock)
        .await
        .unwrap();
    let issued = certificate_material(&hostname);
    certificate_race(
        &store,
        &hold,
        {
            let hostname = hostname.clone();
            move |store| async move {
                store
                    .record_order_failure(&hostname, "ACME request failed", clock)
                    .await
                    .unwrap();
            }
        },
        async {
            store
                .publish_certificate(&hostname, &issued, ployz_core::ClusterRoute::Direct)
                .await
                .unwrap();
        },
    )
    .await;
    assert_eq!(
        store.certificate_row(&hostname).await.unwrap().material(),
        Some(&issued),
        "the late failure record dropped the newly issued material"
    );
    task.abort();
}

#[tokio::test]
async fn a_late_certificate_challenge_keeps_newly_issued_material() {
    let (store, hold, task) = held_identity_store(corrosion_db()).await;
    let hostname = IngressHost::parse("app.example.com").unwrap();
    let issued = certificate_material(&hostname);
    certificate_race(
        &store,
        &hold,
        {
            let hostname = hostname.clone();
            move |store| async move {
                store
                    .publish_certificate_challenge(&hostname, &certificate_challenge())
                    .await
                    .unwrap();
            }
        },
        async {
            store
                .publish_certificate(&hostname, &issued, ployz_core::ClusterRoute::Direct)
                .await
                .unwrap();
        },
    )
    .await;
    let row = store.certificate_row(&hostname).await.unwrap();
    assert_eq!(
        row.material(),
        Some(&issued),
        "the late challenge dropped the newly issued material"
    );
    assert_eq!(row.challenge(), Some(&certificate_challenge()));
    task.abort();
}

/// The body text this store's replica holds for `hostname`.
async fn stored_certificate_body(store: &ReplicatedStore, hostname: &IngressHost) -> String {
    let rows = store
        .api()
        .query(Statement::new(CERTIFICATE_READ, [json!(hostname.as_str())]))
        .await
        .unwrap()
        .rows(["body"])
        .unwrap();
    let [[body]] = rows.as_slice() else {
        panic!("{hostname} has no certificate row");
    };
    body.as_str().unwrap().to_owned()
}

#[tokio::test]
async fn an_acme_certificate_write_over_no_row_inserts_it() {
    let (store, task) = identity_store(corrosion_db()).await;
    let hostname = IngressHost::parse("app.example.com").unwrap();
    assert_eq!(
        store
            .publish_certificate_challenge(&hostname, &certificate_challenge())
            .await
            .unwrap(),
        super::AcmeWrite::Changed
    );
    assert_eq!(
        store.certificate_row(&hostname).await.unwrap().challenge(),
        Some(&certificate_challenge())
    );
    task.abort();
}

#[tokio::test]
async fn an_acme_certificate_write_lands_over_the_schema_default_body() {
    let db = corrosion_db();
    db.execute(
        "INSERT INTO certificates (hostname) VALUES (?)",
        ["app.example.com"],
    )
    .unwrap();
    let (store, task) = identity_store(db).await;
    let hostname = IngressHost::parse("app.example.com").unwrap();
    assert_eq!(stored_certificate_body(&store, &hostname).await, "{}");
    assert_eq!(
        store
            .record_certificate_error(&hostname, "policy refused")
            .await
            .unwrap(),
        super::AcmeWrite::Changed
    );
    assert_eq!(
        store.certificate_row(&hostname).await.unwrap(),
        super::CertificateRow::default().with_error("policy refused")
    );
    task.abort();
}

#[tokio::test]
async fn an_acme_certificate_write_lands_over_a_newer_daemons_body() {
    let db = corrosion_db();
    db.execute(
        "INSERT INTO certificates (hostname, body) VALUES (?, ?)",
        rusqlite::params![
            "app.example.com",
            json!({"last_error": "refused", "future_field": {"from": "a newer daemon"}})
                .to_string()
        ],
    )
    .unwrap();
    let (store, task) = identity_store(db).await;
    let hostname = IngressHost::parse("app.example.com").unwrap();
    let issued = certificate_material(&hostname);
    assert_eq!(
        store
            .publish_certificate(&hostname, &issued, ployz_core::ClusterRoute::Direct)
            .await
            .unwrap(),
        super::AcmeWrite::Changed
    );
    assert_eq!(
        store.certificate_row(&hostname).await.unwrap(),
        super::CertificateRow::issued(issued, ployz_core::ClusterRoute::Direct)
    );
    task.abort();
}

#[tokio::test]
async fn issued_certificate_material_already_on_the_row_is_kept() {
    let (store, task) = identity_store(corrosion_db()).await;
    let hostname = IngressHost::parse("app.example.com").unwrap();
    let issued = certificate_material(&hostname);
    store
        .publish_certificate(&hostname, &issued, ployz_core::ClusterRoute::Direct)
        .await
        .unwrap();
    let before = stored_certificate_body(&store, &hostname).await;
    assert_eq!(
        store
            .publish_certificate(&hostname, &issued, ployz_core::ClusterRoute::Direct)
            .await
            .unwrap(),
        super::AcmeWrite::Kept
    );
    assert_eq!(stored_certificate_body(&store, &hostname).await, before);
    task.abort();
}

#[tokio::test]
async fn a_certificate_challenge_already_on_the_row_is_kept() {
    let (store, task) = identity_store(corrosion_db()).await;
    let hostname = IngressHost::parse("app.example.com").unwrap();
    store
        .publish_certificate_challenge(&hostname, &certificate_challenge())
        .await
        .unwrap();
    let before = stored_certificate_body(&store, &hostname).await;
    assert_eq!(
        store
            .publish_certificate_challenge(&hostname, &certificate_challenge())
            .await
            .unwrap(),
        super::AcmeWrite::Kept
    );
    assert_eq!(stored_certificate_body(&store, &hostname).await, before);
    task.abort();
}

#[tokio::test]
async fn a_certificate_failure_without_tried_material_keeps_a_row_with_material() {
    let (store, task) = identity_store(corrosion_db()).await;
    let hostname = IngressHost::parse("app.example.com").unwrap();
    store
        .publish_certificate(
            &hostname,
            &certificate_material(&hostname),
            ployz_core::ClusterRoute::Direct,
        )
        .await
        .unwrap();
    let before = stored_certificate_body(&store, &hostname).await;
    let clock = IssuanceClock::new(1, SystemTime::UNIX_EPOCH, IssuanceFailure::Authority);
    assert_eq!(
        store
            .record_order_failure(&hostname, "ACME request failed", clock)
            .await
            .unwrap(),
        super::AcmeWrite::Kept
    );
    assert_eq!(stored_certificate_body(&store, &hostname).await, before);
    task.abort();
}

#[tokio::test]
async fn a_certificate_policy_refusal_with_the_same_reason_keeps_its_clock() {
    let (store, task) = identity_store(corrosion_db()).await;
    let hostname = IngressHost::parse("app.example.com").unwrap();
    let clock = IssuanceClock::new(1, SystemTime::UNIX_EPOCH, IssuanceFailure::Authority);
    store
        .record_order_failure(&hostname, "policy refused", clock)
        .await
        .unwrap();
    let before = stored_certificate_body(&store, &hostname).await;
    assert_eq!(
        store
            .record_certificate_error(&hostname, "policy refused")
            .await
            .unwrap(),
        super::AcmeWrite::Kept
    );
    assert_eq!(stored_certificate_body(&store, &hostname).await, before);
    assert_eq!(
        store.certificate_row(&hostname).await.unwrap().clock(),
        Some(clock)
    );
    task.abort();
}

#[tokio::test]
async fn every_acme_certificate_writer_keeps_a_published_row() {
    let (store, task) = identity_store(corrosion_db()).await;
    let hostname = IngressHost::parse("app.example.com").unwrap();
    let published = certificate_material(&hostname);
    store
        .publish_certificate_material(&CertificateHost::from(hostname.clone()), published.clone())
        .await
        .unwrap();
    let before = stored_certificate_body(&store, &hostname).await;
    let clock = IssuanceClock::new(1, SystemTime::UNIX_EPOCH, IssuanceFailure::Authority);
    let issued = certificate_material(&hostname);
    let outcomes = [
        store
            .publish_certificate(&hostname, &issued, ployz_core::ClusterRoute::Direct)
            .await
            .unwrap(),
        store
            .publish_certificate_challenge(&hostname, &certificate_challenge())
            .await
            .unwrap(),
        store
            .record_order_failure(&hostname, "ACME request failed", clock)
            .await
            .unwrap(),
        store
            .record_renewal_failure(&hostname, &published, "ACME request failed", clock)
            .await
            .unwrap(),
        store
            .record_certificate_error(&hostname, "policy refused")
            .await
            .unwrap(),
    ];
    assert_eq!(outcomes, [super::AcmeWrite::Kept; 5]);
    assert_eq!(stored_certificate_body(&store, &hostname).await, before);
    task.abort();
}

#[tokio::test]
async fn a_moved_certificate_challenge_reads_its_row_again_and_lands() {
    let (store, hold, task) = held_identity_store(corrosion_db()).await;
    let hostname = IngressHost::parse("app.example.com").unwrap();
    let issued = certificate_material(&hostname);
    let gate = hold.hold(CERTIFICATE_READ, 1);
    let mut late = tokio::spawn({
        let store = store.clone();
        let hostname = hostname.clone();
        async move {
            store
                .publish_certificate_challenge(&hostname, &certificate_challenge())
                .await
                .unwrap()
        }
    });
    gate.wait().await;
    store
        .publish_certificate(&hostname, &issued, ployz_core::ClusterRoute::Direct)
        .await
        .unwrap();
    let reread = hold.hold(CERTIFICATE_READ, 1);
    gate.wait().await;
    tokio::select! {
        _ = reread.wait() => {}
        outcome = &mut late => panic!("the challenge did not read its row again: {outcome:?}"),
    }
    reread.wait().await;
    assert_eq!(late.await.unwrap(), super::AcmeWrite::Changed);
    let row = store.certificate_row(&hostname).await.unwrap();
    assert_eq!(row.material(), Some(&issued));
    assert_eq!(row.challenge(), Some(&certificate_challenge()));
    task.abort();
}

#[tokio::test]
async fn a_certificate_challenge_whose_row_moves_on_every_read_gives_up_as_moved() {
    let (store, hold, task) = held_identity_store(corrosion_db()).await;
    let hostname = IngressHost::parse("app.example.com").unwrap();
    let mut gate = hold.hold(CERTIFICATE_READ, 1);
    let mut late = tokio::spawn({
        let store = store.clone();
        let hostname = hostname.clone();
        async move {
            store
                .publish_certificate_challenge(&hostname, &certificate_challenge())
                .await
                .unwrap()
        }
    });
    for read in 1..=super::store::ACME_WRITE_ATTEMPTS {
        tokio::select! {
            _ = gate.wait() => {}
            outcome = &mut late => panic!("the challenge stopped after {} reads: {outcome:?}", read - 1),
        }
        store
            .record_certificate_error(&hostname, &format!("refused {read}"))
            .await
            .unwrap();
        // The last read is left unheld: a writer that reads once more finds its row unchanged and
        // lands.
        let next = if read < super::store::ACME_WRITE_ATTEMPTS {
            hold.hold(CERTIFICATE_READ, 1)
        } else {
            Arc::clone(&gate)
        };
        gate.wait().await;
        gate = next;
    }
    assert_eq!(late.await.unwrap(), super::AcmeWrite::Moved);
    assert_eq!(
        store.certificate_row(&hostname).await.unwrap(),
        super::CertificateRow::default()
            .with_error(format!("refused {}", super::store::ACME_WRITE_ATTEMPTS))
    );
    task.abort();
}

#[tokio::test]
async fn a_certificate_renewal_failure_lands_over_its_tried_material_and_moves_after_a_renewal() {
    let (store, task) = identity_store(corrosion_db()).await;
    let hostname = IngressHost::parse("app.example.com").unwrap();
    let tried = certificate_material(&hostname);
    store
        .publish_certificate(&hostname, &tried, ployz_core::ClusterRoute::Direct)
        .await
        .unwrap();
    let clock = IssuanceClock::new(1, SystemTime::UNIX_EPOCH, IssuanceFailure::Authority);
    assert_eq!(
        store
            .record_renewal_failure(&hostname, &tried, "ACME request failed", clock)
            .await
            .unwrap(),
        super::AcmeWrite::Changed
    );
    store
        .publish_certificate(
            &hostname,
            &certificate_material(&hostname),
            ployz_core::ClusterRoute::Direct,
        )
        .await
        .unwrap();
    let renewed = stored_certificate_body(&store, &hostname).await;
    assert_eq!(
        store
            .record_renewal_failure(&hostname, &tried, "ACME request failed", clock)
            .await
            .unwrap(),
        super::AcmeWrite::Moved
    );
    assert_eq!(stored_certificate_body(&store, &hostname).await, renewed);
    task.abort();
}

async fn cluster_rows(store: &ReplicatedStore) -> Vec<(String, String)> {
    store
        .api()
        .query(Statement::new(
            "SELECT key AS k, value AS v FROM cluster ORDER BY key",
            [],
        ))
        .await
        .unwrap()
        .rows(["k", "v"])
        .unwrap()
        .into_iter()
        .map(|[key, value]| {
            (
                key.as_str().unwrap().to_owned(),
                value.as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

#[tokio::test]
async fn a_forget_writes_the_tombstone_rows_the_fence_and_the_guards_read() {
    let (machine, local) = participating_record();
    let identity = local.management_secret().public_key();
    let id = machine.id.to_string();

    let (store, task) = identity_store(corrosion_db()).await;
    let publication = store.machine_publication().await;
    let published = publishable_machine(&local, RuntimeOverlay::default()).unwrap();
    publication.publish(&published).await.unwrap();
    drop(publication);
    store.forget_machine(&machine.id).await.unwrap();
    assert_eq!(
        cluster_rows(&store).await,
        vec![(format!("forgotten:{}", identity.to_hex()), id.clone())]
    );
    store
        .machine_publication()
        .await
        .register(machine.clone())
        .await
        .unwrap();
    assert_eq!(
        cluster_rows(&store).await,
        vec![(format!("forgotten:{}", identity.to_hex()), id.clone())],
        "a Register keeps a tombstone keyed by a Management Identity"
    );
    task.abort();

    let (store, task) = identity_store(corrosion_db()).await;
    store.publish_local_machine(&machine).await.unwrap();
    store.forget_machine(&machine.id).await.unwrap();
    assert_eq!(
        cluster_rows(&store).await,
        vec![(format!("forgotten-id:{id}"), id.clone())]
    );
    store
        .machine_publication()
        .await
        .register(machine.clone())
        .await
        .unwrap();
    assert_eq!(
        cluster_rows(&store).await,
        vec![(format!("forgotten-id:{id}"), id.clone())],
        "a Register never takes back a forget"
    );
    assert_eq!(store.machine(machine.id.as_str()).await.unwrap(), None);
    task.abort();

    let (store, task) = identity_store(corrosion_db()).await;
    store.forget_machine(&machine.id).await.unwrap();
    assert_eq!(cluster_rows(&store).await, vec![]);
    task.abort();
}

/// A delete that reaches this store between the Entry's removal check and its write still
/// wins: a Register writes no row over one this store deleted, tombstone or not.
#[tokio::test]
async fn a_register_writes_no_row_this_store_deleted() {
    let (store, task) = identity_store(corrosion_db()).await;
    let (machine, _local) = participating_record();
    store
        .machine_publication()
        .await
        .register(machine.clone())
        .await
        .unwrap();
    store.remove_machine(&machine.id).await.unwrap();
    assert_eq!(cluster_rows(&store).await, vec![]);
    store
        .machine_publication()
        .await
        .register(machine.clone())
        .await
        .unwrap();
    assert_eq!(store.machine(machine.id.as_str()).await.unwrap(), None);
    task.abort();
}

#[tokio::test]
async fn a_tombstone_key_of_any_letter_case_under_the_identity_prefix_keeps_an_id_off() {
    let (store, task) = identity_store(corrosion_db()).await;
    let (machine, _local) = participating_record();
    store
        .api()
        .execute([Statement::new(
            "INSERT INTO cluster (key, value) VALUES ('FORGOTTEN:abc', ?)",
            [json!(machine.id)],
        )])
        .await
        .unwrap();
    store.publish_local_machine(&machine).await.unwrap();
    assert_eq!(store.machine(machine.id.as_str()).await.unwrap(), None);
    store
        .machine_publication()
        .await
        .register(machine.clone())
        .await
        .unwrap();
    assert_eq!(store.machine(machine.id.as_str()).await.unwrap(), None);
    task.abort();
}

#[tokio::test]
async fn certificate_reads_name_an_incomplete_body_and_skip_what_will_not_decode() {
    let (store, task) = identity_store(corrosion_db()).await;
    let refused = IngressHost::parse("refused.example.com").unwrap();
    store
        .record_certificate_error(&refused, "policy refused")
        .await
        .unwrap();
    store
        .api()
        .execute([
            Statement::new(
                "INSERT INTO certificates (hostname, body) VALUES ('empty.example.com', '{}')",
                [],
            ),
            Statement::new(
                r#"INSERT INTO certificates (hostname, body) VALUES ('wrong-shape.example.com', '{"published": "yes"}')"#,
                [],
            ),
            Statement::new(
                "INSERT INTO certificates (hostname, body) VALUES ('not a host', '{}')",
                [],
            ),
        ])
        .await
        .unwrap();
    let refused = CertificateHost::from(refused);
    let empty = CertificateHost::parse("empty.example.com").unwrap();

    let rows = store.certificate_rows().await.unwrap();
    assert_eq!(
        rows.observations
            .iter()
            .map(|(host, _)| host.clone())
            .collect::<Vec<_>>(),
        vec![refused.clone()]
    );
    assert_eq!(rows.incomplete_ids, vec![empty.clone()]);

    let state = store.certificate_state().await.unwrap();
    assert_eq!(
        state.keys().cloned().collect::<Vec<_>>(),
        vec![empty.clone(), refused.clone()]
    );
    assert_eq!(
        state.get(&empty),
        Some(&super::CertificateRow::decode("{}").unwrap())
    );
    assert_eq!(
        state
            .get(&refused)
            .and_then(super::CertificateRow::last_error),
        Some("policy refused")
    );
    task.abort();
}

#[tokio::test]
async fn ingress_route_reads_name_a_partial_row_and_drop_one_with_a_bad_key() {
    let (store, task) = identity_store(corrosion_db()).await;
    let machine = MachineId::parse("a".repeat(32)).unwrap();
    let container = ContainerId::parse("c".repeat(64)).unwrap();
    store
        .api()
        .execute([
            Statement::new(
                "INSERT INTO ingress_routes (machine_id, service_id, containers) VALUES (?, 'app/api', ?)",
                [json!(machine), json!(format!("[\"{container}\"]"))],
            ),
            Statement::new(
                "INSERT INTO ingress_routes (machine_id, service_id, containers) VALUES (?, 'app/web', '\"partial\"')",
                [json!(machine)],
            ),
            Statement::new(
                "INSERT INTO ingress_routes (machine_id, service_id, containers) VALUES ('not-an-id', 'app/gone', '[]')",
                [],
            ),
            Statement::new(
                "INSERT INTO ingress_routes (machine_id, service_id, containers) VALUES (?, 'bad service', '[]')",
                [json!(machine)],
            ),
        ])
        .await
        .unwrap();
    let expected = BTreeMap::from([
        (
            (machine, QualifiedService::parse("app/api").unwrap()),
            IngressRouteRow::Acked(IngressRouteAck {
                containers: [container].into(),
            }),
        ),
        (
            (machine, QualifiedService::parse("app/web").unwrap()),
            IngressRouteRow::UnknownContainers,
        ),
    ]);
    assert_eq!(store.ingress_routes().await.unwrap(), expected);
    let web = QualifiedService::parse("app/web").unwrap();
    assert_eq!(
        store.service_ingress_routes(&web).await.unwrap(),
        BTreeMap::from([((machine, web), IngressRouteRow::UnknownContainers,)])
    );
    task.abort();
}

#[tokio::test]
async fn a_batched_route_read_answers_only_the_asked_services() {
    let (store, task) = identity_store(corrosion_db()).await;
    let first = MachineId::parse("a".repeat(32)).unwrap();
    let second = MachineId::parse("b".repeat(32)).unwrap();
    let [api, web, db] =
        ["app/api", "app/web", "app/db"].map(|name| QualifiedService::parse(name).unwrap());
    let ack = IngressRouteAck {
        containers: [ContainerId::parse("c".repeat(64)).unwrap()].into(),
    };
    for machine in [&first, &second] {
        store
            .publish_ingress_routes(
                machine,
                &[&api, &web, &db]
                    .into_iter()
                    .map(|service| (service.clone(), IngressRouteChange::Upsert(ack.clone())))
                    .collect(),
            )
            .await
            .unwrap();
    }

    let read = store
        .services_ingress_routes(&[api.clone(), db.clone()].into())
        .await
        .unwrap();

    assert_eq!(
        read,
        [(first, &api), (first, &db), (second, &api), (second, &db)]
            .into_iter()
            .map(|(machine, service)| (
                (machine, service.clone()),
                IngressRouteRow::Acked(ack.clone())
            ))
            .collect()
    );
    assert!(
        store
            .services_ingress_routes(&BTreeSet::new())
            .await
            .unwrap()
            .is_empty()
    );
    task.abort();
}

#[test]
fn route_reads_by_service_search_the_service_index() {
    let db = corrosion_db();
    let mut plan = db
        .prepare(&format!("EXPLAIN QUERY PLAN {SERVICES_INGRESS_ROUTES}"))
        .unwrap();
    let details = plan
        .query_map(["[]"], |row| row.get::<_, String>(3))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert!(
        details
            .iter()
            .any(|detail| detail.contains("USING INDEX idx_ingress_routes_service_id")),
        "{details:?}"
    );
}

#[test]
fn container_reads_by_services_search_the_service_index() {
    let db = corrosion_db();
    let mut plan = db
        .prepare(&format!("EXPLAIN QUERY PLAN {SERVICES_CONTAINERS}"))
        .unwrap();
    let details = plan
        .query_map(["[]"], |row| row.get::<_, String>(3))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert!(
        details
            .iter()
            .any(|detail| detail.contains("USING INDEX idx_containers_namespace_service")),
        "{details:?}"
    );
}

#[tokio::test]
async fn service_names_cover_every_row_and_fail_on_one_without_a_name() {
    let db = corrosion_db();
    for (id, container) in [
        ("a", json!({"resolved_spec": {"name": "web"}})),
        ("b", json!({"resolved_spec": {"name": "api"}})),
        ("c", json!({"resolved_spec": {"name": "web"}})),
    ] {
        db.execute(
            "INSERT INTO containers (id, machine_id, container) VALUES (?, '', ?)",
            rusqlite::params![id, container.to_string()],
        )
        .unwrap();
    }
    let (store, task) = identity_store(db).await;
    assert_eq!(
        store.service_names().await.unwrap(),
        ["api", "web"].map(str::to_owned).into()
    );
    store
        .api()
        .execute([Statement::new(
            "INSERT INTO containers (id, container) VALUES ('d', '{}')",
            [],
        )])
        .await
        .unwrap();
    assert!(store.service_names().await.is_err());
    task.abort();

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    let unreachable = ReplicatedStore::new(ApiClient::new(address, &"a".repeat(64)).unwrap());
    assert!(unreachable.service_names().await.is_err());
}
