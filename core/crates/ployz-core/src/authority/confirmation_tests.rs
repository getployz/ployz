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

fn dead() -> MachineId {
    MachineId::parse("a".repeat(32)).unwrap()
}

fn target() -> MachineId {
    MachineId::parse("b".repeat(32)).unwrap()
}

fn app() -> Namespace {
    Namespace::parse("app").unwrap()
}

fn terms() -> ConfirmationTerms {
    ConfirmationTerms {
        cluster: cluster(),
        namespace: app(),
        service: ServiceName::parse("db").unwrap(),
        birth: ServiceBirth {
            namespace: app(),
            made_at: at(1),
            nonce: BirthNonce::from_bytes([4; 16]),
        },
        skipped: SkippedHolder {
            machine: dead(),
            number: 7,
        },
        before: Vec::new(),
        handing_to: None,
        target: target(),
        volumes: vec![ConfirmedVolume {
            name: DockerVolumeName::parse("app_vol-data-db-2").unwrap(),
            origin: VolumeOrigin::parse(&"c".repeat(64)).unwrap(),
            point: SnapshotGuid::new(42),
            taken_at: at(ISSUED - 60_000),
            mirror: Some(ConfirmedMirror {
                of: DockerVolumeName::parse("app_vol-data").unwrap(),
                slot: SlotId::new(9),
            }),
        }],
        operation: OperationId::parse("0f8fad5bd9cb469fa16570867728950e").unwrap(),
        issued_at: at(ISSUED),
        expires_at: at(ISSUED + WINDOW),
    }
}

fn signed(terms: &ConfirmationTerms, signer: &Signer) -> Signed<ConfirmationStep> {
    let (body, bundle) =
        ConfirmationStep::drafted(terms, SignerKey::Device(signer.public().into())).unwrap();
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

fn facts(trusted: &TrustedKeys, machine: MachineId, now: u64) -> ConfirmationFacts<'_> {
    ConfirmationFacts {
        trusted,
        cluster: Some(cluster()),
        machine,
        now: at(now),
    }
}

#[test]
fn only_a_persons_key_confirms_a_start_that_may_lose_data() {
    let trusted = trusted();
    let now = ISSUED + 1;
    assert!(matches!(
        verify(&signed(&terms(), &ci()), &facts(&trusted, target(), now)),
        Err(AuthorityRefusal::OutOfScope { .. })
    ));
    let verified = verify(
        &signed(&terms(), &device()),
        &facts(&trusted, target(), now),
    )
    .unwrap();
    assert_eq!(verified.window, ConfirmationWindow::Open);
    let body = crate::authority::canonical::to_canonical(&verified.step).unwrap();
    assert_eq!(verified.digest, StepDigest::of(&body));
}

#[test]
fn a_confirmation_starts_only_its_target_inside_its_namespace() {
    let trusted = trusted();
    let now = ISSUED + 1;
    let step = signed(&terms(), &device());
    assert_eq!(
        verify(&step, &facts(&trusted, dead(), now)),
        Err(AuthorityRefusal::Mismatch {
            field: MismatchField::ThisMachine
        })
    );
    let mut elsewhere = terms();
    if let Some(volume) = elsewhere.volumes.first_mut() {
        volume.name = DockerVolumeName::parse("other_vol-data").unwrap();
    }
    assert_eq!(
        verify(
            &signed(&elsewhere, &device()),
            &facts(&trusted, target(), now)
        ),
        Err(AuthorityRefusal::Mismatch {
            field: MismatchField::Namespace
        })
    );
    let mut itself = terms();
    itself.skipped.machine = target();
    assert_eq!(
        verify(&signed(&itself, &device()), &facts(&trusted, target(), now)),
        Err(AuthorityRefusal::Mismatch {
            field: MismatchField::Confirmation
        })
    );
    let mut moving_here = terms();
    moving_here.handing_to = Some(SkippedHolder {
        machine: target(),
        number: 8,
    });
    assert_eq!(
        verify(
            &signed(&moving_here, &device()),
            &facts(&trusted, target(), now)
        ),
        Err(AuthorityRefusal::Mismatch {
            field: MismatchField::Confirmation
        })
    );
}

#[test]
fn a_closed_window_is_reported_so_only_a_resend_is_answered() {
    let trusted = trusted();
    let step = signed(&terms(), &device());
    let verified = verify(&step, &facts(&trusted, target(), ISSUED + WINDOW * 3)).unwrap();
    assert_eq!(verified.window, ConfirmationWindow::Closed);
    let alone = Signed::sign(&verified.step, &device()).unwrap();
    assert_eq!(
        verify(&alone, &facts(&trusted, target(), ISSUED + 1)),
        Err(AuthorityRefusal::Mismatch {
            field: MismatchField::Proposal
        })
    );
}
