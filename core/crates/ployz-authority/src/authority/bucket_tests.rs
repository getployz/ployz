use super::*;
use crate::backup::RecordDigest;
use crate::{
    DeviceKey,
    authority::{
        keys::{OwnPrompt, Signer},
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

fn record(signer: SignerKey) -> BucketRecord {
    BucketRecord {
        cluster: cluster(),
        generation: 2,
        endpoint: "https://account.r2.cloudflarestorage.com".parse().unwrap(),
        bucket: "backups".into(),
        region: "auto".into(),
        credentials: Ciphertext::from_bytes(vec![3; 80]),
        issued_at: Timestamp::from_millis(1_000).unwrap(),
        signer,
    }
}

fn by_device() -> BucketApproval {
    BucketApproval::Signed(
        Signed::sign(
            &record(SignerKey::Device(device().public().into())),
            &device(),
        )
        .unwrap(),
    )
}

fn by_passkey(passkey: &Authenticator) -> BucketApproval {
    let body = Signed::unsigned(&record(SignerKey::Passkey(OwnPrompt::Passkey)))
        .unwrap()
        .body;
    let assertion = passkey.answer(&Answer {
        challenge: &bucket_challenge(&body),
        ..HONEST
    });
    BucketApproval::Passkey {
        body: body.to_string(),
        assertion,
    }
}

fn check(
    approval: &BucketApproval,
    trusted: &TrustedKeys,
    cluster: SealingPublicKey,
) -> Result<VerifiedBucket, AuthorityRefusal> {
    verify(
        approval,
        &BucketFacts {
            cluster: Some(cluster),
            trusted,
        },
    )
}

#[test]
fn a_device_or_a_passkeys_own_prompt_signs_the_bucket_record_its_digest_names() {
    let passkey = Authenticator::es256(4);
    let trusted = trusted(&passkey);
    let signed = check(&by_device(), &trusted, cluster()).unwrap();
    assert_eq!(signed.by, Approver::Signing(device().public()));
    let BucketApproval::Signed(envelope) = by_device() else {
        unreachable!()
    };
    assert_eq!(signed.digest, RecordDigest::of_body(&envelope.body));
    assert_eq!(
        check(&by_passkey(&passkey), &trusted, cluster()).map(|verified| verified.by),
        Ok(Approver::Passkey(passkey.passkey().code()))
    );
}

#[test]
fn a_record_for_another_cluster_or_from_an_unknown_key_is_refused() {
    let passkey = Authenticator::es256(4);
    let trusted = trusted(&passkey);
    assert_eq!(
        check(
            &by_device(),
            &trusted,
            SealingPublicKey::from_bytes([8; 32])
        ),
        Err(AuthorityRefusal::Mismatch {
            field: MismatchField::Cluster
        })
    );
    assert_eq!(
        installed(&by_device(), SealingPublicKey::from_bytes([8; 32])),
        Err(AuthorityRefusal::Mismatch {
            field: MismatchField::Cluster
        })
    );
    let stranger = Signer::from_seed(&[8; 32]);
    let signed = Signed::sign(
        &record(SignerKey::Device(stranger.public().into())),
        &stranger,
    )
    .unwrap();
    assert_eq!(
        check(&BucketApproval::Signed(signed), &trusted, cluster()),
        Err(AuthorityRefusal::UnknownKey {
            key: stranger.public()
        })
    );
    assert_eq!(
        check(&by_passkey(&Authenticator::es256(5)), &trusted, cluster()),
        Err(AuthorityRefusal::UnknownPasskey)
    );
}

#[test]
fn a_passkey_answer_over_another_record_is_refused() {
    let passkey = Authenticator::es256(4);
    let BucketApproval::Passkey { assertion, .. } = by_passkey(&passkey) else {
        unreachable!()
    };
    let mut moved = record(SignerKey::Passkey(OwnPrompt::Passkey));
    moved.bucket = "elsewhere".into();
    let body = Signed::unsigned(&moved).unwrap().body;
    assert!(
        check(
            &BucketApproval::Passkey {
                body: body.to_string(),
                assertion,
            },
            &trusted(&passkey),
            cluster()
        )
        .is_err()
    );
}

#[test]
fn the_record_signs_its_golden_canonical_body() {
    let body = Signed::unsigned(&record(SignerKey::Passkey(OwnPrompt::Passkey)))
        .unwrap()
        .body;
    assert_eq!(
        &*body,
        r#"{"bucket":"backups","cluster":"CQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQk=","credentials":"AwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwM=","endpoint":"https://account.r2.cloudflarestorage.com/","generation":2,"issued_at":1000,"region":"auto","signer":"passkey"}"#
    );
}
