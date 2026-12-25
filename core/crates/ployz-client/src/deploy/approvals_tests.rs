use ployz_core::authority::{PayloadDigest, ServiceVersion, Signed, Signer, SignerKey, Timestamp};
use ployz_core::{
    ContainerWant, DeployLeaseId, MachineId, NewContainer, ResolvedUpdateConfig, RunRotation,
    RunTarget, ServiceMode,
};

use super::{Approvals, RuleProofs};
use crate::global_fixtures::{requested, service_id};

fn machine(digit: u8) -> MachineId {
    MachineId::parse(digit.to_string().repeat(32)).unwrap()
}

fn version(digest: PayloadDigest) -> Signed<ServiceVersion> {
    edit(digest, None)
}

fn edit(digest: PayloadDigest, parent: Option<PayloadDigest>) -> Signed<ServiceVersion> {
    let signer = Signer::from_seed(&[1; 32]);
    Signed::sign(
        &ServiceVersion {
            forget_older: false,
            parent,
            from: None,
            cluster: ployz_core::SealingPublicKey::from_bytes([9; 32]),
            namespace: ployz_core::Namespace::parse("app").unwrap(),
            service: ployz_core::ServiceName::parse("api").unwrap(),
            digest,
            signed_at: Timestamp::now(),
            signer: SignerKey::Device(signer.public().into()),
            proposal: None,
        },
        &signer,
    )
    .unwrap()
}

#[tokio::test]
async fn a_new_copy_carries_only_the_versions_of_the_spec_it_runs() {
    const PINNED: &str = "ghcr.io/getployz/api@sha256:1111111111111111111111111111111111111111111111111111111111111111";
    let namespace = ployz_core::Namespace::parse("app").unwrap();
    let mut pinned = requested(ServiceMode::Global);
    pinned.container.image = PINNED.to_owned();
    let tagged = requested(ServiceMode::Global);
    let signed = version(PayloadDigest::of(&pinned, &namespace).unwrap());
    let other = version(PayloadDigest::of(&tagged, &namespace).unwrap());
    let approvals = Approvals::signed(vec![signed.clone(), other.clone()], RuleProofs::default());
    for (spec, sent) in [(pinned, signed), (tagged, other)] {
        assert_eq!(
            approvals
                .carried(&machine(1), &want_of(spec, &namespace))
                .await
                .versions,
            vec![sent]
        );
    }
}

fn want_of(
    spec: ployz_core::RequestedServiceSpec,
    namespace: &ployz_core::Namespace,
) -> ContainerWant {
    let resolved = spec
        .to_resolved(service_id('a'), ResolvedUpdateConfig::default())
        .unwrap();
    ContainerWant::Running {
        container: RunTarget::New(NewContainer {
            r#gen: ployz_core::Gen::FIRST,
            slot: ployz_core::SlotKey {
                namespace: namespace.clone(),
                service: resolved.name.clone(),
                kind: ployz_core::ContainerKind::ServiceContainer,
                creation_key: "global:test".to_owned().try_into().unwrap(),
            },
            resolved_spec: resolved,
            deployment_id: None,
            registry_auth: None,
            registry_login: None,
            image_prepared: false,
            image_id: None,
            answer: ployz_core::AnswerWhen::Started,
            replaces: None,
            source_built: None,
        }),
        rotation: RunRotation::Pending,
        run: None,
    }
}

#[tokio::test]
async fn an_edit_carries_the_parentless_version_it_edits() {
    const PINNED: &str = "ghcr.io/getployz/api@sha256:2222222222222222222222222222222222222222222222222222222222222222";
    let namespace = ployz_core::Namespace::parse("app").unwrap();
    let mut pinned = requested(ServiceMode::Global);
    pinned.container.image = PINNED.to_owned();
    let tagged = requested(ServiceMode::Global);
    let digest = PayloadDigest::of(&pinned, &namespace).unwrap();
    let parent = PayloadDigest::of(&tagged, &namespace).unwrap();
    let child = edit(digest, Some(parent));
    let root = version(parent);
    let approvals = Approvals::signed(vec![child.clone(), root.clone()], RuleProofs::default());
    assert_eq!(
        approvals
            .carried(&machine(1), &want_of(pinned, &namespace))
            .await
            .versions,
        vec![child, root]
    );
}

#[test]
fn only_the_versions_no_new_copy_carries_are_told_apart_without_their_parents() {
    let digest = |mode| {
        let namespace = ployz_core::Namespace::parse("app").unwrap();
        PayloadDigest::of(&requested(mode), &namespace).unwrap()
    };
    let root = version(digest(ServiceMode::Global));
    let one = ServiceMode::Replicated {
        replicas: 1.try_into().unwrap(),
    };
    let child = edit(digest(one), Some(digest(ServiceMode::Global)));
    let approvals = Approvals::signed(vec![child.clone(), root], RuleProofs::default());
    let api = ployz_core::ServiceName::parse("api").unwrap();
    assert_eq!(
        approvals.uncopied(&[].into()),
        [(api.clone(), vec![child])].into()
    );
    assert!(approvals.uncopied(&[&api].into()).is_empty());
}

#[tokio::test]
async fn a_creation_of_a_source_s_built_image_carries_the_token_s_versions_and_the_build() {
    use ployz_core::authority::{
        BuiltImageDigest, CommitSha, PolicyDigest, SignedSource, SourceBuildMac, SourceBuilt,
    };
    let namespace = ployz_core::Namespace::parse("app").unwrap();
    let source = SignedSource {
        repository_id: 42,
        repository: "acme/web".into(),
        git_ref: "main".to_owned(),
        commit: CommitSha::parse(&"a".repeat(40)).unwrap(),
        policy: PolicyDigest::from_bytes([7; 32]),
    };
    let image = BuiltImageDigest::parse(&format!("sha256:{}", "b1".repeat(32))).unwrap();
    let built = SourceBuilt {
        source: source.clone(),
        namespace: namespace.clone(),
        sealed: None,
        image,
        mac: SourceBuildMac::from_bytes([1; 32]),
    };
    let mut signed = requested(ServiceMode::Global);
    signed.container.image = source.image().unwrap();
    let version = version(PayloadDigest::of(&signed, &namespace).unwrap());
    let mut approvals = Approvals::signed(vec![version.clone()], RuleProofs::default());
    approvals.note_source_built(
        ployz_core::ServiceName::parse("api").unwrap(),
        built.clone(),
    );

    let mut runs = signed.clone();
    runs.container.image = format!("ployz-build/api@{image}");
    let carried = approvals
        .carried(&machine(1), &want_of(runs, &namespace))
        .await;
    assert_eq!(carried.versions, vec![version]);
    assert_eq!(carried.source_built, Some(built));

    let mut other = signed;
    other.container.image = format!("ployz-build/api@sha256:{}", "b2".repeat(32));
    let carried = approvals
        .carried(&machine(1), &want_of(other, &namespace))
        .await;
    assert!(carried.versions.is_empty());
    assert_eq!(carried.source_built, None);
}

// Catches a Deploy whose rule covers one Service handing that rule's proof to another
// Service's creation, which its Server then refuses under the rule.
#[tokio::test]
async fn a_service_the_rule_doesnt_cover_carries_no_rule_proof() {
    use ployz_core::authority::{
        AutoDeployRule, RegistrySource, RuleEvidence, RuleId, RuleProof, RuleSource,
    };
    let namespace = ployz_core::Namespace::parse("app").unwrap();
    let signer = Signer::from_seed(&[1; 32]);
    let rule = AutoDeployRule {
        proposal: None,
        cluster: ployz_core::SealingPublicKey::from_bytes([3; 32]),
        rule: RuleId::from_bytes([9; 16]),
        generation: 1,
        namespace: namespace.clone(),
        machines: Vec::new(),
        source: RuleSource::Registry(RegistrySource {
            host: "ghcr.io".to_owned(),
            repository: "acme/web".to_owned(),
        }),
        services: Vec::new(),
        issued_at: Timestamp::from_millis(1_800_000_000_000).unwrap(),
        ended: false,
        preview: None,
        signer: SignerKey::Device(signer.public().into()),
    };
    let mut proofs = RuleProofs::default();
    proofs.insert(
        ployz_core::ServiceName::parse("web").unwrap(),
        ployz_core::authority::KeptRule::built(RuleProof {
            rule: Signed::sign(&rule, &signer).unwrap(),
            evidence: RuleEvidence::Registry,
            claim: None,
            reader: None,
        }),
    );
    let approvals = Approvals::signed(Vec::new(), proofs);
    let other = requested(ServiceMode::Global);
    assert_ne!(other.name.as_str(), "web");
    assert!(
        approvals
            .carried(&machine(1), &want_of(other, &namespace))
            .await
            .rule
            .is_none()
    );
}

#[tokio::test]
async fn a_service_the_rule_runs_on_anothers_build_carries_that_builds_proof() {
    use ployz_core::authority::rule::RuleService;
    use ployz_core::authority::{
        AutoDeployRule, RegistrySource, RuleEvidence, RuleId, RuleProof, RuleSource,
    };
    let namespace = ployz_core::Namespace::parse("app").unwrap();
    let signer = Signer::from_seed(&[1; 32]);
    let web = ployz_core::ServiceName::parse("web").unwrap();
    let mut worker = requested(ServiceMode::Global);
    worker.name = ployz_core::ServiceName::parse("worker").unwrap();
    let rule = AutoDeployRule {
        proposal: None,
        cluster: ployz_core::SealingPublicKey::from_bytes([3; 32]),
        rule: RuleId::from_bytes([9; 16]),
        generation: 1,
        namespace: namespace.clone(),
        machines: Vec::new(),
        source: RuleSource::Registry(RegistrySource {
            host: "ghcr.io".to_owned(),
            repository: "acme/web".to_owned(),
        }),
        services: vec![RuleService {
            name: worker.name.clone(),
            template: PayloadDigest::parse(&"ab".repeat(32)).unwrap(),
            policy: None,
            secrets: None,
            seeded: None,
            image_from: Some(web.clone()),
        }],
        issued_at: Timestamp::from_millis(1_800_000_000_000).unwrap(),
        ended: false,
        preview: None,
        signer: SignerKey::Device(signer.public().into()),
    };
    let mut proofs = RuleProofs::default();
    proofs.insert(
        web,
        ployz_core::authority::KeptRule::built(RuleProof {
            rule: Signed::sign(&rule, &signer).unwrap(),
            evidence: RuleEvidence::Registry,
            claim: None,
            reader: None,
        }),
    );
    proofs.share(&rule);
    let approvals = Approvals::signed(Vec::new(), proofs);
    assert!(
        approvals
            .carried(&machine(1), &want_of(worker, &namespace))
            .await
            .rule
            .is_some()
    );
}

#[tokio::test]
async fn a_build_of_a_picked_commit_carries_its_proof_only_to_the_services_the_pick_names() {
    use ployz_core::authority::rule::RuleService;
    use ployz_core::authority::{
        AttestKey, AutoDeployRule, BuildClaim, BuildStage, BuiltImageDigest, CommitAuthority,
        CommitSha, PolicyDigest, RegistrySource, RuleBodyDigest, RuleEvidence, RuleId, RuleProof,
        RuleSource, SelectedCommit,
    };
    let namespace = ployz_core::Namespace::parse("app").unwrap();
    let signer = Signer::from_seed(&[1; 32]);
    let web = ployz_core::ServiceName::parse("web").unwrap();
    let mut worker = requested(ServiceMode::Global);
    worker.name = ployz_core::ServiceName::parse("worker").unwrap();
    let rule = AutoDeployRule {
        proposal: None,
        cluster: ployz_core::SealingPublicKey::from_bytes([3; 32]),
        rule: RuleId::from_bytes([9; 16]),
        generation: 1,
        namespace: namespace.clone(),
        machines: Vec::new(),
        source: RuleSource::Registry(RegistrySource {
            host: "ghcr.io".to_owned(),
            repository: "acme/web".to_owned(),
        }),
        services: vec![RuleService {
            name: worker.name.clone(),
            template: PayloadDigest::parse(&"ab".repeat(32)).unwrap(),
            policy: None,
            secrets: None,
            seeded: None,
            image_from: Some(web.clone()),
        }],
        issued_at: Timestamp::from_millis(1_800_000_000_000).unwrap(),
        ended: false,
        preview: None,
        signer: SignerKey::Device(signer.public().into()),
    };
    let signed = Signed::sign(&rule, &signer).unwrap();
    let commit = CommitSha::parse(&"1".repeat(40)).unwrap();
    let picked = SelectedCommit {
        cluster: rule.cluster,
        namespace: namespace.clone(),
        rule: rule.rule,
        generation: 1,
        rule_body_sha256: RuleBodyDigest::of(&signed),
        repository_id: 11,
        commit,
        builder_service: web.clone(),
        run_services: vec![web.clone()],
        issued_at: rule.issued_at,
        signer: rule.signer,
        proposal: None,
    };
    let mut proofs = RuleProofs::default();
    proofs.insert(
        web.clone(),
        ployz_core::authority::KeptRule::built(RuleProof {
            rule: signed,
            evidence: RuleEvidence::Registry,
            claim: Some(BuildClaim {
                cluster: rule.cluster,
                rule: rule.rule,
                generation: 1,
                service: web,
                policy: PolicyDigest::from_bytes([1; 32]),
                commit,
                authority: CommitAuthority::Selected(Signed::sign(&picked, &signer).unwrap()),
                stage: BuildStage::Built {
                    image: BuiltImageDigest::parse(&format!("sha256:{}", "d".repeat(64))).unwrap(),
                    attest: AttestKey::from_bytes([5; 32]),
                },
            }),
            reader: None,
        }),
    );
    proofs.share(&rule);
    let approvals = Approvals::signed(Vec::new(), proofs);
    assert!(
        approvals
            .carried(&machine(1), &want_of(worker, &namespace))
            .await
            .rule
            .is_none(),
        "worker runs web's image, but the pick named only web"
    );
}

/// Twelve statements of one spec kept across two Servers, the forget in the older row's
/// tail: a Server checks at most eight and refuses a creation whose unchecked statements
/// hold a forget, so the joined row carries the forget among the eight it presents.
#[test]
fn a_joined_row_presents_its_forget_within_what_a_server_checks() {
    use ployz_core::authority::version::MAX_CHECKED;
    let namespace = ployz_core::Namespace::parse("app").unwrap();
    let spec = requested(ServiceMode::Global)
        .to_resolved(service_id('a'), ResolvedUpdateConfig::default())
        .unwrap();
    let digest = PayloadDigest::of(&spec.to_requested(), &namespace).unwrap();
    let signed = |seed: u8, forget_older: bool| {
        let signer = Signer::from_seed(&[seed; 32]);
        let body = ServiceVersion {
            forget_older,
            parent: None,
            from: None,
            cluster: ployz_core::SealingPublicKey::from_bytes([9; 32]),
            namespace: namespace.clone(),
            service: spec.name.clone(),
            digest,
            signed_at: Timestamp::now(),
            signer: SignerKey::Device(signer.public().into()),
            proposal: None,
        };
        Signed::sign(&body, &signer).unwrap()
    };
    let row = |seeds: std::ops::Range<u8>, forget: Option<u8>, kept_at: u64| {
        ployz_core::KeptServiceVersion {
            digest,
            namespace: namespace.clone(),
            spec: spec.clone(),
            signed: seeds
                .map(|seed| signed(seed, Some(seed) == forget))
                .collect(),
            source_built: None,
            source_tag: None,
            kept_at: Timestamp::from_millis(kept_at).unwrap(),
        }
    };
    let joined = super::join(vec![row(10..16, Some(15), 1), row(1..7, None, 2)]).unwrap();
    assert!(joined.signed.len() <= MAX_CHECKED);
    assert!(
        joined
            .signed
            .iter()
            .any(|signed| signed.open().unwrap().forget_older),
        "the forget was cut from what a Server checks"
    );
}

#[tokio::test]
async fn a_leased_run_carries_each_machine_s_lease_and_sends_nothing_to_one_it_holds_none_on() {
    let namespace = ployz_core::Namespace::parse("shop--production").unwrap();
    let spec = requested(ServiceMode::Global);
    let lease = ployz_core::DeployLease {
        environment: namespace.clone(),
        lease_id: DeployLeaseId::random(),
    };
    let approvals = Approvals::signed(Vec::new(), RuleProofs::default())
        .leased([(machine(1), lease.clone())].into());
    let want = want_of(spec, &namespace);
    assert_eq!(
        approvals.carried(&machine(1), &want).await.deploy_lease,
        Some(lease.clone())
    );
    assert_eq!(
        approvals.carried(&machine(2), &want).await.deploy_lease,
        None
    );
    assert_eq!(approvals.lease(&machine(1)).unwrap(), Some(lease));
    assert!(approvals.lease(&machine(2)).is_err());
    let unleased = Approvals::signed(Vec::new(), RuleProofs::default());
    assert_eq!(unleased.lease(&machine(2)).unwrap(), None);
}

/// Every change `Approved` sends refuses a Server the run holds no lease on before it
/// leaves this client: that Server may since have granted its lease to another run.
#[tokio::test]
async fn a_leased_run_sends_no_change_to_a_server_it_holds_no_lease_on() {
    use super::super::machine_calls::{CopyLifecycle as _, DeployOperations as _};
    use ployz_testkit::fake_fleet::{FakeFleet, Scenario};

    let sockets = tempfile::tempdir().unwrap();
    let fleet: ployz_testkit::fake_fleet::FleetFile = serde_json::from_value(serde_json::json!({
        "machines": [
            {"name": "edge", "id": "1".repeat(32), "version": "0.5.0", "online": true, "containers": []},
            {"name": "web", "id": "2".repeat(32), "version": "0.5.0", "online": true, "containers": []},
        ]
    }))
    .unwrap();
    let fleet = FakeFleet::start(fleet, Scenario::default(), sockets.path(), None).unwrap();
    let entry = fleet
        .socket(&ployz_core::MachineName::parse("edge").unwrap())
        .unwrap();
    let routes = (fleet.sockets().unwrap().into_iter())
        .map(|(id, socket)| {
            crate::context::Connection::unix(socket)
                .unwrap()
                .with_machine_id(id)
        })
        .collect();
    let client = crate::connect::connect_selected_with(
        crate::context::SelectedConnections {
            source: crate::context::ConnectionSource::Direct,
            connections: vec![crate::context::Connection::unix(entry).unwrap()],
        },
        std::sync::Arc::new(crate::connect::SystemConnector::default()),
    )
    .await
    .unwrap()
    .with_routes(crate::cluster::Routes::chosen(routes, false));

    let namespace = ployz_core::Namespace::parse("app").unwrap();
    let lease_id = DeployLeaseId::random();
    let approved = super::super::Approved::new(
        client,
        Approvals::signed(Vec::new(), RuleProofs::default()).leased(
            [(
                machine(1),
                ployz_core::DeployLease {
                    environment: namespace.clone(),
                    lease_id,
                },
            )]
            .into(),
        ),
    );
    let web = machine(2);
    let want = || want_of(requested(ServiceMode::Global), &namespace);
    let spec = requested(ServiceMode::Global)
        .to_resolved(service_id('a'), ResolvedUpdateConfig::default())
        .unwrap();
    let container = ployz_core::ContainerId::parse("c".repeat(64)).unwrap();
    let volume = ployz_core::DockerVolumeName::parse("app_data").unwrap();
    let signed = approved
        .client
        .ensure_request(want(), async |_: &ContainerWant| {
            crate::cluster::Carried::default()
        })
        .await
        .unwrap();
    let refusals = [
        (
            "ensure",
            approved.ensure_container(&web, want()).await.err(),
        ),
        (
            "unsettled",
            approved.ensure_unsettled(&web, want()).await.err(),
        ),
        ("new", approved.ensure_new(&web, want()).await.err()),
        ("check", approved.check_new(&web, want()).await.err()),
        ("prepare", approved.prepare_volumes(&web, &[]).await.err()),
        (
            "limits",
            approved
                .update_container_limits(&web, &container, &spec)
                .await
                .err(),
        ),
        (
            "placement",
            approved
                .update_container_placement(&web, &container, &spec)
                .await
                .err(),
        ),
        (
            "remove",
            approved
                .remove_volume(&ployz_core::ObservedVolume {
                    id: ployz_core::DockerVolumeId {
                        machine_id: web,
                        name: volume.clone(),
                    },
                    incarnation: ployz_core::VolumeMatch::ByName,
                })
                .await
                .err(),
        ),
        (
            "snapshot",
            approved
                .snapshot_volume(
                    &web,
                    ployz_core::mirror::SnapshotVolumeRequest {
                        name: volume.clone(),
                        ask: ployz_core::mirror::SnapshotAsk::Manual {
                            request: "r".into(),
                        },
                        deploy_lease: None,
                    },
                )
                .await
                .err(),
        ),
        (
            "mirror",
            approved
                .mirror_volume(
                    &web,
                    ployz_core::MirrorVolumeRequest {
                        name: volume.clone(),
                        ask: ployz_core::MirrorAsk::Land {
                            slot: ployz_core::SlotId::new(1),
                            into: volume,
                            origin: ployz_core::VolumeOrigin::from_bytes([3; 32]),
                            point: ployz_core::SnapshotGuid::new(1),
                            signed: Box::new(signed),
                        },
                        approval: None,
                        deploy_lease: None,
                    },
                )
                .await
                .err(),
        ),
    ];
    let restore = approved
        .restore_and_fence_handoff(
            &web,
            &ployz_core::DeploymentLogId::parse("deploy-1").unwrap(),
            (
                &ployz_core::QualifiedService::new(
                    namespace.clone(),
                    ployz_core::ServiceName::parse("api").unwrap(),
                ),
                None,
            ),
        )
        .await
        .err();
    let refusals = refusals.into_iter().chain([("restore", restore)]);
    for (call, refusal) in refusals {
        let refusal =
            refusal.unwrap_or_else(|| panic!("{call} reached a Server it holds no lease on"));
        assert!(
            refusal.message.contains("holds no lease"),
            "{call}: {refusal:?}"
        );
    }
    let reached: Vec<_> = (fleet.ledger().unwrap().into_iter())
        .filter(|entry| entry.machine.as_str() == "web")
        .map(|entry| entry.command)
        .collect();
    assert_eq!(reached, Vec::<String>::new());
    // The Server the run does hold carries its lease, which that Server fences on.
    let _ = approved
        .restore_and_fence_handoff(
            &machine(1),
            &ployz_core::DeploymentLogId::parse("deploy-1").unwrap(),
            (
                &ployz_core::QualifiedService::new(
                    namespace.clone(),
                    ployz_core::ServiceName::parse("api").unwrap(),
                ),
                None,
            ),
        )
        .await;
    let carried: Vec<_> = (fleet.ledger().unwrap().into_iter())
        .filter(|entry| entry.machine.as_str() == "edge" && entry.command.contains("restore"))
        .map(|entry| entry.request.pointer("/deploy_lease/lease_id").cloned())
        .collect();
    assert_eq!(carried, [Some(serde_json::to_value(lease_id).unwrap())]);
}

/// A drain over SSH reads the kept versions of each Service it moves, and a Server that
/// takes the call and never answers it once held the drain.
#[tokio::test(start_paused = true)]
async fn silent_servers_hold_a_read_of_kept_versions_once_and_hide_no_other_server_s() {
    let namespace = ployz_core::Namespace::parse("app").unwrap();
    let spec = requested(ServiceMode::Global)
        .to_resolved(service_id('a'), ResolvedUpdateConfig::default())
        .unwrap();
    let digest = PayloadDigest::of(&spec.to_requested(), &namespace).unwrap();
    let row = ployz_core::KeptServiceVersion {
        digest,
        namespace: namespace.clone(),
        spec: spec.clone(),
        signed: vec![version(digest)],
        source_built: None,
        source_tag: None,
        kept_at: Timestamp::from_millis(1).unwrap(),
    };
    let servers = [1, 2, 3].map(machine);
    let kept = row.clone();
    let client = crate::connect::test_support::fleet_client(
        crate::context::Connection::tcp("127.0.0.1:1".parse().unwrap()),
        &servers,
        move |target, _: tonic::Request<ployz_core::OpaquePayload>| {
            let kept = kept.clone();
            async move {
                if target != machine(3) {
                    std::future::pending::<()>().await;
                }
                let answer = ployz_core::RpcResponse::from(ployz_core::ServiceVersions {
                    versions: vec![kept],
                });
                Ok(tonic::Response::new(answer.encode().unwrap()))
            }
        },
    )
    .await;

    let kept = super::KeptVersions::new(client, servers.to_vec());
    let read = tokio::time::timeout(
        std::time::Duration::from_secs(15),
        kept.of(&namespace, &spec),
    );
    assert_eq!(
        read.await.expect("two silent Servers held the read"),
        Some(row)
    );
}
