use super::*;
use crate::{
    DeviceKey,
    authority::{
        GrantDigest, SessionClock, SessionGrant, SessionTerms,
        keys::{OwnPrompt, OwnSession, Signer},
        scope::{CapSet, Grant, GrantKind, KeyPlaces, KeyScope, TrustedGrant},
        trusted_key::tests::{Answer, Authenticator, HONEST},
        trusted_key::{PasskeyApprover, TrustedPasskey},
    },
};

const MINUTE: u64 = 60_000;
const ISSUED: u64 = 10 * MINUTE;

fn device() -> Signer {
    Signer::from_seed(&[7; 32])
}

fn browser() -> Signer {
    Signer::from_seed(&[21; 32])
}

fn cluster() -> SealingPublicKey {
    SealingPublicKey::from_bytes([9; 32])
}

fn host(name: &str) -> IngressHost {
    IngressHost::parse(name).unwrap()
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

fn approval(hostname: &str, signer: SignerKey, issued_at: u64) -> LoginApproval {
    LoginApproval::drafted(&LoginTerms {
        cluster: cluster(),
        hostname: host(hostname),
        nonce: LoginNonce::from_bytes([5; 16]),
        issued_at: at(issued_at),
        signer,
    })
}

fn by_device(hostname: &str) -> Signed<LoginApproval> {
    let signer = SignerKey::Device(device().public().into());
    Signed::sign(&approval(hostname, signer, ISSUED), &device()).unwrap()
}

fn by_passkey(passkey: &Authenticator, hostname: &str) -> Signed<LoginApproval> {
    let signed = Signed::unsigned(&approval(
        hostname,
        SignerKey::Passkey(OwnPrompt::Passkey),
        ISSUED,
    ))
    .unwrap();
    let assertion = passkey.answer(&Answer {
        challenge: &signed.challenge(),
        ..HONEST
    });
    signed.answered(assertion)
}

fn facts<'a>(trusted: &'a TrustedKeys, hostname: &'a IngressHost) -> LoginFacts<'a> {
    LoginFacts {
        trusted,
        cluster: Some(cluster()),
        hostname,
        now: at(ISSUED + 30_000),
    }
}

#[test]
fn a_passkey_or_device_signs_in_to_the_domain_it_names() {
    let passkey = Authenticator::es256(4);
    let trusted = trusted(&passkey);
    let grafana = host("grafana.acme.com");
    let signed_in = verify(
        &by_passkey(&passkey, "grafana.acme.com"),
        &facts(&trusted, &grafana),
    );
    assert_eq!(
        signed_in.map(|accepted| accepted.by),
        Ok(Approver::Passkey(passkey.passkey().code()))
    );
    let by_device = verify(&by_device("grafana.acme.com"), &facts(&trusted, &grafana)).unwrap();
    assert_eq!(by_device.by, Approver::Signing(device().public()));
    assert_eq!(by_device.nonce, LoginNonce::from_bytes([5; 16]));
    assert_eq!(by_device.expires_at, at(ISSUED + LOGIN_LIFETIME_MILLIS));
}

#[test]
fn a_sign_in_opens_no_other_domain_and_none_in_another_cluster() {
    let passkey = Authenticator::es256(4);
    let trusted = trusted(&passkey);
    let adminer = host("adminer.acme.com");
    assert_eq!(
        verify(
            &by_passkey(&passkey, "grafana.acme.com"),
            &facts(&trusted, &adminer)
        ),
        Err(AuthorityRefusal::Mismatch {
            field: MismatchField::Hostname
        })
    );
    let grafana = host("grafana.acme.com");
    let elsewhere = LoginFacts {
        cluster: Some(SealingPublicKey::from_bytes([8; 32])),
        ..facts(&trusted, &grafana)
    };
    assert_eq!(
        verify(&by_device("grafana.acme.com"), &elsewhere),
        Err(AuthorityRefusal::Mismatch {
            field: MismatchField::Cluster
        })
    );
}

#[test]
fn a_sign_in_lasts_two_minutes_and_comes_only_from_a_trusted_key() {
    let passkey = Authenticator::es256(4);
    let trusted = trusted(&passkey);
    let grafana = host("grafana.acme.com");
    let late = LoginFacts {
        now: at(ISSUED + LOGIN_LIFETIME_MILLIS + 3 * MINUTE),
        ..facts(&trusted, &grafana)
    };
    assert_eq!(
        verify(&by_device("grafana.acme.com"), &late),
        Err(AuthorityRefusal::Expired)
    );
    let mut long = approval(
        "grafana.acme.com",
        SignerKey::Device(device().public().into()),
        ISSUED,
    );
    long.expires_at = at(ISSUED + 15 * MINUTE);
    assert_eq!(
        verify(
            &Signed::sign(&long, &device()).unwrap(),
            &facts(&trusted, &grafana)
        ),
        Err(AuthorityRefusal::Mismatch {
            field: MismatchField::Lifetime
        })
    );
    let stranger = Authenticator::es256(5);
    assert_eq!(
        verify(
            &by_passkey(&stranger, "grafana.acme.com"),
            &facts(&trusted, &grafana)
        ),
        Err(AuthorityRefusal::UnknownPasskey)
    );
}

#[test]
fn a_ci_key_never_signs_in() {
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
    let signed = Signed::sign(
        &approval(
            "grafana.acme.com",
            SignerKey::Device(ci.public().into()),
            ISSUED,
        ),
        &ci,
    )
    .unwrap();
    let grafana = host("grafana.acme.com");
    assert!(matches!(
        verify(&signed, &facts(&trusted, &grafana)),
        Err(AuthorityRefusal::OutOfScope { .. } | AuthorityRefusal::Unscoped { .. })
    ));
}

fn grant(passkey: &Authenticator) -> Signed<SessionGrant> {
    let signed = Signed::unsigned(&SessionGrant::drafted(&SessionTerms {
        cluster: cluster(),
        key: browser().public(),
        issued_at: at(ISSUED),
    }))
    .unwrap();
    let assertion = passkey.answer(&Answer {
        challenge: &signed.challenge(),
        ..HONEST
    });
    signed.answered(assertion)
}

#[test]
fn a_live_session_signs_in_as_its_passkey_and_an_ended_one_does_not() {
    let passkey = Authenticator::es256(4);
    let session = grant(&passkey);
    let digest = GrantDigest::of(&session);
    let signed = Signed::in_session(
        &approval(
            "grafana.acme.com",
            SignerKey::Session(OwnSession::Session),
            ISSUED + MINUTE,
        ),
        &browser(),
        session,
    )
    .unwrap();
    let grafana = host("grafana.acme.com");
    let now = ISSUED + 2 * MINUTE;
    let clocked = |ended: Vec<GrantDigest>| {
        trusted(&passkey).with_session_clock(SessionClock {
            cluster: cluster(),
            now: at(now),
            ended,
            witnessed: Vec::new(),
        })
    };
    let live = clocked(Vec::new());
    let accepted = verify(
        &signed,
        &LoginFacts {
            now: at(now),
            ..facts(&live, &grafana)
        },
    )
    .unwrap();
    let Approver::Session(held) = accepted.by else {
        panic!("{:?}", accepted.by)
    };
    assert_eq!(held.passkey, passkey.passkey().code());
    let ended = clocked(vec![digest]);
    assert_eq!(
        verify(
            &signed,
            &LoginFacts {
                now: at(now),
                ..facts(&ended, &grafana)
            }
        ),
        Err(AuthorityRefusal::SessionEnded)
    );
}
