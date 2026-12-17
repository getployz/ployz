use super::*;
use crate::{
    BirthNonce, DeviceKey,
    authority::{
        ProposalApproval, ProposalStep, StepKind,
        keys::{OwnPrompt, Signer},
        scope::{CapSet, Grant, GrantKind, KeyPlace, KeyPlaces, KeyScope, TrustedGrant},
        trusted_key::tests::{Answer, Authenticator, HONEST},
        trusted_key::{PasskeyApprover, TrustedPasskey},
    },
    canonical::StepDigest,
};

fn device() -> Signer {
    Signer::from_seed(&[7; 32])
}

fn cluster() -> SealingPublicKey {
    SealingPublicKey::from_bytes([9; 32])
}

fn here() -> MachineId {
    MachineId::parse("1".repeat(32)).unwrap()
}

fn entry(byte: u8) -> TrashId {
    TrashId::from_bytes([byte; 16])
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

fn approval(action: TrashAction, ids: &[TrashId], signer: SignerKey) -> TrashApproval {
    TrashApproval::drafted(&TrashTerms {
        cluster: cluster(),
        machine: here(),
        action,
        ids: ids.to_vec(),
        issued_at: at(1_000),
        signer,
    })
}

fn restore_of(id: TrashId) -> TrashAsk<'static> {
    TrashAsk::Restore { id, replace: None }
}

fn by_device(action: TrashAction, ids: &[TrashId]) -> Signed<TrashApproval> {
    let signer = SignerKey::Device(device().public().into());
    Signed::sign(&approval(action, ids, signer), &device()).unwrap()
}

fn by_passkey(
    passkey: &Authenticator,
    action: TrashAction,
    ids: &[TrashId],
) -> Signed<TrashApproval> {
    let signed = Signed::unsigned(&approval(
        action,
        ids,
        SignerKey::Passkey(OwnPrompt::Passkey),
    ))
    .unwrap();
    let assertion = passkey.answer(&Answer {
        challenge: &signed.challenge(),
        ..HONEST
    });
    signed.answered(assertion)
}

fn facts(trusted: &TrustedKeys) -> TrashFacts<'_> {
    TrashFacts {
        trusted,
        cluster: Some(cluster()),
        machine: here(),
        now: at(2_000),
    }
}

fn empty(ids: &[TrashId]) -> TrashAsk<'_> {
    TrashAsk::Empty { ids, bulk: false }
}

fn mismatch(field: MismatchField) -> Result<Approver, AuthorityRefusal> {
    Err(AuthorityRefusal::Mismatch { field })
}

#[test]
fn a_passkey_or_device_approves_exactly_the_entries_it_names_on_this_server() {
    let passkey = Authenticator::es256(4);
    let trusted = trusted(&passkey);
    let ids = [entry(2), entry(3)];
    assert_eq!(
        verify(
            &by_passkey(&passkey, TrashAction::Empty, &ids),
            empty(&[entry(3), entry(2)]),
            &facts(&trusted),
        ),
        Ok(Approver::Passkey(passkey.passkey().code())),
        "the order the request names them in doesn't matter"
    );
    let restore = by_device(TrashAction::Restore, &ids);
    for id in ids {
        assert_eq!(
            verify(&restore, restore_of(id), &facts(&trusted)),
            Ok(Approver::Signing(device().public())),
            "each entry's restore is its own request"
        );
    }
}

#[test]
fn an_approval_for_another_server_is_refused() {
    let passkey = Authenticator::es256(4);
    let trusted = trusted(&passkey);
    let ids = [entry(2)];
    let signed = by_passkey(&passkey, TrashAction::Empty, &ids);
    let elsewhere = TrashFacts {
        machine: MachineId::parse("5".repeat(32)).unwrap(),
        ..facts(&trusted)
    };
    assert_eq!(
        verify(&signed, empty(&ids), &elsewhere),
        mismatch(MismatchField::ThisMachine)
    );
    let other_cluster = TrashFacts {
        cluster: Some(SealingPublicKey::from_bytes([8; 32])),
        ..facts(&trusted)
    };
    assert_eq!(
        verify(&signed, empty(&ids), &other_cluster),
        mismatch(MismatchField::Cluster)
    );
}

#[test]
fn an_entry_the_approval_doesnt_name_is_refused() {
    let passkey = Authenticator::es256(4);
    let trusted = trusted(&passkey);
    let signed = by_passkey(&passkey, TrashAction::Empty, &[entry(2)]);
    for (asked, why) in [
        (&[entry(2), entry(3)][..], "an extra entry"),
        (&[entry(3)][..], "another entry"),
        (&[][..], "no entry"),
        (&[entry(2), entry(2)][..], "an entry twice"),
    ] {
        assert_eq!(
            verify(&signed, empty(asked), &facts(&trusted)),
            mismatch(MismatchField::TrashEntries),
            "{why}"
        );
    }
    assert_eq!(
        verify(
            &signed,
            TrashAsk::Empty {
                ids: &[entry(2)],
                bulk: true
            },
            &facts(&trusted)
        ),
        mismatch(MismatchField::TrashEntries),
        "a bulk empty keeps pinned entries the person named, so it isn't what they signed"
    );
    let restore = by_passkey(&passkey, TrashAction::Restore, &[entry(2)]);
    assert_eq!(
        verify(&restore, restore_of(entry(3)), &facts(&trusted)),
        mismatch(MismatchField::TrashEntries)
    );
}

#[test]
fn an_approval_replayed_as_the_other_action_or_after_its_window_is_refused() {
    let passkey = Authenticator::es256(4);
    let trusted = trusted(&passkey);
    let ids = [entry(2)];
    assert_eq!(
        verify(
            &by_passkey(&passkey, TrashAction::Restore, &ids),
            empty(&ids),
            &facts(&trusted)
        ),
        mismatch(MismatchField::TrashAction),
        "a restore's approval empties nothing"
    );
    assert_eq!(
        verify(
            &by_passkey(&passkey, TrashAction::Empty, &ids),
            restore_of(entry(2)),
            &facts(&trusted)
        ),
        mismatch(MismatchField::TrashAction)
    );
    let replace = TrashAsk::Restore {
        id: entry(2),
        replace: Some(crate::Replace::Empty),
    };
    assert_eq!(
        verify(
            &by_passkey(&passkey, TrashAction::Restore, &ids),
            replace,
            &facts(&trusted)
        ),
        mismatch(MismatchField::TrashAction),
        "a restore's approval puts no copy in the Trash"
    );
    assert_eq!(
        verify(
            &by_passkey(&passkey, TrashAction::Replace, &ids),
            TrashAsk::Restore {
                id: entry(2),
                replace: Some(crate::Replace::Any),
            },
            &facts(&trusted)
        ),
        mismatch(MismatchField::TrashAction),
        "an approval to replace an empty copy replaces none with data"
    );
    assert_eq!(
        verify(
            &by_passkey(&passkey, TrashAction::Replace, &ids),
            restore_of(entry(2)),
            &facts(&trusted)
        ),
        mismatch(MismatchField::TrashAction)
    );
    assert_eq!(
        verify(
            &by_passkey(&passkey, TrashAction::Replace, &ids),
            replace,
            &facts(&trusted)
        ),
        Ok(Approver::Passkey(passkey.passkey().code()))
    );
    let late = TrashFacts {
        now: at(10_000_000),
        ..facts(&trusted)
    };
    assert_eq!(
        verify(
            &by_passkey(&passkey, TrashAction::Empty, &ids),
            empty(&ids),
            &late
        ),
        Err(AuthorityRefusal::Expired)
    );
}

#[test]
fn an_answer_to_other_entries_or_an_unknown_passkey_is_refused() {
    let passkey = Authenticator::es256(4);
    let trusted = trusted(&passkey);
    let mut swapped = by_passkey(&passkey, TrashAction::Empty, &[entry(2)]);
    swapped.body = Signed::unsigned(&approval(
        TrashAction::Empty,
        &[entry(3)],
        SignerKey::Passkey(OwnPrompt::Passkey),
    ))
    .unwrap()
    .body;
    assert!(
        verify(&swapped, empty(&[entry(3)]), &facts(&trusted)).is_err(),
        "a passkey's answer signs its own body, so Cloud can't swap the entries under it"
    );
    let stranger = Authenticator::es256(5);
    assert_eq!(
        verify(
            &by_passkey(&stranger, TrashAction::Empty, &[entry(2)]),
            empty(&[entry(2)]),
            &facts(&trusted)
        ),
        Err(AuthorityRefusal::UnknownPasskey)
    );
    assert_eq!(
        verify(
            &Signed::unsigned(&approval(
                TrashAction::Empty,
                &[entry(2)],
                SignerKey::Passkey(OwnPrompt::Passkey)
            ))
            .unwrap(),
            empty(&[entry(2)]),
            &facts(&trusted)
        ),
        Err(AuthorityRefusal::Unsigned {
            purpose: Purpose::Workflow
        })
    );
}

fn ci() -> Signer {
    Signer::from_seed(&[8; 32])
}

fn app() -> Namespace {
    Namespace::parse("app").unwrap()
}

fn into() -> DockerVolumeName {
    DockerVolumeName::parse("app_vol-data2").unwrap()
}

fn birth() -> VolumeBirth {
    VolumeBirth {
        namespace: app(),
        name: "data2".to_owned(),
        made_at: at(1_000),
        nonce: BirthNonce::from_bytes([3; 16]),
        adopts: None,
        first_on: Some(here()),
        restored: true,
    }
}

/// `trusted` with `ci()` as a CI key granted every cap in app.
fn with_ci(passkey: &Authenticator) -> TrustedKeys {
    TrustedKeys::new(
        vec![DeviceKey::from(device().public())],
        vec![TrustedPasskey {
            passkey: passkey.passkey(),
            approved_by: PasskeyApprover::Server,
        }],
        [TrustedGrant {
            grant: Grant {
                key: ci().public(),
                kind: GrantKind::Ci,
                scope: KeyScope {
                    caps: CapSet::ALL,
                    places: KeyPlaces::Only(vec![KeyPlace {
                        environment: uuid::Uuid::nil(),
                        namespace: app(),
                        service: None,
                    }]),
                },
                volumes: Vec::new(),
                name: None,
                issued_at: at(1_000),
            },
            approved_by: PasskeyApprover::Server,
        }],
    )
}

fn into_approval(signer: SignerKey) -> TrashIntoApproval {
    TrashIntoApproval::drafted(&TrashIntoTerms {
        cluster: cluster(),
        machine: here(),
        id: entry(2),
        namespace: app(),
        into: into(),
        birth: birth(),
        issued_at: at(1_000),
        signer,
    })
}

fn into_by_passkey(passkey: &Authenticator, body: &TrashIntoApproval) -> Signed<TrashIntoApproval> {
    let signed = Signed::unsigned(body).unwrap();
    let assertion = passkey.answer(&Answer {
        challenge: &signed.challenge(),
        ..HONEST
    });
    signed.answered(assertion)
}

fn into_by(signer: &Signer) -> Signed<TrashIntoApproval> {
    let body = into_approval(SignerKey::Device(signer.public().into()));
    Signed::sign(&body, signer).unwrap()
}

fn verify_ask(
    approval: &Signed<TrashIntoApproval>,
    facts: &TrashFacts<'_>,
) -> Result<Approver, AuthorityRefusal> {
    let (into, birth) = (into(), birth());
    verify_into(
        approval,
        TrashIntoAsk {
            id: entry(2),
            into: &into,
            birth: &birth,
        },
        facts,
    )
}

#[test]
fn a_passkey_or_full_device_restores_an_entry_into_the_new_volume_it_names() {
    let passkey = Authenticator::es256(4);
    let trusted = with_ci(&passkey);
    let signed = into_by_passkey(
        &passkey,
        &into_approval(SignerKey::Passkey(OwnPrompt::Passkey)),
    );
    assert_eq!(
        verify_ask(&signed, &facts(&trusted)),
        Ok(Approver::Passkey(passkey.passkey().code()))
    );
    assert_eq!(
        verify_ask(&into_by(&device()), &facts(&trusted)),
        Ok(Approver::Signing(device().public()))
    );
    assert_eq!(open_into(&signed).unwrap(), signed.open().unwrap());
}

#[test]
fn a_ci_key_never_restores_the_trash_into_a_new_volume() {
    let passkey = Authenticator::es256(4);
    let trusted = with_ci(&passkey);
    assert!(
        matches!(
            verify_ask(&into_by(&ci()), &facts(&trusted)),
            Err(AuthorityRefusal::OutOfScope { .. })
        ),
        "a CI key's grant never reaches lasting authority, even with every cap in the Namespace"
    );
}

#[test]
fn a_restore_into_naming_anything_else_than_asked_is_refused() {
    let passkey = Authenticator::es256(4);
    let trusted = trusted(&passkey);
    let signed = |edit: fn(&mut TrashIntoApproval)| {
        let mut body = into_approval(SignerKey::Passkey(OwnPrompt::Passkey));
        edit(&mut body);
        into_by_passkey(&passkey, &body)
    };
    for (edit, field, why) in [
        (
            (|body: &mut TrashIntoApproval| {
                body.machine = MachineId::parse("5".repeat(32)).unwrap()
            }) as fn(&mut TrashIntoApproval),
            MismatchField::ThisMachine,
            "another Server",
        ),
        (
            |body| body.cluster = SealingPublicKey::from_bytes([8; 32]),
            MismatchField::Cluster,
            "another Cluster",
        ),
        (
            |body| body.id = entry(3),
            MismatchField::TrashEntries,
            "another entry",
        ),
        (
            |body| body.into = DockerVolumeName::parse("other_vol-data2").unwrap(),
            MismatchField::Namespace,
            "a Volume outside its Namespace",
        ),
        (
            |body| body.birth.namespace = Namespace::parse("other").unwrap(),
            MismatchField::Namespace,
            "a birth outside its Namespace",
        ),
        (
            |body| body.into = DockerVolumeName::parse("app_vol-data3").unwrap(),
            MismatchField::CopyDestination,
            "another Volume",
        ),
        (
            |body| body.birth.nonce = BirthNonce::from_bytes([4; 16]),
            MismatchField::CopyDestination,
            "another birth",
        ),
    ] {
        assert_eq!(
            verify_ask(&signed(edit), &facts(&trusted)),
            mismatch(field),
            "{why}"
        );
    }
    let late = TrashFacts {
        now: at(10_000_000),
        ..facts(&trusted)
    };
    assert_eq!(
        verify_ask(&signed(|_| {}), &late),
        Err(AuthorityRefusal::Expired)
    );
}

#[test]
fn a_restore_into_unsigned_or_in_a_bundle_is_refused_by_the_server_and_the_store() {
    let passkey = Authenticator::es256(4);
    let trusted = trusted(&passkey);
    let body = into_approval(SignerKey::Device(device().public().into()));
    let unsigned = Signed::unsigned(&body).unwrap();
    let unsigned_refusal = AuthorityRefusal::Unsigned {
        purpose: Purpose::Workflow,
    };
    assert_eq!(
        verify_ask(&unsigned, &facts(&trusted)),
        Err(unsigned_refusal.clone())
    );
    assert_eq!(open_into(&unsigned), Err(unsigned_refusal));
    let plan = ProposalApproval {
        cluster: cluster(),
        environment: app(),
        operation: crate::OperationId::parse("0f8fad5bd9cb469fa16570867728950e").unwrap(),
        steps: vec![ProposalStep {
            index: 0,
            kind: StepKind::Copy,
            digest: StepDigest::of(&unsigned.body),
        }],
        issued_at: at(1_000),
        expires_at: at(2_000),
        signer: body.signer,
    };
    let bundled = Signed::proposed(&body, Signed::sign(&plan, &device()).unwrap()).unwrap();
    assert_eq!(
        open_into(&bundled),
        Err(AuthorityRefusal::Mismatch {
            field: MismatchField::Proposal
        })
    );
    assert!(verify_ask(&bundled, &facts(&trusted)).is_err());
}

#[test]
fn a_trash_restore_lands_only_a_birth_restored_onto_its_own_machine() {
    let passkey = Authenticator::es256(4);
    let trusted = trusted(&passkey);
    let other = MachineId::parse("5".repeat(32)).unwrap();
    for (first_on, restored, why) in [
        (None, false, "a birth that names no first Server"),
        (
            Some(here()),
            false,
            "a fresh birth, which could begin empty",
        ),
        (Some(other), true, "a birth restored onto another Server"),
    ] {
        let mut body = into_approval(SignerKey::Passkey(OwnPrompt::Passkey));
        body.birth.first_on = first_on;
        body.birth.restored = restored;
        let signed = into_by_passkey(&passkey, &body);
        let into = into();
        let asked = TrashIntoAsk {
            id: entry(2),
            into: &into,
            birth: &body.birth,
        };
        assert_eq!(
            verify_into(&signed, asked, &facts(&trusted)).err(),
            mismatch(MismatchField::CopyDestination).err(),
            "a Server lands {why}"
        );
        assert_eq!(
            open_into(&signed).err(),
            mismatch(MismatchField::CopyDestination).err(),
            "the Store records {why}"
        );
    }
}
