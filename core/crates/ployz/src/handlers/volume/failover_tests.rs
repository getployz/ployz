use ployz_core::{
    BirthNonce, DeployWarning, DockerVolumeName, MachineId, Namespace, ServiceName, SlotId,
    SnapshotGuid,
    authority::{SkippedHolder, Timestamp},
    baton::ServiceBirth,
};
use ployz_store::VolumeName;

use super::{OldCopy, old_copy, only_service, pick};
use crate::failover::FailoverChoice;

fn machine(fill: char) -> MachineId {
    MachineId::parse(fill.to_string().repeat(32)).unwrap()
}

fn birth(fill: u8) -> ServiceBirth {
    ServiceBirth {
        namespace: Namespace::parse("app").unwrap(),
        made_at: Timestamp::from_millis(1).unwrap(),
        nonce: BirthNonce::from_bytes([fill; 16]),
    }
}

fn choice(server: char, taken_at: u64) -> FailoverChoice {
    FailoverChoice {
        server: machine(server),
        server_name: format!("db-{server}"),
        volume: DockerVolumeName::parse("app_data").unwrap(),
        slot: SlotId::new(1),
        point: SnapshotGuid::new(taken_at),
        taken_at: Timestamp::from_millis(taken_at).unwrap(),
        birth: birth(4),
        skipped: SkippedHolder {
            machine: machine('a'),
            number: 7,
        },
        before: Vec::new(),
    }
}

#[test]
fn a_failover_takes_the_mirror_named_with_to_else_the_newest() {
    let volume = VolumeName::parse("data").unwrap();
    let choices = || vec![choice('b', 2_000), choice('c', 1_000)];
    assert_eq!(pick(choices(), None, &volume).unwrap().server, machine('b'));
    assert_eq!(
        pick(choices(), Some("db-c"), &volume).unwrap().server,
        machine('c')
    );
    assert_eq!(
        pick(choices(), Some(&"c".repeat(32)), &volume)
            .unwrap()
            .server,
        machine('c')
    );
    assert!(pick(choices(), Some("db-d"), &volume).is_err());
    assert!(pick(Vec::new(), None, &volume).is_err());
}

#[test]
fn a_retire_stops_only_the_old_copy_of_the_volumes_service_on_the_named_server() {
    let db = ServiceName::parse("db").unwrap();
    let old = |service: &str, on: char, fill: u8, number: u64| DeployWarning::OldCopy {
        service: ServiceName::parse(service).unwrap(),
        on: format!("db-{on}"),
        machine_id: machine(on),
        birth: birth(fill),
        number,
        unanswered: false,
        held_back: false,
    };
    let warnings = vec![
        old("web", 'a', 5, 3),
        old("db", 'b', 6, 4),
        old("db", 'a', 4, 7),
    ];
    assert_eq!(
        old_copy(warnings.clone(), machine('a'), &db),
        Some(OldCopy {
            birth: birth(4),
            number: 7,
            unanswered: false,
        })
    );
    assert_eq!(old_copy(warnings, machine('c'), &db), None);
}

#[test]
fn only_a_volume_one_service_mounts_starts_somewhere_else() {
    let volume = VolumeName::parse("data").unwrap();
    let db = ServiceName::parse("db").unwrap();
    let web = ServiceName::parse("web").unwrap();
    assert_eq!(only_service(&volume, [&db, &db].into_iter()).unwrap(), db);
    assert!(only_service(&volume, [&db, &web].into_iter()).is_err());
    assert!(only_service(&volume, std::iter::empty()).is_err());
}
