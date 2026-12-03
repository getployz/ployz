use ployz_core::{DeployOutcome, DeployPreview, ServiceName};
use ployz_store::{
    Actor, Admit, Approval, Asks, Behind, Command, ConfigStore, CreateService, DeploymentId,
    DiffQuery, EnvironmentRef, Latest, RunEvidence, RunnerId, SourcesQuery, SourcesView, Trusted,
    Written,
};
use serde_json::{Value, json};

use ployz_store::testing::shop::*;

fn run_to_success(store: &ConfigStore, id: &DeploymentId, services: &[&str]) {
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

fn deployed_at_h1_web_manual() -> (ConfigStore, Actor) {
    let (store, who) = shop();
    publish(&store, &who);
    let pushed = system(&store, &push(None, Some(H1), None));
    let [admitted] = <[_; 1]>::try_from(pushed.admitted).unwrap();
    run_to_success(&store, &admitted.deployment.id, &["web", "api"]);
    set(&store, &who, "web.autoDeploy", json!(false));
    (store, who)
}

fn sources(store: &ConfigStore, who: &Actor) -> SourcesView {
    store
        .read(
            who,
            &SourcesQuery {
                environment: EnvironmentRef::default(),
            },
        )
        .unwrap()
}

#[test]
fn a_service_runs_the_commit_it_built_until_its_branch_moves() {
    let (store, who) = deployed_at_h1_web_manual();
    let view = sources(&store, &who);
    let web = view
        .sources
        .iter()
        .find(|state| state.service.as_str() == "web")
        .unwrap();
    assert_eq!(web.running.as_ref().unwrap().sha.as_str(), H1);
    assert_eq!(web.latest.as_ref().unwrap().sha.as_str(), H1);
    assert_eq!(web.behind, Some(Behind::UpToDate));
    assert!(!web.auto_deploy);

    system(&store, &push(Some(H1), Some(H2), None));
    let view = sources(&store, &who);
    let web = view
        .sources
        .iter()
        .find(|state| state.service.as_str() == "web")
        .unwrap();
    assert_eq!(web.running.as_ref().unwrap().sha.as_str(), H1);
    assert_eq!(web.latest.as_ref().unwrap().sha.as_str(), H2);
    assert_eq!(web.behind, None);
}

#[test]
fn deploying_the_latest_commit_ships_saved_state_and_leaves_staged_changes() {
    let (store, who) = deployed_at_h1_web_manual();
    system(&store, &push(Some(H1), Some(H2), None));
    set(&store, &who, "web.replicas", json!(3));
    let staged = store
        .read(
            &who,
            &DiffQuery {
                environment: EnvironmentRef::default(),
            },
        )
        .unwrap();
    assert!(staged.total_count > 0);

    let id = DeploymentId::parse("00000000-0000-4000-8000-000000000301").unwrap();
    let written = store
        .write_trusted(
            &who,
            &Command::Admit(Admit::Latest(Latest {
                id: id.clone(),
                environment: EnvironmentRef::default(),
                services: vec![ServiceName::parse("web").unwrap()],
                message: None,
                at: std::collections::BTreeMap::new(),
            })),
            &Trusted::default(),
        )
        .unwrap();
    let Written::Deployment(deployment) = written else {
        panic!("{written:?}")
    };
    assert_eq!(
        deployment.services,
        vec![ServiceName::parse("web").unwrap()]
    );
    let web = store
        .sources(&id)
        .unwrap()
        .into_iter()
        .find(|source| source.service.as_str() == "web")
        .unwrap();
    assert_eq!(web.commit, None);

    let after = store
        .read(
            &who,
            &DiffQuery {
                environment: EnvironmentRef::default(),
            },
        )
        .unwrap();
    assert_eq!(after.saved, staged.saved);
    assert_eq!(after.total_count, staged.total_count);
}

#[test]
fn only_a_service_that_follows_a_git_branch_deploys_its_latest_commit() {
    let (store, who) = deployed_at_h1_web_manual();
    let refused = store
        .write_trusted(
            &who,
            &Command::Admit(Admit::Latest(Latest {
                id: DeploymentId::parse("00000000-0000-4000-8000-000000000302").unwrap(),
                environment: EnvironmentRef::default(),
                services: vec![ServiceName::parse("nope").unwrap()],
                message: None,
                at: std::collections::BTreeMap::new(),
            })),
            &Trusted::default(),
        )
        .unwrap_err();
    assert_eq!(refused.code, ployz_core::RpcErrorCode::NotFound);
}

#[test]
fn an_approval_names_every_service_the_latest_deploy_ships() {
    let (store, who) = deployed_at_h1_web_manual();
    store
        .write(
            &who,
            &CreateService {
                id: ployz_store::ServiceLineageId::parse("00000000-0000-4000-8000-000000000009")
                    .unwrap(),
                environment: EnvironmentRef::default(),
                name: ServiceName::parse("worker").unwrap(),
                image: None,
                template: None,
            },
        )
        .unwrap();
    set(&store, &who, "worker.imageFrom", json!("web"));
    publish(&store, &who);
    let refused = store
        .write_trusted(
            &who,
            &Command::Admit(Admit::Latest(Latest {
                id: DeploymentId::parse("00000000-0000-4000-8000-000000000303").unwrap(),
                environment: EnvironmentRef::default(),
                services: vec![ServiceName::parse("web").unwrap()],
                message: None,
                at: std::collections::BTreeMap::new(),
            })),
            &Trusted {
                approval: Approval::Required,
                asks: Asks::EveryDeploy,
                ..Trusted::default()
            },
        )
        .unwrap_err();
    assert_eq!(refused.code.as_str(), "approval_required", "{refused:?}");
    assert_eq!(
        refused.details.get("services"),
        Some(&json!(["web", "worker"]))
    );
}
