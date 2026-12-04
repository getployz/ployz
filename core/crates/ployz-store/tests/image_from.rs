use ployz_core::config::ServiceGitAccess;
use ployz_core::{RpcError, ServiceName};
use ployz_store::testing::backend;
use ployz_store::{
    Actor, Admit, AuthorizedRepository, Change, Command, ConfigStore, CreateGitService,
    CreateProject, CreateService, Deploy, DeploymentId, Edit, EnvironmentId, EnvironmentQuery,
    EnvironmentRef, OrganizationId, PlanQuery, ProjectId, ProjectName, RemoveService, RunEvidence,
    RunnerId, ServiceLineageId, SettingPath, Trusted, VersionsQuery,
};
use serde_json::{Value, json};

fn evidence() -> Trusted {
    Trusted {
        repositories: vec![AuthorizedRepository {
            repository: backend::repo_name("acme/web"),
            repository_id: backend::repo_id(11),
            access: ServiceGitAccess::Public,
            default_branch: backend::git_branch("main"),
            branches: Vec::new(),
        }],
        ..Trusted::default()
    }
}

fn name(name: &str) -> ServiceName {
    ServiceName::parse(name).unwrap()
}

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
        .write_trusted(
            &who,
            &CreateGitService {
                id: ServiceLineageId::parse("00000000-0000-4000-8000-000000000003").unwrap(),
                environment: EnvironmentRef::default(),
                name: name("web"),
                repository: backend::repo_name("acme/web"),
                branch: None,
            },
            &evidence(),
        )
        .unwrap();
    for (n, service, image) in [
        (4, "api", Some("nginx:1")),
        (5, "worker", None),
        (6, "jobs", None),
    ] {
        store
            .write(
                &who,
                &CreateService {
                    id: ServiceLineageId::parse(format!("00000000-0000-4000-8000-00000000000{n}"))
                        .unwrap(),
                    environment: EnvironmentRef::default(),
                    name: name(service),
                    image: image.map(Into::into),
                    template: None,
                },
            )
            .unwrap();
    }
    (store, who)
}

fn set(store: &ConfigStore, who: &Actor, path: &str, value: Value) -> Result<(), RpcError> {
    store
        .write_trusted(
            who,
            &Command::Edit(Edit {
                environment: EnvironmentRef::default(),
                expect: None,
                changes: vec![Change::Set {
                    path: SettingPath::parse(path).unwrap(),
                    value,
                }],
            }),
            &evidence(),
        )
        .map(drop)
}

fn refused(result: Result<(), RpcError>, names: &[&str]) {
    let error = result.unwrap_err();
    for name in names {
        assert!(error.message.contains(name), "{name}: {}", error.message);
    }
}

#[test]
fn a_service_runs_another_services_image_and_reads_it_by_name() {
    let (store, who) = shop();
    set(&store, &who, "worker.imageFrom", json!("web")).unwrap();
    let read = store
        .read(
            &who,
            &EnvironmentQuery {
                environment: EnvironmentRef::default(),
                path: Some(SettingPath::parse("worker").unwrap()),
                all: false,
            },
        )
        .unwrap();
    assert_eq!(json!(read.values).get("imageFrom"), Some(&json!("web")));
}

#[test]
fn a_service_runs_only_the_image_of_another_that_builds_from_a_repository() {
    let (store, who) = shop();
    set(&store, &who, "worker.imageFrom", json!("web")).unwrap();
    refused(set(&store, &who, "jobs.imageFrom", json!("api")), &["api"]);
    refused(
        set(&store, &who, "jobs.imageFrom", json!("worker")),
        &["web"],
    );
    refused(
        set(&store, &who, "jobs.imageFrom", json!("jobs")),
        &["jobs"],
    );
    refused(
        set(&store, &who, "jobs.imageFrom", json!("nope")),
        &["nope"],
    );
}

#[test]
fn a_service_with_a_source_of_its_own_keeps_it() {
    let (store, who) = shop();
    refused(
        set(&store, &who, "api.imageFrom", json!("web")),
        &["nginx:1"],
    );
    refused(
        set(&store, &who, "web.imageFrom", json!("api")),
        &["acme/web"],
    );
}

#[test]
fn a_service_whose_image_another_runs_keeps_building_until_that_one_lets_go() {
    let (store, who) = shop();
    set(&store, &who, "worker.imageFrom", json!("web")).unwrap();
    refused(
        set(&store, &who, "web.image", json!("nginx:1")),
        &["worker", "web"],
    );
    let removal = store.write(
        &who,
        &RemoveService {
            environment: EnvironmentRef::default(),
            service: name("web"),
        },
    );
    refused(removal.map(drop), &["worker", "web"]);
    set(&store, &who, "worker.image", json!("busybox:1")).unwrap();
    set(&store, &who, "web.image", json!("nginx:1")).unwrap();
}

fn admit(store: &ConfigStore, who: &Actor, n: u8, services: &[&str]) -> DeploymentId {
    let id = DeploymentId::parse(format!("00000000-0000-4000-8000-0000000001{n:02}")).unwrap();
    store
        .write_trusted(
            who,
            &Admit::Deploy(Deploy {
                id: id.clone(),
                environment: EnvironmentRef::default(),
                services: services.iter().map(|service| name(service)).collect(),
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
            &Trusted::default(),
        )
        .unwrap();
    id
}

#[test]
fn deploying_either_service_ships_both_and_builds_once() {
    for named in ["web", "worker"] {
        let (store, who) = shop();
        set(&store, &who, "worker.imageFrom", json!("web")).unwrap();
        let id = admit(&store, &who, 1, &[named]);
        let sources = store.sources(&id).unwrap();
        assert_eq!(
            sources
                .iter()
                .map(|source| source.service.as_str())
                .collect::<Vec<_>>(),
            ["web"],
            "{named}"
        );
        let claimed = store
            .claim(&id, &RunnerId::parse("cloud-1").unwrap())
            .unwrap();
        let shipped: Vec<_> = claimed
            .intent
            .target
            .iter()
            .map(|spec| spec.name.as_str())
            .collect();
        assert!(
            shipped.contains(&"web") && shipped.contains(&"worker"),
            "{named}: {shipped:?}"
        );
    }
}

#[test]
fn deploying_one_of_two_services_running_an_image_ships_the_other_too() {
    let (store, who) = shop();
    set(&store, &who, "worker.imageFrom", json!("web")).unwrap();
    set(&store, &who, "jobs.imageFrom", json!("web")).unwrap();
    let plan = store
        .read(
            &who,
            &PlanQuery {
                services: vec![name("worker")],
                target: true,
                ..PlanQuery::default()
            },
        )
        .unwrap();
    let signed: Vec<_> = (plan.target.unwrap().iter())
        .map(|spec| spec.name.to_string())
        .collect();
    assert!(
        ["jobs", "web", "worker"]
            .iter()
            .all(|name| signed.iter().any(|s| s == name)),
        "{signed:?}"
    );
    let id = admit(&store, &who, 1, &["worker"]);
    let claimed = store
        .claim(&id, &RunnerId::parse("cloud-1").unwrap())
        .unwrap();
    let shipped: Vec<_> = (claimed.intent.applied_names().into_iter())
        .map(ToString::to_string)
        .collect();
    assert!(
        ["jobs", "web", "worker"]
            .iter()
            .all(|name| shipped.iter().any(|s| s == name)),
        "{shipped:?}"
    );
}

#[test]
fn a_service_running_anothers_free_build_keeps_its_free_receipt_for_a_drain() {
    let (store, who) = shop();
    set(&store, &who, "worker.imageFrom", json!("web")).unwrap();
    for (service, renamed) in [("web", "site"), ("worker", "background")] {
        store
            .write(
                &who,
                &ployz_store::RenameService {
                    environment: EnvironmentRef::default(),
                    service: name(service),
                    name: name(renamed),
                },
            )
            .unwrap();
    }
    let id = admit(&store, &who, 1, &["site"]);
    let runner = RunnerId::parse("cloud-1").unwrap();
    let claimed = store.claim(&id, &runner).unwrap();
    let image = format!("sha256:{}", "1".repeat(64));
    let free = json!({"image": image, "mac": "b".repeat(64)});
    let receipt = json!({"fingerprint": "f".repeat(64), "free": free});
    store
        .record(
            &id,
            &runner,
            RunEvidence::Built([(name("web"), receipt)].into()),
        )
        .unwrap();
    let kept = store
        .read(
            &who,
            &VersionsQuery {
                namespace: claimed.intent.namespace,
                service: name("worker"),
                digest: ployz_core::authority::PayloadDigest::parse(&"ab".repeat(32)).unwrap(),
                image: Some(ployz_core::authority::BuiltImageDigest::parse(&image).unwrap()),
            },
        )
        .unwrap();
    assert_eq!(kept.free, Some(serde_json::from_value(free).unwrap()));
}
