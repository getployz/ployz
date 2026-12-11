use std::sync::Arc;

use ployz_core::ContainerId;
use ployz_store::{
    Actor, Admit, ConfigStore, CreateProject, CreateService, Deploy, DeploymentId,
    DeploymentStatus, DeploymentView, EnvironmentId, EnvironmentRef, FailedAt, OrganizationId,
    Outcome, ProjectId, ProjectName, RowState, RunnerId, SealingKey, ServiceLineageId, Trusted,
};

use super::support::{DeployService, listening, machine};

#[tokio::test]
async fn a_new_replica_that_exited_before_the_deploy_finished_fails_it() {
    let service = DeployService::new(machine('a', "one")).exit_after_start();
    let removed = service.removed_containers();

    let (status, view) = run(service).await;

    assert_eq!(status, DeploymentStatus::Failed);
    let Some(Outcome::Executed {
        reason: Some(reason),
        ..
    }) = &view.deployment.outcome
    else {
        panic!(
            "expected an executed failure, got {:?}",
            view.deployment.outcome
        );
    };
    assert_eq!(
        reason,
        "web: Replica 000000000000 on Server one exited with code 1"
    );
    let failed: Vec<_> = view
        .nodes
        .iter()
        .flat_map(|node| &node.rows)
        .filter_map(|row| {
            let RowState::Failed { reason, step, .. } = &row.state else {
                return None;
            };
            Some((row.server.as_str(), reason, *step))
        })
        .collect();
    assert_eq!(
        failed,
        [(
            "one",
            &"Replica 000000000000 on Server one exited with code 1".to_owned(),
            Some(FailedAt::Health)
        )]
    );
    assert!(
        removed.lock().unwrap().is_empty(),
        "the replica must stay for its logs"
    );
}

#[tokio::test]
async fn a_new_replica_whose_server_does_not_answer_the_check_leaves_it_applied() {
    let mut service = DeployService::new(machine('a', "one")).exit_after_start();
    service
        .stalled_inspects
        .insert(ContainerId::parse(format!("{:064x}", 1)).unwrap());

    let (status, _) = run(service).await;

    assert_eq!(status, DeploymentStatus::Applied);
}

async fn run(service: DeployService) -> (DeploymentStatus, DeploymentView) {
    let store =
        Arc::new(ConfigStore::open("sqlite::memory:", SealingKey::new(b"cloud").unwrap()).unwrap());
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
                name: ployz_core::ServiceName::parse("web").unwrap(),
                image: Some("nginx".into()),
                template: None,
            },
        )
        .unwrap();
    let id = DeploymentId::parse("00000000-0000-4000-8000-000000000101").unwrap();
    store
        .write_trusted(
            &who,
            &Admit::Deploy(Deploy {
                id: id.clone(),
                environment: EnvironmentRef::default(),
                services: Vec::new(),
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
    let (address, server) = listening(service).await;
    let summary = ployz::sdk::run_deployment(
        ployz_core::Operator::Cloud,
        Arc::clone(&store),
        id.clone(),
        RunnerId::parse("cloud-run-1").unwrap(),
        vec![ployz::context::Connection::tcp(address)],
        Ok(Default::default()),
    )
    .await
    .unwrap();
    server.abort();
    let view = store
        .read(&who, &ployz_store::DeploymentQuery { id })
        .unwrap();
    (summary.status, view)
}
