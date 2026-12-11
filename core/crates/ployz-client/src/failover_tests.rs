use ployz_core::{
    BirthNonce, DeploymentLogId, QualifiedService, ServiceName,
    authority::StepDigest,
    baton::{Held, MachineIds, Passed, Skipped},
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

fn held(number: u64, branch: Option<StepDigest>, skipped: &[(char, u64)]) -> Record<MachineIds> {
    Record::Held(Held {
        never_started: false,
        number: Number(number),
        branch,
        owner: DeploymentLogId::parse("r1").unwrap(),
        volumes: Vec::new(),
        started: Vec::new(),
        skipped: skipped
            .iter()
            .map(|(fill, number)| Skipped {
                machine: machine(*fill),
                number: Number(*number),
            })
            .collect(),
        fault: None,
        served: true,
        service: Some(QualifiedService::new(
            app(),
            ServiceName::parse("db").unwrap(),
        )),
        moved: false,
    })
}

fn passed_to(number: u64, successor: Option<char>) -> Record<MachineIds> {
    Record::Passed(Passed {
        never_started: false,
        number: Number(number),
        branch: None,
        run: DeploymentLogId::parse("r1").unwrap(),
        successor: successor.map(machine),
        volumes: Vec::new(),
        skipped: Vec::new(),
        gave: Vec::new(),
        service: None,
        signed: true,
    })
}

fn kept(record: Record<MachineIds>) -> Option<BatonStatus> {
    Some(BatonStatus {
        batons: vec![ployz_core::baton::KeptBaton {
            birth: birth(),
            record,
        }],
        mirrors: Vec::new(),
        held_back: Vec::new(),
        running: Vec::new(),
    })
}

fn found(
    seen: Vec<(char, Option<BatonStatus>)>,
) -> Vec<(MachineId, u64, Option<StepDigest>, bool)> {
    let seen = seen
        .into_iter()
        .map(|(fill, batons)| (machine(fill), (format!("db-{fill}"), batons)))
        .collect();
    old_copies_in(&seen, &app())
        .into_iter()
        .filter_map(|warning| {
            if let DeployWarning::OldCopy {
                machine_id,
                number,
                branch,
                unanswered,
                ..
            } = warning
            {
                Some((machine_id, number, branch, unanswered))
            } else {
                None
            }
        })
        .collect()
}

#[test]
fn a_plan_follows_the_old_line_to_the_server_that_holds_it_now() {
    let branch = Some(StepDigest::of("confirmation"));
    let copies = found(vec![
        ('a', kept(passed_to(2, Some('b')))),
        ('b', kept(held(3, None, &[]))),
        ('c', kept(held(3, branch, &[('a', 2)]))),
    ]);
    assert_eq!(copies, vec![(machine('b'), 3, None, false)]);
}

#[test]
fn a_plan_offers_only_the_server_left_behind_after_a_retired_server_took_the_line_back() {
    let first = Some(StepDigest::of("past a"));
    let back = Some(StepDigest::of("back to a"));
    let copies = found(vec![
        ('a', kept(held(3, back, &[('a', 1), ('b', 2)]))),
        ('b', kept(held(2, first, &[('a', 1)]))),
    ]);
    assert_eq!(copies, vec![(machine('b'), 2, first, false)]);
}

#[test]
fn a_plan_shows_a_skipped_server_that_isnt_answering_and_none_once_retired() {
    let branch = Some(StepDigest::of("confirmation"));
    assert_eq!(
        found(vec![('a', None), ('c', kept(held(3, branch, &[('a', 2)])))]),
        vec![(machine('a'), 2, None, true)]
    );
    assert!(
        found(vec![
            ('a', kept(passed_to(2, None))),
            ('c', kept(held(3, branch, &[('a', 2)]))),
        ])
        .is_empty()
    );
}

#[test]
fn a_plan_points_at_a_failover_that_never_started_not_at_the_copy_still_running() {
    let branch = StepDigest::of("confirmation");
    let failover = |owner: DeploymentLogId, never_started: bool| {
        let Record::Held(failover) = held(3, Some(branch), &[('a', 2)]) else {
            unreachable!()
        };
        kept(Record::Held(Held {
            owner,
            served: !never_started,
            never_started,
            ..failover
        }))
    };
    let took = ployz_core::baton::confirmation_run(&branch);
    let handed_on = DeploymentLogId::parse("r2").unwrap();
    let held_writer = |running: bool| {
        let mut writer = kept(held(2, None, &[]));
        if let Some(status) = &mut writer
            && running
        {
            status.running.push(birth());
        }
        writer
    };
    let warned = |failover: Option<BatonStatus>, writer: Option<BatonStatus>| {
        let seen = [('a', writer), ('c', failover)]
            .into_iter()
            .map(|(fill, batons)| (machine(fill), (format!("db-{fill}"), batons)))
            .collect();
        old_copies_in(&seen, &app())
            .into_iter()
            .filter_map(|warning| {
                if let DeployWarning::OldCopy {
                    machine_id,
                    number,
                    old_writer,
                    ..
                } = warning
                {
                    Some((machine_id, number, old_writer))
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
    };
    let writer = |running: bool, retired: bool| {
        Some(OldWriter {
            on: "db-a".to_owned(),
            machine_id: machine('a'),
            running,
            retired,
        })
    };
    let cases = [
        (
            "the take as it was left, the old writer running",
            failover(took.clone(), true),
            held_writer(true),
            vec![(machine('c'), 3, writer(true, false))],
        ),
        (
            "the take as it was left, the old writer stopped",
            failover(took.clone(), true),
            held_writer(false),
            vec![(machine('c'), 3, writer(false, false))],
        ),
        (
            "the failover started",
            failover(took.clone(), false),
            held_writer(true),
            vec![(machine('a'), 2, None)],
        ),
        (
            "the line passed on since the take and never started",
            failover(handed_on.clone(), true),
            held_writer(true),
            vec![(machine('c'), 3, writer(true, false))],
        ),
        (
            "the line passed on since the take and started",
            failover(handed_on, false),
            held_writer(true),
            vec![(machine('a'), 2, None)],
        ),
        (
            "the old writer retired, the failover never started",
            failover(took.clone(), true),
            kept(passed_to(2, None)),
            vec![(machine('c'), 3, writer(false, true))],
        ),
        (
            "the old writer retired, the failover started",
            failover(took.clone(), false),
            kept(passed_to(2, None)),
            Vec::new(),
        ),
    ];
    for (case, failover, writer, expected) in cases {
        assert_eq!(warned(failover, writer), expected, "{case}");
    }
    let Record::Held(past_another) = held(4, Some(branch), &[('a', 2), ('b', 3)]) else {
        unreachable!()
    };
    let past_another = kept(Record::Held(Held {
        owner: took,
        served: false,
        never_started: true,
        ..past_another
    }));
    assert_eq!(
        warned(past_another, kept(passed_to(2, None))),
        Vec::new(),
        "the old writer retired, but another Server ran the service after it"
    );
}

fn spec(volumes: serde_json::Value, mounts: serde_json::Value) -> ployz_core::RequestedServiceSpec {
    serde_json::from_value(serde_json::json!({
        "name": "db",
        "mode": {"mode": "replicated", "replicas": 1},
        "container": {"image": "postgres:16", "pull_policy": "missing"},
        "volumes": volumes,
        "mounts": mounts,
    }))
    .unwrap()
}

#[test]
fn a_plan_reads_batons_only_for_an_environment_with_a_managed_volume() {
    let intent = |specs: &[ployz_core::RequestedServiceSpec]| {
        DeployIntent::apply_all(app(), specs, ployz_core::PlanOptions::default())
    };
    let stateless = spec(serde_json::json!([]), serde_json::json!([]));
    assert!(!may_have_batons(&intent(std::slice::from_ref(&stateless))));
    let stateful = spec(
        serde_json::json!([{"reference": "data", "source": {"kind": "provisioned", "name": "data", "maximum_bytes": 1_073_741_824_u64}}]),
        serde_json::json!([{"volume": "data", "target": "/data"}]),
    );
    assert!(may_have_batons(&intent(&[stateless.clone(), stateful])));
    let mut outgoing = intent(std::slice::from_ref(&stateless));
    outgoing
        .deployed_volumes
        .insert(ployz_core::DockerVolumeName::parse("app_vol-data").unwrap());
    assert!(may_have_batons(&outgoing));
}

fn choice() -> FailoverChoice {
    FailoverChoice {
        server: machine('b'),
        server_name: "b".to_owned(),
        volume: DockerVolumeName::parse("app_data").unwrap(),
        slot: SlotId::new(1),
        point: SnapshotGuid::new(9),
        taken_at: Timestamp::from_millis(1_000).unwrap(),
        birth: birth(),
        skipped: SkippedHolder {
            machine: machine('a'),
            number: 7,
        },
        before: Vec::new(),
        blocked: None,
    }
}

#[test]
fn a_failover_names_the_server_a_move_in_flight_hands_its_service_to() {
    let db = ServiceName::parse("db").unwrap();
    let moving = |service: &str, from: char, to: char| CopyMove {
        service: ServiceName::parse(service).unwrap(),
        from: machine(from),
        to: machine(to),
    };
    assert_eq!(
        handing_to(
            &choice(),
            &db,
            &[moving("web", 'a', 'd'), moving("db", 'a', 'c')]
        ),
        Some(SkippedHolder {
            machine: machine('c'),
            number: 8,
        })
    );
    assert_eq!(handing_to(&choice(), &db, &[moving("db", 'a', 'b')]), None);
    assert_eq!(handing_to(&choice(), &db, &[moving("db", 'd', 'c')]), None);
    assert_eq!(handing_to(&choice(), &db, &[moving("web", 'a', 'c')]), None);
}

#[test]
fn start_anyway_names_each_volume_by_the_point_it_was_handed_at() {
    let data = DockerVolumeName::parse("app_data").unwrap();
    let logs = DockerVolumeName::parse("app_logs").unwrap();
    let origin = VolumeOrigin::legacy(&data);
    let Record::Passed(mut passed) = passed_to(7, Some('c')) else {
        unreachable!()
    };
    passed.gave = vec![origin];
    passed.volumes = vec![ployz_core::baton::Mount {
        volume: origin,
        point: Some(SnapshotGuid::new(9)),
    }];
    let listed = |guid: u64| (SnapshotGuid::new(guid), 100);
    assert_eq!(
        given_on(&passed, &[(&data, vec![listed(8), listed(9)])]),
        Some(vec![ConfirmedVolume {
            name: data.clone(),
            origin,
            point: SnapshotGuid::new(9),
            taken_at: Timestamp::from_millis(100_000).unwrap(),
            mirror: None,
        }])
    );
    assert_eq!(given_on(&passed, &[(&data, vec![listed(8)])]), None);
    assert_eq!(
        given_on(
            &passed,
            &[(&data, vec![listed(9)]), (&logs, vec![listed(9)])]
        ),
        None
    );
}

fn listing(
    name: &str,
    storage: ployz_core::config::VolumeKind,
    mounts: &[&str],
    restore: Option<ployz_store::RestoreListing>,
) -> ployz_store::VolumeListing {
    ployz_store::VolumeListing {
        volume: ployz_store::VolumeSummary {
            id: ployz_store::VolumeId::parse(uuid::Uuid::new_v4().to_string()).unwrap(),
            name: ployz_store::VolumeName::parse(name).unwrap(),
            storage,
            shared_writes: false,
        },
        mounts: mounts
            .iter()
            .map(|service| ployz_store::Mount {
                service: ServiceName::parse(*service).unwrap(),
                path: "/data".to_owned(),
            })
            .collect(),
        deployed: true,
        storage_locked: true,
        born: false,
        origin: None,
        recorded_storage: None,
        change: None,
        restore,
    }
}

fn restoring(from: &str) -> ployz_store::RestoreListing {
    ployz_store::RestoreListing {
        from: Some(ployz_store::VolumeName::parse(from).unwrap()),
        at: 1,
        moved: false,
        took_over_mounts: false,
        state: ployz_store::RestoreState::Pending,
        source: None,
        source_birth: None,
        into: None,
        birth: None,
        backup: None,
        trash: None,
    }
}

#[test]
fn a_failover_retried_after_its_restore_was_staged_still_finds_its_service() {
    let managed = ployz_core::config::VolumeKind::provisioned_default;
    let listed = [
        listing("data", managed(), &[], None),
        listing("data-restored", managed(), &["db"], Some(restoring("data"))),
    ];
    let data = ployz_store::VolumeName::parse("data").unwrap();
    let services: Vec<&ServiceName> = mounting(&data, &listed).collect();
    let db = ServiceName::parse("db").unwrap();
    assert_eq!(services, vec![&db]);
    assert_eq!(staged_elsewhere(&listed, &data, &db, 1), None);
    assert_eq!(
        staged_elsewhere(&listed, &data, &db, 2).map(|name| name.as_str()),
        Some("data-restored")
    );
    let web = ServiceName::parse("web").unwrap();
    assert_eq!(staged_elsewhere(&listed, &data, &web, 2), None);
}

#[test]
fn a_resent_failover_names_the_volume_it_landed_in_once_the_store_recorded_it() {
    let managed = ployz_core::config::VolumeKind::provisioned_default;
    let into = DockerVolumeName::parse("shop-production_vol-dc8231bd").unwrap();
    let recorded = ployz_store::RestoreListing {
        state: ployz_store::RestoreState::Ready,
        into: Some(into.clone()),
        ..restoring("data")
    };
    let listed = [
        listing("data", managed(), &[], None),
        listing("data-3", managed(), &["db"], Some(recorded)),
    ];
    assert_eq!(
        restored_as(&listed, &into).map(|name| name.as_str()),
        Some("data-3")
    );
}

#[test]
fn a_service_on_two_managed_volumes_is_refused_before_anything_is_signed() {
    let managed = ployz_core::config::VolumeKind::provisioned_default;
    let db = ServiceName::parse("db").unwrap();
    let one = [
        listing("data", managed(), &["db"], None),
        listing(
            "cache",
            ployz_core::config::VolumeKind::Docker {},
            &["db"],
            None,
        ),
    ];
    assert!(one_governed_volume(&one, &db).is_ok());
    let two = [
        listing("data", managed(), &["db"], None),
        listing("logs", managed(), &["db"], None),
    ];
    assert!(one_governed_volume(&two, &db).is_err());
}

#[test]
fn a_mirror_on_a_server_an_earlier_start_went_past_waits_until_that_server_closed_its_old_copy() {
    let gone_past = Skipped {
        machine: machine('b'),
        number: Number(3),
    };
    let held = |number: u64, skipped: Vec<Skipped<MachineIds>>| {
        Record::Held(Held {
            never_started: false,
            number: Number(number),
            branch: None,
            owner: DeploymentLogId::parse("r1").unwrap(),
            volumes: Vec::new(),
            started: Vec::new(),
            skipped,
            fault: None,
            served: true,
            service: None,
            moved: false,
        })
    };
    let passed = |number: u64, successor: Option<MachineId>, skipped| {
        Record::Passed(Passed {
            never_started: false,
            number: Number(number),
            branch: None,
            run: DeploymentLogId::parse("r2").unwrap(),
            successor,
            volumes: Vec::new(),
            skipped,
            gave: Vec::new(),
            service: None,
            signed: true,
        })
    };
    let mut past = choice();
    past.before = vec![SkippedHolder {
        machine: machine('b'),
        number: 3,
    }];
    let cases = [
        ("never gone past", choice(), None, false),
        ("no record of the copy gone past", past.clone(), None, true),
        (
            "the copy gone past, still held",
            past.clone(),
            Some(held(3, Vec::new())),
            true,
        ),
        (
            "restarted on its own line",
            past.clone(),
            Some(held(4, Vec::new())),
            true,
        ),
        (
            "retired",
            past.clone(),
            Some(passed(3, None, Vec::new())),
            false,
        ),
        (
            "held the line again, then moved on",
            past,
            Some(passed(9, Some(machine('c')), vec![gone_past])),
            false,
        ),
    ];
    for (case, choice, own, blocked) in cases {
        assert_eq!(
            super::blocked(&choice, own.as_ref()).is_some(),
            blocked,
            "{case}"
        );
    }
}

#[test]
fn a_deploy_holds_a_failover_back_only_while_the_server_it_went_past_runs_its_service() {
    let old_copy = |old_writer: Option<OldWriter>, unanswered| DeployWarning::OldCopy {
        service: ServiceName::parse("db").unwrap(),
        on: "c".to_owned(),
        machine_id: machine('c'),
        birth: birth(),
        number: 2,
        branch: None,
        unanswered,
        held_back: false,
        old_writer,
    };
    let writer = |running, retired| {
        Some(OldWriter {
            on: "a".to_owned(),
            machine_id: machine('a'),
            running,
            retired,
        })
    };
    for (case, warning, held) in [
        ("runs", old_copy(writer(true, false), false), true),
        ("stopped", old_copy(writer(false, false), false), false),
        ("retired", old_copy(writer(false, true), false), false),
        ("silent", old_copy(None, true), false),
    ] {
        let holds = failover_holds(&[warning]);
        assert_eq!(
            holds.get(&ServiceName::parse("db").unwrap()),
            held.then(|| crate::deploy::FailoverHold {
                writer: "a".to_owned(),
                on: "c".to_owned(),
                on_id: machine('c'),
                running: true,
                dropped: false,
                origins: Vec::new(),
            })
            .as_ref(),
            "{case}"
        );
    }
}

#[test]
fn a_dropped_failover_holds_a_deploy_back_while_the_server_it_went_past_answers() {
    let branch = Some(StepDigest::of("confirmation"));
    let dropped = |skipped: &[(char, u64)]| {
        let Record::Passed(passed) = passed_to(3, None) else {
            unreachable!()
        };
        kept(Record::Passed(Passed {
            never_started: true,
            branch,
            skipped: skipped
                .iter()
                .map(|(fill, number)| Skipped {
                    machine: machine(*fill),
                    number: Number(*number),
                })
                .collect(),
            service: Some(QualifiedService::new(
                app(),
                ServiceName::parse("db").unwrap(),
            )),
            ..passed
        }))
    };
    let running = |status: Option<BatonStatus>| {
        status.map(|status| BatonStatus {
            running: vec![birth()],
            ..status
        })
    };
    let hold = |running| crate::deploy::FailoverHold {
        writer: "a".to_owned(),
        on: "c".to_owned(),
        on_id: machine('c'),
        running,
        dropped: true,
        origins: Vec::new(),
    };
    for (case, writer, failover, held) in [
        (
            "runs",
            running(kept(held(1, None, &[]))),
            dropped(&[('a', 1)]),
            Some(hold(true)),
        ),
        (
            "stopped",
            kept(held(1, None, &[])),
            dropped(&[('a', 1)]),
            Some(hold(false)),
        ),
        ("silent", None, dropped(&[('a', 1)]), None),
        (
            "retired",
            kept(passed_to(2, None)),
            dropped(&[('a', 1)]),
            None,
        ),
        (
            "another wrote after it",
            running(kept(held(1, None, &[]))),
            dropped(&[('a', 1), ('b', 2)]),
            None,
        ),
    ] {
        let seen = BTreeMap::from([
            (machine('a'), ("a".to_owned(), writer)),
            (machine('c'), ("c".to_owned(), failover)),
        ]);
        assert_eq!(
            dropped_failovers(&seen, &app())
                .get(&ServiceName::parse("db").unwrap())
                .cloned(),
            held,
            "{case}"
        );
    }
}
