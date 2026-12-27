use serde_json::json;

use super::*;
use crate::authority::{
    AuthorityRefusal, Signed,
    deploy::Creation,
    trusted_key::tests::{Answer, Authenticator, HONEST, trusting},
    version::{Budget, VersionFacts, verify},
};
use crate::{ContainerKind, ResolvedUpdateConfig, ServiceId};

const DIGEST: &str = "sha256:1111111111111111111111111111111111111111111111111111111111111111";
const CLUSTER: [u8; 32] = [9; 32];

fn spec(name: &str, image: &str, log_level: &str) -> RequestedServiceSpec {
    serde_json::from_value(json!({
        "name": name,
        "mode": {"mode": "replicated", "replicas": 1},
        "container": {"image": image, "pull_policy": "missing", "environment": {"LOG_LEVEL": log_level}},
    }))
    .unwrap()
}

fn asked(specs: Vec<RequestedServiceSpec>) -> PatchVersionsAsked {
    PatchVersionsAsked {
        cluster: SealingPublicKey::from_bytes(CLUSTER),
        namespace: Namespace::parse("shop--production").unwrap(),
        specs,
        operation: OperationId::parse("0f8fad5bd9cb469fa16570867728950e").unwrap(),
        issued_at: Timestamp::from_millis(100_000).unwrap(),
        expires_at: Timestamp::from_millis(700_000).unwrap(),
        rules: None,
    }
}

/// `draft`'s steps riding its bundle, which `passkey` answered.
fn answered(draft: &PasskeyVersions, passkey: &Authenticator) -> Vec<Signed<ServiceVersion>> {
    let plan: ProposalApproval = serde_json::from_str(&draft.bundle).unwrap();
    let bundle = Signed::unsigned(&plan).unwrap();
    let assertion = passkey.answer(&Answer {
        challenge: &bundle.challenge(),
        ..HONEST
    });
    let bundle = bundle.answered(assertion);
    (draft.steps.iter())
        .map(|step| {
            let body: ServiceVersion = serde_json::from_str(&step.body).unwrap();
            Signed::proposed(&body, bundle.clone()).unwrap()
        })
        .collect()
}

fn admit(
    versions: &[Signed<ServiceVersion>],
    passkey: &Authenticator,
    sent: &RequestedServiceSpec,
) -> Result<(), AuthorityRefusal> {
    let resolved = sent
        .to_resolved(
            ServiceId::parse("c".repeat(32)).unwrap(),
            ResolvedUpdateConfig::default(),
        )
        .unwrap();
    verify(
        versions,
        &VersionFacts {
            cluster: Some(SealingPublicKey::from_bytes(CLUSTER)),
            trusted: &trusting(passkey),
            namespace: &Namespace::parse("shop--production").unwrap(),
            creation: Creation {
                service: &sent.name,
                kind: ContainerKind::ServiceContainer,
                spec: &resolved,
            },
            built: None,
        },
        &mut Budget::default(),
    )
    .map(drop)
}

#[test]
fn one_passkey_answer_admits_exactly_the_specs_it_signed() {
    let web = spec("web", &format!("ghcr.io/acme/web@{DIGEST}"), "debug");
    let api = spec("api", &format!("ghcr.io/acme/api@{DIGEST}"), "info");
    let draft = asked(vec![web.clone(), api.clone()]).draft().unwrap();
    let passkey = Authenticator::es256(4);
    let versions = answered(&draft, &passkey);

    assert_eq!(admit(&versions, &passkey, &web), Ok(()));
    assert_eq!(admit(&versions, &passkey, &api), Ok(()));
    let widened = spec("web", &format!("ghcr.io/acme/web@{DIGEST}"), "trace");
    assert!(
        admit(&versions, &passkey, &widened).is_err(),
        "a Server refuses a spec the passkey never signed"
    );
    assert!(
        admit(&versions, &Authenticator::es256(5), &web).is_err(),
        "a Server refuses a passkey it doesn't trust"
    );
}

#[test]
fn an_image_not_named_by_its_digest_or_a_service_listed_twice_refuses_before_any_bundle() {
    for unpinned in ["nginx:1.29-alpine", "ployz-build/web:pending"] {
        assert!(
            matches!(
                asked(vec![spec("web", unpinned, "info")]).draft(),
                Err(PatchVersionsError::Unpinned(_))
            ),
            "{unpinned}"
        );
    }
    let built = spec("web", &format!("ployz-build/web@{DIGEST}"), "info");
    assert!(
        asked(vec![built]).draft().is_ok(),
        "a build bound by digest signs"
    );
    let web = spec("web", &format!("ghcr.io/acme/web@{DIGEST}"), "info");
    assert!(matches!(
        asked(vec![web.clone(), web]).draft(),
        Err(PatchVersionsError::Twice(_))
    ));
    assert!(matches!(
        asked(vec![]).draft(),
        Err(PatchVersionsError::Empty)
    ));
}
