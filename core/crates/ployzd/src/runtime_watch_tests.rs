//! Tests for complete Runtime Watch frame assembly and sampling.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};

use futures_util::StreamExt;
use ployz_core::{
    AdvertisedEndpoint, CORROSION_GOSSIP_PORT, CertificateAvailability, CertificateBackoff,
    CertificateFailureKind, CertificateHost, CertificateObservation, ClusterRoute, ContainerId,
    ContainerKind, ContainerObservation, ContainerRuntimeObservation, DockerVolume, DockerVolumeId,
    DockerVolumeName, HealthObservation, IssuanceClock, IssuanceFailure, Machine, MachineId,
    MachineName, MachineObservation, MachineRuntime, MembershipObservation, Namespace,
    RUNTIME_WATCH_MESSAGE_SIZE_LIMIT, ResolvedServiceSpec, RttObservation, RttStatistics,
    SelectedEndpoint, ServiceId, ServiceName, WireGuardPublicKey, decode_runtime_watch_frame,
    derive_services, encode_runtime_watch_frame,
};
use serde_json::{Value, json};

use super::{
    LatestSample, RuntimeWatchSnapshot, RuntimeWatchTelemetry, TableRows,
    assemble_runtime_watch_frame, serve_runtime_watch,
};
use crate::corrosion::{
    CertificateChallenge, CertificateRow, Error, ReplicatedObservations, RuntimeTable,
};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;

const ENTRY_ID: &str = "0123456789abcdef0123456789abcdef";
const PEER_ID: &str = "fedcba9876543210fedcba9876543210";
const SERVICE_ID: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const CONTAINER_ID: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const HOOK_ID: &str = "3333333333333333333333333333333333333333333333333333333333333333";
const INCOMPLETE_CONTAINER_ID: &str =
    "2222222222222222222222222222222222222222222222222222222222222222";
const OBSERVED_AT: &str = "2024-01-01T00:00:00Z";
const CHALLENGE_TOKEN: &str = "LoqXcYV8q5ONbJQxbmR7SCTNo3tiAXDfowyjxAjEuX0";
const CHALLENGE_RESPONSE: &str =
    "LoqXcYV8q5ONbJQxbmR7SCTNo3tiAXDfowyjxAjEuX0.AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
const PAIRING: &str = "pairing-credential-secret";

#[test]
fn assembled_frame_keeps_replicated_rows_and_derives_services() {
    let entry = machine("edge", ENTRY_ID, 1);
    let peer = machine("peer", PEER_ID, 2);
    let service = container(CONTAINER_ID, "api", ContainerKind::ServiceContainer);
    let hook = container(HOOK_ID, "api", ContainerKind::PreDeployHook);
    let volume = volume_on(ENTRY_ID, "data");
    let endpoint = SelectedEndpoint("203.0.113.10:51820".parse().unwrap());
    let rtt = RttStatistics {
        median_ns: 1_500_000,
        population_stddev_ns: 250_000,
    };
    let telemetry = RuntimeWatchTelemetry {
        states: BTreeMap::from([(
            peer.management_address(),
            ployz_core::MembershipEvidence::Suspect,
        )]),
        selected_endpoints: BTreeMap::from([(entry.id, endpoint)]),
        rtts: vec![rtt_on(&entry, rtt.clone())],
        mesh_rtts: BTreeMap::new(),
    };

    let frame = assemble_runtime_watch_frame(
        &RuntimeWatchSnapshot {
            machines: observations(vec![entry.clone(), peer.clone()]),
            containers: observations(vec![service.clone(), hook.clone()]),
            volumes: observations(vec![volume.clone()]),
            certificates: ReplicatedObservations {
                observations: vec![(
                    CertificateHost::parse("ok.example.com").unwrap(),
                    CertificateRow::issued(
                        crate::ingress::tests::test_material(),
                        ployz_core::ClusterRoute::Direct,
                    ),
                )],
                incomplete_ids: Vec::new(),
            },
        },
        &entry.id,
        Some(&telemetry),
        OBSERVED_AT.into(),
    );

    assert_eq!(
        frame.machines,
        vec![
            MachineObservation {
                selected_endpoint: Some(endpoint),
                rtt: Some(rtt),
                ..MachineObservation::new(entry, MembershipObservation::Up)
            },
            MachineObservation {
                membership_evidence: Some(ployz_core::MembershipEvidence::Suspect),
                ..MachineObservation::new(peer, MembershipObservation::Suspect)
            },
        ]
    );
    assert_eq!(frame.containers, vec![service, hook]);
    assert_eq!(
        frame.services(),
        derive_services(frame.containers.iter().cloned())
    );
    assert_eq!(frame.volumes, vec![volume]);
    assert_eq!(
        frame.certificates,
        vec![CertificateObservation {
            hostname: CertificateHost::parse("ok.example.com").unwrap(),
            status: CertificateAvailability::Available,
            last_error: None,
            backoff: None,
            via_proxy: false,
        }]
    );
    assert_eq!(frame.observed_at, OBSERVED_AT);
}

#[test]
fn incomplete_ids_are_preserved_and_are_not_deletes() {
    let entry = machine("edge", ENTRY_ID, 1);
    let kept = container(CONTAINER_ID, "api", ContainerKind::ServiceContainer);
    let kept_volume = volume_on(ENTRY_ID, "data");
    let incomplete_machine = MachineId::parse(PEER_ID).unwrap();
    let incomplete_container = ContainerId::parse(INCOMPLETE_CONTAINER_ID).unwrap();
    let incomplete_volume = DockerVolumeId {
        machine_id: incomplete_machine,
        name: DockerVolumeName::parse("scratch").unwrap(),
    };
    let incomplete_cert = CertificateHost::parse("pending.example.com").unwrap();

    let frame = assemble_runtime_watch_frame(
        &RuntimeWatchSnapshot {
            machines: ReplicatedObservations {
                observations: vec![entry.clone()],
                incomplete_ids: vec![incomplete_machine],
            },
            containers: ReplicatedObservations {
                observations: vec![kept.clone()],
                incomplete_ids: vec![incomplete_container],
            },
            volumes: ReplicatedObservations {
                observations: vec![kept_volume.clone()],
                incomplete_ids: vec![incomplete_volume.clone()],
            },
            certificates: ReplicatedObservations {
                observations: vec![(
                    CertificateHost::parse("ok.example.com").unwrap(),
                    CertificateRow::issued(
                        crate::ingress::tests::test_material(),
                        ployz_core::ClusterRoute::Direct,
                    ),
                )],
                incomplete_ids: vec![incomplete_cert.clone()],
            },
        },
        &entry.id,
        None,
        OBSERVED_AT.into(),
    );

    assert_eq!(
        frame.machines,
        vec![MachineObservation::new(entry, MembershipObservation::Up)]
    );
    assert_eq!(frame.containers, vec![kept]);
    assert_eq!(frame.volumes, vec![kept_volume]);
    assert_eq!(frame.certificates.len(), 1);
    assert_eq!(frame.incomplete_ids.machines, vec![incomplete_machine]);
    assert_eq!(frame.incomplete_ids.containers, vec![incomplete_container]);
    assert_eq!(frame.incomplete_ids.volumes, vec![incomplete_volume]);
    assert_eq!(frame.incomplete_ids.certificates, vec![incomplete_cert]);
    assert!(
        !frame
            .containers
            .iter()
            .any(|container| container.container_id.as_str() == INCOMPLETE_CONTAINER_ID)
    );
}

#[test]
fn serialized_frame_redacts_certificate_material_and_dns_credentials() {
    let entry = machine("edge", ENTRY_ID, 1);
    let at = SystemTime::UNIX_EPOCH + Duration::from_secs(1_704_067_200);
    let clock = IssuanceClock::new(
        2,
        at,
        IssuanceFailure::Refused(ployz_core::Refusal::DoesNotResolve),
    );
    let pending = CertificateRow::from_parts(None, None)
        .with_challenge(CertificateChallenge::parse(CHALLENGE_TOKEN, CHALLENGE_RESPONSE).unwrap());
    let failed = CertificateRow::from_parts(None, None).with_backoff(
        "Ingress Hostname app.example.com does not resolve; it should resolve to 192.0.2.1.",
        clock,
    );
    let frame = assemble_runtime_watch_frame(
        &RuntimeWatchSnapshot {
            machines: observations(vec![entry.clone()]),
            containers: observations(Vec::new()),
            volumes: observations(Vec::new()),
            certificates: ReplicatedObservations {
                observations: vec![
                    (
                        CertificateHost::parse("ok.example.com").unwrap(),
                        CertificateRow::issued(
                            crate::ingress::tests::test_material(),
                            ClusterRoute::ViaProxy,
                        ),
                    ),
                    (CertificateHost::parse("new.example.com").unwrap(), pending),
                    (CertificateHost::parse("app.example.com").unwrap(), failed),
                    (
                        CertificateHost::parse("maybe.example.com").unwrap(),
                        CertificateRow::default(),
                    ),
                ],
                incomplete_ids: Vec::new(),
            },
        },
        &entry.id,
        None,
        OBSERVED_AT.into(),
    );

    assert_eq!(
        frame.certificates,
        vec![
            CertificateObservation {
                hostname: CertificateHost::parse("ok.example.com").unwrap(),
                status: CertificateAvailability::Available,
                last_error: None,
                backoff: None,
                via_proxy: true,
            },
            CertificateObservation {
                hostname: CertificateHost::parse("new.example.com").unwrap(),
                status: CertificateAvailability::Pending,
                last_error: None,
                backoff: None,
                via_proxy: false,
            },
            CertificateObservation {
                hostname: CertificateHost::parse("app.example.com").unwrap(),
                status: CertificateAvailability::Failure,
                last_error: Some(
                    "Ingress Hostname app.example.com does not resolve; it should resolve to 192.0.2.1."
                        .into(),
                ),
                backoff: Some(CertificateBackoff {
                    failure_kind: CertificateFailureKind::DoesNotResolve,
                    next_attempt_at: "2024-01-01T00:00:00Z".into(),
                    failures: 2,
                }),
                via_proxy: false,
            },
            CertificateObservation {
                hostname: CertificateHost::parse("maybe.example.com").unwrap(),
                status: CertificateAvailability::Unknown,
                last_error: None,
                backoff: None,
                via_proxy: false,
            },
        ]
    );

    let encoded = encode_runtime_watch_frame(&frame).unwrap();
    let round_trip: Value = encoded.decode_json().unwrap();
    assert_no_secret_material(&round_trip.to_string());
    let certificates = round_trip
        .get("certificates")
        .and_then(Value::as_array)
        .expect("certificates");
    let available = certificates.first().expect("available certificate");
    let pending = certificates.get(1).expect("pending certificate");
    assert!(available.get("certificate").is_none());
    assert!(available.get("private_key").is_none());
    assert!(pending.get("challenge_token").is_none());
    assert!(pending.get("challenge_response").is_none());
}

#[test]
fn a_row_the_tunnel_serves_reads_as_a_failure_carrying_the_sentence_and_no_backoff() {
    const SENTENCE: &str =
        "Cloudflare serves the certificate while every Server uses the Tunnel Door";
    let observe = |row: &CertificateRow| {
        super::redact_certificate(CertificateHost::parse("app.example.com").unwrap(), row)
    };
    let held = observe(&CertificateRow::default().with_error(SENTENCE));
    assert_eq!(held.status, CertificateAvailability::Failure);
    assert_eq!(held.last_error.as_deref(), Some(SENTENCE));
    assert_eq!(held.backoff, None);

    // A row an older daemon wrote keeps its clock beside the sentence.
    let older = CertificateRow::decode(
        &json!({
            "last_error": SENTENCE,
            "next_attempt_at": "2023-11-14T22:13:20Z",
            "failures": 2,
            "last_failure": "authority",
        })
        .to_string(),
    )
    .unwrap();
    let older = observe(&older);
    assert_eq!(older.status, CertificateAvailability::Failure);
    assert_eq!(older.last_error.as_deref(), Some(SENTENCE));
    assert_eq!(
        older.backoff.map(|backoff| backoff.failure_kind),
        Some(CertificateFailureKind::Authority)
    );

    // Material the Tunnel Door has not yet outlived keeps the row available.
    let kept = observe(
        &CertificateRow::issued(crate::ingress::tests::test_material(), ClusterRoute::Direct)
            .with_error(SENTENCE),
    );
    assert_eq!(kept.status, CertificateAvailability::Available);
    assert_eq!(kept.last_error.as_deref(), Some(SENTENCE));

    // A stored body that also fails to decode its challenge joins the problems with "; ".
    let joined = observe(
        &CertificateRow::decode(
            &json!({
                "last_error": SENTENCE,
                "challenge_token": "x",
                "challenge_response": "y",
            })
            .to_string(),
        )
        .unwrap(),
    );
    assert_eq!(joined.status, CertificateAvailability::Failure);
    assert_eq!(
        joined.last_error.as_deref(),
        Some(format!("{SENTENCE}; stored HTTP-01 challenge is invalid").as_str())
    );
}

#[test]
fn unavailable_telemetry_keeps_replicated_machines_with_entry_up() {
    let entry = machine("edge", ENTRY_ID, 1);
    let peer = machine("peer", PEER_ID, 2);
    let frame = assemble_runtime_watch_frame(
        &RuntimeWatchSnapshot {
            machines: observations(vec![entry.clone(), peer.clone()]),
            containers: observations(Vec::new()),
            volumes: observations(Vec::new()),
            certificates: ReplicatedObservations {
                observations: Vec::new(),
                incomplete_ids: Vec::new(),
            },
        },
        &entry.id,
        None,
        OBSERVED_AT.into(),
    );

    assert_eq!(
        frame.machines,
        vec![
            MachineObservation::new(entry, MembershipObservation::Up),
            MachineObservation::new(peer, MembershipObservation::Unknown),
        ]
    );
}

fn observations<T, Id>(observations: Vec<T>) -> ReplicatedObservations<T, Id> {
    ReplicatedObservations {
        observations,
        incomplete_ids: Vec::new(),
    }
}

fn machine(name: &str, id: &str, seed: u8) -> Machine {
    Machine {
        labels: Default::default(),
        accepts_builds: true,
        accepts_services: true,
        accepts_ingress: true,
        id: MachineId::parse(id).unwrap(),
        name: MachineName::parse(name).unwrap(),
        subnet: format!("10.210.{seed}.0/24").parse().unwrap(),
        public_key: WireGuardPublicKey([seed; 32]),
        public_ip: None,
        advertised_endpoints: vec![AdvertisedEndpoint(
            format!("203.0.113.{seed}:51820").parse().unwrap(),
        )],
        runtime: MachineRuntime::default(),
        join_approval: None,
        build_concurrency: None,
    }
}

fn rtt_on(machine: &Machine, statistics: RttStatistics) -> RttObservation {
    RttObservation {
        peer_id: machine.name.as_str().into(),
        address: format!(
            "[{}]:{CORROSION_GOSSIP_PORT}",
            machine.management_address().0
        )
        .parse()
        .unwrap(),
        machine: None,
        statistics,
        path: None,
        wireguard: None,
    }
}

fn peer_sample(
    peer: &Machine,
    membership: ployz_core::MembershipEvidence,
    rtt: Option<RttStatistics>,
) -> RuntimeWatchTelemetry {
    RuntimeWatchTelemetry {
        states: BTreeMap::from([(peer.management_address(), membership)]),
        selected_endpoints: BTreeMap::new(),
        rtts: rtt
            .map(|statistics| vec![rtt_on(peer, statistics)])
            .unwrap_or_default(),
        mesh_rtts: BTreeMap::new(),
    }
}

fn volume_on(machine_id: &str, name: &str) -> DockerVolume {
    DockerVolume {
        id: DockerVolumeId {
            machine_id: MachineId::parse(machine_id).unwrap(),
            name: DockerVolumeName::parse(name).unwrap(),
        },
        options: BTreeMap::from([("type".into(), "none".into())]),
        labels: BTreeMap::from([("purpose".into(), "database".into())]),
        storage: ployz_core::DockerVolumeStorageObservation::Plain {
            driver: "local".into(),
        },
    }
}

fn container(id: &str, service_name: &str, kind: ContainerKind) -> ContainerObservation {
    let service_id = ServiceId::parse(SERVICE_ID).unwrap();
    let service_name = ServiceName::parse(service_name).unwrap();
    let resolved_spec: ResolvedServiceSpec = serde_json::from_value(json!({
        "service_id": service_id,
        "name": service_name,
        "mode": { "mode": "replicated", "replicas": 1 },
        "container": { "image": "api:1", "pull_policy": "missing" }
    }))
    .unwrap();
    ployz_core::ContainerObservation::try_from(ployz_core::ContainerObservationParts {
        rotation: None,
        r#gen: None,
        container_id: ContainerId::parse(id).unwrap(),
        display_name: "api-1".into(),
        created_at_unix_nanos: 1_700_000_000_000_000_000,
        machine_id: MachineId::parse(ENTRY_ID).unwrap(),
        namespace: Namespace::parse("app").unwrap(),
        kind,
        runtime: ContainerRuntimeObservation::Running {
            health: HealthObservation::Healthy,
        },
        effective_healthcheck: None,
        resolved_spec,
        address: None,
        labels: Default::default(),
        stopped: false,
        run: None,
        log_driver: None,
        admission: None,
        replaced_by: None,
    })
    .unwrap()
}

fn assert_no_secret_material(text: &str) {
    for forbidden in [
        "BEGIN CERTIFICATE",
        "BEGIN PRIVATE KEY",
        CHALLENGE_TOKEN,
        CHALLENGE_RESPONSE,
        PAIRING,
        "private_key",
        "challenge_token",
        "challenge_response",
        "renewal_token",
    ] {
        assert!(
            !text.contains(forbidden),
            "{forbidden} must not appear on the Watch frame"
        );
    }
}

#[tokio::test]
async fn watch_stream_yields_the_first_complete_frame_immediately() {
    let entry = machine("edge", ENTRY_ID, 1);
    let volume = volume_on(ENTRY_ID, "data");
    let fixture = WatchFixture::new(snapshot(vec![entry.clone()], vec![volume.clone()]));
    let (_wake, changes) = mpsc::channel(1);
    let mut stream = serve_fixture(entry.id, &fixture, changes);

    let frame = next_frame(&mut stream).await;
    assert_eq!(frame.volumes, vec![volume]);
    let machine = frame.machines.first().expect("entry Machine");
    assert_eq!(machine.membership, MembershipObservation::Up);
    assert_eq!(machine.rtt, None);
    assert_eq!(frame.observed_at, OBSERVED_AT);
    assert!(
        tokio::time::timeout(Duration::from_millis(50), stream.next())
            .await
            .is_err(),
        "first yield must not wait for a timer or a store change"
    );
}

#[tokio::test]
async fn watch_stream_omits_services_duplicated_by_containers() {
    let entry = machine("edge", ENTRY_ID, 1);
    let mut current = snapshot(vec![entry.clone()], Vec::new());
    current.containers = observations(vec![container(
        CONTAINER_ID,
        "api",
        ContainerKind::ServiceContainer,
    )]);
    let fixture = WatchFixture::new(current);
    let (_wake, changes) = mpsc::channel(1);
    let mut stream = serve_fixture(entry.id, &fixture, changes);

    let payload = tokio::time::timeout(Duration::from_secs(1), stream.next())
        .await
        .expect("Watch frame")
        .expect("open stream")
        .expect("Watch status");
    let wire: Value = payload.decode_json().unwrap();

    assert!(wire.get("services").is_none());
}

#[tokio::test]
async fn watch_stream_rejects_json_above_the_ceiling_before_compression() {
    let entry = machine("edge", ENTRY_ID, 1);
    let fixture = WatchFixture::new(snapshot(vec![entry.clone()], Vec::new()));
    fixture.set_sample(None, &"x".repeat(RUNTIME_WATCH_MESSAGE_SIZE_LIMIT));
    let (_wake, changes) = mpsc::channel(1);
    let mut stream = serve_fixture(entry.id, &fixture, changes);

    let error = tokio::time::timeout(Duration::from_secs(10), stream.next())
        .await
        .expect("Watch error")
        .expect("stream item")
        .expect_err("oversized frame must fail");

    assert_eq!(error.code(), tonic::Code::OutOfRange);
    assert!(error.message().contains("message length too large"));
}

#[tokio::test]
async fn store_notification_yields_when_the_assembled_observation_changes() {
    let entry = machine("edge", ENTRY_ID, 1);
    let first = volume_on(ENTRY_ID, "data");
    let second = volume_on(ENTRY_ID, "logs");
    let fixture = WatchFixture::new(snapshot(vec![entry.clone()], vec![first.clone()]));
    let (wake, changes) = mpsc::channel(1);
    let mut stream = serve_fixture(entry.id, &fixture, changes);

    let frame = next_frame(&mut stream).await;
    assert_eq!(frame.volumes, vec![first.clone()]);

    fixture.set(snapshot(
        vec![entry.clone()],
        vec![first.clone(), second.clone()],
    ));
    wake.send(Ok(RuntimeTable::Volumes)).await.unwrap();

    let frame = next_frame(&mut stream).await;
    assert_eq!(frame.volumes, vec![first, second]);
}

#[tokio::test]
async fn unavailable_volume_is_incomplete_until_a_healthy_observation_recovers() {
    let entry = machine("edge", ENTRY_ID, 1);
    let volume = volume_on(ENTRY_ID, "data");
    let fixture = WatchFixture::new(snapshot(vec![entry.clone()], vec![volume.clone()]));
    let (wake, changes) = mpsc::channel(1);
    let mut stream = serve_fixture(entry.id, &fixture, changes);

    assert_eq!(next_frame(&mut stream).await.volumes, vec![volume.clone()]);

    let mut unavailable = snapshot(vec![entry.clone()], Vec::new());
    unavailable.volumes.incomplete_ids = vec![volume.id.clone()];
    fixture.set(unavailable);
    wake.send(Ok(RuntimeTable::Volumes)).await.unwrap();

    let incomplete = next_frame(&mut stream).await;
    assert!(incomplete.volumes.is_empty());
    assert_eq!(incomplete.incomplete_ids.volumes, vec![volume.id.clone()]);

    fixture.set(snapshot(vec![entry], vec![volume.clone()]));
    wake.send(Ok(RuntimeTable::Volumes)).await.unwrap();

    let recovered = next_frame(&mut stream).await;
    assert_eq!(recovered.volumes, vec![volume]);
    assert!(recovered.incomplete_ids.volumes.is_empty());
}

#[tokio::test]
async fn unchanged_assembled_observation_does_not_yield() {
    let entry = machine("edge", ENTRY_ID, 1);
    let volume = volume_on(ENTRY_ID, "data");
    let fixture = WatchFixture::new(snapshot(vec![entry.clone()], vec![volume]));
    let (wake, changes) = mpsc::channel(1);
    let mut stream = serve_fixture(entry.id, &fixture, changes);

    let _first = next_frame(&mut stream).await;
    wake.send(Ok(RuntimeTable::Volumes)).await.unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(50), stream.next())
            .await
            .is_err(),
        "a store wake whose reassembled observation is unchanged must not yield"
    );
}

#[tokio::test]
async fn reordered_container_rows_do_not_yield_a_phantom_update() {
    let entry = machine("edge", ENTRY_ID, 1);
    let service = container(CONTAINER_ID, "api", ContainerKind::ServiceContainer);
    let hook = container(HOOK_ID, "api", ContainerKind::PreDeployHook);
    let mut first = snapshot(vec![entry.clone()], Vec::new());
    first.containers = observations(vec![service.clone(), hook.clone()]);
    let fixture = WatchFixture::new(first);
    let (wake, changes) = mpsc::channel(1);
    let mut stream = serve_fixture(entry.id, &fixture, changes);

    let initial = next_frame(&mut stream).await;
    assert_eq!(
        initial
            .containers
            .iter()
            .map(|container| container.container_id)
            .collect::<Vec<_>>(),
        vec![service.container_id, hook.container_id]
    );

    let mut reordered = snapshot(vec![entry], Vec::new());
    reordered.containers = observations(vec![hook, service]);
    fixture.set(reordered);
    wake.send(Ok(RuntimeTable::Containers)).await.unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(50), stream.next())
            .await
            .is_err(),
        "reordering replicated Containers must not produce a Watch update"
    );
}

#[tokio::test]
async fn store_failure_ends_the_stream() {
    let entry = machine("edge", ENTRY_ID, 1);
    let fixture = WatchFixture::new(snapshot(vec![entry.clone()], Vec::new()));
    let (wake, changes) = mpsc::channel(1);
    let mut stream = serve_fixture(entry.id, &fixture, changes);

    let _first = next_frame(&mut stream).await;
    fixture.fail("store closed");
    wake.send(Ok(RuntimeTable::Volumes)).await.unwrap();

    let error = tokio::time::timeout(Duration::from_secs(1), stream.next())
        .await
        .expect("failure must end the stream")
        .expect("stream item")
        .expect_err("store failure is a stream error");
    assert_eq!(error.code(), tonic::Code::Unavailable);
    assert!(
        tokio::time::timeout(Duration::from_secs(1), stream.next())
            .await
            .expect("ended stream")
            .is_none()
    );
}

/// Every way the store side ends a Watch stream, as the client sees it: the Status code, its
/// message, and that the frame before it came first.
#[tokio::test]
async fn each_store_ending_is_one_unavailable_status_after_the_last_frame() {
    let entry = machine("edge", ENTRY_ID, 1);

    // The first load fails: no frame, one Status.
    let fixture = WatchFixture::new(snapshot(vec![entry.clone()], Vec::new()));
    fixture.fail("first load");
    let (_wake, changes) = mpsc::channel(1);
    let mut stream = serve_fixture(entry.id, &fixture, changes);
    let status = next_status(&mut stream).await;
    assert_eq!(status.code(), tonic::Code::Unavailable);
    assert_eq!(
        status.message(),
        "invalid Corrosion protocol response: first load"
    );
    assert!(stream.next().await.is_none());

    // A reload after a store wake fails: the first frame, then one Status.
    let fixture = WatchFixture::new(snapshot(vec![entry.clone()], Vec::new()));
    let (wake, changes) = mpsc::channel(1);
    let mut stream = serve_fixture(entry.id, &fixture, changes);
    let _first = next_frame(&mut stream).await;
    fixture.fail("reload");
    wake.send(Ok(RuntimeTable::Volumes)).await.unwrap();
    let status = next_status(&mut stream).await;
    assert_eq!(status.code(), tonic::Code::Unavailable);
    assert_eq!(
        status.message(),
        "invalid Corrosion protocol response: reload"
    );
    assert!(stream.next().await.is_none());

    // The subscription reports a stalled snapshot: the first frame, then one Status.
    let fixture = WatchFixture::new(snapshot(vec![entry.clone()], Vec::new()));
    let (wake, changes) = mpsc::channel(1);
    let mut stream = serve_fixture(entry.id, &fixture, changes);
    let _first = next_frame(&mut stream).await;
    wake.send(Err(Error::Protocol("subscription snapshot stalled".into())))
        .await
        .unwrap();
    let status = next_status(&mut stream).await;
    assert_eq!(status.code(), tonic::Code::Unavailable);
    assert_eq!(
        status.message(),
        "invalid Corrosion protocol response: subscription snapshot stalled"
    );
    assert!(stream.next().await.is_none());

    // The subscription stream ends: the first frame, then one Status.
    let fixture = WatchFixture::new(snapshot(vec![entry.clone()], Vec::new()));
    let (wake, changes) = mpsc::channel(1);
    let mut stream = serve_fixture(entry.id, &fixture, changes);
    let _first = next_frame(&mut stream).await;
    drop(wake);
    let status = next_status(&mut stream).await;
    assert_eq!(status.code(), tonic::Code::Unavailable);
    assert_eq!(status.message(), "Runtime Watch store subscription ended");
    assert!(stream.next().await.is_none());
}

#[tokio::test]
async fn dropping_the_stream_cancels_watch() {
    let entry = machine("edge", ENTRY_ID, 1);
    let fixture = WatchFixture::new(snapshot(vec![entry.clone()], Vec::new()));
    let (wake, changes) = mpsc::channel(1);
    let mut stream = serve_fixture(entry.id, &fixture, changes);

    let _first = next_frame(&mut stream).await;
    drop(stream);
    tokio::time::timeout(Duration::from_secs(1), wake.closed())
        .await
        .expect("dropping the Watch stream must cancel the store subscription");
}

#[tokio::test]
async fn reconnect_yields_a_fresh_complete_frame() {
    let entry = machine("edge", ENTRY_ID, 1);
    let first = volume_on(ENTRY_ID, "data");
    let replacement = volume_on(ENTRY_ID, "scratch");
    let fixture = WatchFixture::new(snapshot(vec![entry.clone()], vec![first.clone()]));
    let (_wake, changes) = mpsc::channel(1);
    let mut stream = serve_fixture(entry.id, &fixture, changes);

    let first_frame = next_frame(&mut stream).await;
    assert_eq!(first_frame.volumes, vec![first]);
    drop(stream);

    fixture.set(snapshot(vec![entry.clone()], vec![replacement.clone()]));
    let (_wake, changes) = mpsc::channel(1);
    let mut stream = serve_fixture(entry.id, &fixture, changes);
    let reconnect = next_frame(&mut stream).await;
    assert_eq!(reconnect.volumes, vec![replacement]);
    assert_eq!(reconnect.machines.len(), 1);
}

#[tokio::test]
async fn watch_stream_reports_entry_up_and_sampled_rtt() {
    let entry = machine("edge", ENTRY_ID, 1);
    let peer = machine("peer", PEER_ID, 2);
    let rtt = RttStatistics {
        median_ns: 1_500_000,
        population_stddev_ns: 250_000,
    };
    let telemetry = peer_sample(&peer, ployz_core::MembershipEvidence::Up, Some(rtt.clone()));
    let fixture = WatchFixture::new(snapshot(vec![entry.clone(), peer.clone()], Vec::new()));
    fixture.set_sample(Some(telemetry), OBSERVED_AT);
    let (_wake, changes) = mpsc::channel(1);
    let mut stream = serve_fixture(entry.id, &fixture, changes);

    let frame = next_frame(&mut stream).await;
    let entry_row = frame.machines.first().expect("entry Machine");
    let peer_row = frame.machines.get(1).expect("peer Machine");
    assert_eq!(entry_row.membership, MembershipObservation::Up);
    assert_eq!(entry_row.rtt, None);
    assert_eq!(peer_row.membership, MembershipObservation::Up);
    assert_eq!(peer_row.rtt, Some(rtt));
    assert_eq!(frame.observed_at, OBSERVED_AT);
}

#[tokio::test]
async fn semantic_telemetry_change_yields_a_new_complete_frame() {
    let entry = machine("edge", ENTRY_ID, 1);
    let peer = machine("peer", PEER_ID, 2);
    let first = peer_sample(&peer, ployz_core::MembershipEvidence::Up, None);
    let second = peer_sample(&peer, ployz_core::MembershipEvidence::Suspect, None);
    let fixture = WatchFixture::new(snapshot(vec![entry.clone(), peer.clone()], Vec::new()));
    fixture.set_sample(Some(first), OBSERVED_AT);
    let (_wake, changes) = mpsc::channel(1);
    let (ticks, tick_rx) = mpsc::channel(1);
    let mut stream = serve_sampled(entry.id, &fixture, changes, tick_rx);

    let frame = heard_frame(&mut stream).await;
    assert_eq!(
        frame.machines.get(1).expect("peer Machine").membership,
        MembershipObservation::Up
    );

    fixture.set_sample(Some(second), "2024-01-01T00:00:01Z");
    ticks.send(()).await.unwrap();

    let frame = next_frame(&mut stream).await;
    assert_eq!(
        frame.machines.get(1).expect("peer Machine").membership,
        MembershipObservation::Suspect
    );
    assert_eq!(frame.observed_at, "2024-01-01T00:00:01Z");
}

#[tokio::test]
async fn unchanged_telemetry_sample_does_not_yield_when_observed_at_advances() {
    let entry = machine("edge", ENTRY_ID, 1);
    let peer = machine("peer", PEER_ID, 2);
    let telemetry = peer_sample(&peer, ployz_core::MembershipEvidence::Up, None);
    let fixture = WatchFixture::new(snapshot(vec![entry.clone(), peer.clone()], Vec::new()));
    fixture.set_sample(Some(telemetry.clone()), OBSERVED_AT);
    let (_wake, changes) = mpsc::channel(1);
    let (ticks, tick_rx) = mpsc::channel(1);
    let mut stream = serve_sampled(entry.id, &fixture, changes, tick_rx);

    let first = heard_frame(&mut stream).await;
    assert_eq!(first.observed_at, OBSERVED_AT);

    fixture.set_sample(Some(telemetry), "2024-01-01T00:00:01Z");
    ticks.send(()).await.unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(50), stream.next())
            .await
            .is_err(),
        "an unchanged membership/RTT sample must not yield because time or observed_at advanced"
    );
}

#[tokio::test]
async fn rtt_jitter_does_not_yield_and_a_real_move_does() {
    let entry = machine("edge", ENTRY_ID, 1);
    let peer = machine("peer", PEER_ID, 2);
    let rtt = |median_ns| RttStatistics {
        median_ns,
        population_stddev_ns: median_ns / 7,
    };
    let fixture = WatchFixture::new(snapshot(vec![entry.clone(), peer.clone()], Vec::new()));
    fixture.set_sample(
        Some(peer_sample(
            &peer,
            ployz_core::MembershipEvidence::Up,
            Some(rtt(20_000_000)),
        )),
        OBSERVED_AT,
    );
    let (_wake, changes) = mpsc::channel(1);
    let (ticks, tick_rx) = mpsc::channel(1);
    let mut stream = serve_sampled(entry.id, &fixture, changes, tick_rx);
    heard_frame(&mut stream).await;

    for median_ns in [20_400_000, 19_700_000, 21_900_000] {
        fixture.set_sample(
            Some(peer_sample(
                &peer,
                ployz_core::MembershipEvidence::Up,
                Some(rtt(median_ns)),
            )),
            "2024-01-01T00:00:01Z",
        );
        ticks.send(()).await.unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(50), stream.next())
                .await
                .is_err(),
            "an RTT that only jitters must not yield a frame"
        );
    }

    fixture.set_sample(
        Some(peer_sample(
            &peer,
            ployz_core::MembershipEvidence::Up,
            Some(rtt(45_000_000)),
        )),
        "2024-01-01T00:00:02Z",
    );
    ticks.send(()).await.unwrap();
    let frame = next_frame(&mut stream).await;
    assert_eq!(
        frame.machines.get(1).expect("peer Machine").rtt,
        Some(rtt(45_000_000))
    );
}

#[tokio::test]
async fn unavailable_sample_after_telemetry_keeps_replicated_rows() {
    let entry = machine("edge", ENTRY_ID, 1);
    let peer = machine("peer", PEER_ID, 2);
    let telemetry = peer_sample(&peer, ployz_core::MembershipEvidence::Up, None);
    let fixture = WatchFixture::new(snapshot(vec![entry.clone(), peer.clone()], Vec::new()));
    fixture.set_sample(Some(telemetry), OBSERVED_AT);
    let (_wake, changes) = mpsc::channel(1);
    let (ticks, tick_rx) = mpsc::channel(1);
    let mut stream = serve_sampled(entry.id, &fixture, changes, tick_rx);

    let frame = heard_frame(&mut stream).await;
    assert_eq!(
        frame.machines.get(1).expect("peer Machine").membership,
        MembershipObservation::Up
    );

    fixture.set_sample(None, "2024-01-01T00:00:01Z");
    ticks.send(()).await.unwrap();
    let frame = next_frame(&mut stream).await;
    assert_eq!(
        frame.machines.get(1).expect("peer Machine").membership,
        MembershipObservation::Unknown
    );
    assert_eq!(frame.machines.get(1).expect("peer Machine").rtt, None);
}

#[tokio::test]
async fn a_peer_whose_daemon_stops_answering_is_named_until_it_answers() {
    let entry = machine("edge", ENTRY_ID, 1);
    let peer = machine("peer", PEER_ID, 2);
    let fixture = WatchFixture::new(snapshot(vec![entry.clone(), peer.clone()], Vec::new()));
    fixture.set_sample(
        Some(peer_sample(&peer, ployz_core::MembershipEvidence::Up, None)),
        OBSERVED_AT,
    );
    let (_wake, changes) = mpsc::channel(1);
    let (_ticks, tick_rx) = mpsc::channel(1);
    let mut stream = serve_sampled(entry.id, &fixture, changes, tick_rx);

    let mut both = vec![entry.id, peer.id];
    both.sort_unstable();

    // Sent before any probe: the peer is in neither list, never read as answering.
    let first = next_frame(&mut stream).await;
    assert!(first.unanswered.is_empty());
    assert_eq!(first.answered, Some(vec![entry.id]));
    let heard = next_frame(&mut stream).await;
    assert_eq!(heard.answered.as_ref(), Some(&both));

    fixture.silence(&peer, true);
    let silent = next_frame(&mut stream).await;
    assert_eq!(silent.unanswered, vec![peer.id]);
    assert_eq!(silent.answered, Some(vec![entry.id]));
    assert_eq!(
        silent.machines.get(1).expect("peer Machine").membership,
        MembershipObservation::Up,
        "membership stays as gossip reports it"
    );

    fixture.silence(&peer, false);
    let back = next_frame(&mut stream).await;
    assert!(back.unanswered.is_empty());
    assert_eq!(back.answered, Some(both));
}

#[tokio::test(start_paused = true)]
async fn one_missed_probe_names_no_one() {
    let entry = machine("edge", ENTRY_ID, 1);
    let peer = machine("peer", PEER_ID, 2);
    let fixture = WatchFixture::new(snapshot(vec![entry.clone(), peer.clone()], Vec::new()));
    fixture.set_sample(
        Some(peer_sample(&peer, ployz_core::MembershipEvidence::Up, None)),
        OBSERVED_AT,
    );
    let (_wake, changes) = mpsc::channel(1);
    let (_ticks, tick_rx) = mpsc::channel(1);
    let mut stream = serve_sampled(entry.id, &fixture, changes, tick_rx);
    next_frame(&mut stream).await;
    // The first probe's answer.
    next_frame(&mut stream).await;

    // Silent for exactly one probe, then answering: never two misses in a row.
    fixture.silence(&peer, true);
    while fixture.missed() == 0 {
        tokio::time::sleep(PROBE_EVERY / 4).await;
    }
    fixture.silence(&peer, false);
    assert_eq!(fixture.missed(), 1);
    assert!(
        tokio::time::timeout(PROBE_EVERY * 10, stream.next())
            .await
            .is_err(),
        "a single miss must not yield a frame"
    );
}

#[tokio::test]
async fn a_peer_membership_already_reads_down_is_not_named() {
    let entry = machine("edge", ENTRY_ID, 1);
    let peer = machine("peer", PEER_ID, 2);
    let fixture = WatchFixture::new(snapshot(vec![entry.clone(), peer.clone()], Vec::new()));
    fixture.set_sample(
        Some(peer_sample(
            &peer,
            ployz_core::MembershipEvidence::Down,
            None,
        )),
        OBSERVED_AT,
    );
    fixture.silence(&peer, true);
    let (_wake, changes) = mpsc::channel(1);
    let (_ticks, tick_rx) = mpsc::channel(1);
    let mut stream = serve_sampled(entry.id, &fixture, changes, tick_rx);

    let first = next_frame(&mut stream).await;
    assert!(first.unanswered.is_empty());
    assert_eq!(first.answered, Some(vec![entry.id]));
    assert!(
        tokio::time::timeout(PROBE_EVERY * 10, stream.next())
            .await
            .is_err(),
        "a Machine that doesn't invite RPC is never probed"
    );
}

#[derive(Clone)]
struct WatchFixture {
    snapshot: Arc<Mutex<Result<RuntimeWatchSnapshot, String>>>,
    sample: Arc<Mutex<(Option<RuntimeWatchTelemetry>, String)>>,
    silent: Arc<Mutex<std::collections::BTreeSet<ployz_core::ManagementAddress>>>,
    missed: Arc<std::sync::atomic::AtomicUsize>,
}

impl WatchFixture {
    fn new(snapshot: RuntimeWatchSnapshot) -> Self {
        Self {
            snapshot: Arc::new(Mutex::new(Ok(snapshot))),
            sample: Arc::new(Mutex::new((None, OBSERVED_AT.into()))),
            silent: Arc::default(),
            missed: Arc::default(),
        }
    }

    fn set(&self, snapshot: RuntimeWatchSnapshot) {
        *self.snapshot.lock().unwrap() = Ok(snapshot);
    }

    fn set_sample(&self, telemetry: Option<RuntimeWatchTelemetry>, observed_at: &str) {
        *self.sample.lock().unwrap() = (telemetry, observed_at.into());
    }

    fn fail(&self, message: &str) {
        *self.snapshot.lock().unwrap() = Err(message.into());
    }

    async fn load(&self) -> Result<RuntimeWatchSnapshot, Error> {
        match &*self.snapshot.lock().unwrap() {
            Ok(snapshot) => Ok(snapshot.clone()),
            Err(message) => Err(Error::Protocol(message.clone())),
        }
    }

    async fn reload(&self, table: RuntimeTable) -> Result<TableRows, Error> {
        let snapshot = self.load().await?;
        Ok(match table {
            RuntimeTable::Machines => TableRows::Machines(snapshot.machines),
            RuntimeTable::Containers => TableRows::Containers(snapshot.containers),
            RuntimeTable::Volumes => TableRows::Volumes(snapshot.volumes),
            RuntimeTable::Certificates => TableRows::Certificates(snapshot.certificates),
        })
    }

    fn silence(&self, machine: &Machine, silent: bool) {
        let mut set = self.silent.lock().unwrap();
        if silent {
            set.insert(machine.management_address());
        } else {
            set.remove(&machine.management_address());
        }
    }

    fn missed(&self) -> usize {
        self.missed.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn sample(&self) -> LatestSample {
        let (telemetry, observed_at) = self.sample.lock().unwrap().clone();
        LatestSample {
            telemetry,
            observed_at,
        }
    }
}

fn serve_fixture(
    entry_id: MachineId,
    fixture: &WatchFixture,
    changes: mpsc::Receiver<Result<RuntimeTable, Error>>,
) -> crate::logs::RpcStream {
    serve_sampled(entry_id, fixture, changes, mpsc::channel(1).1)
}

fn serve_sampled(
    entry_id: MachineId,
    fixture: &WatchFixture,
    changes: mpsc::Receiver<Result<RuntimeTable, Error>>,
    ticks: mpsc::Receiver<()>,
) -> crate::logs::RpcStream {
    let load_fixture = fixture.clone();
    let reload_fixture = fixture.clone();
    let sample_fixture = fixture.clone();
    let probe_fixture = fixture.clone();
    serve_runtime_watch(
        entry_id,
        move || {
            let fixture = load_fixture.clone();
            async move { fixture.load().await }
        },
        move |table| {
            let fixture = reload_fixture.clone();
            async move { fixture.reload(table).await }
        },
        move || {
            let fixture = sample_fixture.clone();
            async move { fixture.sample() }
        },
        ReceiverStream::new(changes),
        ReceiverStream::new(ticks),
        PROBE_EVERY,
        move |address| {
            let silent = probe_fixture.silent.lock().unwrap().contains(&address);
            if silent {
                probe_fixture
                    .missed
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
            async move { !silent }
        },
    )
}

const PROBE_EVERY: Duration = Duration::from_millis(20);

async fn next_frame(
    stream: &mut (
             impl futures_util::Stream<Item = Result<ployz_core::OpaquePayload, tonic::Status>> + Unpin
         ),
) -> ployz_core::RuntimeWatchFrame {
    let payload = tokio::time::timeout(Duration::from_secs(1), stream.next())
        .await
        .expect("Watch frame")
        .expect("open stream")
        .expect("Watch status");
    decode_runtime_watch_frame(&payload).unwrap()
}

/// The frame after the first, which the first probe's answers yield: a test that changes
/// something next starts from it, so that frame is not read as the change's.
async fn heard_frame(
    stream: &mut (
             impl futures_util::Stream<Item = Result<ployz_core::OpaquePayload, tonic::Status>> + Unpin
         ),
) -> ployz_core::RuntimeWatchFrame {
    let first = next_frame(stream).await;
    assert_eq!(first.answered.map(|answered| answered.len()), Some(1));
    next_frame(stream).await
}

async fn next_status(
    stream: &mut (
             impl futures_util::Stream<Item = Result<ployz_core::OpaquePayload, tonic::Status>> + Unpin
         ),
) -> tonic::Status {
    tokio::time::timeout(Duration::from_secs(1), stream.next())
        .await
        .expect("Watch status")
        .expect("open stream")
        .expect_err("a Watch status")
}

fn snapshot(machines: Vec<Machine>, volumes: Vec<DockerVolume>) -> RuntimeWatchSnapshot {
    RuntimeWatchSnapshot {
        machines: observations(machines),
        containers: observations(Vec::new()),
        volumes: observations(volumes),
        certificates: ReplicatedObservations {
            observations: Vec::new(),
            incomplete_ids: Vec::new(),
        },
    }
}

#[path = "runtime_watch_tests/shared.rs"]
mod shared;
