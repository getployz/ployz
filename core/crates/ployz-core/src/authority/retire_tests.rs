use super::*;
use crate::authority::{
    PasskeyApprover, Signer,
    scope::{CapSet, Grant, GrantKind, KeyPlaces, KeyScope, TrustedGrant},
};
use crate::{BirthNonce, DeviceKey};

const ISSUED: u64 = 1_000_000;
const WINDOW: u64 = 10 * 60 * 1000;

fn at(millis: u64) -> Timestamp {
    Timestamp::from_millis(millis).unwrap()
}

fn cluster() -> SealingPublicKey {
    SealingPublicKey::from_bytes([5; 32])
}

fn device() -> Signer {
    Signer::from_seed(&[1; 32])
}

fn ci() -> Signer {
    Signer::from_seed(&[2; 32])
}

fn old() -> MachineId {
    MachineId::parse("a".repeat(32)).unwrap()
}

fn other() -> MachineId {
    MachineId::parse("b".repeat(32)).unwrap()
}

fn app() -> Namespace {
    Namespace::parse("app").unwrap()
}

fn terms() -> RetireTerms {
    RetireTerms {
        cluster: cluster(),
        namespace: app(),
        machine: old(),
        birth: ServiceBirth {
            namespace: app(),
            made_at: at(1),
            nonce: BirthNonce::from_bytes([4; 16]),
        },
        number: 7,
        branch: None,
        never_started: false,
        operation: OperationId::parse("0f8fad5bd9cb469fa16570867728950e").unwrap(),
        issued_at: at(ISSUED),
        expires_at: at(ISSUED + WINDOW),
    }
}

fn signed(terms: &RetireTerms, signer: &Signer) -> Signed<RetireStep> {
    let (body, bundle) =
        RetireStep::drafted(terms, SignerKey::Device(signer.public().into())).unwrap();
    Signed::proposed(&body, Signed::sign(&bundle, signer).unwrap()).unwrap()
}

fn trusted() -> TrustedKeys {
    TrustedKeys::new(
        [DeviceKey::from(device().public())],
        [],
        [TrustedGrant {
            grant: Grant {
                key: ci().public(),
                kind: GrantKind::Ci,
                scope: KeyScope {
                    caps: CapSet::ALL,
                    places: KeyPlaces::Only(vec![crate::authority::KeyPlace {
                        environment: uuid::Uuid::nil(),
                        namespace: app(),
                        service: None,
                    }]),
                },
                volumes: Vec::new(),
                name: None,
                issued_at: at(ISSUED),
            },
            approved_by: PasskeyApprover::Server,
        }],
    )
}

fn facts(trusted: &TrustedKeys, machine: MachineId, now: u64) -> RetireFacts<'_> {
    RetireFacts {
        trusted,
        cluster: Some(cluster()),
        machine,
        now: at(now),
    }
}

#[test]
fn only_a_persons_key_retires_a_server() {
    let trusted = trusted();
    let now = ISSUED + 1;
    assert!(matches!(
        verify(&signed(&terms(), &ci()), &facts(&trusted, old(), now)),
        Err(AuthorityRefusal::OutOfScope { .. })
    ));
    let (step, _) = verify(&signed(&terms(), &device()), &facts(&trusted, old(), now)).unwrap();
    assert_eq!((step.machine, step.number), (old(), 7));
}

#[test]
fn a_retire_stops_only_the_server_it_names_inside_its_window() {
    let trusted = trusted();
    let step = signed(&terms(), &device());
    assert_eq!(
        verify(&step, &facts(&trusted, other(), ISSUED + 1)),
        Err(AuthorityRefusal::Mismatch {
            field: MismatchField::ThisMachine
        })
    );
    assert!(verify(&step, &facts(&trusted, old(), ISSUED + WINDOW * 3)).is_err());
    let mut elsewhere = terms();
    elsewhere.birth.namespace = Namespace::parse("other").unwrap();
    assert_eq!(
        verify(
            &signed(&elsewhere, &device()),
            &facts(&trusted, old(), ISSUED + 1)
        ),
        Err(AuthorityRefusal::Mismatch {
            field: MismatchField::Namespace
        })
    );
}
