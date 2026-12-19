use super::*;
use crate::OperationId;
use crate::authority::{
    ProposalApproval, ProposalStep, Signer, StepDigest,
    trusted_key::tests::{Answer, Authenticator, HONEST},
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

fn here() -> KeyMember {
    KeyMember {
        id: MachineId::parse("a".repeat(32)).unwrap(),
        public_key: WireGuardPublicKey([7; 32]),
    }
}

fn operation() -> OperationId {
    OperationId::parse("0f8fad5bd9cb469fa16570867728950e").unwrap()
}

fn trust(members: Vec<KeyMember>, signer: SignerKey) -> KeyStep {
    KeyStep {
        cluster: cluster(),
        change: KeyChange::Trust {
            key: Box::new(NewKey::Device {
                key: DeviceKey::from_bytes([3; 32]),
            }),
            members,
            prior: None,
        },
        signer,
        proposal: None,
    }
}

fn removal(signer: SignerKey) -> KeyStep {
    KeyStep {
        cluster: cluster(),
        change: KeyChange::Remove {
            key: KeyRef::Signing {
                key: DeviceKey::from_bytes([3; 32]),
            },
        },
        signer,
        proposal: None,
    }
}

fn by_device() -> SignerKey {
    SignerKey::Device(device().public().into())
}

/// `step` as step 0 of a bundle signed by `sign`, which names `signer`.
fn bundled(
    mut step: KeyStep,
    signer: SignerKey,
    sign: impl FnOnce(&ProposalApproval) -> Signed<ProposalApproval>,
) -> Signed<KeyStep> {
    step.proposal = Some(ProposalRef {
        operation: operation(),
        index: 0,
    });
    let unsigned = Signed::unsigned(&step).unwrap();
    let plan = ProposalApproval {
        cluster: cluster(),
        environment: Namespace::parse("app").unwrap(),
        operation: operation(),
        steps: vec![ProposalStep {
            index: 0,
            kind: StepKind::Key,
            digest: StepDigest::of(&unsigned.body),
        }],
        issued_at: at(ISSUED),
        expires_at: at(ISSUED + WINDOW),
        signer,
    };
    Signed::proposed(&step, sign(&plan)).unwrap()
}

fn device_bundle(step: KeyStep) -> Signed<KeyStep> {
    bundled(step, by_device(), |plan| {
        Signed::sign(plan, &device()).unwrap()
    })
}

fn trusted() -> TrustedKeys {
    TrustedKeys::new(vec![device().public().into()], Vec::new(), [])
}

fn facts(trusted: &TrustedKeys, now: u64) -> KeyFacts<'_> {
    KeyFacts {
        trusted,
        cluster: Some(cluster()),
        member: here(),
        now: at(now),
    }
}

#[test]
fn a_trust_applies_only_inside_its_bundles_window() {
    let step = device_bundle(trust(vec![here()], by_device()));
    let trusted = trusted();
    assert!(verify(&step, &facts(&trusted, ISSUED + 60_000)).is_ok());
    assert_eq!(
        verify(&step, &facts(&trusted, ISSUED + 18 * 60 * 1000)).unwrap_err(),
        AuthorityRefusal::Expired
    );
}

#[test]
fn a_browser_or_visitor_key_lives_no_longer_than_its_kind_allows_past_the_bundle() {
    const MINUTE: u64 = 60 * 1000;
    let browser = ClientAccess::Browser {
        scope: ClientScope::Operator,
    };
    let cases = [
        (browser, ISSUED + 15 * MINUTE, ISSUED + MINUTE, Ok(())),
        (
            browser,
            ISSUED + 15 * MINUTE + 1,
            ISSUED + MINUTE,
            Err(AuthorityRefusal::Mismatch {
                field: MismatchField::Lifetime,
            }),
        ),
        (
            browser,
            ISSUED + 15 * MINUTE,
            ISSUED - MINUTE,
            Err(AuthorityRefusal::Mismatch {
                field: MismatchField::Lifetime,
            }),
        ),
        (
            browser,
            ISSUED,
            ISSUED,
            Err(AuthorityRefusal::Mismatch {
                field: MismatchField::Lifetime,
            }),
        ),
        (
            browser,
            ISSUED + MINUTE,
            ISSUED + 2 * MINUTE,
            Err(AuthorityRefusal::Expired),
        ),
        (
            ClientAccess::Visitor,
            ISSUED + 30 * 24 * 60 * MINUTE,
            ISSUED + MINUTE,
            Ok(()),
        ),
        (
            ClientAccess::Visitor,
            ISSUED + 30 * 24 * 60 * MINUTE + 1,
            ISSUED + MINUTE,
            Err(AuthorityRefusal::Mismatch {
                field: MismatchField::Lifetime,
            }),
        ),
    ];
    let trusted = trusted();
    for (access, expires_at, now, expected) in cases {
        let mut step = trust(vec![here()], by_device());
        step.change = KeyChange::Trust {
            key: Box::new(NewKey::Client {
                key: ClientKey::from_bytes([4; 32]),
                access,
                expires_at: at(expires_at),
            }),
            members: vec![here()],
            prior: None,
        };
        let verified = verify(&device_bundle(step), &facts(&trusted, now)).map(|_| ());
        assert_eq!(verified, expected, "{access:?} until {expires_at} at {now}");
    }
}

#[test]
fn a_trust_signed_alone_is_refused_since_it_has_no_window() {
    let alone = Signed::sign(&trust(vec![here()], by_device()), &device()).unwrap();
    assert_eq!(
        verify(&alone, &facts(&trusted(), ISSUED)).unwrap_err(),
        AuthorityRefusal::Mismatch {
            field: MismatchField::Proposal
        }
    );
}

#[test]
fn a_trust_lands_only_on_a_member_it_names() {
    let reset = KeyMember {
        public_key: WireGuardPublicKey([8; 32]),
        ..here()
    };
    let step = device_bundle(trust(vec![reset], by_device()));
    assert_eq!(
        verify(&step, &facts(&trusted(), ISSUED)).unwrap_err(),
        AuthorityRefusal::Mismatch {
            field: MismatchField::ThisMachine
        }
    );
}

#[test]
fn a_removal_stands_after_its_window_alone_or_in_a_bundle() {
    let late = ISSUED + 60 * 60 * 1000;
    let trusted = trusted();
    let alone = Signed::sign(&removal(by_device()), &device()).unwrap();
    assert!(verify(&alone, &facts(&trusted, late)).is_ok());
    let step = device_bundle(removal(by_device()));
    assert!(verify(&step, &facts(&trusted, late)).is_ok());
}

#[test]
fn a_passkey_tap_on_a_bundle_trusts_a_key() {
    let authenticator = Authenticator::eddsa([9; 32]);
    let trusted = TrustedKeys::new(
        Vec::new(),
        vec![crate::authority::TrustedPasskey {
            passkey: authenticator.passkey(),
            approved_by: crate::authority::PasskeyApprover::Server,
        }],
        [],
    );
    let passkey = SignerKey::Passkey(crate::authority::OwnPrompt::Passkey);
    let step = bundled(trust(vec![here()], passkey), passkey, |plan| {
        let unsigned = Signed::unsigned(plan).unwrap();
        let challenge = unsigned.challenge();
        unsigned.answered(authenticator.answer(&Answer {
            challenge: &challenge,
            ..HONEST
        }))
    });
    let (_, by) = verify(&step, &facts(&trusted, ISSUED)).unwrap();
    assert_eq!(by, Approver::Passkey(authenticator.passkey().code()));
}

#[test]
fn a_key_step_for_another_cluster_is_refused() {
    let mut other = removal(by_device());
    other.cluster = SealingPublicKey::from_bytes([6; 32]);
    let alone = Signed::sign(&other, &device()).unwrap();
    assert_eq!(
        verify(&alone, &facts(&trusted(), ISSUED)).unwrap_err(),
        AuthorityRefusal::Mismatch {
            field: MismatchField::Cluster
        }
    );
}

/// A passkey-trusted Machine, and the passkey's answer to a browser's draft trusting the
/// Device `[3; 32]` here, as the approve page sends it: the step, with the bundle and its
/// one assertion beside it.
mod passkey_device {
    use super::*;
    use crate::authority::{PasskeyApprover, TrustedPasskey};

    fn authenticator() -> Authenticator {
        Authenticator::eddsa([9; 32])
    }

    fn trusting(authenticator: &Authenticator) -> TrustedKeys {
        TrustedKeys::new(
            Vec::new(),
            vec![TrustedPasskey {
                passkey: authenticator.passkey(),
                approved_by: PasskeyApprover::Server,
            }],
            [],
        )
    }

    fn draft() -> PasskeyDeviceDraft {
        KeyStep::passkey_device(
            cluster(),
            DeviceKey::from_bytes([3; 32]),
            vec![here()],
            operation(),
            (at(ISSUED), at(ISSUED + WINDOW)),
        )
        .unwrap()
    }

    fn sent(step: &str, bundle: &str, by: &Authenticator) -> Signed<KeyStep> {
        let unsigned: Signed<ProposalApproval> =
            serde_json::from_value(serde_json::json!({ "body": bundle, "signatures": [] }))
                .unwrap();
        let challenge = unsigned.challenge();
        let assertion = by.answer(&Answer {
            challenge: &challenge,
            ..HONEST
        });
        serde_json::from_value(serde_json::json!({
            "body": step,
            "signatures": [],
            "proposal": { "body": bundle, "signatures": [], "assertions": [assertion] },
        }))
        .unwrap()
    }

    #[test]
    fn a_trusted_passkey_trusts_exactly_the_device_its_page_showed() {
        let authenticator = authenticator();
        let draft = draft();
        assert_eq!(draft.code, DeviceKey::from_bytes([3; 32]).check_code());
        let step = sent(&draft.step, &draft.bundle, &authenticator);
        let (verified, by) = verify(&step, &facts(&trusting(&authenticator), ISSUED)).unwrap();
        assert_eq!(by, Approver::Passkey(authenticator.passkey().code()));
        let KeyVerified::Trust { key, .. } = verified else {
            panic!("a trust");
        };
        assert_eq!(
            *key,
            NewKey::Device {
                key: DeviceKey::from_bytes([3; 32])
            }
        );
    }

    #[test]
    fn a_trusted_passkey_trusts_exactly_the_member_passkey_its_page_showed() {
        let authenticator = authenticator();
        let member = Authenticator::eddsa([5; 32]).passkey();
        let draft = KeyStep::passkey_passkey(
            cluster(),
            member.clone(),
            vec![here()],
            operation(),
            (at(ISSUED), at(ISSUED + WINDOW)),
        )
        .unwrap();
        assert_eq!(draft.code, member.public_key.check_code());
        let step = sent(&draft.step, &draft.bundle, &authenticator);
        let (verified, _) = verify(&step, &facts(&trusting(&authenticator), ISSUED)).unwrap();
        let KeyVerified::Trust { key, .. } = verified else {
            panic!("a trust");
        };
        assert_eq!(*key, NewKey::Passkey { passkey: member });
    }

    #[test]
    fn a_trusted_passkey_trusts_a_browser_key_only_at_its_scope_and_only_for_a_visit() {
        let authenticator = authenticator();
        let browser = ClientAccess::Browser {
            scope: ClientScope::Operator,
        };
        let key = ClientKey::from_bytes([4; 32]);
        let draft = |expires: u64| {
            KeyStep::passkey_client(
                cluster(),
                (key, browser, at(expires)),
                vec![here()],
                operation(),
                (at(ISSUED), at(ISSUED + WINDOW)),
            )
            .unwrap()
        };
        let visit = draft(ISSUED + ClientAccess::BROWSER_LIFETIME_MILLIS);
        let step = sent(&visit.step, &visit.bundle, &authenticator);
        let (verified, _) = verify(&step, &facts(&trusting(&authenticator), ISSUED)).unwrap();
        let KeyVerified::Trust { key: trusted, .. } = verified else {
            panic!("a trust");
        };
        assert_eq!(
            *trusted,
            NewKey::Client {
                key,
                access: browser,
                expires_at: at(ISSUED + ClientAccess::BROWSER_LIFETIME_MILLIS),
            }
        );
        let longer = draft(ISSUED + ClientAccess::BROWSER_LIFETIME_MILLIS + 1);
        let step = sent(&longer.step, &longer.bundle, &authenticator);
        assert!(
            verify(&step, &facts(&trusting(&authenticator), ISSUED)).is_err(),
            "a browser key never outlives one visit"
        );
    }

    #[test]
    fn one_passkey_tap_removes_each_key_on_any_machine_long_after_its_window() {
        let authenticator = authenticator();
        let keys = vec![
            KeyRef::Signing {
                key: DeviceKey::from_bytes([3; 32]),
            },
            KeyRef::Passkey {
                key: Authenticator::eddsa([5; 32]).passkey().public_key,
            },
        ];
        let draft = KeyStep::passkey_removals(
            cluster(),
            keys.clone(),
            operation(),
            (at(ISSUED), at(ISSUED + WINDOW)),
        )
        .unwrap();
        let elsewhere = KeyMember {
            public_key: WireGuardPublicKey([8; 32]),
            ..here()
        };
        let trusted = trusting(&authenticator);
        for (step, key) in draft.steps.iter().zip(keys) {
            let step = sent(step, &draft.bundle, &authenticator);
            let later = KeyFacts {
                member: elsewhere,
                ..facts(&trusted, ISSUED + 30 * 24 * 3_600_000)
            };
            assert_eq!(
                verify(&step, &later).unwrap().0,
                KeyVerified::Remove { key }
            );
        }
        let stranger = sent(
            draft.steps.first().unwrap(),
            &draft.bundle,
            &Authenticator::eddsa([8; 32]),
        );
        assert_eq!(
            verify(&stranger, &facts(&trusted, ISSUED)).unwrap_err(),
            AuthorityRefusal::UnknownPasskey
        );
    }

    #[test]
    fn a_step_naming_another_device_under_the_signed_bundle_is_refused() {
        let authenticator = authenticator();
        let draft = draft();
        let swapped = KeyStep::passkey_device(
            cluster(),
            DeviceKey::from_bytes([4; 32]),
            vec![here()],
            operation(),
            (at(ISSUED), at(ISSUED + WINDOW)),
        )
        .unwrap();
        let step = sent(&swapped.step, &draft.bundle, &authenticator);
        assert!(verify(&step, &facts(&trusting(&authenticator), ISSUED)).is_err());
    }

    #[test]
    fn a_forged_answer_is_refused() {
        let authenticator = authenticator();
        let draft = draft();
        let mut step = sent(&draft.step, &draft.bundle, &authenticator);
        let forged = sent(&draft.step, &draft.bundle, &Authenticator::eddsa([8; 32]));
        let bundle = step.proposal.as_mut().unwrap();
        let mut assertion = forged.proposal.unwrap().assertions.remove(0);
        assertion.credential_id = bundle.assertions.remove(0).credential_id;
        bundle.assertions = vec![assertion];
        assert!(verify(&step, &facts(&trusting(&authenticator), ISSUED)).is_err());
    }

    #[test]
    fn a_passkey_the_machine_does_not_trust_is_refused() {
        let draft = draft();
        let step = sent(&draft.step, &draft.bundle, &Authenticator::eddsa([8; 32]));
        assert_eq!(
            verify(&step, &facts(&trusting(&authenticator()), ISSUED)).unwrap_err(),
            AuthorityRefusal::UnknownPasskey
        );
    }

    #[test]
    fn a_replay_after_its_window_or_to_another_machine_is_refused() {
        let authenticator = authenticator();
        let draft = draft();
        let step = sent(&draft.step, &draft.bundle, &authenticator);
        let trusted = trusting(&authenticator);
        assert_eq!(
            verify(&step, &facts(&trusted, ISSUED + WINDOW + 3 * 60_000)).unwrap_err(),
            AuthorityRefusal::Expired
        );
        let elsewhere = KeyFacts {
            member: KeyMember {
                public_key: WireGuardPublicKey([8; 32]),
                ..here()
            },
            ..facts(&trusted, ISSUED)
        };
        assert_eq!(
            verify(&step, &elsewhere).unwrap_err(),
            AuthorityRefusal::Mismatch {
                field: MismatchField::ThisMachine
            }
        );
    }
}
