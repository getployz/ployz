use ployz_core::{
    CopyRefusal, DeploymentLogId, DockerVolumeName, SetVolumeCopyRefused, SnapshotGuid,
    VolumeOrigin,
    baton::{Held, MachineIds, Mount, Number, Pass, Passed, Passing, Record, ServiceBirth, To},
};
use serde_json::{Value, json};

use super::super::rule_grant::tests::fixture;
use super::Error;
use crate::volume_copy::{INSPECT_ROUTE, WRITER_ROUTE};

fn held(origin: VolumeOrigin) -> Held<MachineIds> {
    Held {
        never_started: false,
        number: Number(4),
        branch: None,
        owner: DeploymentLogId::parse("r1").unwrap(),
        volumes: vec![Mount {
            volume: origin,
            point: Some(SnapshotGuid::new(7)),
        }],
        started: Vec::new(),
        skipped: Vec::new(),
        fault: None,
        served: false,
        service: None,
        moved: false,
    }
}

/// What a pass of `held` to another Server leaves here: it gave `held`'s Volumes away.
fn passed(held: &Held<MachineIds>, successor: VolumeOrigin) -> Record<MachineIds> {
    Record::Passed(Passed {
        number: held.number,
        branch: None,
        run: held.owner.clone(),
        successor: Some(ployz_core::MachineId::random()),
        volumes: vec![Mount {
            volume: successor,
            point: Some(SnapshotGuid::new(7)),
        }],
        skipped: Vec::new(),
        gave: held.volumes.iter().map(|mount| mount.volume).collect(),
        service: None,
        signed: true,
        never_started: false,
    })
}

/// What a Retire of `held` leaves here: it gave `held`'s Volumes to no one.
fn retired(held: &Held<MachineIds>) -> Record<MachineIds> {
    Record::Passed(Passed {
        number: held.number,
        branch: None,
        run: held.owner.clone(),
        successor: None,
        volumes: Vec::new(),
        skipped: Vec::new(),
        gave: held.volumes.iter().map(|mount| mount.volume).collect(),
        service: None,
        signed: false,
        never_started: false,
    })
}

/// A Writer want with no start, as a Release sends, against `copy` on a Server keeping
/// `record`: whether it reached the plugin's Writer route, and its answer.
async fn release(
    record: Option<Record<MachineIds>>,
    (copy, expect): (&Value, &Value),
) -> (bool, Result<(), Error>) {
    let fixture = fixture().await;
    let dir = crate::test_dir::TestDir::new("parked-root");
    std::fs::create_dir_all(&dir.0).unwrap();
    let (runtime, _docker) =
        crate::docker::test_support::fake_runtime_with(Default::default()).await;
    if let Some(record) = record {
        let birth = ServiceBirth {
            namespace: ployz_core::Namespace::parse("app").unwrap(),
            made_at: ployz_core::authority::Timestamp::from_millis(1).unwrap(),
            nonce: ployz_core::BirthNonce::from_bytes([3; 16]),
        };
        runtime
            .lifecycle()
            .keep_baton(&birth, &record)
            .await
            .unwrap();
    }
    let plugin = crate::storage::test_support::FakePlugin::default();
    plugin.reply(INSPECT_ROUTE, json!({"Ok": copy}));
    plugin.reply(
        WRITER_ROUTE,
        json!({"Ok": {"kind": "root", "readonly": false, "epoch": 2, "seed": false,
            "newest": {"name": "f-1", "guid": "7", "created_unix_seconds": 1}}}),
    );
    let (served, _server) = plugin.serve(&dir.0);
    let machine = fixture
        .machine
        .clone()
        .with_containers(Some(runtime))
        .with_plugin(served);
    let answer = machine
        .set_volume_copy(
            serde_json::from_value(json!({"name": "app_data", "expect": expect,
                "want": {"kind": "writer", "at": "7", "epoch": 2}}))
            .unwrap(),
        )
        .await
        .map(drop);
    let promoted = plugin
        .calls
        .lock()
        .unwrap()
        .iter()
        .any(|(route, _)| route == WRITER_ROUTE);
    (promoted, answer)
}

/// A pass to another Server or a Retire leaves the copies it gave read-only, and only
/// a take of the Baton makes them writable again. A Writer want, as a Release of the
/// copy sends, never does, whether the copy is the read-only root the pass left or a
/// slot; a copy a Baton record here holds, or no record names, promotes as before.
#[tokio::test]
async fn a_copy_a_baton_handed_on_stays_read_only_until_the_baton_comes_back() {
    let name = DockerVolumeName::parse("app_data").unwrap();
    let origin = VolumeOrigin::legacy(&name);
    let other = VolumeOrigin::legacy(&DockerVolumeName::parse("app_logs").unwrap());
    let newest = json!({"name": "f-1", "guid": "7", "created_unix_seconds": 1});
    let root = json!({"kind": "root", "readonly": true, "epoch": 2, "seed": false,
        "newest": newest, "origin": origin});
    let root = (&root, &json!({"kind": "writer", "epoch": 2}));
    let slot = json!({"kind": "slot", "slot": "1", "readonly": true, "newest": newest,
        "resume_token": null, "pull": null, "origin": origin});
    let slot = (
        &slot,
        &json!({"kind": "mirror", "newest": "7", "slot": "1"}),
    );
    let mine = held(origin);
    let passing = Record::Passing(Passing {
        held: mine.clone(),
        pass: Pass {
            number: mine.number,
            to: To::Machine(ployz_core::MachineId::random()),
            run: mine.owner.clone(),
            volumes: vec![Mount {
                volume: other,
                point: None,
            }],
            signed: true,
        },
    });
    let table = [
        ("passed, root", Some(passed(&mine, other)), root, false),
        ("passed, slot", Some(passed(&mine, other)), slot, false),
        ("passing", Some(passing), root, false),
        ("retired", Some(retired(&mine)), root, false),
        ("held", Some(Record::Held(mine.clone())), root, true),
        ("another's", Some(passed(&held(other), other)), root, true),
        ("none", None, root, true),
    ];
    for (case, record, copy, promotes) in table {
        let (promoted, answer) = release(record, copy).await;
        assert_eq!(promoted, promotes, "{case}: {answer:?}");
        if promotes {
            assert!(answer.is_ok(), "{case}: {answer:?}");
        } else {
            // A structured refusal that names the read-only copy it kept, so a Release
            // reads it as nothing changed, never as a writer whose Service failed to start.
            let Err(Error::StoragePreparation(refused)) = answer else {
                panic!("{case}: {answer:?}");
            };
            assert_eq!(refused.code, ployz_core::RpcErrorCode::Conflict, "{case}");
            assert!(
                refused.message.contains("app_data stays read-only"),
                "{case}: {refused:?}"
            );
            assert_eq!(
                serde_json::from_value::<SetVolumeCopyRefused>(refused.details).unwrap(),
                SetVolumeCopyRefused {
                    reason: CopyRefusal::NoTransition,
                    copy: serde_json::from_value(copy.0.clone()).unwrap(),
                    floor: None,
                    holder: None,
                },
                "{case}"
            );
        }
    }
}
