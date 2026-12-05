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

fn kept(record: Record<MachineIds>) -> Option<Vec<KeptBaton>> {
    Some(vec![KeptBaton {
        birth: birth(),
        record,
    }])
}

fn found(seen: Vec<(char, Option<Vec<KeptBaton>>)>) -> Vec<(MachineId, u64, bool)> {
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
                unanswered,
                ..
            } = warning
            {
                Some((machine_id, number, unanswered))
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
    assert_eq!(copies, vec![(machine('b'), 3, false)]);
}

#[test]
fn a_plan_shows_a_skipped_server_that_isnt_answering_and_none_once_retired() {
    let branch = Some(StepDigest::of("confirmation"));
    assert_eq!(
        found(vec![('a', None), ('c', kept(held(3, branch, &[('a', 2)])))]),
        vec![(machine('a'), 2, true)]
    );
    assert!(
        found(vec![
            ('a', kept(passed_to(2, None))),
            ('c', kept(held(3, branch, &[('a', 2)]))),
        ])
        .is_empty()
    );
}
