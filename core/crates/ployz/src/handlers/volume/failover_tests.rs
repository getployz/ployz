use ployz_core::{
    BirthNonce, DeployWarning, DockerVolumeName, MachineId, Namespace, ServiceName, SlotId,
    SnapshotGuid,
    authority::{SkippedHolder, Timestamp},
    baton::ServiceBirth,
};
use ployz_store::VolumeName;

use super::{OldCopy, Pending, may_have_landed, old_copy, only_service, pick, resumes};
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
        blocked: (server == 'a').then(|| "an earlier start went past db-a".to_owned()),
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
    let past = || {
        let mut newest = choice('b', 2_000);
        newest.blocked = Some("an earlier start went past db-b".to_owned());
        vec![newest, choice('c', 1_000)]
    };
    assert_eq!(pick(past(), None, &volume).unwrap().server, machine('c'));
    assert!(pick(past(), Some("db-b"), &volume).is_err());
    assert!(pick(vec![choice('a', 3_000)], None, &volume).is_err());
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
        branch: Some(ployz_core::authority::StepDigest::of(service)),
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
            branch: Some(ployz_core::authority::StepDigest::of("db")),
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

#[test]
fn a_step_sent_without_an_answer_is_sent_again_by_the_next_run_until_a_server_refuses_it() {
    let dir = tempfile::tempdir().unwrap();
    let steps = dir.path().join("pending-steps");
    let volume = DockerVolumeName::parse("app_vol-data").unwrap();
    let step: ployz_core::authority::Signed<ployz_core::authority::ConfirmationStep> =
        serde_json::from_value(serde_json::json!({ "body": "{}", "signatures": [] })).unwrap();
    let cluster = ployz_core::SealingPublicKey::from_bytes([1; 32]);
    let at = |cluster: &ployz_core::SealingPublicKey, kind: &str| {
        Pending::at(&steps, cluster, kind, (&volume, "failover of data"))
    };
    let pending = at(&cluster, "failover").unwrap();
    assert_eq!(pending.step(), None);
    pending.keep(&step).unwrap();
    assert!(at(&cluster, "failover").is_err());
    assert_eq!(at(&cluster, "start-anyway").unwrap().step(), None);
    let elsewhere = ployz_core::SealingPublicKey::from_bytes([2; 32]);
    assert_eq!(at(&elsewhere, "failover").unwrap().step(), None);
    drop(pending);
    let pending = at(&cluster, "failover").unwrap();
    assert_eq!(pending.step(), Some(step.clone()));
    let other: ployz_core::authority::Signed<ployz_core::authority::ConfirmationStep> =
        serde_json::from_value(serde_json::json!({ "body": "{\"other\":1}", "signatures": [] }))
            .unwrap();
    pending.done(&other).unwrap();
    assert_eq!(pending.step(), Some(step.clone()));
    pending.done(&step).unwrap();
    assert_eq!(pending.step(), None);
    let lost = ployz_core::RpcError::new(ployz_core::RpcErrorCode::Unavailable, "lost");
    let failed = ployz_core::RpcError::new(ployz_core::RpcErrorCode::Internal, "zfs");
    let refused = ployz_core::RpcError::new(ployz_core::RpcErrorCode::Conflict, "refused");
    assert!(may_have_landed(&lost));
    assert!(may_have_landed(&failed));
    assert!(!may_have_landed(&refused));
}

#[test]
fn a_rerun_naming_another_server_never_resends_the_earlier_step() {
    let mut body = ployz_core::authority::ConfirmationStep {
        cluster: ployz_core::SealingPublicKey::from_bytes([1; 32]),
        namespace: Namespace::parse("app").unwrap(),
        proposal: ployz_core::authority::ProposalRef {
            operation: ployz_core::OperationId::parse("0f8fad5bd9cb469fa16570867728950e").unwrap(),
            index: 0,
        },
        signer: ployz_core::authority::SignerKey::Passkey(
            ployz_core::authority::OwnPrompt::Passkey,
        ),
        service: ServiceName::parse("db").unwrap(),
        birth: birth(3),
        skipped: SkippedHolder {
            machine: machine('a'),
            number: 5,
        },
        before: Vec::new(),
        handing_to: None,
        target: machine('b'),
        volumes: Vec::new(),
    };
    let db = ServiceName::parse("db").unwrap();
    assert!(resumes(&body, &db, None));
    assert!(resumes(&body, &db, Some(machine('b'))));
    assert!(!resumes(&body, &db, Some(machine('c'))));
    assert!(!resumes(&body, &ServiceName::parse("web").unwrap(), None));
    body.target = machine('c');
    assert!(resumes(&body, &db, Some(machine('c'))));
}
