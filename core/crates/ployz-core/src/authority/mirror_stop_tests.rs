use super::*;
use crate::DeviceKey;
use crate::authority::{
    PasskeyApprover, Signer,
    scope::{CapSet, Grant, GrantKind, KeyPlaces, KeyScope, TrustedGrant},
};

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

fn home() -> MachineId {
    MachineId::parse("a".repeat(32)).unwrap()
}

fn mirror() -> MachineId {
    MachineId::parse("b".repeat(32)).unwrap()
}

fn data() -> DockerVolumeName {
    DockerVolumeName::parse("app_vol-data").unwrap()
}

fn slot() -> SlotId {
    SlotId::new(7)
}

fn step(signer: &Signer) -> MirrorStopStep {
    MirrorStopStep {
        cluster: cluster(),
        namespace: Namespace::parse("app").unwrap(),
        proposal: ProposalRef {
            operation: OperationId::parse("0f8fad5bd9cb469fa16570867728950e").unwrap(),
            index: 0,
        },
        signer: SignerKey::Device(signer.public().into()),
        volume_machine: home(),
        volume: data(),
        mirror_machine: mirror(),
        slot: slot(),
    }
}

/// `step` as step 0 of a bundle `signer` signed.
fn bundled(step: &MirrorStopStep, signer: &Signer) -> Signed<MirrorStopStep> {
    let unsigned = Signed::unsigned(step).unwrap();
    let plan = ProposalApproval {
        cluster: cluster(),
        environment: step.namespace.clone(),
        operation: step.proposal.operation,
        steps: vec![ProposalStep {
            index: 0,
            kind: StepKind::MirrorStop,
            digest: StepDigest::of(&unsigned.body),
        }],
        issued_at: at(ISSUED),
        expires_at: at(ISSUED + WINDOW),
        signer: step.signer,
    };
    Signed::proposed(step, Signed::sign(&plan, signer).unwrap()).unwrap()
}

/// A Machine trusting `device()` as a Device and `ci()` as a CI key in app.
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
                        namespace: Namespace::parse("app").unwrap(),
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

fn facts(trusted: &TrustedKeys, machine: MachineId, now: u64) -> MirrorStopFacts<'_> {
    MirrorStopFacts {
        trusted,
        cluster: Some(cluster()),
        machine,
        now: at(now),
    }
}

fn stop(volume: &DockerVolumeName, slot: SlotId) -> MirrorEnd<'_> {
    MirrorEnd::Stop { volume, slot }
}

fn forget(volume: &DockerVolumeName, to: MachineId, slot: SlotId) -> MirrorEnd<'_> {
    MirrorEnd::Forget { volume, to, slot }
}

fn refused(field: MismatchField) -> Result<Approver, AuthorityRefusal> {
    Err(AuthorityRefusal::Mismatch { field })
}

#[test]
fn a_removal_reaches_only_the_mirror_it_names_at_each_end() {
    let trusted = trusted();
    let signed = bundled(&step(&device()), &device());
    let other = SlotId::new(8);
    assert!(
        verify(
            &signed,
            stop(&data(), slot()),
            &facts(&trusted, mirror(), ISSUED)
        )
        .is_ok()
    );
    assert!(
        verify(
            &signed,
            forget(&data(), mirror(), slot()),
            &facts(&trusted, home(), ISSUED)
        )
        .is_ok()
    );
    assert_eq!(
        verify(
            &signed,
            stop(&data(), slot()),
            &facts(&trusted, home(), ISSUED)
        ),
        refused(MismatchField::ThisMachine),
        "the Volume's own Server takes no stop of the mirror's slot"
    );
    assert_eq!(
        verify(
            &signed,
            stop(&data(), other),
            &facts(&trusted, mirror(), ISSUED)
        ),
        refused(MismatchField::Mirror)
    );
    let elsewhere = DockerVolumeName::parse("app_vol-other").unwrap();
    assert_eq!(
        verify(
            &signed,
            stop(&elsewhere, slot()),
            &facts(&trusted, mirror(), ISSUED)
        ),
        refused(MismatchField::Mirror)
    );
    assert_eq!(
        verify(
            &signed,
            forget(&data(), home(), slot()),
            &facts(&trusted, home(), ISSUED)
        ),
        refused(MismatchField::Mirror),
        "a forget names the Server the mirror was on"
    );
}

#[test]
fn a_removal_needs_a_person_or_full_cli_key_a_bundle_and_its_window() {
    let trusted = trusted();
    let by_ci = bundled(&step(&ci()), &ci());
    assert!(matches!(
        verify(
            &by_ci,
            stop(&data(), slot()),
            &facts(&trusted, mirror(), ISSUED)
        ),
        Err(AuthorityRefusal::OutOfScope { .. })
    ));
    let alone = Signed::sign(&step(&device()), &device()).unwrap();
    assert_eq!(
        verify(
            &alone,
            stop(&data(), slot()),
            &facts(&trusted, mirror(), ISSUED)
        ),
        refused(MismatchField::Proposal)
    );
    let signed = bundled(&step(&device()), &device());
    assert!(
        verify(
            &signed,
            stop(&data(), slot()),
            &facts(&trusted, mirror(), ISSUED + 2 * WINDOW)
        )
        .is_err(),
        "a removal sent after its window reaches nothing"
    );
}
