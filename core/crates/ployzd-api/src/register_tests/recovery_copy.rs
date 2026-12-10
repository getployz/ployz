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
    RecoverWithCopyRequest, RecoveryRecipient, SealedSealingKey, SealingPublicKey,
    SetDeviceRequest, WireGuardPublicKey, WrapRecoveryCopyRequest, hpke_suite, recovery_copy,
    separation,
};
use sha2::{Digest as _, Sha256};

use super::harness::participating;
use super::recovery::awaiting;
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

async fn trust_device(local: &LocalMachine, device: &Signer) {
    local
        .set_device(SetDeviceRequest::Approve {
            key: device.public().into(),
        })
        .await
        .unwrap();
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

async fn trust(local: &LocalMachine, passkey: &Authenticator) {
    let trusted = passkey.trusted();
    local
        .owner()
        .mutate(move |store| store.approve_passkey(trusted).unwrap())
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
    let (holder, _, _, dir, server) = participating().await;
    let passkey = Authenticator::new(7);
    trust(&holder, &passkey).await;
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
    server.abort();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn wrap_refuses_an_untrusted_passkey_another_key_another_passkey_and_a_bad_window() {
    let (holder, _, _, dir, server) = participating().await;
    let passkey = Authenticator::new(7);
    trust(&holder, &passkey).await;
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
    server.abort();
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test]
async fn wrap_refuses_a_declaration_older_than_the_newest_the_server_kept() {
    let (holder, _, _, dir, server) = participating().await;
    let passkey = Authenticator::new(7);
    trust(&holder, &passkey).await;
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
    server.abort();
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

async fn recover(
    local: &LocalMachine,
    statement: Signed<Recover>,
    sealed: SealedSealingKey,
) -> Result<SealingPublicKey, LocalMachineError> {
    local
        .recover_with_copy(RecoverWithCopyRequest { statement, sealed })
        .await
        .map(|recovered| recovered.public_key)
}

#[tokio::test]
async fn recover_keeps_the_handed_key_only_for_its_machine_wireguard_key_and_sealing_key() {
    let key = SealingKey::generate();
    let sealing_key = key.public_key();
    let (founder, replicated, dir, server) = awaiting(sealing_key, None).await;
    let passkey = Authenticator::new(7);
    trust(&founder, &passkey).await;
    let stranger = Authenticator::new(9);
    let record = founder.record();
    let (machine, wireguard) = (record.id(), record.private_key().public_key());
    let handed = recovery_copy::hand_off(key.secret(), &sealing_key, &wireguard).unwrap();
    let other_key = SealingKey::generate().public_key();

    let refused = [
        (
            stranger.answer(&statement(machine, wireguard, sealing_key)),
            AuthorityRefusal::UnknownPasskey,
        ),
        (
            passkey.answer(&statement(MachineId::random(), wireguard, sealing_key)),
            AuthorityRefusal::Mismatch {
                field: MismatchField::ThisMachine,
            },
        ),
        (
            passkey.answer(&statement(
                machine,
                WireGuardPublicKey([5; 32]),
                sealing_key,
            )),
            AuthorityRefusal::Mismatch {
                field: MismatchField::SealingRecipient,
            },
        ),
        (
            passkey.answer(&statement(machine, wireguard, other_key)),
            AuthorityRefusal::Mismatch {
                field: MismatchField::Cluster,
            },
        ),
    ];
    for (statement, expected) in refused {
        assert_eq!(
            refusal(recover(&founder, statement, handed.clone()).await),
            expected
        );
    }
    let device = Signer::from_seed(&[11; 32]);
    trust_device(&founder, &device).await;
    let another = SealingKey::generate();
    let forged = recovery_copy::hand_off(another.secret(), &sealing_key, &wireguard).unwrap();
    let unopenable = recover(
        &founder,
        Signed::sign(&statement(machine, wireguard, sealing_key), &device).unwrap(),
        forged,
    )
    .await;
    assert!(
        matches!(
            unopenable,
            Err(LocalMachineError::Recovery(RecoveryError::HandOffUnopenable(awaited))) if awaited == sealing_key
        ),
        "{unopenable:?}"
    );
    assert_eq!(SealingKey::load(&dir).unwrap(), None);

    let recovered = recover(
        &founder,
        passkey.answer(&statement(machine, wireguard, sealing_key)),
        handed,
    )
    .await
    .unwrap();

    assert_eq!(recovered, sealing_key);
    assert_eq!(SealingKey::load(&dir).unwrap(), Some(key));
    assert_eq!(
        replicated.sealing_public_key().await.unwrap(),
        Some(sealing_key)
    );
    server.abort();
    let _ = std::fs::remove_dir_all(dir);
}

fn trust_passkey_step(
    local: &LocalMachine,
    device: &Signer,
    passkey: &Authenticator,
    cluster: SealingPublicKey,
) -> KeyStepRequest {
    let record = local.record();
    let operation = OperationId::parse("0f8fad5bd9cb469fa16570867728950e").unwrap();
    let step = KeyStep {
        cluster,
        change: KeyChange::Trust {
            key: Box::new(NewKey::Passkey {
                passkey: passkey.trusted().passkey,
            }),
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
async fn a_founder_awaiting_recovery_trusts_a_passkey_a_device_approves_for_the_awaited_key() {
    let sealing_key = SealingKey::generate().public_key();
    let (founder, _, dir, server) = awaiting(sealing_key, None).await;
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
        .key_step(trust_passkey_step(&founder, &device, &passkey, other_key))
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
        .key_step(trust_passkey_step(&founder, &device, &passkey, sealing_key))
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
    assert_eq!(SealingKey::load(&dir).unwrap(), None);
    server.abort();
    let _ = std::fs::remove_dir_all(dir);
}
