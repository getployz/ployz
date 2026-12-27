use serde_json::json;

use super::*;
use crate::authority::{
    CopyFacts, Signer, SigningPublicKey, TrustedKeys, copy,
    deploy::Creation,
    keys::OwnPrompt,
    trusted_key::tests::{Answer, Authenticator, HONEST, trusting},
    version::{Budget, VersionFacts, verify},
};
use crate::{ContainerKind, DeviceKey, ResolvedUpdateConfig, SeedVolumeRequest, ServiceId};

const DIGEST: &str = "sha256:1111111111111111111111111111111111111111111111111111111111111111";

fn copy_of() -> CopyTerms {
    serde_json::from_value(json!({
        "cluster": crate::SealingPublicKey::from_bytes([9; 32]),
        "namespace": "shop",
        "machine": "a".repeat(32),
        "source": "shop_data",
        "point": "42",
        "taken_at": 90_000,
        "into": "shop_data-2",
        "birth": {
            "namespace": "shop", "name": "data-2", "made_at": 100_000, "nonce": "0".repeat(32),
            "first_on": "a".repeat(32), "restored": true,
        },
        "operation": "0f8fad5bd9cb469fa16570867728950e",
        "issued_at": 100_000,
        "expires_at": 700_000,
    }))
    .unwrap()
}

/// `name`'s spec, mounting the Volume `birth` names.
fn mounting(name: &str, birth: &crate::VolumeBirth) -> RequestedServiceSpec {
    let mut spec: RequestedServiceSpec = serde_json::from_value(json!({
        "name": name,
        "mode": {"mode": "replicated", "replicas": 1},
        "container": {"image": format!("postgres@{DIGEST}"), "pull_policy": "missing"},
        "volumes": [{"reference": "data", "source": {
            "kind": "provisioned", "name": birth.name, "maximum_bytes": 1024, "birth": birth,
        }}],
        "mounts": [{"volume": "data", "target": "/data"}],
    }))
    .unwrap();
    spec.mount_graph = (spec.mount_graph)
        .scope_to_namespace(&crate::Namespace::parse("shop").unwrap())
        .unwrap();
    spec
}

/// One answer, by a full-access CLI key or a passkey, opens the copy and the version on a
/// Server. A second Service's version rides beside the first.
#[test]
fn one_signature_opens_the_copy_and_every_version_beside_it() {
    let copy = copy_of();
    let terms = FillMountTerms {
        specs: vec![mounting("db", &copy.birth), mounting("reader", &copy.birth)],
        copy,
    };
    let key = Signer::from_seed(&[1; 32]);
    let public: SigningPublicKey = key.public();
    let by_key = terms.draft(SignerKey::Device(public.into())).unwrap();
    let signed = by_key
        .signed(&Signed::sign(&by_key.bundle, &key).unwrap())
        .unwrap();
    let held = TrustedKeys::new([DeviceKey::from(public)], [], []);

    let passkey = Authenticator::es256(4);
    let by_passkey = terms.draft(SignerKey::Passkey(OwnPrompt::Passkey)).unwrap();
    let bundle = Signed::unsigned(&by_passkey.bundle).unwrap();
    let assertion = passkey.answer(&Answer {
        challenge: &bundle.challenge(),
        ..HONEST
    });
    let answered = by_passkey.signed(&bundle.answered(assertion)).unwrap();

    for (signed, trusted) in [(&signed, &held), (&answered, &trusting(&passkey))] {
        let seed = SeedVolumeRequest {
            name: terms.copy.source.clone(),
            into: terms.copy.into.clone(),
            guid: terms.copy.point,
            deploy_lease: None,
        };
        let facts = CopyFacts {
            trusted,
            cluster: Some(terms.copy.cluster),
            machine: terms.copy.machine,
            now: terms.copy.issued_at,
        };
        copy::verify(&signed.step, &seed, &facts).unwrap();
        for spec in &terms.specs {
            let resolved = spec
                .to_resolved(
                    ServiceId::parse("c".repeat(32)).unwrap(),
                    ResolvedUpdateConfig::default(),
                )
                .unwrap();
            let facts = VersionFacts {
                cluster: Some(terms.copy.cluster),
                trusted,
                namespace: &terms.copy.namespace,
                creation: Creation {
                    service: &spec.name,
                    kind: ContainerKind::ServiceContainer,
                    spec: &resolved,
                },
                built: None,
            };
            verify(&signed.versions, &facts, &mut Budget::default()).unwrap();
        }
    }
}

#[test]
fn a_service_that_mounts_other_data_than_the_copy_makes_refuses_before_any_bundle() {
    let copy = copy_of();
    let other = crate::VolumeBirth {
        nonce: crate::BirthNonce::from_bytes([7; 16]),
        ..copy.birth.clone()
    };
    let terms = FillMountTerms {
        specs: vec![mounting("db", &other)],
        copy,
    };
    let signer = SignerKey::Passkey(OwnPrompt::Passkey);
    assert!(matches!(
        terms.draft(signer),
        Err(PatchVersionsError::Unmounted(_))
    ));
}
