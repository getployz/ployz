//! Shipping Git Services again as they run: at the commit they run, beside a push
//! that waits for CI. On SQLite and on Postgres (see `backend`).

use ployz_core::{DeployOutcome, DeployPreview, ServiceName};
use ployz_store::{
    Actor, Admit, Command, ConfigStore, CreateService, DeploymentId, DeploymentStatus,
    EnvironmentRef, Reapply, RunEvidence, RunnerId, ServiceLineageId, Trusted, Written,
};
use serde_json::{Value, json};

use ployz_store::testing::shop::*;

/// Run Deployment `id` to success, confirming each of `services`.
fn apply(store: &ConfigStore, id: &DeploymentId, services: &[&str]) {
    let runner = RunnerId::parse("runner").unwrap();
    store.claim(id, &runner).unwrap();
    let operations: Vec<Value> = (0..services.len())
        .map(|at| json!({"type": "remove_container", "machine_id": "a".repeat(32), "container_id": format!("{at:064}")}))
        .collect();
    let preview: DeployPreview = serde_json::from_value(json!({
        "namespace": "shop-production",
        "operations": services.iter().zip(&operations).enumerate().map(|(index, (service, operation))| json!({
            "index": index, "machine_id": "a".repeat(32), "service_name": service,
            "operation": operation, "status": {"type": "pending"}
        })).collect::<Vec<_>>(),
        "warnings": [], "would_remove": [], "preserved_volumes": []
    }))
    .unwrap();
    store
        .record(id, &runner, RunEvidence::Prepared(preview))
        .unwrap();
    let outcome: DeployOutcome<ployz_core::ExecutionError> =
        serde_json::from_value(json!({ "type": "success", "completed": operations })).unwrap();
    store
        .record(
            id,
            &runner,
            RunEvidence::Executed {
                progress: Vec::new(),
                outcome: Box::new(outcome),
                removed: Vec::new(),
            },
        )
        .unwrap();
}

/// `web` and `api` deployed by a push of `H1`.
fn deployed_at_h1() -> (ConfigStore, Actor) {
    let (store, who) = shop();
    publish(&store, &who);
    let pushed = system(&store, &push(None, Some(H1), None));
    let [admitted] = <[_; 1]>::try_from(pushed.admitted).unwrap();
    apply(&store, &admitted.deployment.id, &["web", "api"]);
    (store, who)
}

fn reapply(store: &ConfigStore, who: &Actor, n: u8, service: &str) -> DeploymentId {
    let id = DeploymentId::parse(format!("00000000-0000-4000-8000-0000000002{n:02}")).unwrap();
    let written = store
        .write_trusted(
            who,
            &Command::Admit(Admit::Reapply(Reapply {
                versions: Vec::new(),
                id: id.clone(),
                environment: EnvironmentRef::default(),
                services: vec![ServiceName::parse(service).unwrap()],
                message: None,
            })),
            &Trusted::default(),
        )
        .unwrap();
    assert!(matches!(written, Written::Deployment(_)), "{written:?}");
    id
}

/// The commit Deployment `id` builds `web` from, by its runtime name.
fn web_commit(store: &ConfigStore, id: &DeploymentId) -> Option<String> {
    let sources = store.sources(id).unwrap();
    let web = sources
        .iter()
        .find(|source| source.service.as_str() == "web")
        .unwrap();
    web.commit.as_ref().map(ToString::to_string)
}

#[test]
fn a_reapply_builds_the_commit_a_service_runs() {
    let (store, who) = deployed_at_h1();
    let id = reapply(&store, &who, 1, "web");
    assert_eq!(web_commit(&store, &id).as_deref(), Some(H1));
}

#[test]
fn a_reapply_of_a_service_running_anothers_image_builds_that_one_at_the_commit_it_runs() {
    let (store, who) = shop();
    store
        .write(
            &who,
            &CreateService {
                id: ServiceLineageId::parse("00000000-0000-4000-8000-000000000005").unwrap(),
                environment: EnvironmentRef::default(),
                name: ServiceName::parse("worker").unwrap(),
                image: None,
                template: None,
            },
        )
        .unwrap();
    set(&store, &who, "worker.imageFrom", json!("web"));
    publish(&store, &who);
    let pushed = system(&store, &push(None, Some(H1), None));
    let [admitted] = <[_; 1]>::try_from(pushed.admitted).unwrap();
    apply(&store, &admitted.deployment.id, &["web", "api", "worker"]);

    let id = reapply(&store, &who, 1, "worker");
    assert_eq!(web_commit(&store, &id).as_deref(), Some(H1));
    let claimed = store
        .claim(&id, &RunnerId::parse("runner").unwrap())
        .unwrap();
    let mut shipped: Vec<_> = (claimed.intent.target.iter())
        .map(|spec| spec.name.to_string())
        .collect();
    shipped.sort();
    assert_eq!(shipped, ["web", "worker"]);
}

#[test]
fn a_reapply_builds_the_commit_a_renamed_service_runs() {
    let (store, who) = deployed_at_h1();
    store
        .write(
            &who,
            &ployz_store::RenameService {
                environment: EnvironmentRef::default(),
                service: ServiceName::parse("web").unwrap(),
                name: ServiceName::parse("site").unwrap(),
            },
        )
        .unwrap();
    publish(&store, &who);
    let pushed = system(&store, &push(Some(H1), Some(H2), None));
    let [admitted] = <[_; 1]>::try_from(pushed.admitted).unwrap();
    apply(&store, &admitted.deployment.id, &["web", "api"]);

    let id = reapply(&store, &who, 1, "site");
    assert_eq!(web_commit(&store, &id).as_deref(), Some(H2));
}

#[test]
fn a_reapply_leaves_a_push_waiting_for_ci_waiting() {
    let (store, who) = deployed_at_h1();
    set(&store, &who, "web.waitForCi", json!(true));
    publish(&store, &who);
    system(&store, &push(Some(H1), Some(H2), None));
    let [hold] = <[_; 1]>::try_from(held(&store, &who)).unwrap();

    reapply(&store, &who, 1, "web");
    let still = deployments(&store, &who)
        .into_iter()
        .find(|deployment| deployment.id == hold.id)
        .unwrap();
    assert_eq!(still.status, DeploymentStatus::WaitingForCi);
}
