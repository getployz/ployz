use std::{
    collections::{BTreeMap, BTreeSet},
    net::Ipv4Addr,
};

use ployz_core::{
    AnswerWhen, BuildGrantId, BuildGrantInspected, CapabilityName, CertificateHost,
    CertificateMaterialChange, CertificateMaterialPublished, CodecError, ContainerHostname,
    ContainerId, ContainerKind, ContainerLabels, ContainerRuntimeObservation, ContractDescription,
    DESCRIBE_CONTRACT_CAPABILITY, DescribeContractRequest, DiskSpace, DockerVolumeName,
    ENSURE_IMAGE_INGEST_CAPABILITY, EnsureImageIngestRequest, ExposedPort, ExtraHost,
    FORGET_MACHINE_CAPABILITY, FanoutFailure, FanoutOutcome, FanoutResponse, ForgetRequest,
    Forgotten, FramingError, HealthObservation, ImageDigest, ImageIngestDestination,
    ImageIngestOpened, ImageIngestReason, ImagePulled, ImageRemoval, ImageRemovalOutcome,
    ImageSummary, ImagesRemoved, IngressHost, InspectBuildGrantRequest, InspectRequest,
    LEAVE_MACHINE_CAPABILITY, LIST_IMAGES_CAPABILITY, LeaveRequest, Left, LeftPhase,
    ListImagesRequest, MachineFailure, MachineGateway, MachineId, MachineImages, MachineName,
    MachineRelease, MachineSubnet, MachineSuccess, MachineUpdate, MachineUpgradeAttempt,
    MachineUpgradeAttemptId, MachineUpgradeOutcome, MachineUpgradeStage, MachineVersion,
    ManagementAddress, NameMatches, Namespace, OpaquePayload, PROTOCOL_MAJOR,
    PULL_IMAGE_FROM_MACHINE_CAPABILITY, PartialResult, PortPublication, PruneImagesRequest,
    PublicIpDiscovery, PublicIpUpdate, PublishCertificateMaterialRequest,
    PullImageFromMachineRequest, RequestMachineUpgradeRequest, ResolvedServiceSpec, ResponseKind,
    RpcError, RpcErrorCode, RpcRequestBody, RpcResponse, RpcResponseBody, RunRotation, ServiceId,
    ServiceName, TokenRequest, UpdateMachineRequest, VolumeSource, encode_grpc_frame, grpc_frames,
    labels, op,
};
use prost::Message;
use serde_json::{Value, json};

const MACHINE_ID: &str = "0123456789abcdef0123456789abcdef";
const OTHER_MACHINE_ID: &str = "fedcba9876543210fedcba9876543210";

#[test]
fn ployz_owned_ports_use_the_fixed_ploy_range() {
    assert_eq!(
        [
            ployz_core::MACHINE_API_PORT,
            ployz_core::CORROSION_GOSSIP_PORT,
            ployz_core::CORROSION_API_PORT,
            ployz_core::UNREGISTRY_PORT,
            ployz_core::MANAGEMENT_PORT,
        ],
        [7569, 7570, 7571, 7572, 7573]
    );
}

#[test]
fn provisioned_volume_sources_carry_required_positive_byte_counts() {
    let valid = json!({
        "kind": "provisioned",
        "name": "data",
        "maximum_bytes": 1_073_741_824_i64,
        "labels": {"backup": "daily"}
    });
    let source: VolumeSource = serde_json::from_value(valid.clone()).unwrap();
    assert_eq!(serde_json::to_value(source).unwrap(), valid);
    let exact_u64_max = json!({
        "kind": "provisioned",
        "name": "data",
        "maximum_bytes": u64::MAX,
        "labels": {}
    });
    let source: VolumeSource = serde_json::from_value(exact_u64_max.clone()).unwrap();
    assert_eq!(serde_json::to_value(source).unwrap(), exact_u64_max);
    for invalid in [
        r#"{"kind":"provisioned","name":"data"}"#,
        r#"{"kind":"provisioned","name":"data","maximum_bytes":0}"#,
        r#"{"kind":"provisioned","name":"data","maximum_bytes":-1}"#,
        r#"{"kind":"provisioned","name":"data","maximum_bytes":"1073741824"}"#,
        r#"{"kind":"provisioned","name":"data","maximum_bytes":18446744073709551616}"#,
    ] {
        assert!(serde_json::from_str::<VolumeSource>(invalid).is_err());
    }
}

#[test]
fn service_volume_source_wire_forms_are_exact() {
    assert!(ployz_core::VolumeDriver::parse("ployz", BTreeMap::new()).is_err());

    for valid in [
        json!({"kind": "external", "name": "shared"}),
        json!({
            "kind": "ordinary",
            "name": "data",
            "driver": {"name": "local", "options": {}},
            "labels": {"backup": "daily"}
        }),
        json!({
            "kind": "provisioned",
            "name": "bounded",
            "maximum_bytes": 1_073_741_824_i64,
            "labels": {}
        }),
    ] {
        let source: VolumeSource = serde_json::from_value(valid.clone()).unwrap();
        assert_eq!(serde_json::to_value(source).unwrap(), valid);
    }

    for invalid in [
        json!({"kind": "named", "name": "data"}),
        json!({
            "kind": "ordinary",
            "name": "data",
            "driver": {"name": "ployz", "options": {}}
        }),
    ] {
        assert!(serde_json::from_value::<VolumeSource>(invalid).is_err());
    }
}

#[test]
fn identities_validate_and_serialize_as_their_wire_strings() {
    let machine = MachineId::parse(MACHINE_ID).unwrap();
    assert_eq!(
        serde_json::to_string(&machine).unwrap(),
        format!("\"{MACHINE_ID}\"")
    );
    assert_eq!(
        serde_json::from_str::<MachineId>(&format!("\"{MACHINE_ID}\"")).unwrap(),
        machine
    );

    assert!(MachineId::parse("0123456789ABCDEF0123456789ABCDEF").is_err());
    assert!(ServiceId::parse("too-short").is_err());
    assert!(ServiceName::parse("Uppercase").is_err());
    assert!(ServiceName::parse("valid-service").is_ok());
}

#[test]
fn container_hostname_accepts_rfc1123_and_rejects_invalid_labels() {
    assert_eq!(
        ContainerHostname::parse("Shared.Host").unwrap().as_str(),
        "Shared.Host"
    );
    assert!(ContainerHostname::parse(format!("{}.b", "a".repeat(62))).is_ok());
    assert!(ContainerHostname::parse("bad_name").is_err());
    assert!(ContainerHostname::parse("-leading").is_err());
    assert!(ContainerHostname::parse(format!("{}.b", "a".repeat(63))).is_err());
}

#[test]
fn container_metadata_values_reject_invalid_wire_states() {
    assert_eq!(
        ExtraHost::from_parts("gateway", "host-gateway")
            .unwrap()
            .as_str(),
        "gateway:host-gateway"
    );
    assert_eq!(ExtraHost::parse("ipv6:::1").unwrap().as_str(), "ipv6:::1");
    assert_eq!(
        serde_json::from_str::<ExtraHost>(r#""ipv6:[::1]""#)
            .unwrap()
            .as_str(),
        "ipv6:::1"
    );
    assert_eq!(
        ExtraHost::from_parts("ipv6", "[::1]").unwrap().as_str(),
        "ipv6:::1"
    );
    assert!(ExtraHost::parse(":192.0.2.1").is_err());
    assert!(ExtraHost::parse("api:not-an-address").is_err());
    assert!(ExtraHost::from_parts("api:alias", "192.0.2.1").is_err());
    assert!(ExtraHost::from_parts("api alias", "192.0.2.1").is_err());
    assert!(
        ContainerLabels::parse(BTreeMap::from([("example.user".into(), "yes".into())])).is_ok()
    );
    assert!(
        ContainerLabels::parse(BTreeMap::from([("ployz.future".into(), "mine".into())])).is_err()
    );
}

#[test]
fn qualified_service_is_namespace_slash_name() {
    let identity = ployz_core::QualifiedService::parse("shop-staging/web").unwrap();
    assert_eq!(identity.namespace.as_str(), "shop-staging");
    assert_eq!(identity.name.as_str(), "web");
    assert_eq!(identity.to_string(), "shop-staging/web");
    assert_eq!(identity.dns_name(), "web.shop-staging");
    assert_eq!(
        ployz_core::QualifiedService::parse_dns_name(identity.dns_name()).unwrap(),
        identity
    );
    assert_eq!(
        ployz_core::QualifiedService::system_ingress().to_string(),
        "ployz-system/ingress"
    );
    assert_eq!(
        serde_json::to_string(&identity).unwrap(),
        "\"shop-staging/web\""
    );
    assert_eq!(
        serde_json::from_str::<ployz_core::QualifiedService>("\"shop-staging/web\"").unwrap(),
        identity
    );
    for invalid in ["web", "SHOP/web", "shop/web/extra", "/web", "shop/", ""] {
        assert!(
            ployz_core::QualifiedService::parse(invalid).is_err(),
            "{invalid}"
        );
    }
    for invalid in ["web", "web.SHOP", "web.shop.extra", ".web", "web.", ""] {
        assert!(
            ployz_core::QualifiedService::parse_dns_name(invalid).is_err(),
            "{invalid}"
        );
    }
}

#[test]
fn machine_name_rejects_spaces_uppercase_and_empty_strings() {
    assert_eq!(
        MachineName::parse("BAD NAME").unwrap_err().to_string(),
        "invalid Machine Name: a 1-63 character lowercase DNS label"
    );
    assert_eq!(
        MachineName::parse("Vultr1").unwrap_err().to_string(),
        "invalid Machine Name: a 1-63 character lowercase DNS label"
    );
    assert_eq!(
        MachineName::parse("").unwrap_err().to_string(),
        "invalid Machine Name: a 1-63 character lowercase DNS label"
    );
}

#[test]
fn machine_name_accepts_lowercase_dns_labels() {
    assert_eq!(MachineName::parse("vultr1").unwrap().as_str(), "vultr1");
    assert_eq!(
        MachineName::parse("machine-a").unwrap().as_str(),
        "machine-a"
    );
}

#[test]
fn namespace_accepts_lowercase_dns_labels() {
    assert_eq!(Namespace::parse("shop").unwrap().as_str(), "shop");
    assert_eq!(Namespace::parse("a1").unwrap().as_str(), "a1");
    assert_eq!(
        Namespace::parse("shop-staging").unwrap().as_str(),
        "shop-staging"
    );
    assert_eq!(
        Namespace::parse("a".repeat(63)).unwrap().as_str(),
        "a".repeat(63)
    );
    assert!(Namespace::parse("ployz-system").unwrap().is_reserved());
    assert!(Namespace::parse("ployz").unwrap().is_reserved());
    assert!(!Namespace::parse("ployz-app").unwrap().is_reserved());
    assert!(Namespace::parse("ployz-system").unwrap().is_system());
    assert!(!Namespace::parse("ployz").unwrap().is_system());
    assert_eq!(Namespace::system().as_str(), "ployz-system");
    assert!(!Namespace::parse("shop").unwrap().is_reserved());
}

#[test]
fn namespace_volume_name_includes_the_namespace_and_differs_across_namespaces() {
    let logical = DockerVolumeName::parse("data").unwrap();
    assert_eq!(
        Namespace::parse("shop-production")
            .unwrap()
            .volume_name(&logical)
            .as_str(),
        "shop-production_data"
    );
    assert_eq!(
        Namespace::parse("shop-staging")
            .unwrap()
            .volume_name(&logical)
            .as_str(),
        "shop-staging_data"
    );
    assert_ne!(
        Namespace::parse("shop-production")
            .unwrap()
            .volume_name(&logical),
        Namespace::parse("shop-staging")
            .unwrap()
            .volume_name(&logical)
    );
}

#[test]
fn managed_volume_admission_rejects_reserved_labels_and_import_preserves_scope() {
    for owner in ["shop", "blog"] {
        for reserved in [labels::NAMESPACE, labels::MANAGED] {
            let raw = ployz_core::RawVolumeSource::Ordinary {
                name: DockerVolumeName::parse("data").unwrap(),
                driver: ployz_core::VolumeDriver::parse("local", BTreeMap::new()).unwrap(),
                labels: BTreeMap::from([(reserved.into(), owner.into())]),
                birth: None,
            };
            assert!(VolumeSource::try_from(raw.clone()).is_err());
            assert!(
                serde_json::from_value::<VolumeSource>(serde_json::to_value(raw).unwrap()).is_err()
            );
        }
    }
    let mut named: VolumeSource = ployz_core::RawVolumeSource::Ordinary {
        name: DockerVolumeName::parse("data").unwrap(),
        driver: ployz_core::VolumeDriver::parse("local", BTreeMap::new()).unwrap(),
        labels: BTreeMap::from([("user".into(), "kept".into())]),
        birth: None,
    }
    .try_into()
    .unwrap();
    assert!(named.to_create_volume_request().is_none());
    let namespace = Namespace::parse("shop").unwrap();
    named.scope_to_namespace(&namespace);
    named.scope_to_namespace(&namespace);
    let request = named.to_create_volume_request().unwrap();
    assert_eq!(request.name.as_str(), "shop_data");
    assert_eq!(
        request.labels.get(labels::NAMESPACE).map(String::as_str),
        Some("shop")
    );
    assert_eq!(request.labels.get("user").map(String::as_str), Some("kept"));
    let resolved = ployz_core::ResolvedVolumeSource::try_from(named).unwrap();
    let wire = serde_json::to_value(&resolved).unwrap();
    let mut imported = serde_json::from_value::<ployz_core::ResolvedVolumeSource>(wire.clone())
        .unwrap()
        .into_requested();
    imported.scope_to_namespace(&Namespace::parse("blog").unwrap());
    assert_eq!(imported.to_create_volume_request(), Some(request));
    let mut forged = wire;
    *forged.pointer_mut("/scope/namespace").unwrap() = serde_json::json!("blog");
    assert!(serde_json::from_value::<ployz_core::ResolvedVolumeSource>(forged).is_err());

    let mut external: VolumeSource = ployz_core::RawVolumeSource::External {
        name: DockerVolumeName::parse("shared").unwrap(),
    }
    .try_into()
    .unwrap();
    external.scope_to_namespace(&namespace);
    assert_eq!(external.docker_volume_name().unwrap().as_str(), "shared");
}

#[test]
fn namespace_rejects_underscores_and_uppercase_without_normalising() {
    let expected =
        "a 1-63 character lowercase DNS label; underscores and uppercase are not accepted";
    for invalid in ["My_App", "SHOP", "shop_staging", "Shop", "-shop", "shop-"] {
        assert_eq!(
            Namespace::parse(invalid).unwrap_err().to_string(),
            format!("invalid Namespace: {expected}")
        );
    }
    assert_eq!(
        Namespace::parse("").unwrap_err().to_string(),
        format!("invalid Namespace: {expected}")
    );
    assert!(Namespace::parse("a".repeat(64)).is_err());
    assert!(Namespace::parse("shop.staging").is_err());
}

#[test]
fn ingress_host_rejects_empty_and_invalid_names() {
    assert_eq!(
        IngressHost::parse("").unwrap_err().to_string(),
        "invalid Ingress Hostname: a 1-253 character lowercase DNS hostname"
    );
    assert!(IngressHost::parse("Example.com").is_err());
    assert!(IngressHost::parse("bad_host.example").is_err());
    assert!(IngressHost::parse(".example.com").is_err());
    assert_eq!(
        IngressHost::parse("app.example.com").unwrap().as_str(),
        "app.example.com"
    );
}

#[test]
fn machine_subnet_rejects_prefixes_that_are_not_slash_24() {
    assert_eq!(
        MachineSubnet::parse("10.210.0.0/16")
            .unwrap_err()
            .to_string(),
        "invalid Machine Subnet: an IPv4 /24 CIDR"
    );
    assert_eq!(
        MachineSubnet::parse("10.210.7.1/32")
            .unwrap_err()
            .to_string(),
        "invalid Machine Subnet: an IPv4 /24 CIDR"
    );
    assert_eq!(
        MachineSubnet::parse("not-a-cidr").unwrap_err().to_string(),
        "invalid Machine Subnet: an IPv4 /24 CIDR"
    );
    assert!(serde_json::from_str::<MachineSubnet>("\"10.210.0.0/16\"").is_err());
    assert!(MachineSubnet::try_from("10.210.0.0/16".parse::<ipnet::Ipv4Net>().unwrap()).is_err());
}

#[test]
fn machine_subnet_exposes_its_gateway_and_stays_a_cidr_string() {
    let subnet = MachineSubnet::parse("10.210.7.0/24").unwrap();
    assert_eq!(
        subnet.gateway(),
        MachineGateway(Ipv4Addr::new(10, 210, 7, 1))
    );
    assert_eq!(serde_json::to_string(&subnet).unwrap(), "\"10.210.7.0/24\"");
    assert_eq!(
        serde_json::from_str::<MachineSubnet>("\"10.210.7.0/24\"").unwrap(),
        subnet
    );
    assert_eq!(MachineSubnet::parse("10.210.7.5/24").unwrap(), subnet);
    assert_eq!(
        serde_json::to_string(&MachineSubnet::parse("10.210.7.5/24").unwrap()).unwrap(),
        "\"10.210.7.0/24\""
    );
}

#[test]
fn ingress_publication_carries_a_plain_hostname_on_the_wire() {
    let publication = json!({
        "mode": "ingress",
        "hostname": "app.example.com",
        "load_balancer_port": 80,
        "container_port": 8080,
        "http_protocol": "http"
    });
    let parsed = serde_json::from_value::<PortPublication>(publication.clone()).unwrap();
    assert_eq!(serde_json::to_value(parsed).unwrap(), publication);
    assert!(
        serde_json::from_value::<PortPublication>(json!({
            "mode": "ingress",
            "hostname": "",
            "load_balancer_port": 80,
            "container_port": 8080,
            "http_protocol": "http"
        }))
        .is_err()
    );
    assert!(
        serde_json::from_value::<PortPublication>(json!({
            "mode": "ingress_transport",
            "container_port": 53,
            "transport_protocol": "udp"
        }))
        .is_err()
    );
}

#[test]
fn ambiguous_name_matches_reject_fewer_than_two_candidates() {
    for values in [
        serde_json::json!([]),
        serde_json::json!(["first"]),
        serde_json::json!({"rest": []}),
        serde_json::json!({"first": "first", "rest": []}),
        serde_json::json!({"second": "second", "rest": []}),
    ] {
        assert!(
            serde_json::from_value::<NameMatches<Option<String>>>(serde_json::json!({
                "match": "ambiguous", "values": values
            }))
            .is_err()
        );
    }
}

#[test]
fn name_matches_classification_and_serde_preserve_candidate_order() {
    assert_eq!(NameMatches::<u8>::from_matches(vec![]), NameMatches::None);
    assert_eq!(NameMatches::from_matches(vec![7]), NameMatches::One(7));
    for candidates in [vec![], vec![7], vec![7, 2], vec![7, 2, 9, 1]] {
        let matches = NameMatches::from_matches(candidates.clone());
        assert_eq!(matches.iter().copied().collect::<Vec<_>>(), candidates);
        let decoded: NameMatches<u8> =
            serde_json::from_value(serde_json::to_value(&matches).unwrap()).unwrap();
        assert_eq!(decoded, matches);
    }
    let nullable: NameMatches<Option<u8>> = serde_json::from_value(serde_json::json!({
        "match": "ambiguous", "values": {"first": null, "second": 7, "rest": []}
    }))
    .unwrap();
    assert_eq!(
        nullable.iter().copied().collect::<Vec<_>>(),
        [None, Some(7)]
    );
}

#[test]
fn duplicate_name_matches_remain_ambiguous() {
    let first = ServiceId::parse("11111111111111111111111111111111").unwrap();
    let second = ServiceId::parse("22222222222222222222222222222222").unwrap();

    assert_eq!(
        NameMatches::from_matches(vec![first, second]),
        NameMatches::Ambiguous {
            first,
            second,
            rest: vec![]
        }
    );
}

#[test]
fn partial_results_keep_successes_failures_and_omissions_together() {
    let result = PartialResult {
        successes: vec![MachineSuccess {
            machine_id: MachineId::parse(MACHINE_ID).unwrap(),
            value: "running".to_owned(),
        }],
        failures: vec![MachineFailure {
            machine_id: MachineId::parse(OTHER_MACHINE_ID).unwrap(),
            error: "unreachable".to_owned(),
        }],
        omissions: vec![MachineId::parse("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa").unwrap()],
    };

    assert!(!result.all_targets_succeeded());
    let round_trip: PartialResult<String, String> =
        serde_json::from_value(serde_json::to_value(&result).unwrap()).unwrap();
    assert_eq!(round_trip, result);
}

#[test]
fn unknown_observation_variants_preserve_the_raw_value() {
    let future = json!({
        "state": "hibernating",
        "wake_at": "tomorrow",
        "vendor": { "reason": 7 }
    });
    let observation: ContainerRuntimeObservation = serde_json::from_value(future.clone()).unwrap();

    assert_eq!(
        observation,
        ContainerRuntimeObservation::Unknown {
            raw: future.clone()
        }
    );
    let wrapped = json!({ "state": "unrecognized", "raw": future });
    assert_eq!(serde_json::to_value(&observation).unwrap(), wrapped);
    let reread: ContainerRuntimeObservation = serde_json::from_value(wrapped).unwrap();
    assert_eq!(reread, observation);

    // Docker's own inspect State object has no `state` key at all.
    let docker_state = json!({ "Status": "hibernating", "ExitCode": 0 });
    let observation: ContainerRuntimeObservation =
        serde_json::from_value(docker_state.clone()).unwrap();
    assert_eq!(
        observation,
        ContainerRuntimeObservation::Unknown { raw: docker_state }
    );

    let health: HealthObservation = serde_json::from_str("\"degraded\"").unwrap();
    assert_eq!(health, HealthObservation::Unrecognized("degraded".into()));
    let health: HealthObservation = serde_json::from_str("\"failing\"").unwrap();
    assert_eq!(health, HealthObservation::Failing);

    // A known state with malformed fields is an error, not a future state.
    serde_json::from_value::<ContainerRuntimeObservation>(json!({ "state": "running" }))
        .unwrap_err();

    let known_with_addition: ContainerRuntimeObservation = serde_json::from_value(json!({
        "state": "running",
        "health": "healthy",
        "engine_detail": "accepted and ignored"
    }))
    .unwrap();
    assert_eq!(
        known_with_addition,
        ContainerRuntimeObservation::Running {
            health: HealthObservation::Healthy
        }
    );
}

#[test]
fn additive_fields_are_accepted_on_requests_and_responses() {
    let request = OpaquePayload::new(
        serde_json::to_vec(&json!({
            "protocol_major": 1,
            "command": "describe_contract",
            "payload": {},
            "future_request_metadata": true
        }))
        .unwrap(),
    );
    assert_eq!(
        request.decode_request().unwrap(),
        op::DescribeContract::into_request(DescribeContractRequest {})
    );

    let response: RpcResponse = serde_json::from_value(json!({
        "protocol_major": 1,
        "kind": "future_response",
        "payload": { "answer": 42 },
        "future_response_metadata": true
    }))
    .unwrap();
    assert_eq!(
        response.kind(),
        ResponseKind::Unknown("future_response".into())
    );
    assert!(matches!(
        response.body,
        RpcResponseBody::Unknown { ref payload, .. }
            if payload == &json!({ "answer": 42 })
    ));
}

#[test]
fn unknown_commands_are_rejected_with_a_typed_error() {
    let payload = OpaquePayload::new(
        br#"{"protocol_major":1,"command":"future_mutation","payload":{}}"#.to_vec(),
    );

    assert!(matches!(
        payload.decode_request(),
        Err(CodecError::UnsupportedCommand(command)) if command == "future_mutation"
    ));
}

#[test]
fn incompatible_protocol_majors_are_rejected_explicitly() {
    let payload = OpaquePayload::new(
        br#"{"protocol_major":2,"command":"describe_contract","payload":{}}"#.to_vec(),
    );

    assert!(matches!(
        payload.decode_request(),
        Err(CodecError::UnsupportedProtocolMajor {
            requested: 2,
            supported: PROTOCOL_MAJOR
        })
    ));

    let response = OpaquePayload::new(
        br#"{"protocol_major":2,"kind":"future_response","payload":{}}"#.to_vec(),
    );
    assert!(matches!(
        response.decode_response(),
        Err(CodecError::UnsupportedProtocolMajor {
            requested: 2,
            supported: PROTOCOL_MAJOR
        })
    ));
}

#[test]
fn per_machine_capability_fixture_is_stable_and_additive() {
    let description = ContractDescription {
        machine_id: MachineId::parse(MACHINE_ID).unwrap(),
        protocol_major: PROTOCOL_MAJOR,
        daemon_version: "0.1.0".into(),
        capabilities: BTreeSet::from([
            CapabilityName::parse("ployz.containers.inspect.v1").unwrap(),
            CapabilityName::parse(DESCRIBE_CONTRACT_CAPABILITY).unwrap(),
        ]),
        sealing: None,
        attest: None,
    };

    assert!(description.supports(DESCRIBE_CONTRACT_CAPABILITY));
    assert!(!description.supports("ployz.containers.replace.v2"));
    assert_eq!(
        serde_json::to_string(&description).unwrap(),
        concat!(
            "{\"machine_id\":\"0123456789abcdef0123456789abcdef\",",
            "\"protocol_major\":1,\"daemon_version\":\"0.1.0\",",
            "\"capabilities\":[\"ployz.containers.inspect.v1\",",
            "\"ployz.rpc.describe-contract.v1\"]}"
        )
    );

    let with_future_field: ContractDescription = serde_json::from_value(json!({
        "machine_id": MACHINE_ID,
        "protocol_major": 1,
        "daemon_version": "0.2.0",
        "capabilities": [DESCRIBE_CONTRACT_CAPABILITY, "vendor.future.contract.v1"],
        "build_revision": "future"
    }))
    .unwrap();
    assert!(with_future_field.supports("vendor.future.contract.v1"));
    assert_eq!(with_future_field.sealing, None);
    assert!(CapabilityName::parse("future_contract").is_err());

    let sealed = ContractDescription {
        sealing: Some(ployz_core::Sealing::Held {
            public_key: ployz_core::SealingPublicKey::from_bytes([7; 32]),
        }),
        ..description
    };
    let encoded = serde_json::to_value(&sealed).unwrap();
    assert!(encoded.get("sealing").is_some());
    assert_eq!(
        serde_json::from_value::<ContractDescription>(encoded).unwrap(),
        sealed
    );
}

#[test]
fn json_payload_round_trips_through_the_opaque_prost_envelope() {
    let request = op::DescribeContract::into_request(DescribeContractRequest {})
        .encode()
        .unwrap();
    let framed = request.encode_to_vec();
    let decoded = OpaquePayload::decode(framed.as_slice()).unwrap();

    assert_eq!(
        decoded.decode_request().unwrap(),
        op::DescribeContract::into_request(DescribeContractRequest {})
    );

    let response = RpcResponse {
        protocol_major: PROTOCOL_MAJOR,
        body: RpcResponseBody::Unknown {
            kind: "ployz.future.result.v1".into(),
            payload: Value::Array(vec![json!(1), json!(2)]),
        },
    };
    let response_payload = response.encode().unwrap();
    assert_eq!(
        response_payload.decode_json::<RpcResponse>().unwrap(),
        response
    );
}

#[test]
fn image_list_contract_keeps_machine_local_store_and_platforms() {
    let request = op::ListImages::into_request(ListImagesRequest {
        reference: Some("example.test/api:1.*".into()),
        last_tagged: true,
    });
    assert_eq!(request.encode().unwrap().decode_request().unwrap(), request);

    let images = MachineImages {
        containerd_store: true,
        images: vec![ImageSummary {
            id: "sha256:abcdef".into(),
            repo_tags: vec!["example.test/api:1.2".into()],
            created: 17,
            size: 42,
            containers: 1,
            platforms: vec!["linux/amd64".into(), "linux/arm64".into()],
            last_tagged: Some(1_790_000_000),
        }],
        docker_root: Some(DiskSpace {
            total_bytes: 80,
            free_bytes: 8,
        }),
    };
    let response = RpcResponse::from(images.clone());
    assert_eq!(
        response
            .encode()
            .unwrap()
            .decode_response()
            .unwrap()
            .decode::<op::ListImages>()
            .unwrap(),
        images
    );
    assert_eq!(LIST_IMAGES_CAPABILITY, "ployz.image.list.v1");
    assert_eq!(request.body.command(), "list_images");
}

#[test]
fn image_pruning_contract_names_repositories_and_reports_each_reference() {
    let request = op::PruneImages::into_request(PruneImagesRequest {
        repositories: vec!["ghcr.io/acme/api".into()],
    });
    assert_eq!(request.encode().unwrap().decode_request().unwrap(), request);
    assert_eq!(request.body.command(), "prune_images");

    let removed = ImagesRemoved {
        results: vec![
            ImageRemoval {
                reference: "a".into(),
                outcome: ImageRemovalOutcome::InUse,
            },
            ImageRemoval {
                reference: "b".into(),
                outcome: ImageRemovalOutcome::Failed {
                    message: "disk".into(),
                },
            },
        ],
    };
    assert_eq!(
        serde_json::to_value(&removed).unwrap(),
        json!({ "results": [
            { "reference": "a", "outcome": { "status": "in_use" } },
            { "reference": "b", "outcome": { "status": "failed", "message": "disk" } },
        ] })
    );
    assert_eq!(
        RpcResponse::from(removed.clone())
            .encode()
            .unwrap()
            .decode_response()
            .unwrap()
            .decode::<op::PruneImages>()
            .unwrap(),
        removed
    );
}

#[test]
fn build_grant_inspection_omits_an_absent_push() {
    let id = BuildGrantId::parse("a".repeat(64)).unwrap();
    let request = op::InspectBuildGrant::into_request(InspectBuildGrantRequest { id });
    assert_eq!(request.encode().unwrap().decode_request().unwrap(), request);
    assert_eq!(request.body.command(), "inspect_build_grant");

    let open = BuildGrantInspected {
        pushed: None,
        expires_in_seconds: 60,
    };
    assert_eq!(
        serde_json::to_value(&open).unwrap(),
        json!({ "expires_in_seconds": 60 })
    );
    let pushed = BuildGrantInspected {
        pushed: Some(ImageDigest::parse(format!("sha256:{}", "b".repeat(64))).unwrap()),
        expires_in_seconds: 0,
    };
    assert_eq!(
        RpcResponse::from(pushed.clone())
            .encode()
            .unwrap()
            .decode_response()
            .unwrap()
            .decode::<op::InspectBuildGrant>()
            .unwrap(),
        pushed
    );
}

#[test]
fn image_ingest_contract_returns_the_management_address_destination() {
    let request = op::EnsureImageIngest::into_request(EnsureImageIngestRequest {});
    assert_eq!(request.encode().unwrap().decode_request().unwrap(), request);

    let opened = ImageIngestOpened {
        destination: ImageIngestDestination {
            management_address: ManagementAddress("fdcc::7".parse().unwrap()),
            port: ployz_core::UNREGISTRY_PORT,
        },
    };
    let response = RpcResponse::from(opened);
    assert_eq!(
        response
            .encode()
            .unwrap()
            .decode_response()
            .unwrap()
            .decode::<op::EnsureImageIngest>()
            .unwrap(),
        opened
    );
    assert_eq!(
        ENSURE_IMAGE_INGEST_CAPABILITY,
        "ployz.image.ingest.ensure.v1"
    );
    assert_eq!(request.body.command(), "ensure_image_ingest");

    let frozen = [
        (ImageIngestReason::NotParticipating, "not_participating"),
        (ImageIngestReason::DockerUnavailable, "docker_unavailable"),
        (
            ImageIngestReason::UnsupportedContainerdStore,
            "unsupported_containerd_store",
        ),
        (
            ImageIngestReason::ContainerdSocketMissing,
            "containerd_socket_missing",
        ),
        (ImageIngestReason::StartFailed, "start_failed"),
    ];
    for (reason, wire) in frozen {
        assert_eq!(serde_json::to_value(reason).unwrap(), json!(wire));
        let error = reason.rpc_error("ingest unavailable");
        assert_eq!(error.evidence::<ImageIngestReason>(), Some(reason));
        assert_eq!(error.details, json!({ "reason": wire }));
    }
    let detailed = |details| RpcError::unavailable("m").with_details(details);
    assert_eq!(
        detailed(json!({
            "reason": "docker_unavailable",
            "extra": 1
        }))
        .evidence::<ImageIngestReason>(),
        Some(ImageIngestReason::DockerUnavailable)
    );
    assert_eq!(detailed(Value::Null).evidence::<ImageIngestReason>(), None);
}

/// A newer client may add optional fields to Machine RPC requests within
/// `PROTOCOL_MAJOR`; this daemon must read the fields it knows unchanged.
#[test]
fn machine_rpc_requests_ignore_fields_from_newer_clients() {
    fn tolerates<T: serde::de::DeserializeOwned + PartialEq + std::fmt::Debug>(known: Value) {
        let mut newer = known.clone();
        newer
            .as_object_mut()
            .unwrap()
            .insert("added_by_a_newer_client".into(), json!({"any": [1]}));
        assert_eq!(
            serde_json::from_value::<T>(newer).unwrap(),
            serde_json::from_value::<T>(known).unwrap()
        );
    }
    tolerates::<MachineUpdate>(json!({"label_changes": {"zone": "east"}, "accepts_builds": false}));
    tolerates::<ployz_core::InitialMachinePolicy>(json!({
        "labels": {"zone": "east"}, "accepts_builds": true,
        "accepts_services": false, "accepts_ingress": true,
    }));
    tolerates::<PullImageFromMachineRequest>(json!({
        "pull": { "mode": "reference", "image": "api:latest" },
        "source": { "management_address": "fdcc::7", "port": 5000 },
        "platform": "linux/amd64",
    }));
}

#[test]
fn peer_image_pull_publication_requires_a_valid_digest_on_the_wire() {
    let request = |pull| {
        json!({
            "pull": pull,
            "source": { "management_address": "fdcc::7", "port": 5000 },
            "platform": "linux/amd64",
        })
    };
    let digest = format!("sha256:{}", "1".repeat(64));
    let ordinary = request(json!({ "mode": "reference", "image": "api:latest" }));
    let decoded: PullImageFromMachineRequest = serde_json::from_value(ordinary.clone()).unwrap();
    assert_eq!(serde_json::to_value(decoded).unwrap(), ordinary);
    for repository in ["api", "team/api", "registry.invalid:5000/api"] {
        let published = request(json!({
            "mode": "publish", "image": format!("{repository}@{digest}"), "tag": "api:latest",
        }));
        let decoded: PullImageFromMachineRequest =
            serde_json::from_value(published.clone()).unwrap();
        assert_eq!(serde_json::to_value(decoded).unwrap(), published);
    }
    for image in [
        "api:latest".to_owned(),
        "api@sha256:invalid".to_owned(),
        format!("@{digest}"),
        format!("bad repository@{digest}"),
    ] {
        let invalid = request(json!({ "mode": "publish", "image": image, "tag": "api:latest" }));
        assert!(serde_json::from_value::<PullImageFromMachineRequest>(invalid).is_err());
    }
    let invalid =
        request(json!({ "mode": "reference", "image": "api:latest", "tag": "api:other" }));
    assert!(serde_json::from_value::<PullImageFromMachineRequest>(invalid).is_err());
}

#[test]
fn peer_image_pull_contract_names_the_source_management_destination() {
    let source = ImageIngestDestination {
        management_address: ManagementAddress("fdcc::7".parse().unwrap()),
        port: ployz_core::UNREGISTRY_PORT,
    };
    let request = op::PullImageFromMachine::into_request(PullImageFromMachineRequest {
        pull: ployz_core::PeerImagePull::Reference {
            image: "busybox:1.37.0".into(),
        },
        source,
        platform: "linux/amd64".into(),
        id: None,
    });
    assert_eq!(request.encode().unwrap().decode_request().unwrap(), request);
    assert_eq!(request.body.command(), "pull_image_from_machine");
    assert_eq!(
        PULL_IMAGE_FROM_MACHINE_CAPABILITY,
        "ployz.image.pull-from-machine.v1"
    );

    let pulled = ImagePulled::default();
    let response = RpcResponse::from(pulled.clone());
    assert_eq!(
        response
            .encode()
            .unwrap()
            .decode_response()
            .unwrap()
            .decode::<op::PullImageFromMachine>()
            .unwrap(),
        pulled
    );
}

#[test]
fn image_pulled_reports_exposed_ports_and_old_replies_claim_none() {
    let old: ImagePulled = serde_json::from_str("{}").unwrap();
    assert_eq!(old, ImagePulled::default());
    assert_eq!(serde_json::to_value(&old).unwrap(), serde_json::json!({}));

    let pulled = ImagePulled {
        exposed_ports: vec![
            ExposedPort::from_docker("80/tcp").unwrap(),
            ExposedPort::from_docker("53/udp").unwrap(),
        ],
    };
    assert_eq!(
        serde_json::to_value(&pulled).unwrap(),
        serde_json::json!({"exposed_ports": [
            {"port": 80, "protocol": "tcp"},
            {"port": 53, "protocol": "udp"},
        ]})
    );
    let response = RpcResponse::from(pulled.clone());
    assert_eq!(
        response
            .encode()
            .unwrap()
            .decode_response()
            .unwrap()
            .decode::<op::PullImage>()
            .unwrap(),
        pulled
    );
}

#[test]
fn exposed_port_reads_docker_keys() {
    let tcp = ExposedPort::from_docker("80/tcp").unwrap();
    assert_eq!(
        (tcp.port.get(), tcp.protocol),
        (80, ployz_core::TransportProtocol::Tcp)
    );
    let udp = ExposedPort::from_docker("53/udp").unwrap();
    assert_eq!(
        (udp.port.get(), udp.protocol),
        (53, ployz_core::TransportProtocol::Udp)
    );
    assert_eq!(ExposedPort::from_docker("80/sctp"), None);
    assert_eq!(ExposedPort::from_docker("junk"), None);
    assert_eq!(ExposedPort::from_docker("0/tcp"), None);
}

#[test]
fn publish_certificate_material_contract_is_exact_and_never_prints_the_key() {
    let set = op::PublishCertificateMaterial::into_request(PublishCertificateMaterialRequest {
        hostname: CertificateHost::parse("*.opaque.ployz.example").unwrap(),
        change: CertificateMaterialChange::Set {
            certificate_chain_pem: "CHAIN".into(),
            private_key_pem: "SECRET KEY".into(),
        },
    });
    assert_eq!(set.encode().unwrap().decode_request().unwrap(), set);
    assert_eq!(
        serde_json::to_value(&set).unwrap(),
        json!({
            "protocol_major": 1,
            "command": "publish_certificate_material",
            "payload": {
                "hostname": "*.opaque.ployz.example",
                "change": {
                    "action": "set",
                    "certificate_chain_pem": "CHAIN",
                    "private_key_pem": "SECRET KEY"
                }
            }
        })
    );
    assert!(!format!("{set:?}").contains("SECRET KEY"));

    let clear = serde_json::from_value::<PublishCertificateMaterialRequest>(json!({
        "hostname": "app.example.com",
        "change": { "action": "clear" }
    }))
    .unwrap();
    assert_eq!(clear.change, CertificateMaterialChange::Clear);

    for hostname in [
        "*.*.example.com",
        "app.*.example.com",
        "*",
        "*.",
        "App.example.com",
    ] {
        assert!(CertificateHost::parse(hostname).is_err(), "{hostname}");
    }
    let wildcard = CertificateHost::parse("*.example.com").unwrap();
    let host = |name: &str| IngressHost::parse(name).unwrap();
    assert!(wildcard.covers(&host("app.example.com")));
    assert!(!wildcard.covers(&host("example.com")));
    assert!(!wildcard.covers(&host("deep.app.example.com")));
    assert!(CertificateHost::from(host("example.com")).covers(&host("example.com")));

    assert_eq!(
        RpcResponse::from(CertificateMaterialPublished {})
            .encode()
            .unwrap()
            .decode_response()
            .unwrap()
            .decode::<op::PublishCertificateMaterial>()
            .unwrap(),
        CertificateMaterialPublished {}
    );
}

#[test]
fn fanout_frames_preserve_opaque_messages_and_type_target_failures() {
    let machine_id = MachineId::parse(MACHINE_ID).unwrap();
    let machine_name = MachineName::parse("machine-a").unwrap();
    let original = encode_grpc_frame(br#"{\"future\":true}"#);
    let success = FanoutResponse::success(&machine_id, &machine_name, original.clone()).unwrap();
    let encoded = success.encode_grpc_frame();

    let frames = grpc_frames(&encoded).unwrap();
    let [outer] = frames.as_slice() else {
        panic!("expected one outer gRPC frame")
    };
    let decoded = FanoutResponse::decode_grpc_frame(outer).unwrap();
    assert_eq!(decoded.machine_id().unwrap(), machine_id);
    assert_eq!(decoded.machine_name().unwrap(), machine_name);
    assert!(matches!(
        decoded.outcome,
        Some(FanoutOutcome::FramedPayload(ref payload)) if payload == &original
    ));

    let failure = FanoutFailure {
        code: tonic::Code::Unavailable as u32,
        message: "connection refused".into(),
        details: vec![1, 2, 3],
    };
    let decoded = FanoutResponse::decode_grpc_frame(
        &FanoutResponse::failure(&machine_id, &machine_name, failure.clone()).encode_grpc_frame(),
    )
    .unwrap();
    assert_eq!(decoded.outcome, Some(FanoutOutcome::Failure(failure)));

    assert_eq!(grpc_frames(&[0, 0]), Err(FramingError::TruncatedHeader));
    assert_eq!(
        grpc_frames(&[0, 0, 0, 0, 4, 1, 2, 3]),
        Err(FramingError::TruncatedMessage {
            declared: 4,
            available: 3,
        })
    );
}

#[test]
fn stream_frames_round_trip_binary_exec_payloads_and_control_kinds() {
    use ployz_core::{ExecConfig, ExecOptions, ExecRequestFrame, ExecResponseFrame};

    let container_id = ployz_core::ContainerId::parse("a".repeat(64)).unwrap();
    let config = ExecRequestFrame::Config(ExecConfig {
        container_id,
        options: ExecOptions {
            command: vec!["printf".into(), "\\377".into()],
            attach_stdin: true,
            attach_stdout: true,
            attach_stderr: true,
            tty: false,
            detach: false,
        },
    });
    assert_eq!(
        ExecRequestFrame::decode(&config.encode().unwrap()).unwrap(),
        config
    );

    for request in [
        ExecRequestFrame::Stdin(Vec::new()),
        ExecRequestFrame::Stdin(vec![0, 0xff, b'\n']),
        ExecRequestFrame::Resize {
            width: 132,
            height: 43,
        },
    ] {
        assert_eq!(
            ExecRequestFrame::decode(&request.encode().unwrap()).unwrap(),
            request
        );
    }
    for response in [
        ExecResponseFrame::ExecId("exec-1".into()),
        ExecResponseFrame::Stdout(vec![0, 0xff]),
        ExecResponseFrame::Stderr(Vec::new()),
        ExecResponseFrame::Exit(42),
    ] {
        assert_eq!(
            ExecResponseFrame::decode(&response.encode().unwrap()).unwrap(),
            response
        );
    }
}

#[test]
fn streaming_requests_keep_typed_control_options_outside_raw_frames() {
    use ployz_core::{LiveLogTarget, LogsOptions, MachineLogService, TailLogsRequest};

    let options = LogsOptions {
        follow: true,
        tail: -1,
        since_nanos: Some(1_786_698_000_123_456_789),
        until_unix_seconds: Some(1_786_701_600),
    };
    for request in [
        op::TailLogs::into_request(TailLogsRequest {
            target: LiveLogTarget::Container(
                ployz_core::ContainerId::parse("c".repeat(64)).unwrap(),
            ),
            options: options.clone(),
        }),
        op::TailLogs::into_request(TailLogsRequest {
            target: LiveLogTarget::Machine(MachineLogService::Ployz),
            options,
        }),
    ] {
        assert_eq!(request.encode().unwrap().decode_request().unwrap(), request);
    }
}

#[test]
fn tail_logs_wire_names_one_target_and_retires_the_split_commands() {
    use ployz_core::{LiveLogTarget, LogsOptions, MachineLogService, TailLogsRequest};

    let container_id = "c".repeat(64);
    let options = LogsOptions {
        follow: false,
        tail: 10,
        since_nanos: None,
        until_unix_seconds: None,
    };
    let wire = |target: serde_json::Value| {
        OpaquePayload::new(
            serde_json::to_vec(&json!({
                "protocol_major": PROTOCOL_MAJOR,
                "command": "tail_logs",
                "payload": { "target": target, "options": { "follow": false, "tail": 10 } },
            }))
            .unwrap(),
        )
    };

    assert_eq!(
        wire(json!({ "container": container_id }))
            .decode_request()
            .unwrap(),
        op::TailLogs::into_request(TailLogsRequest {
            target: LiveLogTarget::Container(ContainerId::parse(container_id.clone()).unwrap()),
            options: options.clone(),
        })
    );
    assert_eq!(
        wire(json!({ "machine": "corrosion" }))
            .decode_request()
            .unwrap(),
        op::TailLogs::into_request(TailLogsRequest {
            target: LiveLogTarget::Machine(MachineLogService::Corrosion),
            options,
        })
    );
    for target in [
        json!({ "machine": "journald" }),
        json!({ "container": "not-a-container-id" }),
        json!({ "volume": container_id }),
        json!({ "container": container_id, "machine": "ployz" }),
        json!("ployz"),
    ] {
        assert!(
            matches!(
                wire(target.clone()).decode_request(),
                Err(CodecError::DecodeJson(_))
            ),
            "{target} must not decode"
        );
    }
    for retired in ["container_logs", "machine_logs", "forget_logs"] {
        let payload = OpaquePayload::new(
            serde_json::to_vec(&json!({
                "protocol_major": PROTOCOL_MAJOR,
                "command": retired,
                "payload": {},
            }))
            .unwrap(),
        );
        assert!(matches!(
            payload.decode_request(),
            Err(CodecError::UnsupportedCommand(command)) if command == retired
        ));
    }
}

#[test]
fn log_frames_round_trip_each_body_and_keep_wire_kind_bytes() {
    use ployz_core::{LogBody, LogEntry};

    let metadata = log_frame_metadata();
    let stdout = LogEntry {
        metadata: metadata.clone(),
        timestamp_unix_nanos: 1_765_000_000_123_456_789,
        body: LogBody::Stdout(vec![0, 0xff, b'\n']),
    };
    let stderr = LogEntry {
        metadata: metadata.clone(),
        timestamp_unix_nanos: 1_765_000_000_123_456_789,
        body: LogBody::Stderr(vec![0, 0xff, b'\n']),
    };
    let heartbeat = LogEntry::heartbeat(metadata.clone(), 1_765_000_000_123_456_789);
    let error = LogEntry::error(metadata, "remote failed");

    for (entry, kind) in [
        (&stdout, 0x10),
        (&stderr, 0x11),
        (&heartbeat, 0x12),
        (&error, 0x13),
    ] {
        let encoded = entry.encode().unwrap();
        assert_eq!(encoded.json.first().copied(), Some(kind));
        assert_eq!(LogEntry::decode(&encoded).unwrap(), *entry);
    }
}

#[test]
fn log_frames_reject_desynced_kind_and_header() {
    use ployz_core::{LogBody, LogEntry, StreamProtocolError};

    let metadata = log_frame_metadata();
    let stdout = LogEntry {
        metadata: metadata.clone(),
        timestamp_unix_nanos: 1,
        body: LogBody::Stdout(vec![b'x']),
    };
    let error = LogEntry::error(metadata, "remote failed");

    for kind in [0x10, 0x11, 0x12] {
        let mut desynced = error.encode().unwrap();
        *desynced
            .json
            .first_mut()
            .expect("encoded log frames start with a kind byte") = kind;
        assert!(
            matches!(
                LogEntry::decode(&desynced),
                Err(StreamProtocolError::InvalidPayload {
                    kind: "log entry",
                    ..
                })
            ),
            "{kind:#04x}"
        );
    }
    let mut missing_error = stdout.encode().unwrap();
    *missing_error
        .json
        .first_mut()
        .expect("encoded log frames start with a kind byte") = 0x13;
    assert!(matches!(
        LogEntry::decode(&missing_error),
        Err(StreamProtocolError::InvalidPayload {
            kind: "log entry",
            ..
        })
    ));
    let mut heartbeat_with_message = stdout.encode().unwrap();
    *heartbeat_with_message
        .json
        .first_mut()
        .expect("encoded log frames start with a kind byte") = 0x12;
    assert!(matches!(
        LogEntry::decode(&heartbeat_with_message),
        Err(StreamProtocolError::InvalidPayload {
            kind: "log entry",
            ..
        })
    ));
}

fn log_frame_metadata() -> ployz_core::LogMetadata {
    use ployz_core::{LogMetadata, LogOrigin};

    LogMetadata {
        origin: LogOrigin::Service {
            service_id: ployz_core::ServiceId::parse("1".repeat(32)).unwrap(),
            service_name: ployz_core::ServiceName::parse("api").unwrap(),
            container_id: ployz_core::ContainerId::parse("b".repeat(64)).unwrap(),
            hook: Some("pre-deploy".into()),
        },
        machine_id: MachineId::parse(MACHINE_ID).unwrap(),
        machine_name: MachineName::parse("machine-a").unwrap(),
    }
}

#[test]
fn malformed_stream_frames_return_protocol_errors() {
    use ployz_core::{ExecRequestFrame, StreamProtocolError};

    assert_eq!(
        ExecRequestFrame::decode(&OpaquePayload::new(vec![1, 0, 0])),
        Err(StreamProtocolError::TruncatedHeader)
    );
    assert_eq!(
        ExecRequestFrame::decode(&OpaquePayload::new(vec![0xfe, 0, 0, 0, 0])),
        Err(StreamProtocolError::UnknownKind(0xfe))
    );
    assert_eq!(
        ExecRequestFrame::decode(&OpaquePayload::new(vec![2, 0, 0, 0, 3, 1, 2])),
        Err(StreamProtocolError::LengthMismatch {
            declared: 3,
            actual: 2,
        })
    );
}

#[test]
fn typed_errors_preserve_future_error_codes() {
    let error: RpcError = serde_json::from_value(json!({
        "code": "rate_limited",
        "message": "try later",
        "details": { "retry_after_seconds": 2 },
        "future_metadata": true
    }))
    .unwrap();

    assert_eq!(error.code, RpcErrorCode::Unknown("rate_limited".into()));
    let response = RpcResponse::from(error);
    assert_eq!(response.kind(), ResponseKind::Error);
    assert!(matches!(
        response.body,
        RpcResponseBody::Error(RpcError { ref details, .. })
            if details["retry_after_seconds"] == 2
    ));
}

#[test]
fn leave_and_forget_round_trip_under_stable_capabilities() {
    let requests = [
        op::Leave::into_request(LeaveRequest {}),
        op::Forget::into_request(ForgetRequest {
            machine_id: MachineId::parse(MACHINE_ID).unwrap(),
            approval: None,
        }),
    ];
    for request in requests {
        assert_eq!(
            request.clone().encode().unwrap().decode_request().unwrap(),
            request
        );
    }
    let left = RpcResponse::from(Left::Left {
        phase: LeftPhase::Resetting,
        reset_warning: None,
    });
    assert_eq!(left.kind(), ResponseKind::Left);
    assert_eq!(
        left.encode()
            .unwrap()
            .decode_response()
            .unwrap()
            .decode::<op::Leave>()
            .unwrap(),
        Left::Left {
            phase: LeftPhase::Resetting,
            reset_warning: None,
        }
    );
    let forgotten = RpcResponse::from(Forgotten::Forgotten);
    assert_eq!(forgotten.kind(), ResponseKind::Forgotten);
    assert_eq!(
        forgotten.decode::<op::Forget>().unwrap(),
        Forgotten::Forgotten
    );
    assert_eq!(LEAVE_MACHINE_CAPABILITY, "ployz.machine.leave.v1");
    assert_eq!(FORGET_MACHINE_CAPABILITY, "ployz.machine.forget.v1");
}

#[test]
fn volume_and_container_commands_keep_machine_local_inputs_exact() {
    use std::collections::BTreeMap;

    use ployz_core::{
        DockerVolume, DockerVolumeId, DockerVolumeName, ListVolumesRequest, RemoveVolumeRequest,
        VolumeInventory,
    };

    assert!(DockerVolumeName::parse("").is_err());
    let name = DockerVolumeName::parse("data").unwrap();
    assert_eq!(
        op::ListVolumes::into_request(ListVolumesRequest {})
            .encode()
            .unwrap()
            .decode_request()
            .unwrap()
            .body,
        RpcRequestBody::ListVolumes(ListVolumesRequest {})
    );
    assert_eq!(
        op::RemoveVolume::into_request(RemoveVolumeRequest {
            name: name.clone(),
            force: true,
        })
        .encode()
        .unwrap()
        .decode_request()
        .unwrap()
        .body,
        RpcRequestBody::RemoveVolume(RemoveVolumeRequest {
            name: name.clone(),
            force: true,
        })
    );

    let volume = DockerVolume {
        id: DockerVolumeId {
            machine_id: MachineId::parse(MACHINE_ID).unwrap(),
            name,
        },
        options: BTreeMap::from([("type".into(), "none".into())]),
        labels: BTreeMap::from([("purpose".into(), "database".into())]),
        storage: ployz_core::DockerVolumeStorageObservation::Plain {
            driver: "local".into(),
        },
    };
    assert_eq!(
        RpcResponse::from(VolumeInventory {
            volumes: vec![volume.clone()],
            failures: Vec::new(),
            incarnations: Vec::new(),
        })
        .decode::<op::ListVolumes>()
        .unwrap()
        .volumes,
        vec![volume]
    );
}

#[test]
fn ensure_container_names_the_want_the_observation_and_the_refusal_on_the_wire() {
    use ployz_core::{
        ContainerLocator, ContainerNow, ContainerRefusal, ContainerRefusalReason, ContainerWant,
        CreationKey, Drain, ENSURE_CONTAINER_CAPABILITY, EnsureContainerRequest, EnsuredContainer,
        NewContainer, RunTarget, SlotKey, StopOptions,
    };

    let spec: ResolvedServiceSpec = serde_json::from_value(json!({
        "service_id": "11111111111111111111111111111111",
        "name": "api",
        "mode": { "mode": "replicated", "replicas": 1 },
        "container": { "image": "alpine:3.23.3", "pull_policy": "missing" }
    }))
    .unwrap();
    let slot = SlotKey {
        namespace: Namespace::parse("shop").unwrap(),
        service: spec.name.clone(),
        kind: ContainerKind::ServiceContainer,
        creation_key: CreationKey::try_from("deploy/slot-1".to_owned()).unwrap(),
    };
    let slot_json = json!({
        "namespace": "shop",
        "service": "api",
        "kind": "service_container",
        "creation_key": "deploy/slot-1"
    });
    let running = EnsureContainerRequest {
        rule: None,
        versions: Vec::new(),
        want: ContainerWant::Running {
            container: RunTarget::New(NewContainer {
                r#gen: ployz_core::Gen::FIRST,
                slot: slot.clone(),
                resolved_spec: spec.clone(),
                deployment_id: None,
                registry_auth: None,
                registry_login: None,
                image_prepared: false,
                answer: AnswerWhen::Started,
                image_id: None,
                replaces: None,
                source_built: None,
            }),
            rotation: RunRotation::Pending,
            run: None,
        },
    };
    assert_eq!(
        serde_json::to_value(&running).unwrap(),
        json!({ "want": { "state": "running", "container": { "new": {
            "slot": slot_json, "resolved_spec": spec, "gen": 1
        } }, "rotation": "pending" } })
    );
    let settled: EnsureContainerRequest = serde_json::from_value(json!({
        "want": { "state": "running", "container": { "new": {
            "slot": slot_json, "resolved_spec": spec, "gen": 1, "answer": "settled"
        } }, "rotation": "pending" }
    }))
    .unwrap();
    let ContainerWant::Running {
        container: RunTarget::New(settled),
        ..
    } = settled.want
    else {
        panic!("a new running want decodes as one");
    };
    assert_eq!(settled.answer, AnswerWhen::Settled);
    assert_eq!(
        serde_json::to_value(&settled).unwrap(),
        json!({ "slot": slot_json, "resolved_spec": spec, "gen": 1, "answer": "settled" })
    );
    let request = op::EnsureContainer::into_request(running);
    assert_eq!(request.encode().unwrap().decode_request().unwrap(), request);

    let id = ContainerId::parse("a".repeat(64)).unwrap();
    let stopped: EnsureContainerRequest = serde_json::from_value(json!({
        "want": { "state": "stopped", "container": { "id": id }, "drain": 250 }
    }))
    .unwrap();
    assert_eq!(
        stopped.want,
        ContainerWant::Stopped {
            container: ContainerLocator::Id(id),
            drain: Drain::try_from(250).unwrap(),
            stop: StopOptions::default(),
            run: None,
        }
    );
    let gone: EnsureContainerRequest = serde_json::from_value(json!({
        "want": { "state": "gone", "container": { "key": slot_json }, "drain": 0 }
    }))
    .unwrap();
    assert_eq!(
        serde_json::to_value(&gone.want).unwrap(),
        json!({ "state": "gone", "container": { "key": slot_json }, "drain": 0,
                "anonymous_volumes": "remove" }),
        "a Gone that omits what happens to anonymous Volumes asks to remove them, as v1 \
         always has, and is passed on that way"
    );
    let ContainerWant::Gone {
        anonymous_volumes, ..
    } = gone.want
    else {
        panic!("a gone want decodes as one");
    };
    assert_eq!(
        anonymous_volumes.replaced_by(),
        None,
        "an ask that names no copy relies on none"
    );
    let replacement = ContainerId::parse("b".repeat(64)).unwrap();
    for (wire, relied_on) in [
        (json!({ "anonymous_volumes": "keep" }), None),
        (
            json!({ "anonymous_volumes": "remove", "replaced_by": replacement }),
            Some(replacement),
        ),
        (
            json!({ "anonymous_volumes": "keep", "replaced_by": replacement }),
            None,
        ),
    ] {
        let mut want = json!({ "state": "gone", "container": { "id": id }, "drain": 0 });
        want.as_object_mut()
            .unwrap()
            .extend(wire.as_object().unwrap().clone());
        let decoded: ContainerWant = serde_json::from_value(want.clone()).unwrap();
        let ContainerWant::Gone {
            anonymous_volumes, ..
        } = &decoded
        else {
            panic!("a gone want decodes as one");
        };
        assert_eq!(anonymous_volumes.replaced_by(), relied_on, "{wire}");
        assert_eq!(serde_json::to_value(&decoded).unwrap(), want);
    }
    assert_eq!(
        serde_json::to_value(ContainerWant::Gone {
            container: ContainerLocator::Id(id),
            drain: Drain::NONE,
            anonymous_volumes: ployz_core::AnonymousVolumes::keep(),
        })
        .unwrap(),
        json!({ "state": "gone", "container": { "id": id }, "drain": 0,
                "anonymous_volumes": "keep" })
    );
    assert!(
        serde_json::from_value::<EnsureContainerRequest>(json!({
            "want": { "state": "stopped", "container": { "id": id } }
        }))
        .is_err(),
        "a Stopped want names its drain"
    );

    let refused = EnsuredContainer::Refused {
        now: ContainerNow::Absent {
            of: ContainerLocator::Key(slot),
        },
        refusal: ContainerRefusal {
            reason: ContainerRefusalReason::NotFound,
            message: "no Container at the slot".into(),
            capability: None,
            last_in: None,
        },
    };
    assert_eq!(
        serde_json::to_value(&refused).unwrap(),
        json!({
            "status": "refused",
            "now": { "is": "absent", "of": { "key": slot_json } },
            "refusal": { "reason": "not_found", "message": "no Container at the slot" }
        })
    );
    let response = RpcResponse::from(refused.clone());
    assert_eq!(response.decode::<op::EnsureContainer>().unwrap(), refused);
    let before_health: EnsuredContainer = serde_json::from_value(json!({
        "status": "ensured",
        "now": { "is": "absent", "of": { "key": slot_json } }
    }))
    .unwrap();
    let EnsuredContainer::Ensured { health, .. } = before_health else {
        panic!("an ensured answer decodes as one");
    };
    assert_eq!(health, None);
    let later: ContainerRefusal = serde_json::from_value(json!({
        "reason": "quota_exhausted",
        "message": "a reason this build does not know"
    }))
    .unwrap();
    assert_eq!(later.reason, ContainerRefusalReason::Unrecognized);
    assert_eq!(later.capability, None);
    assert_eq!(ENSURE_CONTAINER_CAPABILITY, "ployz.container.ensure.v1");
}

#[test]
fn a_last_in_refusal_names_the_check_it_failed() {
    let copy = "ab".repeat(32);
    let wire = json!({
        "reason": "last_in",
        "message": "no other In copy is routed by every live proxy",
        "last_in": { "check": "routes", "siblings": [copy] }
    });
    let refusal: ployz_core::ContainerRefusal = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(
        refusal.last_in,
        Some(ployz_core::LastInRefused::Routes {
            siblings: std::collections::BTreeSet::from([
                ployz_core::ContainerId::parse(&copy).unwrap()
            ]),
        })
    );
    assert_eq!(serde_json::to_value(&refusal).unwrap(), wire);

    let owners: ployz_core::ContainerRefusal = serde_json::from_value(json!({
        "reason": "last_in",
        "message": "no other copy is In and routed",
        "last_in": { "check": "sibling_owners" }
    }))
    .unwrap();
    assert_eq!(
        owners.last_in,
        Some(ployz_core::LastInRefused::SiblingOwners)
    );
}

#[test]
fn an_ingress_refusal_names_the_capability_to_upgrade_to() {
    let refusal: ployz_core::ContainerRefusal = serde_json::from_value(json!({
        "reason": "invalid_ingress",
        "message": "upgrade the ployz CLI",
        "capability": "ployz.ingress.doors.v1"
    }))
    .unwrap();
    assert_eq!(
        refusal.capability.as_deref(),
        Some(ployz_core::SET_INGRESS_DOORS_CAPABILITY)
    );

    let error = refusal.into_error();
    assert_eq!(error.code, RpcErrorCode::InvalidArgument);
    assert_eq!(
        error.details,
        json!({ "capability": "ployz.ingress.doors.v1" })
    );
}

#[test]
fn ingress_doors_wire_shapes_stay_stable() {
    use ployz_core::{
        IngressDoor, IngressDoors, IngressDoorsSet, IngressStage, ServiceId, SetIngressDoorsRequest,
    };

    let request = SetIngressDoorsRequest {
        doors: IngressDoors::public(),
        proxy_service: ServiceId::parse("a".repeat(32)).unwrap(),
        sealed_token: None,
    };
    assert_eq!(
        serde_json::to_value(&request).unwrap(),
        json!({ "doors": ["public"], "proxy_service": "a".repeat(32) }),
        "an older daemon reads a Public request without the token field"
    );
    assert!(request.doors.is_public_only());
    let tunnel: SetIngressDoorsRequest = serde_json::from_value(json!({
        "doors": ["public", "tunnel"],
        "proxy_service": "a".repeat(32),
        "sealed_token": "A".repeat(64),
    }))
    .unwrap();
    assert_eq!(tunnel.doors, IngressDoors::both());
    assert!(tunnel.sealed_token.is_some());
    let newer: IngressDoors = serde_json::from_value(json!(["public", "tailnet"])).unwrap();
    assert_eq!(
        newer,
        IngressDoors([IngressDoor::Public, IngressDoor::Unrecognized].into())
    );
    assert!(!newer.is_public_only());

    assert_eq!(
        serde_json::to_value(IngressDoorsSet::default()).unwrap(),
        json!({}),
        "an empty answer carries no field"
    );
    let stage: IngressStage = serde_json::from_value(json!("network")).unwrap();
    assert_eq!(stage, IngressStage::Unrecognized);
}

#[test]
fn remove_volumes_request_identifies_each_volume_by_machine_and_name() {
    use ployz_core::{DockerVolumeId, DockerVolumeName, RemoveVolumesRequest};

    assert!(
        serde_json::from_value::<RemoveVolumesRequest>(json!({ "volumes": ["data"] })).is_err()
    );
    assert!(
        serde_json::from_value::<RemoveVolumesRequest>(json!({
            "volumes": [{ "name": "data" }]
        }))
        .is_err()
    );
    let request: RemoveVolumesRequest = serde_json::from_value(json!({
        "volumes": [{
            "machine_id": MACHINE_ID,
            "name": "data"
        }]
    }))
    .unwrap();
    assert_eq!(
        request.volumes,
        vec![DockerVolumeId {
            machine_id: MachineId::parse(MACHINE_ID).unwrap(),
            name: DockerVolumeName::parse("data").unwrap(),
        }]
    );
    assert!(!request.force);
}

#[test]
fn machine_administration_requests_round_trip_as_typed_payloads() {
    let requests = [
        op::Inspect::into_request(InspectRequest {
            token: Some(TokenRequest {
                public_ip: PublicIpDiscovery::Override("203.0.113.7".parse().unwrap()),
            }),
            ..Default::default()
        }),
        op::UpdateMachine::into_request(UpdateMachineRequest {
            update: MachineUpdate {
                name: Some(MachineName::parse("renamed").unwrap()),
                public_ip: PublicIpUpdate::Remove,
                advertised_endpoints: None,
                ..Default::default()
            },
        }),
    ];
    for request in requests {
        assert_eq!(
            request.clone().encode().unwrap().decode_request().unwrap(),
            request
        );
    }
}

#[test]
fn sealing_key_backfill_rpcs_have_one_typed_wire_contract() {
    let machine = MachineId::parse(MACHINE_ID).unwrap();
    let public_key = ployz_core::SealingPublicKey::from_bytes([9; 32]);
    let sealed = ployz_core::SealedSealingKey::from_bytes(vec![1, 2, 3]);

    assert_eq!(
        op::GenerateSealingKey::into_request(ployz_core::GenerateSealingKeyRequest::default())
            .encode()
            .unwrap()
            .decode_request()
            .unwrap()
            .body,
        RpcRequestBody::GenerateSealingKey(ployz_core::GenerateSealingKeyRequest::default())
    );
    let share = ployz_core::ShareSealingKeyRequest {
        join_approval: None,
        machine,
        public_key: ployz_core::WireGuardPublicKey([7; 32]),
    };
    assert_eq!(
        op::ShareSealingKey::into_request(share.clone())
            .encode()
            .unwrap()
            .decode_request()
            .unwrap()
            .body,
        RpcRequestBody::ShareSealingKey(share)
    );
    let install = ployz_core::InstallSealingKeyRequest {
        from: machine,
        sealed: sealed.clone(),
        public_key,
        replaces: None,
    };
    assert_eq!(
        op::InstallSealingKey::into_request(install.clone())
            .encode()
            .unwrap()
            .decode_request()
            .unwrap()
            .body,
        RpcRequestBody::InstallSealingKey(install)
    );

    let held = ployz_core::SealingKeyHeld { public_key };
    assert_eq!(
        RpcResponse::from(held)
            .decode::<op::GenerateSealingKey>()
            .unwrap(),
        held
    );
    assert_eq!(
        RpcResponse::from(held)
            .decode::<op::InstallSealingKey>()
            .unwrap(),
        held
    );
    let shared = ployz_core::SealingKeyShared { sealed };
    assert_eq!(
        RpcResponse::from(shared.clone())
            .decode::<op::ShareSealingKey>()
            .unwrap(),
        shared
    );
    let wire = serde_json::to_value(RpcResponse::from(shared)).unwrap();
    assert_eq!(wire.pointer("/kind"), Some(&json!("sealing_key_shared")));
    assert_eq!(wire.pointer("/payload/sealed"), Some(&json!("AQID")));
}

#[test]
fn sealing_key_recovery_rpcs_have_one_typed_wire_contract() {
    let code = ployz_core::RecoveryCode::generate();
    let public_key = ployz_core::SealingPublicKey::from_bytes([9; 32]);
    let backup = ployz_core::SealingKeyBackup::from_bytes(vec![3; 77]);

    let wrap = ployz_core::WrapSealingKeyRequest { code: code.clone() };
    assert_eq!(
        op::WrapSealingKey::into_request(wrap.clone())
            .encode()
            .unwrap()
            .decode_request()
            .unwrap()
            .body,
        RpcRequestBody::WrapSealingKey(wrap)
    );
    for from in [
        ployz_core::CopyFrom::Seed,
        ployz_core::CopyFrom::Sent {
            backup: backup.clone(),
        },
    ] {
        let recover = ployz_core::RecoverSealingKeyRequest {
            code: code.clone(),
            from,
        };
        assert_eq!(
            op::RecoverSealingKey::into_request(recover.clone())
                .encode()
                .unwrap()
                .decode_request()
                .unwrap()
                .body,
            RpcRequestBody::RecoverSealingKey(recover)
        );
    }

    let wrapped = ployz_core::SealingKeyWrapped { public_key, backup };
    assert_eq!(
        RpcResponse::from(wrapped.clone())
            .decode::<op::WrapSealingKey>()
            .unwrap(),
        wrapped
    );
    let recovered = ployz_core::SealingKeyRecovered { public_key };
    assert_eq!(
        RpcResponse::from(recovered)
            .decode::<op::RecoverSealingKey>()
            .unwrap(),
        recovered
    );

    let refusal = ployz_core::RecoveryRefusal::WrongCode;
    let error = RpcError::invalid_argument("wrong code").with_evidence(&refusal);
    assert_eq!(error.details, json!({ "recovery": "wrong_code" }));
    assert_eq!(
        error.evidence::<ployz_core::RecoveryRefusal>(),
        Some(refusal)
    );
}

#[test]
fn machine_upgrade_request_and_receipt_have_one_typed_wire_contract() {
    let attempt_id = MachineUpgradeAttemptId::parse(MACHINE_ID).unwrap();
    let request = RequestMachineUpgradeRequest {
        attempt_id,
        release: MachineRelease::parse("beta").unwrap(),
    };
    assert_eq!(
        op::RequestMachineUpgrade::into_request(request.clone())
            .encode()
            .unwrap()
            .decode_request()
            .unwrap()
            .body,
        RpcRequestBody::RequestMachineUpgrade(request)
    );
    let attempt = MachineUpgradeAttempt {
        attempt_id,
        target: MachineVersion::parse("1.2.3-beta.4").unwrap(),
        outcome: MachineUpgradeOutcome::Failed {
            stage: MachineUpgradeStage::Verifying,
            error: "checksum mismatch".into(),
        },
    };
    assert_eq!(
        RpcResponse::from(attempt.clone())
            .decode::<op::RequestMachineUpgrade>()
            .unwrap(),
        attempt
    );

    let mut details = ployz_core::MachineDetails {
        devices: Vec::new(),
        removed_keys: Vec::new(),
        removed_grants: Vec::new(),
        id: MachineId::parse(MACHINE_ID).unwrap(),
        phase: ployz_core::LocalMachinePhase::Participating,
        machine: None,
        public_key: ployz_core::WireGuardPublicKey([7; 32]),
        advertised_endpoints: Vec::new(),
        store_version: BTreeMap::new(),
        rtts: Vec::new(),
        management_clients: Vec::new(),
        passkeys: Vec::new(),
        grants: Vec::new(),
        telemetry: None,
        storage: None,
        upgrade: None,
        token: None,
        sealing: None,
        founding: Default::default(),
    };
    let encoded = serde_json::to_value(&details).unwrap();
    assert!(encoded.get("upgrade").is_none(), "{encoded}");
    assert_eq!(
        serde_json::from_value::<ployz_core::MachineDetails>(encoded).unwrap(),
        details
    );
    details.upgrade = Some(attempt);
    assert_eq!(
        serde_json::from_value::<ployz_core::MachineDetails>(
            serde_json::to_value(&details).unwrap()
        )
        .unwrap(),
        details
    );
}

/// A removal's `reset_warning` is its departure's prose, and a decoded one is rebuilt from
/// the departure, so the two can't disagree.
#[test]
fn a_removal_reset_warning_follows_its_departure() {
    use ployz_core::{Departed, LocalMachineRemoved};
    let committed = LocalMachineRemoved::from(Departed::Reset {
        row_warning: Some("replicated delete failed".into()),
    });
    assert_eq!(committed.reset_warning(), Some("replicated delete failed"));
    assert_eq!(
        LocalMachineRemoved::from(Departed::AlreadyForgotten).reset_warning(),
        Some("its reset couldn't be confirmed: it was already gone from the Cluster")
    );
    assert_eq!(
        LocalMachineRemoved::from(Departed::Unreachable {
            cause: "connection refused".into()
        })
        .reset_warning(),
        Some("target is unreachable; removing shared rows: connection refused")
    );
    assert_eq!(
        LocalMachineRemoved::from(Departed::Reset { row_warning: None }).reset_warning(),
        None
    );
    let decoded: LocalMachineRemoved = serde_json::from_value(serde_json::json!({
        "reset_warning": "not what happened",
        "departed": { "kind": "reset", "row_warning": null },
    }))
    .unwrap();
    assert_eq!(
        decoded,
        LocalMachineRemoved::from(Departed::Reset { row_warning: None })
    );
}

#[test]
fn machine_health_reads_every_subsystem_state_and_keeps_later_ones_unrecognized() {
    let health: ployz_core::MachineHealth = serde_json::from_value(json!({
        "storage": {"state": "wedged", "since_unix_seconds": 1_796_814_093u64, "command": "zfs list -r ployz"},
        "docker": {"state": "ok"}
    }))
    .unwrap();
    assert_eq!(
        health.storage,
        Some(ployz_core::SubsystemHealth::Wedged {
            since_unix_seconds: 1_796_814_093,
            command: "zfs list -r ployz".into(),
        })
    );

    let later: ployz_core::SubsystemHealth =
        serde_json::from_value(json!({"state": "slow", "since_unix_seconds": 1})).unwrap();
    assert_eq!(later, ployz_core::SubsystemHealth::Unrecognized);
    assert_eq!(
        serde_json::to_value(ployz_core::MachineHealth::default()).unwrap(),
        json!({})
    );
}
