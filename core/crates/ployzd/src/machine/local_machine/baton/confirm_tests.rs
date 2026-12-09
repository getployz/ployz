use ployz_core::{
    BirthNonce, DockerVolumeName, MachineId, Namespace, OperationId, ServiceName, SlotId,
    SnapshotGuid, VolumeOrigin,
    authority::{
        ConfirmedMirror, ConfirmedVolume, OwnPrompt, ProposalRef, SignerKey, SkippedHolder,
        Timestamp,
    },
    baton::{MirrorBaton, Passed, ServiceBirth, Skipped, StampedBaton},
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

fn source() -> DockerVolumeName {
    DockerVolumeName::parse("app_vol-data").unwrap()
}

fn body() -> ConfirmationStep {
    ConfirmationStep {
        cluster: SealingKey::generate().public_key(),
        namespace: app(),
        proposal: ProposalRef {
            operation: OperationId::parse("0f8fad5bd9cb469fa16570867728950e").unwrap(),
            index: 0,
        },
        signer: SignerKey::Passkey(OwnPrompt::Passkey),
        service: ServiceName::parse("db").unwrap(),
        birth: birth(),
        skipped: SkippedHolder {
            machine: machine('a'),
            number: 7,
        },
        before: Vec::new(),
        handing_to: None,
        target: machine('b'),
        volumes: vec![ConfirmedVolume {
            name: DockerVolumeName::parse("app_vol-data-db-2").unwrap(),
            origin: origin(),
            point: SnapshotGuid::new(42),
            taken_at: Timestamp::from_millis(2000).unwrap(),
            mirror: Some(ConfirmedMirror {
                of: source(),
                slot: SlotId::new(9),
            }),
        }],
    }
}

fn landing() -> Landing {
    Landing {
        source: source(),
        slot: SlotId::new(9),
        into: DockerVolumeName::parse("app_vol-data-db-2").unwrap(),
        origin: origin(),
        point: SnapshotGuid::new(42),
    }
}

fn baton() -> MirrorBaton {
    MirrorBaton {
        home: machine('a'),
        volume: source(),
        slot: SlotId::new(9),
        birth: birth(),
        number: Number(7),
        skipped: Vec::new(),
        passed: None,
        point: SnapshotGuid::new(42),
        origin: source_origin(),
    }
}

fn source_origin() -> VolumeOrigin {
    VolumeOrigin::parse(&"e".repeat(64)).unwrap()
}

fn newest(guid: u64, created_unix_seconds: i64) -> ployz_core::Snapshot {
    ployz_core::Snapshot {
        name: "w-0-1796528514".parse().unwrap(),
        guid: SnapshotGuid::new(guid),
        created_unix_seconds,
    }
}

fn mirrored(key: &SealingKey, baton: MirrorBaton) -> MirroredBaton {
    MirroredBaton {
        newest: Some(newest(42, 2)),
        stamped: key.stamp(baton).unwrap(),
        fence: None,
        origin: Some(source_origin()),
    }
}

#[test]
fn a_landing_needs_the_mirror_at_the_point_and_time_the_person_confirmed() {
    let key = SealingKey::generate();
    for wrong in [Some(newest(43, 2)), Some(newest(42, 3)), None] {
        let behind = MirroredBaton {
            newest: wrong,
            ..mirrored(&key, baton())
        };
        assert!(stamp_names(&key, &body(), &landing(), &behind).is_err());
    }
}

#[test]
fn a_start_past_a_dead_server_needs_a_stamp_this_cluster_made() {
    let key = SealingKey::generate();
    assert!(stamp_names(&key, &body(), &landing(), &mirrored(&key, baton())).is_ok());
    let other = SealingKey::generate();
    assert!(stamp_names(&key, &body(), &landing(), &mirrored(&other, baton())).is_err());
    let mut forged = mirrored(&key, baton());
    forged.stamped = StampedBaton {
        baton: MirrorBaton {
            number: Number(9),
            ..forged.stamped.baton
        },
        mac: forged.stamped.mac,
    };
    let mut higher = body();
    higher.skipped.number = 9;
    assert!(stamp_names(&key, &higher, &landing(), &forged).is_err());
}

#[test]
fn a_start_past_a_dead_server_names_exactly_what_its_stamp_holds() {
    let key = SealingKey::generate();
    let stamp = mirrored(&key, baton());
    let mut older = body();
    older.skipped.number = 6;
    let mut elsewhere = body();
    elsewhere.skipped.machine = machine('c');
    let mut reborn = body();
    reborn.birth.nonce = BirthNonce::from_bytes([5; 16]);
    let mut past_more = body();
    past_more.before = vec![SkippedHolder {
        machine: machine('c'),
        number: 3,
    }];
    for wrong in [older, elsewhere, reborn, past_more] {
        assert!(stamp_names(&key, &wrong, &landing(), &stamp).is_err());
    }
    let mut other_slot = landing();
    other_slot.slot = SlotId::new(10);
    assert!(stamp_names(&key, &body(), &other_slot, &stamp).is_err());
    let handed = mirrored(
        &key,
        MirrorBaton {
            passed: Some(To::Machine(machine('c'))),
            ..baton()
        },
    );
    assert!(stamp_names(&key, &body(), &landing(), &handed).is_err());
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
fn start_anyway_needs_the_pass_this_server_made_to_the_one_it_goes_past() {
    let mut anyway = body();
    anyway.target = machine('a');
    anyway.skipped = SkippedHolder {
        machine: machine('b'),
        number: 8,
    };
    if let Some(volume) = anyway.volumes.first_mut() {
        volume.mirror = None;
    }
    assert!(gave_to_skipped(Some(&passed_to(machine('b'), 7)), &anyway).is_ok());
    assert!(gave_to_skipped(None, &anyway).is_err());
    assert!(gave_to_skipped(Some(&passed_to(machine('c'), 7)), &anyway).is_err());
    assert!(gave_to_skipped(Some(&passed_to(machine('b'), 6)), &anyway).is_err());
    let mut later = anyway.clone();
    if let Some(volume) = later.volumes.first_mut() {
        volume.point = SnapshotGuid::new(43);
    }
    assert!(gave_to_skipped(Some(&passed_to(machine('b'), 7)), &later).is_err());
}

fn start_anyway() -> ConfirmationStep {
    let mut anyway = body();
    anyway.target = machine('a');
    anyway.skipped = SkippedHolder {
        machine: machine('b'),
        number: 8,
    };
    if let Some(volume) = anyway.volumes.first_mut() {
        volume.mirror = None;
    }
    anyway
}

#[test]
fn a_resent_start_anyway_answers_once_this_server_took_it() {
    let anyway = start_anyway();
    let digest = ployz_core::authority::StepDigest::of("anyway");
    let passed = passed_to(machine('b'), 7);
    assert!(start_anyway_past(Some(&passed), &anyway, &digest, (false, None)).is_ok());
    let held = take(
        Some(&passed),
        &Take {
            proof: Proof::Confirmation(anyway.baton(digest)),
            run: ployz_core::baton::confirmation_run(&digest),
            me: machine('a'),
            service: None,
        },
    )
    .unwrap();
    let took = Record::Held(held);
    assert!(start_anyway_past(Some(&took), &anyway, &digest, (false, None)).is_ok());
    let other = ployz_core::authority::StepDigest::of("another");
    assert!(start_anyway_past(Some(&took), &anyway, &other, (false, None)).is_err());
}

#[test]
fn start_anyway_refuses_while_the_server_it_goes_past_answers() {
    let mut anyway = start_anyway();
    anyway.before = vec![SkippedHolder {
        machine: machine('a'),
        number: 5,
    }];
    let digest = ployz_core::authority::StepDigest::of("anyway");
    let passed = passed_to(machine('b'), 7);
    let retired = Record::Passed(Passed {
        successor: None,
        volumes: Vec::new(),
        ..match passed_to(machine('b'), 7) {
            Record::Passed(passed) => passed,
            Record::Held(_) | Record::Passing(_) => unreachable!(),
        }
    });
    let failover = |number: u64, successor: Option<MachineId>| {
        Record::Passed(Passed {
            number: Number(number),
            branch: Some(ployz_core::authority::StepDigest::of("failover")),
            successor,
            never_started: true,
            skipped: anyway
                .before
                .iter()
                .map(|holder| Skipped {
                    machine: holder.machine,
                    number: Number(holder.number),
                })
                .collect(),
            ..match passed_to(machine('b'), 7) {
                Record::Passed(passed) => passed,
                Record::Held(_) | Record::Passing(_) => unreachable!(),
            }
        })
    };
    let untouched = Record::Held(ployz_core::baton::Held {
        never_started: true,
        number: Number(8),
        branch: Some(ployz_core::authority::StepDigest::of("failover")),
        owner: ployz_core::baton::confirmation_run(&ployz_core::authority::StepDigest::of(
            "failover",
        )),
        volumes: Vec::new(),
        started: Vec::new(),
        skipped: Vec::new(),
        fault: None,
        served: false,
        service: None,
        moved: false,
    });
    let retired_failover = failover(8, None);
    let started_failover = match failover(8, None) {
        Record::Passed(passed) => Record::Passed(Passed {
            never_started: false,
            ..passed
        }),
        Record::Held(_) | Record::Passing(_) => unreachable!(),
    };
    let mut later = anyway.clone();
    later.before.push(SkippedHolder {
        machine: machine('c'),
        number: 6,
    });
    let after_another = match failover(8, None) {
        Record::Passed(passed) => Record::Passed(Passed {
            skipped: later
                .before
                .iter()
                .map(|holder| Skipped {
                    machine: holder.machine,
                    number: Number(holder.number),
                })
                .collect(),
            ..passed
        }),
        Record::Held(_) | Record::Passing(_) => unreachable!(),
    };
    assert!(
        start_anyway_past(
            Some(&retired),
            &later,
            &digest,
            (true, Some(&after_another))
        )
        .is_err(),
        "another Server ran it after this one"
    );
    let cases = [
        ("handed on, the other answers", &passed, (true, None), false),
        (
            "handed on, the other answers with its failover retired",
            &passed,
            (true, Some(&retired_failover)),
            false,
        ),
        (
            "retired, the failover retired at the number skipped",
            &retired,
            (true, Some(&retired_failover)),
            true,
        ),
        (
            "retired, the failover started before it was retired",
            &retired,
            (true, Some(&started_failover)),
            false,
        ),
        (
            "retired, the failover answers and never started",
            &retired,
            (true, Some(&untouched)),
            false,
        ),
        (
            "retired, the failover retired at another number",
            &retired,
            (true, Some(&failover(9, None))),
            false,
        ),
        (
            "retired, the failover handed on",
            &retired,
            (true, Some(&failover(8, Some(machine('c'))))),
            false,
        ),
        (
            "retired, the failover isn't answering",
            &retired,
            (false, None),
            false,
        ),
    ];
    for (case, kept, said, starts) in cases {
        assert_eq!(
            start_anyway_past(Some(kept), &anyway, &digest, said).is_ok(),
            starts,
            "{case}"
        );
    }
    let mut elsewhere = anyway.clone();
    if let Some(volume) = elsewhere.volumes.first_mut() {
        volume.origin = machine_volume();
    }
    assert!(
        start_anyway_past(
            Some(&retired),
            &elsewhere,
            &digest,
            (true, Some(&retired_failover))
        )
        .is_err()
    );
    assert!(
        take(
            Some(&retired),
            &Take {
                proof: Proof::Confirmation(anyway.baton(digest)),
                run: ployz_core::baton::confirmation_run(&digest),
                me: machine('a'),
                service: None,
            },
        )
        .is_ok()
    );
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

#[test]
fn a_stamp_names_only_the_point_and_data_it_was_made_for() {
    let key = SealingKey::generate();
    let ahead = mirrored(
        &key,
        MirrorBaton {
            point: SnapshotGuid::new(43),
            ..baton()
        },
    );
    assert!(stamp_names(&key, &body(), &landing(), &ahead).is_err());
    let other_data = MirroredBaton {
        origin: Some(origin()),
        ..mirrored(&key, baton())
    };
    assert!(stamp_names(&key, &body(), &landing(), &other_data).is_err());
    let unknown = MirroredBaton {
        origin: None,
        ..mirrored(&key, baton())
    };
    assert!(stamp_names(&key, &body(), &landing(), &unknown).is_err());
}

#[test]
fn a_mirror_whose_server_let_go_after_its_last_full_pull_is_refused() {
    let key = SealingKey::generate();
    let passed = |key: &SealingKey| {
        key.stamp(MirrorBaton {
            point: SnapshotGuid::new(43),
            passed: Some(To::Machine(machine('c'))),
            ..baton()
        })
        .unwrap()
    };
    let fenced = MirroredBaton {
        fence: Some(passed(&key)),
        ..mirrored(&key, baton())
    };
    assert!(stamp_names(&key, &body(), &landing(), &fenced).is_err());
    let forged = MirroredBaton {
        fence: Some(passed(&SealingKey::generate())),
        ..mirrored(&key, baton())
    };
    assert!(stamp_names(&key, &body(), &landing(), &forged).is_ok());
    let still_held = MirroredBaton {
        fence: key.stamp(MirrorBaton {
            point: SnapshotGuid::new(43),
            ..baton()
        }),
        ..mirrored(&key, baton())
    };
    assert!(stamp_names(&key, &body(), &landing(), &still_held).is_ok());
}

#[test]
fn start_anyway_needs_the_point_at_the_time_the_person_saw() {
    let anyway = start_anyway();
    let Some(volume) = anyway.volumes.first() else {
        panic!("a start anyway names a volume");
    };
    assert!(taken_when(&[(SnapshotGuid::new(42), 2)], volume));
    assert!(!taken_when(&[(SnapshotGuid::new(42), 3)], volume));
    assert!(!taken_when(&[(SnapshotGuid::new(41), 2)], volume));
    assert!(!taken_when(&[], volume));
}

#[tokio::test]
async fn a_confirmation_past_its_window_lands_nothing_unless_it_was_taken_before() {
    use ployz_core::authority::{ConfirmationWindow, StepDigest};
    let dir = tempfile::tempdir().unwrap();
    let log = crate::machine::local_machine::ConsumptionLog::spawn(dir.path()).unwrap();
    let landed = std::sync::atomic::AtomicUsize::new(0);
    let land = || async {
        landed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    };
    let late = StepDigest::of("late");
    assert!(
        spent_before(&log, (late, ConfirmationWindow::Closed), land)
            .await
            .is_err()
    );
    assert_eq!(landed.load(std::sync::atomic::Ordering::SeqCst), 0);
    let taken = StepDigest::of("taken");
    spent_before(&log, (taken, ConfirmationWindow::Open), land)
        .await
        .unwrap();
    spent_before(&log, (taken, ConfirmationWindow::Closed), land)
        .await
        .unwrap();
    assert_eq!(landed.load(std::sync::atomic::Ordering::SeqCst), 2);
}
