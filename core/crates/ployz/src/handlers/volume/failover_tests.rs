use ployz_core::{
    BirthNonce, DeployWarning, DockerVolumeName, MachineId, Namespace, ServiceName, SlotId,
    SnapshotGuid,
    authority::{SkippedHolder, Timestamp},
    baton::ServiceBirth,
};
use ployz_store::VolumeName;

use super::{
    OldCopy, Pending, failover_beside, failover_discard, in_the_way, may_have_landed, old_copy,
    only_service, pick, record_start_anyway, resumes, service_of, signed_confirmation,
    staged_failover,
};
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

fn cloud_recording(
    environment: serde_json::Value,
) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    let written = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = std::sync::Arc::clone(&written);
    let cloud = crate::cloud::account::testing::fake_cloud(move |route, body| match route {
        "POST /api/config/write" => {
            seen.lock().unwrap().push(body.to_owned());
            (
                200,
                serde_json::json!({
                    "written": "started_anyway",
                    "environment": environment.clone(),
                    "volumes": [],
                    "staged": [],
                }),
            )
        }
        other => panic!("unexpected {other}"),
    });
    (cloud, written)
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

fn environment_summary() -> serde_json::Value {
    let (local, who) = local_store();
    let view = local
        .read(&who, &ployz_store::VolumesQuery::default())
        .unwrap();
    serde_json::to_value(view.environment).unwrap()
}

fn start_anyway_step() -> ployz_core::authority::Signed<ployz_core::authority::ConfirmationStep> {
    let terms = ployz_core::authority::ConfirmationTerms {
        cluster: ployz_core::SealingPublicKey::from_bytes([1; 32]),
        namespace: Namespace::parse("app").unwrap(),
        service: ServiceName::parse("db").unwrap(),
        birth: birth(3),
        skipped: SkippedHolder {
            machine: machine('a'),
            number: 5,
        },
        before: Vec::new(),
        handing_to: None,
        target: machine('b'),
        volumes: vec![ployz_core::authority::ConfirmedVolume {
            name: DockerVolumeName::parse("app_vol-data").unwrap(),
            origin: ployz_core::VolumeOrigin::parse(&"c".repeat(64)).unwrap(),
            point: SnapshotGuid::new(42),
            taken_at: Timestamp::from_millis(1_000).unwrap(),
            mirror: None,
        }],
        operation: ployz_core::OperationId::parse("0f8fad5bd9cb469fa16570867728950e").unwrap(),
        issued_at: Timestamp::from_millis(1_000).unwrap(),
        expires_at: Timestamp::from_millis(2_000).unwrap(),
    };
    signed_confirmation(&ployz_core::authority::Signer::from_seed(&[7; 32]), &terms).unwrap()
}

/// Server `b`, the one a start-anyway hands the baton to, reached over its own connection.
fn taking_server(
    runtime: &tokio::runtime::Runtime,
    took: std::sync::Arc<std::sync::Mutex<usize>>,
) -> crate::connect::Client {
    use ployz_core::{RpcRequestBody, RpcResponse};
    let (mut client, _server) = runtime.block_on(crate::connect::test_support::rpc_client(
        move |rpc: tonic::Request<ployz_core::OpaquePayload>| {
            let took = std::sync::Arc::clone(&took);
            async move {
                let RpcRequestBody::BatonHand(_) = rpc.into_inner().decode_request().unwrap().body
                else {
                    panic!("only the confirmation is sent")
                };
                *took.lock().unwrap() += 1;
                let response = RpcResponse::from(ployz_core::baton::BatonHanded::Taken {
                    number: ployz_core::baton::Number(6),
                });
                Ok(tonic::Response::new(response.encode().unwrap()))
            }
        },
    ));
    client.enter_at(machine('b'));
    client
}

#[test]
fn a_start_anyway_the_server_took_is_recorded_in_cloud() {
    let runtime = crate::handlers::runtime().unwrap();
    let took = std::sync::Arc::new(std::sync::Mutex::new(0));
    let client = taking_server(&runtime, std::sync::Arc::clone(&took));
    let (cloud, written) = cloud_recording(environment_summary());
    let matches = crate::cli::command()
        .try_get_matches_from(["ployz", "volume", "start-anyway", "data", "--on", "db-b"])
        .unwrap();
    let store = crate::handlers::store::Store::for_test(
        crate::handlers::store::Backend::Cloud(
            crate::handlers::runtime().unwrap(),
            crate::cloud::account::testing::token(&cloud),
        ),
        &matches,
    );
    let dir = tempfile::tempdir().unwrap();
    let volume = DockerVolumeName::parse("app_vol-data").unwrap();
    let cluster = ployz_core::SealingPublicKey::from_bytes([1; 32]);
    let pending = Pending::at(
        dir.path(),
        &cluster,
        "start-anyway",
        (&volume, "Start anyway"),
    )
    .unwrap();
    let step = start_anyway_step();
    let started = pending
        .finish(&runtime, &client, step.clone(), |step| {
            record_start_anyway(&store, &ployz_store::EnvironmentRef::default(), step).map(drop)
        })
        .map_err(crate::handlers::Error::from)
        .unwrap();
    assert_eq!(started.number, 6);
    assert_eq!(*took.lock().unwrap(), 1);
    let written = written.lock().unwrap();
    assert_eq!(written.len(), 1);
    let command: serde_json::Value = serde_json::from_str(written.first().unwrap()).unwrap();
    assert_eq!(
        command.get("command"),
        Some(&serde_json::json!("record_start_anyway"))
    );
    assert_eq!(
        command.get("step"),
        Some(&serde_json::to_value(&step).unwrap())
    );
    assert_eq!(pending.step(), None);
}

#[test]
fn a_rerun_after_a_start_anyway_cloud_never_recorded_resends_it_and_records_it() {
    let runtime = crate::handlers::runtime().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let volume = DockerVolumeName::parse("app_vol-data").unwrap();
    let cluster = ployz_core::SealingPublicKey::from_bytes([1; 32]);
    let at = || {
        Pending::at(
            dir.path(),
            &cluster,
            "start-anyway",
            (&volume, "Start anyway"),
        )
    };
    let step = start_anyway_step();
    let unrecorded = at().unwrap();
    unrecorded.keep(&step).unwrap();
    drop(unrecorded);

    let took = std::sync::Arc::new(std::sync::Mutex::new(0));
    let client = taking_server(&runtime, std::sync::Arc::clone(&took));
    let (cloud, written) = cloud_recording(environment_summary());
    let matches = crate::cli::command()
        .try_get_matches_from(["ployz", "volume", "start-anyway", "data", "--on", "db-b"])
        .unwrap();
    let store = crate::handlers::store::Store::for_test(
        crate::handlers::store::Backend::Cloud(
            crate::handlers::runtime().unwrap(),
            crate::cloud::account::testing::token(&cloud),
        ),
        &matches,
    );
    let rerun = at().unwrap();
    let saved = rerun
        .step()
        .expect("the unrecorded step stays on this computer");
    assert_eq!(saved, step);
    rerun
        .finish(&runtime, &client, saved, |step| {
            record_start_anyway(&store, &ployz_store::EnvironmentRef::default(), step).map(drop)
        })
        .map_err(crate::handlers::Error::from)
        .unwrap();
    assert_eq!(*took.lock().unwrap(), 1);
    assert_eq!(written.lock().unwrap().len(), 1);
    assert_eq!(rerun.step(), None);
}

fn restored_in_place_of_data() -> (ployz_store::VolumesView, VolumeName) {
    let (local, who) = local_store();
    let environment = ployz_store::EnvironmentRef::default();
    local
        .write(
            &who,
            &ployz_store::CreateService {
                id: ployz_store::ServiceLineageId::parse(crate::handlers::store::mint()).unwrap(),
                environment: environment.clone(),
                name: ServiceName::parse("db").unwrap(),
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
                name: VolumeName::parse("data").unwrap(),
                storage: ployz_core::config::VolumeKind::Docker {},
                shared_writes: false,
                storage_locked: false,
                restored_from: None,
                mounts: vec![ployz_store::Mount {
                    service: ServiceName::parse("db").unwrap(),
                    path: "/data".into(),
                }],
            },
        )
        .unwrap();
    let staged = local
        .write(
            &who,
            &ployz_store::RestoreVolume {
                id: ployz_store::VolumeId::parse(crate::handlers::store::mint()).unwrap(),
                environment,
                volume: VolumeName::parse("data").unwrap(),
                at: 1_700_000_000,
                name: None,
                keep_as_new: false,
            },
        )
        .unwrap();
    let listed = local
        .read(&who, &ployz_store::VolumesQuery::default())
        .unwrap();
    (listed, staged.volume.name)
}

#[test]
fn start_anyway_refuses_before_sending_while_a_staged_restore_holds_the_mount() {
    let (listed, restored) = restored_in_place_of_data();
    let data = VolumeName::parse("data").unwrap();
    let root = crate::cli::command()
        .try_get_matches_from([
            "ployz",
            "volume",
            "start-anyway",
            "data",
            "--on",
            "db-b",
            "--project",
            "shop",
            "--env",
            "staging",
        ])
        .unwrap();
    let matches = crate::handlers::leaf_matches(&root);
    let refused = in_the_way(matches, &listed.volumes, &data)
        .unwrap_err()
        .report();
    assert_eq!(refused.code, ployz_core::RpcErrorCode::Conflict);
    for command in [
        "ployz volume failover data --project shop --env staging".to_owned(),
        format!("ployz discard volumes.{restored} --project shop --env staging"),
        "ployz discard db.mounts.data --project shop --env staging".to_owned(),
    ] {
        assert!(refused.message.contains(&command), "{}", refused.message);
    }
    assert!(in_the_way(matches, &listed.volumes, &restored).is_ok());
}

#[test]
fn a_failover_cloud_recorded_but_this_computer_still_holds_resumes_by_its_saved_service() {
    let (listed, _) = restored_in_place_of_data();
    let mut listed = serde_json::to_value(listed).unwrap();
    for listing in listed
        .get_mut("volumes")
        .and_then(serde_json::Value::as_array_mut)
        .unwrap()
    {
        if let Some(restore) = listing
            .get_mut("restore")
            .and_then(serde_json::Value::as_object_mut)
        {
            restore.insert("state".into(), serde_json::json!("ready"));
        }
    }
    let listed: ployz_store::VolumesView = serde_json::from_value(listed).unwrap();
    let data = VolumeName::parse("data").unwrap();
    let db = ServiceName::parse("db").unwrap();
    assert!(service_of(&data, &listed.volumes, None).is_err());
    assert_eq!(service_of(&data, &listed.volumes, Some(&db)).unwrap(), db);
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
