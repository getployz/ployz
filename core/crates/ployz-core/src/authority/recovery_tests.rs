use super::*;
use crate::authority::{
    PasskeyApprover, Signer,
    scope::{CapSet, Grant, GrantKind, KeyPlaces, KeyScope, TrustedGrant},
    trusted_key::{
        TrustedPasskey,
        tests::{Answer, Authenticator, HONEST},
    },
};

const NOW: u64 = 1_800_000_000;

fn sealing() -> SealingPublicKey {
    SealingPublicKey::from_bytes([5; 32])
}

fn device() -> Signer {
    Signer::from_seed(&[1; 32])
}

fn ci() -> Signer {
    Signer::from_seed(&[2; 32])
}

fn passkey() -> Authenticator {
    Authenticator::es256(7)
}

fn trusted() -> TrustedKeys {
    TrustedKeys::new(
        [DeviceKey::from(device().public())],
        [TrustedPasskey {
            passkey: passkey().passkey(),
            approved_by: PasskeyApprover::Server,
        }],
        [TrustedGrant {
            grant: Grant {
                key: ci().public(),
                kind: GrantKind::Ci,
                scope: KeyScope {
                    caps: CapSet::ALL,
                    places: KeyPlaces::Only(vec![crate::authority::KeyPlace {
                        environment: uuid::Uuid::nil(),
                        namespace: crate::Namespace::parse("app").unwrap(),
                        service: None,
                    }]),
                },
                volumes: Vec::new(),
                name: None,
                issued_at: Timestamp::from_millis(NOW * 1000).unwrap(),
            },
            approved_by: PasskeyApprover::Server,
        }],
    )
}

fn as_device(signer: &Signer) -> HolderRef {
    HolderRef::Device {
        key: signer.public().into(),
    }
}

fn as_passkey() -> HolderRef {
    HolderRef::Passkey {
        credential_id: passkey().passkey().credential_id,
    }
}

fn declaration(holder: HolderRef) -> RecoveryDeclaration {
    RecoveryDeclaration {
        holder,
        recipient: RecoveryRecipient::from_bytes([9; 32]),
        sealing_key: sealing(),
        issued_at: UnixSeconds::from_secs(NOW),
        expires_at: UnixSeconds::from_secs(NOW + 600),
    }
}

fn answered<T: Statement>(statement: &T) -> Signed<T> {
    let unsigned = Signed::unsigned(statement).unwrap();
    let challenge = unsigned.challenge();
    let assertion = passkey().answer(&Answer {
        challenge: &challenge,
        ..HONEST
    });
    unsigned.answered(assertion)
}

fn verify(declaration: &Signed<RecoveryDeclaration>) -> Result<Declared, AuthorityRefusal> {
    verify_declaration(
        declaration,
        &RecoveryFacts {
            trusted: &trusted(),
            sealing_key: sealing(),
            now: Timestamp::from_millis(NOW * 1000).unwrap(),
        },
    )
}

#[test]
fn a_trusted_device_or_passkey_declares_a_copy_only_for_itself() {
    let by_device = verify(&Signed::sign(&declaration(as_device(&device())), &device()).unwrap());
    assert_eq!(
        by_device.map(|declared| declared.holder),
        Ok(DeviceKey::from(device().public()).code())
    );
    let by_passkey = verify(&answered(&declaration(as_passkey())));
    assert_eq!(
        by_passkey.map(|declared| declared.holder),
        Ok(passkey().passkey().code())
    );

    let signer_mismatch = Err(AuthorityRefusal::Mismatch {
        field: MismatchField::Signer,
    });
    assert_eq!(
        verify(&Signed::sign(&declaration(as_passkey()), &device()).unwrap()),
        signer_mismatch
    );
    assert_eq!(
        verify(&answered(&declaration(as_device(&device())))),
        signer_mismatch
    );
}

#[test]
fn a_grant_a_stranger_and_two_signers_are_refused() {
    let stranger = Signer::from_seed(&[3; 32]);
    let by_grant = verify(&Signed::sign(&declaration(as_device(&ci())), &ci()).unwrap());
    assert!(
        matches!(by_grant, Err(AuthorityRefusal::OutOfScope { .. })),
        "{by_grant:?}"
    );
    assert_eq!(
        verify(&Signed::sign(&declaration(as_device(&stranger)), &stranger).unwrap()),
        Err(AuthorityRefusal::UnknownKey {
            key: stranger.public()
        })
    );
    let signed = Signed::sign(&declaration(as_passkey()), &device()).unwrap();
    let challenge = signed.challenge();
    let both = signed.answered(passkey().answer(&Answer {
        challenge: &challenge,
        ..HONEST
    }));
    assert_eq!(
        verify(&both),
        Err(AuthorityRefusal::Mismatch {
            field: MismatchField::Signer,
        })
    );
}
