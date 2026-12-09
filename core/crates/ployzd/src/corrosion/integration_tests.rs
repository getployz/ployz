#![expect(clippy::disallowed_methods, reason = "tests spawn their own fixtures")]

use std::{
    collections::BTreeMap,
    fs,
    net::TcpListener,
    path::{Path, PathBuf},
    time::Duration,
};

use ployz_core::{
    AdvertisedEndpoint, ContainerId, ContainerObservation, DockerVolume, DockerVolumeId,
    DockerVolumeName, IngressHost, LocalMachinePhase, MACHINE_API_PORT, Machine, MachineId,
    MachineName,
};
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::{
    AcmeWrite, ApiClient, CertificateMaterial, CertificateRow, CorrosionConfig, MachineView,
    ReplicatedStore, Statement, run_machine_publisher, wait_for_catch_up,
};
use crate::machine::{LocalMachineBody, LocalMachineRecord, LocalMachineStore, RecordOwner};
use crate::network::WireGuardPrivateKey;

#[tokio::test]
#[ignore = "requires Docker and the pinned Corrosion image"]
async fn replicated_store_preserves_partial_and_contradictory_observations() {
    let root = TestRoot::new();
    let api_addr = unused_address();
    let gossip_addr = unused_address();
    let name = format!("ployz-corrosion-{}", MachineId::random());
    let mut running = CorrosionConfig::new(
        root.0.join("data"),
        root.0.join("run"),
        api_addr,
        gossip_addr,
        name,
    )
    .start()
    .await
    .unwrap();
    let store = running.store().clone();
    running.membership().await.unwrap();

    let local = machine("duplicate", 1);
    store.publish_local_machine(&local).await.unwrap();
    let version_after_first_publish = store.version().await.unwrap();
    store.publish_local_machine(&local).await.unwrap();
    assert_eq!(store.version().await.unwrap(), version_after_first_publish);

    let duplicate = machine("duplicate", 2);
    store.publish_local_machine(&duplicate).await.unwrap();
    let incomplete_machine_id = MachineId::random();
    running
        .store()
        .api()
        .execute([Statement::new(
            "INSERT INTO machines (id) VALUES (?)",
            [json!(&incomplete_machine_id)],
        )])
        .await
        .unwrap();

    let machines = store.machines().await.unwrap();
    assert_eq!(machines.observations.len(), 2);
    assert_eq!(machines.incomplete_ids.len(), 1);
    assert!(machines.observations.contains(&local));
    assert!(machines.observations.contains(&duplicate));
    store.remove_machine(&incomplete_machine_id).await.unwrap();
    assert!(store.machines().await.unwrap().incomplete_ids.is_empty());

    let mut container_changes = store.subscribe_container_changes().await.unwrap();
    let observation = container(&local.id, "a");
    store.publish_container(&observation).await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), container_changes.changed())
        .await
        .unwrap()
        .unwrap();
    let duplicate_service_name = container(&local.id, "c");
    store
        .publish_container(&duplicate_service_name)
        .await
        .unwrap();
    let incomplete_id = ContainerId::parse("a".repeat(64)).unwrap();
    running
        .store()
        .api()
        .execute([Statement::new(
            "INSERT INTO containers (id) VALUES (?)",
            [json!(&incomplete_id)],
        )])
        .await
        .unwrap();
    let containers = store.containers().await.unwrap();
    assert_eq!(
        containers.observations,
        vec![observation, duplicate_service_name]
    );
    assert_eq!(containers.incomplete_ids, vec![incomplete_id]);

    let target = store.version().await.unwrap();
    let actor = target.keys().next().unwrap();
    running
        .store()
        .api()
        .execute([Statement::new(
            "INSERT INTO __corro_bookkeeping_gaps (actor_id, start, end) VALUES (?, 1, 1)",
            [json!(hex_bytes(actor))],
        )])
        .await
        .unwrap();
    assert!(!store.has_reached_version(&target).await.unwrap());
    assert!(
        tokio::time::timeout(
            Duration::from_millis(600),
            wait_for_catch_up(&store, &target),
        )
        .await
        .is_err()
    );
    running
        .store()
        .api()
        .execute([Statement::new("DELETE FROM __corro_bookkeeping_gaps", [])])
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), wait_for_catch_up(&store, &target))
        .await
        .unwrap()
        .unwrap();

    let mut ahead = target;
    *ahead.values_mut().next().unwrap() += 1;
    assert!(
        tokio::time::timeout(
            Duration::from_millis(600),
            wait_for_catch_up(&store, &ahead),
        )
        .await
        .is_err()
    );
    running
        .store()
        .api()
        .execute([Statement::new(
            "INSERT INTO cluster (key, value) VALUES ('catch-up', 1)",
            [],
        )])
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), wait_for_catch_up(&store, &ahead))
        .await
        .unwrap()
        .unwrap();

    let published = machine("publisher", 3);
    let local_dir = root.0.join("local-machine");
    write_record(
        &local_dir,
        &LocalMachineRecord::parse(
            LocalMachineBody::Joining {
                machine: published.clone(),
                bootstrap: vec![machine("bootstrap", 8)],
                min_store_version: store.version().await.unwrap(),
                awaits_restrictions: false,
            },
            WireGuardPrivateKey::from_bytes([3; 32]),
        )
        .unwrap(),
    );
    let local = RecordOwner::spawn(LocalMachineStore::open(&local_dir).unwrap()).unwrap();
    let published = local.record().machine().cloned().unwrap();
    let shutdown = CancellationToken::new();
    let view = MachineView::start(store.clone(), shutdown.clone());
    let publisher = tokio::spawn(run_machine_publisher(
        Some((store.clone(), view)),
        local.clone(),
        crate::corrosion::LiveRuntime::unobserved(),
        shutdown.clone(),
    ));
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if store.machine(published.id.as_str()).await.unwrap() == Some(published.clone()) {
                break;
            }
            wall_clock(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    shutdown.cancel();
    publisher.await.unwrap().unwrap();
    let persisted: LocalMachineRecord =
        serde_json::from_slice(&fs::read(local_dir.join("machine.json")).unwrap()).unwrap();
    assert_eq!(persisted.phase(), LocalMachinePhase::Participating);
    assert!(persisted.min_store_version().is_empty());
    assert_eq!(local.record().phase(), LocalMachinePhase::Participating);

    let interrupted_dir = root.0.join("interrupted-machine");
    let target = BTreeMap::from([("a".repeat(32), 1)]);
    write_record(
        &interrupted_dir,
        &LocalMachineRecord::parse(
            LocalMachineBody::Joining {
                machine: machine("interrupted", 4),
                bootstrap: vec![machine("bootstrap", 8)],
                min_store_version: target.clone(),
                awaits_restrictions: false,
            },
            WireGuardPrivateKey::from_bytes([4; 32]),
        )
        .unwrap(),
    );
    let interrupted =
        RecordOwner::spawn(LocalMachineStore::open(&interrupted_dir).unwrap()).unwrap();
    let unavailable =
        ReplicatedStore::new(ApiClient::new(unused_address(), &"a".repeat(64)).unwrap());
    let shutdown = CancellationToken::new();
    let view = MachineView::start(unavailable.clone(), shutdown.clone());
    let publisher = tokio::spawn(run_machine_publisher(
        Some((unavailable, view)),
        interrupted.clone(),
        crate::corrosion::LiveRuntime::unobserved(),
        shutdown.clone(),
    ));
    wall_clock(Duration::from_millis(700)).await;
    assert!(!publisher.is_finished());
    shutdown.cancel();
    publisher.await.unwrap().unwrap();
    let persisted: LocalMachineRecord =
        serde_json::from_slice(&fs::read(interrupted_dir.join("machine.json")).unwrap()).unwrap();
    assert_eq!(persisted.phase(), LocalMachinePhase::Joining);
    assert_eq!(persisted.min_store_version(), &target);
    assert_eq!(interrupted.record().phase(), LocalMachinePhase::Joining);

    running.cleanup().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Docker and the pinned Corrosion image"]
async fn certificates_round_trip_and_notify_on_change() {
    let root = TestRoot::new();
    let mut running = CorrosionConfig::new(
        root.0.join("data"),
        root.0.join("run"),
        unused_address(),
        unused_address(),
        format!("ployz-corrosion-certs-{}", MachineId::random()),
    )
    .start()
    .await
    .unwrap();
    let store = running.store().clone();
    let hostname = IngressHost::parse("app.example.com").unwrap();
    let material = {
        let pair = rcgen::generate_simple_self_signed(["app.example.com".to_owned()]).unwrap();
        CertificateMaterial::parse(pair.cert.pem(), pair.signing_key.serialize_pem()).unwrap()
    };
    let mut changes = store.subscribe_certificate_changes().await.unwrap();

    store
        .publish_certificate(&hostname, &material, ployz_core::ClusterRoute::Direct)
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), changes.changed())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        store.certificate(&hostname).await.unwrap().as_ref(),
        Some(&material)
    );
    assert_eq!(
        store.certificates().await.unwrap().get(hostname.as_str()),
        Some(&material)
    );

    store
        .publish_certificate(&hostname, &material, ployz_core::ClusterRoute::Direct)
        .await
        .unwrap();
    let updated = {
        let pair = rcgen::generate_simple_self_signed(["app.example.com".to_owned()]).unwrap();
        CertificateMaterial::parse(pair.cert.pem(), pair.signing_key.serialize_pem()).unwrap()
    };
    store
        .publish_certificate(&hostname, &updated, ployz_core::ClusterRoute::Direct)
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), changes.changed())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        store.certificate(&hostname).await.unwrap().as_ref(),
        Some(&updated)
    );

    running.cleanup().await.unwrap();
}

/// Corrosion's `rows_affected` for the ACME compare-and-set: real Corrosion has no hold, so each
/// read goes stale by a write landed after it.
#[tokio::test]
#[ignore = "requires Docker and the pinned Corrosion image"]
async fn certificate_compare_and_set_counts_rows_on_corrosion() {
    let root = TestRoot::new();
    let mut running = CorrosionConfig::new(
        root.0.join("data"),
        root.0.join("run"),
        unused_address(),
        unused_address(),
        format!("ployz-corrosion-certs-{}", MachineId::random()),
    )
    .start()
    .await
    .unwrap();
    let store = running.store().clone();
    let hostname = IngressHost::parse("app.example.com").unwrap();
    let issued = {
        let pair = rcgen::generate_simple_self_signed(["app.example.com".to_owned()]).unwrap();
        CertificateRow::issued(
            CertificateMaterial::parse(pair.cert.pem(), pair.signing_key.serialize_pem()).unwrap(),
            ployz_core::ClusterRoute::Direct,
        )
    };

    let absent = store.acme_row(&hostname).await.unwrap().unwrap();
    assert_eq!(
        store
            .record_certificate_error(&hostname, "first")
            .await
            .unwrap(),
        AcmeWrite::Changed
    );
    assert_eq!(
        store.compare_and_set(&absent, &issued).await.unwrap(),
        AcmeWrite::Moved,
        "an insert for no row must not land over a row made after its read"
    );
    assert_eq!(
        store.certificate_row(&hostname).await.unwrap().last_error(),
        Some("first")
    );

    let stale = store.acme_row(&hostname).await.unwrap().unwrap();
    assert_eq!(
        store
            .record_certificate_error(&hostname, "second")
            .await
            .unwrap(),
        AcmeWrite::Changed
    );
    assert_eq!(
        store.compare_and_set(&stale, &issued).await.unwrap(),
        AcmeWrite::Moved,
        "an update must not land over a body that changed after its read"
    );
    assert_eq!(
        store.certificate_row(&hostname).await.unwrap().last_error(),
        Some("second")
    );

    let fresh = store.acme_row(&hostname).await.unwrap().unwrap();
    assert_eq!(
        store.compare_and_set(&fresh, &issued).await.unwrap(),
        AcmeWrite::Changed
    );
    assert_eq!(store.certificate_row(&hostname).await.unwrap(), issued);

    running.cleanup().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Docker and the pinned Corrosion image"]
async fn replicated_volumes_round_trip_incomplete_additive_and_machine_removal() {
    let root = TestRoot::new();
    let mut running = CorrosionConfig::new(
        root.0.join("data"),
        root.0.join("run"),
        unused_address(),
        unused_address(),
        format!("ployz-corrosion-volumes-{}", MachineId::random()),
    )
    .start()
    .await
    .unwrap();
    let store = running.store().clone();
    let mut volume_changes = store
        .api()
        .subscribe(Statement::new(
            "SELECT machine_id, name, volume FROM volumes",
            [],
        ))
        .await
        .unwrap();

    let kept = machine("kept", 1);
    let gone = machine("gone", 2);
    let kept_volume = volume(&kept.id, "data");
    let gone_volume = volume(&gone.id, "data");
    store.publish_volume(&kept_volume).await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), volume_changes.changed())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        store.volume(&kept_volume.id).await.unwrap().as_ref(),
        Some(&kept_volume)
    );
    assert_eq!(
        store.volumes().await.unwrap().observations,
        vec![kept_volume.clone()]
    );

    store.publish_volume(&gone_volume).await.unwrap();
    let incomplete_id = DockerVolumeId {
        machine_id: gone.id,
        name: DockerVolumeName::parse("incomplete").unwrap(),
    };
    store
        .machine_publication()
        .await
        .apply_volume_rows(
            &incomplete_id.machine_id,
            &[],
            &[],
            std::slice::from_ref(&incomplete_id.name),
        )
        .await
        .unwrap();

    let mut encoded = serde_json::to_value(&kept_volume).unwrap();
    encoded
        .as_object_mut()
        .unwrap()
        .insert("quota_bytes".into(), json!(1073741824));
    running
        .store()
        .api()
        .execute([Statement::new(
            "UPDATE volumes SET volume = ? WHERE machine_id = ? AND name = ?",
            [
                json!(encoded.to_string()),
                json!(&kept_volume.id.machine_id),
                json!(&kept_volume.id.name),
            ],
        )])
        .await
        .unwrap();

    let volumes = store.volumes().await.unwrap();
    assert!(volumes.observations.contains(&kept_volume));
    assert!(volumes.observations.contains(&gone_volume));
    assert_eq!(volumes.observations.len(), 2);
    assert_eq!(volumes.incomplete_ids, vec![incomplete_id.clone()]);
    assert_eq!(
        store.volume(&kept_volume.id).await.unwrap().as_ref(),
        Some(&kept_volume)
    );
    assert!(store.volume(&incomplete_id).await.unwrap().is_none());

    store.remove_machine(&gone.id).await.unwrap();
    let volumes = store.volumes().await.unwrap();
    assert_eq!(volumes.observations, vec![kept_volume.clone()]);
    assert!(volumes.incomplete_ids.is_empty());
    assert!(store.volume(&gone_volume.id).await.unwrap().is_none());
    assert!(store.volume(&incomplete_id).await.unwrap().is_none());

    running.cleanup().await.unwrap();
}

/// cr-sqlite keeps a deleted row's key, and a Register's insert reads it: a Register writes
/// no row over one this store deleted, while one it never held still goes in.
#[tokio::test]
#[ignore = "requires Docker and the pinned Corrosion image"]
async fn a_register_writes_no_row_over_one_corrosion_deleted() {
    let root = TestRoot::new();
    let mut running = CorrosionConfig::new(
        root.0.join("data"),
        root.0.join("run"),
        unused_address(),
        unused_address(),
        format!("ployz-corrosion-register-{}", MachineId::random()),
    )
    .start()
    .await
    .unwrap();
    let store = running.store().clone();
    let gone = machine("gone", 1);
    let fresh = machine("fresh", 2);

    store
        .machine_publication()
        .await
        .register(gone.clone())
        .await
        .unwrap();
    assert_eq!(
        store.machine(gone.id.as_str()).await.unwrap(),
        Some(gone.clone())
    );
    store.remove_machine(&gone.id).await.unwrap();
    assert_eq!(
        store.removed_machines(&[gone.id]).await.unwrap(),
        std::collections::BTreeSet::from([gone.id])
    );

    let publication = store.machine_publication().await;
    publication.register(gone.clone()).await.unwrap();
    publication.register(fresh.clone()).await.unwrap();
    drop(publication);
    assert_eq!(store.machine(gone.id.as_str()).await.unwrap(), None);
    assert_eq!(store.machine(fresh.id.as_str()).await.unwrap(), Some(fresh));
    running.cleanup().await.unwrap();
}

/// Rows built from Corrosion's change events match the base reads after random writes,
/// updates, deletes and partial documents, across a Corrosion restart.
#[tokio::test]
#[ignore = "requires Docker and the pinned Corrosion image"]
async fn runtime_rows_from_change_events_match_the_base_reads() {
    use futures_util::StreamExt;
    use ployz_core::{RowKind, RuntimeChange, RuntimeRows};
    use std::sync::{Arc, Mutex};

    let root = TestRoot::new();
    let name = format!("ployz-corrosion-rows-{}", MachineId::random());
    let mut running = CorrosionConfig::new(
        root.0.join("data"),
        root.0.join("run"),
        unused_address(),
        unused_address(),
        name.clone(),
    )
    .start()
    .await
    .unwrap();
    let store = running.store().clone();
    let entry = machine("entry", 1);
    let (mut stream, _view) =
        crate::runtime_changes::open_fixed(store.clone(), entry.id, vec![entry.clone()])
            .await
            .unwrap();
    let rows = Arc::new(Mutex::new(RuntimeRows::new()));
    let folded = rows.clone();
    let reader = tokio::spawn(async move {
        while let Some(message) = stream.next().await {
            let change: RuntimeChange = message.unwrap().decode_json().unwrap();
            folded.lock().unwrap().apply(change).unwrap();
        }
    });

    // A small deterministic generator, so a failure replays.
    let mut seed: u64 = 0x5eed_0fc0_ffee;
    let mut next = move |bound: u64| {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) % bound
    };
    let round = |next: &mut dyn FnMut(u64) -> u64, version: usize| {
        let suffix = char::from(b'a' + u8::try_from(next(6)).unwrap()).to_string();
        let suffix = suffix.as_str();
        let volume_name = format!("data-{suffix}");
        let hostname = format!("{suffix}.example.com");
        let observation = container(&entry.id, suffix);
        let mut updated = serde_json::to_value(&observation).unwrap();
        if let Some(fields) = updated.as_object_mut() {
            fields.insert(
                "display_name".into(),
                json!(format!("service-{suffix}-{version}")),
            );
        }
        let mut docker_volume = volume(&entry.id, &volume_name);
        docker_volume
            .labels
            .insert("version".into(), version.to_string());
        let docker_volume = serde_json::to_value(&docker_volume).unwrap();
        match next(10) {
            0 | 1 => Statement::new(
                "INSERT INTO containers (id, machine_id, container) VALUES (?, ?, ?) \
                 ON CONFLICT (id) DO UPDATE SET container = excluded.container",
                [
                    json!(observation.container_id),
                    json!(entry.id),
                    json!(updated.to_string()),
                ],
            ),
            2 => Statement::new(
                "INSERT INTO containers (id, machine_id, container) VALUES (?, ?, '{}') \
                 ON CONFLICT (id) DO UPDATE SET container = excluded.container",
                [json!(observation.container_id), json!(entry.id)],
            ),
            3 => Statement::new(
                "DELETE FROM containers WHERE id = ?",
                [json!(observation.container_id)],
            ),
            4 => Statement::new(
                "INSERT INTO volumes (machine_id, name, volume) VALUES (?, ?, ?) \
                 ON CONFLICT (machine_id, name) DO UPDATE SET volume = excluded.volume",
                [
                    json!(entry.id),
                    json!(volume_name),
                    json!(docker_volume.to_string()),
                ],
            ),
            5 => Statement::new(
                "INSERT INTO volumes (machine_id, name, volume) VALUES (?, ?, '{}') \
                 ON CONFLICT (machine_id, name) DO UPDATE SET volume = excluded.volume",
                [json!(entry.id), json!(volume_name)],
            ),
            6 => Statement::new(
                "DELETE FROM volumes WHERE machine_id = ? AND name = ?",
                [json!(entry.id), json!(volume_name)],
            ),
            7 => Statement::new(
                "INSERT INTO certificates (hostname, body) VALUES (?, ?) \
                 ON CONFLICT (hostname) DO UPDATE SET body = excluded.body",
                [
                    json!(hostname),
                    json!(json!({ "last_error": format!("refused {version}") }).to_string()),
                ],
            ),
            8 => Statement::new(
                "INSERT INTO certificates (hostname, body) VALUES (?, ?) \
                 ON CONFLICT (hostname) DO UPDATE SET body = excluded.body",
                [
                    json!(hostname),
                    json!(if next(2) == 0 { "{}" } else { "[1]" }),
                ],
            ),
            _ => Statement::new(
                "DELETE FROM certificates WHERE hostname = ?",
                [json!(hostname)],
            ),
        }
    };

    let mut version = 0;
    for phase in 0..3 {
        for _ in 0..60 {
            version += 1;
            let statement = round(&mut next, version);
            store.api().execute([statement]).await.unwrap();
        }
        let mut last = String::new();
        let mut matched = false;
        for _ in 0..100 {
            let containers = store.containers().await.unwrap();
            let volumes = store.volumes().await.unwrap();
            let certificates = store.certificate_rows().await.unwrap();
            let Some(view) = ({
                let rows = rows.lock().unwrap();
                rows.ready().then(|| rows.view().clone())
            }) else {
                wall_clock(Duration::from_millis(100)).await;
                continue;
            };
            let decoded = |kind| {
                let incomplete: Vec<_> = view.incomplete(kind).map(str::to_owned).collect();
                (incomplete.clone(), move |key: &str| {
                    !incomplete.contains(&key.to_owned())
                })
            };
            let (incomplete_containers, complete) = decoded(RowKind::Container);
            let got_containers: Vec<_> = view
                .containers()
                .filter(|row| complete(row.container_id.as_str()))
                .cloned()
                .collect();
            let (incomplete_volumes, complete) = decoded(RowKind::Volume);
            let got_volumes: Vec<_> = view
                .volumes()
                .filter(|row| complete(&format!("{}/{}", row.id.machine_id, row.id.name)))
                .cloned()
                .collect();
            let (incomplete_certificates, complete) = decoded(RowKind::Certificate);
            let got_certificates: Vec<_> = view
                .certificates()
                .filter(|row| complete(row.hostname.as_str()))
                .cloned()
                .collect();
            let want = (
                containers.observations,
                containers
                    .incomplete_ids
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>(),
                volumes.observations,
                volumes
                    .incomplete_ids
                    .iter()
                    .map(|id| format!("{}/{}", id.machine_id, id.name))
                    .collect::<Vec<_>>(),
                certificates
                    .observations
                    .into_iter()
                    .map(|(hostname, row)| row.observation(hostname))
                    .collect::<Vec<_>>(),
                certificates
                    .incomplete_ids
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>(),
            );
            let got = (
                got_containers,
                incomplete_containers,
                got_volumes,
                incomplete_volumes,
                got_certificates,
                incomplete_certificates,
            );
            if got == want {
                matched = true;
                break;
            }
            last = format!("got {got:#?}\nwant {want:#?}");
            wall_clock(Duration::from_millis(100)).await;
        }
        assert!(
            matched,
            "phase {phase}: rows diverged from the base reads\n{last}"
        );
        if phase == 0 {
            let restarted = std::process::Command::new("docker")
                .args(["restart", &name])
                .status()
                .unwrap();
            assert!(restarted.success());
            // Writes go to the restarted Corrosion once its API answers again.
            for _ in 0..100 {
                if store.version().await.is_ok() {
                    break;
                }
                wall_clock(Duration::from_millis(200)).await;
            }
        }
    }

    reader.abort();
    running.cleanup().await.unwrap();
}

struct TestRoot(PathBuf);

impl TestRoot {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "ployzd-corrosion-{}",
            ployz_core::MachineId::random()
        ));
        Self(path)
    }
}

impl Drop for TestRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn unused_address() -> std::net::SocketAddr {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
}

fn write_record(data_dir: &Path, record: &LocalMachineRecord) {
    fs::create_dir_all(data_dir).unwrap();
    fs::write(
        data_dir.join("machine.json"),
        serde_json::to_vec(record).unwrap(),
    )
    .unwrap();
}

fn hex_bytes(actor: &str) -> Vec<u8> {
    actor
        .as_bytes()
        .chunks_exact(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect()
}

fn machine(name: &str, seed: u8) -> Machine {
    Machine {
        labels: Default::default(),
        accepts_builds: true,
        accepts_services: true,
        accepts_ingress: true,
        id: MachineId::random(),
        name: MachineName::parse(name).unwrap(),
        subnet: format!("10.210.{seed}.0/24").parse().unwrap(),
        public_key: WireGuardPrivateKey::from_bytes([seed; 32]).public_key(),
        public_ip: None,
        advertised_endpoints: vec![AdvertisedEndpoint(
            format!("192.0.2.{seed}:{MACHINE_API_PORT}")
                .parse()
                .unwrap(),
        )],
        runtime: Default::default(),
        join_approval: None,
        build_concurrency: None,
    }
}

fn volume(machine_id: &MachineId, name: &str) -> DockerVolume {
    DockerVolume {
        id: DockerVolumeId {
            machine_id: *machine_id,
            name: DockerVolumeName::parse(name).unwrap(),
        },
        options: BTreeMap::from([("type".into(), "none".into())]),
        labels: BTreeMap::from([("purpose".into(), "database".into())]),
        storage: ployz_core::DockerVolumeStorageObservation::Plain {
            driver: "local".into(),
        },
    }
}

fn container(machine_id: &MachineId, suffix: &str) -> ContainerObservation {
    serde_json::from_value(json!({
        "container_id": format!("{suffix:0<64}"),
        "display_name": format!("service-{suffix}"),
        "machine_id": machine_id,
        "namespace": "app",
        "kind": "service_container",
        "runtime": { "state": "created" },
        "resolved_spec": {
            "service_id": format!("{suffix:0<32}"),
            "name": "service",
            "mode": { "mode": "replicated", "replicas": 1 },
            "container": { "image": "busybox", "pull_policy": "missing" }
        }
    }))
    .unwrap()
}

async fn wall_clock(duration: Duration) {
    // real-wait: Corrosion runs in a container behind real sockets; nothing in-process signals its progress.
    tokio::time::sleep(duration).await;
}
