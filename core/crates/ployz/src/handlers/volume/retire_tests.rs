use ployz_core::{
    BirthNonce, DeployWarning, MachineId, Namespace, ServiceName,
    authority::{SkippedHolder, Timestamp},
    baton::ServiceBirth,
};
use ployz_store::VolumeName;

use super::{OldCopy, failover_beside, failover_discard, old_copy, only_service, staged_failover};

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
        old_writer: None,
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
            old_writer: None,
        })
    );
    assert_eq!(old_copy(warnings, machine('c'), &db), None);
}

#[test]
fn a_retire_of_the_old_writer_points_at_the_failover_that_never_started() {
    let db = ServiceName::parse("db").unwrap();
    let failover = |machine_id: MachineId, running: bool| DeployWarning::OldCopy {
        service: db.clone(),
        on: "db-c".to_owned(),
        machine_id: machine('c'),
        birth: birth(4),
        number: 8,
        branch: Some(ployz_core::authority::StepDigest::of("db")),
        unanswered: false,
        held_back: false,
        old_writer: Some(ployz_core::OldWriter {
            on: "db-a".to_owned(),
            machine_id,
            running,
            retired: false,
        }),
    };
    let running = vec![failover(machine('a'), true)];
    assert!(failover_beside(&running, machine('a'), &db).is_some());
    assert_eq!(failover_beside(&running, machine('c'), &db), None);
    assert_eq!(
        failover_beside(&running, machine('a'), &ServiceName::parse("web").unwrap()),
        None
    );
    let namesake = vec![failover(machine('b'), true)];
    assert_eq!(failover_beside(&namesake, machine('a'), &db), None);
    assert_eq!(
        old_copy(running, machine('c'), &db).and_then(|old| old.old_writer),
        Some(ployz_core::OldWriter {
            on: "db-a".to_owned(),
            machine_id: machine('a'),
            running: true,
            retired: false,
        })
    );
}

#[test]
fn only_a_volume_one_service_mounts_names_the_old_copy_to_retire() {
    let volume = VolumeName::parse("data").unwrap();
    let db = ServiceName::parse("db").unwrap();
    let web = ServiceName::parse("web").unwrap();
    assert_eq!(only_service(&volume, [&db, &db].into_iter()).unwrap(), db);
    assert!(only_service(&volume, [&db, &web].into_iter()).is_err());
    assert!(only_service(&volume, std::iter::empty()).is_err());
}

fn local_store() -> (std::sync::Arc<ployz_store::ConfigStore>, ployz_store::Actor) {
    let who = ployz_store::Actor::system(
        ployz_store::OrganizationId::parse(crate::handlers::store::LOCAL_ORGANIZATION).unwrap(),
    );
    let local = std::sync::Arc::new(
        ployz_store::ConfigStore::open(
            "sqlite::memory:",
            ployz_store::SealingKey::new(&[7; 32]).unwrap(),
        )
        .unwrap(),
    );
    local
        .write(
            &who,
            &ployz_store::CreateProject {
                id: ployz_store::ProjectId::parse(crate::handlers::store::mint()).unwrap(),
                name: ployz_store::ProjectName::parse("shop").unwrap(),
                default_environment: ployz_store::EnvironmentId::parse(
                    crate::handlers::store::mint(),
                )
                .unwrap(),
                region: None,
            },
        )
        .unwrap();
    (local, who)
}

#[test]
fn a_recorded_failover_that_never_started_is_undone_whole_by_its_origin() {
    use ployz_core::authority::{
        ConfirmationStep, ConfirmationTerms, ConfirmedMirror, ConfirmedVolume, Signed, Signer,
        SignerKey,
    };
    let (local, who) = local_store();
    let environment = ployz_store::EnvironmentRef::default();
    let db = ServiceName::parse("db").unwrap();
    let data = VolumeName::parse("data").unwrap();
    local
        .write(
            &who,
            &ployz_store::CreateService {
                id: ployz_store::ServiceLineageId::parse(crate::handlers::store::mint()).unwrap(),
                environment: environment.clone(),
                name: db.clone(),
                image: Some("postgres:17".into()),
                template: None,
            },
        )
        .unwrap();
    local
        .write(
            &who,
            &ployz_store::CreateVolume {
                id: ployz_store::VolumeId::parse(crate::handlers::store::mint()).unwrap(),
                environment: environment.clone(),
                name: data.clone(),
                storage: ployz_core::config::VolumeKind::Docker {},
                shared_writes: false,
                storage_locked: false,
                restored_from: None,
                mounts: vec![ployz_store::Mount {
                    service: db.clone(),
                    path: "/data".into(),
                }],
            },
        )
        .unwrap();
    ployz_store::testing::backend::deploy(&local, &who, "production", 1);
    let staged = local
        .write(
            &who,
            &ployz_store::RestoreVolume {
                id: ployz_store::VolumeId::parse(crate::handlers::store::mint()).unwrap(),
                environment: environment.clone(),
                volume: data.clone(),
                at: 1_700_000_000,
                name: None,
                keep_as_new: false,
            },
        )
        .unwrap();
    let origin = ployz_core::VolumeOrigin::of(&staged.birth).unwrap();
    let signer = Signer::from_seed(&[7; 32]);
    let terms = ConfirmationTerms {
        cluster: ployz_core::SealingPublicKey::from_bytes([5; 32]),
        namespace: staged.namespace.clone(),
        service: db.clone(),
        birth: birth(1),
        skipped: SkippedHolder {
            machine: machine('a'),
            number: 7,
        },
        before: Vec::new(),
        handing_to: None,
        target: machine('c'),
        volumes: vec![ConfirmedVolume {
            name: staged.into.clone(),
            origin,
            point: ployz_core::SnapshotGuid::new(42),
            taken_at: Timestamp::from_millis(1_700_000_000_000).unwrap(),
            mirror: Some(ConfirmedMirror {
                of: staged.source.clone(),
                slot: ployz_core::SlotId::new(9),
            }),
        }],
        operation: ployz_core::OperationId::parse("0f8fad5bd9cb469fa16570867728950e").unwrap(),
        issued_at: Timestamp::from_millis(1_000).unwrap(),
        expires_at: Timestamp::from_millis(2_000).unwrap(),
    };
    let (body, bundle) =
        ConfirmationStep::drafted(&terms, SignerKey::Device(signer.public().into())).unwrap();
    local
        .write(
            &who,
            &ployz_store::RecordFailover {
                environment: environment.clone(),
                step: Signed::proposed(&body, Signed::sign(&bundle, &signer).unwrap()).unwrap(),
            },
        )
        .unwrap();
    let restored = staged.volume.name.clone();
    let listed = local
        .read(&who, &ployz_store::VolumesQuery::default())
        .unwrap();
    assert_eq!(
        staged_failover(&listed.volumes, &restored, &[origin]),
        Some(data.clone())
    );
    let other = ployz_core::VolumeOrigin::legacy(&staged.into);
    assert_eq!(staged_failover(&listed.volumes, &restored, &[other]), None);

    local
        .write(
            &who,
            &failover_discard(&environment, &db, (&restored, &data)).unwrap(),
        )
        .unwrap();
    let listed = local
        .read(&who, &ployz_store::VolumesQuery::default())
        .unwrap();
    assert!(
        listed
            .volumes
            .iter()
            .all(|listing| listing.volume.name != restored),
        "{listed:?}"
    );
    let kept = listed
        .volumes
        .iter()
        .find(|listing| listing.volume.name == data)
        .unwrap();
    assert_eq!(
        kept.mounts,
        [ployz_store::Mount {
            service: db,
            path: "/data".into(),
        }]
    );
}
