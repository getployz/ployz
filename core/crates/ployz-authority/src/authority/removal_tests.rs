use super::*;
use crate::{
    DeviceKey,
    authority::{
        keys::{OwnPrompt, Signer},
        scope::{CapSet, Grant, GrantKind, KeyPlaces, KeyScope, TrustedGrant},
        trusted_key::tests::{Answer, Authenticator, HONEST},
        trusted_key::{PasskeyApprover, TrustedPasskey},
    },
};

fn device() -> Signer {
    Signer::from_seed(&[7; 32])
}

fn cluster() -> SealingPublicKey {
    SealingPublicKey::from_bytes([9; 32])
}

fn leaving() -> MachineId {
    MachineId::parse("1".repeat(32)).unwrap()
}

fn at(millis: u64) -> Timestamp {
    Timestamp::from_millis(millis).unwrap()
}

fn trusted(passkey: &Authenticator) -> TrustedKeys {
    TrustedKeys::new(
        vec![DeviceKey::from(device().public())],
        vec![TrustedPasskey {
            passkey: passkey.passkey(),
            approved_by: PasskeyApprover::Server,
        }],
        [],
    )
}

fn approval(machine: MachineId, signer: SignerKey) -> RemovalApproval {
    RemovalApproval::drafted(&RemovalTerms {
        cluster: cluster(),
        machine,
        operation: OperationId::from_uuid("0F8FAD5B-D9CB-469F-A165-70867728950E").unwrap(),
        issued_at: at(1_000),
        signer,
    })
}

fn by_device(machine: MachineId) -> Signed<RemovalApproval> {
    let signer = SignerKey::Device(device().public().into());
    Signed::sign(&approval(machine, signer), &device()).unwrap()
}

fn by_passkey(passkey: &Authenticator, machine: MachineId) -> Signed<RemovalApproval> {
    let signed =
        Signed::unsigned(&approval(machine, SignerKey::Passkey(OwnPrompt::Passkey))).unwrap();
    let assertion = passkey.answer(&Answer {
        challenge: &signed.challenge(),
        ..HONEST
    });
    signed.answered(assertion)
}

fn facts(trusted: &TrustedKeys) -> RemovalFacts<'_> {
    RemovalFacts {
        trusted,
        cluster: Some(cluster()),
        now: at(2_000),
    }
}

fn mismatch(field: MismatchField) -> Result<Approver, AuthorityRefusal> {
    Err(AuthorityRefusal::Mismatch { field })
}

#[test]
fn a_passkey_or_device_approves_the_removal_of_the_server_it_names() {
    let passkey = Authenticator::es256(4);
    let trusted = trusted(&passkey);
    assert_eq!(
        verify(
            &by_passkey(&passkey, leaving()),
            leaving(),
            &facts(&trusted)
        ),
        Ok(Approver::Passkey(passkey.passkey().code()))
    );
    assert_eq!(
        verify(&by_device(leaving()), leaving(), &facts(&trusted)),
        Ok(Approver::Signing(device().public()))
    );
}

#[test]
fn an_approval_removes_no_other_server_and_none_in_another_cluster() {
    let passkey = Authenticator::es256(4);
    let trusted = trusted(&passkey);
    let signed = by_passkey(&passkey, leaving());
    let other = MachineId::parse("5".repeat(32)).unwrap();
    assert_eq!(
        verify(&signed, other, &facts(&trusted)),
        mismatch(MismatchField::Machine)
    );
    let other_cluster = RemovalFacts {
        cluster: Some(SealingPublicKey::from_bytes([8; 32])),
        ..facts(&trusted)
    };
    assert_eq!(
        verify(&signed, leaving(), &other_cluster),
        mismatch(MismatchField::Cluster)
    );
    let mut swapped = signed;
    swapped.body = Signed::unsigned(&approval(other, SignerKey::Passkey(OwnPrompt::Passkey)))
        .unwrap()
        .body;
    assert!(
        verify(&swapped, other, &facts(&trusted)).is_err(),
        "a passkey's answer signs its own body, so Cloud can't swap the Server under it"
    );
}

#[test]
fn an_approval_after_its_window_or_from_no_trusted_key_is_refused() {
    let passkey = Authenticator::es256(4);
    let trusted = trusted(&passkey);
    let late = RemovalFacts {
        now: at(10_000_000),
        ..facts(&trusted)
    };
    assert_eq!(
        verify(&by_device(leaving()), leaving(), &late),
        Err(AuthorityRefusal::Expired)
    );
    let stranger = Authenticator::es256(5);
    assert_eq!(
        verify(
            &by_passkey(&stranger, leaving()),
            leaving(),
            &facts(&trusted)
        ),
        Err(AuthorityRefusal::UnknownPasskey)
    );
    assert_eq!(
        verify(
            &Signed::unsigned(&approval(leaving(), SignerKey::Passkey(OwnPrompt::Passkey)))
                .unwrap(),
            leaving(),
            &facts(&trusted)
        ),
        Err(AuthorityRefusal::Unsigned {
            purpose: Purpose::Workflow
        })
    );
}

#[test]
fn a_ci_key_removes_no_server() {
    let ci = Signer::from_seed(&[3; 32]);
    let grant = TrustedGrant {
        grant: Grant {
            key: ci.public(),
            kind: GrantKind::Ci,
            scope: KeyScope {
                caps: CapSet::ALL,
                places: KeyPlaces::Unscoped,
            },
            volumes: Vec::new(),
            name: None,
            issued_at: at(1),
        },
        approved_by: PasskeyApprover::Server,
    };
    let trusted = TrustedKeys::new(vec![DeviceKey::from(ci.public())], vec![], [grant]);
    let signer = SignerKey::Device(ci.public().into());
    let signed = Signed::sign(&approval(leaving(), signer), &ci).unwrap();
    assert!(matches!(
        verify(&signed, leaving(), &facts(&trusted)),
        Err(AuthorityRefusal::OutOfScope { .. })
    ));
}
