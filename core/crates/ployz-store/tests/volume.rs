#![expect(
    clippy::indexing_slicing,
    reason = "Fixed test fixtures use indexing; missing entries must fail the test."
)]
//! Volumes, mounts and the destructive review of a Deploy that deletes data, through
//! the Store's interface only, on SQLite and on Postgres (see `backend`).

use ployz_core::config::{ReviewLifecycleKind, VolumeKind};
use ployz_core::{
    DeployOutcome, DeployPreview, DockerVolumeId, DockerVolumeName, MachineId,
    ProvisionedVolumeMaximumBytes, RpcError, RpcErrorCode, ServiceName, VolumeRemoval,
    VolumeRemovalOutcome,
};
use ployz_store::{
    Actor, Admit, Approval, ApprovalDigest, Batch, BatchCommand, Change, ConfigStore,
    CreateProject, CreateService, CreateVolume, DataEffect, Deploy, DeploymentId, DeploymentQuery,
    DeploymentStatus, DiffQuery, DiffView, Discard, Edit, EnvironmentId, EnvironmentQuery,
    EnvironmentRef, Mount, NodeStatus, OrganizationId, Outcome, PlanQuery, ProjectId, ProjectName,
    Publish, Published, RemovalsQuery, RemoveVolume, RenameVolume, Retry, RunEvidence, RunnerId,
    ServiceLineageId, SetVolumeSharedWrites, SetVolumeStorage, SettingPath, Trusted, VolumeId,
    VolumeListing, VolumeName, VolumeObservation, VolumeQuery, VolumesQuery,
};
use serde_json::{Value, json};

use ployz_store::testing::backend;

/// Items as their text, to compare with literals.
fn texts<T: ToString>(items: &[T]) -> Vec<String> {
    items.iter().map(ToString::to_string).collect()
}

const VOLUME: &str = "00000000-0000-4000-8000-000000000005";
const DOCKER_VOLUME: &str = "shop-production_vol-00000000-0000-4000-8000-000000000005";

/// A store with Project `shop`, Service `web` and Volume `data` mounted at `/data`.
fn shop() -> (ConfigStore, Actor) {
    let store = backend::open();
    let who = Actor::system(OrganizationId::parse("org").unwrap());
    store
        .write(
            &who,
            &CreateProject {
                id: ProjectId::parse("00000000-0000-4000-8000-000000000001").unwrap(),
                name: ProjectName::parse("shop").unwrap(),
                default_environment: EnvironmentId::parse("00000000-0000-4000-8000-000000000002")
                    .unwrap(),
                region: None,
            },
        )
        .unwrap();
    store
        .write(
            &who,
            &CreateService {
                id: ServiceLineageId::parse("00000000-0000-4000-8000-000000000003").unwrap(),
                environment: EnvironmentRef::default(),
                name: ServiceName::parse("web").unwrap(),
                image: Some("postgres:17".into()),
                template: None,
            },
        )
        .unwrap();
    let created = store
        .write(
            &who,
            &CreateVolume {
                shared_writes: false,
                storage_locked: false,
                restored_from: None,
                storage: ployz_core::config::VolumeKind::Docker {},
                id: VolumeId::parse(VOLUME).unwrap(),
                environment: EnvironmentRef::default(),
                name: VolumeName::parse("data").unwrap(),
                mounts: vec![Mount {
                    service: ServiceName::parse("web").unwrap(),
                    path: "/data".into(),
                }],
            },
        )
        .unwrap();
    assert_eq!(texts(&created.staged), ["volumes.data", "web.mounts.data"]);
    (store, who)
}

fn edit(store: &ConfigStore, who: &Actor, change: Change) -> Result<(), RpcError> {
    store
        .write(
            who,
            &Edit {
                environment: EnvironmentRef::default(),
                expect: None,
                changes: vec![change],
            },
        )
        .map(|_| ())
}

fn path(path: &str) -> SettingPath {
    SettingPath::parse(path).unwrap()
}

fn listed(store: &ConfigStore, who: &Actor) -> Vec<VolumeListing> {
    store.read(who, &VolumesQuery::default()).unwrap().volumes
}

fn diff(store: &ConfigStore, who: &Actor) -> DiffView {
    store.read(who, &DiffQuery::default()).unwrap()
}

fn id(n: u8) -> DeploymentId {
    DeploymentId::parse(format!("00000000-0000-4000-8000-0000000001{n:02}")).unwrap()
}

/// Admit Deployment `n` of every Service. Accepting losses confirms them as a person
/// would: with the version the refusal that listed them handed back.
fn admit(
    store: &ConfigStore,
    who: &Actor,
    n: u8,
    accept: &[&str],
    observed: Option<VolumeObservation>,
) -> Result<(), RpcError> {
    match admit_at(store, who, n, accept, observed.clone(), None) {
        Err(refused)
            if !accept.is_empty() && refused.code == RpcErrorCode::ConfirmationRequired =>
        {
            let version = refused.details["version"].as_str().unwrap().to_owned();
            admit_at(store, who, n, accept, observed, Some(version))
        }
        admitted => admitted,
    }
}

fn admit_at(
    store: &ConfigStore,
    who: &Actor,
    n: u8,
    accept: &[&str],
    observed: Option<VolumeObservation>,
    version: Option<String>,
) -> Result<(), RpcError> {
    admit_named(store, who, (n, &[]), accept, observed, version)
}

/// Admit Deployment `n` of `services`, every Service when it names none.
fn admit_named(
    store: &ConfigStore,
    who: &Actor,
    (n, services): (u8, &[&str]),
    accept: &[&str],
    observed: Option<VolumeObservation>,
    version: Option<String>,
) -> Result<(), RpcError> {
    store
        .write_trusted(
            who,
            &Admit::Deploy(Deploy {
                id: id(n),
                environment: EnvironmentRef::default(),
                services: services
                    .iter()
                    .map(|name| ServiceName::parse(*name).unwrap())
                    .collect(),
                version,
                upload: None,
                accept_volume_loss: accept
                    .iter()
                    .map(|name| VolumeName::parse(*name).unwrap())
                    .collect(),
                message: None,
                prune: false,
                no_prune: false,
                versions: Vec::new(),
                copies: Vec::new(),
                recreate: Vec::new(),
                rule: None,
                at: Default::default(),
                selected: Vec::new(),
            }),
            &Trusted {
                volumes: observed,
                ..Trusted::default()
            },
        )
        .map(|_| ())
}

fn machine(letter: char) -> MachineId {
    MachineId::parse(letter.to_string().repeat(32)).unwrap()
}

fn held(letter: char) -> DockerVolumeId {
    DockerVolumeId {
        machine_id: machine(letter),
        name: DockerVolumeName::parse(DOCKER_VOLUME).unwrap(),
    }
}

/// The Servers answered, and `holders` hold the Volume's data.
fn observed(holders: &[char]) -> VolumeObservation {
    VolumeObservation {
        sought: vec![DockerVolumeName::parse(DOCKER_VOLUME).unwrap()],
        held: holders.iter().map(|letter| held(*letter)).collect(),
        unanswered: Vec::new(),
        failure: None,
    }
}

/// The operation a preview of `web` plans.
fn remove_web() -> Value {
    json!({"type": "remove_container", "machine_id": "a".repeat(32), "container_id": "a".repeat(64)})
}

/// Claim Deployment `n` and record a Deploy Preview that plans `services`.
fn prepare(store: &ConfigStore, n: u8, services: &[&str]) -> ployz_store::Claimed {
    let runner = RunnerId::parse("runner").unwrap();
    let claimed = store.claim(&id(n), &runner).unwrap();
    let operations: Vec<Value> = services
        .iter()
        .enumerate()
        .map(|(index, service)| {
            json!({
                "index": index, "machine_id": "a".repeat(32), "service_name": service,
                "operation": remove_web(), "status": {"type": "pending"}
            })
        })
        .collect();
    let preview: DeployPreview = serde_json::from_value(json!({
        "namespace": "shop-production", "operations": operations,
        "warnings": [], "would_remove": [], "preserved_volumes": []
    }))
    .unwrap();
    store
        .record(&id(n), &runner, RunEvidence::Prepared(preview))
        .unwrap();
    claimed
}

/// Record that Deployment `n` succeeded at removing `web` and deleted `removed`.
fn execute(store: &ConfigStore, n: u8, removed: Vec<VolumeRemoval>) {
    let outcome: DeployOutcome<ployz_core::ExecutionError> =
        serde_json::from_value(json!({ "type": "success", "completed": [remove_web()] })).unwrap();
    store
        .record(
            &id(n),
            &RunnerId::parse("runner").unwrap(),
            RunEvidence::Executed {
                progress: Vec::new(),
                outcome: Box::new(outcome),
                removed,
            },
        )
        .unwrap();
}

/// Claim Deployment `n`, record a Deploy Preview of `web`, then a success that
/// deleted `removed`.
fn run(store: &ConfigStore, n: u8, removed: Vec<VolumeRemoval>) -> ployz_store::Claimed {
    let claimed = prepare(store, n, &["web"]);
    execute(store, n, removed);
    claimed
}

/// Deployment `n`'s Node Outcomes by node name.
fn outcomes(store: &ConfigStore, who: &Actor, n: u8) -> Vec<(String, NodeStatus)> {
    store
        .read(who, &ployz_store::DeploymentQuery { id: id(n) })
        .unwrap()
        .nodes
        .into_iter()
        .map(|node| (node.node.name().to_owned(), node.outcome))
        .collect()
}

fn code(result: Result<impl std::fmt::Debug, RpcError>) -> RpcErrorCode {
    result.unwrap_err().code
}

#[test]
fn draft_storage_is_explicit_and_locks_once_a_run_prepares_it() {
    let create: CreateVolume =
        serde_json::from_value(json!({ "id": VOLUME, "name": "data" })).unwrap();
    assert_eq!(create.storage, VolumeKind::provisioned_default());
    let (store, who) = shop();
    let set = |storage| {
        store.write(
            &who,
            &SetVolumeStorage {
                environment: EnvironmentRef::default(),
                volume: VolumeName::parse("data").unwrap(),
                storage,
            },
        )
    };
    let changed = set(VolumeKind::provisioned_default()).unwrap();
    assert_eq!(texts(&changed.staged), ["volumes.data"]);
    assert!(!listed(&store, &who)[0].storage_locked);
    let managed = VolumeKind::Provisioned {
        maximum_bytes: 7_000_000_000.try_into().unwrap(),
    };
    set(managed).unwrap();
    admit(&store, &who, 1, &[], None).unwrap();
    let runner = RunnerId::parse("runner").unwrap();
    let claimed = store.claim(&id(1), &runner).unwrap();
    assert_eq!(
        claimed.input["volumes"][0]["storage"],
        json!({ "kind": "provisioned", "maximumBytes": 7_000_000_000_i64 })
    );
    let lowered = serde_json::to_value(&claimed.intent).unwrap();
    assert_eq!(
        lowered["target"][0]["volumes"][0]["source"]["maximum_bytes"],
        7_000_000_000_i64
    );
    store
        .record(
            &id(1),
            &runner,
            RunEvidence::NotExecuted("Preparation stopped".into()),
        )
        .unwrap();
    assert_eq!(
        store
            .read(
                &who,
                &ployz_store::DeploymentQuery {
                    id: ToOwned::to_owned(&id(1))
                }
            )
            .unwrap()
            .deployment
            .status,
        DeploymentStatus::Failed
    );
    // Preparation that failed executed nothing, so no Server holds the Volume yet.
    assert!(!listed(&store, &who)[0].storage_locked);
    admit(&store, &who, 2, &[], None).unwrap();
    prepare(&store, 2, &["web"]);
    assert!(listed(&store, &who)[0].storage_locked);
    for storage in [VolumeKind::Docker {}, VolumeKind::provisioned_default()] {
        let refused = set(storage).unwrap_err();
        assert_eq!(refused.code, RpcErrorCode::Conflict);
        assert_eq!(refused.details["storage_locked"], true);
    }
    assert!(set(managed).unwrap().staged.is_empty());
    assert_eq!(listed(&store, &who)[0].volume.storage, managed);
}

#[test]
fn a_deployment_admitted_before_an_earlier_run_fixed_the_storage_is_refused_at_claim() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    let runner = RunnerId::parse("runner").unwrap();
    store.claim(&id(1), &runner).unwrap();
    // #1 is still building, so nothing fixed data's storage yet.
    store
        .write(
            &who,
            &SetVolumeStorage {
                environment: EnvironmentRef::default(),
                volume: VolumeName::parse("data").unwrap(),
                storage: VolumeKind::provisioned_default(),
            },
        )
        .unwrap();
    admit(&store, &who, 2, &[], None).unwrap();
    let preview: DeployPreview = serde_json::from_value(json!({
        "namespace": "shop-production",
        "operations": [{
            "index": 0, "machine_id": "a".repeat(32), "service_name": "web",
            "operation": remove_web(), "status": {"type": "pending"}
        }],
        "warnings": [], "would_remove": [], "preserved_volumes": []
    }))
    .unwrap();
    store
        .record(&id(1), &runner, RunEvidence::Prepared(preview))
        .unwrap();

    let refused = store.claim(&id(2), &runner).unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::Conflict);
    assert_eq!(refused.details["storage_locked"], true);
    let view = store
        .read(&who, &ployz_store::DeploymentQuery { id: id(2) })
        .unwrap();
    assert_eq!(view.deployment.status, DeploymentStatus::Failed);
}

#[test]
fn a_deploy_after_one_that_applied_a_managed_volume_marks_it_deployed() {
    let (store, who) = shop();
    store
        .write(
            &who,
            &SetVolumeStorage {
                environment: EnvironmentRef::default(),
                volume: VolumeName::parse("data").unwrap(),
                storage: VolumeKind::provisioned_default(),
            },
        )
        .unwrap();
    let runner = RunnerId::parse("runner").unwrap();
    admit(&store, &who, 1, &[], None).unwrap();
    store.claim(&id(1), &runner).unwrap();
    store
        .record(
            &id(1),
            &runner,
            RunEvidence::NotExecuted("Preparation stopped".into()),
        )
        .unwrap();
    admit(&store, &who, 2, &[], None).unwrap();
    let failed_before = prepare(&store, 2, &["web"]);
    assert!(failed_before.intent.deployed_volumes.is_empty());
    store
        .record(
            &id(2),
            &runner,
            RunEvidence::Confirmed(vec![ServiceName::parse("web").unwrap()]),
        )
        .unwrap();
    execute(&store, 2, Vec::new());

    admit(&store, &who, 3, &[], None).unwrap();
    let claimed = store.claim(&id(3), &runner).unwrap();

    assert_eq!(
        texts(&claimed.intent.deployed_volumes.iter().collect::<Vec<_>>()),
        [DOCKER_VOLUME]
    );
    assert_eq!(claimed.input["volumes"][0]["deployed"], true);
}

#[test]
fn a_volume_created_with_its_storage_locked_refuses_other_storage_before_any_deploy() {
    let (store, who) = shop();
    let managed = VolumeKind::Provisioned {
        maximum_bytes: 5_000_000_000.try_into().unwrap(),
    };
    store
        .write(
            &who,
            &CreateVolume {
                shared_writes: false,
                storage_locked: true,
                restored_from: None,
                storage: managed,
                id: VolumeId::parse("00000000-0000-4000-8000-000000000009").unwrap(),
                environment: EnvironmentRef::default(),
                name: VolumeName::parse("restored").unwrap(),
                mounts: Vec::new(),
            },
        )
        .unwrap();
    let named = |name: &str| {
        listed(&store, &who)
            .into_iter()
            .find(|listing| listing.volume.name.as_str() == name)
            .unwrap()
    };
    assert!(named("restored").storage_locked);
    let larger = VolumeKind::Provisioned {
        maximum_bytes: 10_000_000_000.try_into().unwrap(),
    };
    for storage in [VolumeKind::Docker {}, larger] {
        let refused = store
            .write(
                &who,
                &SetVolumeStorage {
                    environment: EnvironmentRef::default(),
                    volume: VolumeName::parse("restored").unwrap(),
                    storage,
                },
            )
            .unwrap_err();
        assert_eq!(refused.details["storage_locked"], true);
    }
    assert_eq!(named("restored").volume.storage, managed);
    assert!(!named("data").storage_locked);
}

#[test]
fn a_volume_restores_only_from_a_volume_in_its_environment() {
    let (store, who) = shop();
    let restore = |volume: &str| {
        store.write(
            &who,
            &CreateVolume {
                shared_writes: false,
                storage_locked: true,
                restored_from: Some(ployz_core::config::RestoredFrom {
                    volume: volume.to_owned(),
                    at: 1_790_000_000,
                    moved: None,
                    birth: None,
                    took_over_mounts: false,
                    backup: None,
                    trash: None,
                }),
                storage: VolumeKind::Docker {},
                id: VolumeId::parse("00000000-0000-4000-8000-000000000009").unwrap(),
                environment: EnvironmentRef::default(),
                name: VolumeName::parse("restored").unwrap(),
                mounts: Vec::new(),
            },
        )
    };
    let elsewhere = restore("00000000-0000-4000-8000-0000000000ff").unwrap_err();
    assert_eq!(elsewhere.code, RpcErrorCode::NotFound, "{elsewhere:?}");
    assert!(
        listed(&store, &who)
            .iter()
            .all(|listing| listing.volume.name.as_str() != "restored")
    );
    restore(VOLUME).unwrap();
}

#[test]
fn a_volume_mounts_by_setting_and_round_trips_get_patch_get() {
    let (store, who) = shop();
    let get = |at: &str| {
        store
            .read(
                &who,
                &EnvironmentQuery {
                    environment: EnvironmentRef::default(),
                    path: Some(path(at)),
                    all: false,
                },
            )
            .unwrap()
    };
    assert_eq!(
        get("web").values.unwrap()["mounts"],
        json!({ "data": "/data" })
    );
    assert_eq!(get("web.mounts.data").settings[0].value, json!("/data"));

    // `get` → `set --patch` → `get` changes nothing, and a patch moves the mount.
    let values = get("web").values.unwrap();
    let patch = |value: Value| Change::Patch {
        path: path("web"),
        value,
    };
    edit(&store, &who, patch(Value::Object(values.clone()))).unwrap();
    assert_eq!(get("web").values.unwrap(), values);
    edit(
        &store,
        &who,
        patch(json!({ "mounts": { "data": "/var/lib/data" } })),
    )
    .unwrap();
    assert_eq!(
        get("web.mounts.data").settings[0].value,
        json!("/var/lib/data")
    );

    let before_invalid = get("web").values.unwrap();
    for (change, expected) in [
        (
            Change::Set {
                path: path("web.mounts.data"),
                value: json!("relative"),
            },
            RpcErrorCode::InvalidArgument,
        ),
        (
            patch(json!({ "cpuLimit": 1, "mounts": { "data": "/data\u{0}bad" } })),
            RpcErrorCode::InvalidArgument,
        ),
        (
            Change::Set {
                path: path("web.mounts.logs"),
                value: json!("/logs"),
            },
            RpcErrorCode::NotFound,
        ),
    ] {
        assert_eq!(code(edit(&store, &who, change)), expected);
        assert_eq!(get("web").values.unwrap(), before_invalid);
    }
    let taken = store.write(
        &who,
        &CreateVolume {
            shared_writes: false,
            storage_locked: false,
            restored_from: None,
            storage: ployz_core::config::VolumeKind::Docker {},
            id: VolumeId::parse("00000000-0000-4000-8000-000000000006").unwrap(),
            environment: EnvironmentRef::default(),
            name: VolumeName::parse("data").unwrap(),
            mounts: Vec::new(),
        },
    );
    assert_eq!(code(taken), RpcErrorCode::Conflict);

    let volume = store
        .read(
            &who,
            &VolumeQuery {
                environment: EnvironmentRef::default(),
                volume: VolumeName::parse("data").unwrap(),
            },
        )
        .unwrap();
    assert_eq!(volume.lineage.as_str(), VOLUME);
    assert_eq!(volume.volume.mounts[0].path, "/var/lib/data");
    assert_eq!(volume.volume.change, Some(ReviewLifecycleKind::Create));
    assert!(!volume.volume.deployed);
}

#[test]
fn a_volume_never_mounts_over_the_kernel_filesystems_or_another_mount() {
    let (store, who) = shop();
    let create = |n: u8, name: &str, at: &str| {
        store
            .write(
                &who,
                &CreateVolume {
                    shared_writes: false,
                    storage_locked: false,
                    restored_from: None,
                    storage: ployz_core::config::VolumeKind::Docker {},
                    id: VolumeId::parse(format!("00000000-0000-4000-8000-0000000000{n:02}"))
                        .unwrap(),
                    environment: EnvironmentRef::default(),
                    name: VolumeName::parse(name).unwrap(),
                    mounts: vec![Mount {
                        service: ServiceName::parse("web").unwrap(),
                        path: at.into(),
                    }],
                },
            )
            .map(|_| ())
    };
    let set = |at: &str, to: &str| {
        edit(
            &store,
            &who,
            Change::Set {
                path: path(at),
                value: json!(to),
            },
        )
    };

    for at in ["/proc", "/sys/fs", "/dev/shm", "/proc/", "/var/../dev"] {
        let refused = create(10, "kernel", at).unwrap_err();
        assert_eq!(refused.code, RpcErrorCode::InvalidArgument, "{at}");
        assert!(
            refused.message.contains("which the kernel fills"),
            "{}",
            refused.message
        );
    }

    for at in ["/data", "/data/", "/data/.", "//data"] {
        let refused = create(10, "again", at).unwrap_err();
        assert_eq!(refused.code, RpcErrorCode::Conflict, "{at}");
        assert_eq!(
            refused.message,
            "web already mounts Volume data at /data; pick another directory"
        );
    }
    assert_eq!(listed(&store, &who).len(), 1);

    create(11, "logs", "/devices").unwrap();
    let moved = set("web.mounts.logs", "/data/").unwrap_err();
    assert_eq!(moved.code, RpcErrorCode::Conflict);
    let kernel = set("web.mounts.logs", "/sys").unwrap_err();
    assert_eq!(kernel.code, RpcErrorCode::InvalidArgument);

    // A Volume moving to another spelling of its own path is not a clash.
    set("web.mounts.data", "/data/").unwrap();

    // Mounts are judged where the whole edit leaves them, whatever order it applies them.
    let patch = |mounts: Value| {
        edit(
            &store,
            &who,
            Change::Patch {
                path: path("web"),
                value: json!({ "mounts": mounts }),
            },
        )
    };
    patch(json!({ "data": "/devices", "logs": "/data" })).unwrap();
    patch(json!({ "data": "/archive", "logs": "/devices" })).unwrap();
    let both = patch(json!({ "data": "/same", "logs": "/same/" })).unwrap_err();
    assert_eq!(both.code, RpcErrorCode::Conflict);
}

#[test]
fn a_discard_never_puts_a_mount_back_where_another_volume_now_mounts() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    run(&store, 1, Vec::new());
    edit(
        &store,
        &who,
        Change::Set {
            path: path("web.mounts.data"),
            value: json!("/moved"),
        },
    )
    .unwrap();
    store
        .write(
            &who,
            &CreateVolume {
                shared_writes: false,
                storage_locked: false,
                restored_from: None,
                storage: ployz_core::config::VolumeKind::Docker {},
                id: VolumeId::parse("00000000-0000-4000-8000-000000000012").unwrap(),
                environment: EnvironmentRef::default(),
                name: VolumeName::parse("cache").unwrap(),
                mounts: vec![Mount {
                    service: ServiceName::parse("web").unwrap(),
                    path: "/data/".into(),
                }],
            },
        )
        .unwrap();
    let refused = store
        .write(
            &who,
            &ployz_store::Discard {
                paths: Vec::new(),
                environment: EnvironmentRef::default(),
                target: Some(ployz_store::DiscardTarget::Head),
                path: Some(path("web.mounts.data")),
                version: None,
            },
        )
        .unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::Conflict, "{refused:?}");
    assert_eq!(
        refused.message,
        "web already mounts Volume cache at /data; pick another directory"
    );
}

#[test]
fn an_undeployed_volume_is_removed_without_servers() {
    let (store, who) = shop();
    let removed = store
        .write(
            &who,
            &RemoveVolume {
                environment: EnvironmentRef::default(),
                volume: VolumeName::parse("data").unwrap(),
            },
        )
        .unwrap();
    assert_eq!(texts(&removed.staged), ["volumes.data", "web.mounts.data"]);
    assert!(listed(&store, &who).is_empty());
    assert!(
        diff(&store, &who)
            .changes
            .iter()
            .all(|change| change.data.is_none())
    );
    // No evidence and no Servers: nothing deployed can lose data.
    admit(&store, &who, 1, &[], None).unwrap();
}

#[test]
fn a_deployed_volume_removal_discards_alone() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    run(&store, 1, Vec::new());
    store
        .write(
            &who,
            &RemoveVolume {
                environment: EnvironmentRef::default(),
                volume: VolumeName::parse("data").unwrap(),
            },
        )
        .unwrap();
    assert!(!diff(&store, &who).changes.is_empty());
    store
        .write(
            &who,
            &Discard {
                paths: Vec::new(),
                environment: EnvironmentRef::default(),
                target: Some(ployz_store::DiscardTarget::Head),
                path: Some(SettingPath::parse("volumes.data").unwrap()),
                version: None,
            },
        )
        .unwrap();
    // The Volume stays, and so does its mount, which went with it.
    assert!(diff(&store, &who).changes.is_empty());
}

#[test]
fn a_deployed_volume_is_applied_and_detaching_keeps_it() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    let claimed = run(&store, 1, Vec::new());
    let spec = &claimed.intent.target[0];
    assert!(
        serde_json::to_string(spec)
            .unwrap()
            .contains("vol-00000000-0000-4000-8000-000000000005"),
        "the Deploy Intent mounts the Volume"
    );
    let view = store
        .read(&who, &ployz_store::DeploymentQuery { id: id(1) })
        .unwrap();
    assert!(
        view.nodes
            .iter()
            .all(|node| node.outcome == NodeStatus::Deployed)
    );
    assert!(listed(&store, &who)[0].deployed);

    edit(
        &store,
        &who,
        Change::Unset {
            path: path("web.mounts.data"),
        },
    )
    .unwrap();
    let web = diff(&store, &who).changes.remove(0);
    assert_eq!(web.settings[0].path, "web.mounts.data");
    assert_eq!(web.data, Some(DataEffect::Kept));
    // The Volume stays, so the Deploy deletes nothing and needs no evidence.
    assert!(
        store
            .read(&who, &RemovalsQuery::default())
            .unwrap()
            .volumes
            .is_empty()
    );
    admit(&store, &who, 2, &[], None).unwrap();
    run(&store, 2, Vec::new());
    assert!(listed(&store, &who)[0].deployed);
}

#[test]
fn removing_a_deployed_volume_needs_evidence_and_a_typed_acceptance() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    run(&store, 1, Vec::new());
    store
        .write(
            &who,
            &RemoveVolume {
                environment: EnvironmentRef::default(),
                volume: VolumeName::parse("data").unwrap(),
            },
        )
        .unwrap();
    let volume = diff(&store, &who)
        .changes
        .into_iter()
        .find(|change| change.name == "data")
        .unwrap();
    assert_eq!(volume.lifecycle, ReviewLifecycleKind::Delete);
    assert_eq!(volume.data, Some(DataEffect::Deleted));
    let removals = store.read(&who, &RemovalsQuery::default()).unwrap();
    assert_eq!(removals.volumes[0].docker_volume.as_str(), DOCKER_VOLUME);

    // Missing, off-target or incomplete evidence fails closed.
    let elsewhere = VolumeObservation {
        sought: vec![DockerVolumeName::parse("other").unwrap()],
        ..VolumeObservation::default()
    };
    let silent = VolumeObservation {
        unanswered: vec![machine('b')],
        ..observed(&['a'])
    };
    for evidence in [None, Some(elsewhere)] {
        assert_eq!(
            code(admit(&store, &who, 2, &["data"], evidence)),
            RpcErrorCode::Unavailable
        );
    }
    // A silent Server no Deployment named is named by its ID.
    let refused = admit(&store, &who, 2, &["data"], Some(silent)).unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::Unavailable);
    assert_eq!(
        refused.message,
        format!(
            "This removes deployed Volumes, and Server {} didn't answer whether it holds their \
             data, so it refuses. Try again once it answers",
            machine('b')
        )
    );
    assert_eq!(refused.details["unanswered"], json!([machine('b')]));
    // Without acceptance it names what goes and where; a name it doesn't remove refuses.
    let refused = admit(&store, &who, 2, &[], Some(observed(&['a', 'b']))).unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::ConfirmationRequired);
    assert_eq!(refused.details["accept"], json!(["data"]));
    assert_eq!(
        refused.message,
        "This deletes the data of data. Accept each by name"
    );
    let bound = refused.details["version"].as_str().unwrap().to_owned();
    assert!(bound.starts_with(&format!("{}:", diff(&store, &who).version)));
    assert_eq!(
        refused.details["volumes"][0]["deletes"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    // The confirmation binds the exact holders: by name alone it asks again with
    // the same version; once a Server holds it that the confirmation didn't name,
    // with a new one.
    let again = |version: Option<&String>, holders: &[char]| {
        admit_at(
            &store,
            &who,
            2,
            &["data"],
            Some(observed(holders)),
            version.cloned(),
        )
        .unwrap_err()
    };
    let by_name = again(None, &['a', 'b']);
    assert_eq!(by_name.code, RpcErrorCode::ConfirmationRequired);
    assert_eq!(by_name.details["version"], json!(bound));
    let new_holder = again(Some(&bound), &['a', 'b', 'c']);
    assert_eq!(new_holder.code, RpcErrorCode::ConfirmationRequired);
    assert_ne!(new_holder.details["version"], json!(bound));
    assert_eq!(
        code(admit(
            &store,
            &who,
            2,
            &["data", "logs"],
            Some(observed(&['a']))
        )),
        RpcErrorCode::InvalidArgument
    );

    // Accepted, the Deployment deletes exactly the Docker Volumes reviewed.
    admit(&store, &who, 2, &["data"], Some(observed(&['a']))).unwrap();
    let removal = |outcome| VolumeRemoval {
        id: held('a'),
        outcome,
    };
    let failed = VolumeRemovalOutcome::Failed {
        error: RpcError::conflict("provider stderr token=review-sentinel")
            .with_causes(vec!["token=review-sentinel".into()]),
    };
    let claimed = run(&store, 2, vec![removal(failed)]);
    assert_eq!(claimed.deletes, [held('a')]);
    // A deletion that failed keeps the Volume deployed and staged for removal: the
    // Deployment failed, and its Node Outcome says the Volume did.
    assert!(listed(&store, &who)[0].deployed);
    let failed = store
        .read(&who, &ployz_store::DeploymentQuery { id: id(2) })
        .unwrap();
    assert_eq!(failed.deployment.status, DeploymentStatus::Failed);
    let data = failed
        .nodes
        .iter()
        .find(|node| node.node.name() == "data")
        .unwrap();
    assert_eq!(data.outcome, NodeStatus::Failed);
    // The reason is fixed words: what the provider printed stays out of it.
    let outcome = serde_json::to_value(&failed.deployment.outcome).unwrap();
    assert_eq!(
        outcome["reason"],
        json!("data: deleting its data failed: it is still in use on a Server")
    );
    let shown = serde_json::to_string(&failed).unwrap();
    assert!(!shown.contains("review-sentinel"), "{shown}");

    admit(&store, &who, 3, &["data"], Some(observed(&['a']))).unwrap();
    // A Volume being removed waits while it runs.
    prepare(&store, 3, &["web"]);
    assert!(outcomes(&store, &who, 3).contains(&("data".to_owned(), NodeStatus::Pending)));
    execute(&store, 3, vec![removal(VolumeRemovalOutcome::Removed)]);
    assert!(listed(&store, &who).is_empty());
    assert!(diff(&store, &who).changes.is_empty());
    let removed = store
        .read(&who, &ployz_store::DeploymentQuery { id: id(3) })
        .unwrap();
    assert_eq!(removed.deployment.status, DeploymentStatus::Applied);
    let data = removed
        .nodes
        .iter()
        .find(|node| node.node.name() == "data")
        .unwrap();
    assert_eq!(data.outcome, NodeStatus::Removed);
}

/// #3512: a Deploy of named Services saves Working State, so a staged Volume
/// removal asks to accept its loss there as a full Deploy does, and its plan says
/// it needs the Servers' evidence for that. Only the full Deploy deletes it.
#[test]
fn a_deploy_of_named_services_asks_to_accept_a_staged_volume_removal() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    run(&store, 1, Vec::new());
    store
        .write(
            &who,
            &RemoveVolume {
                environment: EnvironmentRef::default(),
                volume: VolumeName::parse("data").unwrap(),
            },
        )
        .unwrap();
    let plan = store
        .read(
            &who,
            &PlanQuery {
                reapply: Vec::new(),
                services: vec![ServiceName::parse("web").unwrap()],
                ..PlanQuery::default()
            },
        )
        .unwrap();
    assert_eq!(
        serde_json::to_value(&plan.unresolved).unwrap(),
        json!(["operations", "volume data"])
    );

    let named = |accept: &[&str], version| {
        admit_named(
            &store,
            &who,
            (2, &["web"]),
            accept,
            Some(observed(&['a'])),
            version,
        )
    };
    let refused = named(&[], None).unwrap_err();
    assert_eq!(
        refused.code,
        RpcErrorCode::ConfirmationRequired,
        "{refused:?}"
    );
    assert_eq!(refused.details["accept"], json!(["data"]));
    let version = refused.details["version"].as_str().unwrap().to_owned();
    named(&["data"], Some(version)).unwrap();
    assert!(run(&store, 2, Vec::new()).deletes.is_empty());
    assert!(listed(&store, &who)[0].deployed);

    // Saved with the loss accepted, the full Deploy deletes it without asking again.
    admit(&store, &who, 3, &[], Some(observed(&['a']))).unwrap();
    assert_eq!(run(&store, 3, Vec::new()).deletes, [held('a')]);
}

#[test]
fn a_removed_volume_no_server_holds_needs_no_acceptance() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    run(&store, 1, Vec::new());
    store
        .write(
            &who,
            &RemoveVolume {
                environment: EnvironmentRef::default(),
                volume: VolumeName::parse("data").unwrap(),
            },
        )
        .unwrap();
    admit(&store, &who, 2, &[], Some(observed(&[]))).unwrap();
    assert!(run(&store, 2, Vec::new()).deletes.is_empty());
    assert!(listed(&store, &who).is_empty());
}

#[test]
fn a_retry_deletes_exactly_what_its_source_accepted_without_a_new_review() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    run(&store, 1, Vec::new());
    store
        .write(
            &who,
            &RemoveVolume {
                environment: EnvironmentRef::default(),
                volume: VolumeName::parse("data").unwrap(),
            },
        )
        .unwrap();
    admit(&store, &who, 2, &["data"], Some(observed(&['a']))).unwrap();
    let runner = RunnerId::parse("runner").unwrap();
    store.claim(&id(2), &runner).unwrap();
    store
        .record(&id(2), &runner, RunEvidence::NotExecuted("down".into()))
        .unwrap();
    // The retry needs no evidence: it ships the source's frozen, accepted identities.
    store
        .write_trusted(
            &who,
            &Admit::Retry(Retry {
                id: id(3),
                deployment: id(2),
                rolls_back: None,
                version: None,
                accept_volume_loss: Vec::new(),
                versions: Vec::new(),
                copies: Vec::new(),
            }),
            &Trusted::default(),
        )
        .unwrap();
    let claimed = store.claim(&id(3), &runner).unwrap();
    assert_eq!(claimed.deletes, [held('a')]);
}

/// Claim Deployment `n` and run `web` and `api`: both deploy, or `web` deploys and
/// `api` fails. It deletes `removed`.
fn run_both(store: &ConfigStore, n: u8, api_fails: bool, removed: Vec<VolumeRemoval>) {
    let runner = RunnerId::parse("runner").unwrap();
    let op = |container: &str| json!({"type": "remove_container", "machine_id": "a".repeat(32), "container_id": container.repeat(64)});
    let preview: DeployPreview = serde_json::from_value(json!({
        "namespace": "shop-production",
        "operations": [
            {"index": 0, "machine_id": "a".repeat(32), "service_name": "web",
             "operation": op("a"), "status": {"type": "pending"}},
            {"index": 1, "machine_id": "a".repeat(32), "service_name": "api",
             "operation": op("b"), "status": {"type": "pending"}}
        ],
        "warnings": [], "would_remove": [], "preserved_volumes": []
    }))
    .unwrap();
    store.claim(&id(n), &runner).unwrap();
    store
        .record(&id(n), &runner, RunEvidence::Prepared(preview))
        .unwrap();
    let outcome = match api_fails {
        false => json!({ "type": "success", "completed": [op("a"), op("b")] }),
        true => json!({
            "type": "failed", "completed": [op("a")],
            "failed": {"type": "operation", "operation": op("b"), "error": {"type": "cancelled"}},
            "unexecuted": []
        }),
    };
    store
        .record(
            &id(n),
            &runner,
            RunEvidence::Executed {
                progress: Vec::new(),
                outcome: Box::new(serde_json::from_value(outcome).unwrap()),
                removed,
            },
        )
        .unwrap();
}

/// How the Deployment that brought `data` back ended.
#[derive(Clone, Copy, PartialEq)]
enum Ended {
    Applied,
    Failed,
    /// It prepared, then lost track, so Applied State never lists `data` again.
    Unknown,
}

/// #2 deleted `data`, then #3 brought it back, and ended as `ended`. Redeploying #2
/// rolls #3 back: its data is reviewed afresh and deleted only once a person
/// accepts it again.
fn rolling_back_asks_again_before_deleting_data_a_newer_deployment_brought_back(ended: Ended) {
    let (store, who) = shop();
    store
        .write(
            &who,
            &CreateService {
                id: ServiceLineageId::parse("00000000-0000-4000-8000-00000000000a").unwrap(),
                environment: EnvironmentRef::default(),
                name: ServiceName::parse("api").unwrap(),
                image: Some("nginx:1".into()),
                template: None,
            },
        )
        .unwrap();
    admit(&store, &who, 1, &[], None).unwrap();
    run_both(&store, 1, false, Vec::new());
    store
        .write(
            &who,
            &RemoveVolume {
                environment: EnvironmentRef::default(),
                volume: VolumeName::parse("data").unwrap(),
            },
        )
        .unwrap();
    admit(&store, &who, 2, &["data"], Some(observed(&['a']))).unwrap();
    let removed = || VolumeRemoval {
        id: held('a'),
        outcome: VolumeRemovalOutcome::Removed,
    };
    run_both(&store, 2, false, vec![removed()]);
    // The Volume comes back under the same identity, so its new data lives in the
    // same Docker Volume #2 deleted.
    let first = store
        .read(&who, &ployz_store::DeploymentQuery { id: id(1) })
        .unwrap()
        .deployment
        .saved;
    let preview = store
        .read(
            &who,
            &ployz_store::HistoryPreviewQuery {
                environment: EnvironmentRef::default(),
                revision: first,
                action: ployz_store::HistoryAction::Restore,
                change: None,
            },
        )
        .unwrap();
    store
        .write(
            &who,
            &ployz_store::StageHistory {
                environment: EnvironmentRef::default(),
                revision: first,
                action: ployz_store::HistoryAction::Restore,
                change: None,
                version: preview.version,
                accept_overwrite: true,
            },
        )
        .unwrap();
    admit(&store, &who, 3, &[], None).unwrap();
    match ended {
        Ended::Applied | Ended::Failed => {
            run_both(&store, 3, ended == Ended::Failed, Vec::new());
            assert!(listed(&store, &who)[0].deployed);
        }
        Ended::Unknown => {
            let runner = RunnerId::parse("runner").unwrap();
            prepare(&store, 3, &["web", "api"]);
            store
                .record(&id(3), &runner, RunEvidence::Abandoned)
                .unwrap();
            assert!(!listed(&store, &who)[0].deployed);
        }
    }

    let rolled_back = store
        .read(&who, &ployz_store::DeploymentQuery { id: id(2) })
        .unwrap();
    assert_eq!(rolled_back.rolls_back, [3]);
    // What a rollback asks about is what it deletes now, not what #2 accepted.
    let removals = store
        .read(
            &who,
            &RemovalsQuery {
                deployment: Some(id(2)),
                ..RemovalsQuery::default()
            },
        )
        .unwrap();
    assert_eq!(removals.volumes.len(), 1);
    let redeploy = |accept: &[&str], version: Option<String>| {
        store.write_trusted(
            &who,
            &Admit::Retry(Retry {
                id: id(4),
                deployment: id(2),
                rolls_back: Some(vec![3]),
                version,
                accept_volume_loss: accept
                    .iter()
                    .map(|name| VolumeName::parse(*name).unwrap())
                    .collect(),
                versions: Vec::new(),
                copies: Vec::new(),
            }),
            &Trusted {
                volumes: Some(observed(&['a'])),
                ..Trusted::default()
            },
        )
    };
    let asked = redeploy(&[], None).unwrap_err();
    assert_eq!(asked.code, RpcErrorCode::ConfirmationRequired);
    assert_eq!(asked.details["volumes"][0]["name"], json!("data"));
    let version = asked.details["version"].as_str().unwrap().to_owned();
    redeploy(&["data"], Some(version)).unwrap();
    assert_eq!(prepare(&store, 4, &["web"]).deletes, [held('a')]);
}

#[test]
fn rolling_back_past_a_deployment_that_brought_a_volume_back_asks_before_deleting_it() {
    rolling_back_asks_again_before_deleting_data_a_newer_deployment_brought_back(Ended::Applied);
}

#[test]
fn rolling_back_past_a_partly_applied_deployment_asks_before_deleting_what_it_brought_back() {
    rolling_back_asks_again_before_deleting_data_a_newer_deployment_brought_back(Ended::Failed);
}

#[test]
fn rolling_back_past_a_deployment_that_lost_track_asks_before_deleting_what_it_may_have_brought_back()
 {
    rolling_back_asks_again_before_deleting_data_a_newer_deployment_brought_back(Ended::Unknown);
}

#[test]
fn publishing_a_deployed_volumes_removal_needs_evidence_and_acceptance() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    run(&store, 1, Vec::new());
    store
        .write(
            &who,
            &RemoveVolume {
                environment: EnvironmentRef::default(),
                volume: VolumeName::parse("data").unwrap(),
            },
        )
        .unwrap();
    let publish = |accept: &[&str],
                   observed: Option<VolumeObservation>,
                   version: Option<&str>,
                   approval: Approval| {
        store.write_trusted(
            &who,
            &Publish {
                id: None,
                environment: EnvironmentRef::default(),
                version: version.map(Into::into),
                message: None,
                accept_volume_loss: accept
                    .iter()
                    .map(|name| VolumeName::parse(*name).unwrap())
                    .collect(),
                rule: None,
            },
            &Trusted {
                volumes: observed,
                approval,
                ..Trusted::default()
            },
        )
    };
    let free = Approval::NotRequired;
    assert_eq!(
        code(publish(&[], None, None, free.clone())),
        RpcErrorCode::Unavailable
    );
    let partial = VolumeObservation {
        unanswered: vec![machine('b')],
        ..observed(&['a'])
    };
    assert_eq!(
        code(publish(&["data"], Some(partial), None, free.clone())),
        RpcErrorCode::Unavailable
    );
    let refused = publish(&[], Some(observed(&['a'])), None, free.clone()).unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::ConfirmationRequired);
    assert_eq!(refused.details["accept"], json!(["data"]));
    assert_eq!(
        refused.message,
        "Next deploy deletes the data of data. Accept each by name"
    );
    let bound = refused.details["version"].as_str().unwrap().to_owned();
    let bound = Some(bound.as_str());

    let wrong = publish(&["cache"], Some(observed(&['a'])), bound, free.clone()).unwrap_err();
    assert_eq!(wrong.code, RpcErrorCode::InvalidArgument);
    let unbound = publish(&["data"], Some(observed(&['a'])), None, free.clone()).unwrap_err();
    assert_eq!(unbound.code, RpcErrorCode::ConfirmationRequired);
    // A Server found holding more data changes what the acceptance names.
    let grown = publish(&["data"], Some(observed(&['a', 'b'])), bound, free.clone()).unwrap_err();
    assert_eq!(grown.code, RpcErrorCode::ConfirmationRequired);
    assert_ne!(grown.details["version"].as_str(), bound);

    let asked = publish(&["data"], Some(observed(&['a'])), bound, Approval::Required).unwrap_err();
    assert_eq!(asked.code.as_str(), "approval_required");
    let approved = Approval::Approved(
        ApprovalDigest::parse(asked.details["approval"].as_str().unwrap()).unwrap(),
    );
    let unaccepted = publish(&[], Some(observed(&['a'])), None, approved).unwrap_err();
    assert_eq!(unaccepted.code, RpcErrorCode::ConfirmationRequired);

    store
        .write(
            &who,
            &Edit {
                environment: EnvironmentRef::default(),
                expect: None,
                changes: vec![Change::Set {
                    path: SettingPath::parse("web.replicas").unwrap(),
                    value: json!(2),
                }],
            },
        )
        .unwrap();
    let stale = publish(&["data"], Some(observed(&['a'])), bound, free.clone()).unwrap_err();
    assert_eq!(stale.code, RpcErrorCode::Conflict);
    let fresh = publish(&[], Some(observed(&['a'])), None, free.clone()).unwrap_err();
    let fresh = fresh.details["version"].as_str().unwrap().to_owned();
    let published = publish(&["data"], Some(observed(&['a'])), Some(&fresh), free).unwrap();
    assert!(published.created);
}

/// Save Working State, accepting losses as [`admit`] does.
fn save(
    store: &ConfigStore,
    who: &Actor,
    accept: &[&str],
    observed: Option<VolumeObservation>,
) -> Result<Published, RpcError> {
    let save = |version: Option<String>| {
        store.write_trusted(
            who,
            &Publish {
                id: None,
                environment: EnvironmentRef::default(),
                version,
                message: None,
                accept_volume_loss: accept
                    .iter()
                    .map(|name| VolumeName::parse(*name).unwrap())
                    .collect(),
                rule: None,
            },
            &Trusted {
                volumes: observed.clone(),
                ..Trusted::default()
            },
        )
    };
    match save(None) {
        Err(refused)
            if !accept.is_empty() && refused.code == RpcErrorCode::ConfirmationRequired =>
        {
            save(Some(
                refused.details["version"].as_str().unwrap().to_owned(),
            ))
        }
        saved => saved,
    }
}

/// Deploy `data`, remove it, and Save that removal.
fn save_removal(store: &ConfigStore, who: &Actor, accept: &[&str], holders: &[char]) -> Published {
    admit(store, who, 1, &[], None).unwrap();
    run(store, 1, Vec::new());
    store
        .write(
            who,
            &RemoveVolume {
                environment: EnvironmentRef::default(),
                volume: VolumeName::parse("data").unwrap(),
            },
        )
        .unwrap();
    let saved = save(store, who, accept, Some(observed(holders))).unwrap();
    assert!(saved.created);
    saved
}

fn save_accepting(store: &ConfigStore, who: &Actor, holders: &[char]) {
    save_removal(store, who, &["data"], holders);
}

#[test]
fn a_loss_accepted_on_save_is_not_asked_again_by_the_next_deploy() {
    let (store, who) = shop();
    save_accepting(&store, &who, &['a']);
    admit(&store, &who, 2, &[], Some(observed(&['a']))).unwrap();
    assert_eq!(run(&store, 2, Vec::new()).deletes, [held('a')]);
}

#[test]
fn a_server_holding_more_since_the_save_asks_again() {
    let (store, who) = shop();
    save_accepting(&store, &who, &['a']);
    let refused = admit(&store, &who, 2, &[], Some(observed(&['a', 'b']))).unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::ConfirmationRequired);
    assert_eq!(refused.details["accept"], json!(["data"]));
    // Evidence is still required: consent never stands in for looking.
    assert_eq!(
        code(admit(&store, &who, 2, &[], None)),
        RpcErrorCode::Unavailable
    );
}

#[test]
fn an_unchanged_save_records_consent_for_a_removal_saved_when_no_server_held_it() {
    let (store, who) = shop();
    let first = save_removal(&store, &who, &[], &[]);
    let renewed = save(&store, &who, &["data"], Some(observed(&['a']))).unwrap();
    assert!(!renewed.created);
    assert_eq!(renewed.saved, first.saved);
    admit(&store, &who, 2, &[], Some(observed(&['a']))).unwrap();
    assert_eq!(run(&store, 2, Vec::new()).deletes, [held('a')]);
}

#[test]
fn an_unchanged_save_asks_again_once_a_server_holds_more_and_renews_consent() {
    let (store, who) = shop();
    save_accepting(&store, &who, &['a']);
    assert_eq!(
        code(save(&store, &who, &[], Some(observed(&['a', 'b'])))),
        RpcErrorCode::ConfirmationRequired
    );
    assert!(
        !save(&store, &who, &[], Some(observed(&['a'])))
            .unwrap()
            .created
    );
    assert!(
        !save(&store, &who, &["data"], Some(observed(&['a', 'b'])))
            .unwrap()
            .created
    );
    admit(&store, &who, 2, &[], Some(observed(&['a', 'b']))).unwrap();
    assert_eq!(run(&store, 2, Vec::new()).deletes, [held('a'), held('b')]);
}

#[test]
fn a_deploy_that_leaves_out_the_volume_keeps_the_saved_consent() {
    let (store, who) = shop();
    save_accepting(&store, &who, &['a']);
    add_api(&store, &who);
    store
        .write_trusted(
            &who,
            &Admit::Deploy(Deploy {
                id: id(2),
                environment: EnvironmentRef::default(),
                services: vec![ServiceName::parse("api").unwrap()],
                version: None,
                upload: None,
                accept_volume_loss: Vec::new(),
                message: None,
                prune: false,
                no_prune: false,
                versions: Vec::new(),
                copies: Vec::new(),
                recreate: Vec::new(),
                rule: None,
                at: Default::default(),
                selected: Vec::new(),
            }),
            &Trusted {
                volumes: Some(observed(&['a'])),
                ..Trusted::default()
            },
        )
        .unwrap();
    assert!(prepare(&store, 2, &["api"]).deletes.is_empty());
    execute(&store, 2, Vec::new());
    admit(&store, &who, 3, &[], Some(observed(&['a']))).unwrap();
    assert_eq!(run(&store, 3, Vec::new()).deletes, [held('a')]);
}

#[test]
fn fewer_holders_than_were_accepted_still_deletes_them() {
    let (store, who) = shop();
    save_accepting(&store, &who, &['a', 'b']);
    admit(&store, &who, 2, &[], Some(observed(&['b']))).unwrap();
    assert_eq!(run(&store, 2, Vec::new()).deletes, [held('b')]);
}

#[test]
fn publishing_two_volumes_removal_needs_each_sought_and_each_accepted() {
    const LOGS: &str = "00000000-0000-4000-8000-000000000006";
    let (store, who) = shop();
    store
        .write(
            &who,
            &CreateVolume {
                storage_locked: false,
                restored_from: None,
                shared_writes: false,
                storage: ployz_core::config::VolumeKind::Docker {},
                id: VolumeId::parse(LOGS).unwrap(),
                environment: EnvironmentRef::default(),
                name: VolumeName::parse("logs").unwrap(),
                mounts: vec![Mount {
                    service: ServiceName::parse("web").unwrap(),
                    path: "/logs".into(),
                }],
            },
        )
        .unwrap();
    admit(&store, &who, 1, &[], None).unwrap();
    run(&store, 1, Vec::new());
    for volume in ["data", "logs"] {
        store
            .write(
                &who,
                &RemoveVolume {
                    environment: EnvironmentRef::default(),
                    volume: VolumeName::parse(volume).unwrap(),
                },
            )
            .unwrap();
    }
    let logs = DockerVolumeName::parse(format!("shop-production_vol-{LOGS}")).unwrap();
    let both = VolumeObservation {
        sought: vec![
            DockerVolumeName::parse(DOCKER_VOLUME).unwrap(),
            logs.clone(),
        ],
        held: vec![
            held('a'),
            DockerVolumeId {
                machine_id: machine('a'),
                name: logs,
            },
        ],
        unanswered: Vec::new(),
        failure: None,
    };
    let publish = |accept: &[&str], observed: VolumeObservation, version: Option<&str>| {
        store.write_trusted(
            &who,
            &Publish {
                id: None,
                environment: EnvironmentRef::default(),
                version: version.map(Into::into),
                message: None,
                accept_volume_loss: accept
                    .iter()
                    .map(|name| VolumeName::parse(*name).unwrap())
                    .collect(),
                rule: None,
            },
            &Trusted {
                volumes: Some(observed),
                approval: Approval::NotRequired,
                ..Trusted::default()
            },
        )
    };
    assert_eq!(
        code(publish(&["data", "logs"], observed(&['a']), None)),
        RpcErrorCode::Unavailable
    );
    let refused = publish(&[], both.clone(), None).unwrap_err();
    assert_eq!(refused.details["accept"], json!(["data", "logs"]));
    let bound = refused.details["version"].as_str().unwrap().to_owned();
    let one = publish(&["data"], both.clone(), Some(&bound)).unwrap_err();
    assert_eq!(one.code, RpcErrorCode::ConfirmationRequired);
    assert!(
        publish(&["data", "logs"], both, Some(&bound))
            .unwrap()
            .created
    );
}

#[test]
fn a_renamed_volume_keeps_its_mounts_and_refuses_a_taken_name() {
    let (store, who) = shop();
    let rename = |name: &str| {
        store.write(
            &who,
            &ployz_store::RenameVolume {
                environment: EnvironmentRef::default(),
                volume: VolumeName::parse("data").unwrap(),
                name: VolumeName::parse(name).unwrap(),
            },
        )
    };
    assert!(rename("data").unwrap().staged.is_empty());
    let renamed = rename("files").unwrap();
    assert_eq!(texts(&renamed.staged), ["volumes.files"]);
    assert_eq!(texts(&[renamed.volume.name]), ["files"]);
    assert_eq!(listed(&store, &who)[0].mounts[0].path, "/data");
    let gone = rename("other").unwrap_err();
    assert_eq!(gone.code, RpcErrorCode::NotFound);
}

#[test]
fn a_deployed_volume_rename_discards_by_its_row() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    run(&store, 1, Vec::new());
    store
        .write(
            &who,
            &RenameVolume {
                environment: EnvironmentRef::default(),
                volume: VolumeName::parse("data").unwrap(),
                name: VolumeName::parse("files").unwrap(),
            },
        )
        .unwrap();
    let changes = diff(&store, &who).changes;
    let row = &changes[0].settings[0];
    assert_eq!(row.path, "volumes.files.name");
    assert!(row.can_restore);
    store
        .write(
            &who,
            &Discard {
                paths: Vec::new(),
                environment: EnvironmentRef::default(),
                target: Some(ployz_store::DiscardTarget::Head),
                path: Some(path(&row.path)),
                version: None,
            },
        )
        .unwrap();
    assert!(diff(&store, &who).changes.is_empty());
    assert_eq!(
        texts(&[listed(&store, &who)[0].volume.name.clone()]),
        ["data"]
    );
}

#[test]
fn a_new_unmounted_volume_is_not_deployed_by_a_deploy_that_succeeded() {
    let (store, who) = shop();
    store
        .write(
            &who,
            &CreateVolume {
                shared_writes: false,
                storage_locked: false,
                restored_from: None,
                storage: ployz_core::config::VolumeKind::Docker {},
                id: VolumeId::parse("00000000-0000-4000-8000-000000000009").unwrap(),
                environment: EnvironmentRef::default(),
                name: VolumeName::parse("spare").unwrap(),
                mounts: Vec::new(),
            },
        )
        .unwrap();
    admit(&store, &who, 1, &[], None).unwrap();
    run(&store, 1, Vec::new());
    // No Service mounts it, so nothing that ran created its storage.
    assert!(
        outcomes(&store, &who, 1).contains(&("spare".to_owned(), NodeStatus::NotAttempted)),
        "{:?}",
        outcomes(&store, &who, 1)
    );
    assert!(
        diff(&store, &who)
            .changes
            .iter()
            .any(|change| change.name == "spare")
    );
}

const NO_WRITER: &str = "Volume data has no writer; fsn-2 holds its only copy";

/// What the planner says of `service`, blocked for want of a writer: a `kind` of
/// `wait` or `refusal`.
fn blocked(service: &str, kind: &str) -> Value {
    json!({
        "service": service, "kind": kind,
        "error": {"code": "conflict", "message": NO_WRITER, "details": {"reason": "no_writer"}}
    })
}

/// Claim Deployment 1 with a preview that plans `api` unless it is among `blocked`.
fn claim_with_blocked(store: &ConfigStore, who: &Actor, blocked: Vec<Value>) -> RunnerId {
    let api_changes = !blocked.iter().any(|entry| entry["service"] == "api");
    claim_planning(store, who, api_changes, blocked)
}

/// Claim Deployment 1 with a preview that leaves `blocked` out, and plans work
/// for `api` when `api_changes`.
fn claim_planning(
    store: &ConfigStore,
    who: &Actor,
    api_changes: bool,
    blocked: Vec<Value>,
) -> RunnerId {
    store
        .write(
            who,
            &CreateService {
                id: ServiceLineageId::parse("00000000-0000-4000-8000-000000000004").unwrap(),
                environment: EnvironmentRef::default(),
                name: ServiceName::parse("api").unwrap(),
                image: Some("nginx:1".into()),
                template: None,
            },
        )
        .unwrap();
    admit(store, who, 1, &[], None).unwrap();
    let runner = RunnerId::parse("runner").unwrap();
    store.claim(&id(1), &runner).unwrap();
    let operations = if api_changes {
        json!([{
            "index": 0, "machine_id": "a".repeat(32), "service_name": "api",
            "operation": remove_web(), "status": {"type": "pending"}
        }])
    } else {
        json!([])
    };
    let preview: DeployPreview = serde_json::from_value(json!({
        "namespace": "shop-production", "operations": operations,
        "warnings": [], "would_remove": [], "preserved_volumes": [], "blocked": blocked
    }))
    .unwrap();
    store
        .record(&id(1), &runner, RunEvidence::Prepared(preview))
        .unwrap();
    runner
}

/// Record that Deployment `n` succeeded without running an operation.
fn succeed_at_nothing(store: &ConfigStore, n: u8, runner: &RunnerId) {
    let outcome: DeployOutcome<ployz_core::ExecutionError> =
        serde_json::from_value(json!({ "type": "success", "completed": [] })).unwrap();
    store
        .record(
            &id(n),
            runner,
            RunEvidence::Executed {
                progress: Vec::new(),
                outcome: Box::new(outcome),
                removed: Vec::new(),
            },
        )
        .unwrap();
}

fn waiting_web() -> Vec<ployz_store::WaitingService> {
    vec![ployz_store::WaitingService {
        service: ServiceName::parse("web").unwrap(),
        reason: NO_WRITER.to_owned(),
        regions: Default::default(),
    }]
}

fn live(store: &ConfigStore, who: &Actor) -> Option<ployz_store::Revision> {
    store
        .read(who, &ployz_store::HistoryQuery::default())
        .unwrap()
        .live
}

#[test]
fn a_deploy_that_leaves_a_blocked_service_waiting_is_applied_with_it_waiting() {
    let (store, who) = shop();
    claim_with_blocked(&store, &who, vec![blocked("web", "wait")]);
    execute(&store, 1, Vec::new());

    let view = store.read(&who, &DeploymentQuery { id: id(1) }).unwrap();
    assert_eq!(view.deployment.status, DeploymentStatus::Applied);
    assert!(!view.deployment.all_waiting);
    assert!(
        matches!(
            &view.deployment.outcome,
            Some(Outcome::Executed { reason: None, waiting, .. }) if *waiting == waiting_web()
        ),
        "{:?}",
        view.deployment.outcome
    );
    assert_eq!(live(&store, &who), None);
    let outcomes = outcomes(&store, &who, 1);
    for expected in [
        ("api".to_owned(), NodeStatus::Deployed),
        ("web".to_owned(), NodeStatus::NotAttempted),
        ("data".to_owned(), NodeStatus::NotAttempted),
    ] {
        assert!(outcomes.contains(&expected), "{expected:?} in {outcomes:?}");
    }
    // Applied State took api, and still waits for web and the Volume it mounts.
    let pending: Vec<String> = diff(&store, &who)
        .changes
        .iter()
        .map(|change| change.name.clone())
        .collect();
    assert!(pending.contains(&"web".to_owned()), "{pending:?}");
    assert!(pending.contains(&"data".to_owned()), "{pending:?}");
    assert!(!pending.contains(&"api".to_owned()), "{pending:?}");
}

#[test]
fn a_deploy_that_leaves_every_service_waiting_says_so_and_is_not_what_runs() {
    let (store, who) = shop();
    let runner = claim_with_blocked(
        &store,
        &who,
        vec![blocked("web", "wait"), blocked("api", "wait")],
    );
    succeed_at_nothing(&store, 1, &runner);

    let view = store.read(&who, &DeploymentQuery { id: id(1) }).unwrap();
    assert_eq!(view.deployment.status, DeploymentStatus::Applied);
    assert!(view.deployment.all_waiting);
    assert_eq!(live(&store, &who), None);
}

#[test]
fn a_deploy_whose_only_change_waits_beside_an_unchanged_service_deployed_nothing() {
    let (store, who) = shop();
    let runner = claim_planning(&store, &who, false, vec![blocked("web", "wait")]);
    succeed_at_nothing(&store, 1, &runner);

    let view = store.read(&who, &DeploymentQuery { id: id(1) }).unwrap();
    assert_eq!(view.deployment.status, DeploymentStatus::Applied);
    let outcomes = outcomes(&store, &who, 1);
    assert!(
        outcomes.contains(&("api".to_owned(), NodeStatus::Unchanged)),
        "{outcomes:?}"
    );
    assert!(view.deployment.all_waiting);
    assert_eq!(live(&store, &who), None);
}

#[test]
fn a_deploy_that_starts_nothing_while_a_replica_stays_on_the_old_version_deployed_nothing() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    let claimed = prepare(&store, 1, &["web"]);
    let runner = RunnerId::parse("runner").unwrap();
    store
        .record(
            &id(1),
            &runner,
            RunEvidence::Finishing {
                live_at: claimed.deployment.started_at,
            },
        )
        .unwrap();
    execute(&store, 1, Vec::new());
    let ran = live(&store, &who);
    edit(
        &store,
        &who,
        Change::Set {
            path: path("web.image"),
            value: json!("postgres:18"),
        },
    )
    .unwrap();
    admit(&store, &who, 2, &[], None).unwrap();
    let runner = RunnerId::parse("runner").unwrap();
    store.claim(&id(2), &runner).unwrap();
    let preview: DeployPreview = serde_json::from_value(json!({
        "namespace": "shop-production", "operations": [],
        "warnings": [], "would_remove": [], "preserved_volumes": [],
        "waiting": [{
            "service": "web",
            "regions": {"syd": {"waiting": 0, "outdated": 1}},
            "error": {
                "code": "conflict", "message": "syd-1 takes no services",
                "details": {"reason": "region_unmatched", "regions": ["syd"]}
            }
        }]
    }))
    .unwrap();
    store
        .record(&id(2), &runner, RunEvidence::Prepared(preview))
        .unwrap();
    succeed_at_nothing(&store, 2, &runner);

    let view = store.read(&who, &DeploymentQuery { id: id(2) }).unwrap();
    assert_eq!(view.deployment.status, DeploymentStatus::Applied);
    assert_eq!(
        outcomes(&store, &who, 2),
        [
            ("web".to_owned(), NodeStatus::Unchanged),
            ("data".to_owned(), NodeStatus::Unchanged),
        ]
    );
    assert!(view.deployment.all_waiting);
    assert!(ran.is_some_and(|ran| ran != view.deployment.saved));
    assert_eq!(live(&store, &who), ran);
}

#[test]
fn a_service_the_planner_refused_fails_the_deploy_with_its_reason() {
    let (store, who) = shop();
    claim_with_blocked(&store, &who, vec![blocked("web", "refusal")]);
    execute(&store, 1, Vec::new());

    let view = store.read(&who, &DeploymentQuery { id: id(1) }).unwrap();
    assert_eq!(view.deployment.status, DeploymentStatus::Failed);
    let Some(Outcome::Executed {
        reason, waiting, ..
    }) = &view.deployment.outcome
    else {
        panic!("{:?}", view.deployment.outcome);
    };
    assert_eq!(
        reason.as_deref(),
        Some(format!("web: {NO_WRITER}").as_str())
    );
    assert!(waiting.is_empty(), "{waiting:?}");
}

#[test]
fn a_real_failure_beside_a_waiting_service_is_the_reason_the_deploy_failed() {
    let (store, who) = shop();
    let runner = claim_with_blocked(&store, &who, vec![blocked("web", "wait")]);
    let outcome: DeployOutcome<ployz_core::ExecutionError> = serde_json::from_value(json!({
        "type": "failed", "completed": [],
        "failed": {"type": "operation", "operation": remove_web(), "error": {
            "type": "machine", "action": "RemoveContainer",
            "error": {"code": "internal", "message": "busy", "details": {}}
        }},
        "unexecuted": []
    }))
    .unwrap();
    store
        .record(
            &id(1),
            &runner,
            RunEvidence::Executed {
                progress: Vec::new(),
                outcome: Box::new(outcome),
                removed: Vec::new(),
            },
        )
        .unwrap();

    let view = store.read(&who, &DeploymentQuery { id: id(1) }).unwrap();
    assert_eq!(view.deployment.status, DeploymentStatus::Failed);
    let Some(Outcome::Executed {
        reason: Some(reason),
        waiting,
        ..
    }) = &view.deployment.outcome
    else {
        panic!("{:?}", view.deployment.outcome);
    };
    assert!(!reason.contains(NO_WRITER), "{reason}");
    assert_eq!(*waiting, waiting_web());
}

#[test]
fn replaying_what_executing_did_changes_nothing_after_the_volume_landed() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    run(&store, 1, Vec::new());
    let first = outcomes(&store, &who, 1);
    // Applied State now holds data: the replay is judged on its evidence, not on it.
    execute(&store, 1, Vec::new());
    assert_eq!(outcomes(&store, &who, 1), first);
}

#[test]
fn a_new_volume_is_deployed_once_the_service_mounting_it_is_confirmed() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    prepare(&store, 1, &["web"]);
    let runner = RunnerId::parse("runner").unwrap();
    store
        .record(
            &id(1),
            &runner,
            RunEvidence::Confirmed(vec![ServiceName::parse("web").unwrap()]),
        )
        .unwrap();
    assert_eq!(
        outcomes(&store, &who, 1),
        [
            ("web".to_owned(), NodeStatus::Deployed),
            ("data".to_owned(), NodeStatus::Deployed),
        ]
    );
    // Applied State holds the Volume web mounts, whatever happens to the runner.
    store
        .record(&id(1), &runner, RunEvidence::Abandoned)
        .unwrap();
    assert!(diff(&store, &who).changes.is_empty());
}

#[test]
fn a_volume_confirmed_mid_run_still_reads_deployed_once_the_deploy_ends() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    prepare(&store, 1, &["web"]);
    store
        .record(
            &id(1),
            &RunnerId::parse("runner").unwrap(),
            RunEvidence::Confirmed(vec![ServiceName::parse("web").unwrap()]),
        )
        .unwrap();
    // Applied State holds data already; the Deploy still created it.
    execute(&store, 1, Vec::new());
    assert_eq!(
        outcomes(&store, &who, 1),
        [
            ("web".to_owned(), NodeStatus::Deployed),
            ("data".to_owned(), NodeStatus::Deployed),
        ]
    );
}

#[test]
fn a_shared_volume_lands_with_the_one_confirmed_service_whatever_the_other_does() {
    let (store, who) = shop();
    store
        .write(
            &who,
            &CreateService {
                id: ServiceLineageId::parse("00000000-0000-4000-8000-000000000004").unwrap(),
                environment: EnvironmentRef::default(),
                name: ServiceName::parse("api").unwrap(),
                image: Some("caddy:2".into()),
                template: None,
            },
        )
        .unwrap();
    set_shared_writes(&store, &who, true).unwrap();
    edit(
        &store,
        &who,
        Change::Set {
            path: path("api.mounts.data"),
            value: json!("/srv"),
        },
    )
    .unwrap();
    admit(&store, &who, 1, &[], None).unwrap();
    prepare(&store, 1, &["web", "api"]);
    let runner = RunnerId::parse("runner").unwrap();
    store
        .record(
            &id(1),
            &runner,
            RunEvidence::Confirmed(vec![ServiceName::parse("web").unwrap()]),
        )
        .unwrap();
    // api is still pending, yet the storage web runs on is confirmed.
    assert!(outcomes(&store, &who, 1).contains(&("data".to_owned(), NodeStatus::Deployed)));
    store
        .record(&id(1), &runner, RunEvidence::Abandoned)
        .unwrap();
    assert!(
        !diff(&store, &who)
            .changes
            .iter()
            .any(|change| change.name == "data" || change.name == "web")
    );
}

#[test]
fn a_shared_volume_one_planned_service_mounts_locks_whatever_blocks_the_other() {
    let (store, who) = shop();
    store
        .write(
            &who,
            &CreateService {
                id: ServiceLineageId::parse("00000000-0000-4000-8000-000000000004").unwrap(),
                environment: EnvironmentRef::default(),
                name: ServiceName::parse("api").unwrap(),
                image: Some("caddy:2".into()),
                template: None,
            },
        )
        .unwrap();
    set_shared_writes(&store, &who, true).unwrap();
    edit(
        &store,
        &who,
        Change::Set {
            path: path("api.mounts.data"),
            value: json!("/srv"),
        },
    )
    .unwrap();
    admit(&store, &who, 1, &[], None).unwrap();
    let runner = RunnerId::parse("runner").unwrap();
    store.claim(&id(1), &runner).unwrap();
    // The run prepares data for api, while web waits on something else.
    let preview: DeployPreview = serde_json::from_value(json!({
        "namespace": "shop-production",
        "operations": [{
            "index": 0, "machine_id": "a".repeat(32), "service_name": "api",
            "operation": remove_web(), "status": {"type": "pending"}
        }],
        "warnings": [], "would_remove": [], "preserved_volumes": [],
        "blocked": [{
            "service": "web",
            "error": {"code": "conflict", "message": "blocked", "details": {}}
        }]
    }))
    .unwrap();
    store
        .record(&id(1), &runner, RunEvidence::Prepared(preview))
        .unwrap();
    assert!(listed(&store, &who)[0].storage_locked);
}

#[test]
fn a_running_deploy_shows_a_volume_unchanged_once_its_preview_plans_nothing_that_mounts_it() {
    let (store, who) = shop();
    // A new Volume waits with the Service that mounts it.
    admit(&store, &who, 1, &[], None).unwrap();
    prepare(&store, 1, &["web"]);
    assert_eq!(
        outcomes(&store, &who, 1),
        [
            ("web".to_owned(), NodeStatus::Pending),
            ("data".to_owned(), NodeStatus::Pending),
        ]
    );
    execute(&store, 1, Vec::new());

    // Once deployed, a Deploy whose preview plans nothing for `web` settles both.
    admit(&store, &who, 2, &[], None).unwrap();
    prepare(&store, 2, &[]);
    assert_eq!(
        outcomes(&store, &who, 2),
        [
            ("web".to_owned(), NodeStatus::Unchanged),
            ("data".to_owned(), NodeStatus::Unchanged),
        ]
    );
}

fn set_shared_writes(store: &ConfigStore, who: &Actor, on: bool) -> Result<bool, RpcError> {
    store
        .write(
            who,
            &SetVolumeSharedWrites {
                environment: EnvironmentRef::default(),
                volume: VolumeName::parse("data").unwrap(),
                shared_writes: on,
            },
        )
        .map(|set| {
            assert!(set.staged.is_empty(), "shared writes applies at once");
            set.volume.shared_writes
        })
}

fn add_api(store: &ConfigStore, who: &Actor) {
    store
        .write(
            who,
            &CreateService {
                id: ServiceLineageId::parse("00000000-0000-4000-8000-000000000007").unwrap(),
                environment: EnvironmentRef::default(),
                name: ServiceName::parse("api").unwrap(),
                image: Some("caddy:2".into()),
                template: None,
            },
        )
        .unwrap();
}

fn replicas(n: u8) -> Change {
    Change::Set {
        path: path("web.replicas"),
        value: json!(n),
    }
}

const NEXT: &str = "ployz volume set data --shared-writes --env production --project shop";

#[test]
fn a_second_replica_on_a_volume_is_refused_until_shared_writes_is_on() {
    let (store, who) = shop();
    assert!(!listed(&store, &who)[0].volume.shared_writes);
    let refused = edit(&store, &who, replicas(2)).unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::Conflict);
    assert_eq!(
        refused.message,
        "data is attached to web; set replicas to 1, or allow shared writes: ployz volume set data --shared-writes"
    );
    assert_eq!(refused.details["next"], NEXT);

    assert!(set_shared_writes(&store, &who, true).unwrap());
    assert!(listed(&store, &who)[0].volume.shared_writes);
    edit(&store, &who, replicas(2)).unwrap();
}

/// Shared writes lets several replicas write a Volume, all on its one Server.
#[test]
fn replicas_in_two_regions_on_a_volume_are_refused_with_shared_writes_on() {
    let (store, who) = shop();
    set_shared_writes(&store, &who, true).unwrap();
    let counts = |value| Change::Set {
        path: path("web.replicas"),
        value,
    };

    let refused = edit(&store, &who, counts(json!({ "fsn": 1, "syd": 1 }))).unwrap_err();

    assert_eq!(refused.code, RpcErrorCode::Conflict);
    assert_eq!(
        refused.message,
        "data is attached to web; set replicas in one region"
    );
    assert_eq!(
        refused.details["next"],
        "ployz volume inspect data --env production --project shop"
    );
    edit(&store, &who, counts(json!({ "fsn": 2 }))).unwrap();
}

#[test]
fn a_second_service_mounting_a_volume_is_refused_until_shared_writes_is_on() {
    let (store, who) = shop();
    add_api(&store, &who);
    let mount = || Change::Set {
        path: path("api.mounts.data"),
        value: json!("/data"),
    };
    let refused = edit(&store, &who, mount()).unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::Conflict);
    assert_eq!(
        refused.message,
        "data is already mounted by web; allow shared writes first: ployz volume set data --shared-writes"
    );
    assert_eq!(refused.details["next"], NEXT);

    // A new Volume mounted into two Services at once has the same second writer.
    let both = |shared_writes| CreateVolume {
        shared_writes,
        storage_locked: false,
        restored_from: None,
        storage: VolumeKind::Docker {},
        id: VolumeId::parse("00000000-0000-4000-8000-000000000008").unwrap(),
        environment: EnvironmentRef::default(),
        name: VolumeName::parse("uploads").unwrap(),
        mounts: ["web", "api"]
            .map(|service| Mount {
                service: ServiceName::parse(service).unwrap(),
                path: "/uploads".into(),
            })
            .into(),
    };
    let refused = store.write(&who, &both(false)).unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::Conflict);
    assert_eq!(
        refused.message,
        "uploads would be mounted by web, api; add it with shared writes on"
    );
    assert_eq!(
        refused.details["next"],
        "ployz volume add uploads --mount web:/uploads --mount api:/uploads --docker --shared-writes --env production --project shop"
    );
    assert!(store.write(&who, &both(true)).unwrap().volume.shared_writes);

    set_shared_writes(&store, &who, true).unwrap();
    edit(&store, &who, mount()).unwrap();
}

#[test]
fn a_new_volume_on_a_second_replica_is_refused_with_an_add_that_works() {
    let (store, who) = shop();
    add_api(&store, &who);
    edit(
        &store,
        &who,
        Change::Set {
            path: path("api.replicas"),
            value: json!(2),
        },
    )
    .unwrap();
    let add = |shared_writes| CreateVolume {
        shared_writes,
        storage_locked: true,
        restored_from: None,
        storage: VolumeKind::Provisioned {
            maximum_bytes: ProvisionedVolumeMaximumBytes::parse_gb("1.5GB").unwrap(),
        },
        id: VolumeId::parse("00000000-0000-4000-8000-000000000008").unwrap(),
        environment: EnvironmentRef::default(),
        name: VolumeName::parse("uploads").unwrap(),
        mounts: vec![Mount {
            service: ServiceName::parse("api").unwrap(),
            path: "/my $uploads".into(),
        }],
    };
    let refused = store.write(&who, &add(false)).unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::Conflict);
    assert_eq!(
        refused.message,
        "uploads would be attached to api; set replicas to 1, or add it with shared writes on"
    );
    assert_eq!(
        refused.details["next"],
        "ployz volume add uploads --mount 'api:/my $uploads' --size 1.5GB --shared-writes --env production --project shop"
    );
    let words = shell_words::split(refused.details["next"].as_str().unwrap()).unwrap();
    assert!(words.contains(&"api:/my $uploads".to_owned()), "{words:?}");
    assert!(store.write(&who, &add(true)).unwrap().volume.shared_writes);
}

#[test]
fn a_new_volume_refused_in_a_batch_that_creates_its_service_has_no_next() {
    let (store, who) = shop();
    let batch = Batch {
        environment: EnvironmentRef::default(),
        commands: vec![
            BatchCommand::CreateService(CreateService {
                id: ServiceLineageId::parse("00000000-0000-4000-8000-000000000007").unwrap(),
                environment: EnvironmentRef::default(),
                name: ServiceName::parse("api").unwrap(),
                image: Some("caddy:2".into()),
                template: None,
            }),
            BatchCommand::Edit(Edit {
                environment: EnvironmentRef::default(),
                expect: None,
                changes: vec![Change::Set {
                    path: path("api.replicas"),
                    value: json!(2),
                }],
            }),
            BatchCommand::CreateVolume(CreateVolume {
                shared_writes: false,
                storage_locked: false,
                restored_from: None,
                storage: VolumeKind::Docker {},
                id: VolumeId::parse("00000000-0000-4000-8000-000000000008").unwrap(),
                environment: EnvironmentRef::default(),
                name: VolumeName::parse("uploads").unwrap(),
                mounts: vec![Mount {
                    service: ServiceName::parse("api").unwrap(),
                    path: "/uploads".into(),
                }],
            }),
        ],
        expect: None,
    };
    let refused = store.write(&who, &batch).unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::Conflict);
    assert_eq!(
        refused.message,
        "uploads would be attached to api; set replicas to 1, or add it with shared writes on"
    );
    assert!(refused.details.get("next").is_none(), "{}", refused.details);
}

#[test]
fn start_first_on_a_volume_is_refused_until_shared_writes_is_on() {
    let (store, who) = shop();
    let order = |order: &str| Change::Set {
        path: path("web.updateOrder"),
        value: json!(order),
    };
    edit(&store, &who, order("rolling")).unwrap();
    edit(&store, &who, order("stop-first")).unwrap();
    let refused = edit(&store, &who, order("start-first")).unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::Conflict);
    assert_eq!(
        refused.message,
        "web mounts data, and start-first runs two copies on it; set web.updateOrder=stop-first, or allow shared writes: ployz volume set data --shared-writes"
    );
    assert_eq!(
        refused.details["next"],
        "ployz set web.updateOrder=stop-first --env production --project shop"
    );

    set_shared_writes(&store, &who, true).unwrap();
    edit(&store, &who, order("start-first")).unwrap();
    let refused = set_shared_writes(&store, &who, false).unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::Conflict, "{}", refused.message);
}

#[test]
fn shared_writes_turns_off_only_while_one_container_writes() {
    let (store, who) = shop();
    set_shared_writes(&store, &who, true).unwrap();
    edit(&store, &who, replicas(2)).unwrap();
    let refused = set_shared_writes(&store, &who, false).unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::Conflict);
    assert_eq!(
        refused.message,
        "data is written by web; leave one Service with 1 replica before turning shared writes off"
    );
    assert_eq!(
        refused.details["next"],
        "ployz volume inspect data --env production --project shop"
    );
    assert!(listed(&store, &who)[0].volume.shared_writes);

    edit(&store, &who, replicas(1)).unwrap();
    assert!(!set_shared_writes(&store, &who, false).unwrap());
}

#[test]
fn shared_writes_turn_off_only_once_one_writer_is_deployed() {
    let (store, who) = shop();
    set_shared_writes(&store, &who, true).unwrap();
    edit(&store, &who, replicas(3)).unwrap();
    admit(&store, &who, 1, &[], None).unwrap();
    run(&store, 1, Vec::new());
    edit(&store, &who, replicas(1)).unwrap();

    // The next Deploy would start a writer without them beside the three running.
    let refused = set_shared_writes(&store, &who, false).unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::Conflict, "{refused:?}");
    assert_eq!(
        refused.message,
        "data still has 3 writers deployed; deploy it with one Service at 1 replica first, then turn shared writes off"
    );
    assert_eq!(refused.details["next"], "ployz deploy");
    assert!(listed(&store, &who)[0].volume.shared_writes);

    admit(&store, &who, 2, &[], None).unwrap();
    run(&store, 2, Vec::new());
    assert!(!set_shared_writes(&store, &who, false).unwrap());
}

#[test]
fn shared_writes_applies_at_once_and_is_no_diff_row() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    run(&store, 1, Vec::new());
    set_shared_writes(&store, &who, true).unwrap();
    let view = diff(&store, &who);
    assert!(view.changes.is_empty(), "{:?}", view.changes);
    assert!(view.draft_changes.is_empty(), "{:?}", view.draft_changes);
    assert_eq!((view.total_count, view.draft_count), (0, 0));

    // Discarding the whole Volume returns it to the deployed value.
    store
        .write(
            &who,
            &Discard {
                paths: Vec::new(),
                environment: EnvironmentRef::default(),
                target: Some(ployz_store::DiscardTarget::Head),
                path: Some(SettingPath::parse("volumes.data").unwrap()),
                version: None,
            },
        )
        .unwrap();
    assert!(!listed(&store, &who)[0].volume.shared_writes);
}

/// A Deploy or Save at a stale version is refused for the version. When the fresh
/// review deletes data, the refusal hands back the version that binds that loss and
/// the Volumes to accept, so one retry with both goes through.
#[test]
fn a_stale_version_hands_back_the_version_that_binds_the_fresh_loss() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    run(&store, 1, Vec::new());
    let stale = diff(&store, &who).version;
    store
        .write(
            &who,
            &RemoveVolume {
                environment: EnvironmentRef::default(),
                volume: VolumeName::parse("data").unwrap(),
            },
        )
        .unwrap();
    let bound = admit(&store, &who, 2, &[], Some(observed(&['a'])))
        .unwrap_err()
        .details["version"]
        .as_str()
        .unwrap()
        .to_owned();

    let save_at = |version: &str, accept: &[&str]| {
        store.write_trusted(
            &who,
            &Publish {
                id: None,
                environment: EnvironmentRef::default(),
                version: Some(version.to_owned()),
                message: None,
                accept_volume_loss: accept
                    .iter()
                    .map(|name| VolumeName::parse(*name).unwrap())
                    .collect(),
                rule: None,
            },
            &Trusted {
                volumes: Some(observed(&['a'])),
                ..Trusted::default()
            },
        )
    };
    let deploy = admit_at(
        &store,
        &who,
        2,
        &["data"],
        Some(observed(&['a'])),
        Some(stale.clone()),
    )
    .unwrap_err();
    let save = save_at(&stale, &["data"]).unwrap_err();
    for refused in [deploy, save] {
        assert_eq!(refused.code, RpcErrorCode::Conflict);
        assert_eq!(refused.details["volume_loss"]["version"], json!(bound));
        assert_eq!(refused.details["volume_loss"]["accept"], json!(["data"]));
        assert_eq!(
            refused.details["volume_loss"]["volumes"][0]["name"],
            json!("data")
        );
    }

    // Without the observation that finds the data, it is the plain conflict.
    let unobserved = admit_at(&store, &who, 2, &["data"], None, Some(stale)).unwrap_err();
    assert_eq!(unobserved.code, RpcErrorCode::Conflict);
    assert!(
        unobserved.details.get("volume_loss").is_none(),
        "{unobserved:?}"
    );

    admit_at(
        &store,
        &who,
        2,
        &["data"],
        Some(observed(&['a'])),
        Some(bound),
    )
    .unwrap();
}

/// Claim Deployment `n` and record a Deploy Preview that makes the Volume's first copy on
/// `on`. Returns the Deployment and the first copies its Intent was lowered with.
fn place_first_copy(
    store: &ConfigStore,
    n: u8,
    on: char,
) -> (ployz_store::DeploymentSummary, Value) {
    let runner = RunnerId::parse("runner").unwrap();
    let claimed = store.claim(&id(n), &runner).unwrap();
    let preview: DeployPreview = serde_json::from_value(json!({
        "namespace": "shop-production", "operations": [], "warnings": [],
        "would_remove": [], "preserved_volumes": [],
        "volumes_to_create": [{
            "machine_id": machine(on), "name": DOCKER_VOLUME, "maximum_bytes": 1_073_741_824,
            "first_copy": {},
        }],
    }))
    .unwrap();
    let summary = store
        .record(&id(n), &runner, RunEvidence::Prepared(preview))
        .unwrap();
    let lowered = serde_json::to_value(&claimed.intent).unwrap();
    (summary, lowered["first_copies"].clone())
}

/// The Server the first Deployment chose for a Volume's first copy stands for every later
/// one, whatever became of the first: a later Deployment that would start the Volume on
/// another Server ends before it sends anything.
#[test]
fn the_first_deploy_to_place_a_volume_decides_where_it_starts() {
    let (store, who) = shop();
    let runner = RunnerId::parse("runner").unwrap();
    admit(&store, &who, 1, &[], None).unwrap();
    let (first, lowered) = place_first_copy(&store, 1, 'a');
    assert_eq!(first.status, DeploymentStatus::Running);
    assert_eq!(lowered, Value::Null);
    store
        .record(&id(1), &runner, RunEvidence::NotExecuted("Lost".into()))
        .unwrap();

    admit(&store, &who, 2, &[], None).unwrap();
    let (elsewhere, lowered) = place_first_copy(&store, 2, 'b');
    assert_eq!(lowered, json!({ DOCKER_VOLUME: machine('a') }));
    assert_eq!(elsewhere.status, DeploymentStatus::Failed);
    assert_eq!(
        elsewhere.outcome,
        Some(Outcome::NotExecuted {
            reason: "Another deploy placed volume data on a different server first. Deploy again."
                .into(),
            cause: Vec::new(),
            needs_upload: Vec::new(),
            same_again: false,
        })
    );

    admit(&store, &who, 3, &[], None).unwrap();
    let (again, lowered) = place_first_copy(&store, 3, 'a');
    assert_eq!(lowered, json!({ DOCKER_VOLUME: machine('a') }));
    assert_eq!(again.status, DeploymentStatus::Running);
}

#[test]
fn a_staged_move_mounts_its_new_volume_where_the_old_one_was() {
    let (store, who) = shop();
    let to = machine('b');
    let staged = store
        .write(
            &who,
            &ployz_store::StageMove {
                id: VolumeId::parse("00000000-0000-4000-8000-000000000009").unwrap(),
                environment: EnvironmentRef::default(),
                service: ServiceName::parse("web").unwrap(),
                volume: None,
                to,
                name: None,
                max_downtime_secs: None,
                keep_mirror: true,
            },
        )
        .unwrap();
    assert_eq!(staged.volume.name.as_str(), "data-2");
    let mounts = |name: &str| {
        store
            .read(
                &who,
                &VolumeQuery {
                    environment: EnvironmentRef::default(),
                    volume: VolumeName::parse(name).unwrap(),
                },
            )
            .unwrap()
            .volume
            .mounts
    };
    assert_eq!(
        mounts("data-2"),
        [Mount {
            service: ServiceName::parse("web").unwrap(),
            path: "/data".into(),
        }]
    );
    assert!(
        mounts("data").is_empty(),
        "the old volume stays, not in use"
    );
}

#[test]
fn a_staged_move_lowers_its_new_volume_under_another_reference_at_the_same_path() {
    let (store, who) = shop();
    let runner = RunnerId::parse("runner").unwrap();
    let lowered = |n: u8| {
        admit(&store, &who, n, &[], None).unwrap();
        let claimed = store.claim(&id(n), &runner).unwrap();
        store
            .record(&id(n), &runner, RunEvidence::NotExecuted("Lost".into()))
            .unwrap();
        let graph = claimed.intent.target[0].volume_graph().clone();
        let mount = graph.mounts()[0].clone();
        (mount.volume, mount.target)
    };
    let (was, at) = lowered(1);
    store
        .write(
            &who,
            &ployz_store::StageMove {
                id: VolumeId::parse("00000000-0000-4000-8000-000000000009").unwrap(),
                environment: EnvironmentRef::default(),
                service: ServiceName::parse("web").unwrap(),
                volume: None,
                to: machine('b'),
                name: None,
                max_downtime_secs: None,
                keep_mirror: true,
            },
        )
        .unwrap();
    let (is, still) = lowered(2);
    assert_ne!(was, is);
    assert_eq!(at, still);
}

#[test]
fn a_move_of_a_service_with_two_volumes_names_the_one_it_takes() {
    let (store, who) = shop();
    store
        .write(
            &who,
            &CreateVolume {
                shared_writes: false,
                storage_locked: false,
                restored_from: None,
                storage: ployz_core::config::VolumeKind::Docker {},
                id: VolumeId::parse("00000000-0000-4000-8000-000000000008").unwrap(),
                environment: EnvironmentRef::default(),
                name: VolumeName::parse("logs").unwrap(),
                mounts: vec![Mount {
                    service: ServiceName::parse("web").unwrap(),
                    path: "/logs".into(),
                }],
            },
        )
        .unwrap();
    let stage = |volume: Option<&str>| ployz_store::StageMove {
        id: VolumeId::parse("00000000-0000-4000-8000-000000000009").unwrap(),
        environment: EnvironmentRef::default(),
        service: ServiceName::parse("web").unwrap(),
        volume: volume.map(|name| VolumeName::parse(name).unwrap()),
        to: machine('b'),
        name: None,
        max_downtime_secs: Some(60),
        keep_mirror: false,
    };
    assert_eq!(
        code(store.write(&who, &stage(None))),
        RpcErrorCode::InvalidArgument
    );
    let staged = store.write(&who, &stage(Some("logs"))).unwrap();
    assert_eq!(staged.volume.name.as_str(), "logs-2");
}

fn restore(store: &ConfigStore, who: &Actor, keep_as_new: bool) -> ployz_store::RestoreStaged {
    store
        .write(
            who,
            &ployz_store::RestoreVolume {
                id: VolumeId::parse("00000000-0000-4000-8000-000000000009").unwrap(),
                environment: EnvironmentRef::default(),
                volume: VolumeName::parse("data").unwrap(),
                at: 1_700_000_000,
                name: None,
                keep_as_new,
            },
        )
        .unwrap()
}

fn mounts_of(store: &ConfigStore, who: &Actor, name: &str) -> Vec<Mount> {
    store
        .read(
            who,
            &VolumeQuery {
                environment: EnvironmentRef::default(),
                volume: VolumeName::parse(name).unwrap(),
            },
        )
        .unwrap()
        .volume
        .mounts
}

#[test]
fn a_deploy_of_a_restore_that_never_landed_ends_before_anything_stops() {
    let (store, who) = shop();
    let staged = restore(&store, &who, false);
    assert_eq!(staged.volume.name.as_str(), "data-2");
    assert_eq!(
        mounts_of(&store, &who, "data-2"),
        [Mount {
            service: ServiceName::parse("web").unwrap(),
            path: "/data".into(),
        }]
    );
    assert!(mounts_of(&store, &who, "data").is_empty());
    let restore = store
        .read(
            &who,
            &VolumeQuery {
                environment: EnvironmentRef::default(),
                volume: VolumeName::parse("data-2").unwrap(),
            },
        )
        .unwrap()
        .volume
        .restore
        .unwrap();
    assert_eq!(
        (&restore.source, &restore.source_birth, &restore.into),
        (
            &Some(staged.source.clone()),
            &staged.source_birth,
            &Some(staged.into.clone())
        ),
        "a pending restore's listing names what its step names, so it can be retried"
    );
    assert_eq!(
        (
            restore.from.unwrap().as_str(),
            restore.at,
            restore.moved,
            restore.state
        ),
        (
            "data",
            1_700_000_000,
            false,
            ployz_store::RestoreState::Pending
        )
    );

    admit(&store, &who, 1, &[], None).unwrap();
    let refused = store
        .claim(&id(1), &RunnerId::parse("runner").unwrap())
        .unwrap_err();
    assert_eq!(
        refused.message,
        "data-2 hasn't been restored yet. Restore it again, or discard it."
    );
}

#[test]
fn every_retry_of_a_staged_restore_reads_the_birth_it_was_staged_with() {
    let (store, who) = shop();
    let staged = restore(&store, &who, false);
    assert_eq!(
        (staged.birth.namespace.clone(), staged.birth.name.as_str()),
        (staged.namespace.clone(), "data-2")
    );
    let listed = store
        .read(
            &who,
            &VolumeQuery {
                environment: EnvironmentRef::default(),
                volume: VolumeName::parse("data-2").unwrap(),
            },
        )
        .unwrap()
        .volume
        .restore
        .unwrap()
        .birth;
    assert_eq!(listed, Some(staged.birth));
}

#[test]
fn a_restore_records_whether_it_took_over_its_volume() {
    for keep_as_new in [false, true] {
        let (store, who) = shop();
        restore(&store, &who, keep_as_new);
        let restored = store
            .read(
                &who,
                &VolumeQuery {
                    environment: EnvironmentRef::default(),
                    volume: VolumeName::parse("data-2").unwrap(),
                },
            )
            .unwrap()
            .volume
            .restore
            .unwrap();
        assert_eq!(
            restored.took_over_mounts, !keep_as_new,
            "kept as new: {keep_as_new}"
        );
    }
}

#[test]
fn a_backup_restore_takes_the_mounts_only_at_the_revision_they_were_chosen_at() {
    let (store, who) = shop();
    let at = |store: &ConfigStore| {
        let query = EnvironmentQuery {
            environment: EnvironmentRef::default(),
            path: None,
            all: false,
        };
        store.read(&who, &query).unwrap().environment.revision.0
    };
    let chosen = at(&store);
    let restore = |reviewed: Option<u64>| -> ployz_store::RestoreBackup {
        serde_json::from_value(json!({
            "id": "00000000-0000-4000-8000-000000000009",
            "name": "data-restored",
            "origin": "a".repeat(64),
            "manifest": "b".repeat(64),
            "bound": 1_000_000_000_u64,
            "at": 1_765_000_000_000_u64,
            "made_at": 1_765_000_100_000_u64,
            "nonce": "c".repeat(32),
            "replaces": "data",
            "reviewed": reviewed,
        }))
        .unwrap()
    };
    let web = [Mount {
        service: ServiceName::parse("web").unwrap(),
        path: "/data".into(),
    }];

    assert_eq!(
        code(store.write(&who, &restore(None))),
        RpcErrorCode::InvalidArgument
    );
    assert_eq!(
        code(store.write(&who, &restore(Some(chosen - 1)))),
        RpcErrorCode::Conflict
    );
    assert_eq!(at(&store), chosen, "a refused restore writes nothing");
    assert_eq!(mounts_of(&store, &who, "data"), web);

    let staged = store.write(&who, &restore(Some(chosen))).unwrap();
    assert_eq!(
        staged.volume.storage,
        VolumeKind::Provisioned {
            maximum_bytes: 1_000_000_000.try_into().unwrap()
        },
        "the restored Volume keeps the backup's size limit, not the default"
    );
    assert_eq!(mounts_of(&store, &who, "data-restored"), web);
    assert!(mounts_of(&store, &who, "data").is_empty());

    let later: CreateVolume = serde_json::from_value(
        json!({ "id": "00000000-0000-4000-8000-000000000010", "name": "later" }),
    )
    .unwrap();
    store.write(&who, &later).unwrap();
    let replayed = store.write(&who, &restore(Some(chosen))).unwrap();
    assert_eq!(replayed, staged, "a resent restore answers as it first did");
    assert_eq!(mounts_of(&store, &who, "data-restored"), web);
}

#[test]
fn a_restore_kept_as_new_leaves_the_service_on_its_volume() {
    let (store, who) = shop();
    restore(&store, &who, true);
    assert!(mounts_of(&store, &who, "data-2").is_empty());
    assert_eq!(mounts_of(&store, &who, "data").len(), 1);

    admit(&store, &who, 1, &[], None).unwrap();
    store
        .claim(&id(1), &RunnerId::parse("runner").unwrap())
        .unwrap();
}

fn failover_step(
    staged: &ployz_store::RestoreStaged,
    origin: ployz_core::VolumeOrigin,
) -> ployz_core::authority::Signed<ployz_core::authority::ConfirmationStep> {
    use ployz_core::authority::{
        ConfirmationStep, ConfirmationTerms, ConfirmedMirror, ConfirmedVolume, Signed, Signer,
        SignerKey, SkippedHolder, Timestamp,
    };
    let signer = Signer::from_seed(&[7; 32]);
    let terms = ConfirmationTerms {
        cluster: ployz_core::SealingPublicKey::from_bytes([5; 32]),
        namespace: staged.namespace.clone(),
        service: ServiceName::parse("web").unwrap(),
        birth: ployz_core::baton::ServiceBirth {
            namespace: staged.namespace.clone(),
            made_at: Timestamp::from_millis(1).unwrap(),
            nonce: ployz_core::BirthNonce::from_bytes([4; 16]),
        },
        skipped: SkippedHolder {
            machine: MachineId::parse("a".repeat(32)).unwrap(),
            number: 7,
        },
        before: Vec::new(),
        handing_to: None,
        target: MachineId::parse("b".repeat(32)).unwrap(),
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
    Signed::proposed(&body, Signed::sign(&bundle, &signer).unwrap()).unwrap()
}

#[test]
fn a_failover_records_the_volume_it_staged_on_its_target_and_nothing_else() {
    let (store, who) = shop();
    let staged = restore(&store, &who, false);
    let wrong = ployz_core::VolumeOrigin::legacy(&staged.into);
    let refused = store
        .write(
            &who,
            &ployz_store::RecordFailover {
                environment: EnvironmentRef::default(),
                step: failover_step(&staged, wrong),
            },
        )
        .unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::InvalidArgument);
    let origin = ployz_core::VolumeOrigin::of(&staged.birth).unwrap();
    let recorded = store
        .write(
            &who,
            &ployz_store::RecordFailover {
                environment: EnvironmentRef::default(),
                step: failover_step(&staged, origin),
            },
        )
        .unwrap();
    assert_eq!(recorded.volumes.len(), 1);
    assert_eq!(recorded.volumes[0].name.as_str(), "data-2");
}

#[test]
fn a_failover_into_a_volume_the_service_doesnt_mount_is_refused() {
    let (store, who) = shop();
    let staged = restore(&store, &who, true);
    let origin = ployz_core::VolumeOrigin::of(&staged.birth).unwrap();
    let refused = store
        .write(
            &who,
            &ployz_store::RecordFailover {
                environment: EnvironmentRef::default(),
                step: failover_step(&staged, origin),
            },
        )
        .unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::InvalidArgument);
}

fn start_anyway_step(
    namespace: &ployz_core::Namespace,
    volume: &ployz_core::DockerVolumeName,
    origin: ployz_core::VolumeOrigin,
) -> ployz_core::authority::Signed<ployz_core::authority::ConfirmationStep> {
    use ployz_core::authority::{
        ConfirmationStep, ConfirmationTerms, ConfirmedVolume, Signed, Signer, SignerKey,
        SkippedHolder, Timestamp,
    };
    let signer = Signer::from_seed(&[7; 32]);
    let terms = ConfirmationTerms {
        cluster: ployz_core::SealingPublicKey::from_bytes([5; 32]),
        namespace: namespace.clone(),
        service: ServiceName::parse("web").unwrap(),
        birth: ployz_core::baton::ServiceBirth {
            namespace: namespace.clone(),
            made_at: Timestamp::from_millis(1).unwrap(),
            nonce: ployz_core::BirthNonce::from_bytes([4; 16]),
        },
        skipped: SkippedHolder {
            machine: machine('b'),
            number: 8,
        },
        before: Vec::new(),
        handing_to: None,
        target: machine('a'),
        volumes: vec![ConfirmedVolume {
            name: volume.clone(),
            origin,
            point: ployz_core::SnapshotGuid::new(42),
            taken_at: Timestamp::from_millis(1_700_000_000_000).unwrap(),
            mirror: None,
        }],
        operation: ployz_core::OperationId::parse("0f8fad5bd9cb469fa16570867728950e").unwrap(),
        issued_at: Timestamp::from_millis(1_000).unwrap(),
        expires_at: Timestamp::from_millis(2_000).unwrap(),
    };
    let (body, bundle) =
        ConfirmationStep::drafted(&terms, SignerKey::Device(signer.public().into())).unwrap();
    Signed::proposed(&body, Signed::sign(&bundle, &signer).unwrap()).unwrap()
}

#[test]
fn a_start_anyway_mounts_the_service_back_on_the_volume_its_move_left() {
    let (store, who) = shop();
    let named = restore(&store, &who, true);
    let (old, namespace) = (named.source, named.namespace);
    store
        .write(
            &who,
            &ployz_store::StageMove {
                id: VolumeId::parse("00000000-0000-4000-8000-000000000010").unwrap(),
                environment: EnvironmentRef::default(),
                service: ServiceName::parse("web").unwrap(),
                volume: None,
                to: machine('b'),
                name: None,
                max_downtime_secs: None,
                keep_mirror: true,
            },
        )
        .unwrap();
    let record = |origin| ployz_store::RecordStartAnyway {
        environment: EnvironmentRef::default(),
        step: start_anyway_step(&namespace, &old, origin),
    };
    let other =
        ployz_core::VolumeOrigin::legacy(&ployz_core::DockerVolumeName::parse("other").unwrap());
    let refused = store.write(&who, &record(other)).unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::InvalidArgument);
    assert!(mounts_of(&store, &who, "data").is_empty());

    let recorded = store
        .write(&who, &record(ployz_core::VolumeOrigin::legacy(&old)))
        .unwrap();
    assert_eq!(recorded.volumes[0].name.as_str(), "data");
    assert_eq!(
        mounts_of(&store, &who, "data"),
        [Mount {
            service: ServiceName::parse("web").unwrap(),
            path: "/data".into(),
        }]
    );
    assert!(
        mounts_of(&store, &who, "data-2").is_empty(),
        "the move's volume stays, not in use"
    );
    let moved = namespace.volume_name(
        &ployz_core::DockerVolumeName::for_resource("00000000-0000-4000-8000-000000000010")
            .unwrap(),
    );
    assert_eq!(
        recorded.remounted,
        [ployz_store::Remounted {
            from: ployz_core::authority::GrantVolume {
                origin: ployz_core::VolumeOrigin::legacy(&moved),
                name: moved,
            },
            from_name: VolumeName::parse("data-3").unwrap(),
            to: ployz_core::authority::GrantVolume {
                origin: ployz_core::VolumeOrigin::legacy(&old),
                name: old.clone(),
            },
            to_name: VolumeName::parse("data").unwrap(),
        }]
    );
    let again = store
        .write(&who, &record(ployz_core::VolumeOrigin::legacy(&old)))
        .unwrap();
    assert!(again.remounted.is_empty(), "{again:?}");
}

#[test]
fn discarding_a_staged_restore_and_its_mount_change_leaves_the_volume_as_deployed() {
    let (store, who) = shop();
    admit(&store, &who, 1, &[], None).unwrap();
    run(&store, 1, Vec::new());
    let before = diff(&store, &who).review_changes();
    let staged = restore(&store, &who, false);
    assert!(mounts_of(&store, &who, "data").is_empty());
    for discarded in [
        format!("volumes.{}", staged.volume.name),
        "web.mounts.data".to_owned(),
    ] {
        store
            .write(
                &who,
                &Discard {
                    paths: Vec::new(),
                    environment: EnvironmentRef::default(),
                    target: None,
                    path: Some(path(&discarded)),
                    version: None,
                },
            )
            .unwrap();
    }
    assert!(
        listed(&store, &who)
            .iter()
            .all(|listing| listing.volume.name != staged.volume.name)
    );
    assert_eq!(
        mounts_of(&store, &who, "data"),
        [Mount {
            service: ServiceName::parse("web").unwrap(),
            path: "/data".into(),
        }]
    );
    assert_eq!(diff(&store, &who).review_changes(), before);
}

const TRASH_ENTRY: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaa";

fn trash_machine() -> MachineId {
    MachineId::parse("d".repeat(32)).unwrap()
}

/// Stage a restore of Trash entry `TRASH_ENTRY` into Volume `restored`, mounted by `web`.
fn restore_trash(store: &ConfigStore, who: &Actor) -> ployz_store::RestoreStaged {
    use ployz_core::authority::Timestamp;
    let staged = store
        .write(
            who,
            &ployz_store::RestoreTrash {
                id: VolumeId::parse("00000000-0000-4000-8000-000000000009").unwrap(),
                environment: EnvironmentRef::default(),
                name: VolumeName::parse("restored").unwrap(),
                trash_id: TRASH_ENTRY.parse().unwrap(),
                machine: trash_machine(),
                source_name: "old-shop_vol-data".into(),
                bound: 2_000_000_000.try_into().unwrap(),
                at: Timestamp::from_millis(1_765_000_000_000).unwrap(),
                made_at: Timestamp::from_millis(1_765_000_100_000).unwrap(),
                nonce: ployz_core::BirthNonce::from_bytes([3; 16]),
            },
        )
        .unwrap();
    store
        .write(
            who,
            &Edit {
                environment: EnvironmentRef::default(),
                expect: None,
                changes: vec![Change::Set {
                    path: SettingPath::parse("web.mounts.restored").unwrap(),
                    value: json!("/restored"),
                }],
            },
        )
        .unwrap();
    staged
}

fn trash_into_approval(
    staged: &ployz_store::RestoreStaged,
    edit: impl FnOnce(&mut ployz_core::authority::TrashIntoApproval),
) -> ployz_core::authority::TrashIntoApproval {
    use ployz_core::authority::{Signer, SignerKey, Timestamp, TrashIntoApproval, TrashIntoTerms};
    let signer = Signer::from_seed(&[7; 32]);
    let mut body = TrashIntoApproval::drafted(&TrashIntoTerms {
        cluster: ployz_core::SealingPublicKey::from_bytes([5; 32]),
        machine: trash_machine(),
        id: TRASH_ENTRY.parse().unwrap(),
        namespace: staged.namespace.clone(),
        into: staged.into.clone(),
        birth: staged.birth.clone(),
        issued_at: Timestamp::from_millis(1_000).unwrap(),
        signer: SignerKey::Device(signer.public().into()),
    });
    edit(&mut body);
    body
}

fn record_trash(
    store: &ConfigStore,
    who: &Actor,
    approval: ployz_core::authority::Signed<ployz_core::authority::TrashIntoApproval>,
) -> Result<ployz_store::VolumeStaged, RpcError> {
    store.write(
        who,
        &ployz_store::RecordTrashRestore {
            environment: EnvironmentRef::default(),
            approval,
        },
    )
}

fn signed(
    body: &ployz_core::authority::TrashIntoApproval,
) -> ployz_core::authority::Signed<ployz_core::authority::TrashIntoApproval> {
    let signer = ployz_core::authority::Signer::from_seed(&[7; 32]);
    ployz_core::authority::Signed::sign(body, &signer).unwrap()
}

fn listed_restore(store: &ConfigStore, who: &Actor) -> ployz_store::RestoreListing {
    store
        .read(
            who,
            &VolumeQuery {
                environment: EnvironmentRef::default(),
                volume: VolumeName::parse("restored").unwrap(),
            },
        )
        .unwrap()
        .volume
        .restore
        .unwrap()
}

#[test]
fn a_trash_restore_names_its_entry_and_blocks_a_deploy_until_its_server_made_the_volume() {
    let (store, who) = shop();
    let staged = restore_trash(&store, &who);
    let listed = listed_restore(&store, &who);
    assert_eq!(
        (
            listed.state,
            listed.from,
            listed.source,
            listed.into,
            listed.birth
        ),
        (
            ployz_store::RestoreState::Pending,
            None,
            None,
            Some(staged.into.clone()),
            Some(staged.birth)
        ),
        "the entry is in no Namespace, so nothing names it as a source"
    );
    assert_eq!(
        listed.trash,
        Some(ployz_core::config::RestoredTrash {
            id: TRASH_ENTRY.parse().unwrap(),
            machine: trash_machine(),
        })
    );

    admit(&store, &who, 1, &[], None).unwrap();
    let refused = store
        .claim(&id(1), &RunnerId::parse("runner").unwrap())
        .unwrap_err();
    assert_eq!(
        refused.message,
        "restored hasn't been restored yet. Restore it again, or discard it."
    );
}

#[test]
fn a_recorded_trash_restore_lets_the_deploy_mount_the_new_volume() {
    let (store, who) = shop();
    let staged = restore_trash(&store, &who);
    let approval = signed(&trash_into_approval(&staged, |_| {}));
    record_trash(&store, &who, approval.clone()).unwrap();
    record_trash(&store, &who, approval).expect("a retry records nothing new");
    assert_eq!(
        listed_restore(&store, &who).state,
        ployz_store::RestoreState::Ready
    );

    admit(&store, &who, 1, &[], None).unwrap();
    store
        .claim(&id(1), &RunnerId::parse("runner").unwrap())
        .unwrap();
}

#[test]
fn a_trash_restore_records_only_a_signed_approval_of_the_entry_it_was_staged_with() {
    let (store, who) = shop();
    let staged = restore_trash(&store, &who);
    let unsigned =
        ployz_core::authority::Signed::unsigned(&trash_into_approval(&staged, |_| {})).unwrap();
    let other_namespace = ployz_core::Namespace::parse("other-production").unwrap();
    for (approval, why) in [
        (unsigned, "unsigned"),
        (
            signed(&trash_into_approval(&staged, |body| {
                body.id = "bbbbbbbbbbbbbbbbbbbbbbbbbb".parse().unwrap();
            })),
            "another entry",
        ),
        (
            signed(&trash_into_approval(&staged, |body| {
                body.machine = MachineId::parse("e".repeat(32)).unwrap();
            })),
            "another Server",
        ),
        (
            signed(&trash_into_approval(&staged, |body| {
                body.birth.nonce = ployz_core::BirthNonce::from_bytes([9; 16]);
            })),
            "another birth",
        ),
        (
            signed(&trash_into_approval(&staged, |body| {
                body.namespace = other_namespace.clone();
                body.birth.namespace = other_namespace.clone();
            })),
            "another environment",
        ),
    ] {
        assert_eq!(
            code(record_trash(&store, &who, approval)),
            RpcErrorCode::InvalidArgument,
            "{why}"
        );
    }
    assert_eq!(
        listed_restore(&store, &who).state,
        ployz_store::RestoreState::Pending,
        "a refused approval records nothing"
    );
}
