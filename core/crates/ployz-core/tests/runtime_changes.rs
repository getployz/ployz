use std::collections::BTreeSet;

use ployz_core::{
    AdvertisedEndpoint, CertificateAvailability, CertificateBackoff, CertificateFailureKind,
    CertificateHold, CertificateHost, CertificateObservation, CodecError, ContainerId,
    ContainerKind, ContainerObservation, ContainerRuntimeObservation, ContractDescription,
    DockerVolume, DockerVolumeId, DockerVolumeName, HealthObservation, Heard, Machine, MachineId,
    MachineName, MachineRow, MachineRuntime, MembershipObservation, Namespace, OpaquePayload,
    PROTOCOL_MAJOR, RUNTIME_CHANGES_CAPABILITY, ResolvedServiceSpec, Row, RowKind, RowOp,
    RpcRequestBody, RuntimeChange, RuntimeChangesRequest, RuntimeRows, Sealing, ServiceId,
    ServiceName, WireGuardPublicKey, op,
};
use serde_json::{Value, json};

const MACHINE_ID: &str = "0123456789abcdef0123456789abcdef";
const OTHER_MACHINE_ID: &str = "fedcba9876543210fedcba9876543210";
const SERVICE_ID: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const CONTAINER_ID: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const INCOMPLETE_CONTAINER_ID: &str =
    "2222222222222222222222222222222222222222222222222222222222222222";
const FROZEN_ROWS: &str = include_str!("fixtures/runtime_changes_rows.json");

#[test]
fn runtime_changes_capability_is_advertised_and_not_inferred_from_daemon_version() {
    let old_daemon = ContractDescription {
        machine_id: MachineId::parse(MACHINE_ID).unwrap(),
        protocol_major: PROTOCOL_MAJOR,
        daemon_version: "9.9.9".into(),
        capabilities: BTreeSet::new(),
        sealing: None,
        attest: None,
    };
    assert!(!old_daemon.supports(RUNTIME_CHANGES_CAPABILITY));

    let new_daemon = ContractDescription {
        machine_id: MachineId::parse(MACHINE_ID).unwrap(),
        protocol_major: PROTOCOL_MAJOR,
        daemon_version: "0.0.1".into(),
        capabilities: BTreeSet::from([ployz_core::CapabilityName::parse(
            RUNTIME_CHANGES_CAPABILITY,
        )
        .unwrap()]),
        sealing: None,
        attest: None,
    };
    assert!(new_daemon.supports(RUNTIME_CHANGES_CAPABILITY));
}

#[test]
fn runtime_changes_request_is_empty_and_catalogued() {
    let encoded = op::RuntimeChanges::into_request(RuntimeChangesRequest::default())
        .encode()
        .unwrap();
    assert_eq!(
        encoded.decode_request().unwrap().body,
        RpcRequestBody::RuntimeChanges(RuntimeChangesRequest::default())
    );
}

#[test]
fn frozen_rows_round_trip_every_kind() {
    let change: RuntimeChange = serde_json::from_str(FROZEN_ROWS).unwrap();
    assert_eq!(change, expected_rows());
    let encoded = OpaquePayload::from_json(&change).unwrap();
    let wire: Value = encoded.decode_json().unwrap();
    assert!(wire.get("services").is_none());
    assert_eq!(encoded.decode_json::<RuntimeChange>().unwrap(), change);
}

#[test]
fn services_follow_the_container_rows() {
    let mut rows = RuntimeRows::new();
    let entry = MachineId::parse(MACHINE_ID).unwrap();
    for change in [
        RuntimeChange::Snapshot { entry },
        serde_json::from_str(FROZEN_ROWS).unwrap(),
        RuntimeChange::Ready,
    ] {
        rows.apply(change).unwrap();
    }
    assert_eq!(rows.view().services().len(), 1);
    rows.apply(RuntimeChange::Rows {
        ops: vec![RowOp::Del {
            kind: RowKind::Container,
            key: CONTAINER_ID.into(),
        }],
        at: "2024-01-01T00:00:01Z".into(),
    })
    .unwrap();
    assert!(rows.view().services().is_empty());
}

#[test]
fn a_change_payload_rejects_malformed_json() {
    let error = OpaquePayload::new(b"{".to_vec())
        .decode_json::<RuntimeChange>()
        .unwrap_err();
    assert!(matches!(error, CodecError::DecodeJson(_)));
}

#[test]
fn frozen_rows_never_carry_certificate_material_or_dns_credentials() {
    let fixture: Value = serde_json::from_str(FROZEN_ROWS).unwrap();
    let serialized = serde_json::to_value(expected_rows()).unwrap();
    for payload in [&fixture, &serialized] {
        assert_no_secret_material(payload);
    }
}

#[test]
fn rows_accept_unknown_fields_and_honest_defaults() {
    let mut additive: Value = serde_json::from_str(FROZEN_ROWS).unwrap();
    additive
        .as_object_mut()
        .expect("change object")
        .insert("future_lens".into(), json!({ "vendor": true }));
    insert_json_field(&mut additive, "/ops/0", "future_op_field", json!(1));
    insert_json_field(
        &mut additive,
        "/ops/3/row",
        "certificate",
        json!("-----BEGIN CERTIFICATE-----\n"),
    );
    insert_json_field(
        &mut additive,
        "/ops/3/row",
        "private_key",
        json!("-----BEGIN PRIVATE KEY-----\n"),
    );
    insert_json_field(
        &mut additive,
        "/ops/5/row",
        "challenge_token",
        json!("http-01-token"),
    );

    let decoded = serde_json::from_value::<RuntimeChange>(additive).unwrap();
    assert_eq!(decoded, expected_rows());
    let redacted = serde_json::to_value(&decoded).unwrap();
    assert!(redacted.get("future_lens").is_none());
    assert_no_secret_material(&redacted);

    let RowOp::Put(Row::Machine(row)) = serde_json::from_value::<RowOp>(json!({
        "op": "put",
        "kind": "machine",
        "row": {
            "machine": serde_json::to_value(machine()).unwrap(),
            "membership": "up"
        }
    }))
    .unwrap() else {
        panic!("a Machine row");
    };
    assert_eq!(row.membership_evidence, None);
    assert_eq!(row.heard, None, "absent: the entry has not probed it yet");
}

#[test]
fn machine_rows_from_older_daemons_leave_sealing_unknown() {
    let sealing = |change: &RuntimeChange| match change {
        RuntimeChange::Rows { ops, .. } => match ops.first() {
            Some(RowOp::Put(Row::Machine(row))) => row.machine.runtime.sealing,
            other => panic!("{other:?}"),
        },
        other @ (RuntimeChange::Snapshot { .. }
        | RuntimeChange::Ready
        | RuntimeChange::Unrecognized) => panic!("{other:?}"),
    };
    let older: RuntimeChange = serde_json::from_str(FROZEN_ROWS).unwrap();
    assert_eq!(sealing(&older), None);

    let mut current: Value = serde_json::from_str(FROZEN_ROWS).unwrap();
    insert_json_field(
        &mut current,
        "/ops/0/row/machine/runtime",
        "sealing",
        json!({ "kind": "needs_access" }),
    );
    let decoded = serde_json::from_value::<RuntimeChange>(current).unwrap();
    assert_eq!(sealing(&decoded), Some(Sealing::NeedsAccess));
}

#[test]
fn observation_enums_keep_an_unknown_case() {
    let status: CertificateAvailability = serde_json::from_str("\"renewing\"").unwrap();
    assert_eq!(
        status,
        CertificateAvailability::Unrecognized("renewing".into())
    );
    assert_eq!(serde_json::to_string(&status).unwrap(), "\"renewing\"");

    let kind: CertificateFailureKind = serde_json::from_str("\"rate_limited\"").unwrap();
    assert_eq!(
        kind,
        CertificateFailureKind::Unrecognized("rate_limited".into())
    );

    let cert: CertificateObservation = serde_json::from_value(json!({
        "hostname": "app.example.com",
        "status": "renewing",
        "issuer": "future"
    }))
    .unwrap();
    assert_eq!(cert.hostname.as_str(), "app.example.com");
    assert_eq!(
        cert.status,
        CertificateAvailability::Unrecognized("renewing".into())
    );
    assert_eq!(cert.last_error, None);
    assert_eq!(cert.backoff, None);
}

/// The sentence a Machine records when the Tunnel Door serves every certificate is on the wire
/// as plain `last_error` text, which every reader, old or new, knows by its exact spelling.
#[test]
fn a_certificate_the_tunnel_serves_is_carried_as_plain_last_error_text() {
    let sentence = "Cloudflare serves the certificate while every Server uses the Tunnel Door";
    let cert: CertificateObservation = serde_json::from_value(json!({
        "hostname": "app.example.com",
        "status": "failure",
        "last_error": sentence,
        "issuer": "future",
        "held": "tunnel_serves"
    }))
    .unwrap();
    assert_eq!(cert.status, CertificateAvailability::Failure);
    assert_eq!(cert.last_error.as_deref(), Some(sentence));
    assert_eq!(
        serde_json::to_value(&cert).unwrap(),
        json!({
            "hostname": "app.example.com",
            "status": "failure",
            "last_error": sentence,
            "backoff": null,
            "via_proxy": false,
        }),
        "an unknown field is dropped and the row gains no field"
    );
}

#[test]
fn a_hold_is_the_failure_row_whose_last_error_is_exactly_its_sentence() {
    let sentence = "Cloudflare serves the certificate while every Server uses the Tunnel Door";
    assert_eq!(CertificateHold::TunnelServes.sentence(), sentence);
    assert_eq!(
        CertificateHold::of_sentence(CertificateHold::TunnelServes.sentence()),
        Some(CertificateHold::TunnelServes)
    );
    let observed = |status: &str, last_error: Option<&str>| -> CertificateObservation {
        serde_json::from_value(json!({
            "hostname": "app.example.com",
            "status": status,
            "last_error": last_error,
        }))
        .unwrap()
    };
    assert_eq!(
        observed("failure", Some(sentence)).hold(),
        Some(CertificateHold::TunnelServes)
    );
    for status in ["available", "pending", "unknown", "renewing"] {
        assert_eq!(observed(status, Some(sentence)).hold(), None, "{status}");
    }
    for last_error in [
        None,
        Some(""),
        Some("Cloudflare serves the certificate"),
        Some("cloudflare serves the certificate while every server uses the tunnel door"),
        Some(&format!("{sentence}; stored HTTP-01 challenge is invalid")),
    ] {
        assert_eq!(
            observed("failure", last_error).hold(),
            None,
            "{last_error:?}"
        );
    }
}

fn insert_json_field(payload: &mut Value, pointer: &str, key: &str, value: Value) {
    payload
        .pointer_mut(pointer)
        .and_then(Value::as_object_mut)
        .unwrap_or_else(|| panic!("{pointer}"))
        .insert(key.into(), value);
}

fn assert_no_secret_material(payload: &Value) {
    let text = payload.to_string();
    for forbidden in [
        "BEGIN CERTIFICATE",
        "BEGIN PRIVATE KEY",
        "private_key",
        "challenge_token",
        "challenge_response",
        "renewal_token",
    ] {
        assert!(
            !text.contains(forbidden),
            "{forbidden} must not appear on a runtime row"
        );
    }
}

fn machine() -> Machine {
    Machine {
        labels: Default::default(),
        accepts_builds: true,
        accepts_services: true,
        accepts_ingress: true,
        id: MachineId::parse(MACHINE_ID).unwrap(),
        name: MachineName::parse("edge").unwrap(),
        subnet: "10.210.1.0/24".parse().unwrap(),
        public_key: WireGuardPublicKey([0; 32]),
        waypost_key: ployz_core::WaypostPublicKey([8; 32]),
        public_ip: None,
        advertised_endpoints: vec![AdvertisedEndpoint("203.0.113.10:51820".parse().unwrap())],
        runtime: MachineRuntime {
            daemon_version: "0.1.0".into(),
            docker_version: "27.0.0".into(),
            hostname: "edge".into(),
            architecture: "x86_64".into(),
            os_pretty_name: "Debian".into(),
            kernel_version: "6.1.0".into(),
            memory_total_bytes: None,
            building: None,
            legacy_running_builds: 0,
            sealing: None,
            store_filesystem: None,
            store_syncs_commits: None,
            capabilities: BTreeSet::new(),
            device_enforcement: None,
            management_identity: None,
            leaving: false,
            storage: None,
            docker_disk_flags: None,
            legacy_docker_disk: None,
            health: None,
            host_posture: None,
        },
        join_approval: None,
        build_concurrency: None,
    }
}

fn expected_rows() -> RuntimeChange {
    let certificate = |host: &str, status| CertificateObservation {
        hostname: CertificateHost::parse(host).unwrap(),
        status,
        last_error: None,
        backoff: None,
        via_proxy: false,
    };
    let incomplete = |kind, key: String| RowOp::Incomplete { kind, key };
    RuntimeChange::Rows {
        ops: vec![
            RowOp::Put(Row::Machine(MachineRow {
                machine: machine(),
                membership: MembershipObservation::Up,
                membership_evidence: None,
                heard: Some(Heard::Answered),
                joined_at: None,
            })),
            RowOp::Put(Row::Container(container_observation())),
            RowOp::Put(Row::Volume(DockerVolume {
                id: DockerVolumeId {
                    machine_id: MachineId::parse(MACHINE_ID).unwrap(),
                    name: DockerVolumeName::parse("data").unwrap(),
                },
                options: [("type".into(), "none".into())].into(),
                labels: [("purpose".into(), "database".into())].into(),
                storage: ployz_core::DockerVolumeStorageObservation::Plain {
                    driver: "local".into(),
                },
            })),
            RowOp::Put(Row::Certificate(certificate(
                "ok.example.com",
                CertificateAvailability::Available,
            ))),
            RowOp::Put(Row::Certificate(certificate(
                "new.example.com",
                CertificateAvailability::Pending,
            ))),
            RowOp::Put(Row::Certificate(CertificateObservation {
                last_error: Some(
                    "Ingress Hostname app.example.com does not resolve; it should resolve to 192.0.2.1."
                        .into(),
                ),
                backoff: Some(CertificateBackoff {
                    failure_kind: CertificateFailureKind::DoesNotResolve,
                    next_attempt_at: "2024-01-01T01:00:00Z".into(),
                    failures: 2,
                }),
                ..certificate("app.example.com", CertificateAvailability::Failure)
            })),
            RowOp::Put(Row::Certificate(certificate(
                "maybe.example.com",
                CertificateAvailability::Unknown,
            ))),
            incomplete(RowKind::Machine, OTHER_MACHINE_ID.into()),
            incomplete(RowKind::Container, INCOMPLETE_CONTAINER_ID.into()),
            incomplete(RowKind::Volume, format!("{OTHER_MACHINE_ID}/scratch")),
            incomplete(RowKind::Certificate, "pending.example.com".into()),
        ],
        at: "2024-01-01T00:00:00Z".into(),
    }
}

fn container_observation() -> ContainerObservation {
    let service_id = ServiceId::parse(SERVICE_ID).unwrap();
    let service_name = ServiceName::parse("api").unwrap();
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
        container_id: ContainerId::parse(CONTAINER_ID).unwrap(),
        display_name: "api-1".into(),
        created_at_unix_nanos: 1_700_000_000_000_000_000,
        machine_id: MachineId::parse(MACHINE_ID).unwrap(),
        namespace: Namespace::parse("app").unwrap(),
        kind: ContainerKind::ServiceContainer,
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
        handed_off: None,
    })
    .unwrap()
}

#[test]
fn messages_and_ops_from_a_newer_daemon_are_skipped() {
    let message: RuntimeChange =
        serde_json::from_value(json!({ "t": "future_message", "x": 1 })).unwrap();
    assert_eq!(message, RuntimeChange::Unrecognized);
    let rows: RuntimeChange = serde_json::from_value(json!({
        "t": "rows",
        "at": "2026-12-01T00:00:00Z",
        "ops": [{ "op": "future_op", "x": 1 }],
    }))
    .unwrap();
    assert_eq!(
        rows,
        RuntimeChange::Rows {
            ops: vec![RowOp::Unrecognized],
            at: "2026-12-01T00:00:00Z".into(),
        }
    );

    let mut fold = RuntimeRows::new();
    fold.apply(RuntimeChange::Snapshot {
        entry: MachineId::parse(MACHINE_ID).unwrap(),
    })
    .unwrap();
    fold.apply(rows.clone()).unwrap();
    fold.apply(message.clone()).unwrap();
    fold.apply(RuntimeChange::Ready).unwrap();
    assert!(fold.ready());
    assert_eq!(fold.apply(rows).unwrap(), Vec::new());
    assert_eq!(fold.apply(message).unwrap(), Vec::new());
}
