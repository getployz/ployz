#![expect(
    clippy::indexing_slicing,
    reason = "Fixed test fixtures use indexing; missing entries must fail the test."
)]
//! Pull requests and closing Branches through `system`, on SQLite and on Postgres
//! (see `backend`): plans, out-of-order pull request facts and the idle sweep.

use ployz_core::config::ServiceGitAccess;
use ployz_core::{DeployOutcome, DeployPreview, RpcErrorCode, ServiceName};
use ployz_store::{
    Actor, Admit, AdmitRemoval, AuthorizedRepository, Automated, CreateBranch, CreateGitService,
    CreateProject, Deploy, DeploymentId, EnvironmentId, EnvironmentName, EnvironmentRef,
    EnvironmentsQuery, OrganizationId, PrPlansQuery, ProjectId, ProjectName, RunEvidence, RunnerId,
    ServiceLineageId, SetPrPlan, Sweep, SystemEvent, Trusted, Written,
};
use serde_json::json;

use ployz_store::testing::backend;

/// A node by its name: `SERVICE`, or `volumes.VOLUME`.
fn node(name: &str) -> ployz_store::NodeName {
    ployz_store::NodeName::parse(name).unwrap()
}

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

/// Each Environment's name, `<` naming its Parent.
fn listed(store: &ConfigStore, who: &Actor) -> Vec<String> {
    store
        .read(who, &EnvironmentsQuery::default())
        .unwrap()
        .environments
        .into_iter()
        .map(|listing| match listing.parent {
            Some(parent) => format!("{}<{parent}", listing.name),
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

/// Admit the removal Deployment the Store's close marked `environment` for, as Cloud does.
fn remove(store: &ConfigStore, who: &Actor, environment: &str) -> DeploymentId {
    let id = DeploymentId::parse(uuid::Uuid::new_v4().to_string()).unwrap();
    store
        .write_trusted(
            who,
            &Admit::Remove(AdmitRemoval {
                id: id.clone(),
                environment: at(environment),
            }),
            &Trusted::default(),
        )
        .unwrap();
    id
}

#[test]
fn idle_branches_close_after_a_week_unless_kept() {
    let (store, who) = shop();
    for (n, name, keep) in [
        (20, "idle", false),
        (21, "kept", true),
        (22, "fresh", false),
    ] {
        store
            .write(
                &who,
                &CreateBranch {
                    id: EnvironmentId::parse(uuid(n)).unwrap(),
                    from: EnvironmentRef::default(),
                    name: EnvironmentName::parse(name).unwrap(),
                    copy: vec![node("web")],
                    live: Vec::new(),
                    keep,
                    fix: None,
                },
            )
            .unwrap();
    }
    for name in ["idle", "kept"] {
        let id = DeploymentId::parse(uuid::Uuid::new_v4().to_string()).unwrap();
        store
            .write_trusted(
                &who,
                &Admit::Deploy(Deploy {
                    id: id.clone(),
                    environment: at(name),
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
                }),
                &Trusted::default(),
            )
            .unwrap();
        run(&store, &id, &["web"]);
    }
    // The Branch view says when: a week after its Deploy, and never for the others.
    let closes_at = |name: &str| {
        store
            .read(
                &who,
                &ployz_store::BranchQuery {
                    environment: at(name),
                },
            )
            .unwrap()
            .closes_at
    };
    let idle = closes_at("idle").unwrap();
    assert!((now() + 7 * DAY - idle).abs() < 60);
    assert_eq!((closes_at("kept"), closes_at("fresh")), (None, None));
    // Six days on, nothing; eight days on, the idle one closes. `fresh` never deployed.
    let early = sweep(&store, &who, now() + 6 * DAY);
    assert!(early.closing.is_empty() && early.removed.is_empty());
    let late = sweep(&store, &who, now() + 8 * DAY);
    assert_eq!(
        late.closing
            .iter()
            .map(|summary| summary.name.to_string())
            .collect::<Vec<_>>(),
        ["idle"]
    );
    // Asked again, it's still closing until Cloud's removal applied.
    let again = sweep(&store, &who, now() + 8 * DAY);
    assert_eq!(again.closing.len(), 1);
    let removal = remove(&store, &who, "idle");
    run(&store, &removal, &[]);
    sweep(&store, &who, now() + 8 * DAY);
    assert_eq!(
        listed(&store, &who),
        ["fresh<production", "kept<production", "production"]
    );
}

#[test]
fn a_deployed_branch_with_a_branch_below_it_never_closes_for_sitting_idle() {
    let (store, who) = shop();
    for (n, name, from) in [(20, "mid", "production"), (21, "leaf", "mid")] {
        store
            .write(
                &who,
                &CreateBranch {
                    id: EnvironmentId::parse(uuid(n)).unwrap(),
                    from: at(from),
                    name: EnvironmentName::parse(name).unwrap(),
                    copy: vec![node("web")],
                    live: Vec::new(),
                    keep: false,
                    fix: None,
                },
            )
            .unwrap();
    }
    deploy(&store, &who, "mid", &["web"]);
    let closes_at = |name: &str| {
        store
            .read(
                &who,
                &ployz_store::BranchQuery {
                    environment: at(name),
                },
            )
            .unwrap()
            .closes_at
    };
    assert_eq!((closes_at("mid"), closes_at("leaf")), (None, None));
    let late = sweep(&store, &who, now() + 8 * DAY);
    assert!(
        late.closing.is_empty() && late.removed.is_empty(),
        "{late:?}"
    );
    assert_eq!(
        listed(&store, &who),
        ["leaf<mid", "mid<production", "production"]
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
                upload: None,
                accept_volume_loss: Vec::new(),
                message: None,
                prune: false,
                no_prune: false,
                versions: Vec::new(),
                copies: Vec::new(),
                recreate: Vec::new(),
                rule: None,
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
