use ployz_core::{
    BirthNonce, MachineId, Namespace, OperationId, SnapshotGuid, VolumeOrigin,
    authority::{OwnPrompt, ProposalRef, SignerKey, Timestamp},
    baton::{Passed, ServiceBirth, Skipped},
};

use super::*;

fn machine(fill: char) -> MachineId {
    MachineId::parse(fill.to_string().repeat(32)).unwrap()
}

fn app() -> Namespace {
    Namespace::parse("app").unwrap()
}

fn birth() -> ServiceBirth {
    ServiceBirth {
        namespace: app(),
        made_at: Timestamp::from_millis(1).unwrap(),
        nonce: BirthNonce::from_bytes([4; 16]),
    }
}

fn origin() -> VolumeOrigin {
    VolumeOrigin::parse(&"c".repeat(64)).unwrap()
}

fn passed_to(successor: MachineId, number: u64) -> Record<ployz_core::baton::MachineIds> {
    Record::Passed(Passed {
        never_started: false,
        number: Number(number),
        branch: None,
        run: DeploymentLogId::parse("r1").unwrap(),
        successor: Some(successor),
        volumes: vec![ployz_core::baton::Mount {
            volume: machine_volume(),
            point: Some(SnapshotGuid::new(42)),
        }],
        skipped: Vec::<Skipped<ployz_core::baton::MachineIds>>::new(),
        gave: vec![origin()],
        service: None,
        signed: true,
    })
}

fn machine_volume() -> VolumeOrigin {
    VolumeOrigin::parse(&"d".repeat(64)).unwrap()
}

#[test]
fn a_retired_baton_still_names_its_volumes_so_nothing_new_starts_on_them() {
    let held = ployz_core::baton::Held::<ployz_core::baton::MachineIds> {
        never_started: false,
        number: Number(3),
        branch: None,
        owner: DeploymentLogId::parse("r3").unwrap(),
        volumes: vec![ployz_core::baton::Mount {
            volume: origin(),
            point: None,
        }],
        started: Vec::new(),
        skipped: Vec::new(),
        fault: None,
        served: true,
        service: None,
        moved: false,
    };
    let passing = Passing {
        held,
        pass: Pass {
            number: Number(3),
            to: To::Nobody,
            run: retire_run(Number(3)),
            volumes: Vec::new(),
            signed: false,
        },
    };
    let kept = [KeptBaton {
        birth: birth(),
        record: retired(&passing, &Steps::Done { newest: Vec::new() }),
    }];
    let named = crate::docker::baton_gate::naming(&kept, &[origin()]);
    assert!(named.is_some_and(|kept| kept.record.held().is_none()));
}

#[test]
fn a_retire_sent_again_after_this_server_took_the_line_back_at_the_same_number_is_refused() {
    let step = RetireStep {
        cluster: ployz_core::SealingPublicKey::from_bytes([5; 32]),
        namespace: app(),
        proposal: ProposalRef {
            operation: OperationId::parse("0f8fad5bd9cb469fa16570867728950e").unwrap(),
            index: 0,
        },
        signer: SignerKey::Passkey(OwnPrompt::Passkey),
        machine: machine('a'),
        birth: birth(),
        number: 3,
        branch: None,
        never_started: false,
    };
    let at_three = |branch| {
        Record::Held(ployz_core::baton::Held::<ployz_core::baton::MachineIds> {
            never_started: false,
            number: Number(3),
            branch,
            owner: DeploymentLogId::parse("r3").unwrap(),
            volumes: Vec::new(),
            started: Vec::new(),
            skipped: Vec::new(),
            fault: None,
            served: true,
            service: None,
            moved: false,
        })
    };
    assert!(retire_on_line(&at_three(None), &step).is_ok());
    let mut retired = passed_to(machine('b'), 3);
    if let Record::Passed(passed) = &mut retired {
        passed.successor = None;
    }
    assert!(retire_on_line(&retired, &step).is_ok());
    let back = Some(ployz_core::authority::StepDigest::of("back to a"));
    assert!(retire_on_line(&at_three(back), &step).is_err());
    let dropping = RetireStep {
        never_started: true,
        ..step
    };
    assert!(retire_on_line(&at_three(None), &dropping).is_err());
    let unstarted = match at_three(None) {
        Record::Held(held) => Record::Held(ployz_core::baton::Held {
            never_started: true,
            ..held
        }),
        Record::Passing(_) | Record::Passed(_) => unreachable!(),
    };
    assert!(retire_on_line(&unstarted, &dropping).is_ok());
    if let Record::Passed(passed) = &mut retired {
        passed.never_started = true;
    }
    assert!(retire_on_line(&retired, &dropping).is_ok());
}
