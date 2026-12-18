use super::*;
use crate::{
    MachineSubnet, Namespace, OperationId, ServiceName, WaypostPublicKey, WireGuardPublicKey,
    authority::{
        AuthorityRefusal, GrantDigest, OwnSession, PayloadDigest, ProposalApproval, ProposalRef,
        ProposalStep, ServiceVersion, SessionClock, SessionGrant, SessionTerms, Signed, SignerKey,
        StepDigest, StepKind, TrustedKeys,
        trusted_key::tests::{Answer, Authenticator, HONEST},
        trusted_key::{PasskeyApprover, TrustedPasskey},
        version,
    },
};

const MINUTE: u64 = 60_000;
const ISSUED: u64 = 10 * MINUTE;
const LIVE: u64 = ISSUED + MINUTE;
const LATE: u64 = ISSUED + 20 * MINUTE;

fn at(millis: u64) -> Timestamp {
    Timestamp::from_millis(millis).unwrap()
}

fn cluster() -> SealingPublicKey {
    SealingPublicKey::from_bytes([9; 32])
}

fn installation() -> Installation {
    Installation {
        root: MachineId::parse("a".repeat(32)).unwrap(),
        network: "10.210.0.0/16".parse().unwrap(),
        cluster: cluster(),
    }
}

fn server(seed: u8) -> (Member, Signer) {
    let signer = Signer::from_seed(&[seed; 32]);
    let member = Member {
        id: MachineId::parse(format!("{seed:02x}").repeat(16)).unwrap(),
        public_key: WireGuardPublicKey([seed; 32]),
        waypost_key: WaypostPublicKey(*signer.public().as_bytes()),
        subnet: MachineSubnet::parse(format!("10.210.{seed}.0/24")).unwrap(),
    };
    (member, signer)
}

fn trust(issuers: Vec<Member>) -> ReceiptTrust {
    ReceiptTrust {
        installation: installation(),
        issuers,
    }
}

fn browser() -> Signer {
    Signer::from_seed(&[21; 32])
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

fn trusted(passkey: &Authenticator, now: u64, receipts: Option<ReceiptTrust>) -> TrustedKeys {
    TrustedKeys::new(
        [],
        [TrustedPasskey {
            passkey: passkey.passkey(),
            approved_by: PasskeyApprover::Server,
        }],
        [],
    )
    .with_session_clock(SessionClock {
        cluster: cluster(),
        now: at(now),
        ended: Vec::new(),
        receipts,
    })
}

fn operation() -> OperationId {
    OperationId::parse("0f8fad5bd9cb469fa16570867728950e").unwrap()
}

fn version_body(service: &str, place: Option<u32>) -> ServiceVersion {
    ServiceVersion {
        cluster: cluster(),
        namespace: Namespace::parse("app").unwrap(),
        service: ServiceName::parse(service).unwrap(),
        digest: PayloadDigest::from_bytes([7; 32]),
        signed_at: at(LIVE),
        signer: SignerKey::Session(OwnSession::Session),
        proposal: place.map(|index| ProposalRef {
            operation: operation(),
            index,
        }),
        forget_older: false,
        parent: None,
        from: None,
    }
}

/// A session-signed bundle of two versions, and its two unsigned steps.
fn bundle(passkey: &Authenticator) -> (Signed<ProposalApproval>, [Signed<ServiceVersion>; 2]) {
    let bodies = [version_body("web", Some(0)), version_body("db", Some(1))];
    let steps = bodies
        .iter()
        .enumerate()
        .map(|(index, body)| ProposalStep {
            index: u32::try_from(index).unwrap(),
            kind: StepKind::Version,
            digest: StepDigest::of(&canonical::to_canonical(body).unwrap()),
        })
        .collect();
    let plan = ProposalApproval {
        cluster: cluster(),
        environment: Namespace::parse("app").unwrap(),
        operation: operation(),
        steps,
        issued_at: at(LIVE),
        expires_at: at(LIVE + 5 * MINUTE),
        signer: SignerKey::Session(OwnSession::Session),
    };
    let bundle = Signed::in_session(&plan, &browser(), grant(passkey)).unwrap();
    let [web, db] = bodies;
    (
        bundle.clone(),
        [
            Signed::proposed(&web, bundle.clone()).unwrap(),
            Signed::proposed(&db, bundle).unwrap(),
        ],
    )
}

fn witness_of<T>(signed: &Signed<T>) -> Receipted {
    Receipted::Witness(SessionWitness::of(signed).unwrap())
}

fn admission_of(version: &Signed<ServiceVersion>) -> Receipted {
    Receipted::Admission {
        witness: SessionWitness::of(version).unwrap(),
        version: VersionBodyDigest::of_body(&version.body),
    }
}

fn opens(version: &Signed<ServiceVersion>, trusted: &TrustedKeys) -> Result<(), AuthorityRefusal> {
    version::open_root(version, trusted, cluster()).map(|_| ())
}

#[test]
fn a_receipt_verifies_for_its_issuer_purpose_and_subject_only() {
    let passkey = Authenticator::es256(4);
    let (issuer, signer) = server(1);
    let (other, _) = server(2);
    let direct =
        Signed::in_session(&version_body("web", None), &browser(), grant(&passkey)).unwrap();
    let witnessed = witness_of(&direct);
    let admitted = admission_of(&direct);
    let proof = issue(witnessed, installation(), &issuer, &signer, at(LIVE)).unwrap();
    let both = trust(vec![other.clone(), issuer.clone()]);

    assert_eq!(verify(&proof, witnessed, &both), Some(at(LIVE)));
    assert_eq!(proof.claimed_at(), Some(at(LIVE)));
    assert_eq!(
        verify(&proof, admitted, &both),
        None,
        "a witness never reads as an admission"
    );
    let admission = issue(admitted, installation(), &issuer, &signer, at(LIVE)).unwrap();
    assert_eq!(verify(&admission, admitted, &both), Some(at(LIVE)));
    assert_eq!(
        verify(&admission, witnessed, &both),
        None,
        "an admission never reads as a witness"
    );
    assert_eq!(
        verify(&proof, witnessed, &trust(vec![other.clone()])),
        None,
        "an issuer the receiver no longer trusts proves nothing, even offline-signed"
    );
    assert_eq!(
        verify(
            &proof,
            witnessed,
            &trust(vec![issuer.clone(), issuer.clone()])
        ),
        None,
        "an ambiguous hint fails"
    );
    for installation in [
        Installation {
            root: other.id,
            ..installation()
        },
        Installation {
            network: "10.211.0.0/16".parse().unwrap(),
            ..installation()
        },
        Installation {
            cluster: SealingPublicKey::from_bytes([8; 32]),
            ..installation()
        },
    ] {
        let elsewhere = ReceiptTrust {
            installation,
            issuers: vec![issuer.clone()],
        };
        assert_eq!(verify(&proof, witnessed, &elsewhere), None);
    }
    let mut rebound = issuer;
    rebound.subnet = other.subnet;
    assert_eq!(
        verify(&proof, witnessed, &trust(vec![rebound])),
        None,
        "the receipt binds the issuer's whole membership, not only its key"
    );
    assert_eq!(
        issue(witnessed, installation(), &other, &signer, at(LIVE)),
        None,
        "a Server issues only as the Member its key is"
    );
}

#[test]
fn an_altered_or_malformed_receipt_proves_nothing() {
    let passkey = Authenticator::es256(4);
    let (issuer, signer) = server(1);
    let direct =
        Signed::in_session(&version_body("web", None), &browser(), grant(&passkey)).unwrap();
    let witnessed = witness_of(&direct);
    let proof = issue(witnessed, installation(), &issuer, &signer, at(LIVE)).unwrap();
    let trust = trust(vec![issuer]);
    for byte in [0, 24, 31, 32, 95] {
        let mut bytes = *proof.as_bytes();
        *bytes.get_mut(byte).unwrap() ^= 1;
        assert_eq!(
            verify(&ReceiptProof::from_bytes(bytes), witnessed, &trust),
            None,
            "byte {byte}"
        );
    }
    let hex = proof.to_string();
    assert_eq!(hex.len(), 192);
    assert_eq!(ReceiptProof::parse(&hex), Ok(proof));
    for malformed in [&hex[2..], &format!("{hex}00"), &hex.to_uppercase(), ""] {
        assert!(ReceiptProof::parse(malformed).is_err(), "{malformed}");
    }
    let json = serde_json::to_value(&direct).unwrap();
    assert!(
        json.get("witness").is_none() && json.get("admission").is_none(),
        "an envelope without receipts keeps its old shape"
    );
}

#[test]
fn a_lapsed_session_stands_only_by_a_receipt_for_that_exact_statement() {
    let passkey = Authenticator::es256(4);
    let (issuer, signer) = server(1);
    let direct =
        Signed::in_session(&version_body("web", None), &browser(), grant(&passkey)).unwrap();
    let mut admitted = direct.clone();
    admitted.admission = issue(
        admission_of(&direct),
        installation(),
        &issuer,
        &signer,
        at(LIVE),
    )
    .map(Box::new);
    let roster = Some(trust(vec![issuer.clone()]));

    assert_eq!(opens(&direct, &trusted(&passkey, LIVE, None)), Ok(()));
    assert_eq!(
        opens(&direct, &trusted(&passkey, LATE, roster.clone())),
        Err(AuthorityRefusal::Expired),
        "an omitted receipt opens nothing after the session"
    );
    assert_eq!(
        opens(&admitted, &trusted(&passkey, LATE, roster.clone())),
        Ok(()),
        "the issuer may be offline: the receiver checks the proof against its own roster"
    );
    assert_eq!(
        opens(&admitted, &trusted(&passkey, LATE, Some(trust(Vec::new())))),
        Err(AuthorityRefusal::Expired),
        "a removed issuer's receipt is refused"
    );
    assert_eq!(
        opens(&admitted, &trusted(&passkey, LATE, None)),
        Err(AuthorityRefusal::Expired)
    );
    let mut swapped = direct.clone();
    swapped.witness = admitted.admission.clone();
    assert_eq!(
        opens(&swapped, &trusted(&passkey, LATE, roster.clone())),
        Err(AuthorityRefusal::Expired),
        "a version reads only its admission sidecar"
    );
    let mut witnessed = direct.clone();
    witnessed.witness = issue(
        witness_of(&direct),
        installation(),
        &issuer,
        &signer,
        at(LIVE),
    )
    .map(Box::new);
    assert_eq!(
        opens(&witnessed, &trusted(&passkey, LATE, roster.clone())),
        Err(AuthorityRefusal::Expired),
        "witnessing a version never admits it"
    );
    let mut backdated = direct.clone();
    backdated.admission = issue(
        admission_of(&direct),
        installation(),
        &issuer,
        &signer,
        at(LATE),
    )
    .map(Box::new);
    assert_eq!(
        opens(&backdated, &trusted(&passkey, LATE, roster.clone())),
        Err(AuthorityRefusal::Expired),
        "a receipt from after the session vouches for nothing"
    );
    let ended = TrustedKeys::new(
        [],
        [TrustedPasskey {
            passkey: passkey.passkey(),
            approved_by: PasskeyApprover::Server,
        }],
        [],
    )
    .with_session_clock(SessionClock {
        cluster: cluster(),
        now: at(LIVE + MINUTE),
        ended: vec![GrantDigest::of(&grant(&passkey))],
        receipts: roster,
    });
    assert_eq!(
        opens(&admitted, &ended),
        Ok(()),
        "an End keeps what was admitted before it"
    );
    assert_eq!(opens(&direct, &ended), Err(AuthorityRefusal::SessionEnded));
}

#[test]
fn a_bundle_witness_or_a_sibling_admission_admits_no_other_version() {
    let passkey = Authenticator::es256(4);
    let (issuer, signer) = server(1);
    let (mut signed_bundle, [web, db]) = bundle(&passkey);
    let roster = Some(trust(vec![issuer.clone()]));
    let late = trusted(&passkey, LATE, roster);
    assert_eq!(opens(&web, &trusted(&passkey, LIVE, None)), Ok(()));
    assert_eq!(opens(&web, &late), Err(AuthorityRefusal::Expired));

    signed_bundle.witness = issue(
        witness_of(&signed_bundle),
        installation(),
        &issuer,
        &signer,
        at(LIVE),
    )
    .map(Box::new);
    let mut web_under_witness = web.clone();
    web_under_witness.proposal = Some(Box::new(signed_bundle));
    assert_eq!(
        opens(&web_under_witness, &late),
        Err(AuthorityRefusal::Expired),
        "witnessing a bundle never admits its versions"
    );

    let receipt = issue(
        admission_of(&web),
        installation(),
        &issuer,
        &signer,
        at(LIVE),
    );
    let mut web_admitted = web;
    web_admitted.admission = receipt.map(Box::new);
    assert_eq!(opens(&web_admitted, &late), Ok(()));
    let mut db_borrowing = db;
    db_borrowing.admission = receipt.map(Box::new);
    assert_eq!(
        opens(&db_borrowing, &late),
        Err(AuthorityRefusal::Expired),
        "an admission of one step never admits its sibling"
    );
}
