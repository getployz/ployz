use super::*;
use crate::authority::{
    PasskeyApprover, Signer,
    scope::{CapSet, Grant, GrantKind, KeyPlaces, KeyScope, TrustedGrant},
};
use crate::canonical::StepDigest;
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
    let body = crate::canonical::to_canonical(&verified.step).unwrap();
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
}

#[test]
fn a_target_an_earlier_start_went_past_starts_only_once_its_own_record_closed_that_copy() {
    use crate::{
        DeploymentLogId,
        baton::{Held, Passed, Record},
    };
    let trusted = trusted();
    let now = ISSUED + 1;
    let gone_past = Skipped {
        machine: target(),
        number: Number(3),
    };
    let held = |number: u64, skipped: Vec<Skipped<MachineIds>>| {
        Record::Held(Held {
            never_started: false,
            number: Number(number),
            branch: None,
            owner: DeploymentLogId::parse("r1").unwrap(),
            volumes: Vec::new(),
            started: Vec::new(),
            skipped,
            fault: None,
            served: true,
            service: None,
            moved: false,
        })
    };
    let passed = |number: u64, successor: Option<MachineId>, skipped| {
        Record::Passed(Passed {
            never_started: false,
            number: Number(number),
            branch: None,
            run: DeploymentLogId::parse("r2").unwrap(),
            successor,
            volumes: Vec::new(),
            skipped,
            gave: Vec::new(),
            service: None,
            signed: true,
        })
    };
    let mut before = terms();
    before.before = vec![SkippedHolder {
        machine: target(),
        number: 3,
    }];
    let mut itself = terms();
    itself.skipped.machine = target();
    let mut moving_here = terms();
    moving_here.handing_to = Some(SkippedHolder {
        machine: target(),
        number: 8,
    });
    let refused = Err(AuthorityRefusal::Mismatch {
        field: MismatchField::Confirmation,
    });
    let cases = [
        (
            "no record of the copy gone past",
            &before,
            None,
            refused.clone(),
        ),
        (
            "the copy gone past, still held",
            &before,
            Some(held(3, Vec::new())),
            refused.clone(),
        ),
        (
            "the old copy, restarted on its own line",
            &before,
            Some(held(4, Vec::new())),
            refused.clone(),
        ),
        (
            "retired",
            &before,
            Some(passed(3, None, Vec::new())),
            Ok(()),
        ),
        (
            "held the line that went past it, then moved on",
            &before,
            Some(passed(9, Some(dead()), vec![gone_past])),
            Ok(()),
        ),
        (
            "the holder skipped is the target",
            &itself,
            None,
            refused.clone(),
        ),
        (
            "a move was handing to the target",
            &moving_here,
            None,
            refused,
        ),
    ];
    for (case, terms, own, expected) in cases {
        let verified = verify(&signed(terms, &device()), &facts(&trusted, target(), now))
            .unwrap_or_else(|refusal| panic!("{case}: {refusal}"));
        assert_eq!(
            target_past_closed(&verified.step, own.as_ref()),
            expected,
            "{case}"
        );
    }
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
