#![expect(
    clippy::indexing_slicing,
    reason = "Fixed test fixtures use indexing; missing entries must fail the test."
)]
//! Pull requests and closing Branches through `system`, on SQLite and on Postgres
//! (see `backend`): plans, out-of-order pull request facts and the idle sweep.

use ployz_core::config::ServiceGitAccess;
use ployz_core::{DeployOutcome, DeployPreview, RpcErrorCode, ServiceName};
use ployz_store::{
    Actor, Admit, AuthorizedRepository, Automated, CreateGitService, CreateProject, Deploy,
    DeploymentId, EnvironmentId, EnvironmentName, EnvironmentRef, EnvironmentsQuery,
    OrganizationId, PrPlansQuery, ProjectId, ProjectName, RunEvidence, RunnerId, ServiceLineageId,
    SetPrPlan, Sweep, SystemEvent, Trusted, Written,
};
use serde_json::json;

use ployz_store::testing::backend;

const DAY: i64 = 24 * 60 * 60;

fn uuid(n: u8) -> String {
    format!("00000000-0000-4000-8000-0000000000{n:02}")
}

fn at(environment: &str) -> EnvironmentRef {
    EnvironmentRef {
        project: None,
        environment: Some(EnvironmentName::parse(environment).unwrap()),
    }
}

/// Project `shop`: `production` runs Git Services `web` and `api` from `acme/web`'s
/// `main`, published.
fn shop() -> (ConfigStore, Actor) {
    shop_on(backend::open())
}

fn shop_on(store: ConfigStore) -> (ConfigStore, Actor) {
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
    let evidence = Trusted {
        repositories: vec![AuthorizedRepository {
            repository: backend::repo_name("acme/web"),
            repository_id: backend::repo_id(11),
            access: ServiceGitAccess::GithubInstallation { installation_id: 7 },
            default_branch: backend::git_branch("main"),
            branches: Vec::new(),
        }],
        ..Trusted::default()
    };
    for (n, name) in [(3, "web"), (4, "api")] {
        store
            .write_trusted(
                &who,
                &CreateGitService {
                    id: ServiceLineageId::parse(uuid(n)).unwrap(),
                    environment: EnvironmentRef::default(),
                    name: ServiceName::parse(name).unwrap(),
                    repository: backend::repo_name("acme/web"),
                    branch: None,
                },
                &evidence,
            )
            .unwrap();
    }
    store
        .write(
            &who,
            &ployz_store::Command::Publish(ployz_store::Publish {
                id: None,
                environment: EnvironmentRef::default(),
                version: None,
                message: None,
                accept_volume_loss: Vec::new(),
                rule: None,
            }),
        )
        .unwrap();
    (store, who)
}

use ployz_store::ConfigStore;

fn plan(store: &ConfigStore, who: &Actor, set: SetPrPlan) {
    store.write(who, &set).unwrap();
}

fn on() -> SetPrPlan {
    SetPrPlan {
        project: None,
        repository: backend::repo_name("acme/web"),
        start_from: Some(EnvironmentName::parse("production").unwrap()),
        preview_rule: None,
        preview_cap: None,
    }
}

fn observe(store: &ConfigStore, who: &Actor, event: SystemEvent) -> Automated {
    let Written::Automated(automated) = store
        .system(&who.organization, &event, &backend::members())
        .unwrap()
    else {
        panic!("a system event writes Automated")
    };
    automated
}

fn sweep(store: &ConfigStore, who: &Actor, now: i64) -> Automated {
    observe(store, who, SystemEvent::Sweep(Sweep { now }))
}

fn now() -> i64 {
    i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs(),
    )
    .unwrap()
}

/// Each Environment's name, `<` naming the one it was copied from.
fn listed(store: &ConfigStore, who: &Actor) -> Vec<String> {
    store
        .read(who, &EnvironmentsQuery::default())
        .unwrap()
        .environments
        .into_iter()
        .map(|listing| match listing.copied_from {
            Some(from) => format!("{}<{from}", listing.name),
            None => listing.name.to_string(),
        })
        .collect()
}

fn runner() -> RunnerId {
    RunnerId::parse("runner").unwrap()
}

/// Run Deployment `id` to `applied`, touching `services`.
fn run(store: &ConfigStore, id: &DeploymentId, services: &[&str]) {
    let claimed = store.claim(id, &runner()).unwrap();
    let operation = |index: usize| {
        json!({"type": "remove_container", "machine_id": "a".repeat(32),
               "container_id": format!("{index:x}").repeat(64)})
    };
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
    let outcome: DeployOutcome<ployz_core::ExecutionError> = serde_json::from_value(json!({
        "type": "success",
        "completed": (0..services.len()).map(operation).collect::<Vec<_>>()
    }))
    .unwrap();
    store
        .record(
            id,
            &runner(),
            RunEvidence::Executed {
                progress: Vec::new(),
                outcome: Box::new(outcome),
                removed: Vec::new(),
            },
        )
        .unwrap();
}

#[test]
fn nothing_closes_an_environment_for_sitting_idle() {
    let (store, who) = shop();
    for (n, name) in [(20, "idle"), (21, "fresh")] {
        store
            .write(
                &who,
                &ployz_store::CreateEnvironment {
                    id: EnvironmentId::parse(uuid(n)).unwrap(),
                    project: None,
                    name: EnvironmentName::parse(name).unwrap(),
                    region: None,
                    from: Some(EnvironmentName::parse("production").unwrap()),
                },
            )
            .unwrap();
    }
    deploy(&store, &who, "idle", &["web"]);
    let late = sweep(&store, &who, now() + 30 * DAY);
    assert!(
        late.closing.is_empty() && late.removed.is_empty(),
        "{late:?}"
    );
    assert_eq!(
        listed(&store, &who),
        ["fresh<production", "idle<production", "production"]
    );
}

/// Admit a Deploy of `services` of `environment` and run it.
fn deploy(store: &ConfigStore, who: &Actor, environment: &str, services: &[&str]) {
    let id = DeploymentId::parse(uuid::Uuid::new_v4().to_string()).unwrap();
    store
        .write_trusted(
            who,
            &Admit::Deploy(Deploy {
                id: id.clone(),
                environment: at(environment),
                services: services
                    .iter()
                    .map(|name| ServiceName::parse(*name).unwrap())
                    .collect(),
                version: None,
                upload_services: Vec::new(),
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
    run(store, &id, services);
}

#[test]
fn a_plan_names_the_environment_its_previews_copy() {
    let (store, who) = shop();
    let view = store.read(&who, &PrPlansQuery::default()).unwrap();
    assert_eq!(view.plans.len(), 1);
    assert_eq!(view.plans[0].start_from, None);
    let missing = store
        .write(
            &who,
            &SetPrPlan {
                repository: backend::repo_name("acme/nope"),
                ..on()
            },
        )
        .unwrap_err();
    assert_eq!(missing.code, RpcErrorCode::NotFound);

    plan(&store, &who, on());
    // Only the fields given change.
    plan(
        &store,
        &who,
        SetPrPlan {
            start_from: None,
            ..on()
        },
    );
    let view = store.read(&who, &PrPlansQuery::default()).unwrap();
    let plan = &view.plans[0];
    assert_eq!(plan.repository.as_str(), "acme/web");
    assert_eq!(plan.repository_id.get(), 11);
    assert_eq!(
        plan.start_from.as_ref().map(ToString::to_string).as_deref(),
        Some("production")
    );
}
