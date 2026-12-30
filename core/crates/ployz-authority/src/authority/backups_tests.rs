use super::*;
use crate::{
    DeviceKey,
    authority::{
        keys::{OwnPrompt, Signer},
        trusted_key::tests::{Answer, Authenticator, HONEST},
        trusted_key::{PasskeyApprover, TrustedKeys, TrustedPasskey},
    },
};

fn device() -> Signer {
    Signer::from_seed(&[7; 32])
}

fn cluster() -> SealingPublicKey {
    SealingPublicKey::from_bytes([9; 32])
}

fn named(byte: u8) -> NamedOrigin {
    NamedOrigin {
        volume: VolumeOrigin::from_bytes([byte; 32]),
        namespace: Namespace::parse("shop--production").unwrap(),
        name: format!("data-{byte}"),
    }
}

fn change(volumes: Vec<NamedOrigin>, bucket: &str, signer: SignerKey) -> BackupChange {
    BackupChange {
        cluster: cluster(),
        generation: 2,
        edit: BackupEdit::Volumes {
            volumes,
            bucket: Some(BucketPlace {
                endpoint: "https://account.r2.cloudflarestorage.com".parse().unwrap(),
                bucket: bucket.into(),
            }),
        },
        issued_at: Timestamp::from_millis(1_000).unwrap(),
        signer,
    }
}

fn by(signer: &Signer, volumes: Vec<NamedOrigin>) -> BackupApproval {
    let change = change(
        volumes,
        "backups",
        SignerKey::Device(signer.public().into()),
    );
    BackupApproval::Signed(Signed::sign(&change, signer).unwrap())
}

fn check(approval: &BackupApproval, trusted: &TrustedKeys) -> Result<ReadChange, AuthorityRefusal> {
    verify(
        approval,
        &BucketFacts {
            cluster: Some(cluster()),
            trusted,
        },
    )
}

#[test]
fn one_signature_covers_the_volumes_and_the_bucket_it_names_and_no_other() {
    let passkey = Authenticator::es256(4);
    let trusted = TrustedKeys::new(
        vec![DeviceKey::from(device().public())],
        vec![TrustedPasskey {
            passkey: passkey.passkey(),
            approved_by: PasskeyApprover::Server,
        }],
        [],
    );
    let read = check(&by(&device(), vec![named(1), named(2)]), &trusted).unwrap();
    assert!(matches!(read.change.edit, BackupEdit::Volumes { volumes, .. } if volumes.len() == 2));

    let body = |bucket: &str| {
        let signer = SignerKey::Passkey(OwnPrompt::Passkey);
        let change = change(vec![named(1)], bucket, signer);
        Signed::unsigned(&change).unwrap().body.to_string()
    };
    let signed = body("backups");
    let assertion = passkey.answer(&Answer {
        challenge: &crate::authority::bucket_challenge(&signed),
        ..HONEST
    });
    let answered = |body| BackupApproval::Passkey {
        body,
        assertion: assertion.clone(),
    };
    check(&answered(signed), &trusted).unwrap();
    assert!(check(&answered(body("elsewhere")), &trusted).is_err());
}

#[test]
fn a_change_from_an_unknown_key_for_another_cluster_or_naming_a_volume_twice_is_refused() {
    let trusted = TrustedKeys::new(vec![DeviceKey::from(device().public())], vec![], []);
    let stranger = Signer::from_seed(&[8; 32]);
    assert_eq!(
        check(&by(&stranger, vec![named(1)]), &trusted),
        Err(AuthorityRefusal::UnknownKey {
            key: stranger.public()
        })
    );
    assert_eq!(
        read_unverified(
            &by(&device(), vec![named(1)]),
            SealingPublicKey::from_bytes([8; 32])
        ),
        Err(AuthorityRefusal::Mismatch {
            field: MismatchField::Cluster
        })
    );
    for volumes in [vec![], vec![named(1), named(1)]] {
        assert!(matches!(
            check(&by(&device(), volumes), &trusted),
            Err(AuthorityRefusal::Malformed { .. })
        ));
    }
}
