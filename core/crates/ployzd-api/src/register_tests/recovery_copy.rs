use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use hpke::{Kem as _, Serializable as _, kem::X25519HkdfSha256};
use p256::ecdsa::signature::Signer as _;
use ployz_core::authority::{
    AuthorityRefusal, HolderRef, KeyChange, KeyMember, KeyStep, MismatchField, NewKey, Passkey,
    PasskeyAccount, PasskeyApprover, PasskeyAssertion, PasskeyPublicKey, ProposalApproval,
    ProposalRef, ProposalStep, Recover, RecoveryDeclaration, Signed, Signer, Statement, StepDigest,
    StepKind, Timestamp, TrustedPasskey, UnixSeconds,
    trusted_key::{Base64Url, CredentialId, PasskeyAlgorithm, RelyingParty},
};
use ployz_core::{
    DeviceKey, DeviceSet, KeyStepRequest, MachineId, Namespace, OperationId,
    RecoverWithCopyRequest, RecoveryRecipient, SealingPublicKey, SetDeviceRequest,
    WireGuardPublicKey, WrapRecoveryCopyRequest, hpke_suite, recovery_copy, separation,
};
use sha2::{Digest as _, Sha256};

use super::harness::{participating, trust_device};
use ployzd_core::machine::{LocalMachine, LocalMachineError, RecoveryError};
use ployzd_core::sealing_key::SealingKey;

struct Authenticator(p256::ecdsa::SigningKey, u8);

impl Authenticator {
    fn new(seed: u8) -> Self {
        Self(
            p256::ecdsa::SigningKey::from_slice(&[seed; 32]).unwrap(),
            seed,
        )
    }

    fn credential(&self) -> CredentialId {
        Base64Url::new(vec![self.1, 1, 2, 3]).try_into().unwrap()
    }

    fn trusted(&self) -> TrustedPasskey {
        TrustedPasskey {
            passkey: Passkey {
                credential_id: self.credential(),
                public_key: PasskeyPublicKey::parse(
                    PasskeyAlgorithm::Es256,
                    self.0.verifying_key().to_sec1_point(false).as_bytes(),
                )
                .unwrap(),
                account: PasskeyAccount::parse("ada@example.com").unwrap(),
                relying_party: RelyingParty::of(&"https://ployz.cloud".parse().unwrap()).unwrap(),
            },
            approved_by: PasskeyApprover::Server,
        }
    }

    fn answer<T: Statement>(&self, statement: &T) -> Signed<T> {
        let unsigned = Signed::unsigned(statement).unwrap();
        let client_data = serde_json::json!({
            "type": "webauthn.get",
            "challenge": URL_SAFE_NO_PAD.encode(unsigned.challenge()),
            "origin": "https://ployz.cloud",
        })
        .to_string()
        .into_bytes();
        let mut authenticator_data = Sha256::digest(b"ployz.cloud").to_vec();
        authenticator_data.extend_from_slice(&[0x05, 0, 0, 0, 1]);
        let mut answered = authenticator_data.clone();
        answered.extend_from_slice(&Sha256::digest(&client_data));
        let signature: p256::ecdsa::Signature = self.0.sign(&answered);
        unsigned.answered(PasskeyAssertion {
            credential_id: self.credential(),
            authenticator_data: Base64Url::new(authenticator_data),
            client_data_json: Base64Url::new(client_data),
            signature: Base64Url::new(signature.to_der().as_bytes().to_vec()),
        })
    }
}

fn device_declaration(
    device: &Signer,
    recipient: RecoveryRecipient,
    sealing_key: SealingPublicKey,
    (issued_at, expires_at): (UnixSeconds, UnixSeconds),
) -> Signed<RecoveryDeclaration> {
    let declaration = RecoveryDeclaration {
        holder: HolderRef::Device {
            key: device.public().into(),
        },
        recipient,
        sealing_key,
        issued_at,
        expires_at,
    };
    Signed::sign(&declaration, device).unwrap()
}

pub(super) async fn trust_passkey(local: &LocalMachine, passkey: Passkey) {
    let device = super::join_signer();
    trust_device(local, &device).await;
    let key = SealingKey::load(local.owner().data_dir())
        .unwrap()
        .unwrap()
        .public_key();
    local
        .key_step(trust_passkey_step(local, &device, passkey, key))
        .await
        .unwrap();
}

fn now() -> u64 {
    UnixSeconds::of(Timestamp::now()).as_secs()
}

fn window(issued_at: u64, expires_at: u64) -> (UnixSeconds, UnixSeconds) {
    (
        UnixSeconds::from_secs(issued_at),
        UnixSeconds::from_secs(expires_at),
    )
}

const PRF_OUTPUT: [u8; 32] = [42; 32];

fn recovery_private() -> [u8; 32] {
    X25519HkdfSha256::derive_keypair(&PRF_OUTPUT)
        .0
        .to_bytes()
        .into()
}

fn declaration(
    passkey: &Authenticator,
    sealing_key: SealingPublicKey,
    (issued_at, expires_at): (UnixSeconds, UnixSeconds),
) -> RecoveryDeclaration {
    RecoveryDeclaration {
        holder: HolderRef::Passkey {
            credential_id: passkey.credential(),
        },
        recipient: RecoveryRecipient::from_bytes(hpke_suite::public_key(&recovery_private())),
        sealing_key,
        issued_at,
        expires_at,
    }
}

async fn wrap(
    local: &LocalMachine,
    declaration: Signed<RecoveryDeclaration>,
) -> Result<Vec<u8>, LocalMachineError> {
    local
        .wrap_recovery_copy(WrapRecoveryCopyRequest { declaration })
        .await
        .map(|wrapped| wrapped.copy.as_bytes().to_vec())
}

fn refusal(result: Result<impl std::fmt::Debug, LocalMachineError>) -> AuthorityRefusal {
    match result {
        Err(LocalMachineError::Recovery(RecoveryError::Refused { refusal, .. })) => refusal,
        other => panic!("not refused for authority: {other:?}"),
    }
}

#[tokio::test]
async fn a_trusted_passkeys_or_devices_declaration_gets_a_copy_only_its_secret_opens() {
    let (holder, _, dir) = participating();
    let passkey = Authenticator::new(7);
    trust_passkey(&holder, passkey.trusted().passkey).await;
    let device = Signer::from_seed(&[11; 32]);
    trust_device(&holder, &device).await;
    let key = SealingKey::load(&dir).unwrap().unwrap();
    let sealing_key = key.public_key();

    let copy = wrap(
        &holder,
        passkey.answer(&declaration(
            &passkey,
            sealing_key,
            window(now(), now() + 600),
        )),
    )
    .await
    .unwrap();

    let opened = hpke_suite::open(
        hpke_suite::OpenAs::Base,
        &recovery_private(),
        separation::RECOVERY_COPY,
        sealing_key.as_bytes(),
        &copy,
    )
    .unwrap();
    assert_eq!(opened.as_slice(), key.secret());

    let recipient = recovery_copy::DeviceRecipient::derive(&[11; 32], "org_a", &sealing_key);
    let copy = wrap(
        &holder,
        device_declaration(
            &device,
            recipient.recipient(),
            sealing_key,
            window(now(), now() + 600),
        ),
    )
    .await
    .unwrap();
    let copy = ployz_core::RecoveryCopy::from_bytes(copy);
    assert_eq!(
        recipient.open(&copy, &sealing_key).unwrap().as_slice(),
        key.secret()
    );
    let mut holders = holder
        .inspect(ployz_core::InspectRequest::default())
        .await
        .unwrap()
        .recovery_holders
        .unwrap();
    holders.sort();
    let mut expected = vec![
        passkey.trusted().passkey.code(),
        DeviceKey::from(device.public()).code(),
    ];
    expected.sort();
    assert_eq!(holders, expected);
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn wrap_refuses_an_untrusted_passkey_another_key_another_passkey_and_a_bad_window() {
    let (holder, _, dir) = participating();
    let passkey = Authenticator::new(7);
    trust_passkey(&holder, passkey.trusted().passkey).await;
    let stranger = Authenticator::new(9);
    let held = SealingKey::load(&dir).unwrap().unwrap().public_key();
    let other_key = SealingKey::generate().public_key();
    let fresh = window(now(), now() + 600);
    let refused = [
        (
            stranger.answer(&declaration(&stranger, held, fresh)),
            AuthorityRefusal::UnknownPasskey,
        ),
        (
            passkey.answer(&declaration(&passkey, other_key, fresh)),
            AuthorityRefusal::Mismatch {
                field: MismatchField::Cluster,
            },
        ),
        (
            passkey.answer(&declaration(&stranger, held, fresh)),
            AuthorityRefusal::Mismatch {
                field: MismatchField::Signer,
            },
        ),
        (
            passkey.answer(&declaration(
                &passkey,
                held,
                window(now() - 700, now() - 100),
            )),
            AuthorityRefusal::Expired,
        ),
        (
            passkey.answer(&declaration(&passkey, held, window(now(), now() + 601))),
            AuthorityRefusal::Mismatch {
                field: MismatchField::Lifetime,
            },
        ),
        (
            passkey.answer(&declaration(
                &passkey,
                held,
                window(now() + 120, now() + 600),
            )),
            AuthorityRefusal::Mismatch {
                field: MismatchField::IssueTime,
            },
        ),
        (
            Signed::unsigned(&declaration(&passkey, held, fresh)).unwrap(),
            AuthorityRefusal::Unsigned {
                purpose: ployz_core::authority::Purpose::Recovery,
            },
        ),
    ];
    for (declaration, expected) in refused {
        assert_eq!(refusal(wrap(&holder, declaration).await), expected);
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn wrap_refuses_a_declaration_older_than_the_newest_the_server_kept() {
    let (holder, _, dir) = participating();
    let passkey = Authenticator::new(7);
    trust_passkey(&holder, passkey.trusted().passkey).await;
    let held = SealingKey::load(&dir).unwrap().unwrap().public_key();
    let older = passkey.answer(&declaration(
        &passkey,
        held,
        window(now() - 30, now() + 300),
    ));
    let newer = passkey.answer(&declaration(&passkey, held, window(now(), now() + 300)));

    wrap(&holder, newer.clone()).await.unwrap();
    let stale = wrap(&holder, older).await;

    assert!(
        matches!(
            stale,
            Err(LocalMachineError::Recovery(RecoveryError::Superseded))
        ),
        "{stale:?}"
    );
    wrap(&holder, newer).await.unwrap();

    let device = Signer::from_seed(&[11; 32]);
    trust_device(&holder, &device).await;
    let recipient = RecoveryRecipient::from_bytes(hpke_suite::public_key(&recovery_private()));
    let devices_older =
        device_declaration(&device, recipient, held, window(now() - 30, now() + 300));
    wrap(&holder, devices_older).await.unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

fn statement(
    machine: MachineId,
    wireguard_key: WireGuardPublicKey,
    sealing_key: SealingPublicKey,
) -> Recover {
    let (issued_at, expires_at) = window(now(), now() + 600);
    Recover {
        machine,
        wireguard_key,
        sealing_key,
        issued_at,
        expires_at,
    }
}

#[tokio::test]
async fn a_signed_hand_off_restores_only_the_clusters_key_to_the_named_machine() {
    let (founder, _, dir) = participating();
    let passkey = Authenticator::new(7);
    trust_passkey(&founder, passkey.trusted().passkey).await;
    let cluster = SealingKey::load(&dir).unwrap().unwrap();
    let sealing_key = cluster.public_key();
    let record = founder.record();
    let (machine, wireguard) = (record.id(), record.private_key().public_key());
    std::fs::remove_file(dir.join("sealing.key")).unwrap();
    let recover =
        |statement, sealed| founder.recover_with_copy(RecoverWithCopyRequest { statement, sealed });
    let handed = recovery_copy::hand_off(cluster.secret(), &sealing_key, &wireguard).unwrap();

    // Another key, signed and handed as itself, names no key this Cluster has.
    let other = SealingKey::generate();
    let other_handed =
        recovery_copy::hand_off(other.secret(), &other.public_key(), &wireguard).unwrap();
    let for_other = passkey.answer(&statement(machine, wireguard, other.public_key()));
    assert!(matches!(
        refusal(recover(for_other, other_handed).await),
        AuthorityRefusal::Mismatch { .. }
    ));
    // A statement for another Machine, or from an untrusted passkey, hands nothing over.
    let elsewhere = passkey.answer(&statement(MachineId::random(), wireguard, sealing_key));
    refusal(recover(elsewhere, handed.clone()).await);
    let stranger = Authenticator::new(8).answer(&statement(machine, wireguard, sealing_key));
    refusal(recover(stranger, handed.clone()).await);
    assert_eq!(SealingKey::load(&dir).unwrap(), None);

    let signed = passkey.answer(&statement(machine, wireguard, sealing_key));
    let recovered = recover(signed.clone(), handed.clone()).await.unwrap();
    assert_eq!(recovered.public_key, sealing_key);
    assert_eq!(SealingKey::load(&dir).unwrap(), Some(cluster.clone()));
    // A lost reply: the same hand-off answers the same.
    assert_eq!(recover(signed, handed).await.unwrap(), recovered);
    assert_eq!(SealingKey::load(&dir).unwrap(), Some(cluster));
    let _ = std::fs::remove_dir_all(dir);
}

fn trust_passkey_step(
    local: &LocalMachine,
    device: &Signer,
    passkey: Passkey,
    cluster: SealingPublicKey,
) -> KeyStepRequest {
    let record = local.record();
    let operation = OperationId::parse("0f8fad5bd9cb469fa16570867728950e").unwrap();
    let step = KeyStep {
        cluster,
        change: KeyChange::Trust {
            key: Box::new(NewKey::Passkey { passkey }),
            members: vec![KeyMember {
                id: record.id(),
                public_key: record.private_key().public_key(),
            }],
            prior: None,
        },
        signer: device.public().into(),
        proposal: Some(ProposalRef {
            operation,
            index: 0,
        }),
    };
    let issued_at = Timestamp::now();
    let bundle = ProposalApproval {
        cluster,
        environment: Namespace::parse("app").unwrap(),
        operation,
        steps: vec![ProposalStep {
            index: 0,
            kind: StepKind::Key,
            digest: StepDigest::of(&Signed::unsigned(&step).unwrap().body),
        }],
        issued_at,
        expires_at: issued_at.plus(10 * 60 * 1000),
        signer: device.public().into(),
    };
    KeyStepRequest {
        step: Signed::proposed(&step, Signed::sign(&bundle, device).unwrap()).unwrap(),
    }
}

#[tokio::test]
async fn a_founder_trusts_a_passkey_only_for_its_own_cluster() {
    let (founder, _, dir) = participating();
    let sealing_key = SealingKey::load(&dir).unwrap().unwrap().public_key();
    let device = Signer::from_seed(&[11; 32]);
    founder
        .set_device(SetDeviceRequest::Approve {
            key: device.public().into(),
        })
        .await
        .unwrap();
    let passkey = Authenticator::new(7);
    let other_key = SealingKey::generate().public_key();

    let refused = founder
        .key_step(trust_passkey_step(
            &founder,
            &device,
            passkey.trusted().passkey,
            other_key,
        ))
        .await;
    assert!(
        matches!(
            refused,
            Err(LocalMachineError::KeyRefused(AuthorityRefusal::Mismatch {
                field: MismatchField::Cluster
            }))
        ),
        "{refused:?}"
    );
    assert_eq!(founder.record().passkeys(), []);

    let trusted = founder
        .key_step(trust_passkey_step(
            &founder,
            &device,
            passkey.trusted().passkey,
            sealing_key,
        ))
        .await
        .unwrap();

    assert_eq!(
        trusted,
        DeviceSet::Approved {
            code: passkey.trusted().passkey.code()
        }
    );
    assert_eq!(
        founder.record().passkeys(),
        [TrustedPasskey {
            approved_by: PasskeyApprover::Device {
                code: DeviceKey::from(device.public()).code()
            },
            ..passkey.trusted()
        }]
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn a_recipient_no_copy_seals_to_is_refused_and_never_counted_as_a_holder() {
    let (holder, _, dir) = participating();
    let device = Signer::from_seed(&[11; 32]);
    trust_device(&holder, &device).await;
    let sealing_key = SealingKey::load(&dir).unwrap().unwrap().public_key();

    let refused = wrap(
        &holder,
        device_declaration(
            &device,
            RecoveryRecipient::from_bytes([0; 32]),
            sealing_key,
            window(now(), now() + 600),
        ),
    )
    .await;

    assert!(
        matches!(
            refused,
            Err(LocalMachineError::Recovery(
                RecoveryError::LowOrderRecipient
            ))
        ),
        "{refused:?}"
    );
    let holders = holder
        .inspect(ployz_core::InspectRequest::default())
        .await
        .unwrap()
        .recovery_holders;
    assert_eq!(holders, Some(Vec::new()));
    let _ = std::fs::remove_dir_all(dir);
}
