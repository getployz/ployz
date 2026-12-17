use super::*;
use crate::{
    MachineId, Namespace, OperationId, ServiceName, TrashId,
    authority::{
        Ask, OwnSession, Reach, RemovalApproval, RemovalFacts, RemovalTerms, TrashAction,
        TrashApproval, TrashAsk, TrashFacts, TrashIntoApproval, TrashIntoAsk, TrashIntoTerms,
        TrashTerms,
        keys::Signer,
        removal, trash,
        trusted_key::tests::{Answer, Authenticator, HONEST},
        trusted_key::{PasskeyApprover, TrustedPasskey},
    },
};

const MINUTE: u64 = 60_000;
const ISSUED: u64 = 10 * MINUTE;

fn at(millis: u64) -> Timestamp {
    Timestamp::from_millis(millis).unwrap()
}

fn cluster() -> SealingPublicKey {
    SealingPublicKey::from_bytes([9; 32])
}

fn browser() -> Signer {
    Signer::from_seed(&[21; 32])
}

fn leaving() -> MachineId {
    MachineId::parse("1".repeat(32)).unwrap()
}

fn trusting(passkeys: &[&Authenticator]) -> TrustedKeys {
    TrustedKeys::new(
        [],
        passkeys.iter().map(|passkey| TrustedPasskey {
            passkey: passkey.passkey(),
            approved_by: PasskeyApprover::Server,
        }),
        [],
    )
}

fn clock(now: u64) -> SessionClock {
    SessionClock {
        cluster: cluster(),
        now: at(now),
        ended: Vec::new(),
        receipts: None,
    }
}

fn granted(passkey: &Authenticator, grant: &SessionGrant) -> Signed<SessionGrant> {
    let signed = Signed::unsigned(grant).unwrap();
    let assertion = passkey.answer(&Answer {
        challenge: &signed.challenge(),
        ..HONEST
    });
    signed.answered(assertion)
}

fn grant(passkey: &Authenticator) -> Signed<SessionGrant> {
    granted(
        passkey,
        &SessionGrant::drafted(&SessionTerms {
            cluster: cluster(),
            key: browser().public(),
            issued_at: at(ISSUED),
        }),
    )
}

fn removal_at(issued_at: u64) -> RemovalApproval {
    RemovalApproval::drafted(&RemovalTerms {
        cluster: cluster(),
        machine: leaving(),
        operation: OperationId::from_uuid("0F8FAD5B-D9CB-469F-A165-70867728950E").unwrap(),
        issued_at: at(issued_at),
        signer: SignerKey::Session(OwnSession::Session),
    })
}

fn removal(
    grant: Signed<SessionGrant>,
    issued_at: u64,
    trusted: &TrustedKeys,
    now: u64,
) -> Result<Approver, AuthorityRefusal> {
    let signed = Signed::in_session(&removal_at(issued_at), &browser(), grant).unwrap();
    removal::verify(
        &signed,
        leaving(),
        &RemovalFacts {
            trusted,
            cluster: Some(cluster()),
            now: at(now),
        },
    )
}

fn with_clock(trusted: TrustedKeys, now: u64) -> TrustedKeys {
    trusted.with_session_clock(clock(now))
}

#[test]
fn a_session_removes_a_server_as_the_passkey_that_granted_it() {
    let passkey = Authenticator::es256(4);
    let now = ISSUED + MINUTE;
    let by = removal(
        grant(&passkey),
        ISSUED + 30_000,
        &with_clock(trusting(&[&passkey]), now),
        now,
    )
    .unwrap();
    let Approver::Session(session) = by else {
        panic!("{by:?}")
    };
    assert_eq!(session.passkey, passkey.passkey().code());
}

#[test]
fn a_grant_is_refused_outside_its_window_on_the_servers_clock() {
    let passkey = Authenticator::es256(4);
    let expires = ISSUED + 15 * MINUTE;
    let ahead = granted(
        &passkey,
        &SessionGrant::drafted(&SessionTerms {
            cluster: cluster(),
            key: browser().public(),
            issued_at: at(ISSUED + 3 * MINUTE),
        }),
    );
    let long = granted(
        &passkey,
        &SessionGrant {
            expires_at: at(ISSUED + 16 * MINUTE),
            ..SessionGrant::drafted(&SessionTerms {
                cluster: cluster(),
                key: browser().public(),
                issued_at: at(ISSUED),
            })
        },
    );
    let mismatch = |field| Err(AuthorityRefusal::Mismatch { field });
    let cases = [
        (
            "one millisecond past its end",
            grant(&passkey),
            expires + 1,
            Err(AuthorityRefusal::Expired),
        ),
        ("at its end", grant(&passkey), expires, Ok(())),
        (
            "issued past the clock skew",
            ahead,
            ISSUED,
            Err(AuthorityRefusal::SessionNotStarted),
        ),
        (
            "issued ninety seconds ahead of the clock",
            grant(&passkey),
            ISSUED - 90_000,
            Err(AuthorityRefusal::SessionNotStarted),
        ),
        (
            "longer than fifteen minutes",
            long,
            ISSUED + MINUTE,
            mismatch(MismatchField::Lifetime),
        ),
    ];
    for (case, grant, now, expected) in cases {
        let trusted = with_clock(trusting(&[&passkey]), now);
        assert_eq!(
            removal(grant, ISSUED + 1, &trusted, ISSUED + 1).map(|_| ()),
            expected,
            "{case}"
        );
    }
}

#[test]
fn a_statement_signed_outside_its_sessions_window_is_refused() {
    let passkey = Authenticator::es256(4);
    let trusted = with_clock(trusting(&[&passkey]), ISSUED + MINUTE);
    for issued_at in [ISSUED - 1, ISSUED + 15 * MINUTE + 1] {
        assert_eq!(
            removal(grant(&passkey), issued_at, &trusted, ISSUED + MINUTE),
            Err(AuthorityRefusal::Mismatch {
                field: MismatchField::SessionTime
            }),
            "{issued_at}"
        );
    }
}

#[test]
fn a_grant_for_another_cluster_or_from_an_untrusted_passkey_signs_nothing() {
    let passkey = Authenticator::es256(4);
    let stranger = Authenticator::es256(5);
    let now = ISSUED + MINUTE;
    let elsewhere = granted(
        &passkey,
        &SessionGrant::drafted(&SessionTerms {
            cluster: SealingPublicKey::from_bytes([8; 32]),
            key: browser().public(),
            issued_at: at(ISSUED),
        }),
    );
    assert_eq!(
        removal(
            elsewhere,
            ISSUED,
            &with_clock(trusting(&[&passkey]), now),
            now
        ),
        Err(AuthorityRefusal::Mismatch {
            field: MismatchField::Cluster
        })
    );
    assert_eq!(
        removal(
            grant(&stranger),
            ISSUED,
            &with_clock(trusting(&[&passkey]), now),
            now
        ),
        Err(AuthorityRefusal::UnknownPasskey)
    );
    assert_eq!(
        removal(
            grant(&passkey),
            ISSUED,
            &with_clock(trusting(&[]), now),
            now
        ),
        Err(AuthorityRefusal::UnknownPasskey),
        "a removed passkey ends every session it granted"
    );
    assert_eq!(
        removal(grant(&passkey), ISSUED, &trusting(&[&passkey]), now),
        Err(AuthorityRefusal::SessionNotTaken)
    );
}

#[test]
fn a_grant_signed_by_anything_but_a_passkeys_own_answer_is_refused() {
    let passkey = Authenticator::es256(4);
    let now = ISSUED + MINUTE;
    let trusted = with_clock(trusting(&[&passkey]), now);
    let mut signed_too = grant(&passkey);
    signed_too.signatures.extend(
        Signed::sign(&removal_at(ISSUED), &browser())
            .unwrap()
            .signatures,
    );
    assert_eq!(
        removal(signed_too, ISSUED, &trusted, now),
        Err(AuthorityRefusal::Mismatch {
            field: MismatchField::Session
        })
    );
    let other_key = granted(
        &passkey,
        &SessionGrant::drafted(&SessionTerms {
            cluster: cluster(),
            key: Signer::from_seed(&[22; 32]).public(),
            issued_at: at(ISSUED),
        }),
    );
    assert_eq!(
        removal(other_key, ISSUED, &trusted, now),
        Err(AuthorityRefusal::UnknownKey {
            key: browser().public()
        }),
        "a grant vouches only for the key it names"
    );
}

#[test]
fn a_session_signs_every_spec_ask_and_nothing_of_lasting_authority() {
    let passkey = Authenticator::es256(4);
    let now = ISSUED + MINUTE;
    let trusted = with_clock(trusting(&[&passkey]), now);
    let signed = Signed::in_session(&removal_at(ISSUED), &browser(), grant(&passkey)).unwrap();
    let by = signed.approvers(&trusted).unwrap().remove(0);
    let (namespace, service) = (
        Namespace::parse("app").unwrap(),
        ServiceName::parse("web").unwrap(),
    );
    let version = |forgets, reaches_host| Ask::Version {
        namespace: &namespace,
        service: &service,
        forgets,
        reaches_host,
        reach: Reach::none(),
    };
    let signed_in_session = [
        version(false, false),
        version(false, true),
        version(true, false),
        Ask::Rule,
        Ask::Commit,
        Ask::Selected,
        Ask::Copy,
        Ask::Trash,
        Ask::MirrorStop,
        Ask::Confirmation,
        Ask::Retire,
        Ask::Removal,
        Ask::Login,
    ];
    for ask in signed_in_session {
        assert_eq!(trusted.covers(&by, ask), Ok(()), "{}", ask.what());
    }
    let lasting = [
        Ask::Key,
        Ask::Recovery,
        Ask::Join,
        Ask::PrivateAccess,
        Ask::Backups,
        Ask::Restore,
        Ask::TrashInto,
    ];
    for ask in lasting {
        assert_eq!(
            trusted.covers(&by, ask),
            Err(AuthorityRefusal::OutsideSession { what: ask.what() }),
        );
    }
}

#[test]
fn a_session_signed_trash_approval_passes_its_own_verifier() {
    let passkey = Authenticator::es256(4);
    let now = ISSUED + MINUTE;
    let trusted = with_clock(trusting(&[&passkey]), now);
    let id = TrashId::from_bytes([1; 16]);
    let approval = TrashApproval::drafted(&TrashTerms {
        cluster: cluster(),
        machine: leaving(),
        action: TrashAction::Empty,
        ids: vec![id],
        issued_at: at(ISSUED),
        signer: SignerKey::Session(OwnSession::Session),
    });
    let signed = Signed::in_session(&approval, &browser(), grant(&passkey)).unwrap();
    let facts = |trusted| TrashFacts {
        trusted,
        cluster: Some(cluster()),
        machine: leaving(),
        now: at(now),
    };
    let ask = TrashAsk::Empty {
        ids: &[id],
        bulk: false,
    };
    assert!(trash::verify(&signed, ask, &facts(&trusted)).is_ok());
    assert_eq!(
        trash::verify(&signed, ask, &facts(&trusting(&[&passkey]))).map(|_| ()),
        Err(AuthorityRefusal::SessionNotTaken),
        "a verifier that reads no session clock takes no session"
    );
}

#[test]
fn a_session_never_restores_the_trash_into_a_new_volume() {
    let passkey = Authenticator::es256(4);
    let now = ISSUED + MINUTE;
    let trusted = with_clock(trusting(&[&passkey]), now);
    let namespace = Namespace::parse("app").unwrap();
    let into = crate::DockerVolumeName::parse("app_vol-data2").unwrap();
    let birth = crate::VolumeBirth {
        namespace: namespace.clone(),
        name: "data2".to_owned(),
        made_at: at(ISSUED),
        nonce: crate::BirthNonce::from_bytes([3; 16]),
        adopts: None,
        first_on: None,
        restored: false,
    };
    let id = TrashId::from_bytes([1; 16]);
    let approval = TrashIntoApproval::drafted(&TrashIntoTerms {
        cluster: cluster(),
        machine: leaving(),
        id,
        namespace,
        into: into.clone(),
        birth: birth.clone(),
        issued_at: at(ISSUED),
        signer: SignerKey::Session(OwnSession::Session),
    });
    let signed = Signed::in_session(&approval, &browser(), grant(&passkey)).unwrap();
    assert_eq!(
        trash::verify_into(
            &signed,
            TrashIntoAsk {
                id,
                into: &into,
                birth: &birth,
            },
            &TrashFacts {
                trusted: &trusted,
                cluster: Some(cluster()),
                machine: leaving(),
                now: at(now),
            },
        ),
        Err(AuthorityRefusal::OutsideSession {
            what: Ask::TrashInto.what()
        }),
        "the new Volume may serve any Server of its Environment, so only a passkey's own prompt or a full CLI Device makes it"
    );
}

#[test]
fn what_a_session_signed_stands_after_it_only_by_a_witness_of_that_body() {
    use crate::{MachineSubnet, WaypostPublicKey, WireGuardPublicKey, authority::Member};
    let passkey = Authenticator::es256(4);
    let signed = Signed::in_session(&removal_at(ISSUED), &browser(), grant(&passkey)).unwrap();
    let other = Signed::in_session(&removal_at(ISSUED + 1), &browser(), grant(&passkey)).unwrap();
    let (live, late) = (ISSUED + MINUTE, ISSUED + 20 * MINUTE);
    let trusted = trusting(&[&passkey]);
    let seen = witness(&signed, &trusted, &clock(live)).unwrap();
    assert_eq!(Some(seen), SessionWitness::of(&signed));
    assert_eq!(
        witness(&signed, &trusted, &clock(late)),
        Err(AuthorityRefusal::Expired),
        "a Member witnesses nothing a lapsed session signed"
    );
    let key = Signer::from_seed(&[1; 32]);
    let issuer = Member {
        id: leaving(),
        public_key: WireGuardPublicKey([1; 32]),
        waypost_key: WaypostPublicKey(*key.public().as_bytes()),
        subnet: MachineSubnet::parse("10.210.1.0/24").unwrap(),
    };
    let installation = receipt::Installation {
        root: leaving(),
        network: "10.210.0.0/16".parse().unwrap(),
        cluster: cluster(),
    };
    let roster = ReceiptTrust {
        installation,
        issuers: vec![issuer.clone()],
    };
    let proof = |when| {
        receipt::issue(
            Receipted::Witness(seen),
            installation,
            &issuer,
            &key,
            at(when),
        )
        .map(Box::new)
    };
    let covers = |statement: &Signed<RemovalApproval>, clock: SessionClock| {
        let trusted = trusting(&[&passkey]).with_session_clock(clock);
        let by = statement.approvers(&trusted).unwrap().remove(0);
        trusted.covers(&by, Ask::Rule)
    };
    let carrying = |statement: &Signed<RemovalApproval>, when| {
        let mut carried = statement.clone();
        carried.witness = proof(when);
        carried
    };
    let receiving = |now| SessionClock {
        receipts: Some(roster.clone()),
        ..clock(now)
    };
    assert_eq!(
        covers(&signed, receiving(late)),
        Err(AuthorityRefusal::Expired)
    );
    assert_eq!(covers(&carrying(&signed, live), receiving(late)), Ok(()));
    assert_eq!(
        covers(&carrying(&other, live), receiving(late)),
        Err(AuthorityRefusal::Expired),
        "a witness vouches for the body it saw and nothing else the session signed"
    );
    assert_eq!(
        covers(&carrying(&signed, late), receiving(late)),
        Err(AuthorityRefusal::Expired),
        "a witness after the session vouches for nothing"
    );
    let mut moved = signed.clone();
    moved.admission = proof(live);
    assert_eq!(
        covers(&moved, receiving(late)),
        Err(AuthorityRefusal::Expired),
        "a statement reads only its own purpose's receipt"
    );
    let ended = SessionClock {
        ended: vec![GrantDigest::of(&grant(&passkey))],
        ..receiving(live)
    };
    assert_eq!(
        covers(&carrying(&signed, live), ended.clone()),
        Ok(()),
        "an End keeps what was seen before it"
    );
    assert_eq!(covers(&other, ended), Err(AuthorityRefusal::SessionEnded));
}

fn end(grant: &Signed<SessionGrant>, names: GrantDigest) -> Signed<EndSession> {
    Signed::in_session(
        &EndSession {
            grant: names,
            signer: OwnSession::Session,
        },
        &browser(),
        grant.clone(),
    )
    .unwrap()
}

#[test]
fn an_end_keeps_its_grant_refused_and_a_resend_or_a_late_one_changes_nothing() {
    let passkey = Authenticator::es256(4);
    let trusted = trusting(&[&passkey]);
    let held = grant(&passkey);
    let digest = GrantDigest::of(&held);
    let now = ISSUED + MINUTE;
    let kept = Ending::Keep {
        grant: digest,
        expires_at: at(ISSUED + 15 * MINUTE),
    };
    assert_eq!(
        verify_end(&end(&held, digest), &trusted, &clock(now)),
        Ok(kept)
    );
    let ended = SessionClock {
        ended: vec![digest],
        ..clock(now)
    };
    assert_eq!(
        verify_end(&end(&held, digest), &trusted, &ended),
        Ok(kept),
        "a resend answers as the first did"
    );
    assert_eq!(
        verify_end(&end(&held, digest), &trusted, &clock(ISSUED + 16 * MINUTE)),
        Ok(Ending::Over)
    );
    assert_eq!(
        removal(held, ISSUED, &trusted.with_session_clock(ended), now),
        Err(AuthorityRefusal::SessionEnded)
    );
}

#[test]
fn an_end_ends_only_the_session_whose_key_signed_it() {
    let passkey = Authenticator::es256(4);
    let trusted = trusting(&[&passkey]);
    let held = grant(&passkey);
    let other = granted(
        &passkey,
        &SessionGrant::drafted(&SessionTerms {
            cluster: cluster(),
            key: browser().public(),
            issued_at: at(ISSUED + 1),
        }),
    );
    assert_eq!(
        verify_end(
            &end(&held, GrantDigest::of(&other)),
            &trusted,
            &clock(ISSUED)
        ),
        Err(AuthorityRefusal::Mismatch {
            field: MismatchField::Session
        })
    );
    let mut unsigned = end(&held, GrantDigest::of(&held));
    unsigned.signatures.clear();
    assert!(verify_end(&unsigned, &trusted, &clock(ISSUED)).is_err());
}
