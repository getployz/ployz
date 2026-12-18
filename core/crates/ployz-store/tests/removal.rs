#![expect(
    clippy::indexing_slicing,
    reason = "Fixed test fixtures use indexing; missing entries must fail the test."
)]
//! Environment lifecycle through the Store's interface only, on SQLite and on
//! Postgres (see `backend`): listing, the Default Environment, and `remove`, which
//! marks an Environment or a Project, takes what still runs off the Servers and
//! deletes it from the Store once nothing of it runs.

use std::collections::BTreeMap;

use ployz_core::{
    DeployOutcome, DeployPreview, DockerVolumeId, DockerVolumeName, MachineId, RpcError,
    RpcErrorCode, ServiceName, VolumeRemoval, VolumeRemovalOutcome,
};
use ployz_store::{
    Actor, Admit, AdmitRemoval, Approval, Automated, Cancel, CancelRemoval, ConfigStore,
    CreateEnvironment, CreateProject, CreateService, CreateVolume, DeleteNow, Deploy, DeploymentId,
    DeploymentStatus, DeploymentSummary, DueQuery, EnvironmentId, EnvironmentName, EnvironmentRef,
    EnvironmentsQuery, LeftStatus, Mount, OrganizationId, ProjectId, ProjectName, Publish, Removal,
    RemovalsQuery, Remove, RemovedQuery, RenameProject, RunEvidence, RunnerId, ServiceLineageId,
    SetDefaultEnvironment, ShutDown, Sweep, SyncChanges, SystemEvent, TrashQuery, Trusted,
    VolumeId, VolumeName, VolumeObservation, Written,
};
use serde_json::json;

use ployz_store::testing::backend;

fn uuid(n: u8) -> String {
    format!("00000000-0000-4000-8000-0000000000{n:02}")
}

fn at(environment: &str) -> EnvironmentRef {
    EnvironmentRef {
        project: None,
        environment: Some(EnvironmentName::parse(environment).unwrap()),
    }
}

/// Project `shop`: `production` runs `web` and `db`, which mounts Volume `data`.
fn shop() -> (ConfigStore, Actor) {
    shop_in(backend::open())
}

/// [`shop`] in `store`.
fn shop_in(store: ConfigStore) -> (ConfigStore, Actor) {
    let who = Actor::system(OrganizationId::parse("org").unwrap());
    store
        .write(
            &who,
            &CreateProject {
                id: ProjectId::parse(uuid(1)).unwrap(),
                name: ProjectName::parse("shop").unwrap(),
                default_environment: EnvironmentId::parse(uuid(2)).unwrap(),
                region: None,
            },
        )
        .unwrap();
    for (n, name) in [(3, "web"), (4, "db")] {
        store
            .write(
                &who,
                &CreateService {
                    id: ServiceLineageId::parse(uuid(n)).unwrap(),
                    environment: EnvironmentRef::default(),
                    name: ServiceName::parse(name).unwrap(),
                    image: Some("postgres:17".into()),
                    template: None,
                },
            )
            .unwrap();
    }
    volume(&store, &who, 5, "data");
    store
        .write(
            &who,
            &CreateEnvironment {
                id: EnvironmentId::parse(uuid(6)).unwrap(),
                project: None,
                name: EnvironmentName::parse("staging").unwrap(),
                region: None,
                from: None,
            },
        )
        .unwrap();
    (store, who)
}

/// Give `production`'s `db` Volume `name`, with ID `uuid(n)`.
fn volume(store: &ConfigStore, who: &Actor, n: u8, name: &str) {
    store
        .write(
            who,
            &CreateVolume {
                storage_locked: false,
                restored_from: None,
                shared_writes: false,
                storage: ployz_core::config::VolumeKind::Docker {},
                id: VolumeId::parse(uuid(n)).unwrap(),
                environment: EnvironmentRef::default(),
                name: VolumeName::parse(name).unwrap(),
                mounts: vec![Mount {
                    service: ServiceName::parse("db").unwrap(),
                    path: format!("/{name}"),
                }],
            },
        )
        .unwrap();
}

/// [`shop`] with `production` deployed and its Copy `fix`, running only `web`, deployed.
fn branched() -> (ConfigStore, Actor) {
    let (store, who) = shop();
    deploy(&store, &who, "production", 1, &["web", "db"]);
    branch(&store, &who, "fix");
    deploy(&store, &who, "fix", 2, &["web"]);
    (store, who)
}

fn branch(store: &ConfigStore, who: &Actor, name: &str) {
    store
        .write(
            who,
            &CreateEnvironment {
                id: EnvironmentId::parse(uuid(7)).unwrap(),
                project: None,
                name: EnvironmentName::parse(name).unwrap(),
                region: None,
                from: Some(EnvironmentName::parse("production").unwrap()),
            },
        )
        .unwrap();
    // It runs only its own web: the copy of db and its Volume go before its first Deploy.
    store
        .write(
            who,
            &ployz_store::RemoveService {
                environment: at(name),
                service: ployz_core::ServiceName::parse("db").unwrap(),
            },
        )
        .unwrap();
    store
        .write(
            who,
            &ployz_store::RemoveVolume {
                environment: at(name),
                volume: VolumeName::parse("data").unwrap(),
            },
        )
        .unwrap();
}

fn id(n: u8) -> DeploymentId {
    DeploymentId::parse(format!("00000000-0000-4000-8000-0000000001{n:02}")).unwrap()
}

fn runner() -> RunnerId {
    RunnerId::parse("runner").unwrap()
}

/// Claim Deployment `id` and record a Deploy Preview touching `services`.
fn prepare(store: &ConfigStore, id: &DeploymentId, services: &[&str]) -> ployz_store::Claimed {
    let claimed = store.claim(id, &runner()).unwrap();
    let preview: DeployPreview = serde_json::from_value(json!({
        "namespace": claimed.intent.namespace,
        "operations": services.iter().enumerate().map(|(index, name)| json!({
            "index": index, "machine_id": "a".repeat(32), "service_name": name,
            "operation": operation(index), "status": {"type": "pending"}
        })).collect::<Vec<_>>(),
        "warnings": [], "would_remove": [], "preserved_volumes": []
    }))
    .unwrap();
    store
        .record(id, &runner(), RunEvidence::Prepared(preview))
        .unwrap();
    claimed
}

fn operation(index: usize) -> serde_json::Value {
    json!({"type": "remove_container", "machine_id": "a".repeat(32),
           "container_id": format!("{index:x}").repeat(64)})
}

fn executed(
    store: &ConfigStore,
    id: &DeploymentId,
    (outcome, progress): (serde_json::Value, Vec<ployz_store::ServerProgress>),
    removed: Vec<VolumeRemoval>,
) {
    let outcome: DeployOutcome<ployz_core::ExecutionError> =
        serde_json::from_value(outcome).unwrap();
    store
        .record(
            id,
            &runner(),
            RunEvidence::Executed {
                progress,
                outcome: Box::new(outcome),
                removed,
            },
        )
        .unwrap();
}

/// Record that Deployment `id` succeeded for `services` and deleted `removed`.
fn succeed(store: &ConfigStore, id: &DeploymentId, services: &[&str], removed: Vec<VolumeRemoval>) {
    executed(
        store,
        id,
        (
            json!({
                "type": "success",
                "completed": (0..services.len()).map(operation).collect::<Vec<_>>()
            }),
            Vec::new(),
        ),
        removed,
    );
}

/// Run Deployment `id` for `services` to a failure on Server `a…`.
fn fail(store: &ConfigStore, id: &DeploymentId, services: &[&str]) {
    let busy = RpcError::internal("busy").with_details(json!({}));
    fail_with(store, id, services, busy);
}

/// Fail `id` on Server `a…` with `error`.
fn fail_with(store: &ConfigStore, id: &DeploymentId, services: &[&str], error: RpcError) {
    prepare(store, id, services);
    let error = json!({ "type": "machine", "action": "RemoveContainer", "error": error });
    let rows: Vec<ployz_core::OperationRow> = serde_json::from_value(json!([{
        "index": 0, "machine_id": "a".repeat(32), "service_name": services[0],
        "operation": operation(0), "status": {"type": "failed", "error": error}
    }]))
    .unwrap();
    executed(
        store,
        id,
        (
            json!({
                "type": "failed", "completed": [],
                "failed": {"type": "operation", "operation": operation(0), "error": error},
                "unexecuted": []
            }),
            ployz_store::RowTracker::default().changes(&rows),
        ),
        Vec::new(),
    );
}

/// Run Deployment `id` for `services` to `applied`, deleting `removed`.
fn run(store: &ConfigStore, id: &DeploymentId, services: &[&str], removed: Vec<VolumeRemoval>) {
    prepare(store, id, services);
    succeed(store, id, services, removed);
}

/// Run Deployment `id` for `services` to `applied` on Server `a…`, which its rows
/// name `name`.
fn run_named(store: &ConfigStore, id: &DeploymentId, services: &[&str], name: &str) {
    prepare(store, id, services);
    let rows: Vec<ployz_core::OperationRow> = serde_json::from_value(json!(
        services
            .iter()
            .enumerate()
            .map(|(index, service)| json!({
                "index": index, "machine_id": "a".repeat(32), "machine_name": name,
                "service_name": service, "operation": operation(index),
                "status": {"type": "completed"}
            }))
            .collect::<Vec<_>>()
    ))
    .unwrap();
    executed(
        store,
        id,
        (
            json!({
                "type": "success",
                "completed": (0..services.len()).map(operation).collect::<Vec<_>>()
            }),
            ployz_store::RowTracker::default().changes(&rows),
        ),
        Vec::new(),
    );
}

fn deploy(store: &ConfigStore, who: &Actor, environment: &str, n: u8, services: &[&str]) {
    admit_deploy(store, who, environment, n);
    run(store, &id(n), services, Vec::new());
}

fn admit_deploy(store: &ConfigStore, who: &Actor, environment: &str, n: u8) {
    store
        .write(
            who,
            &Admit::Deploy(Deploy {
                id: id(n),
                environment: at(environment),
                services: Vec::new(),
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
        )
        .unwrap();
}

fn volumes(given: &[(&str, &[&str])]) -> BTreeMap<EnvironmentName, Vec<VolumeName>> {
    given
        .iter()
        .map(|(environment, volumes)| {
            (
                EnvironmentName::parse(*environment).unwrap(),
                volumes
                    .iter()
                    .map(|volume| VolumeName::parse(*volume).unwrap())
                    .collect(),
            )
        })
        .collect()
}

/// Remove `environment` of `shop`, or all of it.
fn request(environment: Option<&str>) -> Remove {
    Remove {
        project: ProjectName::parse("shop").unwrap(),
        environment: environment.map(|name| EnvironmentName::parse(name).unwrap()),
        version: None,
        accept_volume_loss: BTreeMap::new(),
        every_copy: BTreeMap::new(),
    }
}

/// Send `remove` as a person does: asked to confirm, again with the version the
/// refusal handed back.
fn confirmed(
    store: &ConfigStore,
    who: &Actor,
    remove: Remove,
    trusted: &Trusted,
) -> Result<Removal, RpcError> {
    match store.write_trusted(who, &remove, trusted) {
        Err(refused) if refused.code == RpcErrorCode::ConfirmationRequired => {
            let version = refused.details["version"].as_str().unwrap().to_owned();
            store.write_trusted(
                who,
                &Remove {
                    version: Some(version),
                    ..remove
                },
                trusted,
            )
        }
        sent => sent,
    }
}

fn observing(observation: VolumeObservation) -> Trusted {
    Trusted {
        volumes: Some(observation),
        ..Trusted::default()
    }
}

/// Each Environment the removal hasn't taken off yet, and where it stands.
fn left(removal: Removal) -> Vec<(String, LeftStatus)> {
    match removal {
        Removal::Removing { left, .. } => left
            .into_iter()
            .map(|left| (left.environment.name.to_string(), left.status))
            .collect(),
        Removal::Removed { .. } | Removal::Trashed { .. } => panic!("removed"),
    }
}

/// The Deployment taking `environment` off, which `removal` admitted.
fn taking_off(removal: &Removal, environment: &str) -> DeploymentId {
    let Removal::Removing { left, .. } = removal else {
        panic!("removed");
    };
    left.iter()
        .find(|left| left.environment.name.as_str() == environment)
        .and_then(|left| left.deployment.as_ref())
        .map(|deployment| deployment.id.clone())
        .unwrap()
}

/// The Environments that came off only in configuration, and their Services.
fn residuals(removal: Removal) -> Vec<(String, Vec<String>)> {
    match removal {
        Removal::Removed { residuals } => residuals
            .into_iter()
            .map(|residual| {
                let mut services: Vec<String> =
                    residual.services.iter().map(ToString::to_string).collect();
                services.sort();
                (residual.environment.to_string(), services)
            })
            .collect(),
        Removal::Removing { left, .. } => panic!("still removing: {left:?}"),
        Removal::Trashed { .. } => panic!("in Trash"),
    }
}

/// Cloud's admission of the removal Deployment `n` of `environment`.
fn admit_removal(
    store: &ConfigStore,
    who: &Actor,
    environment: &str,
    n: u8,
    trusted: &Trusted,
) -> Result<DeploymentSummary, RpcError> {
    store.write_trusted(
        who,
        &Admit::Remove(AdmitRemoval {
            id: id(n),
            environment: at(environment),
        }),
        trusted,
    )
}

/// Shut `environment` down with Deployment `n`, accepting `accept` as a person
/// would: with the version the refusal that listed them handed back.
fn shut_down(
    store: &ConfigStore,
    who: &Actor,
    (environment, n): (&str, u8),
    accept: &[&str],
    trusted: &Trusted,
) -> Result<DeploymentSummary, RpcError> {
    let request = |version: Option<String>| {
        Admit::ShutDown(ShutDown {
            id: id(n),
            environment: at(environment),
            version,
            accept_volume_loss: accept
                .iter()
                .map(|name| VolumeName::parse(*name).unwrap())
                .collect(),
        })
    };
    match store.write_trusted(who, &request(None), trusted) {
        Err(refused)
            if !accept.is_empty() && refused.code == RpcErrorCode::ConfirmationRequired =>
        {
            let version = refused.details["version"].as_str().unwrap().to_owned();
            store.write_trusted(who, &request(Some(version)), trusted)
        }
        admitted => admitted,
    }
}

fn sweep(store: &ConfigStore, who: &Actor) -> Automated {
    let Written::Automated(automated) = store
        .system(
            &who.organization,
            &SystemEvent::Sweep(Sweep { now: 0 }),
            &Trusted::default(),
        )
        .unwrap()
    else {
        panic!("a sweep writes Automated");
    };
    automated
}

fn names<'a>(
    environments: impl IntoIterator<Item = &'a ployz_store::EnvironmentSummary>,
) -> Vec<String> {
    let mut names: Vec<String> = environments
        .into_iter()
        .map(|environment| environment.name.to_string())
        .collect();
    names.sort();
    names
}

/// What comes off next, as Cloud reads it: each Environment and where it failed.
fn due(store: &ConfigStore, who: &Actor) -> Vec<(String, Vec<String>)> {
    store
        .read(who, &DueQuery {})
        .unwrap()
        .into_iter()
        .map(|due| (due.environment.name.to_string(), due.failed_on))
        .collect()
}

fn set_default(store: &ConfigStore, who: &Actor, environment: &str) {
    store
        .write(
            who,
            &SetDefaultEnvironment {
                environment: at(environment),
            },
        )
        .unwrap();
}

/// Each Environment's name, `*` marking the default and `<` naming the one it was
/// copied from.
fn listed(store: &ConfigStore, who: &Actor) -> Vec<String> {
    store
        .read(who, &EnvironmentsQuery::default())
        .unwrap()
        .environments
        .into_iter()
        .map(|listing| {
            let mut name = listing.name.to_string();
            if listing.default {
                name.push('*');
            }
            if let Some(from) = listing.copied_from {
                name.push_str(&format!("<{from}"));
            }
            name
        })
        .collect()
}

fn server(letter: char) -> MachineId {
    MachineId::parse(letter.to_string().repeat(32)).unwrap()
}

/// `production`'s Docker Volume `uuid(n)` on Server `letter…`.
fn docker(letter: char, n: u8) -> DockerVolumeId {
    DockerVolumeId {
        machine_id: server(letter),
        name: DockerVolumeName::parse(format!("shop-production_vol-{}", uuid(n))).unwrap(),
    }
}

fn held() -> DockerVolumeId {
    docker('a', 5)
}

fn observed() -> VolumeObservation {
    VolumeObservation {
        sought: vec![held().name],
        held: vec![held()],
        unanswered: Vec::new(),
        failure: None,
    }
}

fn deleted(volumes: &[DockerVolumeId]) -> Vec<VolumeRemoval> {
    volumes
        .iter()
        .map(|volume| VolumeRemoval {
            id: volume.clone(),
            outcome: VolumeRemovalOutcome::Removed,
        })
        .collect()
}

/// `production`'s removal, accepting its Volume `data` as held on Server `a…`.
fn accepting_data(environment: Option<&str>) -> Remove {
    Remove {
        accept_volume_loss: volumes(&[("production", &["data"])]),
        ..request(environment)
    }
}

fn refusal(result: Result<impl std::fmt::Debug, RpcError>) -> RpcError {
    result.unwrap_err()
}

#[test]
fn environments_list_and_an_undeployed_one_is_removed_without_servers() {
    let (store, who) = shop();
    assert_eq!(listed(&store, &who), ["production*", "staging"]);

    let default = refusal(store.write(&who, &request(Some("production"))));
    assert_eq!(default.code, RpcErrorCode::Unsupported);
    assert!(default.message.contains("Default Environment"));
    assert_eq!(
        default.details["next"],
        json!({ "tool": "environment_show", "input": { "project": "shop", "environment": "production" } })
    );

    set_default(&store, &who, "staging");
    assert_eq!(listed(&store, &who), ["production", "staging*"]);
    // Nothing of production ever ran, so it goes at once, with no Servers.
    let removal = store.write(&who, &request(Some("production"))).unwrap();
    assert!(residuals(removal).is_empty());
    assert_eq!(listed(&store, &who), ["staging*"]);
    assert_eq!(
        refusal(store.write(&who, &request(Some("production")))).code,
        RpcErrorCode::NotFound
    );
}

#[test]
fn a_deployed_root_leaves_the_servers_before_the_store() {
    let (store, who) = shop();
    deploy(&store, &who, "production", 1, &["web", "db"]);
    set_default(&store, &who, "staging");

    // The removal deletes the deployed Volume, under the same review as any Deploy.
    let removals = store
        .read(
            &who,
            &RemovalsQuery {
                environment: at("production"),
                remove: true,
                deployment: None,
            },
        )
        .unwrap();
    assert_eq!(removals.volumes[0].docker_volume, held().name);
    let unobserved = refusal(store.write(&who, &accepting_data(Some("production"))));
    assert_eq!(unobserved.code, RpcErrorCode::Unavailable);
    let unaccepted =
        refusal(store.write_trusted(&who, &request(Some("production")), &observing(observed())));
    assert_eq!(unaccepted.code, RpcErrorCode::ConfirmationRequired);
    assert_eq!(
        unaccepted.details["accept"],
        json!({"production": ["data"]})
    );
    assert!(due(&store, &who).is_empty(), "a refusal marks nothing");

    let removing = confirmed(
        &store,
        &who,
        accepting_data(Some("production")),
        &observing(observed()),
    )
    .unwrap();
    let first = taking_off(&removing, "production");
    assert_eq!(
        left(removing),
        [("production".into(), LeftStatus::Removing)]
    );

    // Nothing builds on it, and it isn't gone until the removal applies.
    let branching = refusal(store.write(
        &who,
        &CreateEnvironment {
            id: EnvironmentId::parse(uuid(7)).unwrap(),
            project: None,
            name: EnvironmentName::parse("fix").unwrap(),
            region: None,
            from: Some(EnvironmentName::parse("production").unwrap()),
        },
    ));
    assert_eq!(branching.code, RpcErrorCode::Conflict);
    assert!(branching.message.contains("being removed"));
    assert!(sweep(&store, &who).removed.is_empty());

    // Cancelled, the removal stops and it stays deployed.
    store.write(&who, &Cancel { deployment: first }).unwrap();
    let stopped = refusal(admit_removal(
        &store,
        &who,
        "production",
        3,
        &observing(observed()),
    ));
    assert!(stopped.message.contains("isn't being removed"));

    // Removed again, it goes as admitted.
    let removing = confirmed(
        &store,
        &who,
        accepting_data(Some("production")),
        &observing(observed()),
    )
    .unwrap();
    let again = taking_off(&removing, "production");
    let Removal::Removing { id: removal, .. } = removing else {
        panic!("removed at once");
    };
    let finished = |who: &Actor| {
        store.read(
            who,
            &RemovedQuery {
                id: removal.clone(),
            },
        )
    };
    assert_eq!(refusal(finished(&who)).code, RpcErrorCode::NotFound);
    let claimed = prepare(&store, &again, &["web", "db"]);
    assert!(claimed.intent.target.is_empty(), "a removal ships nothing");
    assert_eq!(claimed.deletes, [held()]);
    succeed(&store, &again, &["web", "db"], deleted(&[held()]));
    assert_eq!(names(&sweep(&store, &who).removed), ["production"]);
    // Once it is gone, its removal still says where it ended, to its own Organization only.
    assert!(finished(&who).unwrap().residuals.is_empty());
    let other = Actor::system(OrganizationId::parse("other").unwrap());
    assert_eq!(refusal(finished(&other)).code, RpcErrorCode::NotFound);
    assert_eq!(listed(&store, &who), ["staging*"]);
    // Its name is free again.
    store
        .write(
            &who,
            &CreateEnvironment {
                id: EnvironmentId::parse(uuid(8)).unwrap(),
                project: None,
                name: EnvironmentName::parse("production").unwrap(),
                region: None,
                from: None,
            },
        )
        .unwrap();
}

#[test]
fn a_copy_goes_on_its_own_and_an_unknown_removal_keeps_it() {
    let (store, who) = branched();
    set_default(&store, &who, "staging");
    assert_eq!(
        listed(&store, &who),
        ["fix<production", "production", "staging*"]
    );

    let unmarked = refusal(admit_removal(
        &store,
        &who,
        "production",
        3,
        &Trusted::default(),
    ));
    assert_eq!(unmarked.code, RpcErrorCode::Conflict);
    assert_eq!(
        unmarked.details["next"],
        json!({ "tool": "remove", "input": { "project": "shop", "environment": "production" } })
    );

    // Its runner lost track after preparing: the outcome is unknown, so it stays.
    let removing = confirmed(&store, &who, request(Some("fix")), &Trusted::default()).unwrap();
    let lost = taking_off(&removing, "fix");
    prepare(&store, &lost, &["web"]);
    store
        .record(&lost, &runner(), RunEvidence::Abandoned)
        .unwrap();
    let stalled = confirmed(&store, &who, request(Some("fix")), &Trusted::default()).unwrap();
    let Removal::Removing { left: fix, .. } = stalled else {
        panic!("removed");
    };
    assert_eq!(fix[0].status, LeftStatus::Stalled);
    assert!(fix[0].why.as_ref().unwrap().contains("remove it by hand"));
    let swept = sweep(&store, &who);
    assert!(swept.closing.is_empty() && swept.removed.is_empty());
    assert_eq!(swept.skipped.len(), 1);
    assert!(
        refusal(admit_removal(&store, &who, "fix", 4, &Trusted::default()))
            .message
            .contains("remove it by hand")
    );

    // Taken off by hand, the sweep deletes it.
    shut_down(&store, &who, ("fix", 5), &[], &Trusted::default()).unwrap();
    run(&store, &id(5), &["web"], Vec::new());
    assert_eq!(names(&sweep(&store, &who).removed), ["fix"]);
    assert_eq!(listed(&store, &who), ["production", "staging*"]);
    // What it was copied from goes on its own too.
    let parent = confirmed(
        &store,
        &who,
        accepting_data(Some("production")),
        &observing(observed()),
    )
    .unwrap();
    assert_eq!(left(parent), [("production".into(), LeftStatus::Removing)]);
}

#[test]
fn a_project_leaves_the_servers_with_its_default_last() {
    let (store, who) = branched();
    deploy(&store, &who, "staging", 3, &[]);
    let listed_projects = store
        .read(&who, &ployz_store::ProjectsQuery {})
        .unwrap()
        .projects;
    assert_eq!(
        listed_projects[0].default_environment.as_str(),
        "production"
    );
    let kept = refusal(store.remove_organization(&who));
    assert_eq!(kept.code, RpcErrorCode::Conflict);
    assert_eq!(
        kept.details["next"],
        json!({"tool": "remove", "input": {"project": "shop"}})
    );

    // The Default Environment comes off only after the rest.
    let removing = confirmed(&store, &who, accepting_data(None), &observing(observed())).unwrap();
    let fix = taking_off(&removing, "fix");
    assert_eq!(
        left(removing),
        [
            ("staging".into(), LeftStatus::Removing),
            ("fix".into(), LeftStatus::Removing),
            ("production".into(), LeftStatus::WaitingTurn),
        ]
    );
    let default = refusal(admit_removal(
        &store,
        &who,
        "production",
        4,
        &observing(observed()),
    ));
    assert_eq!(default.details["environments"], json!(["staging", "fix"]));

    // Cancelling one of its Deployments stops the whole removal, and leaves the Project whole.
    store.write(&who, &Cancel { deployment: fix }).unwrap();
    assert!(due(&store, &who).is_empty());
    let again = confirmed(&store, &who, accepting_data(None), &observing(observed())).unwrap();
    let Written::RemovalCancelled(cancelled) = store
        .write(
            &who,
            &ployz_store::Command::CancelRemoval(CancelRemoval {
                project: ProjectName::parse("shop").unwrap(),
                environment: None,
            }),
        )
        .unwrap()
    else {
        panic!("not cancelled");
    };
    assert_eq!(
        cancelled.cancelled,
        [taking_off(&again, "staging"), taking_off(&again, "fix")]
    );
    assert_eq!(listed(&store, &who).len(), 3);

    let removing = confirmed(&store, &who, accepting_data(None), &observing(observed())).unwrap();
    run(&store, &taking_off(&removing, "fix"), &["web"], Vec::new());
    run(&store, &taking_off(&removing, "staging"), &[], Vec::new());

    // Last, the Default Environment, under what the removal accepted.
    let swept = sweep(&store, &who);
    assert_eq!(names(&swept.closing), ["production"]);
    let default = admit_removal(&store, &who, "production", 9, &observing(observed())).unwrap();
    assert!(default.remove);
    let claimed = prepare(&store, &id(9), &["web", "db"]);
    assert_eq!(claimed.deletes, [held()]);
    succeed(&store, &id(9), &["web", "db"], deleted(&[held()]));
    assert_eq!(
        names(&sweep(&store, &who).removed),
        ["fix", "production", "staging"]
    );
    assert!(
        store
            .read(&who, &ployz_store::ProjectsQuery {})
            .unwrap()
            .projects
            .is_empty()
    );
    let Removal::Removing { id: removal, .. } = removing else {
        panic!("removed at once");
    };
    assert!(
        store
            .read(
                &who,
                &RemovedQuery {
                    id: removal.clone()
                }
            )
            .unwrap()
            .residuals
            .is_empty()
    );
    store.remove_organization(&who).unwrap();
    assert_eq!(
        refusal(store.read(&who, &RemovedQuery { id: removal })).code,
        RpcErrorCode::NotFound
    );
    // Its name is free again.
    store
        .write(
            &who,
            &CreateProject {
                id: ProjectId::parse(uuid(10)).unwrap(),
                name: ProjectName::parse("shop").unwrap(),
                default_environment: EnvironmentId::parse(uuid(11)).unwrap(),
                region: None,
            },
        )
        .unwrap();
}

#[test]
fn an_organization_goes_with_a_trashed_project_whose_environment_was_still_leaving() {
    let (store, who) = shop();
    deploy(&store, &who, "staging", 1, &["web"]);
    let leaving = confirmed(&store, &who, request(Some("staging")), &Trusted::default()).unwrap();
    run(
        &store,
        &taking_off(&leaving, "staging"),
        &["web"],
        Vec::new(),
    );

    let trashed = confirmed(&store, &who, accepting_data(None), &trashing(observed())).unwrap();
    assert!(matches!(trashed, Removal::Trashed { .. }), "{trashed:?}");

    store.remove_organization(&who).unwrap();
    assert!(in_trash(&store, &who).is_empty());
}

#[test]
fn an_undeployed_project_goes_at_once_and_a_default_copy_comes_off_last() {
    let (store, who) = shop();
    assert!(residuals(store.write(&who, &request(None)).unwrap()).is_empty());
    assert!(
        store
            .read(&who, &ployz_store::ProjectsQuery {})
            .unwrap()
            .projects
            .is_empty()
    );

    // A Copy made the Default Environment comes off after what it was copied from.
    let (store, who) = shop();
    deploy(&store, &who, "production", 1, &["web", "db"]);
    branch(&store, &who, "next");
    deploy(&store, &who, "next", 2, &["web"]);
    set_default(&store, &who, "next");
    let removing = confirmed(&store, &who, accepting_data(None), &observing(observed())).unwrap();
    let production = taking_off(&removing, "production");
    assert_eq!(
        left(removing),
        [
            ("production".into(), LeftStatus::Removing),
            ("next".into(), LeftStatus::WaitingTurn),
        ]
    );
    run(&store, &production, &["web", "db"], deleted(&[held()]));
    assert_eq!(names(&sweep(&store, &who).closing), ["next"]);
    admit_removal(&store, &who, "next", 4, &observing(observed())).unwrap();
    run(&store, &id(4), &["web"], Vec::new());
    assert_eq!(
        names(&sweep(&store, &who).removed),
        ["next", "production", "staging"]
    );
}

#[test]
fn with_no_server_left_a_removal_applies_at_once() {
    let (store, who) = shop();
    deploy(&store, &who, "production", 1, &["web", "db"]);
    set_default(&store, &who, "staging");
    let none_left = Trusted {
        servers: Some(0),
        ..Trusted::default()
    };
    // No runner and no review: a shutdown completes in configuration only.
    let shutdown = shut_down(&store, &who, ("production", 2), &[], &none_left).unwrap();
    assert_eq!(shutdown.status, DeploymentStatus::Applied);
    assert_eq!(shutdown.outcome, Some(ployz_store::Outcome::Forgotten));
    // Zero enrolled Servers isn't runtime absence: nothing claims it ran or removed anything.
    let view = store
        .read(&who, &ployz_store::DeploymentQuery { id: id(2) })
        .unwrap();
    assert_eq!(view.deployment.started_at, None);
    assert!(!view.nodes.is_empty());
    assert!(
        view.nodes
            .iter()
            .all(|node| node.outcome == ployz_store::NodeStatus::Unknown)
    );
    // Removed, it says what may still run where it ran.
    let removal = store
        .write_trusted(&who, &request(Some("production")), &none_left)
        .unwrap();
    assert_eq!(
        residuals(removal),
        [("production".into(), vec!["db".into(), "web".into()])]
    );

    // A Deploy still needs a Server to run it.
    let refused = refusal(store.write_trusted(
        &who,
        &Admit::Deploy(Deploy {
            id: id(3),
            environment: at("staging"),
            services: Vec::new(),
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
        &none_left,
    ));
    assert_eq!(refused.code, RpcErrorCode::Conflict);
    assert_eq!(refused.details["next"], "ployz server add");
}

#[test]
fn a_forgotten_cluster_leaves_nothing_deployed_and_its_removal_forgotten() {
    let (store, who) = shop();
    deploy(&store, &who, "production", 1, &["web", "db"]);
    store
        .write(
            &who,
            &Admit::Deploy(Deploy {
                id: id(3),
                environment: at("staging"),
                services: Vec::new(),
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
        )
        .unwrap();
    let data = || {
        let listing = store
            .read(
                &who,
                &ployz_store::VolumesQuery {
                    environment: at("production"),
                },
            )
            .unwrap()
            .volumes
            .remove(0);
        (listing.deployed, listing.storage_locked)
    };
    assert_eq!(data(), (true, true));
    let applied = store.applied_volumes(&who).unwrap();
    assert_eq!(
        applied
            .iter()
            .map(|lost| format!("{}/{}/{}", lost.project, lost.environment, lost.volume))
            .collect::<Vec<_>>(),
        ["shop/production/data"]
    );

    let forgotten = store
        .system(
            &who.organization,
            &SystemEvent::ClusterForgotten,
            &Trusted::default(),
        )
        .unwrap();
    let Written::Automated(forgotten) = forgotten else {
        panic!("not automated: {forgotten:?}");
    };
    // What might still have run is cancelled; history stays.
    assert_eq!(forgotten.cancelled, vec![id(3)]);
    let status = |n| {
        store
            .read(&who, &ployz_store::DeploymentQuery { id: id(n) })
            .unwrap()
            .deployment
            .status
    };
    assert_eq!(
        (status(1), status(3)),
        (DeploymentStatus::Applied, DeploymentStatus::Cancelled)
    );
    // Nothing reads Deployed, no Namespace is held and storage may be chosen again; the configuration stays.
    assert_eq!(data(), (false, false));
    assert!(store.applied_volumes(&who).unwrap().is_empty());
    assert!(
        store
            .read(&who, &ployz_store::NamespacesQuery {})
            .unwrap()
            .namespaces
            .is_empty()
    );
    assert_eq!(listed(&store, &who), ["production*", "staging"]);
    // Nothing is left for a Deploy to ask before deleting: the data went with the Servers.
    let removals = store
        .read(
            &who,
            &RemovalsQuery {
                environment: at("production"),
                remove: true,
                deployment: None,
            },
        )
        .unwrap();
    assert!(removals.volumes.is_empty());

    // What ran is still counted as ran, so its shutdown says it was left where it ran.
    set_default(&store, &who, "staging");
    let none_left = Trusted {
        servers: Some(0),
        ..Trusted::default()
    };
    let shutdown = shut_down(&store, &who, ("production", 2), &[], &none_left).unwrap();
    assert_eq!(shutdown.outcome, Some(ployz_store::Outcome::Forgotten));
}

#[test]
fn shutting_down_what_never_ran_applies_at_once() {
    let (store, who) = shop();
    let shutdown = shut_down(&store, &who, ("staging", 1), &[], &Trusted::default()).unwrap();
    assert_eq!(shutdown.status, DeploymentStatus::Applied);
    let view = store
        .read(&who, &ployz_store::DeploymentQuery { id: id(1) })
        .unwrap();
    assert_eq!(
        view.deployment.outcome,
        Some(ployz_store::Outcome::NeverRan)
    );
    // A removal that applied left nothing to redeploy.
    let again = store.write_trusted(
        &who,
        &Admit::Retry(ployz_store::Retry {
            id: id(2),
            deployment: id(1),
            rolls_back: None,
            version: None,
            accept_volume_loss: Vec::new(),
            versions: Vec::new(),
            copies: Vec::new(),
        }),
        &Trusted::default(),
    );
    assert_eq!(refusal(again).code, RpcErrorCode::Conflict);
}

#[test]
fn a_namespace_names_the_region_its_environment_runs_in() {
    let (store, who) = shop();
    deploy(&store, &who, "production", 1, &["web"]);
    let regions = || {
        store
            .read(&who, &ployz_store::NamespacesQuery {})
            .unwrap()
            .namespaces
            .into_iter()
            .map(|owned| owned.region.map(|region| region.to_string()))
            .collect::<Vec<_>>()
    };
    assert_eq!(regions(), [None]);

    store
        .write(
            &who,
            &ployz_store::Edit {
                environment: at("production"),
                expect: None,
                changes: vec![ployz_store::Change::Set {
                    path: ployz_store::SettingPath::REGION,
                    value: json!("fsn"),
                }],
            },
        )
        .unwrap();
    assert_eq!(regions(), [Some("fsn".to_owned())]);
}

#[test]
fn a_namespace_names_the_regions_a_service_sets_its_replicas_in() {
    let (store, who) = shop();
    deploy(&store, &who, "production", 1, &["web"]);
    store
        .write_trusted(
            &who,
            &ployz_store::Edit {
                environment: at("production"),
                expect: None,
                changes: vec![ployz_store::Change::Set {
                    path: ployz_store::SettingPath::parse("web.replicas").unwrap(),
                    value: json!(r#"{"FSN":1,"lhr":1}"#),
                }],
            },
            &Trusted::default(),
        )
        .unwrap();
    let owned = store
        .read(&who, &ployz_store::NamespacesQuery {})
        .unwrap()
        .namespaces;
    let regions = owned[0]
        .replica_regions
        .iter()
        .map(|(service, regions)| {
            (
                service.to_string(),
                regions.iter().map(ToString::to_string).collect::<Vec<_>>(),
            )
        })
        .collect::<Vec<_>>();
    // Named by the Service, and by the Private DNS name its containers carry.
    assert_eq!(
        regions,
        [("web".to_owned(), vec!["fsn".to_owned(), "lhr".to_owned()])]
    );
    assert!(!owned[0].unread);
}

#[test]
fn a_namespace_whose_working_state_cannot_be_read_is_unread_not_any_region() {
    let dir = tempfile::tempdir().unwrap();
    let url = backend::fresh_url(&dir);
    let (store, who) = shop_in(ConfigStore::open(&url, backend::key()).unwrap());
    deploy(&store, &who, "production", 1, &["web"]);
    backend::execute(
        &url,
        "UPDATE config_environment SET working = 'not a document'",
    );
    let owned = store
        .read(&who, &ployz_store::NamespacesQuery {})
        .unwrap()
        .namespaces;
    assert_eq!(owned.len(), 1);
    assert!(owned[0].unread);
    assert_eq!(owned[0].region, None);
}

#[test]
fn namespaces_name_the_environment_that_owns_each() {
    let (store, who) = shop();
    assert!(
        store
            .read(&who, &ployz_store::NamespacesQuery {})
            .unwrap()
            .namespaces
            .is_empty()
    );
    deploy(&store, &who, "production", 1, &["web"]);
    let owned = store
        .read(&who, &ployz_store::NamespacesQuery {})
        .unwrap()
        .namespaces;
    assert_eq!(owned.len(), 1);
    assert_eq!(
        (owned[0].project.as_str(), owned[0].environment.as_str()),
        ("shop", "production")
    );
    // Another Organization sees none of them.
    let other = Actor::system(OrganizationId::parse("other").unwrap());
    assert!(
        store
            .read(&other, &ployz_store::NamespacesQuery {})
            .unwrap()
            .namespaces
            .is_empty()
    );
}

#[test]
fn a_failed_removal_goes_again_only_on_new_evidence_or_a_retry() {
    let (store, who) = branched();
    let two = Trusted {
        servers: Some(2),
        ..Trusted::default()
    };
    let removing = confirmed(&store, &who, request(Some("fix")), &two).unwrap();
    fail(&store, &taking_off(&removing, "fix"), &["web"]);

    // Cloud sees it due, with where it failed, but nothing changed: it stalls.
    assert_eq!(names(&sweep(&store, &who).closing), ["fix"]);
    assert_eq!(due(&store, &who), [("fix".into(), vec!["a".repeat(32)])]);
    let stalled = refusal(admit_removal(&store, &who, "fix", 3, &two));
    assert_eq!(stalled.code, RpcErrorCode::Conflict);
    assert!(stalled.message.contains("stalled"), "{}", stalled.message);
    assert_eq!(stalled.details["failed_on"], json!(["a".repeat(32)]));
    assert_eq!(
        stalled.details["next"],
        json!({ "tool": "remove", "input": { "project": "shop", "environment": "fix" } })
    );

    // A Server left: that may let it go.
    let one = Trusted {
        servers: Some(1),
        ..Trusted::default()
    };
    admit_removal(&store, &who, "fix", 3, &one).unwrap();
    fail(&store, &id(3), &["web"]);
    assert!(
        refusal(admit_removal(&store, &who, "fix", 4, &one))
            .message
            .contains("stalled")
    );

    // Its remover asks again: it goes again.
    let again = confirmed(&store, &who, request(Some("fix")), &one).unwrap();
    assert_eq!(left(again), [("fix".into(), LeftStatus::Removing)]);
}

#[test]
fn a_removal_that_failed_on_a_silent_server_goes_again_once_it_answers() {
    let (store, who) = branched();
    // `fix` has no Volume, so only whether its Server answered is evidence.
    let silent = Trusted {
        servers: Some(1),
        unanswered: Some(vec![server('a')]),
        ..Trusted::default()
    };
    let removing = confirmed(&store, &who, request(Some("fix")), &silent).unwrap();
    not_executed(&store, &taking_off(&removing, "fix"));

    // The hourly sweep asks again while the Server is still silent: it stalls.
    assert_eq!(names(&sweep(&store, &who).closing), ["fix"]);
    let stalled = refusal(admit_removal(&store, &who, "fix", 3, &silent));
    assert!(stalled.message.contains("stalled"), "{}", stalled.message);

    // The Server answers: the next sweep's admission takes it off.
    let answers = Trusted {
        servers: Some(1),
        unanswered: Some(Vec::new()),
        ..Trusted::default()
    };
    let admitted = admit_removal(&store, &who, "fix", 3, &answers).unwrap();
    run(&store, &admitted.id, &["web"], Vec::new());
    assert_eq!(names(&sweep(&store, &who).removed), ["fix"]);
}

#[test]
fn a_removal_waits_on_each_server_that_did_not_answer_cloud_by_its_name() {
    let (store, who) = shop();
    deploy(&store, &who, "production", 1, &["web", "db"]);
    branch(&store, &who, "fix");
    admit_deploy(&store, &who, "fix", 2);
    run_named(&store, &id(2), &["web"], "web-1");
    // `fix` has no Volume. `a…` ran it as `web-1`; `b…` never ran anything here.
    let silent = Trusted {
        servers: Some(2),
        unanswered: Some(vec![server('a'), server('b')]),
        ..Trusted::default()
    };
    let removing = confirmed(&store, &who, request(Some("fix")), &silent).unwrap();
    let Removal::Removing { waiting_on, .. } = removing else {
        panic!("removed");
    };
    let why = "It didn't answer, so shop/fix can't come off it yet";
    assert_eq!(
        serde_json::to_value(&waiting_on).unwrap(),
        json!([
            {
                "server": "web-1", "server_id": server('a'), "why": why,
                "fix": { "server_remove": { "server": server('a') } },
            },
            {
                "server": server('b'), "server_id": server('b'), "why": why,
                "fix": { "server_remove": { "server": server('b') } },
            },
        ])
    );
}

#[test]
fn a_removal_names_a_server_as_its_newest_deployment_named_it() {
    let (store, who) = shop();
    deploy(&store, &who, "production", 1, &["web", "db"]);
    branch(&store, &who, "fix");
    admit_deploy(&store, &who, "fix", 2);
    run_named(&store, &id(2), &["web"], "web-1");
    admit_deploy(&store, &who, "fix", 3);
    run_named(&store, &id(3), &["web"], "web-2");
    // A later row that carries no name does not take the name away.
    admit_deploy(&store, &who, "fix", 4);
    run(&store, &id(4), &["web"], Vec::new());
    let silent = Trusted {
        servers: Some(1),
        unanswered: Some(vec![server('a')]),
        ..Trusted::default()
    };
    let removing = confirmed(&store, &who, request(Some("fix")), &silent).unwrap();
    let Removal::Removing { waiting_on, .. } = removing else {
        panic!("removed");
    };
    assert_eq!(waiting_on[0].server, "web-2");
}

/// Naming the Servers that did not answer reads only their rows: a stored row of
/// another Machine, even one that no longer decodes, does not stop the removal from
/// saying what it waits on.
#[test]
fn a_removal_names_its_waiting_servers_past_an_undecodable_row_of_another_machine() {
    let dir = tempfile::tempdir().unwrap();
    let url = backend::fresh_url(&dir);
    let (store, who) = shop_in(ConfigStore::open(&url, backend::key()).unwrap());
    deploy(&store, &who, "production", 1, &["web", "db"]);
    backend::execute(
        &url,
        "INSERT INTO config_deployment_row (deployment_id,service,machine,organization_id,server,state) \
         SELECT id, 'web', 'corrupt-machine', 'org', 'unrelated', 'running' FROM config_deployment LIMIT 1",
    );
    let mut seen = observed();
    seen.held.clear();
    seen.unanswered = vec![server('a')];
    let error = store
        .write_trusted(&who, &request(None), &observing(seen))
        .unwrap_err();
    assert_eq!(error.code, RpcErrorCode::Unavailable, "{error:?}");
    assert_eq!(
        error.message,
        "Some Servers didn't answer whether they hold this data, so nothing was removed. Remove those Servers, or give up every copy of it wherever one turns up"
    );
    let waiting = &error.details["waiting_on"];
    assert_eq!(waiting[0]["server_id"], server('a').to_string());
    assert_eq!(error.details["every_copy"]["tool"], "remove");
}

#[test]
fn a_removal_from_a_store_without_server_ids_still_reads() {
    let older = json!({
        "removal": "removing", "id": uuid(9), "left": [],
        "waiting_on": [{
            "server": server('a'), "why": "It didn't answer whether it holds data",
            "fix": { "server_remove": { "server": server('a') } },
        }],
    });
    let Removal::Removing { waiting_on, .. } = serde_json::from_value(older).unwrap() else {
        panic!("removed");
    };
    assert_eq!(waiting_on[0].server, server('a').to_string());
    assert_eq!(waiting_on[0].server_id, None);
}

#[test]
fn a_removal_that_failed_on_a_server_silent_since_admission_goes_again_once_it_answers() {
    let (store, who) = branched();
    let all_answer = Trusted {
        servers: Some(2),
        unanswered: Some(Vec::new()),
        ..Trusted::default()
    };
    let removing = confirmed(&store, &who, request(Some("fix")), &all_answer).unwrap();
    // Every Server answered Cloud before it ran, then `a` went silent while it ran.
    let silence = RpcError::unanswered_target(
        RpcErrorCode::Unavailable,
        format!(
            "Machine {} did not answer: deadline has elapsed",
            server('a')
        ),
    );
    fail_with(&store, &taking_off(&removing, "fix"), &["web"], silence);

    let a_silent = Trusted {
        unanswered: Some(vec![server('a')]),
        ..all_answer.clone()
    };
    let stalled = refusal(admit_removal(&store, &who, "fix", 3, &a_silent));
    assert!(stalled.message.contains("stalled"), "{}", stalled.message);

    // `a` answers: the hourly admission takes it off.
    let admitted = admit_removal(&store, &who, "fix", 3, &all_answer).unwrap();
    run(&store, &admitted.id, &["web"], Vec::new());
    assert_eq!(names(&sweep(&store, &who).removed), ["fix"]);
}

#[test]
fn a_removal_that_failed_on_a_server_that_answered_stalls_while_every_server_answers() {
    let (store, who) = branched();
    let all_answer = Trusted {
        servers: Some(2),
        unanswered: Some(Vec::new()),
        ..Trusted::default()
    };
    let removing = confirmed(&store, &who, request(Some("fix")), &all_answer).unwrap();
    fail(&store, &taking_off(&removing, "fix"), &["web"]);

    let stalled = refusal(admit_removal(&store, &who, "fix", 3, &all_answer));
    assert!(stalled.message.contains("stalled"), "{}", stalled.message);
}

#[test]
fn a_sweep_that_could_not_look_at_the_servers_forgets_none_that_were_silent() {
    let (store, who) = branched();
    let silent = |servers| Trusted {
        servers: Some(servers),
        unanswered: Some(vec![server('a')]),
        ..Trusted::default()
    };
    let removing = confirmed(&store, &who, request(Some("fix")), &silent(2)).unwrap();
    not_executed(&store, &taking_off(&removing, "fix"));

    // Cloud couldn't load its connections: that isn't the Server answering.
    let unseen = |servers| Trusted {
        servers: Some(servers),
        ..Trusted::default()
    };
    let stalled = refusal(admit_removal(&store, &who, "fix", 3, &unseen(2)));
    assert!(stalled.message.contains("stalled"), "{}", stalled.message);
    // Nor is a look that couldn't ask any Server it could name.
    let failed = Trusted {
        volumes: Some(VolumeObservation::failed(
            Vec::new(),
            Vec::new(),
            ployz_store::ObservationFailure::unreachable(ployz_core::RpcError::unavailable(
                "Could not connect to the Machine.".to_owned(),
            )),
        )),
        ..unseen(2)
    };
    let stalled = refusal(admit_removal(&store, &who, "fix", 3, &failed));
    assert!(stalled.message.contains("stalled"), "{}", stalled.message);

    // A Server left, so it goes again unseen, and fails while `a` is still silent.
    let admitted = admit_removal(&store, &who, "fix", 3, &unseen(1)).unwrap();
    not_executed(&store, &admitted.id);
    assert!(
        refusal(admit_removal(&store, &who, "fix", 4, &silent(1)))
            .message
            .contains("stalled")
    );

    // `a` answers at last: the removal still remembers it was waiting on it.
    let answers = Trusted {
        servers: Some(1),
        unanswered: Some(Vec::new()),
        ..Trusted::default()
    };
    let admitted = admit_removal(&store, &who, "fix", 4, &answers).unwrap();
    run(&store, &admitted.id, &["web"], Vec::new());
    assert_eq!(names(&sweep(&store, &who).removed), ["fix"]);
}

/// Fail `id` before it reaches any Server, as when none could be reached.
fn not_executed(store: &ConfigStore, id: &DeploymentId) {
    store.claim(id, &runner()).unwrap();
    store
        .record(
            id,
            &runner(),
            RunEvidence::NotExecuted("Ployz couldn't reach your Servers.".into()),
        )
        .unwrap();
}

#[test]
fn rerunning_a_removal_under_way_needs_no_new_version() {
    let (store, who) = branched();
    let removing = confirmed(&store, &who, request(Some("fix")), &Trusted::default()).unwrap();
    fail(&store, &taking_off(&removing, "fix"), &["web"]);

    // Each failed removal moves the review on, so the first version is stale.
    let stale = Remove {
        version: Some("stale".into()),
        ..request(Some("fix"))
    };
    for rerun in [request(Some("fix")), stale] {
        let again = store
            .write_trusted(&who, &rerun, &Trusted::default())
            .unwrap();
        let taking = taking_off(&again, "fix");
        assert_eq!(left(again), [("fix".into(), LeftStatus::Removing)]);
        fail(&store, &taking, &["web"]);
    }
}

#[test]
fn giving_up_every_copy_on_a_rerun_takes_off_past_a_silent_server() {
    let (store, who) = shop();
    deploy(&store, &who, "production", 1, &["web", "db"]);
    set_default(&store, &who, "staging");
    let removing = confirmed(
        &store,
        &who,
        accepting_data(Some("production")),
        &observing(observed()),
    )
    .unwrap();
    fail(&store, &taking_off(&removing, "production"), &["web"]);

    // `b…` goes silent, so it may hold a copy of `data` nobody confirmed.
    let silent = observing(VolumeObservation {
        unanswered: vec![server('b')],
        ..observed()
    });
    let every_copy = Remove {
        every_copy: volumes(&[("production", &["data"])]),
        ..accepting_data(Some("production"))
    };
    // Giving up more than the removal holds is a fresh confirmation.
    let asked = refusal(store.write_trusted(&who, &every_copy, &silent));
    assert_eq!(asked.code, RpcErrorCode::ConfirmationRequired);
    let rerun = confirmed(&store, &who, every_copy, &silent).unwrap();
    let taking = taking_off(&rerun, "production");
    assert_eq!(left(rerun), [("production".into(), LeftStatus::Removing)]);
    run(&store, &taking, &["web", "db"], deleted(&[held()]));
    assert_eq!(names(&sweep(&store, &who).removed), ["production"]);
}

#[test]
fn an_agent_rerunning_a_removal_under_way_still_asks_a_human() {
    let (store, who) = branched();
    let required = Trusted {
        approval: Approval::Required,
        ..Trusted::default()
    };
    let approved = |asked: RpcError| Trusted {
        approval: Approval::Approved(
            serde_json::from_value(asked.details["approval"].clone()).unwrap(),
        ),
        ..Trusted::default()
    };
    let asked = refusal(confirmed(&store, &who, request(Some("fix")), &required));
    assert_eq!(asked.code, RpcErrorCode::from("approval_required"));
    let removing = confirmed(&store, &who, request(Some("fix")), &approved(asked)).unwrap();
    fail(&store, &taking_off(&removing, "fix"), &["web"]);

    let again = refusal(store.write_trusted(&who, &request(Some("fix")), &required));
    assert_eq!(again.code, RpcErrorCode::from("approval_required"));
    let rerun = store
        .write_trusted(&who, &request(Some("fix")), &approved(again))
        .unwrap();
    assert_eq!(left(rerun), [("fix".into(), LeftStatus::Removing)]);
}

#[test]
fn a_project_removal_asks_by_each_environment_s_name_for_what_it_takes() {
    let (store, who) = branched();
    let required = Trusted {
        approval: Approval::Required,
        ..observing(observed())
    };
    let asked = refusal(confirmed(&store, &who, accepting_data(None), &required));
    assert_eq!(asked.code, RpcErrorCode::from("approval_required"));
    let mut named: Vec<String> = asked.details["effects"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|effect| effect["kind"] == "removes_service")
        .map(|effect| effect["name"].as_str().unwrap().to_owned())
        .collect();
    named.sort();
    assert_eq!(named, ["fix/web", "production/db", "production/web"]);
    let removing = confirmed(
        &store,
        &who,
        accepting_data(None),
        &approving(&asked, observing(observed())),
    )
    .unwrap();
    assert!(matches!(removing, Removal::Removing { .. }));
}

/// Cloud's evidence holding a human's approval of what `asked` refused.
fn approving(asked: &RpcError, trusted: Trusted) -> Trusted {
    Trusted {
        approval: Approval::Approved(
            serde_json::from_value(asked.details["approval"].clone()).unwrap(),
        ),
        ..trusted
    }
}

#[test]
fn a_runnerless_shutdown_clears_a_recorded_live_switch() {
    let (store, who) = shop();
    admit_deploy(&store, &who, "production", 1);
    let claimed = prepare(&store, &id(1), &["web", "db"]);
    let live_at = claimed.deployment.started_at;
    store
        .record(&id(1), &runner(), RunEvidence::Finishing { live_at })
        .unwrap();
    succeed(&store, &id(1), &["web", "db"], Vec::new());
    let live = || {
        store
            .read(
                &who,
                &ployz_store::HistoryQuery {
                    environment: at("production"),
                    limit: None,
                },
            )
            .unwrap()
            .live
    };
    assert_eq!(live(), Some(claimed.deployment.saved));
    let shutdown = shut_down(
        &store,
        &who,
        ("production", 2),
        &[],
        &Trusted {
            servers: Some(0),
            ..Trusted::default()
        },
    )
    .unwrap();
    assert_eq!(shutdown.status, DeploymentStatus::Applied);
    assert_eq!((shutdown.runner, shutdown.live_at), (None, None));
    assert_eq!(live(), None);
}

#[test]
fn a_shutdown_that_takes_services_off_asks_a_human() {
    let (store, who) = branched();
    set_default(&store, &who, "staging");
    let required = Trusted {
        approval: Approval::Required,
        ..observing(observed())
    };
    let asked = refusal(shut_down(&store, &who, ("fix", 3), &[], &required));
    assert_eq!(asked.code, RpcErrorCode::from("approval_required"));
    assert_eq!(
        asked.message,
        "A human must approve this first: remove Service web"
    );
    let fix = shut_down(
        &store,
        &who,
        ("fix", 3),
        &[],
        &approving(&asked, observing(observed())),
    )
    .unwrap();
    run(&store, &fix.id, &["web"], Vec::new());
    assert!(due(&store, &who).is_empty());

    let asked = refusal(shut_down(
        &store,
        &who,
        ("production", 4),
        &["data"],
        &required,
    ));
    assert_eq!(asked.code, RpcErrorCode::from("approval_required"));
    let approved = approving(&asked, observing(observed()));
    let shutdown = shut_down(&store, &who, ("production", 4), &["data"], &approved).unwrap();
    assert!(shutdown.remove);
    assert!(due(&store, &who).is_empty());
}

fn person(who: &Actor, admin: bool, approval: Approval) -> (Actor, Trusted) {
    calling(who, admin, (approval, ployz_store::Asks::Destroys))
}

/// [`person`] calling through a client that asks as `asks` does: `EveryDeploy` for
/// an agent's token, such as `ployz mcp`'s.
fn calling(
    who: &Actor,
    admin: bool,
    (approval, asks): (Approval, ployz_store::Asks),
) -> (Actor, Trusted) {
    let person = Actor {
        principal: Some(ployz_store::Principal::parse("linus").unwrap()),
        ..who.clone()
    };
    let permissions = ployz_store::Permission::ALL
        .iter()
        .copied()
        .filter(|held| admin || *held != ployz_store::Permission::EnvironmentsApprovals)
        .collect();
    let trusted = Trusted {
        approval,
        asks,
        permissions: Some(permissions),
        ..observing(observed())
    };
    (person, trusted)
}

#[test]
fn an_admin_shutting_down_production_from_ployz_asks_like_a_removal() {
    let (store, system) = shop();
    deploy(&store, &system, "production", 1, &["web", "db"]);
    let (admin, trusted) = person(&system, true, Approval::Required);

    let asked = refusal(shut_down(
        &store,
        &admin,
        ("production", 2),
        &["data"],
        &trusted,
    ));
    assert_eq!(asked.code, RpcErrorCode::from("approval_required"));
    let shutdown = shut_down(
        &store,
        &admin,
        ("production", 2),
        &["data"],
        &approving(&asked, trusted),
    )
    .unwrap();
    assert!(shutdown.remove);
}

#[test]
fn every_caller_but_cloud_is_asked_before_a_shutdown_takes_anything_off() {
    use ployz_store::Asks::{Destroys, EveryDeploy};
    let (store, system) = shop();
    deploy(&store, &system, "production", 1, &["web", "db"]);
    // As Cloud sends them: a member's sign-in or token, a member's `ployz mcp`
    // token, an admin's or owner's sign-in or token, and an admin's MCP token.
    for (admin, asks) in [
        (false, Destroys),
        (false, EveryDeploy),
        (true, Destroys),
        (true, EveryDeploy),
    ] {
        let (caller, trusted) = calling(&system, admin, (Approval::Required, asks));
        let asked = refusal(shut_down(
            &store,
            &caller,
            ("production", 2),
            &["data"],
            &trusted,
        ));
        assert_eq!(
            asked.code,
            RpcErrorCode::from("approval_required"),
            "{asks:?} {admin}"
        );
    }
    let deployments = store
        .read(
            &system,
            &ployz_store::DeploymentsQuery {
                environment: at("production"),
                limit: None,
                cursor: None,
                service: None,
            },
        )
        .unwrap();
    assert_eq!(deployments.deployments.len(), 1, "only the first deploy");
}

#[test]
fn retrying_a_failed_shutdown_asks_again() {
    let (store, system) = branched();
    let (owner, trusted) = person(&system, true, Approval::Required);
    let asked = refusal(shut_down(&store, &owner, ("fix", 3), &[], &trusted));
    let shutdown = shut_down(
        &store,
        &owner,
        ("fix", 3),
        &[],
        &approving(&asked, trusted.clone()),
    )
    .unwrap();
    fail(&store, &shutdown.id, &["web"]);

    let retry = |trusted: &Trusted| {
        store.write_trusted(
            &owner,
            &Admit::Retry(ployz_store::Retry {
                id: id(4),
                deployment: shutdown.id.clone(),
                rolls_back: None,
                version: None,
                accept_volume_loss: Vec::new(),
                versions: Vec::new(),
                copies: Vec::new(),
            }),
            trusted,
        )
    };
    let again = refusal(retry(&trusted));
    assert_eq!(again.code, RpcErrorCode::from("approval_required"));
    assert_ne!(again.details["approval"], asked.details["approval"]);
    let retried = retry(&approving(&again, trusted)).unwrap();
    assert!(retried.remove);
}

#[test]
fn an_agent_retrying_a_shutdown_with_no_server_left_still_asks_a_human() {
    let (store, system) = branched();
    let (owner, trusted) = person(&system, true, Approval::Required);
    let asked = refusal(shut_down(&store, &owner, ("fix", 3), &[], &trusted));
    let shutdown = shut_down(&store, &owner, ("fix", 3), &[], &approving(&asked, trusted)).unwrap();
    fail(&store, &shutdown.id, &["web"]);

    let (agent, trusted) = calling(
        &system,
        true,
        (Approval::Required, ployz_store::Asks::EveryDeploy),
    );
    let serverless = Trusted {
        servers: Some(0),
        ..trusted
    };
    let retry = |trusted: &Trusted| {
        store.write_trusted(
            &agent,
            &Admit::Retry(ployz_store::Retry {
                id: id(4),
                deployment: shutdown.id.clone(),
                rolls_back: None,
                version: None,
                accept_volume_loss: Vec::new(),
                versions: Vec::new(),
                copies: Vec::new(),
            }),
            trusted,
        )
    };
    let again = refusal(retry(&serverless));
    assert_eq!(again.code, RpcErrorCode::from("approval_required"));
    let forgotten = retry(&approving(&again, serverless)).unwrap();
    assert_eq!(forgotten.status, ployz_store::DeploymentStatus::Applied);
}

#[test]
fn a_token_for_another_environment_is_refused_before_anyone_is_asked() {
    let (store, system) = shop();
    deploy(&store, &system, "production", 1, &["web", "db"]);
    let (owner, trusted) = person(&system, true, Approval::Required);
    let staging_only = Trusted {
        environment: Some(EnvironmentId::parse(uuid(6)).unwrap()),
        ..trusted
    };

    let refused = refusal(shut_down(
        &store,
        &owner,
        ("production", 2),
        &[],
        &staging_only,
    ));
    assert_eq!(refused.code, RpcErrorCode::from("forbidden"));
    assert_eq!(
        refused.message,
        "This token can deploy only to the Environment it was made for."
    );
}

#[test]
fn a_default_waits_while_another_removal_is_stalled() {
    let (store, who) = branched();
    let removing = confirmed(&store, &who, accepting_data(None), &observing(observed())).unwrap();
    fail(&store, &taking_off(&removing, "fix"), &["web"]);

    assert_eq!(due(&store, &who), [("fix".into(), vec!["a".repeat(32)])]);
    let first = refusal(admit_removal(
        &store,
        &who,
        "production",
        3,
        &observing(observed()),
    ));
    assert_eq!(first.code, RpcErrorCode::Conflict);
    assert_eq!(first.details["environments"], json!(["fix"]));
    assert_eq!(
        first.details["next"],
        json!({ "tool": "environment_show", "input": { "project": "shop", "environment": "fix" } })
    );
    assert_eq!(
        listed(&store, &who),
        ["fix<production", "production*", "staging"]
    );
}

#[test]
fn a_data_holding_environment_goes_with_the_version_its_first_refusal_handed_back() {
    let (store, who) = shop();
    deploy(&store, &who, "production", 1, &["web", "db"]);
    set_default(&store, &who, "staging");
    let trusted = observing(observed());

    // The dashboard sends what the refusal asks for, as it asked.
    let asked = refusal(store.write_trusted(&who, &request(Some("production")), &trusted));
    assert_eq!(asked.code, RpcErrorCode::ConfirmationRequired);
    let removing = store
        .write_trusted(
            &who,
            &Remove {
                version: Some(asked.details["version"].as_str().unwrap().to_owned()),
                accept_volume_loss: serde_json::from_value(asked.details["accept"].clone())
                    .unwrap(),
                ..request(Some("production"))
            },
            &trusted,
        )
        .unwrap();
    run(
        &store,
        &taking_off(&removing, "production"),
        &["web", "db"],
        deleted(&[held()]),
    );
    assert_eq!(names(&sweep(&store, &who).removed), ["production"]);
    assert_eq!(listed(&store, &who), ["staging*"]);
}

#[test]
fn remove_refuses_a_destructive_target_without_its_version() {
    let (store, who) = branched();
    // Only Services go, and that still deletes what runs.
    let unversioned = refusal(store.write(&who, &request(Some("fix"))));
    assert_eq!(unversioned.code, RpcErrorCode::ConfirmationRequired);
    assert_eq!(unversioned.details["effects"][0]["kind"], "removes_service");
    assert_eq!(
        unversioned.details["effects_by_environment"]["fix"],
        unversioned.details["effects"]
    );
    let stale = refusal(store.write(
        &who,
        &Remove {
            version: Some("stale".into()),
            ..request(Some("fix"))
        },
    ));
    assert_eq!(stale.code, RpcErrorCode::ConfirmationRequired);
    assert!(
        unversioned
            .message
            .ends_with("Pass the version to go ahead"),
        "{unversioned:?}"
    );
    assert!(
        stale.message.starts_with(
            "This changed since that version, so nothing was removed. Removing this will"
        ),
        "{stale:?}"
    );
    assert!(
        stale.message.ends_with("Pass the new version to go ahead"),
        "{stale:?}"
    );
    // Accepting the data isn't confirming it.
    let unconfirmed =
        refusal(store.write_trusted(&who, &accepting_data(None), &observing(observed())));
    assert_eq!(unconfirmed.code, RpcErrorCode::ConfirmationRequired);
    assert!(due(&store, &who).is_empty(), "a refusal marks nothing");
    deploy(&store, &who, "fix", 3, &["web"]);
}

#[test]
fn every_copy_refuses_a_lost_volume_it_did_not_name() {
    let (store, who) = shop();
    volume(&store, &who, 9, "logs");
    deploy(&store, &who, "production", 1, &["web", "db"]);
    branch(&store, &who, "fix");
    deploy(&store, &who, "fix", 2, &["web"]);
    let data_only = VolumeObservation {
        sought: vec![docker('a', 5).name, docker('a', 9).name],
        held: vec![docker('a', 5)],
        unanswered: Vec::new(),
        failure: None,
    };
    let removing = confirmed(
        &store,
        &who,
        Remove {
            every_copy: volumes(&[("production", &["data"])]),
            ..accepting_data(None)
        },
        &observing(data_only),
    )
    .unwrap();
    run(&store, &taking_off(&removing, "fix"), &["web"], Vec::new());

    // `logs` turned up since: nobody gave it up.
    let both = VolumeObservation {
        sought: vec![docker('a', 5).name, docker('a', 9).name],
        held: vec![docker('a', 5), docker('a', 9)],
        unanswered: Vec::new(),
        failure: None,
    };
    let refused = refusal(admit_removal(
        &store,
        &who,
        "production",
        3,
        &observing(both),
    ));
    assert_eq!(refused.code, RpcErrorCode::Conflict);
    assert_eq!(refused.details["volumes"], json!(["logs"]));
}

/// Remove all of `shop`, giving up `data` as held on `a…` and, under `every_copy`,
/// every copy of it; then admit `production`'s removal once `data` has a mirror on `b…`.
fn mirrored(every_copy: bool) -> (ConfigStore, Result<DeploymentSummary, RpcError>) {
    let (store, who) = branched();
    let consent = if every_copy {
        volumes(&[("production", &["data"])])
    } else {
        BTreeMap::new()
    };
    let removing = confirmed(
        &store,
        &who,
        Remove {
            every_copy: consent,
            ..accepting_data(None)
        },
        &observing(observed()),
    )
    .unwrap();
    run(&store, &taking_off(&removing, "fix"), &["web"], Vec::new());
    let mirror = VolumeObservation {
        sought: vec![held().name],
        held: vec![held(), docker('b', 5)],
        unanswered: Vec::new(),
        failure: None,
    };
    let admitted = admit_removal(&store, &who, "production", 3, &observing(mirror));
    (store, admitted)
}

#[test]
fn every_copy_deletes_a_later_mirror_and_a_confirmed_removal_refuses_it() {
    let (store, admitted) = mirrored(true);
    admitted.unwrap();
    assert_eq!(
        prepare(&store, &id(3), &["web", "db"]).deletes,
        [held(), docker('b', 5)]
    );

    let (_, refused) = mirrored(false);
    let refused = refused.unwrap_err();
    assert_eq!(refused.code, RpcErrorCode::Conflict);
    assert_eq!(refused.details["volumes"], json!(["data"]));
}

#[test]
fn a_remove_never_carries_everything() {
    for written in [
        json!({"project": "shop", "everything": true}),
        json!({"project": "shop", "every_copy": {}, "because": "idle"}),
        json!({"project": "shop", "accept_volume_loss": {"production": {"everything": {"because": "idle"}}}}),
    ] {
        assert!(serde_json::from_value::<Remove>(written).is_err());
    }
    let named: Remove = serde_json::from_value(json!({
        "project": "shop", "environment": "production",
        "accept_volume_loss": {"production": ["data"]}, "every_copy": {"production": ["data"]}
    }))
    .unwrap();
    assert_eq!(named.every_copy, volumes(&[("production", &["data"])]));
}

#[test]
fn nothing_builds_on_a_removal_whose_deployment_failed() {
    let (store, who) = branched();
    let removing = confirmed(&store, &who, accepting_data(None), &observing(observed())).unwrap();
    fail(&store, &taking_off(&removing, "fix"), &["web"]);

    let being_removed = |written: Result<serde_json::Value, RpcError>, shown: Option<&str>| {
        let refused = written.unwrap_err();
        assert_eq!(refused.code, RpcErrorCode::Conflict, "{refused:?}");
        assert!(
            refused.message.contains("being removed"),
            "{}",
            refused.message
        );
        let expected = match shown {
            Some(environment) => json!({
                "tool": "environment_show",
                "input": { "project": "shop", "environment": environment },
            }),
            None => json!({ "tool": "project_show", "input": { "project": "shop" } }),
        };
        assert_eq!(refused.details["next"], expected);
    };
    let write = |command: ployz_store::Command| {
        store
            .write(&who, &command)
            .map(|written| serde_json::to_value(written).unwrap())
    };
    being_removed(
        write(ployz_store::Command::Admit(Admit::Deploy(Deploy {
            id: id(3),
            environment: at("production"),
            services: Vec::new(),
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
        }))),
        Some("production"),
    );
    being_removed(
        write(ployz_store::Command::Publish(Publish {
            id: None,
            environment: at("production"),
            version: None,
            message: None,
            accept_volume_loss: Vec::new(),
            rule: None,
        })),
        Some("production"),
    );
    being_removed(
        write(ployz_store::Command::Sync(SyncChanges {
            from: at("fix"),
            into: at("production"),
            rows: vec![ployz_store::SyncPick {
                row: format!("{}:node", uuid(3)).parse().unwrap(),
                fingerprint: "stale".into(),
            }],
            values: BTreeMap::new(),
        })),
        Some("fix"),
    );
    being_removed(
        write(ployz_store::Command::SetDefaultEnvironment(
            SetDefaultEnvironment {
                environment: at("staging"),
            },
        )),
        Some("staging"),
    );
    being_removed(
        write(ployz_store::Command::CreateEnvironment(CreateEnvironment {
            id: EnvironmentId::parse(uuid(9)).unwrap(),
            project: None,
            name: EnvironmentName::parse("qa").unwrap(),
            region: None,
            from: None,
        })),
        None,
    );
}

#[test]
fn a_project_removal_deletes_no_member_alone() {
    let (store, who) = branched();
    let removing = confirmed(&store, &who, accepting_data(None), &observing(observed())).unwrap();
    // `staging` never ran and `fix` is off the Servers: both stay until the Project goes.
    run(&store, &taking_off(&removing, "fix"), &["web"], Vec::new());
    let swept = sweep(&store, &who);
    assert!(swept.removed.is_empty());
    assert_eq!(
        listed(&store, &who),
        ["fix<production", "production*", "staging"]
    );

    admit_removal(&store, &who, "production", 3, &observing(observed())).unwrap();
    run(&store, &id(3), &["web", "db"], deleted(&[held()]));
    assert_eq!(
        names(&sweep(&store, &who).removed),
        ["fix", "production", "staging"]
    );
    assert!(
        store
            .read(&who, &ployz_store::ProjectsQuery {})
            .unwrap()
            .projects
            .is_empty()
    );
}

/// Once `removing` left `production`'s mark live with nothing of it on the Servers,
/// run `cancel_removal` and then a sweep that read the mark before the cancel
/// committed, in that order on `production`'s row. A cancel that returned success
/// keeps its Environment: `production` stays, its mark reads `cancelled` and never
/// `removed`, and the sweep deletes nothing.
///
/// The order is fixed, not raced. A raw transaction holds the row with `FOR UPDATE`,
/// the cancel queues on it, then the sweep, which has read the mark by then. A lock
/// writes no new row version, so on release Postgres hands the row to the waiter
/// holding its tuple lock, the first. Held by an `UPDATE` instead, both waiters
/// chase the new version and either may win: when the sweep wins, it purges first
/// and the cancel fails Internal, not NotFound (E-02b, P3).
fn cancel_then_a_stale_sweep(removing: impl FnOnce(&ConfigStore, &Actor)) {
    let dir = tempfile::tempdir().unwrap();
    let url = backend::fresh_url(&dir);
    let (store, who) = shop_in(ConfigStore::open(&url, backend::key()).unwrap());
    set_default(&store, &who, "staging");
    removing(&store, &who);
    assert!(
        due(&store, &who).is_empty(),
        "the next sweep deletes production"
    );

    let mut client = postgres::Client::connect(&url, postgres::NoTls).unwrap();
    let mut held = client.transaction().unwrap();
    held.execute(
        "SELECT 1 FROM config_environment WHERE id = $1 FOR UPDATE",
        &[&uuid(2)],
    )
    .unwrap();
    let mut watch = postgres::Client::connect(&url, postgres::NoTls).unwrap();
    // Until `queued` writes wait on a lock, each on production's row.
    let mut waiting = |queued: i64, finished: &dyn Fn() -> bool| {
        // The Store's lock_timeout: a write that waits longer fails anyway.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let waiting: i64 = watch
                .query_one(
                    "SELECT COUNT(*) FROM pg_stat_activity \
                     WHERE datname = current_database() AND wait_event_type = 'Lock'",
                    &[],
                )
                .unwrap()
                .get(0);
            if waiting >= queued {
                return;
            }
            assert!(!finished(), "it never waited on production's row");
            assert!(
                std::time::Instant::now() < deadline,
                "{waiting} of {queued} writes waited on a lock after 10 s"
            );
            // real-wait: another Postgres backend blocking on a row lock signals nothing.
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    };
    let canceller = ConfigStore::open(&url, backend::key()).unwrap();
    let cancelling = std::thread::spawn({
        let who = who.clone();
        move || {
            canceller.write(
                &who,
                &ployz_store::Command::CancelRemoval(CancelRemoval {
                    project: ProjectName::parse("shop").unwrap(),
                    environment: Some(EnvironmentName::parse("production").unwrap()),
                }),
            )
        }
    });
    waiting(1, &|| cancelling.is_finished());
    let sweeping = std::thread::spawn({
        let who = who.clone();
        move || sweep(&store, &who)
    });
    waiting(2, &|| sweeping.is_finished());
    held.commit().unwrap();

    let cancelled = cancelling.join().unwrap().unwrap();
    assert!(matches!(cancelled, Written::RemovalCancelled(_)));
    let swept = sweeping.join().unwrap();
    assert!(
        swept.removed.is_empty(),
        "swept {:?}",
        names(&swept.removed)
    );
    let store = ConfigStore::open(&url, backend::key()).unwrap();
    assert_eq!(listed(&store, &who), ["production", "staging*"]);
    let marks = |state: &str| {
        backend::count(
            &url,
            &format!("SELECT COUNT(*) FROM config_removal_mark WHERE state = '{state}'"),
        )
    };
    assert_eq!((marks("cancelled"), marks("removed")), (1, 0));
}

#[test]
fn a_sweep_queued_behind_a_cancel_keeps_the_environment_its_applied_removal_left() {
    if std::env::var("PLOYZ_STORE_TEST_POSTGRES").is_err() {
        return; // SQLite runs one writer at a time.
    }
    cancel_then_a_stale_sweep(|store, who| {
        deploy(store, who, "production", 1, &["web", "db"]);
        let removing = confirmed(
            store,
            who,
            accepting_data(Some("production")),
            &observing(observed()),
        )
        .unwrap();
        // Applied, the removal took production off the Servers; the sweep has yet to delete it.
        run(
            store,
            &taking_off(&removing, "production"),
            &["web", "db"],
            deleted(&[held()]),
        );
    });
}

#[test]
fn a_sweep_queued_behind_a_cancel_keeps_the_environment_whose_queued_removal_it_stops() {
    if std::env::var("PLOYZ_STORE_TEST_POSTGRES").is_err() {
        return; // SQLite runs one writer at a time.
    }
    cancel_then_a_stale_sweep(|store, who| {
        // Nothing of production ever ran: its Deploy waits in the queue, and Cloud
        // admits the removal behind it, which the cancel stops before it starts.
        admit_deploy(store, who, "production", 1);
        store.write(who, &request(Some("production"))).unwrap();
        admit_removal(store, who, "production", 2, &Trusted::default()).unwrap();
    });
}

/// Remove `web` from `fix` and deploy that as Deployment `n`, so nothing of `fix`
/// runs on the Servers.
fn drop_fix_web(store: &ConfigStore, who: &Actor, n: u8) {
    store
        .write(
            who,
            &ployz_store::RemoveService {
                environment: at("fix"),
                service: ServiceName::parse("web").unwrap(),
            },
        )
        .unwrap();
    deploy(store, who, "fix", n, &["web"]);
}

#[test]
fn a_yes_to_a_shutdown_that_now_takes_nothing_off_queues_nothing_and_asks_again() {
    let (store, who) = branched();
    let required = Trusted {
        approval: Approval::Required,
        ..observing(observed())
    };
    let asked = refusal(shut_down(&store, &who, ("fix", 4), &[], &required));
    assert_eq!(asked.code, RpcErrorCode::from("approval_required"));
    drop_fix_web(&store, &who, 3);

    let stale = refusal(shut_down(
        &store,
        &who,
        ("fix", 4),
        &[],
        &approving(&asked, observing(observed())),
    ));
    assert_eq!(stale.code, RpcErrorCode::from("approval_required"));
    assert_eq!(stale.message, "A human must approve this shutdown first.");
    assert_eq!(stale.details["effects"], json!([]));
    assert!(
        store
            .read(&who, &ployz_store::DeploymentQuery { id: id(4) })
            .is_err()
    );
    // Without a yes, a shutdown that takes nothing off asks nothing, as before.
    assert!(
        shut_down(&store, &who, ("fix", 4), &[], &required)
            .unwrap()
            .remove
    );
}

#[test]
fn a_yes_to_a_shutdown_is_weighed_even_once_no_server_is_left_to_take_it_off() {
    let (store, who) = branched();
    let required = Trusted {
        approval: Approval::Required,
        ..observing(observed())
    };
    let asked = refusal(shut_down(&store, &who, ("fix", 4), &[], &required));
    drop_fix_web(&store, &who, 3);
    let serverless = |trusted: Trusted| Trusted {
        servers: Some(0),
        ..trusted
    };

    let stale = refusal(shut_down(
        &store,
        &who,
        ("fix", 4),
        &[],
        &serverless(approving(&asked, observing(observed()))),
    ));
    assert_eq!(stale.code, RpcErrorCode::from("approval_required"));
    assert_eq!(stale.details["effects"], json!([]));
    let forgotten = shut_down(
        &store,
        &who,
        ("fix", 4),
        &[],
        &serverless(approving(&stale, observing(observed()))),
    )
    .unwrap();
    assert_eq!(forgotten.status, DeploymentStatus::Applied);
}

#[test]
fn a_yes_to_taking_services_off_asks_again_once_no_server_is_left_to_take_them_off() {
    let (store, who) = branched();
    let required = Trusted {
        approval: Approval::Required,
        ..observing(observed())
    };
    let asked = refusal(shut_down(&store, &who, ("fix", 3), &[], &required));
    assert_eq!(
        asked.message,
        "A human must approve this first: remove Service web"
    );
    // Every Server leaves before the yes: the Store would only forget what ran.
    let serverless = |trusted: Trusted| Trusted {
        servers: Some(0),
        ..trusted
    };
    let stale = refusal(shut_down(
        &store,
        &who,
        ("fix", 3),
        &[],
        &serverless(approving(&asked, observing(observed()))),
    ));
    assert_eq!(stale.code, RpcErrorCode::from("approval_required"));
    assert_eq!(
        stale.message,
        "No Server is left, so this only forgets what ran. A human must approve this first: \
         remove Service web"
    );
    assert_ne!(stale.details["approval"], asked.details["approval"]);
    let forgotten = shut_down(
        &store,
        &who,
        ("fix", 3),
        &[],
        &serverless(approving(&stale, observing(observed()))),
    )
    .unwrap();
    assert_eq!(forgotten.outcome, Some(ployz_store::Outcome::Forgotten));
}

#[test]
fn a_yes_to_retrying_a_removal_asks_again_once_no_server_is_left_to_take_it_off() {
    let (store, system) = branched();
    let (owner, trusted) = person(&system, true, Approval::Required);
    let asked = refusal(shut_down(&store, &owner, ("fix", 3), &[], &trusted));
    let shutdown = shut_down(
        &store,
        &owner,
        ("fix", 3),
        &[],
        &approving(&asked, trusted.clone()),
    )
    .unwrap();
    fail(&store, &shutdown.id, &["web"]);

    let retry = |trusted: &Trusted| {
        store.write_trusted(
            &owner,
            &Admit::Retry(ployz_store::Retry {
                id: id(4),
                deployment: shutdown.id.clone(),
                rolls_back: None,
                version: None,
                accept_volume_loss: Vec::new(),
                versions: Vec::new(),
                copies: Vec::new(),
            }),
            trusted,
        )
    };
    let again = refusal(retry(&trusted));
    let serverless = |trusted: Trusted| Trusted {
        servers: Some(0),
        ..trusted
    };
    let stale = refusal(retry(&serverless(approving(&again, trusted.clone()))));
    assert_eq!(stale.code, RpcErrorCode::from("approval_required"));
    assert!(
        stale
            .message
            .starts_with("No Server is left, so this only forgets what ran."),
        "{stale:?}"
    );
    assert_ne!(stale.details["approval"], again.details["approval"]);
    let forgotten = retry(&serverless(approving(&stale, trusted))).unwrap();
    assert_eq!(forgotten.outcome, Some(ployz_store::Outcome::Forgotten));
}

#[test]
fn a_yes_to_a_removal_whose_servers_left_asks_again() {
    let (store, who) = branched();
    let trusted = |approval| Trusted {
        approval,
        ..Trusted::default()
    };
    let asked = refusal(confirmed(
        &store,
        &who,
        request(Some("fix")),
        &trusted(Approval::Required),
    ));
    assert_eq!(asked.code, RpcErrorCode::from("approval_required"));
    // Every Server leaves before the yes: nothing of fix is left to take off.
    let serverless = |approval| Trusted {
        servers: Some(0),
        ..trusted(approval)
    };
    let carried =
        Approval::Approved(serde_json::from_value(asked.details["approval"].clone()).unwrap());
    let stale = refusal(confirmed(
        &store,
        &who,
        request(Some("fix")),
        &serverless(carried),
    ));
    assert_eq!(stale.code, RpcErrorCode::from("approval_required"));
    assert_eq!(stale.message, "A human must approve this removal first.");
    assert_eq!(stale.details["effects"], json!([]));
    // The CLI reads its diff, to say the plan changed after the yes.
    let read: ployz_store::ApprovalRequired<Box<ployz_store::DiffView>> =
        serde_json::from_value(stale.details.clone()).unwrap();
    assert_eq!(read.digest, stale.details["approval"].as_str().unwrap());
    // Without a yes, nothing asks, as before.
    confirmed(
        &store,
        &who,
        request(Some("fix")),
        &serverless(Approval::Required),
    )
    .unwrap();
}

const TRASH_SECONDS: i64 = 3600;

fn trashing(observation: VolumeObservation) -> Trusted {
    Trusted {
        trash: Some(TRASH_SECONDS),
        ..observing(observation)
    }
}

fn in_trash(store: &ConfigStore, who: &Actor) -> Vec<String> {
    store
        .read(who, &TrashQuery {})
        .unwrap()
        .entries
        .into_iter()
        .map(|trashed| match trashed.environment {
            Some(environment) => format!("{}/{environment}", trashed.project),
            None => trashed.project.to_string(),
        })
        .collect()
}

fn create(store: &ConfigStore, who: &Actor, environment: &str) -> Result<(), RpcError> {
    store
        .write(
            who,
            &CreateEnvironment {
                id: EnvironmentId::parse(uuid(8)).unwrap(),
                project: None,
                name: EnvironmentName::parse(environment).unwrap(),
                region: None,
                from: None,
            },
        )
        .map(drop)
}

#[test]
fn a_removed_environment_leaves_the_servers_at_once_and_waits_in_trash_until_restored() {
    let (store, who) = shop();
    deploy(&store, &who, "production", 1, &["web", "db"]);
    set_default(&store, &who, "staging");

    let removing = confirmed(
        &store,
        &who,
        accepting_data(Some("production")),
        &trashing(observed()),
    )
    .unwrap();
    let taking = taking_off(&removing, "production");
    run(&store, &taking, &["web", "db"], deleted(&[held()]));
    assert!(sweep(&store, &who).removed.is_empty(), "Trash keeps it");
    assert_eq!(listed(&store, &who), ["staging*"]);
    assert_eq!(in_trash(&store, &who), ["shop/production"]);
    let taken = refusal(create(&store, &who, "production"));
    assert!(taken.message.contains("in Trash"), "{}", taken.message);

    store
        .write(
            &who,
            &CancelRemoval {
                project: ProjectName::parse("shop").unwrap(),
                environment: Some(EnvironmentName::parse("production").unwrap()),
            },
        )
        .unwrap();
    assert_eq!(listed(&store, &who), ["production", "staging*"]);
    let restored = store
        .read(&who, &EnvironmentsQuery::default())
        .unwrap()
        .environments;
    assert!(restored.iter().all(|listing| listing.removal.is_none()));
    assert!(in_trash(&store, &who).is_empty());
    assert!(sweep(&store, &who).removed.is_empty());
    deploy(&store, &who, "production", 3, &["web", "db"]);
}

#[test]
fn deleting_from_trash_now_leaves_nothing_to_restore_and_frees_the_name() {
    let (store, who) = shop();
    let trashed = store
        .write_trusted(&who, &request(Some("staging")), &trashing(observed()))
        .unwrap();
    assert!(matches!(trashed, Removal::Trashed { .. }), "{trashed:?}");

    let deleted = store
        .write(
            &who,
            &DeleteNow {
                project: ProjectName::parse("shop").unwrap(),
                environment: Some(EnvironmentName::parse("staging").unwrap()),
            },
        )
        .unwrap();
    assert!(matches!(deleted, Removal::Removed { .. }), "{deleted:?}");
    assert!(in_trash(&store, &who).is_empty());
    let restore = CancelRemoval {
        project: ProjectName::parse("shop").unwrap(),
        environment: Some(EnvironmentName::parse("staging").unwrap()),
    };
    assert_eq!(
        refusal(store.write(&who, &restore)).code,
        RpcErrorCode::NotFound
    );
    create(&store, &who, "staging").unwrap();
}

#[test]
fn a_project_in_trash_is_listed_nowhere_but_trash_until_restored() {
    let (store, who) = shop();
    let trashed = store
        .write_trusted(&who, &request(None), &trashing(observed()))
        .unwrap();
    assert!(matches!(trashed, Removal::Trashed { .. }), "{trashed:?}");
    let projects = || {
        store
            .read(&who, &ployz_store::ProjectsQuery {})
            .unwrap()
            .projects
            .len()
    };
    assert_eq!(projects(), 0);
    assert_eq!(
        refusal(store.read(&who, &EnvironmentsQuery::default())).code,
        RpcErrorCode::NotFound
    );
    assert_eq!(in_trash(&store, &who), ["shop"]);

    store
        .write(
            &who,
            &CancelRemoval {
                project: ProjectName::parse("shop").unwrap(),
                environment: None,
            },
        )
        .unwrap();
    assert_eq!(projects(), 1);
    assert_eq!(listed(&store, &who), ["production*", "staging"]);
}

#[test]
fn an_environment_in_trash_with_its_project_comes_back_only_after_the_project() {
    let (store, who) = shop();
    for environment in [Some("staging"), None] {
        let trashed = store
            .write_trusted(&who, &request(environment), &trashing(observed()))
            .unwrap();
        assert!(matches!(trashed, Removal::Trashed { .. }), "{trashed:?}");
    }
    let restore = |environment: Option<&str>| {
        store.write(
            &who,
            &CancelRemoval {
                project: ProjectName::parse("shop").unwrap(),
                environment: environment.map(|name| EnvironmentName::parse(name).unwrap()),
            },
        )
    };
    assert_eq!(
        refusal(restore(Some("staging"))).message,
        "Project shop is in Trash: restore it first"
    );
    let renamed = store.write(
        &who,
        &RenameProject {
            project: ProjectName::parse("shop").unwrap(),
            name: ProjectName::parse("store").unwrap(),
        },
    );
    assert_eq!(refusal(renamed).code, RpcErrorCode::Conflict);

    restore(None).unwrap();
    assert_eq!(listed(&store, &who), ["production*"]);
    restore(Some("staging")).unwrap();
    assert_eq!(listed(&store, &who), ["production*", "staging"]);
}

fn restore_trash_into(
    store: &ConfigStore,
    who: &Actor,
    environment: &str,
    n: u8,
) -> Result<ployz_store::RestoreStaged, RpcError> {
    use ployz_core::authority::Timestamp;
    store.write(
        who,
        &ployz_store::RestoreTrash {
            id: ployz_store::VolumeId::parse(uuid(n)).unwrap(),
            environment: at(environment),
            name: ployz_store::VolumeName::parse(format!("restored-{n}")).unwrap(),
            trash_id: "aaaaaaaaaaaaaaaaaaaaaaaaaa".parse().unwrap(),
            machine: ployz_core::MachineId::parse("d".repeat(32)).unwrap(),
            source_name: "data".into(),
            bound: 1_000_000_000.try_into().unwrap(),
            at: Timestamp::from_millis(1_765_000_000_000).unwrap(),
            made_at: Timestamp::from_millis(1_765_000_100_000).unwrap(),
            nonce: ployz_core::BirthNonce::from_bytes([3; 16]),
        },
    )
}

fn trashed_namespaces(store: &ConfigStore, who: &Actor) -> Vec<(String, bool)> {
    store
        .read(who, &ployz_store::NamespacesQuery {})
        .unwrap()
        .namespaces
        .into_iter()
        .map(|owned| (owned.environment.to_string(), owned.trashed))
        .collect()
}

#[test]
fn the_trash_restores_only_into_an_environment_that_is_not_in_trash() {
    let (store, who) = shop();
    restore_trash_into(&store, &who, "staging", 20).unwrap();
    assert_eq!(
        trashed_namespaces(&store, &who),
        [("staging".to_owned(), false)]
    );

    let trashed = store
        .write_trusted(&who, &request(Some("staging")), &trashing(observed()))
        .unwrap();
    assert!(matches!(trashed, Removal::Trashed { .. }), "{trashed:?}");
    assert_eq!(
        trashed_namespaces(&store, &who),
        [("staging".to_owned(), true)],
        "Cloud offers no Environment in Trash as a restore's target"
    );
    let refused = refusal(restore_trash_into(&store, &who, "staging", 21));
    assert_eq!(refused.code, RpcErrorCode::Conflict);
    assert!(refused.message.contains("in Trash"), "{}", refused.message);

    store
        .write(
            &who,
            &CancelRemoval {
                project: ProjectName::parse("shop").unwrap(),
                environment: Some(EnvironmentName::parse("staging").unwrap()),
            },
        )
        .unwrap();
    assert_eq!(
        trashed_namespaces(&store, &who),
        [("staging".to_owned(), false)]
    );
    restore_trash_into(&store, &who, "staging", 21).unwrap();
}
